//! DeskBox item grid/list body rendering, marquee selection overlay, and empty-state illustration.

use super::super::{BoxInner, DragAction, HoverTarget, InlineEditMode, TodoDisplaySlot};
use super::primitives::{
    draw_item_cell_highlight, draw_item_remove_button, draw_missing_badge, draw_placeholder_icon,
    draw_scrollbar, draw_wrapped_text,
};
use crate::color::Rgb;
use crate::deskbox::config::{BoxKind, BoxViewMode, NoteDensity};
use crate::deskbox::layout::{DeskBoxLayout, NoteDensityMetrics};
use crate::ui::glass::{
    d2d_color_rgb, d2d_rect, danger_text_color, muted_text_color, primary_text_color,
};
use crate::ui::{GlassSurfaceStyle, RectF};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT, ID2D1Bitmap, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, IDWriteTextLayout, DWRITE_TEXT_RANGE,
};

impl BoxInner {
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_content_body(
        &mut self,
        layout: &DeskBoxLayout,
        resolved_icons: &[Option<ID2D1Bitmap>],
        grid_fmt: &IDWriteTextFormat,
        list_fmt: &IDWriteTextFormat,
        hint_fmt: &IDWriteTextFormat,
        accent: Rgb,
        s: f32,
    ) {
        let rt_base: ID2D1RenderTarget = self.rt.clone().into();
        self.draw_content_body_on(
            &rt_base,
            layout,
            resolved_icons,
            grid_fmt,
            list_fmt,
            hint_fmt,
            accent,
            s,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_content_body_on(
        &mut self,
        rt: &ID2D1RenderTarget,
        layout: &DeskBoxLayout,
        resolved_icons: &[Option<ID2D1Bitmap>],
        grid_fmt: &IDWriteTextFormat,
        list_fmt: &IDWriteTextFormat,
        hint_fmt: &IDWriteTextFormat,
        accent: Rgb,
        s: f32,
        suppress_hover_highlight: bool,
    ) {
        if layout.is_todo_note {
            self.draw_todo_note_body_on(
                rt,
                layout,
                hint_fmt,
                accent,
                s,
                suppress_hover_highlight,
            );
            return;
        }
        let mut clip_content = layout.content_rect;
        if self.collapse_animating {
            clip_content.bottom = clip_content
                .bottom
                .min((layout.card_rect.bottom - 3.0 * s).max(clip_content.top));
        }
        rt.PushAxisAlignedClip(
            &d2d_rect(clip_content),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        if self.items.is_empty() {
            let hint = if self.search_active && !self.search_query.trim().is_empty() {
                "未找到匹配项目"
            } else if self.dir_scan_loading {
                "正在加载..."
            } else {
                match self.spec.kind {
                    BoxKind::Collection => "拖入文件或应用到此收纳格",
                    BoxKind::FolderPortal => {
                        if self.portal_dir_missing {
                            "关联的文件夹不存在或无法访问"
                        } else {
                            "此文件夹为空"
                        }
                    }
                    BoxKind::TodoNote => "点击下方 + 添加待办",
                }
            };
            let cx = (layout.content_rect.left + layout.content_rect.right) * 0.5;
            let cy = (layout.content_rect.top + layout.content_rect.bottom) * 0.5;
            self.draw_empty_state_icon(rt, cx, cy - 16.0 * s, s);

            let mut col = muted_text_color(self.light_glass);
            col.a *= 0.86;
            let hint_top = cy + 8.0 * s;
            let hint_bot = (layout.content_rect.bottom - 8.0 * s).max(hint_top + 18.0 * s);
            let hint_r = RectF::new(
                layout.content_rect.left + 14.0 * s,
                hint_top,
                layout.content_rect.right - 14.0 * s,
                hint_bot,
            );
            draw_wrapped_text(&self.dwrite_factory, rt, hint, hint_r, hint_fmt, col);
        } else {
            let primary_col = primary_text_color(self.light_glass);
            let is_list = self.spec.view_mode == BoxViewMode::CompactList;
            let mode_id: u8 = if is_list { 1 } else { 0 };
            let active_fmt = if is_list { list_fmt } else { grid_fmt };
            let use_text_shadow = !self.light_glass
                && matches!(
                    self.surface_style,
                    GlassSurfaceStyle::Transparent
                        | GlassSurfaceStyle::LiquidGlass
                        | GlassSurfaceStyle::Blur
                );
            let shadow_alpha_mult = if is_list { 0.36 } else { 0.38 };
            let primary_brush = rt.CreateSolidColorBrush(&primary_col, None).ok();
            let shadow_brush = if use_text_shadow {
                let sh_col = D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: shadow_alpha_mult * primary_col.a,
                };
                rt.CreateSolidColorBrush(&sh_col, None).ok()
            } else {
                None
            };
            let reorder_state = match self.drag {
                Some(DragAction::ReorderItem {
                    from_idx,
                    target_idx,
                }) => Some((from_idx, target_idx)),
                _ => None,
            };

            for (vis_idx, cell) in layout.visible_cells.iter().enumerate() {
                let Some(item) = self.items.get(cell.index) else {
                    continue;
                };
                let item_exists = item.exists;
                let is_drag_src = reorder_state.is_some_and(|(from, _)| from == cell.index);
                let remove_hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && self.hover == Some(HoverTarget::ItemRemove(cell.index));
                let hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && (self.hover == Some(HoverTarget::Item(cell.index)) || remove_hovered);
                let selected = self.selected.contains(&cell.index);
                draw_item_cell_highlight(
                    rt,
                    cell.rect,
                    hovered,
                    selected,
                    accent,
                    s,
                    self.light_glass,
                );

                // Icon
                let mut icon_alpha = if item_exists { 1.0 } else { 0.44 };
                if is_drag_src {
                    icon_alpha *= 0.45;
                }
                if let Some(Some(bmp)) = resolved_icons.get(vis_idx) {
                    rt.DrawBitmap(
                        bmp,
                        Some(&d2d_rect(cell.icon_rect)),
                        icon_alpha,
                        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                        None,
                    );
                } else {
                    draw_placeholder_icon(rt, cell.icon_rect, s, self.light_glass);
                }

                if !item_exists {
                    draw_missing_badge(rt, cell.icon_rect, s);
                }

                // Cached DirectWrite text layout + hoisted brushes (zero shaping on scroll frames)
                let label_w = cell.label_rect.width().max(4.0);
                let label_h = cell.label_rect.height().max(12.0);
                let cache_key = (
                    item.name.clone(),
                    label_w.round() as i32,
                    label_h.round() as i32,
                    mode_id,
                    self.dpi,
                );
                let text_layout: Option<IDWriteTextLayout> =
                    if let Some(cached) = self.text_layout_cache.get(&cache_key) {
                        Some(cached.clone())
                    } else {
                        if self.text_layout_cache.len() >= 512 {
                            self.text_layout_cache.clear();
                        }
                        let wide: Vec<u16> = cache_key.0.encode_utf16().collect();
                        if let Ok(created) = self
                            .dwrite_factory
                            .CreateTextLayout(&wide, active_fmt, label_w, label_h)
                        {
                            self.text_layout_cache.insert(cache_key, created.clone());
                            Some(created)
                        } else {
                            None
                        }
                    };

                if let Some(ref tl) = text_layout {
                    let is_faded = !item_exists || is_drag_src;
                    if use_text_shadow {
                        let sh_origin = D2D_POINT_2F {
                            x: cell.label_rect.left,
                            y: cell.label_rect.top + 0.85 * s,
                        };
                        if !is_faded {
                            if let Some(ref sb) = shadow_brush {
                                rt.DrawTextLayout(
                                    sh_origin,
                                    tl,
                                    sb,
                                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                );
                            }
                        } else {
                            let mut a = shadow_alpha_mult * primary_col.a;
                            if !item_exists {
                                a *= 0.56;
                            }
                            if is_drag_src {
                                a *= 0.45;
                            }
                            let faded_sh = D2D1_COLOR_F {
                                r: 0.0,
                                g: 0.0,
                                b: 0.0,
                                a,
                            };
                            if let Ok(sb) = rt.CreateSolidColorBrush(&faded_sh, None) {
                                rt.DrawTextLayout(
                                    sh_origin,
                                    tl,
                                    &sb,
                                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                );
                            }
                        }
                    }

                    let origin = D2D_POINT_2F {
                        x: cell.label_rect.left,
                        y: cell.label_rect.top,
                    };
                    if !is_faded {
                        if let Some(ref pb) = primary_brush {
                            rt.DrawTextLayout(
                                origin,
                                tl,
                                pb,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            );
                        }
                    } else {
                        let mut text_col = primary_col;
                        if !item_exists {
                            text_col.a *= 0.56;
                        }
                        if is_drag_src {
                            text_col.a *= 0.45;
                        }
                        if let Ok(pb) = rt.CreateSolidColorBrush(&text_col, None) {
                            rt.DrawTextLayout(
                                origin,
                                tl,
                                &pb,
                                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                            );
                        }
                    }
                }

                if (hovered || remove_hovered) && cell.remove_btn_rect.width() > 1.0 {
                    draw_item_remove_button(
                        rt,
                        cell.remove_btn_rect,
                        remove_hovered,
                        s,
                        self.light_glass,
                        self.round_stroke.as_ref(),
                    );
                }
            }

            // Reorder drop insertion indicator bar
            if let Some((from_idx, target_idx)) = reorder_state {
                if target_idx != from_idx {
                    if let Some(target_cell) = layout
                        .visible_cells
                        .iter()
                        .find(|c| c.index == target_idx)
                    {
                        let bar_col = d2d_color_rgb(accent, 0.95);
                        if let Ok(bb) = rt.CreateSolidColorBrush(&bar_col, None) {
                            let bar_rr = if self.spec.view_mode == BoxViewMode::CompactList {
                                let y = if target_idx < from_idx {
                                    target_cell.rect.top
                                } else {
                                    target_cell.rect.bottom
                                };
                                D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: target_cell.rect.left + 4.0 * s,
                                        top: y - 1.25 * s,
                                        right: target_cell.rect.right - 4.0 * s,
                                        bottom: y + 1.25 * s,
                                    },
                                    radiusX: 1.25 * s,
                                    radiusY: 1.25 * s,
                                }
                            } else {
                                let x = if target_idx < from_idx {
                                    target_cell.rect.left
                                } else {
                                    target_cell.rect.right
                                };
                                D2D1_ROUNDED_RECT {
                                    rect: D2D_RECT_F {
                                        left: x - 1.25 * s,
                                        top: target_cell.rect.top + 6.0 * s,
                                        right: x + 1.25 * s,
                                        bottom: target_cell.rect.bottom - 6.0 * s,
                                    },
                                    radiusX: 1.25 * s,
                                    radiusY: 1.25 * s,
                                }
                            };
                            rt.FillRoundedRectangle(&bar_rr, &bb);
                        }
                    }
                }
            }

            if let Some(marquee) = self.marquee_rect_in_content(layout.content_rect) {
                let fill = d2d_color_rgb(accent, 0.18);
                if let Ok(fb) = rt.CreateSolidColorBrush(&fill, None) {
                    rt.FillRectangle(&d2d_rect(marquee), &fb);
                }
                let stroke = d2d_color_rgb(accent, 0.78);
                if let Ok(sb) = rt.CreateSolidColorBrush(&stroke, None) {
                    rt.DrawRectangle(&d2d_rect(marquee), &sb, 1.0 * s, None);
                }
            }
        }

        rt.PopAxisAlignedClip();

        if layout.max_scroll > 0.5 {
            let sb_active = self.scrollbar_hovered
                || self.scroll_animating
                || matches!(self.drag, Some(DragAction::ScrollbarThumb { .. }));
            draw_scrollbar(
                rt,
                layout.scrollbar_thumb_rect,
                self.light_glass,
                sb_active,
            );
        }
    }

