//! The macOS backend: AppKit windows through the Objective-C runtime. Each
//! window's content is a view of our own class whose layer shows the
//! software renderer's pixels as a Core Graphics image; keyboard and mouse
//! input arrive as the view's event methods, input methods through
//! `NSTextInputClient`, drags as its dragging methods (`dnd.rs`), screen
//! readers through NSAccessibility (`access.rs`), and the clipboard is the
//! general pasteboard. There
//! is no C or Objective-C library of our own in between: messages go
//! through `objc_msgSend` (see `objc.rs`).
//!
//! Numeric constants and signatures are those of the macOS 11.3 SDK's
//! headers (AppKit, Foundation, Core Graphics, Quartz Core, HIToolbox's
//! `Events.h` for key codes).

mod access;
mod dnd;
pub(crate) mod objc;

use super::{Backend, Handle, PlatformEvent, Waker, WindowOptions};
use crate::event::{Cursor, DragData, ImeEvent, ImeState, Key, KeyEvent, Modifiers, MouseButton, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::render::raster::Target;
use crate::ui::access::AccessTree;
use crate::ui::{ResizeEdge, WindowRequest};
use objc::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};

/// Without a frame clock, frames are paced at about 60 Hz, as on X11.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// Logical pixels one line of a mouse wheel scrolls, as one notch on X11.
const WHEEL_STEP: f64 = 48.0;
/// The subtype of the application-defined event the waker posts.
const WAKE: i16 = 0x7769;

// NSEventType and NSEventMask (NSEvent.h).
const LEFT_MOUSE_UP: usize = 2;
const LEFT_MOUSE_DRAGGED: usize = 6;
const APPLICATION_DEFINED: usize = 15;
const MASK_ANY: usize = usize::MAX;
// NSEventModifierFlags.
const FLAG_CAPS_LOCK: usize = 1 << 16;
const FLAG_SHIFT: usize = 1 << 17;
const FLAG_CONTROL: usize = 1 << 18;
const FLAG_OPTION: usize = 1 << 19;
const FLAG_COMMAND: usize = 1 << 20;
// NSWindowStyleMask (NSWindow.h) and NSBackingStoreType (NSGraphics.h).
const STYLE_TITLED: usize = 1 << 0;
const STYLE_CLOSABLE: usize = 1 << 1;
const STYLE_MINIATURIZABLE: usize = 1 << 2;
const STYLE_RESIZABLE: usize = 1 << 3;
const BACKING_BUFFERED: usize = 2;
// NSTrackingAreaOptions (NSTrackingArea.h).
const TRACK_ENTERED_EXITED: usize = 0x01;
const TRACK_MOVED: usize = 0x02;
const TRACK_CURSOR: usize = 0x04;
const TRACK_IN_KEY_WINDOW: usize = 0x20;
const TRACK_IN_VISIBLE_RECT: usize = 0x200;
const TRACK_DURING_DRAG: usize = 0x400;
// NSApplicationTerminateReply and NSApplicationActivationPolicy.
const TERMINATE_CANCEL: usize = 0;
const TERMINATE_NOW: usize = 1;
const POLICY_REGULAR: isize = 0;
// CGBitmapInfo (CGImage.h): 32-bit little-endian words, 0xXXRRGGBB, as the
// renderer writes them.
const ALPHA_NONE_SKIP_FIRST: u32 = 6;
const BYTE_ORDER_32_LITTLE: u32 = 2 << 12;

type CFTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: CFTypeRef;
    fn CGColorSpaceCreateWithName(name: CFTypeRef) -> CFTypeRef;
    fn CGColorSpaceRelease(space: CFTypeRef);
    fn CGDataProviderCreateWithCFData(data: CFTypeRef) -> CFTypeRef;
    fn CGDataProviderRelease(provider: CFTypeRef);
    fn CGImageCreate(w: usize, h: usize, bits_per_component: usize, bits_per_pixel: usize, bytes_per_row: usize, space: CFTypeRef, info: u32, provider: CFTypeRef, decode: *const f64, interpolate: bool, intent: i32) -> CFTypeRef;
    fn CGImageRelease(image: CFTypeRef);
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {
    static kCAGravityTopLeft: Id;
    static kCAGravityBottomLeft: Id;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSPasteboardTypeString: Id;
    static NSEventTrackingRunLoopMode: Id;
}

thread_local! {
    /// What the view's methods share with the backend. AppKit calls the
    /// methods from inside many of the backend's messages, so the backend
    /// never holds this borrowed across a message that may call back.
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
}

#[derive(Default)]
struct Shared {
    /// By view.
    wins: HashMap<usize, Win>,
    events: Vec<PlatformEvent>,
    /// The last mouse-down (retained), which a window move starts from.
    last_down: usize,
    /// The drag the app started, while it goes.
    drag: Option<dnd::OwnDrag>,
    access: access::State,
}

struct Win {
    window: Id,
    layer: Id,
    /// Content size in points (logical pixels) and the backing scale.
    size: (f64, f64),
    scale: f64,
    maximized: bool,
    minimized: bool,
    /// The last `Configure` sent: pixel size, scale and maximized.
    sent: Option<((i32, i32), u64, bool)>,
    cursor: Cursor,
    hover: bool,
    pointer: Point,
    /// The window's pixels, `px.0` by `px.1`.
    pixels: Vec<u32>,
    px: (i32, i32),
    frame_due: Option<Instant>,
    ime: Option<ImeState>,
    /// What the input method is composing (its marked text).
    marked: String,
    /// While a key goes through the input method: what it made of it.
    key: Option<KeyText>,
    drop: dnd::DropState,
    access: access::WinAccess,
}

#[derive(Default)]
struct KeyText {
    /// Text the key typed, not yet sent.
    text: Option<String>,
    /// The input method took the key (composed or committed with it).
    taken: bool,
    /// The input method passed the key on as a command (moveLeft:...).
    command: bool,
}

impl Win {
    fn pixel_size(&self) -> (i32, i32) {
        ((self.size.0 * self.scale).round() as i32, (self.size.1 * self.scale).round() as i32)
    }
}

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    SHARED.with(|s| f(&mut s.borrow_mut()))
}

/// Run `f` on the window of `view` and the event queue. `None` for a view
/// the backend does not know (yet).
fn with_win<R>(view: Id, f: impl FnOnce(&mut Win, &mut Vec<PlatformEvent>) -> R) -> Option<R> {
    SHARED.with(|s| {
        let mut s = s.try_borrow_mut().ok()?;
        let s = &mut *s;
        let w = s.wins.get_mut(&(view as usize))?;
        Some(f(w, &mut s.events))
    })
}

