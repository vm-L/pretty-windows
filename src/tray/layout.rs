use crate::deskbox::DeskBoxTrayAction;
use crate::file_searcher::FileSearcherTrayAction;
use crate::taskbar::TaskbarStyle;
use crate::ui::{
    ease_retract, PopupAnimPhase, RectF, DIVIDER_H_DIP, INNER_PAD_DIP, POPUP_FLOAT_GAP_DIP,
    ROW_GAP_DIP, ROW_H_DIP, SHADOW_PAD_DIP,
};

/// Logical width of the primary tray menu card in DIPs.
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRAY_MENU_WIDTH_DIP: f32 = 172.0;

/// Logical width of cascading tray submenu cards (DeskBox, FileSearcher & TaskbarStyle) in DIPs.
#[cfg_attr(not(windows), allow(dead_code))]
pub const TRAY_SUBMENU_WIDTH_DIP: f32 = 184.0;

/// Interactive rows exposed in the primary system tray Liquid Glass popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayMenuItem {
    MediaBar,
    MonitorBar,
    DeskBox,
    FileSearcher,
    TaskbarStyle,
    Autostart,
    Exit,
}

/// Active cascading submenu attached to a primary menu row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TraySubmenuKind {
    DeskBox,
    FileSearcher,
    TaskbarStyle,
}

/// Interactive hover/click targets across the primary card and cascading submenus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayMenuHover {
    Primary(TrayMenuItem),
    SubDeskBox(DeskBoxTrayAction),
    SubFileSearcher(FileSearcherTrayAction),
    SubTaskbarStyle(TaskbarStyle),
}

/// Complete physical-pixel layout snapshot for the cascading tray menu at a given DPI & direction.
#[derive(Clone, Debug)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct TrayMenuLayout {
    pub scale: f32,
    pub win_w: i32,
    pub win_h: i32,
    pub primary_rect: RectF,
    pub sub_style_rect: RectF,
    pub sub_deskbox_rect: RectF,
    pub sub_filesearcher_rect: RectF,
    pub mediabar_rect: RectF,
    pub monitorbar_rect: RectF,
    pub deskbox_rect: RectF,
    pub filesearcher_rect: RectF,
    pub taskbar_style_rect: RectF,
    pub autostart_rect: RectF,
    pub exit_rect: RectF,
    pub sub_style_rects: [RectF; 5],
    pub sub_deskbox_rects: [RectF; 12],
    pub sub_filesearcher_rects: [RectF; 4],
}

#[cfg_attr(not(windows), allow(dead_code))]
impl TrayMenuLayout {
    pub fn compute(dpi: u32, sub_open_left: bool, open_down: bool) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let pri_w = TRAY_MENU_WIDTH_DIP * s;
        let sub_w = TRAY_SUBMENU_WIDTH_DIP * s;
        let inner = INNER_PAD_DIP * s;
        let rh = ROW_H_DIP * s;
        let gap = ROW_GAP_DIP * s;
        let div_h = DIVIDER_H_DIP * s;

        let pri_h = inner * 2.0 + rh * 7.0 + gap * 5.0 + div_h;
        let sub_style_h = inner * 2.0 + rh * 5.0 + gap * 4.0;
        // DeskBox submenu groups:
        // [ToggleEnabled, ToggleHideDesktopIcons]
        // | [NewCollection, NewFolderPortal, NewTodoNote]
        // | [AutoFitAll, LockAll, UnlockAll]
        // | [4 ViewModes]
        let sub_db_h = inner * 2.0 + rh * 12.0 + gap * 8.0 + div_h * 3.0;
        // FileSearcher submenu groups: [ToggleEnabled] | [Hotkey, ExcludeRules, Help]
        let sub_fs_h = inner * 2.0 + rh * 4.0 + gap * 2.0 + div_h;
        let max_card_h = pri_h.max(sub_style_h).max(sub_db_h).max(sub_fs_h);

        let win_w = (pad * 2.0 + pri_w + sub_w).round() as i32;
        let win_h = (pad * 2.0 + max_card_h).round() as i32;
        let content_right = (win_w as f32) - pad;
        let content_bottom = (win_h as f32) - pad;

        let (
            pri_top,
            pri_bottom,
            sub_style_top,
            sub_style_bottom,
            sub_db_top,
            sub_db_bottom,
            sub_fs_top,
            sub_fs_bottom,
        ) = if open_down {
            (
                pad,
                pad + pri_h,
                pad,
                pad + sub_style_h,
                pad,
                pad + sub_db_h,
                pad,
                pad + sub_fs_h,
            )
        } else {
            (
                content_bottom - pri_h,
                content_bottom,
                content_bottom - sub_style_h,
                content_bottom,
                content_bottom - sub_db_h,
                content_bottom,
                content_bottom - sub_fs_h,
                content_bottom,
            )
        };

