//! Cross-platform Spotlight search window geometry, scrolling, and hit-testing.

use crate::ui::{RectF, SHADOW_PAD_DIP};

pub const SEARCH_BAR_WIDTH_DIP: f32 = 640.0;
pub const PREVIEW_PANE_WIDTH_DIP: f32 = 276.0;
pub const INPUT_AREA_HEIGHT_DIP: f32 = 54.0;
pub const RESULT_ROW_HEIGHT_DIP: f32 = 46.0;
pub const RESULT_ROW_GAP_DIP: f32 = 3.0;
pub const MAX_VISIBLE_ROWS: usize = 8;
pub const STATUS_BAR_HEIGHT_DIP: f32 = 24.0;
pub const ACTION_BTN_SIZE_DIP: f32 = 26.0;
pub const ACTION_BTN_GAP_DIP: f32 = 4.0;

/// The 4 minimalist right-side row action icons (hover/selected row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    OpenWith,
    OpenFolder,
    CopyPath,
    TogglePin,
}

impl RowAction {
    pub const ALL: [Self; 4] = [
        Self::OpenWith,
        Self::OpenFolder,
        Self::CopyPath,
        Self::TogglePin,
    ];

    pub const fn tooltip(self, is_pinned: bool) -> &'static str {
        match self {
            Self::OpenWith => "以其他方式打开",
            Self::OpenFolder => "打开所在目录",
            Self::CopyPath => "复制路径",
            Self::TogglePin => {
                if is_pinned {
                    "取消固定"
                } else {
                    "固定结果"
                }
            }
        }
    }
}

/// Interactive hit targets inside the Spotlight search window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchHit {
    InputBox,
    PreviewToggle,
    ResultRow(usize),
    ResultAction(usize, RowAction),
}

/// Computed physical-pixel layout for one visible row.
#[derive(Clone, Copy, Debug)]
pub struct VisibleRowLayout {
    pub index: usize,
    pub row_rect: RectF,
    pub icon_rect: RectF,
    pub name_rect: RectF,
    pub path_rect: RectF,
    pub action_rects: [(RowAction, RectF); 4],
}

/// Complete physical-pixel layout snapshot for the Spotlight search window.
#[derive(Clone, Debug)]
pub struct SearchWindowLayout {
    pub win_w: i32,
    pub win_h: i32,
    pub card_rect: RectF,
    pub input_rect: RectF,
    pub search_icon_rect: RectF,
    pub edit_rect: RectF,
    pub preview_toggle_rect: RectF,
    pub preview_rect: Option<RectF>,
    pub status_rect: Option<RectF>,
    pub visible_rows: Vec<VisibleRowLayout>,
    pub show_results_section: bool,
}

