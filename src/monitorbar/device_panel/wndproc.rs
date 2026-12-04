//! Win32 message dispatch, mouse interaction, wheel scrolling, and close lifecycle for
//! the MonitorBar connected-device battery panel.

use super::inline_edit::{finish_device_rename, start_device_rename};
use super::layout::{DevicePanelHitZone, MAX_VISIBLE_CARDS};
use super::{DevicePanelInner, TIMER_PANEL_TICK_ID, WM_MOUSELEAVE_MSG};
use super::super::WM_APP_MONITOR_DEVICE_PANEL_CLOSED;
use crate::ui::{accumulate_wheel_scroll, PopupAnimPhase};
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, IsWindowVisible, KillTimer, PostMessageW, SetCursor,
    SetWindowLongPtrW, ShowWindow, GWLP_USERDATA, HTTRANSPARENT, SW_HIDE, WA_INACTIVE, WM_ACTIVATE,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_NCHITTEST, WM_SETCURSOR, WM_TIMER,
};

pub(super) unsafe fn begin_close_device_panel(hwnd: HWND, rc: &Rc<RefCell<DevicePanelInner>>) {
    if !IsWindowVisible(hwnd).as_bool() {
        return;
    }
    if let Ok(mut state) = rc.try_borrow_mut() {
        state.cancel_inline_rename();
        if state.anim_phase == PopupAnimPhase::Closing {
            return;
        }
        state.anim_phase = PopupAnimPhase::Closing;
        state.close_progress = 0.0;
        state.close_started_at = Some(Instant::now());
        state.hover = DevicePanelHitZone::None;
        state.last_flow_tick = Instant::now();
        state.devices.set_panel_open(false);
        state.sync_timer_rate();
        let _ = state.render();
    }
}

