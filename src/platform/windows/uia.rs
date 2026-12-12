//! Screen readers and other assistive technology on Windows: a UI
//! Automation provider for each window, serving the access tree the app
//! sends (see [`crate::ui::access`]).
//!
//! A window answers `WM_GETOBJECT` with its root element, and every node of
//! its tree is an element beneath it. Elements are small objects that name
//! a window and a node; each call looks the node up in the latest tree, so
//! an element whose node has gone reports so. UI Automation calls elements
//! from threads of its own, so the trees are kept behind a lock, and what a
//! client asks for (pressing a button, moving the caret) is queued for the
//! app with a wake-up for its event loop.
//!
//! Buttons are invoked, check boxes and switches toggled, radio buttons
//! selected, sliders set, and text fields read and their selection moved.
//! The tree holds no glyph positions, so a text range's bounds are its
//! field's bounds, and a point does not find a position in the text.
//! Replacing a field's text is not offered.

#![allow(clippy::upper_case_acronyms)]

use super::com::*;
use super::sys::*;
use super::WM_WAKE;
use crate::geom::{Point, Rect};
use crate::platform::{Handle, PlatformEvent};
use crate::ui::WidgetId;
use crate::ui::access::{Access, AccessAction, AccessNode, AccessTree, Role, TextUnit, text_unit};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

// Interfaces, identifiers and enumerations as Wine's copies of the UI
// Automation headers give them (uiautomationcore.idl, uiautomationclient.idl
// and uiautomationcoreapi.h, which match the Windows SDK's).
const IID_SIMPLE: GUID = GUID::new(0xd6dd68d1, 0x86fd, 0x4332, [0x86, 0x66, 0x9a, 0xbe, 0xde, 0xa2, 0xd2, 0x4c]);
const IID_FRAGMENT: GUID = GUID::new(0xf7063da8, 0x8359, 0x439c, [0x92, 0x97, 0xbb, 0xc5, 0x29, 0x9a, 0x7d, 0x87]);
const IID_FRAGMENT_ROOT: GUID = GUID::new(0x620ce2a5, 0xab8f, 0x40a9, [0x86, 0xcb, 0xde, 0x3c, 0x75, 0x59, 0x9b, 0x58]);
const IID_INVOKE: GUID = GUID::new(0x54fcb24b, 0xe18e, 0x47a2, [0xb4, 0xd3, 0xec, 0xcb, 0xe7, 0x75, 0x99, 0xa2]);
const IID_TOGGLE: GUID = GUID::new(0x56d00bd0, 0xc4f4, 0x433c, [0xa8, 0x36, 0x1a, 0x52, 0xa5, 0x7e, 0x08, 0x92]);
const IID_VALUE: GUID = GUID::new(0xc7935180, 0x6fb3, 0x4201, [0xb1, 0x74, 0x7d, 0xf7, 0x3a, 0xdb, 0xf6, 0x4a]);
const IID_RANGE_VALUE: GUID = GUID::new(0x36dc7aef, 0x33e6, 0x4691, [0xaf, 0xe1, 0x2b, 0xe7, 0x27, 0x4b, 0x3d, 0x33]);
const IID_SELECTION_ITEM: GUID = GUID::new(0x2acad808, 0xb2d4, 0x452d, [0xa4, 0x07, 0x91, 0xff, 0x1a, 0xd1, 0x67, 0xb2]);
const IID_TEXT: GUID = GUID::new(0x3589c92c, 0x63f3, 0x4367, [0x99, 0xbb, 0xad, 0xa6, 0x53, 0xb7, 0x7c, 0xf2]);
const IID_TEXT_RANGE: GUID = GUID::new(0x5347ad7b, 0xc355, 0x46f8, [0xaf, 0xf5, 0x90, 0x90, 0x33, 0x58, 0x2f, 0x63]);

const UIA_INVOKE_PATTERN: i32 = 10000;
const UIA_VALUE_PATTERN: i32 = 10002;
const UIA_RANGE_VALUE_PATTERN: i32 = 10003;
const UIA_SELECTION_ITEM_PATTERN: i32 = 10010;
const UIA_TEXT_PATTERN: i32 = 10014;
const UIA_TOGGLE_PATTERN: i32 = 10015;

const UIA_FOCUS_CHANGED: i32 = 20005;
const UIA_ELEMENT_SELECTED: i32 = 20012;
const UIA_TEXT_SELECTION_CHANGED: i32 = 20014;
const UIA_TEXT_CHANGED: i32 = 20015;

const UIA_CONTROL_TYPE: i32 = 30003;
const UIA_NAME: i32 = 30005;
const UIA_HAS_KEYBOARD_FOCUS: i32 = 30008;
const UIA_IS_KEYBOARD_FOCUSABLE: i32 = 30009;
const UIA_IS_ENABLED: i32 = 30010;
const UIA_HELP_TEXT: i32 = 30013;
const UIA_IS_PASSWORD: i32 = 30019;
const UIA_FRAMEWORK_ID: i32 = 30024;
const UIA_VALUE_VALUE: i32 = 30045;
const UIA_RANGE_VALUE_VALUE: i32 = 30047;
const UIA_SELECTION_ITEM_IS_SELECTED: i32 = 30079;
const UIA_TOGGLE_STATE: i32 = 30086;

const UIA_IS_READ_ONLY_ATTRIBUTE: i32 = 40015;

const UIA_BUTTON: i32 = 50000;
const UIA_CHECK_BOX: i32 = 50002;
const UIA_EDIT: i32 = 50004;
const UIA_IMAGE: i32 = 50006;
const UIA_LIST: i32 = 50008;
const UIA_PROGRESS_BAR: i32 = 50012;
const UIA_RADIO_BUTTON: i32 = 50013;
const UIA_SLIDER: i32 = 50015;
const UIA_TEXT: i32 = 50020;
const UIA_PANE: i32 = 50033;
const UIA_SEPARATOR: i32 = 50038;

const UIA_E_ELEMENTNOTENABLED: HRESULT = 0x8004_0200_u32 as i32;
const UIA_E_ELEMENTNOTAVAILABLE: HRESULT = 0x8004_0201_u32 as i32;
const UIA_E_NOTSUPPORTED: HRESULT = 0x8004_0204_u32 as i32;
const UIA_E_INVALIDOPERATION: HRESULT = 0x8013_1509_u32 as i32;

const UIA_ROOT_OBJECT_ID: i32 = -25;
const OBJID_CLIENT: i32 = -4;
const UIA_APPEND_RUNTIME_ID: i32 = 3;
const PROVIDER_OPTIONS_SERVER_SIDE: i32 = 2;
const STRUCTURE_CHILDREN_INVALIDATED: i32 = 2;
const SUPPORTED_TEXT_SELECTION_SINGLE: i32 = 1;
const ENDPOINT_START: i32 = 0;

const NAVIGATE_PARENT: i32 = 0;
const NAVIGATE_NEXT_SIBLING: i32 = 1;
const NAVIGATE_PREVIOUS_SIBLING: i32 = 2;
const NAVIGATE_FIRST_CHILD: i32 = 3;
const NAVIGATE_LAST_CHILD: i32 = 4;

const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;

type Unk = *mut c_void;
type BSTR = *mut u16;
type SAFEARRAY = *mut c_void;

/// A VARIANT as 64-bit Windows lays it out: the type, then the value.
#[repr(C)]
#[derive(Clone, Copy)]
struct VARIANT {
    vt: u16,
    reserved: [u16; 3],
    val: [u64; 2],
}

const _: () = assert!(size_of::<VARIANT>() == 24);

