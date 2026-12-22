//! Windows desktop layer attachment, non-destructive icon visibility guard, folder picker, and shell file ops.

use super::layout::{
    clamp_box_bounds_to_work_area, resolve_monitor_and_clamp_bounds, MonitorWorkRect,
};
use super::{DesktopDoubleClickDetector, DesktopZOrderSnapshot};
use crate::system::window_band;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HDC, HMONITOR,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, SHFileOperationW, FOF_ALLOWUNDO,
    FOF_NOCONFIRMMKDIR, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FO_COPY, FO_MOVE,
    SHFILEOPSTRUCTW, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, FindWindowW,
    GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics,
    GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsChild,
    IsIconic, IsWindowVisible, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageTimeoutW, ShowWindow, WindowFromPoint, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GA_ROOT, GWL_EXSTYLE, GW_HWNDNEXT,
    HWND_MESSAGE, MSG, SMTO_ABORTIFHUNG, SM_CXDOUBLECLK, SM_CYDOUBLECLK, SM_SWAPBUTTON, SW_HIDE,
    SW_SHOW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_DESTROY,
    WM_INPUT, WNDCLASSEXW, WINDOW_EX_STYLE, WINDOW_STYLE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

/// Work area geometry and stable device name of a Windows monitor.
#[derive(Clone, Debug)]
pub struct MonitorWorkInfo {
    pub monitor_id: String,
    pub work: RECT,
    pub dpi: u32,
}

/// Locates `(desktop_host_hwnd, defview_hwnd)` hosting Windows desktop icons across
/// both Win11 22H2/23H2 (`WorkerW -> SHELLDLL_DefView`) and Win11 24H2 (`Progman -> SHELLDLL_DefView`).
pub fn find_desktop_defview_host() -> Option<(HWND, HWND)> {
    unsafe {
        if let Ok(progman) = FindWindowW(w!("Progman"), None) {
            if !progman.is_invalid() {
                if let Ok(defview) = FindWindowExW(progman, None, w!("SHELLDLL_DefView"), None) {
                    if !defview.is_invalid() {
                        return Some((progman, defview));
                    }
                }
            }
        }

        let mut prev = HWND::default();
        loop {
            let Ok(worker) = FindWindowExW(None, prev, w!("WorkerW"), None) else {
                break;
            };
            if worker.is_invalid() {
                break;
            }
            if let Ok(defview) = FindWindowExW(worker, None, w!("SHELLDLL_DefView"), None) {
                if !defview.is_invalid() {
                    return Some((worker, defview));
                }
            }
            prev = worker;
        }
    }
    None
}

fn find_desktop_listview() -> Option<HWND> {
    let (_, defview) = find_desktop_defview_host()?;
    unsafe {
        let lv = FindWindowExW(defview, None, w!("SysListView32"), None).ok()?;
        (!lv.is_invalid()).then_some(lv)
    }
}

/// Single-pass top-level Z-order probe result used to place DeskBox cleanly across normal & `Win+D` states.
pub struct DesktopZOrderProbe {
    pub snapshot: DesktopZOrderSnapshot,
    pub apps_above_progman_bottom_up: Vec<HWND>,
    pub lowest_same_band_visible_topmost: Option<HWND>,
}

/// Shared single-pass top-level Z-order scan reused across all DeskBox windows on a tick/sync pass.
pub struct DesktopZOrderScan {
    pub desktop_host: HWND,
    progman_rank: Option<usize>,
    /// `(hwnd, rank, is_topmost)` for main `PrettyWindowsDeskBoxWnd` windows.
    box_entries: Vec<(HWND, usize, bool)>,
    real_apps: Vec<(usize, HWND)>,
    same_band_topmosts: Vec<(usize, HWND)>,
    third_party_app_foreground: bool,
}

#[inline]
fn eq_utf16_ascii(buf: &[u16], ascii: &str) -> bool {
    let bytes = ascii.as_bytes();
    if buf.len() != bytes.len() {
        return false;
    }
    buf.iter()
        .zip(bytes.iter())
        .all(|(&w, &b)| w == u16::from(b))
}

