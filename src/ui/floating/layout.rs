use crate::ui::{RectF, PANEL_RADIUS_DIP, SHADOW_PAD_DIP};

/// Integer screen-space rectangle (physical pixels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub const fn width(self) -> i32 {
        let w = self.right - self.left;
        if w > 0 {
            w
        } else {
            0
        }
    }

    #[inline]
    pub const fn height(self) -> i32 {
        let h = self.bottom - self.top;
        if h > 0 {
            h
        } else {
            0
        }
    }
}

/// Global hotkey specification using Win32 `MOD_*` modifier bits and virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

pub const HOTKEY_MOD_ALT: u32 = 0x0001;
pub const HOTKEY_MOD_CONTROL: u32 = 0x0002;
pub const HOTKEY_MOD_SHIFT: u32 = 0x0004;
pub const HOTKEY_MOD_WIN: u32 = 0x0008;

impl HotkeySpec {
    pub const fn new(modifiers: u32, vk: u32) -> Self {
        Self { modifiers, vk }
    }

    /// Default global shortcut for FileSearcher (`Alt+S`).
    pub const fn default_file_search() -> Self {
        Self {
            modifiers: HOTKEY_MOD_ALT,
            vk: b'S' as u32,
        }
    }

    /// Returns `true` when at least one modifier is active and `vk` is a valid primary key.
    pub fn is_valid(self) -> bool {
        let mods = self.modifiers
            & (HOTKEY_MOD_ALT | HOTKEY_MOD_CONTROL | HOTKEY_MOD_SHIFT | HOTKEY_MOD_WIN);
        if mods == 0 {
            return false;
        }
        !is_modifier_vk(self.vk) && vk_to_label(self.vk).is_some()
    }

    /// Formats the shortcut in clean human-readable form (e.g. `"Alt+S"`, `"Ctrl+Shift+F"`).
    pub fn format(self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if (self.modifiers & HOTKEY_MOD_CONTROL) != 0 {
            parts.push("Ctrl");
        }
        if (self.modifiers & HOTKEY_MOD_ALT) != 0 {
            parts.push("Alt");
        }
        if (self.modifiers & HOTKEY_MOD_SHIFT) != 0 {
            parts.push("Shift");
        }
        if (self.modifiers & HOTKEY_MOD_WIN) != 0 {
            parts.push("Win");
        }
        if let Some(key) = vk_to_label(self.vk) {
            parts.push(key);
        }
        parts.join("+")
    }

    /// Parses a serialized hotkey string (e.g. `"Alt+S"`, `"Ctrl+Space"`).
    pub fn parse(raw: &str) -> Option<Self> {
        let mut mods = 0u32;
        let mut vk = 0u32;
        for token in raw.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= HOTKEY_MOD_CONTROL,
                "alt" => mods |= HOTKEY_MOD_ALT,
                "shift" => mods |= HOTKEY_MOD_SHIFT,
                "win" | "super" => mods |= HOTKEY_MOD_WIN,
                other => {
                    if vk != 0 {
                        return None;
                    }
                    vk = label_to_vk(other)?;
                }
            }
        }
        let spec = Self {
            modifiers: mods,
            vk,
        };
        spec.is_valid().then_some(spec)
    }
}

/// Returns `true` when `vk` is one of the modifier keys themselves (Shift/Ctrl/Alt/Win).
pub const fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5
    )
}

