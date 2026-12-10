//! Pure NTFS MFT enumeration (`FSCTL_ENUM_USN_DATA`) and real-time USN Journal incremental sync
//! (`FSCTL_QUERY_USN_JOURNAL` / `FSCTL_READ_USN_JOURNAL`) with flat cache-friendly search arrays,
//! pre-lowercased names, pre-computed pinyin initials, and instant generation cancellation.

use super::config::{normalize_path_key, FileSearcherConfig};
use super::ignore::IgnoreMatcher;
use super::pinyin::compute_pinyin_index;
use super::query::ParsedQuery;
use super::rank::{sort_search_results, SearchResultItem};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, ERROR_JOURNAL_ENTRY_DELETED,
    ERROR_JOURNAL_NOT_ACTIVE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetFileAttributesExW, GetFileAttributesW, GetLogicalDrives,
    GetLongPathNameW, GetVolumeInformationW, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GET_FILEEX_INFO_LEVELS,
    INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, WIN32_FILE_ATTRIBUTE_DATA,
};
use windows::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, MFT_ENUM_DATA_V0,
    READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
    USN_REASON_RENAME_NEW_NAME, USN_RECORD_V2,
};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::System::IO::DeviceIoControl;

const DRIVE_REMOVABLE_TYPE: u32 = 2;
const DRIVE_FIXED_TYPE: u32 = 3;
const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const ROOT_FRN: u64 = 5;
const IO_BUF_BYTES: usize = 64 * 1024;
const GENERIC_READ_ACCESS: u32 = 0x8000_0000;

/// Compact parent-link MFT node used for O(depth) full-path reconstruction.
#[derive(Clone, Debug)]
struct FrnNode {
    parent_frn: u64,
    name: String,
    is_dir: bool,
}

/// Cache-friendly contiguous scan entry pre-computing lowercase & pinyin initials ONCE at index time.
#[derive(Clone, Debug)]
struct FlatEntry {
    frn48: u64,
    parent_frn: u64,
    is_dir: bool,
    name: String,
    name_lower: String,
    pinyin_initials: String,
    letter_mask: u32,
}

impl FlatEntry {
    fn new(frn48: u64, parent_frn: u64, name: String, is_dir: bool) -> Self {
        let name_lower = name.to_lowercase();
        let (pinyin_initials, letter_mask) = compute_pinyin_index(&name);
        Self {
            frn48,
            parent_frn,
            is_dir,
            name,
            name_lower,
            pinyin_initials,
            letter_mask,
        }
    }
}

/// In-memory directory FRN tree + contiguous flat scan array for a single NTFS volume (e.g. `C:`).
struct VolumeIndex {
    drive_letter: char,
    /// After `rebuild_flat()`, retains ONLY directory nodes (`is_dir == true`) to avoid duplicating
    /// ~1M leaf file names already stored in `flat`.
    entries: HashMap<u64, FrnNode>,
    flat: Vec<FlatEntry>,
    frn_to_flat: HashMap<u64, usize>,
}

impl VolumeIndex {
    fn new(drive_letter: char) -> Self {
        Self {
            drive_letter,
            entries: HashMap::new(),
            flat: Vec::new(),
            frn_to_flat: HashMap::new(),
        }
    }

    /// Rebuilds the contiguous `flat` scan array once after initial MFT enumeration,
    /// then prunes non-directory leaf nodes from `entries` to cut RAM usage ~40-50%.
    fn rebuild_flat(&mut self) {
        self.flat.clear();
        self.flat.reserve(self.entries.len());
        self.frn_to_flat.clear();
        self.frn_to_flat.reserve(self.entries.len());
        for (&frn48, node) in &self.entries {
            let idx = self.flat.len();
            self.flat.push(FlatEntry::new(
                frn48,
                node.parent_frn,
                node.name.clone(),
                node.is_dir,
            ));
            self.frn_to_flat.insert(frn48, idx);
        }
        self.entries.retain(|_, node| node.is_dir);
        self.entries.shrink_to_fit();
    }

    fn upsert_live(&mut self, frn48: u64, node: FrnNode) {
        let fe = FlatEntry::new(frn48, node.parent_frn, node.name.clone(), node.is_dir);
        if node.is_dir {
            self.entries.insert(frn48, node);
        } else {
            self.entries.remove(&frn48);
        }
        if let Some(&idx) = self.frn_to_flat.get(&frn48) {
            if let Some(slot) = self.flat.get_mut(idx) {
                *slot = fe;
                return;
            }
        }
        let idx = self.flat.len();
        self.flat.push(fe);
        self.frn_to_flat.insert(frn48, idx);
    }

