//! `.gitignore`-style exclude rules parser & matcher with per-line fault tolerance.
//! Any malformed individual rule line is automatically skipped without affecting valid rules.

/// Default `FileSearcher.ignore` content created on first use.
pub const DEFAULT_IGNORE_CONTENT: &str = "\
# FileSearcher 排除规则（支持 .gitignore 语法与 Windows 路径，保存后自动生效）
# 格式不合法的单条规则会被自动跳过，不影响其他有效规则。
#
# 常用写法：
#   D:\\Games\\Cache          直接粘贴 Windows 目录或文件路径（仅匹配对应盘符）
#   \"C:\\Program Files\\App\"  支持资源管理器“复制文件地址”自带的双引号
#   E:\\                     排除整个盘符
#   *.tmp                    排除所有 .tmp 文件
#   node_modules/            排除名为 node_modules 的目录及其下所有内容
#   /Windows/WinSxS/         排除任意盘符根目录下的 Windows/WinSxS 目录
#   !important.tmp           反选（即使前面匹配排除，也保留该文件）

# 系统高频噪音目录与临时文件
$RECYCLE.BIN/
System Volume Information/
Windows/WinSxS/
Windows/Servicing/
AppData/Local/Temp/
*.tmp

# 常见开发目录（去掉行首 # 即可启用）
# node_modules/
# .git/
# target/
# .venv/
# dist/
# build/
";

#[derive(Clone, Debug, PartialEq, Eq)]
enum RuleFastKind {
    /// Matches an entire volume (e.g. `E:\`).
    DriveRoot,
    /// Simple literal directory/file segment with no wildcards (e.g. `node_modules/`, `$recycle.bin/`).
    LiteralSegment,
    /// Simple extension wildcard `*.ext` with no other glob chars.
    ExtensionSuffix(String),
    /// Literal relative or drive-anchored path with no wildcards (e.g. `windows/winsxs/`, `D:\Games\Cache`).
    LiteralPath,
    /// Full glob matcher fallback (`*`, `?`, `[...]`, `**`).
    Glob,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompiledRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    /// Optional lowercase ASCII drive letter (e.g. `Some(b'd')` for `D:\...`).
    /// `None` matches across all volumes (standard `.gitignore` rules).
    drive: Option<u8>,
    /// Normalized lowercase slash-separated pattern segments or glob pattern.
    pattern: String,
    /// True if pattern contains `/` (matches against relative path from volume root).
    has_slash: bool,
    fast: RuleFastKind,
}

/// Compiled `.gitignore`-style rule set (case-insensitive for Windows paths).
#[derive(Clone, Debug, Default)]
pub struct IgnoreMatcher {
    rules: Vec<CompiledRule>,
    skipped_lines: usize,
}

impl IgnoreMatcher {
    /// Parses `.gitignore`-style rules line by line, silently skipping invalid individual rules.
    pub fn parse(content: &str) -> Self {
        let mut rules = Vec::new();
        let mut skipped_lines = 0usize;

        for raw_line in content.lines() {
            // Strip BOM on first line if present.
            let line = raw_line.trim_start_matches('\u{FEFF}');
            let trimmed_start = line.trim_start();
            if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
                continue;
            }
            match parse_single_rule(line) {
                RuleParseOutcome::Valid(rule) => rules.push(rule),
                RuleParseOutcome::SkipEmpty => {}
                RuleParseOutcome::Invalid => skipped_lines += 1,
            }
        }

        Self {
            rules,
            skipped_lines,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn skipped_count(&self) -> usize {
        self.skipped_lines
    }

    /// Returns `true` if `full_path` (e.g. `C:\Windows\WinSxS\foo.dll`) should be excluded.
    pub fn is_excluded(&self, full_path: &str, is_dir: bool) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let (path_drive, rel) = normalize_windows_path(full_path);
        if rel.is_empty() && path_drive.is_none() {
            return false;
        }
        let mut excluded = false;
        for rule in &self.rules {
            if rule_matches(rule, path_drive, &rel, is_dir) {
                excluded = !rule.negated;
            }
        }
        excluded
    }
}

enum RuleParseOutcome {
    Valid(CompiledRule),
    SkipEmpty,
    Invalid,
}

