//! MCHOSE, CompX/Nordic OEM (VXE/VGN/ATK/Darmoshark/Zaopin/Kysona/Pulsar/Lamzu/WLmouse/Scyrox),
//! Sinowealth OEM, Keychron, VIA Raw, eVision, and RongYuan wireless peripheral protocols.
//!
//! Adapted in Rust from `s0ng1v/Octans` (`engine/family_request.c`, GPL-3.0).

use super::{
    crc_sum_range, crc_xor_range, li_ion_mv_to_percent, BatteryReading, VID_ATK_PRIMARY,
    VID_BYTECH_WIRED, VID_COMPX_SHARED, VID_DAREU, VID_DAREU_ALT, VID_DARMOSHARK, VID_KEYCHRON,
    VID_LAMZU, VID_MCHOSE_ALT1, VID_MCHOSE_ALT2, VID_MCHOSE_ALT3, VID_MCHOSE_ALT4,
    VID_MCHOSE_PRIMARY, VID_WLMOUSE,
};
use crate::monitorbar::devices::{DeviceKind, PowerState};

/// Returns whether a VID/name pair belongs to MCHOSE or shared Chinese OEM wireless platforms
/// (CompX, Bytech, ATK/VXE/VGN, Dareu, AULA, Lamzu, Pulsar, WLmouse, Darmoshark, Keychron).
pub fn is_oem_wireless_candidate(vid: u16, product: &str, manufacturer: &str) -> bool {
    let lower_p = product.to_ascii_lowercase();
    let lower_m = manufacturer.to_ascii_lowercase();
    for kw in [
        "mchose",
        "迈从",
        "compx",
        "vxe",
        "vgn",
        "atk",
        "aula",
        "狼蛛",
        "dareu",
        "达尔优",
        "darmoshark",
        "lamzu",
        "pulsar",
        "wlmouse",
        "zaopin",
        "kysona",
        "scyrox",
        "keychron",
        "nuphy",
        "ajazz",
        "黑爵",
        "rainy75",
    ] {
        if lower_p.contains(kw) || lower_m.contains(kw) {
            return true;
        }
    }
    matches!(
        vid,
        VID_MCHOSE_PRIMARY
            | VID_COMPX_SHARED
            | VID_ATK_PRIMARY
            | VID_MCHOSE_ALT1
            | VID_MCHOSE_ALT2
            | VID_MCHOSE_ALT3
            | VID_MCHOSE_ALT4
            | VID_BYTECH_WIRED
            | VID_DAREU
            | VID_DAREU_ALT
            | VID_LAMZU
            | VID_WLMOUSE
            | VID_DARMOSHARK
            | VID_KEYCHRON
    )
}

/// Produces a clean display name for generic OEM receiver strings (e.g. `"2.4G Wireless Receiver"`).
pub fn friendly_oem_name(vid: u16, pid: u16, raw_product: &str, kind: DeviceKind) -> String {
    let trimmed = raw_product.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_generic = trimmed.is_empty()
        || lower == "2.4g wireless receiver"
        || lower == "wireless receiver"
        || lower == "usb receiver"
        || lower == "compx 2.4g receiver"
        || lower == "gaming keyboard"
        || lower == "wireless keyboard"
        || lower == "gaming mouse"
        || lower == "wireless mouse";
    if !is_generic {
        return trimmed.to_string();
    }
    if vid == VID_COMPX_SHARED && pid == 0xFA09 {
        return "无线键盘".to_string();
    }
    match kind {
        DeviceKind::Mouse => "无线鼠标".to_string(),
        DeviceKind::Keyboard => "无线键盘".to_string(),
        _ => kind.fallback_name().to_string(),
    }
}

// ---------------------------------------------------------------------------
// Bytech / MCHOSE 20-byte Wireless (`0x13 0x4A 0x01 ... 0x5E`) & Wired (`0x87`)
// ---------------------------------------------------------------------------

pub fn build_mchose_by_wireless_cmd0() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0] = 0x13;
    out[1] = 0x4A;
    out[2] = 0x01;
    out[19] = crc_sum_range(&out, 0, 18); // 0x5E
    out
}

pub fn build_mchose_by_wireless_cmd1() -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0] = 0x13;
    out[1] = 0x4A;
    out[2] = 0x01;
    out[8] = 0x5E;
    out
}

