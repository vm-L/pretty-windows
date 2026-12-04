//! Per-brand HID battery probes for mainstream gaming peripherals, OEM wireless platforms,
//! and wireless gamepads.

use super::super::protocols::{
    build_8bitdo_battery_query, build_atk_54l15, build_compx_battery_query, build_corsair_bragi,
    build_flydigi_v1, build_flydigi_v2, build_gamesir_c2_query, build_gamesir_n2l_query,
    build_gamesir_sn_query, build_mchose_by_wireless_cmd0, build_mchose_by_wireless_cmd1,
    build_mchose_glw, build_mchose_qhw, build_razer90, build_razer_pa, build_rog_kb_1201,
    build_rog_mouse_1207, build_sinowealth_65b, build_via_battery_query, friendly_8bitdo_name,
    friendly_gamesir_name, friendly_oem_name, is_oem_wireless_candidate, is_sony_ds4_pid,
    is_sony_dualsense_pid, parse_8bitdo_input_report, parse_8bitdo_vendor_reply,
    parse_atk_mouseinfo, parse_compx_battery_reply, parse_corsair_bragi, parse_corsair_legacy_nxp,
    parse_corsair_void_elite, parse_flydigi_v1, parse_flydigi_v2, parse_gamesir_c2,
    parse_gamesir_n2l, parse_gamesir_sn, parse_hyperx_reply, parse_keychron_b4,
    parse_mchose_by_wired, parse_mchose_by_wireless, parse_mchose_glw, parse_mchose_glw_slot,
    parse_mchose_qhw, parse_rapoo_kb_bd, parse_rapoo_mouse_r7, parse_razer90, parse_razer_pa,
    parse_rog_kb_1201, parse_rog_mouse_1207, parse_sinowealth, parse_sony_ds4,
    parse_sony_dualsense, parse_steelseries_aerox, parse_steelseries_arctis_legacy,
    parse_steelseries_nova7, parse_steelseries_rival3, parse_switch_pro_input_report,
    parse_via_battery, razer_raw_to_percent, BatteryReading, PID_SWITCH_PRO, VID_8BITDO, VID_ASUS,
    VID_CORSAIR, VID_FLYDIGI_V1, VID_FLYDIGI_V2, VID_GAMESIR, VID_HYPERX_HP, VID_HYPERX_KINGSTON,
    VID_MCHOSE_PRIMARY, VID_NINTENDO, VID_RAPOO, VID_RAZER, VID_SONY, VID_STEELSERIES,
};
use super::super::{clean_device_name, DeviceInfo, DeviceKind, PowerState, TransportKind};
use super::{infer_group_kind, HidChannel, HidInterfaceMeta};
use std::collections::{HashMap, HashSet};
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// 2. Mainstream Gaming Brands: Razer, Corsair, SteelSeries, HyperX, ASUS ROG, Rapoo
// ---------------------------------------------------------------------------

pub(super) fn probe_gaming_brands(
    ifaces: &[HidInterfaceMeta],
    lighting_groups: &HashSet<String>,
    now_ms: u64,
    out: &mut Vec<DeviceInfo>,
    probed_groups: &mut HashSet<String>,
) {
    let mut groups: HashMap<&str, Vec<&HidInterfaceMeta>> = HashMap::new();
    for iface in ifaces {
        if matches!(
            iface.vid,
            VID_RAZER
                | VID_CORSAIR
                | VID_STEELSERIES
                | VID_HYPERX_HP
                | VID_HYPERX_KINGSTON
                | VID_ASUS
                | VID_RAPOO
        ) {
            groups.entry(&iface.group_key).or_default().push(iface);
        }
    }

    for (group_key, group) in groups {
        if lighting_groups.contains(group_key) || probed_groups.contains(group_key) {
            continue;
        }
        let sample = group[0];
        let raw_name = group
            .iter()
            .map(|i| i.product.as_str())
            .find(|s| !s.trim().is_empty())
            .unwrap_or("");
        let kind = infer_group_kind(&group, raw_name);

        let reading = match sample.vid {
            VID_RAZER => probe_razer(&group),
            VID_CORSAIR => probe_corsair(&group),
            VID_STEELSERIES => probe_steelseries(&group),
            VID_HYPERX_HP | VID_HYPERX_KINGSTON => probe_hyperx(&group),
            VID_ASUS => probe_asus_rog(&group, sample.pid),
            VID_RAPOO => probe_rapoo(&group),
            _ => None,
        };

        if let Some(r) = reading {
            probed_groups.insert(group_key.to_string());
            let name = clean_device_name(raw_name, kind);
            let transport = if sample.is_bluetooth {
                TransportKind::Bluetooth
            } else {
                TransportKind::Dongle24G
            };
            out.push(DeviceInfo {
                id: format!("brand:{group_key}"),
                name,
                kind,
                transport,
                power_state: r.power_state,
                battery_percent: r.percent,
                vid: sample.vid,
                pid: sample.pid,
                updated_ms: now_ms,
            });
        }
    }
}

