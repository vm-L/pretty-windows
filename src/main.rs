#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod color;
mod deskbox;
mod file_searcher;
mod mediabar;
mod monitorbar;
mod system;
mod taskbar;
mod tray;
mod ui;

#[cfg(windows)]
fn main() {
    use std::time::Duration;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    let wait_relaunch = std::env::args().any(|a| a == "--wait-relaunch");

    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Strictly check for an existing instance (normal OR elevated) BEFORE triggering UAC relaunch,
        // preventing duplicate instances or spurious UAC prompts when already running.
        if !wait_relaunch && system::is_another_instance_running() {
            return;
        }

        // When FileSearcher is enabled, subsequent normal-user launches auto-relaunch elevated
        // (unless already elevated or already came from a relaunch attempt).
        if !wait_relaunch
            && !system::is_process_elevated()
            && file_searcher::FileSearcherConfig::load().enabled
            && system::relaunch_elevated()
        {
            return;
        }

        // Acquire single-instance mutex; when relaunching elevated, briefly wait for the previous
        // instance to destroy its tray host window and release the mutex.
        let mut mutex_opt = None;
        let max_attempts = if wait_relaunch { 120 } else { 1 };
        for attempt in 0..max_attempts {
            if wait_relaunch && system::is_another_instance_running() {
                if attempt + 1 < max_attempts {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                return;
            }
            let h = match CreateMutexW(None, false, system::SINGLE_INSTANCE_MUTEX_NAME) {
                Ok(h) => h,
                Err(_) => {
                    // ERROR_ACCESS_DENIED means an elevated instance already owns the mutex.
                    if attempt + 1 < max_attempts {
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    return;
                }
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h);
                if attempt + 1 < max_attempts {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                return;
            }
            mutex_opt = Some(h);
            break;
        }
        let Some(mutex) = mutex_opt else {
            return;
        };

        let ole_ok = OleInitialize(None).is_ok();
        let com_ok = if ole_ok {
            false
        } else {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok()
        };
        let _ = tray::run();
        ui::glass::CompositionEngine::shutdown_thread_dispatcher_queue();
        if ole_ok {
            OleUninitialize();
        } else if com_ok {
            CoUninitialize();
        }
        let _ = CloseHandle(mutex);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Pretty Windows is a Windows 11 application.");
}
