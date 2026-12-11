//! Process elevation inspection, UAC relaunch, Explorer-token de-elevated launching,
//! and Task Scheduler highest-privilege autostart management.

use std::io::Write;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, HANDLE, HLOCAL, HWND,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenElevation, TokenPrimary,
    TokenUser, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows::Win32::System::Threading::{
    CreateProcessW, CreateProcessWithTokenW, GetCurrentProcess, OpenMutexW, OpenProcess,
    OpenProcessToken, WaitForSingleObject, CREATE_NO_WINDOW, LOGON_WITH_PROFILE,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, FindWindowW, GetShellWindow, GetWindowThreadProcessId,
    MSGFLT_ALLOW, SW_SHOWNORMAL, WM_COPYDATA, WM_DROPFILES,
};

pub const SINGLE_INSTANCE_MUTEX_NAME: PCWSTR = w!("Local\\PrettyWindows_SingleInstance_Mutex");
const TRAY_HOST_CLASS_NAME: PCWSTR = w!("PrettyWindowsTrayHostWnd");
const ELEVATED_TASK_NAME: &str = "PrettyWindowsAutostart";
const TASK_CACHE_TREE_KEY: PCWSTR = w!(
    "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Schedule\\TaskCache\\Tree\\PrettyWindowsAutostart"
);
const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;

/// Detects whether another `PrettyWindows.exe` instance (normal OR elevated) is already active
/// using both the named mutex (treating `ERROR_ACCESS_DENIED` as an existing elevated instance)
/// and the tray host window class across integrity levels.
pub fn is_another_instance_running() -> bool {
    unsafe {
        if let Ok(hwnd) = FindWindowW(TRAY_HOST_CLASS_NAME, None) {
            if !hwnd.0.is_null() {
                return true;
            }
        }
        match OpenMutexW(
            windows::Win32::System::Threading::SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE_ACCESS),
            false,
            SINGLE_INSTANCE_MUTEX_NAME,
        ) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => GetLastError() == ERROR_ACCESS_DENIED,
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Quotes a single argument per Windows `CommandLineToArgvW` / CRT parsing rules, properly
/// doubling backslashes before quotes and trailing backslashes (e.g. `C:\` -> `"C:\\"`).
fn quote_windows_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 4);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

fn system_dir_path() -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    } else {
        PathBuf::from(r"C:\Windows\System32")
    }
}

fn windows_dir_path() -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if n > 0 && n < buf.len() {
        PathBuf::from(String::from_utf16_lossy(&buf[..n]))
    } else {
        PathBuf::from(r"C:\Windows")
    }
}

fn system32_exe(name: &str) -> String {
    system_dir_path().join(name).to_string_lossy().into_owned()
}

fn windows_exe(name: &str) -> String {
    windows_dir_path().join(name).to_string_lossy().into_owned()
}

/// Returns `true` when the current `PrettyWindows.exe` process runs with an elevated administrator token.
pub fn is_process_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Allows a specific window message through UIPI when running elevated
/// (e.g. `TaskbarCreated` broadcast by medium-integrity `explorer.exe`).
pub fn allow_window_message_uipi(hwnd: HWND, msg: u32) {
    if !is_process_elevated() || hwnd.0.is_null() || msg == 0 {
        return;
    }
    unsafe {
        let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
    }
}

/// Allows drag-and-drop messages through UIPI when the process runs elevated (keeps DeskBox DnD working).
pub fn allow_drag_drop_uipi(hwnd: HWND) {
    if !is_process_elevated() || hwnd.0.is_null() {
        return;
    }
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    unsafe {
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_DROPFILES, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_COPYGLOBALDATA, MSGFLT_ALLOW, None);
    }
}

