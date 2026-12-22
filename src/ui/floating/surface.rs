//! Reusable style-harmonized Liquid Glass floating window surface & lifecycle helpers.

use super::layout::ScreenRect;
use crate::color::{Rgb, NEUTRAL_BACKDROP_FALLBACK};
use crate::system::{
    active_taskbar_surface_style, is_light_taskbar, resolve_unified_accent,
    visible_transient_overlay_rects,
};
use crate::ui::glass::{
    capture_blurred_desktop_backdrop_excluding, create_dc_render_target, create_round_cap_stroke,
    d2d_color_rgb, d2d_rect,
    draw_glass_interior, draw_rounded_card_rim, draw_rounded_card_shadows, draw_text_in_rect,
    identity_matrix, muted_text_color, primary_text_color, update_silk_bitmap, LayeredSurface,
    PopupNoiseCache,
};
use crate::ui::{
    compute_halo_pair, ease_retract, notify_interactive_anim_frame, popup_glass_recipe, rgb_luma,
    shared_liquid_flow_phase, window_master_alpha, GlassSurfaceStyle, PopupAnimPhase,
    PopupGlassRecipe, RectF, Spring1D, CLOSE_ANIM_DUR_S,
};
use std::mem::{size_of, ManuallyDrop};
use std::time::Instant;
use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory1, ID2D1Geometry, ID2D1Layer,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{IDWriteFactory, IDWriteTextFormat};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// Context passed into custom card content drawers on every rendered frame.
#[allow(dead_code)]
pub struct FloatingRenderCtx<'a> {
    pub d2d_factory: &'a ID2D1Factory1,
    pub dwrite_factory: &'a IDWriteFactory,
    pub scale: f32,
    pub dpi: u32,
    pub light_glass: bool,
    pub style: GlassSurfaceStyle,
    pub recipe: PopupGlassRecipe,
    pub accent: Rgb,
    pub card_rect: RectF,
    pub content_dy: f32,
    pub content_alpha: f32,
    pub target_recreated: bool,
}

/// Reusable 5-layer style-harmonized floating surface managing offscreen DIB, D2D RT,
/// blurred desktop backdrop capture, liquid silk sheen, and spring open/close transitions.
pub struct FloatingSurface {
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    // Declare all RT-owned resources BEFORE `surface: LayeredSurface` so RT drops before DeleteDC.
    noise_cache: PopupNoiseCache,
    silk_bmp: Option<ID2D1Bitmap>,
    backdrop_bmp: Option<ID2D1Bitmap>,
    layer: ID2D1Layer,
    rt: ID2D1DCRenderTarget,
    surface: LayeredSurface,

    silk_buf: Vec<u8>,
    last_silk_tick: Option<Instant>,
    backdrop_rgb: Rgb,
    halo_colors: [(f32, f32, f32); 2],
    ui_accent: Rgb,
    light_glass: bool,
    style: GlassSurfaceStyle,

    phase: PopupAnimPhase,
    open_spring: Spring1D,
    open_elapsed_s: f32,
    close_progress: f32,
    last_tick: Instant,
    target_recreated: bool,
}

fn halo_pair_f32(halo_base: Rgb, light_glass: bool) -> [(f32, f32, f32); 2] {
    let pair = compute_halo_pair(halo_base, light_glass);
    [
        (
            f32::from(pair[0].r) / 255.0,
            f32::from(pair[0].g) / 255.0,
            f32::from(pair[0].b) / 255.0,
        ),
        (
            f32::from(pair[1].r) / 255.0,
            f32::from(pair[1].g) / 255.0,
            f32::from(pair[1].b) / 255.0,
        ),
    ]
}

