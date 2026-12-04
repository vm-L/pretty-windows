//! Wireless XInput gamepad battery collector via dynamically loaded `xinput1_4.dll`.
//!
//! Uses dynamic `LoadLibraryW` / `GetProcAddress` so PrettyWindows has zero static import
//! dependency on XInput DLLs.

use super::{DeviceInfo, DeviceKind, PowerState, TransportKind};
use std::mem::transmute;
use windows::core::{s, w};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const BATTERY_DEVTYPE_GAMEPAD: u8 = 0x00;
const BATTERY_TYPE_DISCONNECTED: u8 = 0x00;
const BATTERY_TYPE_WIRED: u8 = 0x01;
const BATTERY_TYPE_ALKALINE: u8 = 0x02;
const BATTERY_TYPE_NIMH: u8 = 0x03;

const BATTERY_LEVEL_EMPTY: u8 = 0x00;
const BATTERY_LEVEL_LOW: u8 = 0x01;
const BATTERY_LEVEL_MEDIUM: u8 = 0x02;
const BATTERY_LEVEL_FULL: u8 = 0x03;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct XInputBatteryInfo {
    battery_type: u8,
    battery_level: u8,
}

type FnXInputGetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;
type FnXInputGetBatteryInfo = unsafe extern "system" fn(u32, u8, *mut XInputBatteryInfo) -> u32;

struct XInputLib {
    module: HMODULE,
    get_state: FnXInputGetState,
    get_battery: Option<FnXInputGetBatteryInfo>,
}

impl Drop for XInputLib {
    fn drop(&mut self) {
        if !self.module.is_invalid() {
            unsafe {
                let _ = FreeLibrary(self.module);
            }
        }
    }
}

fn load_xinput() -> Option<XInputLib> {
    unsafe {
        let module = LoadLibraryW(w!("xinput1_4.dll"))
            .or_else(|_| LoadLibraryW(w!("xinput9_1_0.dll")))
            .ok()?;
        let Some(state_proc) = GetProcAddress(module, s!("XInputGetState")) else {
            let _ = FreeLibrary(module);
            return None;
        };
        let get_state: FnXInputGetState = transmute(state_proc);
        let get_battery: Option<FnXInputGetBatteryInfo> =
            GetProcAddress(module, s!("XInputGetBatteryInformation")).map(|p| transmute(p));
        Some(XInputLib {
            module,
            get_state,
            get_battery,
        })
    }
}

/// Polls XInput slots `0..4` for connected controllers and their wireless battery levels.
pub(super) fn query_xinput_devices(now_ms: u64) -> Vec<DeviceInfo> {
    let Some(lib) = load_xinput() else {
        return Vec::new();
    };
    let mut out = Vec::new();

    for slot in 0u32..4 {
        let mut state = XInputState::default();
        let rc = unsafe { (lib.get_state)(slot, &mut state) };
        if rc != 0 {
            continue;
        }

        let (battery_percent, transport, power_state) = if let Some(get_bat) = lib.get_battery {
            let mut info = XInputBatteryInfo::default();
            let brc = unsafe { get_bat(slot, BATTERY_DEVTYPE_GAMEPAD, &mut info) };
            if brc == 0 {
                match info.battery_type {
                    BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH => {
                        let pct = match info.battery_level {
                            BATTERY_LEVEL_EMPTY => 5,
                            BATTERY_LEVEL_LOW => 25,
                            BATTERY_LEVEL_MEDIUM => 60,
                            BATTERY_LEVEL_FULL => 100,
                            _ => 50,
                        };
                        (Some(pct), TransportKind::Dongle24G, PowerState::Discharging)
                    }
                    BATTERY_TYPE_WIRED => {
                        // Many 2.4G third-party dongles (8BitDo / GameSir) report as wired under XInput;
                        // expose them as connected so if vendor HID fails the controller still appears.
                        (None, TransportKind::Wired, PowerState::Unknown)
                    }
                    BATTERY_TYPE_DISCONNECTED => continue,
                    _ => (None, TransportKind::Dongle24G, PowerState::Unknown),
                }
            } else {
                (None, TransportKind::Dongle24G, PowerState::Unknown)
            }
        } else {
            (None, TransportKind::Dongle24G, PowerState::Unknown)
        };

        out.push(DeviceInfo {
            id: format!("xinput:{slot}"),
            name: if slot == 0 {
                "Xbox / XInput 手柄".to_string()
            } else {
                format!("XInput 手柄 {}", slot + 1)
            },
            kind: DeviceKind::Gamepad,
            transport,
            power_state,
            battery_percent,
            vid: 0,
            pid: 0,
            updated_ms: now_ms,
        });
    }

    out
}
