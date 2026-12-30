//! The whole screen, with no display server: the kernel's display and input
//! devices driven directly. For kiosks, panels, instruments and anything
//! else that shows one program and nothing else. A Linux kernel and one
//! wisp binary make a complete machine.
//!
//! The first window fills the screen. Windows an app opens after it float
//! above, with wisp's own title bar and frame, and can be moved, resized
//! and dragged between, so the app is the same one that runs on a desktop.
//!
//! The program can be the kernel's `init`. It then sets up `/dev` for
//! itself, and quitting switches the machine off.
//!
//! Each window draws into memory. What changed is composed over the windows
//! below into the buffer that is not on screen, which is then flipped in at
//! the next refresh.

use super::cursor::{self, CursorImage};
use super::drm::{Buffer, Screen};
use super::evdev::{Input, Inputs};
use super::keys::{self, Keymap, ModState};
use super::sys::{self, POLLIN, PollFd};
use crate::color::blend;
use crate::event::{Cursor, DragData, Key, KeyEvent, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Rect, Size};
use crate::platform::touch::{Phase, Touch};
use crate::platform::{Backend, Handle, OutputInfo, PlatformEvent, Waker, WindowOptions};
use crate::render::Pixmap;
use crate::render::raster::Target;
use crate::ui::{ResizeEdge, WindowRequest};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Logical pixels a wheel notch scrolls, as on the other backends.
const NOTCH: f32 = 48.0;
/// The size a floating window cannot be made smaller than.
const SMALLEST: Size = Size { w: 120.0, h: 60.0 };

struct Window {
    handle: Handle,
    title: String,
    /// Logical pixels, on the screen.
    at: Rect,
    /// Where it goes back to when it is no longer maximized.
    restore: Option<Rect>,
    min: Size,
    px: Pixmap,
    /// Fills the screen, below all others.
    base: bool,
    wants_frame: bool,
}

/// What holding the button down does to a window.
enum Grip {
    Move { from: Point, at: Point },
    Resize { edge: ResizeEdge, from: Point, at: Rect },
}

struct Drag {
    from: Handle,
    data: DragData,
    over: Option<Handle>,
    accepted: bool,
}

pub struct Kms {
    screen: Screen,
    bufs: [Buffer; 2],
    /// What each buffer lacks of what the windows show.
    stale: [Vec<IRect>; 2],
    front: usize,
    flipping: bool,
    /// The device flips; one that cannot is drawn on as it is shown.
    flips: bool,
    /// When a device that cannot flip is due its next frame.
    due: Option<Instant>,
    /// The size in physical pixels, and how many of those a logical one is.
    size: (i32, i32),
    scale: f32,
    /// Bottom-most first.
    windows: Vec<Window>,
    next: Handle,
    focus: Option<Handle>,

    inputs: Inputs,
    batch: Vec<Input>,
    keymap: Option<Keymap>,
    mods: ModState,
    touch: Touch,
    pointer: Point,
    /// Hidden until something moves it, and while a finger is used.
    pointer_shown: bool,
    image: CursorImage,
    shape: Cursor,
    hover: Option<Handle>,
    /// The window the pressed buttons belong to.
    held: Option<Handle>,
    buttons: u32,
    grip: Option<Grip>,
    drag: Option<Drag>,

    clipboard: Option<String>,
    events: Vec<PlatformEvent>,
    wake_r: File,
    wake_w: Arc<File>,
}

