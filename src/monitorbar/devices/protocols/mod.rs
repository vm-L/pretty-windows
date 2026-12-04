//! Pure, cross-platform HID battery protocol frame builders and parsers.
//!
//! Covers 20+ mainstream peripheral brands and 5 shared OEM wireless platforms in pure Rust:
//! - Logitech HID++ 1.0 / 2.0 (`logitech`)
//! - MCHOSE, CompX 17B OEM (VXE/VGN/ATK/Darmoshark/Zaopin/Kysona/Pulsar/Lamzu/WLmouse/Scyrox),
//!   ATK Nordic, Sinowealth OEM, Keychron / VIA / eVision / RongYuan (`mchose_oem`)
//! - Razer, Corsair, SteelSeries, HyperX, ASUS ROG, Rapoo (`gaming_brands`)
//! - 8BitDo, GameSir, Flydigi, Sony DualSense / DualShock 4, Nintendo Switch Pro (`gamepads`)
//!
//! Protocol frame formats are adapted in Rust from `s0ng1v/Octans` (GPL-3.0),
//! license-compatible with Pretty Windows (GPL-3.0).

pub mod gamepads;
pub mod gaming_brands;
pub mod logitech;
pub mod mchose_oem;

pub use gamepads::*;
pub use gaming_brands::*;
pub use logitech::*;
pub use mchose_oem::*;

use super::PowerState;

/// Known USB Vendor IDs for supported peripheral brands & OEM platforms.
pub const VID_LOGITECH: u16 = 0x046D;
pub const VID_RAZER: u16 = 0x1532;
pub const VID_CORSAIR: u16 = 0x1B1C;
pub const VID_STEELSERIES: u16 = 0x1038;
pub const VID_HYPERX_HP: u16 = 0x03F0;
pub const VID_HYPERX_KINGSTON: u16 = 0x0951;
pub const VID_ASUS: u16 = 0x0B05;
pub const VID_RAPOO: u16 = 0x24AE;
pub const VID_KEYCHRON: u16 = 0x3434;
pub const VID_SONY: u16 = 0x054C;
pub const VID_NINTENDO: u16 = 0x057E;
pub const VID_8BITDO: u16 = 0x2DC8;
pub const VID_GAMESIR: u16 = 0x3537;
pub const VID_FLYDIGI_V2: u16 = 0x37D7;
pub const VID_FLYDIGI_V1: u16 = 0x04B4;

// MCHOSE & shared Chinese/OEM 2.4G receiver VIDs (CompX / Bytech / ATK / VXE / VGN / Dareu / AULA / Lamzu / Pulsar / WLmouse)
pub const VID_MCHOSE_PRIMARY: u16 = 0x373B;
pub const VID_COMPX_SHARED: u16 = 0x3554;
pub const VID_ATK_PRIMARY: u16 = 0x3710;
pub const VID_MCHOSE_ALT1: u16 = 0x320F;
pub const VID_MCHOSE_ALT2: u16 = 0x291D;
pub const VID_MCHOSE_ALT3: u16 = 0x41E4;
pub const VID_MCHOSE_ALT4: u16 = 0x3837;
pub const VID_BYTECH_WIRED: u16 = 0x258A;
pub const VID_DAREU: u16 = 0x260D;
pub const VID_DAREU_ALT: u16 = 0x363D;
pub const VID_LAMZU: u16 = 0x373E;
pub const VID_WLMOUSE: u16 = 0x36A7;
pub const VID_DARMOSHARK: u16 = 0x248A;

pub const PID_SWITCH_PRO: u16 = 0x2009;

/// HID LampArray Usage Page (motherboard/RGB lighting) that must never receive vendor probes.
pub const USAGE_PAGE_LAMP_ARRAY: u16 = 0x0059;

/// Parsed battery telemetry from a protocol response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryReading {
    pub percent: Option<u8>,
    pub power_state: PowerState,
}

/// Converts a single-cell Li-ion millivolt reading to an estimated percentage (`0..=100`).
pub fn li_ion_mv_to_percent(mv: u16) -> Option<u8> {
    if !(2900..=4450).contains(&mv) {
        return None;
    }
    const CURVE: [(u16, u8); 12] = [
        (3300, 0),
        (3450, 5),
        (3580, 10),
        (3680, 20),
        (3740, 30),
        (3790, 40),
        (3840, 50),
        (3900, 60),
        (3960, 70),
        (4030, 80),
        (4110, 90),
        (4180, 100),
    ];
    if mv <= CURVE[0].0 {
        return Some(0);
    }
    if mv >= CURVE[CURVE.len() - 1].0 {
        return Some(100);
    }
    for pair in CURVE.windows(2) {
        let (v0, p0) = pair[0];
        let (v1, p1) = pair[1];
        if mv >= v0 && mv <= v1 {
            let span_v = u32::from(v1 - v0).max(1);
            let span_p = u32::from(p1 - p0);
            let offset = u32::from(mv - v0);
            let pct = u32::from(p0) + (offset * span_p + span_v / 2) / span_v;
            return Some(pct.min(100) as u8);
        }
    }
    Some(100)
}

pub(crate) fn crc_sum_range(buf: &[u8], start: usize, end_inclusive: usize) -> u8 {
    if start > end_inclusive || end_inclusive >= buf.len() {
        return 0;
    }
    buf[start..=end_inclusive]
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b))
}

pub(crate) fn crc_xor_range(buf: &[u8], start: usize, end_inclusive: usize) -> u8 {
    if start > end_inclusive || end_inclusive >= buf.len() {
        return 0;
    }
    buf[start..=end_inclusive].iter().fold(0u8, |acc, &b| acc ^ b)
}