pub fn parse_mchose_by_wireless(buf: &[u8]) -> Option<BatteryReading> {
    let base = if buf.first() == Some(&0x13) && buf.len() >= 7 {
        1usize
    } else {
        0usize
    };
    if base + 6 > buf.len() {
        return None;
    }
    if buf[base] != 0x4A
        || buf[base + 1] != 0x01
        || buf[base + 2] != 0x00
        || !(2..=14).contains(&buf[base + 3])
    {
        return None;
    }
    if base == 1 && buf.len() >= 20 && buf[19] != 0 && buf[19] != crc_sum_range(buf, 0, 18) {
        return None;
    }
    let lvl = buf[base + 4];
    let flags = buf[base + 5];
    if lvl == 0 || lvl > 100 {
        return None;
    }
    let chg = ((flags >> 4) & 0x0F) == 1;
    let full = (flags & 0x0F) == 1;
    let power_state = if chg && full && lvl >= 95 {
        PowerState::Full
    } else if chg {
        PowerState::Charging
    } else {
        PowerState::Discharging
    };
    Some(BatteryReading {
        percent: Some(lvl),
        power_state,
    })
}

pub fn parse_mchose_by_wired(buf: &[u8]) -> Option<BatteryReading> {
    let base = if matches!(buf.first(), Some(&0x06 | &0x09)) && buf.len() >= 10 {
        1usize
    } else {
        0usize
    };
    if base + 9 > buf.len() {
        return None;
    }
    if buf[base] != 0x87 || buf[base + 1] != 0x00 || buf[base + 2] != 0x00 {
        return None;
    }
    let lvl = buf[base + 7];
    let flags = buf[base + 8];
    if (flags & 0xEC) != 0 || lvl == 0 || lvl > 100 {
        return None;
    }
    let hi = (flags & 0xF0) != 0;
    let lo = (flags & 0x0F) != 0;
    let power_state = if (hi || lo) && lvl >= 100 && lo {
        PowerState::Full
    } else if hi || lo {
        PowerState::Charging
    } else {
        PowerState::Discharging
    };
    Some(BatteryReading {
        percent: Some(lvl),
        power_state,
    })
}

// ---------------------------------------------------------------------------
// MCHOSE QHW V3 (`UP=0xFF80`, Report `0x4D`) & GLW (`0x55/0xAA`)
// ---------------------------------------------------------------------------

pub fn build_mchose_qhw(cmd: u16, seq: u8, len: usize) -> Vec<u8> {
    let size = len.clamp(16, 65);
    let mut out = vec![0u8; size];
    out[0] = 0x4D;
    out[1] = 0x01;
    out[2] = 0x03;
    out[3] = 0x00;
    out[4] = (cmd & 0xFF) as u8;
    out[5] = (cmd >> 8) as u8;
    out[6] = 0x00;
    out[7] = seq;
    out[8] = crc_xor_range(&out, 2, 7);
    out
}

pub fn parse_mchose_qhw(buf: &[u8], expected_cmd: u16, expected_seq: u8) -> Option<BatteryReading> {
    let p = if buf.first() == Some(&0x4D) && buf.len() >= 11 {
        &buf[1..]
    } else {
        buf
    };
    if p.len() < 10 || p[0] != 0x01 || (p[1] != 0x03 && p[1] != 0x01) {
        return None;
    }
    let dlen = p[2] as usize;
    if dlen == 0 || dlen + 8 > p.len() {
        return None;
    }
    let cmd = u16::from_le_bytes([p[3], p[4]]);
    if cmd != expected_cmd || p[5] != 0x00 {
        return None;
    }
    if expected_seq != 0 && p[6] != expected_seq {
        return None;
    }
    if crc_xor_range(p, 1, 6 + dlen) != p[7 + dlen] {
        return None;
    }
    if cmd == 0x0904 && dlen >= 2 {
        let chg = p[7];
        let lvl = p[8];
        if chg > 2 || lvl == 0 || lvl > 100 {
            return None;
        }
        return Some(BatteryReading {
            percent: Some(lvl),
            power_state: match chg {
                1 => PowerState::Charging,
                2 => PowerState::Full,
                _ => PowerState::Discharging,
            },
        });
    }
    if cmd == 0x0900 && dlen >= 13 && p.len() >= 20 {
        let conn_st = p[17];
        let chg = p[18];
        let lvl = p[19];
        if conn_st == 0 {
            return Some(BatteryReading {
                percent: None,
                power_state: PowerState::Sleeping,
            });
        }
        if chg > 2 || lvl == 0 || lvl > 100 {
            return None;
        }
        return Some(BatteryReading {
            percent: Some(lvl),
            power_state: match chg {
                1 => PowerState::Charging,
                2 => PowerState::Full,
                _ => PowerState::Discharging,
            },
        });
    }
    None
}