impl DesktopZOrderScan {
    /// Walks top-level Z-order once (up to 4096 windows) and caches relationships for all DeskBox windows.
    /// Skips invisible non-box windows up front and compares class names on the stack without heap allocations.
    pub fn capture(
        desktop_host: HWND,
        reference_box_hwnd: HWND,
        known_box_hwnds: &[HWND],
    ) -> Self {
        let self_pid = unsafe { GetCurrentProcessId() };
        let box_band = window_band(reference_box_hwnd);
        let mut progman_rank: Option<usize> = None;
        let mut box_entries: Vec<(HWND, usize, bool)> = Vec::with_capacity(known_box_hwnds.len());
        let mut real_apps: Vec<(usize, HWND)> = Vec::new();
        let mut same_band_topmosts: Vec<(usize, HWND)> = Vec::new();

        unsafe {
            if let Ok(first) = GetTopWindow(None) {
                let mut cur = first;
                let mut cls_buf = [0u16; 64];
                for rank in 0..4096usize {
                    if cur.is_invalid() {
                        break;
                    }
                    if cur == desktop_host {
                        progman_rank = Some(progman_rank.map_or(rank, |prev| prev.min(rank)));
                    } else if known_box_hwnds.contains(&cur) {
                        if IsWindowVisible(cur).as_bool() {
                            let ex = GetWindowLongPtrW(cur, GWL_EXSTYLE) as u32;
                            box_entries.push((cur, rank, (ex & WS_EX_TOPMOST.0) != 0));
                        }
                    } else if IsWindowVisible(cur).as_bool() {
                        let cls_len = GetClassNameW(cur, &mut cls_buf);
                        let cls = if cls_len > 0 {
                            &cls_buf[..cls_len as usize]
                        } else {
                            &[]
                        };
                        if eq_utf16_ascii(cls, "PrettyWindowsDeskBoxWnd")
                            || eq_utf16_ascii(cls, "PrettyWindowsDeskBoxBlurWnd")
                        {
                            // Ignore always-topmost edge drawers not in `known_box_hwnds` and internal blur layers.
                        } else if (eq_utf16_ascii(cls, "Progman")
                            || eq_utf16_ascii(cls, "WorkerW"))
                            && is_desktop_sized_rect(cur)
                            && !is_window_cloaked(cur)
                        {
                            progman_rank = Some(progman_rank.map_or(rank, |prev| prev.min(rank)));
                        } else {
                            let ex = GetWindowLongPtrW(cur, GWL_EXSTYLE) as u32;
                            if (ex & WS_EX_TOPMOST.0) != 0 {
                                let mut pid = 0u32;
                                let _ = GetWindowThreadProcessId(cur, Some(&mut pid));
                                // Exclude all own-process windows (transient menus/tooltips/bars) and desktop shells
                                // so tucking below an anchor never targets an ephemeral or demoting window.
                                if pid != self_pid
                                    && !eq_utf16_ascii(cls, "Progman")
                                    && !eq_utf16_ascii(cls, "WorkerW")
                                    && !is_window_cloaked(cur)
                                {
                                    let same_band = match (box_band, window_band(cur)) {
                                        (Some(bb), Some(cb)) => bb == cb,
                                        _ => true,
                                    };
                                    if same_band {
                                        same_band_topmosts.push((rank, cur));
                                    }
                                }
                            } else if is_real_normal_app_window_visible(cur, ex, self_pid, desktop_host)
                            {
                                real_apps.push((rank, cur));
                            }
                        }
                    }
                    let Ok(next) = GetWindow(cur, GW_HWNDNEXT) else {
                        break;
                    };
                    cur = next;
                }
            }
        }

        Self {
            desktop_host,
            progman_rank,
            box_entries,
            real_apps,
            same_band_topmosts,
            third_party_app_foreground: is_third_party_app_foreground(desktop_host),
        }
    }

    /// Derives a per-box Z-order probe from this shared scan in O(1) without re-walking system windows.
    pub fn probe_for(&self, box_hwnd: HWND) -> DesktopZOrderProbe {
        let box_is_topmost = if box_hwnd.is_invalid() {
            false
        } else {
            let ex = unsafe { GetWindowLongPtrW(box_hwnd, GWL_EXSTYLE) } as u32;
            (ex & WS_EX_TOPMOST.0) != 0
        };
        let box_rank = self
            .box_entries
            .iter()
            .find(|&&(h, _, _)| h == box_hwnd)
            .map(|&(_, r, _)| r);

        // Only consider topmost windows strictly above `desktop_host` so tucking below one can never
        // place a DeskBox behind a raised desktop during `Win+D`.
        let lowest_same_band_topmost = self
            .same_band_topmosts
            .iter()
            .rfind(|&&(r, _)| self.progman_rank.is_none_or(|p| r < p))
            .copied();

        let is_box_below_progman = match (box_rank, self.progman_rank) {
            (Some(b), Some(p)) => b > p,
            _ => false,
        };
        let any_peer_below_progman = self
            .progman_rank
            .is_some_and(|p| self.box_entries.iter().any(|&(_, r, _)| r > p));
        let any_peer_topmost = self.box_entries.iter().any(|&(_, _, top)| top);

        let any_real_app_below_progman = self
            .progman_rank
            .is_some_and(|p| self.real_apps.iter().any(|&(r, _)| r > p));

        let apps_above_progman_bottom_up: Vec<HWND> = match self.progman_rank {
            Some(p) => self
                .real_apps
                .iter()
                .filter(|&&(r, _)| r < p)
                .rev()
                .map(|&(_, h)| h)
                .collect(),
            None => self.real_apps.iter().rev().map(|&(_, h)| h).collect(),
        };
        let any_real_app_above_progman = !apps_above_progman_bottom_up.is_empty();
        let lowest_app_above_progman_rank = match self.progman_rank {
            Some(p) => self
                .real_apps
                .iter()
                .filter(|&&(r, _)| r < p)
                .map(|&(r, _)| r)
                .max(),
            None => self.real_apps.iter().map(|&(r, _)| r).max(),
        };

        let needs_normal_reanchor = match (box_rank, lowest_app_above_progman_rank) {
            (Some(b), Some(app_r)) => b < app_r,
            (None, _) => true,
            _ => false,
        };

        let box_above_same_band_topmost = match (box_rank, lowest_same_band_topmost) {
            (Some(b), Some((top_r, _))) => box_is_topmost && b < top_r,
            _ => false,
        };

        DesktopZOrderProbe {
            snapshot: DesktopZOrderSnapshot {
                box_is_topmost,
                is_box_below_progman,
                any_peer_below_progman,
                any_peer_topmost,
                any_real_app_below_progman,
                any_real_app_above_progman,
                third_party_app_foreground: self.third_party_app_foreground,
                needs_normal_reanchor,
                box_above_same_band_topmost,
            },
            apps_above_progman_bottom_up,
            lowest_same_band_visible_topmost: lowest_same_band_topmost.map(|(_, h)| h),
        }
    }
}

