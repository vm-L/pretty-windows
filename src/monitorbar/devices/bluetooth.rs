//! Connected Bluetooth Classic & BLE device discovery with read-only PnP battery lookup.
//!
//! Cross-checks SetupDi `DEVPKEY_Bluetooth_Battery` against live Win32 Classic Bluetooth and
//! WinRT `BluetoothConnectionStatus::Connected` queries so disconnected devices never show
//! stale cached Windows battery percentages, while connected devices without battery telemetry
//! still display cleanly as connected.

use super::{
    clean_device_name, infer_device_kind_from_bt_cod, normalize_device_name_key, DeviceInfo,
    PowerState, TransportKind,
};
use std::collections::HashMap;
use std::mem::size_of;
use windows::core::GUID;
use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT,
    HDEVINFO, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Properties::{
    DEVPROPKEY, DEVPROPTYPE, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID,
    DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32,
};
use windows::Win32::Foundation::{BOOL, HANDLE};

// DEVPKEY_Bluetooth_Battery = {104EA319-6EE2-4701-BD47-8DDBF425BBE5}, 2
const DEVPKEY_BT_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};

// DEVPKEY_Bluetooth_DeviceAddress = {2BD67D8B-8BEB-48D5-87E0-6CDA3428040A}, 1
const DEVPKEY_BT_ADDRESS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
    pid: 1,
};

// DEVPKEY_Bluetooth_ClassOfDevice = {2BD67D8B-8BEB-48D5-87E0-6CDA3428040A}, 10
const DEVPKEY_BT_COD: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a),
    pid: 10,
};

// DEVPKEY_Device_FriendlyName = {A45C254E-DF1C-4EFD-8020-67D146A850E0}, 14
const DEVPKEY_DEV_FRIENDLY_NAME: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

// DEVPKEY_Device_ContainerId = {8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}, 2
const DEVPKEY_DEV_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
    pid: 2,
};

// DEVPKEY_Aep_IsConnected = {83DA6326-97A6-4088-9453-A1923F573B29}, 15
const DEVPKEY_AEP_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29),
    pid: 15,
};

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

#[derive(Default)]
struct ConnectedBtEntry {
    name: String,
    address: u64,
    cod: u32,
}

#[derive(Default)]
struct PnpBtTelemetry {
    by_address: HashMap<u64, (Option<u8>, u32, Option<GUID>)>,
    by_container: HashMap<u128, u8>,
    by_name_key: HashMap<String, (Option<u8>, u32)>,
}

/// Queries all currently connected Bluetooth Classic & BLE devices and enriches them with
/// read-only SetupDi battery levels and Class of Device classifications.
pub(super) fn query_bluetooth_devices(now_ms: u64) -> Vec<DeviceInfo> {
    let connected = enumerate_live_connected_bt();
    if connected.is_empty() {
        return Vec::new();
    }

    let pnp = collect_pnp_bt_telemetry();
    let mut out = Vec::with_capacity(connected.len());

    for entry in connected {
        let name_key = normalize_device_name_key(&entry.name);
        let mut battery = None;
        let mut cod = entry.cod;

        if entry.address != 0 {
            if let Some(&(bat, pnp_cod, container_opt)) = pnp.by_address.get(&entry.address) {
                if bat.is_some() {
                    battery = bat;
                }
                if cod == 0 && pnp_cod != 0 {
                    cod = pnp_cod;
                }
                if battery.is_none() {
                    if let Some(cid) = container_opt {
                        if let Some(&cbat) = pnp.by_container.get(&cid.to_u128()) {
                            battery = Some(cbat);
                        }
                    }
                }
            }
        }

        if (battery.is_none() || cod == 0) && !name_key.is_empty() {
            if let Some(&(bat, pnp_cod)) = pnp.by_name_key.get(&name_key) {
                if battery.is_none() {
                    battery = bat;
                }
                if cod == 0 && pnp_cod != 0 {
                    cod = pnp_cod;
                }
            }
        }

        let kind = infer_device_kind_from_bt_cod(cod, &entry.name);
        let display_name = clean_device_name(&entry.name, kind);
        let id = if entry.address != 0 {
            format!("bt:{:012x}", entry.address)
        } else {
            format!("bt:name:{name_key}")
        };
        let power_state = if battery.is_some() {
            PowerState::Discharging
        } else {
            PowerState::Unknown
        };

        out.push(DeviceInfo {
            id,
            name: display_name,
            kind,
            transport: TransportKind::Bluetooth,
            power_state,
            battery_percent: battery,
            vid: 0,
            pid: 0,
            updated_ms: now_ms,
        });
    }

    out
}