fn push(view: Id, ev: PlatformEvent) {
    with_win(view, |_, events| events.push(ev));
}

fn app() -> Id {
    // SAFETY: sharedApplication takes nothing and returns the application.
    unsafe { send!(class(c"NSApplication"), c"sharedApplication") }
}

/// End the event loop's wait, from any thread: an application-defined
/// event, which AppKit's documentation of postEvent:atStart: allows posting
/// from other threads.
fn wake(app: Id) {
    let _pool = Pool::new();
    // SAFETY: the arguments are those of
    // otherEventWithType:location:modifierFlags:timestamp:windowNumber:
    // context:subtype:data1:data2: (NSEvent.h); the application object lives
    // as long as the process.
    unsafe {
        let e: Id = send!(class(c"NSEvent"), c"otherEventWithType:location:modifierFlags:timestamp:windowNumber:context:subtype:data1:data2:", APPLICATION_DEFINED, NSPoint::default(), 0usize, 0.0f64, 0isize, NIL, WAKE, 0isize, 0isize);
        if !e.is_null() {
            call!(app, c"postEvent:atStart:", e, NO);
        }
    }
}

fn mods_of(flags: usize) -> Modifiers {
    Modifiers { shift: flags & FLAG_SHIFT != 0, ctrl: flags & FLAG_CONTROL != 0, alt: flags & FLAG_OPTION != 0, logo: flags & FLAG_COMMAND != 0 }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The key a virtual key code names (HIToolbox `Events.h`); for keys that
/// type, the character they type in the current layout without modifiers
/// other than Shift, lowercased.
fn key_of(code: u16, unmodified: &str) -> Key {
    match code {
        0x24 | 0x4C => Key::Enter,
        0x30 => Key::Tab,
        0x31 => Key::Space,
        0x33 => Key::Backspace,
        0x35 => Key::Escape,
        0x37 | 0x36 => Key::Logo,
        0x38 | 0x3C => Key::Shift,
        0x39 => Key::CapsLock,
        0x3A | 0x3D => Key::Alt,
        0x3B | 0x3E => Key::Control,
        // Help, where PC keyboards have Insert.
        0x72 => Key::Insert,
        0x73 => Key::Home,
        0x74 => Key::PageUp,
        0x75 => Key::Delete,
        0x77 => Key::End,
        0x79 => Key::PageDown,
        0x7B => Key::Left,
        0x7C => Key::Right,
        0x7D => Key::Down,
        0x7E => Key::Up,
        0x7A => Key::F(1),
        0x78 => Key::F(2),
        0x63 => Key::F(3),
        0x76 => Key::F(4),
        0x60 => Key::F(5),
        0x61 => Key::F(6),
        0x62 => Key::F(7),
        0x64 => Key::F(8),
        0x65 => Key::F(9),
        0x6D => Key::F(10),
        0x67 => Key::F(11),
        0x6F => Key::F(12),
        0x69 => Key::F(13),
        0x6B => Key::F(14),
        0x71 => Key::F(15),
        0x6A => Key::F(16),
        0x40 => Key::F(17),
        0x4F => Key::F(18),
        0x50 => Key::F(19),
        0x5A => Key::F(20),
        _ => unmodified.chars().next().filter(|c| printable(*c)).map_or(Key::Unknown(code as u32), |c| Key::Char(lower(c))),
    }
}

/// Not a control character, nor one of the private-use characters AppKit
/// reports for function keys such as arrows (U+F700 to U+F8FF).
fn printable(c: char) -> bool {
    !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c)
}

/// Text a key typed.
fn typed(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| printable(*c)).collect();
    (!t.is_empty()).then_some(t)
}

fn ns_cursor(c: Cursor) -> Id {
    // NSCursor.h has no diagonal resize, move or busy cursor.
    let name = match c {
        Cursor::Default | Cursor::Wait | Cursor::ResizeNWSE | Cursor::ResizeNESW => c"arrowCursor",
        Cursor::Pointer => c"pointingHandCursor",
        Cursor::Text => c"IBeamCursor",
        Cursor::Grab | Cursor::Move => c"openHandCursor",
        Cursor::Grabbing => c"closedHandCursor",
        Cursor::Crosshair => c"crosshairCursor",
        Cursor::NotAllowed => c"operationNotAllowedCursor",
        Cursor::ResizeEW => c"resizeLeftRightCursor",
        Cursor::ResizeNS => c"resizeUpDownCursor",
    };
    // SAFETY: each is a class property of NSCursor returning a cursor.
    unsafe { msg(class(c"NSCursor"), name, ()) }
}

fn show_cursor(c: Cursor) {
    // SAFETY: a cursor from `ns_cursor`; `set` takes nothing.
    unsafe { call!(ns_cursor(c), c"set") }
}

/// Tell the runtime the window's size, scale and state if they changed.
fn configure(view: Id) {
    // SAFETY: `view` is one of the backend's views, in its window; these
    // getters take nothing.
    let (bounds, scale, zoomed, mini) = unsafe {
        let window: Id = send!(view, c"window");
        if window.is_null() {
            return;
        }
        let b: NSRect = send!(view, c"bounds");
        let s: f64 = send!(window, c"backingScaleFactor");
        let z: Bool = send!(window, c"isZoomed");
        let m: Bool = send!(window, c"isMiniaturized");
        (b, s, z != NO, m != NO)
    };
    with_win(view, |w, events| {
        w.size = (bounds.size.width, bounds.size.height);
        w.scale = if scale > 0.0 { scale } else { 1.0 };
        w.maximized = zoomed;
        w.minimized = mini;
        let px = w.pixel_size();
        if mini || px.0 <= 0 || px.1 <= 0 {
            return;
        }
        let key = (px, w.scale.to_bits(), zoomed);
        if w.sent == Some(key) {
            return;
        }
        w.sent = Some(key);
        events.push(PlatformEvent::Configure { window: view as Handle, size: Size::new(w.size.0 as f32, w.size.1 as f32), scale: w.scale as f32, maximized: zoomed });
    });
}

/// A point of an event in the view: points from its top-left corner.
fn location(view: Id, e: Id) -> Point {
    // SAFETY: `e` is a live mouse event and `view` a live view; nil converts
    // from window coordinates.
    let p: NSPoint = unsafe {
        let p: NSPoint = send!(e, c"locationInWindow");
        send!(view, c"convertPoint:fromView:", p, NIL)
    };
    Point::new(p.x as f32, p.y as f32)
}

fn event_flags(e: Id) -> usize {
    // SAFETY: every event answers modifierFlags.
    unsafe { send!(e, c"modifierFlags") }
}

