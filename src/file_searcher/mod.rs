//! `FileSearcher` (`文件搜索`): pure NTFS MFT/USN full-disk instant file search module.

pub mod config;
pub mod ignore;
pub mod layout;
pub mod pinyin;
mod pinyin_table;
pub mod query;
pub mod rank;

#[cfg(windows)]
mod icons;
#[cfg(windows)]
mod ntfs;
#[cfg(windows)]
mod preview;
#[cfg(windows)]
mod search_wnd;
#[cfg(windows)]
mod shell_ops;
#[cfg(windows)]
mod watcher;

pub use config::{FileSearcherConfig, FileSearcherTrayAction};

use crate::ui::floating::layout::{InfoRow, InfoSection};

/// Structured cheat-sheet sections displayed by the Tray `帮助` floating card.
/// Intentionally contains ONLY search syntax and exclude-rule examples.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn help_sections() -> Vec<InfoSection> {
    vec![
        InfoSection {
            title: "搜索语法".into(),
            rows: vec![
                InfoRow {
                    key: "词1 词2".into(),
                    desc: "空格分隔多关键词同时匹配，支持全拼与拼音首字母".into(),
                },
                InfoRow {
                    key: "ext:pdf;docx".into(),
                    desc: "按扩展名筛选（分号分隔多个类型）".into(),
                },
                InfoRow {
                    key: "dir: / file:".into(),
                    desc: "仅匹配文件夹或仅匹配文件".into(),
                },
                InfoRow {
                    key: "*.png / ?".into(),
                    desc: "通配符匹配（* 任意字符，? 单个字符）".into(),
                },
                InfoRow {
                    key: "!关键词".into(),
                    desc: "排除包含该词的结果".into(),
                },
                InfoRow {
                    key: r"path:词 / 目录\文件".into(),
                    desc: "按完整路径匹配（支持 !path: 排除与路径拼音）".into(),
                },
                InfoRow {
                    key: "size:>10mb".into(),
                    desc: "按文件大小筛选（支持 b/kb/mb/gb 与区间 ..）".into(),
                },
                InfoRow {
                    key: "dm:today".into(),
                    desc: "按修改日期筛选（today/yesterday/thisweek/YYYY-MM-DD）".into(),
                },
            ],
        },
        InfoSection {
            title: "排除规则（.gitignore / Windows 路径）".into(),
            rows: vec![
                InfoRow {
                    key: r"D:\Games\Cache".into(),
                    desc: "直接粘贴 Windows 路径（支持引号与末尾 \\）".into(),
                },
                InfoRow {
                    key: "*.tmp".into(),
                    desc: "排除所有指定扩展名文件".into(),
                },
                InfoRow {
                    key: "node_modules/".into(),
                    desc: "以 / 结尾排除同名目录及其下全部内容".into(),
                },
                InfoRow {
                    key: "/Windows/WinSxS/".into(),
                    desc: "以 / 开头仅从盘符根目录匹配".into(),
                },
                InfoRow {
                    key: "!important.tmp".into(),
                    desc: "以 ! 开头反选保留该文件".into(),
                },
            ],
        },
    ]
}

#[cfg(windows)]
mod controller {
    use super::config::{FileSearcherConfig, FileSearcherTrayAction};
    use super::ignore::IgnoreMatcher;
    use super::ntfs::NtfsIndexer;
    use super::search_wnd::SearchWindow;
    use super::watcher::IgnoreWatcher;
    use super::help_sections;
    use crate::system::{
        is_autostart_enabled, is_elevated_autostart_task_enabled, is_process_elevated,
        set_autostart_enabled_mode,
    };
    use crate::ui::floating::layout::HotkeySpec;
    use crate::ui::floating::{ConfirmDialog, HotkeyRecorderPopup, InfoCard};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Direct2D::ID2D1Factory1;
    use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

    /// `WM_APP + 70`: NTFS index volume scanned or USN journal batch applied.
    pub const WM_APP_FS_INDEX_READY: u32 = WM_APP + 70;
    /// `WM_APP + 71`: `FileSearcher.ignore` modified on disk and ready to hot-reload.
    pub const WM_APP_FS_IGNORE_RELOAD: u32 = WM_APP + 71;
    /// `WM_APP + 73`: Elevated relaunch launched successfully; request tray host to exit cleanly.
    pub const WM_APP_FS_RELAUNCH_QUIT: u32 = WM_APP + 73;
    /// `WM_APP + 74`: User confirmed elevation dialog; execute UAC relaunch on host loop cleanly.
    pub const WM_APP_FS_CONFIRM_ELEVATE: u32 = WM_APP + 74;
    /// `WM_APP + 76`: Hotkey recorder applied or cancelled; re-sync global hotkey registration & tray label.
    pub const WM_APP_FS_HOTKEY_DONE: u32 = WM_APP + 76;

