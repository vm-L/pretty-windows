//! Native Windows Shell operations for FileSearcher results:
//! Open With (`SHOpenWithDialog`), Clipboard path copy, native `IContextMenu2/3` right-click menu,
//! and OLE `DoDragDrop` file drag-out.

use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::rc::Rc;
use windows::core::{implement, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    GlobalFree, BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HANDLE,
    HWND, LPARAM, LRESULT, POINT, S_OK, WPARAM,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    DoDragDrop, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE,
    IDropSource, IDropSource_Impl,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IContextMenu3, IShellFolder, ILCreateFromPathW, ILFindLastID,
    ILFree, SHBindToParent, SHOpenWithDialog, CMF_NORMAL, CMIC_MASK_PTINVOKE,
    CMINVOKECOMMANDINFOEX, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, SetForegroundWindow, TrackPopupMenuEx, HMENU, SW_SHOWNORMAL,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
};

const SHELL_CMD_FIRST: u32 = 100;
const SHELL_CMD_LAST: u32 = 0x7FFF;
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;
const CMIC_MASK_ASYNCOK: u32 = 0x0010_0000;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Copies UTF-16 text cleanly to the Windows clipboard.
pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
    let wide = to_wide_null(text);
    let byte_len = wide.len() * size_of::<u16>();
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return false;
        }
        copy_nonoverlapping(wide.as_ptr().cast::<u8>(), ptr.cast::<u8>(), byte_len);
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(u32::from(CF_UNICODETEXT.0), HANDLE(hmem.0)).is_ok();
        if !ok {
            let _ = GlobalFree(hmem);
        }
        let _ = CloseClipboard();
        ok
    }
}

/// Shows the native Windows "Open With" dialog (`SHOpenWithDialog`) for `path`.
pub fn show_open_with_dialog(hwnd: HWND, path: &str) -> bool {
    let path_w = to_wide_null(path);
    let info = OPENASINFO {
        pcszFile: PCWSTR(path_w.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
    };
    unsafe { SHOpenWithDialog(hwnd, &info).is_ok() }
}

/// Holds active `IContextMenu2/3` pointers during `TrackPopupMenuEx` so owner-drawn submenus work.
#[derive(Default)]
pub struct ActiveSearchShellMenu {
    cm2: Option<IContextMenu2>,
    cm3: Option<IContextMenu3>,
}

impl ActiveSearchShellMenu {
    pub fn try_handle_wnd_msg(
        slot: &Rc<RefCell<Option<Self>>>,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        if !matches!(
            msg,
            WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
        ) {
            return None;
        }
        // Clone COM pointers and drop the RefCell borrow BEFORE calling into arbitrary Shell COM code.
        let (cm3, cm2) = {
            let guard = slot.try_borrow().ok()?;
            let active = guard.as_ref()?;
            (active.cm3.clone(), active.cm2.clone())
        };
        if let Some(ref cm3) = cm3 {
            let mut lres = LRESULT(0);
            if unsafe { cm3.HandleMenuMsg2(msg, wparam, lparam, Some(&mut lres)) }.is_ok() {
                return Some(lres);
            }
            return None;
        }
        if let Some(ref cm2) = cm2 {
            if msg != WM_MENUCHAR && unsafe { cm2.HandleMenuMsg(msg, wparam, lparam) }.is_ok() {
                return Some(LRESULT(0));
            }
        }
        None
    }
}

struct ActiveMenuSlotGuard<'a>(&'a Rc<RefCell<Option<ActiveSearchShellMenu>>>);
impl Drop for ActiveMenuSlotGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.0.try_borrow_mut() {
            *g = None;
        }
    }
}

struct OwnedPidl(*mut ITEMIDLIST);
impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                ILFree(Some(self.0.cast()));
            }
            self.0 = null_mut();
        }
    }
}

struct OwnedHMenu(HMENU);
impl Drop for OwnedHMenu {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyMenu(self.0);
            }
        }
    }
}

