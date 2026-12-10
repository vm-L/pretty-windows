//! Reusable click-through style-harmonized floating tooltip pill.

use super::layout::{place_tooltip_around_anchor, ScreenRect};
use super::surface::{monitor_work_and_dpi_at_point, FloatingSurface};
use crate::ui::glass::{create_text_format, draw_text_in_rect, measure_text_width, primary_text_color};
use crate::ui::RectF;
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Factory1;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowPos, ShowWindow,
    HTTRANSPARENT, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, WM_NCHITTEST,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

const TOOLTIP_CLASS: PCWSTR = w!("PrettyWindowsFloatingTooltipWnd");
const TOOLTIP_PAD_DIP: f32 = 12.0;
const TOOLTIP_RADIUS_DIP: f32 = 8.0;
const TOOLTIP_GAP_DIP: f32 = 6.0;

static TOOLTIP_CLASS_ONCE: std::sync::Once = std::sync::Once::new();

pub struct FloatingTooltip {
    hwnd: HWND,
    surface: FloatingSurface,
    cached_fmt: Option<(u32, IDWriteTextFormat)>,
    visible: bool,
    last_text: String,
    last_anchor: ScreenRect,
}

impl FloatingTooltip {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            TOOLTIP_CLASS_ONCE.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tooltip_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: TOOLTIP_CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                TOOLTIP_CLASS,
                w!("PrettyWindows Tooltip"),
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

            let surface = match FloatingSurface::new(d2d_factory, dwrite_factory) {
                Ok(s) => s,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };

            Ok(Self {
                hwnd,
                surface,
                cached_fmt: None,
                visible: false,
                last_text: String::new(),
                last_anchor: ScreenRect::new(0, 0, 0, 0),
            })
        }
    }

    pub fn show(&mut self, anchor: ScreenRect, text: &str) {
        if text.is_empty() {
            self.hide();
            return;
        }
        let style_or_theme_changed = self.surface.refresh_theme_and_style();
        if self.visible
            && !style_or_theme_changed
            && self.last_text == text
            && self.last_anchor == anchor
        {
            return;
        }

        let center = POINT {
            x: (anchor.left + anchor.right) / 2,
            y: (anchor.top + anchor.bottom) / 2,
        };
        let (work, dpi) = monitor_work_and_dpi_at_point(center);
        let s = (dpi.max(96) as f32) / 96.0;
        let Some(fmt) = self.ensure_format(dpi) else {
            return;
        };
        let text_w = unsafe {
            measure_text_width(self.surface.dwrite_factory(), text, &fmt, 20.0 * s)
                .unwrap_or(60.0 * s)
        };

        let pad = TOOLTIP_PAD_DIP * s;
        let card_w = (text_w + 18.0 * s).max(40.0 * s);
        let card_h = 26.0 * s;
        let win_w = (card_w + pad * 2.0).ceil() as i32;
        let win_h = (card_h + pad * 2.0).ceil() as i32;
        let (wx, wy) = place_tooltip_around_anchor(
            work,
            anchor,
            win_w,
            win_h,
            (TOOLTIP_GAP_DIP * s).round() as i32,
            pad.round() as i32,
        );

        // Hide any previous visible frame BEFORE capturing backdrop to prevent self-blur ghosting.
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.surface.capture_backdrop(wx, wy, win_w, win_h, self.hwnd);
        let card_rect = RectF::new(pad, pad, pad + card_w, pad + card_h);
        let label = text.to_string();
        self.surface.render_card(
            self.hwnd,
            wx,
            wy,
            win_w,
            win_h,
            dpi,
            card_rect,
            TOOLTIP_RADIUS_DIP,
            |rt, ctx| unsafe {
                draw_text_in_rect(
                    ctx.dwrite_factory,
                    rt,
                    &label,
                    ctx.card_rect,
                    &fmt,
                    primary_text_color(ctx.light_glass),
                );
            },
        );

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                wx,
                wy,
                win_w,
                win_h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }

        self.visible = true;
        self.last_text = label;
        self.last_anchor = anchor;
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.last_text.clear();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn ensure_format(&mut self, dpi: u32) -> Option<IDWriteTextFormat> {
        if let Some((cached_dpi, ref fmt)) = self.cached_fmt {
            if cached_dpi == dpi {
                return Some(fmt.clone());
            }
        }
        let s = (dpi.max(96) as f32) / 96.0;
        let fmt =
            create_text_format(self.surface.dwrite_factory(), 11.5 * s, false, false, true).ok()?;
        unsafe {
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        }
        self.cached_fmt = Some((dpi, fmt.clone()));
        Some(fmt)
    }
}

impl Drop for FloatingTooltip {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn tooltip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