pub fn vk_to_label(vk: u32) -> Option<&'static str> {
    match vk {
        0x41 => Some("A"),
        0x42 => Some("B"),
        0x43 => Some("C"),
        0x44 => Some("D"),
        0x45 => Some("E"),
        0x46 => Some("F"),
        0x47 => Some("G"),
        0x48 => Some("H"),
        0x49 => Some("I"),
        0x4A => Some("J"),
        0x4B => Some("K"),
        0x4C => Some("L"),
        0x4D => Some("M"),
        0x4E => Some("N"),
        0x4F => Some("O"),
        0x50 => Some("P"),
        0x51 => Some("Q"),
        0x52 => Some("R"),
        0x53 => Some("S"),
        0x54 => Some("T"),
        0x55 => Some("U"),
        0x56 => Some("V"),
        0x57 => Some("W"),
        0x58 => Some("X"),
        0x59 => Some("Y"),
        0x5A => Some("Z"),
        0x30 => Some("0"),
        0x31 => Some("1"),
        0x32 => Some("2"),
        0x33 => Some("3"),
        0x34 => Some("4"),
        0x35 => Some("5"),
        0x36 => Some("6"),
        0x37 => Some("7"),
        0x38 => Some("8"),
        0x39 => Some("9"),
        0x70 => Some("F1"),
        0x71 => Some("F2"),
        0x72 => Some("F3"),
        0x73 => Some("F4"),
        0x74 => Some("F5"),
        0x75 => Some("F6"),
        0x76 => Some("F7"),
        0x77 => Some("F8"),
        0x78 => Some("F9"),
        0x79 => Some("F10"),
        0x7A => Some("F11"),
        0x7B => Some("F12"),
        0x20 => Some("Space"),
        0x09 => Some("Tab"),
        0xC0 => Some("`"),
        0xBD => Some("-"),
        0xBB => Some("="),
        0xDB => Some("["),
        0xDD => Some("]"),
        0xDC => Some("\\"),
        0xBA => Some(";"),
        0xDE => Some("'"),
        0xBC => Some(","),
        0xBE => Some("."),
        0xBF => Some("/"),
        0x2D => Some("Insert"),
        0x2E => Some("Delete"),
        0x24 => Some("Home"),
        0x23 => Some("End"),
        0x21 => Some("PageUp"),
        0x22 => Some("PageDown"),
        _ => None,
    }
}

fn label_to_vk(lower: &str) -> Option<u32> {
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some(u32::from(b.to_ascii_uppercase()));
        }
        if b.is_ascii_digit() {
            return Some(u32::from(b));
        }
    }
    match lower {
        "f1" => Some(0x70),
        "f2" => Some(0x71),
        "f3" => Some(0x72),
        "f4" => Some(0x73),
        "f5" => Some(0x74),
        "f6" => Some(0x75),
        "f7" => Some(0x76),
        "f8" => Some(0x77),
        "f9" => Some(0x78),
        "f10" => Some(0x79),
        "f11" => Some(0x7A),
        "f12" => Some(0x7B),
        "space" => Some(0x20),
        "tab" => Some(0x09),
        "`" | "oem3" => Some(0xC0),
        "-" | "minus" => Some(0xBD),
        "=" | "plus" => Some(0xBB),
        "[" => Some(0xDB),
        "]" => Some(0xDD),
        "\\" => Some(0xDC),
        ";" => Some(0xBA),
        "'" => Some(0xDE),
        "," => Some(0xBC),
        "." => Some(0xBE),
        "/" => Some(0xBF),
        "insert" | "ins" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        _ => None,
    }
}

/// Centers a floating window horizontally inside `work` and places its top at `y_ratio` of available vertical span,
/// then clamps cleanly inside `work`.
pub fn center_in_rect(work: ScreenRect, win_w: i32, win_h: i32, y_ratio: f32) -> (i32, i32) {
    let x = work.left + (work.width() - win_w) / 2;
    let avail_h = (work.height() - win_h).max(0);
    let y = work.top + ((avail_h as f32) * y_ratio.clamp(0.0, 1.0)).round() as i32;
    clamp_window_to_rect(work, x, y, win_w, win_h, 0)
}

/// Clamps `(x, y, win_w, win_h)` to stay within `work` inset by `margin`.
pub fn clamp_window_to_rect(
    work: ScreenRect,
    x: i32,
    y: i32,
    win_w: i32,
    win_h: i32,
    margin: i32,
) -> (i32, i32) {
    let min_x = work.left + margin;
    let max_x = (work.right - margin - win_w).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - margin - win_h).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Places a click-through tooltip pill centered above `anchor`, flipping below if clipped by the top edge.
