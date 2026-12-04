//! Mainstream gaming peripheral brand protocols:
//! - Razer (90-byte protocol for DeathAdder / Viper / Basilisk / BlackWidow + PA Headsets)
//! - Corsair (Bragi 64B, Void Elite, Legacy NXP)
//! - SteelSeries (Rival 3, Aerox, Arctis Nova 7, Arctis 1/7)
//! - HyperX (Gen1, Kingston, Gen2, Pulsefire Haste 2, Cloud III S, Cloud Alpha Wireless, Flight)
//! - ASUS ROG (Direct/Omni `0x12 0x07` mice & `0x12 0x01` keyboards)
//! - Rapoo (A-HUB R7, Gen1 `0xBA`, Keyboard `0xBD`)
//!
//! Adapted in Rust from `s0ng1v/Octans` (`engine/family_request.c`, GPL-3.0).

use super::{crc_xor_range, li_ion_mv_to_percent, BatteryReading};
use crate::monitorbar::devices::PowerState;

// ---------------------------------------------------------------------------
// Razer (`VID 0x1532`)
// ---------------------------------------------------------------------------

/// Builds a 91-byte Razer 90-byte Feature Report (`cmd_id`: `0x80` = battery, `0x84` = charging).
pub fn build_razer90(tx_id: u8, cmd_id: u8) -> [u8; 91] {
    let mut out = [0u8; 91];
    out[0] = 0x00;
    let f = &mut out[1..];
    f[0] = 0x00;
    f[1] = tx_id;
    f[5] = 0x02;
    f[6] = 0x07;
    f[7] = cmd_id;
    f[88] = crc_xor_range(f, 2, 87);
    out
}

/// Parses a Razer 90-byte Feature Report reply; returns `(status, raw_value)`.
/// For battery (`0x80`), raw_value `0..=255` maps to `(val * 100 + 127) / 255`.
/// For charging (`0x84`), raw_value `!= 0` means charging.
pub fn parse_razer90(buf: &[u8], expected_cmd: u8) -> Option<(u8, u8)> {
    if buf.len() < 90 {
        return None;
    }
    let f = if buf.len() >= 91
        && buf[7] == 0x07
        && buf[8] == expected_cmd
        && !(buf[6] == 0x07 && buf[7] == expected_cmd)
    {
        &buf[1..]
    } else {
        buf
    };
    if f[2] != 0x00 || f[3] != 0x00 || f[6] != 0x07 || f[7] != expected_cmd {
        return None;
    }
    Some((f[0], f[9]))
}

/// Converts a Razer `0x07 0x80` raw byte (`0..=255`) into percentage (`0..=100`).
pub fn razer_raw_to_percent(raw: u8) -> u8 {
    ((u16::from(raw) * 100 + 127) / 255).min(100) as u8
}

/// Builds a 64-byte Razer PA Headset query (`0xE1/0x02` wake, `0x21/0x03` battery, `0x2A/0x03` charging).
pub fn build_razer_pa(cmd_id: u8, cmd_type: u8) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0] = 0x02;
    out[1] = 0x80;
    out[2] = if cmd_type == 0x02 { 0x07 } else { 0x08 };
    out[5] = b'P';
    out[6] = b'A';
    out[7] = if cmd_type == 0x02 { 0x0E } else { 0x08 };
    out[9] = cmd_type;
    out[10] = cmd_id;
    if cmd_type == 0x02 {
        out[11] = 0x01;
    }
    out
}

