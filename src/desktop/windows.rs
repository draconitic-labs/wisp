//! Desktop integration on Windows, through the shell.

#![allow(clippy::upper_case_acronyms)]

use super::FileDialog;
use crate::platform::windows::com::*;
use crate::platform::windows::sys::*;
use std::ffi::{OsString, c_void};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

type Unk = *mut c_void;
/// A vtable entry this module does not call.
type Slot = usize;

// Identifiers and layouts as Wine 11.0's shobjidl.idl, shellapi.h and
// objbase.h give them (they match the Windows SDK's).
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::new(0xdc1c5a9c, 0xe88a, 0x4dde, [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7]);
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::new(0xc0b4e2f3, 0xba21, 0x4773, [0x8d, 0xba, 0x33, 0x5e, 0xc9, 0x46, 0xeb, 0x8b]);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::new(0xd57c7288, 0xd4ad, 0x4768, [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60]);
const IID_IFILE_SAVE_DIALOG: GUID = GUID::new(0x84bccd23, 0x5fde, 0x4cdb, [0xae, 0xa4, 0xaf, 0x64, 0xb8, 0x3d, 0x78, 0xab]);
const IID_ISHELL_ITEM: GUID = GUID::new(0x43826d1e, 0xe718, 0x42ee, [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe]);

const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_ALLOWMULTISELECT: u32 = 0x200;
const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
/// `HRESULT_FROM_WIN32(ERROR_CANCELLED)`: the user closed the dialog.
const CANCELLED: HRESULT = 0x8007_04C7_u32 as i32;
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
const CLSCTX_INPROC_SERVER: u32 = 1;
const SW_SHOWNORMAL: i32 = 1;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NIF_INFO: u32 = 0x10;
const NIF_SHOWTIP: u32 = 0x80;
const NIIF_INFO: u32 = 0x1;
const NOTIFYICON_VERSION_4: u32 = 4;
const NIN_BALLOONHIDE: u32 = WM_USER + 3;
const NIN_BALLOONTIMEOUT: u32 = WM_USER + 4;
const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
const WM_USER: u32 = 0x400;
/// What the notification area sends the icons' window.
const WM_ICON: u32 = WM_APP + 1;

#[repr(C)]
struct COMDLG_FILTERSPEC {
    name: *const u16,
    spec: *const u16,
}

#[repr(C)]
#[allow(non_snake_case)]
struct NOTIFYICONDATAW {
    cbSize: u32,
    hWnd: HWND,
    uID: u32,
    uFlags: u32,
    uCallbackMessage: u32,
    hIcon: HICON,
    szTip: [u16; 128],
    dwState: u32,
    dwStateMask: u32,
    szInfo: [u16; 256],
    uVersion: u32,
    szInfoTitle: [u16; 64],
    dwInfoFlags: u32,
    guidItem: GUID,
    hBalloonIcon: HICON,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<NOTIFYICONDATAW>() == 976);

/// IFileDialog, after IModalWindow's `Show`.
#[repr(C)]
struct IFileDialogVtbl {
    unknown: IUnknownVtbl,
    show: unsafe extern "system" fn(Unk, HWND) -> HRESULT,
    set_file_types: unsafe extern "system" fn(Unk, u32, *const COMDLG_FILTERSPEC) -> HRESULT,
    _set_file_type_index: Slot,
    _get_file_type_index: Slot,
    _advise: Slot,
    _unadvise: Slot,
    set_options: unsafe extern "system" fn(Unk, u32) -> HRESULT,
    get_options: unsafe extern "system" fn(Unk, *mut u32) -> HRESULT,
    _set_default_folder: Slot,
    set_folder: unsafe extern "system" fn(Unk, Unk) -> HRESULT,
    _get_folder: Slot,
    _get_current_selection: Slot,
    set_file_name: unsafe extern "system" fn(Unk, *const u16) -> HRESULT,
    _get_file_name: Slot,
    set_title: unsafe extern "system" fn(Unk, *const u16) -> HRESULT,
    set_ok_button_label: unsafe extern "system" fn(Unk, *const u16) -> HRESULT,
    _set_file_name_label: Slot,
    get_result: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
    _add_place: Slot,
    _set_default_extension: Slot,
    _close: Slot,
    _set_client_guid: Slot,
    _clear_client_data: Slot,
    _set_filter: Slot,
}