    unsafe fn draw_empty_state_icon(&self, rt: &ID2D1RenderTarget, cx: f32, cy: f32, s: f32) {
        let mut icon_col = primary_text_color(self.light_glass);
        icon_col.a *= 0.42;
        let Ok(brush) = rt.CreateSolidColorBrush(&icon_col, None) else {
            return;
        };
        let stroke = self.round_stroke.as_ref();
        match self.spec.kind {
            BoxKind::Collection => {
                let half = 12.0 * s;
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - half,
                        top: cy - half,
                        right: cx + half,
                        bottom: cy + half,
                    },
                    radiusX: 5.5 * s,
                    radiusY: 5.5 * s,
                };
                rt.DrawRoundedRectangle(&rr, &brush, 1.5 * s, stroke);
                let arm = 4.2 * s;
                rt.DrawLine(
                    D2D_POINT_2F { x: cx - arm, y: cy },
                    D2D_POINT_2F { x: cx + arm, y: cy },
                    &brush,
                    1.5 * s,
                    stroke,
                );
                rt.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy - arm },
                    D2D_POINT_2F { x: cx, y: cy + arm },
                    &brush,
                    1.5 * s,
                    stroke,
                );
            }
            BoxKind::FolderPortal => {
                let left = cx - 12.0 * s;
                let top = cy - 10.0 * s;
                let right = cx + 12.0 * s;
                let bot = cy + 10.0 * s;
                let pts = [
                    D2D_POINT_2F { x: left, y: top + 2.0 * s },
                    D2D_POINT_2F { x: left + 2.0 * s, y: top },
                    D2D_POINT_2F { x: left + 8.5 * s, y: top },
                    D2D_POINT_2F { x: left + 11.0 * s, y: top + 3.0 * s },
                    D2D_POINT_2F { x: right - 2.0 * s, y: top + 3.0 * s },
                    D2D_POINT_2F { x: right, y: top + 5.0 * s },
                    D2D_POINT_2F { x: right, y: bot - 2.0 * s },
                    D2D_POINT_2F { x: right - 2.0 * s, y: bot },
                    D2D_POINT_2F { x: left + 2.0 * s, y: bot },
                    D2D_POINT_2F { x: left, y: bot - 2.0 * s },
                    D2D_POINT_2F { x: left, y: top + 2.0 * s },
                ];
                for seg in pts.windows(2) {
                    rt.DrawLine(seg[0], seg[1], &brush, 1.5 * s, stroke);
                }
                rt.DrawLine(
                    D2D_POINT_2F { x: left + 2.0 * s, y: top + 6.5 * s },
                    D2D_POINT_2F { x: right - 2.0 * s, y: top + 6.5 * s },
                    &brush,
                    1.2 * s,
                    stroke,
                );
            }
            BoxKind::TodoNote => {
                let half_w = 11.0 * s;
                let half_h = 12.0 * s;
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - half_w,
                        top: cy - half_h,
                        right: cx + half_w,
                        bottom: cy + half_h,
                    },
                    radiusX: 4.5 * s,
                    radiusY: 4.5 * s,
                };
                rt.DrawRoundedRectangle(&rr, &brush, 1.45 * s, stroke);
                for dy in [-5.0, 0.0, 5.0] {
                    let y = cy + dy * s;
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx - 6.2 * s, y },
                        D2D_POINT_2F { x: cx - 4.0 * s, y },
                        &brush,
                        1.45 * s,
                        stroke,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F { x: cx - 1.5 * s, y },
                        D2D_POINT_2F { x: cx + 6.2 * s, y },
                        &brush,
                        1.35 * s,
                        stroke,
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_todo_note_body_on(
        &mut self,
        rt: &ID2D1RenderTarget,
        layout: &DeskBoxLayout,
        hint_fmt: &IDWriteTextFormat,
        accent: Rgb,
        s: f32,
        suppress_hover_highlight: bool,
    ) {
        let mut clip_content = layout.content_rect;
        if self.collapse_animating {
            clip_content.bottom = clip_content
                .bottom
                .min((layout.card_rect.bottom - 3.0 * s).max(clip_content.top));
        }
        rt.PushAxisAlignedClip(&d2d_rect(clip_content), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        let nm = NoteDensityMetrics::for_density(self.spec.note_density, s);
        let density_id: u8 = match self.spec.note_density {
            NoteDensity::Compact => 0,
            NoteDensity::Standard => 1,
            NoteDensity::Relaxed => 2,
        };

        if self.visible_todo_slots.is_empty() {
            let hint = if self.search_active && !self.search_query.trim().is_empty() {
                "未找到匹配待办"
            } else {
                "点击下方 + 添加待办"
            };
            let cx = (layout.content_rect.left + layout.content_rect.right) * 0.5;
            let cy = (layout.content_rect.top + layout.content_rect.bottom) * 0.5;
            self.draw_empty_state_icon(rt, cx, cy - 16.0 * s, s);
            let mut col = muted_text_color(self.light_glass);
            col.a *= 0.86;
            let hint_top = cy + 8.0 * s;
            let hint_bot = (layout.content_rect.bottom - 6.0 * s).max(hint_top + 18.0 * s);
            let hint_r = RectF::new(
                layout.content_rect.left + 12.0 * s,
                hint_top,
                layout.content_rect.right - 12.0 * s,
                hint_bot,
            );
            draw_wrapped_text(&self.dwrite_factory, rt, hint, hint_r, hint_fmt, col);
        } else if let Ok(note_fmt) = self.ensure_note_format(s) {
            let primary_col = primary_text_color(self.light_glass);
            let mut done_col = muted_text_color(self.light_glass);
            done_col.a *= 0.72;
            let use_text_shadow = !self.light_glass
                && matches!(
                    self.surface_style,
                    GlassSurfaceStyle::Transparent
                        | GlassSurfaceStyle::LiquidGlass
                        | GlassSurfaceStyle::Blur
                );
            let primary_brush = rt.CreateSolidColorBrush(&primary_col, None).ok();
            let done_brush = rt.CreateSolidColorBrush(&done_col, None).ok();
            let shadow_brush = if use_text_shadow {
                let sh_col = D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.34 * primary_col.a,
                };
                rt.CreateSolidColorBrush(&sh_col, None).ok()
            } else {
                None
            };
            let reorder_state = match self.drag {
                Some(DragAction::ReorderTodo {
                    from_vis_idx,
                    target_vis_idx,
                    ..
                }) => Some((from_vis_idx, target_vis_idx)),
                _ => None,
            };
            let stroke = self.round_stroke.as_ref();

            for row in &layout.visible_todo_rows {
                let Some(&slot) = self.visible_todo_slots.get(row.index) else {
                    continue;
                };
                let (done, is_editing_row, is_draft) = match slot {
                    TodoDisplaySlot::NewDraft => (
                        false,
                        self.inline_edit_mode == Some(InlineEditMode::TodoNew)
                            && !self.inline_edit_hwnd.is_invalid(),
                        true,
                    ),
                    TodoDisplaySlot::Existing(todo_idx) => {
                        let done = self.spec.todos.get(todo_idx).is_some_and(|t| t.done);
                        let editing = self.inline_edit_mode
                            == Some(InlineEditMode::TodoEdit(todo_idx))
                            && !self.inline_edit_hwnd.is_invalid();
                        (done, editing, false)
                    }
                };
                let is_drag_src = reorder_state.is_some_and(|(from, _)| from == row.index);
                let cb_hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && self.hover == Some(HoverTarget::TodoCheckbox(row.index));
                let edit_hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && self.hover == Some(HoverTarget::TodoEdit(row.index));
                let del_hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && self.hover == Some(HoverTarget::TodoDelete(row.index));
                let row_hovered = !suppress_hover_highlight
                    && reorder_state.is_none()
                    && (cb_hovered
                        || edit_hovered
                        || del_hovered
                        || self.hover == Some(HoverTarget::TodoRow(row.index)));

                // Subtle row hover pill
                if row_hovered && !is_editing_row {
                    let hover_fill = if self.light_glass {
                        D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.055,
                        }
                    } else {
                        D2D1_COLOR_F {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: 0.085,
                        }
                    };
                    let rr = D2D1_ROUNDED_RECT {
                        rect: d2d_rect(row.rect),
                        radiusX: 7.5 * s,
                        radiusY: 7.5 * s,
                    };
                    if let Ok(b) = rt.CreateSolidColorBrush(&hover_fill, None) {
                        rt.FillRoundedRectangle(&rr, &b);
                    }
                }

                // 1. Left column: Rounded checkbox
                let cb_cx = (row.checkbox_rect.left + row.checkbox_rect.right) * 0.5;
                let cb_cy = (row.checkbox_rect.top + row.checkbox_rect.bottom) * 0.5;
                let cb_half = nm.checkbox_sz * 0.5;
                let cb_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cb_cx - cb_half,
                        top: cb_cy - cb_half,
                        right: cb_cx + cb_half,
                        bottom: cb_cy + cb_half,
                    },
                    radiusX: 4.0 * s,
                    radiusY: 4.0 * s,
                };
                let cb_alpha_mult = if is_drag_src {
                    0.45
                } else if is_draft {
                    0.65
                } else {
                    1.0
                };
                if done {
                    let fill_col = d2d_color_rgb(accent, 0.90 * cb_alpha_mult);
                    if let Ok(fb) = rt.CreateSolidColorBrush(&fill_col, None) {
                        rt.FillRoundedRectangle(&cb_rr, &fb);
                    }
                    let check_col = D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.96 * cb_alpha_mult,
                    };
                    if let Ok(ckb) = rt.CreateSolidColorBrush(&check_col, None) {
                        let p0 = D2D_POINT_2F {
                            x: cb_cx - cb_half * 0.44,
                            y: cb_cy + cb_half * 0.04,
                        };
                        let p1 = D2D_POINT_2F {
                            x: cb_cx - cb_half * 0.10,
                            y: cb_cy + cb_half * 0.38,
                        };
                        let p2 = D2D_POINT_2F {
                            x: cb_cx + cb_half * 0.48,
                            y: cb_cy - cb_half * 0.34,
                        };
                        rt.DrawLine(p0, p1, &ckb, 1.55 * s, stroke);
                        rt.DrawLine(p1, p2, &ckb, 1.55 * s, stroke);
                    }
                } else {
                    if cb_hovered && !is_draft {
                        let fill_col = d2d_color_rgb(
                            accent,
                            if self.light_glass { 0.14 } else { 0.20 },
                        );
                        if let Ok(fb) = rt.CreateSolidColorBrush(&fill_col, None) {
                            rt.FillRoundedRectangle(&cb_rr, &fb);
                        }
                    }
                    let border_col = if cb_hovered && !is_draft {
                        d2d_color_rgb(accent, 0.88)
                    } else {
                        let mut c = primary_col;
                        c.a *= (if self.light_glass { 0.42 } else { 0.48 }) * cb_alpha_mult;
                        c
                    };
                    if let Ok(bb) = rt.CreateSolidColorBrush(&border_col, None) {
                        rt.DrawRoundedRectangle(&cb_rr, &bb, 1.3 * s, stroke);
                    }
                }

                // 2. Middle column: Content text or active inline editor
                if is_editing_row {
                    self.draw_todo_inline_edit_pill(
                        rt,
                        row.text_rect,
                        &note_fmt,
                        accent,
                        s,
                        suppress_hover_highlight,
                    );
                } else if let TodoDisplaySlot::Existing(todo_idx) = slot {
                    if let Some(todo) = self.spec.todos.get(todo_idx) {
                        let text_w = row.text_rect.width().max(8.0);
                        let text_h = row.text_rect.height().max(nm.line_h);
                        let mode_id = 10 + density_id * 2 + u8::from(done);
                        let cache_key = (
                            todo.text.clone(),
                            text_w.round() as i32,
                            text_h.round() as i32,
                            mode_id,
                            self.dpi,
                        );
                        let text_layout: Option<IDWriteTextLayout> =
                            if let Some(cached) = self.text_layout_cache.get(&cache_key) {
                                Some(cached.clone())
                            } else {
                                if self.text_layout_cache.len() >= 512 {
                                    self.text_layout_cache.clear();
                                }
                                let wide: Vec<u16> = cache_key.0.encode_utf16().collect();
                                if let Ok(created) = self.dwrite_factory.CreateTextLayout(
                                    &wide,
                                    &note_fmt,
                                    text_w,
                                    text_h + 4.0 * s,
                                ) {
                                    if done && !wide.is_empty() {
                                        let _ = created.SetStrikethrough(
                                            true,
                                            DWRITE_TEXT_RANGE {
                                                startPosition: 0,
                                                length: wide.len() as u32,
                                            },
                                        );
                                    }
                                    self.text_layout_cache.insert(cache_key, created.clone());
                                    Some(created)
                                } else {
                                    None
                                }
                            };

                        if let Some(ref tl) = text_layout {
                            let origin = D2D_POINT_2F {
                                x: row.text_rect.left,
                                y: row.text_rect.top,
                            };
                            if !done && use_text_shadow && !is_drag_src {
                                if let Some(ref sb) = shadow_brush {
                                    rt.DrawTextLayout(
                                        D2D_POINT_2F {
                                            x: origin.x,
                                            y: origin.y + 0.8 * s,
                                        },
                                        tl,
                                        sb,
                                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                    );
                                }
                            }
                            if is_drag_src {
                                let mut tc = if done { done_col } else { primary_col };
                                tc.a *= 0.45;
                                if let Ok(pb) = rt.CreateSolidColorBrush(&tc, None) {
                                    rt.DrawTextLayout(
                                        origin,
                                        tl,
                                        &pb,
                                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                    );
                                }
                            } else if done {
                                if let Some(ref db) = done_brush {
                                    rt.DrawTextLayout(
                                        origin,
                                        tl,
                                        db,
                                        D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                    );
                                }
                            } else if let Some(ref pb) = primary_brush {
                                rt.DrawTextLayout(
                                    origin,
                                    tl,
                                    pb,
                                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                                );
                            }
                        }
                    }
                }

                // 3. Right column: Hover action icons (Edit + Delete), revealed only on row hover
                if row_hovered && !is_editing_row && !is_draft {
                    // Edit pencil icon
                    if row.edit_btn_rect.width() > 1.0 {
                        if edit_hovered {
                            let bg = if self.light_glass {
                                D2D1_COLOR_F {
                                    r: 0.0,
                                    g: 0.0,
                                    b: 0.0,
                                    a: 0.09,
                                }
                            } else {
                                D2D1_COLOR_F {
                                    r: 1.0,
                                    g: 1.0,
                                    b: 1.0,
                                    a: 0.15,
                                }
                            };
                            let rr = D2D1_ROUNDED_RECT {
                                rect: d2d_rect(row.edit_btn_rect),
                                radiusX: 5.5 * s,
                                radiusY: 5.5 * s,
                            };
                            if let Ok(b) = rt.CreateSolidColorBrush(&bg, None) {
                                rt.FillRoundedRectangle(&rr, &b);
                            }
                        }
                        let mut ec = primary_col;
                        ec.a *= if edit_hovered { 0.96 } else { 0.72 };
                        if let Ok(eb) = rt.CreateSolidColorBrush(&ec, None) {
                            let cx = (row.edit_btn_rect.left + row.edit_btn_rect.right) * 0.5;
                            let cy = (row.edit_btn_rect.top + row.edit_btn_rect.bottom) * 0.5;
                            let pts = [
                                D2D_POINT_2F {
                                    x: cx - 3.9 * s,
                                    y: cy + 3.9 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx - 3.3 * s,
                                    y: cy + 1.1 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 1.8 * s,
                                    y: cy - 4.0 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 4.0 * s,
                                    y: cy - 1.8 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx - 1.1 * s,
                                    y: cy + 3.3 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx - 3.9 * s,
                                    y: cy + 3.9 * s,
                                },
                            ];
                            for seg in pts.windows(2) {
                                rt.DrawLine(seg[0], seg[1], &eb, 1.15 * s, stroke);
                            }
                            rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx + 0.6 * s,
                                    y: cy - 2.8 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 2.8 * s,
                                    y: cy - 0.6 * s,
                                },
                                &eb,
                                1.05 * s,
                                stroke,
                            );
                        }
                    }

                    // Delete trash icon (semantic danger highlight on hover)
                    if row.delete_btn_rect.width() > 1.0 {
                        if del_hovered {
                            let mut danger_bg = danger_text_color(self.light_glass);
                            danger_bg.a = if self.light_glass { 0.14 } else { 0.22 };
                            let rr = D2D1_ROUNDED_RECT {
                                rect: d2d_rect(row.delete_btn_rect),
                                radiusX: 5.5 * s,
                                radiusY: 5.5 * s,
                            };
                            if let Ok(bg) = rt.CreateSolidColorBrush(&danger_bg, None) {
                                rt.FillRoundedRectangle(&rr, &bg);
                            }
                        }
                        let dc = if del_hovered {
                            danger_text_color(self.light_glass)
                        } else {
                            let mut c = primary_col;
                            c.a *= 0.72;
                            c
                        };
                        if let Ok(db) = rt.CreateSolidColorBrush(&dc, None) {
                            let cx = (row.delete_btn_rect.left + row.delete_btn_rect.right) * 0.5;
                            let cy = (row.delete_btn_rect.top + row.delete_btn_rect.bottom) * 0.5;
                            rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx - 1.3 * s,
                                    y: cy - 3.8 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 1.3 * s,
                                    y: cy - 3.8 * s,
                                },
                                &db,
                                1.1 * s,
                                stroke,
                            );
                            rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx - 3.7 * s,
                                    y: cy - 2.3 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 3.7 * s,
                                    y: cy - 2.3 * s,
                                },
                                &db,
                                1.15 * s,
                                stroke,
                            );
                            let bin_pts = [
                                D2D_POINT_2F {
                                    x: cx - 2.8 * s,
                                    y: cy - 2.2 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx - 2.3 * s,
                                    y: cy + 3.7 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 2.3 * s,
                                    y: cy + 3.7 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 2.8 * s,
                                    y: cy - 2.2 * s,
                                },
                            ];
                            for seg in bin_pts.windows(2) {
                                rt.DrawLine(seg[0], seg[1], &db, 1.15 * s, stroke);
                            }
                            rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx - 0.9 * s,
                                    y: cy - 0.5 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx - 0.8 * s,
                                    y: cy + 2.0 * s,
                                },
                                &db,
                                1.0 * s,
                                stroke,
                            );
                            rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx + 0.9 * s,
                                    y: cy - 0.5 * s,
                                },
                                D2D_POINT_2F {
                                    x: cx + 0.8 * s,
                                    y: cy + 2.0 * s,
                                },
                                &db,
                                1.0 * s,
                                stroke,
                            );
                        }
                    }
                }
            }

            // Reorder insertion bar when dragging an uncompleted todo item
            if let Some((from_vis, target_vis)) = reorder_state {
                if target_vis != from_vis {
                    if let Some(target_row) = layout
                        .visible_todo_rows
                        .iter()
                        .find(|r| r.index == target_vis)
                    {
                        let bar_col = d2d_color_rgb(accent, 0.95);
                        if let Ok(bb) = rt.CreateSolidColorBrush(&bar_col, None) {
                            let y = if target_vis < from_vis {
                                target_row.rect.top
                            } else {
                                target_row.rect.bottom
                            };
                            let bar_rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: target_row.rect.left + 6.0 * s,
                                    top: y - 1.25 * s,
                                    right: target_row.rect.right - 6.0 * s,
                                    bottom: y + 1.25 * s,
                                },
                                radiusX: 1.25 * s,
                                radiusY: 1.25 * s,
                            };
                            rt.FillRoundedRectangle(&bar_rr, &bb);
                        }
                    }
                }
            }
        }

        rt.PopAxisAlignedClip();

        if layout.max_scroll > 0.5 {
            let sb_active = self.scrollbar_hovered
                || self.scroll_animating
                || matches!(self.drag, Some(DragAction::ScrollbarThumb { .. }));
            draw_scrollbar(
                rt,
                layout.scrollbar_thumb_rect,
                self.light_glass,
                sb_active,
            );
        }

        // Fixed bottom "+" add todo button bar
        if layout.todo_add_btn_rect.height() > 1.0
            && layout.todo_add_btn_rect.bottom <= layout.card_rect.bottom + 0.5
        {
            let add_r = layout.todo_add_btn_rect;
            let add_hovered =
                !suppress_hover_highlight && self.hover == Some(HoverTarget::TodoAddButton);
            let rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(add_r),
                radiusX: 7.5 * s,
                radiusY: 7.5 * s,
            };
            let fill_col = if add_hovered {
                d2d_color_rgb(accent, if self.light_glass { 0.18 } else { 0.24 })
            } else if self.light_glass {
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.045,
                }
            } else {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.075,
                }
            };
            if let Ok(fb) = rt.CreateSolidColorBrush(&fill_col, None) {
                rt.FillRoundedRectangle(&rr, &fb);
            }
            let rim_col = if add_hovered {
                d2d_color_rgb(accent, if self.light_glass { 0.55 } else { 0.65 })
            } else if self.light_glass {
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.08,
                }
            } else {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.12,
                }
            };
            if let Ok(rb) = rt.CreateSolidColorBrush(&rim_col, None) {
                rt.DrawRoundedRectangle(&rr, &rb, 1.0 * s, None);
            }
            let plus_col = if add_hovered {
                d2d_color_rgb(accent, 0.98)
            } else {
                let mut c = primary_text_color(self.light_glass);
                c.a *= 0.80;
                c
            };
            if let Ok(pb) = rt.CreateSolidColorBrush(&plus_col, None) {
                let cx = (add_r.left + add_r.right) * 0.5;
                let cy = (add_r.top + add_r.bottom) * 0.5;
                let arm = 5.0 * s;
                let stroke = self.round_stroke.as_ref();
                rt.DrawLine(
                    D2D_POINT_2F { x: cx - arm, y: cy },
                    D2D_POINT_2F { x: cx + arm, y: cy },
                    &pb,
                    1.55 * s,
                    stroke,
                );
                rt.DrawLine(
                    D2D_POINT_2F { x: cx, y: cy - arm },
                    D2D_POINT_2F { x: cx, y: cy + arm },
                    &pb,
                    1.55 * s,
                    stroke,
                );
            }
        }
    }

}
