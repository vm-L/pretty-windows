//! Hidden Win32 EDIT proxy and Direct2D Liquid Glass inline device-rename pill.

use super::layout::card_name_edit_rect;
use super::wndproc::begin_close_device_panel;
use super::DevicePanelInner;
use crate::color::Rgb;
use crate::monitorbar::config::{save_config, MAX_DEVICE_ALIAS_CHARS};
use crate::ui::glass::{
    d2d_color_rgb, d2d_rect, draw_text_in_rect, muted_text_color, primary_text_color,
};
use crate::ui::RectF;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextFormat, DWRITE_HIT_TEST_METRICS};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateFontW, DeleteObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_SEMIBOLD, HFONT, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_GETSEL, EM_SETMARGINS, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, IsWindow, KillTimer, SendMessageW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, EC_LEFTMARGIN, EC_RIGHTMARGIN, ES_AUTOHSCROLL, ES_LEFT, GWLP_USERDATA,
    GWLP_WNDPROC, HWND_TOPMOST, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_SHOW, WM_CHAR, WM_CLEAR, WM_CUT, WM_GETDLGCODE, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_PASTE, WM_SETFONT, WM_TIMER, WM_UNDO, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const EDIT_CARET_TIMER_ID: usize = 101;
const EDIT_CARET_BLINK_MS: u32 = 530;
const DLGC_WANTALLKEYS_VAL: isize = 0x0004;
const EM_LIMITTEXT_MSG: u32 = 0x00C5;

struct DeviceEditSubclassData {
    panel_inner: Rc<RefCell<DevicePanelInner>>,
    orig_proc: isize,
}

impl DevicePanelInner {
    pub(super) fn is_editing_inline(&self) -> bool {
        self.editing_device_id.is_some() && !self.edit_hwnd.is_invalid()
    }

    pub(super) fn cancel_inline_rename(&mut self) {
        self.edit_caret_visible = false;
        self.edit_scroll_x = 0.0;
        self.starting_inline_edit = false;
        let finished_id = self.editing_device_id.take();
        if !self.edit_hwnd.is_invalid() {
            self.last_edit_finished_at = Some(Instant::now());
            self.last_edited_device_id = finished_id;
            let eh = self.edit_hwnd;
            self.edit_hwnd = HWND::default();
            unsafe {
                let _ = KillTimer(eh, EDIT_CARET_TIMER_ID);
                if self.edit_orig_proc != 0 {
                    let _ = SetWindowLongPtrW(eh, GWLP_WNDPROC, self.edit_orig_proc);
                    self.edit_orig_proc = 0;
                }
                let raw_data =
                    SetWindowLongPtrW(eh, GWLP_USERDATA, 0) as *mut DeviceEditSubclassData;
                if !raw_data.is_null() {
                    drop(Box::from_raw(raw_data));
                }
                let _ = DestroyWindow(eh);
            }
        }
        if !self.edit_font.is_invalid() {
            unsafe {
                let _ = DeleteObject(self.edit_font);
            }
            self.edit_font = HFONT::default();
        }
    }

