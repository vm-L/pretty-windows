//! MonitorBar Win32 window host, taskbar synchronization, drag/click interaction, and lifecycle management.

use super::brightness::BrightnessHandle;
use super::config::{load_or_create, save_config, MonitorConfig};
use super::device_panel::DevicePanelPopup;
use super::devices::DeviceMonitorHandle;
use super::layout::MonitorLayout;
use super::metrics::MetricsHandle;
use super::popup::MonitorPopup;
use super::render::{MonitorRenderInput, MonitorRenderer};
use super::taskbar::{
    compute_monitor_bar_rect, default_monitor_bar_x, ensure_above_taskbar, is_fullscreen_active,
    query_taskbar_state, TaskbarState,
};
use super::wireless::WirelessHandle;
use super::{
    WM_APP_MONITOR_BRIGHTNESS_UPDATED, WM_APP_MONITOR_CLOSE_SELF, WM_APP_MONITOR_CONFIG_CHANGED,
    WM_APP_MONITOR_DEVICES_UPDATED, WM_APP_MONITOR_DEVICE_PANEL_CLOSED,
    WM_APP_MONITOR_METRICS_UPDATED, WM_APP_MONITOR_POPUP_CLOSED, WM_APP_MONITOR_RESET_POS,
    WM_APP_MONITOR_RESYNC_POS, WM_APP_MONITOR_TOGGLE_LOCK, WM_APP_MONITOR_WIRELESS_UPDATED,
};
use crate::color::{Rgb, NEUTRAL_BACKDROP_FALLBACK};
use crate::system::{
    allow_window_message_uipi, exclude_from_peek, is_light_taskbar,
    notify_peer_taskbar_bar_resync, peer_taskbar_bar_span, register_taskbar_bar,
    resolve_unified_accent, unregister_taskbar_bar, update_taskbar_bar_bounds, BarCollisionMode,
    TaskbarBarSlot,
};
use crate::ui::POPUP_REOPEN_DEBOUNCE_MS;
use std::cell::RefCell;
use std::mem::size_of;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Devices::HumanInterfaceDevice::HidD_GetHidGuid;
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory1, D2D1_FACTORY_TYPE_SINGLE_THREADED,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, GetCursorPos, GetWindowLongPtrW,
    IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW,
    RegisterDeviceNotificationW, RegisterWindowMessageW, SetCursor, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, UnregisterDeviceNotification, CS_HREDRAW, CS_VREDRAW,
    DBT_DEVTYP_DEVICEINTERFACE, DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W,
    GWLP_USERDATA, HCURSOR, HDEVNOTIFY, HICON, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, SC_MINIMIZE,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNA,
    WM_CAPTURECHANGED, WM_CONTEXTMENU, WM_DESTROY,
    WM_DEVICECHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_POWERBROADCAST, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SYSCOMMAND,
    WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

const BAR_CLASS_NAME: windows::core::PCWSTR = w!("PrettyWindows_MonitorBar");
const TIMER_SYNC_ID: usize = 1;
const TIMER_HOVER_ANIM_ID: usize = 2;
const TIMER_SYNC_MS: u32 = 300;
const TIMER_HOVER_MS: u32 = 16;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const DRAG_THRESHOLD_PX: i32 = 4;

struct InitHwndGuard(HWND);

impl Drop for InitHwndGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

/// Lifecycle handle for the running MonitorBar widget owned by the tray host.
pub struct MonitorBarInstance {
    hwnd: HWND,
}

impl MonitorBarInstance {
    pub fn start(
        host_hwnd: HWND,
        close_msg: u32,
        config_path: PathBuf,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let arrow_cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(monitor_bar_wnd_proc),
                hInstance: hinst,
                hCursor: arrow_cursor,
                lpszClassName: BAR_CLASS_NAME,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                BAR_CLASS_NAME,
                w!("PrettyWindows MonitorBar"),
                WS_POPUP,
                0,
                0,
                222,
                48,
                None,
                None,
                hinst,
                None,
            )?;
            let mut hwnd_guard = InitHwndGuard(hwnd);
            exclude_from_peek(hwnd);

            let d2d_factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let mut cfg_val = load_or_create(&config_path);
            cfg_val.enabled = true;
            let cfg = Arc::new(Mutex::new(cfg_val));