fn probe_razer(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    // 1. Razer 90-byte Feature Report protocol (mice & keyboards)
    for iface in group {
        if iface.feature_len == 91 || iface.feature_len == 90 {
            if let Some(chan) = HidChannel::open(&iface.path_wide, false) {
                for &tx_id in &[0x1Fu8, 0x3Fu8, 0xFFu8] {
                    let req = build_razer90(tx_id, 0x80);
                    let send_slice = if iface.feature_len == 90 {
                        &req[1..]
                    } else {
                        &req[..]
                    };
                    if !chan.set_feature(send_slice) {
                        continue;
                    }
                    thread::sleep(Duration::from_millis(25));
                    if let Some(resp) = chan.get_feature(0x00, iface.feature_len) {
                        if let Some((status, raw)) = parse_razer90(&resp, 0x80) {
                            if status == 0x02 && raw > 0 {
                                let pct = razer_raw_to_percent(raw);
                                let mut power_state = PowerState::Discharging;
                                // Query charging state (`0x84`)
                                let chg_req = build_razer90(tx_id, 0x84);
                                let chg_slice = if iface.feature_len == 90 {
                                    &chg_req[1..]
                                } else {
                                    &chg_req[..]
                                };
                                if chan.set_feature(chg_slice) {
                                    thread::sleep(Duration::from_millis(20));
                                    if let Some(cresp) = chan.get_feature(0x00, iface.feature_len) {
                                        if let Some((cst, cval)) = parse_razer90(&cresp, 0x84) {
                                            if cst == 0x02 && cval != 0 {
                                                power_state = if pct >= 100 {
                                                    PowerState::Full
                                                } else {
                                                    PowerState::Charging
                                                };
                                            }
                                        }
                                    }
                                }
                                return Some(BatteryReading {
                                    percent: Some(pct),
                                    power_state,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Razer PA Headset protocol (`64B` output/input on vendor page)
    for iface in group {
        if iface.usage_page >= 0xFF00 && iface.output_len == 64 && iface.input_len >= 16 {
            if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                chan.flush();
                let wake = build_razer_pa(0xE1, 0x02);
                let _ = chan.write_report(&wake, 70);
                thread::sleep(Duration::from_millis(15));
                let q_bat = build_razer_pa(0x21, 0x03);
                if chan.write_report(&q_bat, 70) {
                    let mut rx = vec![0u8; iface.input_len];
                    for _ in 0..4 {
                        if let Some(n) = chan.read_report(&mut rx, 130) {
                            if let Some(val) = parse_razer_pa(&rx[..n], 0x21) {
                                if val <= 100 {
                                    let mut state = PowerState::Discharging;
                                    let q_chg = build_razer_pa(0x2A, 0x03);
                                    if chan.write_report(&q_chg, 70) {
                                        if let Some(cn) = chan.read_report(&mut rx, 110) {
                                            if parse_razer_pa(&rx[..cn], 0x2A).unwrap_or(0) != 0 {
                                                state = PowerState::Charging;
                                            }
                                        }
                                    }
                                    return Some(BatteryReading {
                                        percent: Some(val),
                                        power_state: state,
                                    });
                                }
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
        }
    }
    None
}

fn probe_corsair(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.output_len < 32 || iface.input_len < 5 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };

        // 1. Corsair Bragi (`02 <route> 02 0F`)
        if iface.output_len >= 64 && iface.output_len <= 65 {
            let off = usize::from(iface.output_len >= 65);
            for &route in &[0x08u8, 0x09u8] {
                chan.flush();
                let mut tx = vec![0u8; iface.output_len];
                tx[off..off + 64].copy_from_slice(&build_corsair_bragi(route, 0x0F));
                if chan.write_report(&tx, 80) {
                    let mut rx = vec![0u8; iface.input_len];
                    for _ in 0..5 {
                        if let Some(n) = chan.read_report(&mut rx, 120) {
                            if let Some(raw) = parse_corsair_bragi(&rx[..n]) {
                                if (1..=1000).contains(&raw) {
                                    let pct = ((raw + 5) / 10).min(100) as u8;
                                    let mut state = PowerState::Discharging;
                                    let mut chg_tx = vec![0u8; iface.output_len];
                                    chg_tx[off..off + 64]
                                        .copy_from_slice(&build_corsair_bragi(route, 0x10));
                                    if chan.write_report(&chg_tx, 70) {
                                        if let Some(cn) = chan.read_report(&mut rx, 100) {
                                            if parse_corsair_bragi(&rx[..cn]) == Some(1) {
                                                state = PowerState::Charging;
                                            }
                                        }
                                    }
                                    return Some(BatteryReading {
                                        percent: Some(pct),
                                        power_state: state,
                                    });
                                }
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        // 2. Corsair Void Elite (`C9 64`)
        {
            chan.flush();
            let mut tx = vec![0u8; iface.output_len];
            tx[0] = 0xC9;
            tx[1] = 0x64;
            if chan.write_report(&tx, 70) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 120) {
                        if let Some(r) = parse_corsair_void_elite(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }

        // 3. Corsair Legacy NXP (`0E 50`)
        if iface.output_len >= 64 && iface.input_len >= 7 {
            chan.flush();
            let mut tx = vec![0u8; iface.output_len];
            tx[0] = 0x0E;
            tx[1] = 0x50;
            if chan.write_report(&tx, 70) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 120) {
                        if let Some(r) = parse_corsair_legacy_nxp(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    None
}

fn probe_steelseries(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.output_len < 8 || iface.input_len < 4 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        let mut rx = vec![0u8; iface.input_len];

        // Try SteelSeries commands: Aerox (`0xD2`), Rival 3 (`0xAA`), Nova 7 (`0xB0`), Arctis (`06 18` / `06 12`)
        let cmds: &[&[u8]] = &[&[0x00, 0xD2], &[0x00, 0xAA], &[0x00, 0xB0], &[0x06, 0x18], &[0x06, 0x12]];
        for cmd in cmds {
            chan.flush();
            let mut tx = vec![0u8; iface.output_len];
            let copy_len = cmd.len().min(tx.len());
            tx[..copy_len].copy_from_slice(&cmd[..copy_len]);
            if chan.write_report(&tx, 70) {
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 110) {
                        if let Some(r) = parse_steelseries_aerox(&rx[..n])
                            .or_else(|| parse_steelseries_rival3(&rx[..n]))
                            .or_else(|| parse_steelseries_nova7(&rx[..n]))
                            .or_else(|| parse_steelseries_arctis_legacy(&rx[..n]))
                        {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    None
}

fn probe_hyperx(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.output_len < 20 || iface.input_len < 5 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        let mut rx = vec![0u8; iface.input_len];
        let cmds: &[&[u8]] = &[
            &[0x21, 0xBB, 0x0B],                   // Cloud Alpha Wireless
            &[0x0C, 0x02, 0x03, 0x01, 0x00, 0x06], // Cloud III S
            &[0x06, 0xFF, 0xBB, 0x02],             // Gen 1
            &[0x66, 0x89],                         // Gen 2
            &[0x50, 0x02],                         // Haste 2 / Gen 3
        ];
        for cmd in cmds {
            if iface.output_len < cmd.len() {
                continue;
            }
            chan.flush();
            let mut tx = vec![0u8; iface.output_len];
            tx[..cmd.len()].copy_from_slice(cmd);
            if chan.write_report(&tx, 70) {
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 120) {
                        if let Some(r) = parse_hyperx_reply(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    None
}

fn probe_asus_rog(group: &[&HidInterfaceMeta], pid: u16) -> Option<BatteryReading> {
    for iface in group {
        // ASUS ROG vendor interfaces live on `0xFF01` / `0xFF00` / `0xFF31` (never LampArray `0x0059`)
        if iface.usage_page < 0xFF00 || iface.output_len < 16 || iface.input_len < 10 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        let mut rx = vec![0u8; iface.input_len];

        // Try Mouse (`12 07`) and Keyboard (`12 01`) with Report IDs `0x00`, `0x03`, `0x02`
        for &rid in &[0x00u8, 0x03u8, 0x02u8] {
            chan.flush();
            let q_m = build_rog_mouse_1207(rid, iface.output_len);
            if chan.write_report(&q_m, 70) {
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 110) {
                        if let Some(r) = parse_rog_mouse_1207(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }

            chan.flush();
            let q_k = build_rog_kb_1201(rid, iface.output_len);
            if chan.write_report(&q_k, 70) {
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 110) {
                        if let Some(r) = parse_rog_kb_1201(&rx[..n], pid) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    None
}

fn probe_rapoo(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.input_len < 8 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        // Passive input report `0x07` (Rapoo A-HUB mouse) or `0xBD` (Rapoo keyboard)
        if let Some(buf) = chan.get_input_report(0x07, iface.input_len) {
            if let Some(r) = parse_rapoo_mouse_r7(&buf) {
                return Some(r);
            }
        }
        let mut rx = vec![0u8; iface.input_len];
        if let Some(n) = chan.read_report(&mut rx, 90) {
            if let Some(r) = parse_rapoo_mouse_r7(&rx[..n]).or_else(|| parse_rapoo_kb_bd(&rx[..n]))
            {
                return Some(r);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 3. MCHOSE & Shared OEM Platforms (Bytech / QHW / GLW / CompX / ATK / Sinowealth / Keychron / VIA)
// ---------------------------------------------------------------------------

pub(super) fn probe_oem_wireless_devices(
    ifaces: &[HidInterfaceMeta],
    lighting_groups: &HashSet<String>,
    now_ms: u64,
    out: &mut Vec<DeviceInfo>,
    probed_groups: &mut HashSet<String>,
) {
    let mut groups: HashMap<&str, Vec<&HidInterfaceMeta>> = HashMap::new();
    for iface in ifaces {
        if !iface.is_bluetooth
            && !probed_groups.contains(&iface.group_key)
            && is_oem_wireless_candidate(iface.vid, &iface.product, &iface.manufacturer)
        {
            groups.entry(&iface.group_key).or_default().push(iface);
        }
    }

    for (group_key, group_ifaces) in groups {
        if lighting_groups.contains(group_key) {
            continue;
        }
        let sample = group_ifaces[0];
        let raw_name = group_ifaces
            .iter()
            .map(|i| i.product.as_str())
            .find(|s| !s.trim().is_empty())
            .unwrap_or("");
        let mut kind = infer_group_kind(&group_ifaces, raw_name);
        let display_name = friendly_oem_name(sample.vid, sample.pid, raw_name, kind);

        let mut reading: Option<(BatteryReading, TransportKind, Option<DeviceKind>)> = None;

        for iface in &group_ifaces {
            if reading.is_some() {
                break;
            }

            // A. Bytech / MCHOSE 20-byte Wireless (`UP=0xFF02`, `OUT=20`, `IN=20`, e.g. `3554:FA09`)
            if iface.usage_page == 0xFF02
                && (20..=32).contains(&iface.output_len)
                && iface.input_len >= 20
            {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    let cmds = [
                        build_mchose_by_wireless_cmd0(),
                        build_mchose_by_wireless_cmd1(),
                    ];
                    for cmd in &cmds {
                        chan.flush();
                        let mut tx = vec![0u8; iface.output_len];
                        tx[..20].copy_from_slice(cmd);
                        if chan.write_report(&tx, 100) {
                            let mut rx = vec![0u8; iface.input_len];
                            for _ in 0..5 {
                                if let Some(n) = chan.read_report(&mut rx, 180) {
                                    if let Some(r) = parse_mchose_by_wireless(&rx[..n]) {
                                        reading = Some((
                                            r,
                                            TransportKind::Dongle24G,
                                            Some(DeviceKind::Keyboard),
                                        ));
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                        if reading.is_some() {
                            break;
                        }
                    }
                }
                continue;
            }

            // B. Bytech / MCHOSE Wired 519..=520B Feature Report (`0x87`, RID `0x09`/`0x06`)
            if (519..=520).contains(&iface.feature_len) {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    for &rid in &[0x09u8, 0x06u8] {
                        let mut req = vec![0u8; iface.feature_len];
                        req[0] = rid;
                        req[1] = 0x87;
                        req[4] = 0x01;
                        req[6] = 0x02;
                        if chan.set_feature(&req) {
                            thread::sleep(Duration::from_millis(30));
                            if let Some(resp) = chan.get_feature(rid, iface.feature_len) {
                                if let Some(r) = parse_mchose_by_wired(&resp) {
                                    reading = Some((
                                        r,
                                        TransportKind::Wired,
                                        Some(DeviceKind::Keyboard),
                                    ));
                                    break;
                                }
                            }
                        }
                    }
                }
                continue;
            }

            // C. MCHOSE QHW V3 (`UP=0xFF80`, Report `0x4D`)
            if iface.usage_page == 0xFF80
                && (32..=65).contains(&iface.output_len)
                && iface.input_len >= 32
            {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    for (idx, &cmd) in [0x0904u16, 0x0900u16].iter().enumerate() {
                        chan.flush();
                        let seq = (idx as u8) + 1;
                        let q = build_mchose_qhw(cmd, seq, iface.output_len);
                        if chan.write_report(&q, 90) {
                            let mut rx = vec![0u8; iface.input_len];
                            for _ in 0..4 {
                                if let Some(n) = chan.read_report(&mut rx, 160) {
                                    if let Some(r) = parse_mchose_qhw(&rx[..n], cmd, seq) {
                                        reading = Some((
                                            r,
                                            TransportKind::Dongle24G,
                                            Some(DeviceKind::Keyboard),
                                        ));
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                        if reading.is_some() {
                            break;
                        }
                    }
                }
                continue;
            }

            // D. MCHOSE GLW (`UP=0xFF31:0x0074`, `0x55 0x04/0x05 -> 0xAA`)
            if iface.usage_page == 0xFF31
                && iface.usage == 0x0074
                && (64..=65).contains(&iface.output_len)
                && iface.input_len >= 64
            {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    let with_rid0 = iface.output_len >= 65;
                    let mut slot = 0u8;
                    chan.flush();
                    let q_slot = build_mchose_glw(0x04, 0, 56, with_rid0, iface.output_len);
                    if chan.write_report(&q_slot, 90) {
                        let mut rx = vec![0u8; iface.input_len];
                        for _ in 0..3 {
                            if let Some(n) = chan.read_report(&mut rx, 160) {
                                if let Some(r) = parse_mchose_glw(&rx[..n], 0) {
                                    reading = Some((
                                        r,
                                        TransportKind::Dongle24G,
                                        Some(DeviceKind::Keyboard),
                                    ));
                                    break;
                                }
                                if let Some(s) = parse_mchose_glw_slot(&rx[..n]) {
                                    slot = s;
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    if reading.is_none() {
                        let blk_off = u16::from(slot) * 64;
                        let q_bat = build_mchose_glw(0x05, blk_off, 56, with_rid0, iface.output_len);
                        if chan.write_report(&q_bat, 90) {
                            let mut rx = vec![0u8; iface.input_len];
                            for _ in 0..4 {
                                if let Some(n) = chan.read_report(&mut rx, 160) {
                                    if let Some(r) = parse_mchose_glw(&rx[..n], blk_off) {
                                        reading = Some((
                                            r,
                                            TransportKind::Dongle24G,
                                            Some(DeviceKind::Keyboard),
                                        ));
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
                continue;
            }

            // E. Keychron / VIA Raw (`UP=0xFF60`, `0x08 0x00 0x07` or Feature `0xB4`)
            if iface.usage_page == 0xFF60 && iface.output_len >= 32 && iface.input_len >= 4 {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    chan.flush();
                    let q = build_via_battery_query(iface.output_len);
                    if chan.write_report(&q, 70) {
                        let mut rx = vec![0u8; iface.input_len];
                        for _ in 0..3 {
                            if let Some(n) = chan.read_report(&mut rx, 110) {
                                if let Some(r) = parse_via_battery(&rx[..n])
                                    .or_else(|| parse_keychron_b4(&rx[..n]))
                                {
                                    reading = Some((
                                        r,
                                        TransportKind::Dongle24G,
                                        Some(DeviceKind::Keyboard),
                                    ));
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                }
                continue;
            }

            // F. CompX 17B (`0x08 0x04`, skips `output_len == 20`) & ATK Nordic (`54L15` / `MouseInfo`)
            if iface.usage_page >= 0xFF00
                && iface.output_len >= 17
                && iface.output_len != 20
                && iface.input_len >= 17
            {
                if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                    chan.flush();
                    let q17 = build_compx_battery_query();
                    let mut tx = vec![0u8; iface.output_len];
                    tx[..17].copy_from_slice(&q17);
                    if chan.write_report(&tx, 80) {
                        let mut rx = vec![0u8; iface.input_len];
                        for _ in 0..4 {
                            if let Some(n) = chan.read_report(&mut rx, 120) {
                                if let Some(r) = parse_compx_battery_reply(&rx[..n]) {
                                    reading = Some((r, TransportKind::Dongle24G, None));
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }

                    // ATK 54L15 64B / MouseInfo fallback
                    if reading.is_none() && iface.output_len >= 64 && iface.input_len >= 20 {
                        chan.flush();
                        let q64 = build_atk_54l15();
                        let mut tx64 = vec![0u8; iface.output_len];
                        tx64[..64].copy_from_slice(&q64);
                        if chan.write_report(&tx64, 80) {
                            let mut rx = vec![0u8; iface.input_len];
                            for _ in 0..3 {
                                if let Some(n) = chan.read_report(&mut rx, 120) {
                                    if let Some(r) = parse_atk_mouseinfo(&rx[..n]) {
                                        reading = Some((
                                            r,
                                            TransportKind::Dongle24G,
                                            Some(DeviceKind::Mouse),
                                        ));
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            // G. Sinowealth 65B OEM Feature Report (`00 00 00 02 02 00 83`)
            if reading.is_none()
                && iface.usage_page >= 0xFF00
                && (64..=65).contains(&iface.feature_len)
            {
                if let Some(chan) = HidChannel::open(&iface.path_wide, false) {
                    let q = build_sinowealth_65b();
                    let send_slice = if iface.feature_len == 64 {
                        &q[1..]
                    } else {
                        &q[..]
                    };
                    if chan.set_feature(send_slice) {
                        thread::sleep(Duration::from_millis(25));
                        if let Some(resp) = chan.get_feature(0x00, iface.feature_len) {
                            if let Some(r) = parse_sinowealth(&resp) {
                                reading = Some((r, TransportKind::Dongle24G, None));
                            }
                        }
                    }
                }
            }
        }

        let explicitly_mchose = sample.vid == VID_MCHOSE_PRIMARY
            || sample.product.to_ascii_lowercase().contains("mchose")
            || sample.manufacturer.to_ascii_lowercase().contains("mchose")
            || sample.product.contains("迈从")
            || sample.manufacturer.contains("迈从");

        if let Some((r, transport, proto_kind)) = reading {
            if let Some(pk) = proto_kind {
                kind = pk;
            }
            probed_groups.insert(group_key.to_string());
            out.push(DeviceInfo {
                id: format!("oem:{group_key}"),
                name: display_name,
                kind,
                transport,
                power_state: r.power_state,
                battery_percent: r.percent,
                vid: sample.vid,
                pid: sample.pid,
                updated_ms: now_ms,
            });
        } else if explicitly_mchose {
            probed_groups.insert(group_key.to_string());
            out.push(DeviceInfo {
                id: format!("oem:{group_key}"),
                name: display_name,
                kind,
                transport: TransportKind::Dongle24G,
                power_state: PowerState::Unknown,
                battery_percent: None,
                vid: sample.vid,
                pid: sample.pid,
                updated_ms: now_ms,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Gamepads: 8BitDo, GameSir, Flydigi, Sony DualSense/DS4, Nintendo Switch Pro
// ---------------------------------------------------------------------------

pub(super) fn probe_gamepads(
    ifaces: &[HidInterfaceMeta],
    lighting_groups: &HashSet<String>,
    now_ms: u64,
    out: &mut Vec<DeviceInfo>,
    probed_groups: &mut HashSet<String>,
) {
    let mut groups: HashMap<&str, Vec<&HidInterfaceMeta>> = HashMap::new();
    for iface in ifaces {
        let low_p = iface.product.to_ascii_lowercase();
        let low_m = iface.manufacturer.to_ascii_lowercase();
        let is_target = iface.vid == VID_8BITDO
            || iface.vid == VID_GAMESIR
            || iface.vid == VID_FLYDIGI_V2
            || (iface.vid == VID_FLYDIGI_V1 && (low_p.contains("flydigi") || low_m.contains("flydigi")))
            || (iface.vid == VID_SONY && (is_sony_dualsense_pid(iface.pid) || is_sony_ds4_pid(iface.pid)))
            || (iface.vid == VID_NINTENDO && iface.pid == PID_SWITCH_PRO)
            || low_p.contains("8bitdo")
            || low_p.contains("gamesir")
            || low_p.contains("flydigi");
        if is_target {
            groups.entry(&iface.group_key).or_default().push(iface);
        }
    }

    for (group_key, group) in groups {
        if lighting_groups.contains(group_key) || probed_groups.contains(group_key) {
            continue;
        }
        let sample = group[0];
        let raw_name = group
            .iter()
            .map(|i| i.product.as_str())
            .find(|s| !s.trim().is_empty())
            .unwrap_or("");

        let (mut display_name, reading) = if sample.vid == VID_GAMESIR
            || raw_name.to_ascii_lowercase().contains("gamesir")
        {
            (friendly_gamesir_name(sample.pid, raw_name), probe_gamesir_group(&group))
        } else if sample.vid == VID_FLYDIGI_V2
            || sample.vid == VID_FLYDIGI_V1
            || raw_name.to_ascii_lowercase().contains("flydigi")
        {
            let (r, model_opt) = probe_flydigi_group(&group, sample.pid);
            let name = model_opt
                .map(str::to_string)
                .unwrap_or_else(|| clean_device_name(raw_name, DeviceKind::Gamepad));
            (name, r)
        } else if sample.vid == VID_SONY {
            let name = if is_sony_dualsense_pid(sample.pid) {
                "DualSense 手柄".to_string()
            } else {
                "DualShock 4 手柄".to_string()
            };
            (name, probe_sony_group(&group, sample.pid))
        } else {
            let name = if sample.vid == VID_8BITDO {
                friendly_8bitdo_name(sample.pid, raw_name)
            } else {
                clean_device_name(raw_name, DeviceKind::Gamepad)
            };
            (name, probe_8bitdo_or_switch_group(&group))
        };

        if display_name.is_empty() {
            display_name = DeviceKind::Gamepad.fallback_name().to_string();
        }
        probed_groups.insert(group_key.to_string());
        let (battery_percent, power_state) = match reading {
            Some(r) => (r.percent, r.power_state),
            None => (None, PowerState::Unknown),
        };
        let transport = if sample.is_bluetooth {
            TransportKind::Bluetooth
        } else {
            TransportKind::Dongle24G
        };
        out.push(DeviceInfo {
            id: format!("pad:{group_key}"),
            name: display_name,
            kind: DeviceKind::Gamepad,
            transport,
            power_state,
            battery_percent,
            vid: sample.vid,
            pid: sample.pid,
            updated_ms: now_ms,
        });
    }
}

fn probe_8bitdo_or_switch_group(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    for iface in group {
        if iface.usage_page == 0x0001 && iface.usage == 0x0005 && iface.input_len >= 15 {
            if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 90) {
                        if let Some(r) = parse_8bitdo_input_report(&rx[..n])
                            .or_else(|| parse_switch_pro_input_report(&rx[..n]))
                        {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    for iface in group {
        if iface.vid == VID_8BITDO
            && iface.usage_page >= 0xFF00
            && iface.output_len >= 32
            && iface.input_len >= 22
        {
            if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                chan.flush();
                let q = build_8bitdo_battery_query(iface.output_len);
                if chan.write_report(&q, 70) {
                    let mut rx = vec![0u8; iface.input_len];
                    for _ in 0..5 {
                        if let Some(n) = chan.read_report(&mut rx, 90) {
                            if let Some(r) = parse_8bitdo_vendor_reply(&rx[..n]) {
                                return Some(r);
                            }
                        } else {
                            break;
                        }
                    }
                }
            }
        }
    }
    None
}

fn probe_gamesir_group(group: &[&HidInterfaceMeta]) -> Option<BatteryReading> {
    let mut best: Option<BatteryReading> = None;
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.output_len < 4 || iface.input_len < 14 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        if iface.output_len >= 65 && iface.input_len >= 20 {
            chan.flush();
            let q = build_gamesir_n2l_query(iface.output_len);
            if chan.write_report(&q, 70) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..10 {
                    if let Some(n) = chan.read_report(&mut rx, 90) {
                        if let Some(r) = parse_gamesir_n2l(&rx[..n]) {
                            best = Some(r);
                            if r.percent.is_some() {
                                return best;
                            }
                        }
                    } else {
                        break;
                    }
                }
            }
        }
        if iface.input_len >= 37 {
            chan.flush();
            let q = build_gamesir_c2_query(iface.output_len);
            if chan.write_report(&q, 70) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..8 {
                    if let Some(n) = chan.read_report(&mut rx, 80) {
                        if let Some(r) = parse_gamesir_c2(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
        if iface.output_len >= 32 && iface.input_len >= 32 {
            chan.flush();
            let q = build_gamesir_sn_query(iface.output_len);
            if chan.write_report(&q, 70) {
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..8 {
                    if let Some(n) = chan.read_report(&mut rx, 100) {
                        if let Some(r) = parse_gamesir_sn(&rx[..n]) {
                            return Some(r);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    best
}

fn probe_flydigi_group(
    group: &[&HidInterfaceMeta],
    pid: u16,
) -> (Option<BatteryReading>, Option<&'static str>) {
    for iface in group {
        if iface.usage_page < 0xFF00 || iface.output_len < 16 || iface.input_len < 16 {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, true) else {
            continue;
        };
        let mut rx = vec![0u8; iface.input_len];
        // V2 (`5A A5 01`) for Apex 5 / Vader 5 Pro / Apex 6 / Direwolf 4
        for &rid in &[0x03u8, 0x00u8] {
            chan.flush();
            let q = build_flydigi_v2(rid, iface.output_len);
            if chan.write_report(&q, 70) {
                for _ in 0..4 {
                    if let Some(n) = chan.read_report(&mut rx, 100) {
                        if let Some((r, name)) = parse_flydigi_v2(&rx[..n], pid) {
                            return (Some(r), name);
                        }
                    } else {
                        break;
                    }
                }
            }
        }
        // V1 (`05 EC`) for Apex 4 / Vader 3/4 Pro / Direwolf 2/3
        chan.flush();
        let q1 = build_flydigi_v1(iface.output_len);
        if chan.write_report(&q1, 70) {
            for _ in 0..4 {
                if let Some(n) = chan.read_report(&mut rx, 100) {
                    if let Some(r) = parse_flydigi_v1(&rx[..n]) {
                        return (Some(r), None);
                    }
                } else {
                    break;
                }
            }
        }
    }
    (None, None)
}

fn probe_sony_group(group: &[&HidInterfaceMeta], pid: u16) -> Option<BatteryReading> {
    let is_ds = is_sony_dualsense_pid(pid);
    let is_dongle = pid == 0x0BA0;
    for iface in group {
        if iface.usage_page == 0x0001 && iface.usage == 0x0005 && iface.input_len >= 32 {
            if let Some(chan) = HidChannel::open(&iface.path_wide, true) {
                // Trigger extended BT report on DS4/DualSense if needed
                if iface.is_bluetooth {
                    let _ = chan.get_feature(0x05, 41);
                }
                let mut rx = vec![0u8; iface.input_len];
                for _ in 0..3 {
                    if let Some(n) = chan.read_report(&mut rx, 90) {
                        let parsed = if is_ds {
                            parse_sony_dualsense(&rx[..n])
                        } else {
                            parse_sony_ds4(&rx[..n], is_dongle)
                        };
                        if parsed.is_some() {
                            return parsed;
                        }
                    } else {
                        break;
                    }
                }
            }
        }
    }
    None
}