    /// Re-aligns the invisible EDIT proxy over its card after a live device list refresh.
    /// Returns `false` if the edited device is no longer visible (caller should cancel/commit).
    pub(super) fn sync_inline_edit_window_pos(&self) -> bool {
        let Some(ref target_id) = self.editing_device_id else {
            return true;
        };
        if self.edit_hwnd.is_invalid() {
            return false;
        }
        let layout = self.current_layout();
        let Some((_, card_r)) = layout.card_rects.iter().copied().find(|&(idx, _)| {
            self.devices_snap
                .devices
                .get(idx)
                .is_some_and(|d| d.id == *target_id)
        }) else {
            return false;
        };
        let pill = card_name_edit_rect(card_r, layout.scale);
        let mut pt0 = POINT {
            x: pill.left.round() as i32,
            y: pill.top.round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut pt0);
            let _ = SetWindowPos(
                self.edit_hwnd,
                HWND_TOPMOST,
                pt0.x,
                pt0.y,
                (pill.width().round() as i32).max(24),
                (pill.height().round() as i32).max(18),
                SWP_NOACTIVATE,
            );
        }
        true
    }

    /// Renders the frosted Liquid Glass inline rename input pill directly onto the panel surface.
    pub(super) unsafe fn draw_inline_rename_pill(
        &mut self,
        card_r: RectF,
        edit_fmt: &IDWriteTextFormat,
        accent: Rgb,
        s: f32,
    ) {
        let eh = self.edit_hwnd;
        if eh.is_invalid() {
            return;
        }

        let len = GetWindowTextLengthW(eh).max(0) as usize;
        let mut wide = vec![0u16; len + 1];
        let copied = if len > 0 {
            GetWindowTextW(eh, &mut wide).max(0) as usize
        } else {
            0
        };
        let text_utf16 = &wide[..copied];

        let mut sel_start: u32 = 0;
        let mut sel_end: u32 = 0;
        let _ = SendMessageW(
            eh,
            EM_GETSEL,
            WPARAM(&mut sel_start as *mut u32 as usize),
            LPARAM(&mut sel_end as *mut u32 as isize),
        );
        let text_len = text_utf16.len() as u32;
        let sel_a = sel_start.min(text_len);
        let sel_b = sel_end.min(text_len);
        let (sel_lo, sel_hi) = if sel_a <= sel_b {
            (sel_a, sel_b)
        } else {
            (sel_b, sel_a)
        };

        let pill_rect = card_name_edit_rect(card_r, s);
        let radius = 6.0 * s;
        let pad_x = 6.0 * s;
        let text_rect = RectF::new(
            pill_rect.left + pad_x,
            pill_rect.top,
            (pill_rect.right - pad_x).max(pill_rect.left + pad_x + 8.0 * s),
            pill_rect.bottom,
        );

        // Soft accent focus halo
        let halo_col = d2d_color_rgb(accent, if self.light_glass { 0.18 } else { 0.22 });
        let halo_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: pill_rect.left - 1.1 * s,
                top: pill_rect.top - 1.1 * s,
                right: pill_rect.right + 1.1 * s,
                bottom: pill_rect.bottom + 1.1 * s,
            },
            radiusX: radius + 1.0 * s,
            radiusY: radius + 1.0 * s,
        };
        if let Ok(hb) = self.rt.CreateSolidColorBrush(&halo_col, None) {
            self.rt.DrawRoundedRectangle(&halo_rr, &hb, 1.8 * s, None);
        }

        // Frosted inner glass fill
        let pill_rr = D2D1_ROUNDED_RECT {
            rect: d2d_rect(pill_rect),
            radiusX: radius,
            radiusY: radius,
        };
        if self.light_glass {
            let fill = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.64,
            };
            if let Ok(b) = self.rt.CreateSolidColorBrush(&fill, None) {
                self.rt.FillRoundedRectangle(&pill_rr, &b);
            }
        } else {
            let scrim = D2D1_COLOR_F {
                r: 0.05,
                g: 0.07,
                b: 0.11,
                a: 0.36,
            };
            if let Ok(b) = self.rt.CreateSolidColorBrush(&scrim, None) {
                self.rt.FillRoundedRectangle(&pill_rr, &b);
            }
            let frosted = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.09,
            };
            if let Ok(fb) = self.rt.CreateSolidColorBrush(&frosted, None) {
                self.rt.FillRoundedRectangle(&pill_rr, &fb);
            }
        }

        // Crisp accent rim
        let rim_col = d2d_color_rgb(accent, if self.light_glass { 0.80 } else { 0.88 });
        if let Ok(rb) = self.rt.CreateSolidColorBrush(&rim_col, None) {
            self.rt.DrawRoundedRectangle(&pill_rr, &rb, 1.15 * s, None);
        }

        self.rt
            .PushAxisAlignedClip(&d2d_rect(text_rect), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        if text_utf16.is_empty() {
            let mut ph_col = muted_text_color(self.light_glass);
            ph_col.a *= 0.82;
            draw_text_in_rect(
                &self.dwrite_factory,
                &self.rt,
                "留空恢复默认",
                text_rect,
                edit_fmt,
                ph_col,
            );
            if self.edit_caret_visible {
                let caret_col = d2d_color_rgb(accent, 0.96);
                if let Ok(caret_brush) = self.rt.CreateSolidColorBrush(&caret_col, None) {
                    let cx = text_rect.left + 0.8 * s;
                    let caret_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - 0.7 * s,
                            top: text_rect.top + 4.0 * s,
                            right: cx + 0.7 * s,
                            bottom: text_rect.bottom - 4.0 * s,
                        },
                        radiusX: 0.7 * s,
                        radiusY: 0.7 * s,
                    };
                    self.rt.FillRoundedRectangle(&caret_rr, &caret_brush);
                }
            }
            self.rt.PopAxisAlignedClip();
            return;
        }

        let avail_w = text_rect.width().max(4.0);
        let text_h = text_rect.height().max(12.0);
        if let Ok(text_layout) = self
            .dwrite_factory
            .CreateTextLayout(text_utf16, edit_fmt, 100_000.0, text_h)
        {
            let hit_x = |pos: u32| -> f32 {
                let mut px = 0.0f32;
                let mut py = 0.0f32;
                let mut metrics = DWRITE_HIT_TEST_METRICS::default();
                let _ = text_layout.HitTestTextPosition(
                    pos.min(text_len),
                    BOOL(0),
                    &mut px,
                    &mut py,
                    &mut metrics,
                );
                px
            };

            let end_x = hit_x(text_len);
            let x_lo = hit_x(sel_lo);
            let x_hi = hit_x(sel_hi);
            let caret_x_in_text = x_hi;

            let max_scroll = (end_x - avail_w + 4.0 * s).max(0.0);
            if sel_lo == 0 && sel_hi == text_len {
                self.edit_scroll_x = 0.0;
            } else {
                if caret_x_in_text - self.edit_scroll_x > avail_w - 3.0 * s {
                    self.edit_scroll_x = caret_x_in_text - avail_w + 3.0 * s;
                }
                if caret_x_in_text - self.edit_scroll_x < 0.0 {
                    self.edit_scroll_x = caret_x_in_text;
                }
            }
            self.edit_scroll_x = self.edit_scroll_x.clamp(0.0, max_scroll);
            let scroll_x = self.edit_scroll_x;

            if sel_hi > sel_lo {
                let sel_col = d2d_color_rgb(accent, if self.light_glass { 0.28 } else { 0.36 });
                if let Ok(sel_brush) = self.rt.CreateSolidColorBrush(&sel_col, None) {
                    let sel_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: text_rect.left + x_lo - scroll_x - 1.0 * s,
                            top: text_rect.top + 2.5 * s,
                            right: text_rect.left + x_hi - scroll_x + 1.0 * s,
                            bottom: text_rect.bottom - 2.5 * s,
                        },
                        radiusX: 3.0 * s,
                        radiusY: 3.0 * s,
                    };
                    self.rt.FillRoundedRectangle(&sel_rr, &sel_brush);
                }
            }

            let fg = primary_text_color(self.light_glass);
            if let Ok(fg_brush) = self.rt.CreateSolidColorBrush(&fg, None) {
                self.rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: text_rect.left - scroll_x,
                        y: text_rect.top,
                    },
                    &text_layout,
                    &fg_brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
            }

            if sel_hi == sel_lo && self.edit_caret_visible {
                let caret_col = d2d_color_rgb(accent, 0.96);
                if let Ok(caret_brush) = self.rt.CreateSolidColorBrush(&caret_col, None) {
                    let cx = text_rect.left + caret_x_in_text - scroll_x;
                    let caret_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - 0.7 * s,
                            top: text_rect.top + 4.0 * s,
                            right: cx + 0.7 * s,
                            bottom: text_rect.bottom - 4.0 * s,
                        },
                        radiusX: 0.7 * s,
                        radiusY: 0.7 * s,
                    };
                    self.rt.FillRoundedRectangle(&caret_rr, &caret_brush);
                }
            }
        }

        self.rt.PopAxisAlignedClip();
    }
}

