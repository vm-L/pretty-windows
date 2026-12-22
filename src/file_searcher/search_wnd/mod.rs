//! Centered Spotlight floating search window built on the shared `FloatingSurface`
//! with a hidden Win32 `EDIT` proxy for full Chinese IME support, live results,
//! 4 right-side hover action icons, native Shell right-click menu, OLE drag-out, and `Tab` preview.

mod render;

use super::config::FileSearcherConfig;
use super::icons::FileIconCache;
use super::ignore::IgnoreMatcher;
use super::layout::{RowAction, SearchHit, SearchWindowLayout, MAX_VISIBLE_ROWS};
use super::ntfs::{NtfsIndexer, SearchOutcome};
use super::preview::{load_preview, PreviewData};
use super::rank::SearchResultItem;
use super::shell_ops::{
    copy_text_to_clipboard, drag_file_out, show_native_context_menu, show_open_with_dialog,
    ActiveSearchShellMenu,
};
use crate::system::{open_containing_folder_deelevated_async, open_path_deelevated_async};
use crate::ui::floating::layout::{center_in_rect, ScreenRect, FLOATING_CARD_RADIUS_DIP};
use crate::ui::floating::{monitor_work_and_dpi_at_cursor, FloatingSurface, FloatingTooltip};
use crate::ui::glass::{vsync_ack, vsync_subscribe, vsync_unsubscribe};
use crate::ui::{POPUP_ANIM_INTERVAL_MS, POPUP_FLOW_INTERVAL_MS};
use render::{draw_search_window_content, SearchRenderState};
use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1Factory1};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, ReleaseCapture, SetActiveWindow, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_NEXT, VK_PRIOR, VK_RETURN, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, ASFW_ANY, ES_AUTOHSCROLL, ES_LEFT, GWLP_USERDATA, HTTRANSPARENT,
    HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, MA_NOACTIVATE, SC_KEYMENU, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SW_HIDE, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLEAR, WM_CUT,
    WM_DESTROY, WM_ERASEBKGND, WM_GETDLGCODE, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_NCDESTROY,
    WM_PAINT, WM_PASTE, WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SYSCHAR, WM_SYSCOMMAND,
    WM_TIMER, WM_UNDO, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

const SEARCH_WND_CLASS: PCWSTR = w!("PrettyWindowsFileSearcherWnd");
const EDIT_SUBCLASS_ID: usize = 0x5057_4653;
const DLGC_WANTALLKEYS_VAL: isize = 0x0004;

const TIMER_ANIM: usize = 1;
const TIMER_CARET: usize = 2;
const TIMER_TOAST: usize = 3;

/// `WM_APP + 72`: async preview ready on UI thread.
pub const WM_APP_FS_PREVIEW_READY: u32 = WM_APP + 72;
/// `WM_APP + 75`: async background search results ready on UI thread.
pub const WM_APP_FS_SEARCH_READY: u32 = WM_APP + 75;
/// `WM_APP + 77`: DWM VSync tick for open/close spring animation.
const WM_APP_FS_VSYNC_TICK: u32 = WM_APP + 77;

static SEARCH_CLASS_ONCE: std::sync::Once = std::sync::Once::new();

#[inline]
fn lparam_xy(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (x, y)
}