            let metrics = MetricsHandle::start(hwnd, WM_APP_MONITOR_METRICS_UPDATED);
            let wireless = WirelessHandle::start(hwnd, WM_APP_MONITOR_WIRELESS_UPDATED);
            let brightness = BrightnessHandle::start(hwnd, WM_APP_MONITOR_BRIGHTNESS_UPDATED);
            let devices = DeviceMonitorHandle::start(hwnd, WM_APP_MONITOR_DEVICES_UPDATED);
            let renderer =
                MonitorRenderer::new_with_factories(&d2d_factory, dwrite_factory.clone())?;
            let device_panel = DevicePanelPopup::new(
                hwnd,
                config_path.clone(),
                Arc::clone(&cfg),
                devices.clone(),
                d2d_factory.clone(),
                dwrite_factory.clone(),
            )?;
            let popup = MonitorPopup::new(
                hwnd,
                config_path.clone(),
                Arc::clone(&cfg),
                wireless.clone(),
                brightness.clone(),
                d2d_factory,
                dwrite_factory,
            )?;

            let hid_notify = {
                let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                    dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                    dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                    dbcc_reserved: 0,
                    dbcc_classguid: HidD_GetHidGuid(),
                    dbcc_name: [0],
                };
                RegisterDeviceNotificationW(
                    HANDLE(hwnd.0),
                    (&filter as *const DEV_BROADCAST_DEVICEINTERFACE_W).cast(),
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
                .ok()
            };

            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
            allow_window_message_uipi(hwnd, taskbar_created_msg);

            let light_taskbar = is_light_taskbar();
            let init_dpi = query_taskbar_state().map(|t| t.dpi).unwrap_or(96);
            let (drag_cursor, drag_cursor_owned) = renderer.create_grabbing_cursor(init_dpi)?;

            let state = Rc::new(RefCell::new(AppState {
                hwnd,
                host_hwnd,
                close_msg,
                taskbar_created_msg,
                config_path,
                cfg,
                metrics,
                wireless,
                brightness,
                devices,
                hid_notify,
                renderer,
                popup,
                popup_closed_at: None,
                device_panel,
                device_panel_closed_at: None,
                bar_x: 0,
                bar_y: 0,
                bar_w: 222,
                bar_h: 48,
                dpi: init_dpi,
                light_taskbar,
                accent: resolve_unified_accent(NEUTRAL_BACKDROP_FALLBACK, light_taskbar).0,
                hover_t: 0.0,
                mouse_inside: false,
                tracking_leave: false,
                hover_timer_active: false,
                lbutton_down: false,
                drag_pending: false,
                dragging: false,
                press_cursor_x: 0,
                press_offset_x: 0,
                hidden_by_guard: false,
                arrow_cursor,
                drag_cursor,
                drag_cursor_owned,
                cleaned_up: false,
            }));

