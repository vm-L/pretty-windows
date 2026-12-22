//! Process elevation inspection, UAC relaunch, Explorer-token de-elevated launching,
//! and Task Scheduler highest-privilege autostart management.

use std::collections::VecDeque;
use std::io::Write;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{w, Interface, BSTR, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, HANDLE, HLOCAL, HWND,
    RPC_E_CHANGED_MODE, S_FALSE, S_OK, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, LookupAccountSidW, SecurityImpersonation,
    TokenElevation, TokenPrimary, TokenUser, PSID, SID_NAME_USE, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, IServiceProvider,
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateProcessW, CreateProcessWithTokenW, GetCurrentProcess, OpenMutexW,
    OpenProcess, OpenProcessToken, SetEvent, WaitForSingleObject, CREATE_NO_WINDOW,
    CREATE_PROCESS_LOGON_FLAGS, INFINITE, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{
    IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, ShellExecuteExW,
    ShellExecuteW, ShellWindows, SEE_MASK_ASYNCOK, SEE_MASK_FLAG_LOG_USAGE, SHELLEXECUTEINFOW,
    SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, DispatchMessageW, FindWindowW,
    GetShellWindow, GetWindowThreadProcessId, MsgWaitForMultipleObjectsEx, PeekMessageW,
    TranslateMessage, ASFW_ANY, MSG, MSGFLT_ALLOW, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
    SW_SHOWNORMAL, WM_COPYDATA, WM_DROPFILES,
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

enum ShellLaunchJob {
    Prewarm,
    OpenPath(String),
    OpenContainingFolder(String),
    OpenNotepad(PathBuf),
}

struct WakeEvent(HANDLE);

unsafe impl Send for WakeEvent {}
unsafe impl Sync for WakeEvent {}

impl WakeEvent {
    fn new() -> Option<Self> {
        unsafe { CreateEventW(None, false, false, None).ok().map(Self) }
    }

    fn signal(&self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetEvent(self.0);
            }
        }
    }

    fn handle(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WakeEvent {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

struct ShellLauncherQueue {
    jobs: Mutex<VecDeque<ShellLaunchJob>>,
    wake: WakeEvent,
}

impl ShellLauncherQueue {
    fn push(&self, job: ShellLaunchJob) {
        if let Ok(mut q) = self.jobs.lock() {
            match job {
                ShellLaunchJob::Prewarm => {
                    if q.iter().any(|j| matches!(j, ShellLaunchJob::Prewarm)) {
                        return;
                    }
                    q.push_back(job);
                }
                user_job => {
                    // Drop any queued background Prewarm so user-initiated opens run immediately.
                    q.retain(|j| !matches!(j, ShellLaunchJob::Prewarm));
                    q.push_back(user_job);
                }
            }
        }
        self.wake.signal();
    }
}

unsafe fn pump_sta_messages() {
    let mut msg = MSG::default();
    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

static SHELL_LAUNCHER: OnceLock<Option<Arc<ShellLauncherQueue>>> = OnceLock::new();

fn shell_launcher_queue() -> Option<&'static Arc<ShellLauncherQueue>> {
    SHELL_LAUNCHER
        .get_or_init(|| {
            let wake = WakeEvent::new()?;
            let shared = Arc::new(ShellLauncherQueue {
                jobs: Mutex::new(VecDeque::new()),
                wake,
            });
            let worker_shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("ShellLauncher".into())
                .spawn(move || unsafe {
                    let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
                    let wake_handle = worker_shared.wake.handle();
                    loop {
                        pump_sta_messages();
                        let next = worker_shared
                            .jobs
                            .lock()
                            .ok()
                            .and_then(|mut q| q.pop_front());
                        let Some(job) = next else {
                            // Pump STA COM/DDE/broadcast messages continuously while idle so this
                            // thread's hidden COM/Shell windows never stall `HWND_BROADCAST`.
                            let handles = [wake_handle];
                            let wait = MsgWaitForMultipleObjectsEx(
                                Some(&handles),
                                INFINITE,
                                QS_ALLINPUT,
                                MWMO_INPUTAVAILABLE,
                            );
                            if wait == WAIT_OBJECT_0 || wait.0 == WAIT_OBJECT_0.0 + 1 {
                                pump_sta_messages();
                                continue;
                            }
                            break;
                        };
                        match job {
                            ShellLaunchJob::Prewarm => {
                                prewarm_desktop_shell_dispatch();
                            }
                            ShellLaunchJob::OpenPath(path) => {
                                let _ = open_path_deelevated(&path);
                            }
                            ShellLaunchJob::OpenContainingFolder(path) => {
                                let _ = open_containing_folder_deelevated(&path);
                            }
                            ShellLaunchJob::OpenNotepad(path) => {
                                let _ = launch_notepad_deelevated(&path);
                            }
                        }
                    }
                    pump_sta_messages();
                    if com_ok {
                        CoUninitialize();
                    }
                })
                .ok()?;
            Some(shared)
        })
        .as_ref()
}

/// Touches Explorer's desktop `IShellWindows` COM link asynchronously (called on startup and
/// after session unlock/resume) so the first file open never stalls on cold COM/RPC startup.
pub fn prewarm_shell_launcher() {
    if let Some(q) = shell_launcher_queue() {
        q.push(ShellLaunchJob::Prewarm);
    }
}

/// Non-blocking wrapper around `open_path_deelevated` running on the persistent pumping STA
/// `ShellLauncher` worker thread so UI painting and message dispatch never stall on Shell I/O.
pub fn open_path_deelevated_async(path: &str) {
    if path.is_empty() {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Some(q) = shell_launcher_queue() {
        q.push(ShellLaunchJob::OpenPath(path.to_string()));
    } else {
        let _ = open_path_deelevated(path);
    }
}

/// Non-blocking wrapper around `open_containing_folder_deelevated`.
pub fn open_containing_folder_deelevated_async(path: &str) {
    if path.is_empty() {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Some(q) = shell_launcher_queue() {
        q.push(ShellLaunchJob::OpenContainingFolder(path.to_string()));
    } else {
        let _ = open_containing_folder_deelevated(path);
    }
}

/// Non-blocking wrapper around `launch_notepad_deelevated`.
pub fn launch_notepad_deelevated_async(file_path: &Path) {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if let Some(q) = shell_launcher_queue() {
        q.push(ShellLaunchJob::OpenNotepad(file_path.to_path_buf()));
    } else {
        let _ = launch_notepad_deelevated(file_path);
    }
}

/// Connects to the already-running medium-integrity `explorer.exe` desktop shell via
/// `IShellWindows(SWC_DESKTOP) -> IShellDispatch2` (Microsoft's documented unelevated launch path).
/// Avoids waking the `SecLogon` service, `ProfSvc` profile RPCs, or spawning helper `explorer.exe` processes.
fn query_desktop_shell_dispatch() -> Option<IShellDispatch2> {
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
        let empty = VARIANT::default();
        let mut hwnd_out: i32 = 0;
        let disp = shell_windows
            .FindWindowSW(
                &empty,
                &empty,
                SWC_DESKTOP,
                &mut hwnd_out,
                SWFO_NEEDDISPATCH,
            )
            .ok()?;
        let sp: IServiceProvider = disp.cast().ok()?;
        let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser).ok()?;
        let view = browser.QueryActiveShellView().ok()?;
        let bg_disp: IDispatch = view.GetItemObject(SVGIO_BACKGROUND).ok()?;
        let folder_view: IShellFolderViewDual = bg_disp.cast().ok()?;
        let app_disp = folder_view.Application().ok()?;
        app_disp.cast().ok()
    }
}

fn prewarm_desktop_shell_dispatch() {
    if is_process_elevated() {
        let _ = query_desktop_shell_dispatch();
    }
}

fn shell_execute_via_desktop_explorer(
    file: &str,
    params: Option<&str>,
    working_dir: Option<&str>,
    operation: Option<&str>,
    show_cmd: i32,
) -> bool {
    let Some(shell_disp) = query_desktop_shell_dispatch() else {
        return false;
    };
    let v_args = params.map(VARIANT::from).unwrap_or_default();
    let v_dir = working_dir.map(VARIANT::from).unwrap_or_default();
    let v_op = operation.map(VARIANT::from).unwrap_or_default();
    let v_show = VARIANT::from(show_cmd);
    unsafe {
        shell_disp
            .ShellExecute(&BSTR::from(file), &v_args, &v_dir, &v_op, &v_show)
            .is_ok()
    }
}

fn is_shortcut_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("url"))
}

/// Opens a file/folder or launches an executable using the non-elevated Explorer desktop shell
/// when running elevated (falls back to normal `ShellExecuteExW` when already non-elevated).
pub fn open_path_deelevated(path: &str) -> bool {
    let path_obj = Path::new(path);
    // Preserve `.lnk` / `.url` shortcuts' own configured "Start in" working directory.
    let parent_dir = (!is_shortcut_path(path_obj) && path_obj.is_file())
        .then(|| {
            path_obj
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned())
        })
        .flatten();
    if !is_process_elevated() {
        return shell_execute_open(path, None, parent_dir.as_deref());
    }
    // Primary fast path: delegate directly to the running medium-integrity `explorer.exe` via COM.
    if shell_execute_via_desktop_explorer(
        path,
        None,
        parent_dir.as_deref(),
        None,
        SW_SHOWNORMAL.0,
    ) {
        return true;
    }
    // Fallback: spawn trusted `%SystemRoot%\explorer.exe` under medium-integrity Explorer token.
    let explorer = windows_exe("explorer.exe");
    let cmd = format!(
        "{} {}",
        quote_windows_arg(&explorer),
        quote_windows_arg(path)
    );
    if launch_with_explorer_token(&explorer, &cmd, SW_SHOWNORMAL.0 as u16) {
        return true;
    }
    // Never silently fall back to elevated ShellExecuteExW when running as Administrator.
    false
}