#[inline]
fn sync_anim_timer(
    hwnd: HWND,
    surface: &FloatingSurface,
    current_ms: &mut u32,
    vsync_active: &mut bool,
) {
    if surface.needs_fast_tick() {
        if *vsync_active {
            return;
        }
        if vsync_subscribe(hwnd, WM_APP_FS_VSYNC_TICK) {
            if *current_ms != 0 {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                *current_ms = 0;
            }
            *vsync_active = true;
            return;
        }
        if *current_ms != POPUP_ANIM_INTERVAL_MS {
            unsafe {
                if *current_ms != 0 {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                let _ = SetTimer(hwnd, TIMER_ANIM, POPUP_ANIM_INTERVAL_MS, None);
            }
            *current_ms = POPUP_ANIM_INTERVAL_MS;
        }
        return;
    }

    if *vsync_active {
        vsync_unsubscribe(hwnd, WM_APP_FS_VSYNC_TICK);
        *vsync_active = false;
    }

    let desired = if surface.needs_silk_tick() {
        POPUP_FLOW_INTERVAL_MS
    } else {
        0
    };
    if desired != *current_ms {
        unsafe {
            if *current_ms != 0 {
                let _ = KillTimer(hwnd, TIMER_ANIM);
            }
            if desired != 0 {
                let _ = SetTimer(hwnd, TIMER_ANIM, desired, None);
            }
        }
        *current_ms = desired;
    }
}

fn advance_search_anim(state_clone: &Rc<RefCell<SearchWndState>>) {
    let mut hide_hwnds: Option<(HWND, HWND, Rc<RefCell<Option<FloatingTooltip>>>)> = None;
    let mut refocus_hwnds: Option<(HWND, HWND)> = None;
    if let Ok(mut st) = state_clone.try_borrow_mut() {
        if !st.visible {
            return;
        }
        let hwnd = st.hwnd;
        if st.surface.step_anim() {
            st.visible = false;
            if st.vsync_active {
                vsync_unsubscribe(hwnd, WM_APP_FS_VSYNC_TICK);
                st.vsync_active = false;
            }
            if st.timer_ms != 0 {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
                st.timer_ms = 0;
            }
            unsafe {
                let _ = KillTimer(hwnd, TIMER_CARET);
                let _ = KillTimer(hwnd, TIMER_TOAST);
            }
            st.preview_bmp_cache = None;
            st.surface.release_offscreen_caches();
            hide_hwnds = Some((hwnd, st.edit_hwnd, Rc::clone(&st.tooltip)));
        } else {
            render_search_wnd(&mut st);
            let mut t = st.timer_ms;
            let mut v = st.vsync_active;
            sync_anim_timer(hwnd, &st.surface, &mut t, &mut v);
            st.timer_ms = t;
            st.vsync_active = v;
            if !st.surface.is_closing()
                && !st.suppress_deactivate
                && st
                    .shown_at
                    .is_some_and(|ts| ts.elapsed() < Duration::from_millis(150))
            {
                refocus_hwnds = Some((hwnd, st.edit_hwnd));
            }
        }
    }
    if let Some((hwnd, eh, tt)) = hide_hwnds {
        apply_tooltip_action(&tt, TooltipAction::Hide);
        unsafe {
            let _ = ShowWindow(eh, SW_HIDE);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    } else if let Some((hwnd, eh)) = refocus_hwnds {
        unsafe {
            if GetFocus() != eh {
                force_foreground_and_focus(hwnd, eh);
            }
        }
    }
}

type PreviewJob = (u64, String, String, bool);

enum TooltipAction {
    None,
    Hide,
    Show(ScreenRect, &'static str),
}

struct SearchWndState {
    hwnd: HWND,
    edit_hwnd: HWND,
    surface: FloatingSurface,
    /// Kept in a separate `Rc<RefCell<...>>` so `FloatingTooltip::show/hide` (`SetWindowPos`/`ShowWindow`)
    /// are NEVER invoked while `SearchWndState` is mutably borrowed!
    tooltip: Rc<RefCell<Option<FloatingTooltip>>>,
    icon_cache: FileIconCache,
    preview_bmp_cache: Option<(String, ID2D1Bitmap)>,
    active_shell_menu: Rc<RefCell<Option<ActiveSearchShellMenu>>>,

    indexer: Arc<Mutex<Option<Arc<NtfsIndexer>>>>,
    config: Arc<Mutex<FileSearcherConfig>>,
    ignore: Arc<Mutex<IgnoreMatcher>>,

    // Persistent background search thread & cancellation channel (UI thread NEVER scans the index).
    search_gen: Arc<AtomicU64>,
    search_signal: Arc<(Mutex<Option<(u64, String)>>, Condvar)>,
    pending_search: Arc<Mutex<Option<(u64, SearchOutcome)>>>,
    search_stop: Arc<AtomicBool>,
    search_worker: Option<JoinHandle<()>>,

    // Persistent COM-initialized background preview thread (prevents unbounded spawns & stale overwrites).
    preview_gen: Arc<AtomicU64>,
    preview_signal: Arc<(Mutex<Option<PreviewJob>>, Condvar)>,
    pending_preview: Arc<Mutex<Option<(u64, PreviewData)>>>,
    preview_stop: Arc<AtomicBool>,
    preview_worker: Option<JoinHandle<()>>,

    visible: bool,
    shown_at: Option<Instant>,
    suppress_deactivate: bool,
    suppress_edit_change: bool,
    work_rect: ScreenRect,
    dpi: u32,
    win_x: i32,
    win_y: i32,
    layout: SearchWindowLayout,
    timer_ms: u32,
    vsync_active: bool,

    query_text: String,
    caret_utf16: usize,
    sel_start_utf16: usize,
    sel_end_utf16: usize,
    caret_visible: bool,
    tracking_mouse: bool,

    results: Vec<SearchResultItem>,
    total_matched: usize,
    has_more: bool,
    indexing: bool,
    indexed_count: usize,
    selected_index: Option<usize>,
    hovered_row: Option<usize>,
    hovered_action: Option<(usize, RowAction)>,
    hovered_preview_toggle: bool,
    scroll_offset: usize,

    preview_open: bool,
    preview_data: Option<PreviewData>,

    press_row: Option<(usize, f32, f32)>,
    drag_started: bool,
    toast_text: Option<String>,
    toast_until: Option<Instant>,
}

/// Spotlight centered floating search window controller.
pub struct SearchWindow {
    state: Rc<RefCell<SearchWndState>>,
}

impl SearchWindow {
    pub fn new(
        d2d_factory: ID2D1Factory1,
        dwrite_factory: IDWriteFactory,
        indexer: Arc<Mutex<Option<Arc<NtfsIndexer>>>>,
        config: Arc<Mutex<FileSearcherConfig>>,
        ignore: Arc<Mutex<IgnoreMatcher>>,
    ) -> windows::core::Result<Self> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            SEARCH_CLASS_ONCE.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(search_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: SEARCH_WND_CLASS,
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });

            let surface = FloatingSurface::new(d2d_factory.clone(), dwrite_factory.clone())?;
            let tooltip = Rc::new(RefCell::new(
                FloatingTooltip::new(d2d_factory, dwrite_factory).ok(),
            ));

            let search_gen = Arc::new(AtomicU64::new(0));
            let search_signal = Arc::new((Mutex::new(None::<(u64, String)>), Condvar::new()));
            let pending_search = Arc::new(Mutex::new(None::<(u64, SearchOutcome)>));
            let search_stop = Arc::new(AtomicBool::new(false));

            let preview_gen = Arc::new(AtomicU64::new(0));
            let preview_signal = Arc::new((Mutex::new(None::<PreviewJob>), Condvar::new()));
            let pending_preview = Arc::new(Mutex::new(None::<(u64, PreviewData)>));
            let preview_stop = Arc::new(AtomicBool::new(false));

            let state = Rc::new(RefCell::new(SearchWndState {
                hwnd: HWND::default(),
                edit_hwnd: HWND::default(),
                surface,
                tooltip,
                icon_cache: FileIconCache::default(),
                preview_bmp_cache: None,
                active_shell_menu: Rc::new(RefCell::new(None)),
                indexer: Arc::clone(&indexer),
                config: Arc::clone(&config),
                ignore: Arc::clone(&ignore),
                search_gen: Arc::clone(&search_gen),
                search_signal: Arc::clone(&search_signal),
                pending_search: Arc::clone(&pending_search),
                search_stop: Arc::clone(&search_stop),
                search_worker: None,
                preview_gen: Arc::clone(&preview_gen),
                preview_signal: Arc::clone(&preview_signal),
                pending_preview: Arc::clone(&pending_preview),
                preview_stop: Arc::clone(&preview_stop),
                preview_worker: None,
                visible: false,
                shown_at: None,
                suppress_deactivate: false,
                suppress_edit_change: false,
                work_rect: ScreenRect::new(0, 0, 1920, 1040),
                dpi: 96,
                win_x: 0,
                win_y: 0,
                layout: SearchWindowLayout::compute(96, 0, 0, false, false),
                timer_ms: 0,
                vsync_active: false,
                query_text: String::new(),
                caret_utf16: 0,
                sel_start_utf16: 0,
                sel_end_utf16: 0,
                caret_visible: true,
                tracking_mouse: false,
                results: Vec::new(),
                total_matched: 0,
                has_more: false,
                indexing: false,
                indexed_count: 0,
                selected_index: None,
                hovered_row: None,
                hovered_action: None,
                hovered_preview_toggle: false,
                scroll_offset: 0,
                preview_open: false,
                preview_data: None,
                press_row: None,
                drag_started: false,
                toast_text: None,
                toast_until: None,
            }));

            let raw = Rc::into_raw(Rc::clone(&state));
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                SEARCH_WND_CLASS,
                w!("PrettyWindows FileSearcher"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                hinst,
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    drop(Rc::from_raw(raw));
                    return Err(e);
                }
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

            // Owned top-level WS_POPUP EDIT proxy with alpha=1 (matches proven DevicePanel/DeskBox pattern):
            // WS_CHILD|WS_EX_LAYERED fails inside an UpdateLayeredWindow parent on Windows.
            let edit_hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("EDIT"),
                w!(""),
                WS_POPUP
                    | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                        (ES_AUTOHSCROLL | ES_LEFT) as u32,
                    ),
                0,
                0,
                1,
                1,
                hwnd,
                None,
                hinst,
                None,
            );
            let edit_hwnd = match edit_hwnd {
                Ok(eh) => eh,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };
            let _ = SetLayeredWindowAttributes(edit_hwnd, COLORREF(0), 1, LWA_ALPHA);
            // Give `edit_proxy_subclass_proc` its own counted `Rc` pointer, freed in its `WM_NCDESTROY`.
            let sub_raw = Rc::into_raw(Rc::clone(&state));
            if !SetWindowSubclass(
                edit_hwnd,
                Some(edit_proxy_subclass_proc),
                EDIT_SUBCLASS_ID,
                sub_raw as usize,
            )
            .as_bool()
            {
                drop(Rc::from_raw(sub_raw));
            }

            let hwnd_raw = hwnd.0 as isize;
            let worker = std::thread::Builder::new()
                .name("filesearcher-search".into())
                .spawn(move || {
                    run_search_worker(
                        hwnd_raw,
                        indexer,
                        config,
                        ignore,
                        search_gen,
                        search_signal,
                        pending_search,
                        search_stop,
                    );
                })
                .ok();
            let preview_worker = std::thread::Builder::new()
                .name("filesearcher-preview".into())
                .spawn(move || {
                    run_preview_worker(
                        hwnd_raw,
                        preview_gen,
                        preview_signal,
                        pending_preview,
                        preview_stop,
                    );
                })
                .ok();

            {
                let mut st = state.borrow_mut();
                st.hwnd = hwnd;
                st.edit_hwnd = edit_hwnd;
                st.search_worker = worker;
                st.preview_worker = preview_worker;
            }
            Ok(Self { state })
        }
    }

    pub fn is_visible(&self) -> bool {
        self.state
            .try_borrow()
            .is_ok_and(|st| st.visible && !st.surface.is_closing())
    }

    /// Toggles the Spotlight search window open/closed.
    pub fn toggle(&self) {
        if self.is_visible() {
            self.hide();
        } else {
            self.show();
        }
    }

    /// Shows and focuses the Spotlight search window on the cursor's monitor.
    pub fn show(&self) {
        let edit_hwnd_pre = self.state.try_borrow().ok().map(|s| s.edit_hwnd);
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.suppress_edit_change = true;
        }
        // Clear EDIT proxy OUTSIDE any RefCell borrow because SetWindowTextW synchronously fires EN_CHANGE!
        if let Some(eh) = edit_hwnd_pre {
            unsafe {
                let _ = SetWindowTextW(eh, w!(""));
            }
        }

        let Some((hwnd, edit_hwnd, edit_rect, wx, wy, w, h)) = (|| {
            let mut st = self.state.try_borrow_mut().ok()?;
            st.suppress_edit_change = false;
            let (work, dpi) = monitor_work_and_dpi_at_cursor();
            st.work_rect = work;
            st.dpi = dpi;
            st.query_text.clear();
            st.caret_utf16 = 0;
            st.sel_start_utf16 = 0;
            st.sel_end_utf16 = 0;
            st.caret_visible = true;
            st.hovered_row = None;
            st.hovered_action = None;
            st.hovered_preview_toggle = false;
            st.scroll_offset = 0;
            st.press_row = None;
            st.drag_started = false;
            st.toast_text = None;
            st.toast_until = None;
            st.preview_data = None;
            st.preview_bmp_cache = None;

            // Populate pinned items synchronously (tiny, <0.1ms) and dispatch async refresh for live index status.
            populate_empty_pinned_locked(&mut st);
            recompute_geometry_locked(&mut st, true);
            enqueue_async_search(&st);

            let hwnd = st.hwnd;
            let edit_hwnd = st.edit_hwnd;
            let edit_rect = st.layout.edit_rect;
            let (wx, wy, w, h) = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
            st.surface.capture_backdrop(wx, wy, w, h, hwnd);
            st.surface.reset_open_anim();
            st.visible = true;
            st.shown_at = Some(Instant::now());
            render_search_wnd(&mut st);
            let mut t = st.timer_ms;
            let mut v = st.vsync_active;
            sync_anim_timer(hwnd, &st.surface, &mut t, &mut v);
            st.timer_ms = t;
            st.vsync_active = v;
            unsafe {
                let _ = SetTimer(hwnd, TIMER_CARET, 530, None);
            }
            Some((hwnd, edit_hwnd, edit_rect, wx, wy, w, h))
        })() else {
            return;
        };

        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_SHOWWINDOW | SWP_NOACTIVATE);
            position_edit_proxy(edit_hwnd, wx, wy, edit_rect, true);
            force_foreground_and_focus(hwnd, edit_hwnd);
        }
        request_preview_for_selection(&self.state);
    }

    pub fn hide(&self) {
        let (edit_hwnd, tt_slot) = if let Ok(mut st) = self.state.try_borrow_mut() {
            begin_close_locked(&mut st);
            (Some(st.edit_hwnd), Some(Rc::clone(&st.tooltip)))
        } else {
            (None, None)
        };
        if let Some(tt) = tt_slot {
            apply_tooltip_action(&tt, TooltipAction::Hide);
        }
        if let Some(eh) = edit_hwnd {
            unsafe {
                let _ = ShowWindow(eh, SW_HIDE);
            }
        }
    }

    /// Re-runs the current search asynchronously if the window is visible (called on index or ignore hot-reload).
    pub fn refresh_if_visible(&self) {
        if let Ok(st) = self.state.try_borrow() {
            if !st.visible || st.surface.is_closing() {
                return;
            }
            enqueue_async_search(&st);
        }
    }

    /// Refreshes global style / theme when user changes `美化风格` or system theme.
    pub fn on_style_or_theme_changed(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if !st.visible || st.surface.is_closing() {
                return;
            }
            let (wx, wy, w, h, hwnd) =
                (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h, st.hwnd);
            st.surface.capture_backdrop(wx, wy, w, h, hwnd);
            render_search_wnd(&mut st);
            let mut t = st.timer_ms;
            let mut v = st.vsync_active;
            sync_anim_timer(hwnd, &st.surface, &mut t, &mut v);
            st.timer_ms = t;
            st.vsync_active = v;
        }
    }
}

