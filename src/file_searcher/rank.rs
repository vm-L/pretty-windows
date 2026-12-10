//! Result model and deterministic ranking:
//! 1. Matching pinned items first
//! 2. Pure cumulative operation count descending (no time decay)
//! 3. Match quality score descending
//! 4. Shorter filename / lexical path tie-break

use std::cmp::Ordering;

/// Ranked search result item rendered in the Spotlight list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResultItem {
    pub path: String,
    pub name: String,
    pub parent_dir: String,
    pub is_dir: bool,
    pub pinned: bool,
    pub usage_count: u64,
    pub match_score: u32,
    /// UTF-8 byte ranges in `name` to highlight in accent color.
    pub highlight_ranges: Vec<(usize, usize)>,
    /// UTF-8 byte ranges in `parent_dir` to highlight in accent color (when path filters match).
    pub path_highlight_ranges: Vec<(usize, usize)>,
}

impl SearchResultItem {
    /// Splits a full Windows path into `(parent_dir, name)`.
    pub fn split_path(full_path: &str) -> (String, String) {
        let trimmed = full_path.trim_end_matches(['\\', '/']);
        if let Some(pos) = trimmed.rfind(['\\', '/']) {
            let parent = if pos <= 2 && trimmed.as_bytes().get(1) == Some(&b':') {
                format!("{}\\", &trimmed[..pos])
            } else {
                trimmed[..pos].to_string()
            };
            let name = trimmed[pos + 1..].to_string();
            (parent, name)
        } else {
            (String::new(), trimmed.to_string())
        }
    }
}

/// Sorts results in-place using the agreed strict priority order:
/// ① Pinned → ② Pure cumulative usage count DESC → ③ Match quality DESC → ④ Shorter name / lexical path.
pub fn sort_search_results(items: &mut [SearchResultItem]) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.usage_count.cmp(&a.usage_count))
            .then_with(|| b.match_score.cmp(&a.match_score))
            .then_with(|| a.name.len().cmp(&b.name.len()))
            .then_with(|| {
                let cmp = a.name.to_lowercase().cmp(&b.name.to_lowercase());
                if cmp == Ordering::Equal {
                    a.path.cmp(&b.path)
                } else {
                    cmp
                }
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, pinned: bool, usage: u64, score: u32) -> SearchResultItem {
        SearchResultItem {
            path: format!(r"C:\Work\{name}"),
            name: name.into(),
            parent_dir: r"C:\Work".into(),
            is_dir: false,
            pinned,
            usage_count: usage,
            match_score: score,
            highlight_ranges: Vec::new(),
            path_highlight_ranges: Vec::new(),
        }
    }

    #[test]
    fn ranks_pinned_then_pure_frequency_then_match_score() {
        let mut items = vec![
            item("exact_match.txt", false, 0, 1000),
            item("frequent.txt", false, 15, 500),
            item("pinned_low.txt", true, 1, 400),
            item("pinned_high.txt", true, 8, 300),
            item("mid_freq.txt", false, 4, 900),
        ];
        sort_search_results(&mut items);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "pinned_high.txt",
                "pinned_low.txt",
                "frequent.txt",
                "mid_freq.txt",
                "exact_match.txt"
            ]
        );
    }
}