pub fn parse_razer_pa(buf: &[u8], cmd_id: u8) -> Option<u8> {
    for off in [0isize, -1] {
        if off == 0 && buf.first() != Some(&0x02) {
            continue;
        }
        let c = (12 + off) as usize;
        if c + 3 < buf.len() && buf[c] == cmd_id && buf[c + 1] == 0x01 {
            return Some(buf[c + 3]);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Corsair (`VID 0x1B1C`)
// ---------------------------------------------------------------------------

/// Builds a 64-byte Corsair Bragi query (`prop`: `0x0F` = battery in 0.1% units, `0x10` = charge state).
pub fn build_corsair_bragi(target: u8, prop: u8) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0] = 0x02;
    out[1] = target;
    out[2] = 0x02;
    out[3] = prop;
    out
}

/// Parses a Corsair Bragi reply (Shape A & Shape B); returns raw 16-bit LE property value.
pub fn parse_corsair_bragi(buf: &[u8]) -> Option<u16> {
    if buf.len() < 5 {
        return None;
    }
    let d = if buf[0] == 0x00 && buf.len() >= 6 && buf[1] == 0x01 {
        &buf[1..]
    } else {
        buf
    };
    if d.len() < 5 || d[0] != 0x01 {
        return None;
    }
    if d[1] == 0x02 && d[2] == 0x00 {
        return Some(u16::from_le_bytes([d[3], d[4]]));
    }
    if d.len() >= 6 && d[2] == 0x02 && d[3] == 0x00 {
        return Some(u16::from_le_bytes([d[4], d[5]]));
    }
    None
}

/// Parses a Corsair Void Elite reply (`0x64 ... 0xB1`).
pub fn parse_corsair_void_elite(buf: &[u8]) -> Option<BatteryReading> {
    let d = if buf.first() == Some(&0x00) && buf.len() >= 6 && buf[1] == 0x64 {
        &buf[1..]
    } else {
        buf
    };
    if d.len() < 5 || d[0] != 0x64 || d[3] != 0xB1 || d[4] == 0 {
        return None;
    }
    let lvl = d[2] & 0x7F;
    if lvl > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(lvl),
        power_state: if d[4] == 4 || d[4] == 5 {
            PowerState::Charging
        } else {
            PowerState::Discharging
        },
    })
}

/// Parses a Corsair Legacy NXP reply (`0x0E 0x50`).
pub fn parse_corsair_legacy_nxp(buf: &[u8]) -> Option<BatteryReading> {
    let p = if buf.first() == Some(&0x0E) && buf.len() >= 8 {
        &buf[1..]
    } else {
        buf
    };
    if p.len() < 7 {
        return None;
    }
    let pct = match p[4] {
        2 => 100,
        3 => 90,
        4 => 60,
        5 => 30,
        6 => 5,
        7 => 10,
        _ => return None,
    };
    let power_state = if p[4] == 2 {
        PowerState::Full
    } else if p[5] == 2 || p[5] == 3 {
        PowerState::Charging
    } else {
        PowerState::Discharging
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state,
    })
}

// ---------------------------------------------------------------------------
// SteelSeries (`VID 0x1038`)
// ---------------------------------------------------------------------------

pub fn parse_steelseries_rival3(buf: &[u8]) -> Option<BatteryReading> {
    let d = if buf.first() == Some(&0x00) && buf.len() >= 5 && buf[1] == 0xAA {
        &buf[1..]
    } else {
        buf
    };
    if d.len() >= 4 && d[0] == 0xAA && d[1] <= 100 {
        return Some(BatteryReading {
            percent: Some(d[1]),
            power_state: if d[3] != 0 {
                PowerState::Charging
            } else {
                PowerState::Discharging
            },
        });
    }
    None
}

pub fn parse_steelseries_aerox(buf: &[u8]) -> Option<BatteryReading> {
    let d = if buf.first() == Some(&0x00) && buf.len() >= 3 && buf[1] == 0xD2 {
        &buf[1..]
    } else {
        buf
    };
    if d.len() < 2 || d[0] != 0xD2 {
        return None;
    }
    let raw = d[1];
    let charging = (raw & 0x80) != 0;
    let v = raw & 0x7F;
    let pct = if (1..=21).contains(&v) {
        (v - 1) * 5
    } else if v <= 100 {
        v
    } else {
        return None;
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if charging {
            PowerState::Charging
        } else {
            PowerState::Discharging
        },
    })
}

pub fn parse_steelseries_nova7(buf: &[u8]) -> Option<BatteryReading> {
    let d = if buf.first() == Some(&0x00) && buf.len() >= 5 && buf[1] == 0xB0 {
        &buf[1..]
    } else {
        buf
    };
    if d.len() < 4 || d[0] != 0xB0 || d[1] != 0x03 {
        return None;
    }
    let level = d[2];
    let st = d[3];
    if st == 0 || level > 4 {
        return None;
    }
    let pct = (level * 25).min(100);
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if st == 1 {
            PowerState::Charging
        } else {
            PowerState::Discharging
        },
    })
}

pub fn parse_steelseries_arctis_legacy(buf: &[u8]) -> Option<BatteryReading> {
    // Arctis 1 (`06 12`) or Arctis 7 (`06 18`)
    if buf.len() >= 4 && buf[0] == 0x06 && matches!(buf[1], 0x12 | 0x18) && buf[2] <= 100 {
        if buf[2] == 0 && buf[3] == 0 {
            return None;
        }
        return Some(BatteryReading {
            percent: Some(buf[2]),
            power_state: if buf[3] != 0 {
                PowerState::Charging
            } else {
                PowerState::Discharging
            },
        });
    }
    None
}