impl Drop for SearchWindow {
    fn drop(&mut self) {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        let hwnd = st.hwnd;
        let edit_hwnd = st.edit_hwnd;
        let search_gen = Arc::clone(&st.search_gen);
        let search_stop = Arc::clone(&st.search_stop);
        let search_sig = Arc::clone(&st.search_signal);
        let search_worker = st.search_worker.take();
        let preview_gen = Arc::clone(&st.preview_gen);
        let preview_stop = Arc::clone(&st.preview_stop);
        let preview_sig = Arc::clone(&st.preview_signal);
        let preview_worker = st.preview_worker.take();
        drop(st);

        // Bump generation counters so any in-flight search/preview scan aborts promptly.
        search_gen.fetch_add(1, Ordering::AcqRel);
        preview_gen.fetch_add(1, Ordering::AcqRel);
        search_stop.store(true, Ordering::Release);
        {
            let (lock, cv) = &*search_sig;
            if let Ok(mut g) = lock.lock() {
                *g = None;
            }
            cv.notify_all();
        }
        preview_stop.store(true, Ordering::Release);
        {
            let (lock, cv) = &*preview_sig;
            if let Ok(mut g) = lock.lock() {
                *g = None;
            }
            cv.notify_all();
        }
        if let Some(h) = search_worker {
            let _ = h.join();
        }
        if let Some(h) = preview_worker {
            let _ = h.join();
        }
        unsafe {
            // `edit_proxy_subclass_proc` handles `WM_NCDESTROY` to call `RemoveWindowSubclass`
            // and drop its dedicated `Rc` pointer exactly once.
            if !edit_hwnd.0.is_null() {
                let _ = DestroyWindow(edit_hwnd);
            }
            if !hwnd.0.is_null() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

fn apply_tooltip_action(slot: &Rc<RefCell<Option<FloatingTooltip>>>, action: TooltipAction) {
    match action {
        TooltipAction::None => {}
        TooltipAction::Hide => {
            if let Ok(mut g) = slot.try_borrow_mut() {
                if let Some(ref mut tt) = *g {
                    tt.hide();
                }
            }
        }
        TooltipAction::Show(rect, label) => {
            if let Ok(mut g) = slot.try_borrow_mut() {
                if let Some(ref mut tt) = *g {
                    tt.show(rect, label);
                }
            }
        }
    }
}

fn begin_close_locked(st: &mut SearchWndState) {
    if !st.visible || st.surface.is_closing() {
        return;
    }
    st.press_row = None;
    st.drag_started = false;
    st.surface.begin_close();
    let hwnd = st.hwnd;
    let mut t = st.timer_ms;
    let mut v = st.vsync_active;
    sync_anim_timer(hwnd, &st.surface, &mut t, &mut v);
    st.timer_ms = t;
    st.vsync_active = v;
    unsafe {
        let _ = KillTimer(hwnd, TIMER_CARET);
    }
}

unsafe fn position_edit_proxy(
    edit_hwnd: HWND,
    win_x: i32,
    win_y: i32,
    r: crate::ui::RectF,
    show: bool,
) {
    let flags = if show {
        SWP_SHOWWINDOW | SWP_NOACTIVATE
    } else {
        SWP_NOACTIVATE
    };
    let _ = SetWindowPos(
        edit_hwnd,
        HWND_TOPMOST,
        win_x + r.left.round() as i32,
        win_y + r.top.round() as i32,
        r.width().round().max(16.0) as i32,
        r.height().round().max(16.0) as i32,
        flags,
    );
}

/// Reliably activates and focuses `edit_hwnd` (with `owner_hwnd` kept directly behind it)
/// even when summoned via `WM_HOTKEY` while another application owns the foreground.
unsafe fn force_foreground_and_focus(owner_hwnd: HWND, edit_hwnd: HWND) {
    if edit_hwnd.0.is_null() {
        return;
    }
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    let _ = SetForegroundWindow(edit_hwnd);
    let _ = SetFocus(edit_hwnd);
    if GetForegroundWindow() == edit_hwnd && GetFocus() == edit_hwnd {
        return;
    }
    let fg = GetForegroundWindow();
    let cur_tid = GetCurrentThreadId();
    let fg_tid = if !fg.0.is_null() {
        GetWindowThreadProcessId(fg, None)
    } else {
        0
    };
    let attached =
        fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, true).as_bool();
    if !owner_hwnd.0.is_null() {
        let _ = BringWindowToTop(owner_hwnd);
    }
    let _ = BringWindowToTop(edit_hwnd);
    let _ = SetForegroundWindow(edit_hwnd);
    let _ = SetActiveWindow(edit_hwnd);
    let _ = SetFocus(edit_hwnd);
    if attached {
        let _ = AttachThreadInput(fg_tid, cur_tid, false);
    }
}

/// Ensures keyboard focus stays on `edit_hwnd` whenever the search window is visible
/// and not suppressed by a modal menu or drag operation. Safe to call outside `RefCell` borrows.
fn ensure_edit_focused(state: &Rc<RefCell<SearchWndState>>) {
    let pair = state.try_borrow().ok().and_then(|st| {
        if st.visible && !st.surface.is_closing() && !st.suppress_deactivate {
            Some((st.hwnd, st.edit_hwnd))
        } else {
            None
        }
    });
    if let Some((hwnd, eh)) = pair {
        unsafe {
            if GetFocus() != eh {
                force_foreground_and_focus(hwnd, eh);
            }
        }
    }
}

fn recompute_geometry_locked(st: &mut SearchWndState, anchor_top: bool) {
    let show_status = st.indexing || !st.results.is_empty() || st.toast_text.is_some();
    st.layout = SearchWindowLayout::compute(
        st.dpi,
        st.results.len(),
        st.scroll_offset,
        st.preview_open,
        show_status,
    );
    let (cx, cy) = center_in_rect(st.work_rect, st.layout.win_w, st.layout.win_h, 0.22);
    st.win_x = cx;
    if anchor_top {
        // Keep the top edge fixed relative to a compact search bar so expanding results grows smoothly downward!
        let compact = SearchWindowLayout::compute(st.dpi, 0, 0, false, false);
        let (_, top_y) = center_in_rect(st.work_rect, compact.win_w, compact.win_h, 0.22);
        st.win_y = top_y.min(st.work_rect.bottom - st.layout.win_h).max(st.work_rect.top);
    } else {
        st.win_y = st
            .win_y
            .min(st.work_rect.bottom - st.layout.win_h)
            .max(st.work_rect.top)
            .min(cy.max(st.win_y));
    }
}

/// Fast synchronous population of pinned items for empty query (<0.1ms) without scanning NTFS.
fn populate_empty_pinned_locked(st: &mut SearchWndState) {
    let indexer_opt = st.indexer.lock().ok().and_then(|g| g.clone());
    let cfg = st.config.lock().ok().map(|g| g.clone()).unwrap_or_default();
    let ignore = st.ignore.lock().ok().map(|g| g.clone()).unwrap_or_default();

    st.indexing = indexer_opt.as_ref().is_some_and(|i| i.is_indexing());
    st.indexed_count = indexer_opt.as_ref().map_or(0, |i| i.indexed_count());
    st.has_more = false;

    if !st.query_text.trim().is_empty() {
        return;
    }
    let mut items = Vec::new();
    for p in &cfg.pinned {
        let Some(is_dir) = super::ntfs::probe_path_is_dir(p) else {
            continue;
        };
        if ignore.is_excluded(p, is_dir) {
            continue;
        }
        let (parent_dir, name) = SearchResultItem::split_path(p);
        items.push(SearchResultItem {
            path: p.clone(),
            name,
            parent_dir,
            is_dir,
            pinned: true,
            usage_count: cfg.usage_count(p),
            match_score: 0,
            highlight_ranges: Vec::new(),
            path_highlight_ranges: Vec::new(),
        });
    }
    super::rank::sort_search_results(&mut items);
    st.total_matched = items.len();
    st.results = items;
    if st.results.is_empty() {
        st.selected_index = None;
        st.scroll_offset = 0;
        st.preview_data = None;
    } else {
        st.selected_index = Some(0);
        st.scroll_offset = 0;
    }
}

/// Enqueues a non-blocking background search request, canceling any previous in-flight scan immediately.
fn enqueue_async_search(st: &SearchWndState) {
    let gen = st.search_gen.fetch_add(1, Ordering::AcqRel) + 1;
    let (lock, cv) = &*st.search_signal;
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((gen, st.query_text.clone()));
    }
    cv.notify_one();
}

#[allow(clippy::too_many_arguments)]
fn run_search_worker(
    hwnd_raw: isize,
    indexer: Arc<Mutex<Option<Arc<NtfsIndexer>>>>,
    config: Arc<Mutex<FileSearcherConfig>>,
    ignore: Arc<Mutex<IgnoreMatcher>>,
    search_gen: Arc<AtomicU64>,
    search_signal: Arc<(Mutex<Option<(u64, String)>>, Condvar)>,
    pending_search: Arc<Mutex<Option<(u64, SearchOutcome)>>>,
    stop: Arc<AtomicBool>,
) {
    let (lock, cv) = &*search_signal;
    loop {
        let req = {
            let Ok(mut guard) = lock.lock() else {
                return;
            };
            while guard.is_none() && !stop.load(Ordering::Acquire) {
                guard = match cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if stop.load(Ordering::Acquire) {
                return;
            }
            guard.take()
        };

        let Some((gen, query)) = req else {
            continue;
        };
        if search_gen.load(Ordering::Acquire) != gen {
            continue;
        }

        let indexer_opt = indexer.lock().ok().and_then(|g| g.clone());
        let cfg = config.lock().ok().map(|g| g.clone()).unwrap_or_default();
        let ign = ignore.lock().ok().map(|g| g.clone()).unwrap_or_default();

        let outcome = if let Some(idx) = indexer_opt {
            idx.search_cancelable(&query, &cfg, &ign, 120, &search_gen, gen)
        } else {
            Some(SearchOutcome {
                items: Vec::new(),
                total_matched: 0,
                has_more: false,
                indexing: false,
                indexed_count: 0,
            })
        };

        let Some(outcome) = outcome else {
            continue;
        };
        if search_gen.load(Ordering::Acquire) != gen {
            continue;
        }

        if let Ok(mut slot) = pending_search.lock() {
            *slot = Some((gen, outcome));
        }
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_APP_FS_SEARCH_READY,
                WPARAM(gen as usize),
                LPARAM(0),
            );
        }
    }
}

