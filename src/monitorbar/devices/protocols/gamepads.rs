//! Gamepad wireless & wired battery protocols:
//! - 8BitDo (passive HID `0x01`/`0x04` `buf[14]` + vendor `0x81 0x85 C0`)
//! - GameSir (Cyclone 2, Nova 2 Lite, Super Nova / Tarantula Pro)
//! - Flydigi (V1 `0x05 0xEC` & V2 `0x5A 0xA5`: Apex 4/5/6, Vader 3/4/5 Pro, Direwolf 4)
//! - Sony PlayStation (DualSense USB `0x01` / BT `0x31`, DualShock 4 USB `0x01` / BT `0x11`)
//! - Nintendo Switch Pro / Joy-Con (`0x30` / `0x21`)
//!
//! Adapted in Rust from `s0ng1v/Octans` (`engine/family_request.c`, GPL-3.0).

use super::BatteryReading;
use crate::monitorbar::devices::PowerState;

// ---------------------------------------------------------------------------
// 8BitDo (`VID 0x2DC8`)
// ---------------------------------------------------------------------------

pub fn friendly_8bitdo_name(pid: u16, raw_product: &str) -> String {
    let trimmed = raw_product.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("controller") {
        return trimmed.to_string();
    }
    match pid {
        0x3106 => "8BitDo Ultimate 2.4G".to_string(),
        0x3109 | 0x310A => "8BitDo Ultimate 2C".to_string(),
        0x3010 | 0x3011 | 0x3012 => "8BitDo Ultimate".to_string(),
        0x6003 | 0x6006 => "8BitDo Pro 2".to_string(),
        0x6001 | 0x6101 => "8BitDo SN30 Pro".to_string(),
        _ => "8BitDo 手柄".to_string(),
    }
}

pub fn parse_8bitdo_input_report(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 15 || (buf[0] != 0x01 && buf[0] != 0x04) {
        return None;
    }
    let raw = buf[14];
    let chg = (raw & 0x80) != 0;
    let pct = raw & 0x7F;
    if pct > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if chg {
            if pct >= 100 {
                PowerState::Full
            } else {
                PowerState::Charging
            }
        } else {
            PowerState::Discharging
        },
    })
}

pub fn build_8bitdo_battery_query(report_len: usize) -> Vec<u8> {
    let size = report_len.clamp(32, 65);
    let mut buf = vec![0u8; size];
    buf[0] = 0x81;
    buf[1] = 0x85;
    buf[2] = 0xC0;
    buf
}

pub fn parse_8bitdo_vendor_reply(frame: &[u8]) -> Option<BatteryReading> {
    if frame.len() < 22 || frame[0] != 0x02 || (frame[1] != 0x04 && frame[1] != 0x05) {
        return None;
    }
    let candidate = if (1..=100).contains(&frame[21]) {
        frame[21]
    } else if (1..=100).contains(&frame[18]) {
        frame[18]
    } else {
        return None;
    };
    let chg = frame.get(22).copied().unwrap_or(0) == 1;
    Some(BatteryReading {
        percent: Some(candidate),
        power_state: if chg {
            if candidate >= 100 {
                PowerState::Full
            } else {
                PowerState::Charging
            }
        } else {
            PowerState::Discharging
        },
    })
}

// ---------------------------------------------------------------------------
// Nintendo Switch Pro / 8BitDo Switch Mode (`0x30` / `0x21`)
// ---------------------------------------------------------------------------

pub fn parse_switch_pro_input_report(frame: &[u8]) -> Option<BatteryReading> {
    if frame.len() < 4 || (frame[0] != 0x30 && frame[0] != 0x21) {
        return None;
    }
    let nibble = frame[2] >> 4;
    let charging = (nibble & 0x01) != 0;
    let level = (nibble >> 1) & 0x07;
    let pct = match level {
        0 => 5,
        1 => 25,
        2 => 50,
        3 => 75,
        4 => 100,
        _ => return None,
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if charging {
            if pct >= 100 {
                PowerState::Full
            } else {
                PowerState::Charging
            }
        } else {
            PowerState::Discharging
        },
    })
}

// ---------------------------------------------------------------------------
// GameSir (`VID 0x3537`: Cyclone 2, Nova 2 Lite, Super Nova / Tarantula Pro)
// ---------------------------------------------------------------------------

pub fn friendly_gamesir_name(pid: u16, raw_product: &str) -> String {
    let trimmed = raw_product.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("controller") {
        return trimmed.to_string();
    }
    match pid {
        0x1022 | 0x1023 => "GameSir Nova Lite".to_string(),
        0x1040 | 0x1041 => "GameSir Nova 2 Lite".to_string(),
        0x1048 | 0x1049 => "GameSir Cyclone 2".to_string(),
        0x103E | 0x1050 | 0x1051 => "GameSir Super Nova".to_string(),
        0x100E | 0x1035 => "GameSir Tarantula Pro".to_string(),
        _ => "小鸡手柄 GameSir".to_string(),
    }
}