extern "C" fn yes(_this: Id, _sel: Sel) -> Bool {
    YES
}

/// Every mouse method of the view.
extern "C" fn mouse(this: Id, _sel: Sel, e: Id) {
    // SAFETY: AppKit passes a live mouse event.
    let (ty, button): (usize, isize) = unsafe { (send!(e, c"type"), send!(e, c"buttonNumber")) };
    if dnd::own_mouse(this, ty, e) {
        return;
    }
    let other = match button {
        2 => Some(MouseButton::Middle),
        3 => Some(MouseButton::Back),
        4 => Some(MouseButton::Forward),
        _ => None,
    };
    let kind = match ty {
        1 => PointerKind::Down(MouseButton::Left),
        2 => PointerKind::Up(MouseButton::Left),
        3 => PointerKind::Down(MouseButton::Right),
        4 => PointerKind::Up(MouseButton::Right),
        25 => match other {
            Some(b) => PointerKind::Down(b),
            None => return,
        },
        26 => match other {
            Some(b) => PointerKind::Up(b),
            None => return,
        },
        5 | 6 | 7 | 27 => PointerKind::Move,
        // Entered: moves follow.
        8 => {
            if let Some(c) = with_win(this, |w, _| {
                w.hover = true;
                w.cursor
            }) {
                show_cursor(c);
            }
            return;
        }
        9 => PointerKind::Leave,
        _ => return,
    };
    if matches!(kind, PointerKind::Down(_)) {
        // SAFETY: the event is retained for a later window move and the
        // previous one released.
        let old = unsafe {
            let _: Id = send!(e, c"retain");
            with(|s| std::mem::replace(&mut s.last_down, e as usize))
        };
        if old != 0 {
            // SAFETY: retained above when it was the last mouse-down.
            unsafe { call!(old as Id, c"release") };
        }
    }
    let pos = location(this, e);
    let mods = mods_of(event_flags(e));
    let cursor = with_win(this, |w, events| {
        let entering = kind == PointerKind::Move && !std::mem::replace(&mut w.hover, true);
        if kind == PointerKind::Leave {
            w.hover = false;
        } else {
            w.pointer = pos;
        }
        events.push(PlatformEvent::Pointer(this as Handle, PointerEvent { kind, pos, mods, clicks: 1 }));
        entering.then_some(w.cursor)
    });
    if let Some(Some(c)) = cursor {
        show_cursor(c);
    }
}

extern "C" fn scroll_wheel(this: Id, _sel: Sel, e: Id) {
    // SAFETY: AppKit passes a live scroll event.
    let (precise, dx, dy): (Bool, f64, f64) = unsafe { (send!(e, c"hasPreciseScrollingDeltas"), send!(e, c"scrollingDeltaX"), send!(e, c"scrollingDeltaY")) };
    // Trackpads report points; wheels report lines (NSEvent.h).
    let step = if precise != NO { 1.0 } else { WHEEL_STEP };
    let pos = location(this, e);
    let mods = mods_of(event_flags(e));
    let kind = PointerKind::Wheel { dx: (-dx * step) as f32, dy: (-dy * step) as f32 };
    push(this, PlatformEvent::Pointer(this as Handle, PointerEvent { kind, pos, mods, clicks: 1 }));
}

extern "C" fn cursor_update(this: Id, _sel: Sel, _e: Id) {
    if let Some(c) = with_win(this, |w, _| w.cursor) {
        show_cursor(c);
    }
}

extern "C" fn key_down(this: Id, _sel: Sel, e: Id) {
    // SAFETY: AppKit passes a live key event; its strings live in the
    // current autorelease pool and are copied at once.
    let (code, repeat, chars, unmodified) = unsafe {
        let code: u16 = send!(e, c"keyCode");
        let repeat: Bool = send!(e, c"isARepeat");
        let chars: Id = send!(e, c"characters");
        let unmodified: Id = send!(e, c"charactersIgnoringModifiers");
        (code, repeat != NO, rust_string(chars), rust_string(unmodified))
    };
    if code == 0x35 && dnd::own_escape(this) {
        return;
    }
    let mut mods = mods_of(event_flags(e));
    let Some((ime, composing)) = with_win(this, |w, _| (w.ime.as_ref().is_some_and(|s| !s.password), !w.marked.is_empty())) else { return };
    let text = if ime {
        // Through the input method, which answers with the text input
        // methods below.
        with_win(this, |w, _| w.key = Some(KeyText::default()));
        // SAFETY: the view handles interpretKeyEvents: as an NSResponder; the
        // array holds the live event.
        unsafe { call!(this, c"interpretKeyEvents:", ns_array(&[e])) };
        let Some((k, still)) = with_win(this, |w, _| w.key.take().map(|k| (k, !w.marked.is_empty()))).flatten() else { return };
        // A key the input method turned into a command is the app's, even
        // when it first ended composing (an arrow after a dead key commits
        // the accent, then moves).
        let passed_on = k.command && !still;
        if !passed_on && (composing || k.taken) {
            return;
        }
        k.text.filter(|_| !passed_on)
    } else {
        typed(&chars)
    };
    let text = if mods.ctrl || mods.logo { None } else { text };
    if text.is_some() {
        // Option typed a character (as AltGr does elsewhere).
        mods.alt = false;
    }
    let ev = KeyEvent { key: key_of(code, &unmodified), text, mods, repeat };
    push(this, PlatformEvent::Key(this as Handle, ev));
}

/// A modifier went down or up; down is reported as a key.
extern "C" fn flags_changed(this: Id, _sel: Sel, e: Id) {
    // SAFETY: AppKit passes a live key event.
    let code: u16 = unsafe { send!(e, c"keyCode") };
    let flags = event_flags(e);
    let (key, flag) = match code {
        0x38 | 0x3C => (Key::Shift, FLAG_SHIFT),
        0x3B | 0x3E => (Key::Control, FLAG_CONTROL),
        0x3A | 0x3D => (Key::Alt, FLAG_OPTION),
        0x37 | 0x36 => (Key::Logo, FLAG_COMMAND),
        0x39 => (Key::CapsLock, FLAG_CAPS_LOCK),
        _ => return,
    };
    if flags & flag != 0 || key == Key::CapsLock {
        push(this, PlatformEvent::Key(this as Handle, KeyEvent { key, text: None, mods: mods_of(flags), repeat: false }));
    }
}

extern "C" fn ignore_event(_this: Id, _sel: Sel, _e: Id) {}

