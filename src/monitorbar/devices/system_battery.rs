//! Host laptop/UPS system battery collector via `GetSystemPowerStatus`.

use super::{DeviceInfo, DeviceKind, PowerState, TransportKind};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// Queries the host system battery (laptop / UPS).
///
/// Returns `None` on desktop PCs without a battery (`BatteryFlag` has bit `0x80` set
/// or `BatteryLifePercent == 255` with no battery present).
pub(super) fn query_system_battery(now_ms: u64) -> Option<DeviceInfo> {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_err() {
            return None;
        }
    }

    // 128 (0x80) = No system battery; 255 = Unknown status
    if status.BatteryFlag == 255 || (status.BatteryFlag & 0x80) != 0 {
        return None;
    }

    let pct = if status.BatteryLifePercent <= 100 {
        Some(status.BatteryLifePercent)
    } else {
        None
    };
    if pct.is_none() && status.BatteryFlag == 0 {
        return None;
    }

    let is_charging_flag = (status.BatteryFlag & 0x08) != 0;
    let on_ac = status.ACLineStatus == 1;
    let power_state = if is_charging_flag {
        if pct == Some(100) {
            PowerState::Full
        } else {
            PowerState::Charging
        }
    } else if on_ac {
        if pct.is_some_and(|p| p >= 99) {
            PowerState::Full
        } else {
            PowerState::Unknown
        }
    } else {
        PowerState::Discharging
    };

    Some(DeviceInfo {
        id: "sys:battery".to_string(),
        name: "本机电池".to_string(),
        kind: DeviceKind::SystemBattery,
        transport: TransportKind::System,
        power_state,
        battery_percent: pct,
        vid: 0,
        pid: 0,
        updated_ms: now_ms,
    })
}