unsafe fn read_edit_text(eh: HWND) -> String {
    if eh.is_invalid() {
        return String::new();
    }
    let len = GetWindowTextLengthW(eh);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let copied = GetWindowTextW(eh, &mut buf);
    if copied > 0 {
        String::from_utf16_lossy(&buf[..copied as usize])
    } else {
        String::new()
    }
}

unsafe extern "system" fn inline_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = KillTimer(hwnd, EDIT_CARET_TIMER_ID);
        let raw = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut DeviceEditSubclassData;
        if !raw.is_null() {
            let data = Box::from_raw(raw);
            let _ = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, data.orig_proc);
            let orig: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
                std::mem::transmute(data.orig_proc);
            return CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const DeviceEditSubclassData;
    if raw.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let rc = Rc::clone(&(*raw).panel_inner);
    let orig: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        std::mem::transmute((*raw).orig_proc);

    match msg {
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS_VAL),
        WM_CHAR if wparam.0 == VK_RETURN.0 as usize || wparam.0 == VK_ESCAPE.0 as usize => {
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_RETURN.0 {
                finish_device_rename(&rc, true, true);
                return LRESULT(0);
            } else if vk == VK_ESCAPE.0 {
                finish_device_rename(&rc, false, true);
                return LRESULT(0);
            }
        }
        WM_KILLFOCUS => {
            let panel_hwnd = rc.try_borrow().map(|st| st.hwnd).unwrap_or_default();
            let focus_in_panel = wparam.0 != 0 && (wparam.0 as isize == panel_hwnd.0 as isize);
            finish_device_rename(&rc, true, false);
            if !focus_in_panel && !panel_hwnd.is_invalid() {
                begin_close_device_panel(panel_hwnd, &rc);
            }
            return LRESULT(0);
        }
        WM_TIMER if wparam.0 == EDIT_CARET_TIMER_ID => {
            if let Ok(mut st) = rc.try_borrow_mut() {
                if !st.edit_hwnd.is_invalid() {
                    st.edit_caret_visible = !st.edit_caret_visible;
                    let _ = st.render();
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    let res = CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);

    let should_sync = match msg {
        WM_KEYDOWN
        | WM_KEYUP
        | WM_CHAR
        | WM_PASTE
        | WM_CUT
        | WM_CLEAR
        | WM_UNDO
        | WM_LBUTTONDOWN
        | WM_LBUTTONUP
        | WM_LBUTTONDBLCLK
        | WM_IME_COMPOSITION
        | WM_IME_ENDCOMPOSITION
        | EM_SETSEL => true,
        WM_MOUSEMOVE => (wparam.0 & 1) != 0,
        _ => false,
    };

    if should_sync {
        SetTimer(hwnd, EDIT_CARET_TIMER_ID, EDIT_CARET_BLINK_MS, None);
        if let Ok(mut st) = rc.try_borrow_mut() {
            if !st.edit_hwnd.is_invalid() {
                st.edit_caret_visible = true;
                let _ = st.render();
            }
        }
    }

    res
}

/// Begins Liquid Glass inline renaming for the device at `device_idx`.
pub(super) fn start_device_rename(rc: &Rc<RefCell<DevicePanelInner>>, device_idx: usize) {
    let setup = {
        let Ok(mut st) = rc.try_borrow_mut() else {
            return;
        };
        st.cancel_inline_rename();
        let Some(dev) = st.devices_snap.devices.get(device_idx).cloned() else {
            return;
        };
        let layout = st.current_layout();
        let Some((_, card_r)) = layout
            .card_rects
            .iter()
            .copied()
            .find(|&(idx, _)| idx == device_idx)
        else {
            return;
        };
        let initial_text = st
            .cfg
            .lock()
            .ok()
            .and_then(|g| g.device_alias(&dev.id).map(str::to_string))
            .unwrap_or_else(|| dev.name.clone());
        let pill = card_name_edit_rect(card_r, layout.scale);
        let mut pt0 = POINT {
            x: pill.left.round() as i32,
            y: pill.top.round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(st.hwnd, &mut pt0);
        }
        let w = (pill.width().round() as i32).max(24);
        let h = (pill.height().round() as i32).max(18);
        st.starting_inline_edit = true;
        (st.hwnd, dev.id, initial_text, pt0, w, h, layout.scale)
    };

    let (panel_hwnd, dev_id, initial_text, pt0, w, h, s) = setup;
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            if let Ok(mut st) = rc.try_borrow_mut() {
                st.starting_inline_edit = false;
            }
            return;
        };
        let wide_text: Vec<u16> = initial_text.encode_utf16().chain(Some(0)).collect();
        let Ok(edit_hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("EDIT"),
            PCWSTR(wide_text.as_ptr()),
            WS_POPUP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_AUTOHSCROLL | ES_LEFT) as u32,
                ),
            pt0.x,
            pt0.y,
            w,
            h,
            panel_hwnd,
            None,
            hinst,
            None,
        ) else {
            if let Ok(mut st) = rc.try_borrow_mut() {
                st.starting_inline_edit = false;
            }
            return;
        };

        // Alpha = 1/255 keeps mouse selection & Chinese IME candidate positioning active while D2D renders the UI.
        let _ = SetLayeredWindowAttributes(edit_hwnd, COLORREF(0), 1, LWA_ALPHA);

        let orig_proc = SetWindowLongPtrW(
            edit_hwnd,
            GWLP_WNDPROC,
            inline_edit_subclass_proc as *const () as isize,
        );
        let data = Box::new(DeviceEditSubclassData {
            panel_inner: Rc::clone(rc),
            orig_proc,
        });
        SetWindowLongPtrW(edit_hwnd, GWLP_USERDATA, Box::into_raw(data) as isize);

        let font_h = -(12.5 * s).round() as i32;
        let edit_font = CreateFontW(
            font_h,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
            w!("Segoe UI Variable Text"),
        );
        if !edit_font.is_invalid() {
            let _ = SendMessageW(
                edit_hwnd,
                WM_SETFONT,
                WPARAM(edit_font.0 as usize),
                LPARAM(0),
            );
        }

        let pad_px = (6.0 * s).round().clamp(1.0, 20.0) as usize;
        let _ = SendMessageW(
            edit_hwnd,
            EM_SETMARGINS,
            WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
            LPARAM(((pad_px << 16) | pad_px) as isize),
        );
        let _ = SendMessageW(
            edit_hwnd,
            EM_LIMITTEXT_MSG,
            WPARAM(MAX_DEVICE_ALIAS_CHARS),
            LPARAM(0),
        );

        let mut attached = false;
        if let Ok(mut st) = rc.try_borrow_mut() {
            if IsWindow(edit_hwnd).as_bool() {
                st.editing_device_id = Some(dev_id);
                st.edit_hwnd = edit_hwnd;
                st.edit_orig_proc = orig_proc;
                st.edit_font = edit_font;
                st.edit_caret_visible = true;
                st.edit_scroll_x = 0.0;
                attached = true;
            }
        }
        if !attached {
            if IsWindow(edit_hwnd).as_bool() {
                if orig_proc != 0 {
                    let _ = SetWindowLongPtrW(edit_hwnd, GWLP_WNDPROC, orig_proc);
                }
                let raw_data =
                    SetWindowLongPtrW(edit_hwnd, GWLP_USERDATA, 0) as *mut DeviceEditSubclassData;
                if !raw_data.is_null() {
                    drop(Box::from_raw(raw_data));
                }
                let _ = DestroyWindow(edit_hwnd);
            }
            if !edit_font.is_invalid() {
                let _ = DeleteObject(edit_font);
            }
            if let Ok(mut st) = rc.try_borrow_mut() {
                st.starting_inline_edit = false;
            }
            return;
        }

        let _ = SetWindowPos(
            edit_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = ShowWindow(edit_hwnd, SW_SHOW);
        let _ = SetFocus(edit_hwnd);

        if let Ok(mut st) = rc.try_borrow_mut() {
            st.starting_inline_edit = false;
        }

        let still_attached = rc
            .try_borrow()
            .is_ok_and(|st| st.edit_hwnd == edit_hwnd && IsWindow(edit_hwnd).as_bool());
        if still_attached {
            let _ = SendMessageW(edit_hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
            SetTimer(edit_hwnd, EDIT_CARET_TIMER_ID, EDIT_CARET_BLINK_MS, None);
            if let Ok(mut st) = rc.try_borrow_mut() {
                if st.edit_hwnd == edit_hwnd {
                    let _ = st.render();
                }
            }
        }
    }
}

