//! Direct2D rendering for the Spotlight FileSearcher floating window (input bar,
//! highlighted result rows, 4 minimalist vector action icons, and optional right preview pane).

use super::super::icons::FileIconCache;
use super::super::layout::{RowAction, SearchWindowLayout};
use super::super::preview::PreviewData;
use super::super::rank::SearchResultItem;
use crate::color::Rgb;
use crate::ui::floating::FloatingRenderCtx;
use crate::ui::glass::{
    create_round_cap_stroke, create_text_format, d2d_color_rgb, d2d_rect, draw_row_highlight,
    draw_text_in_rect, muted_text_color, primary_text_color,
};
use crate::ui::RectF;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1StrokeStyle, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

/// Snapshot of state needed to paint one frame of the Spotlight search window.
pub struct SearchRenderState<'a> {
    pub layout: &'a SearchWindowLayout,
    pub query_text: &'a str,
    pub caret_utf16: usize,
    pub sel_start_utf16: usize,
    pub sel_end_utf16: usize,
    pub caret_visible: bool,
    pub results: &'a [SearchResultItem],
    pub total_matched: usize,
    pub has_more: bool,
    pub selected_index: Option<usize>,
    pub hovered_row: Option<usize>,
    pub hovered_action: Option<(usize, RowAction)>,
    pub hovered_preview_toggle: bool,
    pub preview_open: bool,
    pub preview_data: Option<&'a PreviewData>,
    pub indexing: bool,
    pub indexed_count: usize,
    pub toast_text: Option<&'a str>,
}

