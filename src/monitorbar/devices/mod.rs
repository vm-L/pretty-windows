//! Connected peripheral & system battery data model, deduplication, and aggregation engine.

pub mod protocols;

#[cfg(windows)]
mod bluetooth;
#[cfg(windows)]
mod hid;
#[cfg(windows)]
mod system_battery;
#[cfg(windows)]
mod worker;
#[cfg(windows)]
mod xinput;

#[cfg(windows)]
pub use worker::DeviceMonitorHandle;

use std::collections::HashMap;

/// Duration (5 minutes) to retain a wireless device's last valid reading while sleeping.
pub const SLEEP_RETENTION_MS: u64 = 300_000;

/// Brief silence window (15 seconds) before a cached 2.4G wireless device switches to `Sleeping`,
/// preventing status flicker if a single 1-second HID poll times out.
pub const TRANSIENT_SILENCE_MS: u64 = 15_000;

/// Low-battery warning threshold (inclusive).
pub const LOW_BATTERY_THRESHOLD: u8 = 20;

/// Peripheral form factor used to select pure Direct2D vector glyphs and sort order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceKind {
    SystemBattery,
    Mouse,
    Trackpad,
    Keyboard,
    Gamepad,
    Headset,
    Earbuds,
    Speaker,
    Microphone,
    Phone,
    Tablet,
    Watch,
    Stylus,
    Camera,
    Other,
}

impl DeviceKind {
    /// Human-friendly default display name when a device reports an empty product string.
    pub fn fallback_name(self) -> &'static str {
        match self {
            DeviceKind::SystemBattery => "本机电池",
            DeviceKind::Mouse => "无线鼠标",
            DeviceKind::Trackpad => "无线触控板",
            DeviceKind::Keyboard => "无线键盘",
            DeviceKind::Gamepad => "游戏手柄",
            DeviceKind::Headset => "无线耳机",
            DeviceKind::Earbuds => "真无线耳机",
            DeviceKind::Speaker => "无线音箱",
            DeviceKind::Microphone => "无线麦克风",
            DeviceKind::Phone => "手机",
            DeviceKind::Tablet => "平板电脑",
            DeviceKind::Watch => "智能手表",
            DeviceKind::Stylus => "触控笔",
            DeviceKind::Camera => "无线相机",
            DeviceKind::Other => "已连接设备",
        }
    }
}

/// Active transport link for a connected device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransportKind {
    System,
    Dongle24G,
    Bluetooth,
    Wired,
}

impl TransportKind {
    pub fn label(self) -> &'static str {
        match self {
            TransportKind::System => "本机",
            TransportKind::Dongle24G => "2.4G",
            TransportKind::Bluetooth => "蓝牙",
            TransportKind::Wired => "有线",
        }
    }

    /// Higher priority wins when merging the same physical device seen across multiple transports.
    fn merge_priority(self) -> u8 {
        match self {
            TransportKind::System => 4,
            TransportKind::Dongle24G => 3,
            TransportKind::Wired => 2,
            TransportKind::Bluetooth => 1,
        }
    }
}

/// Power and charging state of a connected device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerState {
    Unknown,
    Discharging,
    Charging,
    Full,
    Sleeping,
}

/// Immutable display entry for one connected device in the MonitorBar device panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable deduplication key across refreshes.
    pub id: String,
    /// Clean user-facing device name.
    pub name: String,
    pub kind: DeviceKind,
    pub transport: TransportKind,
    pub power_state: PowerState,
    /// Battery percentage `0..=100`, or `None` when connected without battery telemetry.
    pub battery_percent: Option<u8>,
    pub vid: u16,
    pub pid: u16,
    /// Monotonic millisecond timestamp of the last valid observation.
    pub updated_ms: u64,
}

impl DeviceInfo {
    /// Returns whether this device should render in semantic low-battery warning color.
    pub fn is_low_battery(&self) -> bool {
        match (self.battery_percent, self.power_state) {
            (Some(pct), PowerState::Charging | PowerState::Full) => pct <= 5,
            (Some(pct), _) => pct <= LOW_BATTERY_THRESHOLD,
            (None, _) => false,
        }
    }