/// Completes or cancels the active inline rename session and persists changes to `MonitorBar.toml`.
pub(super) fn finish_device_rename(
    rc: &Rc<RefCell<DevicePanelInner>>,
    commit: bool,
    restore_panel_focus: bool,
) {
    let snapshot = {
        let Ok(st) = rc.try_borrow() else {
            return;
        };
        let eh = st.edit_hwnd;
        let Some(ref dev_id) = st.editing_device_id else {
            return;
        };
        if eh.is_invalid() {
            return;
        }
        let raw_text = unsafe { read_edit_text(eh) };
        let default_name = st
            .devices_snap
            .devices
            .iter()
            .find(|d| d.id == *dev_id)
            .map(|d| d.name.clone())
            .unwrap_or_default();
        (st.hwnd, dev_id.clone(), default_name, raw_text)
    };

    let (panel_hwnd, dev_id, default_name, raw_text) = snapshot;
    let mut cfg_to_save = None;
    let mut cfg_path = None;

    if let Ok(mut st) = rc.try_borrow_mut() {
        st.cancel_inline_rename();
        if commit {
            let trimmed = raw_text.trim();
            let effective_alias = if trimmed.is_empty() || trimmed == default_name.trim() {
                ""
            } else {
                trimmed
            };
            if let Ok(mut guard) = st.cfg.lock() {
                if guard.set_device_alias(&dev_id, effective_alias) {
                    cfg_to_save = Some(guard.clone());
                    cfg_path = Some(st.config_path.clone());
                }
            }
        }
        let _ = st.render();
    }

    if let (Some(path), Some(cfg_snap)) = (cfg_path, cfg_to_save) {
        let _ = save_config(&path, &cfg_snap);
    }

    if restore_panel_focus && !panel_hwnd.is_invalid() {
        unsafe {
            let _ = SetForegroundWindow(panel_hwnd);
            let _ = SetFocus(panel_hwnd);
        }
    }
}