/// Validates and compiles a single `.gitignore` or Windows path rule line.
fn parse_single_rule(raw_line: &str) -> RuleParseOutcome {
    // Strip trailing unescaped spaces/CR.
    let line = strip_unescaped_trailing_spaces(raw_line.trim_end_matches('\r'));
    if line.is_empty() {
        return RuleParseOutcome::SkipEmpty;
    }

    // Reject control characters or forbidden characters like NUL.
    if line.chars().any(|c| c.is_control()) {
        return RuleParseOutcome::Invalid;
    }

    // Allow harmless leading spaces before rules (unless escaped with `\ `).
    let mut chars_str = if line.starts_with("\\ ") {
        line.as_str()
    } else {
        line.trim_start()
    };
    if chars_str.is_empty() {
        return RuleParseOutcome::SkipEmpty;
    }

    let mut negated = false;
    if let Some(rest) = chars_str.strip_prefix('!') {
        negated = true;
        chars_str = rest.trim_start();
    }

    // Bare `!` or whitespace-only after `!` is malformed.
    if chars_str.trim().is_empty() {
        return RuleParseOutcome::Invalid;
    }

    // Support Windows Explorer "Copy as path" double quotes, e.g. `"C:\Program Files\App"`.
    if chars_str.starts_with('"') || chars_str.ends_with('"') {
        if chars_str.len() >= 2 && chars_str.starts_with('"') && chars_str.ends_with('"') {
            chars_str = &chars_str[1..chars_str.len() - 1];
            if chars_str.trim().is_empty() || chars_str.contains('"') {
                return RuleParseOutcome::Invalid;
            }
        } else {
            return RuleParseOutcome::Invalid;
        }
    } else if chars_str.contains('"') {
        return RuleParseOutcome::Invalid;
    }

    // Reject Windows-forbidden redirection/pipe chars in any rule.
    if chars_str.contains(['<', '>', '|']) {
        return RuleParseOutcome::Invalid;
    }

    // Check for Windows extended-length (`\\?\`) or drive-letter absolute path (`C:\...`, `D:/...`).
    let win_candidate = chars_str.strip_prefix(r"\\?\").unwrap_or(chars_str);
    let wb = win_candidate.as_bytes();
    if wb.len() >= 3
        && wb[0].is_ascii_alphabetic()
        && wb[1] == b':'
        && (wb[2] == b'\\' || wb[2] == b'/')
    {
        return parse_windows_drive_rule(wb[0].to_ascii_lowercase(), &win_candidate[2..], negated);
    }
    // Extended prefix without a valid drive root (e.g. `\\?\invalid`) is malformed.
    if chars_str.starts_with(r"\\?\") {
        return RuleParseOutcome::Invalid;
    }

    // For relative Windows directory paths like `node_modules\` or `Windows\WinSxS\`,
    // normalize a trailing backslash (when preceded by a non-backslash char) into `/`
    // while keeping bare `\` or `\\` rejected as malformed.
    let mut owned_rel;
    let rel_input = if chars_str.ends_with('\\') {
        let trimmed_back = &chars_str[..chars_str.len() - 1];
        if trimmed_back.is_empty() || trimmed_back.ends_with('\\') {
            return RuleParseOutcome::Invalid;
        }
        owned_rel = String::with_capacity(chars_str.len());
        owned_rel.push_str(trimmed_back);
        owned_rel.push('/');
        owned_rel.as_str()
    } else {
        chars_str
    };

    // Validate escapes and `[...]` brackets before normalizing.
    if !validate_glob_syntax(rel_input) {
        return RuleParseOutcome::Invalid;
    }

    // Unescape `\#` / `\!` at start and normalize `\` separators (non-escape) into `/`.
    let normalized = normalize_rule_pattern(rel_input);
    if normalized.is_empty() || normalized == "/" || normalized.contains("//") {
        return RuleParseOutcome::Invalid;
    }

    // Reject illegal `***` triple-star wildcards or stray colons outside a Windows drive prefix.
    if normalized.contains("***") || normalized.contains(':') {
        return RuleParseOutcome::Invalid;
    }

    let mut pat = normalized.as_str();
    let anchored = if let Some(rest) = pat.strip_prefix('/') {
        pat = rest;
        true
    } else {
        false
    };

    let dir_only = if let Some(rest) = pat.strip_suffix('/') {
        pat = rest;
        true
    } else {
        false
    };

    if pat.is_empty() || pat == "." || pat == ".." {
        return RuleParseOutcome::Invalid;
    }

    let has_slash = pat.contains('/');
    let lower_pat = pat.to_lowercase();
    let has_glob_meta = lower_pat.contains(['*', '?', '[', '\\']);
    let fast = if !has_glob_meta {
        if has_slash || anchored {
            RuleFastKind::LiteralPath
        } else {
            RuleFastKind::LiteralSegment
        }
    } else if !has_slash
        && !anchored
        && !dir_only
        && lower_pat.starts_with("*.")
        && !lower_pat[2..].contains(['*', '?', '[', '\\'])
    {
        RuleFastKind::ExtensionSuffix(lower_pat[1..].to_string())
    } else {
        RuleFastKind::Glob
    };

    RuleParseOutcome::Valid(CompiledRule {
        negated,
        dir_only,
        anchored,
        drive: None,
        pattern: lower_pat,
        has_slash,
        fast,
    })
}

/// Compiles a drive-scoped Windows absolute path rule (e.g. `D:\Games\Cache`, `C:\Temp\*.log`, `E:\`).
fn parse_windows_drive_rule(drive_lower: u8, after_colon: &str, negated: bool) -> RuleParseOutcome {
    if after_colon.contains(':') || after_colon.contains("***") {
        return RuleParseOutcome::Invalid;
    }
    let normalized = after_colon.replace('\\', "/");
    if normalized.contains("//") {
        return RuleParseOutcome::Invalid;
    }

    let mut pat = normalized.strip_prefix('/').unwrap_or(&normalized);
    if pat.is_empty() {
        // Bare drive root like `E:\` or `E:/` excludes (or un-excludes) the entire volume.
        return RuleParseOutcome::Valid(CompiledRule {
            negated,
            dir_only: false,
            anchored: true,
            drive: Some(drive_lower),
            pattern: String::new(),
            has_slash: false,
            fast: RuleFastKind::DriveRoot,
        });
    }

    let dir_only = if let Some(rest) = pat.strip_suffix('/') {
        pat = rest;
        true
    } else {
        false
    };

    if pat.is_empty() || pat == "." || pat == ".." {
        return RuleParseOutcome::Invalid;
    }
    if pat.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        return RuleParseOutcome::Invalid;
    }

    let lower_pat = pat.to_lowercase();
    let has_slash = lower_pat.contains('/');
    // In pasted Windows paths, `[` / `]` commonly appear literally in folder names (e.g. `D:\Music\[FLAC]`),
    // whereas `*` and `?` are forbidden in Windows filenames and unambiguously indicate wildcard globs.
    let has_wildcards = lower_pat.contains(['*', '?']);
    let fast = if has_wildcards {
        if !validate_glob_syntax(&lower_pat) {
            return RuleParseOutcome::Invalid;
        }
        RuleFastKind::Glob
    } else {
        RuleFastKind::LiteralPath
    };

    RuleParseOutcome::Valid(CompiledRule {
        negated,
        dir_only,
        anchored: true,
        drive: Some(drive_lower),
        pattern: lower_pat,
        has_slash,
        fast,
    })
}