impl VARIANT {
    fn new(vt: u16, val: u64) -> VARIANT {
        VARIANT { vt, reserved: [0; 3], val: [val, 0] }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct UiaRect {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UiaPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
struct SimpleVtbl {
    unknown: IUnknownVtbl,
    provider_options: unsafe extern "system" fn(Unk, *mut i32) -> HRESULT,
    pattern_provider: unsafe extern "system" fn(Unk, i32, *mut Unk) -> HRESULT,
    property_value: unsafe extern "system" fn(Unk, i32, *mut VARIANT) -> HRESULT,
    host_provider: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct FragmentVtbl {
    unknown: IUnknownVtbl,
    navigate: unsafe extern "system" fn(Unk, i32, *mut Unk) -> HRESULT,
    runtime_id: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
    bounding_rectangle: unsafe extern "system" fn(Unk, *mut UiaRect) -> HRESULT,
    embedded_fragment_roots: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
    set_focus: unsafe extern "system" fn(Unk) -> HRESULT,
    fragment_root: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct FragmentRootVtbl {
    unknown: IUnknownVtbl,
    element_from_point: unsafe extern "system" fn(Unk, f64, f64, *mut Unk) -> HRESULT,
    focus: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct InvokeVtbl {
    unknown: IUnknownVtbl,
    invoke: unsafe extern "system" fn(Unk) -> HRESULT,
}

#[repr(C)]
struct ToggleVtbl {
    unknown: IUnknownVtbl,
    toggle: unsafe extern "system" fn(Unk) -> HRESULT,
    state: unsafe extern "system" fn(Unk, *mut i32) -> HRESULT,
}

#[repr(C)]
struct ValueVtbl {
    unknown: IUnknownVtbl,
    set_value: unsafe extern "system" fn(Unk, *const u16) -> HRESULT,
    value: unsafe extern "system" fn(Unk, *mut BSTR) -> HRESULT,
    read_only: unsafe extern "system" fn(Unk, *mut BOOL) -> HRESULT,
}

#[repr(C)]
struct RangeValueVtbl {
    unknown: IUnknownVtbl,
    set_value: unsafe extern "system" fn(Unk, f64) -> HRESULT,
    value: unsafe extern "system" fn(Unk, *mut f64) -> HRESULT,
    read_only: unsafe extern "system" fn(Unk, *mut BOOL) -> HRESULT,
    maximum: unsafe extern "system" fn(Unk, *mut f64) -> HRESULT,
    minimum: unsafe extern "system" fn(Unk, *mut f64) -> HRESULT,
    large_change: unsafe extern "system" fn(Unk, *mut f64) -> HRESULT,
    small_change: unsafe extern "system" fn(Unk, *mut f64) -> HRESULT,
}

#[repr(C)]
struct SelectionItemVtbl {
    unknown: IUnknownVtbl,
    select: unsafe extern "system" fn(Unk) -> HRESULT,
    add_to_selection: unsafe extern "system" fn(Unk) -> HRESULT,
    remove_from_selection: unsafe extern "system" fn(Unk) -> HRESULT,
    is_selected: unsafe extern "system" fn(Unk, *mut BOOL) -> HRESULT,
    container: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
}

#[repr(C)]
struct TextVtbl {
    unknown: IUnknownVtbl,
    selection: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
    visible_ranges: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
    range_from_child: unsafe extern "system" fn(Unk, Unk, *mut Unk) -> HRESULT,
    range_from_point: unsafe extern "system" fn(Unk, UiaPoint, *mut Unk) -> HRESULT,
    document_range: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
    supported_selection: unsafe extern "system" fn(Unk, *mut i32) -> HRESULT,
}

#[repr(C)]
struct TextRangeVtbl {
    unknown: IUnknownVtbl,
    clone: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
    compare: unsafe extern "system" fn(Unk, Unk, *mut BOOL) -> HRESULT,
    compare_endpoints: unsafe extern "system" fn(Unk, i32, Unk, i32, *mut i32) -> HRESULT,
    expand: unsafe extern "system" fn(Unk, i32) -> HRESULT,
    find_attribute: unsafe extern "system" fn(Unk, i32, VARIANT, BOOL, *mut Unk) -> HRESULT,
    find_text: unsafe extern "system" fn(Unk, BSTR, BOOL, BOOL, *mut Unk) -> HRESULT,
    attribute_value: unsafe extern "system" fn(Unk, i32, *mut VARIANT) -> HRESULT,
    bounding_rectangles: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
    enclosing_element: unsafe extern "system" fn(Unk, *mut Unk) -> HRESULT,
    text: unsafe extern "system" fn(Unk, i32, *mut BSTR) -> HRESULT,
    move_by: unsafe extern "system" fn(Unk, i32, i32, *mut i32) -> HRESULT,
    move_endpoint_by_unit: unsafe extern "system" fn(Unk, i32, i32, i32, *mut i32) -> HRESULT,
    move_endpoint_by_range: unsafe extern "system" fn(Unk, i32, Unk, i32) -> HRESULT,
    select: unsafe extern "system" fn(Unk) -> HRESULT,
    add_to_selection: unsafe extern "system" fn(Unk) -> HRESULT,
    remove_from_selection: unsafe extern "system" fn(Unk) -> HRESULT,
    scroll_into_view: unsafe extern "system" fn(Unk, BOOL) -> HRESULT,
    children: unsafe extern "system" fn(Unk, *mut SAFEARRAY) -> HRESULT,
}

#[link(name = "oleaut32")]
unsafe extern "system" {
    fn SysAllocStringLen(s: *const u16, len: u32) -> BSTR;
    fn SysFreeString(s: BSTR);
    fn SysStringLen(s: BSTR) -> u32;
    fn SafeArrayCreateVector(vt: u16, lower: i32, n: u32) -> SAFEARRAY;
    #[cfg(test)]
    fn SafeArrayDestroy(sa: SAFEARRAY) -> HRESULT;
    fn SafeArrayPutElement(sa: SAFEARRAY, index: *const i32, v: *const c_void) -> HRESULT;
}

#[link(name = "uiautomationcore")]
unsafe extern "system" {
    fn UiaReturnRawElementProvider(hwnd: HWND, wp: WPARAM, lp: LPARAM, el: Unk) -> LRESULT;
    fn UiaHostProviderFromHwnd(hwnd: HWND, out: *mut Unk) -> HRESULT;
    fn UiaRaiseAutomationEvent(el: Unk, id: i32) -> HRESULT;
    fn UiaRaiseAutomationPropertyChangedEvent(el: Unk, id: i32, old: VARIANT, new: VARIANT) -> HRESULT;
    fn UiaRaiseStructureChangedEvent(el: Unk, kind: i32, ids: *mut i32, n: i32) -> HRESULT;
    fn UiaClientsAreListening() -> BOOL;
    fn UiaGetReservedNotSupportedValue(out: *mut Unk) -> HRESULT;
}

// ---- What the app sent, and what clients asked of it ----

struct State {
    wins: Vec<(HWND, AccessTree)>,
    actions: Vec<(HWND, WidgetId, AccessAction)>,
}

static STATE: Mutex<State> = Mutex::new(State { wins: Vec::new(), actions: Vec::new() });
/// A client has asked for a window's elements.
static ASKED: AtomicBool = AtomicBool::new(false);
/// Something for the event loop: an action, or the first client.
static NEWS: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run `f` on window `hwnd`'s tree. Nothing here calls into Windows while
/// the lock is held: a call that sends the window a message would wait on
/// the app's thread, which may be waiting on the lock.
fn with_tree<R>(hwnd: HWND, f: impl FnOnce(&AccessTree) -> R) -> Option<R> {
    let s = state();
    Some(f(&s.wins.iter().find(|w| w.0 == hwnd)?.1))
}

fn with_node<R>(hwnd: HWND, id: WidgetId, f: impl FnOnce(&AccessTree, &AccessNode) -> R) -> Option<R> {
    let s = state();
    let t = &s.wins.iter().find(|w| w.0 == hwnd)?.1;
    Some(f(t, t.nodes.get(&id)?))
}

/// Queue `a` for the app and wake its event loop.
fn act(hwnd: HWND, id: WidgetId, a: AccessAction) {
    state().actions.push((hwnd, id, a));
    NEWS.store(true, Ordering::Release);
    post_message(hwnd, WM_WAKE, 0, 0);
}

/// Assistive technology is about: the app should send its trees.
pub(super) fn active() -> bool {
    // SAFETY: takes no arguments.
    ASKED.load(Ordering::Acquire) || unsafe { UiaClientsAreListening() } != 0
}

/// There is news for the event loop (once per news).
pub(super) fn pending() -> bool {
    NEWS.swap(false, Ordering::AcqRel)
}

pub(super) fn take_actions() -> Vec<PlatformEvent> {
    std::mem::take(&mut state().actions).into_iter().map(|(h, id, a)| PlatformEvent::Access(h as Handle, id, a)).collect()
}

/// Answer `WM_GETOBJECT` with the window's root element. As Microsoft
/// asks, every request is passed on: UI Automation answers those that are
/// not its own.
pub(super) fn get_object(hwnd: HWND, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if matches!(lp as i32, UIA_ROOT_OBJECT_ID | OBJID_CLIENT) && !ASKED.swap(true, Ordering::AcqRel) {
        NEWS.store(true, Ordering::Release);
    }
    let root = Element::create(hwnd, None, SIMPLE);
    // SAFETY: `root` is a live provider, of which UI Automation takes its
    // own references; ours is dropped after.
    unsafe {
        let r = UiaReturnRawElementProvider(hwnd, wp, lp, root);
        release(root);
        r
    }
}

/// Forget a window that is being destroyed, and tell UI Automation, which
/// may hold its elements.
pub(super) fn destroyed(hwnd: HWND) {
    state().wins.retain(|w| w.0 != hwnd);
    // SAFETY: these arguments ask UI Automation to drop what it holds for
    // the window.
    unsafe { UiaReturnRawElementProvider(hwnd, 0, 0, null_mut()) };
}

/// Take window `hwnd`'s new tree and tell clients what changed.
pub(super) fn update(hwnd: HWND, tree: AccessTree) {
    let events = {
        let mut s = state();
        let k = match s.wins.iter().position(|w| w.0 == hwnd) {
            Some(k) => k,
            None => {
                s.wins.push((hwnd, AccessTree::default()));
                s.wins.len() - 1
            }
        };
        let old = std::mem::replace(&mut s.wins[k].1, tree);
        diff(&old, &s.wins[k].1)
    };
    // Raised with the lock released: UI Automation calls the elements back.
    // SAFETY: takes no arguments.
    if events.is_empty() || unsafe { UiaClientsAreListening() } == 0 {
        return;
    }
    for ev in events {
        raise(hwnd, ev);
    }
}

// ---- Change events ----

#[derive(Clone, Debug, PartialEq)]
enum Val {
    Empty,
    I4(i32),
    R8(f64),
    Bool(bool),
    Str(String),
}

impl Val {
    fn variant(&self) -> VARIANT {
        match self {
            Val::Empty => VARIANT::new(VT_EMPTY, 0),
            Val::I4(v) => VARIANT::new(VT_I4, *v as u32 as u64),
            Val::R8(v) => VARIANT::new(VT_R8, v.to_bits()),
            Val::Bool(b) => VARIANT::new(VT_BOOL, if *b { 0xFFFF } else { 0 }),
            Val::Str(s) => VARIANT::new(VT_BSTR, bstr(s) as u64),
        }
    }
}

/// Free what a VARIANT made by [`Val::variant`] holds.
fn clear(v: VARIANT) {
    if v.vt == VT_BSTR {
        // SAFETY: the BSTR came from SysAllocStringLen and is not used after.
        unsafe { SysFreeString(v.val[0] as BSTR) };
    }
}

/// A change to tell clients about. `None` is the window's root element.
#[derive(Clone, Debug, PartialEq)]
enum Ev {
    Property(Option<WidgetId>, i32, Val, Val),
    Event(WidgetId, i32),
    Children(Option<WidgetId>),
}

/// What changed between a window's trees (an empty `old` before the first).
fn diff(old: &AccessTree, new: &AccessTree) -> Vec<Ev> {
    let mut out = Vec::new();
    if old.title != new.title {
        out.push(Ev::Property(None, UIA_NAME, Val::Str(old.title.clone()), Val::Str(new.title.clone())));
    }
    if old.children != new.children {
        out.push(Ev::Children(None));
    }
    for (&id, n) in &new.nodes {
        let Some(o) = old.nodes.get(&id) else { continue };
        let (oa, na) = (&o.access, &n.access);
        let mut prop = |p, a, b| out.push(Ev::Property(Some(id), p, a, b));
        if oa.name != na.name {
            prop(UIA_NAME, Val::Str(oa.name.clone()), Val::Str(na.name.clone()));
        }
        if help_text(oa) != help_text(na) {
            prop(UIA_HELP_TEXT, Val::Str(help_text(oa).into()), Val::Str(help_text(na).into()));
        }
        if oa.disabled != na.disabled {
            prop(UIA_IS_ENABLED, Val::Bool(!oa.disabled), Val::Bool(!na.disabled));
        }
        if oa.checked != na.checked {
            if na.role == Role::RadioButton {
                prop(UIA_SELECTION_ITEM_IS_SELECTED, Val::Bool(oa.checked == Some(true)), Val::Bool(na.checked == Some(true)));
            } else {
                prop(UIA_TOGGLE_STATE, Val::I4(toggle_state(oa.checked)), Val::I4(toggle_state(na.checked)));
            }
        }
        if let (Some(a), Some(b)) = (oa.value, na.value) {
            if a.value != b.value {
                prop(UIA_RANGE_VALUE_VALUE, Val::R8(a.value), Val::R8(b.value));
            }
        }
        if let (Some(a), Some(b)) = (&oa.text, &na.text) {
            if a.text != b.text {
                prop(UIA_VALUE_VALUE, Val::Str(a.text.clone()), Val::Str(b.text.clone()));
                out.push(Ev::Event(id, UIA_TEXT_CHANGED));
            }
            if (a.caret, a.anchor) != (b.caret, b.anchor) {
                out.push(Ev::Event(id, UIA_TEXT_SELECTION_CHANGED));
            }
        }
        if oa.checked != Some(true) && na.checked == Some(true) && na.role == Role::RadioButton {
            out.push(Ev::Event(id, UIA_ELEMENT_SELECTED));
        }
        if o.children != n.children {
            out.push(Ev::Children(Some(id)));
        }
    }
    // Focus last, after the content it lands in.
    let now = new.focus.filter(|_| new.active);
    if now != old.focus.filter(|_| old.active) {
        if let Some(f) = now {
            out.push(Ev::Event(f, UIA_FOCUS_CHANGED));
        }
    }
    out
}

fn raise(hwnd: HWND, ev: Ev) {
    let id = match ev {
        Ev::Property(id, ..) | Ev::Children(id) => id,
        Ev::Event(id, _) => Some(id),
    };
    let el = Element::create(hwnd, id, SIMPLE);
    // SAFETY: `el` is a live provider made here and released after; the
    // VARIANTs are passed by value and freed after.
    unsafe {
        match ev {
            Ev::Property(_, p, a, b) => {
                let (a, b) = (a.variant(), b.variant());
                UiaRaiseAutomationPropertyChangedEvent(el, p, a, b);
                clear(a);
                clear(b);
            }
            Ev::Event(_, e) => {
                UiaRaiseAutomationEvent(el, e);
            }
            Ev::Children(_) => {
                // The runtime ids are for removals only (Microsoft's
                // documentation of UiaRaiseStructureChangedEvent).
                UiaRaiseStructureChangedEvent(el, STRUCTURE_CHILDREN_INVALIDATED, null_mut(), 0);
            }
        }
        release(el);
    }
}

// ---- Values in COM's types ----

fn bstr(s: &str) -> BSTR {
    bstr_units(&s.encode_utf16().collect::<Vec<_>>())
}

fn bstr_units(u: &[u16]) -> BSTR {
    // SAFETY: `u` is live for the call, which copies it.
    unsafe { SysAllocStringLen(u.as_ptr(), u.len() as u32) }
}

/// A one-dimensional SAFEARRAY of `n` items of type `vt`, item `k` stored
/// from `item(k)` (a pointer to the value, or for objects the object).
fn array(vt: u16, n: usize, item: impl Fn(usize) -> *const c_void) -> SAFEARRAY {
    // SAFETY: plain values.
    let sa = unsafe { SafeArrayCreateVector(vt, 0, n as u32) };
    if !sa.is_null() {
        for k in 0..n {
            // SAFETY: `sa` holds `n` items of type `vt`, and `item` gives a
            // value of that type (an object gets a reference of the array's).
            unsafe { SafeArrayPutElement(sa, &(k as i32), item(k)) };
        }
    }
    sa
}

/// Give up our references to `objects`, after an array took its own.
fn objects_array(objects: &[Unk]) -> SAFEARRAY {
    let sa = array(VT_UNKNOWN, objects.len(), |k| objects[k]);
    for &o in objects {
        // SAFETY: each object was made with a reference for the caller.
        unsafe { release(o) };
    }
    sa
}

/// Write `v` to `out`.
///
/// # Safety
/// `out` is null or a place for a `T`.
unsafe fn put<T>(out: *mut T, v: T) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: as the caller vouches.
    unsafe { out.write(v) };
    S_OK
}

/// Write `r`'s value to `out`, or return its error.
///
/// # Safety
/// As for [`put`].
unsafe fn answer<T>(out: *mut T, r: Result<T, HRESULT>) -> HRESULT {
    match r {
        // SAFETY: as the caller vouches.
        Ok(v) => unsafe { put(out, v) },
        Err(hr) => hr,
    }
}

/// Window `hwnd`'s client area on screen and its pixels per logical pixel.
fn placement(hwnd: HWND) -> (Point, f32) {
    let o = client_to_screen(hwnd, POINT::default());
    let dpi = match dpi_for_window(hwnd) {
        0 => 96,
        d => d,
    };
    (Point::new(o.x as f32, o.y as f32), dpi as f32 / 96.0)
}

fn screen_rect(hwnd: HWND, r: Rect) -> UiaRect {
    let (o, s) = placement(hwnd);
    UiaRect { left: (o.x + r.x * s) as f64, top: (o.y + r.y * s) as f64, width: (r.w * s) as f64, height: (r.h * s) as f64 }
}

// ---- Elements ----

// An element answers to several interfaces: interface k is the address of
// `vtbls[k]`, and the element is found from it by stepping back k pointers.
const SIMPLE: usize = 0;
const FRAGMENT: usize = 1;
const ROOT: usize = 2;
const INVOKE: usize = 3;
const TOGGLE: usize = 4;
const VALUE: usize = 5;
const RANGE_VALUE: usize = 6;
const SELECTION_ITEM: usize = 7;
const TEXT: usize = 8;
const SLOTS: usize = 9;

const IIDS: [GUID; SLOTS] = [IID_SIMPLE, IID_FRAGMENT, IID_FRAGMENT_ROOT, IID_INVOKE, IID_TOGGLE, IID_VALUE, IID_RANGE_VALUE, IID_SELECTION_ITEM, IID_TEXT];

/// A window's root element (`id` `None`) or one of its nodes.
#[repr(C)]
struct Element {
    vtbls: [*const c_void; SLOTS],
    refs: AtomicU32,
    hwnd: HWND,
    id: Option<WidgetId>,
}

impl Element {
    /// A new element with one reference, the caller's, as interface `k`.
    fn create(hwnd: HWND, id: Option<WidgetId>, k: usize) -> Unk {
        fn v<T>(t: &'static T) -> *const c_void {
            (t as *const T).cast()
        }
        let vtbls = [v(&SIMPLE_VTBL), v(&FRAGMENT_VTBL), v(&ROOT_VTBL), v(&INVOKE_VTBL), v(&TOGGLE_VTBL), v(&VALUE_VTBL), v(&RANGE_VALUE_VTBL), v(&SELECTION_ITEM_VTBL), v(&TEXT_VTBL)];
        let e = Box::into_raw(Box::new(Element { vtbls, refs: AtomicU32::new(1), hwnd, id }));
        // SAFETY: `e` is live; interface `k` is within its vtables.
        unsafe { (&raw mut (*e).vtbls[k]).cast() }
    }

    /// This element as interface `k`, with a new reference.
    fn interface(&self, k: usize) -> Unk {
        self.refs.fetch_add(1, Ordering::AcqRel);
        (&raw const self.vtbls[k]).cast_mut().cast()
    }

    /// The element answers to interface `k`.
    fn has(&self, k: usize) -> bool {
        match (k, self.id) {
            (SIMPLE | FRAGMENT, _) => true,
            (ROOT, id) => id.is_none(),
            (_, None) => false,
            (_, Some(id)) => with_node(self.hwnd, id, |_, n| has_pattern(&n.access, k)).unwrap_or(false),
        }
    }

    /// Run `f` on the element's node and its tree.
    fn read<R>(&self, f: impl FnOnce(&AccessTree, &AccessNode) -> R) -> Result<R, HRESULT> {
        self.id.and_then(|id| with_node(self.hwnd, id, f)).ok_or(UIA_E_ELEMENTNOTAVAILABLE)
    }

    /// Ask the app to do `a` to the element's node, unless it is disabled.
    fn act(&self, a: AccessAction) -> HRESULT {
        match (self.id, self.read(|_, n| n.access.disabled)) {
            (_, Err(hr)) => hr,
            (_, Ok(true)) => UIA_E_ELEMENTNOTENABLED,
            (Some(id), Ok(false)) => {
                act(self.hwnd, id, a);
                S_OK
            }
            (None, _) => UIA_E_INVALIDOPERATION,
        }
    }
}

fn has_pattern(a: &Access, k: usize) -> bool {
    match k {
        INVOKE => a.role == Role::Button,
        TOGGLE => matches!(a.role, Role::CheckBox | Role::Switch),
        SELECTION_ITEM => a.role == Role::RadioButton,
        RANGE_VALUE => matches!(a.role, Role::Slider | Role::ProgressBar) && a.value.is_some(),
        VALUE => a.role == Role::TextInput && a.text.is_some(),
        TEXT => a.text.is_some(),
        _ => false,
    }
}

fn control_type(role: Role) -> i32 {
    match role {
        Role::None | Role::ScrollArea => UIA_PANE,
        Role::Label => UIA_TEXT,
        // A button that toggles, as WinUI's toggle switch is.
        Role::Button | Role::Switch => UIA_BUTTON,
        Role::CheckBox => UIA_CHECK_BOX,
        Role::RadioButton => UIA_RADIO_BUTTON,
        Role::Slider => UIA_SLIDER,
        Role::ProgressBar => UIA_PROGRESS_BAR,
        Role::TextInput => UIA_EDIT,
        Role::List => UIA_LIST,
        Role::Image => UIA_IMAGE,
        Role::Separator => UIA_SEPARATOR,
    }
}

/// The description, or a text field's placeholder: Microsoft's documentation
/// of the HelpText property names placeholder text as one (and not as the
/// name).
fn help_text(a: &Access) -> &str {
    match &a.text {
        Some(t) if a.description.is_empty() => &t.placeholder,
        _ => &a.description,
    }
}

/// ToggleState: off, on, or neither.
fn toggle_state(checked: Option<bool>) -> i32 {
    match checked {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    }
}

/// The element whose interface `K` is `this`.
///
/// # Safety
/// `this` is interface `K` of a live element.
unsafe fn el<'a, const K: usize>(this: Unk) -> &'a Element {
    // SAFETY: interface K is the address of `vtbls[K]`, K pointers into the
    // element.
    unsafe { &*this.cast::<*const c_void>().sub(K).cast::<Element>() }
}

unsafe extern "system" fn el_query<const K: usize>(this: Unk, iid: *const GUID, out: *mut Unk) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM calls with `this` interface K of an element, a valid IID
    // and a place for the answer.
    unsafe {
        let e = el::<K>(this);
        let k = if *iid == IID_IUNKNOWN { Some(SIMPLE) } else { IIDS.iter().position(|x| *x == *iid).filter(|&k| e.has(k)) };
        put(out, k.map_or(null_mut(), |k| e.interface(k)));
        if k.is_some() { S_OK } else { E_NOINTERFACE }
    }
}

unsafe extern "system" fn el_add_ref<const K: usize>(this: Unk) -> u32 {
    // SAFETY: COM calls with `this` interface K of a live element.
    unsafe { el::<K>(this) }.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn el_release<const K: usize>(this: Unk) -> u32 {
    // SAFETY: COM calls with `this` interface K of an element it holds a
    // reference to.
    let e = unsafe { el::<K>(this) };
    let left = e.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: that was the last reference; `create` made the box.
        drop(unsafe { Box::from_raw((e as *const Element).cast_mut()) });
    }
    left
}

const fn unknown<const K: usize>() -> IUnknownVtbl {
    IUnknownVtbl { query_interface: el_query::<K>, add_ref: el_add_ref::<K>, release: el_release::<K> }
}

// IRawElementProviderSimple

static SIMPLE_VTBL: SimpleVtbl = SimpleVtbl { unknown: unknown::<SIMPLE>(), provider_options, pattern_provider, property_value, host_provider };

unsafe extern "system" fn provider_options(_this: Unk, out: *mut i32) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, PROVIDER_OPTIONS_SERVER_SIDE) }
}

unsafe extern "system" fn pattern_provider(this: Unk, pattern: i32, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's IRawElementProviderSimple.
    let e = unsafe { el::<SIMPLE>(this) };
    let k = match pattern {
        UIA_INVOKE_PATTERN => INVOKE,
        UIA_TOGGLE_PATTERN => TOGGLE,
        UIA_VALUE_PATTERN => VALUE,
        UIA_RANGE_VALUE_PATTERN => RANGE_VALUE,
        UIA_SELECTION_ITEM_PATTERN => SELECTION_ITEM,
        UIA_TEXT_PATTERN => TEXT,
        _ => SIMPLE,
    };
    let p = if k != SIMPLE && e.has(k) { e.interface(k) } else { null_mut() };
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, p) }
}