fn ensure_selected_visible(st: &mut SearchWndState) {
    let Some(sel) = st.selected_index else {
        return;
    };
    if sel < st.scroll_offset {
        st.scroll_offset = sel;
    } else if sel >= st.scroll_offset + MAX_VISIBLE_ROWS {
        st.scroll_offset = sel + 1 - MAX_VISIBLE_ROWS;
    }
}

fn render_search_wnd(st: &mut SearchWndState) {
    if let Some(until) = st.toast_until {
        if Instant::now() >= until {
            st.toast_text = None;
            st.toast_until = None;
        }
    }

    let layout = st.layout.clone();
    let query_text = st.query_text.clone();
    let results = st.results.clone();
    let preview_data = st.preview_data.clone();
    let toast_text = st.toast_text.clone();
    let render_state = SearchRenderState {
        layout: &layout,
        query_text: &query_text,
        caret_utf16: st.caret_utf16,
        sel_start_utf16: st.sel_start_utf16,
        sel_end_utf16: st.sel_end_utf16,
        caret_visible: st.caret_visible,
        results: &results,
        total_matched: st.total_matched,
        has_more: st.has_more,
        selected_index: st.selected_index,
        hovered_row: st.hovered_row,
        hovered_action: st.hovered_action,
        hovered_preview_toggle: st.hovered_preview_toggle,
        preview_open: st.preview_open,
        preview_data: preview_data.as_ref(),
        indexing: st.indexing,
        indexed_count: st.indexed_count,
        toast_text: toast_text.as_deref(),
    };

    let icon_cache = &mut st.icon_cache;
    let preview_bmp = &mut st.preview_bmp_cache;
    st.surface.render_card(
        st.hwnd,
        st.win_x,
        st.win_y,
        layout.win_w,
        layout.win_h,
        st.dpi,
        layout.card_rect,
        FLOATING_CARD_RADIUS_DIP,
        |rt, ctx| unsafe {
            if ctx.target_recreated {
                icon_cache.clear_bitmaps();
                *preview_bmp = None;
            }
            draw_search_window_content(rt, ctx, &render_state, icon_cache, preview_bmp);
        },
    );
}

