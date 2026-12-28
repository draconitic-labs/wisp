//! The Windows backend: Win32 windows that show the software renderer's
//! pixels through GDI, keyboard and mouse input from window messages, input
//! methods through IMM, the clipboard, drag and drop through OLE, and
//! screen readers through UI Automation. It calls the system's DLLs
//! directly; there is no C library in between.

pub(crate) mod com;
mod dnd;
pub(crate) mod sys;
mod uia;

use super::{Backend, Handle, PlatformEvent, Waker, WindowOptions};
use crate::ui::access::AccessTree;
use crate::event::{Cursor, DragData, ImeEvent, ImeState, Key, KeyEvent, Modifiers, MouseButton, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::render::raster::Target;
use crate::ui::{ResizeEdge, WindowRequest};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sys::*;

/// Posted to the hidden window to wake the event loop.
const WM_WAKE: u32 = WM_APP + 1;
/// Without a frame clock, frames are paced at about 60 Hz, as on X11.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// Logical pixels one wheel notch scrolls, as on X11.
const WHEEL_STEP: f32 = 48.0;

thread_local! {
    /// What the window procedure shares with the backend. Windows calls the
    /// procedure from inside many of the calls the backend makes, so the
    /// backend never holds this borrowed across a call into Windows that
    /// may send a message.
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
}

#[derive(Default)]
struct Shared {
    wins: HashMap<HWND, Win>,
    events: Vec<PlatformEvent>,
    /// The app's drag is under way (on its own thread).
    dragging: bool,
    /// A wake arrived since the last wait. The pump that starts a wait can
    /// take a wake posted just before (by a message sent from this thread),
    /// and the wait must not then sleep past it.
    woken: bool,
}

struct Win {
    /// Resizable without a system frame: the client area covers the whole
    /// window.
    frameless: bool,
    style: u32,
    min_size: Option<Size>,
    /// Client size in pixels.
    size: (i32, i32),
    dpi: u32,
    maximized: bool,
    minimized: bool,
    /// The last `Configure` sent: size, dpi and maximized.
    sent: Option<((i32, i32), u32, bool)>,
    cursor: Cursor,
    /// The pointer is over the window, and its leaving is tracked.
    hover: bool,
    pointer: Point,
    dib: Option<Dib>,
    frame_due: Option<Instant>,
    ime: Option<ImeState>,
    /// The first half of a character outside the Basic Multilingual Plane,
    /// from a `WM_CHAR` of its own.
    high_surrogate: Option<u16>,
    drop: dnd::DropState,
}

impl Win {
    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

/// A window's pixels: a GDI bitmap whose memory the renderer draws into.
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Dib {
    fn new(w: i32, h: i32) -> Option<Dib> {
        let dc = create_compatible_dc(0);
        if dc == 0 {
            return None;
        }
        // Top-down rows of 32-bit pixels, 0xAARRGGBB as the renderer writes
        // them.
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..Default::default() },
            bmiColors: [0],
        };
        let mut bits = null_mut();
        // SAFETY: `bmi` and `bits` are live for the call; no file mapping.
        let bmp = unsafe { CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0) };
        if bmp == 0 || bits.is_null() {
            delete_dc(dc);
            return None;
        }
        let old = select_object(dc, bmp);
        Some(Dib { dc, bmp, old, bits: bits.cast(), w, h })
    }

    /// The pixels, `w` by `h`.
    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: CreateDIBSection allocated w * h 32-bit pixels at `bits`,
        // which stay valid until the bitmap is deleted in `drop`; `&mut self`
        // makes this the only view.
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        select_object(self.dc, self.old);
        delete_object(self.bmp);
        delete_dc(self.dc);
    }
}

fn with<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    SHARED.with(|s| f(&mut s.borrow_mut()))
}

/// Run `f` on one of the backend's windows and the event queue. `None` for
/// a window the backend does not know (yet), such as the hidden one.
fn with_win<R>(hwnd: HWND, f: impl FnOnce(&mut Win, &mut Vec<PlatformEvent>) -> R) -> Option<R> {
    SHARED.with(|s| {
        let mut s = s.try_borrow_mut().ok()?;
        let s = &mut *s;
        let w = s.wins.get_mut(&hwnd)?;
        Some(f(w, &mut s.events))
    })
}

fn push(hwnd: HWND, ev: PlatformEvent) {
    with_win(hwnd, |_, events| events.push(ev));
}

