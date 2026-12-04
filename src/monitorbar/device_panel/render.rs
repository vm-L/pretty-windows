//! Direct2D 5-layer Liquid Glass renderer for the MonitorBar connected-device battery panel.

use super::icons::{draw_charging_bolt, draw_device_kind_icon, draw_refresh_icon};
use super::layout::DevicePanelHitZone;
use super::DevicePanelInner;
use super::super::devices::{infer_device_kind_from_name, DeviceInfo, DeviceKind, PowerState};
use crate::color::Rgb;
use crate::system::{active_taskbar_surface_style, resolve_unified_accent};
use crate::ui::glass::{
    create_dc_render_target, d2d_color_rgb, d2d_rect, danger_text_color, draw_glass_interior,
    draw_rounded_card_rim, draw_rounded_card_shadows, draw_text_in_rect, identity_matrix,
    muted_text_color, primary_text_color, update_silk_bitmap,
};
use crate::ui::{
    animated_primary_rect, compute_halo_pair, ease_out_cubic, ease_retract, popup_glass_recipe,
    rgb_luma, row_stagger_dy, window_master_alpha, PopupAnimPhase, RectF, PANEL_RADIUS_DIP,
};
use std::mem::ManuallyDrop;
use std::time::Instant;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1Geometry, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS_NONE,
    D2D1_LAYER_PARAMETERS, D2D1_ROUNDED_RECT,
};

impl DevicePanelInner {
    fn update_silk_and_accent(&mut self, card_rect: RectF, s: f32, draw_silk: bool) {
        let now = Instant::now();
        let dt_color = now
            .duration_since(self.last_color_tick)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last_color_tick = now;

        let (ui_rgb, halo_base_dark) = resolve_unified_accent(self.backdrop_rgb, self.light_glass);
        let pair = compute_halo_pair(halo_base_dark, self.light_glass);
        let target = [pair[0].to_normalized(), pair[1].to_normalized()];
        let ui_target = ui_rgb.to_normalized();

        let was_ready = self.halo_colors_ready;
        if !was_ready {
            self.halo_colors = target;
            self.ui_accent = ui_target;
            self.halo_colors_ready = true;
        } else {
            let k = (dt_color * 4.5).clamp(0.02, 1.0);
            for (cur, tgt) in self.halo_colors.iter_mut().zip(target.iter()) {
                cur.0 += (tgt.0 - cur.0) * k;
                cur.1 += (tgt.1 - cur.1) * k;
                cur.2 += (tgt.2 - cur.2) * k;
            }
            let k_ui = (dt_color * 6.0).clamp(0.02, 1.0);
            self.ui_accent.0 += (ui_target.0 - self.ui_accent.0) * k_ui;
            self.ui_accent.1 += (ui_target.1 - self.ui_accent.1) * k_ui;
            self.ui_accent.2 += (ui_target.2 - self.ui_accent.2) * k_ui;
        }

        if draw_silk {
            update_silk_bitmap(
                &self.rt,
                &mut self.silk_bmp,
                &mut self.silk_buf,
                &mut self.last_silk_tick,
                !was_ready,
                self.win_w,
                self.win_h,
                card_rect.left,
                card_rect.bottom,
                s,
                self.flow_phase,
                &self.halo_colors,
                self.light_glass,
            );
        }
    }

    fn recreate_render_target(&mut self) -> windows::core::Result<()> {
        self.backdrop_bmp = None;
        self.silk_bmp = None;
        self.noise_cache.clear();
        self.last_silk_tick = None;
        let new_rt = create_dc_render_target(&self.d2d_factory)?;
        let new_layer = unsafe { new_rt.CreateLayer(None)? };
        let new_content_layer = unsafe { new_rt.CreateLayer(None)? };
        self.layer = new_layer;
        self.content_layer = new_content_layer;
        self.rt = new_rt;
        Ok(())
    }