impl Kms {
    /// Take over the first connected monitor (or `WISP_OUTPUT`, such as
    /// `HDMI-A-1`) and every input device.
    pub fn open() -> io::Result<Kms> {
        if std::process::id() == 1 {
            sys::mount_devices();
        }
        let screen = Screen::open(std::env::var("WISP_OUTPUT").ok().as_deref())?;
        let bufs = [screen.buffer()?, screen.buffer()?];
        screen.show(&bufs[0]).map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => io::Error::new(e.kind(), "wisp: another program has the display (a desktop is running)"),
            _ => e,
        })?;
        let size = (screen.mode.width as i32, screen.mode.height as i32);
        let scale = scale(&screen);
        let (wake_r, wake_w) = sys::pipe()?;
        sys::set_nonblocking(&wake_r, true)?;
        sys::set_nonblocking(&wake_w, true)?;
        let inputs = Inputs::open();
        if inputs.is_empty() {
            eprintln!("wisp: no input devices can be read in /dev/input (is this user in the `input` group?)");
        }
        let full = vec![IRect::new(0, 0, size.0, size.1)];
        let output = OutputInfo { name: screen.name.clone(), width: size.0, height: size.1, refresh_mhz: screen.mode.refresh as i32 * 1000, scale: scale.ceil() as i32, ..Default::default() };
        Ok(Kms {
            screen,
            bufs,
            stale: [full.clone(), full],
            front: 0,
            flipping: false,
            flips: true,
            due: None,
            size,
            scale,
            windows: Vec::new(),
            next: 1,
            focus: None,
            inputs,
            batch: Vec::new(),
            keymap: std::env::var_os("WISP_KEYMAP").and_then(|p| std::fs::read_to_string(p).ok()).map(|t| Keymap::parse(&t)),
            mods: ModState { num: true, ..Default::default() },
            touch: Touch::default(),
            pointer: Point::new(size.0 as f32 / scale / 2.0, size.1 as f32 / scale / 2.0),
            pointer_shown: false,
            image: image(Cursor::Default, scale),
            shape: Cursor::Default,
            hover: None,
            held: None,
            buttons: 0,
            grip: None,
            drag: None,
            clipboard: None,
            events: vec![PlatformEvent::Outputs(vec![output])],
            wake_r: File::from(wake_r),
            wake_w: Arc::new(File::from(wake_w)),
        })
    }

    fn logical(&self) -> Size {
        Size::new(self.size.0 as f32 / self.scale, self.size.1 as f32 / self.scale)
    }

    fn index(&self, w: Handle) -> Option<usize> {
        self.windows.iter().position(|x| x.handle == w)
    }

    /// The pixels a rectangle of logical pixels covers.
    fn pixels(&self, r: Rect) -> IRect {
        let (x, y) = ((r.x * self.scale).round() as i32, (r.y * self.scale).round() as i32);
        IRect::new(x, y, (r.w * self.scale).ceil() as i32, (r.h * self.scale).ceil() as i32)
    }

    fn damage(&mut self, r: IRect) {
        let r = r.intersect(&IRect::new(0, 0, self.size.0, self.size.1));
        if !r.is_empty() {
            for s in &mut self.stale {
                // A long list costs more than drawing what lies between.
                if s.len() >= 32 {
                    let all = s.iter().fold(r, |a, b| a.union(b));
                    *s = vec![all];
                } else {
                    s.push(r);
                }
            }
        }
    }

    fn pointer_rect(&self) -> IRect {
        let (x, y) = ((self.pointer.x * self.scale) as i32, (self.pointer.y * self.scale) as i32);
        IRect::new(x - self.image.hot_x as i32, y - self.image.hot_y as i32, self.image.width as i32, self.image.height as i32)
    }

    /// Put `at` on the screen as window `i`'s place, and tell the app when
    /// its size changed.
    fn place(&mut self, i: usize, at: Rect) {
        let old = self.pixels(self.windows[i].at);
        self.damage(old);
        let resized = at.size() != self.windows[i].at.size();
        self.windows[i].at = at;
        let new = self.pixels(at);
        self.damage(new);
        if resized {
            self.windows[i].px = Pixmap::new(new.w, new.h);
            self.configure(i);
        }
    }

    fn configure(&mut self, i: usize) {
        let w = &self.windows[i];
        self.events.push(PlatformEvent::Configure { window: w.handle, size: w.at.size(), scale: self.scale, maximized: w.base || w.restore.is_some() });
    }

    fn set_focus(&mut self, w: Option<Handle>) {
        if w != self.focus {
            self.events.extend(self.focus.map(|f| PlatformEvent::Focus(f, false)));
            self.events.extend(w.map(|f| PlatformEvent::Focus(f, true)));
            self.focus = w;
        }
    }

    fn raise(&mut self, w: Handle) {
        if let Some(i) = self.index(w).filter(|&i| !self.windows[i].base && i + 1 < self.windows.len()) {
            let win = self.windows.remove(i);
            let r = self.pixels(win.at);
            self.windows.push(win);
            self.damage(r);
        }
    }

    fn window_at(&self, p: Point) -> Option<Handle> {
        self.windows.iter().rev().find(|w| w.at.contains(p)).map(|w| w.handle)
    }

    /// Bring the hidden buffer up to date and flip it in.
    fn show(&mut self) {
        if self.flipping || self.due.is_some_and(|d| Instant::now() < d) {
            return;
        }
        let b = if self.flips { 1 - self.front } else { self.front };
        // Nothing to do when what is on screen is right.
        if self.stale[self.front].is_empty() {
            return;
        }
        let rects = std::mem::take(&mut self.stale[b]);
        let at = self.pointer_rect();
        let pointer = self.pointer_shown.then_some((at, &self.image));
        for r in &rects {
            compose(&self.windows, self.scale, pointer, &mut self.bufs[b], *r);
        }
        if self.flips {
            match self.screen.flip(&self.bufs[b]) {
                Ok(()) => {
                    self.front = b;
                    self.flipping = true;
                    return;
                }
                Err(e) => {
                    // An older or simpler driver: show this buffer and stay on it.
                    self.flips = false;
                    self.front = b;
                    if let Err(show) = self.screen.show(&self.bufs[b]) {
                        eprintln!("wisp: the display does not flip ({e}) or change ({show})");
                    }
                }
            }
        }
        self.screen.dirty(&self.bufs[b]);
        self.stale[1 - b].clear();
        self.due = Some(Instant::now() + Duration::from_micros(1_000_000 / self.screen.mode.refresh.clamp(20, 240) as u64));
    }

    /// The last frame is on screen: windows that wait for the next may draw.
    fn shown(&mut self) {
        for w in &mut self.windows {
            if std::mem::take(&mut w.wants_frame) {
                self.events.push(PlatformEvent::Frame(w.handle));
            }
        }
    }

    fn send(&mut self, w: Handle, kind: PointerKind, p: Point) {
        if let Some(i) = self.index(w) {
            let o = self.windows[i].at;
            let pos = Point::new(p.x - o.x, p.y - o.y);
            self.events.push(PlatformEvent::Pointer(w, PointerEvent { kind, pos, mods: self.mods.modifiers(), clicks: 1 }));
        }
    }

    fn set_hover(&mut self, to: Option<Handle>) {
        if self.hover != to {
            if let Some(old) = self.hover {
                self.send(old, PointerKind::Leave, self.pointer);
            }
            self.hover = to;
        }
    }

    /// A pointer event anywhere on the screen, from a mouse or a finger.
    fn pointer_event(&mut self, kind: PointerKind, p: Point) {
        self.pointer = p;
        match kind {
            PointerKind::Leave => self.set_hover(None),
            PointerKind::Move => {
                if let Some(d) = &self.drag {
                    let (from, over, kind) = (d.from, d.over, d.data.kind());
                    let to = self.window_at(p);
                    if over != to {
                        self.events.extend(over.map(PlatformEvent::DragLeave));
                    }
                    if let Some(i) = to.and_then(|w| self.index(w)) {
                        let at = self.windows[i].at;
                        self.events.push(PlatformEvent::DragOver(self.windows[i].handle, Point::new(p.x - at.x, p.y - at.y), kind));
                    }
                    self.drag = self.drag.take().map(|d| Drag { from, over: to, accepted: d.accepted && over == to, ..d });
                } else if self.grip.is_some() {
                    self.pull(p);
                } else {
                    let to = self.held.or_else(|| self.window_at(p));
                    self.set_hover(to);
                    if let Some(w) = to {
                        self.send(w, kind, p);
                    }
                }
            }
            PointerKind::Down(_) => {
                self.buttons += 1;
                if self.held.is_none() {
                    self.held = self.window_at(p);
                    self.set_hover(self.held);
                    if let Some(w) = self.held {
                        self.raise(w);
                        self.set_focus(Some(w));
                    }
                }
                if let Some(w) = self.held {
                    self.send(w, kind, p);
                }
            }
            PointerKind::Up(_) => {
                self.buttons = self.buttons.saturating_sub(1);
                let held = if self.buttons == 0 { self.held.take() } else { self.held };
                if let Some(d) = self.drag.take() {
                    if let Some(i) = d.over.filter(|_| d.accepted).and_then(|w| self.index(w)) {
                        let at = self.windows[i].at;
                        self.events.push(PlatformEvent::Drop(self.windows[i].handle, Point::new(p.x - at.x, p.y - at.y), d.data));
                    } else {
                        self.events.extend(d.over.map(PlatformEvent::DragLeave));
                    }
                    self.events.push(PlatformEvent::DragEnded(d.from, d.accepted));
                } else if self.grip.take().is_none() {
                    if let Some(w) = held {
                        self.send(w, kind, p);
                    }
                }
            }
            PointerKind::Wheel { .. } => {
                let to = self.window_at(p);
                self.set_hover(to);
                if let Some(w) = to {
                    self.send(w, kind, p);
                }
            }
        }
    }

    /// Move or resize the held window to follow the pointer.
    fn pull(&mut self, p: Point) {
        let Some(i) = self.held.and_then(|w| self.index(w)) else { return };
        let screen = self.logical();
        let to = match self.grip.as_ref().expect("checked by the caller") {
            Grip::Move { from, at } => {
                // Its title bar stays within reach.
                let r = self.windows[i].at;
                let x = (at.x + p.x - from.x).clamp(40.0 - r.w, screen.w - 40.0);
                Rect::new(x, (at.y + p.y - from.y).clamp(0.0, screen.h - 30.0), r.w, r.h)
            }
            Grip::Resize { edge, from, at } => {
                use ResizeEdge::*;
                let min = self.windows[i].min;
                let (dx, dy) = (p.x - from.x, p.y - from.y);
                let (mut l, mut t, mut r, mut b) = (at.x, at.y, at.right(), at.bottom());
                if matches!(edge, Left | TopLeft | BottomLeft) {
                    l = (l + dx).min(r - min.w);
                }
                if matches!(edge, Right | TopRight | BottomRight) {
                    r = (r + dx).max(l + min.w);
                }
                if matches!(edge, Top | TopLeft | TopRight) {
                    t = (t + dy).clamp(0.0, b - min.h);
                }
                if matches!(edge, Bottom | BottomLeft | BottomRight) {
                    b = (b + dy).max(t + min.h);
                }
                Rect::new(l.round(), t.round(), (r - l).round(), (b - t).round())
            }
        };
        self.place(i, to);
    }

    /// Move the mouse pointer to `p`, kept on the screen.
    fn mouse_to(&mut self, p: Point) {
        let s = self.logical();
        let old = self.pointer_rect();
        self.damage(old);
        self.pointer_shown = true;
        self.pointer_event(PointerKind::Move, Point::new(p.x.clamp(0.0, s.w - 0.5), p.y.clamp(0.0, s.h - 0.5)));
        let new = self.pointer_rect();
        self.damage(new);
    }

    fn input(&mut self, i: Input) {
        let s = self.logical();
        match i {
            Input::Key { code, down, repeat } => self.key(code, down, repeat),
            Input::Moved(dx, dy) => {
                // Counts are taken as physical pixels, twice as many when quick.
                let k = if dx.hypot(dy) > 12.0 { 2.0 } else { 1.0 } / self.scale;
                self.mouse_to(Point::new(self.pointer.x + dx * k, self.pointer.y + dy * k));
            }
            Input::At(x, y) => self.mouse_to(Point::new(x * s.w, y * s.h)),
            Input::Button(b, true) => self.pointer_event(PointerKind::Down(b), self.pointer),
            Input::Button(b, false) => self.pointer_event(PointerKind::Up(b), self.pointer),
            Input::Wheel(x, y) => self.pointer_event(PointerKind::Wheel { dx: x * NOTCH, dy: y * NOTCH }, self.pointer),
            Input::Touch(id, phase, x, y) => {
                if self.pointer_shown && phase == Phase::Down {
                    let r = self.pointer_rect();
                    self.damage(r);
                    self.pointer_shown = false;
                }
                let mut out = Vec::new();
                self.touch.event(id, phase, Point::new(x * s.w, y * s.h), Instant::now(), &mut out);
                self.fingers(out);
            }
        }
    }

    fn fingers(&mut self, out: Vec<(PointerKind, Point)>) {
        for (kind, p) in out {
            self.pointer_event(kind, p);
        }
    }

    fn key(&mut self, code: u32, down: bool, repeat: bool) {
        let sym = self.keymap.as_ref().and_then(|k| k.keysym(code + 8, &self.mods)).or_else(|| {
            // Caps Lock turns letters only.
            let letter = keys::us_fallback(code, false).and_then(keys::keysym_to_char).is_some_and(|c| c.is_ascii_lowercase());
            keys::us_fallback(code, self.mods.shift ^ (self.mods.caps && letter))
        });
        let m = &mut self.mods;
        match sym {
            Some(0xffe1 | 0xffe2) => m.shift = down,
            Some(0xffe3 | 0xffe4) => m.ctrl = down,
            Some(0xffe7..=0xffea) => m.alt = down,
            Some(0xffeb | 0xffec) => m.logo = down,
            Some(0xfe03) => m.level3 = down,
            Some(0xffe5) if down && !repeat => m.caps = !m.caps,
            Some(0xff7f) if down && !repeat => m.num = !m.num,
            _ => {}
        }
        if !down {
            return;
        }
        let mods = self.mods.modifiers();
        let key = sym.map_or(Key::Unknown(code), keys::keysym_to_key);
        // The way out when there is no desktop to close the app from.
        if mods.ctrl && mods.alt && key == Key::Backspace {
            self.events.extend(self.windows.iter().rev().map(|w| PlatformEvent::CloseRequested(w.handle)));
            return;
        }
        if let Some(w) = self.focus {
            let types = !(mods.ctrl || mods.alt || mods.logo);
            let text = sym.filter(|_| types).and_then(keys::keysym_to_char).filter(|c| !c.is_control()).map(String::from);
            self.events.push(PlatformEvent::Key(w, KeyEvent { key, text, mods, repeat }));
        }
    }
}