/// Text as Windows exchanges it: UTF-16, lines ending in CR LF, then a NUL.
fn to_windows_text(text: &str) -> Vec<u16> {
    text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain(std::iter::once(0)).collect()
}

/// Text from Windows, with lines ending in LF.
fn from_windows_text(units: &[u16]) -> String {
    String::from_utf16_lossy(units).replace("\r\n", "\n")
}

fn mods() -> Modifiers {
    let down = |vk: i32| key_state(vk) < 0;
    Modifiers { shift: down(VK_SHIFT), ctrl: down(VK_CONTROL), alt: down(VK_MENU), logo: down(VK_LWIN) || down(VK_RWIN) }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// The key a virtual-key code names; for keys that type, the character
/// they type in the current layout without modifiers.
fn vk_to_key(vk: u32) -> Key {
    match vk {
        VK_BACK => Key::Backspace,
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        0x10 | VK_LSHIFT | VK_RSHIFT => Key::Shift,
        0x11 | VK_LCONTROL | VK_RCONTROL => Key::Control,
        0x12 | VK_LMENU | VK_RMENU => Key::Alt,
        VK_CAPITAL => Key::CapsLock,
        VK_ESCAPE => Key::Escape,
        VK_SPACE => Key::Space,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_END => Key::End,
        VK_HOME => Key::Home,
        VK_LEFT => Key::Left,
        VK_UP => Key::Up,
        VK_RIGHT => Key::Right,
        VK_DOWN => Key::Down,
        VK_INSERT => Key::Insert,
        VK_DELETE => Key::Delete,
        0x5B | 0x5C => Key::Logo,
        VK_APPS => Key::Menu,
        VK_F1..=VK_F24 => Key::F((vk - VK_F1 + 1) as u8),
        _ => {
            // The high bit marks a dead key.
            let c = map_virtual_key(vk, MAPVK_VK_TO_CHAR) & 0x7fff_ffff;
            char::from_u32(c).filter(|c| *c != '\0' && !c.is_control()).map_or(Key::Unknown(vk), |c| Key::Char(lower(c)))
        }
    }
}

fn load_cursor(c: Cursor) -> HCURSOR {
    let id = match c {
        Cursor::Default => IDC_ARROW,
        Cursor::Pointer | Cursor::Grab => IDC_HAND,
        Cursor::Text => IDC_IBEAM,
        Cursor::Grabbing | Cursor::Move => IDC_SIZEALL,
        Cursor::Crosshair => IDC_CROSS,
        Cursor::NotAllowed => IDC_NO,
        Cursor::ResizeEW => IDC_SIZEWE,
        Cursor::ResizeNS => IDC_SIZENS,
        Cursor::ResizeNWSE => IDC_SIZENWSE,
        Cursor::ResizeNESW => IDC_SIZENESW,
        Cursor::Wait => IDC_WAIT,
    };
    system_cursor(id)
}

/// The window size that gives a client area of `w` by `h` pixels.
fn outer_size(style: u32, frameless: bool, w: i32, h: i32, dpi: u32) -> (i32, i32) {
    if frameless {
        return (w, h);
    }
    let r = adjust_window_rect(RECT { left: 0, top: 0, right: w, bottom: h }, style, 0, dpi);
    (r.right - r.left, r.bottom - r.top)
}

/// Byte offset in `s` of the character `units` UTF-16 code units in.
fn byte_at_unit(s: &str, units: usize) -> usize {
    let mut u = 0;
    for (i, c) in s.char_indices() {
        if u >= units {
            return i;
        }
        u += c.len_utf16();
    }
    s.len()
}

/// Tell the runtime the window's size, scale and state if they changed.
fn configure(hwnd: HWND) {
    with_win(hwnd, |w, events| {
        if w.minimized || w.size.0 <= 0 || w.size.1 <= 0 {
            return;
        }
        let key = (w.size, w.dpi, w.maximized);
        if w.sent == Some(key) {
            return;
        }
        w.sent = Some(key);
        let s = w.scale();
        let size = Size::new(w.size.0 as f32 / s, w.size.1 as f32 / s);
        events.push(PlatformEvent::Configure { window: hwnd as Handle, size, scale: s, maximized: w.maximized });
    });
}

fn pointer_at(hwnd: HWND, kind: PointerKind, x: i32, y: i32) {
    let mods = mods();
    with_win(hwnd, |w, events| {
        let s = w.scale();
        w.pointer = Point::new(x as f32 / s, y as f32 / s);
        events.push(PlatformEvent::Pointer(hwnd as Handle, PointerEvent { kind, pos: w.pointer, mods, clicks: 1 }));
    });
}

/// Show the window's pixels where Windows asks.
fn paint(hwnd: HWND) {
    let (dc, ps) = begin_paint(hwnd);
    let r = ps.rcPaint;
    with_win(hwnd, |w, _| {
        let (dw, dh) = w.dib.as_ref().map_or((0, 0), |d| (d.w, d.h));
        if let Some(d) = &w.dib {
            bit_blt(dc, r.left, r.top, r.right.min(dw) - r.left, r.bottom.min(dh) - r.top, d.dc, r.left, r.top, SRCCOPY);
        }
        // Past the pixels drawn so far: the window grew and the app has
        // not drawn the new size yet.
        let brush = sys_color_brush(COLOR_WINDOW);
        if r.right > dw {
            fill_rect(dc, &RECT { left: dw.max(r.left), ..r }, brush);
        }
        if r.bottom > dh {
            fill_rect(dc, &RECT { top: dh.max(r.top), right: r.right.min(dw), ..r }, brush);
        }
    });
    end_paint(hwnd, &ps);
}

fn key_down(hwnd: HWND, msg: u32, vk: u32, lp: LPARAM) -> Option<LRESULT> {
    if vk == VK_PROCESSKEY {
        return Some(0); // the input method took the key
    }
    // The character messages TranslateMessage posted for this key, before
    // any later key's.
    let mut units = Vec::new();
    for (lo, hi) in [(WM_CHAR, WM_DEADCHAR), (WM_SYSCHAR, WM_SYSDEADCHAR)] {
        while let Some(m) = peek_message(hwnd, lo, hi) {
            if m.message == WM_CHAR || m.message == WM_SYSCHAR {
                units.push(m.wParam as u16);
            }
        }
    }
    let typed: String = char::decode_utf16(units).filter_map(Result::ok).filter(|c| !c.is_control()).collect();
    let mut mods = mods();
    let text = if typed.is_empty() {
        None
    } else if mods.ctrl && mods.alt {
        // AltGr, which Windows reports as Ctrl and Alt.
        mods.ctrl = false;
        mods.alt = false;
        Some(typed)
    } else if mods.ctrl || mods.alt || mods.logo {
        None
    } else {
        Some(typed)
    };
    let key = match vk {
        // A character typed by a program (SendInput) rather than a key.
        VK_PACKET => text.as_deref().and_then(|t| t.chars().next()).map_or(Key::Unknown(vk), |c| Key::Char(lower(c))),
        _ => vk_to_key(vk),
    };
    let repeat = (lp >> 30) & 1 == 1;
    push(hwnd, PlatformEvent::Key(hwnd as Handle, KeyEvent { key, text, mods, repeat }));
    // Alt+F4 closes the window, through WM_SYSCOMMAND.
    if msg == WM_SYSKEYDOWN && vk == VK_F4 {
        return None;
    }
    Some(0)
}

/// A character that did not follow a key press (from an input method's
/// fallback, or another program).
fn stray_char(hwnd: HWND, unit: u16) {
    let c = with_win(hwnd, |w, _| {
        if (0xD800..0xDC00).contains(&unit) {
            w.high_surrogate = Some(unit);
            return None;
        }
        let units = match w.high_surrogate.take() {
            Some(hi) if (0xDC00..0xE000).contains(&unit) => vec![hi, unit],
            _ => vec![unit],
        };
        char::decode_utf16(units).next()?.ok()
    });
    if let Some(c) = c.flatten().filter(|c| !c.is_control()) {
        let mods = Modifiers { shift: mods().shift, ..Default::default() };
        push(hwnd, PlatformEvent::Key(hwnd as Handle, KeyEvent { key: Key::Char(lower(c)), text: Some(c.to_string()), mods, repeat: false }));
    }
}

/// Place the input method's windows at the caret of the focused field.
fn ime_place(hwnd: HWND) {
    let Some((caret, s)) = with_win(hwnd, |w, _| w.ime.as_ref().map(|st| (st.caret, w.scale()))).flatten() else { return };
    let (x, y) = ((caret.x * s).round() as i32, (caret.y * s).round() as i32);
    let (w, h) = ((caret.w * s).round().max(1.0) as i32, (caret.h * s).round() as i32);
    let himc = imm_get_context(hwnd);
    if himc == 0 {
        return;
    }
    imm_set_composition_window(himc, &COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x, y }, ..Default::default() });
    let area = RECT { left: x, top: y, right: x + w, bottom: y + h };
    imm_set_candidate_window(himc, &CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_EXCLUDE, ptCurrentPos: POINT { x, y: y + h }, rcArea: area });
    imm_release_context(hwnd, himc);
}

