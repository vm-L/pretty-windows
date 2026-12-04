//! Configuration persistence and schema for the MonitorBar taskbar widget.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum character count stored for a user-defined device alias.
pub const MAX_DEVICE_ALIAS_CHARS: usize = 48;

/// Toggleable monitoring groups displayed in MonitorBar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum MetricItem {
    Network,
    Cpu,
    Memory,
    Gpu,
    Disk,
}

impl MetricItem {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub const ALL: [MetricItem; 5] = [
        MetricItem::Network,
        MetricItem::Memory,
        MetricItem::Cpu,
        MetricItem::Disk,
        MetricItem::Gpu,
    ];

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn label(self) -> &'static str {
        match self {
            MetricItem::Network => "网速",
            MetricItem::Cpu => "CPU",
            MetricItem::Memory => "内存",
            MetricItem::Gpu => "显卡",
            MetricItem::Disk => "硬盘",
        }
    }
}

/// Persistent user configuration for MonitorBar, stored in `MonitorBar.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorConfig {
    pub enabled: bool,
    pub locked: bool,
    pub offset_x: i32,
    pub show_network: bool,
    pub show_cpu: bool,
    pub show_memory: bool,
    pub show_gpu: bool,
    pub show_disk: bool,
    pub device_aliases: BTreeMap<String, String>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            locked: true,
            offset_x: 0,
            show_network: true,
            show_cpu: true,
            show_memory: true,
            show_gpu: true,
            show_disk: true,
            device_aliases: BTreeMap::new(),
        }
    }
}

impl MonitorConfig {
    /// Returns whether a given metric group is enabled.
    pub fn is_visible(&self, item: MetricItem) -> bool {
        match item {
            MetricItem::Network => self.show_network,
            MetricItem::Cpu => self.show_cpu,
            MetricItem::Memory => self.show_memory,
            MetricItem::Gpu => self.show_gpu,
            MetricItem::Disk => self.show_disk,
        }
    }

    /// Sets visibility for a metric group without bypassing the 1-metric minimum guard.
    fn set_visible_raw(&mut self, item: MetricItem, visible: bool) {
        match item {
            MetricItem::Network => self.show_network = visible,
            MetricItem::Cpu => self.show_cpu = visible,
            MetricItem::Memory => self.show_memory = visible,
            MetricItem::Gpu => self.show_gpu = visible,
            MetricItem::Disk => self.show_disk = visible,
        }
    }

    /// Counts currently enabled metric groups.
    pub fn enabled_metric_count(&self) -> usize {
        MetricItem::ALL
            .iter()
            .filter(|&&item| self.is_visible(item))
            .count()
    }

    /// Ensures at least one metric group remains visible (falls back to `show_network = true`).
    pub fn ensure_at_least_one_metric(&mut self) {
        if self.enabled_metric_count() == 0 {
            self.show_network = true;
        }
    }

    /// Toggles a metric group, refusing to turn off the last remaining visible metric.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn toggle_metric(&mut self, item: MetricItem) -> bool {
        if self.is_visible(item) {
            if self.enabled_metric_count() <= 1 {
                return false;
            }
            self.set_visible_raw(item, false);
        } else {
            self.set_visible_raw(item, true);
        }
        true
    }

    /// Returns the user-defined custom display name for `device_id`, if any.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn device_alias(&self, device_id: &str) -> Option<&str> {
        self.device_aliases
            .get(device_id)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Sets or clears (when blank) the custom display name for `device_id`.
    /// Returns `true` if the stored alias changed.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_device_alias(&mut self, device_id: &str, raw_alias: &str) -> bool {
        let id = device_id.trim();
        if id.is_empty() {
            return false;
        }
        let cleaned = sanitize_device_alias(raw_alias);
        if cleaned.is_empty() {
            self.device_aliases.remove(id).is_some()
        } else {
            match self.device_aliases.get(id) {
                Some(existing) if existing == &cleaned => false,
                _ => {
                    self.device_aliases.insert(id.to_string(), cleaned);
                    true
                }
            }
        }
    }
}

fn sanitize_device_alias(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
        if out.chars().count() >= MAX_DEVICE_ALIAS_CHARS {
            break;
        }
    }
    out.trim().to_string()
}