// NSTextInputClient (NSTextInputClient.h): the input method asks about the
// focused field and answers with text. Ranges count UTF-16 code units from
// the start of the field's surrounding text.

/// Where the selection is in the surrounding text, in UTF-16 units.
fn selection_units(st: &ImeState) -> NSRange {
    let (a, b) = (st.cursor.min(st.anchor), st.cursor.max(st.anchor));
    let s = &st.surrounding;
    let start = utf16_len(s.get(..a).unwrap_or(s));
    NSRange { location: start, length: utf16_len(s.get(a..b).unwrap_or("")) }
}

extern "C" fn insert_text(this: Id, _sel: Sel, string: Id, replace: NSRange) {
    let s = rust_string(string);
    with_win(this, |w, events| {
        let Some(st) = &w.ime else { return };
        let h = this as Handle;
        let composing = !std::mem::take(&mut w.marked).is_empty();
        if let Some(k) = w.key.as_mut().filter(|_| !composing && replace.location == NOT_FOUND) {
            // A key typed text of its own: sent with the key.
            k.text.get_or_insert_with(String::new).push_str(&s);
            return;
        }
        if let Some(k) = w.key.as_mut() {
            k.taken = true;
            if let Some(t) = k.text.take() {
                events.push(PlatformEvent::Ime(h, ImeEvent::Commit(t)));
            }
        }
        // Replacing text around the caret (the accent menu of a held key,
        // which replaces the letter typed before it).
        if replace.location != NOT_FOUND {
            let sur = &st.surrounding;
            let start = byte_at_unit(sur, replace.location);
            let end = byte_at_unit(sur, replace.location.saturating_add(replace.length));
            let (a, b) = (st.cursor.min(st.anchor), st.cursor.max(st.anchor));
            if start <= a && end >= b {
                events.push(PlatformEvent::Ime(h, ImeEvent::DeleteSurrounding { before: a - start, after: end - b }));
            }
        }
        events.push(PlatformEvent::Ime(h, ImeEvent::Commit(s)));
    });
}

extern "C" fn set_marked_text(this: Id, _sel: Sel, string: Id, sel: NSRange, _replace: NSRange) {
    let s = rust_string(string);
    with_win(this, |w, events| {
        if w.ime.is_none() {
            return;
        }
        let h = this as Handle;
        if let Some(k) = w.key.as_mut() {
            k.taken = true;
            // Text this key typed before composing began goes first.
            if let Some(t) = k.text.take() {
                events.push(PlatformEvent::Ime(h, ImeEvent::Commit(t)));
            }
        }
        let cursor = (!s.is_empty()).then(|| (byte_at_unit(&s, sel.location), byte_at_unit(&s, sel.location.saturating_add(sel.length))));
        w.marked = s.clone();
        events.push(PlatformEvent::Ime(h, ImeEvent::Preedit { text: s, cursor }));
    });
}

/// The input method accepts what it was composing as it is.
extern "C" fn unmark_text(this: Id, _sel: Sel) {
    with_win(this, |w, events| {
        let m = std::mem::take(&mut w.marked);
        if !m.is_empty() {
            events.push(PlatformEvent::Ime(this as Handle, ImeEvent::Commit(m)));
        }
    });
}

extern "C" fn selected_range(this: Id, _sel: Sel) -> NSRange {
    with_win(this, |w, _| w.ime.as_ref().map(selection_units)).flatten().unwrap_or(NSRange::NONE)
}

extern "C" fn marked_range(this: Id, _sel: Sel) -> NSRange {
    with_win(this, |w, _| match &w.ime {
        Some(st) if !w.marked.is_empty() => NSRange { location: selection_units(st).location, length: utf16_len(&w.marked) },
        _ => NSRange::NONE,
    })
    .unwrap_or(NSRange::NONE)
}

extern "C" fn has_marked_text(this: Id, _sel: Sel) -> Bool {
    if with_win(this, |w, _| !w.marked.is_empty()) == Some(true) { YES } else { NO }
}

extern "C" fn attributed_substring(this: Id, _sel: Sel, range: NSRange, actual: *mut NSRange) -> Id {
    let Some(Some((text, start))) = with_win(this, |w, _| {
        let s = &w.ime.as_ref()?.surrounding;
        if range.location == NOT_FOUND {
            return None;
        }
        let a = byte_at_unit(s, range.location);
        let b = byte_at_unit(s, range.location.saturating_add(range.length));
        Some((s[a..b].to_string(), utf16_len(&s[..a])))
    }) else {
        return NIL;
    };
    // SAFETY: `actual` is null or points to a range for the answer; the
    // string is autoreleased, as the method's caller expects.
    unsafe {
        if !actual.is_null() {
            *actual = NSRange { location: start, length: utf16_len(&text) };
        }
        let o: Id = send!(class(c"NSAttributedString"), c"alloc");
        let o: Id = send!(o, c"initWithString:", ns_string(&text));
        send!(o, c"autorelease")
    }
}

extern "C" fn valid_attributes(_this: Id, _sel: Sel) -> Id {
    ns_array(&[])
}

/// Where the input method puts its candidate window: under the caret, on
/// the screen.
extern "C" fn first_rect(this: Id, _sel: Sel, range: NSRange, actual: *mut NSRange) -> NSRect {
    let caret = with_win(this, |w, _| w.ime.as_ref().map(|s| s.caret)).flatten().unwrap_or_default();
    let r = NSRect::new(caret.x as f64, caret.y as f64, caret.w.max(1.0) as f64, caret.h as f64);
    // SAFETY: `actual` is null or points to a range for the answer; `this`
    // is a live view in a window.
    unsafe {
        if !actual.is_null() {
            *actual = range;
        }
        let window: Id = send!(this, c"window");
        if window.is_null() {
            return NSRect::default();
        }
        let r: NSRect = send!(this, c"convertRect:toView:", r, NIL);
        send!(window, c"convertRectToScreen:", r)
    }
}

extern "C" fn character_index(_this: Id, _sel: Sel, _p: NSPoint) -> usize {
    NOT_FOUND
}

/// Commands the input method makes of keys (moveLeft:, insertNewline:...)
/// are sent as the keys themselves (and nothing beeps).
extern "C" fn do_command(this: Id, _sel: Sel, _command: Sel) {
    with_win(this, |w, _| {
        if let Some(k) = w.key.as_mut() {
            k.command = true;
        }
    });
}

// NSWindowDelegate: the view is its window's delegate.

extern "C" fn should_close(this: Id, _sel: Sel, _sender: Id) -> Bool {
    push(this, PlatformEvent::CloseRequested(this as Handle));
    NO
}

