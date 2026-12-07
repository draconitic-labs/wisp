//! Drag and drop through OLE. Every window has a drop target. The app's own
//! drag runs `DoDragDrop` on a thread of its own, since `DoDragDrop` keeps
//! its caller until the drop: the app goes on drawing, and answering as a
//! target, while the drag lasts.
//!
//! Text travels as `CF_UNICODETEXT` and files as `CF_HDROP`; only copying
//! is offered or taken.

#![allow(clippy::upper_case_acronyms)]

use super::com::*;
use super::sys::*;
use super::{WM_WAKE, from_windows_text, to_windows_text, with_win};
use crate::event::{DragData, DragKind};
use crate::geom::Point;
use crate::platform::{Handle, PlatformEvent};
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

/// Posted to the backend's hidden window when the app's drag ends: `wParam`
/// is the window it started from, `lParam` 1 when a target took the data.
pub(super) const WM_DRAG_DONE: u32 = WM_APP + 2;

const IID_IDATAOBJECT: GUID = GUID::ole(0x0000_010E);
const IID_IDROPSOURCE: GUID = GUID::ole(0x0000_0121);
const IID_IDROPTARGET: GUID = GUID::ole(0x0000_0122);

const DROPEFFECT_NONE: u32 = 0;
const DROPEFFECT_COPY: u32 = 1;
const DRAGDROP_S_DROP: HRESULT = 0x0004_0100;
const DRAGDROP_S_CANCEL: HRESULT = 0x0004_0101;
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = 0x0004_0102;
const DV_E_FORMATETC: HRESULT = 0x8004_0064_u32 as i32;
const OLE_E_ADVISENOTSUPPORTED: HRESULT = 0x8004_0003_u32 as i32;
const TYMED_HGLOBAL: u32 = 1;
const DVASPECT_CONTENT: u32 = 1;
const DATADIR_GET: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_snake_case)]
struct FORMATETC {
    cfFormat: u16,
    ptd: *mut c_void,
    dwAspect: u32,
    lindex: i32,
    tymed: u32,
}

impl FORMATETC {
    fn global(format: u32) -> FORMATETC {
        FORMATETC { cfFormat: format as u16, ptd: null_mut(), dwAspect: DVASPECT_CONTENT, lindex: -1, tymed: TYMED_HGLOBAL }
    }
}