    /// Concise user-facing subtitle line combining transport and power/connection status.
    pub fn subtitle(&self) -> String {
        let link = self.transport.label();
        let status = match self.power_state {
            PowerState::Charging => "充电中",
            PowerState::Full => "已充满",
            PowerState::Sleeping => "休眠中",
            PowerState::Discharging => {
                if self.transport == TransportKind::System {
                    "使用电池"
                } else {
                    "使用中"
                }
            }
            PowerState::Unknown => {
                if self.transport == TransportKind::System {
                    "已接通电源"
                } else {
                    "已连接"
                }
            }
        };
        if self.transport == TransportKind::System {
            status.to_string()
        } else {
            format!("{link} · {status}")
        }
    }

    /// Normalized alphanumeric key used to merge the same dual-mode peripheral seen over two links.
    pub fn normalized_name_key(&self) -> String {
        normalize_device_name_key(&self.name)
    }
}

/// Thread-safe snapshot pushed from the background device worker to the UI panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceSnapshot {
    pub devices: Vec<DeviceInfo>,
    pub scanning: bool,
    pub initialized: bool,
}

/// Infers a peripheral category from a Bluetooth Class of Device (CoD) bitfield and name.
pub fn infer_device_kind_from_bt_cod(cod: u32, name: &str) -> DeviceKind {
    let major = (cod >> 8) & 0x1F;
    let minor = (cod >> 2) & 0x3F;
    let by_name = infer_device_kind_from_name(name);

    // Prefer explicit name hints for earbuds/gamepads/keyboards/mice when CoD is ambiguous.
    if by_name != DeviceKind::Other {
        return by_name;
    }

    match major {
        // Major 0x01: Computer (Laptop / Tablet)
        0x01 => match minor {
            0x04 | 0x05 | 0x07 => DeviceKind::Tablet,
            _ => DeviceKind::Other,
        },
        // Major 0x02: Phone
        0x02 => DeviceKind::Phone,
        // Major 0x05: Peripheral
        0x05 => {
            let sub = minor & 0x30;
            let detail = minor & 0x0F;
            if detail == 0x01 || detail == 0x02 {
                DeviceKind::Gamepad
            } else if detail == 0x05 {
                DeviceKind::Stylus
            } else if detail == 0x08 || detail == 0x09 {
                DeviceKind::Trackpad
            } else if sub == 0x20 {
                DeviceKind::Mouse
            } else if sub == 0x10 || sub == 0x30 {
                DeviceKind::Keyboard
            } else {
                DeviceKind::Other
            }
        }
        // Major 0x04: Audio / Video
        0x04 => match minor {
            0x01 | 0x02 | 0x06 => DeviceKind::Headset,
            0x04 => DeviceKind::Microphone,
            0x05 | 0x08 | 0x09 | 0x0A => DeviceKind::Speaker,
            0x0C | 0x0D => DeviceKind::Camera,
            _ => DeviceKind::Headset,
        },
        // Major 0x06: Imaging (Camera)
        0x06 => {
            if (minor & 0x08) != 0 {
                DeviceKind::Camera
            } else {
                DeviceKind::Other
            }
        }
        // Major 0x07: Wearable (Watch / Band)
        0x07 => DeviceKind::Watch,
        _ => DeviceKind::Other,
    }
}

