//! Liquid Glass connected-device battery panel triggered by left-clicking MonitorBar.

pub mod layout;

#[cfg(windows)]
mod icons;
#[cfg(windows)]
mod inline_edit;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod wndproc;

#[cfg(windows)]
use self::layout::{
    compute_device_panel_origin, DevicePanelHitZone, DevicePanelLayout, MAX_VISIBLE_CARDS,
};
#[cfg(windows)]
use self::wndproc::{device_panel_wnd_proc, hide_immediately_device_panel};
#[cfg(windows)]
use super::config::MonitorConfig;
#[cfg(windows)]
use super::devices::{DeviceMonitorHandle, DeviceSnapshot};
#[cfg(windows)]
use crate::color::{Rgb, NEUTRAL_BACKDROP_FALLBACK};
#[cfg(windows)]
use crate::system::{active_taskbar_surface_style, visible_transient_overlay_rects};
#[cfg(windows)]
use crate::ui::glass::{
    capture_blurred_desktop_backdrop_excluding, create_dc_render_target, create_round_cap_stroke,
    create_text_format, LayeredSurface, PopupNoiseCache,
};
#[cfg(windows)]
use crate::ui::{
    popup_glass_recipe, shared_liquid_flow_phase, PopupAnimPhase, Spring1D, CLOSE_ANIM_DUR_S,
    OPEN_SPRING_DAMPING, OPEN_SPRING_STIFFNESS, POPUP_ANIM_INTERVAL_MS, POPUP_FLOW_INTERVAL_MS,
    SILK_H, SILK_W,
};
#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::mem::size_of;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::rc::Rc;
#[cfg(windows)]
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::time::Instant;
#[cfg(windows)]
use windows::core::{w, PCWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, RECT};
#[cfg(windows)]
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory1, ID2D1Layer, ID2D1StrokeStyle,
};
#[cfg(windows)]
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_TEXT_ALIGNMENT_CENTER,
};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromRect, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, IsWindowVisible, KillTimer, LoadCursorW, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, HCURSOR, HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SW_SHOW,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[cfg(windows)]
const DEVICE_PANEL_CLASS_NAME: PCWSTR = w!("PrettyWindows_MonitorDevicePanel");
#[cfg(windows)]
pub(super) const TIMER_PANEL_TICK_ID: usize = 1;
#[cfg(windows)]
pub(super) const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

