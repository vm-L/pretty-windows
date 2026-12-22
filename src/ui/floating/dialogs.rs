//! Reusable style-harmonized floating dialogs: ConfirmDialog, InfoCard, and HotkeyRecorderPopup.

use super::layout::{
    center_in_rect, is_modifier_vk, ConfirmDialogLayout, HotkeyRecorderLayout, HotkeySpec,
    InfoCardLayout, InfoSection, FLOATING_CARD_RADIUS_DIP, HOTKEY_MOD_ALT, HOTKEY_MOD_CONTROL,
    HOTKEY_MOD_SHIFT, HOTKEY_MOD_WIN,
};
use super::surface::{
    draw_floating_button, draw_floating_close_button, monitor_work_and_dpi_at_cursor,
    FloatingSurface,
};
use crate::ui::glass::{
    create_text_format, d2d_color_rgb, d2d_rect, danger_text_color, draw_text_in_rect,
    muted_text_color, primary_text_color, vsync_ack, vsync_subscribe, vsync_unsubscribe,
};
use crate::ui::{RectF, POPUP_ANIM_INTERVAL_MS, POPUP_FLOW_INTERVAL_MS};
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1Factory1, D2D1_ROUNDED_RECT};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_ESCAPE, VK_LWIN,
    VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, IsWindowVisible, KillTimer,
    LoadCursorW, RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWLP_USERDATA, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, SWP_SHOWWINDOW, SW_HIDE,
    WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_NCDESTROY, WM_SETCURSOR, WM_SYSCHAR,
    WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_APP_DIALOG_VSYNC_TICK: u32 = WM_APP + 100;

const TIMER_ANIM: usize = 1;
const CONFIRM_CLASS: PCWSTR = w!("PrettyWindowsFloatingConfirmWnd");
const INFO_CLASS: PCWSTR = w!("PrettyWindowsFloatingInfoCardWnd");
const HOTKEY_CLASS: PCWSTR = w!("PrettyWindowsFloatingHotkeyWnd");

static CONFIRM_CLASS_ONCE: std::sync::Once = std::sync::Once::new();
static INFO_CLASS_ONCE: std::sync::Once = std::sync::Once::new();
static HOTKEY_CLASS_ONCE: std::sync::Once = std::sync::Once::new();