    pub(super) fn render(&mut self) -> windows::core::Result<()> {
        match self.render_once() {
            Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                self.recreate_render_target()?;
                self.render_once()
            }
            res => res,
        }
    }

    fn render_once(&mut self) -> windows::core::Result<()> {
        let layout = self.current_layout();
        self.surface.ensure_size(layout.win_w, layout.win_h)?;
        self.ensure_formats()?;

        let s = layout.scale;
        let light = self.light_glass;
        let radius = PANEL_RADIUS_DIP * s;
        let recipe = popup_glass_recipe(
            active_taskbar_surface_style(),
            light,
            rgb_luma(self.backdrop_rgb),
        );
        self.update_silk_and_accent(layout.card_rect, s, recipe.silk_alpha > 0.002);

        let accent = Rgb::new(
            (self.ui_accent.0 * 255.0).round().clamp(0.0, 255.0) as u8,
            (self.ui_accent.1 * 255.0).round().clamp(0.0, 255.0) as u8,
            (self.ui_accent.2 * 255.0).round().clamp(0.0, 255.0) as u8,
        );

        let anim_card = animated_primary_rect(
            layout.card_rect,
            self.anim_phase,
            self.open_spring.pos,
            self.close_progress,
            s,
        );
        let (content_alpha, close_dy) = match self.anim_phase {
            PopupAnimPhase::Opening => (
                ease_out_cubic(((self.open_elapsed - 0.008) / 0.080).clamp(0.0, 1.0)),
                0.0,
            ),
            PopupAnimPhase::Open => (1.0, 0.0),
            PopupAnimPhase::Closing => {
                let r = ease_retract(self.close_progress);
                ((1.0 - 0.30 * r).clamp(0.0, 1.0), 5.0 * s * r)
            }
        };

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: self.surface.width(),
            bottom: self.surface.height(),
        };

        unsafe {
            self.rt.BindDC(self.surface.dc(), &bind_rect)?;
            self.rt.BeginDraw();
            self.rt.SetTransform(&identity_matrix());
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            // 1. 3-pass ambient shadows
            draw_rounded_card_shadows(
                &self.rt,
                anim_card,
                radius,
                layout.win_w as f32,
                layout.win_h as f32,
                s,
                light,
            );

            // 2. Rounded card clip & 5-layer Liquid Glass interior
            let rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(anim_card),
                radiusX: radius,
                radiusY: radius,
            };
            if let Ok(rr_geo) = self.d2d_factory.CreateRoundedRectangleGeometry(&rr) {
                let mask: ID2D1Geometry = rr_geo.into();
                let outer_params = D2D1_LAYER_PARAMETERS {
                    contentBounds: d2d_rect(anim_card),
                    geometricMask: ManuallyDrop::new(Some(mask)),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: identity_matrix(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                self.rt.PushLayer(&outer_params, &self.layer);

                draw_glass_interior(
                    &self.rt,
                    anim_card,
                    layout.win_w,
                    layout.win_h,
                    self.backdrop_bmp.as_ref(),
                    self.silk_bmp.as_ref(),
                    light,
                    &recipe,
                    &mut self.noise_cache,
                );

                // 3. Foreground content
                if content_alpha > 0.005 {
                    let use_layer = self.anim_phase != PopupAnimPhase::Open;
                    if use_layer {
                        let cp = D2D1_LAYER_PARAMETERS {
                            contentBounds: d2d_rect(anim_card),
                            geometricMask: ManuallyDrop::new(None),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: identity_matrix(),
                            opacity: content_alpha,
                            opacityBrush: ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS_NONE,
                        };
                        self.rt.PushLayer(&cp, &self.content_layer);
                        let _ = ManuallyDrop::into_inner(cp.geometricMask);
                        let _ = ManuallyDrop::into_inner(cp.opacityBrush);
                    }

                    self.draw_header(&layout, accent, close_dy, s);
                    self.draw_device_cards(&layout, accent, close_dy, s);

                    if use_layer {
                        self.rt.PopLayer();
                    }
                }

                self.rt.PopLayer();
                let _ = ManuallyDrop::into_inner(outer_params.geometricMask);
                let _ = ManuallyDrop::into_inner(outer_params.opacityBrush);
            }

            // 4. Harmonized Liquid Glass rim highlight
            draw_rounded_card_rim(&self.rt, anim_card, radius, s, &recipe);

            let res = self.rt.EndDraw(None, None);
            if res.is_ok() {
                let alpha_u8 = (window_master_alpha(
                    self.anim_phase,
                    self.open_elapsed,
                    self.close_progress,
                ) * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                self.surface
                    .commit_with_alpha(self.hwnd, self.win_x, self.win_y, alpha_u8);
            }
            res
        }
    }

    unsafe fn draw_header(
        &self,
        layout: &super::layout::DevicePanelLayout,
        accent: Rgb,
        close_dy: f32,
        s: f32,
    ) {
        let primary_fg = primary_text_color(self.light_glass);
        let muted_fg = muted_text_color(self.light_glass);
        let Some(ref header_fmt) = self.header_fmt else {
            return;
        };
        let Some(ref sub_fmt) = self.sub_fmt else {
            return;
        };

        let mut title_r = layout.title_rect;
        title_r.top += close_dy;
        title_r.bottom += close_dy;

        let count = self.devices_snap.devices.len();
        let header_text = if count > 0 {
            format!("已连接设备 · {count}")
        } else {
            "已连接设备".to_string()
        };
        draw_text_in_rect(
            &self.dwrite_factory,
            &self.rt,
            &header_text,
            title_r,
            header_fmt,
            primary_fg,
        );

        let mut btn_r = layout.refresh_btn_rect;
        btn_r.top += close_dy;
        btn_r.bottom += close_dy;
        let btn_hovered = self.hover == DevicePanelHitZone::RefreshBtn;
        if btn_hovered || self.devices_snap.scanning {
            let bg = if btn_hovered {
                if self.light_glass {
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.075,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: 0.13,
                    }
                }
            } else {
                d2d_color_rgb(accent, if self.light_glass { 0.14 } else { 0.18 })
            };
            if let Ok(b) = self.rt.CreateSolidColorBrush(&bg, None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(btn_r),
                    radiusX: 7.0 * s,
                    radiusY: 7.0 * s,
                };
                self.rt.FillRoundedRectangle(&rr, &b);
            }
        }

        let icon_col = if self.devices_snap.scanning {
            d2d_color_rgb(accent, 0.96)
        } else if btn_hovered {
            primary_fg
        } else {
            muted_fg
        };
        if let Ok(ib) = self.rt.CreateSolidColorBrush(&icon_col, None) {
            let angle = if self.devices_snap.scanning {
                self.refresh_spin_rad
            } else {
                0.0
            };
            draw_refresh_icon(
                &self.d2d_factory,
                &self.rt,
                (btn_r.left + btn_r.right) * 0.5,
                (btn_r.top + btn_r.bottom) * 0.5,
                s,
                angle,
                &ib,
                self.round_stroke.as_ref(),
            );
        }

        let _ = sub_fmt;
    }

    unsafe fn draw_device_cards(
        &mut self,
        layout: &super::layout::DevicePanelLayout,
        accent: Rgb,
        close_dy: f32,
        s: f32,
    ) {
        let primary_fg = primary_text_color(self.light_glass);
        let muted_fg = muted_text_color(self.light_glass);

        if let Some(mut er) = layout.empty_rect {
            er.top += close_dy;
            er.bottom += close_dy;
            let msg = if self.devices_snap.scanning && !self.devices_snap.initialized {
                "正在检测已连接设备..."
            } else {
                "暂无已连接设备"
            };
            if let Some(ref fmt) = self.center_muted_fmt {
                draw_text_in_rect(&self.dwrite_factory, &self.rt, msg, er, fmt, muted_fg);
            }
            return;
        }

        let aliases = self
            .cfg
            .lock()
            .map(|g| g.device_aliases.clone())
            .unwrap_or_default();
        let visible_len = layout.card_rects.len();
        for (vis_idx, &(dev_idx, mut card_r)) in layout.card_rects.iter().enumerate() {
            let Some(dev) = self.devices_snap.devices.get(dev_idx).cloned() else {
                continue;
            };
            match self.anim_phase {
                PopupAnimPhase::Opening => {
                    let dy = row_stagger_dy(
                        vis_idx,
                        visible_len,
                        self.open_elapsed,
                        self.open_spring.pos,
                        s,
                    );
                    card_r.top += dy;
                    card_r.bottom += dy;
                }
                PopupAnimPhase::Open => {}
                PopupAnimPhase::Closing => {
                    card_r.top += close_dy;
                    card_r.bottom += close_dy;
                }
            }

            let custom_alias = aliases
                .get(&dev.id)
                .map(String::as_str)
                .filter(|v| !v.is_empty());
            let is_editing = self.is_editing_inline()
                && self.editing_device_id.as_deref() == Some(dev.id.as_str());
            let hovered = is_editing || self.hover == DevicePanelHitZone::Card(dev_idx);
            self.draw_single_device_card(
                &dev,
                custom_alias,
                card_r,
                hovered,
                is_editing,
                accent,
                primary_fg,
                muted_fg,
                s,
            );
        }

        if let Some(mut sb) = layout.scrollbar_thumb {
            sb.top += close_dy;
            sb.bottom += close_dy;
            let mut col = muted_fg;
            col.a *= 0.60;
            if let Ok(b) = self.rt.CreateSolidColorBrush(&col, None) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(sb),
                    radiusX: 1.5 * s,
                    radiusY: 1.5 * s,
                };
                self.rt.FillRoundedRectangle(&rr, &b);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_single_device_card(
        &mut self,
        dev: &DeviceInfo,
        custom_alias: Option<&str>,
        r: RectF,
        hovered: bool,
        is_editing: bool,
        accent: Rgb,
        primary_fg: D2D1_COLOR_F,
        muted_fg: D2D1_COLOR_F,
        s: f32,
    ) {
        // Subtle recessed glass surface per device card; lifted on hover
        let card_bg = if hovered {
            if self.light_glass {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.44,
                }
            } else {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.13,
                }
            }
        } else if self.light_glass {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.24,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.065,
            }
        };
        let card_rr = D2D1_ROUNDED_RECT {
            rect: d2d_rect(r),
            radiusX: 9.0 * s,
            radiusY: 9.0 * s,
        };
        if let Ok(bg_b) = self.rt.CreateSolidColorBrush(&card_bg, None) {
            self.rt.FillRoundedRectangle(&card_rr, &bg_b);
        }
        let border_col = if self.light_glass {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: if hovered { 0.56 } else { 0.34 },
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: if hovered { 0.18 } else { 0.09 },
            }
        };
        if let Ok(bb) = self.rt.CreateSolidColorBrush(&border_col, None) {
            self.rt.DrawRoundedRectangle(&card_rr, &bb, 0.85 * s, None);
        }

        // Left icon pill badge
        let badge_sz = 30.0 * s;
        let badge_l = r.left + 9.0 * s;
        let badge_t = (r.top + r.bottom - badge_sz) * 0.5;
        let badge_r = RectF::new(badge_l, badge_t, badge_l + badge_sz, badge_t + badge_sz);

        let low = dev.is_low_battery();
        let icon_tint = if low {
            danger_text_color(self.light_glass)
        } else if dev.power_state == PowerState::Charging || dev.power_state == PowerState::Full {
            d2d_color_rgb(accent, 0.96)
        } else {
            primary_fg
        };
        let badge_bg = if low {
            let mut c = danger_text_color(self.light_glass);
            c.a = if self.light_glass { 0.14 } else { 0.18 };
            c
        } else if self.light_glass {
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
                a: 0.09,
            }
        };
        if let Ok(bg_b) = self.rt.CreateSolidColorBrush(&badge_bg, None) {
            let brr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(badge_r),
                radiusX: 8.0 * s,
                radiusY: 8.0 * s,
            };
            self.rt.FillRoundedRectangle(&brr, &bg_b);
        }
        let effective_kind = if dev.kind == DeviceKind::SystemBattery {
            DeviceKind::SystemBattery
        } else if let Some(alias) = custom_alias {
            let inferred = infer_device_kind_from_name(alias);
            if inferred != DeviceKind::Other {
                inferred
            } else {
                dev.kind
            }
        } else {
            dev.kind
        };
        if let Ok(ib) = self.rt.CreateSolidColorBrush(&icon_tint, None) {
            draw_device_kind_icon(
                &self.d2d_factory,
                &self.rt,
                effective_kind,
                (badge_r.left + badge_r.right) * 0.5,
                (badge_r.top + badge_r.bottom) * 0.5,
                s,
                &ib,
                self.round_stroke.as_ref(),
            );
        }

        // Right telemetry area width
        let right_col_w = 72.0 * s;
        let right_l = r.right - right_col_w - 10.0 * s;
        let right_r = r.right - 10.0 * s;

        // Middle text: name (or inline rename pill) + subtitle
        let text_l = badge_r.right + 9.0 * s;
        let text_r = (right_l - 8.0 * s).max(text_l + 40.0 * s);
        let name_rect = RectF::new(text_l, r.top + 6.0 * s, text_r, r.top + 25.0 * s);
        let sub_rect = RectF::new(text_l, r.top + 24.0 * s, text_r, r.bottom - 5.0 * s);

        if is_editing {
            if let Some(edit_fmt) = self.edit_fmt.clone() {
                self.draw_inline_rename_pill(r, &edit_fmt, accent, s);
            }
        } else {
            let display_name = custom_alias.unwrap_or(&dev.name);
            if let Some(ref fmt) = self.name_fmt {
                draw_text_in_rect(
                    &self.dwrite_factory,
                    &self.rt,
                    display_name,
                    name_rect,
                    fmt,
                    primary_fg,
                );
            }
        }
        if let Some(ref fmt) = self.sub_fmt {
            let subtitle = dev.subtitle();
            let sub_col = if low {
                danger_text_color(self.light_glass)
            } else {
                muted_fg
            };
            draw_text_in_rect(
                &self.dwrite_factory,
                &self.rt,
                &subtitle,
                sub_rect,
                fmt,
                sub_col,
            );
        }

        // Right battery percentage + pill bar, OR connected pill when battery is unavailable
        if let Some(pct) = dev.battery_percent {
            let is_charging = dev.power_state == PowerState::Charging;
            let is_full = dev.power_state == PowerState::Full;
            let bar_color = if low {
                danger_text_color(self.light_glass)
            } else if is_full {
                if self.light_glass {
                    D2D1_COLOR_F {
                        r: 0.12,
                        g: 0.62,
                        b: 0.34,
                        a: 0.96,
                    }
                } else {
                    D2D1_COLOR_F {
                        r: 0.32,
                        g: 0.86,
                        b: 0.56,
                        a: 0.96,
                    }
                }
            } else {
                d2d_color_rgb(accent, 0.96)
            };

            let pct_rect = RectF::new(right_l, r.top + 6.0 * s, right_r, r.top + 24.0 * s);
            if is_charging {
                if let Ok(cb) = self.rt.CreateSolidColorBrush(&bar_color, None) {
                    draw_charging_bolt(
                        &self.d2d_factory,
                        &self.rt,
                        right_l + 8.0 * s,
                        (pct_rect.top + pct_rect.bottom) * 0.5,
                        s,
                        &cb,
                    );
                }
            }

            if let Some(ref fmt) = self.pct_fmt {
                let pct_text = format!("{pct}%");
                let text_col = if low { bar_color } else { primary_fg };
                draw_text_in_rect(
                    &self.dwrite_factory,
                    &self.rt,
                    &pct_text,
                    pct_rect,
                    fmt,
                    text_col,
                );
            }

            // Liquid pill battery bar
            let bar_h = 5.0 * s;
            let bar_t = r.bottom - 13.5 * s;
            let track_r = RectF::new(right_l + 4.0 * s, bar_t, right_r, bar_t + bar_h);
            let track_col = if self.light_glass {
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.11,
                }
            } else {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.14,
                }
            };
            if let Ok(tb) = self.rt.CreateSolidColorBrush(&track_col, None) {
                let trr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(track_r),
                    radiusX: bar_h * 0.5,
                    radiusY: bar_h * 0.5,
                };
                self.rt.FillRoundedRectangle(&trr, &tb);
            }

            let fill_ratio = (f32::from(pct) / 100.0).clamp(0.0, 1.0);
            let fill_w = (track_r.width() * fill_ratio).max(if pct > 0 { bar_h } else { 0.0 });
            if fill_w > 0.5 {
                let fill_r = RectF::new(
                    track_r.left,
                    track_r.top,
                    (track_r.left + fill_w).min(track_r.right),
                    track_r.bottom,
                );
                if let Ok(fb) = self.rt.CreateSolidColorBrush(&bar_color, None) {
                    let frr = D2D1_ROUNDED_RECT {
                        rect: d2d_rect(fill_r),
                        radiusX: bar_h * 0.5,
                        radiusY: bar_h * 0.5,
                    };
                    self.rt.FillRoundedRectangle(&frr, &fb);
                }
            }
        } else {
            // Connected device without battery percentage reporting: clean status pill
            let pill_h = 20.0 * s;
            let pill_w = 54.0 * s;
            let pill_t = (r.top + r.bottom - pill_h) * 0.5;
            let pill_r = RectF::new(right_r - pill_w, pill_t, right_r, pill_t + pill_h);
            let is_chg = dev.power_state == PowerState::Charging;
            let pill_bg = if is_chg {
                d2d_color_rgb(accent, if self.light_glass { 0.16 } else { 0.22 })
            } else if self.light_glass {
                D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.06,
                }
            } else {
                D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.10,
                }
            };
            if let Ok(pb) = self.rt.CreateSolidColorBrush(&pill_bg, None) {
                let prr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(pill_r),
                    radiusX: pill_h * 0.5,
                    radiusY: pill_h * 0.5,
                };
                self.rt.FillRoundedRectangle(&prr, &pb);
            }
            if let Some(ref fmt) = self.pill_fmt {
                let label = if is_chg { "充电中" } else { "已连接" };
                let col = if is_chg {
                    d2d_color_rgb(accent, 0.96)
                } else {
                    muted_fg
                };
                draw_text_in_rect(&self.dwrite_factory, &self.rt, label, pill_r, fmt, col);
            }
        }
    }
}