/// Infers peripheral category from product/friendly name keywords.
pub fn infer_device_kind_from_name(name: &str) -> DeviceKind {
    let lower = name.to_ascii_lowercase();

    // Smartwatches & fitness bands
    if contains_any(
        &lower,
        &[
            "watch",
            "mi band",
            "smart band",
            "garmin",
            "fitbit",
            "amazfit",
            "whoop",
            "手表",
            "手环",
        ],
    ) {
        return DeviceKind::Watch;
    }

    // Phones & Tablets
    if contains_any(
        &lower,
        &[
            "iphone",
            "pixel ",
            "galaxy s",
            "galaxy z",
            "oneplus",
            "redmi",
            "xiaomi ",
            "huawei mate ",
            "huawei p",
            "oppo find",
            "vivo x",
            "honor magic",
            "手机",
        ],
    ) {
        return DeviceKind::Phone;
    }

    if contains_any(
        &lower,
        &[
            "ipad",
            "tablet",
            "matepad",
            "galaxy tab",
            "surface pro",
            "surface go",
            "xiaomi pad",
            "平板",
        ],
    ) {
        return DeviceKind::Tablet;
    }

    // Microphones (before generic headset/audio keywords)
    if contains_any(
        &lower,
        &[
            "microphone",
            "quadcast",
            "solocast",
            "blue yeti",
            "seiren",
            "wave:3",
            "wave:1",
            "shure mv",
            "rode ",
            "dji mic",
            "麦克风",
            "话筒",
        ],
    ) {
        return DeviceKind::Microphone;
    }

    // Cameras
    if contains_any(
        &lower,
        &[
            "camera",
            "gopro",
            "insta360",
            "osmo ",
            "fujifilm",
            "canon eos",
            "nikon z",
            "alpha ",
            "zv-e",
            "相机",
            "摄像头",
        ],
    ) {
        return DeviceKind::Camera;
    }

    // Trackpads (before mouse)
    if contains_any(&lower, &["trackpad", "touchpad", "magic trackpad", "触控板"]) {
        return DeviceKind::Trackpad;
    }

    // Earbuds / TWS before generic headset/audio keywords
    if contains_any(
        &lower,
        &[
            "airpods",
            "earbud",
            "earphone",
            "buds",
            "freebuds",
            "encobuds",
            "tws",
            "pods",
            "wf-1000",
            "in-ear",
            "入耳",
            "豆",
        ],
    ) {
        return DeviceKind::Earbuds;
    }

    if contains_any(
        &lower,
        &[
            "headset",
            "headphone",
            "wh-1000",
            "qc35",
            "qc45",
            "quietcomfort",
            "arctis",
            "barracuda",
            "blackshark",
            "cloud ",
            "virtuoso",
            "hs80",
            "void ",
            "g pro x",
            "g733",
            "g435",
            "inzone",
            "耳机",
            "耳麦",
        ],
    ) {
        return DeviceKind::Headset;
    }

    if contains_any(
        &lower,
        &[
            "speaker",
            "soundbar",
            "homepod",
            "marshall",
            "jbl ",
            "bose sound",
            "音箱",
            "音响",
        ],
    ) {
        return DeviceKind::Speaker;
    }

    if contains_any(
        &lower,
        &[
            "gamepad",
            "controller",
            "xbox",
            "8bitdo",
            "gamesir",
            "dualsense",
            "dualshock",
            "joy-con",
            "flydigi",
            "apex 4",
            "apex 5",
            "apex 6",
            "vader ",
            "direwolf",
            "gulikit",
            "beitong",
            "手柄",
            "八位堂",
            "小鸡",
            "飞智",
            "北通",
        ],
    ) {
        return DeviceKind::Gamepad;
    }

    if contains_any(
        &lower,
        &[
            "stylus",
            "pencil",
            "surface pen",
            "surface slim pen",
            "wacom",
            "触控笔",
            "手写笔",
        ],
    ) {
        return DeviceKind::Stylus;
    }

    // Mice (Logitech / Razer / Corsair / SteelSeries / HyperX / ROG / Rapoo / MCHOSE / ATK / OEM)
    if contains_any(
        &lower,
        &[
            "mouse",
            "superlight",
            "mx master",
            "mx anywhere",
            "mx vertical",
            "mx ergo",
            "g304",
            "g305",
            "g502",
            "g603",
            "g604",
            "g703",
            "g903",
            "g pro wireless",
            "pro x superlight",
            "mchose a5",
            "mchose a7",
            "mchose l7",
            "mchose g3",
            "mchose ax5",
            "mchose m7",
            "viper",
            "deathadder",
            "basilisk",
            "cobra",
            "naga",
            "dark core",
            "sabre",
            "katar",
            "harpoon",
            "aerox",
            "rival ",
            "pulsefire",
            "gladius",
            "keris",
            "harpe",
            "chakram",
            "rapoo vt",
            "mt760",
            "lamzu",
            "pulsar",
            "wlmouse",
            "darmoshark",
            "zaopin",
            "kysona",
            "scyrox",
            "vxe r1",
            "vgn dragonfly",
            "trackball",
            "鼠标",
        ],
    ) {
        return DeviceKind::Mouse;
    }

    if contains_any(
        &lower,
        &[
            "keyboard",
            "keychron",
            "mx keys",
            "mx mechanical",
            "g915",
            "g913",
            "g715",
            "k380",
            "k580",
            "k780",
            "blackwidow",
            "deathstalker",
            "falchion",
            "azoth",
            "apex pro",
            "mchose",
            "迈从",
            "k99",
            "g75",
            "x75",
            "z75",
            "gx87",
            "ace 60",
            "ace 68",
            "jet 75",
            "rainy75",
            "aula",
            "狼蛛",
            "hhkb",
            "nuphy",
            "leopold",
            "filco",
            "键盘",
        ],
    ) {
        return DeviceKind::Keyboard;
    }

    DeviceKind::Other
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Cleans raw USB/Bluetooth product strings for crisp UI presentation.
pub fn clean_device_name(raw: &str, fallback_kind: DeviceKind) -> String {
    let trimmed = raw
        .trim()
        .trim_matches('\0')
        .replace("  ", " ");
    if trimmed.is_empty() {
        return fallback_kind.fallback_name().to_string();
    }
    trimmed
}

/// Normalizes a display name into a comparison key for cross-transport deduplication.
pub fn normalize_device_name_key(name: &str) -> String {
    let mut cleaned = name.to_ascii_lowercase();
    for noise in [
        "wireless gaming mouse",
        "wireless mouse",
        "gaming mouse",
        "wireless keyboard",
        "mechanical keyboard",
        "wireless controller",
        "wireless gamepad",
        "2.4g receiver",
        "2.4g dongle",
        "usb receiver",
        "lightspeed receiver",
        "bluetooth",
        "dongle",
        "receiver",
        "2.4ghz",
        "2.4g",
        "ble",
        "le ",
    ] {
        cleaned = cleaned.replace(noise, " ");
    }
    cleaned
        .chars()
        .filter(|c| c.is_alphanumeric() || !c.is_ascii())
        .collect()
}

/// Stateful aggregator that merges multi-source readings, preserves sleeping wireless devices
/// for `SLEEP_RETENTION_MS`, and produces a deterministic sorted list for the UI.
#[derive(Default)]
pub struct DeviceAggregator {
    cache: HashMap<String, DeviceInfo>,
}

impl DeviceAggregator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Merges a fresh poll pass (`fresh`) with cached sleeping entries and returns the sorted list.
    pub fn merge(&mut self, fresh: Vec<DeviceInfo>, now_ms: u64) -> Vec<DeviceInfo> {
        let mut by_id: HashMap<String, DeviceInfo> = HashMap::new();

        for mut dev in fresh {
            dev.name = clean_device_name(&dev.name, dev.kind);
            if let Some(pct) = dev.battery_percent {
                dev.battery_percent = Some(pct.min(100));
            }
            if dev.updated_ms == 0 {
                dev.updated_ms = now_ms;
            }
            match by_id.get_mut(&dev.id) {
                Some(existing) => {
                    if should_replace(existing, &dev) {
                        *existing = dev;
                    }
                }
                None => {
                    by_id.insert(dev.id.clone(), dev);
                }
            }
        }

        // Cross-transport deduplication: collapse same physical device reported by two backends
        // (e.g. a dual-mode mouse/gamepad seen on both 2.4G HID and Bluetooth/XInput).
        let mut merged: Vec<DeviceInfo> = Vec::with_capacity(by_id.len());
        for dev in by_id.into_values() {
            if let Some(existing) = merged.iter_mut().find(|e| is_same_physical_device(e, &dev)) {
                merge_into_existing(existing, dev);
            } else {
                merged.push(dev);
            }
        }

        // Update retention cache with live devices and carry forward recently-seen sleeping 2.4G devices.
        let mut live_ids: HashMap<String, ()> = HashMap::with_capacity(merged.len());
        for dev in &mut merged {
            live_ids.insert(dev.id.clone(), ());
            if dev.power_state == PowerState::Sleeping && dev.battery_percent.is_none() {
                if let Some(prev) = self.cache.get(&dev.id) {
                    if now_ms.saturating_sub(prev.updated_ms) <= SLEEP_RETENTION_MS {
                        dev.battery_percent = prev.battery_percent;
                    }
                }
            }
            if dev.battery_percent.is_some() || dev.transport == TransportKind::Dongle24G {
                self.cache.insert(dev.id.clone(), dev.clone());
            }
        }

        // Prune expired cache entries.
        self.cache
            .retain(|_, cached| now_ms.saturating_sub(cached.updated_ms) <= SLEEP_RETENTION_MS);

        // Keep recently-seen 2.4G devices in memory if they miss a fast poll or enter sleep.
        for (id, cached) in &self.cache {
            if live_ids.contains_key(id) {
                continue;
            }
            let age_ms = now_ms.saturating_sub(cached.updated_ms);
            if cached.transport == TransportKind::Dongle24G
                && (cached.battery_percent.is_some() || cached.power_state == PowerState::Sleeping)
                && age_ms <= SLEEP_RETENTION_MS
            {
                let mut kept = cached.clone();
                if age_ms > TRANSIENT_SILENCE_MS || cached.power_state == PowerState::Sleeping {
                    kept.power_state = PowerState::Sleeping;
                }
                merged.push(kept);
            }
        }

        merged.sort_by(|a, b| {
            let a_sys = a.kind == DeviceKind::SystemBattery;
            let b_sys = b.kind == DeviceKind::SystemBattery;
            b_sys
                .cmp(&a_sys)
                .then_with(|| b.battery_percent.is_some().cmp(&a.battery_percent.is_some()))
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });

        merged
    }
}