/// Returns the portable configuration path (`<exe_dir>/MonitorBar.toml`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn portable_config_path() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    exe_dir.join("MonitorBar.toml")
}

/// Loads `MonitorBar.toml`, creating defaults only when the file does not exist.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn load_or_create(path: &Path) -> MonitorConfig {
    match fs::read_to_string(path) {
        Ok(content) => parse_toml(&content),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let cfg = MonitorConfig::default();
            let _ = save_config(path, &cfg);
            cfg
        }
        Err(_) => MonitorConfig::default(),
    }
}

/// Serializes and atomically writes `MonitorBar.toml`.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn save_config(path: &Path, cfg: &MonitorConfig) -> bool {
    let mut normalized = cfg.clone();
    normalized.ensure_at_least_one_metric();
    crate::system::atomic_write_string(path, &to_toml_string(&normalized)).is_ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TomlSection {
    Root,
    DeviceAliases,
    Other,
}

/// Parses MonitorBar TOML text, falling back to defaults for missing or invalid fields.
pub fn parse_toml(input: &str) -> MonitorConfig {
    let input = input.trim_start_matches('\u{feff}');
    let mut cfg = MonitorConfig::default();
    let mut section = TomlSection::Root;

    for raw_line in input.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            section = match name {
                "device_aliases" => TomlSection::DeviceAliases,
                _ => TomlSection::Other,
            };
            continue;
        }
        let Some((key_raw, val_raw)) = split_toml_kv(line) else {
            continue;
        };
        let key = key_raw.trim();
        let val = val_raw.trim();

        match section {
            TomlSection::Root => match key {
                "enabled" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.enabled = b;
                    }
                }
                "locked" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.locked = b;
                    }
                }
                "offset_x" => {
                    if let Ok(n) = val.parse::<i32>() {
                        cfg.offset_x = n;
                    }
                }
                "show_network" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.show_network = b;
                    }
                }
                "show_cpu" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.show_cpu = b;
                    }
                }
                "show_memory" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.show_memory = b;
                    }
                }
                "show_gpu" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.show_gpu = b;
                    }
                }
                "show_disk" => {
                    if let Some(b) = parse_bool(val) {
                        cfg.show_disk = b;
                    }
                }
                _ => {}
            },
            TomlSection::DeviceAliases => {
                if let (Some(dev_id), Some(alias)) =
                    (parse_toml_key(key), parse_toml_string(val))
                {
                    let _ = cfg.set_device_alias(&dev_id, &alias);
                }
            }
            TomlSection::Other => {}
        }
    }

    cfg.ensure_at_least_one_metric();
    cfg
}

/// Formats `MonitorConfig` into clean human-readable TOML.
pub fn to_toml_string(cfg: &MonitorConfig) -> String {
    let mut normalized = cfg.clone();
    normalized.ensure_at_least_one_metric();
    let mut out = format!(
        "# MonitorBar 配置文件\n\
         enabled = {}\n\
         locked = {}\n\
         offset_x = {}\n\
         show_network = {}\n\
         show_cpu = {}\n\
         show_memory = {}\n\
         show_gpu = {}\n\
         show_disk = {}\n",
        normalized.enabled,
        normalized.locked,
        normalized.offset_x,
        normalized.show_network,
        normalized.show_cpu,
        normalized.show_memory,
        normalized.show_gpu,
        normalized.show_disk,
    );
    if !normalized.device_aliases.is_empty() {
        out.push_str("\n[device_aliases]\n");
        for (dev_id, alias) in &normalized.device_aliases {
            let cleaned = sanitize_device_alias(alias);
            if !dev_id.trim().is_empty() && !cleaned.is_empty() {
                out.push('"');
                out.push_str(&escape_toml_basic_string(dev_id.trim()));
                out.push_str("\" = \"");
                out.push_str(&escape_toml_basic_string(&cleaned));
                out.push_str("\"\n");
            }
        }
    }
    out
}

fn split_toml_kv(line: &str) -> Option<(&str, &str)> {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_basic {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_basic = false;
            }
        } else if in_literal {
            if ch == '\'' {
                in_literal = false;
            }
        } else {
            match ch {
                '"' => in_basic = true,
                '\'' => in_literal = true,
                '=' => return Some((&line[..idx], &line[idx + 1..])),
                _ => {}
            }
        }
    }
    None
}