pub fn build_mchose_glw(cmd: u8, offset: u16, count: u8, with_rid0: bool, len: usize) -> Vec<u8> {
    let off = usize::from(with_rid0);
    let size = len.max(off + 8).min(65);
    let mut out = vec![0u8; size];
    let f = &mut out[off..];
    f[0] = 0x55;
    f[1] = cmd;
    f[2] = 0x00;
    f[3] = count
        .wrapping_add((offset & 0xFF) as u8)
        .wrapping_add((offset >> 8) as u8);
    f[4] = count;
    f[5] = (offset & 0xFF) as u8;
    f[6] = (offset >> 8) as u8;
    f[7] = 0x00;
    out
}

pub fn parse_mchose_glw_slot(buf: &[u8]) -> Option<u8> {
    let p = if buf.first() == Some(&0x00) && buf.len() >= 15 && buf[1] == 0xAA {
        &buf[1..]
    } else {
        buf
    };
    if p.len() < 14 || p[0] != 0xAA || p[1] != 0x04 {
        return None;
    }
    let sz = p[4] as usize;
    if sz < 6 || 8 + sz > p.len() || crc_sum_range(p, 4, 7 + sz) != p[3] {
        return None;
    }
    let pay = &p[8..];
    if pay[0] > 3 {
        return None;
    }
    let mut seen = [false; 4];
    let mut perm = true;
    for i in 0..4 {
        let v = pay[2 + i] as usize;
        if v > 3 || seen[v] {
            perm = false;
            break;
        }
        seen[v] = true;
    }
    Some(if perm {
        pay[2 + pay[0] as usize]
    } else {
        pay[0]
    })
}

