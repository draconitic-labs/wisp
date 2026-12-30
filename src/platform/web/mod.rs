//! WebAssembly backend: wisp in a web page.
//!
//! The program is an ordinary one built for `wasm32-wasip1`. WASI gives it a
//! clock, an environment and files (fonts are found in the same folders as
//! anywhere); the page gives it windows. Both are plain imports, so a few
//! hundred lines of JavaScript are the whole host (`web/`).
//!
//! A page cannot wait inside a call, so the loop is turned inside out:
//! [`run`](crate::run) sets the app up and returns, and the page calls
//! `wisp_turn` when something happened or the time it returned has passed.
//! Every window is a rectangle of straight RGBA pixels the page puts on a
//! canvas; only what changed is converted and handed over.

use super::touch::{Phase, Touch};
use super::{Anchor, Backend, Handle, KeyboardMode, Layer, OutputInfo, PlatformEvent, SurfaceRole, Waker, WindowOptions};
use crate::event::{Cursor, DragData, DragKind, ImeEvent, ImeState, Key, KeyEvent, Modifiers, MouseButton, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::render::raster::Target;
use crate::ui::{ResizeEdge, WindowRequest};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[link(wasm_import_module = "wisp")]
unsafe extern "C" {
    /// A new window, described as one JSON object.
    fn window_open(id: u32, json: *const u8, len: usize);
    fn window_close(id: u32);
    fn window_title(id: u32, text: *const u8, len: usize);
    fn window_cursor(id: u32, name: *const u8, len: usize);
    /// 0 move, 1 minimize, 2 maximize or restore, 3 close, 4..=11 resize.
    fn window_request(id: u32, what: u32);
    /// `w`×`h` straight RGBA pixels, of which the rectangles (x, y, w, h)
    /// changed.
    fn window_present(id: u32, w: u32, h: u32, pixels: *const u32, rects: *const i32, count: usize);
    fn request_frame(id: u32);
    /// Call `wisp_turn` soon.
    fn wake();
    fn clipboard_set(text: *const u8, len: usize);
    /// The focused text field's caret, or that there is none (`on` = 0).
    /// Flags: 1 password, 2 several lines.
    fn text_field(id: u32, on: u32, x: f32, y: f32, w: f32, h: f32, flags: u32);
    /// A drag out of the window: 0 text, 1 files (one path a line).
    fn drag_start(id: u32, kind: u32, data: *const u8, len: usize);
}

struct Window {
    size: Size,
    scale: f32,
    pixels: Vec<u32>,
    /// The same pixels as the page reads them.
    rgba: Vec<u32>,
    shown: bool,
}

#[derive(Default)]
struct Shared {
    events: Vec<PlatformEvent>,
    clipboard: String,
    /// What the page passes to the next call.
    text: Vec<u8>,
    touch: Touch,
    /// The window the fingers are on.
    touched: Handle,
    /// Windows wisp draws the title bar and frame of.
    framed: Vec<Handle>,
}

impl Shared {
    fn fingers(&mut self, out: Vec<(PointerKind, Point)>) {
        let w = self.touched;
        self.events.extend(out.into_iter().map(|(kind, pos)| PlatformEvent::Pointer(w, PointerEvent { kind, pos, mods: Modifiers::default(), clicks: 1 })));
    }
}

/// One turn of a running app's loop.
type Turn = Box<dyn FnMut() -> Option<Duration>>;
/// Work an app asked for with [`crate::Ctx::spawn`]: one piece a turn, so the page
/// draws in between. A page has no threads to put it on.
type Job = Box<dyn FnOnce()>;

thread_local! {
    static SHARED: RefCell<Shared> = RefCell::new(Shared::default());
    static TURNS: RefCell<Vec<Turn>> = const { RefCell::new(Vec::new()) };
    static JOBS: RefCell<VecDeque<Job>> = const { RefCell::new(VecDeque::new()) };
}

pub(crate) fn keep_running(turn: impl FnMut() -> Option<Duration> + 'static) {
    TURNS.with(|t| t.borrow_mut().push(Box::new(turn)));
    wake_page();
}

pub(crate) fn later(job: impl FnOnce() + 'static) {
    JOBS.with(|j| j.borrow_mut().push_back(Box::new(job)));
    wake_page();
}

fn wake_page() {
    // SAFETY: the import takes no arguments and only sets a timer.
    unsafe { wake() }
}

/// Room for `len` bytes the page is about to pass, such as a key's text or
/// a dropped file's path.
#[unsafe(no_mangle)]
pub extern "C" fn wisp_text(len: usize) -> *mut u8 {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        s.text = vec![0; len];
        s.text.as_mut_ptr()
    })
}