unsafe extern "system" fn property_value(this: Unk, prop: i32, out: *mut VARIANT) -> HRESULT {
    // SAFETY: COM calls with `this` the element's IRawElementProviderSimple.
    let e = unsafe { el::<SIMPLE>(this) };
    let v = match e.id {
        // Before the first tree the window's own properties stand.
        None => Ok(with_tree(e.hwnd, |t| match prop {
            UIA_NAME if !t.title.is_empty() => Val::Str(t.title.clone()),
            UIA_FRAMEWORK_ID => Val::Str("wisp".into()),
            _ => Val::Empty,
        })
        .unwrap_or(Val::Empty)),
        Some(id) => e.read(|t, n| node_property(t, id, n, prop)),
    };
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, v.map(|v| v.variant())) }
}

fn node_property(t: &AccessTree, id: WidgetId, n: &AccessNode, prop: i32) -> Val {
    let a = &n.access;
    match prop {
        UIA_CONTROL_TYPE => Val::I4(control_type(a.role)),
        UIA_NAME if !a.name.is_empty() => Val::Str(a.name.clone()),
        UIA_HELP_TEXT if !help_text(a).is_empty() => Val::Str(help_text(a).into()),
        UIA_IS_ENABLED => Val::Bool(!a.disabled),
        UIA_IS_KEYBOARD_FOCUSABLE => Val::Bool(n.focusable),
        UIA_HAS_KEYBOARD_FOCUS => Val::Bool(t.active && t.focus == Some(id)),
        UIA_IS_PASSWORD => Val::Bool(a.text.as_ref().is_some_and(|t| t.password)),
        UIA_FRAMEWORK_ID => Val::Str("wisp".into()),
        _ => Val::Empty,
    }
}