/// Renders all foreground content inside `FloatingSurface::render_card`.
pub unsafe fn draw_search_window_content(
    rt: &ID2D1DCRenderTarget,
    ctx: &FloatingRenderCtx<'_>,
    st: &SearchRenderState<'_>,
    icon_cache: &mut FileIconCache,
    preview_bmp_cache: &mut Option<(String, ID2D1Bitmap)>,
) {
    let s = ctx.scale;
    let dy = ctx.content_dy;
    let shift = |r: RectF| RectF::new(r.left, r.top + dy, r.right, r.bottom + dy);
    let round_stroke = create_round_cap_stroke(ctx.d2d_factory);

    // 1. Input bar: magnifying glass, editable text with caret/selection, preview toggle icon.
    draw_search_icon(
        rt,
        shift(st.layout.search_icon_rect),
        s,
        muted_text_color(ctx.light_glass),
        round_stroke.as_ref(),
    );

    draw_input_box(
        rt,
        ctx.dwrite_factory,
        shift(st.layout.edit_rect),
        st.query_text,
        st.caret_utf16,
        st.sel_start_utf16,
        st.sel_end_utf16,
        st.caret_visible,
        ctx.accent,
        ctx.light_glass,
        s,
    );

    draw_preview_toggle_btn(
        rt,
        shift(st.layout.preview_toggle_rect),
        st.preview_open,
        st.hovered_preview_toggle,
        ctx.accent,
        ctx.light_glass,
        s,
        round_stroke.as_ref(),
    );

    if !st.layout.show_results_section {
        return;
    }

    // Horizontal divider below input bar
    let div_col = if ctx.light_glass {
        D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.10,
        }
    } else {
        D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.12,
        }
    };
    if let Ok(div_brush) = rt.CreateSolidColorBrush(&div_col, None) {
        let input_r = shift(st.layout.input_rect);
        rt.DrawLine(
            D2D_POINT_2F {
                x: input_r.left + 12.0 * s,
                y: input_r.bottom,
            },
            D2D_POINT_2F {
                x: input_r.right - 12.0 * s,
                y: input_r.bottom,
            },
            &div_brush,
            1.0 * s,
            None,
        );
    }

    // 2. Results list
    let name_fmt = create_text_format(ctx.dwrite_factory, 13.0 * s, true, false, true).ok();
    let path_fmt = create_text_format(ctx.dwrite_factory, 11.0 * s, false, false, true).ok();

    let active_row = st.hovered_row.or(st.selected_index);
    let primary_col = primary_text_color(ctx.light_glass);
    let muted_col = muted_text_color(ctx.light_glass);
    let accent_col = d2d_color_rgb(ctx.accent, 0.98);

    for vrow in &st.layout.visible_rows {
        let Some(item) = st.results.get(vrow.index) else {
            continue;
        };
        let row_r = shift(vrow.row_rect);
        let is_selected = st.selected_index == Some(vrow.index);
        let is_hovered = st.hovered_row == Some(vrow.index);
        let show_actions = active_row == Some(vrow.index);

        draw_row_highlight(rt, row_r, is_hovered, is_selected, ctx.accent, s, ctx.light_glass);

        // System file/folder icon
        let icon_r = shift(vrow.icon_rect);
        if let Some(bmp) = icon_cache.get_or_load(rt, &item.path, item.is_dir) {
            rt.DrawBitmap(
                &bmp,
                Some(&d2d_rect(icon_r)),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }

        // Shrink text width on active row to make room for the 4 right-side action buttons.
        let text_right = if show_actions {
            vrow.action_rects[0].1.left - 8.0 * s
        } else if item.pinned {
            row_r.right - 26.0 * s
        } else {
            vrow.name_rect.right
        };

        let name_r = RectF::new(
            vrow.name_rect.left,
            vrow.name_rect.top + dy,
            text_right.max(vrow.name_rect.left + 20.0 * s),
            vrow.name_rect.bottom + dy,
        );
        let path_r = RectF::new(
            vrow.path_rect.left,
            vrow.path_rect.top + dy,
            text_right.max(vrow.path_rect.left + 20.0 * s),
            vrow.path_rect.bottom + dy,
        );

        if let Some(ref nf) = name_fmt {
            draw_highlighted_filename(
                ctx.dwrite_factory,
                rt,
                &item.name,
                &item.highlight_ranges,
                name_r,
                nf,
                primary_col,
                accent_col,
            );
        }
        if let Some(ref pf) = path_fmt {
            if item.path_highlight_ranges.is_empty() {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &item.parent_dir,
                    path_r,
                    pf,
                    muted_col,
                );
            } else {
                draw_highlighted_filename(
                    ctx.dwrite_factory,
                    rt,
                    &item.parent_dir,
                    &item.path_highlight_ranges,
                    path_r,
                    pf,
                    muted_col,
                    accent_col,
                );
            }
        }

        if show_actions {
            for &(action, ar) in &vrow.action_rects {
                let shifted_ar = shift(ar);
                let act_hovered = st.hovered_action == Some((vrow.index, action));
                draw_row_action_btn(
                    rt,
                    shifted_ar,
                    action,
                    item.pinned,
                    act_hovered,
                    ctx.accent,
                    ctx.light_glass,
                    s,
                    round_stroke.as_ref(),
                );
            }
        } else if item.pinned {
            // Subtle pin indicator on inactive pinned rows
            let pin_r = RectF::new(
                row_r.right - 24.0 * s,
                (row_r.top + row_r.bottom - 16.0 * s) * 0.5,
                row_r.right - 8.0 * s,
                (row_r.top + row_r.bottom + 16.0 * s) * 0.5,
            );
            draw_pin_icon(rt, pin_r, true, accent_col, s, round_stroke.as_ref());
        }
    }

    if st.layout.visible_rows.is_empty()
        && st.layout.preview_rect.is_some()
        && !st.query_text.trim().is_empty()
        && !st.indexing
    {
        if let Some(prev_r_raw) = st.layout.preview_rect {
            let left_r = shift(RectF::new(
                st.layout.card_rect.left,
                prev_r_raw.top,
                prev_r_raw.left,
                prev_r_raw.bottom,
            ));
            draw_centered_empty_state(
                rt,
                ctx.dwrite_factory,
                left_r,
                "未找到匹配项",
                EmptyStateIcon::NoResults,
                ctx.light_glass,
                s,
                round_stroke.as_ref(),
            );
        }
    }

    // 3. Optional right-side preview pane
    if let Some(prev_r_raw) = st.layout.preview_rect {
        let prev_r = shift(prev_r_raw);
        if let Ok(div_brush) = rt.CreateSolidColorBrush(&div_col, None) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: prev_r.left - 0.5 * s,
                    y: prev_r.top + 8.0 * s,
                },
                D2D_POINT_2F {
                    x: prev_r.left - 0.5 * s,
                    y: prev_r.bottom - 8.0 * s,
                },
                &div_brush,
                1.0 * s,
                None,
            );
        }
        draw_preview_pane(
            rt,
            ctx,
            prev_r,
            st.preview_data,
            icon_cache,
            preview_bmp_cache,
        );
    }

    // 4. Compact status footer (indexing state, result count, or brief copy toast)
    if let Some(status_r_raw) = st.layout.status_rect {
        let status_r = shift(status_r_raw);
        if let Ok(div_brush) = rt.CreateSolidColorBrush(&div_col, None) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: status_r.left + 12.0 * s,
                    y: status_r.top,
                },
                D2D_POINT_2F {
                    x: status_r.right - 12.0 * s,
                    y: status_r.top,
                },
                &div_brush,
                1.0 * s,
                None,
            );
        }
        let left_text = if let Some(toast) = st.toast_text {
            toast.to_string()
        } else if st.indexing {
            if st.indexed_count > 0 {
                format!("正在建立索引（已扫描 {} 项）...", st.indexed_count)
            } else {
                "正在建立索引...".to_string()
            }
        } else if !st.query_text.trim().is_empty() {
            if st.has_more {
                format!("显示前 {} 项（可输入更多词缩小范围）", st.results.len())
            } else if st.total_matched > st.results.len() {
                format!("显示前 {} 项，共 {} 项匹配", st.results.len(), st.total_matched)
            } else {
                format!("共 {} 项", st.total_matched)
            }
        } else {
            format!("已固定 {} 项", st.results.len())
        };
        if let Ok(sf) = create_text_format(ctx.dwrite_factory, 10.8 * s, false, false, true) {
            let text_r = RectF::new(
                status_r.left + 14.0 * s,
                status_r.top,
                status_r.right - 14.0 * s,
                status_r.bottom,
            );
            let col = if st.toast_text.is_some() {
                accent_col
            } else {
                muted_col
            };
            draw_text_in_rect(ctx.dwrite_factory, rt, &left_text, text_r, &sf, col);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_input_box(
    rt: &ID2D1DCRenderTarget,
    dwrite: &IDWriteFactory,
    rect: RectF,
    text: &str,
    caret_utf16: usize,
    sel_start: usize,
    sel_end: usize,
    caret_visible: bool,
    accent: Rgb,
    light_glass: bool,
    s: f32,
) {
    let Ok(fmt) = create_text_format(dwrite, 16.0 * s, false, false, false) else {
        return;
    };
    if text.is_empty() {
        let ph_col = if light_glass {
            D2D1_COLOR_F {
                r: 0.10,
                g: 0.10,
                b: 0.12,
                a: 0.46,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.48,
            }
        };
        draw_text_in_rect(dwrite, rt, "搜索文件与文件夹...", rect, &fmt, ph_col);
        if caret_visible {
            let caret_col = primary_text_color(light_glass);
            if let Ok(cb) = rt.CreateSolidColorBrush(&caret_col, None) {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: rect.left + 1.0 * s,
                        y: rect.top + 8.0 * s,
                    },
                    D2D_POINT_2F {
                        x: rect.left + 1.0 * s,
                        y: rect.bottom - 8.0 * s,
                    },
                    &cb,
                    1.5 * s,
                    None,
                );
            }
        }
        return;
    }

    let wide: Vec<u16> = text.encode_utf16().collect();
    let Ok(layout) = dwrite.CreateTextLayout(&wide, &fmt, 4096.0, rect.height().max(16.0)) else {
        return;
    };

    // Measure caret X and scroll text horizontally if cursor exceeds box width.
    let mut caret_x = 0.0f32;
    let mut caret_y = 0.0f32;
    let mut metrics = Default::default();
    let clamped_caret = caret_utf16.min(wide.len()) as u32;
    let _ = layout.HitTestTextPosition(
        clamped_caret,
        false,
        &mut caret_x,
        &mut caret_y,
        &mut metrics,
    );
    let box_w = rect.width().max(20.0);
    let scroll_x = (caret_x - (box_w - 6.0 * s)).max(0.0);

    rt.PushAxisAlignedClip(&d2d_rect(rect), windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

    // Selection highlight
    let s0 = sel_start.min(sel_end).min(wide.len());
    let s1 = sel_start.max(sel_end).min(wide.len());
    if s1 > s0 {
        let mut x0 = 0.0f32;
        let mut y0 = 0.0f32;
        let mut x1 = 0.0f32;
        let mut y1 = 0.0f32;
        let mut m0 = Default::default();
        let mut m1 = Default::default();
        let _ = layout.HitTestTextPosition(s0 as u32, false, &mut x0, &mut y0, &mut m0);
        let _ = layout.HitTestTextPosition(s1 as u32, false, &mut x1, &mut y1, &mut m1);
        let sel_r = RectF::new(
            rect.left + x0 - scroll_x,
            rect.top + 6.0 * s,
            rect.left + x1 - scroll_x,
            rect.bottom - 6.0 * s,
        );
        let sel_col = d2d_color_rgb(accent, if light_glass { 0.28 } else { 0.36 });
        if let Ok(sb) = rt.CreateSolidColorBrush(&sel_col, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(sel_r),
                radiusX: 4.0 * s,
                radiusY: 4.0 * s,
            };
            rt.FillRoundedRectangle(&rr, &sb);
        }
    }

    if let Ok(tb) = rt.CreateSolidColorBrush(&primary_text_color(light_glass), None) {
        rt.DrawTextLayout(
            D2D_POINT_2F {
                x: rect.left - scroll_x,
                y: rect.top,
            },
            &layout,
            &tb,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    }

    if caret_visible && s0 == s1 {
        let cx = rect.left + caret_x - scroll_x + 0.5 * s;
        if let Ok(cb) = rt.CreateSolidColorBrush(&primary_text_color(light_glass), None) {
            rt.DrawLine(
                D2D_POINT_2F {
                    x: cx,
                    y: rect.top + 8.0 * s,
                },
                D2D_POINT_2F {
                    x: cx,
                    y: rect.bottom - 8.0 * s,
                },
                &cb,
                1.5 * s,
                None,
            );
        }
    }

    rt.PopAxisAlignedClip();
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_highlighted_filename(
    dwrite: &IDWriteFactory,
    rt: &ID2D1DCRenderTarget,
    name: &str,
    ranges: &[(usize, usize)],
    rect: RectF,
    fmt: &IDWriteTextFormat,
    normal_col: D2D1_COLOR_F,
    highlight_col: D2D1_COLOR_F,
) {
    let wide: Vec<u16> = name.encode_utf16().collect();
    let Ok(layout) = dwrite.CreateTextLayout(&wide, fmt, rect.width().max(1.0), rect.height().max(12.0))
    else {
        return;
    };
    let Ok(normal_brush) = rt.CreateSolidColorBrush(&normal_col, None) else {
        return;
    };
    if !ranges.is_empty() {
        if let Ok(hi_brush) = rt.CreateSolidColorBrush(&highlight_col, None) {
            for &(b0, b1) in ranges {
                if b0 < b1 && b1 <= name.len() && name.is_char_boundary(b0) && name.is_char_boundary(b1) {
                    let u0 = name[..b0].encode_utf16().count() as u32;
                    let ulen = name[b0..b1].encode_utf16().count() as u32;
                    if ulen > 0 {
                        let _ = layout.SetDrawingEffect(
                            &hi_brush,
                            DWRITE_TEXT_RANGE {
                                startPosition: u0,
                                length: ulen,
                            },
                        );
                    }
                }
            }
        }
    }
    rt.DrawTextLayout(
        D2D_POINT_2F {
            x: rect.left,
            y: rect.top,
        },
        &layout,
        &normal_brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
    );
}

unsafe fn draw_preview_pane(
    rt: &ID2D1DCRenderTarget,
    ctx: &FloatingRenderCtx<'_>,
    rect: RectF,
    data: Option<&PreviewData>,
    icon_cache: &mut FileIconCache,
    preview_bmp_cache: &mut Option<(String, ID2D1Bitmap)>,
) {
    let s = ctx.scale;
    let Some(data) = data else {
        let round_stroke = create_round_cap_stroke(ctx.d2d_factory);
        draw_centered_empty_state(
            rt,
            ctx.dwrite_factory,
            rect,
            "选择项目查看预览",
            EmptyStateIcon::NoPreview,
            ctx.light_glass,
            s,
            round_stroke.as_ref(),
        );
        return;
    };

    let pad = 14.0 * s;
    let x0 = rect.left + pad;
    let x1 = rect.right - pad;
    let visual_top = rect.top + pad;
    let visual_h = 136.0 * s;
    let visual_rect = RectF::new(x0, visual_top, x1, visual_top + visual_h);

    // Subtle preview well
    let well_bg = if ctx.light_glass {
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
            a: 0.06,
        }
    };
    if let Ok(wb) = rt.CreateSolidColorBrush(&well_bg, None) {
        let rr = D2D1_ROUNDED_RECT {
            rect: d2d_rect(visual_rect),
            radiusX: 8.0 * s,
            radiusY: 8.0 * s,
        };
        rt.FillRoundedRectangle(&rr, &wb);
    }

    if let Some((iw, ih, ref px)) = data.image_bgra {
        let need_build = preview_bmp_cache
            .as_ref()
            .is_none_or(|(p, _)| p != &data.path);
        if need_build {
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            if let Ok(bmp) = rt.CreateBitmap(
                D2D_SIZE_U {
                    width: iw,
                    height: ih,
                },
                Some(px.as_ptr().cast()),
                iw * 4,
                &props,
            ) {
                *preview_bmp_cache = Some((data.path.clone(), bmp));
            }
        }
        if let Some((_, ref bmp)) = preview_bmp_cache {
            let max_w = visual_rect.width() - 12.0 * s;
            let max_h = visual_rect.height() - 12.0 * s;
            let scale = (max_w / (iw as f32)).min(max_h / (ih as f32)).min(1.0);
            let dw = (iw as f32) * scale;
            let dh = (ih as f32) * scale;
            let dx = visual_rect.left + (visual_rect.width() - dw) * 0.5;
            let dy = visual_rect.top + (visual_rect.height() - dh) * 0.5;
            rt.DrawBitmap(
                bmp,
                Some(&D2D_RECT_F {
                    left: dx,
                    top: dy,
                    right: dx + dw,
                    bottom: dy + dh,
                }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    } else if let Some(ref snippet) = data.text_snippet {
        if let Ok(tf) = create_text_format(ctx.dwrite_factory, 10.5 * s, false, false, false) {
            let _ = tf.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = tf.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let inner = RectF::new(
                visual_rect.left + 8.0 * s,
                visual_rect.top + 8.0 * s,
                visual_rect.right - 8.0 * s,
                visual_rect.bottom - 8.0 * s,
            );
            draw_text_in_rect(
                ctx.dwrite_factory,
                rt,
                snippet,
                inner,
                &tf,
                muted_text_color(ctx.light_glass),
            );
        }
    } else if let Some(bmp) = icon_cache.get_or_load(rt, &data.path, data.is_dir) {
        let sz = 52.0 * s;
        let dx = visual_rect.left + (visual_rect.width() - sz) * 0.5;
        let dy = visual_rect.top + (visual_rect.height() - sz) * 0.5;
        rt.DrawBitmap(
            &bmp,
            Some(&D2D_RECT_F {
                left: dx,
                top: dy,
                right: dx + sz,
                bottom: dy + sz,
            }),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
    }

    // Metadata block
    let mut y = visual_rect.bottom + 12.0 * s;
    if let Ok(title_fmt) = create_text_format(ctx.dwrite_factory, 13.0 * s, true, false, true) {
        let r = RectF::new(x0, y, x1, y + 20.0 * s);
        draw_text_in_rect(
            ctx.dwrite_factory,
            rt,
            &data.name,
            r,
            &title_fmt,
            primary_text_color(ctx.light_glass),
        );
        y = r.bottom + 8.0 * s;
    }

    if let Ok(meta_fmt) = create_text_format(ctx.dwrite_factory, 11.2 * s, false, false, true) {
        let muted = muted_text_color(ctx.light_glass);
        let rows = [
            ("类型", data.kind_label.as_str()),
            ("大小", data.size_label.as_str()),
            ("修改", data.modified_label.as_str()),
        ];
        for (k, v) in rows {
            if y + 18.0 * s > rect.bottom - 8.0 * s {
                break;
            }
            let r = RectF::new(x0, y, x1, y + 18.0 * s);
            draw_text_in_rect(ctx.dwrite_factory, rt, &format!("{k}：{v}"), r, &meta_fmt, muted);
            y += 19.0 * s;
        }
    }

    if y + 24.0 * s <= rect.bottom - 8.0 * s {
        if let Ok(path_fmt) = create_text_format(ctx.dwrite_factory, 10.5 * s, false, false, false) {
            let _ = path_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = path_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let r = RectF::new(x0, y + 4.0 * s, x1, rect.bottom - 8.0 * s);
            draw_text_in_rect(
                ctx.dwrite_factory,
                rt,
                &data.path,
                r,
                &path_fmt,
                muted_text_color(ctx.light_glass),
            );
        }
    }
}

#[derive(Clone, Copy)]
enum EmptyStateIcon {
    NoResults,
    NoPreview,
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_centered_empty_state(
    rt: &ID2D1DCRenderTarget,
    dwrite: &IDWriteFactory,
    rect: RectF,
    label: &str,
    icon: EmptyStateIcon,
    light_glass: bool,
    s: f32,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let icon_sz = 28.0 * s;
    let gap = 10.0 * s;
    let text_h = 20.0 * s;
    let group_h = icon_sz + gap + text_h;
    let group_top = (rect.top + rect.bottom - group_h) * 0.5;
    let cx = (rect.left + rect.right) * 0.5;

    let icon_r = RectF::new(
        cx - icon_sz * 0.5,
        group_top,
        cx + icon_sz * 0.5,
        group_top + icon_sz,
    );

    let icon_col = if light_glass {
        D2D1_COLOR_F {
            r: 0.14,
            g: 0.16,
            b: 0.20,
            a: 0.42,
        }
    } else {
        D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.44,
        }
    };
    if let Ok(brush) = rt.CreateSolidColorBrush(&icon_col, None) {
        let lw = 1.55 * s;
        match icon {
            EmptyStateIcon::NoResults => {
                // Minimalist magnifying glass with subtle inner dash
                let lens_cx = icon_r.left + icon_sz * 0.44;
                let lens_cy = icon_r.top + icon_sz * 0.44;
                let r = icon_sz * 0.30;
                rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: lens_cx,
                            y: lens_cy,
                        },
                        radiusX: r,
                        radiusY: r,
                    },
                    &brush,
                    lw,
                    stroke,
                );
                let diag = r * 0.72;
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: lens_cx + diag,
                        y: lens_cy + diag,
                    },
                    D2D_POINT_2F {
                        x: icon_r.right - 3.0 * s,
                        y: icon_r.bottom - 3.0 * s,
                    },
                    &brush,
                    1.75 * s,
                    stroke,
                );
                let dash = r * 0.46;
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: lens_cx - dash,
                        y: lens_cy,
                    },
                    D2D_POINT_2F {
                        x: lens_cx + dash,
                        y: lens_cy,
                    },
                    &brush,
                    1.35 * s,
                    stroke,
                );
            }
            EmptyStateIcon::NoPreview => {
                // Minimalist preview frame card with two subtle detail lines
                let pad = 3.0 * s;
                let frame = RectF::new(
                    icon_r.left + pad,
                    icon_r.top + pad,
                    icon_r.right - pad,
                    icon_r.bottom - pad,
                );
                let rr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(frame),
                    radiusX: 4.5 * s,
                    radiusY: 4.5 * s,
                };
                rt.DrawRoundedRectangle(&rr, &brush, lw, stroke);
                let split_y = frame.top + frame.height() * 0.54;
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: frame.left + 0.5 * s,
                        y: split_y,
                    },
                    D2D_POINT_2F {
                        x: frame.right - 0.5 * s,
                        y: split_y,
                    },
                    &brush,
                    1.15 * s,
                    stroke,
                );
                let line_y = split_y + (frame.bottom - split_y) * 0.50;
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: frame.left + 4.5 * s,
                        y: line_y,
                    },
                    D2D_POINT_2F {
                        x: frame.right - 6.5 * s,
                        y: line_y,
                    },
                    &brush,
                    1.3 * s,
                    stroke,
                );
            }
        }
    }

    if let Ok(fmt) = create_text_format(dwrite, 12.4 * s, false, false, true) {
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let text_r = RectF::new(
            rect.left + 16.0 * s,
            icon_r.bottom + gap,
            rect.right - 16.0 * s,
            icon_r.bottom + gap + text_h,
        );
        draw_text_in_rect(dwrite, rt, label, text_r, &fmt, muted_text_color(light_glass));
    }
}