/// Opens Explorer with `path` selected (de-elevated when running as administrator).
pub fn open_containing_folder_deelevated(path: &str) -> bool {
    let explorer = windows_exe("explorer.exe");
    let select_arg = format!("/select,{}", quote_windows_arg(path));
    if is_process_elevated() {
        if shell_execute_via_desktop_explorer(
            &explorer,
            Some(&select_arg),
            None,
            Some("open"),
            SW_SHOWNORMAL.0,
        ) {
            return true;
        }
        let cmd = format!("{} {}", quote_windows_arg(&explorer), select_arg);
        return launch_with_explorer_token(&explorer, &cmd, SW_SHOWNORMAL.0 as u16);
    }
    shell_execute_open(&explorer, Some(&select_arg), None)
}

/// Launches Windows Notepad (`%SystemRoot%\System32\notepad.exe`) to edit `file_path`,
/// de-elevated when running as admin.
pub fn launch_notepad_deelevated(file_path: &Path) -> bool {
    let notepad = system32_exe("notepad.exe");
    let path_str = file_path.to_string_lossy();
    let quoted_path = quote_windows_arg(&path_str);
    if is_process_elevated() {
        if shell_execute_via_desktop_explorer(
            &notepad,
            Some(&quoted_path),
            None,
            Some("open"),
            SW_SHOWNORMAL.0,
        ) {
            return true;
        }
        let cmd = format!("{} {}", quote_windows_arg(&notepad), quoted_path);
        return launch_with_explorer_token(&notepad, &cmd, SW_SHOWNORMAL.0 as u16);
    }
    shell_execute_open(&notepad, Some(&quoted_path), None)
}

