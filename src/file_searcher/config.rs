//! Configuration persistence (`FileSearcher.toml`), ignore file path, and Tray submenu actions.

use super::ignore::DEFAULT_IGNORE_CONTENT;
use crate::ui::floating::layout::HotkeySpec;
use std::collections::HashMap;
use std::path::PathBuf;

/// Actions exposed in the `文件搜索` cascading submenu under the system tray.
/// Strict top-to-bottom order: 启用文件搜索 | --- | 呼出快捷键 | 排除规则 | 帮助.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSearcherTrayAction {
    ToggleEnabled,
    Hotkey,
    ExcludeRules,
    Help,
}

impl FileSearcherTrayAction {
    pub const ALL: [Self; 4] = [
        Self::ToggleEnabled,
        Self::Hotkey,
        Self::ExcludeRules,
        Self::Help,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ToggleEnabled => "启用文件搜索",
            Self::Hotkey => "热键",
            Self::ExcludeRules => "排除规则",
            Self::Help => "帮助",
        }
    }

    pub const fn to_u8(self) -> u8 {
        match self {
            Self::ToggleEnabled => 0,
            Self::Hotkey => 1,
            Self::ExcludeRules => 2,
            Self::Help => 3,
        }
    }

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::ToggleEnabled),
            1 => Some(Self::Hotkey),
            2 => Some(Self::ExcludeRules),
            3 => Some(Self::Help),
            _ => None,
        }
    }
}

/// Persisted `FileSearcher` state (`FileSearcher.toml`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearcherConfig {
    pub enabled: bool,
    pub hotkey: HotkeySpec,
    /// Ordered list of pinned file/folder paths (original display casing).
    pub pinned: Vec<String>,
    /// Cumulative operation count keyed by lowercased normalized path.
    pub usage_counts: HashMap<String, u64>,
}

impl Default for FileSearcherConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: HotkeySpec::default_file_search(),
            pinned: Vec::new(),
            usage_counts: HashMap::new(),
        }
    }
}