impl SearchWindowLayout {
    pub fn compute(
        dpi: u32,
        total_results: usize,
        scroll_offset: usize,
        preview_open: bool,
        show_status_bar: bool,
    ) -> Self {
        let s = (dpi.max(96) as f32) / 96.0;
        let pad = SHADOW_PAD_DIP * s;
        let preview_active = preview_open;
        let show_results_section = total_results > 0 || show_status_bar || preview_active;
        let visible_count = total_results.min(MAX_VISIBLE_ROWS);

        let card_w = (SEARCH_BAR_WIDTH_DIP
            + if preview_active {
                PREVIEW_PANE_WIDTH_DIP
            } else {
                0.0
            })
            * s;

        let input_h = INPUT_AREA_HEIGHT_DIP * s;
        let list_pad_v = 8.0 * s;
        let list_pad_h = 10.0 * s;
        let row_h = RESULT_ROW_HEIGHT_DIP * s;
        let row_gap = RESULT_ROW_GAP_DIP * s;

        let rows_h = if visible_count > 0 {
            list_pad_v * 2.0
                + (visible_count as f32) * row_h
                + ((visible_count.saturating_sub(1)) as f32) * row_gap
        } else {
            0.0
        };
        let min_preview_h = if preview_active { 248.0 * s } else { 0.0 };
        let body_h = rows_h.max(min_preview_h);
        let status_h = if show_status_bar {
            STATUS_BAR_HEIGHT_DIP * s
        } else {
            0.0
        };

        let card_h = input_h
            + if show_results_section {
                1.0 * s + body_h + status_h
            } else {
                0.0
            };

        let win_w = (card_w + pad * 2.0).round() as i32;
        let win_h = (card_h + pad * 2.0).round() as i32;
        let card_rect = RectF::new(pad, pad, pad + card_w, pad + card_h);

        let input_rect = RectF::new(card_rect.left, card_rect.top, card_rect.right, card_rect.top + input_h);
        let icon_sz = 18.0 * s;
        let icon_x = input_rect.left + 18.0 * s;
        let icon_y = (input_rect.top + input_rect.bottom - icon_sz) * 0.5;
        let search_icon_rect = RectF::new(icon_x, icon_y, icon_x + icon_sz, icon_y + icon_sz);

        let toggle_sz = 28.0 * s;
        let toggle_right = input_rect.right - 14.0 * s;
        let toggle_top = (input_rect.top + input_rect.bottom - toggle_sz) * 0.5;
        let preview_toggle_rect = RectF::new(
            toggle_right - toggle_sz,
            toggle_top,
            toggle_right,
            toggle_top + toggle_sz,
        );

        let edit_rect = RectF::new(
            search_icon_rect.right + 12.0 * s,
            input_rect.top + 8.0 * s,
            preview_toggle_rect.left - 10.0 * s,
            input_rect.bottom - 8.0 * s,
        );

        let body_top = input_rect.bottom + 1.0 * s;
        let body_bottom = body_top + body_h;
        let list_right = if preview_active {
            card_rect.left + SEARCH_BAR_WIDTH_DIP * s
        } else {
            card_rect.right
        };
        let list_rect = RectF::new(card_rect.left, body_top, list_right, body_bottom);
        let preview_rect = preview_active.then(|| {
            RectF::new(list_right + 1.0 * s, body_top, card_rect.right, body_bottom)
        });
        let status_rect = show_status_bar.then(|| {
            RectF::new(card_rect.left, body_bottom, card_rect.right, card_rect.bottom)
        });

        let btn_sz = ACTION_BTN_SIZE_DIP * s;
        let btn_gap = ACTION_BTN_GAP_DIP * s;
        let actions_total_w = btn_sz * 4.0 + btn_gap * 3.0;

        let mut visible_rows = Vec::with_capacity(visible_count);
        let max_scroll = total_results.saturating_sub(MAX_VISIBLE_ROWS);
        let start_idx = scroll_offset.min(max_scroll);

        for slot in 0..visible_count {
            let idx = start_idx + slot;
            if idx >= total_results {
                break;
            }
            let r_top = list_rect.top + list_pad_v + (slot as f32) * (row_h + row_gap);
            let row_rect = RectF::new(
                list_rect.left + list_pad_h,
                r_top,
                list_rect.right - list_pad_h,
                r_top + row_h,
            );
            let fi_sz = 24.0 * s;
            let fi_left = row_rect.left + 10.0 * s;
            let fi_top = (row_rect.top + row_rect.bottom - fi_sz) * 0.5;
            let icon_rect = RectF::new(fi_left, fi_top, fi_left + fi_sz, fi_top + fi_sz);

            let act_right = row_rect.right - 8.0 * s;
            let act_top = (row_rect.top + row_rect.bottom - btn_sz) * 0.5;
            let mut action_rects = [(RowAction::OpenWith, RectF::new(0.0, 0.0, 0.0, 0.0)); 4];
            for (ai, action) in RowAction::ALL.iter().enumerate() {
                let bx = act_right - actions_total_w + (ai as f32) * (btn_sz + btn_gap);
                action_rects[ai] = (*action, RectF::new(bx, act_top, bx + btn_sz, act_top + btn_sz));
            }

            let text_left = icon_rect.right + 10.0 * s;
            let text_right = row_rect.right - 10.0 * s;
            let name_rect = RectF::new(text_left, row_rect.top + 5.0 * s, text_right, row_rect.top + 24.0 * s);
            let path_rect = RectF::new(text_left, row_rect.top + 24.0 * s, text_right, row_rect.bottom - 4.0 * s);

            visible_rows.push(VisibleRowLayout {
                index: idx,
                row_rect,
                icon_rect,
                name_rect,
                path_rect,
                action_rects,
            });
        }

        Self {
            win_w,
            win_h,
            card_rect,
            input_rect,
            search_icon_rect,
            edit_rect,
            preview_toggle_rect,
            preview_rect,
            status_rect,
            visible_rows,
            show_results_section,
        }
    }

    pub fn hit_test(
        &self,
        x: f32,
        y: f32,
        active_row_index: Option<usize>,
    ) -> Option<SearchHit> {
        if self.preview_toggle_rect.contains(x, y) {
            return Some(SearchHit::PreviewToggle);
        }
        if self.input_rect.contains(x, y) {
            return Some(SearchHit::InputBox);
        }
        for row in &self.visible_rows {
            if row.row_rect.contains(x, y) {
                if active_row_index == Some(row.index) {
                    for &(action, arect) in &row.action_rects {
                        if arect.contains(x, y) {
                            return Some(SearchHit::ResultAction(row.index, action));
                        }
                    }
                }
                return Some(SearchHit::ResultRow(row.index));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_when_empty_and_expands_with_results_and_preview() {
        let empty = SearchWindowLayout::compute(96, 0, 0, false, false);
        assert!(!empty.show_results_section);
        assert!(empty.preview_rect.is_none());
        assert_eq!(empty.visible_rows.len(), 0);

        let with_rows = SearchWindowLayout::compute(96, 20, 2, true, true);
        assert!(with_rows.show_results_section);
        assert_eq!(with_rows.visible_rows.len(), MAX_VISIBLE_ROWS);
        assert_eq!(with_rows.visible_rows[0].index, 2);
        assert!(with_rows.preview_rect.is_some());
        assert!(with_rows.win_w > empty.win_w);
        assert!(with_rows.win_h > empty.win_h);

        // Action icon hit test only triggers on active (hovered/selected) row
        let (act, arect) = with_rows.visible_rows[0].action_rects[2];
        assert_eq!(act, RowAction::CopyPath);
        let cx = (arect.left + arect.right) * 0.5;
        let cy = (arect.top + arect.bottom) * 0.5;
        assert_eq!(
            with_rows.hit_test(cx, cy, Some(2)),
            Some(SearchHit::ResultAction(2, RowAction::CopyPath))
        );
        assert_eq!(
            with_rows.hit_test(cx, cy, Some(3)),
            Some(SearchHit::ResultRow(2))
        );
        // Preview open widens immediately even with 0 results so typing never jumps window width
        let preview_empty = SearchWindowLayout::compute(96, 0, 0, true, false);
        assert!(preview_empty.show_results_section);
        assert!(preview_empty.preview_rect.is_some());
        assert_eq!(preview_empty.win_w, with_rows.win_w);
        assert!(preview_empty.win_w > empty.win_w);
    }
}