/// Relaunches the current executable with Administrator privileges via UAC (`runas`).
/// Passes `--wait-relaunch` so the new instance waits briefly for the old instance's single-instance mutex.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe_w: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dir_w: Option<Vec<u16>> = exe.parent().map(|p| {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    });
    let params_w = to_wide_null("--wait-relaunch");
    unsafe {
        let res = ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            dir_w
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

/// Opens a file/folder or launches an executable using the non-elevated Explorer desktop user token
/// when running elevated (falls back to normal `ShellExecuteW` when already non-elevated).
pub fn open_path_deelevated(path: &str) -> bool {
    if !is_process_elevated() {
        return shell_execute_open(path, None);
    }
    // Delegate via trusted absolute `%SystemRoot%\explorer.exe` under medium-integrity Explorer token.
    let explorer = windows_exe("explorer.exe");
    let cmd = format!(
        "{} {}",
        quote_windows_arg(&explorer),
        quote_windows_arg(path)
    );
    if launch_with_explorer_token(&explorer, &cmd, SW_SHOWNORMAL.0 as u16) {
        return true;
    }
    shell_execute_open(path, None)
}

/// Opens Explorer with `path` selected (de-elevated when running as administrator).
pub fn open_containing_folder_deelevated(path: &str) -> bool {
    let explorer = windows_exe("explorer.exe");
    let select_arg = format!("/select,{}", quote_windows_arg(path));
    if is_process_elevated() {
        let cmd = format!("{} {}", quote_windows_arg(&explorer), select_arg);
        if launch_with_explorer_token(&explorer, &cmd, SW_SHOWNORMAL.0 as u16) {
            return true;
        }
    }
    shell_execute_open(&explorer, Some(&select_arg))
}

/// Launches Windows Notepad (`%SystemRoot%\System32\notepad.exe`) to edit `file_path`,
/// de-elevated when running as admin.
pub fn launch_notepad_deelevated(file_path: &Path) -> bool {
    let notepad = system32_exe("notepad.exe");
    let path_str = file_path.to_string_lossy();
    let quoted_path = quote_windows_arg(&path_str);
    if is_process_elevated() {
        let cmd = format!("{} {}", quote_windows_arg(&notepad), quoted_path);
        if launch_with_explorer_token(&notepad, &cmd, SW_SHOWNORMAL.0 as u16) {
            return true;
        }
    }
    shell_execute_open(&notepad, Some(&quoted_path))
}

fn shell_execute_open(file: &str, params: Option<&str>) -> bool {
    let file_w = to_wide_null(file);
    let params_w = params.map(to_wide_null);
    unsafe {
        let res = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(file_w.as_ptr()),
            params_w
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            None,
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

/// Launches `app_path` / `command_line` with the medium-integrity primary token duplicated
/// from `GetShellWindow()` (`explorer.exe`). Always passes explicit `lpApplicationName` (CWE-426 safe).
fn launch_with_explorer_token(app_path: &str, command_line: &str, show_cmd: u16) -> bool {
    unsafe {
        let shell_hwnd = GetShellWindow();
        if shell_hwnd.0.is_null() {
            return false;
        }
        let mut shell_pid = 0u32;
        GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid));
        if shell_pid == 0 {
            return false;
        }
        let Ok(shell_proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid)
        else {
            return false;
        };
        let mut shell_token = HANDLE::default();
        let opened = OpenProcessToken(shell_proc, TOKEN_DUPLICATE, &mut shell_token).is_ok();
        let _ = CloseHandle(shell_proc);
        if !opened {
            return false;
        }
        let mut primary_token = HANDLE::default();
        let dup_ok = DuplicateTokenEx(
            shell_token,
            TOKEN_QUERY
                | TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_token,
        )
        .is_ok();
        let _ = CloseHandle(shell_token);
        if !dup_ok {
            return false;
        }

        let app_w = to_wide_null(app_path);
        let mut cmd_w = to_wide_null(command_line);
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: show_cmd,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let created = CreateProcessWithTokenW(
            primary_token,
            LOGON_WITH_PROFILE,
            PCWSTR(app_w.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            Default::default(),
            None,
            None,
            &si,
            &mut pi,
        )
        .is_ok();
        let _ = CloseHandle(primary_token);
        if created {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
        created
    }
}

/// Runs trusted `%SystemRoot%\System32\schtasks.exe` silently with no console window and returns its exit code.
fn run_schtasks(args: &str) -> Option<u32> {
    let schtasks = system32_exe("schtasks.exe");
    let app_w = to_wide_null(&schtasks);
    let mut cmd_w = to_wide_null(&format!("{} {args}", quote_windows_arg(&schtasks)));
    unsafe {
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        if CreateProcessW(
            PCWSTR(app_w.as_ptr()),
            PWSTR(cmd_w.as_mut_ptr()),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            None,
            &si,
            &mut pi,
        )
        .is_err()
        {
            return None;
        }
        let _ = WaitForSingleObject(pi.hProcess, 15_000);
        let mut exit_code = 1u32;
        let _ =
            windows::Win32::System::Threading::GetExitCodeProcess(pi.hProcess, &mut exit_code);
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        Some(exit_code)
    }
}

/// Returns `true` when the highest-privilege Task Scheduler autostart task exists.
/// Uses an instant read-only TaskCache registry lookup (zero subprocess spawn on the UI thread).
pub fn is_elevated_autostart_task_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, TASK_CACHE_TREE_KEY, 0, KEY_READ, &mut hkey).0 == 0 {
            let _ = RegCloseKey(hkey);
            true
        } else {
            false
        }
    }
}