        let (primary_rect, sub_style_rect, sub_left, sub_right) = if sub_open_left {
            let seam_x = pad + sub_w;
            (
                RectF::new(seam_x, pri_top, content_right, pri_bottom),
                RectF::new(pad, sub_style_top, seam_x, sub_style_bottom),
                pad,
                seam_x,
            )
        } else {
            let seam_x = pad + pri_w;
            (
                RectF::new(pad, pri_top, seam_x, pri_bottom),
                RectF::new(seam_x, sub_style_top, content_right, sub_style_bottom),
                seam_x,
                content_right,
            )
        };

        let px0 = primary_rect.left + inner;
        let px1 = primary_rect.right - inner;
        let mut py = primary_rect.top + inner;

        let mediabar_rect = RectF::new(px0, py, px1, py + rh);
        py = mediabar_rect.bottom + gap;

        let monitorbar_rect = RectF::new(px0, py, px1, py + rh);
        py = monitorbar_rect.bottom + gap;

        let deskbox_rect = RectF::new(px0, py, px1, py + rh);
        py = deskbox_rect.bottom + gap;

        let filesearcher_rect = RectF::new(px0, py, px1, py + rh);
        py = filesearcher_rect.bottom + gap;

        let taskbar_style_rect = RectF::new(px0, py, px1, py + rh);
        py = taskbar_style_rect.bottom + div_h;

        let autostart_rect = RectF::new(px0, py, px1, py + rh);
        py = autostart_rect.bottom + gap;

        let exit_rect = RectF::new(px0, py, px1, py + rh);

        let sub_deskbox_rect = RectF::new(sub_left, sub_db_top, sub_right, sub_db_bottom);
        let sub_filesearcher_rect = RectF::new(sub_left, sub_fs_top, sub_right, sub_fs_bottom);

        let sx0 = sub_style_rect.left + inner;
        let sx1 = sub_style_rect.right - inner;
        let mut sy = sub_style_rect.top + inner;
        let mut sub_style_rects = [RectF::new(0.0, 0.0, 0.0, 0.0); 5];
        for r in &mut sub_style_rects {
            *r = RectF::new(sx0, sy, sx1, sy + rh);
            sy += rh + gap;
        }

        let mut db_y = sub_deskbox_rect.top + inner;
        let mut sub_deskbox_rects = [RectF::new(0.0, 0.0, 0.0, 0.0); 12];
        for (idx, r) in sub_deskbox_rects.iter_mut().enumerate() {
            *r = RectF::new(sx0, db_y, sx1, db_y + rh);
            db_y += rh + if idx == 1 || idx == 4 || idx == 7 {
                div_h
            } else {
                gap
            };
        }

        let mut fs_y = sub_filesearcher_rect.top + inner;
        let mut sub_filesearcher_rects = [RectF::new(0.0, 0.0, 0.0, 0.0); 4];
        for (idx, r) in sub_filesearcher_rects.iter_mut().enumerate() {
            *r = RectF::new(sx0, fs_y, sx1, fs_y + rh);
            fs_y += rh + if idx == 0 { div_h } else { gap };
        }