fn is_desktop_sized_rect(hwnd: HWND) -> bool {
    let mut r = RECT::default();
    let ok = unsafe { GetWindowRect(hwnd, &mut r).is_ok() };
    ok && (r.right - r.left) >= 640 && (r.bottom - r.top) >= 480
}

pub fn is_window_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

fn is_real_normal_app_window_visible(
    hwnd: HWND,
    ex_style: u32,
    self_pid: u32,
    desktop_host: HWND,
) -> bool {
    if hwnd.is_invalid() || hwnd == desktop_host {
        return false;
    }
    unsafe {
        if (ex_style & (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0)) != 0 {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == self_pid {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err()
            || (rect.right - rect.left) < 24
            || (rect.bottom - rect.top) < 24
        {
            return false;
        }
        if is_window_cloaked(hwnd) {
            return false;
        }
        !crate::system::is_shell_or_flyout_window(hwnd)
    }
}

/// Returns `true` when the active foreground window belongs to a visible uncloaked third-party app
/// (excluding desktop hosts, self, and shell flyouts).
pub fn is_third_party_app_foreground(desktop_host: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let root = GetAncestor(fg, GA_ROOT);
        let target = if root.is_invalid() { fg } else { root };
        if target == desktop_host
            || (!desktop_host.is_invalid() && IsChild(desktop_host, target).as_bool())
            || !IsWindowVisible(target).as_bool()
            || IsIconic(target).as_bool()
            || is_window_cloaked(target)
        {
            return false;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(target, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        !crate::system::is_shell_or_flyout_window(target)
    }
}

/// Captures a single-pass top-level Z-order snapshot around `box_hwnd` and `desktop_host` (up to 4096 windows).
pub fn probe_desktop_zorder(box_hwnd: HWND, desktop_host: HWND) -> DesktopZOrderProbe {
    DesktopZOrderScan::capture(desktop_host, box_hwnd, &[box_hwnd]).probe_for(box_hwnd)
}

static ZORDER_HOOK_HOST: AtomicIsize = AtomicIsize::new(0);
static ZORDER_HOOK_MSG: AtomicU32 = AtomicU32::new(0);
static ZORDER_NOTIFY_PENDING: AtomicBool = AtomicBool::new(false);

/// Clears the coalescing flag so subsequent foreground/minimize WinEvents can trigger an immediate Z-order sync.
pub fn clear_zorder_notify_pending() {
    ZORDER_NOTIFY_PENDING.store(false, Ordering::Release);
}

unsafe extern "system" fn deskbox_zorder_win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if id_object != 0 {
        return;
    }
    if event == EVENT_OBJECT_HIDE_CODE || event == EVENT_OBJECT_CLOAKED_CODE {
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        if len <= 0 || !eq_utf16_ascii(&buf[..len as usize], "PrettyWindowsDeskBoxWnd") {
            return;
        }
    } else if event == EVENT_SYSTEM_FOREGROUND {
        // Ignore own-process focus shifts (e.g., BoxContextMenu or TrayMenu opening/closing) so
        // popup interactions never trigger redundant Z-order scans or 1.2s follow-up polling.
        let mut fg_pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut fg_pid));
        if fg_pid == GetCurrentProcessId() {
            return;
        }
        // Clicking taskbar/tray icons briefly focuses `Shell_TrayWnd` right as our tray/bar
        // popup menus open; ignore taskbar chrome focus so we don't trigger a Z-order scan
        // storm during popup open animations.
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            let cls = &buf[..len as usize];
            if eq_utf16_ascii(cls, "Shell_TrayWnd")
                || eq_utf16_ascii(cls, "Shell_SecondaryTrayWnd")
                || eq_utf16_ascii(cls, "NotifyIconOverflowWindow")
            {
                return;
            }
        }
    }
    let host_raw = ZORDER_HOOK_HOST.load(Ordering::Acquire);
    let msg = ZORDER_HOOK_MSG.load(Ordering::Acquire);
    if host_raw == 0 || msg == 0 {
        return;
    }
    if ZORDER_NOTIFY_PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let target = HWND(host_raw as *mut core::ffi::c_void);
        if PostMessageW(target, msg, WPARAM(0), LPARAM(0)).is_err() {
            ZORDER_NOTIFY_PENDING.store(false, Ordering::Release);
        }
    }
}

const EVENT_OBJECT_HIDE_CODE: u32 = 0x8003;
const EVENT_OBJECT_CLOAKED_CODE: u32 = 0x8017;