/// Draw `r` of the screen into `to`: the windows from the lowest that hides
/// what is below it, then the pointer.
fn compose(windows: &[Window], scale: f32, pointer: Option<(IRect, &CursorImage)>, to: &mut Buffer, r: IRect) {
    let stride = to.stride;
    let out = to.map.pixels_mut();
    let mut row = vec![0xff00_0000u32; r.w as usize];
    for y in r.y..r.bottom() {
        row.fill(0xff00_0000);
        for w in windows {
            let (x0, y0) = ((w.at.x * scale).round() as i32, (w.at.y * scale).round() as i32);
            let part = IRect::new(x0, y0, w.px.width, w.px.height).intersect(&IRect::new(r.x, y, r.w, 1));
            if part.is_empty() {
                continue;
            }
            let from = ((y - y0) * w.px.width + part.x - x0) as usize;
            let from = &w.px.data[from..from + part.w as usize];
            let into = &mut row[(part.x - r.x) as usize..][..part.w as usize];
            if w.base {
                into.copy_from_slice(from);
            } else {
                over(into, from);
            }
        }
        if let Some((at, img)) = &pointer {
            let part = at.intersect(&IRect::new(r.x, y, r.w, 1));
            if !part.is_empty() {
                let from = ((y - at.y) * at.w + part.x - at.x) as usize;
                over(&mut row[(part.x - r.x) as usize..][..part.w as usize], &img.pixels[from..from + part.w as usize]);
            }
        }
        out[y as usize * stride + r.x as usize..][..r.w as usize].copy_from_slice(&row);
    }
}