    fn remove_live(&mut self, frn48: u64) {
        self.entries.remove(&frn48);
        if let Some(idx) = self.frn_to_flat.remove(&frn48) {
            let last_idx = self.flat.len().saturating_sub(1);
            self.flat.swap_remove(idx);
            if idx < last_idx {
                if let Some(swapped) = self.flat.get(idx) {
                    self.frn_to_flat.insert(swapped.frn48, idx);
                }
            }
        }
    }

    /// Reconstructs the directory path for `parent_frn` (`C:\` for `ROOT_FRN`, or `C:\Dir\Sub`).
    fn build_dir_path(&self, parent_frn: u64) -> Option<String> {
        if parent_frn == ROOT_FRN {
            let mut root = String::with_capacity(3);
            root.push(self.drive_letter);
            root.push_str(":\\");
            return Some(root);
        }
        let mut parts: Vec<&str> = Vec::with_capacity(8);
        let mut cur = parent_frn;
        let mut depth = 0usize;

        while cur != ROOT_FRN && depth < 64 {
            let node = self.entries.get(&cur)?;
            parts.push(&node.name);
            let parent = node.parent_frn;
            if parent == cur {
                break;
            }
            cur = parent;
            depth += 1;
        }
        if cur != ROOT_FRN || parts.is_empty() {
            return None;
        }
        let total_len: usize = 3 + parts.iter().map(|p| p.len() + 1).sum::<usize>();
        let mut out = String::with_capacity(total_len);
        out.push(self.drive_letter);
        out.push_str(":\\");
        for (i, seg) in parts.iter().rev().enumerate() {
            if i > 0 {
                out.push('\\');
            }
            out.push_str(seg);
        }
        Some(out)
    }

    /// Reconstructs full Windows path (`C:\Dir\File.ext`) for any `FlatEntry` using only directory nodes.
    fn build_entry_full_path(&self, entry: &FlatEntry) -> Option<String> {
        let mut dir = self.build_dir_path(entry.parent_frn)?;
        if !dir.ends_with('\\') {
            dir.push('\\');
        }
        dir.push_str(&entry.name);
        Some(dir)
    }
}

struct UsnVolumeCursor {
    drive_letter: char,
    journal_id: u64,
    next_usn: i64,
    last_rescan: Option<Instant>,
}

/// Shared snapshot of all indexed NTFS volumes.
#[derive(Default)]
pub struct IndexSnapshot {
    volumes: Vec<VolumeIndex>,
}

/// Result bundle returned by `NtfsIndexer::search_cancelable`.
pub struct SearchOutcome {
    pub items: Vec<SearchResultItem>,
    pub total_matched: usize,
    pub has_more: bool,
    pub indexing: bool,
    pub indexed_count: usize,
}