/// Lightweight RAII WinEvent hook listening to foreground, minimize/restore, and own-process
/// hide/cloak transitions for instant DeskBox Z-order and visibility recovery.
#[derive(Default)]
pub struct DeskBoxZOrderEventHook {
    active: bool,
    fg_hook: HWINEVENTHOOK,
    min_hook: HWINEVENTHOOK,
    own_hide_hook: HWINEVENTHOOK,
    own_cloak_hook: HWINEVENTHOOK,
}

impl DeskBoxZOrderEventHook {
    pub fn set_active(&mut self, active: bool, host_hwnd: HWND, notify_msg: u32) {
        if active && !host_hwnd.is_invalid() && notify_msg != 0 {
            ZORDER_HOOK_HOST.store(host_hwnd.0 as isize, Ordering::Release);
            ZORDER_HOOK_MSG.store(notify_msg, Ordering::Release);
            if self.active
                && !self.fg_hook.is_invalid()
                && !self.min_hook.is_invalid()
                && !self.own_hide_hook.is_invalid()
                && !self.own_cloak_hook.is_invalid()
            {
                return;
            }
            self.unhook();
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            unsafe {
                let self_pid = GetCurrentProcessId();
                self.fg_hook = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    HMODULE::default(),
                    Some(deskbox_zorder_win_event_proc),
                    0,
                    0,
                    flags,
                );
                self.min_hook = SetWinEventHook(
                    EVENT_SYSTEM_MINIMIZESTART,
                    EVENT_SYSTEM_MINIMIZEEND,
                    HMODULE::default(),
                    Some(deskbox_zorder_win_event_proc),
                    0,
                    0,
                    flags,
                );
                self.own_hide_hook = SetWinEventHook(
                    EVENT_OBJECT_HIDE_CODE,
                    EVENT_OBJECT_HIDE_CODE,
                    HMODULE::default(),
                    Some(deskbox_zorder_win_event_proc),
                    self_pid,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                self.own_cloak_hook = SetWinEventHook(
                    EVENT_OBJECT_CLOAKED_CODE,
                    EVENT_OBJECT_CLOAKED_CODE,
                    HMODULE::default(),
                    Some(deskbox_zorder_win_event_proc),
                    self_pid,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
            }
            self.active = true;
        } else {
            self.unhook();
            ZORDER_NOTIFY_PENDING.store(false, Ordering::Release);
            ZORDER_HOOK_HOST.store(0, Ordering::Release);
            ZORDER_HOOK_MSG.store(0, Ordering::Release);
            self.active = false;
        }
    }

    fn unhook(&mut self) {
        unsafe {
            if !self.fg_hook.is_invalid() {
                let _ = UnhookWinEvent(self.fg_hook);
                self.fg_hook = HWINEVENTHOOK::default();
            }
            if !self.min_hook.is_invalid() {
                let _ = UnhookWinEvent(self.min_hook);
                self.min_hook = HWINEVENTHOOK::default();
            }
            if !self.own_hide_hook.is_invalid() {
                let _ = UnhookWinEvent(self.own_hide_hook);
                self.own_hide_hook = HWINEVENTHOOK::default();
            }
            if !self.own_cloak_hook.is_invalid() {
                let _ = UnhookWinEvent(self.own_cloak_hook);
                self.own_cloak_hook = HWINEVENTHOOK::default();
            }
        }
    }
}

impl Drop for DeskBoxZOrderEventHook {
    fn drop(&mut self) {
        self.unhook();
        ZORDER_NOTIFY_PENDING.store(false, Ordering::Release);
        ZORDER_HOOK_HOST.store(0, Ordering::Release);
        ZORDER_HOOK_MSG.store(0, Ordering::Release);
    }
}

const LVM_GETSELECTEDCOUNT_MSG: u32 = 0x1032; // LVM_FIRST + 50
const LVM_GETHOTITEM_MSG: u32 = 0x103D; // LVM_FIRST + 61

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;
const RIDEV_REMOVE: u32 = 0x0000_0001;
const RIDEV_INPUTSINK: u32 = 0x0000_0100;
const RID_INPUT: u32 = 0x1000_0003;
const RIM_TYPEMOUSE: u32 = 0;
const RI_MOUSE_LEFT_BUTTON_DOWN: u16 = 0x0001;
const RI_MOUSE_RIGHT_BUTTON_DOWN: u16 = 0x0004;

#[repr(C)]
struct RawInputDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    hwnd_target: HWND,
}

#[repr(C)]
struct RawInputHeader {
    dw_type: u32,
    dw_size: u32,
    h_device: isize,
    w_param: usize,
}

#[repr(C)]
struct RawMouse {
    us_flags: u16,
    _pad: u16,
    us_button_flags: u16,
    us_button_data: u16,
    ul_raw_buttons: u32,
    l_last_x: i32,
    l_last_y: i32,
    ul_extra_information: u32,
}

#[repr(C)]
struct RawInputMouse {
    header: RawInputHeader,
    mouse: RawMouse,
}

const _: () = {
    assert!(size_of::<RawInputDevice>() == 16);
    assert!(size_of::<RawInputHeader>() == 24);
    assert!(size_of::<RawMouse>() == 24);
    assert!(size_of::<RawInputMouse>() == 48);
};