            state.borrow_mut().sync_taskbar_and_render(true);

            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                Rc::into_raw(state) as isize,
            );
            hwnd_guard.0 = HWND::default();
            crate::system::register_taskbar_overlay(hwnd);
            register_taskbar_bar(TaskbarBarSlot::MonitorBar, hwnd, WM_APP_MONITOR_RESYNC_POS);
            notify_peer_taskbar_bar_resync(TaskbarBarSlot::MonitorBar);
            let _ = SetTimer(hwnd, TIMER_SYNC_ID, TIMER_SYNC_MS, None);

            Ok(Self { hwnd })
        }
    }

    pub fn shutdown(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(self.hwnd).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

impl Drop for MonitorBarInstance {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct AppState {
    hwnd: HWND,
    host_hwnd: HWND,
    close_msg: u32,
    taskbar_created_msg: u32,
    config_path: PathBuf,
    cfg: Arc<Mutex<MonitorConfig>>,
    metrics: MetricsHandle,
    wireless: WirelessHandle,
    brightness: BrightnessHandle,
    devices: DeviceMonitorHandle,
    hid_notify: Option<HDEVNOTIFY>,
    renderer: MonitorRenderer,
    popup: MonitorPopup,
    popup_closed_at: Option<Instant>,
    device_panel: DevicePanelPopup,
    device_panel_closed_at: Option<Instant>,
    bar_x: i32,
    bar_y: i32,
    bar_w: i32,
    bar_h: i32,
    dpi: u32,
    light_taskbar: bool,
    accent: Rgb,
    hover_t: f32,
    mouse_inside: bool,
    tracking_leave: bool,
    hover_timer_active: bool,
    lbutton_down: bool,
    drag_pending: bool,
    dragging: bool,
    press_cursor_x: i32,
    press_offset_x: i32,
    hidden_by_guard: bool,
    arrow_cursor: HCURSOR,
    drag_cursor: HCURSOR,
    drag_cursor_owned: bool,
    cleaned_up: bool,
}

impl AppState {
    fn cleanup_resources(&mut self) {
        if self.cleaned_up {
            return;
        }
        self.cleaned_up = true;
        if let Some(hnotify) = self.hid_notify.take() {
            unsafe {
                let _ = UnregisterDeviceNotification(hnotify);
            }
        }
        self.popup.hide_immediately();
        self.device_panel.hide_immediately();
        self.metrics.stop();
        self.wireless.stop();
        self.brightness.stop();
        self.devices.stop();
        if self.drag_cursor_owned && !self.drag_cursor.is_invalid() {
            unsafe {
                let _ = DestroyIcon(HICON(self.drag_cursor.0));
            }
            self.drag_cursor = HCURSOR::default();
            self.drag_cursor_owned = false;
        }
    }
    fn cfg_snapshot(&self) -> MonitorConfig {
        self.cfg.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn save_current_cfg(&self, cfg: &MonitorConfig) {
        save_config(&self.config_path, cfg);
    }

    fn desired_hover_target(&self) -> f32 {
        if self.mouse_inside || self.dragging || self.popup.is_open() || self.device_panel.is_open()
        {
            1.0
        } else {
            0.0
        }
    }

    fn ensure_hover_timer(&mut self) {
        let target = self.desired_hover_target();
        let need_timer = (self.hover_t - target).abs() > 0.005;
        if need_timer && !self.hover_timer_active {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_HOVER_ANIM_ID, TIMER_HOVER_MS, None);
            }
            self.hover_timer_active = true;
        } else if !need_timer && self.hover_timer_active {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_HOVER_ANIM_ID);
            }
            self.hover_timer_active = false;
        }
    }

    fn render_now(&mut self) {
        if self.hidden_by_guard {
            return;
        }
        let cfg = self.cfg_snapshot();
        let layout = MonitorLayout::compute(self.bar_h, self.dpi, &cfg);
        let snap = self.metrics.snapshot();
        let input = MonitorRenderInput {
            layout: &layout,
            snapshot: snap,
            dpi: self.dpi,
            light_taskbar: self.light_taskbar,
            accent: self.accent,
            hover_t: self.hover_t,
            dragging: self.dragging,
            popup_open: self.popup.is_visible() || self.device_panel.is_visible(),
        };
        if self.renderer.render(&input).is_ok() {
            self.renderer
                .commit_to_window(self.hwnd, self.bar_x, self.bar_y);
        }
    }

    fn sync_taskbar_and_render(&mut self, force_render: bool) {
        self.sync_taskbar_and_render_with_mode(force_render, None, BarCollisionMode::Passive);
    }

    fn sync_taskbar_and_render_with_mode(
        &mut self,
        force_render: bool,
        drag_offset_override: Option<i32>,
        mode: BarCollisionMode,
    ) {
        let state_opt: Option<TaskbarState> = query_taskbar_state();
        let should_hide = match state_opt {
            None => true,
            Some(ref tb) => tb.auto_hide_hidden || is_fullscreen_active(tb.taskbar_hwnd),
        };

        if should_hide {
            update_taskbar_bar_bounds(TaskbarBarSlot::MonitorBar, None);
            if !self.hidden_by_guard || unsafe { IsWindowVisible(self.hwnd).as_bool() } {
                self.hidden_by_guard = true;
                self.popup.hide_immediately();
                self.device_panel.hide_immediately();
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return;
        }

        let tb = state_opt.expect("checked Some above");
        let cfg = self.cfg_snapshot();
        let width_dip = MonitorLayout::desired_width_dip(&cfg);
        let desired_offset = drag_offset_override.unwrap_or(cfg.offset_x);
        let current_x = if self.bar_w > 0 {
            Some(self.bar_x)
        } else {
            None
        };
        let peer_span = peer_taskbar_bar_span(TaskbarBarSlot::MonitorBar);
        let (x, y, w, h, resolved_offset) =
            compute_monitor_bar_rect(&tb, width_dip, desired_offset, current_x, peer_span, mode);
        if mode == BarCollisionMode::Drag {
            if let Ok(mut guard) = self.cfg.lock() {
                if guard.offset_x != resolved_offset {
                    guard.offset_x = resolved_offset;
                }
            }
        }
        update_taskbar_bar_bounds(TaskbarBarSlot::MonitorBar, Some((x, x + w)));

        let light_now = is_light_taskbar();
        let accent_now = resolve_unified_accent(NEUTRAL_BACKDROP_FALLBACK, light_now).0;
        let changed_geom = self.bar_x != x
            || self.bar_y != y
            || self.bar_w != w
            || self.bar_h != h
            || self.dpi != tb.dpi;
        let changed_theme = self.light_taskbar != light_now || self.accent != accent_now;
        let was_hidden = self.hidden_by_guard;

        self.bar_x = x;
        self.bar_y = y;
        self.bar_w = w;
        self.bar_h = h;
        self.dpi = tb.dpi;
        self.light_taskbar = light_now;
        self.accent = accent_now;
        self.hidden_by_guard = false;

        let os_hidden = unsafe {
            !IsWindowVisible(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool()
        };

        unsafe {
            if changed_geom || was_hidden || os_hidden {
                let mut swp_flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
                if was_hidden || os_hidden {
                    swp_flags |= SWP_SHOWWINDOW;
                }
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    w,
                    h,
                    swp_flags,
                );
            }
            if was_hidden || os_hidden {
                let _ = ShowWindow(self.hwnd, SW_SHOWNA);
            }
            ensure_above_taskbar(self.hwnd, tb.taskbar_hwnd);
        }

        if force_render || was_hidden || os_hidden || changed_geom || changed_theme {
            self.render_now();
            if changed_theme {
                self.device_panel.refresh_theme(light_now);
            }
        }
        self.popup.ensure_topmost();
    }

    fn bar_anchor_rect(&self) -> RECT {
        let cfg = self.cfg_snapshot();
        let layout = MonitorLayout::compute(self.bar_h, self.dpi, &cfg);
        RECT {
            left: self.bar_x + layout.bg_rect.left.round() as i32,
            top: self.bar_y,
            right: self.bar_x + layout.bg_rect.right.round() as i32,
            bottom: self.bar_y + self.bar_h,
        }
    }

    fn toggle_popup(&mut self, click_screen_x: i32) {
        if self.device_panel.is_visible() {
            self.device_panel.hide_immediately();
        }
        if self.popup.is_open() {
            self.popup.hide_animated();
            return;
        }
        if self.popup.is_closing_recently() {
            return;
        }
        if let Some(closed_at) = self.popup_closed_at.take() {
            if closed_at.elapsed() < Duration::from_millis(POPUP_REOPEN_DEBOUNCE_MS) {
                return;
            }
        }
        self.hover_t = 1.0;
        let anchor_rect = self.bar_anchor_rect();
        self.popup.show(
            anchor_rect,
            click_screen_x,
            self.dpi,
            self.light_taskbar,
            self.accent,
        );
        self.render_now();
        self.popup.ensure_topmost();
    }

    fn toggle_device_panel(&mut self) {
        if self.popup.is_visible() {
            self.popup.hide_immediately();
        }
        if self.device_panel.is_open() {
            self.device_panel.hide_immediately();
            return;
        }
        if let Some(closed_at) = self.device_panel_closed_at.take() {
            if closed_at.elapsed() < Duration::from_millis(POPUP_REOPEN_DEBOUNCE_MS) {
                return;
            }
        }
        self.hover_t = 1.0;
        let anchor_rect = self.bar_anchor_rect();
        self.device_panel
            .show_above(anchor_rect, self.dpi, self.light_taskbar);
        self.render_now();
    }

    fn handle_left_click(&mut self) {
        self.toggle_device_panel();
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.cleanup_resources();
    }
}

