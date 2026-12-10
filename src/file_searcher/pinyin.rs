//! Zero-dependency Chinese full-pinyin & initials matching with highlight character spans.

use super::pinyin_table::{CHAR_TO_SYLLABLE, POLYPHONE_ALT, SYLLABLES};

/// Looks up primary and optional secondary pinyin syllables for a character.
#[inline]
pub fn char_pinyins(ch: char) -> (&'static str, Option<&'static str>) {
    let cp = ch as u32;
    if !(0x4E00..=0x9FFF).contains(&cp) {
        return ("", None);
    }
    let key = cp as u16;
    let primary = match CHAR_TO_SYLLABLE.binary_search_by_key(&key, |&(c, _)| c) {
        Ok(idx) => SYLLABLES[CHAR_TO_SYLLABLE[idx].1 as usize],
        Err(_) => return ("", None),
    };
    let alt = POLYPHONE_ALT
        .binary_search_by_key(&key, |&(c, _)| c)
        .ok()
        .map(|idx| POLYPHONE_ALT[idx].1)
        .filter(|&a| a != primary);
    (primary, alt)
}

/// Returns `true` when `haystack` contains any CJK Unified Ideograph.
#[inline]
pub fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| (0x4E00..=0x9FFF).contains(&(c as u32)))
}

/// Computes `(pinyin_initials, cjk_initial_mask)` in a single pass (returns `(String::new(), 0)`
/// with zero heap allocation for pure-ASCII filenames).
/// `cjk_initial_mask` records ONLY CJK primary (`p1[0]`) and polyphone (`p2[0]`) initials so
/// ASCII extensions like `.pdf`/`.docx` never falsely trigger full pinyin backtracking.
pub fn compute_pinyin_index(s: &str) -> (String, u32) {
    if !contains_cjk(s) {
        return (String::new(), 0);
    }
    let mut out = String::with_capacity(s.chars().count());
    let mut mask = 0u32;
    let mut last_was_sep = true;
    for ch in s.chars() {
        let (p1, p2) = char_pinyins(ch);
        if let Some(&first) = p1.as_bytes().first() {
            out.push(first as char);
            if first.is_ascii_lowercase() {
                mask |= 1u32 << (first - b'a');
            }
            if let Some(alt) = p2 {
                if let Some(&b2) = alt.as_bytes().first() {
                    if b2.is_ascii_lowercase() {
                        mask |= 1u32 << (b2 - b'a');
                    }
                }
            }
            last_was_sep = false;
        } else if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_was_sep = false;
        } else if !last_was_sep {
            out.push(' ');
            last_was_sep = true;
        }
    }
    (out, mask)
}

/// Computes compact ASCII pinyin initials for CJK characters in `s` (empty if no CJK chars).
#[cfg_attr(not(test), allow(dead_code))]
pub fn compute_pinyin_initials(s: &str) -> String {
    compute_pinyin_index(s).0
}

/// Computes a 26-bit mask of CJK primary (`p1`) and polyphone (`p2`) initial letters in `s`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn compute_pinyin_letter_mask(s: &str) -> u32 {
    compute_pinyin_index(s).1
}

/// Zero-allocation fast predicate checking whether `name_lower` + pre-computed `pinyin_initials`
/// + `cjk_initial_mask` can match lowercase `token_lower`, avoiding per-file allocations in the hot loop.
#[inline]
pub fn fast_match_token(
    name_orig: &str,
    name_lower: &str,
    pinyin_initials: &str,
    cjk_initial_mask: u32,
    token_lower: &str,
) -> Option<u32> {
    if token_lower.is_empty() {
        return Some(0);
    }
    if let Some(pos) = name_lower.find(token_lower) {
        let score = if pos == 0 {
            if name_lower.len() == token_lower.len() {
                1000
            } else {
                860
            }
        } else {
            720u32.saturating_sub(pos.min(200) as u32)
        };
        return Some(score);
    }
    if pinyin_initials.is_empty() || !token_lower.is_ascii() {
        return None;
    }
    // Fast initial substring hit without running full syllable backtracking!
    if let Some(pos) = pinyin_initials.find(token_lower) {
        return Some(if pos == 0 {
            620
        } else {
            500u32.saturating_sub(pos.min(80) as u32)
        });
    }
    // O(1) bitmask pre-filter covering BOTH primary and polyphone CJK initials (ignoring ASCII extensions!).
    let first = token_lower.as_bytes()[0];
    if first.is_ascii_lowercase() {
        if (cjk_initial_mask & (1u32 << (first - b'a'))) == 0 {
            return None;
        }
    } else {
        return None;
    }
    match_pinyin_only(name_orig, token_lower).map(|(sc, _)| sc)
}