fn sync_text_from_edit_proxy(st: &mut SearchWndState) -> bool {
    unsafe {
        let len = GetWindowTextLengthW(st.edit_hwnd);
        let mut buf = vec![0u16; (len.max(0) as usize) + 1];
        let copied = GetWindowTextW(st.edit_hwnd, &mut buf) as usize;
        let new_text = String::from_utf16_lossy(&buf[..copied.min(buf.len())]);

        let mut s0 = 0u32;
        let mut s1 = 0u32;
        let _ = SendMessageW(
            st.edit_hwnd,
            EM_GETSEL,
            WPARAM(&mut s0 as *mut u32 as usize),
            LPARAM(&mut s1 as *mut u32 as isize),
        );
        let changed = new_text != st.query_text;
        st.query_text = new_text;
        st.sel_start_utf16 = s0 as usize;
        st.sel_end_utf16 = s1 as usize;
        st.caret_utf16 = s1 as usize;
        st.caret_visible = true;
        changed
    }
}

/// Enqueues an async preview load on the persistent COM-initialized background preview worker.
fn request_preview_for_selection(state: &Rc<RefCell<SearchWndState>>) {
    let Ok(mut st) = state.try_borrow_mut() else {
        return;
    };
    if !st.visible || !st.preview_open {
        return;
    }
    let Some((path, name, is_dir)) = st
        .selected_index
        .and_then(|i| st.results.get(i))
        .map(|item| (item.path.clone(), item.name.clone(), item.is_dir))
    else {
        st.preview_gen.fetch_add(1, Ordering::AcqRel);
        st.preview_data = None;
        return;
    };
    if st.preview_data.as_ref().is_some_and(|p| p.path == path) {
        return;
    }
    let seq = st.preview_gen.fetch_add(1, Ordering::AcqRel) + 1;
    let (lock, cv) = &*st.preview_signal;
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((seq, path, name, is_dir));
    }
    cv.notify_one();
}

fn run_preview_worker(
    hwnd_raw: isize,
    preview_gen: Arc<AtomicU64>,
    preview_signal: Arc<(Mutex<Option<PreviewJob>>, Condvar)>,
    pending_preview: Arc<Mutex<Option<(u64, PreviewData)>>>,
    stop: Arc<AtomicBool>,
) {
    let com_inited = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
    let (lock, cv) = &*preview_signal;
    'worker: loop {
        let job = {
            let Ok(mut guard) = lock.lock() else {
                break 'worker;
            };
            while guard.is_none() && !stop.load(Ordering::Acquire) {
                guard = match cv.wait(guard) {
                    Ok(g) => g,
                    Err(_) => break 'worker,
                };
            }
            if stop.load(Ordering::Acquire) {
                break 'worker;
            }
            guard.take()
        };

        let Some((seq, path, name, is_dir)) = job else {
            continue;
        };
        if preview_gen.load(Ordering::Acquire) != seq || stop.load(Ordering::Acquire) {
            continue;
        }

        let data = load_preview(&path, &name, is_dir);
        // Never overwrite a newer preview request or post after shutdown!
        if preview_gen.load(Ordering::Acquire) != seq || stop.load(Ordering::Acquire) {
            continue;
        }
        if let Ok(mut slot) = pending_preview.lock() {
            *slot = Some((seq, data));
        }
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut _),
                WM_APP_FS_PREVIEW_READY,
                WPARAM(seq as usize),
                LPARAM(0),
            );
        }
    }
    if com_inited {
        unsafe {
            CoUninitialize();
        }
    }
}

fn record_usage_and_save(config: &Arc<Mutex<FileSearcherConfig>>, path: &str) {
    if let Ok(mut cfg) = config.lock() {
        cfg.record_usage(path);
        cfg.save();
    }
}

fn execute_open_result(state: &Rc<RefCell<SearchWndState>>, index: usize) {
    let (edit_hwnd, tt_slot, path, config) = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        let Some(item) = st.results.get(index) else {
            return;
        };
        let path = item.path.clone();
        let edit_hwnd = st.edit_hwnd;
        let tt_slot = Rc::clone(&st.tooltip);
        let cfg = Arc::clone(&st.config);
        begin_close_locked(&mut st);
        (edit_hwnd, tt_slot, path, cfg)
    };
    apply_tooltip_action(&tt_slot, TooltipAction::Hide);
    unsafe {
        let _ = ShowWindow(edit_hwnd, SW_HIDE);
    }
    record_usage_and_save(&config, &path);
    open_path_deelevated_async(&path);
}

fn execute_row_action(state: &Rc<RefCell<SearchWndState>>, index: usize, action: RowAction) {
    match action {
        RowAction::OpenWith => {
            let (edit_hwnd, tt_slot, path, config) = {
                let Ok(mut st) = state.try_borrow_mut() else {
                    return;
                };
                let Some(item) = st.results.get(index) else {
                    return;
                };
                let path = item.path.clone();
                let edit_hwnd = st.edit_hwnd;
                let tt_slot = Rc::clone(&st.tooltip);
                let cfg = Arc::clone(&st.config);
                begin_close_locked(&mut st);
                (edit_hwnd, tt_slot, path, cfg)
            };
            apply_tooltip_action(&tt_slot, TooltipAction::Hide);
            unsafe {
                let _ = ShowWindow(edit_hwnd, SW_HIDE);
            }
            record_usage_and_save(&config, &path);
            // Pass null owner so the modal Open With dialog is not tied to the closing/hiding search window.
            let _ = show_open_with_dialog(HWND::default(), &path);
        }
        RowAction::OpenFolder => {
            let (edit_hwnd, tt_slot, path, config) = {
                let Ok(mut st) = state.try_borrow_mut() else {
                    return;
                };
                let Some(item) = st.results.get(index) else {
                    return;
                };
                let path = item.path.clone();
                let edit_hwnd = st.edit_hwnd;
                let tt_slot = Rc::clone(&st.tooltip);
                let cfg = Arc::clone(&st.config);
                begin_close_locked(&mut st);
                (edit_hwnd, tt_slot, path, cfg)
            };
            apply_tooltip_action(&tt_slot, TooltipAction::Hide);
            unsafe {
                let _ = ShowWindow(edit_hwnd, SW_HIDE);
            }
            record_usage_and_save(&config, &path);
            open_containing_folder_deelevated_async(&path);
        }
        RowAction::CopyPath => {
            let Some((hwnd, path, config)) = state.try_borrow().ok().and_then(|st| {
                st.results
                    .get(index)
                    .map(|item| (st.hwnd, item.path.clone(), Arc::clone(&st.config)))
            }) else {
                return;
            };
            // Invoke clipboard APIs OUTSIDE any RefCell borrow (`EmptyClipboard` can synchronously send `WM_DESTROYCLIPBOARD`).
            if copy_text_to_clipboard(hwnd, &path) {
                record_usage_and_save(&config, &path);
                if let Ok(mut st) = state.try_borrow_mut() {
                    st.toast_text = Some("已复制路径".into());
                    st.toast_until = Some(Instant::now() + Duration::from_millis(1400));
                    unsafe {
                        let _ = SetTimer(hwnd, TIMER_TOAST, 1450, None);
                    }
                    render_search_wnd(&mut st);
                }
            }
        }
        RowAction::TogglePin => {
            let should_preview = {
                let Ok(mut st) = state.try_borrow_mut() else {
                    return;
                };
                let Some(item) = st.results.get(index) else {
                    return;
                };
                let path = item.path.clone();
                let now_pinned = if let Ok(mut cfg) = st.config.lock() {
                    let p = cfg.toggle_pin(&path);
                    cfg.save();
                    p
                } else {
                    false
                };
                if let Some(it) = st.results.get_mut(index) {
                    it.pinned = now_pinned;
                }
                st.toast_text = Some(if now_pinned { "已固定" } else { "已取消固定" }.into());
                st.toast_until = Some(Instant::now() + Duration::from_millis(1200));
                unsafe {
                    let _ = SetTimer(st.hwnd, TIMER_TOAST, 1250, None);
                }
                render_search_wnd(&mut st);
                enqueue_async_search(&st);
                st.preview_open
            };
            if should_preview {
                request_preview_for_selection(state);
            }
        }
    }
}