        Self {
            scale: s,
            win_w,
            win_h,
            primary_rect,
            sub_style_rect,
            sub_deskbox_rect,
            sub_filesearcher_rect,
            mediabar_rect,
            monitorbar_rect,
            deskbox_rect,
            filesearcher_rect,
            taskbar_style_rect,
            autostart_rect,
            exit_rect,
            sub_style_rects,
            sub_deskbox_rects,
            sub_filesearcher_rects,
        }
    }

    pub fn sub_rect_for(&self, kind: TraySubmenuKind) -> RectF {
        match kind {
            TraySubmenuKind::DeskBox => self.sub_deskbox_rect,
            TraySubmenuKind::FileSearcher => self.sub_filesearcher_rect,
            TraySubmenuKind::TaskbarStyle => self.sub_style_rect,
        }
    }

    pub fn primary_rows(&self) -> [(TrayMenuItem, RectF); 7] {
        [
            (TrayMenuItem::MediaBar, self.mediabar_rect),
            (TrayMenuItem::MonitorBar, self.monitorbar_rect),
            (TrayMenuItem::DeskBox, self.deskbox_rect),
            (TrayMenuItem::FileSearcher, self.filesearcher_rect),
            (TrayMenuItem::TaskbarStyle, self.taskbar_style_rect),
            (TrayMenuItem::Autostart, self.autostart_rect),
            (TrayMenuItem::Exit, self.exit_rect),
        ]
    }

    pub fn sub_rows(&self) -> [(TaskbarStyle, RectF); 5] {
        [
            (TaskbarStyle::ALL[0], self.sub_style_rects[0]),
            (TaskbarStyle::ALL[1], self.sub_style_rects[1]),
            (TaskbarStyle::ALL[2], self.sub_style_rects[2]),
            (TaskbarStyle::ALL[3], self.sub_style_rects[3]),
            (TaskbarStyle::ALL[4], self.sub_style_rects[4]),
        ]
    }

    pub fn sub_deskbox_rows(&self) -> [(DeskBoxTrayAction, RectF); 12] {
        [
            (DeskBoxTrayAction::ALL[0], self.sub_deskbox_rects[0]),
            (DeskBoxTrayAction::ALL[1], self.sub_deskbox_rects[1]),
            (DeskBoxTrayAction::ALL[2], self.sub_deskbox_rects[2]),
            (DeskBoxTrayAction::ALL[3], self.sub_deskbox_rects[3]),
            (DeskBoxTrayAction::ALL[4], self.sub_deskbox_rects[4]),
            (DeskBoxTrayAction::ALL[5], self.sub_deskbox_rects[5]),
            (DeskBoxTrayAction::ALL[6], self.sub_deskbox_rects[6]),
            (DeskBoxTrayAction::ALL[7], self.sub_deskbox_rects[7]),
            (DeskBoxTrayAction::ALL[8], self.sub_deskbox_rects[8]),
            (DeskBoxTrayAction::ALL[9], self.sub_deskbox_rects[9]),
            (DeskBoxTrayAction::ALL[10], self.sub_deskbox_rects[10]),
            (DeskBoxTrayAction::ALL[11], self.sub_deskbox_rects[11]),
        ]
    }

    pub fn sub_filesearcher_rows(&self) -> [(FileSearcherTrayAction, RectF); 4] {
        [
            (FileSearcherTrayAction::ALL[0], self.sub_filesearcher_rects[0]),
            (FileSearcherTrayAction::ALL[1], self.sub_filesearcher_rects[1]),
            (FileSearcherTrayAction::ALL[2], self.sub_filesearcher_rects[2]),
            (FileSearcherTrayAction::ALL[3], self.sub_filesearcher_rects[3]),
        ]
    }

    pub fn visible_contains(
        &self,
        x: f32,
        y: f32,
        active_submenu: Option<TraySubmenuKind>,
    ) -> bool {
        self.primary_rect.contains(x, y)
            || active_submenu.is_some_and(|kind| self.sub_rect_for(kind).contains(x, y))
    }

    pub fn hit_test(
        &self,
        x: f32,
        y: f32,
        active_submenu: Option<TraySubmenuKind>,
    ) -> Option<TrayMenuHover> {
        if self.primary_rect.contains(x, y) {
            for (item, rect) in self.primary_rows() {
                if rect.contains(x, y) {
                    return Some(TrayMenuHover::Primary(item));
                }
            }
            return None;
        }
        match active_submenu {
            Some(TraySubmenuKind::DeskBox) if self.sub_deskbox_rect.contains(x, y) => {
                for (action, rect) in self.sub_deskbox_rows() {
                    if rect.contains(x, y) {
                        return Some(TrayMenuHover::SubDeskBox(action));
                    }
                }
            }
            Some(TraySubmenuKind::FileSearcher) if self.sub_filesearcher_rect.contains(x, y) => {
                for (action, rect) in self.sub_filesearcher_rows() {
                    if rect.contains(x, y) {
                        return Some(TrayMenuHover::SubFileSearcher(action));
                    }
                }
            }
            Some(TraySubmenuKind::TaskbarStyle) if self.sub_style_rect.contains(x, y) => {
                for (style, rect) in self.sub_rows() {
                    if rect.contains(x, y) {
                        return Some(TrayMenuHover::SubTaskbarStyle(style));
                    }
                }
            }
            _ => {}
        }
        None
    }
}

/// Shifts an anchor cursor point resting on a docked taskbar outward to match
/// `POPUP_FLOAT_GAP_DIP` above/beside the taskbar edge, while preserving clicks inside
/// the work area (such as inside the overflow tray flyout) or on auto-hide taskbars.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(windows), allow(dead_code))]
pub fn adjust_tray_anchor_for_work_area(
    cursor_x: i32,
    cursor_y: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    mon_left: i32,
    mon_top: i32,
    mon_right: i32,
    mon_bottom: i32,
    dpi: u32,
) -> (i32, i32) {
    let s = (dpi.max(96) as f32) / 96.0;
    let cursor_offset = (2.0 * s).round() as i32;
    let float_gap = (POPUP_FLOAT_GAP_DIP * s).round() as i32;
    let pad_adj = (float_gap - cursor_offset).max(0);

    let mut adj_x = cursor_x;
    let mut adj_y = cursor_y;

    if work_bottom < mon_bottom && cursor_y >= work_bottom - float_gap {
        adj_y = work_bottom - pad_adj;
    } else if work_top > mon_top && cursor_y <= work_top + float_gap {
        adj_y = work_top + pad_adj;
    } else if work_right < mon_right && cursor_x >= work_right - float_gap {
        adj_x = work_right - pad_adj;
    } else if work_left > mon_left && cursor_x <= work_left + float_gap {
        adj_x = work_left + pad_adj;
    }

    (adj_x, adj_y)
}