#[repr(C)]
struct IFileOpenDialogVtbl {
    dialog: IFileDialogVtbl,
    get_results: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct IShellItemVtbl {
    unknown: IUnknownVtbl,
    _bind_to_handler: Slot,
    _get_parent: Slot,
    display_name: unsafe extern "system" fn(Unk, u32, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct IShellItemArrayVtbl {
    unknown: IUnknownVtbl,
    _bind_to_handler: Slot,
    _get_property_store: Slot,
    _get_property_description_list: Slot,
    _get_attributes: Slot,
    count: unsafe extern "system" fn(Unk, *mut u32) -> HRESULT,
    item_at: unsafe extern "system" fn(Unk, u32, *mut Unk) -> HRESULT,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> HRESULT;
    fn CoUninitialize();
    fn CoCreateInstance(clsid: *const GUID, outer: Unk, ctx: u32, iid: *const GUID, out: *mut Unk) -> HRESULT;
    fn CoTaskMemFree(p: *mut c_void);
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHCreateItemFromParsingName(path: *const u16, bc: Unk, iid: *const GUID, out: *mut Unk) -> HRESULT;
    fn ShellExecuteW(hwnd: HWND, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    fn Shell_NotifyIconW(msg: u32, data: *mut NOTIFYICONDATAW) -> BOOL;
    fn ILCreateFromPathW(path: *const u16) -> *mut c_void;
    fn ILFree(list: *mut c_void);
    fn SHOpenFolderAndSelectItems(folder: *const c_void, count: u32, items: *const *const c_void, flags: u32) -> HRESULT;
}

fn check(hr: HRESULT) -> io::Result<()> {
    if hr < 0 { Err(io::Error::from_raw_os_error(hr)) } else { Ok(()) }
}

/// Run `f` on a thread of its own in a single-threaded COM apartment, which
/// the shell's dialogs need and ShellExecute asks for, whatever the
/// caller's thread chose.
fn on_sta<T: Send + 'static>(f: impl FnOnce() -> io::Result<T> + Send + 'static) -> io::Result<T> {
    let worker = std::thread::Builder::new().name("wisp shell".into()).spawn(move || {
        // SAFETY: the reserved argument is null, as it must be.
        check(unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) })?;
        let r = f();
        // SAFETY: balances the CoInitializeEx above, on the same thread.
        unsafe { CoUninitialize() };
        r
    })?;
    worker.join().map_err(|_| io::Error::other("the shell thread panicked"))?
}

fn wide_path(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// A NUL-terminated UTF-16 string the shell allocated, freed here.
///
/// # Safety
/// `p` is null or such a string, allocated with the COM task allocator.
unsafe fn take_string(p: *mut u16) -> Option<OsString> {
    if p.is_null() {
        return None;
    }
    // SAFETY: as the caller vouches: the string ends at its NUL.
    unsafe {
        let n = (0..).take_while(|&k| *p.add(k) != 0).count();
        let s = OsString::from_wide(std::slice::from_raw_parts(p, n));
        CoTaskMemFree(p.cast());
        Some(s)
    }
}

/// The file system path of a shell item.
///
/// # Safety
/// `item` is a live IShellItem.
unsafe fn item_path(item: Unk) -> Option<PathBuf> {
    let mut s = null_mut();
    // SAFETY: as the caller vouches; `s` is a place for the answer, which
    // the shell allocates.
    unsafe {
        (vtbl::<IShellItemVtbl>(item).display_name)(item, SIGDN_FILESYSPATH, &mut s);
        take_string(s).map(PathBuf::from)
    }
}

/// The dialog's filters as Windows takes them: patterns joined by `;`.
fn filter_specs(filters: &[(String, Vec<String>)]) -> Vec<(Vec<u16>, Vec<u16>)> {
    filters.iter().map(|(name, globs)| (wide(name), wide(&globs.join(";")))).collect()
}

impl FileDialog {
    /// Ask for files (or folders) to open. An empty list means cancelled.
    pub fn open(&self) -> io::Result<Vec<PathBuf>> {
        let d = self.clone();
        on_sta(move || d.show(false))
    }

    /// Ask where to save. `None` means cancelled.
    pub fn save(&self) -> io::Result<Option<PathBuf>> {
        let d = self.clone();
        Ok(on_sta(move || d.show(true))?.into_iter().next())
    }

    fn show(&self, save: bool) -> io::Result<Vec<PathBuf>> {
        let (clsid, iid) = if save { (CLSID_FILE_SAVE_DIALOG, IID_IFILE_SAVE_DIALOG) } else { (CLSID_FILE_OPEN_DIALOG, IID_IFILE_OPEN_DIALOG) };
        let mut dlg = null_mut();
        // SAFETY: the GUIDs and `dlg` are live for the call.
        check(unsafe { CoCreateInstance(&clsid, null_mut(), CLSCTX_INPROC_SERVER, &iid, &mut dlg) })?;
        // SAFETY: `dlg` is a live dialog of the interface asked for, and
        // our reference to it is dropped after.
        unsafe {
            let r = self.run(dlg, save);
            release(dlg);
            r
        }
    }

    /// Set the dialog up, show it, and read what was chosen.
    ///
    /// # Safety
    /// `dlg` is a live IFileSaveDialog when `save`, else IFileOpenDialog.
    unsafe fn run(&self, dlg: Unk, save: bool) -> io::Result<Vec<PathBuf>> {
        // SAFETY: as the caller vouches; every string and array passed is
        // live for its call (the dialog copies them), and every out pointer
        // is a place for its answer.
        unsafe {
            let v = vtbl::<IFileDialogVtbl>(dlg);
            (v.set_title)(dlg, wide(&self.title).as_ptr());
            if let Some(l) = &self.accept_label {
                (v.set_ok_button_label)(dlg, wide(l).as_ptr());
            }
            let specs = filter_specs(&self.filters);
            let specs: Vec<_> = specs.iter().map(|(n, s)| COMDLG_FILTERSPEC { name: n.as_ptr(), spec: s.as_ptr() }).collect();
            if !specs.is_empty() && !self.directory {
                (v.set_file_types)(dlg, specs.len() as u32, specs.as_ptr());
            }
            let mut opts = 0;
            (v.get_options)(dlg, &mut opts);
            opts |= FOS_FORCEFILESYSTEM;
            if !save && self.multiple {
                opts |= FOS_ALLOWMULTISELECT;
            }
            if !save && self.directory {
                opts |= FOS_PICKFOLDERS;
            }
            (v.set_options)(dlg, opts);
            if let Some(f) = &self.folder {
                let mut item = null_mut();
                if SHCreateItemFromParsingName(wide_path(f).as_ptr(), null_mut(), &IID_ISHELL_ITEM, &mut item) >= 0 {
                    (v.set_folder)(dlg, item);
                    release(item);
                }
            }
            if let Some(n) = self.name.as_ref().filter(|_| save) {
                (v.set_file_name)(dlg, wide(n).as_ptr());
            }
            match (v.show)(dlg, 0) {
                CANCELLED => return Ok(Vec::new()),
                hr => check(hr)?,
            }
            let mut out = Vec::new();
            if save {
                let mut item = null_mut();
                check((v.get_result)(dlg, &mut item))?;
                out.extend(item_path(item));
                release(item);
            } else {
                let mut items = null_mut();
                check((vtbl::<IFileOpenDialogVtbl>(dlg).get_results)(dlg, &mut items))?;
                let a = vtbl::<IShellItemArrayVtbl>(items);
                let mut n = 0;
                (a.count)(items, &mut n);
                for k in 0..n {
                    let mut item = null_mut();
                    if (a.item_at)(items, k, &mut item) >= 0 {
                        out.extend(item_path(item));
                        release(item);
                    }
                }
                release(items);
            }
            Ok(out)
        }
    }
}

/// Open a URL (or local file) with the user's preferred application.
pub fn open_uri(uri: &str) -> io::Result<()> {
    let uri = wide(uri);
    on_sta(move || {
        // SAFETY: the strings are NUL-terminated and live for the call.
        let r = unsafe { ShellExecuteW(0, wide("open").as_ptr(), uri.as_ptr(), null(), null(), SW_SHOWNORMAL) };
        // Above 32 is success (Microsoft's documentation of ShellExecuteW).
        // Below 26 the codes are Win32 errors: file or path not found,
        // access denied, out of memory, a bad program file.
        match r {
            33.. => Ok(()),
            1..=25 => Err(io::Error::from_raw_os_error(r as i32)),
            _ => Err(io::Error::other(format!("ShellExecute failed with code {r}"))),
        }
    })
}

/// Show `path` in File Explorer, selected in its folder.
pub fn reveal(path: &Path) -> io::Result<()> {
    let path = wide_path(&std::path::absolute(path)?);
    on_sta(move || {
        // SAFETY: `path` is NUL-terminated and lives for the call.
        let item = unsafe { ILCreateFromPathW(path.as_ptr()) };
        if item.is_null() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such file or folder"));
        }
        // SAFETY: with no child items, `item` names the one item to select
        // in its parent folder (the function's documented contract).
        let hr = unsafe { SHOpenFolderAndSelectItems(item, 0, null(), 0) };
        // SAFETY: allocated by ILCreateFromPathW above and not used after.
        unsafe { ILFree(item) };
        check(hr)
    })
}

/// Show a notification: a balloon from an icon in the notification area,
/// with `app_name` as the icon's tip. Returns its id, which `replaces` can
/// reuse to update it in place. The icon goes away with its balloon.
pub fn notify(app_name: &str, summary: &str, body: &str, replaces: Option<u32>) -> io::Result<u32> {
    let hwnd = icon_window()?;
    // Ids are 16 bits: the notification area reports them in half an lParam.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let id = replaces.filter(|r| (1..=0xFFFF).contains(r)).unwrap_or_else(|| NEXT.fetch_add(1, Ordering::Relaxed) % 0xFFFF + 1);
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: id,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO | NIF_SHOWTIP,
        uCallbackMessage: WM_ICON,
        hIcon: system_icon(IDI_APPLICATION),
        szTip: [0; 128],
        dwState: 0,
        dwStateMask: 0,
        szInfo: [0; 256],
        uVersion: 0,
        szInfoTitle: [0; 64],
        dwInfoFlags: NIIF_INFO,
        guidItem: GUID::new(0, 0, 0, [0; 8]),
        hBalloonIcon: 0,
    };
    fill(&mut d.szTip, app_name);
    // An empty text shows no balloon: a notification without a body shows
    // its summary as the text.
    if body.is_empty() {
        fill(&mut d.szInfo, summary);
    } else {
        fill(&mut d.szInfoTitle, summary);
        fill(&mut d.szInfo, body);
    }
    // SAFETY: `d` is live for each call, with `cbSize` set.
    unsafe {
        // An icon still there is changed in place; otherwise one is added.
        if Shell_NotifyIconW(NIM_MODIFY, &mut d) == 0 {
            if Shell_NotifyIconW(NIM_ADD, &mut d) == 0 {
                return Err(io::Error::other("the notification area did not take the icon"));
            }
            d.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &mut d);
        }
    }
    Ok(id)
}