/// Returns the current interactive user's SID string (e.g. `"S-1-5-21-..."`) from the process token.
fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        // Align buffer to `u64` (>= `align_of::<TOKEN_USER>()`) before casting.
        let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * size_of::<u64>()) as u32,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return None;
        }
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut sid_pwstr = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid_pwstr).ok()?;
        let sid_str = sid_pwstr.to_string().ok();
        let _ = LocalFree(HLOCAL(sid_pwstr.0.cast()));
        sid_str.filter(|s| !s.is_empty())
    }
}

/// Creates/updates the UAC-free highest-privilege logon task (`PrettyWindowsAutostart`) for `exe_path`.
/// Binds the current user SID on both `<LogonTrigger>` and `<Principal>` (required by `InteractiveToken`),
/// writes an exclusive UTF-16LE XML file in `%SystemRoot%\Temp`, and falls back to direct `schtasks` flags
/// if XML import fails.
pub fn install_elevated_autostart_task(exe_path: &Path) -> bool {
    let exe_str = exe_path.to_string_lossy();
    let working_dir = exe_path.parent().map(|p| p.to_string_lossy());

    if let Some(user_sid) = current_user_sid_string() {
        let xml = super::build_elevated_autostart_task_xml(
            &exe_str,
            working_dir.as_deref(),
            &user_sid,
        );

        // Write XML exclusively (`create_new`) inside admin-ACL `%SystemRoot%\Temp` to prevent swap races.
        let temp_dir = windows_dir_path().join("Temp");
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let xml_path = temp_dir.join(format!("PrettyWindows.autostart.{pid}.{nanos}.xml"));

        // Task Scheduler XML expects UTF-16LE with BOM.
        let mut bytes = Vec::with_capacity(2 + xml.len() * 2);
        bytes.extend_from_slice(&[0xFF, 0xFE]);
        for u in xml.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let write_ok = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&xml_path)
            .and_then(|mut f| f.write_all(&bytes))
            .is_ok();
        if write_ok {
            let xml_arg = quote_windows_arg(&xml_path.to_string_lossy());
            let res = run_schtasks(&format!(
                "/Create /TN \"{ELEVATED_TASK_NAME}\" /XML {xml_arg} /F"
            ));
            let _ = std::fs::remove_file(&xml_path);
            if res == Some(0) && is_elevated_autostart_task_enabled() {
                return true;
            }
        }
    }

    // Secondary fallback: direct schtasks CLI registration (ensures highest-privilege logon task
    // still installs even if XML import is blocked by an unusual host policy).
    let tr_value = quote_windows_arg(&format!("\"{}\"", exe_str.trim().trim_matches('"')));
    let fallback = run_schtasks(&format!(
        "/Create /TN \"{ELEVATED_TASK_NAME}\" /SC ONLOGON /RL HIGHEST /TR {tr_value} /F"
    ));
    fallback == Some(0) && is_elevated_autostart_task_enabled()
}

/// Removes the highest-privilege Task Scheduler autostart task if present.
pub fn remove_elevated_autostart_task() -> bool {
    let code = run_schtasks(&format!("/Delete /TN \"{ELEVATED_TASK_NAME}\" /F"));
    code == Some(0) || !is_elevated_autostart_task_enabled()
}
