//! Shared DWM VSync (`DwmFlush`) frame pacer for smooth, tear-free animations across
//! 60/120/144/165/240Hz displays with 0% idle CPU and zero `timeBeginPeriod(1)` power overhead.

use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

struct Subscriber {
    hwnd_raw: isize,
    msg: u32,
    pending: bool,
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

struct VsyncHub {
    subs: Mutex<Vec<Subscriber>>,
    wake: WakeEvent,
}

static VSYNC_HUB: OnceLock<Option<&'static VsyncHub>> = OnceLock::new();

fn hub() -> Option<&'static VsyncHub> {
    *VSYNC_HUB.get_or_init(|| {
        let wake = WakeEvent::new()?;
        let hub_ref: &'static VsyncHub = Box::leak(Box::new(VsyncHub {
            subs: Mutex::new(Vec::new()),
            wake,
        }));
        std::thread::Builder::new()
            .name("PrettyWindowsVsync".into())
            .spawn(move || vsync_worker_loop(hub_ref))
            .ok()?;
        Some(hub_ref)
    })
}

fn vsync_worker_loop(hub: &'static VsyncHub) {
    loop {
        let has_subs = hub.subs.lock().is_ok_and(|g| !g.is_empty());
        if !has_subs {
            unsafe {
                let _ = WaitForSingleObject(hub.wake.0, INFINITE);
            }
            continue;
        }

        // Wait cleanly for the next DWM compositor vertical blank interval.
        let flushed = unsafe { DwmFlush().is_ok() };
        if !flushed {
            // During lock screen / display-off / DWM pause, avoid spinning.
            std::thread::sleep(Duration::from_millis(16));
        }

        let to_post: Vec<(isize, u32)> = if let Ok(mut subs) = hub.subs.lock() {
            subs.retain(|s| {
                let h = HWND(s.hwnd_raw as *mut core::ffi::c_void);
                !h.is_invalid() && unsafe { IsWindow(h).as_bool() }
            });
            let mut batch = Vec::new();
            for s in subs.iter_mut() {
                if !s.pending {
                    s.pending = true;
                    batch.push((s.hwnd_raw, s.msg));
                }
            }
            batch
        } else {
            Vec::new()
        };

        for (hwnd_raw, msg) in to_post {
            let h = HWND(hwnd_raw as *mut core::ffi::c_void);
            if unsafe { PostMessageW(h, msg, WPARAM(0), LPARAM(0)).is_err() } {
                if let Ok(mut subs) = hub.subs.lock() {
                    if let Some(s) = subs
                        .iter_mut()
                        .find(|s| s.hwnd_raw == hwnd_raw && s.msg == msg)
                    {
                        s.pending = false;
                    }
                }
            }
        }
    }
}

/// Subscribes `(hwnd, msg)` to receive coalesced DWM VSync ticks.
pub fn vsync_subscribe(hwnd: HWND, msg: u32) {
    if hwnd.is_invalid() || msg == 0 {
        return;
    }
    let Some(h) = hub() else {
        return;
    };
    let hwnd_raw = hwnd.0 as isize;
    let mut should_wake = false;
    if let Ok(mut subs) = h.subs.lock() {
        let was_empty = subs.is_empty();
        if !subs.iter().any(|s| s.hwnd_raw == hwnd_raw && s.msg == msg) {
            subs.push(Subscriber {
                hwnd_raw,
                msg,
                pending: false,
            });
            should_wake = was_empty;
        }
    }
    if should_wake {
        h.wake.signal();
    }
}

/// Unsubscribes `(hwnd, msg)` from DWM VSync ticks. When all subscribers detach, the pacer sleeps at 0% CPU.
pub fn vsync_unsubscribe(hwnd: HWND, msg: u32) {
    if hwnd.is_invalid() || msg == 0 {
        return;
    }
    let Some(h) = VSYNC_HUB.get().and_then(|o| *o) else {
        return;
    };
    let hwnd_raw = hwnd.0 as isize;
    if let Ok(mut subs) = h.subs.lock() {
        subs.retain(|s| !(s.hwnd_raw == hwnd_raw && s.msg == msg));
    }
}

/// Acknowledges receipt of a VSync tick message so the next vertical blank can post again.
pub fn vsync_ack(hwnd: HWND, msg: u32) {
    if hwnd.is_invalid() || msg == 0 {
        return;
    }
    let Some(h) = VSYNC_HUB.get().and_then(|o| *o) else {
        return;
    };
    let hwnd_raw = hwnd.0 as isize;
    if let Ok(mut subs) = h.subs.lock() {
        if let Some(s) = subs
            .iter_mut()
            .find(|s| s.hwnd_raw == hwnd_raw && s.msg == msg)
        {
            s.pending = false;
        }
    }
}