pub(super) unsafe fn finish_close_device_panel(hwnd: HWND, rc: &Rc<RefCell<DevicePanelInner>>) {
    let _ = KillTimer(hwnd, TIMER_PANEL_TICK_ID);
    let _ = ShowWindow(hwnd, SW_HIDE);
    let owner_hwnd = if let Ok(mut state) = rc.try_borrow_mut() {
        state.devices.set_panel_open(false);
        state.reset_transient_state();
        Some(state.owner_hwnd)
    } else {
        None
    };
    if let Some(owner) = owner_hwnd {
        let _ = PostMessageW(
            owner,
            WM_APP_MONITOR_DEVICE_PANEL_CLOSED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub(super) unsafe fn hide_immediately_device_panel(hwnd: HWND, rc: &Rc<RefCell<DevicePanelInner>>) {
    let _ = KillTimer(hwnd, TIMER_PANEL_TICK_ID);
    let _ = ShowWindow(hwnd, SW_HIDE);
    let owner_hwnd = if let Ok(mut state) = rc.try_borrow_mut() {
        state.devices.set_panel_open(false);
        state.reset_transient_state();
        Some(state.owner_hwnd)
    } else {
        None
    };
    if let Some(owner) = owner_hwnd {
        let _ = PostMessageW(
            owner,
            WM_APP_MONITOR_DEVICE_PANEL_CLOSED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

pub(super) unsafe extern "system" fn device_panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *const RefCell<DevicePanelInner>;
        if !raw.is_null() {
            drop(Rc::from_raw(raw));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let raw_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<DevicePanelInner>;
    if raw_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    Rc::increment_strong_count(raw_ptr);
    let rc = Rc::from_raw(raw_ptr);

    match msg {
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let keep_open = rc.try_borrow().is_ok_and(|st| {
                    st.starting_inline_edit
                        || (!st.edit_hwnd.is_invalid()
                            && lparam.0 as isize == st.edit_hwnd.0 as isize)
                });
                if !keep_open {
                    begin_close_device_panel(hwnd, &rc);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                begin_close_device_panel(hwnd, &rc);
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if let Ok(state) = rc.try_borrow() {
                let cursor = state.arrow_cursor;
                drop(state);
                let _ = SetCursor(cursor);
            }
            LRESULT(1)
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: i32::from((lparam.0 & 0xFFFF) as i16),
                y: i32::from(((lparam.0 >> 16) & 0xFFFF) as i16),
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            let inside = if let Ok(state) = rc.try_borrow() {
                if state.anim_phase == PopupAnimPhase::Closing {
                    false
                } else {
                    state.current_layout().card_rect.contains(pt.x as f32, pt.y as f32)
                }
            } else {
                false
            };
            if inside {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PANEL_TICK_ID && IsWindowVisible(hwnd).as_bool() {
                let finished = if let Ok(mut state) = rc.try_borrow_mut() {
                    let now = Instant::now();
                    let raw_dt = now.duration_since(state.last_flow_tick).as_secs_f32();
                    state.last_flow_tick = now;
                    let dt_flow = raw_dt.clamp(0.001, 0.1);
                    let dt_anim = raw_dt.clamp(0.001, 0.028);
                    state.flow_phase += f64::from(dt_flow);
                    if state.devices_snap.scanning {
                        state.refresh_spin_rad =
                            (state.refresh_spin_rad + dt_anim * 5.2) % std::f32::consts::TAU;
                    } else {
                        state.refresh_spin_rad = 0.0;
                    }
                    if state.advance_animations(dt_anim) {
                        true
                    } else {
                        state.sync_timer_rate();
                        let _ = state.render();
                        false
                    }
                } else {
                    false
                };
                if finished {
                    finish_close_device_panel(hwnd, &rc);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                if state.anim_phase == PopupAnimPhase::Closing {
                    return LRESULT(0);
                }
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
                let x = ((lparam.0 & 0xFFFF) as i16) as f32;
                let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
                let next_hover = state.current_layout().hit_test(x, y);
                if next_hover != state.hover {
                    state.hover = next_hover;
                    let _ = state.render();
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            if let Ok(mut state) = rc.try_borrow_mut() {
                state.tracking_leave = false;
                if state.anim_phase != PopupAnimPhase::Closing
                    && state.hover != DevicePanelHitZone::None
                {
                    state.hover = DevicePanelHitZone::None;
                    let _ = state.render();
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let is_editing = rc.try_borrow().is_ok_and(|st| st.is_editing_inline());
            if is_editing {
                finish_device_rename(&rc, true, false);
            }
            if let Ok(mut state) = rc.try_borrow_mut() {
                if state.anim_phase == PopupAnimPhase::Closing {
                    return LRESULT(0);
                }
                let delta = i32::from(((wparam.0 >> 16) & 0xFFFF) as i16);
                let steps = accumulate_wheel_scroll(&mut state.wheel_accum, delta);
                if steps != 0 {
                    let max_scroll = state
                        .devices_snap
                        .devices
                        .len()
                        .saturating_sub(MAX_VISIBLE_CARDS);
                    if max_scroll > 0 {
                        let next = (state.scroll_offset as isize + steps as isize)
                            .clamp(0, max_scroll as isize) as usize;
                        if next != state.scroll_offset {
                            state.scroll_offset = next;
                            let _ = state.render();
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            let outside = if let Ok(mut state) = rc.try_borrow_mut() {
                if state.anim_phase == PopupAnimPhase::Closing {
                    return LRESULT(0);
                }
                let layout = state.current_layout();
                if !layout.card_rect.contains(x, y) {
                    true
                } else {
                    state.hover = layout.hit_test(x, y);
                    false
                }
            } else {
                return LRESULT(0);
            };
            if outside {
                begin_close_device_panel(hwnd, &rc);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = ((lparam.0 & 0xFFFF) as i16) as f32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32;
            let action = if let Ok(mut state) = rc.try_borrow_mut() {
                if state.anim_phase == PopupAnimPhase::Closing {
                    return LRESULT(0);
                }
                let layout = state.current_layout();
                if !layout.card_rect.contains(x, y) {
                    PanelClickOutcome::Close
                } else {
                    match layout.hit_test(x, y) {
                        DevicePanelHitZone::RefreshBtn => {
                            state.devices.request_refresh();
                            state.devices_snap.scanning = true;
                            state.sync_timer_rate();
                            let _ = state.render();
                            PanelClickOutcome::None
                        }
                        DevicePanelHitZone::Card(idx) => {
                            let just_finished_same = state
                                .devices_snap
                                .devices
                                .get(idx)
                                .is_some_and(|dev| {
                                    state.last_edited_device_id.as_deref() == Some(dev.id.as_str())
                                        && state.last_edit_finished_at.is_some_and(|t| {
                                            t.elapsed() < Duration::from_millis(180)
                                        })
                                });
                            if just_finished_same {
                                PanelClickOutcome::None
                            } else {
                                PanelClickOutcome::Rename(idx)
                            }
                        }
                        DevicePanelHitZone::None => PanelClickOutcome::None,
                    }
                }
            } else {
                return LRESULT(0);
            };

            match action {
                PanelClickOutcome::None => {}
                PanelClickOutcome::Close => {
                    begin_close_device_panel(hwnd, &rc);
                }
                PanelClickOutcome::Rename(idx) => {
                    start_device_rename(&rc, idx);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

enum PanelClickOutcome {
    None,
    Close,
    Rename(usize),
}