fn over(to: &mut [u32], from: &[u32]) {
    for (d, s) in to.iter_mut().zip(from) {
        *d = blend(*d, *s);
    }
}

/// Physical pixels per logical one: `WISP_SCALE`, or by how fine the
/// monitor says it is.
fn scale(s: &Screen) -> f32 {
    if let Some(k) = std::env::var("WISP_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).filter(|k| (0.5..=4.0).contains(k)) {
        return k;
    }
    if s.mm_width == 0 {
        return 1.0;
    }
    match s.mode.width as f32 * 25.4 / s.mm_width as f32 {
        dpi if dpi >= 168.0 => 2.0,
        dpi if dpi >= 132.0 => 1.5,
        _ => 1.0,
    }
}

/// The pointer's picture: the cursor theme's, or an arrow of wisp's own.
fn image(c: Cursor, scale: f32) -> CursorImage {
    cursor::load(c, (24.0 * scale).round() as u32).unwrap_or_else(|| arrow(scale))
}

fn arrow(scale: f32) -> CursorImage {
    use crate::color::Color;
    use crate::render::{DisplayList, Painter, Renderer, path::{LineCap, Path}};
    let (w, h) = ((16.0 * scale).ceil() as i32, (22.0 * scale).ceil() as i32);
    let mut path = Path::new();
    path.move_to(1.5, 1.5).line_to(1.5, 17.5).line_to(5.4, 14.0).line_to(8.0, 20.0).line_to(10.6, 18.9).line_to(8.1, 13.1).line_to(13.2, 13.1).close();
    let mut list = DisplayList::default();
    let mut p = Painter::new(&mut list, scale, IRect::new(0, 0, w, h));
    let path = std::rc::Rc::new(path);
    p.path(&path, Some((2.0, LineCap::Round)), Color::WHITE);
    p.path(&path, None, Color::hex(0x101216));
    let mut px = Pixmap::new(w, h);
    let all = [IRect::new(0, 0, w, h)];
    Renderer::default().render(&list, &mut px.target(), &all, &crate::text::Fonts::empty(), Color::TRANSPARENT);
    let hot = (1.5 * scale) as u32;
    CursorImage { width: w as u32, height: h as u32, hot_x: hot, hot_y: hot, pixels: px.data }
}