/// Background NTFS MFT + USN Journal indexer.
pub struct NtfsIndexer {
    snapshot: Arc<RwLock<IndexSnapshot>>,
    indexing: Arc<AtomicBool>,
    indexed_count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl NtfsIndexer {
    /// Starts background NTFS MFT enumeration and continuous USN journal monitoring.
    /// Calls `on_index_updated` whenever a volume finishes scanning or incremental changes arrive.
    pub fn start(on_index_updated: impl Fn() + Send + Sync + 'static) -> Self {
        let snapshot = Arc::new(RwLock::new(IndexSnapshot::default()));
        let indexing = Arc::new(AtomicBool::new(true));
        let indexed_count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let snap_bg = Arc::clone(&snapshot);
        let idx_bg = Arc::clone(&indexing);
        let cnt_bg = Arc::clone(&indexed_count);
        let stop_bg = Arc::clone(&stop);
        let notify = Arc::new(on_index_updated);

        let worker = thread::Builder::new()
            .name("filesearcher-ntfs".into())
            .spawn(move || {
                run_indexer_loop(snap_bg, idx_bg, cnt_bg, stop_bg, notify);
            })
            .ok();

        Self {
            snapshot,
            indexing,
            indexed_count,
            stop,
            worker,
        }
    }

    pub fn is_indexing(&self) -> bool {
        self.indexing.load(Ordering::Acquire)
    }

    pub fn indexed_count(&self) -> usize {
        self.indexed_count.load(Ordering::Acquire)
    }

    /// Executes a fast, cancelable search against the in-memory flat MFT snapshot.
    /// Returns `None` immediately if `cancel_gen` advances past `expected_gen` mid-scan.
    pub fn search_cancelable(
        &self,
        raw_query: &str,
        config: &FileSearcherConfig,
        ignore: &IgnoreMatcher,
        max_results: usize,
        cancel_gen: &AtomicU64,
        expected_gen: u64,
    ) -> Option<SearchOutcome> {
        let indexing = self.is_indexing();
        let indexed_count = self.indexed_count();
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let tz_offset = local_tz_offset_secs();
        let parsed = ParsedQuery::parse_with_tz(raw_query, now_unix, tz_offset);

        // Empty query: return ONLY pinned items immediately.
        if parsed.is_empty() {
            let mut items = Vec::new();
            for p in &config.pinned {
                let Some(is_dir) = probe_path_is_dir(p) else {
                    continue;
                };
                if ignore.is_excluded(p, is_dir) {
                    continue;
                }
                let (parent_dir, name) = SearchResultItem::split_path(p);
                items.push(SearchResultItem {
                    path: p.clone(),
                    name,
                    parent_dir,
                    is_dir,
                    pinned: true,
                    usage_count: config.usage_count(p),
                    match_score: 0,
                    highlight_ranges: Vec::new(),
                    path_highlight_ranges: Vec::new(),
                });
            }
            sort_search_results(&mut items);
            let total_matched = items.len();
            items.truncate(max_results);
            return Some(SearchOutcome {
                items,
                total_matched,
                has_more: false,
                indexing,
                indexed_count,
            });
        }

        let pinned_keys: HashSet<String> = config
            .pinned
            .iter()
            .map(|p| normalize_path_key(p))
            .collect();

        let mut results: Vec<SearchResultItem> = Vec::with_capacity(320);
        let mut seen_keys: HashSet<String> = HashSet::with_capacity(384);

        // Phase A1: Always evaluate pinned items first (<0.1ms) so they are never missed.
        for p in &config.pinned {
            let Some(is_dir) = probe_path_is_dir(p) else {
                continue;
            };
            if ignore.is_excluded(p, is_dir) {
                continue;
            }
            let (parent_dir, name) = SearchResultItem::split_path(p);
            let name_lower = name.to_lowercase();
            let (initials, letter_mask) = compute_pinyin_index(&name);
            let Some(score) =
                parsed.fast_match_name_stage(&name, &name_lower, &initials, letter_mask, is_dir)
            else {
                continue;
            };
            if !parsed.match_path_stage(p) {
                continue;
            }
            if parsed.needs_metadata() {
                let (sz, mt) = stat_file_metadata(p);
                if !parsed.match_metadata_stage(sz, mt) {
                    continue;
                }
            }
            let key = normalize_path_key(p);
            seen_keys.insert(key);
            results.push(SearchResultItem {
                path: p.clone(),
                name,
                parent_dir,
                is_dir,
                pinned: true,
                usage_count: config.usage_count(p),
                match_score: score,
                highlight_ranges: Vec::new(),
                path_highlight_ranges: Vec::new(),
            });
        }

        // Phase A2: Always evaluate frequently-used paths before capped volume scan (<0.5ms).
        if !config.usage_counts.is_empty() {
            let mut freq_entries: Vec<(&String, u64)> = config
                .usage_counts
                .iter()
                .filter(|(k, &c)| c > 0 && !seen_keys.contains(*k))
                .map(|(k, &c)| (k, c))
                .collect();
            freq_entries.sort_by(|a, b| b.1.cmp(&a.1));

            for (path_key, usage_count) in freq_entries.into_iter().take(512) {
                if cancel_gen.load(Ordering::Relaxed) != expected_gen {
                    return None;
                }
                let (parent_dir, name) = SearchResultItem::split_path(path_key);
                let (initials, letter_mask) = compute_pinyin_index(&name);
                // Quick name check before hitting filesystem probe.
                let Some(score_file) = parsed
                    .fast_match_name_stage(&name, &name, &initials, letter_mask, false)
                    .or_else(|| {
                        parsed.fast_match_name_stage(&name, &name, &initials, letter_mask, true)
                    })
                else {
                    continue;
                };
                if !parsed.match_path_stage(path_key) {
                    continue;
                }
                let Some(is_dir) = probe_path_is_dir(path_key) else {
                    continue;
                };
                if ignore.is_excluded(path_key, is_dir) {
                    continue;
                }
                let Some(score) =
                    parsed.fast_match_name_stage(&name, &name, &initials, letter_mask, is_dir)
                else {
                    continue;
                };
                if parsed.needs_metadata() {
                    let (sz, mt) = stat_file_metadata(path_key);
                    if !parsed.match_metadata_stage(sz, mt) {
                        continue;
                    }
                }
                let _ = score_file;
                // Resolve canonical display casing so frequent items never render as all-lowercase paths.
                let display_path = canonicalize_display_path(path_key);
                let (disp_parent, disp_name) = SearchResultItem::split_path(&display_path);
                let _ = (parent_dir, name);
                seen_keys.insert(path_key.clone());
                results.push(SearchResultItem {
                    path: display_path,
                    name: disp_name,
                    parent_dir: disp_parent,
                    is_dir,
                    pinned: false,
                    usage_count,
                    match_score: score,
                    highlight_ranges: Vec::new(),
                    path_highlight_ranges: Vec::new(),
                });
            }
        }

        // Phase B: Contiguous flat scan across indexed NTFS volumes with zero per-entry allocations,
        // 2048-item cancellation checkpoints, and early stop once enough verified results exist.
        // Keep a fast early-stop cap so single-letter queries like "p" complete in <3ms instead of
        // reconstructing paths for 350,000 hits.
        const VERIFIED_CAP: usize = 320;
        const MAX_METADATA_PROBES: usize = 4096;
        let mut metadata_probes = 0usize;
        let mut has_more = false;
        let has_path_terms = parsed.has_path_terms();

        enum DirCacheEntry {
            Invalid,
            Rejected,
            Valid {
                dir_path: String,
                unsatisfied_mask: u64,
            },
        }

        if let Ok(guard) = self.snapshot.read() {
            let eligible_vols = guard
                .volumes
                .iter()
                .filter(|v| !has_path_terms || parsed.allows_drive(v.drive_letter))
                .count()
                .max(1);
            // Fair per-volume cap guarantees every drive (`C:`, `D:`, ...) is represented while
            // broad queries like "p" or "ext:png" finish in <2ms without scanning 1.5M+ entries!
            let per_vol_cap = (VERIFIED_CAP / eligible_vols).max(80);

            'outer: for vol in &guard.volumes {
                // O(1) drive-letter pruning when query specifies e.g. `d:\mytools` or `path:d:\work`
                if has_path_terms && !parsed.allows_drive(vol.drive_letter) {
                    continue;
                }

                let mut dir_cache: HashMap<u64, DirCacheEntry> = if has_path_terms {
                    HashMap::with_capacity(4096)
                } else {
                    HashMap::new()
                };

                let mut vol_verified = 0usize;
                let mut scanned = 0usize;
                for entry in &vol.flat {
                    scanned += 1;
                    if (scanned & 0x7FF) == 0 && cancel_gen.load(Ordering::Relaxed) != expected_gen {
                        return None;
                    }

                    let Some(score) = parsed.fast_match_name_stage(
                        &entry.name,
                        &entry.name_lower,
                        &entry.pinyin_initials,
                        entry.letter_mask,
                        entry.is_dir,
                    ) else {
                        continue;
                    };

                    if vol_verified >= per_vol_cap {
                        has_more = true;
                        break;
                    }

                    let full_path = if has_path_terms {
                        let cache_entry = dir_cache.entry(entry.parent_frn).or_insert_with(|| {
                            match vol.build_dir_path(entry.parent_frn) {
                                None => DirCacheEntry::Invalid,
                                Some(dir_path) => {
                                    if parsed.dir_rejected_by_negated_path(&dir_path) {
                                        DirCacheEntry::Rejected
                                    } else {
                                        let unsatisfied_mask =
                                            parsed.dir_unsatisfied_positive_path_mask(&dir_path);
                                        if parsed.dir_cannot_match_any_child(unsatisfied_mask) {
                                            DirCacheEntry::Rejected
                                        } else {
                                            DirCacheEntry::Valid {
                                                dir_path,
                                                unsatisfied_mask,
                                            }
                                        }
                                    }
                                }
                            }
                        });
                        let DirCacheEntry::Valid {
                            dir_path,
                            unsatisfied_mask,
                        } = cache_entry
                        else {
                            continue;
                        };
                        if *unsatisfied_mask != 0
                            && !parsed.can_name_complete_path_terms(
                                *unsatisfied_mask,
                                &entry.name,
                                &entry.name_lower,
                                &entry.pinyin_initials,
                                entry.letter_mask,
                            )
                        {
                            continue;
                        }
                        let mut full =
                            String::with_capacity(dir_path.len() + 1 + entry.name.len());
                        full.push_str(dir_path);
                        if !dir_path.ends_with('\\') {
                            full.push('\\');
                        }
                        full.push_str(&entry.name);
                        if !parsed.match_path_stage(&full) {
                            continue;
                        }
                        full
                    } else {
                        let Some(full) = vol.build_entry_full_path(entry) else {
                            continue;
                        };
                        full
                    };

                    if ignore.is_excluded(&full_path, entry.is_dir) {
                        continue;
                    }
                    if parsed.needs_metadata() {
                        if cancel_gen.load(Ordering::Relaxed) != expected_gen {
                            return None;
                        }
                        metadata_probes += 1;
                        if metadata_probes > MAX_METADATA_PROBES {
                            has_more = true;
                            break 'outer;
                        }
                        let (sz, mt) = stat_file_metadata(&full_path);
                        if !parsed.match_metadata_stage(sz, mt) {
                            continue;
                        }
                    }

                    let key = normalize_path_key(&full_path);
                    if !seen_keys.insert(key.clone()) {
                        continue;
                    }
                    let usage_count = config.usage_counts.get(&key).copied().unwrap_or(0);
                    let pinned = pinned_keys.contains(&key);
                    let (parent_dir, name) = SearchResultItem::split_path(&full_path);
                    results.push(SearchResultItem {
                        path: full_path,
                        name,
                        parent_dir,
                        is_dir: entry.is_dir,
                        pinned,
                        usage_count,
                        match_score: score,
                        highlight_ranges: Vec::new(),
                        path_highlight_ranges: Vec::new(),
                    });
                    vol_verified += 1;
                }
            }
        }

        if cancel_gen.load(Ordering::Relaxed) != expected_gen {
            return None;
        }

        // Phase C: Sort winners, truncate to display cap, and compute highlights ONLY for displayed items.
        sort_search_results(&mut results);
        let total_matched = results.len();
        results.truncate(max_results);
        for item in &mut results {
            let (name_hl, path_hl) =
                parsed.compute_result_highlights(&item.path, &item.parent_dir, &item.name);
            item.highlight_ranges = name_hl;
            item.path_highlight_ranges = path_hl;
        }

        Some(SearchOutcome {
            items: results,
            total_matched,
            has_more,
            indexing,
            indexed_count,
        })
    }
}