unsafe extern "system" fn host_provider(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's IRawElementProviderSimple,
    // and a place for the answer.
    unsafe {
        let e = el::<SIMPLE>(this);
        put(out, null_mut());
        // The window itself is the root's host; nodes have none.
        if e.id.is_none() && !out.is_null() { UiaHostProviderFromHwnd(e.hwnd, out) } else { S_OK }
    }
}

// IRawElementProviderFragment

static FRAGMENT_VTBL: FragmentVtbl =
    FragmentVtbl { unknown: unknown::<FRAGMENT>(), navigate, runtime_id, bounding_rectangle, embedded_fragment_roots, set_focus, fragment_root };

unsafe extern "system" fn navigate(this: Unk, dir: i32, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's fragment interface.
    let e = unsafe { el::<FRAGMENT>(this) };
    let first_last = |c: &[WidgetId]| match dir {
        NAVIGATE_FIRST_CHILD => c.first().copied(),
        NAVIGATE_LAST_CHILD => c.last().copied(),
        _ => None,
    };
    // `Some(None)` is the root.
    let to = match e.id {
        None => Ok(with_tree(e.hwnd, |t| first_last(&t.children).map(Some)).flatten()),
        Some(id) => e.read(|t, n| {
            let siblings = n.parent.and_then(|p| t.nodes.get(&p)).map_or(&t.children, |p| &p.children);
            let k = siblings.iter().position(|&c| c == id);
            match dir {
                NAVIGATE_PARENT => Some(n.parent),
                NAVIGATE_NEXT_SIBLING => k.and_then(|k| siblings.get(k + 1)).map(|&c| Some(c)),
                NAVIGATE_PREVIOUS_SIBLING => k.and_then(|k| k.checked_sub(1)).map(|k| Some(siblings[k])),
                _ => first_last(&n.children).map(Some),
            }
        }),
    };
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, to.map(|to| to.map_or(null_mut(), |id| Element::create(e.hwnd, id, FRAGMENT)))) }
}

