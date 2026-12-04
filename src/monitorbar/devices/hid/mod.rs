//! Safe non-blocking HID enumeration, Overlapped I/O channel, and multi-brand dispatch.
//!
//! Covers:
//! - Logitech HID++ 1.0 / 2.0
//! - Razer, Corsair, SteelSeries, HyperX, ASUS ROG, Rapoo (`brands.rs`)
//! - MCHOSE & shared OEM platforms: Bytech 20B/wired, QHW V3, GLW, CompX 17B (VXE/VGN/ATK/
//!   Darmoshark/Zaopin/Kysona/Pulsar/Lamzu/WLmouse/Scyrox), ATK Nordic, Sinowealth, Keychron/VIA
//! - Gamepads: 8BitDo, GameSir, Flydigi, Sony DualSense / DualShock 4, Nintendo Switch Pro
//! - Standard HID Battery Usage Page (`0x06/0x20` or `0x85/0x66`) passive readout

mod brands;

use super::protocols::{
    build_hidpp_long, build_hidpp_short, map_hidpp_device_type, parse_hidpp10_reg07,
    parse_hidpp10_reg0d, parse_hidpp_battery_status, parse_hidpp_battery_voltage,
    parse_hidpp_error, parse_hidpp_unified_battery, BatteryReading, HIDPP_FEAT_BATTERY_STATUS,
    HIDPP_FEAT_BATTERY_VOLTAGE, HIDPP_FEAT_DEVICE_NAME, HIDPP_FEAT_ROOT,
    HIDPP_FEAT_UNIFIED_BATTERY, HIDPP_LONG_REPORT_ID, HIDPP_SHORT_REPORT_ID, HIDPP_SW_ID,
    USAGE_PAGE_LAMP_ARRAY, VID_LOGITECH,
};
use super::{
    clean_device_name, infer_device_kind_from_name, DeviceInfo, DeviceKind, PowerState,
    TransportKind,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HidD_FlushQueue, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
    HidD_GetInputReport, HidD_GetManufacturerString, HidD_GetPreparsedData,
    HidD_GetProductString, HidD_SetFeature, HidD_SetOutputReport, HidP_GetCaps, HidP_GetValueCaps,
    HidP_Input, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, ReleaseMutex, ResetEvent, WaitForSingleObject,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

struct DevInfoGuard(HDEVINFO);
impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
}