/// Returns `true` when two device lists present identical UI state (ignoring `updated_ms`).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn devices_display_equal(a: &[DeviceInfo], b: &[DeviceInfo]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.id == y.id
                && x.name == y.name
                && x.kind == y.kind
                && x.transport == y.transport
                && x.power_state == y.power_state
                && x.battery_percent == y.battery_percent
        })
}

fn should_replace(existing: &DeviceInfo, incoming: &DeviceInfo) -> bool {
    match (existing.battery_percent.is_some(), incoming.battery_percent.is_some()) {
        (false, true) => true,
        (true, false) => false,
        _ => {
            if existing.power_state == PowerState::Sleeping
                && incoming.power_state != PowerState::Sleeping
            {
                return true;
            }
            incoming.transport.merge_priority() > existing.transport.merge_priority()
        }
    }
}

fn is_same_physical_device(a: &DeviceInfo, b: &DeviceInfo) -> bool {
    if a.id == b.id {
        return true;
    }
    if a.kind == DeviceKind::SystemBattery || b.kind == DeviceKind::SystemBattery {
        return false;
    }
    // Same non-zero VID + PID on different backends (e.g. XInput + Vendor HID for same controller).
    if a.vid != 0 && a.vid == b.vid && a.pid != 0 && a.pid == b.pid {
        return true;
    }
    // Same category and identical normalized name across transports (e.g. 2.4G + BT or XInput + HID).
    if a.kind != DeviceKind::Other && a.kind == b.kind && a.transport != b.transport {
        let ka = a.normalized_name_key();
        let kb = b.normalized_name_key();
        if ka.len() >= 4 && kb.len() >= 4 && (ka == kb || ka.contains(&kb) || kb.contains(&ka)) {
            return true;
        }
    }
    false
}