// ---------------------------------------------------------------------------
// HyperX (`VID 0x03F0` / `0x0951`)
// ---------------------------------------------------------------------------

pub fn parse_hyperx_reply(buf: &[u8]) -> Option<BatteryReading> {
    // Gen 1 (`06 FF BB 02 ...`)
    if buf.len() >= 8 && buf[0] == 0x06 && buf[1] == 0xFF && buf[2] == 0xBB && buf[3] == 0x02
        && buf[7] <= 100
    {
        return Some(BatteryReading {
            percent: Some(buf[7]),
            power_state: PowerState::Discharging,
        });
    }
    // Kingston (`0B .. BB 02 ...`)
    if buf.len() >= 8 && buf[0] == 0x0B && buf[2] == 0xBB && buf[3] == 0x02 && buf[7] <= 100 {
        return Some(BatteryReading {
            percent: Some(buf[7]),
            power_state: PowerState::Discharging,
        });
    }
    // Gen 2 (`66 89 ...`)
    if buf.len() >= 5 && buf[0] == 0x66 && buf[1] == 0x89
        && !(buf[2] == 0 && buf[3] == 0)
        && buf[4] <= 100
    {
        return Some(BatteryReading {
            percent: Some(buf[4]),
            power_state: PowerState::Discharging,
        });
    }
    // Pulsefire Haste 2 (`51 02 ...`)
    if buf.len() >= 8 && buf[0] == 0x51 && buf[1] == 0x02 && buf[2] <= 100 {
        let state = match buf[3] {
            2 => PowerState::Full,
            1 => PowerState::Charging,
            _ => PowerState::Discharging,
        };
        return Some(BatteryReading {
            percent: Some(buf[2]),
            power_state: state,
        });
    }
    // Cloud III S (`0C .. .. .. .. 06 <pct>`)
    if buf.len() >= 7 && buf[0] == 0x0C && buf[5] == 0x06 && buf[6] <= 100 {
        return Some(BatteryReading {
            percent: Some(buf[6]),
            power_state: PowerState::Discharging,
        });
    }
    // Cloud Alpha Wireless (`21 BB 0B <pct>`)
    if buf.len() >= 4 && buf[0] == 0x21 && buf[1] == 0xBB && buf[2] == 0x0B && buf[3] <= 100 {
        return Some(BatteryReading {
            percent: Some(buf[3]),
            power_state: PowerState::Discharging,
        });
    }
    None
}

// ---------------------------------------------------------------------------
// ASUS ROG (`VID 0x0B05`)
// ---------------------------------------------------------------------------

pub fn build_rog_mouse_1207(report_id: u8, len: usize) -> Vec<u8> {
    let size = len.clamp(16, 65);
    let mut out = vec![0u8; size];
    out[0] = report_id;
    out[1] = 0x12;
    out[2] = 0x07;
    out
}

pub fn build_rog_kb_1201(report_id: u8, len: usize) -> Vec<u8> {
    let size = len.clamp(16, 65);
    let mut out = vec![0u8; size];
    out[0] = report_id;
    out[1] = 0x12;
    out[2] = 0x01;
    out
}