fn strip_unescaped_trailing_spaces(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        if end >= 2 && bytes[end - 2] == b'\\' {
            break;
        }
        end -= 1;
    }
    s[..end].to_string()
}

/// Validates glob syntax: rejects unclosed `[...]` classes, empty `[]`, reversed ranges `[z-a]`,
/// and dangling trailing `\`.
fn validate_glob_syntax(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                // Dangling trailing backslash (unless it's a path separator? In `.gitignore`, `\` is escape,
                // trailing `\` alone is malformed; directory rules should end with `/`).
                if i + 1 >= chars.len() {
                    return false;
                }
                i += 2;
            }
            '[' => {
                i += 1;
                if i < chars.len() && (chars[i] == '!' || chars[i] == '^') {
                    i += 1;
                }
                let start = i;
                let mut closed = false;
                let mut prev: Option<char> = None;
                while i < chars.len() {
                    if chars[i] == ']' && i > start {
                        closed = true;
                        i += 1;
                        break;
                    }
                    if chars[i] == '-' && prev.is_some() && i + 1 < chars.len() && chars[i + 1] != ']'
                    {
                        let lo = prev.unwrap();
                        let hi = chars[i + 1];
                        if lo > hi {
                            return false;
                        }
                        prev = None;
                        i += 2;
                        continue;
                    }
                    prev = Some(chars[i]);
                    i += 1;
                }
                if !closed {
                    return false;
                }
            }
            _ => i += 1,
        }
    }
    true
}