/// Displays the native Windows Shell right-click context menu for `path` at `screen_pt`.
/// Returns `true` if a Shell command was invoked by the user.
pub fn show_native_context_menu(
    hwnd: HWND,
    path: &str,
    screen_pt: POINT,
    active_slot: &Rc<RefCell<Option<ActiveSearchShellMenu>>>,
) -> bool {
    let path_w = to_wide_null(path);
    unsafe {
        let raw_pidl = ILCreateFromPathW(PCWSTR(path_w.as_ptr()));
        if raw_pidl.is_null() {
            return false;
        }
        let _pidl = OwnedPidl(raw_pidl);

        let mut child_pidl: *mut ITEMIDLIST = null_mut();
        let Ok(folder): windows::core::Result<IShellFolder> =
            SHBindToParent(raw_pidl, Some(&mut child_pidl))
        else {
            return false;
        };
        let child_const = if child_pidl.is_null() {
            ILFindLastID(raw_pidl) as *const ITEMIDLIST
        } else {
            child_pidl as *const ITEMIDLIST
        };
        let pidl_arr = [child_const];
        let Ok(cm): windows::core::Result<IContextMenu> =
            folder.GetUIObjectOf(hwnd, &pidl_arr, None)
        else {
            return false;
        };

        let Ok(hmenu) = CreatePopupMenu() else {
            return false;
        };
        let _menu_guard = OwnedHMenu(hmenu);

        if cm
            .QueryContextMenu(hmenu, 0, SHELL_CMD_FIRST, SHELL_CMD_LAST, CMF_NORMAL)
            .is_err()
        {
            return false;
        }

        let cm3 = cm.cast::<IContextMenu3>().ok();
        let cm2 = cm.cast::<IContextMenu2>().ok();
        if let Ok(mut g) = active_slot.try_borrow_mut() {
            *g = Some(ActiveSearchShellMenu { cm2, cm3 });
        }
        let _slot_guard = ActiveMenuSlotGuard(active_slot);

        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
            screen_pt.x,
            screen_pt.y,
            hwnd,
            None,
        );
        drop(_slot_guard);

        let cmd_id = cmd.0 as u32;
        if cmd_id >= SHELL_CMD_FIRST && cmd_id <= SHELL_CMD_LAST {
            let offset = (cmd_id - SHELL_CMD_FIRST) as usize;
            let invoke = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE | CMIC_MASK_ASYNCOK,
                hwnd,
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                nShow: SW_SHOWNORMAL.0,
                ptInvoke: screen_pt,
                ..Default::default()
            };
            let _ = cm.InvokeCommand((&invoke as *const CMINVOKECOMMANDINFOEX).cast());
            return true;
        }
        false
    }
}

#[implement(IDropSource)]
struct SearchDropSource;

impl IDropSource_Impl for SearchDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        if fescapepressed.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> windows::core::HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Starts a native OLE drag-out operation (`DoDragDrop`) for `path` so users can drag
/// search results directly into Explorer, chat apps, or browser upload targets.
/// Returns `true` if a drop succeeded.
pub fn drag_file_out(hwnd: HWND, path: &str) -> bool {
    let path_w = to_wide_null(path);
    unsafe {
        let raw_pidl = ILCreateFromPathW(PCWSTR(path_w.as_ptr()));
        if raw_pidl.is_null() {
            return false;
        }
        let _pidl = OwnedPidl(raw_pidl);

        let mut child_pidl: *mut ITEMIDLIST = null_mut();
        let Ok(folder): windows::core::Result<IShellFolder> =
            SHBindToParent(raw_pidl, Some(&mut child_pidl))
        else {
            return false;
        };
        let child_const = if child_pidl.is_null() {
            ILFindLastID(raw_pidl) as *const ITEMIDLIST
        } else {
            child_pidl as *const ITEMIDLIST
        };
        let pidl_arr = [child_const];
        let Ok(data_obj): windows::core::Result<IDataObject> =
            folder.GetUIObjectOf(hwnd, &pidl_arr, None)
        else {
            return false;
        };

        let drop_source: IDropSource = SearchDropSource.into();
        let mut effect = DROPEFFECT_NONE;
        let hr = DoDragDrop(
            &data_obj,
            &drop_source,
            DROPEFFECT_COPY | DROPEFFECT_LINK,
            &mut effect,
        );
        hr == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE
    }
}