pub fn build_gamesir_c2_query(report_len: usize) -> Vec<u8> {
    let size = report_len.clamp(4, 65);
    let mut buf = vec![0u8; size];
    buf[0] = 0x0F;
    buf[1] = 0xF2;
    buf
}

pub fn parse_gamesir_c2(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 37 || buf[0] != 0x12 || (buf[1] | buf[2] | buf[3] | buf[4]) == 0 {
        return None;
    }
    let chg = buf[35];
    let lvl = buf[36].min(100);
    Some(BatteryReading {
        percent: Some(lvl),
        power_state: match chg {
            0 => PowerState::Discharging,
            2 => PowerState::Full,
            _ => PowerState::Charging,
        },
    })
}

pub fn build_gamesir_n2l_query(report_len: usize) -> Vec<u8> {
    let size = report_len.clamp(32, 65);
    let mut buf = vec![0u8; size];
    buf[0] = 0x00;
    buf[1] = 0x01;
    buf[2] = 0x01;
    buf
}

pub fn parse_gamesir_n2l(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 20 || buf[0] == 0xF4 || (buf[1] == 0xF4 && buf[2] == 0x00) || buf[1] != 0x01 {
        return None;
    }
    let raw = buf[19];
    if raw == 0xFF {
        return Some(BatteryReading {
            percent: None,
            power_state: PowerState::Charging,
        });
    }
    if raw > 100 {
        return None;
    }
    let chg = buf.get(20).copied().unwrap_or(0);
    if raw == 0 && chg == 0 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(raw),
        power_state: if chg == 1 {
            if raw >= 100 {
                PowerState::Full
            } else {
                PowerState::Charging
            }
        } else {
            PowerState::Discharging
        },
    })
}

pub fn build_gamesir_sn_query(report_len: usize) -> Vec<u8> {
    let size = report_len.clamp(32, 64);
    let mut buf = vec![0u8; size];
    buf[0] = 0x07;
    buf[1] = 0x03;
    buf[2] = 0x0A;
    buf[3] = 0x01;
    buf
}

pub fn parse_gamesir_sn(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 14 || buf[0] != 0x06 || buf[2] != 0x0A || buf[3] != 0x01 {
        return None;
    }
    let raw = buf[13];
    if raw == 0xFF {
        return Some(BatteryReading {
            percent: None,
            power_state: PowerState::Charging,
        });
    }
    if raw > 100 || (raw == 0 && buf[4] == 0) {
        return None;
    }
    Some(BatteryReading {
        percent: Some(raw),
        power_state: PowerState::Discharging,
    })
}

// ---------------------------------------------------------------------------
// Flydigi (飞智: V1 `0x05 0xEC` & V2 `0x5A 0xA5`)
// ---------------------------------------------------------------------------

pub fn build_flydigi_v1(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len.clamp(16, 65)];
    buf[0] = 0x05;
    buf[1] = 0xEC;
    buf
}

pub fn parse_flydigi_v1(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 16 || buf[15] != 0xEC || buf[3] == 0 {
        return None;
    }
    let raw = buf[11];
    let st = (raw >> 4) & 0x0F;
    let step = raw & 0x0F;
    if st <= 2 && step <= 5 {
        let pct = if st == 2 {
            Some(100)
        } else if st == 1 && step == 0 {
            None
        } else {
            Some((step * 20).min(100))
        };
        let power_state = match st {
            2 => PowerState::Full,
            1 => PowerState::Charging,
            _ => PowerState::Discharging,
        };
        return Some(BatteryReading {
            percent: pct,
            power_state,
        });
    }
    if (98..=114).contains(&raw) {
        let pct = (((u16::from(raw - 98)) * 100) / 16).min(100) as u8;
        return Some(BatteryReading {
            percent: Some(pct),
            power_state: PowerState::Discharging,
        });
    }
    None
}

pub fn build_flydigi_v2(report_id: u8, len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len.clamp(16, 65)];
    buf[0] = report_id;
    buf[1] = 0x5A;
    buf[2] = 0xA5;
    buf[3] = 0x01;
    buf[4] = 0x00;
    buf
}

pub fn parse_flydigi_v2(buf: &[u8], pid: u16) -> Option<(BatteryReading, Option<&'static str>)> {
    if buf.len() < 17 {
        return None;
    }
    let p = if buf[0] == 0x5A { buf } else { &buf[1..] };
    if p.len() < 17 || p[0] != 0x5A || p[1] != 0xA5 || p[2] != 0x01 {
        return None;
    }
    let idx = if p[5] == 0 && p[4] != 0 { 4 } else { 5 };
    if idx + 7 > p.len() {
        return None;
    }
    let dev_id = p[idx];
    if dev_id == 0 {
        return None;
    }
    let is_apex6 = pid == 0x2502 || matches!(dev_id, 149 | 150 | 152);
    let st = (p[idx + 6] >> 4) & 0x0F;
    let step = p[idx + 6] & 0x0F;
    if st > 2 || step > if is_apex6 { 10 } else { 5 } {
        return None;
    }
    let pct = if st == 2 {
        100
    } else {
        (step * if is_apex6 { 10 } else { 20 }).min(100)
    };
    let model_name = match dev_id {
        128 | 129 | 133 | 134 => Some("Flydigi Apex 5"),
        130 => Some("Flydigi Vader 5 Pro"),
        149 | 150 | 152 => Some("Flydigi Apex 6"),
        132 | 146 | 147 | 148 | 151 => Some("Flydigi Direwolf 4"),
        _ => None,
    };
    Some((
        BatteryReading {
            percent: Some(pct),
            power_state: match st {
                2 => PowerState::Full,
                1 => PowerState::Charging,
                _ => PowerState::Discharging,
            },
        },
        model_name,
    ))
}