struct HandleGuard(HANDLE);
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct MutexLockGuard(HANDLE, bool);
impl Drop for MutexLockGuard {
    fn drop(&mut self) {
        unsafe {
            if self.1 {
                let _ = ReleaseMutex(self.0);
            }
            if !self.0.is_invalid() && !self.0 .0.is_null() {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct HidInterfaceMeta {
    pub path_wide: Vec<u16>,
    pub group_key: String,
    pub interface_num: Option<u32>,
    pub vid: u16,
    pub pid: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: usize,
    pub output_len: usize,
    pub feature_len: usize,
    pub product: String,
    pub manufacturer: String,
    pub is_bluetooth: bool,
    pub has_std_battery_usage: Option<u8>,
}

/// Overlapped non-blocking HID handle wrapper with hard timeout & `CancelIoEx`.
pub(super) struct HidChannel {
    handle: HandleGuard,
    read_evt: HandleGuard,
    write_evt: HandleGuard,
}

impl HidChannel {
    pub(super) fn open(path_wide: &[u16], rw: bool) -> Option<Self> {
        let access = if rw {
            GENERIC_READ.0 | GENERIC_WRITE.0
        } else {
            0
        };
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path_wide.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                None,
            )
            .ok()?
        };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let read_evt = unsafe { CreateEventW(None, true, false, None).ok()? };
        let write_evt = unsafe { CreateEventW(None, true, false, None).ok()? };
        Some(Self {
            handle: HandleGuard(handle),
            read_evt: HandleGuard(read_evt),
            write_evt: HandleGuard(write_evt),
        })
    }

    pub(super) fn flush(&self) {
        unsafe {
            let _ = HidD_FlushQueue(self.handle.0);
        }
    }

    pub(super) fn write_report(&self, data: &[u8], timeout_ms: u32) -> bool {
        unsafe {
            let _ = ResetEvent(self.write_evt.0);
            let mut ov = OVERLAPPED {
                hEvent: self.write_evt.0,
                ..Default::default()
            };
            let mut written = 0u32;
            let res = WriteFile(self.handle.0, Some(data), Some(&mut written), Some(&mut ov));
            if res.is_ok() {
                return true;
            }
            if GetLastError() == ERROR_IO_PENDING {
                let wait = WaitForSingleObject(self.write_evt.0, timeout_ms);
                if wait == WAIT_OBJECT_0 {
                    let mut xfer = 0u32;
                    return GetOverlappedResult(self.handle.0, &ov, &mut xfer, false).is_ok();
                }
                let _ = CancelIoEx(self.handle.0, Some(&ov));
                let mut xfer = 0u32;
                let _ = GetOverlappedResult(self.handle.0, &ov, &mut xfer, true);
            }
            HidD_SetOutputReport(self.handle.0, data.as_ptr().cast::<c_void>(), data.len() as u32)
                .as_bool()
        }
    }

    pub(super) fn read_report(&self, buf: &mut [u8], timeout_ms: u32) -> Option<usize> {
        unsafe {
            let _ = ResetEvent(self.read_evt.0);
            let mut ov = OVERLAPPED {
                hEvent: self.read_evt.0,
                ..Default::default()
            };
            let mut read_bytes = 0u32;
            let res = ReadFile(self.handle.0, Some(buf), Some(&mut read_bytes), Some(&mut ov));
            if res.is_ok() {
                return Some(read_bytes as usize);
            }
            if GetLastError() == ERROR_IO_PENDING {
                let wait = WaitForSingleObject(self.read_evt.0, timeout_ms);
                if wait == WAIT_OBJECT_0 {
                    let mut xfer = 0u32;
                    if GetOverlappedResult(self.handle.0, &ov, &mut xfer, false).is_ok() {
                        return Some(xfer as usize);
                    }
                } else {
                    let _ = CancelIoEx(self.handle.0, Some(&ov));
                    let mut xfer = 0u32;
                    let _ = GetOverlappedResult(self.handle.0, &ov, &mut xfer, true);
                }
            }
            None
        }
    }

    pub(super) fn set_feature(&self, data: &[u8]) -> bool {
        unsafe {
            HidD_SetFeature(self.handle.0, data.as_ptr().cast::<c_void>(), data.len() as u32)
                .as_bool()
        }
    }

    pub(super) fn get_feature(&self, report_id: u8, len: usize) -> Option<Vec<u8>> {
        if len < 2 || len > 600 {
            return None;
        }
        let mut buf = vec![0u8; len];
        buf[0] = report_id;
        let ok = unsafe {
            HidD_GetFeature(self.handle.0, buf.as_mut_ptr().cast::<c_void>(), len as u32).as_bool()
        };
        if ok {
            Some(buf)
        } else {
            None
        }
    }

    pub(super) fn get_input_report(&self, report_id: u8, len: usize) -> Option<Vec<u8>> {
        if len < 2 || len > 512 {
            return None;
        }
        let mut buf = vec![0u8; len];
        buf[0] = report_id;
        let ok = unsafe {
            HidD_GetInputReport(self.handle.0, buf.as_mut_ptr().cast::<c_void>(), len as u32)
                .as_bool()
        };
        if ok {
            Some(buf)
        } else {
            None
        }
    }
}

/// Queries all supported HID wireless peripherals for battery & connection state.
pub(super) fn query_hid_devices(now_ms: u64) -> Vec<DeviceInfo> {
    let _lock = acquire_hid_poll_mutex();
    let ifaces = enumerate_hid_interfaces();
    if ifaces.is_empty() {
        return Vec::new();
    }

    let lighting_groups: HashSet<String> = ifaces
        .iter()
        .filter(|i| i.usage_page == USAGE_PAGE_LAMP_ARRAY)
        .map(|i| i.group_key.clone())
        .collect();

    let mut out = Vec::new();
    let mut probed_groups: HashSet<String> = HashSet::new();

    // 1. Logitech HID++ 2.0 / 1.0
    probe_logitech_devices(&ifaces, now_ms, &mut out, &mut probed_groups);

    // 2. Mainstream gaming brands (Razer / Corsair / SteelSeries / HyperX / ASUS ROG / Rapoo)
    brands::probe_gaming_brands(&ifaces, &lighting_groups, now_ms, &mut out, &mut probed_groups);

    // 3. MCHOSE & shared OEM wireless platforms (Bytech / QHW / GLW / CompX / ATK / Sinowealth / Keychron / VIA)
    brands::probe_oem_wireless_devices(&ifaces, &lighting_groups, now_ms, &mut out, &mut probed_groups);

    // 4. Gamepads (8BitDo / GameSir / Flydigi / Sony DualSense & DS4 / Nintendo Switch Pro)
    brands::probe_gamepads(&ifaces, &lighting_groups, now_ms, &mut out, &mut probed_groups);

    // 5. Generic standard HID Battery Usage Page fallback
    probe_standard_hid_battery(&ifaces, &lighting_groups, &probed_groups, now_ms, &mut out);

    out
}

pub(super) fn infer_group_kind(group: &[&HidInterfaceMeta], name: &str) -> DeviceKind {
    let by_name = infer_device_kind_from_name(name);
    if by_name != DeviceKind::Other {
        return by_name;
    }
    let mut has_gamepad = false;
    let mut has_mouse = false;
    let mut has_kb = false;
    let mut mi0_mouse = false;
    let mut mi0_kb = false;
    for i in group {
        if i.usage_page == 0x000D {
            return DeviceKind::Stylus;
        }
        if i.usage_page == 0x0001 {
            match i.usage {
                0x0005 => has_gamepad = true,
                0x0002 => {
                    has_mouse = true;
                    if i.interface_num == Some(0) {
                        mi0_mouse = true;
                    }
                }
                0x0006 => {
                    has_kb = true;
                    if i.interface_num == Some(0) {
                        mi0_kb = true;
                    }
                }
                _ => {}
            }
        }
    }
    if has_gamepad && !has_mouse && !has_kb {
        DeviceKind::Gamepad
    } else if has_kb && !has_mouse {
        DeviceKind::Keyboard
    } else if has_mouse && !has_kb {
        DeviceKind::Mouse
    } else if has_kb && has_mouse {
        // Composite keyboard dongles often expose a macro mouse on MI_01 while MI_00 is the keyboard,
        // and vice versa for gaming mice with macro keyboard bindings on MI_01.
        if mi0_kb && !mi0_mouse {
            DeviceKind::Keyboard
        } else if mi0_mouse && !mi0_kb {
            DeviceKind::Mouse
        } else {
            DeviceKind::Keyboard
        }
    } else {
        DeviceKind::Other
    }
}

fn acquire_hid_poll_mutex() -> Option<MutexLockGuard> {
    unsafe {
        let h = CreateMutexW(None, false, w!("Local\\PrettyWindowsHidPollMutex")).ok()?;
        let wait = WaitForSingleObject(h, 400);
        if wait == WAIT_OBJECT_0 {
            Some(MutexLockGuard(h, true))
        } else {
            let _ = CloseHandle(h);
            None
        }
    }
}

fn enumerate_hid_interfaces() -> Vec<HidInterfaceMeta> {
    let mut list = Vec::new();
    let hid_guid = unsafe { HidD_GetHidGuid() };
    let Ok(hdev) = (unsafe {
        SetupDiGetClassDevsW(
            Some(&hid_guid),
            None,
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }) else {
        return list;
    };
    let _guard = DevInfoGuard(hdev);

    let mut idx = 0u32;
    loop {
        let mut if_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInterfaces(hdev, None, &hid_guid, idx, &mut if_data) }.is_err()
        {
            break;
        }
        idx += 1;

        let mut req_size = 0u32;
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &if_data,
                None,
                0,
                Some(&mut req_size),
                None,
            )
        };
        if req_size < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 || req_size > 4096 {
            continue;
        }

        let mut detail_buf = vec![0u8; req_size as usize];
        let detail_ptr = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        unsafe {
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &if_data,
                Some(detail_ptr),
                req_size,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }
        }