extern "C" fn window_changed(this: Id, _sel: Sel, _note: Id) {
    configure(this);
}

extern "C" fn view_changed(this: Id, _sel: Sel) {
    configure(this);
}

extern "C" fn became_key(this: Id, _sel: Sel, _note: Id) {
    push(this, PlatformEvent::Focus(this as Handle, true));
}

extern "C" fn resigned_key(this: Id, _sel: Sel, _note: Id) {
    push(this, PlatformEvent::Focus(this as Handle, false));
}

/// Quitting (the Quit menu item, logging out) asks every window to close
/// instead; the app decides.
extern "C" fn should_terminate(_this: Id, _sel: Sel, _sender: Id) -> usize {
    with(|s| {
        if s.wins.is_empty() {
            return TERMINATE_NOW;
        }
        let views: Vec<usize> = s.wins.keys().copied().collect();
        s.events.extend(views.into_iter().map(|v| PlatformEvent::CloseRequested(v as Handle)));
        TERMINATE_CANCEL
    })
}

/// The view class: each window's content.
fn view_class() -> Id {
    static CLASS: OnceLock<usize> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let Some(mut c) = ClassBuilder::new(c"WispView", c"NSView") else { return class(c"WispView") as usize };
        let b = BOOL_ENC;
        // SAFETY: each function takes the receiver, the selector and the
        // arguments AppKit passes for its selector, and returns what it
        // expects, as each type encoding spells out.
        unsafe {
            c.method(c"isFlipped", yes as *const c_void, &format!("{b}@:"));
            c.method(c"acceptsFirstResponder", yes as *const c_void, &format!("{b}@:"));
            for s in [c"mouseDown:", c"mouseUp:", c"rightMouseDown:", c"rightMouseUp:", c"otherMouseDown:", c"otherMouseUp:", c"mouseMoved:", c"mouseDragged:", c"rightMouseDragged:", c"otherMouseDragged:", c"mouseEntered:", c"mouseExited:"] {
                c.method(s, mouse as *const c_void, "v@:@");
            }
            c.method(c"scrollWheel:", scroll_wheel as *const c_void, "v@:@");
            c.method(c"cursorUpdate:", cursor_update as *const c_void, "v@:@");
            c.method(c"keyDown:", key_down as *const c_void, "v@:@");
            c.method(c"keyUp:", ignore_event as *const c_void, "v@:@");
            c.method(c"flagsChanged:", flags_changed as *const c_void, "v@:@");
            c.method(c"viewDidChangeBackingProperties", view_changed as *const c_void, "v@:");
            c.method(c"insertText:replacementRange:", insert_text as *const c_void, &format!("v@:@{RANGE_ENC}"));
            c.method(c"setMarkedText:selectedRange:replacementRange:", set_marked_text as *const c_void, &format!("v@:@{RANGE_ENC}{RANGE_ENC}"));
            c.method(c"unmarkText", unmark_text as *const c_void, "v@:");
            c.method(c"selectedRange", selected_range as *const c_void, &format!("{RANGE_ENC}@:"));
            c.method(c"markedRange", marked_range as *const c_void, &format!("{RANGE_ENC}@:"));
            c.method(c"hasMarkedText", has_marked_text as *const c_void, &format!("{b}@:"));
            c.method(c"attributedSubstringForProposedRange:actualRange:", attributed_substring as *const c_void, &format!("@@:{RANGE_ENC}^{RANGE_ENC}"));
            c.method(c"validAttributesForMarkedText", valid_attributes as *const c_void, "@@:");
            c.method(c"firstRectForCharacterRange:actualRange:", first_rect as *const c_void, &format!("{RECT_ENC}@:{RANGE_ENC}^{RANGE_ENC}"));
            c.method(c"characterIndexForPoint:", character_index as *const c_void, &format!("Q@:{POINT_ENC}"));
            c.method(c"doCommandBySelector:", do_command as *const c_void, "v@::");
            c.method(c"windowShouldClose:", should_close as *const c_void, &format!("{b}@:@"));
            for s in [c"windowDidResize:", c"windowDidChangeBackingProperties:", c"windowDidMiniaturize:", c"windowDidDeminiaturize:", c"windowDidEndLiveResize:"] {
                c.method(s, window_changed as *const c_void, "v@:@");
            }
            c.method(c"windowDidBecomeKey:", became_key as *const c_void, "v@:@");
            c.method(c"windowDidResignKey:", resigned_key as *const c_void, "v@:@");
        }
        dnd::methods(&mut c);
        access::view_methods(&mut c);
        c.protocol(c"NSTextInputClient");
        c.protocol(c"NSWindowDelegate");
        c.register() as usize
    }) as Id
}

/// A window class that can take the keyboard without a title bar.
fn window_class() -> Id {
    static CLASS: OnceLock<usize> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let Some(mut c) = ClassBuilder::new(c"WispWindow", c"NSWindow") else { return class(c"WispWindow") as usize };
        let enc = format!("{BOOL_ENC}@:");
        // SAFETY: both are BOOL getters with no arguments.
        unsafe {
            c.method(c"canBecomeKeyWindow", yes as *const c_void, &enc);
            c.method(c"canBecomeMainWindow", yes as *const c_void, &enc);
        }
        c.register() as usize
    }) as Id
}

fn app_delegate_class() -> Id {
    static CLASS: OnceLock<usize> = OnceLock::new();
    *CLASS.get_or_init(|| {
        let Some(mut c) = ClassBuilder::new(c"WispAppDelegate", c"NSObject") else { return class(c"WispAppDelegate") as usize };
        // SAFETY: applicationShouldTerminate: takes the application and
        // returns an NSApplicationTerminateReply (NSUInteger).
        unsafe { c.method(c"applicationShouldTerminate:", should_terminate as *const c_void, "Q@:@") };
        c.protocol(c"NSApplicationDelegate");
        c.register() as usize
    }) as Id
}