#[link(name = "user32")]
extern "system" {
    fn RegisterRawInputDevices(
        p_raw_input_devices: *const RawInputDevice,
        ui_num_devices: u32,
        cb_size: u32,
    ) -> BOOL;
    fn GetRawInputData(
        h_raw_input: isize,
        ui_command: u32,
        p_data: *mut core::ffi::c_void,
        pcb_size: *mut u32,
        cb_size_header: u32,
    ) -> u32;
}

static DBLCLK_HOOK_HOST: AtomicIsize = AtomicIsize::new(0);
static DBLCLK_HOOK_MSG: AtomicU32 = AtomicU32::new(0);
static RAW_MOUSE_CLASS_ONCE: Once = Once::new();
const RAW_MOUSE_CLASS_NAME: PCWSTR = w!("PrettyWindowsDeskBoxRawMouseWnd");

thread_local! {
    static RAW_MOUSE_DETECTOR: std::cell::Cell<DesktopDoubleClickDetector> =
        const { std::cell::Cell::new(DesktopDoubleClickDetector::new()) };
}

unsafe extern "system" fn raw_mouse_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            let mut raw = std::mem::MaybeUninit::<RawInputMouse>::uninit();
            let mut cb_size = size_of::<RawInputMouse>() as u32;
            let copied = GetRawInputData(
                lparam.0,
                RID_INPUT,
                raw.as_mut_ptr().cast(),
                &mut cb_size,
                size_of::<RawInputHeader>() as u32,
            );
            if copied != u32::MAX && (copied as usize) >= size_of::<RawInputMouse>() {
                let data = raw.assume_init();
                let primary_down_flag = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                    RI_MOUSE_RIGHT_BUTTON_DOWN
                } else {
                    RI_MOUSE_LEFT_BUTTON_DOWN
                };
                if data.header.dw_type == RIM_TYPEMOUSE
                    && (data.mouse.us_button_flags & primary_down_flag) != 0
                {
                    let modifier_down = GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
                        || GetAsyncKeyState(VK_SHIFT.0 as i32) < 0
                        || GetAsyncKeyState(VK_MENU.0 as i32) < 0;
                    if modifier_down {
                        RAW_MOUSE_DETECTOR.with(|c| c.set(DesktopDoubleClickDetector::new()));
                    } else {
                        let mut pt = POINT::default();
                        if GetCursorPos(&mut pt).is_ok() {
                            let now_ms = GetTickCount();
                            let max_ms = GetDoubleClickTime().clamp(150, 1200);
                            let max_dx = (GetSystemMetrics(SM_CXDOUBLECLK) / 2).max(4);
                            let max_dy = (GetSystemMetrics(SM_CYDOUBLECLK) / 2).max(4);
                            let triggered = RAW_MOUSE_DETECTOR.with(|c| {
                                let mut det = c.get();
                                let hit =
                                    det.record_click(pt.x, pt.y, now_ms, max_ms, max_dx, max_dy);
                                c.set(det);
                                hit
                            });
                            if triggered {
                                let host_raw = DBLCLK_HOOK_HOST.load(Ordering::Acquire);
                                let notify_msg = DBLCLK_HOOK_MSG.load(Ordering::Acquire);
                                if host_raw != 0 && notify_msg != 0 {
                                    let target = HWND(host_raw as *mut core::ffi::c_void);
                                    let _ = PostMessageW(
                                        target,
                                        notify_msg,
                                        WPARAM(pt.x as isize as usize),
                                        LPARAM(pt.y as isize),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Asynchronous off-thread Raw Input (`RIDEV_INPUTSINK`) mouse double-click listener.
/// Unlike `WH_MOUSE_LL`, Raw Input never blocks the Windows input pipeline or stalls mouse dragging,
/// and never wakes the main UI thread on mouse-move events.
#[derive(Default)]
pub struct DesktopDoubleClickHook {
    stop: Option<Arc<AtomicBool>>,
    worker_hwnd: Option<Arc<AtomicIsize>>,
    thread: Option<JoinHandle<()>>,
}

impl DesktopDoubleClickHook {
    pub fn set_active(&mut self, active: bool, host_hwnd: HWND, notify_msg: u32) {
        if active && !host_hwnd.is_invalid() && notify_msg != 0 {
            DBLCLK_HOOK_HOST.store(host_hwnd.0 as isize, Ordering::Release);
            DBLCLK_HOOK_MSG.store(notify_msg, Ordering::Release);
            if self.thread.is_some() {
                return;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let worker_hwnd = Arc::new(AtomicIsize::new(0));
            let stop_c = Arc::clone(&stop);
            let hwnd_c = Arc::clone(&worker_hwnd);

            let handle = std::thread::Builder::new()
                .name("DeskBoxRawMouse".into())
                .spawn(move || unsafe {
                    let Ok(hinst) = GetModuleHandleW(None) else {
                        return;
                    };
                    RAW_MOUSE_CLASS_ONCE.call_once(|| {
                        let wc = WNDCLASSEXW {
                            cbSize: size_of::<WNDCLASSEXW>() as u32,
                            lpfnWndProc: Some(raw_mouse_wnd_proc),
                            hInstance: hinst.into(),
                            lpszClassName: RAW_MOUSE_CLASS_NAME,
                            ..Default::default()
                        };
                        let _ = RegisterClassExW(&wc);
                    });
                    let Ok(msg_hwnd) = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        RAW_MOUSE_CLASS_NAME,
                        w!(""),
                        WINDOW_STYLE(0),
                        0,
                        0,
                        0,
                        0,
                        HWND_MESSAGE,
                        None,
                        hinst,
                        None,
                    ) else {
                        return;
                    };
                    hwnd_c.store(msg_hwnd.0 as isize, Ordering::SeqCst);
                    if stop_c.load(Ordering::SeqCst) {
                        hwnd_c.store(0, Ordering::SeqCst);
                        let _ = DestroyWindow(msg_hwnd);
                        return;
                    }

                    let rid = RawInputDevice {
                        usage_page: HID_USAGE_PAGE_GENERIC,
                        usage: HID_USAGE_GENERIC_MOUSE,
                        flags: RIDEV_INPUTSINK,
                        hwnd_target: msg_hwnd,
                    };
                    let registered = RegisterRawInputDevices(
                        &rid,
                        1,
                        size_of::<RawInputDevice>() as u32,
                    )
                    .as_bool();
                    if registered {
                        let mut msg = MSG::default();
                        while !stop_c.load(Ordering::Acquire)
                            && GetMessageW(&mut msg, None, 0, 0).0 > 0
                        {
                            DispatchMessageW(&msg);
                        }
                        let rid_unreg = RawInputDevice {
                            usage_page: HID_USAGE_PAGE_GENERIC,
                            usage: HID_USAGE_GENERIC_MOUSE,
                            flags: RIDEV_REMOVE,
                            hwnd_target: HWND::default(),
                        };
                        let _ = RegisterRawInputDevices(
                            &rid_unreg,
                            1,
                            size_of::<RawInputDevice>() as u32,
                        );
                    }
                    hwnd_c.store(0, Ordering::Release);
                    let _ = DestroyWindow(msg_hwnd);
                });

            if let Ok(join) = handle {
                self.stop = Some(stop);
                self.worker_hwnd = Some(worker_hwnd);
                self.thread = Some(join);
            }
        } else {
            self.stop_worker();
            DBLCLK_HOOK_HOST.store(0, Ordering::Release);
            DBLCLK_HOOK_MSG.store(0, Ordering::Release);
        }
    }

    fn stop_worker(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(worker_hwnd) = self.worker_hwnd.take() {
            let raw = worker_hwnd.load(Ordering::SeqCst);
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(raw as *mut core::ffi::c_void),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
        if let Some(join) = self.thread.take() {
            let _ = join.join();
        }
    }
}

impl Drop for DesktopDoubleClickHook {
    fn drop(&mut self) {
        self.stop_worker();
        DBLCLK_HOOK_HOST.store(0, Ordering::Release);
        DBLCLK_HOOK_MSG.store(0, Ordering::Release);
    }
}

/// Returns `true` when `pt` sits directly over empty Windows desktop background space (not an app
/// window, not a DeskBox, not the taskbar, and not a visible desktop icon).
pub fn is_empty_desktop_point(pt: POINT) -> bool {
    let Some((desktop_host, defview)) = find_desktop_defview_host() else {
        return false;
    };
    unsafe {
        let hit = WindowFromPoint(pt);
        if hit.is_invalid() {
            return false;
        }
        let lv = FindWindowExW(defview, None, w!("SysListView32"), None)
            .ok()
            .filter(|h| !h.is_invalid());

        let is_desktop_surface = if lv.is_some_and(|h| h == hit)
            || hit == defview
            || hit == desktop_host
        {
            true
        } else {
            // Secondary monitor or Win11 wallpaper WorkerW belonging to explorer.exe.
            let mut host_pid = 0u32;
            let mut hit_pid = 0u32;
            let _ = GetWindowThreadProcessId(desktop_host, Some(&mut host_pid));
            let _ = GetWindowThreadProcessId(hit, Some(&mut hit_pid));
            if host_pid != 0 && hit_pid == host_pid && is_desktop_sized_rect(hit) {
                let mut cls_buf = [0u16; 64];
                let len = GetClassNameW(hit, &mut cls_buf);
                len > 0
                    && (eq_utf16_ascii(&cls_buf[..len as usize], "WorkerW")
                        || eq_utf16_ascii(&cls_buf[..len as usize], "Progman"))
            } else {
                false
            }
        };

        if !is_desktop_surface {
            return false;
        }

        // When desktop icons are currently visible, verify the user double-clicked empty
        // wallpaper space rather than a desktop icon (preventing accidental hide on app launch).
        if let Some(lv_hwnd) = lv {
            if IsWindowVisible(lv_hwnd).as_bool() {
                let mut sel_count: usize = 0;
                let ok_sel = SendMessageTimeoutW(
                    lv_hwnd,
                    LVM_GETSELECTEDCOUNT_MSG,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    50,
                    Some(&mut sel_count),
                );
                if ok_sel.0 == 0 || sel_count > 0 {
                    return false;
                }
                let mut hot_item: usize = usize::MAX;
                let ok_hot = SendMessageTimeoutW(
                    lv_hwnd,
                    LVM_GETHOTITEM_MSG,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    50,
                    Some(&mut hot_item),
                );
                if ok_hot.0 == 0 || (hot_item as isize) >= 0 {
                    return false;
                }
            }
        }

        true
    }
}

/// Non-destructively hides the Windows desktop `SysListView32` via `ShowWindow` (zero registry writes)
/// and automatically restores visibility if dropped while hidden.
#[derive(Default)]
pub struct DesktopIconGuard {
    want_hidden: bool,
    hidden_by_us: bool,
}

impl DesktopIconGuard {
    pub fn set_hidden(&mut self, hide: bool) {
        let explicitly_unhiding = self.want_hidden && !hide;
        self.want_hidden = hide;
        if explicitly_unhiding {
            self.hidden_by_us = true;
        }
        self.sync();
    }

    pub fn reapply_after_shell_restart(&mut self) {
        if self.want_hidden {
            self.hidden_by_us = false;
            self.sync();
        }
    }

    fn sync(&mut self) {
        let Some(lv) = find_desktop_listview() else {
            return;
        };
        unsafe {
            let currently_visible = IsWindowVisible(lv).as_bool();
            if self.want_hidden {
                if currently_visible {
                    let _ = ShowWindow(lv, SW_HIDE);
                }
                // Always record ownership while `want_hidden` is true so that even if a prior
                // instance exited abnormally leaving SysListView32 hidden, future restore/exit recovers it.
                self.hidden_by_us = true;
            } else if self.hidden_by_us {
                if !currently_visible {
                    let _ = ShowWindow(lv, SW_SHOW);
                }
                self.hidden_by_us = false;
            }
        }
    }

    pub fn restore_now(&mut self) {
        self.want_hidden = false;
        self.sync();
    }
}

impl Drop for DesktopIconGuard {
    fn drop(&mut self) {
        self.restore_now();
    }
}

/// Opens the Win11 modern modal folder picker and returns the selected filesystem directory.
/// Callers must dismiss any active popup menus and release `RefCell` borrows before invoking.
pub fn pick_folder_dialog(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)
            .ok()?;
        let title = HSTRING::from("选择要关联的文件夹");
        let _ = dialog.SetTitle(&title);
        if dialog.Show(owner).is_err() {
            return None;
        }
        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
    }
}

/// Launches a file, folder, application, or shortcut using Windows Shell default verb on the
/// persistent STA `ShellLauncher` worker thread (de-elevated via Explorer's `IShellDispatch2`
/// when running elevated so UI never blocks even after long lock/idle).
pub fn open_item_in_shell(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.is_empty() {
        return false;
    }
    crate::system::open_path_deelevated_async(&s);
    true
}

/// Opens a directory in Windows File Explorer asynchronously (de-elevated when running as admin).
pub fn open_folder_in_explorer(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    if s.is_empty() {
        return false;
    }
    crate::system::open_path_deelevated_async(&s);
    true
}

/// Moves or copies `sources` into `dest_dir` using Explorer's `SHFileOperationW` (supports Undo/conflicts).
/// Must be called outside any `RefCell` borrow because Windows may display a progress/conflict dialog.
pub fn shell_move_or_copy_files(
    owner: HWND,
    sources: &[PathBuf],
    dest_dir: &Path,
    copy: bool,
) -> bool {
    if sources.is_empty() || !dest_dir.is_dir() {
        return false;
    }

    let dest_key = super::config::normalize_path_key(&dest_dir.to_string_lossy());
    if dest_key.is_empty() {
        return false;
    }

    let mut from_buf: Vec<u16> = Vec::new();
    for src in sources {
        if src.as_os_str().is_empty() {
            continue;
        }
        let src_key = super::config::normalize_path_key(&src.to_string_lossy());
        if src_key.is_empty() || src_key == dest_key {
            continue;
        }
        // Prevent moving OR copying a folder into one of its own descendants (case-insensitive).
        let is_descendant = if src_key.ends_with('\\') {
            dest_key.starts_with(&src_key)
        } else {
            dest_key.starts_with(&src_key)
                && dest_key.as_bytes().get(src_key.len()) == Some(&b'\\')
        };
        if is_descendant {
            continue;
        }
        let wide: Vec<u16> = src.as_os_str().encode_wide().collect();
        if wide.is_empty() || wide.contains(&0) {
            continue;
        }
        from_buf.extend_from_slice(&wide);
        from_buf.push(0);
    }
    if from_buf.is_empty() {
        return false;
    }
    from_buf.push(0);

    let mut to_buf: Vec<u16> = dest_dir.as_os_str().encode_wide().collect();
    to_buf.push(0);
    to_buf.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: if copy { FO_COPY } else { FO_MOVE },
        pFrom: PCWSTR(from_buf.as_ptr()),
        pTo: PCWSTR(to_buf.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR).0 as u16,
        ..Default::default()
    };

    let code = unsafe { SHFileOperationW(&mut op) };
    code == 0 && !op.fAnyOperationsAborted.as_bool()
}

/// Queries work area, device name, and effective DPI for a specific `HMONITOR`.
pub fn query_monitor_info(mon: HMONITOR) -> MonitorWorkInfo {
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let ok = GetMonitorInfoW(mon, (&mut mi as *mut MONITORINFOEXW).cast()).as_bool();
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let dpi = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
            && dpi_x >= 96
        {
            dpi_x
        } else {
            96
        };
        if ok {
            let end = mi
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(mi.szDevice.len());
            MonitorWorkInfo {
                monitor_id: String::from_utf16_lossy(&mi.szDevice[..end]),
                work: mi.monitorInfo.rcWork,
                dpi,
            }
        } else {
            MonitorWorkInfo {
                monitor_id: String::new(),
                work: RECT {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1032,
                },
                dpi,
            }
        }
    }
}

pub fn monitor_info_at_point(pt: POINT) -> MonitorWorkInfo {
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    query_monitor_info(mon)
}

pub fn monitor_info_for_window(hwnd: HWND) -> MonitorWorkInfo {
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    query_monitor_info(mon)
}

/// Finds the monitor matching `monitor_id`, falling back cleanly to the primary display.
pub fn resolve_monitor_info(monitor_id: &str) -> MonitorWorkInfo {
    let trimmed = monitor_id.trim();
    if !trimmed.is_empty() {
        let monitors = enumerate_monitors();
        if let Some(found) = monitors
            .into_iter()
            .find(|m| m.monitor_id.eq_ignore_ascii_case(trimmed))
        {
            return found;
        }
    }
    let primary_mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST) };
    query_monitor_info(primary_mon)
}

/// Resolves clamped `(x_dip, y_dip, w_dip, h_dip, win_x, win_y, win_w, win_h, monitor)`
/// for a saved box specification using deterministic primary fallback when a saved monitor was unplugged.
pub fn resolve_box_window_geometry(
    monitor_id: &str,
    x_dip: f32,
    y_dip: f32,
    w_dip: f32,
    h_dip: f32,
    collapsed: bool,
) -> (f32, f32, f32, f32, i32, i32, i32, i32, MonitorWorkInfo) {
    let monitors = enumerate_monitors();
    if !monitors.is_empty() {
        let primary_mon =
            unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST) };
        let primary_id = query_monitor_info(primary_mon).monitor_id;
        let rects: Vec<MonitorWorkRect> = monitors
            .iter()
            .map(|m| MonitorWorkRect {
                monitor_id: m.monitor_id.clone(),
                left: m.work.left,
                top: m.work.top,
                right: m.work.right,
                bottom: m.work.bottom,
                dpi: m.dpi,
                is_primary: !primary_id.is_empty() && m.monitor_id.eq_ignore_ascii_case(&primary_id),
            })
            .collect();
        if let Some(res) = resolve_monitor_and_clamp_bounds(
            &rects,
            monitor_id,
            x_dip,
            y_dip,
            w_dip,
            h_dip,
            collapsed,
        ) {
            return (
                res.x_dip,
                res.y_dip,
                res.w_dip,
                res.h_dip,
                res.win_x,
                res.win_y,
                res.win_w,
                res.win_h,
                monitors[res.monitor_idx].clone(),
            );
        }
    }

    let info = resolve_monitor_info(monitor_id);
    let (cx, cy, cw, ch, wx, wy, ww, wh) = clamp_box_bounds_to_work_area(
        x_dip,
        y_dip,
        w_dip,
        h_dip,
        collapsed,
        info.work.left,
        info.work.top,
        info.work.right,
        info.work.bottom,
        info.dpi,
    );
    (cx, cy, cw, ch, wx, wy, ww, wh, info)
}