/// Something happened in the page. `kind` says what the other arguments are:
///
/// | kind | | a, b, c, d |
/// |---|---|---|
/// | 0 | window size | width, height, scale, maximized |
/// | 1 | close asked for | |
/// | 2 | time for a frame | |
/// | 3 | repaint all | |
/// | 4 | pointer moved | x, y, modifiers |
/// | 5, 6 | button down, up | x, y, modifiers, button |
/// | 7 | wheel | dx, dy, modifiers, x + y × 65536 |
/// | 8 | pointer left | |
/// | 9 | key; its text is passed | key, modifiers, repeat |
/// | 10 | keyboard focus | 0 or 1 |
/// | 11 | outputs; one a line is passed | |
/// | 12 | the clipboard; its text is passed | |
/// | 13 | layer surface closed | |
/// | 14 | input method: composing text passed | |
/// | 15 | input method: finished text passed | |
/// | 16 | delete around the caret | before, after (bytes) |
/// | 17 | drag over | x, y, 0 text or 1 files |
/// | 18 | drag left | |
/// | 19 | dropped; paths or text passed | x, y, 0 or 1 |
/// | 20 | drag out ended | 0 or 1 |
/// | 21, 22, 23, 24 | finger down, moved, up, taken away | x, y, its id |
/// | 25 | whether wisp draws a title bar and frame | 0 or 1 |
#[unsafe(no_mangle)]
pub extern "C" fn wisp_event(kind: u32, id: u32, a: f64, b: f64, c: f64, d: f64) {
    SHARED.with(|s| {
        let mut s = s.borrow_mut();
        let w = id as Handle;
        let pos = Point::new(a as f32, b as f32);
        let text = |s: &mut Shared| String::from_utf8_lossy(&std::mem::take(&mut s.text)).into_owned();
        let pointer = |kind, pos, mods: f64| PlatformEvent::Pointer(w, PointerEvent { kind, pos, mods: modifiers(mods as u32), clicks: 1 });
        let ev = match kind {
            0 => PlatformEvent::Configure { window: w, size: Size::new(a as f32, b as f32), scale: c as f32, maximized: d != 0.0 },
            1 => PlatformEvent::CloseRequested(w),
            2 => PlatformEvent::Frame(w),
            3 => PlatformEvent::Expose(w),
            4 => pointer(PointerKind::Move, pos, c),
            5 => pointer(PointerKind::Down(button(d as u32)), pos, c),
            6 => pointer(PointerKind::Up(button(d as u32)), pos, c),
            7 => {
                let at = Point::new((d % 65536.0) as f32, (d / 65536.0).floor() as f32);
                pointer(PointerKind::Wheel { dx: a as f32, dy: b as f32 }, at, c)
            }
            8 => pointer(PointerKind::Leave, Point::new(-1.0, -1.0), 0.0),
            9 => {
                let t = text(&mut s);
                let key = match a as u32 {
                    0 => t.chars().next().map_or(Key::Unknown(0), |ch| if ch == ' ' { Key::Space } else { Key::Char(ch.to_lowercase().next().unwrap_or(ch)) }),
                    n => named_key(n),
                };
                let mods = modifiers(b as u32);
                let text = (!t.is_empty() && !mods.ctrl && !mods.logo).then_some(t);
                PlatformEvent::Key(w, KeyEvent { key, text, mods, repeat: c != 0.0 })
            }
            10 => PlatformEvent::Focus(w, a != 0.0),
            11 => PlatformEvent::Outputs(text(&mut s).lines().filter_map(output).collect()),
            12 => {
                s.clipboard = text(&mut s);
                return;
            }
            13 => PlatformEvent::SurfaceClosed(w),
            14 => {
                let text = text(&mut s);
                let end = text.len();
                PlatformEvent::Ime(w, ImeEvent::Preedit { cursor: Some((end, end)), text })
            }
            15 => PlatformEvent::Ime(w, ImeEvent::Commit(text(&mut s))),
            16 => PlatformEvent::Ime(w, ImeEvent::DeleteSurrounding { before: a as usize, after: b as usize }),
            17 => PlatformEvent::DragOver(w, pos, if c == 0.0 { DragKind::Text } else { DragKind::Files }),
            18 => PlatformEvent::DragLeave(w),
            19 => {
                let t = text(&mut s);
                PlatformEvent::Drop(w, pos, if c == 0.0 { DragData::Text(t) } else { DragData::Files(t.lines().map(Into::into).collect()) })
            }
            20 => PlatformEvent::DragEnded(w, a != 0.0),
            21..=24 => {
                let phase = [Phase::Down, Phase::Move, Phase::Up, Phase::Cancel][kind as usize - 21];
                if phase == Phase::Down && s.touch.is_idle() {
                    s.touched = w;
                }
                let mut out = Vec::new();
                s.touch.event(c as i64, phase, pos, Instant::now(), &mut out);
                return s.fingers(out);
            }
            25 => {
                s.framed.retain(|x| *x != w);
                if a != 0.0 {
                    s.framed.push(w);
                }
                return;
            }
            _ => return,
        };
        s.events.push(ev);
    });
}

