//! Background MTA worker managing on-demand & event-driven device battery polling.
//!
//! Zero steady-state CPU when the device panel is closed:
//! - Performs one lightweight startup warmup so first click displays cached devices immediately.
//! - Refreshes immediately when the panel opens, then repeats 1 second after each refresh completes.
//! - Stores the latest device snapshot in memory across panel open/close cycles.
//! - Debounces `WM_DEVICECHANGE` / `WM_POWERBROADCAST` hotplug notifications.

use super::bluetooth::query_bluetooth_devices;
use super::hid::query_hid_devices;
use super::system_battery::query_system_battery;
use super::xinput::query_xinput_devices;
use super::{devices_display_equal, DeviceAggregator, DeviceSnapshot};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

const OPEN_POLL_INTERVAL: Duration = Duration::from_secs(1);
const HOTPLUG_DEBOUNCE: Duration = Duration::from_millis(650);

enum DeviceCmd {
    RefreshNow,
    SetPanelOpen(bool),
    HotplugNotify,
    Shutdown,
}

/// Thread-safe handle to the background connected-device & battery polling worker.
#[derive(Clone)]
pub struct DeviceMonitorHandle {
    snapshot: Arc<Mutex<DeviceSnapshot>>,
    tx: Sender<DeviceCmd>,
    join: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl DeviceMonitorHandle {
    pub fn start(target_hwnd: HWND, notify_msg: u32) -> Self {
        let snapshot = Arc::new(Mutex::new(DeviceSnapshot::default()));
        let (tx, rx) = mpsc::channel();
        let snap_clone = Arc::clone(&snapshot);
        let hwnd_raw = target_hwnd.0 as usize;

        let handle = thread::spawn(move || {
            device_worker_loop(hwnd_raw, notify_msg, rx, snap_clone);
        });

        // Initial background warmup so the first left click displays devices immediately.
        let _ = tx.send(DeviceCmd::RefreshNow);

        Self {
            snapshot,
            tx,
            join: Arc::new(Mutex::new(Some(handle))),
        }
    }

    pub fn snapshot(&self) -> DeviceSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_panel_open(&self, open: bool) {
        let _ = self.tx.send(DeviceCmd::SetPanelOpen(open));
    }

    pub fn notify_hotplug(&self) {
        let _ = self.tx.send(DeviceCmd::HotplugNotify);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(DeviceCmd::Shutdown);
        if let Ok(mut guard) = self.join.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

fn device_worker_loop(
    hwnd_raw: usize,
    notify_msg: u32,
    rx: mpsc::Receiver<DeviceCmd>,
    snapshot: Arc<Mutex<DeviceSnapshot>>,
) {
    let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let started = Instant::now();
    let mut aggregator = DeviceAggregator::new();
    let mut panel_open = false;
    let mut hotplug_deadline: Option<Instant> = None;
    let mut next_poll_at: Option<Instant> = None;

    loop {
        let timeout = compute_next_timeout(panel_open, hotplug_deadline, next_poll_at);
        let cmd = match timeout {
            Some(dur) => match rx.recv_timeout(dur) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            },
        };

        let mut should_poll = false;
        let mut should_exit = false;

        if let Some(first) = cmd {
            apply_cmd(
                first,
                &mut panel_open,
                &mut should_poll,
                &mut hotplug_deadline,
                &mut next_poll_at,
                &mut should_exit,
            );
            while let Ok(extra) = rx.try_recv() {
                apply_cmd(
                    extra,
                    &mut panel_open,
                    &mut should_poll,
                    &mut hotplug_deadline,
                    &mut next_poll_at,
                    &mut should_exit,
                );
            }
        }

        if should_exit {
            break;
        }

        let now = Instant::now();
        if let Some(dl) = hotplug_deadline {
            if now >= dl {
                hotplug_deadline = None;
                should_poll = true;
            }
        }
        if panel_open {
            if let Some(np) = next_poll_at {
                if now >= np {
                    should_poll = true;
                }
            }
        }

        if should_poll {
            hotplug_deadline = None;
            set_scanning(&snapshot, true, hwnd_raw, notify_msg);

            let now_ms = started.elapsed().as_millis() as u64;
            let mut fresh = Vec::new();
            if let Some(sys_bat) = query_system_battery(now_ms) {
                fresh.push(sys_bat);
            }
            fresh.extend(query_hid_devices(now_ms));
            fresh.extend(query_xinput_devices(now_ms));
            fresh.extend(query_bluetooth_devices(now_ms));

            let merged = aggregator.merge(fresh, now_ms);

            let should_notify = if let Ok(mut guard) = snapshot.lock() {
                let changed = !guard.initialized || !devices_display_equal(&guard.devices, &merged);
                guard.devices = merged;
                guard.scanning = false;
                guard.initialized = true;
                changed
            } else {
                false
            };
            if should_notify {
                post_notify(hwnd_raw, notify_msg);
            }

            next_poll_at = if panel_open {
                Some(Instant::now() + OPEN_POLL_INTERVAL)
            } else {
                None
            };
        }
    }

    if com_ok {
        unsafe {
            CoUninitialize();
        }
    }
}

fn apply_cmd(
    cmd: DeviceCmd,
    panel_open: &mut bool,
    should_poll: &mut bool,
    hotplug_deadline: &mut Option<Instant>,
    next_poll_at: &mut Option<Instant>,
    should_exit: &mut bool,
) {
    match cmd {
        DeviceCmd::RefreshNow => {
            *should_poll = true;
        }
        DeviceCmd::SetPanelOpen(open) => {
            let was_open = *panel_open;
            *panel_open = open;
            if open && !was_open {
                *should_poll = true;
                *next_poll_at = Some(Instant::now() + OPEN_POLL_INTERVAL);
            } else if !open {
                *next_poll_at = None;
            }
        }
        DeviceCmd::HotplugNotify => {
            *hotplug_deadline = Some(Instant::now() + HOTPLUG_DEBOUNCE);
        }
        DeviceCmd::Shutdown => {
            *should_exit = true;
        }
    }
}

fn compute_next_timeout(
    panel_open: bool,
    hotplug_deadline: Option<Instant>,
    next_poll_at: Option<Instant>,
) -> Option<Duration> {
    let now = Instant::now();
    let mut earliest: Option<Instant> = hotplug_deadline;
    if panel_open {
        if let Some(np) = next_poll_at {
            earliest = Some(match earliest {
                Some(e) => e.min(np),
                None => np,
            });
        }
    }
    earliest.map(|t| t.saturating_duration_since(now))
}

fn set_scanning(
    snapshot: &Arc<Mutex<DeviceSnapshot>>,
    scanning: bool,
    hwnd_raw: usize,
    notify_msg: u32,
) {
    let should_notify = if let Ok(mut guard) = snapshot.lock() {
        let changed = guard.scanning != scanning;
        guard.scanning = scanning;
        changed && !guard.initialized
    } else {
        false
    };
    if should_notify {
        post_notify(hwnd_raw, notify_msg);
    }
}

fn post_notify(hwnd_raw: usize, notify_msg: u32) {
    if hwnd_raw == 0 {
        return;
    }
    unsafe {
        let _ = PostMessageW(HWND(hwnd_raw as *mut _), notify_msg, WPARAM(0), LPARAM(0));
    }
}