fn ime_composition(hwnd: HWND, lp: LPARAM) -> Option<LRESULT> {
    let flags = lp as u32;
    let himc = imm_get_context(hwnd);
    if himc == 0 {
        return None;
    }
    let mut evs = Vec::new();
    if flags & GCS_RESULTSTR != 0 {
        evs.push(ImeEvent::Commit(composition_string(himc, GCS_RESULTSTR)));
    }
    if flags & GCS_COMPSTR != 0 {
        let text = composition_string(himc, GCS_COMPSTR);
        let units = if flags & GCS_CURSORPOS != 0 { composition_cursor(himc) } else { usize::MAX };
        let c = byte_at_unit(&text, units);
        evs.push(ImeEvent::Preedit { text, cursor: Some((c, c)) });
    } else if flags & GCS_RESULTSTR == 0 {
        // Composing was cancelled.
        evs.push(ImeEvent::Preedit { text: String::new(), cursor: None });
    }
    imm_release_context(hwnd, himc);
    with_win(hwnd, |_, events| events.extend(evs.into_iter().map(|e| PlatformEvent::Ime(hwnd as Handle, e))));
    Some(0)
}

/// The window procedure: what Windows tells every window of the backend.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match on_message(hwnd, msg, wp, lp) {
        Some(r) => r,
        // SAFETY: the message Windows sent, passed on unchanged.
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Handle a message, or `None` to leave it to Windows.
fn on_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let h = hwnd as Handle;
    match msg {
        WM_CLOSE => {
            push(hwnd, PlatformEvent::CloseRequested(h));
            Some(0)
        }
        WM_ERASEBKGND => Some(1),
        WM_PAINT => {
            paint(hwnd);
            Some(0)
        }
        WM_SIZE => {
            with_win(hwnd, |w, _| {
                w.minimized = wp == SIZE_MINIMIZED;
                if !w.minimized {
                    w.size = (loword(lp as usize) as i32, hiword(lp as usize) as i32);
                    w.maximized = wp == SIZE_MAXIMIZED;
                }
            });
            configure(hwnd);
            Some(0)
        }
        WM_DPICHANGED => {
            with_win(hwnd, |w, _| w.dpi = loword(wp) as u32);
            // The size Windows suggests keeps the window's logical size.
            // SAFETY: for WM_DPICHANGED, `lp` points to a RECT.
            let r = unsafe { *(lp as *const RECT) };
            set_window_pos(hwnd, 0, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            configure(hwnd);
            Some(0)
        }
        WM_GETMINMAXINFO => {
            let (min, style, frameless, dpi) = with_win(hwnd, |w, _| w.min_size.map(|m| (m, w.style, w.frameless, w.dpi))).flatten()?;
            let s = dpi as f32 / 96.0;
            let (x, y) = outer_size(style, frameless, (min.w * s).ceil() as i32, (min.h * s).ceil() as i32, dpi);
            // SAFETY: for WM_GETMINMAXINFO, `lp` points to a MINMAXINFO.
            unsafe { (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x, y } };
            Some(0)
        }
        WM_NCCALCSIZE if with_win(hwnd, |w, _| w.frameless) == Some(true) => {
            // The client area covers the window. A maximized window's frame
            // lies off the screen, so its client area stops at the edges of
            // the monitor's work area. The rectangle comes first in both
            // forms of the message (`NCCALCSIZE_PARAMS` or a bare `RECT`).
            if is_zoomed(hwnd) != 0 {
                // SAFETY: for WM_NCCALCSIZE, `lp` points to a RECT or to an
                // NCCALCSIZE_PARAMS, whose first field is the RECT.
                let r = unsafe { &mut *(lp as *mut RECT) };
                if let Some(w) = work_area(r) {
                    *r = RECT { left: r.left.max(w.left), top: r.top.max(w.top), right: r.right.min(w.right), bottom: r.bottom.min(w.bottom) };
                }
            }
            Some(0)
        }
        WM_SETCURSOR if lp & 0xffff == HTCLIENT => {
            let c = with_win(hwnd, |w, _| w.cursor)?;
            set_cursor(load_cursor(c));
            Some(1)
        }
        WM_MOUSEMOVE => {
            if with_win(hwnd, |w, _| !std::mem::replace(&mut w.hover, true)) == Some(true) {
                track_leave(hwnd);
            }
            let (x, y) = point_of(lp);
            pointer_at(hwnd, PointerKind::Move, x, y);
            Some(0)
        }
        WM_MOUSELEAVE => {
            let mods = mods();
            with_win(hwnd, |w, events| {
                w.hover = false;
                events.push(PlatformEvent::Pointer(h, PointerEvent { kind: PointerKind::Leave, pos: w.pointer, mods, clicks: 1 }));
            });
            Some(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let button = match msg {
                WM_LBUTTONDOWN | WM_LBUTTONUP => MouseButton::Left,
                WM_RBUTTONDOWN | WM_RBUTTONUP => MouseButton::Right,
                WM_MBUTTONDOWN | WM_MBUTTONUP => MouseButton::Middle,
                _ if hiword(wp) == 1 => MouseButton::Back,
                _ => MouseButton::Forward,
            };
            let down = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN);
            // Keep the pointer's events while a button is held, outside the
            // window too.
            if down {
                set_capture(hwnd);
            }
            let (x, y) = point_of(lp);
            pointer_at(hwnd, if down { PointerKind::Down(button) } else { PointerKind::Up(button) }, x, y);
            if !down && wp & (MK_LBUTTON | MK_RBUTTON | MK_MBUTTON | MK_XBUTTON1 | MK_XBUTTON2) == 0 {
                release_capture();
            }
            Some(if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP) { 1 } else { 0 })
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let notches = hiword(wp) as i16 as f32 / WHEEL_DELTA;
            // The wheel's position is on the screen.
            let (x, y) = point_of(lp);
            let p = screen_to_client(hwnd, POINT { x, y });
            let kind = if msg == WM_MOUSEWHEEL { PointerKind::Wheel { dx: 0.0, dy: -notches * WHEEL_STEP } } else { PointerKind::Wheel { dx: notches * WHEEL_STEP, dy: 0.0 } };
            pointer_at(hwnd, kind, p.x, p.y);
            Some(0)
        }
        // Keys come to the app's thread, not to the drag's.
        WM_KEYDOWN if wp as u32 == VK_ESCAPE && SHARED.with(|s| s.try_borrow().is_ok_and(|s| s.dragging)) => {
            dnd::cancel();
            Some(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => key_down(hwnd, msg, wp as u32, lp),
        // Releasing Alt would otherwise enter the window menu.
        WM_KEYUP | WM_SYSKEYUP => Some(0),
        WM_CHAR => {
            stray_char(hwnd, wp as u16);
            Some(0)
        }
        WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR => Some(0),
        WM_SETFOCUS | WM_KILLFOCUS => {
            push(hwnd, PlatformEvent::Focus(h, msg == WM_SETFOCUS));
            Some(0)
        }
        // The app shows what is being composed itself.
        // SAFETY: WM_IME_SETCONTEXT's `lp` holds flags, not a pointer.
        WM_IME_SETCONTEXT => Some(unsafe { DefWindowProcW(hwnd, msg, wp, lp & !ISC_SHOWUICOMPOSITIONWINDOW) }),
        WM_IME_STARTCOMPOSITION => {
            ime_place(hwnd);
            Some(0)
        }
        WM_IME_COMPOSITION => ime_composition(hwnd, lp),
        WM_IME_ENDCOMPOSITION => {
            push(hwnd, PlatformEvent::Ime(h, ImeEvent::Preedit { text: String::new(), cursor: None }));
            Some(0)
        }
        WM_IME_CHAR => Some(0),
        WM_WAKE => {
            with(|s| s.woken = true);
            Some(0)
        }
        WM_GETOBJECT => Some(uia::get_object(hwnd, wp, lp)),
        WM_DESTROY => {
            uia::destroyed(hwnd);
            None
        }
        dnd::WM_DRAG_DONE => {
            let _ = SHARED.with(|s| s.try_borrow_mut().map(|mut s| s.dragging = false));
            push(wp as HWND, PlatformEvent::DragEnded(wp as Handle, lp != 0));
            Some(0)
        }
        _ => None,
    }
}

pub struct Windows {
    class: Vec<u16>,
    inst: HINSTANCE,
    /// A message-only window: the waker posts to it, it owns what the app
    /// puts on the clipboard, and it hears when the app's drag ends.
    hidden: HWND,
    /// OLE is set up on the thread, so windows can be drop targets (not
    /// when the app chose another COM apartment first).
    ole: bool,
}

/// Open the Windows backend.
pub fn open() -> io::Result<Box<dyn Backend>> {
    Ok(Box::new(Windows::open()?))
}

impl Windows {
    pub fn open() -> io::Result<Windows> {
        // Real pixels on every monitor; fails harmlessly when a manifest
        // already chose.
        set_dpi_awareness(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let inst = module_handle();
        let class = wide("wisp");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: system_icon(IDI_APPLICATION),
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: 0,
        };
        // A second backend in the process finds the class registered.
        const ERROR_CLASS_ALREADY_EXISTS: i32 = 1410;
        // SAFETY: `wc` and the class name it points to are live for the
        // call; Windows copies them.
        if unsafe { RegisterClassExW(&wc) } == 0 && io::Error::last_os_error().raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS) {
            return Err(io::Error::last_os_error());
        }
        let hidden = create_window(&class, &[0], 0, 0, 0, HWND_MESSAGE, inst);
        if hidden == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Windows { class, inst, hidden, ole: dnd::init() })
    }

    /// Dispatch every message waiting, which runs the window procedure.
    fn pump(&mut self) {
        while let Some(m) = peek_message(0, 0, 0) {
            if m.message != WM_QUIT {
                dispatch(&m);
            }
        }
    }

    /// Another program may hold the clipboard for a moment.
    fn open_clipboard(&self) -> bool {
        for _ in 0..10 {
            if open_clipboard(self.hidden) != 0 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        let wins: Vec<HWND> = with(|s| s.wins.keys().copied().collect());
        for w in wins {
            self.destroy_window(w as Handle);
        }
        destroy_window(self.hidden);
        if self.ole {
            dnd::uninit();
        }
    }
}