/// Runs the loop until it would wait, and says for how many milliseconds
/// (negative: until something happens).
#[unsafe(no_mangle)]
pub extern "C" fn wisp_turn() -> f64 {
    let job = JOBS.with(|j| j.borrow_mut().pop_front());
    if let Some(job) = job {
        job();
    }
    let mut next = SHARED.with(|s| {
        let mut s = s.borrow_mut();
        let (now, mut out) = (Instant::now(), Vec::new());
        s.touch.tick(now, &mut out);
        s.fingers(out);
        s.touch.deadline().map(|d| d.saturating_duration_since(now))
    });
    let mut turns = TURNS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    for turn in &mut turns {
        if let Some(d) = turn() {
            next = Some(next.map_or(d, |n| n.min(d)));
        }
    }
    TURNS.with(|t| {
        let mut t = t.borrow_mut();
        let added = std::mem::take(&mut *t);
        *t = turns;
        t.extend(added);
    });
    if JOBS.with(|j| !j.borrow().is_empty()) {
        return 0.0;
    }
    next.map_or(-1.0, |d| (d.as_secs_f64() * 1e3).ceil())
}

fn modifiers(m: u32) -> Modifiers {
    Modifiers { shift: m & 1 != 0, ctrl: m & 2 != 0, alt: m & 4 != 0, logo: m & 8 != 0 }
}

/// The page's numbering: left, middle, right, back, forward.
fn button(n: u32) -> MouseButton {
    match n {
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        3 => MouseButton::Back,
        4 => MouseButton::Forward,
        _ => MouseButton::Left,
    }
}

fn named_key(n: u32) -> Key {
    match n {
        1 => Key::Enter,
        2 => Key::Tab,
        3 => Key::Backspace,
        4 => Key::Delete,
        5 => Key::Escape,
        6 => Key::Space,
        7 => Key::Left,
        8 => Key::Right,
        9 => Key::Up,
        10 => Key::Down,
        11 => Key::Home,
        12 => Key::End,
        13 => Key::PageUp,
        14 => Key::PageDown,
        15 => Key::Insert,
        16 => Key::Shift,
        17 => Key::Control,
        18 => Key::Alt,
        19 => Key::Logo,
        20 => Key::CapsLock,
        21 => Key::Menu,
        101..=124 => Key::F((n - 100) as u8),
        _ => Key::Unknown(n),
    }
}