#[cfg(windows)]
struct InitHwndGuard(Option<HWND>);
#[cfg(windows)]
impl InitHwndGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}
#[cfg(windows)]
impl Drop for InitHwndGuard {
    fn drop(&mut self) {
        if let Some(hwnd) = self.0.take() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Manages the MonitorBar left-click connected-device battery panel lifecycle.
#[cfg(windows)]
pub struct DevicePanelPopup {
    hwnd: HWND,
    inner: Rc<RefCell<DevicePanelInner>>,
}

#[cfg(windows)]
struct DevicePanelInner {
    hwnd: HWND,
    owner_hwnd: HWND,
    config_path: PathBuf,
    cfg: Arc<Mutex<MonitorConfig>>,
    devices: DeviceMonitorHandle,
    devices_snap: DeviceSnapshot,
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    // Declare RT-owned resources and `rt` before `surface` so `rt` releases before `DeleteDC`.
    backdrop_bmp: Option<ID2D1Bitmap>,
    noise_cache: PopupNoiseCache,
    silk_bmp: Option<ID2D1Bitmap>,
    layer: ID2D1Layer,
    content_layer: ID2D1Layer,
    rt: ID2D1DCRenderTarget,
    surface: LayeredSurface,
    round_stroke: Option<ID2D1StrokeStyle>,
    arrow_cursor: HCURSOR,

    dpi: u32,
    anchor_rect: RECT,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    light_glass: bool,
    backdrop_rgb: Rgb,
    ui_accent: (f32, f32, f32),
    halo_colors: [(f32, f32, f32); 2],
    halo_colors_ready: bool,
    silk_buf: Vec<u8>,
    last_silk_tick: Option<Instant>,
    last_color_tick: Instant,
    last_flow_tick: Instant,
    flow_phase: f64,

    anim_phase: PopupAnimPhase,
    open_spring: Spring1D,
    open_elapsed: f32,
    close_progress: f32,
    close_started_at: Option<Instant>,
    timer_interval_ms: u32,

    scroll_offset: usize,
    wheel_accum: i32,
    hover: DevicePanelHitZone,
    tracking_leave: bool,

    editing_device_id: Option<String>,
    edit_hwnd: HWND,
    edit_orig_proc: isize,
    edit_font: HFONT,
    edit_caret_visible: bool,
    edit_scroll_x: f32,
    starting_inline_edit: bool,
    last_edit_finished_at: Option<Instant>,
    last_edited_device_id: Option<String>,

    fmt_dpi: u32,
    header_fmt: Option<IDWriteTextFormat>,
    name_fmt: Option<IDWriteTextFormat>,
    edit_fmt: Option<IDWriteTextFormat>,
    sub_fmt: Option<IDWriteTextFormat>,
    pct_fmt: Option<IDWriteTextFormat>,
    pill_fmt: Option<IDWriteTextFormat>,
    center_muted_fmt: Option<IDWriteTextFormat>,
}

#[cfg(windows)]
impl DevicePanelPopup {
    pub fn new(
        owner_hwnd: HWND,
        config_path: PathBuf,
        cfg: Arc<Mutex<MonitorConfig>>,
        devices: DeviceMonitorHandle,
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let arrow_cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(device_panel_wnd_proc),
                hInstance: hinst.into(),
                hCursor: arrow_cursor,
                lpszClassName: DEVICE_PANEL_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                DEVICE_PANEL_CLASS_NAME,
                w!("MonitorBar Devices"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            )?;
            let mut hwnd_guard = InitHwndGuard(Some(hwnd));

            let rt = create_dc_render_target(&d2d_factory)?;
            let layer = rt.CreateLayer(None)?;
            let content_layer = rt.CreateLayer(None)?;
            let round_stroke = create_round_cap_stroke(&d2d_factory);
            let surface = LayeredSurface::new()?;
            let devices_snap = devices.snapshot();

            let inner = Rc::new(RefCell::new(DevicePanelInner {
                hwnd,
                owner_hwnd,
                config_path,
                cfg,
                devices,
                devices_snap,
                d2d_factory,
                dwrite_factory,
                backdrop_bmp: None,
                noise_cache: PopupNoiseCache::default(),
                silk_bmp: None,
                layer,
                content_layer,
                rt,
                surface,
                round_stroke,
                arrow_cursor,
                dpi: 96,
                anchor_rect: RECT::default(),
                win_x: 0,
                win_y: 0,
                win_w: 1,
                win_h: 1,
                light_glass: false,
                backdrop_rgb: NEUTRAL_BACKDROP_FALLBACK,
                ui_accent: (0.76, 0.76, 0.78),
                halo_colors: [(0.76, 0.76, 0.78); 2],
                halo_colors_ready: false,
                silk_buf: vec![0u8; (SILK_W * SILK_H * 4) as usize],
                last_silk_tick: None,
                last_color_tick: Instant::now(),
                last_flow_tick: Instant::now(),
                flow_phase: 0.0,
                anim_phase: PopupAnimPhase::Open,
                open_spring: Spring1D::still(1.0),
                open_elapsed: 1.0,
                close_progress: 0.0,
                close_started_at: None,
                timer_interval_ms: 0,
                scroll_offset: 0,
                wheel_accum: 0,
                hover: DevicePanelHitZone::None,
                tracking_leave: false,
                editing_device_id: None,
                edit_hwnd: HWND::default(),
                edit_orig_proc: 0,
                edit_font: HFONT::default(),
                edit_caret_visible: false,
                edit_scroll_x: 0.0,
                starting_inline_edit: false,
                last_edit_finished_at: None,
                last_edited_device_id: None,
                fmt_dpi: 0,
                header_fmt: None,
                name_fmt: None,
                edit_fmt: None,
                sub_fmt: None,
                pct_fmt: None,
                pill_fmt: None,
                center_muted_fmt: None,
            }));

            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                Rc::into_raw(Rc::clone(&inner)) as isize,
            );
            hwnd_guard.disarm();

            Ok(Self { hwnd, inner })
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }

    pub fn is_open(&self) -> bool {
        self.is_visible()
            && self
                .inner
                .try_borrow()
                .is_ok_and(|s| s.anim_phase != PopupAnimPhase::Closing)
    }

    pub fn hide_immediately(&self) {
        unsafe {
            hide_immediately_device_panel(self.hwnd, &self.inner);
        }
    }

    pub fn on_devices_updated(&self) {
        if !self.is_visible() {
            return;
        }
        let mut need_reposition = false;
        if let Ok(mut state) = self.inner.try_borrow_mut() {
            let prev_w = state.win_w;
            let prev_h = state.win_h;
            state.devices_snap = state.devices.snapshot();
            let max_scroll = state
                .devices_snap
                .devices
                .len()
                .saturating_sub(MAX_VISIBLE_CARDS);
            if state.scroll_offset > max_scroll {
                state.scroll_offset = max_scroll;
            }
            let layout = state.current_layout();
            if layout.win_w != prev_w || layout.win_h != prev_h {
                state.recompute_window_rect(layout.win_w, layout.win_h);
                need_reposition = true;
            }
            state.sync_timer_rate();
            if need_reposition {
                state.capture_backdrop();
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        state.win_x,
                        state.win_y,
                        state.win_w,
                        state.win_h,
                        SWP_NOACTIVATE,
                    );
                }
            }
            if state.is_editing_inline() && !state.sync_inline_edit_window_pos() {
                state.cancel_inline_rename();
            }
            let _ = state.render();
        }
    }

    pub fn refresh_theme(&self, light_glass: bool) {
        if let Ok(mut state) = self.inner.try_borrow_mut() {
            state.light_glass = light_glass;
            state.halo_colors_ready = false;
            if self.is_visible() {
                state.sync_timer_rate();
                let _ = state.render();
            }
        }
    }

    pub fn refresh_backdrop_if_visible(&self) {
        if !self.is_visible() {
            return;
        }
        if let Ok(mut state) = self.inner.try_borrow_mut() {
            if state.anim_phase == PopupAnimPhase::Closing {
                return;
            }
            state.capture_backdrop();
            state.sync_timer_rate();
            let _ = state.render();
        }
    }

    pub fn show_above(&self, anchor: RECT, dpi: u32, light_glass: bool) {
        let Some((win_x, win_y, win_w, win_h)) = (|| {
            let mut state = self.inner.try_borrow_mut().ok()?;
            crate::ui::notify_interactive_anim_frame();
            state.dpi = dpi.max(96);
            state.cancel_inline_rename();
            state.anchor_rect = anchor;
            state.light_glass = light_glass;
            state.devices_snap = state.devices.snapshot();
            state.scroll_offset = 0;
            state.wheel_accum = 0;
            state.hover = DevicePanelHitZone::None;
            state.tracking_leave = false;
            state.halo_colors_ready = false;
            state.last_silk_tick = None;
            state.last_color_tick = Instant::now();
            state.last_flow_tick = Instant::now();
            state.flow_phase = shared_liquid_flow_phase();

            let layout = state.current_layout();
            state.recompute_window_rect(layout.win_w, layout.win_h);
            state.capture_backdrop();

            state.anim_phase = PopupAnimPhase::Opening;
            state.open_spring = Spring1D::new(0.14, 2.8);
            state.open_elapsed = 0.0;
            state.close_progress = 0.0;
            state.close_started_at = None;

            // Notify background worker that panel is open (triggers immediate async refresh + 1s post-refresh poll).
            state.devices.set_panel_open(true);
            if !state.devices_snap.initialized {
                state.devices_snap.scanning = true;
            }

            let _ = state.render();
            Some((state.win_x, state.win_y, state.win_w, state.win_h))
        })() else {
            return;
        };

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                win_x,
                win_y,
                win_w,
                win_h,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
        }
        if let Ok(mut state) = self.inner.try_borrow_mut() {
            state.last_flow_tick = Instant::now();
            state.last_color_tick = state.last_flow_tick;
            state.sync_timer_rate();
        }
    }
}