/// Copy `s` into a fixed buffer, cut short to leave its NUL (never
/// between the halves of a character).
fn fill<const N: usize>(dst: &mut [u16; N], s: &str) {
    let mut n = 0;
    for c in s.chars() {
        let mut b = [0; 2];
        let u = c.encode_utf16(&mut b);
        if n + u.len() >= N {
            break;
        }
        dst[n..n + u.len()].copy_from_slice(u);
        n += u.len();
    }
}

/// The hidden window the notification icons belong to. It lives on a
/// thread of its own, which takes each icon away when its balloon goes.
fn icon_window() -> io::Result<HWND> {
    static WINDOW: Mutex<HWND> = Mutex::new(0);
    let mut w = WINDOW.lock().unwrap_or_else(PoisonError::into_inner);
    if *w == 0 {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("wisp notifications".into()).spawn(move || {
            let made = make_icon_window();
            let ok = made.is_ok();
            let _ = tx.send(made);
            if ok {
                loop {
                    wait_for_messages(INFINITE);
                    while let Some(m) = peek_message(0, 0, 0) {
                        dispatch(&m);
                    }
                }
            }
        })?;
        *w = rx.recv().map_err(|_| io::Error::other("the notification thread ended"))??;
    }
    Ok(*w)
}

fn make_icon_window() -> io::Result<HWND> {
    let class = wide("wisp-notifications");
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: icon_proc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: module_handle(),
        hIcon: 0,
        hCursor: 0,
        hbrBackground: 0,
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
        hIconSm: 0,
    };
    // SAFETY: `wc`, the class name and the title are live for the calls;
    // Windows copies them. The window is never shown.
    let hwnd = unsafe {
        RegisterClassExW(&wc);
        CreateWindowExW(0, class.as_ptr(), wide("wisp").as_ptr(), 0, 0, 0, 0, 0, 0, 0, module_handle(), null_mut())
    };
    if hwnd == 0 { Err(io::Error::last_os_error()) } else { Ok(hwnd) }
}