impl FloatingSurface {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        let rt = create_dc_render_target(&d2d_factory)?;
        let layer = unsafe { rt.CreateLayer(None)? };
        let surface = LayeredSurface::new()?;
        let light_glass = is_light_taskbar();
        let style = active_taskbar_surface_style();
        let (ui_accent, halo_base) = resolve_unified_accent(NEUTRAL_BACKDROP_FALLBACK, light_glass);
        let halo_colors = halo_pair_f32(halo_base, light_glass);
        Ok(Self {
            d2d_factory,
            dwrite_factory,
            noise_cache: PopupNoiseCache::default(),
            silk_bmp: None,
            backdrop_bmp: None,
            layer,
            rt,
            surface,
            silk_buf: Vec::new(),
            last_silk_tick: None,
            backdrop_rgb: NEUTRAL_BACKDROP_FALLBACK,
            halo_colors,
            ui_accent,
            light_glass,
            style,
            phase: PopupAnimPhase::Open,
            open_spring: Spring1D::new(1.0, 0.0),
            open_elapsed_s: 1.0,
            close_progress: 0.0,
            last_tick: Instant::now(),
            target_recreated: false,
        })
    }

    /// Releases recreatable offscreen bitmaps and backing DIB when a floating window hides.
    pub fn release_offscreen_caches(&mut self) {
        self.backdrop_bmp = None;
        self.silk_bmp = None;
        self.last_silk_tick = None;
        self.noise_cache.clear();
        self.surface.release_bitmap();
    }

    #[allow(dead_code)]
    #[inline]
    pub fn d2d_factory(&self) -> &ID2D1Factory1 {
        &self.d2d_factory
    }

    #[inline]
    pub fn dwrite_factory(&self) -> &IDWriteFactory {
        &self.dwrite_factory
    }

    #[allow(dead_code)]
    #[inline]
    pub fn phase(&self) -> PopupAnimPhase {
        self.phase
    }

    #[inline]
    pub fn is_closing(&self) -> bool {
        self.phase == PopupAnimPhase::Closing
    }

    #[allow(dead_code)]
    #[inline]
    pub fn style(&self) -> GlassSurfaceStyle {
        self.style
    }

    #[allow(dead_code)]
    #[inline]
    pub fn light_glass(&self) -> bool {
        self.light_glass
    }

    #[allow(dead_code)]
    #[inline]
    pub fn accent(&self) -> Rgb {
        self.ui_accent
    }

    /// Returns `true` once after the underlying D2D render target was recreated due to device loss,
    /// allowing callers to invalidate any RT-owned cached bitmaps.
    pub fn take_target_recreated(&mut self) -> bool {
        std::mem::replace(&mut self.target_recreated, false)
    }

    /// Resets animation state to a brisk zero-overshoot opening transition.
    pub fn reset_open_anim(&mut self) {
        self.phase = PopupAnimPhase::Opening;
        self.open_spring = Spring1D::new(0.0, 0.0);
        self.open_elapsed_s = 0.0;
        self.close_progress = 0.0;
        self.last_tick = Instant::now();
    }

    /// Starts the brisk 95ms retract-and-fade closing animation.
    pub fn begin_close(&mut self) {
        if self.phase != PopupAnimPhase::Closing {
            self.phase = PopupAnimPhase::Closing;
            self.close_progress = 0.0;
            self.last_tick = Instant::now();
        }
    }

    /// Advances open/close animation. Returns `true` when closing animation has completed.
    pub fn step_anim(&mut self) -> bool {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_tick = now;

        match self.phase {
            PopupAnimPhase::Opening => {
                self.open_elapsed_s += dt;
                // Strictly monotonic ease-out fade (zero overshoot -> zero text bounce/sink).
                let t = (self.open_elapsed_s / 0.11).clamp(0.0, 1.0);
                self.open_spring.pos = 1.0 - (1.0 - t).powi(3);
                notify_interactive_anim_frame();
                if t >= 1.0 {
                    self.open_spring.pos = 1.0;
                    self.open_spring.vel = 0.0;
                    self.phase = PopupAnimPhase::Open;
                }
                false
            }
            PopupAnimPhase::Open => false,
            PopupAnimPhase::Closing => {
                self.close_progress = (self.close_progress + dt / CLOSE_ANIM_DUR_S).clamp(0.0, 1.0);
                notify_interactive_anim_frame();
                self.close_progress >= 1.0
            }
        }
    }

    /// Returns `true` while high-rate 10ms animation ticks are needed.
    #[inline]
    pub fn needs_fast_tick(&self) -> bool {
        self.phase != PopupAnimPhase::Open
    }

    /// Returns `true` when the active surface style animates liquid silk wisps.
    #[inline]
    pub fn needs_silk_tick(&self) -> bool {
        self.style == GlassSurfaceStyle::LiquidGlass
    }

    /// Refreshes cached system theme & global surface style; returns `true` if either changed.
    pub fn refresh_theme_and_style(&mut self) -> bool {
        let light = is_light_taskbar();
        let style = active_taskbar_surface_style();
        let changed = light != self.light_glass || style != self.style;
        self.light_glass = light;
        self.style = style;
        let (ui_accent, halo_base) = resolve_unified_accent(self.backdrop_rgb, light);
        self.ui_accent = ui_accent;
        self.halo_colors = halo_pair_f32(halo_base, light);
        if changed {
            self.last_silk_tick = None;
        }
        changed
    }

    /// Captures the blurred desktop backdrop directly behind `(screen_x, screen_y, win_w, win_h)`.
    pub fn capture_backdrop(
        &mut self,
        screen_x: i32,
        screen_y: i32,
        win_w: i32,
        win_h: i32,
        _exclude_hwnd: HWND,
    ) {
        self.light_glass = is_light_taskbar();
        self.style = active_taskbar_surface_style();
        let preview_recipe = popup_glass_recipe(self.style, self.light_glass, 0.5);
        let capture_rect = RECT {
            left: screen_x,
            top: screen_y,
            right: screen_x + win_w,
            bottom: screen_y + win_h,
        };
        let exclude = visible_transient_overlay_rects(capture_rect);
        let (bmp, mean) = capture_blurred_desktop_backdrop_excluding(
            &self.rt,
            screen_x,
            screen_y,
            win_w,
            win_h,
            preview_recipe.blur_radius_4x,
            &exclude,
        );
        self.backdrop_bmp = bmp;
        self.backdrop_rgb = mean.unwrap_or(NEUTRAL_BACKDROP_FALLBACK);
        let (ui_accent, halo_base) = resolve_unified_accent(self.backdrop_rgb, self.light_glass);
        self.ui_accent = ui_accent;
        self.halo_colors = halo_pair_f32(halo_base, self.light_glass);
        self.last_silk_tick = None;
    }

    #[inline]
    pub fn window_alpha_u8(&self) -> u8 {
        let a = window_master_alpha(self.phase, self.open_elapsed_s, self.close_progress);
        (a.clamp(0.0, 1.0) * 255.0).round() as u8
    }

    #[inline]
    pub fn content_offset_y(&self, s: f32) -> f32 {
        match self.phase {
            // Keep opening rock-steady vertically so DirectWrite text never shifts or sinks a pixel.
            PopupAnimPhase::Opening | PopupAnimPhase::Open => 0.0,
            PopupAnimPhase::Closing => (ease_retract(self.close_progress) * 5.0 * s).round(),
        }
    }

    #[inline]
    pub fn content_alpha(&self) -> f32 {
        match self.phase {
            PopupAnimPhase::Opening => (0.4 + 0.6 * self.open_spring.pos.clamp(0.0, 1.0)).min(1.0),
            PopupAnimPhase::Open => 1.0,
            PopupAnimPhase::Closing => (1.0 - 0.30 * ease_retract(self.close_progress)).max(0.0),
        }
    }

    /// Renders a complete 5-layer style-harmonized floating rounded card and commits it to `hwnd`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_card<F>(
        &mut self,
        hwnd: HWND,
        win_x: i32,
        win_y: i32,
        win_w: i32,
        win_h: i32,
        dpi: u32,
        card_rect: RectF,
        corner_radius_dip: f32,
        mut draw_content: F,
    ) where
        F: FnMut(&ID2D1DCRenderTarget, &FloatingRenderCtx<'_>),
    {
        if win_w <= 0 || win_h <= 0 {
            return;
        }
        if self.surface.ensure_size(win_w, win_h).is_err() {
            return;
        }

        let s = (dpi.max(96) as f32) / 96.0;
        let recipe = popup_glass_recipe(self.style, self.light_glass, rgb_luma(self.backdrop_rgb));
        let radius = corner_radius_dip * s;
        let dy = self.content_offset_y(s);
        let animated_card = RectF::new(
            card_rect.left,
            card_rect.top + dy,
            card_rect.right,
            card_rect.bottom + dy,
        );

        let bind_rect = RECT {
            left: 0,
            top: 0,
            right: win_w,
            bottom: win_h,
        };
        for attempt in 0..2 {
            if recipe.silk_alpha > 0.002 {
                let flow = shared_liquid_flow_phase();
                update_silk_bitmap(
                    &self.rt,
                    &mut self.silk_bmp,
                    &mut self.silk_buf,
                    &mut self.last_silk_tick,
                    false,
                    win_w,
                    win_h,
                    animated_card.left,
                    animated_card.bottom,
                    s,
                    flow,
                    &self.halo_colors,
                    self.light_glass,
                );
            }

            let end_res = unsafe {
                if let Err(err) = self.rt.BindDC(self.surface.dc(), &bind_rect) {
                    if err.code() == D2DERR_RECREATE_TARGET && attempt == 0 {
                        self.recreate_target();
                        continue;
                    }
                    return;
                }
                self.rt.BeginDraw();
                self.rt.SetTransform(&identity_matrix());
                self.rt.Clear(Some(&D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.0,
                }));

                draw_rounded_card_shadows(
                    &self.rt,
                    animated_card,
                    radius,
                    win_w as f32,
                    win_h as f32,
                    s,
                    self.light_glass,
                );

                let rr = D2D1_ROUNDED_RECT {
                    rect: d2d_rect(animated_card),
                    radiusX: radius,
                    radiusY: radius,
                };
                if let Ok(geo) = self.d2d_factory.CreateRoundedRectangleGeometry(&rr) {
                    let mask: ID2D1Geometry = geo.into();
                    let params = D2D1_LAYER_PARAMETERS {
                        contentBounds: d2d_rect(animated_card),
                        geometricMask: ManuallyDrop::new(Some(mask)),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: identity_matrix(),
                        opacity: 1.0,
                        opacityBrush: ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS_NONE,
                    };
                    self.rt.PushLayer(&params, &self.layer);

                    draw_glass_interior(
                        &self.rt,
                        animated_card,
                        win_w,
                        win_h,
                        self.backdrop_bmp.as_ref(),
                        self.silk_bmp.as_ref(),
                        self.light_glass,
                        &recipe,
                        &mut self.noise_cache,
                    );

                    let target_recreated = self.take_target_recreated();
                    let ctx = FloatingRenderCtx {
                        d2d_factory: &self.d2d_factory,
                        dwrite_factory: &self.dwrite_factory,
                        scale: s,
                        dpi,
                        light_glass: self.light_glass,
                        style: self.style,
                        recipe,
                        accent: self.ui_accent,
                        card_rect: animated_card,
                        content_dy: dy,
                        content_alpha: self.content_alpha(),
                        target_recreated,
                    };
                    draw_content(&self.rt, &ctx);

                    self.rt.PopLayer();
                    ManuallyDrop::drop(&mut { params.geometricMask });
                }

                draw_rounded_card_rim(&self.rt, animated_card, radius, s, &recipe);
                self.rt.EndDraw(None, None)
            };

            match end_res {
                Ok(()) => {
                    self.surface
                        .commit_with_alpha(hwnd, win_x, win_y, self.window_alpha_u8());
                    return;
                }
                Err(err) if err.code() == D2DERR_RECREATE_TARGET && attempt == 0 => {
                    self.recreate_target();
                    continue;
                }
                Err(_) => return,
            }
        }
    }

    fn recreate_target(&mut self) {
        self.noise_cache.clear();
        self.silk_bmp = None;
        self.backdrop_bmp = None;
        self.last_silk_tick = None;
        if let Ok(rt) = create_dc_render_target(&self.d2d_factory) {
            if let Ok(layer) = unsafe { rt.CreateLayer(None) } {
                self.rt = rt;
                self.layer = layer;
                self.target_recreated = true;
            }
        }
    }
}