unsafe extern "system" fn runtime_id(this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM calls with `this` the element's fragment interface.
    let e = unsafe { el::<FRAGMENT>(this) };
    // The root's comes from its window. A node's is the window's with the
    // node's id appended.
    let ids = e.id.map(|id| [UIA_APPEND_RUNTIME_ID, id as i32, (id >> 32) as i32]);
    let sa = ids.map_or(null_mut(), |ids| array(VT_I4, ids.len(), |k| (&raw const ids[k]).cast()));
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, sa) }
}

unsafe extern "system" fn bounding_rectangle(this: Unk, out: *mut UiaRect) -> HRESULT {
    // SAFETY: COM calls with `this` the element's fragment interface.
    let e = unsafe { el::<FRAGMENT>(this) };
    let r = match e.id {
        None => {
            let (o, _) = placement(e.hwnd);
            let c = client_rect(e.hwnd);
            Ok(UiaRect { left: o.x as f64, top: o.y as f64, width: c.right as f64, height: c.bottom as f64 })
        }
        Some(_) => e.read(|_, n| n.bounds).map(|b| screen_rect(e.hwnd, b)),
    };
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, r) }
}

unsafe extern "system" fn embedded_fragment_roots(_this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, null_mut()) }
}

unsafe extern "system" fn set_focus(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's fragment interface.
    let e = unsafe { el::<FRAGMENT>(this) };
    if e.id.is_none() { S_OK } else { e.act(AccessAction::Focus) }
}

unsafe extern "system" fn fragment_root(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's fragment interface, and a
    // place for the answer.
    unsafe { put(out, Element::create(el::<FRAGMENT>(this).hwnd, None, ROOT)) }
}

// IRawElementProviderFragmentRoot

static ROOT_VTBL: FragmentRootVtbl = FragmentRootVtbl { unknown: unknown::<ROOT>(), element_from_point, focus };

unsafe extern "system" fn element_from_point(this: Unk, x: f64, y: f64, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the root's fragment root interface.
    let e = unsafe { el::<ROOT>(this) };
    let (o, s) = placement(e.hwnd);
    let p = Point::new((x as f32 - o.x) / s, (y as f32 - o.y) / s);
    let id = with_tree(e.hwnd, |t| t.node_at(p)).flatten();
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, id.map_or(null_mut(), |id| Element::create(e.hwnd, Some(id), FRAGMENT))) }
}

unsafe extern "system" fn focus(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the root's fragment root interface.
    let e = unsafe { el::<ROOT>(this) };
    let id = with_tree(e.hwnd, |t| t.focus).flatten();
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, id.map_or(null_mut(), |id| Element::create(e.hwnd, Some(id), FRAGMENT))) }
}

// IInvokeProvider, IToggleProvider, ISelectionItemProvider

static INVOKE_VTBL: InvokeVtbl = InvokeVtbl { unknown: unknown::<INVOKE>(), invoke };

unsafe extern "system" fn invoke(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's invoke interface.
    unsafe { el::<INVOKE>(this) }.act(AccessAction::Click)
}

static TOGGLE_VTBL: ToggleVtbl = ToggleVtbl { unknown: unknown::<TOGGLE>(), toggle, state: toggle_state_of };

unsafe extern "system" fn toggle(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's toggle interface.
    unsafe { el::<TOGGLE>(this) }.act(AccessAction::Click)
}

unsafe extern "system" fn toggle_state_of(this: Unk, out: *mut i32) -> HRESULT {
    // SAFETY: COM calls with `this` the element's toggle interface, and a
    // place for the answer.
    unsafe { answer(out, el::<TOGGLE>(this).read(|_, n| toggle_state(n.access.checked))) }
}

static SELECTION_ITEM_VTBL: SelectionItemVtbl = SelectionItemVtbl {
    unknown: unknown::<SELECTION_ITEM>(),
    select: select_item,
    add_to_selection: select_item,
    remove_from_selection: unselect_item,
    is_selected,
    container: selection_container,
};

/// A radio button is selected by pressing it, unless it is already.
unsafe extern "system" fn select_item(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's selection item interface.
    let e = unsafe { el::<SELECTION_ITEM>(this) };
    match e.read(|_, n| n.access.checked == Some(true)) {
        Ok(false) => e.act(AccessAction::Click),
        Ok(true) => S_OK,
        Err(hr) => hr,
    }
}

/// A radio button is unselected only by selecting another.
unsafe extern "system" fn unselect_item(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's selection item interface.
    match unsafe { el::<SELECTION_ITEM>(this) }.read(|_, n| n.access.checked == Some(true)) {
        Ok(true) => UIA_E_INVALIDOPERATION,
        Ok(false) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "system" fn is_selected(this: Unk, out: *mut BOOL) -> HRESULT {
    // SAFETY: COM calls with `this` the element's selection item interface,
    // and a place for the answer.
    unsafe { answer(out, el::<SELECTION_ITEM>(this).read(|_, n| (n.access.checked == Some(true)) as BOOL)) }
}

unsafe extern "system" fn selection_container(_this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, null_mut()) }
}

// IValueProvider (text fields)

static VALUE_VTBL: ValueVtbl = ValueVtbl { unknown: unknown::<VALUE>(), set_value: set_text, value: text_value, read_only: text_read_only };

unsafe extern "system" fn set_text(_this: Unk, _text: *const u16) -> HRESULT {
    UIA_E_NOTSUPPORTED
}

unsafe extern "system" fn text_value(this: Unk, out: *mut BSTR) -> HRESULT {
    // SAFETY: COM calls with `this` the element's value interface.
    let e = unsafe { el::<VALUE>(this) };
    let text = e.read(|_, n| n.access.text.as_ref().map(|t| t.text.clone()).unwrap_or_default());
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, text.map(|t| bstr(&t))) }
}

unsafe extern "system" fn text_read_only(this: Unk, out: *mut BOOL) -> HRESULT {
    // SAFETY: COM calls with `this` the element's value interface, and a
    // place for the answer.
    unsafe { answer(out, el::<VALUE>(this).read(|_, n| (n.access.disabled || !n.access.text.as_ref().is_some_and(|t| t.editable)) as BOOL)) }
}

// IRangeValueProvider (sliders, progress bars)

static RANGE_VALUE_VTBL: RangeValueVtbl = RangeValueVtbl {
    unknown: unknown::<RANGE_VALUE>(),
    set_value: set_range,
    value: range_value,
    read_only: range_read_only,
    maximum: range_max,
    minimum: range_min,
    large_change: range_large,
    small_change: range_small,
};

unsafe extern "system" fn set_range(this: Unk, v: f64) -> HRESULT {
    // SAFETY: COM calls with `this` the element's range value interface.
    let e = unsafe { el::<RANGE_VALUE>(this) };
    match e.read(|_, n| (n.access.role, n.access.value)) {
        Ok((Role::Slider, Some(r))) if (r.min..=r.max).contains(&v) => e.act(AccessAction::SetValue(v)),
        Ok((Role::Slider, _)) => E_INVALIDARG,
        Ok(_) => UIA_E_INVALIDOPERATION,
        Err(hr) => hr,
    }
}

/// Answer with `f` of the element's range.
///
/// # Safety
/// `this` is an element's range value interface; `out` a place for a value.
unsafe fn range_get(this: Unk, out: *mut f64, f: impl Fn(crate::ui::access::Range) -> f64) -> HRESULT {
    // SAFETY: as the caller vouches.
    unsafe { answer(out, el::<RANGE_VALUE>(this).read(|_, n| n.access.value.map_or(0.0, &f))) }
}

unsafe extern "system" fn range_value(this: Unk, out: *mut f64) -> HRESULT {
    // SAFETY: COM calls with `this` the element's range value interface, and
    // a place for the answer.
    unsafe { range_get(this, out, |r| r.value) }
}

unsafe extern "system" fn range_max(this: Unk, out: *mut f64) -> HRESULT {
    // SAFETY: as in `range_value`.
    unsafe { range_get(this, out, |r| r.max) }
}

unsafe extern "system" fn range_min(this: Unk, out: *mut f64) -> HRESULT {
    // SAFETY: as in `range_value`.
    unsafe { range_get(this, out, |r| r.min) }
}

/// A tenth of the range.
unsafe extern "system" fn range_large(this: Unk, out: *mut f64) -> HRESULT {
    // SAFETY: as in `range_value`.
    unsafe { range_get(this, out, |r| (r.max - r.min) / 10.0) }
}

/// The step, or a hundredth of a continuous range.
unsafe extern "system" fn range_small(this: Unk, out: *mut f64) -> HRESULT {
    // SAFETY: as in `range_value`.
    unsafe { range_get(this, out, |r| if r.step > 0.0 { r.step } else { (r.max - r.min) / 100.0 }) }
}

unsafe extern "system" fn range_read_only(this: Unk, out: *mut BOOL) -> HRESULT {
    // SAFETY: COM calls with `this` the element's range value interface, and
    // a place for the answer.
    unsafe { answer(out, el::<RANGE_VALUE>(this).read(|_, n| (n.access.disabled || n.access.role != Role::Slider) as BOOL)) }
}