    pub const FILESEARCHER_HOTKEY_ID: i32 = 0x4653;
    const HOTKEY_PROBE_ID: i32 = 0x4654;

    /// Top-level controller hosted by `tray` managing `FileSearcher` indexing, global hotkey,
    /// Spotlight floating window, and tray submenu actions.
    pub struct FileSearcherController {
        host_hwnd: HWND,
        config: Arc<Mutex<FileSearcherConfig>>,
        ignore: Arc<Mutex<IgnoreMatcher>>,
        indexer: Arc<Mutex<Option<Arc<NtfsIndexer>>>>,
        watcher: Option<IgnoreWatcher>,
        search_wnd: Option<SearchWindow>,
        confirm_dialog: Option<ConfirmDialog>,
        info_card: Option<InfoCard>,
        hotkey_popup: Option<HotkeyRecorderPopup>,
        active: bool,
        hotkey_registered: bool,
    }

    impl FileSearcherController {
        pub fn new(
            host_hwnd: HWND,
            d2d_factory: ID2D1Factory1,
            dwrite_factory: IDWriteFactory,
        ) -> Self {
            let cfg = FileSearcherConfig::load();
            let ignore_path = FileSearcherConfig::ensure_ignore_file();
            let ignore_matcher = std::fs::read_to_string(&ignore_path)
                .map(|s| IgnoreMatcher::parse(&s))
                .unwrap_or_default();

            let config = Arc::new(Mutex::new(cfg.clone()));
            let ignore = Arc::new(Mutex::new(ignore_matcher));
            let indexer = Arc::new(Mutex::new(None));

            let search_wnd = SearchWindow::new(
                d2d_factory.clone(),
                dwrite_factory.clone(),
                Arc::clone(&indexer),
                Arc::clone(&config),
                Arc::clone(&ignore),
            )
            .ok();
            let confirm_dialog = ConfirmDialog::new(d2d_factory.clone(), dwrite_factory.clone()).ok();
            let info_card = InfoCard::new(d2d_factory.clone(), dwrite_factory.clone()).ok();
            let hotkey_popup = HotkeyRecorderPopup::new(d2d_factory, dwrite_factory).ok();

            let mut ctrl = Self {
                host_hwnd,
                config,
                ignore,
                indexer,
                watcher: None,
                search_wnd,
                confirm_dialog,
                info_card,
                hotkey_popup,
                active: false,
                hotkey_registered: false,
            };

            if cfg.enabled && is_process_elevated() {
                // Upgrade HKCU Run autostart OR refresh an existing elevated task's executable path
                // (in case PrettyWindows.exe was moved to a new directory) off the UI thread.
                if is_autostart_enabled() || is_elevated_autostart_task_enabled() {
                    std::thread::spawn(|| {
                        let _ = set_autostart_enabled_mode(true, true);
                    });
                }
                ctrl.start_engine();
            }

            ctrl
        }

        /// Returns `true` when FileSearcher is actively running (enabled + elevated).
        pub fn is_active(&self) -> bool {
            self.active
        }

        /// Returns whether the user's persisted config has FileSearcher enabled.
        pub fn is_config_enabled(&self) -> bool {
            self.config.lock().map(|c| c.enabled).unwrap_or(false)
        }

        /// Returns formatted current shortcut string (e.g. `"Alt+S"`).
        pub fn hotkey_label(&self) -> String {
            self.config
                .lock()
                .map(|c| c.hotkey.format())
                .unwrap_or_else(|_| HotkeySpec::default_file_search().format())
        }

        /// Handles a click on one of the 4 items in the `文件搜索` tray submenu.
        /// Returns `Some(ignore_path)` when the caller should launch Notepad *outside* any `RefCell` borrow.
        pub fn handle_tray_action(&mut self, action: FileSearcherTrayAction) -> Option<PathBuf> {
            match action {
                FileSearcherTrayAction::ToggleEnabled => {
                    self.toggle_enabled();
                    None
                }
                FileSearcherTrayAction::Hotkey => {
                    self.open_hotkey_recorder();
                    None
                }
                FileSearcherTrayAction::ExcludeRules => Some(self.prepare_exclude_rules()),
                FileSearcherTrayAction::Help => {
                    self.open_help_card();
                    None
                }
            }
        }