/// `name x y width height scale`, separated by tabs.
fn output(line: &str) -> Option<OutputInfo> {
    let mut f = line.split('\t');
    let name = f.next()?.to_string();
    let mut n = || f.next().and_then(|v| v.parse::<i32>().ok());
    let (x, y, width, height) = (n()?, n()?, n()?, n()?);
    Some(OutputInfo { description: name.clone(), name, x, y, width, height, refresh_mhz: 60_000, scale: n().unwrap_or(1).max(1), ..Default::default() })
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn describe(o: &WindowOptions) -> String {
    let mut s = String::from("{\"title\":");
    json_string(&mut s, &o.title);
    s.push_str(",\"app\":");
    json_string(&mut s, &o.app_id);
    let min = o.min_size.unwrap_or(Size::new(0.0, 0.0));
    let _ = write!(
        s,
        ",\"w\":{},\"h\":{},\"minW\":{},\"minH\":{},\"resizable\":{},\"decorations\":{},\"maximized\":{},\"transparent\":{},\"invisible\":{},\"clickThrough\":{}",
        o.size.w, o.size.h, min.w, min.h, o.resizable, o.decorations, o.maximized, o.transparent, o.invisible, o.click_through
    );
    match &o.role {
        SurfaceRole::Toplevel => {}
        SurfaceRole::Lock => s.push_str(",\"lock\":true"),
        SurfaceRole::Layer(l) => {
            let layer = match l.layer {
                Layer::Background => 0,
                Layer::Bottom => 1,
                Layer::Top => 2,
                Layer::Overlay => 3,
            };
            let keyboard = match l.keyboard {
                KeyboardMode::None => 0,
                KeyboardMode::Exclusive => 1,
                KeyboardMode::OnDemand => 2,
            };
            let on = |a: Anchor| l.anchor.contains(a);
            let _ = write!(
                s,
                ",\"layer\":{{\"layer\":{layer},\"top\":{},\"right\":{},\"bottom\":{},\"left\":{},\"margin\":[{},{},{},{}],\"zone\":{},\"keyboard\":{keyboard},\"namespace\":",
                on(Anchor::TOP),
                on(Anchor::RIGHT),
                on(Anchor::BOTTOM),
                on(Anchor::LEFT),
                l.margin[0],
                l.margin[1],
                l.margin[2],
                l.margin[3],
                l.exclusive_zone
            );
            json_string(&mut s, &l.namespace);
            s.push('}');
        }
    }
    s.push('}');
    s
}

/// Premultiplied ARGB to the straight RGBA a canvas takes, in memory order.
#[inline]
fn rgba(p: u32) -> u32 {
    let a = p >> 24;
    let (r, g, b) = (p >> 16 & 255, p >> 8 & 255, p & 255);
    let (r, g, b) = match a {
        255 => (r, g, b),
        0 => return 0,
        a => ((r * 255 + a / 2) / a, (g * 255 + a / 2) / a, (b * 255 + a / 2) / a),
    };
    a << 24 | b.min(255) << 16 | g.min(255) << 8 | r.min(255)
}

pub struct WebBackend {
    windows: HashMap<Handle, Window>,
    next: Handle,
}

pub fn open() -> std::io::Result<Box<dyn Backend>> {
    Ok(Box::new(WebBackend { windows: HashMap::new(), next: 1 }))
}

impl Backend for WebBackend {
    fn create_window(&mut self, opts: &WindowOptions) -> std::io::Result<Handle> {
        let h = self.next;
        self.next += 1;
        self.windows.insert(h, Window { size: opts.size, scale: 1.0, pixels: Vec::new(), rgba: Vec::new(), shown: false });
        let json = describe(opts);
        // SAFETY: the page reads `json` during the call.
        unsafe { window_open(h as u32, json.as_ptr(), json.len()) };
        Ok(h)
    }
    fn destroy_window(&mut self, w: Handle) {
        self.windows.remove(&w);
        // SAFETY: takes a number.
        unsafe { window_close(w as u32) };
    }
    fn set_title(&mut self, w: Handle, title: &str) {
        // SAFETY: the page reads `title` during the call.
        unsafe { window_title(w as u32, title.as_ptr(), title.len()) };
    }
    fn set_cursor(&mut self, w: Handle, cursor: Cursor) {
        let name = match cursor {
            Cursor::Default => "default",
            Cursor::Pointer => "pointer",
            Cursor::Text => "text",
            Cursor::Grab => "grab",
            Cursor::Grabbing => "grabbing",
            Cursor::Crosshair => "crosshair",
            Cursor::NotAllowed => "not-allowed",
            Cursor::Move => "move",
            Cursor::ResizeEW => "ew-resize",
            Cursor::ResizeNS => "ns-resize",
            Cursor::ResizeNWSE => "nwse-resize",
            Cursor::ResizeNESW => "nesw-resize",
            Cursor::Wait => "wait",
        };
        // SAFETY: the page reads `name` during the call.
        unsafe { window_cursor(w as u32, name.as_ptr(), name.len()) };
    }
    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        let n = match r {
            WindowRequest::StartMove => 0,
            WindowRequest::Minimize => 1,
            WindowRequest::ToggleMaximize => 2,
            WindowRequest::Close => 3,
            WindowRequest::StartResize(e) => match e {
                ResizeEdge::Top => 4,
                ResizeEdge::Bottom => 5,
                ResizeEdge::Left => 6,
                ResizeEdge::Right => 7,
                ResizeEdge::TopLeft => 8,
                ResizeEdge::TopRight => 9,
                ResizeEdge::BottomLeft => 10,
                ResizeEdge::BottomRight => 11,
            },
        };
        // SAFETY: takes numbers.
        unsafe { window_request(w as u32, n) };
    }
    fn needs_client_decorations(&self, w: Handle) -> bool {
        SHARED.with(|s| s.borrow().framed.contains(&w))
    }
    fn can_present(&self, w: Handle) -> bool {
        self.windows.contains_key(&w)
    }
    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let Some(win) = self.windows.get_mut(&w) else { return };
        let (pw, ph) = ((win.size.w * win.scale).ceil().max(1.0) as i32, (win.size.h * win.scale).ceil().max(1.0) as i32);
        let len = (pw * ph) as usize;
        let full = [IRect::new(0, 0, pw, ph)];
        let mut rects = damage.unwrap_or(&full);
        if win.pixels.len() != len || !win.shown {
            win.pixels = vec![0; len];
            win.rgba = vec![0; len];
            win.shown = true;
            rects = &full;
        }
        draw(&mut Target::new(&mut win.pixels, pw, ph, pw as usize), rects);
        let mut flat = Vec::with_capacity(rects.len() * 4);
        for r in rects {
            let r = r.intersect(&full[0]);
            if r.w <= 0 || r.h <= 0 {
                continue;
            }
            for y in r.y..r.bottom() {
                let row = (y * pw) as usize;
                let span = row + r.x as usize..row + r.right() as usize;
                for (to, &from) in win.rgba[span.clone()].iter_mut().zip(&win.pixels[span]) {
                    *to = rgba(from);
                }
            }
            flat.extend([r.x, r.y, r.w, r.h]);
        }
        // SAFETY: the page reads `len` pixels and the rectangles during the call.
        unsafe { window_present(w as u32, pw as u32, ph as u32, win.rgba.as_ptr(), flat.as_ptr(), flat.len() / 4) };
    }
    fn request_frame(&mut self, w: Handle) {
        // SAFETY: takes a number.
        unsafe { request_frame(w as u32) };
    }
    fn wait(&mut self, _timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> std::io::Result<()> {
        out.extend(SHARED.with(|s| std::mem::take(&mut s.borrow_mut().events)));
        for e in out.iter() {
            if let PlatformEvent::Configure { window, size, scale, .. } = e {
                if let Some(w) = self.windows.get_mut(window) {
                    (w.size, w.scale) = (*size, *scale);
                }
            }
        }
        Ok(())
    }
    fn waker(&self) -> Waker {
        Arc::new(wake_page)
    }
    fn clipboard_set(&mut self, text: String) {
        // SAFETY: the page reads `text` during the call.
        unsafe { clipboard_set(text.as_ptr(), text.len()) };
        SHARED.with(|s| s.borrow_mut().clipboard = text);
    }
    fn clipboard_get(&mut self) -> Option<String> {
        SHARED.with(|s| Some(s.borrow().clipboard.clone()).filter(|t| !t.is_empty()))
    }
    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        // SAFETY: takes numbers.
        unsafe {
            match state {
                Some(s) => {
                    let c = s.caret;
                    text_field(w as u32, 1, c.x, c.y, c.w, c.h, u32::from(s.password) | u32::from(s.multiline) << 1);
                }
                None => text_field(w as u32, 0, 0.0, 0.0, 0.0, 0.0, 0),
            }
        }
    }
    fn start_drag(&mut self, w: Handle, data: DragData) {
        let (kind, text) = match data {
            DragData::Text(t) => (0, t),
            DragData::Files(f) => (1, f.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n")),
        };
        // SAFETY: the page reads `text` during the call.
        unsafe { drag_start(w as u32, kind, text.as_ptr(), text.len()) };
    }
}