/// Returns `(work_area, effective_dpi)` for the monitor currently under the cursor.
pub fn monitor_work_and_dpi_at_cursor() -> (ScreenRect, u32) {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        monitor_work_and_dpi_at_point(pt)
    }
}

/// Returns `(work_area, effective_dpi)` for the monitor nearest `pt`.
pub fn monitor_work_and_dpi_at_point(pt: POINT) -> (ScreenRect, u32) {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            ScreenRect::new(
                mi.rcWork.left,
                mi.rcWork.top,
                mi.rcWork.right,
                mi.rcWork.bottom,
            )
        } else {
            ScreenRect::new(0, 0, 1920, 1040)
        };
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok() {
            dpi_x.max(96)
        } else {
            96
        };
        (work, dpi)
    }
}

/// Draws a standard Liquid Glass rounded button (accent primary or neutral secondary).
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_floating_button(
    rt: &ID2D1DCRenderTarget,
    dwrite: &IDWriteFactory,
    rect: RectF,
    label: &str,
    fmt: &IDWriteTextFormat,
    hovered: bool,
    pressed: bool,
    primary: bool,
    accent: Rgb,
    light_glass: bool,
    s: f32,
) {
    let rr = D2D1_ROUNDED_RECT {
        rect: d2d_rect(rect),
        radiusX: 8.0 * s,
        radiusY: 8.0 * s,
    };
    let (fill, border, text_col) = if primary {
        let alpha = if pressed {
            0.78
        } else if hovered {
            0.96
        } else {
            0.88
        };
        let fill = d2d_color_rgb(accent, alpha);
        let border = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: if light_glass { 0.25 } else { 0.30 },
        };
        // Pick crisp white or deep ink depending on accent luminance
        let text = if rgb_luma(accent) > 0.68 {
            D2D1_COLOR_F {
                r: 0.08,
                g: 0.09,
                b: 0.12,
                a: 0.96,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.98,
            }
        };
        (fill, border, text)
    } else {
        let fill = if light_glass {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: if pressed {
                    0.13
                } else if hovered {
                    0.09
                } else {
                    0.05
                },
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: if pressed {
                    0.18
                } else if hovered {
                    0.13
                } else {
                    0.08
                },
            }
        };
        let border = if light_glass {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.12,
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.16,
            }
        };
        (fill, border, primary_text_color(light_glass))
    };

    if let Ok(b) = rt.CreateSolidColorBrush(&fill, None) {
        rt.FillRoundedRectangle(&rr, &b);
    }
    if let Ok(bb) = rt.CreateSolidColorBrush(&border, None) {
        rt.DrawRoundedRectangle(&rr, &bb, 1.0 * s, None);
    }
    draw_text_in_rect(dwrite, rt, label, rect, fmt, text_col);
}