/// Matches a lowercase ASCII/UTF-8 query token against `target` using:
/// 1. Case-insensitive direct substring match (fast path, highest score)
/// 2. Chinese full-pinyin / initial / mixed-pinyin-and-literal contiguous sequence match
///
/// Returns `Some((quality_score, matched_char_ranges))` where ranges are UTF-8 byte ranges in `target`.
pub fn match_token_with_pinyin(target: &str, token_lower: &str) -> Option<(u32, Vec<(usize, usize)>)> {
    if token_lower.is_empty() {
        return Some((0, Vec::new()));
    }

    // 1. Fast path: case-insensitive direct substring match.
    let target_lower = target.to_lowercase();
    if let Some(byte_pos) = target_lower.find(token_lower) {
        // Map matched char span safely back to original `target` byte offsets.
        let range = map_lower_span_to_original(target, &target_lower, byte_pos, token_lower.len());
        let score = if byte_pos == 0 {
            if target_lower.len() == token_lower.len() {
                1000
            } else {
                860
            }
        } else {
            720u32.saturating_sub((byte_pos.min(200)) as u32)
        };
        return Some((score, vec![range]));
    }

    match_pinyin_only(target, token_lower)
}

fn match_pinyin_only(target: &str, token_lower: &str) -> Option<(u32, Vec<(usize, usize)>)> {
    // 2. Pinyin path: only when token is pure ASCII alphanumeric and target has CJK characters.
    if !token_lower.is_ascii() || !contains_cjk(target) {
        return None;
    }

    let chars: Vec<(usize, usize, char)> = target
        .char_indices()
        .map(|(i, c)| (i, i + c.len_utf8(), c))
        .collect();
    let q = token_lower.as_bytes();

    // Try starting the contiguous pinyin/initial/literal match at each character position in `target`.
    let stride = q.len() + 1;
    let mut failed = vec![false; chars.len().saturating_mul(stride)];
    for start_ci in 0..chars.len() {
        if let Some((end_ci, full_syl_hits)) =
            match_pinyin_from(&chars, start_ci, q, 0, &mut failed, stride)
        {
            let start_byte = chars[start_ci].0;
            let end_byte = chars[end_ci - 1].1;
            let base = if start_ci == 0 { 640 } else { 520 };
            let bonus = (full_syl_hits as u32 * 25).min(120);
            let penalty = (start_ci.min(80) as u32) * 2;
            return Some((base + bonus - penalty, vec![(start_byte, end_byte)]));
        }
    }

    // 3. Initials subsequence fallback for short pure-alpha queries (e.g. `wxwj` matching `微信_文档` or `微信文件`)
    if q.len() >= 2 && q.iter().all(|b| b.is_ascii_lowercase()) {
        if let Some(ranges) = match_initials_subsequence(&chars, q) {
            return Some((360, ranges));
        }
    }

    None
}

pub(crate) fn map_lower_span_to_original(
    orig: &str,
    _lower: &str,
    lower_start: usize,
    lower_len: usize,
) -> (usize, usize) {
    let lower_end = lower_start.saturating_add(lower_len);
    let mut acc_lower = 0usize;
    let mut byte_start = 0usize;
    let mut found_start = false;
    let mut byte_end = orig.len();

    for (bi, ch) in orig.char_indices() {
        let ch_lower_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        let next_acc = acc_lower + ch_lower_len;
        if !found_start && next_acc > lower_start {
            byte_start = bi;
            found_start = true;
        }
        if found_start && next_acc >= lower_end {
            byte_end = bi + ch.len_utf8();
            break;
        }
        acc_lower = next_acc;
    }
    if !found_start {
        return (0, 0);
    }
    (byte_start, byte_end)
}

