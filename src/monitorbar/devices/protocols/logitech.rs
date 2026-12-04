//! Logitech HID++ 1.0 / 2.0 frame builders and battery/device-info parsers.

use super::{li_ion_mv_to_percent, BatteryReading};
use crate::monitorbar::devices::{DeviceKind, PowerState};

pub const HIDPP_SHORT_REPORT_ID: u8 = 0x10;
pub const HIDPP_LONG_REPORT_ID: u8 = 0x11;
pub const HIDPP_SW_ID: u8 = 0x0A;

pub const HIDPP_FEAT_ROOT: u16 = 0x0000;
pub const HIDPP_FEAT_DEVICE_NAME: u16 = 0x0005;
pub const HIDPP_FEAT_BATTERY_STATUS: u16 = 0x1000;
pub const HIDPP_FEAT_BATTERY_VOLTAGE: u16 = 0x1001;
pub const HIDPP_FEAT_UNIFIED_BATTERY: u16 = 0x1004;

/// Builds a 20-byte HID++ 2.0 long report (`Report ID 0x11`).
pub fn build_hidpp_long(
    device_index: u8,
    feature_index: u8,
    function_id: u8,
    params: &[u8],
) -> [u8; 20] {
    let mut frame = [0u8; 20];
    frame[0] = HIDPP_LONG_REPORT_ID;
    frame[1] = device_index;
    frame[2] = feature_index;
    frame[3] = ((function_id & 0x0F) << 4) | (HIDPP_SW_ID & 0x0F);
    let copy_len = params.len().min(16);
    frame[4..4 + copy_len].copy_from_slice(&params[..copy_len]);
    frame
}

/// Builds a 7-byte HID++ 1.0 short register query (`Report ID 0x10`).
pub fn build_hidpp_short(device_index: u8, sub_id: u8, register: u8) -> [u8; 7] {
    [
        HIDPP_SHORT_REPORT_ID,
        device_index,
        sub_id,
        register,
        0,
        0,
        0,
    ]
}

/// Detects a HID++ 1.0 (`sub_id = 0x8F`) or HID++ 2.0 (`feat = 0xFF`) error frame.
pub fn parse_hidpp_error(frame: &[u8]) -> Option<u8> {
    if frame.len() >= 6 && frame[0] == HIDPP_SHORT_REPORT_ID && frame[2] == 0x8F {
        return Some(frame[5]);
    }
    if frame.len() >= 6 && frame[0] == HIDPP_LONG_REPORT_ID && frame[2] == 0xFF {
        return Some(frame[5]);
    }
    None
}

fn map_hidpp_charging_status(status: u8) -> PowerState {
    match status {
        0 => PowerState::Discharging,
        1 | 2 | 4 => PowerState::Charging,
        3 => PowerState::Full,
        _ => PowerState::Unknown,
    }
}

/// Parses HID++ 2.0 `0x1004` Unified Battery `getStatus` reply params (`frame[4..]`).
pub fn parse_hidpp_unified_battery(params: &[u8]) -> Option<BatteryReading> {
    if params.len() < 3 {
        return None;
    }
    let soc = params[0];
    let level_mask = params[1];
    let status = params[2];

    let percent = if (1..=100).contains(&soc) {
        Some(soc)
    } else if soc == 0 && level_mask != 0 {
        if level_mask & 0x08 != 0 {
            Some(95)
        } else if level_mask & 0x04 != 0 {
            Some(65)
        } else if level_mask & 0x02 != 0 {
            Some(25)
        } else if level_mask & 0x01 != 0 {
            Some(5)
        } else {
            None
        }
    } else if soc == 0 && status == 3 {
        Some(100)
    } else {
        None
    };

    percent.map(|p| BatteryReading {
        percent: Some(p),
        power_state: map_hidpp_charging_status(status),
    })
}