#[cfg(windows)]
impl Drop for DevicePanelPopup {
    fn drop(&mut self) {
        if let Ok(mut state) = self.inner.try_borrow_mut() {
            state.cancel_inline_rename();
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(windows)]
impl DevicePanelInner {
    pub(super) fn current_layout(&self) -> DevicePanelLayout {
        DevicePanelLayout::compute(
            self.devices_snap.devices.len(),
            self.scroll_offset,
            self.dpi,
        )
    }

    pub(super) fn recompute_window_rect(&mut self, win_w: i32, win_h: i32) {
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = unsafe {
            let hmon = MonitorFromRect(&self.anchor_rect, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                mi.rcWork
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1040,
                }
            }
        };
        let (wx, wy) = compute_device_panel_origin(
            self.anchor_rect.left,
            self.anchor_rect.top,
            self.anchor_rect.right,
            work.left,
            work.top,
            work.right,
            work.bottom,
            win_w,
            win_h,
            self.dpi,
        );
        self.win_x = wx;
        self.win_y = wy;
        self.win_w = win_w;
        self.win_h = win_h;
    }

    pub(super) fn capture_backdrop(&mut self) {
        let capture_rect = RECT {
            left: self.win_x,
            top: self.win_y,
            right: self.win_x + self.win_w,
            bottom: self.win_y + self.win_h,
        };
        let excluded = visible_transient_overlay_rects(capture_rect);
        let initial_recipe =
            popup_glass_recipe(active_taskbar_surface_style(), self.light_glass, 0.5);
        let (bmp, rgb) = capture_blurred_desktop_backdrop_excluding(
            &self.rt,
            self.win_x,
            self.win_y,
            self.win_w,
            self.win_h,
            initial_recipe.blur_radius_4x,
            &excluded,
        );
        self.backdrop_bmp = bmp;
        if let Some(bg) = rgb {
            self.backdrop_rgb = bg;
        }
    }

    pub(super) fn ensure_formats(&mut self) -> windows::core::Result<()> {
        let key = self.dpi.max(96);
        if self.fmt_dpi == key && self.header_fmt.is_some() {
            return Ok(());
        }
        let s = (key as f32) / 96.0;
        self.header_fmt = Some(create_text_format(
            &self.dwrite_factory,
            13.0 * s,
            true,
            false,
            true,
        )?);
        self.name_fmt = Some(create_text_format(
            &self.dwrite_factory,
            12.5 * s,
            true,
            false,
            true,
        )?);
        self.edit_fmt = Some(create_text_format(
            &self.dwrite_factory,
            12.5 * s,
            true,
            false,
            false,
        )?);
        self.sub_fmt = Some(create_text_format(
            &self.dwrite_factory,
            10.8 * s,
            false,
            false,
            true,
        )?);
        self.pct_fmt = Some(create_text_format(
            &self.dwrite_factory,
            12.5 * s,
            true,
            true,
            false,
        )?);
        let pill_fmt = create_text_format(&self.dwrite_factory, 10.5 * s, false, false, false)?;
        unsafe {
            let _ = pill_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }
        self.pill_fmt = Some(pill_fmt);
        let center_fmt = create_text_format(&self.dwrite_factory, 12.5 * s, false, false, false)?;
        unsafe {
            let _ = center_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }
        self.center_muted_fmt = Some(center_fmt);
        self.fmt_dpi = key;
        Ok(())
    }

    pub(super) fn sync_timer_rate(&mut self) {
        let need_fast = self.anim_phase != PopupAnimPhase::Open;
        let desired = if need_fast {
            POPUP_ANIM_INTERVAL_MS
        } else {
            let recipe =
                popup_glass_recipe(active_taskbar_surface_style(), self.light_glass, 0.5);
            if recipe.silk_alpha > 0.002 {
                POPUP_FLOW_INTERVAL_MS
            } else {
                0
            }
        };
        if desired == POPUP_ANIM_INTERVAL_MS {
            crate::ui::notify_interactive_anim_frame();
        }
        if desired != self.timer_interval_ms {
            let prev = self.timer_interval_ms;
            self.timer_interval_ms = desired;
            unsafe {
                if desired == 0 {
                    let _ = KillTimer(self.hwnd, TIMER_PANEL_TICK_ID);
                } else {
                    if prev == 0 {
                        self.last_flow_tick = Instant::now();
                    }
                    let _ = SetTimer(self.hwnd, TIMER_PANEL_TICK_ID, desired, None);
                }
            }
        }
    }

    pub(super) fn advance_animations(&mut self, dt: f32) -> bool {
        match self.anim_phase {
            PopupAnimPhase::Opening => {
                self.open_elapsed += dt;
                self.open_spring
                    .step(1.0, OPEN_SPRING_STIFFNESS, OPEN_SPRING_DAMPING, dt);
                if self.open_spring.is_settled(1.0, 0.002, 0.03) && self.open_elapsed >= 0.14 {
                    self.open_spring = Spring1D::still(1.0);
                    self.anim_phase = PopupAnimPhase::Open;
                }
                false
            }
            PopupAnimPhase::Open => false,
            PopupAnimPhase::Closing => {
                self.close_progress = (self.close_progress + dt / CLOSE_ANIM_DUR_S).clamp(0.0, 1.0);
                self.close_progress >= 1.0
            }
        }
    }

    pub(super) fn reset_transient_state(&mut self) {
        self.cancel_inline_rename();
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PANEL_TICK_ID);
        }
        self.wheel_accum = 0;
        self.timer_interval_ms = 0;
        self.backdrop_bmp = None;
        self.silk_bmp = None;
        self.halo_colors_ready = false;
        self.last_silk_tick = None;
        self.anim_phase = PopupAnimPhase::Open;
        self.open_spring = Spring1D::still(1.0);
        self.open_elapsed = 1.0;
        self.close_progress = 0.0;
        self.close_started_at = None;
        self.hover = DevicePanelHitZone::None;
        self.tracking_leave = false;
    }
}