// ITextProvider

static TEXT_VTBL: TextVtbl = TextVtbl {
    unknown: unknown::<TEXT>(),
    selection: text_selection,
    visible_ranges: text_visible,
    range_from_child,
    range_from_point,
    document_range,
    supported_selection,
};

/// A range of the element's text, `f` giving its ends from the text's
/// length, caret and anchor.
fn text_range(e: &Element, f: impl FnOnce(usize, usize, usize) -> (usize, usize)) -> Result<Unk, HRESULT> {
    let ends = e.read(|_, n| n.access.text.as_ref().map(|t| f(t.text.chars().count(), t.caret, t.anchor)))?;
    match (e.id, ends) {
        (Some(id), Some((s, end))) => Ok(TextRange::create(e.hwnd, id, s, end)),
        _ => Err(UIA_E_ELEMENTNOTAVAILABLE),
    }
}

unsafe extern "system" fn text_selection(this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM calls with `this` the element's text interface.
    let e = unsafe { el::<TEXT>(this) };
    // With nothing selected, the caret is an empty selection.
    let r = text_range(e, |_, c, a| (c.min(a), c.max(a)));
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, r.map(|r| objects_array(&[r]))) }
}

unsafe extern "system" fn text_visible(this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM calls with `this` the element's text interface.
    let r = text_range(unsafe { el::<TEXT>(this) }, |len, _, _| (0, len));
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, r.map(|r| objects_array(&[r]))) }
}

unsafe extern "system" fn range_from_child(_this: Unk, _child: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, null_mut()) };
    E_INVALIDARG
}

unsafe extern "system" fn range_from_point(_this: Unk, _p: UiaPoint, out: *mut Unk) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, null_mut()) };
    E_NOTIMPL
}

unsafe extern "system" fn document_range(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` the element's text interface.
    let r = text_range(unsafe { el::<TEXT>(this) }, |len, _, _| (0, len));
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, r) }
}

unsafe extern "system" fn supported_selection(_this: Unk, out: *mut i32) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, SUPPORTED_TEXT_SELECTION_SINGLE) }
}

// ---- Text ranges ----

/// A node's text, as text ranges move through it.
struct Text {
    chars: Vec<char>,
    lines: Vec<usize>,
    editable: bool,
    input: bool,
}

/// UI Automation's TextUnit; `None` is the whole text (its Format, Page and
/// Document units: the text has one format and one page).
fn unit_of(u: i32) -> Option<TextUnit> {
    match u {
        0 => Some(TextUnit::Char),
        2 => Some(TextUnit::Word),
        3 => Some(TextUnit::Line),
        4 => Some(TextUnit::Paragraph),
        _ => None,
    }
}

impl Text {
    fn len(&self) -> usize {
        self.chars.len()
    }

    /// The unit around `o`.
    fn unit(&self, u: Option<TextUnit>, o: usize) -> (usize, usize) {
        u.map_or((0, self.len()), |u| text_unit(&self.chars, &self.lines, u, o))
    }

    fn next(&self, u: Option<TextUnit>, o: usize) -> usize {
        let e = self.unit(u, o).1;
        if e > o { e } else { self.len() }
    }

    fn prev(&self, u: Option<TextUnit>, o: usize) -> usize {
        match self.unit(u, o).0 {
            _ if o == 0 => 0,
            s if s < o => s,
            _ => self.unit(u, o - 1).0,
        }
    }

    /// Step from `o` across up to `count` unit boundaries (back for a
    /// negative count), short of the end when `short`. Returns where it
    /// stopped and how many it crossed.
    fn step(&self, u: Option<TextUnit>, mut o: usize, count: i32, short: bool) -> (usize, i32) {
        let mut moved = 0;
        while moved != count {
            let n = if count > 0 { self.next(u, o) } else { self.prev(u, o) };
            if n == o || (short && n == self.len()) {
                break;
            }
            o = n;
            moved += count.signum();
        }
        (o, moved)
    }

    /// `ITextRangeProvider::Move`: the range `(s, e)` moved by `count` units.
    /// An empty range stays empty; another becomes the unit it lands on.
    fn move_range(&self, u: Option<TextUnit>, s: usize, e: usize, count: i32) -> ((usize, usize), i32) {
        if s == e {
            let (o, moved) = self.step(u, s, count, false);
            return ((o, o), moved);
        }
        let start = self.unit(u, s).0;
        let (o, moved) = self.step(u, start, count, count > 0);
        if moved == 0 { ((s, e), 0) } else { ((o, self.next(u, o)), moved) }
    }

    /// `ITextRangeProvider::FindText`: where `needle` is within `(s, e)`.
    fn find(&self, s: usize, e: usize, needle: &[char], back: bool, fold: bool) -> Option<usize> {
        let eq = |a: char, b: char| if fold { a.to_lowercase().eq(b.to_lowercase()) } else { a == b };
        let hay = &self.chars[s..e];
        if needle.is_empty() || needle.len() > hay.len() {
            return None;
        }
        let mut at = (0..=hay.len() - needle.len()).filter(|&k| needle.iter().enumerate().all(|(j, &c)| eq(hay[k + j], c)));
        if back { at.next_back() } else { at.next() }.map(|k| s + k)
    }
}

struct TextRange {
    hwnd: HWND,
    id: WidgetId,
    ends: Mutex<(usize, usize)>,
}

impl Interfaces for TextRange {
    const IIDS: &'static [GUID] = &[IID_TEXT_RANGE];
}

impl TextRange {
    fn create(hwnd: HWND, id: WidgetId, s: usize, e: usize) -> Unk {
        Obj::create(&TEXT_RANGE_VTBL, TextRange { hwnd, id, ends: Mutex::new((s, e)) })
    }

    /// The node's text now, and the range's ends within it.
    fn get(&self) -> Result<(Text, usize, usize), HRESULT> {
        let t = with_node(self.hwnd, self.id, |_, n| {
            n.access.text.as_ref().map(|t| Text { chars: t.text.chars().collect(), lines: t.line_starts.clone(), editable: t.editable, input: n.access.role == Role::TextInput })
        });
        let t = t.flatten().ok_or(UIA_E_ELEMENTNOTAVAILABLE)?;
        let (s, e) = *self.ends.lock().unwrap_or_else(PoisonError::into_inner);
        let (s, e) = (s.min(t.len()), e.min(t.len()));
        Ok((t, s, e))
    }

    fn set(&self, s: usize, e: usize) {
        *self.ends.lock().unwrap_or_else(PoisonError::into_inner) = (s, e);
    }
}

/// The range a call is made on.
///
/// # Safety
/// `this` is a live text range.
unsafe fn range<'a>(this: Unk) -> &'a TextRange {
    // SAFETY: as the caller vouches.
    unsafe { &Obj::<TextRange>::get(this).data }
}

/// A range passed in, if it is one of these.
///
/// # Safety
/// `p` is null or a live COM object.
unsafe fn our_range<'a>(p: Unk) -> Option<&'a TextRange> {
    // SAFETY: a COM object starts with its vtable; only one with this
    // module's text range vtable is a TextRange.
    unsafe { (!p.is_null() && *p.cast::<*const TextRangeVtbl>() == &raw const TEXT_RANGE_VTBL).then(|| range(p)) }
}

/// A range's start and end.
type Ends = (usize, usize);

/// The two ranges' text and the ends of both, when they are of the same node.
fn pair(a: &TextRange, b: Option<&TextRange>) -> Result<(Text, Ends, Ends), HRESULT> {
    let b = b.filter(|b| (b.hwnd, b.id) == (a.hwnd, a.id)).ok_or(E_INVALIDARG)?;
    let (t, s, e) = a.get()?;
    let (_, bs, be) = b.get()?;
    Ok((t, (s, e), (bs, be)))
}

static TEXT_RANGE_VTBL: TextRangeVtbl = TextRangeVtbl {
    unknown: IUnknownVtbl { query_interface: query_interface::<TextRange>, add_ref: add_ref_obj::<TextRange>, release: release_obj::<TextRange> },
    clone: range_clone,
    compare: range_compare,
    compare_endpoints: range_compare_endpoints,
    expand: range_expand,
    find_attribute: range_find_attribute,
    find_text: range_find_text,
    attribute_value: range_attribute_value,
    bounding_rectangles: range_bounds,
    enclosing_element: range_element,
    text: range_text,
    move_by: range_move,
    move_endpoint_by_unit: range_move_endpoint,
    move_endpoint_by_range: range_move_endpoint_to,
    select: range_select,
    add_to_selection: range_no_selection,
    remove_from_selection: range_no_selection,
    scroll_into_view: range_scroll,
    children: range_children,
};

unsafe extern "system" fn range_clone(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let ends = *r.ends.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, TextRange::create(r.hwnd, r.id, ends.0, ends.1)) }
}

unsafe extern "system" fn range_compare(this: Unk, other: Unk, out: *mut BOOL) -> HRESULT {
    // SAFETY: COM calls with `this` a text range and `other` an object.
    let same = unsafe { pair(range(this), our_range(other)) }.map(|(_, a, b)| (a == b) as BOOL);
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, same.or(Ok(0))) }
}

unsafe extern "system" fn range_compare_endpoints(this: Unk, ep: i32, other: Unk, other_ep: i32, out: *mut i32) -> HRESULT {
    let pick = |(s, e): (usize, usize), ep: i32| (if ep == ENDPOINT_START { s } else { e }) as i64;
    // SAFETY: COM calls with `this` a text range and `other` an object.
    let order = unsafe { pair(range(this), our_range(other)) }.map(|(_, a, b)| (pick(a, ep) - pick(b, other_ep)).clamp(-1, 1) as i32);
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, order) }
}

unsafe extern "system" fn range_expand(this: Unk, unit: i32) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    match r.get() {
        Ok((t, s, _)) => {
            let (s, e) = t.unit(unit_of(unit), s);
            r.set(s, e);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// The text has the same attributes throughout: no range differs.
unsafe extern "system" fn range_find_attribute(_this: Unk, _attr: i32, _v: VARIANT, _back: BOOL, out: *mut Unk) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, null_mut()) }
}

unsafe extern "system" fn range_find_text(this: Unk, text: BSTR, back: BOOL, fold: BOOL, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` a text range and `text` a BSTR or null,
    // whose length SysStringLen gives.
    let (r, needle) = unsafe {
        let n = if text.is_null() { 0 } else { SysStringLen(text) as usize };
        (range(this), if n == 0 { Vec::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(text, n)).chars().collect::<Vec<_>>() })
    };
    let found = r.get().map(|(t, s, e)| t.find(s, e, &needle, back != 0, fold != 0).map_or(null_mut(), |k| TextRange::create(r.hwnd, r.id, k, k + needle.len())));
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, found) }
}