        fn toggle_enabled(&mut self) {
            if self.active {
                // Disable immediately without forcing restart; restore standard autostart off UI thread if enabled.
                self.stop_engine();
                if let Ok(mut cfg) = self.config.lock() {
                    cfg.enabled = false;
                    cfg.save();
                }
                if is_autostart_enabled() {
                    std::thread::spawn(|| {
                        let _ = set_autostart_enabled_mode(true, false);
                    });
                }
                return;
            }

            if is_process_elevated() {
                if let Ok(mut cfg) = self.config.lock() {
                    cfg.enabled = true;
                    cfg.save();
                }
                if is_autostart_enabled() {
                    std::thread::spawn(|| {
                        let _ = set_autostart_enabled_mode(true, true);
                    });
                }
                self.start_engine();
                return;
            }

            // Non-elevated: show themed floating confirmation card before UAC relaunch.
            let host_raw = self.host_hwnd.0 as isize;
            if let Some(ref dlg) = self.confirm_dialog {
                dlg.show(
                    "启用文件搜索",
                    "文件搜索需要管理员权限以建立全盘高速索引。\n确认后将以管理员权限重启软件。",
                    "确认",
                    move |accepted| {
                        if accepted {
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(host_raw as *mut _),
                                    WM_APP_FS_CONFIRM_ELEVATE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    },
                );
            }
        }

        /// Prepares persisted config before invoking UAC relaunch outside any `RefCell` borrow.
        /// Returns `true` when the caller should invoke `relaunch_elevated()`.
        pub fn prepare_elevated_relaunch(&mut self) -> bool {
            if is_process_elevated() {
                if let Ok(mut cfg) = self.config.lock() {
                    cfg.enabled = true;
                    cfg.save();
                }
                if is_autostart_enabled() {
                    std::thread::spawn(|| {
                        let _ = set_autostart_enabled_mode(true, true);
                    });
                }
                self.start_engine();
                return false;
            }
            if let Ok(mut cfg) = self.config.lock() {
                cfg.enabled = true;
                cfg.save();
            }
            true
        }

        /// Reverts persisted enabled flag if the user declined the UAC prompt.
        pub fn revert_elevated_relaunch(&mut self) {
            if let Ok(mut cfg) = self.config.lock() {
                cfg.enabled = false;
                cfg.save();
            }
        }

        fn open_hotkey_recorder(&mut self) {
            // Temporarily unregister the active global hotkey while recording so pressing the
            // current shortcut never self-intercepts via `WM_HOTKEY`.
            self.unregister_hotkey();

            let current = self
                .config
                .lock()
                .map(|c| c.hotkey)
                .unwrap_or_else(|_| HotkeySpec::default_file_search());
            let host_raw = self.host_hwnd.0 as isize;
            let config = Arc::clone(&self.config);

            if let Some(ref popup) = self.hotkey_popup {
                popup.show(
                    "热键",
                    current,
                    HotkeySpec::default_file_search(),
                    move |candidate| unsafe {
                        let ok = RegisterHotKey(
                            HWND(host_raw as *mut _),
                            HOTKEY_PROBE_ID,
                            HOT_KEY_MODIFIERS(candidate.modifiers) | MOD_NOREPEAT,
                            candidate.vk,
                        )
                        .is_ok();
                        if ok {
                            let _ = UnregisterHotKey(HWND(host_raw as *mut _), HOTKEY_PROBE_ID);
                            Ok(())
                        } else {
                            Err("该快捷键已被其他程序占用".into())
                        }
                    },
                    move |new_spec_opt| {
                        if let Some(new_spec) = new_spec_opt {
                            if let Ok(mut cfg) = config.lock() {
                                cfg.hotkey = new_spec;
                                cfg.save();
                            }
                        }
                        unsafe {
                            let _ = PostMessageW(
                                HWND(host_raw as *mut _),
                                WM_APP_FS_HOTKEY_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    },
                );
            } else if self.active {
                self.register_hotkey(current);
            }
        }

        /// Re-registers the configured global hotkey after `HotkeyRecorderPopup` commits or cancels,
        /// keeping `self.hotkey_registered` strictly synchronized.
        pub fn on_hotkey_recorder_finished(&mut self) {
            if !self.active {
                self.unregister_hotkey();
                return;
            }
            let spec = self
                .config
                .lock()
                .map(|c| c.hotkey)
                .unwrap_or_else(|_| HotkeySpec::default_file_search());
            self.register_hotkey(spec);
        }

        fn prepare_exclude_rules(&mut self) -> PathBuf {
            let ignore_path = FileSearcherConfig::ensure_ignore_file();
            self.ensure_ignore_watcher(ignore_path.clone());
            ignore_path
        }

        fn open_help_card(&self) {
            if let Some(ref card) = self.info_card {
                card.show("文件搜索", help_sections());
            }
        }

        fn start_engine(&mut self) {
            if self.active {
                return;
            }
            let host_raw = self.host_hwnd.0 as isize;
            let idx = Arc::new(NtfsIndexer::start(move || unsafe {
                let _ = PostMessageW(
                    HWND(host_raw as *mut _),
                    WM_APP_FS_INDEX_READY,
                    WPARAM(0),
                    LPARAM(0),
                );
            }));
            if let Ok(mut slot) = self.indexer.lock() {
                *slot = Some(idx);
            }

            let ignore_path = FileSearcherConfig::ensure_ignore_file();
            self.reload_ignore_rules();
            self.ensure_ignore_watcher(ignore_path);

            let spec = self
                .config
                .lock()
                .map(|c| c.hotkey)
                .unwrap_or_else(|_| HotkeySpec::default_file_search());
            self.register_hotkey(spec);
            self.active = true;
        }

        fn stop_engine(&mut self) {
            self.unregister_hotkey();
            if let Some(ref wnd) = self.search_wnd {
                wnd.hide();
            }
            self.watcher = None;
            if let Ok(mut slot) = self.indexer.lock() {
                *slot = None;
            }
            self.active = false;
        }

        fn ensure_ignore_watcher(&mut self, ignore_path: std::path::PathBuf) {
            if self.watcher.is_some() {
                return;
            }
            let host_raw = self.host_hwnd.0 as isize;
            self.watcher = Some(IgnoreWatcher::start(ignore_path, move || unsafe {
                let _ = PostMessageW(
                    HWND(host_raw as *mut _),
                    WM_APP_FS_IGNORE_RELOAD,
                    WPARAM(0),
                    LPARAM(0),
                );
            }));
        }

        fn register_hotkey(&mut self, spec: HotkeySpec) {
            self.unregister_hotkey();
            unsafe {
                if RegisterHotKey(
                    self.host_hwnd,
                    FILESEARCHER_HOTKEY_ID,
                    HOT_KEY_MODIFIERS(spec.modifiers) | MOD_NOREPEAT,
                    spec.vk,
                )
                .is_ok()
                {
                    self.hotkey_registered = true;
                }
            }
        }

        fn unregister_hotkey(&mut self) {
            if self.hotkey_registered {
                unsafe {
                    let _ = UnregisterHotKey(self.host_hwnd, FILESEARCHER_HOTKEY_ID);
                }
                self.hotkey_registered = false;
            }
        }

        /// Handles `WM_HOTKEY` routed from the tray host window.
        pub fn on_hotkey(&self, hotkey_id: i32) -> bool {
            if hotkey_id != FILESEARCHER_HOTKEY_ID || !self.active {
                return false;
            }
            if let Some(ref wnd) = self.search_wnd {
                wnd.toggle();
            }
            true
        }

        pub fn on_index_updated(&self) {
            if let Some(ref wnd) = self.search_wnd {
                wnd.refresh_if_visible();
            }
        }

        pub fn reload_ignore_rules(&self) {
            let path = FileSearcherConfig::ignore_path();
            if let Ok(content) = std::fs::read_to_string(&path) {
                let matcher = IgnoreMatcher::parse(&content);
                if let Ok(mut slot) = self.ignore.lock() {
                    *slot = matcher;
                }
            }
            if let Some(ref wnd) = self.search_wnd {
                wnd.refresh_if_visible();
            }
        }

        pub fn on_style_or_theme_changed(&self) {
            if let Some(ref wnd) = self.search_wnd {
                wnd.on_style_or_theme_changed();
            }
        }

        pub fn shutdown(&mut self) {
            self.stop_engine();
            if let Some(ref d) = self.confirm_dialog {
                d.close();
            }
            if let Some(ref c) = self.info_card {
                c.close();
            }
            if let Some(ref h) = self.hotkey_popup {
                h.close();
            }
        }
    }

    impl Drop for FileSearcherController {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(windows)]
pub use controller::{
    FileSearcherController, WM_APP_FS_CONFIRM_ELEVATE, WM_APP_FS_HOTKEY_DONE,
    WM_APP_FS_IGNORE_RELOAD, WM_APP_FS_INDEX_READY, WM_APP_FS_RELAUNCH_QUIT,
};