#[repr(C)]
#[allow(non_snake_case)]
struct STGMEDIUM {
    tymed: u32,
    hGlobal: HGLOBAL,
    pUnkForRelease: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct POINTL {
    x: i32,
    y: i32,
}

type Unk = *mut c_void;

#[repr(C)]
struct IDataObjectVtbl {
    unknown: IUnknownVtbl,
    get_data: unsafe extern "system" fn(Unk, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_data_here: unsafe extern "system" fn(Unk, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    query_get_data: unsafe extern "system" fn(Unk, *const FORMATETC) -> HRESULT,
    get_canonical_format_etc: unsafe extern "system" fn(Unk, *const FORMATETC, *mut FORMATETC) -> HRESULT,
    set_data: unsafe extern "system" fn(Unk, *const FORMATETC, *const STGMEDIUM, BOOL) -> HRESULT,
    enum_format_etc: unsafe extern "system" fn(Unk, u32, *mut Unk) -> HRESULT,
    d_advise: unsafe extern "system" fn(Unk, *const FORMATETC, u32, Unk, *mut u32) -> HRESULT,
    d_unadvise: unsafe extern "system" fn(Unk, u32) -> HRESULT,
    enum_d_advise: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct IDropSourceVtbl {
    unknown: IUnknownVtbl,
    query_continue_drag: unsafe extern "system" fn(Unk, BOOL, u32) -> HRESULT,
    give_feedback: unsafe extern "system" fn(Unk, u32) -> HRESULT,
}

#[repr(C)]
struct IDropTargetVtbl {
    unknown: IUnknownVtbl,
    drag_enter: unsafe extern "system" fn(Unk, Unk, u32, POINTL, *mut u32) -> HRESULT,
    drag_over: unsafe extern "system" fn(Unk, u32, POINTL, *mut u32) -> HRESULT,
    drag_leave: unsafe extern "system" fn(Unk) -> HRESULT,
    drop: unsafe extern "system" fn(Unk, Unk, u32, POINTL, *mut u32) -> HRESULT,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn OleInitialize(reserved: *mut c_void) -> HRESULT;
    fn OleUninitialize();
    fn RegisterDragDrop(hwnd: HWND, target: Unk) -> HRESULT;
    fn RevokeDragDrop(hwnd: HWND) -> HRESULT;
    fn DoDragDrop(data: Unk, source: Unk, ok: u32, effect: *mut u32) -> HRESULT;
    fn ReleaseStgMedium(m: *mut STGMEDIUM);
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn DragQueryFileW(drop: HANDLE, i: u32, buf: *mut u16, len: u32) -> u32;
    fn SHCreateStdEnumFmtEtc(n: u32, formats: *const FORMATETC, out: *mut Unk) -> HRESULT;
}

/// Set up OLE on the app's thread, which drop targets need.
pub(super) fn init() -> bool {
    // SAFETY: the reserved argument is null, as it must be.
    unsafe { OleInitialize(null_mut()) >= 0 }
}

/// Undo a successful `init`.
pub(super) fn uninit() {
    // SAFETY: balances the `OleInitialize` that `init` made.
    unsafe { OleUninitialize() };
}

/// A drag over a window, as its drop target sees it.
#[derive(Default)]
pub(super) struct DropState {
    /// What the drag carries, when the app can take it.
    kind: Option<DragKind>,
    /// Where the window was last told the drag is.
    at: Option<Point>,
    /// The app's answer to the last `DragOver`.
    accept: bool,
}

impl DropState {
    pub(super) fn answer(&mut self, accept: bool) {
        self.accept = accept;
    }
}

/// Make `hwnd` a drop target.
pub(super) fn register(hwnd: HWND) {
    let t = Obj::create(&TARGET_VTBL, Target { hwnd });
    // SAFETY: `t` is a live COM object; RegisterDragDrop keeps its own
    // reference, so ours is dropped after.
    unsafe {
        RegisterDragDrop(hwnd, t);
        release(t);
    }
}

/// Stop `hwnd` being a drop target (before it is destroyed).
pub(super) fn revoke(hwnd: HWND) {
    // SAFETY: only a window handle is passed; an unregistered window is
    // reported, not harmed.
    unsafe { RevokeDragDrop(hwnd) };
}

struct Target {
    hwnd: HWND,
}

impl Interfaces for Target {
    const IIDS: &'static [GUID] = &[IID_IDROPTARGET];
}

static TARGET_VTBL: IDropTargetVtbl = IDropTargetVtbl {
    unknown: IUnknownVtbl { query_interface: query_interface::<Target>, add_ref: add_ref_obj::<Target>, release: release_obj::<Target> },
    drag_enter: target_enter,
    drag_over: target_over,
    drag_leave: target_leave,
    drop: target_drop,
};

/// # Safety
/// `this` is a `Target` (COM calls it so).
unsafe fn target_window(this: Unk) -> HWND {
    // SAFETY: as the caller vouches.
    unsafe { Obj::<Target>::get(this) }.data.hwnd
}

/// What a data object offers that the app takes: files before text.
///
/// # Safety
/// `data` is a live IDataObject.
unsafe fn offered_kind(data: Unk) -> Option<DragKind> {
    // SAFETY: as the caller vouches.
    let vt = unsafe { vtbl::<IDataObjectVtbl>(data) };
    // SAFETY: the FORMATETC lives for the call.
    let has = |f: u32| unsafe { (vt.query_get_data)(data, &FORMATETC::global(f)) } == S_OK;
    if has(CF_HDROP) {
        Some(DragKind::Files)
    } else if has(CF_UNICODETEXT) {
        Some(DragKind::Text)
    } else {
        None
    }
}

/// Tell the app about an event. The target may be called while the backend
/// waits for a message (Wine calls it while handling an X11 drag inside the
/// wait), and an event alone does not end that wait.
fn report(hwnd: HWND, ev: PlatformEvent) {
    with_win(hwnd, |_, events| events.push(ev));
    wake(hwnd);
}

fn wake(hwnd: HWND) {
    post_message(hwnd, WM_WAKE, 0, 0);
}

/// A screen position in the window's coordinates.
fn window_point(hwnd: HWND, pt: POINTL) -> Option<Point> {
    let p = screen_to_client(hwnd, POINT { x: pt.x, y: pt.y });
    with_win(hwnd, |w, _| {
        let s = w.scale();
        Point::new(p.x as f32 / s, p.y as f32 / s)
    })
}

/// Tell the app where the drag is, and answer with its last word.
///
/// # Safety
/// `effect` is null or points to the effects the source allows.
unsafe fn target_answer(hwnd: HWND, pt: POINTL, effect: *mut u32) -> HRESULT {
    if effect.is_null() {
        return E_INVALIDARG;
    }
    let pos = window_point(hwnd, pt);
    let take = with_win(hwnd, |w, events| {
        let (Some(kind), Some(pos)) = (w.drop.kind, pos) else { return false };
        // DoDragDrop asks again while the pointer rests; the app hears of
        // moves only.
        if w.drop.at != Some(pos) {
            w.drop.at = Some(pos);
            events.push(PlatformEvent::DragOver(hwnd as Handle, pos, kind));
            wake(hwnd);
        }
        w.drop.accept
    });
    // SAFETY: as the caller vouches, and it is not null.
    unsafe {
        let allowed = *effect;
        // The app answers after this returns, so the effect is its answer
        // to the previous position; DoDragDrop asks often enough to catch up.
        *effect = if take == Some(true) && allowed & DROPEFFECT_COPY != 0 { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
    }
    S_OK
}

unsafe extern "system" fn target_enter(this: Unk, data: Unk, _keys: u32, pt: POINTL, effect: *mut u32) -> HRESULT {
    // SAFETY: COM calls with `this` the target `register` made, and `data`
    // a live data object or null.
    let (hwnd, kind) = unsafe { (target_window(this), if data.is_null() { None } else { offered_kind(data) }) };
    with_win(hwnd, |w, _| w.drop = DropState { kind, at: None, accept: false });
    // SAFETY: COM passes the allowed effects.
    unsafe { target_answer(hwnd, pt, effect) }
}

unsafe extern "system" fn target_over(this: Unk, _keys: u32, pt: POINTL, effect: *mut u32) -> HRESULT {
    // SAFETY: as in `target_enter`.
    unsafe { target_answer(target_window(this), pt, effect) }
}

unsafe extern "system" fn target_leave(this: Unk) -> HRESULT {
    // SAFETY: as in `target_enter`.
    let hwnd = unsafe { target_window(this) };
    let told = with_win(hwnd, |w, _| std::mem::take(&mut w.drop).at.is_some());
    if told == Some(true) {
        report(hwnd, PlatformEvent::DragLeave(hwnd as Handle));
    }
    S_OK
}

unsafe extern "system" fn target_drop(this: Unk, data: Unk, _keys: u32, pt: POINTL, effect: *mut u32) -> HRESULT {
    if effect.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: as in `target_enter`.
    let hwnd = unsafe { target_window(this) };
    let state = with_win(hwnd, |w, _| std::mem::take(&mut w.drop)).unwrap_or_default();
    // SAFETY: COM passes the allowed effects, checked not null.
    let allowed = unsafe { *effect };
    let got = match (state.kind, window_point(hwnd, pt)) {
        // SAFETY: `data` is the live data object being dropped.
        (Some(kind), Some(pos)) if state.accept && allowed & DROPEFFECT_COPY != 0 && !data.is_null() => unsafe { read(data, kind) }.map(|d| (pos, d)),
        _ => None,
    };
    let took = got.is_some();
    match got {
        Some((pos, d)) => report(hwnd, PlatformEvent::Drop(hwnd as Handle, pos, d)),
        None if state.at.is_some() => report(hwnd, PlatformEvent::DragLeave(hwnd as Handle)),
        None => {}
    }
    // SAFETY: checked not null above.
    unsafe { *effect = if took { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
    S_OK
}

/// The dropped data, as `kind`.
///
/// # Safety
/// `data` is a live IDataObject.
unsafe fn read(data: Unk, kind: DragKind) -> Option<DragData> {
    let format = match kind {
        DragKind::Files => CF_HDROP,
        DragKind::Text => CF_UNICODETEXT,
    };
    let mut m = STGMEDIUM { tymed: 0, hGlobal: 0, pUnkForRelease: null_mut() };
    // SAFETY: as the caller vouches; the FORMATETC and medium live for the
    // call.
    if unsafe { (vtbl::<IDataObjectVtbl>(data).get_data)(data, &FORMATETC::global(format), &mut m) } < 0 {
        return None;
    }
    let out = if m.tymed != TYMED_HGLOBAL {
        None
    } else if kind == DragKind::Files {
        let files = dropped_files(m.hGlobal);
        (!files.is_empty()).then_some(DragData::Files(files))
    } else {
        global_units(m.hGlobal).map(|u| DragData::Text(from_windows_text(&u)))
    };
    // SAFETY: GetData filled the medium, which is now the caller's.
    unsafe { ReleaseStgMedium(&mut m) };
    out
}

/// The paths in a `CF_HDROP`.
fn dropped_files(drop: HGLOBAL) -> Vec<PathBuf> {
    // SAFETY: index u32::MAX with no buffer asks for the count.
    let n = unsafe { DragQueryFileW(drop, u32::MAX, null_mut(), 0) };
    (0..n)
        .map(|i| {
            // SAFETY: no buffer asks for the length, without its NUL.
            let len = unsafe { DragQueryFileW(drop, i, null_mut(), 0) };
            let mut buf = vec![0u16; len as usize + 1];
            // SAFETY: `buf` holds `len + 1` units, the size passed.
            let got = unsafe { DragQueryFileW(drop, i, buf.as_mut_ptr(), len + 1) };
            PathBuf::from(OsString::from_wide(&buf[..(got as usize).min(len as usize)]))
        })
        // Wine sends an empty name when it could not convert a dragged
        // file's path.
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

/// Start the app's drag of `data` from `hwnd`, on a thread of its own.
/// `notify` gets `WM_DRAG_DONE` when it ends. False when no thread could
/// be made.
pub(super) fn start(hwnd: HWND, data: DragData, notify: HWND) -> bool {
    CANCELLED.store(false, Ordering::Relaxed);
    let main = current_thread_id();
    std::thread::Builder::new()
        .name("wisp drag".into())
        .spawn(move || {
            let taken = run_drag(main, data);
            post_message(notify, WM_DRAG_DONE, hwnd as usize, taken as isize);
        })
        .is_ok()
}

/// `DoDragDrop`, on the drag's thread: whether a target took the data.
fn run_drag(main: u32, data: DragData) -> bool {
    if !init() {
        return false;
    }
    // The pressed button, the pointer's capture and its cursor belong to the
    // app's thread; sharing its input lets DoDragDrop follow them.
    let me = current_thread_id();
    let attached = attach_thread_input(me, main, 1) != 0;
    let obj = Obj::create(&DATA_VTBL, Data::new(data));
    let src = Obj::create(&SOURCE_VTBL, Source);
    let mut effect = DROPEFFECT_NONE;
    // SAFETY: both are live COM objects made here; `effect` lives for the
    // call.
    let hr = unsafe { DoDragDrop(obj, src, DROPEFFECT_COPY, &mut effect) };
    // SAFETY: the references `create` gave; targets hold their own.
    unsafe {
        release(obj);
        release(src);
    }
    if attached {
        attach_thread_input(me, main, 0);
    }
    uninit();
    hr == DRAGDROP_S_DROP && effect != DROPEFFECT_NONE
}

struct Source;

impl Interfaces for Source {
    const IIDS: &'static [GUID] = &[IID_IDROPSOURCE];
}

static SOURCE_VTBL: IDropSourceVtbl = IDropSourceVtbl {
    unknown: IUnknownVtbl { query_interface: query_interface::<Source>, add_ref: add_ref_obj::<Source>, release: release_obj::<Source> },
    query_continue_drag: source_continue,
    give_feedback: source_feedback,
};

/// Escape was pressed during the app's drag. Keys go to the thread whose
/// window has the focus, the app's, which sets this through `cancel`.
static CANCELLED: AtomicBool = AtomicBool::new(false);

/// Cancel the app's drag.
pub(super) fn cancel() {
    CANCELLED.store(true, Ordering::Relaxed);
}

unsafe extern "system" fn source_continue(_this: Unk, escape: BOOL, _keys: u32) -> HRESULT {
    if escape != 0 || CANCELLED.load(Ordering::Relaxed) {
        DRAGDROP_S_CANCEL
    } else if !left_button_down() {
        DRAGDROP_S_DROP
    } else {
        S_OK
    }
}

/// The left button is held, by the button's own state: the key state that
/// DoDragDrop reports was reset when the drag's thread joined the app's
/// input (as `AttachThreadInput` documents).
fn left_button_down() -> bool {
    // The physical button that acts as the left one.
    let vk = if system_metric(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
    async_key_state(vk) < 0
}

unsafe extern "system" fn source_feedback(_this: Unk, _effect: u32) -> HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

/// The app's drag data, as a data object.
struct Data {
    data: DragData,
    formats: Vec<FORMATETC>,
}

impl Data {
    fn new(data: DragData) -> Data {
        let formats = match data {
            DragData::Files(_) => vec![FORMATETC::global(CF_HDROP), FORMATETC::global(CF_UNICODETEXT)],
            DragData::Text(_) => vec![FORMATETC::global(CF_UNICODETEXT)],
        };
        Data { data, formats }
    }

    fn offers(&self, f: &FORMATETC) -> bool {
        f.tymed & TYMED_HGLOBAL != 0 && f.dwAspect == DVASPECT_CONTENT && self.formats.iter().any(|x| x.cfFormat == f.cfFormat)
    }

    /// The data in `format`, in new global memory (0 when out of memory).
    fn render(&self, format: u32) -> HGLOBAL {
        match &self.data {
            DragData::Files(paths) if format == CF_HDROP => global_copy(&drop_files(paths)),
            DragData::Files(paths) => global_copy(&to_windows_text(&paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"))),
            DragData::Text(t) => global_copy(&to_windows_text(t)),
        }
    }
}

/// A `CF_HDROP`: a DROPFILES header, then each path in UTF-16 with its NUL,
/// then a closing NUL.
fn drop_files(paths: &[PathBuf]) -> Vec<u8> {
    const HEADER: u32 = 20;
    let mut out = Vec::new();
    // pFiles, pt (x, y), fNC, fWide.
    for v in [HEADER, 0, 0, 0, 1] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for p in paths {
        for u in p.as_os_str().encode_wide().chain([0]) {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
    out.extend_from_slice(&[0, 0]);
    out
}

impl Interfaces for Data {
    const IIDS: &'static [GUID] = &[IID_IDATAOBJECT];
}

static DATA_VTBL: IDataObjectVtbl = IDataObjectVtbl {
    unknown: IUnknownVtbl { query_interface: query_interface::<Data>, add_ref: add_ref_obj::<Data>, release: release_obj::<Data> },
    get_data: data_get,
    get_data_here: data_get_here,
    query_get_data: data_query,
    get_canonical_format_etc: data_canonical,
    set_data: data_set,
    enum_format_etc: data_enum,
    d_advise: data_advise,
    d_unadvise: data_unadvise,
    enum_d_advise: data_enum_advise,
};

unsafe extern "system" fn data_get(this: Unk, f: *const FORMATETC, m: *mut STGMEDIUM) -> HRESULT {
    if f.is_null() || m.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: COM calls with `this` a `Data` and `f` a live FORMATETC.
    let (d, f) = unsafe { (&Obj::<Data>::get(this).data, *f) };
    if !d.offers(&f) {
        return DV_E_FORMATETC;
    }
    let mem = d.render(f.cfFormat as u32);
    if mem == 0 {
        return E_OUTOFMEMORY;
    }
    // SAFETY: `m` is the caller's medium to fill; it frees the memory.
    unsafe { *m = STGMEDIUM { tymed: TYMED_HGLOBAL, hGlobal: mem, pUnkForRelease: null_mut() } };
    S_OK
}

unsafe extern "system" fn data_get_here(_this: Unk, _f: *const FORMATETC, _m: *mut STGMEDIUM) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_query(this: Unk, f: *const FORMATETC) -> HRESULT {
    if f.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: as in `data_get`.
    if unsafe { Obj::<Data>::get(this).data.offers(&*f) } { S_OK } else { DV_E_FORMATETC }
}

unsafe extern "system" fn data_canonical(_this: Unk, _f: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
    if !out.is_null() {
        // SAFETY: the caller's FORMATETC; its device must be null on return.
        unsafe { (*out).ptd = null_mut() };
    }
    E_NOTIMPL
}

unsafe extern "system" fn data_set(_this: Unk, _f: *const FORMATETC, _m: *const STGMEDIUM, _release: BOOL) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_enum(this: Unk, dir: u32, out: *mut Unk) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if dir != DATADIR_GET {
        return E_NOTIMPL;
    }
    // SAFETY: as in `data_get`.
    let formats = unsafe { &Obj::<Data>::get(this).data.formats };
    // SAFETY: the enumerator copies the formats; `out` is the caller's.
    unsafe { SHCreateStdEnumFmtEtc(formats.len() as u32, formats.as_ptr(), out) }
}

unsafe extern "system" fn data_advise(_this: Unk, _f: *const FORMATETC, _flags: u32, _sink: Unk, _conn: *mut u32) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn data_unadvise(_this: Unk, _conn: u32) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn data_enum_advise(_this: Unk, _out: *mut Unk) -> HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_list_has_a_header_and_two_closing_nuls() {
        let b = drop_files(&[PathBuf::from("C:\\a"), PathBuf::from("b")]);
        assert_eq!(&b[..4], &20u32.to_le_bytes());
        assert_eq!(&b[16..20], &1u32.to_le_bytes());
        let units: Vec<u16> = b[20..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16_lossy(&units), "C:\\a\0b\0\0");
    }
}