unsafe extern "system" fn monitor_bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<AppState>;
    if raw_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    if msg == WM_DESTROY {
        crate::system::unregister_taskbar_overlay(hwnd);
        unregister_taskbar_bar(TaskbarBarSlot::MonitorBar, hwnd);
        let _ = KillTimer(hwnd, TIMER_SYNC_ID);
        let _ = KillTimer(hwnd, TIMER_HOVER_ANIM_ID);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let rc = Rc::from_raw(raw_ptr);
        if let Ok(mut owned) = rc.try_borrow_mut() {
            owned.cleanup_resources();
        }
        return LRESULT(0);
    }

    Rc::increment_strong_count(raw_ptr);
    let rc = Rc::from_raw(raw_ptr);

    let taskbar_created_msg = rc
        .try_borrow()
        .map(|s| s.taskbar_created_msg)
        .unwrap_or(0);
    if taskbar_created_msg != 0 && msg == taskbar_created_msg {
        crate::system::refresh_taskbar_overlay_hooks();
        if let Ok(mut state) = rc.try_borrow_mut() {
            state.sync_taskbar_and_render(true);
        }
        return LRESULT(0);
    }

    match msg {
        WM_SYSCOMMAND => {
            if (wparam.0 & 0xFFF0) as u32 == SC_MINIMIZE {
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                if wparam.0 == TIMER_SYNC_ID {
                    state.sync_taskbar_and_render(false);
                } else if wparam.0 == TIMER_HOVER_ANIM_ID {
                    let target = state.desired_hover_target();
                    let step: f32 = if target > state.hover_t { 0.18 } else { -0.14 };
                    state.hover_t = if (target - state.hover_t).abs() <= step.abs() {
                        target
                    } else {
                        (state.hover_t + step).clamp(0.0, 1.0)
                    };
                    state.ensure_hover_timer();
                    state.render_now();
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let cursor = rc
                .try_borrow()
                .map(|state| {
                    let cfg = state.cfg_snapshot();
                    let movable = state.dragging || !cfg.locked;
                    if movable {
                        state.drag_cursor
                    } else {
                        state.arrow_cursor
                    }
                })
                .unwrap_or_else(|_| LoadCursorW(None, IDC_ARROW).unwrap_or_default());
            let _ = SetCursor(cursor);
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        state.tracking_leave = true;
                    }
                }
                if !state.mouse_inside {
                    state.mouse_inside = true;
                    state.ensure_hover_timer();
                }

                if state.drag_pending || state.dragging {
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt).is_ok() {
                        let dx = pt.x - state.press_cursor_x;
                        if state.drag_pending && dx.abs() >= DRAG_THRESHOLD_PX {
                            state.drag_pending = false;
                            state.dragging = true;
                            let _ = SetCursor(state.drag_cursor);
                        }
                        if state.dragging {
                            let target_offset = state.press_offset_x + dx;
                            state.sync_taskbar_and_render_with_mode(
                                true,
                                Some(target_offset),
                                BarCollisionMode::Drag,
                            );
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.tracking_leave = false;
                state.mouse_inside = false;
                state.ensure_hover_timer();
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let cfg = state.cfg_snapshot();
                let can_drag = !cfg.locked;
                let press_offset_x = if state.bar_w > 0 {
                    query_taskbar_state()
                        .map(|tb| {
                            let width_dip = MonitorLayout::desired_width_dip(&cfg);
                            state.bar_x - default_monitor_bar_x(&tb, width_dip)
                        })
                        .unwrap_or(cfg.offset_x)
                } else {
                    cfg.offset_x
                };
                state.lbutton_down = true;
                state.drag_pending = can_drag;
                state.dragging = false;
                state.press_cursor_x = pt.x;
                state.press_offset_x = press_offset_x;
                let _ = SetCapture(hwnd);
                if can_drag {
                    let _ = SetCursor(state.drag_cursor);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let action_ctx = if let Ok(mut state) = rc.try_borrow_mut() {
                let was_pressed = state.lbutton_down;
                let was_dragging = state.dragging;
                // Clear flags before ReleaseCapture so synchronous WM_CAPTURECHANGED cannot clobber was_pressed.
                state.lbutton_down = false;
                state.drag_pending = false;
                state.dragging = false;
                Some((was_pressed, was_dragging))
            } else {
                None
            };
            let _ = ReleaseCapture();

            if let Some((was_pressed, was_dragging)) = action_ctx {
                if IsWindow(hwnd).as_bool() {
                    if let Ok(mut state) = rc.try_borrow_mut() {
                        let cfg = state.cfg_snapshot();
                        if was_dragging {
                            state.save_current_cfg(&cfg);
                            notify_peer_taskbar_bar_resync(TaskbarBarSlot::MonitorBar);
                            state.ensure_hover_timer();
                            state.render_now();
                        } else if was_pressed && cfg.locked {
                            let mut pt = POINT::default();
                            let inside = GetCursorPos(&mut pt).is_ok()
                                && pt.x >= state.bar_x
                                && pt.x <= state.bar_x + state.bar_w
                                && pt.y >= state.bar_y
                                && pt.y <= state.bar_y + state.bar_h;
                            if inside {
                                state.handle_left_click();
                            }
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_CONTEXTMENU => LRESULT(0),
        WM_RBUTTONUP => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                state.toggle_popup(pt.x);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.lbutton_down = false;
                state.drag_pending = false;
                state.dragging = false;
                state.ensure_hover_timer();
            }
            LRESULT(0)
        }
        WM_DEVICECHANGE | WM_POWERBROADCAST => {
            if let Ok(state) = rc.try_borrow() {
                state.devices.notify_hotplug();
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED | WM_SETTINGCHANGE => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.sync_taskbar_and_render(true);
                state.device_panel.refresh_backdrop_if_visible();
                if msg == WM_DPICHANGED {
                    if let Ok((new_drag, new_owned)) = state.renderer.create_grabbing_cursor(state.dpi)
                    {
                        if state.drag_cursor_owned && !state.drag_cursor.is_invalid() {
                            let _ = DestroyIcon(HICON(state.drag_cursor.0));
                        }
                        state.drag_cursor = new_drag;
                        state.drag_cursor_owned = new_owned;
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_METRICS_UPDATED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.render_now();
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_WIRELESS_UPDATED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let snap = state.wireless.snapshot();
                state.popup.update_wireless(snap);
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_BRIGHTNESS_UPDATED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let snap = state.brightness.snapshot();
                state.popup.update_brightness(snap);
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_POPUP_CLOSED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.popup_closed_at = Some(Instant::now());
                let mut pt = POINT::default();
                state.mouse_inside = GetCursorPos(&mut pt).is_ok()
                    && pt.x >= state.bar_x
                    && pt.x <= state.bar_x + state.bar_w
                    && pt.y >= state.bar_y
                    && pt.y <= state.bar_y + state.bar_h;
                state.ensure_hover_timer();
                state.render_now();
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_CONFIG_CHANGED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.sync_taskbar_and_render(true);
            }
            notify_peer_taskbar_bar_resync(TaskbarBarSlot::MonitorBar);
            LRESULT(0)
        }
        WM_APP_MONITOR_RESYNC_POS => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.sync_taskbar_and_render(false);
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_TOGGLE_LOCK => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let updated = if let Ok(mut guard) = state.cfg.lock() {
                    guard.locked = !guard.locked;
                    Some(guard.clone())
                } else {
                    None
                };
                if let Some(cfg) = updated {
                    state.save_current_cfg(&cfg);
                }
                state.render_now();
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_RESET_POS => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                let updated = if let Ok(mut guard) = state.cfg.lock() {
                    guard.offset_x = 0;
                    Some(guard.clone())
                } else {
                    None
                };
                if let Some(cfg) = updated {
                    state.save_current_cfg(&cfg);
                }
                state.sync_taskbar_and_render(true);
            }
            notify_peer_taskbar_bar_resync(TaskbarBarSlot::MonitorBar);
            LRESULT(0)
        }
        WM_APP_MONITOR_DEVICES_UPDATED => {
            if let Ok(state) = rc.try_borrow() {
                state.device_panel.on_devices_updated();
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_DEVICE_PANEL_CLOSED => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.device_panel_closed_at = Some(Instant::now());
                let mut pt = POINT::default();
                state.mouse_inside = GetCursorPos(&mut pt).is_ok()
                    && pt.x >= state.bar_x
                    && pt.x <= state.bar_x + state.bar_w
                    && pt.y >= state.bar_y
                    && pt.y <= state.bar_y + state.bar_h;
                state.ensure_hover_timer();
                state.render_now();
            }
            LRESULT(0)
        }
        WM_APP_MONITOR_CLOSE_SELF => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.popup.hide_immediately();
                state.device_panel.hide_immediately();
                let _ = PostMessageW(state.host_hwnd, state.close_msg, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