impl Drop for Kms {
    fn drop(&mut self) {
        if std::process::id() == 1 {
            sys::power_off();
        }
    }
}

impl Backend for Kms {
    fn create_window(&mut self, opts: &WindowOptions) -> io::Result<Handle> {
        if let Some(e) = opts.role_unsupported("the bare screen") {
            return Err(e);
        }
        let handle = self.next;
        self.next += 1;
        let screen = self.logical();
        let base = self.windows.is_empty();
        let at = if base || opts.maximized {
            Rect::from_origin_size(Point::ZERO, screen)
        } else {
            // Room for the frame and title bar wisp draws around it.
            let extra = if opts.decorations { Size::new(8.0, 44.0) } else { Size::ZERO };
            let size = Size::new((opts.size.w + extra.w).min(screen.w), (opts.size.h + extra.h).min(screen.h));
            Rect::new(((screen.w - size.w) / 2.0).round(), ((screen.h - size.h) / 2.0).round(), size.w, size.h)
        };
        let r = self.pixels(at);
        self.windows.push(Window {
            handle,
            title: opts.title.clone(),
            at,
            restore: None,
            min: opts.min_size.map_or(SMALLEST, |m| Size::new(m.w.max(SMALLEST.w), m.h.max(SMALLEST.h))),
            px: Pixmap::new(r.w, r.h),
            base,
            wants_frame: false,
        });
        self.configure(self.windows.len() - 1);
        self.set_focus(Some(handle));
        self.damage(r);
        Ok(handle)
    }