/// Computes `(win_x, win_y, sub_open_left, open_down)` anchored to `(cursor_x, cursor_y)`
/// within full monitor bounds `[mon_left..mon_right, mon_top..mon_bottom]`.
/// Primary prefers right-up; submenu opens to the side with space (preferring right of primary).
#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(windows), allow(dead_code))]
pub fn compute_tray_cascading_placement(
    cursor_x: i32,
    cursor_y: i32,
    mon_left: i32,
    mon_top: i32,
    mon_right: i32,
    mon_bottom: i32,
    dpi: u32,
) -> (i32, i32, bool, bool) {
    let base = TrayMenuLayout::compute(dpi, false, false);
    let s = base.scale;
    let pad = (SHADOW_PAD_DIP * s).round() as i32;
    let pri_w = base.primary_rect.width().round() as i32;
    let sub_w = base.sub_style_rect.width().round() as i32;
    let total_w = (base.win_w - pad * 2).max(1);
    let max_card_h = (base.win_h - pad * 2).max(1);
    let screen_margin = (4.0 * s).round() as i32;
    let cursor_offset = (2.0 * s).round() as i32;

    let min_pri_left = mon_left + screen_margin;
    let max_pri_left = (mon_right - screen_margin - pri_w).max(min_pri_left);
    let raw_pri_left = if cursor_x + cursor_offset + pri_w <= mon_right - screen_margin {
        cursor_x + cursor_offset
    } else {
        cursor_x - cursor_offset - pri_w
    };
    let pri_left = raw_pri_left.clamp(min_pri_left, max_pri_left);

    let right_room = (mon_right - screen_margin) - (pri_left + pri_w);
    let left_room = pri_left - (mon_left + screen_margin);
    let sub_open_left = if right_room >= sub_w {
        false
    } else if left_room >= sub_w {
        true
    } else {
        left_room > right_room
    };

    let min_card_top = mon_top + screen_margin;
    let max_card_top = (mon_bottom - screen_margin - max_card_h).max(min_card_top);
    let (raw_card_top, open_down) = if cursor_y - cursor_offset - max_card_h >= min_card_top {
        (cursor_y - cursor_offset - max_card_h, false)
    } else {
        (cursor_y + cursor_offset, true)
    };
    let card_top = raw_card_top.clamp(min_card_top, max_card_top);
    let win_y = card_top - pad;

    let placed_layout = TrayMenuLayout::compute(dpi, sub_open_left, open_down);
    let pri_offset_in_win = placed_layout.primary_rect.left.round() as i32;
    let raw_win_x = pri_left - pri_offset_in_win;
    let min_win_x = mon_left + screen_margin - pad;
    let max_win_x = (mon_right - screen_margin - total_w - pad).max(min_win_x);
    let win_x = raw_win_x.clamp(min_win_x, max_win_x);

    (win_x, win_y, sub_open_left, open_down)
}

/// Computes the animated card bounds while opening, steady, or retracting.
/// Anchors to `target.bottom` when expanding upward (`!open_down`) and `target.top` when expanding downward (`open_down`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn animated_tray_card_rect(
    target: RectF,
    win_h: f32,
    phase: PopupAnimPhase,
    open_pos: f32,
    close_progress: f32,
    open_down: bool,
    s: f32,
) -> RectF {
    let target_h = target.height().max(1.0);
    let min_h = (38.0 * s).min(target_h * 0.65);
    let h = match phase {
        PopupAnimPhase::Opening => (min_h + (target_h - min_h) * open_pos.max(0.0)).max(min_h),
        PopupAnimPhase::Open => return target,
        PopupAnimPhase::Closing => {
            let r = ease_retract(close_progress);
            (target_h * (1.0 - 0.42 * r)).max(min_h)
        }
    };
    if open_down {
        let max_bottom = (win_h - 4.0 * s).max(target.bottom);
        RectF::new(
            target.left,
            target.top,
            target.right,
            (target.top + h).min(max_bottom),
        )
    } else {
        RectF::new(
            target.left,
            (target.bottom - h).max(4.0 * s),
            target.right,
            target.bottom,
        )
    }
}

pub const TRAY_EVENT_LBUTTONUP: u32 = 0x0202;
pub const TRAY_EVENT_RBUTTONUP: u32 = 0x0205;
pub const TRAY_EVENT_CONTEXTMENU: u32 = 0x007B;
pub const TRAY_EVENT_NIN_SELECT: u32 = 0x0400;
pub const TRAY_EVENT_NIN_KEYSELECT: u32 = 0x0401;

