//! Everything-style query parser & matcher supporting multi-keyword AND, Chinese Pinyin,
//! `ext:`, `dir:`, `file:`, wildcards (`*.png`), negation (`!foo`), path matching (`path:` / `\`),
//! `size:` comparisons, and `dm:` modified-date filters.

use super::pinyin::{
    contains_cjk, fast_match_token, map_lower_span_to_original, match_token_with_pinyin,
};

/// Numeric comparison range for `size:` or `dm:` filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeFilter {
    Eq(u64),
    Gt(u64),
    Ge(u64),
    Lt(u64),
    Le(u64),
    Between(u64, u64),
}

impl RangeFilter {
    #[inline]
    pub fn matches(self, value: u64) -> bool {
        match self {
            Self::Eq(v) => value == v,
            Self::Gt(v) => value > v,
            Self::Ge(v) => value >= v,
            Self::Lt(v) => value < v,
            Self::Le(v) => value <= v,
            Self::Between(lo, hi) => value >= lo && value <= hi,
        }
    }
}

/// Kind of entry constraint (`dir:` vs `file:`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKindFilter {
    DirOnly,
    FileOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryTermKind {
    Keyword(String),
    Wildcard(String),
    PathFragment(String),
    Extensions(Vec<String>),
    Kind(EntryKindFilter),
    Size(RangeFilter),
    DateModified(RangeFilter),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryTerm {
    pub negated: bool,
    pub kind: QueryTermKind,
}

/// Parsed search query ready for fast evaluation across millions of entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub terms: Vec<QueryTerm>,
    pub needs_size: bool,
    pub needs_mtime: bool,
    pub has_path_terms: bool,
}