fn merge_into_existing(existing: &mut DeviceInfo, incoming: DeviceInfo) {
    // Prefer whichever entry has actual battery telemetry; break ties by transport priority.
    let take_incoming_primary = should_replace(existing, &incoming);
    if take_incoming_primary {
        let fallback_name = existing.name.clone();
        let fallback_kind = existing.kind;
        let fallback_vid = existing.vid;
        let fallback_pid = existing.pid;
        *existing = incoming;
        if existing.kind == DeviceKind::Other && fallback_kind != DeviceKind::Other {
            existing.kind = fallback_kind;
        }
        if existing.vid == 0 && fallback_vid != 0 {
            existing.vid = fallback_vid;
            existing.pid = fallback_pid;
        }
        if existing.name == existing.kind.fallback_name() && !fallback_name.is_empty() {
            existing.name = fallback_name;
        }
    } else {
        if existing.battery_percent.is_none() && incoming.battery_percent.is_some() {
            existing.battery_percent = incoming.battery_percent;
            existing.power_state = incoming.power_state;
        }
        if existing.kind == DeviceKind::Other && incoming.kind != DeviceKind::Other {
            existing.kind = incoming.kind;
        }
        if existing.vid == 0 && incoming.vid != 0 {
            existing.vid = incoming.vid;
            existing.pid = incoming.pid;
        }
        // Prefer richer non-generic product name.
        if existing.name == existing.kind.fallback_name()
            && incoming.name != incoming.kind.fallback_name()
        {
            existing.name = incoming.name;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(
        id: &str,
        name: &str,
        kind: DeviceKind,
        transport: TransportKind,
        battery: Option<u8>,
        power: PowerState,
    ) -> DeviceInfo {
        DeviceInfo {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            transport,
            power_state: power,
            battery_percent: battery,
            vid: 0,
            pid: 0,
            updated_ms: 1_000,
        }
    }

    #[test]
    fn infers_priority_peripheral_kinds_from_names() {
        assert_eq!(
            infer_device_kind_from_name("PRO X SUPERLIGHT 2"),
            DeviceKind::Mouse
        );
        assert_eq!(
            infer_device_kind_from_name("MCHOSE K99 V2"),
            DeviceKind::Keyboard
        );
        assert_eq!(
            infer_device_kind_from_name("MCHOSE A5 Pro Max"),
            DeviceKind::Mouse
        );
        assert_eq!(
            infer_device_kind_from_name("8BitDo Ultimate 2C Wireless"),
            DeviceKind::Gamepad
        );
        assert_eq!(
            infer_device_kind_from_name("GameSir Nova 2 Lite"),
            DeviceKind::Gamepad
        );
        assert_eq!(
            infer_device_kind_from_name("AirPods Pro"),
            DeviceKind::Earbuds
        );
        assert_eq!(
            infer_device_kind_from_name("Apple Magic Trackpad"),
            DeviceKind::Trackpad
        );
        assert_eq!(
            infer_device_kind_from_name("HyperX QuadCast S"),
            DeviceKind::Microphone
        );
        assert_eq!(
            infer_device_kind_from_name("iPhone 16 Pro"),
            DeviceKind::Phone
        );
        assert_eq!(
            infer_device_kind_from_name("iPad Pro"),
            DeviceKind::Tablet
        );
        assert_eq!(
            infer_device_kind_from_name("Apple Watch Ultra"),
            DeviceKind::Watch
        );
        assert_eq!(
            infer_device_kind_from_name("GoPro HERO13"),
            DeviceKind::Camera
        );
    }

    #[test]
    fn infers_bt_class_of_device_when_name_is_generic() {
        // Major 0x05 (Peripheral), Minor 0x20 (Mouse) => (0x05 << 8) | (0x20 << 2)
        assert_eq!(
            infer_device_kind_from_bt_cod((0x05 << 8) | (0x20 << 2), "Device A"),
            DeviceKind::Mouse
        );
        // Major 0x05, Minor 0x10 (Keyboard)
        assert_eq!(
            infer_device_kind_from_bt_cod((0x05 << 8) | (0x10 << 2), "Device B"),
            DeviceKind::Keyboard
        );
        // Major 0x05, Minor 0x02 (Gamepad)
        assert_eq!(
            infer_device_kind_from_bt_cod((0x05 << 8) | (0x02 << 2), "Device C"),
            DeviceKind::Gamepad
        );
        // Major 0x04 (Audio), Minor 0x06 (Headphones)
        assert_eq!(
            infer_device_kind_from_bt_cod((0x04 << 8) | (0x06 << 2), "Device D"),
            DeviceKind::Headset
        );
    }

    #[test]
    fn merges_dual_mode_device_preferring_battery_and_24g() {
        let mut agg = DeviceAggregator::new();
        let bt = sample(
            "bt:112233",
            "8BitDo Ultimate 2C Bluetooth",
            DeviceKind::Gamepad,
            TransportKind::Bluetooth,
            None,
            PowerState::Unknown,
        );
        let dongle = sample(
            "hid:2dc8:310a",
            "8BitDo Ultimate 2C",
            DeviceKind::Gamepad,
            TransportKind::Dongle24G,
            Some(78),
            PowerState::Discharging,
        );
        let merged = agg.merge(vec![bt, dongle], 2_000);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].transport, TransportKind::Dongle24G);
        assert_eq!(merged[0].battery_percent, Some(78));
    }

    #[test]
    fn sorts_system_battery_first_and_unknown_battery_after_known() {
        let mut agg = DeviceAggregator::new();
        let list = agg.merge(
            vec![
                sample(
                    "bt:speaker",
                    "Marshall Emberton",
                    DeviceKind::Speaker,
                    TransportKind::Bluetooth,
                    None,
                    PowerState::Unknown,
                ),
                sample(
                    "hid:kbd",
                    "MCHOSE K99",
                    DeviceKind::Keyboard,
                    TransportKind::Dongle24G,
                    Some(64),
                    PowerState::Discharging,
                ),
                sample(
                    "sys:battery",
                    "本机电池",
                    DeviceKind::SystemBattery,
                    TransportKind::System,
                    Some(88),
                    PowerState::Charging,
                ),
                sample(
                    "hid:mouse",
                    "Logitech G PRO X",
                    DeviceKind::Mouse,
                    TransportKind::Dongle24G,
                    Some(42),
                    PowerState::Discharging,
                ),
            ],
            5_000,
        );
        let ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, vec!["sys:battery", "hid:mouse", "hid:kbd", "bt:speaker"]);
    }

    #[test]
    fn retains_sleeping_24g_device_battery_within_window() {
        let mut agg = DeviceAggregator::new();
        let active = sample(
            "hid:logi:1",
            "PRO X SUPERLIGHT",
            DeviceKind::Mouse,
            TransportKind::Dongle24G,
            Some(55),
            PowerState::Discharging,
        );
        let _ = agg.merge(vec![active], 10_000);

        // Next poll sees the device sleeping without battery reading
        let sleeping = DeviceInfo {
            power_state: PowerState::Sleeping,
            battery_percent: None,
            updated_ms: 40_000,
            ..sample(
                "hid:logi:1",
                "PRO X SUPERLIGHT",
                DeviceKind::Mouse,
                TransportKind::Dongle24G,
                None,
                PowerState::Sleeping,
            )
        };
        let list = agg.merge(vec![sleeping], 40_000);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].battery_percent, Some(55));
        assert_eq!(list[0].power_state, PowerState::Sleeping);
    }

    #[test]
    fn retains_24g_device_in_memory_across_transient_poll_miss_and_sleep() {
        let mut agg = DeviceAggregator::new();
        let active = DeviceInfo {
            updated_ms: 10_000,
            ..sample(
                "oem:3554:fa09",
                "无线键盘",
                DeviceKind::Keyboard,
                TransportKind::Dongle24G,
                Some(82),
                PowerState::Discharging,
            )
        };
        let initial = agg.merge(vec![active], 10_000);
        assert_eq!(initial.len(), 1);

        // 1 second later: transient HID timeout returns empty fresh list -> keep cached reading without flickering
        let after_1s = agg.merge(Vec::new(), 11_000);
        assert_eq!(after_1s.len(), 1);
        assert_eq!(after_1s[0].battery_percent, Some(82));
        assert_eq!(after_1s[0].power_state, PowerState::Discharging);
        assert!(devices_display_equal(&initial, &after_1s));

        // 20 seconds later: still silent -> keep cached battery but transition to Sleeping
        let after_20s = agg.merge(Vec::new(), 30_000);
        assert_eq!(after_20s.len(), 1);
        assert_eq!(after_20s[0].battery_percent, Some(82));
        assert_eq!(after_20s[0].power_state, PowerState::Sleeping);
        assert!(!devices_display_equal(&initial, &after_20s));
    }

    #[test]
    fn subtitle_and_low_battery_semantics_are_clean() {
        let low = sample(
            "m1",
            "Mouse",
            DeviceKind::Mouse,
            TransportKind::Dongle24G,
            Some(15),
            PowerState::Discharging,
        );
        assert!(low.is_low_battery());
        assert_eq!(low.subtitle(), "2.4G · 使用中");

        let charging_low = DeviceInfo {
            power_state: PowerState::Charging,
            ..low
        };
        assert!(!charging_low.is_low_battery());
        assert_eq!(charging_low.subtitle(), "2.4G · 充电中");

        let bt_no_bat = sample(
            "b1",
            "Speaker",
            DeviceKind::Speaker,
            TransportKind::Bluetooth,
            None,
            PowerState::Unknown,
        );
        assert!(!bt_no_bat.is_low_battery());
        assert_eq!(bt_no_bat.subtitle(), "蓝牙 · 已连接");
    }
}