impl Drop for NtfsIndexer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_indexer_loop(
    snapshot: Arc<RwLock<IndexSnapshot>>,
    indexing: Arc<AtomicBool>,
    indexed_count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    let drives = discover_ntfs_drives();
    let mut cursors: Vec<UsnVolumeCursor> = Vec::with_capacity(drives.len());

    // Phase 1: Initial MFT scan across all local NTFS volumes.
    for drive in drives {
        if stop.load(Ordering::Acquire) {
            indexing.store(false, Ordering::Release);
            return;
        }
        if let Some((mut vol, cursor)) = scan_ntfs_volume(drive, &stop) {
            vol.rebuild_flat();
            if let Ok(mut guard) = snapshot.write() {
                guard.volumes.push(vol);
                let total: usize = guard.volumes.iter().map(|v| v.flat.len()).sum();
                indexed_count.store(total, Ordering::Release);
            }
            if let Some(c) = cursor {
                cursors.push(c);
            }
            notify();
        }
    }

    indexing.store(false, Ordering::Release);
    notify();

    // Phase 2: Lightweight continuous USN journal incremental polling (~450ms cadence).
    // Allocate a 64-bit aligned buffer (`Vec<u64>`) per Win32 FSCTL_READ_USN_JOURNAL contract.
    let mut buf_aligned = vec![0u64; IO_BUF_BYTES / size_of::<u64>()];
    while !stop.load(Ordering::Acquire) {
        for _ in 0..9 {
            if stop.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }

        let mut any_changed = false;
        let mut rescan_drives: Vec<char> = Vec::new();
        let mut disable_drives: Vec<char> = Vec::new();
        for cursor in &mut cursors {
            if stop.load(Ordering::Acquire) {
                return;
            }
            match poll_usn_changes(cursor, &snapshot, &mut buf_aligned) {
                UsnPollResult::Changed => any_changed = true,
                UsnPollResult::NeedsRescan => {
                    // Strict 60s cooldown prevents rescan storms on busy or unusual volumes.
                    let can_rescan = cursor
                        .last_rescan
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
                    if can_rescan {
                        cursor.last_rescan = Some(Instant::now());
                        rescan_drives.push(cursor.drive_letter);
                    }
                }
                UsnPollResult::DisableCursor => disable_drives.push(cursor.drive_letter),
                UsnPollResult::Unchanged => {}
            }
        }
        if !disable_drives.is_empty() {
            cursors.retain(|c| !disable_drives.contains(&c.drive_letter));
        }

        // If a volume's USN journal wrapped (`ERROR_JOURNAL_ENTRY_DELETED`), rebuild that volume cleanly.
        for drive in rescan_drives {
            if stop.load(Ordering::Acquire) {
                return;
            }
            if let Some((mut vol, new_cursor)) = scan_ntfs_volume(drive, &stop) {
                vol.rebuild_flat();
                if let Ok(mut guard) = snapshot.write() {
                    if let Some(slot) = guard.volumes.iter_mut().find(|v| v.drive_letter == drive) {
                        *slot = vol;
                    } else {
                        guard.volumes.push(vol);
                    }
                }
                if let Some(mut nc) = new_cursor {
                    nc.last_rescan = Some(Instant::now());
                    if let Some(c) = cursors.iter_mut().find(|c| c.drive_letter == drive) {
                        *c = nc;
                    }
                } else {
                    cursors.retain(|c| c.drive_letter != drive);
                }
                any_changed = true;
            }
        }

        if any_changed {
            if let Ok(guard) = snapshot.read() {
                let total: usize = guard.volumes.iter().map(|v| v.flat.len()).sum();
                indexed_count.store(total, Ordering::Release);
            }
            notify();
        }
    }
}