unsafe extern "system" fn range_attribute_value(this: Unk, attr: i32, out: *mut VARIANT) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let v = r.get().map(|(t, ..)| {
        if attr == UIA_IS_READ_ONLY_ATTRIBUTE {
            Val::Bool(!t.editable).variant()
        } else {
            let mut unk = null_mut();
            // SAFETY: `unk` is a place for the reserved object, whose
            // reference the VARIANT passes on.
            unsafe { UiaGetReservedNotSupportedValue(&mut unk) };
            VARIANT::new(VT_UNKNOWN, unk as u64)
        }
    });
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, v) }
}

/// The field's bounds stand for the range's: the tree has no glyph positions.
unsafe extern "system" fn range_bounds(this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let b = with_node(r.hwnd, r.id, |_, n| n.bounds).map(|b| screen_rect(r.hwnd, b)).ok_or(UIA_E_ELEMENTNOTAVAILABLE);
    let sa = b.map(|b| {
        let v = [b.left, b.top, b.width, b.height];
        array(VT_R8, v.len(), |k| (&raw const v[k]).cast())
    });
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, sa) }
}

unsafe extern "system" fn range_element(this: Unk, out: *mut Unk) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, Element::create(r.hwnd, Some(r.id), SIMPLE)) }
}

unsafe extern "system" fn range_text(this: Unk, max: i32, out: *mut BSTR) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let text = r.get().map(|(t, s, e)| {
        let mut u: Vec<u16> = t.chars[s..e].iter().collect::<String>().encode_utf16().collect();
        if let Ok(max) = usize::try_from(max) {
            u.truncate(max);
            // Not half a character.
            if u.last().is_some_and(|&c| (0xD800..0xDC00).contains(&c)) {
                u.pop();
            }
        }
        bstr_units(&u)
    });
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, text) }
}

unsafe extern "system" fn range_move(this: Unk, unit: i32, count: i32, out: *mut i32) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let moved = r.get().map(|(t, s, e)| {
        let ((s, e), moved) = t.move_range(unit_of(unit), s, e, count);
        r.set(s, e);
        moved
    });
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, moved) }
}

unsafe extern "system" fn range_move_endpoint(this: Unk, ep: i32, unit: i32, count: i32, out: *mut i32) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    let moved = r.get().map(|(t, s, e)| {
        let (o, moved) = t.step(unit_of(unit), if ep == ENDPOINT_START { s } else { e }, count, false);
        // An end that passes the other takes it along.
        if ep == ENDPOINT_START { r.set(o, e.max(o)) } else { r.set(s.min(o), o) }
        moved
    });
    // SAFETY: COM passes a place for the answer.
    unsafe { answer(out, moved) }
}