/// The menu bar: the application menu with Hide and Quit.
///
/// # Safety
/// On the main thread, with an autorelease pool.
unsafe fn make_menu(app: Id) {
    // SAFETY: as the caller vouches; every object made is autoreleased and
    // retained by what it is added to.
    unsafe {
        let new = |cls: &std::ffi::CStr| -> Id {
            let o: Id = send!(class(cls), c"new");
            send!(o, c"autorelease")
        };
        let item = |title: &str, action: &std::ffi::CStr, key: &str| -> Id {
            let o: Id = send!(class(c"NSMenuItem"), c"alloc");
            let o: Id = send!(o, c"initWithTitle:action:keyEquivalent:", ns_string(title), sel(action), ns_string(key));
            send!(o, c"autorelease")
        };
        let info: Id = send!(class(c"NSProcessInfo"), c"processInfo");
        let name = rust_string(send!(info, c"processName"));
        let bar = new(c"NSMenu");
        let app_item = new(c"NSMenuItem");
        call!(bar, c"addItem:", app_item);
        let menu = new(c"NSMenu");
        call!(menu, c"addItem:", item(&format!("Hide {name}"), c"hide:", "h"));
        let sep: Id = send!(class(c"NSMenuItem"), c"separatorItem");
        call!(menu, c"addItem:", sep);
        call!(menu, c"addItem:", item(&format!("Quit {name}"), c"terminate:", "q"));
        call!(app_item, c"setSubmenu:", menu);
        call!(app, c"setMainMenu:", bar);
    }
}

pub struct Mac {
    app: Id,
    space: CFTypeRef,
}

/// Open the macOS backend.
pub fn open() -> io::Result<Box<dyn Backend>> {
    Ok(Box::new(Mac::open()?))
}

impl Mac {
    pub fn open() -> io::Result<Mac> {
        let _pool = Pool::new();
        // SAFETY: isMainThread is a class method returning BOOL.
        let main: Bool = unsafe { send!(class(c"NSThread"), c"isMainThread") };
        if main == NO {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "wisp: AppKit windows must be opened on the main thread"));
        }
        let app = app();
        static LAUNCH: Once = Once::new();
        // SAFETY: on the main thread, with a pool; the delegate is kept for
        // the life of the process (the application does not retain it).
        LAUNCH.call_once(|| unsafe {
            let _: Bool = send!(app, c"setActivationPolicy:", POLICY_REGULAR);
            let delegate: Id = send!(app_delegate_class(), c"new");
            call!(app, c"setDelegate:", delegate);
            make_menu(app);
            call!(app, c"finishLaunching");
        });
        // SAFETY: kCGColorSpaceSRGB is a constant name; the space is
        // released when the backend is dropped.
        let space = unsafe { CGColorSpaceCreateWithName(kCGColorSpaceSRGB) };
        // SAFETY: activating takes a BOOL.
        unsafe { call!(app, c"activateIgnoringOtherApps:", YES) };
        Ok(Mac { app, space })
    }

    /// Hand one event to AppKit, which calls the views' methods.
    fn dispatch(&self, e: Id) {
        // SAFETY: `e` is a live event just taken from the queue.
        unsafe {
            let ty: usize = send!(e, c"type");
            if ty == APPLICATION_DEFINED {
                let sub: i16 = send!(e, c"subtype");
                if sub == WAKE {
                    return;
                }
            }
            call!(self.app, c"sendEvent:", e);
        }
    }

    /// The next event, waiting until `until` (an NSDate) at most.
    fn next_event(&self, until: Id) -> Id {
        // SAFETY: the mask, date and mode are valid; the event is
        // autoreleased into the caller's pool.
        unsafe { send!(self.app, c"nextEventMatchingMask:untilDate:inMode:dequeue:", MASK_ANY, until, NSDefaultRunLoopMode, YES) }
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        let views: Vec<usize> = with(|s| s.wins.keys().copied().collect());
        for v in views {
            self.destroy_window(v as Handle);
        }
        // SAFETY: made in `open` and released once.
        unsafe { CGColorSpaceRelease(self.space) };
    }
}

/// Resize `window` from `edge` while the left button is held. AppKit has no
/// call for this on a window without a frame, so the backend follows the
/// pointer itself.
///
/// # Safety
/// `window` is a live window, on the main thread with a pool.
unsafe fn resize_loop(app: Id, window: Id, edge: ResizeEdge) {
    use ResizeEdge::*;
    let left = matches!(edge, Left | TopLeft | BottomLeft);
    let right = matches!(edge, Right | TopRight | BottomRight);
    let top = matches!(edge, Top | TopLeft | TopRight);
    let bottom = matches!(edge, Bottom | BottomLeft | BottomRight);
    // SAFETY: as the caller vouches; the getters take nothing and the
    // tracking mode is AppKit's own.
    unsafe {
        let ns_event = class(c"NSEvent");
        let start: NSPoint = send!(ns_event, c"mouseLocation");
        let frame: NSRect = send!(window, c"frame");
        let cmin: NSSize = send!(window, c"contentMinSize");
        let fmin: NSRect = send!(window, c"frameRectForContentRect:", NSRect { origin: NSPoint::default(), size: cmin });
        let fmin2: NSSize = send!(window, c"minSize");
        let (minw, minh) = (fmin.size.width.max(fmin2.width).max(1.0), fmin.size.height.max(fmin2.height).max(1.0));
        let forever: Id = send!(class(c"NSDate"), c"distantFuture");
        loop {
            let _pool = Pool::new();
            let e: Id = send!(app, c"nextEventMatchingMask:untilDate:inMode:dequeue:", (1usize << LEFT_MOUSE_UP) | (1usize << LEFT_MOUSE_DRAGGED), forever, NSEventTrackingRunLoopMode, YES);
            if e.is_null() {
                break;
            }
            // Screen coordinates grow upwards.
            let p: NSPoint = send!(ns_event, c"mouseLocation");
            let (dx, dy) = (p.x - start.x, p.y - start.y);
            let mut r = frame;
            if right {
                r.size.width = (frame.size.width + dx).max(minw);
            }
            if left {
                r.size.width = (frame.size.width - dx).max(minw);
                r.origin.x = frame.origin.x + frame.size.width - r.size.width;
            }
            if top {
                r.size.height = (frame.size.height + dy).max(minh);
            }
            if bottom {
                r.size.height = (frame.size.height - dy).max(minh);
                r.origin.y = frame.origin.y + frame.size.height - r.size.height;
            }
            call!(window, c"setFrame:display:", r, YES);
            let ty: usize = send!(e, c"type");
            if ty == LEFT_MOUSE_UP {
                break;
            }
        }
    }
}