fn discover_ntfs_drives() -> Vec<char> {
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for bit in 0..26u32 {
        if (mask & (1u32 << bit)) == 0 {
            continue;
        }
        let letter = (b'A' + bit as u8) as char;
        let root_w: Vec<u16> = format!("{letter}:\\\0").encode_utf16().collect();
        let dtype = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        if dtype != DRIVE_FIXED_TYPE && dtype != DRIVE_REMOVABLE_TYPE {
            continue;
        }
        let mut fs_name = [0u16; 32];
        let ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(root_w.as_ptr()),
                None,
                None,
                None,
                None,
                Some(&mut fs_name),
            )
            .is_ok()
        };
        if !ok {
            continue;
        }
        let end = fs_name.iter().position(|&u| u == 0).unwrap_or(fs_name.len());
        let fs = String::from_utf16_lossy(&fs_name[..end]);
        if fs.eq_ignore_ascii_case("NTFS") {
            drives.push(letter);
        }
    }
    drives
}

fn open_volume_handle(drive: char) -> Option<HANDLE> {
    let path_w: Vec<u16> = format!("\\\\.\\{drive}:\0").encode_utf16().collect();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            GENERIC_READ_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
        .ok()?
    };
    if handle == INVALID_HANDLE_VALUE || handle.0.is_null() {
        None
    } else {
        Some(handle)
    }
}