const TRAY_COMPANION_DEDUP_MS: u64 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum TrayTriggerKind {
    Left,
    Right,
    Keyboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct TrayClickDecision {
    pub kind: TrayTriggerKind,
    pub use_cursor: bool,
}

/// Filters Win11 `NOTIFYICON_VERSION_4` tray callback events reliably:
/// accepts both mouse-up and shell semantic events (preventing lost clicks on slight pointer drift)
/// while deduplicating companion events emitted for the same physical click.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct TrayClickFilter {
    last: Option<(TrayTriggerKind, u32, u64)>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl TrayClickFilter {
    pub fn evaluate(&mut self, event: u32, now_ms: u64) -> Option<TrayClickDecision> {
        let (kind, use_cursor) = match event {
            TRAY_EVENT_LBUTTONUP | TRAY_EVENT_NIN_SELECT => (TrayTriggerKind::Left, true),
            TRAY_EVENT_RBUTTONUP | TRAY_EVENT_CONTEXTMENU => (TrayTriggerKind::Right, true),
            TRAY_EVENT_NIN_KEYSELECT => (TrayTriggerKind::Keyboard, false),
            _ => return None,
        };

        if let Some((prev_kind, prev_event, prev_ms)) = self.last {
            if prev_kind == kind
                && prev_event != event
                && now_ms.saturating_sub(prev_ms) < TRAY_COMPANION_DEDUP_MS
            {
                return None;
            }
        }

        self.last = Some((kind, event, now_ms));
        Some(TrayClickDecision { kind, use_cursor })
    }

    /// Updates the timestamp of the last handled event after synchronous menu opening completes,
    /// preventing a queued companion event (`NIN_SELECT` / `WM_CONTEXTMENU`) from the same physical
    /// click from slipping past dedup when first-open rendering takes longer than `TRAY_COMPANION_DEDUP_MS`.
    pub fn mark_handled_at(&mut self, completed_ms: u64) {
        if let Some((_, _, ref mut prev_ms)) = self.last {
            *prev_ms = completed_ms.max(*prev_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cascading_layout_orders_rows_cleanly_in_all_orientations() {
        for dpi in [96u32, 144, 192] {
            for (sub_open_left, open_down) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let layout = TrayMenuLayout::compute(dpi, sub_open_left, open_down);
                let s = layout.scale;

                assert!(layout.primary_rect.left >= 0.0);
                assert!(layout.primary_rect.right <= layout.win_w as f32);
                assert!(layout.sub_style_rect.left >= 0.0);
                assert!(layout.sub_style_rect.right <= layout.win_w as f32);
                assert!(layout.sub_deskbox_rect.left >= 0.0);
                assert!(layout.sub_deskbox_rect.right <= layout.win_w as f32);
                assert!(layout.sub_deskbox_rect.top >= 0.0);
                assert!(layout.sub_deskbox_rect.bottom <= layout.win_h as f32);
                let db_cy = (layout.deskbox_rect.top + layout.deskbox_rect.bottom) * 0.5;
                assert!(db_cy >= layout.sub_deskbox_rect.top && db_cy <= layout.sub_deskbox_rect.bottom);

                if sub_open_left {
                    assert!((layout.sub_style_rect.right - layout.primary_rect.left).abs() < 1e-3);
                    assert!((layout.sub_deskbox_rect.right - layout.primary_rect.left).abs() < 1e-3);
                } else {
                    assert!((layout.primary_rect.right - layout.sub_style_rect.left).abs() < 1e-3);
                    assert!((layout.primary_rect.right - layout.sub_deskbox_rect.left).abs() < 1e-3);
                }
                if open_down {
                    assert!((layout.primary_rect.top - layout.sub_style_rect.top).abs() < 1e-3);
                    assert!((layout.primary_rect.top - layout.sub_deskbox_rect.top).abs() < 1e-3);
                } else {
                    assert!((layout.primary_rect.bottom - layout.sub_style_rect.bottom).abs() < 1e-3);
                    assert!((layout.primary_rect.bottom - layout.sub_deskbox_rect.bottom).abs() < 1e-3);
                }

                assert!(layout.mediabar_rect.bottom < layout.monitorbar_rect.top);
                assert!(
                    (layout.monitorbar_rect.top - layout.mediabar_rect.bottom - ROW_GAP_DIP * s)
                        .abs()
                        < 0.05
                );
                assert!(layout.monitorbar_rect.bottom < layout.deskbox_rect.top);
                assert!(
                    (layout.deskbox_rect.top - layout.monitorbar_rect.bottom - ROW_GAP_DIP * s)
                        .abs()
                        < 0.05
                );
                assert!(layout.deskbox_rect.bottom < layout.filesearcher_rect.top);
                assert!(
                    (layout.filesearcher_rect.top - layout.deskbox_rect.bottom - ROW_GAP_DIP * s)
                        .abs()
                        < 0.05
                );
                assert!(layout.filesearcher_rect.bottom < layout.taskbar_style_rect.top);
                assert!(
                    (layout.taskbar_style_rect.top - layout.filesearcher_rect.bottom
                        - ROW_GAP_DIP * s)
                        .abs()
                        < 0.05
                );
                assert!(
                    (layout.autostart_rect.top - layout.taskbar_style_rect.bottom
                        - DIVIDER_H_DIP * s)
                        .abs()
                        < 0.05
                );
                assert!(
                    (layout.exit_rect.top - layout.autostart_rect.bottom - ROW_GAP_DIP * s).abs()
                        < 0.05
                );
                assert!(layout.exit_rect.bottom <= layout.primary_rect.bottom);

                for pair in layout.sub_style_rects.windows(2) {
                    assert!((pair[1].top - pair[0].bottom - ROW_GAP_DIP * s).abs() < 0.05);
                }
                assert!(layout.sub_style_rects[4].bottom <= layout.sub_style_rect.bottom);

                for (idx, pair) in layout.sub_deskbox_rects.windows(2).enumerate() {
                    let expected_gap = if idx == 1 || idx == 4 || idx == 7 {
                        DIVIDER_H_DIP * s
                    } else {
                        ROW_GAP_DIP * s
                    };
                    assert!((pair[1].top - pair[0].bottom - expected_gap).abs() < 0.05);
                }
                assert!(layout.sub_deskbox_rects[11].bottom <= layout.sub_deskbox_rect.bottom);
            }
        }
    }

    #[test]
    fn hit_test_and_visible_bounds_respect_submenu_state() {
        let layout = TrayMenuLayout::compute(96, false, false);
        let px = (layout.primary_rect.left + layout.primary_rect.right) * 0.5;
        let sx = (layout.sub_style_rect.left + layout.sub_style_rect.right) * 0.5;

        assert_eq!(
            layout.hit_test(
                px,
                (layout.mediabar_rect.top + layout.mediabar_rect.bottom) * 0.5,
                None
            ),
            Some(TrayMenuHover::Primary(TrayMenuItem::MediaBar))
        );
        assert_eq!(
            layout.hit_test(
                px,
                (layout.monitorbar_rect.top + layout.monitorbar_rect.bottom) * 0.5,
                None
            ),
            Some(TrayMenuHover::Primary(TrayMenuItem::MonitorBar))
        );
        assert_eq!(
            layout.hit_test(
                px,
                (layout.deskbox_rect.top + layout.deskbox_rect.bottom) * 0.5,
                None
            ),
            Some(TrayMenuHover::Primary(TrayMenuItem::DeskBox))
        );
        assert_eq!(
            layout.hit_test(
                px,
                (layout.taskbar_style_rect.top + layout.taskbar_style_rect.bottom) * 0.5,
                None
            ),
            Some(TrayMenuHover::Primary(TrayMenuItem::TaskbarStyle))
        );

        let div_y = (layout.taskbar_style_rect.bottom + layout.autostart_rect.top) * 0.5;
        assert!(layout.visible_contains(px, div_y, None));
        assert_eq!(layout.hit_test(px, div_y, None), None);

        // Submenu region must remain click-through and un-hittable while closed
        let sub2_y = (layout.sub_style_rects[2].top + layout.sub_style_rects[2].bottom) * 0.5;
        assert!(!layout.visible_contains(sx, sub2_y, None));
        assert_eq!(layout.hit_test(sx, sub2_y, None), None);

        // Once submenu opens, TaskbarStyle (5 rows) and DeskBox (2 rows) hit accurately
        assert!(layout.visible_contains(sx, sub2_y, Some(TraySubmenuKind::TaskbarStyle)));
        assert_eq!(
            layout.hit_test(sx, sub2_y, Some(TraySubmenuKind::TaskbarStyle)),
            Some(TrayMenuHover::SubTaskbarStyle(TaskbarStyle::ALL[2]))
        );

        let db_row2_y = (layout.sub_deskbox_rects[2].top + layout.sub_deskbox_rects[2].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row2_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row2_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::NewCollection))
        );
        let db_row3_y = (layout.sub_deskbox_rects[3].top + layout.sub_deskbox_rects[3].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row3_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row3_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::NewFolderPortal))
        );
        let db_row4_y = (layout.sub_deskbox_rects[4].top + layout.sub_deskbox_rects[4].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row4_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row4_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::NewTodoNote))
        );
        let db_row5_y = (layout.sub_deskbox_rects[5].top + layout.sub_deskbox_rects[5].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row5_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row5_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::AutoFitAll))
        );
        let db_row6_y = (layout.sub_deskbox_rects[6].top + layout.sub_deskbox_rects[6].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row6_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row6_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::LockAll))
        );
        let db_row7_y = (layout.sub_deskbox_rects[7].top + layout.sub_deskbox_rects[7].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row7_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row7_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::UnlockAll))
        );
        let db_row11_y =
            (layout.sub_deskbox_rects[11].top + layout.sub_deskbox_rects[11].bottom) * 0.5;
        assert!(layout.visible_contains(sx, db_row11_y, Some(TraySubmenuKind::DeskBox)));
        assert_eq!(
            layout.hit_test(sx, db_row11_y, Some(TraySubmenuKind::DeskBox)),
            Some(TrayMenuHover::SubDeskBox(DeskBoxTrayAction::ALL[11]))
        );
        // Outside the shorter 5-row TaskbarStyle card remains click-through
        let above_style_y = layout.sub_style_rect.top - 8.0;
        assert!(!layout.visible_contains(sx, above_style_y, Some(TraySubmenuKind::TaskbarStyle)));
        assert_eq!(layout.hit_test(sx, above_style_y, Some(TraySubmenuKind::TaskbarStyle)), None);
    }

    #[test]
    fn cascading_placement_handles_all_four_quadrants_and_submenu_flip() {
        let layout_r = TrayMenuLayout::compute(96, false, false);
        let pad = SHADOW_PAD_DIP as i32;
        let pri_w = layout_r.primary_rect.width().round() as i32;
        let sub_w = layout_r.sub_style_rect.width().round() as i32;
        let pri_h = layout_r.primary_rect.height().round() as i32;
        let max_h = pri_h
            .max(layout_r.sub_style_rect.height().round() as i32)
            .max(layout_r.sub_deskbox_rect.height().round() as i32);

        // 1. Mid-screen overflow click: right-up + submenu to right of primary
        let (x1, y1, sub_left1, down1) =
            compute_tray_cascading_placement(1200, 820, 0, 0, 1920, 1080, 96);
        assert!(!sub_left1);
        assert!(!down1);
        assert_eq!(x1 + pad, 1200 + 2);
        assert_eq!(y1 + pad + max_h, 820 - 2);

        // 2. Bottom-right taskbar tray click: flips primary left-up AND submenu left of primary
        let (x2, y2, sub_left2, down2) =
            compute_tray_cascading_placement(1880, 1060, 0, 0, 1920, 1080, 96);
        assert!(sub_left2);
        assert!(!down2);
        assert_eq!(x2 + pad + sub_w + pri_w, 1880 - 2);
        assert_eq!(y2 + pad + max_h, 1060 - 2);

        // 3. Cursor allows primary right, but not submenu right -> primary stays right, submenu flips left
        let (x3, _, sub_left3, down3) =
            compute_tray_cascading_placement(1700, 700, 0, 0, 1920, 1080, 96);
        assert!(sub_left3);
        assert!(!down3);
        assert_eq!(x3 + pad + sub_w, 1700 + 2);

        // 4. Top-left edge: flips downward + submenu right
        let (x4, y4, sub_left4, down4) =
            compute_tray_cascading_placement(30, 40, 0, 0, 1920, 1080, 96);
        assert!(!sub_left4);
        assert!(down4);
        assert_eq!(x4 + pad, 30 + 2);
        assert_eq!(y4 + pad, 40 + 2);
        assert!(y4 + pad + pri_h <= 1080 - 4);

        // 5. Extreme corners & secondary monitor negative bounds clamp cleanly
        for (cx, cy, ml, mt, mr, mb) in [
            (0, 0, 0, 0, 1920, 1080),
            (1919, 1079, 0, 0, 1920, 1080),
            (-5, 1078, -1920, 0, 0, 1080),
            (-1918, 2, -1920, 0, 0, 1080),
        ] {
            let (wx, wy, sl, _) = compute_tray_cascading_placement(cx, cy, ml, mt, mr, mb, 144);
            let l_hi = TrayMenuLayout::compute(144, sl, false);
            let pad_hi = (SHADOW_PAD_DIP * l_hi.scale).round() as i32;
            let margin_hi = (4.0 * l_hi.scale).round() as i32;
            let vis_w = l_hi.win_w - pad_hi * 2;
            let vis_h = l_hi.win_h - pad_hi * 2;
            assert!(wx + pad_hi >= ml + margin_hi);
            assert!(wx + pad_hi + vis_w <= mr - margin_hi);
            assert!(wy + pad_hi >= mt + margin_hi);
            assert!(wy + pad_hi + vis_h <= mb - margin_hi);
        }
    }

    #[test]
    fn animated_tray_card_anchors_cleanly_for_both_vertical_directions() {
        let layout = TrayMenuLayout::compute(96, false, false);
        let target = layout.primary_rect;
        let win_h = layout.win_h as f32;
        for step in 0..=20 {
            let p = (step as f32) / 20.0;
            let op_up = animated_tray_card_rect(
                target,
                win_h,
                PopupAnimPhase::Opening,
                0.10 + 0.96 * p,
                0.0,
                false,
                1.0,
            );
            assert!((op_up.bottom - target.bottom).abs() < 1e-4);
            assert!(op_up.top >= 4.0);
            assert!(op_up.height() >= 38.0);

            let op_dn = animated_tray_card_rect(
                target,
                win_h,
                PopupAnimPhase::Opening,
                0.10 + 0.96 * p,
                0.0,
                true,
                1.0,
            );
            assert!((op_dn.top - target.top).abs() < 1e-4);
            assert!(op_dn.bottom <= win_h - 4.0);
            assert!(op_dn.height() >= 38.0);
        }
    }

    #[test]
    fn tray_click_filter_handles_v4_companions_drift_and_rapid_clicks() {
        const WM_MOUSEMOVE_EV: u32 = 0x0200;
        const WM_LBUTTONDOWN_EV: u32 = 0x0201;
        const WM_LBUTTONDBLCLK_EV: u32 = 0x0203;
        const WM_RBUTTONDOWN_EV: u32 = 0x0204;

        let mut filter = TrayClickFilter::default();

        // Down / move / double-click noise is ignored cleanly
        assert_eq!(filter.evaluate(WM_MOUSEMOVE_EV, 10), None);
        assert_eq!(filter.evaluate(WM_LBUTTONDOWN_EV, 12), None);
        assert_eq!(filter.evaluate(WM_RBUTTONDOWN_EV, 14), None);
        assert_eq!(filter.evaluate(WM_LBUTTONDBLCLK_EV, 16), None);

        // 1. Slight pointer drift on Win11: WM_LBUTTONUP fires WITHOUT NIN_SELECT -> still opens!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_LBUTTONUP, 100),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Left,
                use_cursor: true,
            })
        );

        // 2. Same click later arrives normally: WM_LBUTTONUP + NIN_SELECT 2ms apart -> companion deduped!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_LBUTTONUP, 400),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Left,
                use_cursor: true,
            })
        );
        assert_eq!(filter.evaluate(TRAY_EVENT_NIN_SELECT, 402), None);

        // 3. Reverse companion ordering on right click: WM_CONTEXTMENU then WM_RBUTTONUP -> deduped!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_CONTEXTMENU, 700),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Right,
                use_cursor: true,
            })
        );
        assert_eq!(filter.evaluate(TRAY_EVENT_RBUTTONUP, 703), None);

        // 4. Right click firing only WM_RBUTTONUP (without WM_CONTEXTMENU) still triggers!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_RBUTTONUP, 900),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Right,
                use_cursor: true,
            })
        );

        // 5. Rapid successive physical left clicks within 60ms (same event code) both fire!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_LBUTTONUP, 1000),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Left,
                use_cursor: true,
            })
        );
        assert_eq!(filter.evaluate(TRAY_EVENT_NIN_SELECT, 1001), None);
        assert_eq!(
            filter.evaluate(TRAY_EVENT_LBUTTONUP, 1060),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Left,
                use_cursor: true,
            })
        );
        assert_eq!(filter.evaluate(TRAY_EVENT_NIN_SELECT, 1061), None);

        // 6. Cold first-open takes 240ms: queued companion NIN_SELECT arrives right after show() returns -> deduped!
        assert_eq!(
            filter.evaluate(TRAY_EVENT_LBUTTONUP, 1500),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Left,
                use_cursor: true,
            })
        );
        filter.mark_handled_at(1740);
        assert_eq!(filter.evaluate(TRAY_EVENT_NIN_SELECT, 1742), None);

        // 7. Keyboard activation uses tray icon rect anchor (`use_cursor: false`)
        assert_eq!(
            filter.evaluate(TRAY_EVENT_NIN_KEYSELECT, 2000),
            Some(TrayClickDecision {
                kind: TrayTriggerKind::Keyboard,
                use_cursor: false,
            })
        );
    }

    #[test]
    fn tray_anchor_floats_above_docked_taskbar_and_preserves_overflow_clicks() {
        // Bottom docked taskbar (work 0..1032 on 1920x1080): pinned tray click at y=1056 lifts to work_bottom - 5
        // so compute_tray_cascading_placement (-2) leaves card bottom at 1032 - 7 = 1025 (exact 7 DIP float gap).
        let (ax, ay) =
            adjust_tray_anchor_for_work_area(1720, 1056, 0, 0, 1920, 1032, 0, 0, 1920, 1080, 96);
        assert_eq!((ax, ay), (1720, 1027));
        let layout = TrayMenuLayout::compute(96, true, false);
        let card_bottom_in_win = layout.primary_rect.bottom.round() as i32;
        let (_, wy, _, down) =
            compute_tray_cascading_placement(ax, ay, 0, 0, 1920, 1080, 96);
        assert!(!down);
        assert_eq!(wy + card_bottom_in_win, 1032 - 7);

        // Overflow flyout click well above taskbar (y=960) stays anchored directly at cursor.
        assert_eq!(
            adjust_tray_anchor_for_work_area(1720, 960, 0, 0, 1920, 1032, 0, 0, 1920, 1080, 96),
            (1720, 960)
        );

        // Auto-hide taskbar (work == monitor) preserves cursor anchor untouched.
        assert_eq!(
            adjust_tray_anchor_for_work_area(1720, 1068, 0, 0, 1920, 1080, 0, 0, 1920, 1080, 96),
            (1720, 1068)
        );

        // Top, right, and left docked taskbars float cleanly inward by POPUP_FLOAT_GAP_DIP (7 DIP).
        assert_eq!(
            adjust_tray_anchor_for_work_area(1720, 20, 0, 48, 1920, 1080, 0, 0, 1920, 1080, 96),
            (1720, 53)
        );
        assert_eq!(
            adjust_tray_anchor_for_work_area(1895, 900, 0, 0, 1872, 1080, 0, 0, 1920, 1080, 96),
            (1867, 900)
        );
        assert_eq!(
            adjust_tray_anchor_for_work_area(24, 900, 48, 0, 1920, 1080, 0, 0, 1920, 1080, 96),
            (53, 900)
        );
    }
}