impl ParsedQuery {
    /// Parses a user query string in UTC (`tz_offset_secs = 0`).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn parse(raw: &str, now_unix_secs: i64) -> Self {
        Self::parse_with_tz(raw, now_unix_secs, 0)
    }

    /// Parses a user query string using local timezone offset `tz_offset_secs` (e.g. `+28800` for UTC+8)
    /// so `dm:today`, `dm:yesterday`, and `dm:YYYY-MM-DD` align to local midnight.
    pub fn parse_with_tz(raw: &str, now_unix_secs: i64, tz_offset_secs: i64) -> Self {
        let mut parsed = Self::default();
        for token in tokenize_query(raw) {
            if token.is_empty() {
                continue;
            }
            let (negated, body) = if let Some(rest) = token.strip_prefix('!') {
                if rest.is_empty() {
                    continue;
                }
                (true, rest)
            } else {
                (false, token.as_str())
            };

            let lower = body.to_lowercase();
            let term_kind = if lower == "dir:" || lower == "folder:" {
                QueryTermKind::Kind(EntryKindFilter::DirOnly)
            } else if lower == "file:" {
                QueryTermKind::Kind(EntryKindFilter::FileOnly)
            } else if let Some(ext_spec) = lower.strip_prefix("ext:") {
                let exts: Vec<String> = ext_spec
                    .split([';', ',', '|'])
                    .map(|e| e.trim().trim_start_matches('.').to_string())
                    .filter(|e| !e.is_empty())
                    .collect();
                if exts.is_empty() {
                    continue;
                }
                QueryTermKind::Extensions(exts)
            } else if let Some(size_spec) = lower.strip_prefix("size:") {
                if let Some(rf) = parse_size_filter(size_spec) {
                    parsed.needs_size = true;
                    QueryTermKind::Size(rf)
                } else {
                    continue;
                }
            } else if let Some(dm_spec) = lower.strip_prefix("dm:") {
                if let Some(rf) = parse_dm_filter(dm_spec, now_unix_secs, tz_offset_secs) {
                    parsed.needs_mtime = true;
                    QueryTermKind::DateModified(rf)
                } else {
                    continue;
                }
            } else if let Some(path_spec) = lower.strip_prefix("path:") {
                let normalized = path_spec.replace('/', "\\");
                if normalized.is_empty() {
                    continue;
                }
                parsed.has_path_terms = true;
                QueryTermKind::PathFragment(normalized)
            } else if lower.contains('\\') || lower.contains('/') {
                parsed.has_path_terms = true;
                QueryTermKind::PathFragment(lower.replace('/', "\\"))
            } else if lower.contains('*') || lower.contains('?') {
                QueryTermKind::Wildcard(lower)
            } else {
                QueryTermKind::Keyword(lower)
            };

            parsed.terms.push(QueryTerm {
                negated,
                kind: term_kind,
            });
        }
        parsed
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    #[inline]
    pub fn needs_metadata(&self) -> bool {
        self.needs_size || self.needs_mtime
    }

    #[inline]
    pub fn has_path_terms(&self) -> bool {
        self.has_path_terms
    }

    /// Returns `false` if any non-negated `PathFragment` explicitly targets a different drive letter
    /// (e.g. `d:\mytools` skips `C:` and `E:` volumes completely in O(1)).
    pub fn allows_drive(&self, drive_letter: char) -> bool {
        for term in &self.terms {
            if term.negated {
                continue;
            }
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                let b = frag.as_bytes();
                if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                    if !drive_letter.eq_ignore_ascii_case(&(b[0] as char)) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Returns `true` if `dir_path` (checked as both `dir_path` and `dir_path\`) already hits
    /// a non-wildcard negated path term (e.g. `!path:node_modules` or `!\.git\`), allowing all
    /// children inside this directory to be rejected in O(1).
    pub fn dir_rejected_by_negated_path(&self, dir_path: &str) -> bool {
        let mut dir_with_slash: Option<String> = None;
        for term in &self.terms {
            if !term.negated {
                continue;
            }
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                if frag.contains('*') || frag.contains('?') {
                    continue;
                }
                let candidate = if frag.ends_with('\\') {
                    dir_with_slash.get_or_insert_with(|| {
                        let mut s = String::with_capacity(dir_path.len() + 1);
                        s.push_str(dir_path);
                        if !dir_path.ends_with('\\') {
                            s.push('\\');
                        }
                        s
                    })
                } else {
                    dir_path
                };
                if match_path_fragment_ranges(candidate, frag).is_some() {
                    return true;
                }
            }
        }
        false
    }

    /// Returns a bitmask of non-negated `PathFragment` term indices (up to 64 terms) that are NOT yet
    /// satisfied by `dir_path` alone (`0` means every positive path term is already satisfied).
    pub fn dir_unsatisfied_positive_path_mask(&self, dir_path: &str) -> u64 {
        let mut mask = 0u64;
        let mut dir_with_slash: Option<String> = None;
        for (idx, term) in self.terms.iter().enumerate() {
            if term.negated || idx >= 64 {
                continue;
            }
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                let candidate = if frag.ends_with('\\') {
                    dir_with_slash.get_or_insert_with(|| {
                        let mut s = String::with_capacity(dir_path.len() + 1);
                        s.push_str(dir_path);
                        if !dir_path.ends_with('\\') {
                            s.push('\\');
                        }
                        s
                    })
                } else {
                    dir_path
                };
                if match_path_fragment_ranges(candidate, frag).is_none() {
                    mask |= 1u64 << idx;
                }
            }
        }
        mask
    }

    /// Fast zero-allocation check used when `unsatisfied_mask != 0`:
    /// returns `false` if appending `\name` could mathematically NEVER satisfy any unsatisfied
    /// positive path term, pruning >99% of sibling files without allocating full paths.
    #[inline]
    pub fn can_name_complete_path_terms(
        &self,
        unsatisfied_mask: u64,
        name_orig: &str,
        name_lower: &str,
        pinyin_initials: &str,
        letter_mask: u32,
    ) -> bool {
        if unsatisfied_mask == 0 {
            return true;
        }
        for (idx, term) in self.terms.iter().enumerate() {
            if idx >= 64 || (unsatisfied_mask & (1u64 << idx)) == 0 {
                continue;
            }
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                if frag.contains('*') || frag.contains('?') {
                    continue;
                }
                // Trailing backslash means the match must end inside `dir_path\`, so `name` alone cannot complete it.
                if frag.ends_with('\\') {
                    return false;
                }
                if let Some(last_seg) = frag.rsplit('\\').find(|s| !s.is_empty()) {
                    // A drive prefix like `d:` can only match the root drive in `dir_path`, never `name`.
                    let lb = last_seg.as_bytes();
                    if lb.len() == 2 && lb[0].is_ascii_alphabetic() && lb[1] == b':' {
                        return false;
                    }
                    if fast_match_token(name_orig, name_lower, pinyin_initials, letter_mask, last_seg)
                        .is_none()
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Returns `true` if any unsatisfied positive path term in `unsatisfied_mask` ends with `\`
    /// or is drive-only (`d:`), meaning NO child file inside this directory can ever match.
    pub fn dir_cannot_match_any_child(&self, unsatisfied_mask: u64) -> bool {
        if unsatisfied_mask == 0 {
            return false;
        }
        for (idx, term) in self.terms.iter().enumerate() {
            if idx >= 64 || (unsatisfied_mask & (1u64 << idx)) == 0 {
                continue;
            }
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                if frag.contains('*') || frag.contains('?') {
                    continue;
                }
                if frag.ends_with('\\') {
                    return true;
                }
                let fb = frag.as_bytes();
                if fb.len() == 2 && fb[0].is_ascii_alphabetic() && fb[1] == b':' {
                    return true;
                }
            }
        }
        false
    }

    /// Zero-allocation fast-path name filter using pre-lowercased filename & pre-computed pinyin metadata.
    /// Does NOT compute highlight ranges (call `compute_result_highlights` only for the final top results!).
    #[inline]
    pub fn fast_match_name_stage(
        &self,
        name_orig: &str,
        name_lower: &str,
        pinyin_initials: &str,
        letter_mask: u32,
        is_dir: bool,
    ) -> Option<u32> {
        let mut total_score = 0u32;

        for term in &self.terms {
            match &term.kind {
                QueryTermKind::Kind(k) => {
                    let hit = match k {
                        EntryKindFilter::DirOnly => is_dir,
                        EntryKindFilter::FileOnly => !is_dir,
                    };
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 20;
                }
                QueryTermKind::Extensions(exts) => {
                    let file_ext = if is_dir {
                        None
                    } else {
                        name_lower.rsplit_once('.').map(|(_, e)| e)
                    };
                    let hit = file_ext.is_some_and(|fe| exts.iter().any(|e| e == fe));
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 60;
                }
                QueryTermKind::Wildcard(pat) => {
                    let hit = wildcard_match_ci(pat, name_lower);
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 220;
                }
                QueryTermKind::Keyword(kw) => {
                    let m = fast_match_token(name_orig, name_lower, pinyin_initials, letter_mask, kw);
                    if term.negated {
                        if m.is_some() {
                            return None;
                        }
                    } else {
                        let sc = m?;
                        total_score = total_score.saturating_add(sc);
                    }
                }
                QueryTermKind::PathFragment(_)
                | QueryTermKind::Size(_)
                | QueryTermKind::DateModified(_) => {}
            }
        }

        Some(total_score)
    }

    /// Computes UTF-8 byte highlight ranges for both `name` and `parent_dir` (called only for top displayed rows).
    pub fn compute_result_highlights(
        &self,
        full_path: &str,
        parent_dir: &str,
        name: &str,
    ) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
        let mut name_hl: Vec<(usize, usize)> = Vec::new();
        let mut path_hl: Vec<(usize, usize)> = Vec::new();

        let parent_len = parent_dir.len().min(full_path.len());
        let name_offset = if full_path.ends_with(name) {
            full_path.len() - name.len()
        } else {
            full_path.len()
        };

        for term in &self.terms {
            if term.negated {
                continue;
            }
            match &term.kind {
                QueryTermKind::Keyword(kw) => {
                    if let Some((_, mut ranges)) = match_token_with_pinyin(name, kw) {
                        name_hl.append(&mut ranges);
                    }
                }
                QueryTermKind::PathFragment(frag) => {
                    if let Some(ranges) = match_path_fragment_ranges(full_path, frag) {
                        for (b0, b1) in ranges {
                            // Portion overlapping `parent_dir`
                            let p0 = b0.min(parent_len);
                            let p1 = b1.min(parent_len);
                            if p0 < p1
                                && parent_dir.is_char_boundary(p0)
                                && parent_dir.is_char_boundary(p1)
                            {
                                path_hl.push((p0, p1));
                            }
                            // Portion overlapping `name`
                            if b1 > name_offset && name_offset < full_path.len() {
                                let n0 = b0.saturating_sub(name_offset).min(name.len());
                                let n1 = b1.saturating_sub(name_offset).min(name.len());
                                if n0 < n1 && name.is_char_boundary(n0) && name.is_char_boundary(n1)
                                {
                                    name_hl.push((n0, n1));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        (merge_ranges(name_hl), merge_ranges(path_hl))
    }

    /// Evaluates fast non-metadata terms (name, extension, wildcard, kind, keyword/pinyin)
    /// WITHOUT requiring full path construction unless a `PathFragment` term exists.
    /// Returns `Some((score, filename_highlight_ranges))`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn match_name_stage(
        &self,
        name: &str,
        is_dir: bool,
    ) -> Option<(u32, Vec<(usize, usize)>)> {
        let mut total_score = 0u32;
        let mut highlights: Vec<(usize, usize)> = Vec::new();

        for term in &self.terms {
            match &term.kind {
                QueryTermKind::Kind(k) => {
                    let hit = match k {
                        EntryKindFilter::DirOnly => is_dir,
                        EntryKindFilter::FileOnly => !is_dir,
                    };
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 20;
                }
                QueryTermKind::Extensions(exts) => {
                    let file_ext = if is_dir {
                        None
                    } else {
                        name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())
                    };
                    let hit = file_ext
                        .as_deref()
                        .is_some_and(|fe| exts.iter().any(|e| e == fe));
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 60;
                }
                QueryTermKind::Wildcard(pat) => {
                    let hit = wildcard_match_ci(pat, &name.to_lowercase());
                    if hit == term.negated {
                        return None;
                    }
                    total_score += 220;
                }
                QueryTermKind::Keyword(kw) => {
                    let m = match_token_with_pinyin(name, kw);
                    if term.negated {
                        if m.is_some() {
                            return None;
                        }
                    } else {
                        let (sc, mut ranges) = m?;
                        total_score = total_score.saturating_add(sc);
                        highlights.append(&mut ranges);
                    }
                }
                QueryTermKind::PathFragment(_)
                | QueryTermKind::Size(_)
                | QueryTermKind::DateModified(_) => {}
            }
        }

        Some((total_score, merge_ranges(highlights)))
    }

    /// Evaluates `PathFragment` terms against the reconstructed full path (e.g. `D:\Work\Report.pdf`),
    /// supporting literal substrings, wildcards, and Chinese Pinyin path-segment matching.
    pub fn match_path_stage(&self, full_path: &str) -> bool {
        for term in &self.terms {
            if let QueryTermKind::PathFragment(frag) = &term.kind {
                let hit = match_path_fragment_ranges(full_path, frag).is_some();
                if hit == term.negated {
                    return false;
                }
            }
        }
        true
    }

    /// Evaluates `size:` and `dm:` metadata filters once `size_bytes` and `mtime_unix_secs` are fetched.
    pub fn match_metadata_stage(
        &self,
        size_bytes: Option<u64>,
        mtime_unix_secs: Option<u64>,
    ) -> bool {
        for term in &self.terms {
            match term.kind {
                QueryTermKind::Size(rf) => {
                    let hit = size_bytes.is_some_and(|sz| rf.matches(sz));
                    if hit == term.negated {
                        return false;
                    }
                }
                QueryTermKind::DateModified(rf) => {
                    let hit = mtime_unix_secs.is_some_and(|ts| rf.matches(ts));
                    if hit == term.negated {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }
}

fn split_path_segments_with_offsets(path: &str) -> Vec<(usize, usize, &str)> {
    let mut segs = Vec::with_capacity(8);
    let mut start = 0usize;
    for (i, ch) in path.char_indices() {
        if ch == '\\' || ch == '/' {
            if i > start {
                segs.push((start, i, &path[start..i]));
            }
            start = i + ch.len_utf8();
        }
    }
    if start < path.len() {
        segs.push((start, path.len(), &path[start..]));
    }
    segs
}

/// Matches a lowercase normalized path fragment against `full_path`, supporting:
/// 1. Wildcard patterns (`*` / `?`)
/// 2. Case-insensitive literal substring matches
/// 3. Chinese full-pinyin & initials matching across path segments (e.g. `path:xz`, `d:\xm\wd`)
///
/// Returns `Some(byte_ranges_in_full_path)` when matched.
fn match_path_fragment_ranges(full_path: &str, frag: &str) -> Option<Vec<(usize, usize)>> {
    if frag.is_empty() {
        return Some(Vec::new());
    }
    let path_lower = full_path.replace('/', "\\").to_lowercase();

    // 1. Wildcard path pattern (independently wrap leading/trailing `*` unless drive-anchored)
    if frag.contains('*') || frag.contains('?') {
        let drive_anchored = frag.as_bytes().len() >= 2
            && frag.as_bytes()[0].is_ascii_alphabetic()
            && frag.as_bytes()[1] == b':';
        let need_lead = !frag.starts_with('*') && !drive_anchored;
        let need_trail = !frag.ends_with('*');
        let hit = if !need_lead && !need_trail {
            wildcard_match_ci(frag, &path_lower)
        } else {
            let mut pat = String::with_capacity(frag.len() + 2);
            if need_lead {
                pat.push('*');
            }
            pat.push_str(frag);
            if need_trail {
                pat.push('*');
            }
            wildcard_match_ci(&pat, &path_lower)
        };
        return hit.then(Vec::new);
    }

    // 2. Fast literal case-insensitive substring match
    if let Some(pos) = path_lower.find(frag) {
        let range = map_lower_span_to_original(full_path, &path_lower, pos, frag.len());
        return Some(vec![range]);
    }

    // 3. Chinese Pinyin path-segment matching
    if !frag.is_ascii() || !contains_cjk(full_path) {
        return None;
    }

    let path_segs = split_path_segments_with_offsets(full_path);
    let frag_parts: Vec<&str> = frag.split('\\').filter(|s| !s.is_empty()).collect();
    if frag_parts.is_empty() || path_segs.is_empty() || frag_parts.len() > path_segs.len() {
        return None;
    }

    let trailing_slash = frag.ends_with('\\');
    let anchored_drive = frag.as_bytes().len() >= 2
        && frag.as_bytes()[0].is_ascii_alphabetic()
        && frag.as_bytes()[1] == b':';

    let max_start = if anchored_drive {
        0
    } else {
        path_segs.len() - frag_parts.len()
    };

    for start in 0..=max_start {
        if trailing_slash
            && start + frag_parts.len() == path_segs.len()
            && !full_path.ends_with(['\\', '/'])
        {
            continue;
        }
        let mut ranges = Vec::with_capacity(frag_parts.len());
        let mut all_ok = true;
        for (j, fp) in frag_parts.iter().enumerate() {
            let (seg_start, _, seg_text) = path_segs[start + j];
            if let Some((_, seg_ranges)) = match_token_with_pinyin(seg_text, fp) {
                for (r0, r1) in seg_ranges {
                    ranges.push((seg_start + r0, seg_start + r1));
                }
            } else {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            return Some(ranges);
        }
    }

    None
}

fn tokenize_query(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn merge_ranges(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn parse_size_filter(spec: &str) -> Option<RangeFilter> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((a, b)) = s.split_once("..") {
        let lo = parse_size_bytes(a)?;
        let hi = parse_size_bytes(b)?;
        return Some(RangeFilter::Between(lo.min(hi), lo.max(hi)));
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return Some(RangeFilter::Ge(parse_size_bytes(rest)?));
    }
    if let Some(rest) = s.strip_prefix("<=") {
        return Some(RangeFilter::Le(parse_size_bytes(rest)?));
    }
    if let Some(rest) = s.strip_prefix('>') {
        return Some(RangeFilter::Gt(parse_size_bytes(rest)?));
    }
    if let Some(rest) = s.strip_prefix('<') {
        return Some(RangeFilter::Lt(parse_size_bytes(rest)?));
    }
    match s {
        "empty" => Some(RangeFilter::Eq(0)),
        "tiny" => Some(RangeFilter::Between(1, 10 * 1024)),
        "small" => Some(RangeFilter::Between(10 * 1024, 100 * 1024)),
        "medium" => Some(RangeFilter::Between(100 * 1024, 1024 * 1024)),
        "large" => Some(RangeFilter::Between(1024 * 1024, 16 * 1024 * 1024)),
        "huge" => Some(RangeFilter::Ge(16 * 1024 * 1024)),
        _ => Some(RangeFilter::Eq(parse_size_bytes(s)?)),
    }
}

fn parse_size_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let split = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..split].parse().ok()?;
    if !num.is_finite() || num < 0.0 {
        return None;
    }
    let unit = s[split..].trim();
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((num * mult).round() as u64)
}

fn parse_dm_filter(spec: &str, now_unix_secs: i64, tz_offset_secs: i64) -> Option<RangeFilter> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    let day = 86_400i64;
    let local_now = now_unix_secs.saturating_add(tz_offset_secs);
    let today_start = local_now.div_euclid(day) * day - tz_offset_secs;
    let today_end = today_start + day - 1;

    match s {
        "today" => {
            return Some(RangeFilter::Between(
                today_start.max(0) as u64,
                today_end.max(0) as u64,
            ))
        }
        "yesterday" => {
            let y0 = (today_start - day).max(0) as u64;
            let y1 = (today_start - 1).max(0) as u64;
            return Some(RangeFilter::Between(y0, y1));
        }
        "thisweek" | "pastweek" => {
            let w0 = (today_start - 6 * day).max(0) as u64;
            return Some(RangeFilter::Ge(w0));
        }
        "thismonth" | "pastmonth" => {
            let m0 = (today_start - 30 * day).max(0) as u64;
            return Some(RangeFilter::Ge(m0));
        }
        "thisyear" | "pastyear" => {
            let y0 = (today_start - 365 * day).max(0) as u64;
            return Some(RangeFilter::Ge(y0));
        }
        _ => {}
    }

    let shift_day = |(d0, d1): (u64, u64)| -> (u64, u64) {
        let s0 = (d0 as i64 - tz_offset_secs).max(0) as u64;
        let s1 = (d1 as i64 - tz_offset_secs).max(0) as u64;
        (s0, s1)
    };

    if let Some((a, b)) = s.split_once("..") {
        let (a0, a1) = shift_day(parse_ymd_day_bounds(a)?);
        let (b0, b1) = shift_day(parse_ymd_day_bounds(b)?);
        return Some(RangeFilter::Between(a0.min(b0), a1.max(b1)));
    }
    if let Some(rest) = s.strip_prefix(">=") {
        let (d0, _) = shift_day(parse_ymd_day_bounds(rest)?);
        return Some(RangeFilter::Ge(d0));
    }
    if let Some(rest) = s.strip_prefix("<=") {
        let (_, d1) = shift_day(parse_ymd_day_bounds(rest)?);
        return Some(RangeFilter::Le(d1));
    }
    if let Some(rest) = s.strip_prefix('>') {
        let (_, d1) = shift_day(parse_ymd_day_bounds(rest)?);
        return Some(RangeFilter::Gt(d1));
    }
    if let Some(rest) = s.strip_prefix('<') {
        let (d0, _) = shift_day(parse_ymd_day_bounds(rest)?);
        return Some(RangeFilter::Lt(d0));
    }

    let (d0, d1) = shift_day(parse_ymd_day_bounds(s)?);
    Some(RangeFilter::Between(d0, d1))
}

/// Parses `YYYY-MM-DD` (or `YYYY/MM/DD`) into `(day_start_unix, day_end_unix)`.
fn parse_ymd_day_bounds(raw: &str) -> Option<(u64, u64)> {
    let mut parts = raw.trim().split(['-', '/']);
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1970..=2199).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant civil-from-days inverse algorithm (UTC days since 1970-01-01).
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj.rem_euclid(400);
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < 0 {
        return None;
    }
    let start = (days as u64) * 86_400;
    Some((start, start + 86_399))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_everything_syntax() {
        let now = 1_775_000_000i64; // 2026-04-01
        let q = ParsedQuery::parse("bj ext:pdf;md !draft", now);
        assert!(!q.needs_metadata());
        assert!(q.match_name_stage("项目笔记.md", false).is_some());
        assert!(q.match_name_stage("笔记_draft.md", false).is_none());
        assert!(q.match_name_stage("项目笔记.txt", false).is_none());
        assert!(q.match_name_stage("笔记", true).is_none());

        let q_dir = ParsedQuery::parse("dir: 桌面", now);
        assert!(q_dir.match_name_stage("桌面收纳", true).is_some());
        assert!(q_dir.match_name_stage("桌面收纳.txt", false).is_none());

        let q_wild = ParsedQuery::parse("*.png", now);
        assert!(q_wild.match_name_stage("screenshot.PNG", false).is_some());
        assert!(q_wild.match_name_stage("screenshot.jpg", false).is_none());

        let q_path = ParsedQuery::parse(r"work\2026 report", now);
        assert!(q_path.match_name_stage("report.docx", false).is_some());
        assert!(q_path.match_path_stage(r"D:\Work\2026\report.docx"));
        assert!(!q_path.match_path_stage(r"D:\Personal\report.docx"));
    }

    #[test]
    fn size_and_dm_filters_evaluate_accurately() {
        let now = 1_775_044_800i64; // 2026-04-01 12:00:00 UTC
        let q = ParsedQuery::parse("size:>10mb dm:today", now);
        assert!(q.needs_metadata());
        assert!(q.match_metadata_stage(Some(12 * 1024 * 1024), Some(now as u64)));
        assert!(!q.match_metadata_stage(Some(5 * 1024 * 1024), Some(now as u64)));
        assert!(!q.match_metadata_stage(
            Some(12 * 1024 * 1024),
            Some((now - 100_000) as u64)
        ));

        let q_date = ParsedQuery::parse("dm:2026-04-01", now);
        assert!(q_date.match_metadata_stage(None, Some(now as u64)));
    }

    #[test]
    fn path_prefix_pinyin_pruning_and_second_line_highlights() {
        let now = 1_775_000_000i64;

        // `path:` + `!path:` + drive pruning
        let q = ParsedQuery::parse(r"d:\mytools !path:backup", now);
        assert!(q.has_path_terms());
        assert!(q.allows_drive('D'));
        assert!(!q.allows_drive('C'));
        assert!(q.match_path_stage(r"D:\MyTools\PrettyWindows.exe"));
        assert!(!q.match_path_stage(r"D:\MyTools\backup\PrettyWindows.exe"));
        assert!(q.dir_rejected_by_negated_path(r"D:\MyTools\backup"));
        assert!(!q.dir_rejected_by_negated_path(r"D:\MyTools"));

        // Pinyin path matching (`path:xz`, `d:\xm\wd`) and second-line highlights
        let q_py = ParsedQuery::parse("path:xz report", now);
        let full = r"D:\下载\2026\report.pdf";
        assert!(q_py.match_path_stage(full));
        let (name_hl, path_hl) = q_py.compute_result_highlights(full, r"D:\下载\2026", "report.pdf");
        assert_eq!(name_hl, vec![(0, 6)]);
        assert_eq!(path_hl.len(), 1);
        assert_eq!(&r"D:\下载\2026"[path_hl[0].0..path_hl[0].1], "下载");

        let q_multi_py = ParsedQuery::parse(r"d:\xm\wd", now);
        assert!(q_multi_py.match_path_stage(r"D:\项目\文档\计划.docx"));
        assert!(!q_multi_py.match_path_stage(r"C:\项目\文档\计划.docx"));
        let (_, path_hl2) = q_multi_py.compute_result_highlights(
            r"D:\项目\文档\计划.docx",
            r"D:\项目\文档",
            "计划.docx",
        );
        assert_eq!(path_hl2.len(), 3);

        // Multiple positive path terms with unsatisfied mask pruning
        let q_two = ParsedQuery::parse("path:work path:report", now);
        let mask = q_two.dir_unsatisfied_positive_path_mask(r"D:\Work");
        assert_ne!(mask, 0);
        let r_mask = super::super::pinyin::compute_pinyin_letter_mask("report.pdf");
        let n_mask = super::super::pinyin::compute_pinyin_letter_mask("notes.txt");
        assert!(q_two.can_name_complete_path_terms(mask, "report.pdf", "report.pdf", "", r_mask));
        assert!(!q_two.can_name_complete_path_terms(mask, "notes.txt", "notes.txt", "", n_mask));

        // Single-sided wildcard path queries (`src\main*`, `*work\report`, `work\2026\*`)
        let q_wc1 = ParsedQuery::parse(r"src\main*", now);
        assert!(q_wc1.match_path_stage(r"D:\proj\src\main.rs"));
        let q_wc2 = ParsedQuery::parse(r"work\2026\*", now);
        assert!(q_wc2.match_path_stage(r"D:\Work\2026\report.pdf"));
        let q_wc3 = ParsedQuery::parse(r"*work\report", now);
        assert!(q_wc3.match_path_stage(r"D:\Work\report.pdf"));

        // Polyphone fast pre-filter must NOT drop secondary initials (`重庆 cq`, `乐谱 yp`, `行业 hy`, `会计 kj`)
        for (name, tok) in [("重庆.docx", "cq"), ("乐谱.pdf", "yp"), ("行业报告.pdf", "hy"), ("会计.xlsx", "kj")] {
            let nl = name.to_lowercase();
            let ini = super::super::pinyin::compute_pinyin_initials(name);
            let lm = super::super::pinyin::compute_pinyin_letter_mask(name);
            let qp = ParsedQuery::parse(tok, now);
            assert!(qp.fast_match_name_stage(name, &nl, &ini, lm, false).is_some(), "{tok} should match {name}");
        }

        // Local timezone + reversed date range endpoints
        let tz8 = 8 * 3600;
        let q_rev = ParsedQuery::parse_with_tz("dm:2026-04-10..2026-04-01", now, tz8);
        let (apr1_start, _) = parse_ymd_day_bounds("2026-04-01").unwrap();
        let (_, apr10_end) = parse_ymd_day_bounds("2026-04-10").unwrap();
        assert!(q_rev.match_metadata_stage(None, Some((apr1_start as i64 - tz8) as u64)));
        assert!(q_rev.match_metadata_stage(None, Some((apr10_end as i64 - tz8) as u64)));

        // Path fragment spanning parent_dir and filename highlights both lines
        let q_span = ParsedQuery::parse(r"src\main", now);
        let (nh, ph) =
            q_span.compute_result_highlights(r"D:\proj\src\main.rs", r"D:\proj\src", "main.rs");
        assert_eq!(&"main.rs"[nh[0].0..nh[0].1], "main");
        assert_eq!(&r"D:\proj\src"[ph[0].0..ph[0].1], "src");
    }
}