fn shell_execute_open(file: &str, params: Option<&str>, working_dir: Option<&str>) -> bool {
    let file_w = to_wide_null(file);
    let params_w = params.map(to_wide_null);
    let dir_w = working_dir.map(to_wide_null);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_ASYNCOK | SEE_MASK_FLAG_LOG_USAGE,
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: params_w
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpDirectory: dir_w
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut sei).is_ok() }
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
        // Pass dwLogonFlags = 0 (skip LOGON_WITH_PROFILE): Explorer's interactive user profile
        // hive is already loaded in memory, avoiding slow ProfSvc RPCs after long idle/lock.
        let created = CreateProcessWithTokenW(
            primary_token,
            CREATE_PROCESS_LOGON_FLAGS(0),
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

const HRESULT_FILE_NOT_FOUND: u32 = 0x8007_0002;

struct ComMtaGuard {
    uninit: bool,
}

impl ComMtaGuard {
    fn enter() -> Option<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Some(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM (e.g. main STA); do not uninitialize on drop.
            Some(Self { uninit: false })
        } else {
            None
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Owns an `ITaskFolder` alongside its `ComMtaGuard` in guaranteed drop order
/// (`folder` released BEFORE `CoUninitialize()`).
struct TaskFolderSession {
    folder: ITaskFolder,
    _com: ComMtaGuard,
}

fn connect_root_task_folder() -> Option<TaskFolderSession> {
    let guard = ComMtaGuard::enter()?;
    let folder = unsafe {
        let service: ITaskService =
            CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).ok()?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty).ok()?;
        service.GetFolder(&BSTR::from("\\")).ok()?
    };
    Some(TaskFolderSession {
        folder,
        _com: guard,
    })
}

/// Returns `true` when the highest-privilege Task Scheduler autostart task exists and is enabled.
/// Uses the native `ITaskService` COM API first, falling back to a read-only `TaskCache\Tree`
/// lookup (treating `ERROR_ACCESS_DENIED` as an existing protected task on non-elevated runs).
pub fn is_elevated_autostart_task_enabled() -> bool {
    if let Some(session) = connect_root_task_folder() {
        match unsafe { session.folder.GetTask(&BSTR::from(ELEVATED_TASK_NAME)) } {
            Ok(task) => {
                return unsafe { task.Enabled() }.map(|v| v.as_bool()).unwrap_or(true);
            }
            Err(err) if (err.code().0 as u32) == HRESULT_FILE_NOT_FOUND => {
                return false;
            }
            Err(_) => {}
        }
    }

    unsafe {
        let mut hkey = HKEY::default();
        let res = RegOpenKeyExW(HKEY_LOCAL_MACHINE, TASK_CACHE_TREE_KEY, 0, KEY_READ, &mut hkey);
        if res.0 == 0 {
            let _ = RegCloseKey(hkey);
            true
        } else {
            res == ERROR_ACCESS_DENIED
        }
    }
}

fn lookup_sid_account_name(sid: PSID) -> Option<String> {
    unsafe {
        let mut name_len = 0u32;
        let mut domain_len = 0u32;
        let mut sid_use = SID_NAME_USE::default();
        let _ = LookupAccountSidW(
            PCWSTR::null(),
            sid,
            PWSTR::null(),
            &mut name_len,
            PWSTR::null(),
            &mut domain_len,
            &mut sid_use,
        );
        if name_len == 0 {
            return None;
        }
        let mut name_buf = vec![0u16; name_len as usize];
        let mut domain_buf = vec![0u16; domain_len.max(1) as usize];
        let mut out_name_len = name_buf.len() as u32;
        let mut out_domain_len = domain_buf.len() as u32;
        LookupAccountSidW(
            PCWSTR::null(),
            sid,
            PWSTR(name_buf.as_mut_ptr()),
            &mut out_name_len,
            PWSTR(domain_buf.as_mut_ptr()),
            &mut out_domain_len,
            &mut sid_use,
        )
        .ok()?;
        let name = String::from_utf16_lossy(&name_buf[..(out_name_len as usize).min(name_buf.len())])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if name.is_empty() {
            return None;
        }
        let domain =
            String::from_utf16_lossy(&domain_buf[..(out_domain_len as usize).min(domain_buf.len())])
                .trim_end_matches('\0')
                .trim()
                .to_string();
        if domain.is_empty() {
            Some(name)
        } else {
            Some(format!(r"{domain}\{name}"))
        }
    }
}

/// Returns `(sid_string, optional_domain_qualified_account)` for the current process token user.
fn current_user_identity() -> Option<(String, Option<String>)> {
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
        let sid = sid_str.filter(|s| !s.is_empty())?;
        let account = lookup_sid_account_name(user.User.Sid);
        Some((sid, account))
    }
}