/// Computes the deterministic monitor-topology fingerprint using physical `rcMonitor` dimensions
/// and effective DPI (insensitive to taskbar height/auto-hide changes).
pub fn current_monitor_topology_key() -> String {
    unsafe extern "system" fn enum_proc(
        mon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<super::config::MonitorTopologyEntry>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(mon, (&mut mi as *mut MONITORINFOEXW).cast()).as_bool() {
            let end = mi
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(mi.szDevice.len());
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let dpi = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 96
            {
                dpi_x
            } else {
                96
            };
            let rc = mi.monitorInfo.rcMonitor;
            list.push(super::config::MonitorTopologyEntry {
                monitor_id: String::from_utf16_lossy(&mi.szDevice[..end]),
                width_px: (rc.right - rc.left).abs(),
                height_px: (rc.bottom - rc.top).abs(),
                dpi,
            });
        }
        BOOL(1)
    }

    let mut entries = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut entries as *mut Vec<super::config::MonitorTopologyEntry> as isize),
        );
    }
    super::config::compute_monitor_topology_key(&entries)
}

fn enumerate_monitors() -> Vec<MonitorWorkInfo> {
    unsafe extern "system" fn enum_proc(
        mon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam.0 as *mut Vec<MonitorWorkInfo>);
        list.push(query_monitor_info(mon));
        BOOL(1)
    }

    let mut list = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(enum_proc),
            LPARAM(&mut list as *mut Vec<MonitorWorkInfo> as isize),
        );
    }
    list
}