pub fn place_tooltip_around_anchor(
    work: ScreenRect,
    anchor: ScreenRect,
    win_w: i32,
    win_h: i32,
    gap_px: i32,
    pad_px: i32,
) -> (i32, i32) {
    let anchor_cx = (anchor.left + anchor.right) / 2;
    let x = anchor_cx - win_w / 2;
    let above_y = anchor.top - gap_px - (win_h - pad_px);
    let y = if above_y + pad_px >= work.top + 4 {
        above_y
    } else {
        anchor.bottom + gap_px - pad_px
    };
    clamp_window_to_rect(work, x, y, win_w, win_h, 2)
}

/// Layout for a reusable themed confirmation dialog card (top-right close icon + paired cancel/confirm buttons).
#[derive(Clone, Debug)]
pub struct ConfirmDialogLayout {
    pub win_w: i32,
    pub win_h: i32,
    pub card_rect: RectF,
    pub title_rect: RectF,
    pub close_rect: RectF,
    pub body_rect: RectF,
    pub cancel_rect: RectF,
    pub confirm_rect: RectF,
}

impl ConfirmDialogLayout {
    pub fn compute(dpi: u32, body_lines: usize) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let card_w = 384.0 * s;
        let inner = 20.0 * s;
        let title_h = 24.0 * s;
        let close_sz = 26.0 * s;
        let body_h = (body_lines.clamp(1, 5) as f32) * 20.0 * s + 6.0 * s;
        let btn_h = 34.0 * s;
        let btn_w = 92.0 * s;
        let btn_gap = 10.0 * s;

        let card_h = inner + title_h + 10.0 * s + body_h + 18.0 * s + btn_h + inner;
        let win_w = (card_w + pad * 2.0).round() as i32;
        let win_h = (card_h + pad * 2.0).round() as i32;

        let card_rect = RectF::new(pad, pad, pad + card_w, pad + card_h);
        let x0 = card_rect.left + inner;
        let x1 = card_rect.right - inner;
        let close_right = card_rect.right - 12.0 * s;
        let close_top = card_rect.top + 12.0 * s;
        let close_rect = RectF::new(
            close_right - close_sz,
            close_top,
            close_right,
            close_top + close_sz,
        );
        let title_rect = RectF::new(
            x0,
            card_rect.top + inner,
            (close_rect.left - 8.0 * s).max(x0 + 40.0 * s),
            card_rect.top + inner + title_h,
        );
        let body_top = title_rect.bottom + 10.0 * s;
        let body_rect = RectF::new(x0, body_top, x1, body_top + body_h);
        let btn_top = card_rect.bottom - inner - btn_h;
        let confirm_rect = RectF::new(x1 - btn_w, btn_top, x1, btn_top + btn_h);
        let cancel_rect = RectF::new(
            confirm_rect.left - btn_gap - btn_w,
            btn_top,
            confirm_rect.left - btn_gap,
            btn_top + btn_h,
        );

        Self {
            win_w,
            win_h,
            card_rect,
            title_rect,
            close_rect,
            body_rect,
            cancel_rect,
            confirm_rect,
        }
    }
}

/// One structured row inside a reusable `InfoCard`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoRow {
    pub key: String,
    pub desc: String,
}

/// One titled section inside a reusable `InfoCard`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoSection {
    pub title: String,
    pub rows: Vec<InfoRow>,
}

/// Precomputed physical-pixel geometry for a reusable structured `InfoCard` (with top-right close button).
#[derive(Clone, Debug)]
pub struct InfoCardLayout {
    pub win_w: i32,
    pub win_h: i32,
    pub card_rect: RectF,
    pub title_rect: RectF,
    pub close_rect: RectF,
    pub section_title_rects: Vec<RectF>,
    pub row_rects: Vec<(usize, usize, RectF, RectF)>,
}

impl InfoCardLayout {
    pub fn compute(dpi: u32, sections: &[InfoSection], has_card_title: bool) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let card_w = 560.0 * s;
        let inner_x = 20.0 * s;
        let inner_y = 18.0 * s;
        let close_sz = 26.0 * s;
        let key_col_w = 152.0 * s;
        let col_gap = 12.0 * s;
        let row_h = 26.0 * s;
        let row_gap = 4.0 * s;
        let sec_title_h = 22.0 * s;
        let sec_gap = 14.0 * s;

