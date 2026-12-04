//! Cross-platform geometry, scrolling, window anchoring, and hit testing for the
//! MonitorBar Liquid Glass connected-device battery panel.

use crate::ui::{RectF, POPUP_FLOAT_GAP_DIP};

pub const PANEL_W_DIP: f32 = 296.0;
pub const INNER_PAD_DIP: f32 = 10.0;
pub const SHADOW_PAD_DIP: f32 = 22.0;
pub const HEADER_H_DIP: f32 = 30.0;
pub const HEADER_GAP_DIP: f32 = 6.0;
pub const CARD_H_DIP: f32 = 50.0;
pub const CARD_GAP_DIP: f32 = 5.0;
pub const MAX_VISIBLE_CARDS: usize = 5;
pub const EMPTY_STATE_H_DIP: f32 = 68.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePanelHitZone {
    None,
    RefreshBtn,
    Card(usize),
}

/// Computes the Liquid Glass inline rename input pill rectangle inside a device card.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn card_name_edit_rect(card_rect: RectF, s: f32) -> RectF {
    let text_l = card_rect.left + 48.0 * s;
    let right_l = card_rect.right - 82.0 * s;
    let left = text_l - 4.0 * s;
    let right = (right_l - 5.0 * s).max(left + 48.0 * s);
    RectF::new(left, card_rect.top + 4.0 * s, right, card_rect.top + 26.0 * s)
}

#[derive(Clone, Debug)]
pub struct DevicePanelLayout {
    pub scale: f32,
    pub win_w: i32,
    pub win_h: i32,
    pub card_rect: RectF,
    pub title_rect: RectF,
    pub refresh_btn_rect: RectF,
    pub card_rects: Vec<(usize, RectF)>,
    pub empty_rect: Option<RectF>,
    pub scrollbar_thumb: Option<RectF>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub scroll_offset: usize,
}

impl DevicePanelLayout {
    /// Computes deterministic pixel-space layout for `total_items` devices at `scroll_offset`.
    pub fn compute(total_items: usize, scroll_offset: usize, dpi: u32) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let inner = INNER_PAD_DIP * s;
        let panel_w = PANEL_W_DIP * s;

        let max_scroll = total_items.saturating_sub(MAX_VISIBLE_CARDS);
        let scroll = scroll_offset.min(max_scroll);
        let visible_count = total_items.saturating_sub(scroll).min(MAX_VISIBLE_CARDS);

        let header_h = HEADER_H_DIP * s;
        let header_gap = HEADER_GAP_DIP * s;
        let card_h = CARD_H_DIP * s;
        let card_gap = CARD_GAP_DIP * s;

        let list_h = if visible_count == 0 {
            EMPTY_STATE_H_DIP * s
        } else {
            (visible_count as f32) * card_h + ((visible_count - 1) as f32) * card_gap
        };

        let panel_h = inner + header_h + header_gap + list_h + inner;
        let win_w = (panel_w + pad * 2.0).ceil() as i32;
        let win_h = (panel_h + pad * 2.0).ceil() as i32;

        let card_rect = RectF::new(pad, pad, pad + panel_w, pad + panel_h);
        let x0 = card_rect.left + inner;
        let x1 = card_rect.right - inner;
        let mut y = card_rect.top + inner;

        let btn_size = 26.0 * s;
        let btn_y = y + (header_h - btn_size) * 0.5;
        let refresh_btn_rect = RectF::new(x1 - btn_size, btn_y, x1, btn_y + btn_size);
        let title_rect = RectF::new(x0 + 4.0 * s, y, refresh_btn_rect.left - 8.0 * s, y + header_h);
        y += header_h + header_gap;

        let has_scrollbar = total_items > MAX_VISIBLE_CARDS;
        let list_right = if has_scrollbar { x1 - 6.0 * s } else { x1 };
        let list_top = y;
        let list_bottom = y + list_h;

        let mut card_rects = Vec::with_capacity(visible_count);
        let mut empty_rect = None;
        if visible_count == 0 {
            empty_rect = Some(RectF::new(x0, y, x1, y + list_h));
        } else {
            for i in 0..visible_count {
                let r = RectF::new(x0, y, list_right, y + card_h);
                card_rects.push((scroll + i, r));
                y += card_h + if i + 1 < visible_count { card_gap } else { 0.0 };
            }
        }

        let scrollbar_thumb = if has_scrollbar && total_items > 0 {
            let track_top = list_top + 3.0 * s;
            let track_bot = list_bottom - 3.0 * s;
            let track_h = (track_bot - track_top).max(12.0 * s);
            let ratio = (MAX_VISIBLE_CARDS as f32) / (total_items as f32);
            let thumb_h = (track_h * ratio).max(18.0 * s);
            let scroll_t = if max_scroll > 0 {
                (scroll as f32) / (max_scroll as f32)
            } else {
                0.0
            };
            let thumb_top = track_top + (track_h - thumb_h) * scroll_t;
            Some(RectF::new(
                x1 - 3.0 * s,
                thumb_top,
                x1 - 0.5 * s,
                thumb_top + thumb_h,
            ))
        } else {
            None
        };