/// Creates/updates the UAC-free highest-privilege logon task (`PrettyWindowsAutostart`) for `exe_path`.
/// Uses the native `ITaskService` COM API first (zero subprocess spawn, zero temp XML file),
/// falling back to `schtasks.exe /Create /XML` and then direct `schtasks.exe` CLI flags.
pub fn install_elevated_autostart_task(exe_path: &Path) -> bool {
    let exe_str = exe_path.to_string_lossy();
    let working_dir = exe_path.parent().map(|p| p.to_string_lossy());

    if let Some((user_sid, account_name)) = current_user_identity() {
        let xml = super::build_elevated_autostart_task_xml(
            &exe_str,
            working_dir.as_deref(),
            &user_sid,
            account_name.as_deref(),
        );

        // Primary path: register directly via Task Scheduler COM API (`ITaskFolder::RegisterTask`).
        if let Some(session) = connect_root_task_folder() {
            let empty = VARIANT::default();
            if let Ok(task) = unsafe {
                session.folder.RegisterTask(
                    &BSTR::from(ELEVATED_TASK_NAME),
                    &BSTR::from(&xml),
                    TASK_CREATE_OR_UPDATE.0,
                    &empty,
                    &empty,
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &empty,
                )
            } {
                if unsafe { task.Enabled() }.map(|v| v.as_bool()).unwrap_or(true) {
                    return true;
                }
            }
        }

        // Secondary fallback: write XML exclusively inside admin-ACL `%SystemRoot%\Temp` and import via `schtasks`.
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

    // Tertiary fallback: direct schtasks CLI registration (ensures highest-privilege logon task
    // still installs even if XML import is blocked by an unusual host policy).
    let tr_value = quote_windows_arg(&format!("\"{}\"", exe_str.trim().trim_matches('"')));
    let fallback = run_schtasks(&format!(
        "/Create /TN \"{ELEVATED_TASK_NAME}\" /SC ONLOGON /RL HIGHEST /TR {tr_value} /F"
    ));
    fallback == Some(0) && is_elevated_autostart_task_enabled()
}

/// Hints Windows to trim idle/transient pages from the process working set (e.g. after full MFT scan
/// or entering lock screen) so Task Manager reflects steady-state memory usage accurately.
pub fn trim_process_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Removes the highest-privilege Task Scheduler autostart task if present.
pub fn remove_elevated_autostart_task() -> bool {
    if let Some(session) = connect_root_task_folder() {
        match unsafe { session.folder.DeleteTask(&BSTR::from(ELEVATED_TASK_NAME), 0) } {
            Ok(()) => return true,
            Err(err) if (err.code().0 as u32) == HRESULT_FILE_NOT_FOUND => return true,
            Err(_) => {}
        }
    }
    let code = run_schtasks(&format!("/Delete /TN \"{ELEVATED_TASK_NAME}\" /F"));
    code == Some(0) || !is_elevated_autostart_task_enabled()
}