fn enumerate_live_connected_bt() -> Vec<ConnectedBtEntry> {
    let mut by_addr: HashMap<u64, ConnectedBtEntry> = HashMap::new();
    let mut no_addr: HashMap<String, ConnectedBtEntry> = HashMap::new();

    // 1. Classic Bluetooth connected devices via Win32 Bluetooth API.
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: BOOL(0),
            fReturnRemembered: BOOL(0),
            fReturnUnknown: BOOL(0),
            fReturnConnected: BOOL(1),
            fIssueInquiry: BOOL(0),
            cTimeoutMultiplier: 0,
            hRadio: HANDLE::default(),
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..Default::default()
        };
        if let Ok(hfind) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                if info.fConnected.as_bool() {
                    let name = utf16_z_to_string(&info.szName);
                    let addr = info.Address.Anonymous.ullLong;
                    if !name.trim().is_empty() {
                        insert_connected_entry(
                            &mut by_addr,
                            &mut no_addr,
                            ConnectedBtEntry {
                                name,
                                address: addr,
                                cod: info.ulClassofDevice,
                            },
                        );
                    }
                }
                info = BLUETOOTH_DEVICE_INFO {
                    dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
                    ..Default::default()
                };
                if BluetoothFindNextDevice(hfind, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(hfind);
        }
    }

    // 2. BLE connected devices via WinRT DeviceInformation.
    if let Ok(sel) =
        BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)
    {
        collect_winrt_connected_aqs(&sel, &mut by_addr, &mut no_addr);
    }

    // 3. Classic WinRT cross-check (catches Dual-Mode / Classic profiles missed by Win32 radio query).
    if let Ok(sel) =
        BluetoothDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)
    {
        collect_winrt_connected_aqs(&sel, &mut by_addr, &mut no_addr);
    }

    let mut result: Vec<ConnectedBtEntry> = by_addr.into_values().collect();
    for (k, entry) in no_addr {
        let already = result
            .iter()
            .any(|e| normalize_device_name_key(&e.name) == k);
        if !already {
            result.push(entry);
        }
    }
    result
}

fn collect_winrt_connected_aqs(
    aqs: &windows::core::HSTRING,
    by_addr: &mut HashMap<u64, ConnectedBtEntry>,
    no_addr: &mut HashMap<String, ConnectedBtEntry>,
) {
    let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(aqs) else {
        return;
    };
    let Ok(col) = op.get() else {
        return;
    };
    let count = col.Size().unwrap_or(0);
    for i in 0..count {
        let Ok(dev) = col.GetAt(i) else {
            continue;
        };
        let name = dev.Name().map(|s| s.to_string_lossy()).unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let id = dev.Id().map(|s| s.to_string_lossy()).unwrap_or_default();
        let addr = parse_bt_addr_from_id(&id);
        insert_connected_entry(
            by_addr,
            no_addr,
            ConnectedBtEntry {
                name,
                address: addr,
                cod: 0,
            },
        );
    }
}

fn insert_connected_entry(
    by_addr: &mut HashMap<u64, ConnectedBtEntry>,
    no_addr: &mut HashMap<String, ConnectedBtEntry>,
    entry: ConnectedBtEntry,
) {
    if entry.address != 0 {
        match by_addr.get_mut(&entry.address) {
            Some(existing) => {
                if existing.cod == 0 && entry.cod != 0 {
                    existing.cod = entry.cod;
                }
                if existing.name.trim().is_empty() && !entry.name.trim().is_empty() {
                    existing.name = entry.name;
                }
            }
            None => {
                by_addr.insert(entry.address, entry);
            }
        }
    } else {
        let key = normalize_device_name_key(&entry.name);
        if !key.is_empty() {
            no_addr.entry(key).or_insert(entry);
        }
    }
}