pub fn parse_rog_mouse_1207(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 12 {
        return None;
    }
    let prefixed =
        buf.len() >= 13 && matches!(buf[0], 0x00 | 0x03) && buf[1] == 0x12 && buf[2] == 0x07;
    let bare = buf[0] == 0x12 && buf[1] == 0x07;
    if !prefixed && !bare {
        return None;
    }
    let p = if prefixed { &buf[1..] } else { buf };
    if p[4] == 0xFF && p[5] == 0xAA {
        return None;
    }
    let pct_raw = if prefixed { buf[5] } else { p[4] };
    let chg = if prefixed { buf[10] } else { p[9] };
    let mv_le = if prefixed {
        u16::from_le_bytes([buf[8], buf[9]])
    } else {
        u16::from_le_bytes([p[7], p[8]])
    };
    let mv_be = if prefixed {
        u16::from_be_bytes([buf[8], buf[9]])
    } else {
        u16::from_be_bytes([p[7], p[8]])
    };
    let mv = if (2500..=5000).contains(&mv_le) {
        mv_le
    } else {
        mv_be
    };
    if pct_raw == 0 && chg == 0 {
        return None;
    }
    let pct = if pct_raw <= 4 && chg == 0 && !(2500..=5000).contains(&mv) {
        pct_raw * 25
    } else if pct_raw <= 100 {
        pct_raw
    } else {
        li_ion_mv_to_percent(mv)?
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if chg != 0 {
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

pub fn parse_rog_kb_1201(buf: &[u8], pid: u16) -> Option<BatteryReading> {
    if buf.len() < 10 {
        return None;
    }
    let p = if buf[0] == 0x12 && buf[1] == 0x01 {
        buf
    } else if buf.len() >= 11 && buf[1] == 0x12 && buf[2] == 0x01 {
        &buf[1..]
    } else {
        return None;
    };
    if p.len() < 9 || (p[0] == 0xFF && p[1] == 0xAA) {
        return None;
    }
    let is_falchion = matches!(pid, 0x193C | 0x193E | 0x1B04);
    let mut pct = p[5];
    let chg = p[8];
    if is_falchion && p.len() >= 11 {
        if p[10] <= 100 && (p[10] > 0 || chg == 1) {
            pct = p[10];
        } else if p[5] > 0 && p[5] <= 10 {
            pct = p[5] * 10;
        }
    } else if pid == 0x1ACE && p.len() >= 11 && p[5] <= 10 && p[10] > 10 && p[10] <= 100 {
        pct = p[10];
    }
    if pct > 100 || (pct == 0 && chg == 0) {
        return None;
    }
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if chg == 1 {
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
// Rapoo (`VID 0x24AE`)
// ---------------------------------------------------------------------------

pub fn parse_rapoo_mouse_r7(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 8 {
        return None;
    }
    let mut d = buf;
    if d[0] == 0x07 && d.len() >= 9 {
        d = &d[1..];
        if d[0] == 0xB0 && d.len() >= 9 {
            d = &d[1..];
        }
    }
    if d.len() < 8 {
        return None;
    }
    let state = d[6];
    let pct = d[7];
    if !matches!(state, 1 | 2 | 3) || pct > 100 {
        return None;
    }
    if state == 1 && pct == 0 && d[2] == 0 && d[3] == 0 && d[4] == 0 && d[5] == 0 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(pct),
        power_state: match state {
            3 => PowerState::Full,
            2 => PowerState::Charging,
            _ => PowerState::Discharging,
        },
    })
}

pub fn parse_rapoo_kb_bd(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 9 || buf[0] != 0xBD || buf[1] != 0x01 {
        return None;
    }
    let state = buf[7];
    let pct = buf[8];
    if !matches!(state, 1 | 2) || pct > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(pct),
        power_state: if state == 2 {
            PowerState::Charging
        } else {
            PowerState::Discharging
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn razer_corsair_steelseries_hyperx_rog_rapoo_parsers_work() {
        let q_rz = build_razer90(0x1F, 0x80);
        assert_eq!(q_rz[7], 0x07);
        assert_eq!(q_rz[8], 0x80);
        let mut r_rz = [0u8; 91];
        r_rz[1] = 0x02; // success
        r_rz[7] = 0x07;
        r_rz[8] = 0x80;
        r_rz[10] = 204; // ~80%
        let (st, val) = parse_razer90(&r_rz, 0x80).unwrap();
        assert_eq!(st, 0x02);
        assert_eq!(razer_raw_to_percent(val), 80);

        // Corsair Bragi Shape A: 85.0% -> 850 (0x0352)
        let bragi = [0x01u8, 0x02, 0x00, 0x52, 0x03];
        assert_eq!(parse_corsair_bragi(&bragi), Some(850));

        // SteelSeries Aerox: charging + step 16 -> 75%
        let aerox = [0xD2u8, 0x80 | 16];
        let sr = parse_steelseries_aerox(&aerox).unwrap();
        assert_eq!(sr.percent, Some(75));
        assert_eq!(sr.power_state, PowerState::Charging);

        // HyperX Alpha Wireless: 66%
        let hx = [0x21u8, 0xBB, 0x0B, 66];
        assert_eq!(parse_hyperx_reply(&hx).unwrap().percent, Some(66));

        // ASUS ROG 12 07: 90% discharging
        let rog = [0x03u8, 0x12, 0x07, 0x00, 0x00, 90, 0, 0, 0x90, 0x0F, 0, 0, 0];
        assert_eq!(parse_rog_mouse_1207(&rog).unwrap().percent, Some(90));

        // Rapoo R7: charging 72%
        let rapoo = [0x07u8, 0x00, 0, 0, 0, 0, 0, 2, 72];
        let rr = parse_rapoo_mouse_r7(&rapoo).unwrap();
        assert_eq!(rr.percent, Some(72));
        assert_eq!(rr.power_state, PowerState::Charging);
    }
}