/// Converts valid `.gitignore` escape sequences (`\ `, `\#`, `\!`) while leaving glob meta-characters intact.
fn normalize_rule_pattern(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                ' ' | '#' | '!' => {
                    out.push(next);
                    i += 2;
                }
                '*' | '?' | '[' | ']' | '\\' => {
                    out.push('\\');
                    out.push(next);
                    i += 2;
                }
                _ => {
                    // Treat unescaped Windows backslash separator (e.g. `foo\bar`) as `/`
                    out.push('/');
                    i += 1;
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Converts `C:\Foo\Bar\Baz.txt` -> `(Some(b'c'), "foo/bar/baz.txt")`.
fn normalize_windows_path(full_path: &str) -> (Option<u8>, String) {
    let mut p = full_path.trim();
    if let Some(rest) = p.strip_prefix(r"\\?\") {
        p = rest;
    }
    let bytes = p.as_bytes();
    let drive = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let d = bytes[0].to_ascii_lowercase();
        p = &p[2..];
        Some(d)
    } else {
        None
    };
    let trimmed = p.trim_matches(|c| c == '\\' || c == '/');
    (drive, trimmed.replace('\\', "/").to_lowercase())
}

fn rule_matches(rule: &CompiledRule, path_drive: Option<u8>, rel_path: &str, is_dir: bool) -> bool {
    if let Some(rule_drive) = rule.drive {
        if path_drive != Some(rule_drive) {
            return false;
        }
    }
    if rule.fast == RuleFastKind::DriveRoot {
        return true;
    }
    if rel_path.is_empty() {
        return false;
    }

    // Zero-allocation fast paths for 99% of real-world `.gitignore` and Windows path rules.
    match &rule.fast {
        RuleFastKind::DriveRoot => return true,
        RuleFastKind::ExtensionSuffix(dot_ext) => {
            let basename = rel_path.rsplit('/').next().unwrap_or(rel_path);
            return basename.ends_with(dot_ext.as_str());
        }
        RuleFastKind::LiteralSegment if !rule.anchored => {
            if rule.dir_only {
                let mut iter = rel_path.split('/');
                if !is_dir {
                    // Exclude the file basename itself, check only ancestor directory segments.
                    let mut prev = iter.next();
                    for seg in iter {
                        if prev == Some(rule.pattern.as_str()) {
                            return true;
                        }
                        prev = Some(seg);
                    }
                    return false;
                }
                return iter.any(|seg| seg == rule.pattern);
            }
            if !rule.negated {
                // Non-negated segment rule without trailing `/` (e.g. `node_modules`) matches the
                // entry itself AND files nested inside any matching ancestor directory (`.gitignore` semantics).
                return rel_path.split('/').any(|seg| seg == rule.pattern);
            }
            let basename = rel_path.rsplit('/').next().unwrap_or(rel_path);
            return basename == rule.pattern;
        }
        RuleFastKind::LiteralPath => {
            if rule.dir_only {
                let dir_part = if is_dir {
                    rel_path
                } else {
                    match rel_path.rfind('/') {
                        Some(pos) => &rel_path[..pos],
                        None => return false,
                    }
                };
                if rule.anchored {
                    return dir_part == rule.pattern
                        || (dir_part.starts_with(rule.pattern.as_str())
                            && dir_part.as_bytes().get(rule.pattern.len()) == Some(&b'/'));
                }
                return contains_path_segment_seq(dir_part, &rule.pattern);
            }
            if !rule.negated {
                if rule.anchored {
                    return rel_path == rule.pattern
                        || (rel_path.starts_with(rule.pattern.as_str())
                            && rel_path.as_bytes().get(rule.pattern.len()) == Some(&b'/'));
                }
                return contains_path_segment_seq(rel_path, &rule.pattern);
            }
            if rule.anchored {
                return rel_path == rule.pattern;
            }
            return rel_path == rule.pattern
                || (rel_path.ends_with(rule.pattern.as_str())
                    && rel_path.len() > rule.pattern.len()
                    && rel_path.as_bytes()[rel_path.len() - rule.pattern.len() - 1] == b'/');
        }
        _ => {}
    }

    let parts: Vec<&str> = rel_path.split('/').collect();
    if parts.is_empty() {
        return false;
    }

    if rule.dir_only {
        // A directory-only rule excludes matching directories AND everything nested inside them!
        let max_dir_depth = if is_dir { parts.len() } else { parts.len().saturating_sub(1) };
        if max_dir_depth == 0 {
            return false;
        }
        if !rule.has_slash && !rule.anchored {
            // Any ancestor directory component matches `pattern` (e.g. `node_modules/`).
            return parts[..max_dir_depth]
                .iter()
                .any(|seg| glob_match_segment(&rule.pattern, seg));
        }
        // Path pattern like `Windows/WinSxS/` or `AppData/Local/Temp/`:
        // check prefixes of ancestor directories (or suffix-aligned subpaths when not anchored).
        for depth in 1..=max_dir_depth {
            let dir_prefix = parts[..depth].join("/");
            if rule.anchored {
                if glob_match_path(&rule.pattern, &dir_prefix) {
                    return true;
                }
            } else {
                // Match from root OR from any nested directory boundary (e.g. `Users/foo/AppData/Local/Temp`)
                if glob_match_path(&rule.pattern, &dir_prefix) {
                    return true;
                }
                for start in 1..depth {
                    let sub = parts[start..depth].join("/");
                    if glob_match_path(&rule.pattern, &sub) {
                        return true;
                    }
                }
            }
        }
        return false;
    }

    // Non-dir-only rule: matches files or directories (plus files inside matched directories when non-negated).
    if !rule.has_slash && !rule.anchored {
        if !rule.negated {
            return parts.iter().any(|seg| glob_match_segment(&rule.pattern, seg));
        }
        if let Some(last) = parts.last() {
            if glob_match_segment(&rule.pattern, last) {
                return true;
            }
        }
        return false;
    }

    let max_depth = parts.len();
    let min_depth = if rule.negated { max_depth } else { 1 };
    for depth in (min_depth..=max_depth).rev() {
        let prefix = if depth == max_depth {
            rel_path.to_string()
        } else {
            parts[..depth].join("/")
        };
        if rule.anchored {
            if glob_match_path(&rule.pattern, &prefix) {
                return true;
            }
        } else {
            if glob_match_path(&rule.pattern, &prefix) {
                return true;
            }
            for start in 1..depth {
                let sub = parts[start..depth].join("/");
                if glob_match_path(&rule.pattern, &sub) {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns `true` when `dir_path` contains `sub_pat` aligned on `/` segment boundaries (zero allocations).
fn contains_path_segment_seq(dir_path: &str, sub_pat: &str) -> bool {
    let pat_len = sub_pat.len();
    if pat_len == 0 || dir_path.len() < pat_len {
        return false;
    }
    let bytes = dir_path.as_bytes();
    let mut search_from = 0usize;
    while let Some(rel_idx) = dir_path[search_from..].find(sub_pat) {
        let start = search_from + rel_idx;
        let end = start + pat_len;
        let left_ok = start == 0 || bytes[start - 1] == b'/';
        let right_ok = end == bytes.len() || bytes[end] == b'/';
        if left_ok && right_ok {
            return true;
        }
        // Advance to the next `/` segment boundary (always valid UTF-8, never slices mid-character).
        match dir_path[start..].find('/') {
            Some(slash) => search_from = start + slash + 1,
            None => return false,
        }
    }
    false
}

/// Glob matcher supporting `*`, `?`, `[abc]`/`[a-z]`/`[!a-z]`, and `**` across `/` boundaries.
fn glob_match_path(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_dp(&p, &t, true)
}

fn glob_match_segment(pattern: &str, seg: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = seg.chars().collect();
    glob_dp(&p, &t, false)
}

fn glob_dp(p: &[char], t: &[char], has_slashes: bool) -> bool {
    let (plen, tlen) = (p.len(), t.len());
    // Memoized recursive backtracking with small state table (`(plen+1)*(tlen+1)` <= 64K for path lengths).
    fn rec(
        p: &[char],
        t: &[char],
        pi: usize,
        ti: usize,
        has_slashes: bool,
        memo: &mut Vec<u8>,
        stride: usize,
    ) -> bool {
        let key = pi * stride + ti;
        if memo[key] != 0 {
            return memo[key] == 2;
        }
        let res = if pi == p.len() {
            ti == t.len()
        } else if p[pi] == '*' {
            let is_double = pi + 1 < p.len() && p[pi + 1] == '*';
            if is_double && has_slashes {
                let mut next_pi = pi + 2;
                let followed_by_slash = next_pi < p.len() && p[next_pi] == '/';
                if followed_by_slash {
                    next_pi += 1;
                }
                // `**/` must only transition into the following segment at start-of-string or right after `/`.
                let can_exit = !followed_by_slash || ti == 0 || t[ti - 1] == '/';
                (can_exit && rec(p, t, next_pi, ti, has_slashes, memo, stride))
                    || (ti < t.len() && rec(p, t, pi, ti + 1, has_slashes, memo, stride))
            } else {
                // Single `*` matches zero or more non-`/` characters.
                rec(p, t, pi + 1, ti, has_slashes, memo, stride)
                    || (ti < t.len()
                        && (!has_slashes || t[ti] != '/')
                        && rec(p, t, pi, ti + 1, has_slashes, memo, stride))
            }
        } else if ti < t.len() {
            match p[pi] {
                '?' => (!has_slashes || t[ti] != '/') && rec(p, t, pi + 1, ti + 1, has_slashes, memo, stride),
                '\\' if pi + 1 < p.len() => {
                    p[pi + 1] == t[ti] && rec(p, t, pi + 2, ti + 1, has_slashes, memo, stride)
                }
                '[' => {
                    if let Some((matched, next_pi)) = match_char_class(p, pi, t[ti]) {
                        matched
                            && (!has_slashes || t[ti] != '/')
                            && rec(p, t, next_pi, ti + 1, has_slashes, memo, stride)
                    } else {
                        false
                    }
                }
                ch => ch == t[ti] && rec(p, t, pi + 1, ti + 1, has_slashes, memo, stride),
            }
        } else {
            false
        };
        memo[key] = if res { 2 } else { 1 };
        res
    }

    let stride = tlen + 1;
    if (plen + 1).saturating_mul(stride) > 262_144 {
        return false;
    }
    let mut memo = vec![0u8; (plen + 1) * stride];
    rec(p, t, 0, 0, has_slashes, &mut memo, stride)
}

fn match_char_class(p: &[char], start_bracket: usize, ch: char) -> Option<(bool, usize)> {
    let mut i = start_bracket + 1;
    let negate = if i < p.len() && (p[i] == '!' || p[i] == '^') {
        i += 1;
        true
    } else {
        false
    };
    let start = i;
    let mut found = false;
    let mut prev: Option<char> = None;
    while i < p.len() {
        if p[i] == ']' && i > start {
            return Some((if negate { !found } else { found }, i + 1));
        }
        if p[i] == '-' && prev.is_some() && i + 1 < p.len() && p[i + 1] != ']' {
            let lo = prev.unwrap();
            let hi = p[i + 1];
            if ch >= lo && ch <= hi {
                found = true;
            }
            prev = None;
            i += 2;
            continue;
        }
        if p[i] == ch {
            found = true;
        }
        prev = Some(p[i]);
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_exclude_system_noise_and_keep_user_files() {
        let m = IgnoreMatcher::parse(DEFAULT_IGNORE_CONTENT);
        assert_eq!(m.skipped_count(), 0);
        assert!(m.is_excluded(r"C:\$RECYCLE.BIN\S-1-5-21\file.txt", false));
        assert!(m.is_excluded(r"C:\Windows\WinSxS\amd64_foo\bar.dll", false));
        assert!(m.is_excluded(r"C:\Users\Alice\AppData\Local\Temp\x.log", false));
        assert!(m.is_excluded(r"D:\work\draft.tmp", false));
        assert!(!m.is_excluded(r"D:\work\report.pdf", false));
    }

    #[test]
    fn skips_malformed_individual_rules_without_breaking_valid_ones() {
        let raw = "\
# valid rules mixed with malformed ones
*.log
[unclosed
!
[z-a]
\\
***bad***
C:\\bad:colon
\"C:\\unclosed_quote
node_modules/
!keep.log
";
        let m = IgnoreMatcher::parse(raw);
        assert_eq!(m.skipped_count(), 7);
        assert_eq!(m.rule_count(), 3);
        assert!(m.is_excluded(r"D:\app\debug.log", false));
        assert!(!m.is_excluded(r"D:\app\keep.log", false));
        assert!(m.is_excluded(r"D:\proj\node_modules\pkg\index.js", false));
        assert!(!m.is_excluded(r"D:\proj\src\main.rs", false));
    }

    #[test]
    fn supports_windows_paths_quoted_drive_scoped_trailing_backslash_and_negation() {
        let raw = r#"
D:\Games\Cache
"C:\Program Files\My App"
C:\Windows\Temp\
D:\Downloads\[2026] Photos
E:\
D:\Logs\*.log
!D:\Logs\keep.log
!"C:\Program Files\My App\readme.txt"
\\?\F:\Archive\Old
AppData\Local\CrashDumps\
"#;
        let m = IgnoreMatcher::parse(raw);
        assert_eq!(m.skipped_count(), 0);

        // Drive-scoped folder without trailing backslash excludes folder + descendants on D: only
        assert!(m.is_excluded(r"D:\Games\Cache", true));
        assert!(m.is_excluded(r"d:\games\cache\shader.bin", false));
        assert!(!m.is_excluded(r"D:\Games\Cache2\shader.bin", false));
        assert!(!m.is_excluded(r"C:\Games\Cache\shader.bin", false));

        // Explorer "Copy as path" quoted path with spaces + negated quoted exception
        assert!(m.is_excluded(r"C:\Program Files\My App\app.exe", false));
        assert!(!m.is_excluded(r"C:\Program Files\My App\readme.txt", false));
        assert!(!m.is_excluded(r"D:\Program Files\My App\app.exe", false));

        // Trailing backslash directory-only Windows path
        assert!(m.is_excluded(r"C:\Windows\Temp", true));
        assert!(m.is_excluded(r"C:\Windows\Temp\abc.dat", false));
        assert!(!m.is_excluded(r"C:\Windows\Temp", false));

        // Literal brackets in real Windows folder names
        assert!(m.is_excluded(r"D:\Downloads\[2026] Photos\img.jpg", false));

        // Whole volume exclusion (`E:\`)
        assert!(m.is_excluded(r"E:\anything\file.txt", false));
        assert!(m.is_excluded(r"E:\", true));
        assert!(!m.is_excluded(r"F:\anything\file.txt", false));

        // Drive-scoped wildcard + negation
        assert!(m.is_excluded(r"D:\Logs\app.log", false));
        assert!(!m.is_excluded(r"D:\Logs\keep.log", false));
        assert!(!m.is_excluded(r"C:\Logs\app.log", false));

        // Extended-length `\\?\` prefix
        assert!(m.is_excluded(r"F:\Archive\Old\doc.pdf", false));

        // Relative Windows backslash path with trailing `\` works cross-drive
        assert!(m.is_excluded(r"C:\Users\L\AppData\Local\CrashDumps\a.dmp", false));
        assert!(m.is_excluded(r"D:\Users\L\AppData\Local\CrashDumps\a.dmp", false));
    }

    #[test]
    fn supports_globstar_and_anchored_rules() {
        let m = IgnoreMatcher::parse("/build/\n**/cache/*.bin\n");
        assert!(m.is_excluded(r"D:\build\app.exe", false));
        assert!(!m.is_excluded(r"D:\proj\build\app.exe", false));
        assert!(m.is_excluded(r"D:\a\b\cache\item.bin", false));
    }

    #[test]
    fn handles_utf8_segment_seq_double_star_boundary_and_dir_descendants() {
        let m = IgnoreMatcher::parse("工作/缓存/\n**/cache/*.bin\nnode_modules\n/build\n");

        // Multi-byte UTF-8 non-boundary hit must never panic and must not falsely match
        assert!(!m.is_excluded(r"D:\我的工作\缓存\a.txt", false));
        assert!(m.is_excluded(r"D:\项目\工作\缓存\a.txt", false));

        // `**/` must respect `/` segment boundary
        assert!(m.is_excluded(r"D:\a\cache\item.bin", false));
        assert!(!m.is_excluded(r"D:\a\mycache\item.bin", false));

        // Non-dir-only directory rules exclude files inside matched directories (`.gitignore` semantics)
        assert!(m.is_excluded(r"D:\proj\node_modules", true));
        assert!(m.is_excluded(r"D:\proj\node_modules\pkg\index.js", false));
        assert!(m.is_excluded(r"D:\build\out.exe", false));
        assert!(!m.is_excluded(r"D:\proj\build\out.exe", false));
    }
}