fn toggle_preview_pane(state: &Rc<RefCell<SearchWndState>>) {
    let mut resize_info = None;
    let should_preview = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        st.preview_open = !st.preview_open;
        let prev_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
        recompute_geometry_locked(&mut st, false);
        let cur_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
        if cur_rect != prev_rect {
            let (wx, wy, w, h) = cur_rect;
            let hwnd = st.hwnd;
            st.surface.capture_backdrop(wx, wy, w, h, hwnd);
            resize_info = Some((hwnd, st.edit_hwnd, st.layout.edit_rect, wx, wy, w, h));
        }
        render_search_wnd(&mut st);
        st.preview_open
    };
    if let Some((hwnd, eh, er, wx, wy, w, h)) = resize_info {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_NOACTIVATE);
            position_edit_proxy(eh, wx, wy, er, false);
        }
    }
    if should_preview {
        request_preview_for_selection(state);
    }
}

fn move_selection(state: &Rc<RefCell<SearchWndState>>, delta: isize) {
    let (should_preview, tt_slot) = {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        if st.results.is_empty() {
            return;
        }
        let len = st.results.len() as isize;
        let cur = st.selected_index.unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, len - 1) as usize;
        st.selected_index = Some(next);
        st.hovered_row = None;
        st.hovered_action = None;
        ensure_selected_visible(&mut st);
        recompute_geometry_locked(&mut st, false);
        render_search_wnd(&mut st);
        (st.preview_open, Rc::clone(&st.tooltip))
    };
    apply_tooltip_action(&tt_slot, TooltipAction::Hide);
    if should_preview {
        request_preview_for_selection(state);
    }
}

fn handle_edit_change(state: &Rc<RefCell<SearchWndState>>) {
    let mut resize_info = None;
    let mut hide_tt = None;
    {
        let Ok(mut st) = state.try_borrow_mut() else {
            return;
        };
        if st.suppress_edit_change || !st.visible || st.surface.is_closing() {
            return;
        }
        let text_changed = sync_text_from_edit_proxy(&mut st);
        if text_changed {
            st.scroll_offset = 0;
            st.hovered_row = None;
            st.hovered_action = None;
            st.press_row = None;
            st.drag_started = false;
            hide_tt = Some(Rc::clone(&st.tooltip));
            if st.query_text.trim().is_empty() {
                let prev_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
                populate_empty_pinned_locked(&mut st);
                recompute_geometry_locked(&mut st, false);
                let cur_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
                if cur_rect != prev_rect {
                    let (wx, wy, w, h) = cur_rect;
                    let hwnd = st.hwnd;
                    st.surface.capture_backdrop(wx, wy, w, h, hwnd);
                    resize_info = Some((hwnd, st.edit_hwnd, st.layout.edit_rect, wx, wy, w, h));
                }
            }
            // Always dispatch asynchronously so the UI thread NEVER blocks on typing!
            enqueue_async_search(&st);
        }
        render_search_wnd(&mut st);
    }
    if let Some(tt) = hide_tt {
        apply_tooltip_action(&tt, TooltipAction::Hide);
    }
    if let Some((hwnd, eh, er, wx, wy, w, h)) = resize_info {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_NOACTIVATE);
            position_edit_proxy(eh, wx, wy, er, false);
        }
    }
}

fn scroll_results(state: &Rc<RefCell<SearchWndState>>, delta: i16) {
    if let Ok(mut st) = state.try_borrow_mut() {
        if st.results.len() > MAX_VISIBLE_ROWS {
            let max_scroll = st.results.len() - MAX_VISIBLE_ROWS;
            let step = if delta > 0 { -2isize } else { 2isize };
            st.scroll_offset = (st.scroll_offset as isize + step)
                .clamp(0, max_scroll as isize) as usize;
            recompute_geometry_locked(&mut st, false);
            render_search_wnd(&mut st);
        }
    }
}

/// Handles Spotlight navigation keys identically whether received by `edit_hwnd` or `hwnd`.
fn handle_nav_keydown(state: &Rc<RefCell<SearchWndState>>, vk: u16) -> bool {
    if vk == VK_ESCAPE.0 {
        let (hide_eh, tt_slot) = if let Ok(mut st) = state.try_borrow_mut() {
            begin_close_locked(&mut st);
            (Some(st.edit_hwnd), Some(Rc::clone(&st.tooltip)))
        } else {
            (None, None)
        };
        if let Some(tt) = tt_slot {
            apply_tooltip_action(&tt, TooltipAction::Hide);
        }
        if let Some(eh) = hide_eh {
            unsafe {
                let _ = ShowWindow(eh, SW_HIDE);
            }
        }
        return true;
    }
    if vk == VK_UP.0 {
        move_selection(state, -1);
        return true;
    }
    if vk == VK_DOWN.0 {
        move_selection(state, 1);
        return true;
    }
    if vk == VK_PRIOR.0 {
        move_selection(state, -(MAX_VISIBLE_ROWS as isize));
        return true;
    }
    if vk == VK_NEXT.0 {
        move_selection(state, MAX_VISIBLE_ROWS as isize);
        return true;
    }
    if vk == VK_TAB.0 {
        toggle_preview_pane(state);
        return true;
    }
    if vk == VK_RETURN.0 {
        let sel_and_eh = state
            .try_borrow()
            .ok()
            .and_then(|st| st.selected_index.map(|idx| (idx, st.edit_hwnd)));
        if let Some((idx, eh)) = sel_and_eh {
            unsafe {
                let _ = ShowWindow(eh, SW_HIDE);
            }
            execute_open_result(state, idx);
        }
        return true;
    }
    false
}

unsafe extern "system" fn edit_proxy_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    ref_data: usize,
) -> LRESULT {
    let ptr = ref_data as *const RefCell<SearchWndState>;
    if ptr.is_null() {
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(edit_proxy_subclass_proc), EDIT_SUBCLASS_ID);
        let res = DefSubclassProc(hwnd, msg, wparam, lparam);
        drop(Rc::from_raw(ptr));
        return res;
    }
    let state = Rc::from_raw(ptr);
    let state_clone = Rc::clone(&state);
    std::mem::forget(state);

    match msg {
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS_VAL),
        // Completely suppress native white Win32 EDIT background & system font painting;
        // Direct2D renders the glass search input cleanly underneath while this proxy handles keyboard/IME.
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            // Must use BeginPaint/EndPaint (not ValidateRect) so DWM commits and clears the
            // WS_EX_LAYERED + LWA_ALPHA redirection dirty flag instead of looping WM_PAINT forever.
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_KEYMENU as usize => return LRESULT(0),
        WM_SYSCHAR => return LRESULT(0),
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16;
            scroll_results(&state_clone, delta);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            if handle_nav_keydown(&state_clone, wparam.0 as u16) {
                return LRESULT(0);
            }
        }
        WM_CHAR if matches!(wparam.0, 0x09 | 0x0D | 0x1B) => {
            // Suppress system beep for Tab/Enter/Esc in single-line EDIT
            return LRESULT(0);
        }
        WM_KILLFOCUS => {
            let new_focus = HWND(wparam.0 as *mut _);
            let (should_close, tt_slot) = if let Ok(mut st) = state_clone.try_borrow_mut() {
                let grace = st
                    .shown_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
                let internal = new_focus == st.hwnd || new_focus == st.edit_hwnd;
                if !grace && !st.suppress_deactivate && !internal && st.visible && !st.surface.is_closing() {
                    begin_close_locked(&mut st);
                    (true, Some(Rc::clone(&st.tooltip)))
                } else {
                    (false, None)
                }
            } else {
                (false, None)
            };
            if let Some(tt) = tt_slot {
                apply_tooltip_action(&tt, TooltipAction::Hide);
            }
            if should_close {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
        _ => {}
    }

    let res = DefSubclassProc(hwnd, msg, wparam, lparam);
    let should_sync = matches!(
        msg,
        WM_KEYDOWN
            | WM_KEYUP
            | WM_CHAR
            | WM_PASTE
            | WM_CUT
            | WM_CLEAR
            | WM_UNDO
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_LBUTTONDBLCLK
            | WM_IME_COMPOSITION
            | WM_IME_ENDCOMPOSITION
            | EM_SETSEL
    ) || (msg == WM_MOUSEMOVE && (wparam.0 & 1) != 0);

    if should_sync {
        handle_edit_change(&state_clone);
    }
    res
}