        let mut y = pad + inner_y;
        let x0 = pad + inner_x;
        let x1 = pad + card_w - inner_x;
        let close_right = pad + card_w - 12.0 * s;
        let close_top = pad + 12.0 * s;
        let close_rect = RectF::new(
            close_right - close_sz,
            close_top,
            close_right,
            close_top + close_sz,
        );

        let title_rect = if has_card_title {
            let r = RectF::new(
                x0,
                y,
                (close_rect.left - 8.0 * s).max(x0 + 40.0 * s),
                y + 24.0 * s,
            );
            y = r.bottom + 12.0 * s;
            r
        } else {
            RectF::new(x0, y, close_rect.left - 8.0 * s, y)
        };

        let mut section_title_rects = Vec::with_capacity(sections.len());
        let mut row_rects = Vec::new();
        for (si, sec) in sections.iter().enumerate() {
            if si > 0 {
                y += sec_gap;
            }
            let st = RectF::new(x0, y, x1, y + sec_title_h);
            section_title_rects.push(st);
            y = st.bottom + 6.0 * s;
            for (ri, _) in sec.rows.iter().enumerate() {
                let kr = RectF::new(x0, y, x0 + key_col_w, y + row_h);
                let dr = RectF::new(kr.right + col_gap, y, x1, y + row_h);
                row_rects.push((si, ri, kr, dr));
                y += row_h + if ri + 1 < sec.rows.len() { row_gap } else { 0.0 };
            }
        }

        let card_bottom = y + inner_y;
        let card_rect = RectF::new(pad, pad, pad + card_w, card_bottom);
        let win_w = (card_w + pad * 2.0).round() as i32;
        let win_h = (card_rect.height() + pad * 2.0).round() as i32;

        Self {
            win_w,
            win_h,
            card_rect,
            title_rect,
            close_rect,
            section_title_rects,
            row_rects,
        }
    }
}

/// Precomputed layout for a reusable themed hotkey capture bar (top-right close icon + reset button).
#[derive(Clone, Debug)]
pub struct HotkeyRecorderLayout {
    pub win_w: i32,
    pub win_h: i32,
    pub card_rect: RectF,
    pub title_rect: RectF,
    pub close_rect: RectF,
    pub pill_rect: RectF,
    pub status_rect: RectF,
    pub reset_rect: RectF,
}

impl HotkeyRecorderLayout {
    pub fn compute(dpi: u32) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let card_w = 348.0 * s;
        let inner = 18.0 * s;
        let title_h = 22.0 * s;
        let close_sz = 26.0 * s;
        let pill_h = 44.0 * s;
        let status_h = 18.0 * s;
        let btn_h = 32.0 * s;

        let card_h =
            inner + title_h + 10.0 * s + pill_h + 8.0 * s + status_h + 12.0 * s + btn_h + inner;
        let win_w = (card_w + pad * 2.0).round() as i32;
        let win_h = (card_h + pad * 2.0).round() as i32;
        let card_rect = RectF::new(pad, pad, pad + card_w, pad + card_h);

        let x0 = card_rect.left + inner;
        let x1 = card_rect.right - inner;
        let close_right = card_rect.right - 12.0 * s;
        let close_top = card_rect.top + 12.0 * s;
        let close_rect = RectF::new(
            close_right - close_sz,
            close_top,
            close_right,
            close_top + close_sz,
        );
        let title_rect = RectF::new(
            x0,
            card_rect.top + inner,
            (close_rect.left - 8.0 * s).max(x0 + 40.0 * s),
            card_rect.top + inner + title_h,
        );
        let pill_top = title_rect.bottom + 10.0 * s;
        let pill_rect = RectF::new(x0, pill_top, x1, pill_top + pill_h);
        let status_top = pill_rect.bottom + 8.0 * s;
        let status_rect = RectF::new(x0, status_top, x1, status_top + status_h);

