//! Background watcher for `FileSearcher.ignore` that hot-reloads rules on save
//! (including atomic write-and-rename editors) with instant stop-event teardown.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};

/// Watches `FileSearcher.ignore` for modifications and invokes callback when saved.
pub struct IgnoreWatcher {
    stop: Arc<AtomicBool>,
    stop_event: isize,
    worker: Option<JoinHandle<()>>,
}

impl IgnoreWatcher {
    pub fn start(ignore_path: PathBuf, on_changed: impl Fn() + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_event = unsafe { CreateEventW(None, true, false, None).ok() }
            .map(|h| h.0 as isize)
            .unwrap_or(0);
        let stop_bg = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("filesearcher-ignore-watch".into())
            .spawn(move || {
                watch_loop(ignore_path, stop_bg, stop_event, on_changed);
            })
            .ok();
        Self {
            stop,
            stop_event,
            worker,
        }
    }
}

impl Drop for IgnoreWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.stop_event != 0 {
            unsafe {
                let _ = SetEvent(HANDLE(self.stop_event as *mut _));
            }
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        if self.stop_event != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.stop_event as *mut _));
            }
            self.stop_event = 0;
        }
    }
}

fn watch_loop(
    ignore_path: PathBuf,
    stop: Arc<AtomicBool>,
    stop_event_raw: isize,
    on_changed: impl Fn(),
) {
    let Some(dir) = ignore_path.parent() else {
        return;
    };
    let dir_w: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut last_mtime = file_stamp(&ignore_path);
    let handle = unsafe {
        FindFirstChangeNotificationW(
            PCWSTR(dir_w.as_ptr()),
            false,
            FILE_NOTIFY_CHANGE_FILE_NAME
                | FILE_NOTIFY_CHANGE_LAST_WRITE
                | FILE_NOTIFY_CHANGE_SIZE,
        )
    };
    let Ok(h) = handle else {
        return;
    };
    if h == INVALID_HANDLE_VALUE || h.0.is_null() {
        return;
    }

    let stop_h = HANDLE(stop_event_raw as *mut _);
    while !stop.load(Ordering::Acquire) {
        let signaled_change = if !stop_h.0.is_null() {
            let handles = [stop_h, h];
            let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            if wait == WAIT_OBJECT_0 || wait.0 == 0xFFFF_FFFF {
                break;
            }
            wait.0 == WAIT_OBJECT_0.0 + 1
        } else {
            let wait = unsafe {
                windows::Win32::System::Threading::WaitForSingleObject(h, 400)
            };
            wait == WAIT_OBJECT_0
        };

        if signaled_change {
            // Re-arm notification BEFORE inspecting the file so concurrent edits are never missed.
            if unsafe { FindNextChangeNotification(h).is_err() } {
                break;
            }
            // Brief interruptible debounce so editors finish flushing atomic writes.
            if !stop_h.0.is_null() {
                let w = unsafe {
                    windows::Win32::System::Threading::WaitForSingleObject(stop_h, 120)
                };
                if w == WAIT_OBJECT_0 || stop.load(Ordering::Acquire) {
                    break;
                }
            } else {
                thread::sleep(Duration::from_millis(120));
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
            let cur_stamp = file_stamp(&ignore_path);
            if cur_stamp != last_mtime {
                last_mtime = cur_stamp;
                if !stop.load(Ordering::Acquire) {
                    on_changed();
                }
            }
        }
    }

    unsafe {
        let _ = FindCloseChangeNotification(h);
    }
}

fn file_stamp(path: &PathBuf) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}