        Self {
            scale: s,
            win_w,
            win_h,
            card_rect,
            title_rect,
            refresh_btn_rect,
            card_rects,
            empty_rect,
            scrollbar_thumb,
            scroll_offset: scroll,
        }
    }

    /// Hit-tests a window-client coordinate against interactive controls.
    pub fn hit_test(&self, x: f32, y: f32) -> DevicePanelHitZone {
        if !self.card_rect.contains(x, y) {
            return DevicePanelHitZone::None;
        }
        if self.refresh_btn_rect.contains(x, y) {
            return DevicePanelHitZone::RefreshBtn;
        }
        for &(idx, r) in &self.card_rects {
            if r.contains(x, y) {
                return DevicePanelHitZone::Card(idx);
            }
        }
        DevicePanelHitZone::None
    }
}

/// Computes top-left screen coordinates `(win_x, win_y)` floating `POPUP_FLOAT_GAP_DIP` above
/// the MonitorBar anchor rect, centered horizontally and clamped cleanly inside `work_rect`.
pub fn compute_device_panel_origin(
    anchor_left: i32,
    anchor_top: i32,
    anchor_right: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    win_w: i32,
    win_h: i32,
    dpi: u32,
) -> (i32, i32) {
    let s = (dpi.max(96) as f32) / 96.0;
    let pad = (SHADOW_PAD_DIP * s).round() as i32;
    let gap = (POPUP_FLOAT_GAP_DIP * s).round() as i32;
    let margin = (8.0 * s).round() as i32;

    let card_w = (win_w - pad * 2).max(1);
    let card_h = (win_h - pad * 2).max(1);

    let anchor_cx = (anchor_left + anchor_right) / 2;
    let mut card_x = anchor_cx - card_w / 2;
    let min_card_x = work_left + margin;
    let max_card_x = (work_right - margin - card_w).max(min_card_x);
    card_x = card_x.clamp(min_card_x, max_card_x);

    let mut card_y = anchor_top - gap - card_h;
    let min_card_y = work_top + margin;
    let max_card_y = (work_bottom - margin - card_h).max(min_card_y);
    card_y = card_y.clamp(min_card_y, max_card_y);

    (card_x - pad, card_y - pad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_layout_contains_empty_state_and_no_scrollbar() {
        let l = DevicePanelLayout::compute(0, 0, 96);
        assert!(l.card_rects.is_empty());
        assert!(l.empty_rect.is_some());
        assert!(l.scrollbar_thumb.is_none());
        assert_eq!(
            l.hit_test(
                (l.refresh_btn_rect.left + l.refresh_btn_rect.right) * 0.5,
                (l.refresh_btn_rect.top + l.refresh_btn_rect.bottom) * 0.5
            ),
            DevicePanelHitZone::RefreshBtn
        );
    }

    #[test]
    fn overflow_list_clamps_scroll_and_builds_scrollbar() {
        let l = DevicePanelLayout::compute(8, 99, 96);
        assert_eq!(l.scroll_offset, 3);
        assert_eq!(l.card_rects.len(), MAX_VISIBLE_CARDS);
        assert_eq!(l.card_rects[0].0, 3);
        assert_eq!(l.card_rects[4].0, 7);
        assert!(l.scrollbar_thumb.is_some());

        let (_, first_r) = l.card_rects[0];
        assert_eq!(
            l.hit_test((first_r.left + first_r.right) * 0.5, (first_r.top + first_r.bottom) * 0.5),
            DevicePanelHitZone::Card(3)
        );
        let edit_r = card_name_edit_rect(first_r, l.scale);
        assert!(edit_r.width() >= 48.0);
        assert!(edit_r.left > first_r.left && edit_r.right < first_r.right);
    }

    #[test]
    fn window_origin_clamps_inside_work_area_and_floats_above_bar() {
        let l = DevicePanelLayout::compute(3, 0, 96);
        let (wx, wy) = compute_device_panel_origin(
            1750, 1032, 1910, // MonitorBar near right edge of 1080p screen
            0, 0, 1920, 1032, l.win_w, l.win_h, 96,
        );
        let pad = SHADOW_PAD_DIP.round() as i32;
        let card_right = wx + l.win_w - pad;
        let card_bottom = wy + l.win_h - pad;
        assert!(card_right <= 1920 - 8);
        assert!(card_bottom <= 1032 - POPUP_FLOAT_GAP_DIP.round() as i32);
    }
}