pub fn parse_mchose_glw(buf: &[u8], expected_offset: u16) -> Option<BatteryReading> {
    let p = if buf.first() == Some(&0x00)
        && buf.len() >= 5
        && matches!(buf[1], 0xAA | 0xFA)
    {
        &buf[1..]
    } else {
        buf
    };
    if p.len() >= 4 && p[0] == 0xFA && p[1] == 0xFB && p[2] == 0x07 {
        let lvl = p[3];
        if lvl == 0 || lvl > 100 {
            return None;
        }
        return Some(BatteryReading {
            percent: Some(lvl),
            power_state: PowerState::Discharging,
        });
    }
    if p.len() < 41 || p[0] != 0xAA || p[1] != 0x05 {
        return None;
    }
    let sz = p[4] as usize;
    let off = u16::from_le_bytes([p[5], p[6]]);
    if sz < 33 || off != expected_offset || 8 + sz > p.len() || crc_sum_range(p, 4, 7 + sz) != p[3]
    {
        return None;
    }
    let raw = p[8 + 32];
    let lvl = raw & 0x7F;
    if lvl == 0 || lvl > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(lvl),
        power_state: if (raw & 0x80) != 0 {
            if lvl >= 100 {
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
// CompX 17-byte OEM (VXE / VGN / ATK / Darmoshark / Zaopin / Kysona / Pulsar / Lamzu / WLmouse)
// ---------------------------------------------------------------------------

pub fn compx_checksum(bytes: &[u8; 16]) -> u8 {
    let sum = bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    0x55u8.wrapping_sub(sum)
}

pub fn build_compx_battery_query() -> [u8; 17] {
    let mut head = [0u8; 16];
    head[0] = 0x08;
    head[1] = 0x04;
    let csum = compx_checksum(&head);
    let mut frame = [0u8; 17];
    frame[..16].copy_from_slice(&head);
    frame[16] = csum;
    frame
}

pub fn parse_compx_battery_reply(frame: &[u8]) -> Option<BatteryReading> {
    if frame.len() < 17 || !matches!(frame[0], 0x08 | 0x09) || frame[1] != 0x04 {
        return None;
    }
    let mut head = [0u8; 16];
    head.copy_from_slice(&frame[..16]);
    let expected = compx_checksum(&head);
    let mut alt_head = head;
    alt_head[0] = 0x08;
    let expected_alt = compx_checksum(&alt_head);
    let expected_no_rid = expected.wrapping_add(frame[0]);
    if frame[16] != expected && frame[16] != expected_alt && frame[16] != expected_no_rid {
        return None;
    }
    let pct = frame[6];
    let charging = frame[7];
    let mv = u16::from_be_bytes([frame[8], frame[9]]);
    if pct == 0 && mv == 0 {
        return Some(BatteryReading {
            percent: None,
            power_state: PowerState::Sleeping,
        });
    }
    let resolved_pct = if (1..=100).contains(&pct) {
        Some(pct)
    } else {
        li_ion_mv_to_percent(mv)
    }?;
    Some(BatteryReading {
        percent: Some(resolved_pct),
        power_state: if charging != 0 {
            if resolved_pct >= 100 {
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
// ATK / VXE / VGN Nordic (54L15 64B & MouseInfo) + Sinowealth 65B OEM
// ---------------------------------------------------------------------------

pub fn build_atk_54l15() -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0] = 0x08;
    out[1] = 0x7D;
    out[2] = 0x72;
    out[3] = 0x02;
    out[5] = 0x01;
    out[6] = 0x07;
    out[7] = 0x01;
    out
}

pub fn parse_atk_mouseinfo(buf: &[u8]) -> Option<BatteryReading> {
    let r = if buf.first() != Some(&0x13) && buf.len() >= 21 && buf[1] == 0x13 {
        &buf[1..]
    } else {
        buf
    };
    if r.len() < 20 || r[0] != 0x13 || r[2] != 0x00 || r[17] > 100 {
        return None;
    }
    let pct = r[17];
    let state = if r[18] == 1 {
        PowerState::Full
    } else if r[16] == 1 {
        PowerState::Charging
    } else {
        PowerState::Discharging
    };
    Some(BatteryReading {
        percent: Some(pct),
        power_state: state,
    })
}

pub fn build_sinowealth_65b() -> [u8; 65] {
    let mut out = [0u8; 65];
    out[3] = 0x02;
    out[4] = 0x02;
    out[5] = 0x00;
    out[6] = 0x83;
    out
}

pub fn parse_sinowealth(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() >= 4 && buf[0] == 0x03 && buf[1] == 0x00 && buf[2] <= 100 {
        return Some(BatteryReading {
            percent: Some(buf[2]),
            power_state: if buf[3] != 0 {
                PowerState::Charging
            } else {
                PowerState::Discharging
            },
        });
    }
    if buf.len() < 8 {
        return None;
    }
    for i in 5..buf.len().saturating_sub(2) {
        if buf[i] == 0x83
            && buf[i - 1] == 0x00
            && buf[i - 2] == 0x02
            && matches!(buf[i - 5], 0xA1 | 0xA2)
        {
            let pct = buf[i + 2].min(100);
            if pct == 0 && buf[i + 1] == 0 {
                return None;
            }
            return Some(BatteryReading {
                percent: Some(pct),
                power_state: if buf[i + 1] != 0 {
                    PowerState::Charging
                } else {
                    PowerState::Discharging
                },
            });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Keychron & VIA Raw Wireless Keyboards
// ---------------------------------------------------------------------------

pub fn build_via_battery_query(len: usize) -> Vec<u8> {
    let size = len.clamp(32, 65);
    let mut out = vec![0u8; size];
    if size >= 33 {
        out[1] = 0x08;
        out[2] = 0x00;
        out[3] = 0x07;
    } else {
        out[0] = 0x08;
        out[1] = 0x00;
        out[2] = 0x07;
    }
    out
}

pub fn parse_via_battery(buf: &[u8]) -> Option<BatteryReading> {
    let p = if buf.len() >= 33 && buf[0] == 0x00 && buf[1] == 0x08 {
        &buf[1..]
    } else {
        buf
    };
    if p.len() < 4 || p[0] != 0x08 || p[1] != 0x00 || p[2] != 0x07 || p[3] == 0 || p[3] > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(p[3]),
        power_state: PowerState::Discharging,
    })
}

pub fn parse_keychron_b4(buf: &[u8]) -> Option<BatteryReading> {
    if buf.len() < 21 || buf[0] != 0xB4 || buf[1] != 0x06 || buf[20] == 0 || buf[20] > 100 {
        return None;
    }
    Some(BatteryReading {
        percent: Some(buf[20]),
        power_state: PowerState::Discharging,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mchose_by_wireless_parses_live_captured_frame() {
        let q = build_mchose_by_wireless_cmd0();
        assert_eq!(q[19], 0x5E);
        let real_frame: [u8; 20] = [
            0x13, 0x4A, 0x01, 0x00, 0x02, 0x52, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0xB3,
        ];
        let r = parse_mchose_by_wireless(&real_frame).unwrap();
        assert_eq!(r.percent, Some(82));
        assert_eq!(r.power_state, PowerState::Discharging);
    }

    #[test]
    fn compx_sinowealth_and_via_parsers_work() {
        let mut head = [0u8; 16];
        head[0] = 0x08;
        head[1] = 0x04;
        head[6] = 73;
        head[7] = 1;
        let mut compx = [0u8; 17];
        compx[..16].copy_from_slice(&head);
        compx[16] = compx_checksum(&head);
        assert_eq!(parse_compx_battery_reply(&compx).unwrap().percent, Some(73));

        let sino = [0xA1u8, 0, 0, 0x02, 0x00, 0x83, 0x01, 68, 0];
        let sr = parse_sinowealth(&sino).unwrap();
        assert_eq!(sr.percent, Some(68));
        assert_eq!(sr.power_state, PowerState::Charging);

        let via = [0x08u8, 0x00, 0x07, 91];
        assert_eq!(parse_via_battery(&via).unwrap().percent, Some(91));
    }
}