impl Backend for Mac {
    fn create_window(&mut self, opts: &WindowOptions) -> io::Result<Handle> {
        if let Some(e) = opts.role_unsupported("macOS") {
            return Err(e);
        }
        let _pool = Pool::new();
        let mut style = STYLE_CLOSABLE | STYLE_MINIATURIZABLE;
        if opts.decorations {
            style |= STYLE_TITLED;
        }
        if opts.resizable {
            style |= STYLE_RESIZABLE;
        }
        let rect = NSRect::new(0.0, 0.0, opts.size.w as f64, opts.size.h as f64);
        // SAFETY: on the main thread (checked in `open`) with a pool. The
        // window, view and layer are owned (+1) by the backend until
        // `destroy_window`; every other object is autoreleased or retained
        // by what takes it.
        let (window, view, layer) = unsafe {
            let window: Id = send!(window_class(), c"alloc");
            let window: Id = send!(window, c"initWithContentRect:styleMask:backing:defer:", rect, style, BACKING_BUFFERED, NO);
            if window.is_null() {
                return Err(io::Error::other("wisp: AppKit made no window"));
            }
            call!(window, c"setReleasedWhenClosed:", NO);
            let view: Id = send!(view_class(), c"alloc");
            let view: Id = send!(view, c"initWithFrame:", rect);
            // A layer of the backend's own (the view hosts it), whose
            // contents are the pixels.
            let layer: Id = send!(class(c"CALayer"), c"new");
            call!(view, c"setLayer:", layer);
            call!(view, c"setWantsLayer:", YES);
            call!(window, c"setContentView:", view);
            call!(window, c"setDelegate:", view);
            call!(window, c"setTitle:", ns_string(&opts.title));
            call!(window, c"setAcceptsMouseMovedEvents:", YES);
            if !opts.decorations {
                call!(window, c"setHasShadow:", YES);
            }
            if let Some(m) = opts.min_size {
                call!(window, c"setContentMinSize:", NSSize { width: m.w as f64, height: m.h as f64 });
            }
            // "Top" means the top of the layer's own coordinates (CALayer.h),
            // so the pixels stay at the top-left corner while the window
            // grows whichever way the layer is flipped.
            let flipped: Bool = send!(layer, c"contentsAreFlipped");
            call!(layer, c"setContentsGravity:", if flipped != NO { kCAGravityBottomLeft } else { kCAGravityTopLeft });
            let area: Id = send!(class(c"NSTrackingArea"), c"alloc");
            let options = TRACK_ENTERED_EXITED | TRACK_MOVED | TRACK_CURSOR | TRACK_IN_KEY_WINDOW | TRACK_IN_VISIBLE_RECT | TRACK_DURING_DRAG;
            let area: Id = send!(area, c"initWithRect:options:owner:userInfo:", NSRect::default(), options, view, NIL);
            call!(view, c"addTrackingArea:", area);
            call!(area, c"release");
            dnd::register(view);
            call!(window, c"center");
            (window, view, layer)
        };
        let win = Win {
            window,
            layer,
            size: (opts.size.w as f64, opts.size.h as f64),
            scale: 1.0,
            maximized: false,
            minimized: false,
            sent: None,
            cursor: Cursor::Default,
            hover: false,
            pointer: Point::ZERO,
            pixels: Vec::new(),
            px: (0, 0),
            frame_due: None,
            ime: None,
            marked: String::new(),
            key: None,
            drop: dnd::DropState::default(),
            access: access::WinAccess::default(),
        };
        with(|s| s.wins.insert(view as usize, win));
        // SAFETY: the window and view made above.
        unsafe {
            call!(window, c"makeKeyAndOrderFront:", NIL);
            let _: Bool = send!(window, c"makeFirstResponder:", view);
            let zoomed: Bool = send!(window, c"isZoomed");
            if opts.maximized && zoomed == NO {
                call!(window, c"zoom:", NIL);
            }
        }
        configure(view);
        Ok(view as Handle)
    }

    fn destroy_window(&mut self, w: Handle) {
        let view = w as usize as Id;
        // Messages sent while the window goes away are no longer reported.
        let Some(win) = with(|s| s.wins.remove(&(view as usize))) else { return };
        let _pool = Pool::new();
        // SAFETY: the window, view and layer the backend owns, released once.
        unsafe {
            call!(win.window, c"setDelegate:", NIL);
            call!(win.window, c"close");
            call!(win.window, c"release");
            call!(view, c"release");
            call!(win.layer, c"release");
        }
        access::destroyed(win.access);
    }

    fn set_title(&mut self, w: Handle, title: &str) {
        let Some(window) = with_win(w as usize as Id, |x, _| x.window) else { return };
        let _pool = Pool::new();
        // SAFETY: a live window; the title is autoreleased.
        unsafe { call!(window, c"setTitle:", ns_string(title)) };
    }