fn parse_toml_key(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('"') || s.starts_with('\'') {
        parse_toml_string(s)
    } else {
        Some(s.to_string())
    }
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Some(s[1..s.len() - 1].to_string());
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next()? {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if hex.len() == 4 {
                            if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                if let Some(decoded) = char::from_u32(code) {
                                    out.push(decoded);
                                }
                            }
                        }
                    }
                    other => out.push(other),
                }
            } else {
                out.push(ch);
            }
        }
        return Some(out);
    }
    None
}

fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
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

fn parse_bool(val: &str) -> Option<bool> {
    match val.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_basic = false;
    let mut in_literal = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_basic {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_basic = false;
            }
        } else if in_literal {
            if ch == '\'' {
                in_literal = false;
            }
        } else {
            match ch {
                '"' => in_basic = true,
                '\'' => in_literal = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_toml_and_ignores_legacy_left_click_keys() {
        let mut cfg = MonitorConfig {
            enabled: false,
            locked: false,
            offset_x: -144,
            show_network: false,
            show_cpu: true,
            show_memory: false,
            show_gpu: true,
            show_disk: false,
            device_aliases: BTreeMap::new(),
        };
        assert!(cfg.set_device_alias("oem:3554:fa09", "迈从 X75 三模机械键盘"));
        assert!(cfg.set_device_alias("bt:aa:bb:cc:dd:ee:ff", "My \"Pro\" \\ Mouse #1"));

        let toml = to_toml_string(&cfg);
        let parsed = parse_toml(&toml);
        assert_eq!(parsed, cfg);

        let legacy = format!(
            "left_click = \"custom_app\"\ncustom_app_path = \"C:\\\\App.exe\"\n{toml}\n[unknown_section]\nfoo = \"bar\"\n"
        );
        assert_eq!(parse_toml(&legacy), cfg);
    }

    #[test]
    fn device_alias_clearing_and_truncation() {
        let mut cfg = MonitorConfig::default();
        assert!(cfg.set_device_alias("oem:3554:fa09", "  迈从  X75 \n"));
        assert_eq!(cfg.device_alias("oem:3554:fa09"), Some("迈从 X75"));
        assert!(!cfg.set_device_alias("oem:3554:fa09", "迈从 X75"));

        // Clearing with whitespace restores default by deleting entry
        assert!(cfg.set_device_alias("oem:3554:fa09", "   "));
        assert_eq!(cfg.device_alias("oem:3554:fa09"), None);
        assert!(!cfg.set_device_alias("oem:3554:fa09", ""));

        // Long Unicode alias is clamped cleanly at MAX_DEVICE_ALIAS_CHARS
        let long_name = "迈".repeat(MAX_DEVICE_ALIAS_CHARS + 12);
        assert!(cfg.set_device_alias("logi:01", &long_name));
        assert_eq!(
            cfg.device_alias("logi:01").unwrap().chars().count(),
            MAX_DEVICE_ALIAS_CHARS
        );
    }

    #[test]
    fn all_metrics_disabled_restores_network() {
        let parsed = parse_toml(
            "show_network = false\n\
             show_cpu = false\n\
             show_memory = false\n\
             show_gpu = false\n\
             show_disk = false\n",
        );
        assert!(parsed.show_network);
        assert_eq!(parsed.enabled_metric_count(), 1);
    }

    #[test]
    fn toggle_metric_refuses_last_remaining() {
        let mut cfg = MonitorConfig {
            show_network: true,
            show_cpu: false,
            show_memory: false,
            show_gpu: false,
            show_disk: false,
            ..MonitorConfig::default()
        };
        assert!(!cfg.toggle_metric(MetricItem::Network));
        assert!(cfg.show_network);

        assert!(cfg.toggle_metric(MetricItem::Cpu));
        assert!(cfg.show_cpu);
        assert!(cfg.toggle_metric(MetricItem::Network));
        assert!(!cfg.show_network);
        assert!(!cfg.toggle_metric(MetricItem::Cpu));
        assert!(cfg.show_cpu);
    }

    #[test]
    fn parse_toml_handles_utf8_bom() {
        let parsed = parse_toml("\u{feff}enabled = false\nshow_gpu = false\n");
        assert!(!parsed.enabled);
        assert!(!parsed.show_gpu);
        assert!(parsed.show_network);
    }
}