        let btn_top = card_rect.bottom - inner - btn_h;
        let reset_w = 96.0 * s;
        let reset_rect = RectF::new(x1 - reset_w, btn_top, x1, btn_top + btn_h);

        Self {
            win_w,
            win_h,
            card_rect,
            title_rect,
            close_rect,
            pill_rect,
            status_rect,
            reset_rect,
        }
    }
}

/// Default floating card corner radius in DIPs (matches design-system `PANEL_RADIUS_DIP`).
pub const FLOATING_CARD_RADIUS_DIP: f32 = PANEL_RADIUS_DIP;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parse_and_format_roundtrip() {
        let def = HotkeySpec::default_file_search();
        assert!(def.is_valid());
        assert_eq!(def.format(), "Alt+S");
        assert_eq!(HotkeySpec::parse("alt + s"), Some(def));

        let combo = HotkeySpec::parse("Ctrl+Shift+Space").unwrap();
        assert_eq!(combo.format(), "Ctrl+Shift+Space");
        assert!(combo.is_valid());

        assert!(HotkeySpec::parse("S").is_none());
        assert!(HotkeySpec::parse("Ctrl+Alt").is_none());
        assert!(!HotkeySpec::new(HOTKEY_MOD_ALT, 0x12).is_valid());
    }

    #[test]
    fn center_in_rect_places_and_clamps() {
        let work = ScreenRect::new(0, 0, 1920, 1040);
        let (x, y) = center_in_rect(work, 600, 200, 0.25);
        assert_eq!(x, 660);
        assert_eq!(y, 210);

        // Oversized window clamps to top-left without negative overflow
        let (cx, cy) = center_in_rect(work, 2400, 1200, 0.5);
        assert_eq!((cx, cy), (0, 0));
    }

    #[test]
    fn tooltip_flips_below_when_near_top() {
        let work = ScreenRect::new(0, 0, 1920, 1040);
        let top_anchor = ScreenRect::new(500, 4, 530, 30);
        let (_, y) = place_tooltip_around_anchor(work, top_anchor, 120, 56, 6, 12);
        assert!(y >= top_anchor.bottom - 12);

        let mid_anchor = ScreenRect::new(500, 400, 530, 430);
        let (_, y2) = place_tooltip_around_anchor(work, mid_anchor, 120, 56, 6, 12);
        assert!(y2 < mid_anchor.top);
    }

    #[test]
    fn info_card_and_confirm_layouts_are_well_formed() {
        let confirm = ConfirmDialogLayout::compute(144, 2);
        assert!(confirm.title_rect.right < confirm.close_rect.left);
        assert!(confirm.close_rect.right < confirm.card_rect.right);
        assert!(confirm.cancel_rect.right < confirm.confirm_rect.left);
        assert!(confirm.confirm_rect.bottom < confirm.card_rect.bottom);

        let sections = vec![
            InfoSection {
                title: "搜索语法".into(),
                rows: vec![
                    InfoRow {
                        key: "ext:pdf;docx".into(),
                        desc: "按扩展名筛选".into(),
                    },
                    InfoRow {
                        key: "dir: / file:".into(),
                        desc: "仅文件夹或文件".into(),
                    },
                ],
            },
            InfoSection {
                title: "排除规则".into(),
                rows: vec![InfoRow {
                    key: "node_modules/".into(),
                    desc: "排除目录".into(),
                }],
            },
        ];
        let info = InfoCardLayout::compute(96, &sections, true);
        assert_eq!(info.section_title_rects.len(), 2);
        assert_eq!(info.row_rects.len(), 3);
        assert!(info.title_rect.right < info.close_rect.left);
        assert!(info.card_rect.height() > 140.0);

        let hk = HotkeyRecorderLayout::compute(96);
        assert!(hk.title_rect.right < hk.close_rect.left);
        assert!(hk.pill_rect.bottom < hk.status_rect.top);
        assert!(hk.reset_rect.bottom < hk.card_rect.bottom);
    }
}