/// Create a window of class `class` (both strings NUL-terminated).
fn create_window(class: &[u16], title: &[u16], style: u32, w: i32, h: i32, parent: HWND, inst: HINSTANCE) -> HWND {
    assert!(class.last() == Some(&0) && title.last() == Some(&0));
    let (x, y) = if parent == HWND_MESSAGE { (0, 0) } else { (CW_USEDEFAULT, CW_USEDEFAULT) };
    // SAFETY: both strings are NUL-terminated and live for the call; no
    // creation data is passed.
    unsafe { CreateWindowExW(0, class.as_ptr(), title.as_ptr(), style, x, y, w, h, parent, 0, inst, null_mut()) }
}

impl Backend for Windows {
    fn create_window(&mut self, opts: &WindowOptions) -> io::Result<Handle> {
        if let Some(e) = opts.role_unsupported("Windows") {
            return Err(e);
        }
        let frameless = !opts.decorations && opts.resizable;
        let style = match (opts.decorations, opts.resizable) {
            (_, true) => WS_OVERLAPPEDWINDOW,
            (true, false) => WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX),
            (false, false) => WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX,
        };
        let px = |dpi: u32| {
            let s = dpi as f32 / 96.0;
            ((opts.size.w * s).round() as i32, (opts.size.h * s).round() as i32)
        };
        let dpi = dpi_for_system();
        let (cw, ch) = px(dpi);
        let (ow, oh) = outer_size(style, frameless, cw, ch, dpi);
        let hwnd = create_window(&self.class, &wide(&opts.title), style, ow, oh, 0, self.inst);
        if hwnd == 0 {
            return Err(io::Error::last_os_error());
        }
        let wdpi = match dpi_for_window(hwnd) {
            0 => dpi,
            d => d,
        };
        let win = Win { frameless, style, min_size: opts.min_size, size: (0, 0), dpi: wdpi, maximized: false, minimized: false, sent: None, cursor: Cursor::Default, hover: false, pointer: Point::ZERO, dib: None, frame_due: None, ime: None, high_surrogate: None, drop: Default::default() };
        with(|s| s.wins.insert(hwnd, win));
        if self.ole {
            dnd::register(hwnd);
        }
        // On another monitor than the primary one the scale differs; a
        // frameless window drops its frame only once it is known.
        if wdpi != dpi || frameless {
            let (cw, ch) = px(wdpi);
            let (ow, oh) = outer_size(style, frameless, cw, ch, wdpi);
            set_window_pos(hwnd, 0, 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
        // No input method until a text field has focus.
        imm_associate(hwnd, 0, 0);
        show_window(hwnd, if opts.maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
        let r = client_rect(hwnd);
        let maximized = is_zoomed(hwnd) != 0;
        with_win(hwnd, |w, _| {
            w.size = (r.right - r.left, r.bottom - r.top);
            w.maximized = maximized;
        });
        configure(hwnd);
        Ok(hwnd as Handle)
    }

    fn destroy_window(&mut self, w: Handle) {
        let hwnd = w as HWND;
        // Messages sent while the window goes away are no longer reported.
        let win = with(|s| s.wins.remove(&hwnd));
        if win.is_some() {
            dnd::revoke(hwnd);
            destroy_window(hwnd);
        }
    }

    fn set_title(&mut self, w: Handle, title: &str) {
        set_window_text(w as HWND, title);
    }

    fn set_cursor(&mut self, w: Handle, cursor: Cursor) {
        let over = with_win(w as HWND, |x, _| {
            x.cursor = cursor;
            x.hover
        });
        // During the app's drag the cursor shows the drop's effect.
        if over == Some(true) && !with(|s| s.dragging) {
            set_cursor(load_cursor(cursor));
        }
    }

    fn drag_status(&mut self, w: Handle, accept: bool) {
        with_win(w as HWND, |x, _| x.drop.answer(accept));
    }

    fn start_drag(&mut self, w: Handle, data: DragData) {
        // One drag at a time; the button that started one is still held.
        let busy = with(|s| std::mem::replace(&mut s.dragging, true));
        if busy || !dnd::start(w as HWND, data, self.hidden) {
            if !busy {
                with(|s| s.dragging = false);
            }
            push(w as HWND, PlatformEvent::DragEnded(w, false));
        }
    }

    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        let hwnd = w as HWND;
        let hit = match r {
            WindowRequest::StartMove => HTCAPTION,
            WindowRequest::StartResize(e) => match e {
                ResizeEdge::Left => 10,
                ResizeEdge::Right => 11,
                ResizeEdge::Top => 12,
                ResizeEdge::TopLeft => 13,
                ResizeEdge::TopRight => 14,
                ResizeEdge::Bottom => 15,
                ResizeEdge::BottomLeft => 16,
                ResizeEdge::BottomRight => 17,
            },
            WindowRequest::Minimize => {
                show_window(hwnd, SW_MINIMIZE);
                return;
            }
            WindowRequest::ToggleMaximize => {
                show_window(hwnd, if is_zoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
                return;
            }
            WindowRequest::Close => {
                push(hwnd, PlatformEvent::CloseRequested(w));
                return;
            }
        };
        // Windows moves or resizes the window until the button is released,
        // and the window never sees the release: report it now.
        let mods = mods();
        with_win(hwnd, |x, events| events.push(PlatformEvent::Pointer(w, PointerEvent { kind: PointerKind::Up(MouseButton::Left), pos: x.pointer, mods, clicks: 1 })));
        let p = cursor_pos();
        release_capture();
        // SAFETY: WM_NCLBUTTONDOWN carries a hit-test code and a screen
        // position, no pointers.
        unsafe { SendMessageW(hwnd, WM_NCLBUTTONDOWN, hit, ((p.y as u16 as isize) << 16) | p.x as u16 as isize) };
    }

    fn needs_client_decorations(&self, _w: Handle) -> bool {
        false
    }

    fn can_present(&self, w: Handle) -> bool {
        with_win(w as HWND, |x, _| !x.minimized && x.size.0 > 0 && x.size.1 > 0) == Some(true)
    }

    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let hwnd = w as HWND;
        let Some(((bw, bh), old)) = with_win(hwnd, |x, _| (x.size, x.dib.take())) else { return };
        if bw <= 0 || bh <= 0 {
            with_win(hwnd, |x, _| x.dib = old);
            return;
        }
        let fresh = old.as_ref().is_none_or(|d| (d.w, d.h) != (bw, bh));
        let dib = if fresh { Dib::new(bw, bh) } else { old };
        let Some(mut d) = dib else { return };
        let full = [IRect::new(0, 0, bw, bh)];
        // A new bitmap starts empty, so all of it is drawn.
        let rects: Vec<IRect> = if fresh { full.to_vec() } else { damage.unwrap_or(&full).to_vec() };
        draw(&mut Target::new(d.pixels(), bw, bh, bw as usize), &rects);
        let dc = get_dc(hwnd);
        for r in &rects {
            bit_blt(dc, r.x, r.y, r.w, r.h, d.dc, r.x, r.y, SRCCOPY);
        }
        release_dc(hwnd, dc);
        with_win(hwnd, |x, _| x.dib = Some(d));
    }

    fn request_frame(&mut self, w: Handle) {
        with_win(w as HWND, |x, _| {
            x.frame_due.get_or_insert(Instant::now() + FRAME_INTERVAL);
        });
    }

    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> io::Result<()> {
        self.pump();
        if with(|s| s.events.is_empty() && !std::mem::take(&mut s.woken)) && !uia::pending() {
            let now = Instant::now();
            let mut deadline = timeout.map(|t| now + t);
            with(|s| {
                for d in s.wins.values().filter_map(|w| w.frame_due) {
                    deadline = Some(deadline.map_or(d, |x| x.min(d)));
                }
            });
            let ms = deadline.map_or(INFINITE, |d| d.saturating_duration_since(now).as_micros().div_ceil(1000).min(INFINITE as u128 - 1) as u32);
            wait_for_messages(ms);
            self.pump();
        }
        with(|s| s.woken = false);
        let now = Instant::now();
        with(|s| {
            for (hwnd, w) in s.wins.iter_mut() {
                if w.frame_due.is_some_and(|d| d <= now) {
                    w.frame_due = None;
                    s.events.push(PlatformEvent::Frame(*hwnd as Handle));
                }
            }
            out.append(&mut s.events);
        });
        out.extend(uia::take_actions());
        Ok(())
    }

    fn waker(&self) -> Waker {
        let hidden = self.hidden;
        Arc::new(move || {
            post_message(hidden, WM_WAKE, 0, 0);
        })
    }

    fn clipboard_set(&mut self, text: String) {
        let mem = global_copy(&to_windows_text(&text));
        if !self.open_clipboard() {
            if mem != 0 {
                global_free(mem);
            }
            return;
        }
        empty_clipboard();
        // The clipboard owns the memory once it takes it.
        if mem != 0 && set_clipboard_data(CF_UNICODETEXT, mem) == 0 {
            global_free(mem);
        }
        close_clipboard();
    }

    fn clipboard_get(&mut self) -> Option<String> {
        if clipboard_has(CF_UNICODETEXT) == 0 || !self.open_clipboard() {
            return None;
        }
        let out = global_units(clipboard_data(CF_UNICODETEXT)).map(|u| from_windows_text(&u));
        close_clipboard();
        out
    }

    fn access_session(&self) -> u32 {
        uia::active().into()
    }

    fn update_access(&mut self, trees: Vec<(Handle, AccessTree)>) {
        for (w, tree) in trees {
            uia::update(w as HWND, tree);
        }
    }

    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        let hwnd = w as HWND;
        let Some(prev) = with_win(hwnd, |x, _| std::mem::replace(&mut x.ime, state.clone())) else { return };
        let wants = |s: &Option<ImeState>| s.as_ref().is_some_and(|s| !s.password);
        if wants(&state) != wants(&prev) {
            // A password field gets no input method, as no field does.
            imm_associate(hwnd, 0, if wants(&state) { IACE_DEFAULT } else { 0 });
        }
        if let (Some(p), Some(n)) = (&prev, &state) {
            if p.id != n.id || p.serial != n.serial {
                // The field ended composing itself: drop what the input
                // method was composing.
                let himc = imm_get_context(hwnd);
                if himc != 0 {
                    imm_notify(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                    imm_release_context(hwnd, himc);
                }
            }
        }
        if wants(&state) {
            ime_place(hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_offsets_count_utf16_units() {
        assert_eq!(byte_at_unit("한a😀b", 0), 0);
        assert_eq!(byte_at_unit("한a😀b", 2), 4);
        assert_eq!(byte_at_unit("한a😀b", 4), 8);
        assert_eq!(byte_at_unit("한a😀b", usize::MAX), 9);
    }
}