unsafe extern "system" fn icon_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ICON && matches!(loword(lp as usize) as u32, NIN_BALLOONHIDE | NIN_BALLOONTIMEOUT | NIN_BALLOONUSERCLICK) {
        // Version 4 puts the icon's id in the high word; older ones in wParam.
        let id = match hiword(lp as usize) {
            0 => wp as u32,
            id => id as u32,
        };
        // SAFETY: an all-zero NOTIFYICONDATAW is valid; it is live for the
        // call, which reads the window and id.
        unsafe {
            let mut d: NOTIFYICONDATAW = std::mem::zeroed();
            d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            d.hWnd = hwnd;
            d.uID = id;
            Shell_NotifyIconW(NIM_DELETE, &mut d);
        }
        return 0;
    }
    // SAFETY: the message Windows sent, passed on unchanged.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_cut_to_fit() {
        let mut b = [0u16; 4];
        fill(&mut b, "ab😀");
        assert_eq!(b, [b'a' as u16, b'b' as u16, 0, 0]);
        let mut b = [0u16; 5];
        fill(&mut b, "a😀b");
        assert_eq!(b, [b'a' as u16, 0xD83D, 0xDE00, b'b' as u16, 0]);
    }

    #[test]
    fn filters_join_their_patterns() {
        let f = filter_specs(&[("Images".into(), vec!["*.png".into(), "*.jpg".into()])]);
        assert_eq!(String::from_utf16_lossy(&f[0].1), "*.png;*.jpg\0");
    }
}