fn query_usn_journal(handle: HANDLE) -> Option<USN_JOURNAL_DATA_V0> {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some((&mut data as *mut USN_JOURNAL_DATA_V0).cast()),
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok()
    };
    ok.then_some(data)
}

enum UsnPollResult {
    Unchanged,
    Changed,
    NeedsRescan,
    DisableCursor,
}

/// Safely reads a `USN_RECORD_V2` header (via `read_unaligned`) and decodes its UTF-16LE filename
/// with strict overflow & alignment-safe bounds checking.
fn parse_usn_v2_record(
    buf: &[u8],
    offset: usize,
    limit: usize,
) -> Option<(usize, USN_RECORD_V2, Option<String>)> {
    let hdr_end = offset.checked_add(size_of::<USN_RECORD_V2>())?;
    if hdr_end > limit || limit > buf.len() {
        return None;
    }
    let rec = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const USN_RECORD_V2) };
    let rec_len = rec.RecordLength as usize;
    let rec_end = offset.checked_add(rec_len)?;
    if rec_len < 8 || rec_end > limit {
        return None;
    }
    let name = if rec.MajorVersion == 2 && rec_len >= size_of::<USN_RECORD_V2>() {
        let name_off_rel = rec.FileNameOffset as usize;
        let name_bytes = rec.FileNameLength as usize;
        if name_off_rel >= 60 && name_bytes >= 2 {
            let name_start = offset.checked_add(name_off_rel)?;
            let name_end = name_start.checked_add(name_bytes)?;
            if name_end <= rec_end {
                let wide: Vec<u16> = buf[name_start..name_end]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                Some(String::from_utf16_lossy(&wide))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    Some((rec_len, rec, name))
}

fn scan_ntfs_volume(
    drive: char,
    stop: &AtomicBool,
) -> Option<(VolumeIndex, Option<UsnVolumeCursor>)> {
    let handle = open_volume_handle(drive)?;
    // Capture journal cursor BEFORE MFT enumeration so concurrent changes are replayed idempotently.
    let journal = query_usn_journal(handle);

    let mut vol = VolumeIndex::new(drive);
    // CRITICAL: `HighUsn: i64::MAX` prevents NTFS from omitting active files or directory subtrees
    // whose MFT USN advances while the initial scan is in flight!
    let mut med = MFT_ENUM_DATA_V0 {
        StartFileReferenceNumber: 0,
        LowUsn: 0,
        HighUsn: i64::MAX,
    };
    let mut buf_aligned = vec![0u64; IO_BUF_BYTES / size_of::<u64>()];

    loop {
        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        let buf: &mut [u8] = unsafe {
            std::slice::from_raw_parts_mut(
                buf_aligned.as_mut_ptr().cast::<u8>(),
                buf_aligned.len() * size_of::<u64>(),
            )
        };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                Some((&med as *const MFT_ENUM_DATA_V0).cast()),
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                Some(buf.as_mut_ptr().cast()),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
            .is_ok()
        };
        if !ok || (returned as usize) <= size_of::<u64>() {
            break;
        }

        let limit = (returned as usize).min(buf.len());
        let next_frn = u64::from_le_bytes(buf[..8].try_into().unwrap_or([0; 8]));
        let mut offset = size_of::<u64>();

        while let Some((rec_len, rec, name_opt)) = parse_usn_v2_record(buf, offset, limit) {
            if let Some(name) = name_opt {
                let frn48 = rec.FileReferenceNumber & FRN_MASK;
                let parent48 = rec.ParentFileReferenceNumber & FRN_MASK;
                let is_dir = (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;

                if !is_ntfs_metafile(parent48, &name) {
                    vol.entries.insert(
                        frn48,
                        FrnNode {
                            parent_frn: parent48,
                            name,
                            is_dir,
                        },
                    );
                }
            }
            offset += rec_len;
        }

        if next_frn == med.StartFileReferenceNumber {
            break;
        }
        med.StartFileReferenceNumber = next_frn;
    }

    unsafe {
        let _ = CloseHandle(handle);
    }

    let cursor = journal.map(|j| UsnVolumeCursor {
        drive_letter: drive,
        journal_id: j.UsnJournalID,
        next_usn: j.NextUsn,
        last_rescan: None,
    });
    Some((vol, cursor))
}

fn poll_usn_changes(
    cursor: &mut UsnVolumeCursor,
    snapshot: &Arc<RwLock<IndexSnapshot>>,
    buf_aligned: &mut [u64],
) -> UsnPollResult {
    let Some(handle) = open_volume_handle(cursor.drive_letter) else {
        return UsnPollResult::Unchanged;
    };

    let mut result = UsnPollResult::Unchanged;
    let mut read_data = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: cursor.next_usn,
        ReasonMask: USN_REASON_FILE_CREATE | USN_REASON_FILE_DELETE | USN_REASON_RENAME_NEW_NAME,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: cursor.journal_id,
    };

    let buf: &mut [u8] = unsafe {
        std::slice::from_raw_parts_mut(
            buf_aligned.as_mut_ptr().cast::<u8>(),
            buf_aligned.len() * size_of::<u64>(),
        )
    };

    for _ in 0..8 {
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_READ_USN_JOURNAL,
                Some((&read_data as *const READ_USN_JOURNAL_DATA_V0).cast()),
                size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                Some(buf.as_mut_ptr().cast()),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
            .is_ok()
        };
        if !ok {
            let err = unsafe { GetLastError() };
            if err == ERROR_JOURNAL_ENTRY_DELETED {
                result = UsnPollResult::NeedsRescan;
            } else if err == ERROR_JOURNAL_NOT_ACTIVE || err == ERROR_INVALID_PARAMETER {
                // Stop polling volumes whose USN journal is inactive or rejects V0 reads
                // rather than triggering a continuous 450ms full-disk MFT rescan storm!
                result = UsnPollResult::DisableCursor;
            }
            break;
        }
        let limit = (returned as usize).min(buf.len());
        if limit < size_of::<i64>() {
            break;
        }

        // Always advance `cursor.next_usn` even when `returned == 8` (write-only activity skipped by ReasonMask).
        let next_usn = i64::from_le_bytes(buf[..8].try_into().unwrap_or([0; 8]));
        cursor.next_usn = next_usn;
        if limit == size_of::<i64>() {
            break;
        }

        let mut offset = size_of::<i64>();
        let mut ops: Vec<(u64, Option<FrnNode>)> = Vec::new();
        while let Some((rec_len, rec, name_opt)) = parse_usn_v2_record(buf, offset, limit) {
            if rec.MajorVersion == 2 {
                let frn48 = rec.FileReferenceNumber & FRN_MASK;
                let parent48 = rec.ParentFileReferenceNumber & FRN_MASK;
                if (rec.Reason & USN_REASON_FILE_DELETE) != 0 {
                    ops.push((frn48, None));
                } else if (rec.Reason & (USN_REASON_FILE_CREATE | USN_REASON_RENAME_NEW_NAME)) != 0
                {
                    if let Some(name) = name_opt {
                        if !is_ntfs_metafile(parent48, &name) {
                            let is_dir = (rec.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
                            ops.push((
                                frn48,
                                Some(FrnNode {
                                    parent_frn: parent48,
                                    name,
                                    is_dir,
                                }),
                            ));
                        }
                    }
                }
            }
            offset += rec_len;
        }

        if !ops.is_empty() {
            if let Ok(mut guard) = snapshot.write() {
                if let Some(vol) = guard
                    .volumes
                    .iter_mut()
                    .find(|v| v.drive_letter == cursor.drive_letter)
                {
                    for (frn48, node_opt) in ops {
                        match node_opt {
                            Some(node) => vol.upsert_live(frn48, node),
                            None => vol.remove_live(frn48),
                        }
                    }
                    result = UsnPollResult::Changed;
                }
            }
        }

        if next_usn == read_data.StartUsn {
            break;
        }
        read_data.StartUsn = next_usn;
    }

    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

/// Returns local UTC offset in seconds (e.g. `+28800` for UTC+8) for `dm:` date filters.
fn local_tz_offset_secs() -> i64 {
    let mut tzi = TIME_ZONE_INFORMATION::default();
    let id = unsafe { GetTimeZoneInformation(&mut tzi) };
    // `TIME_ZONE_ID_DAYLIGHT == 2`, `TIME_ZONE_ID_STANDARD == 1`
    let active_bias = match id {
        2 => tzi.Bias + tzi.DaylightBias,
        1 => tzi.Bias + tzi.StandardBias,
        _ => tzi.Bias,
    };
    -i64::from(active_bias) * 60
}

/// Resolves canonical on-disk casing (and uppercase drive letter) for a lowercased usage path key.
fn canonicalize_display_path(path: &str) -> String {
    let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = vec![0u16; w.len().max(260)];
    let n = unsafe { GetLongPathNameW(PCWSTR(w.as_ptr()), Some(&mut out)) } as usize;
    let mut resolved = if n > 0 && n < out.len() {
        String::from_utf16_lossy(&out[..n])
    } else if n >= out.len() {
        let mut big = vec![0u16; n + 1];
        let n2 = unsafe { GetLongPathNameW(PCWSTR(w.as_ptr()), Some(&mut big)) } as usize;
        if n2 > 0 && n2 < big.len() {
            String::from_utf16_lossy(&big[..n2])
        } else {
            path.to_string()
        }
    } else {
        path.to_string()
    };
    if resolved.len() >= 2 && resolved.as_bytes()[1] == b':' {
        let mut bytes = resolved.into_bytes();
        bytes[0] = bytes[0].to_ascii_uppercase();
        resolved = String::from_utf8(bytes).unwrap_or_else(|_| path.to_string());
    }
    resolved
}

#[inline]
fn is_ntfs_metafile(parent48: u64, name: &str) -> bool {
    parent48 == ROOT_FRN && name.starts_with('$') && !name.eq_ignore_ascii_case("$RECYCLE.BIN")
}

/// Probes whether `path` currently exists and returns `Some(is_dir)`.
pub fn probe_path_is_dir(path: &str) -> Option<bool> {
    let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        None
    } else {
        Some((attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0)
    }
}

/// Fetches `(size_bytes, mtime_unix_secs)` for `path` via `GetFileAttributesExW`.
pub fn stat_file_metadata(path: &str) -> (Option<u64>, Option<u64>) {
    let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = WIN32_FILE_ATTRIBUTE_DATA::default();
    let ok = unsafe {
        GetFileAttributesExW(
            PCWSTR(w.as_ptr()),
            GET_FILEEX_INFO_LEVELS(0), // GetFileExInfoStandard
            (&mut info as *mut WIN32_FILE_ATTRIBUTE_DATA).cast(),
        )
        .is_ok()
    };
    if !ok {
        return (None, None);
    }
    let is_dir = (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    let size = if is_dir {
        None
    } else {
        Some((u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow))
    };
    let ft = (u64::from(info.ftLastWriteTime.dwHighDateTime) << 32)
        | u64::from(info.ftLastWriteTime.dwLowDateTime);
    let unix_secs = (ft / 10_000_000).checked_sub(11_644_473_600);
    (size, unix_secs)
}