unsafe extern "system" fn range_move_endpoint_to(this: Unk, ep: i32, other: Unk, other_ep: i32) -> HRESULT {
    // SAFETY: COM calls with `this` a text range and `other` an object.
    let r = unsafe { range(this) };
    // SAFETY: as above.
    match pair(r, unsafe { our_range(other) }) {
        Ok((_, (s, e), (bs, be))) => {
            let o = if other_ep == ENDPOINT_START { bs } else { be };
            if ep == ENDPOINT_START { r.set(o, e.max(o)) } else { r.set(s.min(o), o) }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "system" fn range_select(this: Unk) -> HRESULT {
    // SAFETY: COM calls with `this` a text range.
    let r = unsafe { range(this) };
    match r.get() {
        Ok((t, s, e)) if t.input => {
            act(r.hwnd, r.id, AccessAction::SetSelection { anchor: s, caret: e });
            S_OK
        }
        Ok(_) => UIA_E_INVALIDOPERATION,
        Err(hr) => hr,
    }
}

/// One selection only.
unsafe extern "system" fn range_no_selection(_this: Unk) -> HRESULT {
    UIA_E_INVALIDOPERATION
}

unsafe extern "system" fn range_scroll(_this: Unk, _top: BOOL) -> HRESULT {
    S_OK
}

unsafe extern "system" fn range_children(_this: Unk, out: *mut SAFEARRAY) -> HRESULT {
    // SAFETY: COM passes a place for the answer.
    unsafe { put(out, objects_array(&[])) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::access::{Range, TextState};

    fn text(s: &str) -> Text {
        Text { chars: s.chars().collect(), lines: Vec::new(), editable: true, input: true }
    }

    #[test]
    fn ranges_move_by_units() {
        let t = text("ab cd. ef");
        let w = Some(TextUnit::Word);
        assert_eq!((t.next(w, 0), t.next(w, 4), t.next(w, 9)), (3, 7, 9));
        assert_eq!((t.prev(w, 0), t.prev(w, 4), t.prev(w, 3), t.prev(w, 9)), (0, 3, 0, 7));
        assert_eq!(t.step(None, 4, 5, false), (9, 1));
        assert_eq!(t.step(Some(TextUnit::Char), 1, -3, false), (0, -1));
        // An empty range moves as a point; a word moves to the next word.
        assert_eq!(t.move_range(w, 4, 4, 1), ((7, 7), 1));
        assert_eq!(t.move_range(w, 0, 3, 1), ((3, 7), 1));
        // A word never lands on the end, after the last word.
        assert_eq!(t.move_range(w, 0, 3, 5), ((7, 9), 2));
        assert_eq!(t.move_range(w, 7, 9, 1), ((7, 9), 0));
        assert_eq!(t.move_range(w, 4, 5, -1), ((0, 3), -1));
        assert_eq!(t.find(0, 9, &['C', 'D'], false, true), Some(3));
        assert_eq!(t.find(0, 9, &['C', 'D'], false, false), None);
        assert_eq!(t.find(4, 9, &['d'], true, false), Some(4));
    }

    fn node(access: Access, parent: Option<WidgetId>, children: Vec<WidgetId>, x: f32) -> AccessNode {
        AccessNode { access, parent, children, bounds: Rect::new(x, 10.0, 40.0, 20.0), focusable: true }
    }

    /// A button, a check box, a slider and a text field in a scroll area.
    fn tree() -> AccessTree {
        let check = Access { checked: Some(false), ..Access::new(Role::CheckBox).name("Wrap") };
        let slider = Access { value: Some(Range { value: 5.0, min: 0.0, max: 10.0, step: 1.0 }), ..Access::new(Role::Slider) };
        let text = TextState { text: "Hello world".into(), caret: 2, anchor: 2, editable: true, placeholder: "Greeting".into(), ..Default::default() };
        let field = Access { text: Some(text), ..Access::new(Role::TextInput) };
        let nodes = [
            (1, node(Access::new(Role::Button).name("OK"), None, vec![], 0.0)),
            (2, node(check, None, vec![], 50.0)),
            (5, node(Access::new(Role::ScrollArea), None, vec![3, 4], 100.0)),
            (3, node(slider, Some(5), vec![], 100.0)),
            (4, node(field, Some(5), vec![], 150.0)),
        ];
        AccessTree { title: "Test".into(), active: true, focus: Some(1), children: vec![1, 2, 5], nodes: nodes.into_iter().collect(), ..Default::default() }
    }

    fn read_bstr(b: BSTR) -> String {
        assert!(!b.is_null());
        // SAFETY: `b` is a BSTR the caller owns, freed here.
        unsafe {
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(b, SysStringLen(b) as usize));
            SysFreeString(b);
            s
        }
    }

    // A successful COM call can still have an optional result. Require a
    // populated interface slot before using it or releasing its reference.
    fn interface(p: Unk) -> Unk {
        std::ptr::NonNull::new(p).expect("missing COM interface").as_ptr()
    }

    // The calls below go through the vtables, as UI Automation makes them.
    // SAFETY (for each unsafe block in this test): every object is live and
    // of the interface its vtable is read as, and every out pointer is a
    // place for the answer.
    #[test]
    #[allow(clippy::undocumented_unsafe_blocks)]
    fn elements_answer_through_their_vtables() {
        let h: HWND = 0x7001;
        update(h, tree());
        let root = Element::create(h, None, SIMPLE);
        let mut p = null_mut();
        let qi = |o: Unk, iid: &GUID, p: &mut Unk| unsafe { (vtbl::<IUnknownVtbl>(o).query_interface)(o, iid, p) };
        assert_eq!(qi(root, &IID_FRAGMENT_ROOT, &mut p), S_OK);
        unsafe { release(interface(p)) };
        assert_eq!(qi(root, &IID_INVOKE, &mut p), E_NOINTERFACE);
        assert!(p.is_null());
        assert_eq!(qi(root, &IID_FRAGMENT, &mut p), S_OK);
        let frag = interface(p);
        let try_nav = |o: Unk, dir: i32| {
            let mut p = null_mut();
            assert_eq!(unsafe { (vtbl::<FragmentVtbl>(o).navigate)(o, dir, &mut p) }, S_OK);
            p
        };
        let nav = |o, dir| {
            let p = try_nav(o, dir);
            interface(p)
        };
        let id_of = |o: Unk| unsafe { el::<FRAGMENT>(o) }.id;
        let simple = |o: Unk| {
            let mut p = null_mut();
            assert_eq!(qi(o, &IID_SIMPLE, &mut p), S_OK);
            interface(p)
        };
        let prop = |o: Unk, id: i32| {
            let mut v = VARIANT::new(VT_EMPTY, 0);
            assert_eq!(unsafe { (vtbl::<SimpleVtbl>(o).property_value)(o, id, &mut v) }, S_OK);
            v
        };
        let try_pattern = |o: Unk, id: i32| {
            let mut p = null_mut();
            assert_eq!(unsafe { (vtbl::<SimpleVtbl>(o).pattern_provider)(o, id, &mut p) }, S_OK);
            p
        };
        let pattern = |o, id| {
            let p = try_pattern(o, id);
            interface(p)
        };

        // The window's name and children, in order, and back.
        assert_eq!(read_bstr(prop(root, UIA_NAME).val[0] as BSTR), "Test");
        let ok = nav(frag, NAVIGATE_FIRST_CHILD);
        let ok_simple = simple(ok);
        assert_eq!(id_of(ok), Some(1));
        assert_eq!(prop(ok_simple, UIA_CONTROL_TYPE).val[0], UIA_BUTTON as u64);
        assert_eq!(read_bstr(prop(ok_simple, UIA_NAME).val[0] as BSTR), "OK");
        assert_eq!(prop(ok_simple, UIA_HAS_KEYBOARD_FOCUS).val[0], 0xFFFF);
        let last = nav(frag, NAVIGATE_LAST_CHILD);
        assert_eq!(id_of(last), Some(5));
        unsafe { release(last) };
        let check = nav(ok, NAVIGATE_NEXT_SIBLING);
        let check_simple = simple(check);
        assert_eq!(id_of(check), Some(2));
        assert!(try_nav(ok, NAVIGATE_PREVIOUS_SIBLING).is_null());
        let parent = nav(check, NAVIGATE_PARENT);
        assert_eq!(id_of(parent), None);
        unsafe { release(parent) };
        let area = nav(check, NAVIGATE_NEXT_SIBLING);
        let field = nav(area, NAVIGATE_LAST_CHILD);
        let field_simple = simple(field);
        assert_eq!(id_of(field), Some(4));
        let field_parent = nav(field, NAVIGATE_PARENT);
        assert_eq!(id_of(field_parent), Some(5));
        unsafe { release(field_parent) };
        assert_eq!(read_bstr(prop(field_simple, UIA_HELP_TEXT).val[0] as BSTR), "Greeting");

        // Runtime ids: the root's comes from its window.
        let mut sa = null_mut();
        assert_eq!(unsafe { (vtbl::<FragmentVtbl>(frag).runtime_id)(frag, &mut sa) }, S_OK);
        assert!(sa.is_null());
        assert_eq!(unsafe { (vtbl::<FragmentVtbl>(ok).runtime_id)(ok, &mut sa) }, S_OK);
        assert!(!sa.is_null());
        assert_eq!(unsafe { SafeArrayDestroy(sa) }, S_OK);

        // Patterns: the button invokes, the check box toggles, the slider
        // takes values within its range.
        assert!(try_pattern(ok_simple, UIA_TOGGLE_PATTERN).is_null());
        let inv = pattern(ok_simple, UIA_INVOKE_PATTERN);
        assert_eq!(unsafe { (vtbl::<InvokeVtbl>(inv).invoke)(inv) }, S_OK);
        let tog = pattern(check_simple, UIA_TOGGLE_PATTERN);
        let mut state = -1;
        assert_eq!(unsafe { (vtbl::<ToggleVtbl>(tog).state)(tog, &mut state) }, S_OK);
        assert_eq!(state, 0);
        assert_eq!(unsafe { (vtbl::<ToggleVtbl>(tog).toggle)(tog) }, S_OK);
        let slider = nav(area, NAVIGATE_FIRST_CHILD);
        let slider_simple = simple(slider);
        let rv = pattern(slider_simple, UIA_RANGE_VALUE_PATTERN);
        let mut max = 0.0;
        assert_eq!(unsafe { (vtbl::<RangeValueVtbl>(rv).maximum)(rv, &mut max) }, S_OK);
        assert_eq!(max, 10.0);
        assert_eq!(unsafe { (vtbl::<RangeValueVtbl>(rv).set_value)(rv, 7.0) }, S_OK);
        assert_eq!(unsafe { (vtbl::<RangeValueVtbl>(rv).set_value)(rv, 70.0) }, E_INVALIDARG);

        // Text: the whole, a word, the next word, then select it.
        let tp = pattern(field_simple, UIA_TEXT_PATTERN);
        let mut doc = null_mut();
        assert_eq!(unsafe { (vtbl::<TextVtbl>(tp).document_range)(tp, &mut doc) }, S_OK);
        let doc = interface(doc);
        let rt = |r: Unk| {
            let mut b = null_mut();
            assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(r).text)(r, -1, &mut b) }, S_OK);
            read_bstr(b)
        };
        assert_eq!(rt(doc), "Hello world");
        let mut word = null_mut();
        assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(doc).clone)(doc, &mut word) }, S_OK);
        let word = interface(word);
        assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(word).expand)(word, 2) }, S_OK);
        assert_eq!(rt(word), "Hello ");
        let mut moved = 0;
        assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(word).move_by)(word, 2, 1, &mut moved) }, S_OK);
        assert_eq!((moved, rt(word)), (1, "world".into()));
        let mut order = 0;
        assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(word).compare_endpoints)(word, ENDPOINT_START, doc, ENDPOINT_START, &mut order) }, S_OK);
        assert_eq!(order, 1);
        assert_eq!(unsafe { (vtbl::<TextRangeVtbl>(word).select)(word) }, S_OK);

        let mine: Vec<_> = take_actions()
            .into_iter()
            .filter_map(|e| match e {
                PlatformEvent::Access(w, id, a) if w == h as Handle => Some((id, a)),
                _ => None,
            })
            .collect();
        assert_eq!(mine, [(1, AccessAction::Click), (2, AccessAction::Click), (3, AccessAction::SetValue(7.0)), (4, AccessAction::SetSelection { anchor: 6, caret: 11 })]);

        // A node that is gone says so.
        update(h, AccessTree::default());
        let mut v = VARIANT::new(VT_EMPTY, 0);
        assert_eq!(unsafe { (vtbl::<SimpleVtbl>(ok_simple).property_value)(ok_simple, UIA_NAME, &mut v) }, UIA_E_ELEMENTNOTAVAILABLE);
        for o in [root, frag, ok, ok_simple, check, check_simple, area, field, field_simple, slider, slider_simple, inv, tog, rv, tp, doc, word] {
            unsafe { release(o) };
        }
        destroyed(h);
    }

    #[test]
    fn changes_become_events() {
        let old = tree();
        let mut new = tree();
        new.focus = Some(4);
        new.nodes.get_mut(&2).unwrap().access.checked = Some(true);
        let t = new.nodes.get_mut(&4).unwrap().access.text.as_mut().unwrap();
        t.text = "Hello there".into();
        t.caret = 11;
        new.nodes.get_mut(&5).unwrap().children.pop();
        let ev = diff(&old, &new);
        for e in [
            Ev::Property(Some(2), UIA_TOGGLE_STATE, Val::I4(0), Val::I4(1)),
            Ev::Property(Some(4), UIA_VALUE_VALUE, Val::Str("Hello world".into()), Val::Str("Hello there".into())),
            Ev::Event(4, UIA_TEXT_CHANGED),
            Ev::Event(4, UIA_TEXT_SELECTION_CHANGED),
            Ev::Children(Some(5)),
        ] {
            assert!(ev.contains(&e), "{e:?} not in {ev:?}");
        }
        assert_eq!(ev.last(), Some(&Ev::Event(4, UIA_FOCUS_CHANGED)));
        // The first tree: the window's children, and its focus.
        assert_eq!(diff(&AccessTree::default(), &old), [Ev::Property(None, UIA_NAME, Val::Str("".into()), Val::Str("Test".into())), Ev::Children(None), Ev::Event(1, UIA_FOCUS_CHANGED)]);
        assert!(diff(&old, &old).is_empty());
    }
}