/// Draws a standard top-right minimalist `×` close icon button shared across all non-search floating panels.
pub unsafe fn draw_floating_close_button(
    rt: &ID2D1DCRenderTarget,
    d2d_factory: &ID2D1Factory1,
    rect: RectF,
    hovered: bool,
    pressed: bool,
    light_glass: bool,
    s: f32,
) {
    if hovered || pressed {
        let fill = if light_glass {
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: if pressed { 0.14 } else { 0.08 },
            }
        } else {
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: if pressed { 0.18 } else { 0.11 },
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
    let col = if hovered {
        primary_text_color(light_glass)
    } else {
        muted_text_color(light_glass)
    };
    if let Ok(brush) = rt.CreateSolidColorBrush(&col, None) {
        let round_stroke = create_round_cap_stroke(d2d_factory);
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        let arm = 4.2 * s;
        rt.DrawLine(
            D2D_POINT_2F { x: cx - arm, y: cy - arm },
            D2D_POINT_2F { x: cx + arm, y: cy + arm },
            &brush,
            1.45 * s,
            round_stroke.as_ref(),
        );
        rt.DrawLine(
            D2D_POINT_2F { x: cx + arm, y: cy - arm },
            D2D_POINT_2F { x: cx - arm, y: cy + arm },
            &brush,
            1.45 * s,
            round_stroke.as_ref(),
        );
    }
}
