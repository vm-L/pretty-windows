use super::overlay_guard::is_any_backdrop_above;
use std::mem::size_of;
use std::sync::OnceLock;
use windows::core::{s, w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXCLUDED_FROM_PEEK, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetAncestor, GetClassNameW, GetDesktopWindow, GetForegroundWindow,
    GetLayeredWindowAttributes, GetShellWindow, GetTopWindow, GetWindow, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SetWindowPos, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, GW_HWNDPREV, GW_OWNER,
    HWND_TOPMOST, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSIZE, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_THICKFRAME,
};

/// Exempts a floating taskbar widget from Windows Aero Peek / Show Desktop fade.
pub fn exclude_from_peek(hwnd: HWND) {
    let val: u32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_EXCLUDED_FROM_PEEK,
            (&val as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

fn window_class_name(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

fn window_process_basename(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            hproc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(hproc);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(super::extract_exe_basename(&path).to_string())
    }
}

/// Returns `true` if `hwnd` belongs to Windows desktop shell or modern tray/start/search flyouts.
pub fn is_shell_or_flyout_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let class_name = window_class_name(hwnd);
    if class_name
        .as_deref()
        .is_some_and(super::is_shell_or_flyout_class_name)
    {
        return true;
    }
    let exe_name = window_process_basename(hwnd);
    super::is_shell_or_flyout_window_identity(
        class_name.as_deref().unwrap_or(""),
        exe_name.as_deref(),
    )
}

unsafe fn is_taskbar_summoning_shell_window(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let class_name = window_class_name(hwnd);
    if super::is_taskbar_summoning_shell_window_identity(class_name.as_deref().unwrap_or(""), None) {
        return true;
    }
    let exe_name = window_process_basename(hwnd);
    super::is_taskbar_summoning_shell_window_identity(
        class_name.as_deref().unwrap_or(""),
        exe_name.as_deref(),
    )
}

type GetWindowBandFn = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;

fn load_get_window_band() -> Option<GetWindowBandFn> {
    static CACHE: OnceLock<Option<GetWindowBandFn>> = OnceLock::new();
    *CACHE.get_or_init(|| unsafe {
        let hmod = GetModuleHandleW(w!("user32.dll"))
            .ok()
            .or_else(|| {
                LoadLibraryExW(w!("user32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()
            })?;
        let proc = GetProcAddress(hmod, s!("GetWindowBand"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            GetWindowBandFn,
        >(proc))
    })
}

pub fn window_band(hwnd: HWND) -> Option<u32> {
    if hwnd.is_invalid() {
        return None;
    }
    let f = load_get_window_band()?;
    let mut band = 0u32;
    unsafe { f(hwnd, &mut band).as_bool().then_some(band) }
}

pub(super) fn is_window_above(upper: HWND, lower: HWND) -> bool {
    if upper.is_invalid() || lower.is_invalid() || upper == lower {
        return false;
    }
    unsafe {
        if !IsWindow(upper).as_bool() || !IsWindow(lower).as_bool() {
            return false;
        }
        if let (Some(ub), Some(lb)) = (window_band(upper), window_band(lower)) {
            if ub != lb {
                return ub > lb;
            }
        }
        let mut cur = GetTopWindow(None).unwrap_or_default();
        for _ in 0..8192 {
            if cur.is_invalid() {
                break;
            }
            if cur == upper {
                return true;
            }
            if cur == lower {
                return false;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
        let mut walk = lower;
        for _ in 0..256 {
            match GetWindow(walk, GW_HWNDPREV) {
                Ok(prev) if !prev.is_invalid() => {
                    if prev == upper {
                        return true;
                    }
                    walk = prev;
                }
                _ => break,
            }
        }
        false
    }
}

pub(super) fn is_taskbar_above_window(bar_hwnd: HWND, taskbar_hwnd: HWND) -> bool {
    is_window_above(taskbar_hwnd, bar_hwnd)
}

unsafe fn is_window_cloaked(hwnd: HWND) -> bool {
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

unsafe fn is_zero_alpha_layered_window(hwnd: HWND, ex_style: u32) -> bool {
    if (ex_style & WS_EX_LAYERED.0) == 0 || (ex_style & WS_EX_NOREDIRECTIONBITMAP.0) != 0 {
        return false;
    }
    let mut alpha = 255u8;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
    GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
        && (flags & LWA_ALPHA) == LWA_ALPHA
        && alpha == 0
}

unsafe fn query_window_rects(hwnd: HWND) -> Option<([i32; 4], Option<[i32; 4]>)> {
    let mut ext_rect = RECT::default();
    let ext = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut ext_rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_ok()
    .then_some([
        ext_rect.left,
        ext_rect.top,
        ext_rect.right,
        ext_rect.bottom,
    ]);
    let mut win_rect = RECT::default();
    if GetWindowRect(hwnd, &mut win_rect).is_ok() {
        Some((
            [
                win_rect.left,
                win_rect.top,
                win_rect.right,
                win_rect.bottom,
            ],
            ext,
        ))
    } else {
        ext.map(|e| (e, Some(e)))
    }
}

unsafe fn find_visible_taskbar_on_monitor(
    mon: windows::Win32::Graphics::Gdi::HMONITOR,
) -> Option<HWND> {
    for cls in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut prev = HWND::default();
        for _ in 0..32 {
            let Ok(hwnd) = FindWindowExW(None, prev, cls, None) else {
                break;
            };
            if hwnd.is_invalid() || hwnd == prev {
                break;
            }
            prev = hwnd;
            if IsWindowVisible(hwnd).as_bool()
                && MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) == mon
            {
                return Some(hwnd);
            }
        }
    }
    None
}

unsafe fn window_covers_monitor_as_fullscreen(
    target: HWND,
    anchor_mon: windows::Win32::Graphics::Gdi::HMONITOR,
    mon_rect: &MONITORINFO,
) -> bool {
    if target.is_invalid()
        || target == GetShellWindow()
        || target == GetDesktopWindow()
        || !IsWindowVisible(target).as_bool()
        || IsIconic(target).as_bool()
        || is_window_cloaked(target)
        || is_shell_or_flyout_window(target)
    {
        return false;
    }

    let ex_style = GetWindowLongW(target, GWL_EXSTYLE) as u32;
    if (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_TRANSPARENT.0)) != 0
        || is_zero_alpha_layered_window(target, ex_style)
    {
        return false;
    }

    if let Ok(owner) = GetWindow(target, GW_OWNER) {
        if !owner.is_invalid() && is_shell_or_flyout_window(owner) {
            return false;
        }
    }

    if MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST) != anchor_mon {
        return false;
    }

    // Ordinary maximized desktop windows only match `rcMonitor` when the taskbar auto-hides (`rcWork == rcMonitor`).
    let style = GetWindowLongW(target, GWL_STYLE) as u32;
    let is_normal_maximized = mon_rect.rcWork == mon_rect.rcMonitor
        && IsZoomed(target).as_bool()
        && (style & WS_CAPTION.0) == WS_CAPTION.0
        && (style & WS_THICKFRAME.0) != 0;
    if is_normal_maximized {
        return false;
    }

    let Some((win_rect, ext_rect)) = query_window_rects(target) else {
        return false;
    };
    let mon_arr = [
        mon_rect.rcMonitor.left,
        mon_rect.rcMonitor.top,
        mon_rect.rcMonitor.right,
        mon_rect.rcMonitor.bottom,
    ];
    super::window_bounds_cover_monitor(win_rect, ext_rect, mon_arr)
}

unsafe fn detect_fullscreen_on_monitor(anchor_hwnd: HWND) -> bool {
    let anchor_mon = MonitorFromWindow(anchor_hwnd, MONITOR_DEFAULTTONEAREST);
    if let Some(tb_hwnd) = find_visible_taskbar_on_monitor(anchor_mon) {
        if is_fullscreen_occluding_taskbar(tb_hwnd) {
            return true;
        }
    }

    if let Ok(state) = SHQueryUserNotificationState() {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
            let fg = GetForegroundWindow();
            if fg.is_invalid() {
                return true;
            }
            let root = GetAncestor(fg, GA_ROOT);
            let fg_root = if root.is_invalid() { fg } else { root };
            if MonitorFromWindow(fg_root, MONITOR_DEFAULTTONEAREST) == anchor_mon {
                return true;
            }
        }
    }

    let fg = GetForegroundWindow();
    if fg.is_invalid() {
        return false;
    }
    let root = GetAncestor(fg, GA_ROOT);
    let target = if root.is_invalid() { fg } else { root };
    if target == anchor_hwnd {
        return false;
    }

    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(anchor_mon, &mut mi).as_bool() {
        return false;
    }

    if window_covers_monitor_as_fullscreen(target, anchor_mon, &mi) {
        return true;
    }
    if let Ok(owner) = GetWindow(target, GW_OWNER) {
        if !owner.is_invalid() && owner != anchor_hwnd {
            let owner_root = GetAncestor(owner, GA_ROOT);
            let owner_target = if owner_root.is_invalid() {
                owner
            } else {
                owner_root
            };
            if owner_target != anchor_hwnd
                && window_covers_monitor_as_fullscreen(owner_target, anchor_mon, &mi)
            {
                return true;
            }
        }
    }
    false
}

/// Returns `true` when the active session is in exclusive D3D fullscreen or presentation mode
/// (`QUNS_RUNNING_D3D_FULL_SCREEN` / `QUNS_PRESENTATION_MODE`).
///
/// Regular borderless fullscreen windows and desktop video players intentionally return `false`
/// so custom translucent overlays (such as the hardware OSD capsule backdrop) can remain active
/// unless occluded by an external topmost window.
pub fn is_exclusive_fullscreen_or_presentation() -> bool {
    unsafe {
        SHQueryUserNotificationState().is_ok_and(|state| {
            state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE
        })
    }
}

/// Returns `true` when an exclusive fullscreen, presentation-mode, or borderless fullscreen
/// (fullscreen-windowed) foreground window covers `anchor_hwnd`'s monitor.
pub fn is_fullscreen_active_on_monitor(anchor_hwnd: HWND) -> bool {
    unsafe { detect_fullscreen_on_monitor(anchor_hwnd) }
}

/// Detects whether a genuine fullscreen/presentation window is currently occluding `taskbar_hwnd`.
///
/// Desktop surfaces (`Progman`/`WorkerW`), system shell flyouts (Quick Settings, Start Menu,
/// Search, TextInputHost, Explorer-hosted `CoreWindow`), DWM-cloaked/minimized/zero-alpha windows,
/// and windows ordered below `taskbar_hwnd` in Z-order (such as after `Win+D`) do not count.
pub fn is_fullscreen_occluding_taskbar(taskbar_hwnd: HWND) -> bool {
    unsafe {
        if taskbar_hwnd.is_invalid()
            || !IsWindowVisible(taskbar_hwnd).as_bool()
            || is_window_cloaked(taskbar_hwnd)
        {
            return true;
        }

        let tb_mon = MonitorFromWindow(taskbar_hwnd, MONITOR_DEFAULTTONEAREST);
        let tb_band = window_band(taskbar_hwnd);
        let tb_is_topmost =
            (GetWindowLongW(taskbar_hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
        let my_pid = GetCurrentProcessId();

        let fg = GetForegroundWindow();
        if !fg.is_invalid() {
            let root = GetAncestor(fg, GA_ROOT);
            let fg_root = if root.is_invalid() { fg } else { root };
            if IsWindowVisible(fg_root).as_bool()
                && !IsIconic(fg_root).as_bool()
                && !is_window_cloaked(fg_root)
                && MonitorFromWindow(fg_root, MONITOR_DEFAULTTONEAREST) == tb_mon
                && is_taskbar_summoning_shell_window(fg_root)
            {
                return false;
            }
        }

        if let Ok(state) = SHQueryUserNotificationState() {
            if state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE {
                if fg.is_invalid() {
                    if tb_band.unwrap_or(1) <= 1 && !tb_is_topmost {
                        return true;
                    }
                } else {
                    let root = GetAncestor(fg, GA_ROOT);
                    let fg_root = if root.is_invalid() { fg } else { root };
                    let mut fg_pid = 0u32;
                    let _ = GetWindowThreadProcessId(fg_root, Some(&mut fg_pid));
                    if fg_pid != 0
                        && fg_pid != my_pid
                        && !IsIconic(fg_root).as_bool()
                        && !is_window_cloaked(fg_root)
                        && !is_shell_or_flyout_window(fg_root)
                        && MonitorFromWindow(fg_root, MONITOR_DEFAULTTONEAREST) == tb_mon
                        && !is_window_above(taskbar_hwnd, fg_root)
                    {
                        return true;
                    }
                }
            }
        }

        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(tb_mon, &mut mi).as_bool() {
            return false;
        }
        let mut tb_rect = RECT::default();
        if GetWindowRect(taskbar_hwnd, &mut tb_rect).is_err() {
            return false;
        }
        let mon_arr = [
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right,
            mi.rcMonitor.bottom,
        ];
        let tb_arr = [tb_rect.left, tb_rect.top, tb_rect.right, tb_rect.bottom];
        let shell_wnd = GetShellWindow();
        let desktop_wnd = GetDesktopWindow();

        let mut cur = GetTopWindow(None).unwrap_or_default();
        for _ in 0..8192 {
            if cur.is_invalid() || cur == taskbar_hwnd {
                break;
            }
            let same_or_higher_band = match (window_band(cur), tb_band) {
                (Some(cb), Some(tb)) => cb >= tb,
                _ => true,
            };
            if same_or_higher_band
                && IsWindowVisible(cur).as_bool()
                && !IsIconic(cur).as_bool()
                && cur != shell_wnd
                && cur != desktop_wnd
            {
                let ex_style = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
                if (ex_style & WS_EX_TRANSPARENT.0) == 0
                    && !is_zero_alpha_layered_window(cur, ex_style)
                    && !is_window_cloaked(cur)
                {
                    let mut pid = 0u32;
                    let _ = GetWindowThreadProcessId(cur, Some(&mut pid));
                    let skip_owner = GetWindow(cur, GW_OWNER).ok().is_some_and(|owner| {
                        !owner.is_invalid() && is_shell_or_flyout_window(owner)
                    });
                    if pid != 0
                        && pid != my_pid
                        && !is_shell_or_flyout_window(cur)
                        && !skip_owner
                    {
                        if let Some((win_rect, ext_rect)) = query_window_rects(cur) {
                            let same_mon =
                                MonitorFromWindow(cur, MONITOR_DEFAULTTONEAREST) == tb_mon;
                            if super::window_bounds_occlude_taskbar(
                                win_rect,
                                ext_rect,
                                mon_arr,
                                tb_arr,
                                tb_is_topmost,
                                same_mon,
                            ) {
                                return true;
                            }
                        }
                    }
                }
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }

        false
    }
}

unsafe fn is_external_topmost_window_intersecting(
    cur: HWND,
    my_pid: u32,
    card_arr: [i32; 4],
) -> bool {
    if !IsWindowVisible(cur).as_bool() {
        return false;
    }
    let mut cloaked: u32 = 0;
    let is_cloaked = DwmGetWindowAttribute(
        cur,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0;
    if is_cloaked {
        return false;
    }
    let ex = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
    if (ex & WS_EX_NOREDIRECTIONBITMAP.0) != 0 && window_band(cur).is_some_and(|b| b > 2) {
        return false;
    }
    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(cur, Some(&mut pid));
    if pid == 0
        || pid == my_pid
        || is_shell_or_flyout_window(cur)
    {
        return false;
    }
    let mut r = RECT::default();
    let got_rect = DwmGetWindowAttribute(
        cur,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut r as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_ok()
        || GetWindowRect(cur, &mut r).is_ok();
    got_rect && super::rects_intersect([r.left, r.top, r.right, r.bottom], card_arr)
}

/// Returns `true` when the `band=1` `ShellCardGlassBackdrop` behind the OSD would fail to
/// composite cleanly above foreground content: either the system is in D3D exclusive fullscreen /
/// presentation mode, or an external `WS_EX_TOPMOST` window overlaps `card_rect`.
///
/// In those cases the OSD switches to calibrated inline XAML translucent glass (`band=18`)
/// instead of hiding its backdrop altogether.
pub fn should_suppress_osd_backdrop(osd_host_hwnd: HWND, card_rect: RECT) -> bool {
    if is_exclusive_fullscreen_or_presentation() {
        return true;
    }
    unsafe {
        let my_pid = GetCurrentProcessId();
        let card_arr = [
            card_rect.left,
            card_rect.top,
            card_rect.right,
            card_rect.bottom,
        ];
        let mut cur = GetTopWindow(None).unwrap_or_default();
        for _ in 0..64 {
            if cur.is_invalid() {
                break;
            }
            let ex = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOPMOST.0) == 0 {
                break;
            }
            if cur != osd_host_hwnd
                && is_external_topmost_window_intersecting(cur, my_pid, card_arr)
            {
                return true;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    false
}

/// Returns `true` when the behind-ToolTip `ShellCardGlassBackdrop` would be occluded or fail to
/// composite cleanly: either the session is in D3D exclusive fullscreen / presentation mode, or an
/// external `WS_EX_TOPMOST` window strictly above `tooltip_host_hwnd` overlaps `card_rect`.
///
/// Windows ordered below `tooltip_host_hwnd` in the topmost band (such as the taskbar overflow
/// island or taskbar itself) do not occlude the backdrop anchored right behind `tooltip_host_hwnd`.
pub fn should_suppress_tooltip_backdrop(tooltip_host_hwnd: HWND, card_rect: RECT) -> bool {
    if is_exclusive_fullscreen_or_presentation() {
        return true;
    }
    unsafe {
        let my_pid = GetCurrentProcessId();
        let card_arr = [
            card_rect.left,
            card_rect.top,
            card_rect.right,
            card_rect.bottom,
        ];
        let mut cur = GetTopWindow(None).unwrap_or_default();
        for _ in 0..64 {
            if cur.is_invalid() || cur == tooltip_host_hwnd {
                break;
            }
            let ex = GetWindowLongW(cur, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOPMOST.0) == 0 {
                break;
            }
            if is_external_topmost_window_intersecting(cur, my_pid, card_arr) {
                return true;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    false
}

/// Places `bar_hwnd` immediately above `taskbar_hwnd` without covering higher shell flyouts,
/// falling back to `HWND_TOPMOST` when needed (and avoiding cross-band thrashing when the
/// taskbar is temporarily elevated by shell UI such as the Start Menu).
pub fn ensure_window_above_taskbar(bar_hwnd: HWND, taskbar_hwnd: HWND) {
    unsafe {
        if bar_hwnd.is_invalid()
            || taskbar_hwnd.is_invalid()
            || !IsWindowVisible(bar_hwnd).as_bool()
        {
            return;
        }

        let bar_band = window_band(bar_hwnd);
        let tb_band = window_band(taskbar_hwnd);
        if matches!((bar_band, tb_band), (Some(bb), Some(tb)) if tb > bb) {
            let is_topmost =
                (GetWindowLongW(bar_hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0;
            if is_topmost
                && !is_any_backdrop_above(bar_hwnd)
                && !is_occluded_by_same_band_topmost(bar_hwnd)
            {
                return;
            }
            let _ = SetWindowPos(
                bar_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            return;
        }

        if !is_taskbar_above_window(bar_hwnd, taskbar_hwnd) {
            if !is_any_backdrop_above(bar_hwnd) {
                return;
            }
            let _ = SetWindowPos(
                bar_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            return;
        }

        if let Ok(above_tb) = GetWindow(taskbar_hwnd, GW_HWNDPREV) {
            if !above_tb.is_invalid() && above_tb != bar_hwnd {
                let same_band = match (bar_band, window_band(above_tb)) {
                    (Some(bb), Some(ab)) => bb == ab,
                    _ => true,
                };
                if same_band {
                    let _ = SetWindowPos(
                        bar_hwnd,
                        above_tb,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                    if !is_taskbar_above_window(bar_hwnd, taskbar_hwnd) {
                        return;
                    }
                }
            }
        }

        let _ = SetWindowPos(
            bar_hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Resolves the Z-order anchor (`insert_after`) for the overflow flyout backdrop window.
/// Same-band overlays insert right after `ov_hwnd`; higher-band shell flyouts sit above
/// normal topmost windows via `HWND_TOPMOST` while staying underneath the flyout's own band.
pub fn overflow_backdrop_anchor(ov_hwnd: HWND, backdrop_hwnd: HWND) -> HWND {
    if ov_hwnd.is_invalid() {
        return HWND_TOPMOST;
    }
    match (window_band(ov_hwnd), window_band(backdrop_hwnd)) {
        (Some(ob), Some(bb)) if ob == bb => ov_hwnd,
        _ => HWND_TOPMOST,
    }
}

/// Returns `true` when any visible, uncloaked external topmost window in the same ZBID band
/// overlaps `hwnd`.
pub fn is_occluded_by_same_band_topmost(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let my_pid = unsafe { GetCurrentProcessId() };
    let my_band = window_band(hwnd);
    let mut target_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut target_rect) }.is_err() {
        return false;
    }
    let mut cur = hwnd;
    for _ in 0..256 {
        let Ok(prev) = (unsafe { GetWindow(cur, GW_HWNDPREV) }) else {
            break;
        };
        if prev.is_invalid() || prev == cur {
            break;
        }
        cur = prev;
        if !unsafe { IsWindowVisible(cur).as_bool() } {
            continue;
        }
        let mut cloaked = 0u32;
        let is_cloaked = unsafe {
            DwmGetWindowAttribute(
                cur,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
        .is_ok()
            && cloaked != 0;
        if is_cloaked {
            continue;
        }
        let ex = unsafe { GetWindowLongW(cur, GWL_EXSTYLE) as u32 };
        if (ex & WS_EX_TOPMOST.0) == 0 {
            continue;
        }
        if (ex & WS_EX_TRANSPARENT.0) != 0
            || unsafe { is_zero_alpha_layered_window(cur, ex) }
            || is_shell_or_flyout_window(cur)
        {
            continue;
        }
        if window_band(cur) != my_band {
            continue;
        }
        let mut cur_rect = RECT::default();
        let overlaps = unsafe { GetWindowRect(cur, &mut cur_rect) }.is_ok()
            && cur_rect.right > target_rect.left
            && cur_rect.left < target_rect.right
            && cur_rect.bottom > target_rect.top
            && cur_rect.top < target_rect.bottom;
        if !overlaps {
            continue;
        }
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(cur, Some(&mut pid));
        }
        if pid != 0 && pid != my_pid {
            return true;
        }
    }
    false
}