        let path_offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
        if detail_buf.len() <= path_offset {
            continue;
        }
        let path_bytes = &detail_buf[path_offset..];
        let mut path_wide = Vec::with_capacity(path_bytes.len() / 2);
        for chunk in path_bytes.chunks_exact(2) {
            let ch = u16::from_le_bytes([chunk[0], chunk[1]]);
            path_wide.push(ch);
            if ch == 0 {
                break;
            }
        }
        if path_wide.last() != Some(&0) {
            path_wide.push(0);
        }

        if let Some(meta) = inspect_hid_interface(path_wide) {
            list.push(meta);
        }
    }

    list
}

fn inspect_hid_interface(path_wide: Vec<u16>) -> Option<HidInterfaceMeta> {
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let _guard = HandleGuard(handle);

    let mut attrs = HIDD_ATTRIBUTES {
        Size: size_of::<HIDD_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    if unsafe { !HidD_GetAttributes(handle, &mut attrs).as_bool() } {
        return None;
    }

    let mut preparsed = PHIDP_PREPARSED_DATA::default();
    if unsafe { !HidD_GetPreparsedData(handle, &mut preparsed).as_bool() } {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    let caps_ok = unsafe { HidP_GetCaps(preparsed, &mut caps) }.0 >= 0;

    let mut std_battery_rid = None;
    if caps_ok && caps.NumberInputValueCaps > 0 {
        let mut count = caps.NumberInputValueCaps;
        let mut vcaps = vec![HIDP_VALUE_CAPS::default(); count as usize];
        if unsafe { HidP_GetValueCaps(HidP_Input, vcaps.as_mut_ptr(), &mut count, preparsed) }.0
            >= 0
        {
            for vc in &vcaps[..(count as usize).min(vcaps.len())] {
                let is_generic_battery = vc.UsagePage == 0x0006
                    && !vc.IsRange.as_bool()
                    && unsafe { vc.Anonymous.NotRange.Usage } == 0x0020;
                let is_power_battery = vc.UsagePage == 0x0085
                    && !vc.IsRange.as_bool()
                    && unsafe { vc.Anonymous.NotRange.Usage } == 0x0066;
                if is_generic_battery || is_power_battery {
                    std_battery_rid = Some(vc.ReportID);
                    break;
                }
            }
        }
    }
    unsafe {
        let _ = HidD_FreePreparsedData(preparsed);
    }
    if !caps_ok {
        return None;
    }

    let product =
        read_hid_string(handle, |h, p, l| unsafe { HidD_GetProductString(h, p, l).as_bool() });
    let manufacturer = read_hid_string(handle, |h, p, l| unsafe {
        HidD_GetManufacturerString(h, p, l).as_bool()
    });
    let path_str = String::from_utf16_lossy(&path_wide[..path_wide.len().saturating_sub(1)]);
    let lower_path = path_str.to_ascii_lowercase();
    let is_bluetooth = lower_path.contains("{00001812-") || lower_path.contains("bth");
    let interface_num = parse_mi_number(&lower_path);
    let group_key = extract_usb_group_key(&lower_path, attrs.VendorID, attrs.ProductID);

    Some(HidInterfaceMeta {
        path_wide,
        group_key,
        interface_num,
        vid: attrs.VendorID,
        pid: attrs.ProductID,
        usage_page: caps.UsagePage,
        usage: caps.Usage,
        input_len: caps.InputReportByteLength as usize,
        output_len: caps.OutputReportByteLength as usize,
        feature_len: caps.FeatureReportByteLength as usize,
        product,
        manufacturer,
        is_bluetooth,
        has_std_battery_usage: std_battery_rid,
    })
}

fn read_hid_string<F>(handle: HANDLE, f: F) -> String
where
    F: FnOnce(HANDLE, *mut c_void, u32) -> bool,
{
    let mut buf = [0u16; 128];
    if f(handle, buf.as_mut_ptr().cast::<c_void>(), (buf.len() * 2) as u32) {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_string()
    } else {
        String::new()
    }
}

fn parse_mi_number(lower_path: &str) -> Option<u32> {
    let idx = lower_path.find("&mi_")?;
    let digits: String = lower_path[idx + 4..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        u32::from_str_radix(&digits, 16).ok()
    }
}

fn extract_usb_group_key(lower_path: &str, vid: u16, pid: u16) -> String {
    if let Some(hash1) = lower_path.find('#') {
        if let Some(rest) = lower_path.get(hash1 + 1..) {
            if let Some(hash2) = rest.find('#') {
                let instance = rest[hash2 + 1..].split('#').next().unwrap_or("");
                if !instance.is_empty() && !rest[..hash2].contains("&mi_") {
                    return format!("{vid:04x}:{pid:04x}:{instance}");
                }
            }
        }
    }
    format!("{vid:04x}:{pid:04x}")
}

// ---------------------------------------------------------------------------
// 1. Logitech HID++ 2.0 / 1.0
// ---------------------------------------------------------------------------

fn probe_logitech_devices(
    ifaces: &[HidInterfaceMeta],
    now_ms: u64,
    out: &mut Vec<DeviceInfo>,
    probed_groups: &mut HashSet<String>,
) {
    let mut by_group: HashMap<&str, Vec<&HidInterfaceMeta>> = HashMap::new();
    for iface in ifaces {
        if iface.vid == VID_LOGITECH
            && (iface.usage_page == 0xFF00 || iface.usage_page == 0xFF43)
            && iface.output_len >= 7
            && iface.input_len >= 7
        {
            by_group.entry(&iface.group_key).or_default().push(iface);
        }
    }

    for (group_key, group_ifaces) in by_group {
        let long_iface = group_ifaces
            .iter()
            .copied()
            .find(|i| i.output_len >= 20 && i.input_len >= 20);
        let short_iface = group_ifaces
            .iter()
            .copied()
            .find(|i| i.output_len >= 7 && i.input_len >= 7);
        let Some(primary) = long_iface.or(short_iface) else {
            continue;
        };
        let Some(chan) = HidChannel::open(&primary.path_wide, true) else {
            continue;
        };
        chan.flush();

        let is_long = primary.output_len >= 20 && primary.input_len >= 20;
        let is_bt = primary.is_bluetooth;

        let mut found_any = false;
        if is_long {
            if let Some(dev) = query_hidpp20_slot(&chan, primary, 0xFF, is_bt, now_ms) {
                out.push(dev);
                found_any = true;
            }
        }

        if !found_any && !is_bt {
            for slot in 1u8..=6 {
                if is_long {
                    if let Some(dev) = query_hidpp20_slot(&chan, primary, slot, false, now_ms) {
                        out.push(dev);
                        found_any = true;
                        continue;
                    }
                }
                if let Some(dev) = query_hidpp10_slot(&chan, primary, slot, now_ms) {
                    out.push(dev);
                    found_any = true;
                }
            }
        }

        if found_any {
            probed_groups.insert(group_key.to_string());
        }
    }
}

fn hidpp_exchange(
    chan: &HidChannel,
    req: &[u8],
    expect_slot: u8,
    expect_feat: u8,
    input_len: usize,
) -> Option<Vec<u8>> {
    if !chan.write_report(req, 80) {
        return None;
    }
    let mut buf = vec![0u8; input_len.max(20)];
    for _ in 0..6 {
        let n = chan.read_report(&mut buf, 90)?;
        if n < 7 {
            continue;
        }
        let frame = &buf[..n];
        if frame[0] != HIDPP_LONG_REPORT_ID && frame[0] != HIDPP_SHORT_REPORT_ID {
            continue;
        }
        if frame[1] != expect_slot {
            continue;
        }
        if parse_hidpp_error(frame).is_some() {
            return Some(frame.to_vec());
        }
        if frame[2] == expect_feat && (frame[3] & 0x0F) == HIDPP_SW_ID {
            return Some(frame.to_vec());
        }
    }
    None
}

fn hidpp20_get_feature_index(
    chan: &HidChannel,
    slot: u8,
    feature_id: u16,
    input_len: usize,
) -> Option<u8> {
    let hi = (feature_id >> 8) as u8;
    let lo = (feature_id & 0xFF) as u8;
    let req = build_hidpp_long(slot, 0x00, 0x00, &[hi, lo]);
    let reply = hidpp_exchange(chan, &req, slot, 0x00, input_len)?;
    if parse_hidpp_error(&reply).is_some() || reply.len() < 5 {
        return None;
    }
    let idx = reply[4];
    if idx == 0 {
        None
    } else {
        Some(idx)
    }
}

fn query_hidpp20_slot(
    chan: &HidChannel,
    meta: &HidInterfaceMeta,
    slot: u8,
    is_bt: bool,
    now_ms: u64,
) -> Option<DeviceInfo> {
    let ping_req = build_hidpp_long(slot, 0x00, 0x01, &[0x00, 0x00, 0xA5]);
    let ping_reply = hidpp_exchange(chan, &ping_req, slot, 0x00, meta.input_len)?;
    if parse_hidpp_error(&ping_reply).is_some() {
        return None;
    }
    let _ = HIDPP_FEAT_ROOT;

    let reading: Option<BatteryReading> = if let Some(fidx) =
        hidpp20_get_feature_index(chan, slot, HIDPP_FEAT_UNIFIED_BATTERY, meta.input_len)
    {
        let req = build_hidpp_long(slot, fidx, 0x01, &[]);
        hidpp_exchange(chan, &req, slot, fidx, meta.input_len)
            .filter(|r| parse_hidpp_error(r).is_none() && r.len() >= 7)
            .and_then(|r| parse_hidpp_unified_battery(&r[4..]))
    } else if let Some(fidx) =
        hidpp20_get_feature_index(chan, slot, HIDPP_FEAT_BATTERY_STATUS, meta.input_len)
    {
        let req = build_hidpp_long(slot, fidx, 0x00, &[]);
        hidpp_exchange(chan, &req, slot, fidx, meta.input_len)
            .filter(|r| parse_hidpp_error(r).is_none() && r.len() >= 7)
            .and_then(|r| parse_hidpp_battery_status(&r[4..]))
    } else if let Some(fidx) =
        hidpp20_get_feature_index(chan, slot, HIDPP_FEAT_BATTERY_VOLTAGE, meta.input_len)
    {
        let req = build_hidpp_long(slot, fidx, 0x00, &[]);
        hidpp_exchange(chan, &req, slot, fidx, meta.input_len)
            .filter(|r| parse_hidpp_error(r).is_none() && r.len() >= 7)
            .and_then(|r| parse_hidpp_battery_voltage(&r[4..]))
    } else {
        None
    };

    let reading = reading?;

    let (mut name, mut kind) = (String::new(), DeviceKind::Other);
    if let Some(nidx) =
        hidpp20_get_feature_index(chan, slot, HIDPP_FEAT_DEVICE_NAME, meta.input_len)
    {
        let count_req = build_hidpp_long(slot, nidx, 0x00, &[]);
        if let Some(reply) = hidpp_exchange(chan, &count_req, slot, nidx, meta.input_len) {
            if parse_hidpp_error(&reply).is_none() && reply.len() >= 5 {
                let total_len = (reply[4] as usize).min(48);
                let mut bytes = Vec::with_capacity(total_len);
                let mut offset = 0usize;
                while offset < total_len {
                    let chunk_req = build_hidpp_long(slot, nidx, 0x01, &[offset as u8]);
                    let Some(cr) = hidpp_exchange(chan, &chunk_req, slot, nidx, meta.input_len)
                    else {
                        break;
                    };
                    if parse_hidpp_error(&cr).is_some() || cr.len() < 5 {
                        break;
                    }
                    let take = (total_len - offset).min(cr.len() - 4).min(16);
                    bytes.extend_from_slice(&cr[4..4 + take]);
                    offset += take;
                    if take == 0 {
                        break;
                    }
                }
                name = String::from_utf8_lossy(&bytes)
                    .trim_matches('\0')
                    .trim()
                    .to_string();
            }
        }
        let type_req = build_hidpp_long(slot, nidx, 0x02, &[]);
        if let Some(tr) = hidpp_exchange(chan, &type_req, slot, nidx, meta.input_len) {
            if parse_hidpp_error(&tr).is_none() && tr.len() >= 5 {
                kind = map_hidpp_device_type(tr[4]);
            }
        }
    }

    if name.is_empty() {
        name = meta.product.clone();
    }
    if kind == DeviceKind::Other {
        kind = infer_device_kind_from_name(&name);
        if kind == DeviceKind::Other {
            kind = DeviceKind::Mouse;
        }
    }
    let clean_name = clean_device_name(&name, kind);
    let transport = if is_bt {
        TransportKind::Bluetooth
    } else {
        TransportKind::Dongle24G
    };

    Some(DeviceInfo {
        id: format!("logi:{}:{slot}", meta.group_key),
        name: clean_name,
        kind,
        transport,
        power_state: reading.power_state,
        battery_percent: reading.percent,
        vid: meta.vid,
        pid: meta.pid,
        updated_ms: now_ms,
    })
}

fn query_hidpp10_slot(
    chan: &HidChannel,
    meta: &HidInterfaceMeta,
    slot: u8,
    now_ms: u64,
) -> Option<DeviceInfo> {
    let reading = query_hidpp10_reg(chan, slot, 0x0D, meta.input_len)
        .and_then(|r| parse_hidpp10_reg0d(&r[4..]))
        .or_else(|| {
            query_hidpp10_reg(chan, slot, 0x07, meta.input_len)
                .and_then(|r| parse_hidpp10_reg07(&r[4..]))
        })?;

    let name = clean_device_name(&meta.product, DeviceKind::Mouse);
    let kind = match infer_device_kind_from_name(&name) {
        DeviceKind::Other => DeviceKind::Mouse,
        k => k,
    };
    Some(DeviceInfo {
        id: format!("logi10:{}:{slot}", meta.group_key),
        name,
        kind,
        transport: TransportKind::Dongle24G,
        power_state: reading.power_state,
        battery_percent: reading.percent,
        vid: meta.vid,
        pid: meta.pid,
        updated_ms: now_ms,
    })
}

fn query_hidpp10_reg(
    chan: &HidChannel,
    slot: u8,
    reg: u8,
    input_len: usize,
) -> Option<Vec<u8>> {
    let req = build_hidpp_short(slot, 0x81, reg);
    if !chan.write_report(&req, 70) {
        return None;
    }
    let mut buf = vec![0u8; input_len.max(7)];
    for _ in 0..4 {
        let n = chan.read_report(&mut buf, 80)?;
        if n >= 7 && buf[0] == HIDPP_SHORT_REPORT_ID && buf[1] == slot {
            if parse_hidpp_error(&buf[..n]).is_some() {
                return None;
            }
            if buf[2] == 0x81 && buf[3] == reg {
                return Some(buf[..n].to_vec());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 5. Generic Standard HID Battery Usage Page Fallback
// ---------------------------------------------------------------------------

fn probe_standard_hid_battery(
    ifaces: &[HidInterfaceMeta],
    lighting_groups: &HashSet<String>,
    probed_groups: &HashSet<String>,
    now_ms: u64,
    out: &mut Vec<DeviceInfo>,
) {
    let mut seen = HashSet::new();
    for iface in ifaces {
        let Some(rid) = iface.has_std_battery_usage else {
            continue;
        };
        if lighting_groups.contains(&iface.group_key)
            || probed_groups.contains(&iface.group_key)
            || !seen.insert(iface.group_key.clone())
        {
            continue;
        }
        let Some(chan) = HidChannel::open(&iface.path_wide, false) else {
            continue;
        };
        let report = chan
            .get_feature(rid, iface.feature_len)
            .or_else(|| chan.get_input_report(rid, iface.input_len));
        let Some(buf) = report else {
            continue;
        };
        if let Some(&pct) = buf.get(1) {
            if (1..=100).contains(&pct) {
                let kind = infer_device_kind_from_name(&iface.product);
                let name = clean_device_name(&iface.product, kind);
                out.push(DeviceInfo {
                    id: format!("hidbat:{}", iface.group_key),
                    name,
                    kind,
                    transport: TransportKind::Dongle24G,
                    power_state: PowerState::Discharging,
                    battery_percent: Some(pct),
                    vid: iface.vid,
                    pid: iface.pid,
                    updated_ms: now_ms,
                });
            }
        }
    }
}