/// Parses HID++ 2.0 `0x1000` Battery Level Status `getBatteryLevelStatus` params (`frame[4..]`).
pub fn parse_hidpp_battery_status(params: &[u8]) -> Option<BatteryReading> {
    if params.len() < 3 {
        return None;
    }
    let pct = params[0];
    if pct > 100 {
        return None;
    }
    let power_state = map_hidpp_charging_status(params[2]);
    if pct == 0 && power_state == PowerState::Unknown {
        return None;
    }
    Some(BatteryReading {
        percent: Some(pct),
        power_state,
    })
}

/// Parses HID++ 2.0 `0x1001` Battery Voltage `getBatteryVoltage` params (`frame[4..]`).
pub fn parse_hidpp_battery_voltage(params: &[u8]) -> Option<BatteryReading> {
    if params.len() < 3 {
        return None;
    }
    let mv = u16::from_be_bytes([params[0], params[1]]);
    let flags = params[2];
    let percent = li_ion_mv_to_percent(mv)?;
    let power_state = if flags & 0x80 != 0 {
        match flags & 0x07 {
            0x01 | 0x02 => PowerState::Charging,
            0x03 => PowerState::Full,
            _ => {
                if percent >= 99 {
                    PowerState::Full
                } else {
                    PowerState::Charging
                }
            }
        }
    } else {
        PowerState::Discharging
    };
    Some(BatteryReading {
        percent: Some(percent),
        power_state,
    })
}

/// Parses HID++ 1.0 Register `0x0D` (Battery Mileage) params (`frame[4..]`).
pub fn parse_hidpp10_reg0d(params: &[u8]) -> Option<BatteryReading> {
    if params.len() < 3 {
        return None;
    }
    let pct = params[0];
    if pct == 0 || pct > 100 {
        return None;
    }
    let power_state = match params[2] >> 6 {
        0 => PowerState::Discharging,
        1 => PowerState::Charging,
        2 => PowerState::Full,
        _ => PowerState::Unknown,
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state,
    })
}

/// Parses HID++ 1.0 Register `0x07` (Coarse Battery Status) params (`frame[4..]`).
pub fn parse_hidpp10_reg07(params: &[u8]) -> Option<BatteryReading> {
    if params.len() < 2 {
        return None;
    }
    let pct = match params[0] {
        1 => 10,
        3 => 30,
        5 => 55,
        7 => 85,
        9 => 100,
        _ => return None,
    };
    let power_state = match params[1] {
        0x21 | 0x22 | 0x24 | 0x25 => PowerState::Charging,
        0x26 => PowerState::Full,
        _ => PowerState::Discharging,
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state,
    })
}

/// Maps HID++ 2.0 `0x0005` `getDeviceType` enum value to `DeviceKind`.
pub fn map_hidpp_device_type(dev_type: u8) -> DeviceKind {
    match dev_type {
        0 => DeviceKind::Keyboard,
        3 | 4 | 5 => DeviceKind::Mouse,
        8 => DeviceKind::Headset,
        7 => DeviceKind::Gamepad,
        _ => DeviceKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidpp_unified_and_legacy_parsers_work() {
        let exact = parse_hidpp_unified_battery(&[84, 0x04, 0x00, 0x00]).unwrap();
        assert_eq!(exact.percent, Some(84));
        assert_eq!(exact.power_state, PowerState::Discharging);

        let charging = parse_hidpp_unified_battery(&[52, 0x04, 0x01, 0x00]).unwrap();
        assert_eq!(charging.percent, Some(52));
        assert_eq!(charging.power_state, PowerState::Charging);

        let coarse = parse_hidpp_unified_battery(&[0, 0x02, 0x00, 0x00]).unwrap();
        assert_eq!(coarse.percent, Some(25));

        let v = parse_hidpp_battery_voltage(&[0x0F, 0x78, 0x00]).unwrap();
        assert_eq!(v.percent, Some(70));
        assert_eq!(parse_hidpp_error(&[0x11, 0x01, 0xFF, 0x00, 0x00, 0x08]), Some(0x08));
    }
}