    fn destroy_window(&mut self, w: Handle) {
        let Some(i) = self.index(w) else { return };
        let r = self.pixels(self.windows[i].at);
        self.windows.remove(i);
        self.damage(r);
        for of in [&mut self.hover, &mut self.held] {
            of.take_if(|x| *x == w);
        }
        if self.focus == Some(w) {
            self.focus = None;
            self.set_focus(self.windows.last().map(|w| w.handle));
        }
        if self.held.is_none() {
            self.grip = None;
        }
    }

    fn set_title(&mut self, w: Handle, title: &str) {
        if let Some(i) = self.index(w) {
            self.windows[i].title = title.into();
        }
    }

    fn set_cursor(&mut self, _w: Handle, cursor: Cursor) {
        if cursor != self.shape {
            let old = self.pointer_rect();
            self.shape = cursor;
            self.image = image(cursor, self.scale);
            if self.pointer_shown {
                let new = self.pointer_rect();
                self.damage(old);
                self.damage(new);
            }
        }
    }

    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        let Some(i) = self.index(w).filter(|&i| !self.windows[i].base) else { return };
        let at = self.windows[i].at;
        match r {
            WindowRequest::StartMove if self.windows[i].restore.is_none() => self.grip = Some(Grip::Move { from: self.pointer, at: at.origin() }),
            WindowRequest::StartResize(edge) => self.grip = Some(Grip::Resize { edge, from: self.pointer, at }),
            WindowRequest::ToggleMaximize => {
                let to = match self.windows[i].restore.take() {
                    Some(back) => back,
                    None => {
                        self.windows[i].restore = Some(at);
                        Rect::from_origin_size(Point::ZERO, self.logical())
                    }
                };
                self.place(i, to);
            }
            // There is no taskbar to bring a minimized window back from.
            WindowRequest::StartMove | WindowRequest::Minimize | WindowRequest::Close => {}
        }
    }

    fn needs_client_decorations(&self, w: Handle) -> bool {
        self.index(w).is_some_and(|i| !self.windows[i].base)
    }

    fn can_present(&self, _w: Handle) -> bool {
        !self.flipping && self.due.is_none()
    }

    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let Some(i) = self.index(w) else { return };
        let at = self.pixels(self.windows[i].at);
        let px = &mut self.windows[i].px;
        let full = [IRect::new(0, 0, px.width, px.height)];
        let rects = damage.unwrap_or(&full);
        draw(&mut px.target(), rects);
        for r in rects {
            self.damage(IRect::new(r.x + at.x, r.y + at.y, r.w, r.h));
        }
    }

    fn request_frame(&mut self, w: Handle) {
        if let Some(i) = self.index(w) {
            self.windows[i].wants_frame = true;
        }
    }

    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> io::Result<()> {
        self.show();
        let now = Instant::now();
        // A window that wants a frame although nothing changed gets it at
        // the pace of the display.
        if !self.flipping && self.due.is_none() && self.windows.iter().any(|w| w.wants_frame) {
            self.due = Some(now + Duration::from_micros(1_000_000 / self.screen.mode.refresh.clamp(20, 240) as u64));
        }
        let deadline = [timeout.map(|t| now + t), self.due, self.touch.deadline()].into_iter().flatten().min();
        let ms = if self.events.is_empty() { deadline.map_or(-1, |d| sys::timeout_ms(d.saturating_duration_since(now))) } else { 0 };
        let mut fds: Vec<PollFd> = [self.screen.fd(), self.wake_r.as_raw_fd()].into_iter().chain(self.inputs.fds()).map(|fd| PollFd { fd, events: POLLIN, revents: 0 }).collect();
        crate::ext::poll(&mut fds, ms)?;
        if fds[0].revents != 0 && self.screen.flipped() {
            self.flipping = false;
            self.shown();
        }
        if fds[1].revents != 0 {
            let mut b = [0u8; 256];
            while self.wake_r.read(&mut b).is_ok_and(|n| n == b.len()) {}
        }
        if fds[2..].iter().any(|f| f.revents != 0) {
            let mut batch = std::mem::take(&mut self.batch);
            self.inputs.read(&mut batch);
            for i in batch.drain(..) {
                self.input(i);
            }
            self.batch = batch;
        }
        let now = Instant::now();
        let mut fingers = Vec::new();
        self.touch.tick(now, &mut fingers);
        self.fingers(fingers);
        if self.due.is_some_and(|d| d <= now) {
            self.due = None;
            self.shown();
        }
        out.append(&mut self.events);
        Ok(())
    }

    fn waker(&self) -> Waker {
        let w = self.wake_w.clone();
        Arc::new(move || {
            let _ = (&*w).write(&[1]);
        })
    }

    fn clipboard_set(&mut self, text: String) {
        self.clipboard = Some(text);
    }

    fn clipboard_get(&mut self) -> Option<String> {
        self.clipboard.clone()
    }

    fn drag_status(&mut self, w: Handle, accept: bool) {
        if let Some(d) = self.drag.as_mut().filter(|d| d.over == Some(w)) {
            d.accepted = accept;
        }
    }

    fn start_drag(&mut self, w: Handle, data: DragData) {
        if self.held == Some(w) {
            self.drag = Some(Drag { from: w, data, over: None, accepted: false });
        }
    }
}