/// Normalizes a Windows path for case-insensitive map/set lookup.
#[inline]
pub fn normalize_path_key(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

impl FileSearcherConfig {
    pub fn config_path() -> PathBuf {
        let mut p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
        p.set_file_name("FileSearcher.toml");
        p
    }

    pub fn ignore_path() -> PathBuf {
        let mut p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
        p.set_file_name("FileSearcher.ignore");
        p
    }

    /// Ensures `FileSearcher.ignore` exists on disk with default rules if missing.
    pub fn ensure_ignore_file() -> PathBuf {
        let path = Self::ignore_path();
        if !path.exists() {
            let _ = std::fs::write(&path, DEFAULT_IGNORE_CONTENT);
        }
        path
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(content) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::parse_toml(&content)
    }

    pub fn save(&self) {
        let path = Self::config_path();
        let content = self.to_toml();
        let tmp = path.with_extension("toml.tmp");
        if std::fs::write(&tmp, &content).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, &content);
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::write(&path, &content);
        }
    }

    pub fn is_pinned(&self, path: &str) -> bool {
        let key = normalize_path_key(path);
        self.pinned.iter().any(|p| normalize_path_key(p) == key)
    }

    /// Toggles pin state for `path`, returning the new pinned state (`true` = pinned).
    pub fn toggle_pin(&mut self, path: &str) -> bool {
        let key = normalize_path_key(path);
        if let Some(pos) = self.pinned.iter().position(|p| normalize_path_key(p) == key) {
            self.pinned.remove(pos);
            false
        } else {
            self.pinned.push(path.to_string());
            true
        }
    }

    /// Increments the pure cumulative usage counter for `path` (no time decay).
    pub fn record_usage(&mut self, path: &str) {
        let key = normalize_path_key(path);
        if key.is_empty() {
            return;
        }
        let entry = self.usage_counts.entry(key).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    pub fn usage_count(&self, path: &str) -> u64 {
        let key = normalize_path_key(path);
        self.usage_counts.get(&key).copied().unwrap_or(0)
    }

    pub fn parse_toml(content: &str) -> Self {
        let mut cfg = Self::default();
        let mut section = String::new();

        for raw in content.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = split_kv(line) else {
                continue;
            };
            match section.as_str() {
                "" => match k {
                    "enabled" => cfg.enabled = v == "true",
                    "hotkey" => {
                        if let Some(unq) = unquote_toml_str(v) {
                            if let Some(spec) = HotkeySpec::parse(&unq) {
                                cfg.hotkey = spec;
                            }
                        }
                    }
                    _ => {}
                },
                "pinned" => {
                    if let Some(path) = unquote_toml_str(v) {
                        if !path.is_empty() && !cfg.is_pinned(&path) {
                            cfg.pinned.push(path);
                        }
                    }
                }
                "usage" => {
                    if let (Some(path), Ok(cnt)) = (unquote_toml_str(k), v.parse::<u64>()) {
                        let key = normalize_path_key(&path);
                        if !key.is_empty() && cnt > 0 {
                            cfg.usage_counts.insert(key, cnt);
                        }
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str("# FileSearcher configuration\n");
        out.push_str(&format!("enabled = {}\n", self.enabled));
        out.push_str(&format!(
            "hotkey = \"{}\"\n",
            escape_toml_str(&self.hotkey.format())
        ));

        if !self.pinned.is_empty() {
            out.push_str("\n[pinned]\n");
            for (i, path) in self.pinned.iter().enumerate() {
                out.push_str(&format!("p{} = \"{}\"\n", i, escape_toml_str(path)));
            }
        }

        if !self.usage_counts.is_empty() {
            out.push_str("\n[usage]\n");
            let mut entries: Vec<(&String, &u64)> = self
                .usage_counts
                .iter()
                .filter(|(_, &c)| c > 0)
                .collect();
            // Sort by count DESC then path ASC for deterministic diffs and cap at 4096 entries.
            entries.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            entries.truncate(4096);
            for (path, count) in entries {
                out.push_str(&format!("\"{}\" = {}\n", escape_toml_str(path), count));
            }
        }
        out
    }
}

fn split_kv(line: &str) -> Option<(&str, &str)> {
    // Handle quoted keys in `[usage]` that may themselves contain `=`.
    if line.starts_with('"') {
        let bytes = line.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                let rest = line[i + 1..].trim_start();
                let val = rest.strip_prefix('=')?.trim();
                return Some((&line[..=i], val));
            }
            i += 1;
        }
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn unquote_toml_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() < 2 || !trimmed.starts_with('"') || !trimmed.ends_with('"') {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_with_windows_paths_and_equals() {
        let mut cfg = FileSearcherConfig::default();
        cfg.enabled = true;
        cfg.hotkey = HotkeySpec::parse("Ctrl+Shift+F").unwrap();
        cfg.toggle_pin(r"C:\Users\Alice\文档\2026=计划.docx");
        cfg.record_usage(r"C:\Users\Alice\文档\2026=计划.docx");
        cfg.record_usage(r"C:\Users\Alice\文档\2026=计划.docx");
        cfg.record_usage(r"D:\Tools\app.exe");

        let serialized = cfg.to_toml();
        let parsed = FileSearcherConfig::parse_toml(&serialized);
        assert_eq!(parsed.enabled, true);
        assert_eq!(parsed.hotkey.format(), "Ctrl+Shift+F");
        assert!(parsed.is_pinned(r"c:\users\alice\文档\2026=计划.docx"));
        assert_eq!(parsed.usage_count(r"C:\Users\Alice\文档\2026=计划.docx"), 2);
        assert_eq!(parsed.usage_count(r"D:\Tools\app.exe"), 1);
    }

    #[test]
    fn tray_action_order_matches_spec() {
        assert_eq!(
            FileSearcherTrayAction::ALL.map(FileSearcherTrayAction::label),
            ["启用文件搜索", "热键", "排除规则", "帮助"]
        );
    }
}