unsafe extern "system" fn search_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SearchWndState>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Rc::from_raw(ptr));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = Rc::from_raw(ptr);
    let state_clone = Rc::clone(&state);
    std::mem::forget(state);

    // Forward native Shell context menu messages first without borrowing SearchWndState.
    let shell_slot = state_clone
        .try_borrow()
        .ok()
        .map(|s| Rc::clone(&s.active_shell_menu));
    if let Some(slot) = shell_slot {
        if let Some(res) = ActiveSearchShellMenu::try_handle_wnd_msg(&slot, msg, wparam, lparam) {
            return res;
        }
    }

    match msg {
        WM_MOUSEACTIVATE => {
            // Keep keyboard focus on the hidden EDIT proxy when clicking anywhere inside
            // the search card (preview toggle, action buttons, preview pane, or margins).
            LRESULT(MA_NOACTIVATE as isize)
        }
        WM_SETFOCUS => {
            let eh = state_clone.try_borrow().ok().and_then(|st| {
                if st.visible && !st.surface.is_closing() && !st.suppress_deactivate {
                    Some(st.edit_hwnd)
                } else {
                    None
                }
            });
            if let Some(eh) = eh {
                let _ = SetFocus(eh);
            }
            LRESULT(0)
        }
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) == SC_KEYMENU as usize => LRESULT(0),
        WM_SYSCHAR => LRESULT(0),
        WM_KEYDOWN => {
            if handle_nav_keydown(&state_clone, wparam.0 as u16) {
                return LRESULT(0);
            }
            let eh = state_clone.try_borrow().ok().and_then(|st| {
                if st.visible && !st.surface.is_closing() {
                    Some(st.edit_hwnd)
                } else {
                    None
                }
            });
            if let Some(eh) = eh {
                if GetFocus() != eh {
                    force_foreground_and_focus(hwnd, eh);
                }
                let _ = SendMessageW(eh, WM_KEYDOWN, wparam, lparam);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if matches!(wparam.0, 0x09 | 0x0D | 0x1B) {
                return LRESULT(0);
            }
            let eh = state_clone.try_borrow().ok().and_then(|st| {
                if st.visible && !st.surface.is_closing() {
                    Some(st.edit_hwnd)
                } else {
                    None
                }
            });
            if let Some(eh) = eh {
                if GetFocus() != eh {
                    force_foreground_and_focus(hwnd, eh);
                }
                let _ = SendMessageW(eh, WM_CHAR, wparam, lparam);
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            ensure_edit_focused(&state_clone);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCHITTEST => {
            if let Ok(st) = state_clone.try_borrow() {
                if st.surface.is_closing() {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETCURSOR => {
            if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
            LRESULT(1)
        }
        WM_APP_FS_SEARCH_READY => {
            let mut resize_info = None;
            let mut should_preview = false;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                let maybe = st.pending_search.lock().ok().and_then(|mut g| g.take());
                if let Some((gen, outcome)) = maybe {
                    if gen == st.search_gen.load(Ordering::Acquire)
                        && st.visible
                        && !st.surface.is_closing()
                    {
                        let prev_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
                        st.results = outcome.items;
                        st.press_row = None;
                        st.drag_started = false;
                        st.total_matched = outcome.total_matched;
                        st.has_more = outcome.has_more;
                        st.indexing = outcome.indexing;
                        st.indexed_count = outcome.indexed_count;
                        if st.results.is_empty() {
                            st.selected_index = None;
                            st.scroll_offset = 0;
                            st.preview_data = None;
                        } else {
                            let sel = st
                                .selected_index
                                .map(|i| i.min(st.results.len() - 1))
                                .unwrap_or(0);
                            st.selected_index = Some(sel);
                            let max_scroll = st.results.len().saturating_sub(MAX_VISIBLE_ROWS);
                            st.scroll_offset = st.scroll_offset.min(max_scroll);
                        }
                        recompute_geometry_locked(&mut st, false);
                        let cur_rect = (st.win_x, st.win_y, st.layout.win_w, st.layout.win_h);
                        if cur_rect != prev_rect {
                            let (wx, wy, w, h) = cur_rect;
                            st.surface.capture_backdrop(wx, wy, w, h, hwnd);
                            resize_info =
                                Some((st.edit_hwnd, st.layout.edit_rect, wx, wy, w, h));
                        }
                        render_search_wnd(&mut st);
                        should_preview = st.preview_open;
                    }
                }
            }
            if let Some((eh, er, wx, wy, w, h)) = resize_info {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, wx, wy, w, h, SWP_NOACTIVATE);
                position_edit_proxy(eh, wx, wy, er, false);
            }
            if should_preview {
                request_preview_for_selection(&state_clone);
            }
            LRESULT(0)
        }
        WM_APP_FS_PREVIEW_READY => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                let maybe = st.pending_preview.lock().ok().and_then(|mut g| g.take());
                if let Some((seq, data)) = maybe {
                    if seq == st.preview_gen.load(Ordering::Acquire)
                        && st.visible
                        && !st.surface.is_closing()
                        && st.preview_open
                    {
                        st.preview_bmp_cache = None;
                        st.preview_data = Some(data);
                        render_search_wnd(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_FS_VSYNC_TICK => {
            vsync_ack(hwnd, WM_APP_FS_VSYNC_TICK);
            advance_search_anim(&state_clone);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM {
                advance_search_anim(&state_clone);
            } else if wparam.0 == TIMER_CARET {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if st.visible && !st.surface.is_closing() {
                        st.caret_visible = !st.caret_visible;
                        render_search_wnd(&mut st);
                    }
                }
            } else if wparam.0 == TIMER_TOAST {
                let _ = KillTimer(hwnd, TIMER_TOAST);
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    st.toast_text = None;
                    st.toast_until = None;
                    if st.visible {
                        render_search_wnd(&mut st);
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.press_row = None;
                st.drag_started = false;
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            // Check left-drag threshold to launch native OLE `DoDragDrop`.
            // Only set `suppress_deactivate = true` when `st.results.get(idx)` succeeds, and release capture outside borrow!
            let mut need_release_capture = false;
            let drag_req = {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if !st.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut tme);
                        st.tracking_mouse = true;
                    }
                    if let Some((idx, px, py)) = st.press_row {
                        if !st.drag_started && ((x - px).hypot(y - py) >= 5.0) {
                            st.drag_started = true;
                            st.press_row = None;
                            need_release_capture = true;
                            if let Some(path) = st.results.get(idx).map(|item| item.path.clone()) {
                                st.suppress_deactivate = true;
                                Some((
                                    path,
                                    Arc::clone(&st.config),
                                    Rc::clone(&st.tooltip),
                                ))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if need_release_capture {
                let _ = ReleaseCapture();
            }
            if let Some((path, config, tt_slot)) = drag_req {
                apply_tooltip_action(&tt_slot, TooltipAction::Hide);
                let dropped = drag_file_out(hwnd, &path);
                if dropped {
                    record_usage_and_save(&config, &path);
                }
                let mut hide_eh = None;
                let mut restore_eh = None;
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    st.suppress_deactivate = false;
                    if dropped {
                        begin_close_locked(&mut st);
                        hide_eh = Some(st.edit_hwnd);
                    } else {
                        restore_eh = Some(st.edit_hwnd);
                    }
                }
                if let Some(eh) = hide_eh {
                    let _ = ShowWindow(eh, SW_HIDE);
                } else if let Some(eh) = restore_eh {
                    force_foreground_and_focus(hwnd, eh);
                }
                return LRESULT(0);
            }

            // Normal hover tracking + tooltip for 4 right-side action icons (tooltip invoked outside borrow!)
            let (should_preview, tt_slot, tt_act) = {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if st.surface.is_closing() {
                        (false, None, TooltipAction::None)
                    } else {
                        let active = st.hovered_row.or(st.selected_index);
                        let hit = st.layout.hit_test(x, y, active);
                        let (new_row, new_act, new_prev_tog) = match hit {
                            Some(SearchHit::ResultRow(i)) => (Some(i), None, false),
                            Some(SearchHit::ResultAction(i, a)) => (Some(i), Some((i, a)), false),
                            Some(SearchHit::PreviewToggle) => (None, None, true),
                            _ => (None, None, false),
                        };

                        let sel_changed = new_row.is_some() && st.selected_index != new_row;
                        if let Some(i) = new_row {
                            st.selected_index = Some(i);
                        }

                        let changed = new_row != st.hovered_row
                            || new_act != st.hovered_action
                            || new_prev_tog != st.hovered_preview_toggle;
                        st.hovered_row = new_row;
                        st.hovered_action = new_act;
                        st.hovered_preview_toggle = new_prev_tog;

                        let tt_act = if let Some((ri, act)) = new_act {
                            let tip_anchor = st.layout.visible_rows.iter().find_map(|vr| {
                                if vr.index == ri {
                                    vr.action_rects
                                        .iter()
                                        .find(|(a, _)| *a == act)
                                        .map(|(_, r)| *r)
                                } else {
                                    None
                                }
                            });
                            let is_pinned = st.results.get(ri).is_some_and(|it| it.pinned);
                            if let Some(ar) = tip_anchor {
                                let screen_r = ScreenRect::new(
                                    st.win_x + ar.left.round() as i32,
                                    st.win_y + ar.top.round() as i32,
                                    st.win_x + ar.right.round() as i32,
                                    st.win_y + ar.bottom.round() as i32,
                                );
                                TooltipAction::Show(screen_r, act.tooltip(is_pinned))
                            } else {
                                TooltipAction::Hide
                            }
                        } else if new_prev_tog {
                            let ar = st.layout.preview_toggle_rect;
                            let screen_r = ScreenRect::new(
                                st.win_x + ar.left.round() as i32,
                                st.win_y + ar.top.round() as i32,
                                st.win_x + ar.right.round() as i32,
                                st.win_y + ar.bottom.round() as i32,
                            );
                            let label = if st.preview_open {
                                "收起预览 (Tab)"
                            } else {
                                "展开预览 (Tab)"
                            };
                            TooltipAction::Show(screen_r, label)
                        } else {
                            TooltipAction::Hide
                        };

                        if changed {
                            render_search_wnd(&mut st);
                        }
                        (sel_changed && st.preview_open, Some(Rc::clone(&st.tooltip)), tt_act)
                    }
                } else {
                    (false, None, TooltipAction::None)
                }
            };
            if let Some(tt) = tt_slot {
                apply_tooltip_action(&tt, tt_act);
            }
            if should_preview {
                request_preview_for_selection(&state_clone);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE_MSG => {
            let tt_slot = if let Ok(mut st) = state_clone.try_borrow_mut() {
                st.tracking_mouse = false;
                st.hovered_row = None;
                st.hovered_action = None;
                st.hovered_preview_toggle = false;
                if st.visible && !st.surface.is_closing() {
                    render_search_wnd(&mut st);
                }
                Some(Rc::clone(&st.tooltip))
            } else {
                None
            };
            if let Some(tt) = tt_slot {
                apply_tooltip_action(&tt, TooltipAction::Hide);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lparam);
            let mut action_hit: Option<(usize, RowAction)> = None;
            let mut hit_preview_toggle = false;
            let mut hit_row = false;
            let mut focus_edit = None;
            if let Ok(mut st) = state_clone.try_borrow_mut() {
                if !st.surface.is_closing() {
                    let active = st.hovered_row.or(st.selected_index);
                    match st.layout.hit_test(x, y, active) {
                        Some(SearchHit::ResultAction(i, a)) => {
                            action_hit = Some((i, a));
                        }
                        Some(SearchHit::PreviewToggle) => {
                            hit_preview_toggle = true;
                        }
                        Some(SearchHit::ResultRow(i)) => {
                            hit_row = true;
                            st.selected_index = Some(i);
                            st.press_row = Some((i, x, y));
                            st.drag_started = false;
                        }
                        Some(SearchHit::InputBox) => {
                            focus_edit = Some(st.edit_hwnd);
                        }
                        None => {}
                    }
                }
            }
            if hit_row {
                let _ = SetCapture(hwnd);
            } else if let Some(eh) = focus_edit {
                force_foreground_and_focus(hwnd, eh);
                let len = GetWindowTextLengthW(eh) as usize;
                let _ = SendMessageW(eh, EM_SETSEL, WPARAM(len), LPARAM(len as isize));
            } else if hit_preview_toggle {
                toggle_preview_pane(&state_clone);
                ensure_edit_focused(&state_clone);
            } else if let Some((i, a)) = action_hit {
                execute_row_action(&state_clone, i, a);
                if matches!(a, RowAction::CopyPath | RowAction::TogglePin) {
                    ensure_edit_focused(&state_clone);
                }
            } else {
                ensure_edit_focused(&state_clone);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            // Take `press_row` / `drag_started` BEFORE `ReleaseCapture()` because `ReleaseCapture`
            // synchronously dispatches `WM_CAPTURECHANGED`, which clears `st.press_row`.
            let (had_capture, open_idx) = {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    let pressed = st.press_row.take();
                    let dragged = st.drag_started;
                    st.drag_started = false;
                    let open = if !dragged {
                        if let Some((idx, _, _)) = pressed {
                            let active = st.hovered_row.or(st.selected_index);
                            if matches!(st.layout.hit_test(x, y, active), Some(SearchHit::ResultRow(i)) if i == idx)
                            {
                                Some(idx)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (pressed.is_some() || dragged, open)
                } else {
                    (false, None)
                }
            };
            if had_capture {
                let _ = ReleaseCapture();
            }
            if let Some(idx) = open_idx {
                execute_open_result(&state_clone, idx);
            } else {
                ensure_edit_focused(&state_clone);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            let ctx_req = {
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    if st.surface.is_closing() {
                        None
                    } else {
                        let active = st.hovered_row.or(st.selected_index);
                        let row_idx = match st.layout.hit_test(x, y, active) {
                            Some(SearchHit::ResultRow(i)) | Some(SearchHit::ResultAction(i, _)) => {
                                Some(i)
                            }
                            _ => None,
                        };
                        row_idx.and_then(|i| {
                            let path = st.results.get(i)?.path.clone();
                            st.selected_index = Some(i);
                            st.suppress_deactivate = true;
                            let pt = POINT {
                                x: st.win_x + x.round() as i32,
                                y: st.win_y + y.round() as i32,
                            };
                            Some((
                                path,
                                pt,
                                Rc::clone(&st.active_shell_menu),
                                Arc::clone(&st.config),
                                Rc::clone(&st.tooltip),
                            ))
                        })
                    }
                } else {
                    None
                }
            };
            if let Some((path, pt, active_slot, config, tt_slot)) = ctx_req {
                apply_tooltip_action(&tt_slot, TooltipAction::Hide);
                let invoked = show_native_context_menu(hwnd, &path, pt, &active_slot);
                if invoked {
                    record_usage_and_save(&config, &path);
                }
                let mut hide_eh = None;
                let mut restore_eh = None;
                if let Ok(mut st) = state_clone.try_borrow_mut() {
                    st.suppress_deactivate = false;
                    if invoked {
                        begin_close_locked(&mut st);
                        hide_eh = Some(st.edit_hwnd);
                    } else {
                        restore_eh = Some(st.edit_hwnd);
                    }
                }
                if let Some(eh) = hide_eh {
                    let _ = ShowWindow(eh, SW_HIDE);
                } else if let Some(eh) = restore_eh {
                    force_foreground_and_focus(hwnd, eh);
                }
            } else {
                ensure_edit_focused(&state_clone);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16;
            scroll_results(&state_clone, delta);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let other = HWND(lparam.0 as *mut _);
                let hide_info = if let Ok(mut st) = state_clone.try_borrow_mut() {
                    let grace = st
                        .shown_at
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(180));
                    if !grace && !st.suppress_deactivate && other != st.edit_hwnd {
                        begin_close_locked(&mut st);
                        Some((st.edit_hwnd, Rc::clone(&st.tooltip)))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((eh, tt)) = hide_info {
                    apply_tooltip_action(&tt, TooltipAction::Hide);
                    let _ = ShowWindow(eh, SW_HIDE);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            vsync_unsubscribe(hwnd, WM_APP_FS_VSYNC_TICK);
            let _ = KillTimer(hwnd, TIMER_ANIM);
            let _ = KillTimer(hwnd, TIMER_CARET);
            let _ = KillTimer(hwnd, TIMER_TOAST);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