fn collect_pnp_bt_telemetry() -> PnpBtTelemetry {
    let mut out = PnpBtTelemetry::default();
    let Ok(hdev) = (unsafe { SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) }) else {
        return out;
    };
    let _guard = DevInfoGuard(hdev);

    let mut idx = 0u32;
    let mut inst_buf = [0u16; 512];
    loop {
        let mut dev_info = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(hdev, idx, &mut dev_info) }.is_err() {
            break;
        }
        idx += 1;

        let instance_id = unsafe {
            let mut req = 0u32;
            if SetupDiGetDeviceInstanceIdW(hdev, &dev_info, Some(&mut inst_buf), Some(&mut req))
                .is_ok()
            {
                utf16_z_to_string(&inst_buf)
            } else {
                String::new()
            }
        };

        let upper_inst = instance_id.to_ascii_uppercase();
        if !upper_inst.starts_with("BTH") && !upper_inst.contains("BTHENUM") {
            continue;
        }

        // If Windows explicitly marks this AEP devnode as disconnected, skip its cached battery.
        if let Some(false) = read_prop_bool(hdev, &dev_info, &DEVPKEY_AEP_IS_CONNECTED) {
            continue;
        }

        let bat = read_prop_u8(hdev, &dev_info, &DEVPKEY_BT_BATTERY).filter(|&v| v <= 100);
        let cod = read_prop_u32(hdev, &dev_info, &DEVPKEY_BT_COD).unwrap_or(0);
        let container = read_prop_guid(hdev, &dev_info, &DEVPKEY_DEV_CONTAINER_ID);
        let addr = read_prop_string(hdev, &dev_info, &DEVPKEY_BT_ADDRESS)
            .and_then(|s| parse_hex_bt_addr(&s))
            .unwrap_or_else(|| parse_bt_addr_from_id(&instance_id));
        let friendly = read_prop_string(hdev, &dev_info, &DEVPKEY_DEV_FRIENDLY_NAME);

        if let (Some(cid), Some(b)) = (container, bat) {
            out.by_container.entry(cid.to_u128()).or_insert(b);
        }

        if addr != 0 && (bat.is_some() || cod != 0 || container.is_some()) {
            let entry = out.by_address.entry(addr).or_insert((None, 0, None));
            if entry.0.is_none() && bat.is_some() {
                entry.0 = bat;
            }
            if entry.1 == 0 && cod != 0 {
                entry.1 = cod;
            }
            if entry.2.is_none() && container.is_some() {
                entry.2 = container;
            }
        }

        if let Some(name) = friendly {
            let key = normalize_device_name_key(&name);
            if !key.is_empty() && (bat.is_some() || cod != 0) {
                let entry = out.by_name_key.entry(key).or_insert((None, 0));
                if entry.0.is_none() && bat.is_some() {
                    entry.0 = bat;
                }
                if entry.1 == 0 && cod != 0 {
                    entry.1 = cod;
                }
            }
        }
    }

    out
}

fn read_prop_u8(hdev: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 8];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut req),
            0,
        )
        .is_ok()
    };
    if !ok || req == 0 {
        return None;
    }
    if prop_type == DEVPROP_TYPE_BYTE {
        Some(buf[0])
    } else if prop_type == DEVPROP_TYPE_UINT32 && req >= 4 {
        let v = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        u8::try_from(v).ok()
    } else {
        None
    }
}

fn read_prop_u32(hdev: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u32> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 4];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut req),
            0,
        )
        .is_ok()
    };
    if ok && prop_type == DEVPROP_TYPE_UINT32 && req >= 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

fn read_prop_bool(hdev: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<bool> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 4];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut req),
            0,
        )
        .is_ok()
    };
    if ok && prop_type == DEVPROP_TYPE_BOOLEAN && req >= 1 {
        Some(buf[0] != 0)
    } else {
        None
    }
}

fn read_prop_guid(hdev: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<GUID> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 16];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut req),
            0,
        )
        .is_ok()
    };
    if ok && prop_type == DEVPROP_TYPE_GUID && req == 16 {
        let d1 = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let d2 = u16::from_le_bytes([buf[4], buf[5]]);
        let d3 = u16::from_le_bytes([buf[6], buf[7]]);
        let mut d4 = [0u8; 8];
        d4.copy_from_slice(&buf[8..16]);
        Some(GUID::from_values(d1, d2, d3, d4))
    } else {
        None
    }
}

fn read_prop_string(hdev: HDEVINFO, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut buf = [0u8; 512];
    let mut req = 0u32;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            hdev,
            dev,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut req),
            0,
        )
        .is_ok()
    };
    if !ok || prop_type != DEVPROP_TYPE_STRING || req < 2 {
        return None;
    }
    let byte_len = (req as usize).min(buf.len());
    let u16_count = byte_len / 2;
    let mut wide = Vec::with_capacity(u16_count);
    for i in 0..u16_count {
        let w = u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]);
        if w == 0 {
            break;
        }
        wide.push(w);
    }
    let s = String::from_utf16_lossy(&wide).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn parse_hex_bt_addr(raw: &str) -> Option<u64> {
    let hex: String = raw
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    if hex.len() == 12 {
        u64::from_str_radix(&hex, 16).ok()
    } else {
        None
    }
}

fn parse_bt_addr_from_id(id: &str) -> u64 {
    // WinRT BLE IDs: "BluetoothLE#BluetoothLE<host>-<dev_mac>"
    if let Some((_, right)) = id.rsplit_once('-') {
        if let Some(addr) = parse_hex_bt_addr(right) {
            return addr;
        }
    }
    // SetupDi BTHENUM / BTHLE instance IDs contain "_<12hex>" or "&<12hex>"
    for token in id.split(|c| c == '_' || c == '&' || c == '\\' || c == '#') {
        if token.len() == 12 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(v) = u64::from_str_radix(token, 16) {
                if v != 0 {
                    return v;
                }
            }
        }
    }
    0
}

fn utf16_z_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}