/// Recursively matches `q[qi..]` starting from `chars[ci]` with failed-state memoization.
/// Returns `Some((end_ci_exclusive, full_syllable_count))`.
fn match_pinyin_from(
    chars: &[(usize, usize, char)],
    ci: usize,
    q: &[u8],
    qi: usize,
    failed: &mut [bool],
    stride: usize,
) -> Option<(usize, usize)> {
    if qi == q.len() {
        return Some((ci, 0));
    }
    if ci >= chars.len() {
        return None;
    }
    let key = ci * stride + qi;
    if let Some(&true) = failed.get(key) {
        return None;
    }

    let ch = chars[ci].2;
    let (p1, p2) = char_pinyins(ch);
    let res = if !p1.is_empty() {
        let rest = &q[qi..];
        let mut hit = None;
        for syl in [Some(p1), p2].into_iter().flatten() {
            let sb = syl.as_bytes();
            // Case A: full syllable match
            if rest.len() >= sb.len() && &rest[..sb.len()] == sb {
                if let Some((end_ci, cnt)) =
                    match_pinyin_from(chars, ci + 1, q, qi + sb.len(), failed, stride)
                {
                    hit = Some((end_ci, cnt + 1));
                    break;
                }
            }
            // Case B: prefix of last syllable (e.g. `weix` matching `微信` where `x` is prefix of `xin`)
            if rest.len() < sb.len() && &sb[..rest.len()] == rest {
                hit = Some((ci + 1, 1));
                break;
            }
            // Case C: single initial match (only for multi-letter syllables; 1-letter `a`/`e`/`o` already covered by Case A)
            if sb.len() > 1 && rest[0] == sb[0] {
                if let Some((end_ci, cnt)) =
                    match_pinyin_from(chars, ci + 1, q, qi + 1, failed, stride)
                {
                    hit = Some((end_ci, cnt));
                    break;
                }
            }
            // Case D: zh / ch / sh two-letter initial match (e.g. `zhw` -> `中文`)
            if sb.len() > 2
                && sb[1] == b'h'
                && matches!(sb[0], b'z' | b'c' | b's')
                && rest.len() >= 2
                && rest[0] == sb[0]
                && rest[1] == b'h'
            {
                if let Some((end_ci, cnt)) =
                    match_pinyin_from(chars, ci + 1, q, qi + 2, failed, stride)
                {
                    hit = Some((end_ci, cnt));
                    break;
                }
            }
        }
        hit
    } else if ch.is_ascii() {
        if ch.to_ascii_lowercase() as u8 == q[qi] {
            match_pinyin_from(chars, ci + 1, q, qi + 1, failed, stride)
        } else {
            None
        }
    } else {
        None
    };

    if res.is_none() {
        if let Some(slot) = failed.get_mut(key) {
            *slot = true;
        }
    }
    res
}

/// Matches query letters against Chinese initials or ASCII word-start characters (allowing skipped separators).
fn match_initials_subsequence(
    chars: &[(usize, usize, char)],
    q: &[u8],
) -> Option<Vec<(usize, usize)>> {
    let mut qi = 0usize;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut prev_is_alnum = false;

    for &(b0, b1, ch) in chars {
        if qi >= q.len() {
            break;
        }
        let (p1, p2) = char_pinyins(ch);
        if !p1.is_empty() {
            let hit = p1.as_bytes()[0] == q[qi]
                || p2.is_some_and(|s| s.as_bytes().first().copied() == Some(q[qi]));
            if hit {
                push_or_merge(&mut ranges, (b0, b1));
                qi += 1;
            }
            prev_is_alnum = false;
        } else if ch.is_ascii_alphanumeric() {
            if !prev_is_alnum && ch.to_ascii_lowercase() as u8 == q[qi] {
                push_or_merge(&mut ranges, (b0, b1));
                qi += 1;
            }
            prev_is_alnum = true;
        } else {
            prev_is_alnum = false;
        }
    }

    (qi == q.len()).then_some(ranges)
}

#[inline]
fn push_or_merge(ranges: &mut Vec<(usize, usize)>, next: (usize, usize)) {
    if let Some(last) = ranges.last_mut() {
        if last.1 == next.0 {
            last.1 = next.1;
            return;
        }
    }
    ranges.push(next);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_full_pinyin_initials_and_polyphones() {
        let (s1, r1) = match_token_with_pinyin("微信文档2026.docx", "wx").unwrap();
        assert!(s1 > 0);
        assert_eq!(&"微信文档2026.docx"[r1[0].0..r1[0].1], "微信");

        let (_, r2) = match_token_with_pinyin("微信文档2026.docx", "weixin").unwrap();
        assert_eq!(&"微信文档2026.docx"[r2[0].0..r2[0].1], "微信");

        let (_, r3) = match_token_with_pinyin("项目笔记_2026.md", "biji").unwrap();
        assert_eq!(&"项目笔记_2026.md"[r3[0].0..r3[0].1], "笔记");

        let (_, r4) = match_token_with_pinyin("音乐播放器.exe", "yinyue").unwrap();
        assert_eq!(&"音乐播放器.exe"[r4[0].0..r4[0].1], "音乐");

        let (_, r5) = match_token_with_pinyin("浏览器截图.png", "llq").unwrap();
        assert_eq!(&"浏览器截图.png"[r5[0].0..r5[0].1], "浏览器");

        assert!(match_token_with_pinyin("微信文档.docx", "xyz").is_none());
    }

    #[test]
    fn matches_mixed_pinyin_and_ascii_prefix() {
        let (_, r) = match_token_with_pinyin("2026年度报告.pdf", "2026ndbg").unwrap();
        assert_eq!(&"2026年度报告.pdf"[r[0].0..r[0].1], "2026年度报告");
    }
}