// ---------------------------------------------------------------------------
// Sony PlayStation DualSense & DualShock 4 (`VID 0x054C`)
// ---------------------------------------------------------------------------

pub fn is_sony_dualsense_pid(pid: u16) -> bool {
    matches!(pid, 0x0CE6 | 0x0DF2)
}

pub fn is_sony_ds4_pid(pid: u16) -> bool {
    matches!(pid, 0x05C4 | 0x09CC | 0x0BA0)
}

/// Parses DualSense USB (`0x01`, byte 53) or Bluetooth (`0x31`, byte 54) input report.
pub fn parse_sony_dualsense(buf: &[u8]) -> Option<BatteryReading> {
    let b = if buf.first() == Some(&0x01) && buf.len() >= 54 {
        buf[53]
    } else if buf.first() == Some(&0x31) && buf.len() >= 55 {
        buf[54]
    } else {
        return None;
    };
    let lvl = b & 0x0F;
    let st = (b >> 4) & 0x0F;
    if st > 0x02 {
        return None;
    }
    let pct = if st == 0x02 {
        100
    } else {
        (lvl * 10 + 5).min(100)
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state: match st {
            0x02 => PowerState::Full,
            0x01 => PowerState::Charging,
            _ => PowerState::Discharging,
        },
    })
}

/// Parses DualShock 4 USB (`0x01`, byte 30/31) or Bluetooth (`0x11`, byte 32) input report.
pub fn parse_sony_ds4(buf: &[u8], is_dongle: bool) -> Option<BatteryReading> {
    let b = if buf.first() == Some(&0x01) && buf.len() >= 32 {
        if is_dongle && (buf[31] & 0x04) != 0 {
            return Some(BatteryReading {
                percent: None,
                power_state: PowerState::Sleeping,
            });
        }
        buf[30]
    } else if buf.first() == Some(&0x11) && buf.len() >= 34 {
        buf[32]
    } else {
        return None;
    };
    let lvl = b & 0x0F;
    let cable = (b & 0x10) != 0;
    if cable {
        match lvl {
            0..=9 => Some(BatteryReading {
                percent: Some(lvl * 10 + 5),
                power_state: PowerState::Charging,
            }),
            10 => Some(BatteryReading {
                percent: Some(100),
                power_state: PowerState::Charging,
            }),
            11 => Some(BatteryReading {
                percent: Some(100),
                power_state: PowerState::Full,
            }),
            _ => None,
        }
    } else if lvl <= 10 {
        let pct = if lvl < 10 { lvl * 10 + 5 } else { 100 };
        Some(BatteryReading {
            percent: Some(pct),
            power_state: PowerState::Discharging,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamepad_parsers_cover_8bitdo_gamesir_flydigi_sony_and_switch() {
        let mut eb = [0u8; 16];
        eb[0] = 0x01;
        eb[14] = 0x80 | 64;
        assert_eq!(parse_8bitdo_input_report(&eb).unwrap().percent, Some(64));

        let sw = parse_switch_pro_input_report(&[0x30, 0x00, 0x70, 0x00]).unwrap();
        assert_eq!(sw.percent, Some(75));
        assert_eq!(sw.power_state, PowerState::Charging);

        let mut c2 = [0u8; 37];
        c2[0] = 0x12;
        c2[1] = 1;
        c2[36] = 77;
        assert_eq!(parse_gamesir_c2(&c2).unwrap().percent, Some(77));

        let mut fd = [0u8; 18];
        fd[0] = 0x5A;
        fd[1] = 0xA5;
        fd[2] = 0x01;
        fd[5] = 130; // Vader 5 Pro
        fd[11] = 0x14; // charging, step 4 -> 80%
        let (fdr, name) = parse_flydigi_v2(&fd, 0).unwrap();
        assert_eq!(fdr.percent, Some(80));
        assert_eq!(name, Some("Flydigi Vader 5 Pro"));

        let mut ds = [0u8; 54];
        ds[0] = 0x01;
        ds[53] = 0x17; // charging, lvl 7 -> 75%
        let dsr = parse_sony_dualsense(&ds).unwrap();
        assert_eq!(dsr.percent, Some(75));
        assert_eq!(dsr.power_state, PowerState::Charging);
    }
}