unsafe fn draw_search_icon(
    rt: &ID2D1DCRenderTarget,
    rect: RectF,
    s: f32,
    color: D2D1_COLOR_F,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let Ok(brush) = rt.CreateSolidColorBrush(&color, None) else {
        return;
    };
    let cx = rect.left + rect.width() * 0.43;
    let cy = rect.top + rect.height() * 0.43;
    let r = rect.width().min(rect.height()) * 0.30;
    rt.DrawEllipse(
        &D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: r,
            radiusY: r,
        },
        &brush,
        1.55 * s,
        stroke,
    );
    let diag = r * 0.72;
    rt.DrawLine(
        D2D_POINT_2F {
            x: cx + diag,
            y: cy + diag,
        },
        D2D_POINT_2F {
            x: rect.right - 2.0 * s,
            y: rect.bottom - 2.0 * s,
        },
        &brush,
        1.65 * s,
        stroke,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_preview_toggle_btn(
    rt: &ID2D1DCRenderTarget,
    rect: RectF,
    active: bool,
    hovered: bool,
    accent: Rgb,
    light_glass: bool,
    s: f32,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    if hovered || active {
        let fill = if active {
            d2d_color_rgb(accent, if light_glass { 0.20 } else { 0.28 })
        } else if light_glass {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.07,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.11,
            }
        };
        if let Ok(b) = rt.CreateSolidColorBrush(&fill, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(rect),
                radiusX: 6.5 * s,
                radiusY: 6.5 * s,
            };
            rt.FillRoundedRectangle(&rr, &b);
        }
    }

    let col = if active {
        d2d_color_rgb(accent, 0.96)
    } else {
        muted_text_color(light_glass)
    };
    let Ok(brush) = rt.CreateSolidColorBrush(&col, None) else {
        return;
    };
    let pad = 6.5 * s;
    let box_r = RectF::new(rect.left + pad, rect.top + pad, rect.right - pad, rect.bottom - pad);
    let rr = D2D1_ROUNDED_RECT {
        rect: d2d_rect(box_r),
        radiusX: 2.2 * s,
        radiusY: 2.2 * s,
    };
    rt.DrawRoundedRectangle(&rr, &brush, 1.3 * s, stroke);
    let split_x = box_r.left + box_r.width() * 0.62;
    rt.DrawLine(
        D2D_POINT_2F {
            x: split_x,
            y: box_r.top + 0.5 * s,
        },
        D2D_POINT_2F {
            x: split_x,
            y: box_r.bottom - 0.5 * s,
        },
        &brush,
        1.25 * s,
        stroke,
    );
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_row_action_btn(
    rt: &ID2D1DCRenderTarget,
    rect: RectF,
    action: RowAction,
    is_pinned: bool,
    hovered: bool,
    accent: Rgb,
    light_glass: bool,
    s: f32,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    if hovered {
        let fill = if light_glass {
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
                a: 0.14,
            }
        };
        if let Ok(b) = rt.CreateSolidColorBrush(&fill, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(rect),
                radiusX: 6.0 * s,
                radiusY: 6.0 * s,
            };
            rt.FillRoundedRectangle(&rr, &b);
        }
    }

    let col = if action == RowAction::TogglePin && is_pinned {
        d2d_color_rgb(accent, 0.98)
    } else if hovered {
        primary_text_color(light_glass)
    } else {
        muted_text_color(light_glass)
    };

    let inner = RectF::new(
        rect.left + 6.0 * s,
        rect.top + 6.0 * s,
        rect.right - 6.0 * s,
        rect.bottom - 6.0 * s,
    );
    let Ok(brush) = rt.CreateSolidColorBrush(&col, None) else {
        return;
    };
    let sw = 1.3 * s;

    match action {
        RowAction::OpenWith => {
            // Minimalist "open external / open with" square with diagonal top-right arrow
            let l = inner.left;
            let t = inner.top;
            let r = inner.right;
            let b = inner.bottom;
            let mid_x = l + inner.width() * 0.52;
            let mid_y = t + inner.height() * 0.48;
            rt.DrawLine(D2D_POINT_2F { x: mid_x, y: t + 1.5 * s }, D2D_POINT_2F { x: l + 1.0 * s, y: t + 1.5 * s }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: l + 1.0 * s, y: t + 1.5 * s }, D2D_POINT_2F { x: l + 1.0 * s, y: b - 1.0 * s }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: l + 1.0 * s, y: b - 1.0 * s }, D2D_POINT_2F { x: r - 1.5 * s, y: b - 1.0 * s }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: r - 1.5 * s, y: b - 1.0 * s }, D2D_POINT_2F { x: r - 1.5 * s, y: mid_y }, &brush, sw, stroke);
            // Diagonal arrow
            rt.DrawLine(D2D_POINT_2F { x: l + inner.width() * 0.42, y: t + inner.height() * 0.58 }, D2D_POINT_2F { x: r - 1.0 * s, y: t + 1.0 * s }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: r - 5.0 * s, y: t + 1.0 * s }, D2D_POINT_2F { x: r - 1.0 * s, y: t + 1.0 * s }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: r - 1.0 * s, y: t + 1.0 * s }, D2D_POINT_2F { x: r - 1.0 * s, y: t + 5.0 * s }, &brush, sw, stroke);
        }
        RowAction::OpenFolder => {
            // Minimalist folder outline
            let l = inner.left + 0.5 * s;
            let t = inner.top + 1.5 * s;
            let r = inner.right - 0.5 * s;
            let b = inner.bottom - 1.0 * s;
            let tab_r = l + inner.width() * 0.42;
            let tab_y = t + 2.2 * s;
            rt.DrawLine(D2D_POINT_2F { x: l, y: t }, D2D_POINT_2F { x: tab_r, y: t }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: tab_r, y: t }, D2D_POINT_2F { x: tab_r + 1.8 * s, y: tab_y }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: tab_r + 1.8 * s, y: tab_y }, D2D_POINT_2F { x: r, y: tab_y }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: r, y: tab_y }, D2D_POINT_2F { x: r, y: b }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: r, y: b }, D2D_POINT_2F { x: l, y: b }, &brush, sw, stroke);
            rt.DrawLine(D2D_POINT_2F { x: l, y: b }, D2D_POINT_2F { x: l, y: t }, &brush, sw, stroke);
        }
        RowAction::CopyPath => {
            // Minimalist dual overlapping squares (copy)
            let front = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: inner.left + 3.2 * s,
                    top: inner.top + 3.2 * s,
                    right: inner.right - 0.5 * s,
                    bottom: inner.bottom - 0.5 * s,
                },
                radiusX: 1.8 * s,
                radiusY: 1.8 * s,
            };
            rt.DrawRoundedRectangle(&front, &brush, sw, stroke);
            rt.DrawLine(
                D2D_POINT_2F { x: inner.left + 0.8 * s, y: inner.bottom - 3.6 * s },
                D2D_POINT_2F { x: inner.left + 0.8 * s, y: inner.top + 0.8 * s },
                &brush,
                sw,
                stroke,
            );
            rt.DrawLine(
                D2D_POINT_2F { x: inner.left + 0.8 * s, y: inner.top + 0.8 * s },
                D2D_POINT_2F { x: inner.right - 3.6 * s, y: inner.top + 0.8 * s },
                &brush,
                sw,
                stroke,
            );
        }
        RowAction::TogglePin => {
            draw_pin_icon(rt, inner, is_pinned, col, s, stroke);
        }
    }
}