    fn set_cursor(&mut self, w: Handle, cursor: Cursor) {
        let over = with_win(w as usize as Id, |x, _| {
            let changed = x.cursor != cursor;
            x.cursor = cursor;
            x.hover && changed
        });
        if over == Some(true) {
            let _pool = Pool::new();
            show_cursor(cursor);
        }
    }

    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        let view = w as usize as Id;
        let Some((window, pointer)) = with_win(view, |x, _| (x.window, x.pointer)) else { return };
        let _pool = Pool::new();
        match r {
            WindowRequest::StartMove | WindowRequest::StartResize(_) => {
                // AppKit follows the pointer until the button is released,
                // and the view never sees the release: report it now.
                push(view, PlatformEvent::Pointer(w, PointerEvent { kind: PointerKind::Up(MouseButton::Left), pos: pointer, mods: Modifiers::default(), clicks: 1 }));
                if let WindowRequest::StartResize(edge) = r {
                    // SAFETY: a live window, on the main thread with a pool.
                    unsafe { resize_loop(self.app, window, edge) };
                } else {
                    let down = with(|s| s.last_down);
                    if down != 0 {
                        // SAFETY: the retained mouse-down that started this.
                        unsafe { call!(window, c"performWindowDragWithEvent:", down as Id) };
                    }
                }
            }
            // SAFETY: a live window; both take a sender, which may be nil.
            WindowRequest::Minimize => unsafe { call!(window, c"miniaturize:", NIL) },
            // SAFETY: as above.
            WindowRequest::ToggleMaximize => unsafe { call!(window, c"zoom:", NIL) },
            WindowRequest::Close => push(view, PlatformEvent::CloseRequested(w)),
        }
    }

    fn needs_client_decorations(&self, _w: Handle) -> bool {
        false
    }

    fn can_present(&self, w: Handle) -> bool {
        with_win(w as usize as Id, |x, _| {
            let (pw, ph) = x.pixel_size();
            !x.minimized && pw > 0 && ph > 0
        }) == Some(true)
    }

    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let view = w as usize as Id;
        let Some((mut pixels, (bw, bh), fresh, layer, scale, size)) = with_win(view, |x, _| {
            let px = x.pixel_size();
            let fresh = px != x.px;
            x.px = px;
            (std::mem::take(&mut x.pixels), px, fresh, x.layer, x.scale, x.size)
        }) else {
            return;
        };
        if bw <= 0 || bh <= 0 {
            return;
        }
        if fresh {
            pixels = vec![0; (bw * bh) as usize];
        }
        let full = [IRect::new(0, 0, bw, bh)];
        // A new buffer starts empty, so all of it is drawn.
        let rects: Vec<IRect> = if fresh { full.to_vec() } else { damage.unwrap_or(&full).to_vec() };
        draw(&mut Target::new(&mut pixels, bw, bh, bw as usize), &rects);
        let _pool = Pool::new();
        // SAFETY: the bytes are the buffer's, copied by CFDataCreate; the
        // image describes them exactly (bw by bh 32-bit pixels, rows of
        // bw * 4 bytes); every Core Foundation object made is released once
        // the layer holds the image.
        unsafe {
            let data = CFDataCreate(std::ptr::null(), pixels.as_ptr().cast(), (pixels.len() * 4) as isize);
            let provider = CGDataProviderCreateWithCFData(data);
            let image = CGImageCreate(bw as usize, bh as usize, 8, 32, bw as usize * 4, self.space, ALPHA_NONE_SKIP_FIRST | BYTE_ORDER_32_LITTLE, provider, std::ptr::null(), false, 0);
            // Shown as it is, without Core Animation's implicit fade.
            let ca = class(c"CATransaction");
            call!(ca, c"begin");
            call!(ca, c"setDisableActions:", YES);
            call!(layer, c"setContentsScale:", scale);
            call!(layer, c"setFrame:", NSRect::new(0.0, 0.0, size.0, size.1));
            call!(layer, c"setContents:", image as Id);
            call!(ca, c"commit");
            CGImageRelease(image);
            CGDataProviderRelease(provider);
            CFRelease(data);
        }
        with_win(view, |x, _| x.pixels = pixels);
    }

    fn request_frame(&mut self, w: Handle) {
        with_win(w as usize as Id, |x, _| {
            x.frame_due.get_or_insert(Instant::now() + FRAME_INTERVAL);
        });
    }

    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> io::Result<()> {
        let _pool = Pool::new();
        if with(|s| s.events.is_empty()) {
            let now = Instant::now();
            let mut deadline = timeout.map(|t| now + t);
            with(|s| {
                for d in s.wins.values().filter_map(|w| w.frame_due) {
                    deadline = Some(deadline.map_or(d, |x| x.min(d)));
                }
            });
            // SAFETY: NSDate's class methods return autoreleased dates.
            let until: Id = unsafe {
                match deadline {
                    None => send!(class(c"NSDate"), c"distantFuture"),
                    Some(d) => send!(class(c"NSDate"), c"dateWithTimeIntervalSinceNow:", d.saturating_duration_since(now).as_secs_f64()),
                }
            };
            let e = self.next_event(until);
            if !e.is_null() {
                self.dispatch(e);
            }
        }
        // Everything else already waiting.
        // SAFETY: distantPast returns an autoreleased date.
        let past: Id = unsafe { send!(class(c"NSDate"), c"distantPast") };
        loop {
            let _pool = Pool::new();
            let e = self.next_event(past);
            if e.is_null() {
                break;
            }
            self.dispatch(e);
        }
        let now = Instant::now();
        with(|s| {
            for (view, w) in s.wins.iter_mut() {
                if w.frame_due.is_some_and(|d| d <= now) {
                    w.frame_due = None;
                    s.events.push(PlatformEvent::Frame(*view as Handle));
                }
            }
            out.append(&mut s.events);
        });
        Ok(())
    }

    fn waker(&self) -> Waker {
        let app = self.app as usize;
        Arc::new(move || wake(app as Id))
    }

    fn clipboard_set(&mut self, text: String) {
        let _pool = Pool::new();
        // SAFETY: the general pasteboard and the type constant are AppKit's;
        // the string is autoreleased.
        unsafe {
            let pb: Id = send!(class(c"NSPasteboard"), c"generalPasteboard");
            let _: isize = send!(pb, c"clearContents");
            let _: Bool = send!(pb, c"setString:forType:", ns_string(&text), NSPasteboardTypeString);
        }
    }

    fn clipboard_get(&mut self) -> Option<String> {
        let _pool = Pool::new();
        // SAFETY: as in `clipboard_set`; the string is copied at once.
        unsafe {
            let pb: Id = send!(class(c"NSPasteboard"), c"generalPasteboard");
            let s: Id = send!(pb, c"stringForType:", NSPasteboardTypeString);
            (!s.is_null()).then(|| rust_string(s))
        }
    }

    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        let view = w as usize as Id;
        let Some((prev, composing)) = with_win(view, |x, _| (std::mem::replace(&mut x.ime, state.clone()), !x.marked.is_empty())) else { return };
        let changed = match (&prev, &state) {
            (Some(p), Some(n)) => p.id != n.id || p.serial != n.serial,
            (Some(_), None) => true,
            _ => false,
        };
        if composing && changed {
            // The field ended composing itself: the input method drops what
            // it was composing (cleared first, so nothing is committed).
            with_win(view, |x, _| x.marked.clear());
        }
        let _pool = Pool::new();
        // SAFETY: a live view, whose input context AppKit makes because the
        // view adopts NSTextInputClient.
        unsafe {
            let ctx: Id = send!(view, c"inputContext");
            if ctx.is_null() {
                return;
            }
            if composing && changed {
                call!(ctx, c"discardMarkedText");
            }
            if state.is_some() {
                call!(ctx, c"invalidateCharacterCoordinates");
            }
        }
    }

    fn access_session(&self) -> u32 {
        access::active().into()
    }

    fn update_access(&mut self, trees: Vec<(Handle, AccessTree)>) {
        for (w, tree) in trees {
            access::update(w as usize as Id, tree);
        }
    }

    fn drag_status(&mut self, w: Handle, accept: bool) {
        with_win(w as usize as Id, |x, _| x.drop.answer(accept));
        dnd::answered(w as usize as Id, accept);
    }

    fn start_drag(&mut self, w: Handle, data: DragData) {
        let view = w as usize as Id;
        if !dnd::begin(view, data) {
            push(view, PlatformEvent::DragEnded(w, false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_from_codes() {
        assert_eq!(key_of(0x24, "\r"), Key::Enter);
        assert_eq!(key_of(0x7A, "\u{F704}"), Key::F(1));
        assert_eq!(key_of(0x00, "A"), Key::Char('a'));
        assert_eq!(key_of(0x99, "\u{F704}"), Key::Unknown(0x99));
        assert_eq!(typed("a\u{F702}"), Some("a".into()));
        assert_eq!(typed("\u{1b}"), None);
    }
}