#[inline]
fn lparam_xy(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

#[inline]
fn sync_timer(
    hwnd: HWND,
    surface: &FloatingSurface,
    current_ms: &mut u32,
    vsync_active: &mut bool,
) {
    if surface.needs_fast_tick() {
        if *vsync_active {
            return;
        }
        if vsync_subscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK) {
            if *current_ms != 0 {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                *current_ms = 0;
            }
            *vsync_active = true;
            return;
        }
        // Fallback to 16ms timer if VSync hub initialization fails.
        if *current_ms != POPUP_ANIM_INTERVAL_MS {
            unsafe {
                if *current_ms != 0 {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                let _ = SetTimer(hwnd, TIMER_ANIM, POPUP_ANIM_INTERVAL_MS, None);
            }
            *current_ms = POPUP_ANIM_INTERVAL_MS;
        }
        return;
    }

    if *vsync_active {
        vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
        *vsync_active = false;
    }

    let desired = if surface.needs_silk_tick() {
        POPUP_FLOW_INTERVAL_MS
    } else {
        0
    };
    if desired != *current_ms {
        unsafe {
            if *current_ms != 0 {
                let _ = KillTimer(hwnd, TIMER_ANIM);
            }
            if desired != 0 {
                let _ = SetTimer(hwnd, TIMER_ANIM, desired, None);
            }
        }
        *current_ms = desired;
    }
}

fn create_wrapped_body_format(
    dwrite: &IDWriteFactory,
    size: f32,
) -> windows::core::Result<IDWriteTextFormat> {
    let fmt = create_text_format(dwrite, size, false, false, false)?;
    unsafe {
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
    }
    Ok(fmt)
}

fn create_centered_format(
    dwrite: &IDWriteFactory,
    size: f32,
    semibold: bool,
) -> windows::core::Result<IDWriteTextFormat> {
    let fmt = create_text_format(dwrite, size, semibold, false, true)?;
    unsafe {
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
    }
    Ok(fmt)
}

// ---------------------------------------------------------------------------
// ConfirmDialog
// ---------------------------------------------------------------------------

struct ConfirmState {
    hwnd: HWND,
    surface: FloatingSurface,
    title: String,
    body: String,
    confirm_label: String,
    cancel_label: String,
    layout: ConfirmDialogLayout,
    win_x: i32,
    win_y: i32,
    dpi: u32,
    timer_ms: u32,
    vsync_active: bool,
    visible: bool,
    hover_confirm: bool,
    hover_cancel: bool,
    hover_close: bool,
    press_confirm: bool,
    press_cancel: bool,
    press_close: bool,
    tracking_leave: bool,
    on_result: Option<Box<dyn FnOnce(bool)>>,
}

/// Reusable centered style-harmonized confirmation floating card.
/// Requires explicit user action (confirm button, top-right close icon, or Esc); click-outside does not dismiss.
pub struct ConfirmDialog {
    state: Rc<RefCell<ConfirmState>>,
}

impl ConfirmDialog {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            CONFIRM_CLASS_ONCE.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(confirm_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: CONFIRM_CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });

            let surface = FloatingSurface::new(d2d_factory, dwrite_factory)?;
            let state = Rc::new(RefCell::new(ConfirmState {
                hwnd: HWND::default(),
                surface,
                title: String::new(),
                body: String::new(),
                confirm_label: "确认".into(),
                cancel_label: "取消".into(),
                layout: ConfirmDialogLayout::compute(96, 2),
                win_x: 0,
                win_y: 0,
                dpi: 96,
                timer_ms: 0,
                vsync_active: false,
                visible: false,
                hover_confirm: false,
                hover_cancel: false,
                hover_close: false,
                press_confirm: false,
                press_cancel: false,
                press_close: false,
                tracking_leave: false,
                on_result: None,
            }));

            let raw = Rc::into_raw(Rc::clone(&state));
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                CONFIRM_CLASS,
                w!("PrettyWindows Confirm"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    drop(Rc::from_raw(raw));
                    return Err(e);
                }
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
            state.borrow_mut().hwnd = hwnd;
            Ok(Self { state })
        }
    }

    pub fn show(
        &self,
        title: impl Into<String>,
        body: impl Into<String>,
        confirm_label: impl Into<String>,
        on_result: impl FnOnce(bool) + 'static,
    ) {
        // Hide any currently visible frame outside RefCell borrow to prevent self-blur ghosting.
        if let Ok(mut st) = self.state.try_borrow_mut() {
            let h = st.hwnd;
            st.visible = false;
            st.on_result = None;
            drop(st);
            unsafe {
                if !h.0.is_null() && IsWindowVisible(h).as_bool() {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
        }
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.title = title.into();
        st.body = body.into();
        st.confirm_label = confirm_label.into();
        st.cancel_label = "取消".into();
        st.on_result = Some(Box::new(on_result));
        st.hover_confirm = false;
        st.hover_cancel = false;
        st.hover_close = false;
        st.press_confirm = false;
        st.press_cancel = false;
        st.press_close = false;
        st.tracking_leave = false;

        let (work, dpi) = monitor_work_and_dpi_at_cursor();
        let est_lines = st
            .body
            .split('\n')
            .map(|line| line.chars().count().max(1).div_ceil(22))
            .sum::<usize>()
            .clamp(1, 6);
        st.dpi = dpi;
        st.layout = ConfirmDialogLayout::compute(dpi, est_lines);
        let (wx, wy) = center_in_rect(work, st.layout.win_w, st.layout.win_h, 0.44);
        st.win_x = wx;
        st.win_y = wy;

        let hwnd = st.hwnd;
        let (w, h) = (st.layout.win_w, st.layout.win_h);
        st.surface.capture_backdrop(wx, wy, w, h, hwnd);
        st.surface.reset_open_anim();
        st.visible = true;
        render_confirm(&mut st);
        let mut t = st.timer_ms;
        let mut v = st.vsync_active;
        sync_timer(hwnd, &st.surface, &mut t, &mut v);
        st.timer_ms = t;
        st.vsync_active = v;
        drop(st);

        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn close(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if st.visible && !st.surface.is_closing() {
                st.on_result = None;
                st.surface.begin_close();
                let hwnd = st.hwnd;
                let mut t = st.timer_ms;
                let mut v = st.vsync_active;
                sync_timer(hwnd, &st.surface, &mut t, &mut v);
                st.timer_ms = t;
                st.vsync_active = v;
            }
        }
    }
}

impl Drop for ConfirmDialog {
    fn drop(&mut self) {
        if let Ok(st) = self.state.try_borrow() {
            let hwnd = st.hwnd;
            drop(st);
            unsafe {
                if !hwnd.0.is_null() {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

fn render_confirm(st: &mut ConfirmState) {
    let layout = st.layout.clone();
    let title = st.title.clone();
    let body = st.body.clone();
    let confirm_label = st.confirm_label.clone();
    let cancel_label = st.cancel_label.clone();
    let hover_confirm = st.hover_confirm;
    let hover_cancel = st.hover_cancel;
    let hover_close = st.hover_close;
    let press_confirm = st.press_confirm;
    let press_cancel = st.press_cancel;
    let press_close = st.press_close;

    st.surface.render_card(
        st.hwnd,
        st.win_x,
        st.win_y,
        layout.win_w,
        layout.win_h,
        st.dpi,
        layout.card_rect,
        FLOATING_CARD_RADIUS_DIP,
        |rt, ctx| unsafe {
            let s = ctx.scale;
            let dy = ctx.content_dy;
            let shift = |r: RectF| RectF::new(r.left, r.top + dy, r.right, r.bottom + dy);

            if let Ok(title_fmt) = create_text_format(ctx.dwrite_factory, 15.0 * s, true, false, true)
            {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &title,
                    shift(layout.title_rect),
                    &title_fmt,
                    primary_text_color(ctx.light_glass),
                );
            }

            draw_floating_close_button(
                rt,
                ctx.d2d_factory,
                shift(layout.close_rect),
                hover_close,
                press_close,
                ctx.light_glass,
                s,
            );

            if let Ok(body_fmt) = create_wrapped_body_format(ctx.dwrite_factory, 13.0 * s) {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &body,
                    shift(layout.body_rect),
                    &body_fmt,
                    muted_text_color(ctx.light_glass),
                );
            }
            if let Ok(btn_fmt) = create_centered_format(ctx.dwrite_factory, 13.0 * s, false) {
                draw_floating_button(
                    rt,
                    ctx.dwrite_factory,
                    shift(layout.cancel_rect),
                    &cancel_label,
                    &btn_fmt,
                    hover_cancel,
                    press_cancel,
                    false,
                    ctx.accent,
                    ctx.light_glass,
                    s,
                );
                draw_floating_button(
                    rt,
                    ctx.dwrite_factory,
                    shift(layout.confirm_rect),
                    &confirm_label,
                    &btn_fmt,
                    hover_confirm,
                    press_confirm,
                    true,
                    ctx.accent,
                    ctx.light_glass,
                    s,
                );
            }
        },
    );
}

fn finish_confirm(state: &Rc<RefCell<ConfirmState>>, accepted: bool) {
    let (cb, hide_immediately_hwnd) = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        if !st.visible || st.surface.is_closing() {
            return;
        }
        let hwnd = st.hwnd;
        let cb = st.on_result.take();
        if accepted {
            // Hide immediately without timer so modal actions (e.g. UAC) never race with close animation.
            st.visible = false;
            if st.vsync_active {
                vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
                st.vsync_active = false;
            }
            if st.timer_ms != 0 {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                st.timer_ms = 0;
            }
            st.surface.release_offscreen_caches();
            (cb, Some(hwnd))
        } else {
            st.surface.begin_close();
            let mut t = st.timer_ms;
            let mut v = st.vsync_active;
            sync_timer(hwnd, &st.surface, &mut t, &mut v);
            st.timer_ms = t;
            st.vsync_active = v;
            (cb, None)
        }
    };
    if let Some(hwnd) = hide_immediately_hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    if let Some(f) = cb {
        f(accepted);
    }
}

unsafe extern "system" fn confirm_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<ConfirmState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Rc::from_raw(ptr));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = Rc::from_raw(ptr);
    let state_clone = Rc::clone(&state);
    std::mem::forget(state);

    match msg {
        WM_NCHITTEST => {
            if let Ok(st) = state_clone.try_borrow() {
                if st.surface.is_closing() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETCURSOR => {
            if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_APP_DIALOG_VSYNC_TICK | WM_TIMER if msg == WM_APP_DIALOG_VSYNC_TICK || wparam.0 == TIMER_ANIM => {
            if msg == WM_APP_DIALOG_VSYNC_TICK {
                vsync_ack(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            }
            let mut should_hide = false;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.surface.step_anim() {
                    st.visible = false;
                    if st.vsync_active {
                        vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
                        st.vsync_active = false;
                    }
                    if st.timer_ms != 0 {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                        st.timer_ms = 0;
                    }
                    st.surface.release_offscreen_caches();
                    should_hide = true;
                } else if st.visible {
                    render_confirm(&mut st);
                    let mut t = st.timer_ms;
                    let mut v = st.vsync_active;
                    sync_timer(hwnd, &st.surface, &mut t, &mut v);
                    st.timer_ms = t;
                    st.vsync_active = v;
                }
            }
            if should_hide {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            st.tracking_leave = true;
                        }
                    }
                    let hc = st.layout.confirm_rect.contains(x, y);
                    let hcan = st.layout.cancel_rect.contains(x, y);
                    let hx = st.layout.close_rect.contains(x, y);
                    if hc != st.hover_confirm
                        || hcan != st.hover_cancel
                        || hx != st.hover_close
                    {
                        st.hover_confirm = hc;
                        st.hover_cancel = hcan;
                        st.hover_close = hx;
                        render_confirm(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.tracking_leave = false;
                let changed = st.hover_confirm
                    || st.hover_cancel
                    || st.hover_close
                    || st.press_confirm
                    || st.press_cancel
                    || st.press_close;
                st.hover_confirm = false;
                st.hover_cancel = false;
                st.hover_close = false;
                st.press_confirm = false;
                st.press_cancel = false;
                st.press_close = false;
                if changed && st.visible && !st.surface.is_closing() {
                    render_confirm(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    st.press_confirm = st.layout.confirm_rect.contains(x, y);
                    st.press_cancel = st.layout.cancel_rect.contains(x, y);
                    st.press_close = st.layout.close_rect.contains(x, y);
                    render_confirm(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let decision = {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if !st.visible || st.surface.is_closing() {
                        st.press_confirm = false;
                        st.press_cancel = false;
                        st.press_close = false;
                        None
                    } else {
                        let hit_confirm = st.press_confirm && st.layout.confirm_rect.contains(x, y);
                        let hit_cancel = st.press_cancel && st.layout.cancel_rect.contains(x, y);
                        let hit_close = st.press_close && st.layout.close_rect.contains(x, y);
                        st.press_confirm = false;
                        st.press_cancel = false;
                        st.press_close = false;
                        if hit_confirm {
                            Some(true)
                        } else if hit_cancel || hit_close {
                            Some(false)
                        } else {
                            render_confirm(&mut st);
                            None
                        }
                    }
                } else {
                    None
                }
            };
            if let Some(acc) = decision {
                finish_confirm(&state_clone, acc);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                finish_confirm(&state_clone, false);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 {
                finish_confirm(&state_clone, true);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            // Keep singleton reusable HWND alive on Alt+F4; treat as explicit cancel.
            finish_confirm(&state_clone, false);
            LRESULT(0)
        }
        // Confirmation dialogs MUST NOT dismiss on click-outside (`WA_INACTIVE`);
        // user must explicitly click Confirm, top-right Close, or press Esc.
        WM_ACTIVATE => LRESULT(0),
        WM_DESTROY => {
            vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            let _ = KillTimer(hwnd, TIMER_ANIM);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.hwnd = HWND::default();
                st.visible = false;
                st.vsync_active = false;
                st.timer_ms = 0;
                st.on_result = None;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// InfoCard
// ---------------------------------------------------------------------------

struct InfoCardState {
    hwnd: HWND,
    surface: FloatingSurface,
    title: String,
    sections: Vec<InfoSection>,
    layout: InfoCardLayout,
    win_x: i32,
    win_y: i32,
    dpi: u32,
    timer_ms: u32,
    vsync_active: bool,
    visible: bool,
    shown_at: Option<Instant>,
    hover_close: bool,
    press_close: bool,
    tracking_leave: bool,
}

/// Reusable centered style-harmonized structured reference card (dismisses on Esc or click-outside).
pub struct InfoCard {
    state: Rc<RefCell<InfoCardState>>,
}

impl InfoCard {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            INFO_CLASS_ONCE.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(info_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: INFO_CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });

            let surface = FloatingSurface::new(d2d_factory, dwrite_factory)?;
            let state = Rc::new(RefCell::new(InfoCardState {
                hwnd: HWND::default(),
                surface,
                title: String::new(),
                sections: Vec::new(),
                layout: InfoCardLayout::compute(96, &[], false),
                win_x: 0,
                win_y: 0,
                dpi: 96,
                timer_ms: 0,
                vsync_active: false,
                visible: false,
                shown_at: None,
                hover_close: false,
                press_close: false,
                tracking_leave: false,
            }));

            let raw = Rc::into_raw(Rc::clone(&state));
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                INFO_CLASS,
                w!("PrettyWindows InfoCard"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    drop(Rc::from_raw(raw));
                    return Err(e);
                }
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
            state.borrow_mut().hwnd = hwnd;
            Ok(Self { state })
        }
    }

    pub fn show(&self, title: impl Into<String>, sections: Vec<InfoSection>) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            let h = st.hwnd;
            st.visible = false;
            drop(st);
            unsafe {
                if !h.0.is_null() && IsWindowVisible(h).as_bool() {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
        }
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.title = title.into();
        st.sections = sections;
        st.hover_close = false;
        st.press_close = false;
        st.tracking_leave = false;
        let (work, dpi) = monitor_work_and_dpi_at_cursor();
        st.dpi = dpi;
        let has_title = !st.title.is_empty();
        st.layout = InfoCardLayout::compute(dpi, &st.sections, has_title);
        let (wx, wy) = center_in_rect(work, st.layout.win_w, st.layout.win_h, 0.42);
        st.win_x = wx;
        st.win_y = wy;

        let hwnd = st.hwnd;
        let (w, h) = (st.layout.win_w, st.layout.win_h);
        st.surface.capture_backdrop(wx, wy, w, h, hwnd);
        st.surface.reset_open_anim();
        st.visible = true;
        st.shown_at = Some(Instant::now());
        render_info_card(&mut st);
        let mut t = st.timer_ms;
        let mut v = st.vsync_active;
        sync_timer(hwnd, &st.surface, &mut t, &mut v);
        st.timer_ms = t;
        st.vsync_active = v;
        drop(st);

        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn close(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if st.visible && !st.surface.is_closing() {
                st.surface.begin_close();
                let hwnd = st.hwnd;
                let mut t = st.timer_ms;
                let mut v = st.vsync_active;
                sync_timer(hwnd, &st.surface, &mut t, &mut v);
                st.timer_ms = t;
                st.vsync_active = v;
            }
        }
    }
}

impl Drop for InfoCard {
    fn drop(&mut self) {
        if let Ok(st) = self.state.try_borrow() {
            let hwnd = st.hwnd;
            drop(st);
            unsafe {
                if !hwnd.0.is_null() {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

fn render_info_card(st: &mut InfoCardState) {
    let layout = st.layout.clone();
    let title = st.title.clone();
    let sections = st.sections.clone();
    let hover_close = st.hover_close;
    let press_close = st.press_close;

    st.surface.render_card(
        st.hwnd,
        st.win_x,
        st.win_y,
        layout.win_w,
        layout.win_h,
        st.dpi,
        layout.card_rect,
        FLOATING_CARD_RADIUS_DIP,
        |rt, ctx| unsafe {
            let s = ctx.scale;
            let dy = ctx.content_dy;
            let shift = |r: RectF| RectF::new(r.left, r.top + dy, r.right, r.bottom + dy);

            if !title.is_empty() {
                if let Ok(title_fmt) =
                    create_text_format(ctx.dwrite_factory, 15.0 * s, true, false, true)
                {
                    draw_text_in_rect(
                        ctx.dwrite_factory,
                        rt,
                        &title,
                        shift(layout.title_rect),
                        &title_fmt,
                        primary_text_color(ctx.light_glass),
                    );
                }
            }

            draw_floating_close_button(
                rt,
                ctx.d2d_factory,
                shift(layout.close_rect),
                hover_close,
                press_close,
                ctx.light_glass,
                s,
            );

            let sec_fmt = create_text_format(ctx.dwrite_factory, 12.5 * s, true, false, true).ok();
            let key_fmt = create_text_format(ctx.dwrite_factory, 12.0 * s, true, false, true).ok();
            let desc_fmt =
                create_text_format(ctx.dwrite_factory, 12.5 * s, false, false, true).ok();

            let accent_col = d2d_color_rgb(ctx.accent, 0.96);
            let pill_bg = if ctx.light_glass {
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
            let pill_brush = rt.CreateSolidColorBrush(&pill_bg, None).ok();

            if let Some(ref fmt) = sec_fmt {
                for (si, sec_rect) in layout.section_title_rects.iter().enumerate() {
                    if let Some(sec) = sections.get(si) {
                        draw_text_in_rect(
                            ctx.dwrite_factory,
                            rt,
                            &sec.title,
                            shift(*sec_rect),
                            fmt,
                            accent_col,
                        );
                    }
                }
            }

            for &(si, ri, key_rect, desc_rect) in &layout.row_rects {
                let Some(row) = sections.get(si).and_then(|sec| sec.rows.get(ri)) else {
                    continue;
                };
                let kr = shift(key_rect);
                let dr = shift(desc_rect);
                if let Some(ref pb) = pill_brush {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: d2d_rect(RectF::new(kr.left, kr.top + 1.5 * s, kr.right, kr.bottom - 1.5 * s)),
                        radiusX: 5.5 * s,
                        radiusY: 5.5 * s,
                    };
                    rt.FillRoundedRectangle(&rr, pb);
                }
                if let Some(ref kf) = key_fmt {
                    let text_rect = RectF::new(kr.left + 8.0 * s, kr.top, kr.right - 6.0 * s, kr.bottom);
                    draw_text_in_rect(
                        ctx.dwrite_factory,
                        rt,
                        &row.key,
                        text_rect,
                        kf,
                        primary_text_color(ctx.light_glass),
                    );
                }
                if let Some(ref df) = desc_fmt {
                    draw_text_in_rect(
                        ctx.dwrite_factory,
                        rt,
                        &row.desc,
                        dr,
                        df,
                        muted_text_color(ctx.light_glass),
                    );
                }
            }
        },
    );
}

unsafe extern "system" fn info_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<InfoCardState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Rc::from_raw(ptr));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = Rc::from_raw(ptr);
    let state_clone = Rc::clone(&state);
    std::mem::forget(state);

    match msg {
        WM_NCHITTEST => {
            if let Ok(st) = state_clone.try_borrow() {
                if st.surface.is_closing() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_DIALOG_VSYNC_TICK | WM_TIMER if msg == WM_APP_DIALOG_VSYNC_TICK || wparam.0 == TIMER_ANIM => {
            if msg == WM_APP_DIALOG_VSYNC_TICK {
                vsync_ack(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            }
            let mut should_hide = false;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.surface.step_anim() {
                    st.visible = false;
                    if st.vsync_active {
                        vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
                        st.vsync_active = false;
                    }
                    if st.timer_ms != 0 {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                        st.timer_ms = 0;
                    }
                    st.surface.release_offscreen_caches();
                    should_hide = true;
                } else if st.visible {
                    render_info_card(&mut st);
                    let mut t = st.timer_ms;
                    let mut v = st.vsync_active;
                    sync_timer(hwnd, &st.surface, &mut t, &mut v);
                    st.timer_ms = t;
                    st.vsync_active = v;
                }
            }
            if should_hide {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            st.tracking_leave = true;
                        }
                    }
                    let hx = st.layout.close_rect.contains(x, y);
                    if hx != st.hover_close {
                        st.hover_close = hx;
                        render_info_card(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.tracking_leave = false;
                let changed = st.hover_close || st.press_close;
                st.hover_close = false;
                st.press_close = false;
                if changed && st.visible && !st.surface.is_closing() {
                    render_info_card(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    st.press_close = st.layout.close_rect.contains(x, y);
                    render_info_card(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                let hit_close = st.press_close && st.layout.close_rect.contains(x, y);
                st.press_close = false;
                if st.visible && !st.surface.is_closing() {
                    if hit_close {
                        st.surface.begin_close();
                        let mut t = st.timer_ms;
                        let mut v = st.vsync_active;
                        sync_timer(hwnd, &st.surface, &mut t, &mut v);
                        st.timer_ms = t;
                        st.vsync_active = v;
                    } else {
                        render_info_card(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if st.visible && !st.surface.is_closing() {
                        st.surface.begin_close();
                        let mut t = st.timer_ms;
                        let mut v = st.vsync_active;
                        sync_timer(hwnd, &st.surface, &mut t, &mut v);
                        st.timer_ms = t;
                        st.vsync_active = v;
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    let grace = st
                        .shown_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(150));
                    if !grace && st.visible && !st.surface.is_closing() {
                        st.surface.begin_close();
                        let mut t = st.timer_ms;
                        let mut v = st.vsync_active;
                        sync_timer(hwnd, &st.surface, &mut t, &mut v);
                        st.timer_ms = t;
                        st.vsync_active = v;
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    st.surface.begin_close();
                    let mut t = st.timer_ms;
                    let mut v = st.vsync_active;
                    sync_timer(hwnd, &st.surface, &mut t, &mut v);
                    st.timer_ms = t;
                    st.vsync_active = v;
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            let _ = KillTimer(hwnd, TIMER_ANIM);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.hwnd = HWND::default();
                st.visible = false;
                st.vsync_active = false;
                st.timer_ms = 0;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// HotkeyRecorderPopup
// ---------------------------------------------------------------------------

type HotkeyValidator = Box<dyn Fn(HotkeySpec) -> Result<(), String>>;
type HotkeyFinishCb = Box<dyn FnOnce(Option<HotkeySpec>)>;

struct HotkeyRecorderState {
    hwnd: HWND,
    surface: FloatingSurface,
    title: String,
    current: HotkeySpec,
    default: HotkeySpec,
    display_text: String,
    status_text: String,
    status_is_error: bool,
    layout: HotkeyRecorderLayout,
    win_x: i32,
    win_y: i32,
    dpi: u32,
    timer_ms: u32,
    vsync_active: bool,
    visible: bool,
    shown_at: Option<Instant>,
    hover_reset: bool,
    hover_close: bool,
    press_reset: bool,
    press_close: bool,
    tracking_leave: bool,
    validator: Option<HotkeyValidator>,
    on_finish: Option<HotkeyFinishCb>,
}

/// Reusable centered style-harmonized hotkey capture bar.
pub struct HotkeyRecorderPopup {
    state: Rc<RefCell<HotkeyRecorderState>>,
}

impl HotkeyRecorderPopup {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            HOTKEY_CLASS_ONCE.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(hotkey_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: HOTKEY_CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });

            let surface = FloatingSurface::new(d2d_factory, dwrite_factory)?;
            let def = HotkeySpec::default_file_search();
            let state = Rc::new(RefCell::new(HotkeyRecorderState {
                hwnd: HWND::default(),
                surface,
                title: "呼出快捷键".into(),
                current: def,
                default: def,
                display_text: def.format(),
                status_text: "请按下新的组合键".into(),
                status_is_error: false,
                layout: HotkeyRecorderLayout::compute(96),
                win_x: 0,
                win_y: 0,
                dpi: 96,
                timer_ms: 0,
                vsync_active: false,
                visible: false,
                shown_at: None,
                hover_reset: false,
                hover_close: false,
                press_reset: false,
                press_close: false,
                tracking_leave: false,
                validator: None,
                on_finish: None,
            }));

            let raw = Rc::into_raw(Rc::clone(&state));
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                HOTKEY_CLASS,
                w!("PrettyWindows Hotkey Recorder"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    drop(Rc::from_raw(raw));
                    return Err(e);
                }
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
            state.borrow_mut().hwnd = hwnd;
            Ok(Self { state })
        }
    }

    /// Shows the hotkey capture popup; `on_finish` receives `Some(spec)` on commit or `None` on cancel/dismiss.
    pub fn show(
        &self,
        title: impl Into<String>,
        current: HotkeySpec,
        default: HotkeySpec,
        validator: impl Fn(HotkeySpec) -> Result<(), String> + 'static,
        on_finish: impl FnOnce(Option<HotkeySpec>) + 'static,
    ) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            let h = st.hwnd;
            // Clear visible & old callbacks BEFORE ShowWindow(SW_HIDE) so synchronous WA_INACTIVE
            // cannot fire a stale on_finish(None) and re-register the hotkey during the new session.
            st.visible = false;
            st.validator = None;
            st.on_finish = None;
            drop(st);
            unsafe {
                if !h.0.is_null() && IsWindowVisible(h).as_bool() {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
        }
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        st.title = title.into();
        st.current = current;
        st.default = default;
        st.display_text = current.format();
        st.status_text = "请直接按下新组合键".into();
        st.status_is_error = false;
        st.validator = Some(Box::new(validator));
        st.on_finish = Some(Box::new(on_finish));
        st.hover_reset = false;
        st.hover_close = false;
        st.press_reset = false;
        st.press_close = false;
        st.tracking_leave = false;

        let (work, dpi) = monitor_work_and_dpi_at_cursor();
        st.dpi = dpi;
        st.layout = HotkeyRecorderLayout::compute(dpi);
        let (wx, wy) = center_in_rect(work, st.layout.win_w, st.layout.win_h, 0.42);
        st.win_x = wx;
        st.win_y = wy;

        let hwnd = st.hwnd;
        let (w, h) = (st.layout.win_w, st.layout.win_h);
        st.surface.capture_backdrop(wx, wy, w, h, hwnd);
        st.surface.reset_open_anim();
        st.visible = true;
        st.shown_at = Some(Instant::now());
        render_hotkey_recorder(&mut st);
        let mut t = st.timer_ms;
        let mut v = st.vsync_active;
        sync_timer(hwnd, &st.surface, &mut t, &mut v);
        st.timer_ms = t;
        st.vsync_active = v;
        drop(st);

        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_SHOWWINDOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn close(&self) {
        let cancel_cb = if let Ok(mut st) = self.state.try_borrow_mut() {
            if st.visible && !st.surface.is_closing() {
                st.validator = None;
                st.surface.begin_close();
                let hwnd = st.hwnd;
                let mut t = st.timer_ms;
                let mut v = st.vsync_active;
                sync_timer(hwnd, &st.surface, &mut t, &mut v);
                st.timer_ms = t;
                st.vsync_active = v;
                st.on_finish.take()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(cb) = cancel_cb {
            cb(None);
        }
    }
}

impl Drop for HotkeyRecorderPopup {
    fn drop(&mut self) {
        if let Ok(st) = self.state.try_borrow() {
            let hwnd = st.hwnd;
            drop(st);
            unsafe {
                if !hwnd.0.is_null() {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }
}

fn current_modifier_bits() -> u32 {
    unsafe {
        let mut mods = 0u32;
        if (GetAsyncKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 {
            mods |= HOTKEY_MOD_CONTROL;
        }
        if (GetAsyncKeyState(i32::from(VK_MENU.0)) as u16 & 0x8000) != 0 {
            mods |= HOTKEY_MOD_ALT;
        }
        if (GetAsyncKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 {
            mods |= HOTKEY_MOD_SHIFT;
        }
        if ((GetAsyncKeyState(i32::from(VK_LWIN.0)) as u16 & 0x8000) != 0)
            || ((GetAsyncKeyState(i32::from(VK_RWIN.0)) as u16 & 0x8000) != 0)
        {
            mods |= HOTKEY_MOD_WIN;
        }
        mods
    }
}

fn render_hotkey_recorder(st: &mut HotkeyRecorderState) {
    let layout = st.layout.clone();
    let title = st.title.clone();
    let display_text = st.display_text.clone();
    let status_text = st.status_text.clone();
    let status_is_error = st.status_is_error;
    let hover_reset = st.hover_reset;
    let hover_close = st.hover_close;
    let press_reset = st.press_reset;
    let press_close = st.press_close;

    st.surface.render_card(
        st.hwnd,
        st.win_x,
        st.win_y,
        layout.win_w,
        layout.win_h,
        st.dpi,
        layout.card_rect,
        FLOATING_CARD_RADIUS_DIP,
        |rt, ctx| unsafe {
            let s = ctx.scale;
            let dy = ctx.content_dy;
            let shift = |r: RectF| RectF::new(r.left, r.top + dy, r.right, r.bottom + dy);

            if let Ok(tf) = create_text_format(ctx.dwrite_factory, 14.5 * s, true, false, true) {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &title,
                    shift(layout.title_rect),
                    &tf,
                    primary_text_color(ctx.light_glass),
                );
            }

            draw_floating_close_button(
                rt,
                ctx.d2d_factory,
                shift(layout.close_rect),
                hover_close,
                press_close,
                ctx.light_glass,
                s,
            );

            let pill_r = shift(layout.pill_rect);
            let pill_rr = D2D1_ROUNDED_RECT {
                rect: d2d_rect(pill_r),
                radiusX: 9.0 * s,
                radiusY: 9.0 * s,
            };
            let pill_fill = if ctx.light_glass {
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
            let pill_border = if status_is_error {
                danger_text_color(ctx.light_glass)
            } else {
                d2d_color_rgb(ctx.accent, 0.72)
            };
            if let Ok(b) = rt.CreateSolidColorBrush(&pill_fill, None) {
                rt.FillRoundedRectangle(&pill_rr, &b);
            }
            if let Ok(bb) = rt.CreateSolidColorBrush(&pill_border, None) {
                rt.DrawRoundedRectangle(&pill_rr, &bb, 1.3 * s, None);
            }
            if let Ok(pf) = create_centered_format(ctx.dwrite_factory, 16.0 * s, true) {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &display_text,
                    pill_r,
                    &pf,
                    primary_text_color(ctx.light_glass),
                );
            }

            if let Ok(sf) = create_centered_format(ctx.dwrite_factory, 11.5 * s, false) {
                let col = if status_is_error {
                    danger_text_color(ctx.light_glass)
                } else {
                    muted_text_color(ctx.light_glass)
                };
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &status_text,
                    shift(layout.status_rect),
                    &sf,
                    col,
                );
            }

            if let Ok(bf) = create_centered_format(ctx.dwrite_factory, 12.5 * s, false) {
                draw_floating_button(
                    rt,
                    ctx.dwrite_factory,
                    shift(layout.reset_rect),
                    "恢复默认",
                    &bf,
                    hover_reset,
                    press_reset,
                    false,
                    ctx.accent,
                    ctx.light_glass,
                    s,
                );
            }
        },
    );
}

fn dismiss_hotkey_recorder(state: &Rc<RefCell<HotkeyRecorderState>>) {
    let cancel_cb = if let Ok(mut st) = state.try_borrow_mut() {
        if st.visible && !st.surface.is_closing() {
            st.validator = None;
            st.surface.begin_close();
            let hwnd = st.hwnd;
            let mut t = st.timer_ms;
            let mut v = st.vsync_active;
            sync_timer(hwnd, &st.surface, &mut t, &mut v);
            st.timer_ms = t;
            st.vsync_active = v;
            st.on_finish.take()
        } else {
            None
        }
    } else {
        None
    };
    if let Some(cb) = cancel_cb {
        cb(None);
    }
}

fn try_commit_hotkey(state: &Rc<RefCell<HotkeyRecorderState>>, spec: HotkeySpec) {
    // Take validator out of RefCell BEFORE calling it so re-entrant callbacks can NEVER double-borrow!
    let validator_opt = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        if !st.visible || st.surface.is_closing() {
            return;
        }
        if !spec.is_valid() {
            st.status_text = "请使用修饰键（Alt/Ctrl/Shift/Win）搭配主键".into();
            st.status_is_error = true;
            render_hotkey_recorder(&mut st);
            return;
        }
        st.display_text = spec.format();
        st.validator.take()
    };

    let validation = validator_opt
        .as_ref()
        .map_or(Ok(()), |v| v(spec));

    let finish_cb = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        if !st.visible || st.surface.is_closing() {
            return;
        }
        if let Err(err) = validation {
            st.validator = validator_opt;
            st.status_text = err;
            st.status_is_error = true;
            render_hotkey_recorder(&mut st);
            return;
        }
        st.surface.begin_close();
        let hwnd = st.hwnd;
        let mut t = st.timer_ms;
        let mut v = st.vsync_active;
        sync_timer(hwnd, &st.surface, &mut t, &mut v);
        st.timer_ms = t;
        st.vsync_active = v;
        st.validator = None;
        st.on_finish.take()
    };
    if let Some(cb) = finish_cb {
        cb(Some(spec));
    }
}

unsafe extern "system" fn hotkey_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<HotkeyRecorderState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Rc::from_raw(ptr));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = Rc::from_raw(ptr);
    let state_clone = Rc::clone(&state);
    std::mem::forget(state);

    match msg {
        WM_NCHITTEST => {
            if let Ok(st) = state_clone.try_borrow() {
                if st.surface.is_closing() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_DIALOG_VSYNC_TICK | WM_TIMER if msg == WM_APP_DIALOG_VSYNC_TICK || wparam.0 == TIMER_ANIM => {
            if msg == WM_APP_DIALOG_VSYNC_TICK {
                vsync_ack(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            }
            let mut should_hide = false;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.surface.step_anim() {
                    st.visible = false;
                    if st.vsync_active {
                        vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
                        st.vsync_active = false;
                    }
                    if st.timer_ms != 0 {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                        st.timer_ms = 0;
                    }
                    st.surface.release_offscreen_caches();
                    should_hide = true;
                } else if st.visible {
                    render_hotkey_recorder(&mut st);
                    let mut t = st.timer_ms;
                    let mut v = st.vsync_active;
                    sync_timer(hwnd, &st.surface, &mut t, &mut v);
                    st.timer_ms = t;
                    st.vsync_active = v;
                }
            }
            if should_hide {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    if !st.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            st.tracking_leave = true;
                        }
                    }
                    let hr = st.layout.reset_rect.contains(x, y);
                    let hx = st.layout.close_rect.contains(x, y);
                    if hr != st.hover_reset || hx != st.hover_close {
                        st.hover_reset = hr;
                        st.hover_close = hx;
                        render_hotkey_recorder(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.tracking_leave = false;
                let changed = st.hover_reset || st.hover_close || st.press_reset || st.press_close;
                st.hover_reset = false;
                st.hover_close = false;
                st.press_reset = false;
                st.press_close = false;
                if changed && st.visible && !st.surface.is_closing() {
                    render_hotkey_recorder(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if st.visible && !st.surface.is_closing() {
                    st.press_reset = st.layout.reset_rect.contains(x, y);
                    st.press_close = st.layout.close_rect.contains(x, y);
                    render_hotkey_recorder(&mut st);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let mut do_reset: Option<HotkeySpec> = None;
            let mut do_close = false;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if !st.visible || st.surface.is_closing() {
                    st.press_reset = false;
                    st.press_close = false;
                } else {
                    if st.press_reset && st.layout.reset_rect.contains(x, y) {
                        do_reset = Some(st.default);
                    } else if st.press_close && st.layout.close_rect.contains(x, y) {
                        do_close = true;
                    }
                    st.press_reset = false;
                    st.press_close = false;
                    if do_reset.is_none() && !do_close {
                        render_hotkey_recorder(&mut st);
                    }
                }
            }
            if let Some(def) = do_reset {
                try_commit_hotkey(&state_clone, def);
            } else if do_close {
                dismiss_hotkey_recorder(&state_clone);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == u32::from(VK_ESCAPE.0) {
                dismiss_hotkey_recorder(&state_clone);
                return LRESULT(0);
            }
            let mods = current_modifier_bits();
            if is_modifier_vk(vk) {
                // Live preview held modifiers
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if st.visible && !st.surface.is_closing() {
                        let mut parts = Vec::new();
                        if (mods & HOTKEY_MOD_CONTROL) != 0 {
                            parts.push("Ctrl");
                        }
                        if (mods & HOTKEY_MOD_ALT) != 0 {
                            parts.push("Alt");
                        }
                        if (mods & HOTKEY_MOD_SHIFT) != 0 {
                            parts.push("Shift");
                        }
                        if (mods & HOTKEY_MOD_WIN) != 0 {
                            parts.push("Win");
                        }
                        if !parts.is_empty() {
                            st.display_text = format!("{}+...", parts.join("+"));
                            st.status_text = "请再按下主键".into();
                            st.status_is_error = false;
                            render_hotkey_recorder(&mut st);
                        }
                    }
                }
                return LRESULT(0);
            }
            try_commit_hotkey(&state_clone, HotkeySpec::new(mods, vk));
            LRESULT(0)
        }
        WM_CHAR | WM_SYSCHAR => LRESULT(0),
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let should_dismiss = state_clone.try_borrow().ok().is_some_and(|st| {
                    let grace = st
                        .shown_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(150));
                    !grace && st.visible && !st.surface.is_closing()
                });
                if should_dismiss {
                    dismiss_hotkey_recorder(&state_clone);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            dismiss_hotkey_recorder(&state_clone);
            LRESULT(0)
        }
        WM_DESTROY => {
            vsync_unsubscribe(hwnd, WM_APP_DIALOG_VSYNC_TICK);
            let _ = KillTimer(hwnd, TIMER_ANIM);
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.hwnd = HWND::default();
                st.visible = false;
                st.vsync_active = false;
                st.timer_ms = 0;
                st.validator = None;
                st.on_finish = None;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
