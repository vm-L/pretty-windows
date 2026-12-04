//! Windows shell launchers (`ms-settings:` URIs, executables) for MonitorBar.

#[cfg(windows)]
use std::path::Path;
#[cfg(windows)]
use windows::core::{w, HSTRING, PCWSTR};
#[cfg(windows)]
use windows::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Launches an executable, shortcut, document, or `ms-settings:` URI via `ShellExecuteW`.
#[cfg(windows)]
pub fn open_shell_target(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return false;
    }
    let wide_target = HSTRING::from(trimmed);
    let target_path = Path::new(trimmed);
    let wide_dir = if target_path.is_file() {
        target_path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .map(HSTRING::from)
    } else {
        None
    };
    let dir_ptr = wide_dir
        .as_ref()
        .map_or(PCWSTR::null(), |dir| PCWSTR(dir.as_ptr()));
    let ret = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_target.as_ptr()),
            PCWSTR::null(),
            dir_ptr,
            SW_SHOWNORMAL,
        )
    };
    (ret.0 as isize) > 32
}