unsafe fn draw_pin_icon(
    rt: &ID2D1DCRenderTarget,
    rect: RectF,
    filled: bool,
    color: D2D1_COLOR_F,
    s: f32,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let Ok(brush) = rt.CreateSolidColorBrush(&color, None) else {
        return;
    };
    let cx = (rect.left + rect.right) * 0.5;
    let sw = 1.3 * s;
    let head = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: cx - 3.2 * s,
            top: rect.top + 1.0 * s,
            right: cx + 3.2 * s,
            bottom: rect.top + 6.4 * s,
        },
        radiusX: 1.4 * s,
        radiusY: 1.4 * s,
    };
    if filled {
        rt.FillRoundedRectangle(&head, &brush);
    } else {
        rt.DrawRoundedRectangle(&head, &brush, sw, stroke);
    }
    // Pin base bar
    let bar_y = rect.top + 8.4 * s;
    rt.DrawLine(
        D2D_POINT_2F {
            x: cx - 4.4 * s,
            y: bar_y,
        },
        D2D_POINT_2F {
            x: cx + 4.4 * s,
            y: bar_y,
        },
        &brush,
        sw,
        stroke,
    );
    // Needle
    rt.DrawLine(
        D2D_POINT_2F { x: cx, y: bar_y },
        D2D_POINT_2F {
            x: cx,
            y: rect.bottom - 0.5 * s,
        },
        &brush,
        sw,
        stroke,
    );
}
