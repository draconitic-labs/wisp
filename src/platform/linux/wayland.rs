//! Wayland backend. Speaks the wire protocol over the compositor socket
//! directly: no libwayland, no generated bindings. Pixels go through
//! shared-memory buffers (`wl_shm`) that the renderer draws into in place.
//!
//! Protocols used: core (`wl_compositor`, `wl_shm`, `wl_seat`, `wl_output`,
//! `wl_data_device_manager`), `xdg_wm_base`, and when offered
//! `zxdg_decoration_manager_v1`, `wp_fractional_scale_manager_v1` with
//! `wp_viewporter`, `wp_cursor_shape_manager_v1`, `zwp_text_input_manager_v3`,
//! and for desktop-shell apps `zwlr_layer_shell_v1` and
//! `ext_session_lock_manager_v1`.

use super::cursor;
use super::dnd;
use super::keys::{self, Keymap, ModState};
use super::sys::{self, Mmap, POLLIN, POLLOUT, PollFd};
use crate::event::{Cursor, DragData, DragKind, ImeEvent, ImeState, Key, KeyEvent, MouseButton, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::platform::touch::{Phase, Touch};
use crate::platform::{Anchor, Backend, Handle, KeyboardMode, Layer, OutputInfo, PlatformEvent, SurfaceRole, Waker, WindowOptions, clip_surrounding};
use crate::render::merge_rects;
use crate::render::raster::Target;
use crate::ui::{ResizeEdge, WindowRequest};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------- wire ---

enum Arg<'a> {
    U(u32),
    I(i32),
    S(&'a str),
    Fd(BorrowedFd<'a>),
}

struct Conn {
    sock: UnixStream,
    inbuf: Vec<u8>,
    in_fds: VecDeque<OwnedFd>,
    out: Vec<u8>,
    out_fds: Vec<OwnedFd>,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

impl Conn {
    fn connect() -> io::Result<Conn> {
        let sock = if let Some(fd) = std::env::var("WAYLAND_SOCKET").ok().and_then(|s| s.parse::<i32>().ok()) {
            // SAFETY: WAYLAND_SOCKET hands us an already-connected socket fd
            // that nothing else in this process uses.
            unsafe { <UnixStream as std::os::fd::FromRawFd>::from_raw_fd(fd) }
        } else {
            let display = std::env::var("WAYLAND_DISPLAY").map_err(|_| err("WAYLAND_DISPLAY not set"))?;
            let path = if display.starts_with('/') {
                std::path::PathBuf::from(display)
            } else {
                let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| err("XDG_RUNTIME_DIR not set"))?;
                std::path::PathBuf::from(dir).join(display)
            };
            UnixStream::connect(path)?
        };
        Ok(Conn::new(sock))
    }

    fn new(sock: UnixStream) -> Conn {
        Conn { sock, inbuf: Vec::with_capacity(8192), in_fds: VecDeque::new(), out: Vec::with_capacity(4096), out_fds: Vec::new() }
    }

    fn send(&mut self, obj: u32, op: u16, args: &[Arg]) {
        let start = self.out.len();
        self.out.extend_from_slice(&obj.to_ne_bytes());
        self.out.extend_from_slice(&[0; 4]);
        for a in args {
            match a {
                Arg::U(v) => self.out.extend_from_slice(&v.to_ne_bytes()),
                Arg::I(v) => self.out.extend_from_slice(&v.to_ne_bytes()),
                Arg::S(s) => {
                    let len = s.len() as u32 + 1;
                    self.out.extend_from_slice(&len.to_ne_bytes());
                    self.out.extend_from_slice(s.as_bytes());
                    let pad = (4 - (len as usize % 4)) % 4;
                    self.out.extend(std::iter::repeat_n(0u8, 1 + pad));
                }
                Arg::Fd(fd) => {
                    if let Ok(o) = fd.try_clone_to_owned() {
                        self.out_fds.push(o);
                    }
                }
            }
        }
        let size = (self.out.len() - start) as u32;
        self.out[start + 4..start + 8].copy_from_slice(&((size << 16) | op as u32).to_ne_bytes());
        // Keep the batch bounded; the kernel accepts ~28 fds per message.
        if self.out.len() > 32 * 1024 || self.out_fds.len() > 20 {
            let _ = self.flush();
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut sent = 0;
        while sent < self.out.len() {
            let fds: Vec<i32> = self.out_fds.iter().map(|f| f.as_raw_fd()).collect();
            match sys::send_with_fds(self.sock.as_raw_fd(), &self.out[sent..], &fds) {
                Ok(n) => {
                    sent += n;
                    self.out_fds.clear();
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let mut p = [PollFd { fd: self.sock.as_raw_fd(), events: POLLOUT, revents: 0 }];
                    sys::poll_fds(&mut p, 1000)?;
                }
                Err(e) => return Err(e),
            }
        }
        self.out.clear();
        Ok(())
    }

    /// Read what is available. Err on disconnect.
    fn read(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 16384];
        let mut fds = Vec::new();
        loop {
            match sys::recv_with_fds(self.sock.as_raw_fd(), &mut buf, &mut fds) {
                Ok(0) => return Err(err("the Wayland compositor closed the connection")),
                Ok(n) => {
                    self.inbuf.extend_from_slice(&buf[..n]);
                    self.in_fds.extend(fds.drain(..));
                    if n < buf.len() {
                        return Ok(());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Pop one complete message: (object, opcode, payload).
    fn next(&mut self, payload: &mut Vec<u8>) -> Option<(u32, u16)> {
        if self.inbuf.len() < 8 {
            return None;
        }
        let obj = u32::from_ne_bytes(self.inbuf[0..4].try_into().ok()?);
        let w = u32::from_ne_bytes(self.inbuf[4..8].try_into().ok()?);
        let (size, op) = ((w >> 16) as usize, (w & 0xffff) as u16);
        if size < 8 {
            // Corrupt stream; drop it so we do not spin.
            self.inbuf.clear();
            return None;
        }
        if self.inbuf.len() < size {
            return None;
        }
        payload.clear();
        payload.extend_from_slice(&self.inbuf[8..size]);
        self.inbuf.drain(..size);
        Some((obj, op))
    }
}

/// Reads event arguments; short payloads read as zero rather than panic.
struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl Rd<'_> {
    fn u(&mut self) -> u32 {
        let v = self.b.get(self.p..self.p + 4).map(|s| u32::from_ne_bytes([s[0], s[1], s[2], s[3]])).unwrap_or(0);
        self.p += 4;
        v
    }
    fn i(&mut self) -> i32 {
        self.u() as i32
    }
    fn f(&mut self) -> f32 {
        self.i() as f32 / 256.0
    }
    fn arr(&mut self) -> &[u8] {
        let len = self.u() as usize;
        let start = self.p.min(self.b.len());
        let end = (start + len).min(self.b.len());
        self.p += len.div_ceil(4) * 4;
        &self.b[start..end]
    }
    fn s(&mut self) -> String {
        let a = self.arr();
        let a = a.strip_suffix(&[0]).unwrap_or(a);
        String::from_utf8_lossy(a).into_owned()
    }
}

/// Answers from other applications that came late: for what, their type, and
/// the data.
type Late = Arc<Mutex<Vec<(For, &'static str, Option<Vec<u8>>)>>>;

// ------------------------------------------------------------- objects ---

#[derive(Clone, Copy, Debug, PartialEq)]
enum Obj {
    Display,
    Registry,
    Sync,
    Frame(Handle),
    Global,
    Seat,
    Pointer,
    Keyboard,
    Touch,
    Output,
    WmBase,
    Surface(Handle),
    XdgSurface(Handle),
    Toplevel(Handle),
    LayerSurface(Handle),
    LockSurface(Handle),
    SessionLock,
    Decoration(Handle),
    FracScale(Handle),
    Buffer(Handle),
    DataDevice,
    DataSource,
    DataOffer,
    /// The source of a drag this app started.
    DragSource,
    TextInput,
    /// Objects with no events we care about (pools, regions, viewports, cursor buffers).
    Quiet,
    /// Destroyed; events still in flight are ignored.
    Dead,
}

#[derive(Default)]
struct Globals {
    /// (id, bound version)
    compositor: Option<(u32, u32)>,
    shm: Option<u32>,
    wm_base: Option<u32>,
    seat: Option<(u32, u32)>,
    data_manager: Option<u32>,
    data_manager_v: u32,
    decoration: Option<u32>,
    fractional: Option<u32>,
    viewporter: Option<u32>,
    cursor_shape: Option<u32>,
    text_input_manager: Option<u32>,
    /// (id, bound version)
    layer_shell: Option<(u32, u32)>,
    session_lock: Option<u32>,
}

/// A `wl_output`: what it said so far, and what its last `done` confirmed.
struct OutputSlot {
    id: u32,
    /// The registry name, for `global_remove`.
    global: u32,
    pending: OutputInfo,
    /// `None` until the first `done`.
    current: Option<OutputInfo>,
}

/// A drag over one of the app's windows.
#[derive(Clone, Copy)]
struct DragIn {
    offer: u32,
    /// The serial of `enter`, which `accept` repeats.
    serial: u32,
    win: Handle,
    pos: Point,
    /// What it will deliver and the type to ask for (none usable: refused).
    choice: Option<(DragKind, &'static str)>,
    accepted: bool,
}

/// What data from another application is for.
#[derive(Clone, Copy)]
enum For {
    Drop(DragIn),
    /// The focused field of a window.
    Paste(Handle),
}

/// How long the interface waits for another application's data before a
/// thread does. Keys typed right after a paste stay in order this way.
const ANSWER_AT_ONCE: Duration = Duration::from_millis(30);

/// How long the thread waits before the paste or drop comes to nothing.
const TRANSFER: Duration = Duration::from_secs(10);

const TRANSFER_MAX: usize = 64 << 20;

/// Input method changes waiting for `zwp_text_input_v3.done`.
#[derive(Default)]
struct TiPending {
    preedit: Option<(String, i32, i32)>,
    commit: Option<String>,
    delete: (u32, u32),
}

struct Slot {
    file: File,
    map: Mmap,
    buffer: u32,
    w: i32,
    h: i32,
    busy: bool,
    /// Regions changed since this buffer was last drawn; None = all of it.
    stale: Option<Vec<IRect>>,
}

struct Win {
    surface: u32,
    /// The xdg-shell objects; 0 for layer and lock surfaces.
    xdg_surface: u32,
    toplevel: u32,
    /// `zwlr_layer_surface_v1` or `ext_session_lock_surface_v1`.
    layer: Option<u32>,
    lock_surface: Option<u32>,
    /// Undrawn pixels are transparent: no opaque region.
    transparent: bool,
    /// Shows nothing: one transparent pixel stretched by the viewport.
    invisible: bool,
    decoration: Option<u32>,
    frac: Option<u32>,
    viewport: Option<u32>,
    size: Size,
    csd: bool,
    configured: bool,
    maximized: bool,
    min_size: Option<Size>,
    pending: Option<(i32, i32, bool)>,
    outputs: Vec<u32>,
    preferred_scale: Option<i32>,
    frac_scale: Option<f32>,
    applied_scale: f32,
    buffer_scale_sent: i32,
    dest_sent: (i32, i32),
    opaque_sent: (i32, i32),
    frame_pending: bool,
    /// When the last buffer was committed ([`PACE`]).
    last_present: Option<Instant>,
    /// The buffer presented last.
    shown: Option<u32>,
    /// It has stopped changing, and holds no memory it can do without.
    at_rest: bool,
    slots: Vec<Slot>,
    cursor: Cursor,
}

impl Win {
    fn int_scale(&self, outputs: &HashMap<u32, i32>) -> i32 {
        if let Some(s) = self.preferred_scale {
            return s.max(1);
        }
        self.outputs.iter().filter_map(|o| outputs.get(o)).copied().max().unwrap_or(1).max(1)
    }
    fn fractional(&self) -> Option<f32> {
        self.viewport.and(self.frac_scale)
    }
    fn scale(&self, outputs: &HashMap<u32, i32>) -> f32 {
        self.fractional().unwrap_or_else(|| self.int_scale(outputs) as f32)
    }
    fn buffer_size(&self, outputs: &HashMap<u32, i32>) -> (i32, i32) {
        let s = self.scale(outputs);
        (((self.size.w * s).round() as i32).max(1), ((self.size.h * s).round() as i32).max(1))
    }
}

struct Repeat {
    code: u32,
    next: Instant,
}

struct CursorBuf {
    _file: File,
    buffer: u32,
    size: (i32, i32),
    hot: (i32, i32),
    scale: i32,
}

pub struct Wayland {
    conn: Conn,
    objects: HashMap<u32, Obj>,
    next_id: u32,
    free_ids: Vec<u32>,
    registry: u32,
    g: Globals,
    output_scale: HashMap<u32, i32>,
    output_pending: HashMap<u32, i32>,
    outputs: Vec<OutputSlot>,
    /// The session lock this client holds, and whether `locked` came.
    lock: Option<(u32, bool)>,
    wins: HashMap<Handle, Win>,
    next_handle: Handle,
    events: Vec<PlatformEvent>,
    sync_done: bool,
    payload: Vec<u8>,
    wake_r: OwnedFd,
    wake_w: Arc<File>,
    /// Data that came after [`ANSWER_AT_ONCE`].
    late: Late,
    // Input.
    pointer: Option<u32>,
    keyboard: Option<u32>,
    touchscreen: Option<u32>,
    touch: Touch,
    /// The window the fingers are on.
    touched: Option<Handle>,
    shape_device: Option<u32>,
    pointer_focus: Option<Handle>,
    pointer_pos: Point,
    enter_serial: u32,
    last_serial: u32,
    kb_focus: Option<Handle>,
    keymap: Option<Keymap>,
    mods: ModState,
    repeat_rate: i32,
    repeat_delay: i32,
    repeat: Option<Repeat>,
    wheel: (f32, f32),
    wheel_steps: (f32, f32),
    // Clipboard.
    data_device: Option<u32>,
    selection_offer: Option<u32>,
    offer_mimes: HashMap<u32, Vec<String>>,
    own_source: Option<u32>,
    own_text: Arc<str>,
    // Drag and drop.
    /// The serial of the last button press, which starting a drag needs.
    press_serial: u32,
    drag_in: Option<DragIn>,
    /// The app's own drag: its source, window and data.
    drag_out: Option<(u32, Handle, Arc<DragData>)>,
    /// The transparent pixel invisible windows show.
    clear_pixel: Option<(File, Mmap, u32)>,
    // Cursors for compositors without cursor-shape-v1.
    cursor_surface: Option<u32>,
    cursor_cache: HashMap<(Cursor, i32), Option<CursorBuf>>,
    // Input methods (text-input-v3).
    text_input: Option<u32>,
    /// The window the compositor sends input method text to.
    ti_focus: Option<Handle>,
    /// Each window's focused text field.
    ime_want: HashMap<Handle, ImeState>,
    /// What the compositor was last told (`None`: disabled).
    ti_sent: Option<ImeState>,
    ti_pending: TiPending,
    /// The last change came from the input method.
    ti_from_ime: bool,
    ti_preedit_shown: bool,
}

/// Plain-text clipboard types, most preferred first.
use dnd::TEXT_MIMES;
/// Logical pixels scrolled per wheel notch.
const WHEEL_STEP: f32 = 48.0;
/// Presents closer together than this are a burst, paced by frame
/// callbacks. Longer than the refresh interval of any display down to
/// 20 Hz, so a burst never presents faster than the display. A present
/// later than this after the last one gets no callback; the one after it
/// then waits for none, which for presents this far apart moves none.
const PACE: Duration = Duration::from_millis(50);
/// How long a window that stops changing keeps more memory than the
/// buffer it shows needs.
const SPARE_KEPT: Duration = Duration::from_secs(2);
const ARGB8888: u32 = 0;

/// `rects` merged into a few, inside `full`.
fn clipped(rects: Vec<IRect>, full: &IRect) -> Vec<IRect> {
    merge_rects(rects, 8).into_iter().map(|r| r.intersect(full)).filter(|r| !r.is_empty()).collect()
}

fn cursor_shape(c: Cursor) -> u32 {
    match c {
        Cursor::Default => 1,
        Cursor::Pointer => 4,
        Cursor::Text => 9,
        Cursor::Grab => 16,
        Cursor::Grabbing => 17,
        Cursor::Crosshair => 8,
        Cursor::NotAllowed => 15,
        Cursor::Move => 13,
        Cursor::ResizeEW => 26,
        Cursor::ResizeNS => 27,
        Cursor::ResizeNWSE => 29,
        Cursor::ResizeNESW => 28,
        Cursor::Wait => 6,
    }
}

fn resize_edge(e: ResizeEdge) -> u32 {
    match e {
        ResizeEdge::Top => 1,
        ResizeEdge::Bottom => 2,
        ResizeEdge::Left => 4,
        ResizeEdge::TopLeft => 5,
        ResizeEdge::BottomLeft => 6,
        ResizeEdge::Right => 8,
        ResizeEdge::TopRight => 9,
        ResizeEdge::BottomRight => 10,
    }
}

fn is_modifier(k: &Key) -> bool {
    matches!(k, Key::Shift | Key::Control | Key::Alt | Key::Logo | Key::CapsLock)
}

impl Wayland {
    pub fn connect() -> io::Result<Wayland> {
        Wayland::start(Conn::connect()?)
    }

    fn start(conn: Conn) -> io::Result<Wayland> {
        let (wake_r, wake_w) = sys::pipe()?;
        sys::set_nonblocking(&wake_r, true)?;
        sys::set_nonblocking(&wake_w, true)?;
        let mut wl = Wayland {
            conn,
            objects: HashMap::from([(1, Obj::Display)]),
            next_id: 2,
            free_ids: Vec::new(),
            registry: 0,
            g: Globals::default(),
            output_scale: HashMap::new(),
            output_pending: HashMap::new(),
            outputs: Vec::new(),
            lock: None,
            wins: HashMap::new(),
            next_handle: 1,
            events: Vec::new(),
            sync_done: false,
            payload: Vec::new(),
            wake_r,
            wake_w: Arc::new(File::from(wake_w)),
            late: Arc::default(),
            pointer: None,
            touchscreen: None,
            touch: Touch::default(),
            touched: None,
            keyboard: None,
            shape_device: None,
            pointer_focus: None,
            pointer_pos: Point::default(),
            enter_serial: 0,
            last_serial: 0,
            kb_focus: None,
            keymap: None,
            mods: ModState::default(),
            repeat_rate: 25,
            repeat_delay: 600,
            repeat: None,
            wheel: (0.0, 0.0),
            wheel_steps: (0.0, 0.0),
            data_device: None,
            selection_offer: None,
            offer_mimes: HashMap::new(),
            own_source: None,
            own_text: Arc::from(""),
            press_serial: 0,
            drag_in: None,
            drag_out: None,
            clear_pixel: None,
            cursor_surface: None,
            cursor_cache: HashMap::new(),
            text_input: None,
            ti_focus: None,
            ime_want: HashMap::new(),
            ti_sent: None,
            ti_pending: TiPending::default(),
            ti_from_ime: false,
            ti_preedit_shown: false,
        };
        wl.registry = wl.new_id(Obj::Registry);
        let r = wl.registry;
        wl.conn.send(1, 1, &[Arg::U(r)]);
        wl.roundtrip()?; // globals
        if wl.g.compositor.is_none() || wl.g.shm.is_none() || wl.g.wm_base.is_none() {
            return Err(err("compositor lacks wl_compositor, wl_shm or xdg_wm_base"));
        }
        if let (Some(m), Some((seat, _))) = (wl.g.data_manager, wl.g.seat) {
            let dd = wl.new_id(Obj::DataDevice);
            wl.conn.send(m, 1, &[Arg::U(dd), Arg::U(seat)]);
            wl.data_device = Some(dd);
        }
        if let (Some(m), Some((seat, _))) = (wl.g.text_input_manager, wl.g.seat) {
            let ti = wl.new_id(Obj::TextInput);
            wl.conn.send(m, 1, &[Arg::U(ti), Arg::U(seat)]);
            wl.text_input = Some(ti);
        }
        wl.roundtrip()?; // seat capabilities, output scales, keymap
        Ok(wl)
    }

    fn new_id(&mut self, o: Obj) -> u32 {
        let id = self.free_ids.pop().unwrap_or_else(|| {
            self.next_id += 1;
            self.next_id - 1
        });
        self.objects.insert(id, o);
        id
    }

    /// Send a destructor request and stop routing the object's events.
    fn destroy(&mut self, id: u32, op: u16) {
        self.conn.send(id, op, &[]);
        if id >= 0xff00_0000 {
            // Server-created ids get no delete_id.
            self.objects.remove(&id);
        } else if let Some(o) = self.objects.get_mut(&id) {
            *o = Obj::Dead;
        }
    }

    fn compositor(&self) -> (u32, u32) {
        self.g.compositor.unwrap_or((0, 0))
    }

    fn output_mut(&mut self, id: u32) -> Option<&mut OutputSlot> {
        self.outputs.iter_mut().find(|o| o.id == id)
    }

    /// Tell the app every output described so far.
    fn push_outputs(&mut self) {
        let list: Vec<OutputInfo> = self.outputs.iter().filter_map(|o| o.current.clone()).collect();
        self.events.retain(|e| !matches!(e, PlatformEvent::Outputs(_)));
        self.events.push(PlatformEvent::Outputs(list));
    }

    /// The `wl_output` with this connector name (`None`: the first one).
    fn find_output(&self, name: Option<&str>) -> io::Result<u32> {
        let found = match name {
            Some(n) => self.outputs.iter().find(|o| o.current.as_ref().is_some_and(|c| c.name == n)),
            None => self.outputs.iter().find(|o| o.current.is_some()),
        };
        found.map(|o| o.id).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("wisp: no output {}", name.unwrap_or("at all"))))
    }

    fn roundtrip(&mut self) -> io::Result<()> {
        let cb = self.new_id(Obj::Sync);
        self.conn.send(1, 0, &[Arg::U(cb)]);
        self.conn.flush()?;
        self.sync_done = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.sync_done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(err("the Wayland compositor did not answer"));
            }
            let mut p = [PollFd { fd: self.conn.sock.as_raw_fd(), events: POLLIN, revents: 0 }];
            sys::poll_fds(&mut p, sys::timeout_ms(left))?;
            self.conn.read()?;
            self.dispatch()?;
        }
        Ok(())
    }

    fn dispatch(&mut self) -> io::Result<()> {
        let mut payload = std::mem::take(&mut self.payload);
        let mut result = Ok(());
        while let Some((obj, op)) = self.conn.next(&mut payload) {
            if let Some(k) = self.objects.get(&obj).copied() {
                if let Err(e) = self.event(obj, k, op, &payload) {
                    result = Err(e);
                    break;
                }
            }
        }
        self.payload = payload;
        result
    }

    fn bind(&mut self, name: u32, iface: &str, version: u32, kind: Obj) -> u32 {
        let id = self.new_id(kind);
        let r = self.registry;
        self.conn.send(r, 0, &[Arg::U(name), Arg::S(iface), Arg::U(version), Arg::U(id)]);
        id
    }

    /// The drag over a window left it, or another began.
    fn drag_gone(&mut self) {
        if let Some(d) = self.drag_in.take() {
            if d.choice.is_some() {
                self.events.push(PlatformEvent::DragLeave(d.win));
            }
            self.offer_mimes.remove(&d.offer);
            self.destroy(d.offer, 2);
        }
    }

    /// Read what was dropped and hand it to the window.
    fn drop_in(&mut self) {
        let Some(d) = self.drag_in.take() else { return };
        match d.choice.filter(|_| d.accepted) {
            // The app's own drag (only it can be under way while the app
            // drags): no pipe to itself, which it could not answer.
            Some(_) if self.drag_out.is_some() => {
                let data = self.drag_out.as_ref().map(|o| (*o.2).clone());
                self.dropped(d, data);
            }
            Some((_, mime)) => {
                if let Some(b) = self.receive(d.offer, mime, For::Drop(d)) {
                    self.dropped(d, b.map(|b| dnd::decode(mime, &b)));
                }
            }
            None => self.dropped(d, None),
        }
    }

    /// Ends the drop `d`, which brought `data`.
    fn dropped(&mut self, d: DragIn, data: Option<DragData>) {
        if d.accepted && self.g.data_manager_v >= 3 {
            self.conn.send(d.offer, 3, &[]);
        }
        self.offer_mimes.remove(&d.offer);
        self.destroy(d.offer, 2);
        let _ = self.conn.flush();
        match data {
            Some(data) => self.events.push(PlatformEvent::Drop(d.win, d.pos, data)),
            None if d.choice.is_some() => self.events.push(PlatformEvent::DragLeave(d.win)),
            None => {}
        }
    }

    /// An offer's data of type `mime`, through a pipe. The other
    /// application answers within a millisecond or so, unless it is busy or
    /// hung: then `None`, a thread reads on, and [`Self::received`] gets
    /// what came.
    fn receive(&mut self, offer: u32, mime: &'static str, what: For) -> Option<Option<Vec<u8>>> {
        let Ok(r) = self.ask(offer, mime) else { return Some(None) };
        let mut data = Vec::new();
        match sys::read_all_timeout(&r, ANSWER_AT_ONCE, TRANSFER_MAX, &mut data) {
            Ok(()) => return Some(Some(data)),
            Err(e) if e.kind() != io::ErrorKind::TimedOut => return Some(None),
            Err(_) => {}
        }
        let (late, wake) = (self.late.clone(), self.waker());
        let read = move || {
            let ok = sys::read_all_timeout(&r, TRANSFER, TRANSFER_MAX, &mut data).is_ok();
            late.lock().unwrap_or_else(|e| e.into_inner()).push((what, mime, ok.then_some(data)));
            wake();
        };
        match std::thread::Builder::new().name("wisp-receive".into()).spawn(read) {
            Ok(_) => None,
            Err(_) => Some(None),
        }
    }

    /// Asks for an offer's data of type `mime`: the pipe it will come through.
    fn ask(&mut self, offer: u32, mime: &str) -> io::Result<OwnedFd> {
        let (r, w) = sys::pipe()?;
        self.conn.send(offer, 1, &[Arg::S(mime), Arg::Fd(w.as_fd())]);
        self.conn.flush()?;
        Ok(r)
    }

    /// Hands on what the threads of [`Self::receive`] read.
    fn received(&mut self) {
        let late = std::mem::take(&mut *self.late.lock().unwrap_or_else(|e| e.into_inner()));
        for (what, mime, data) in late {
            match (what, data) {
                (For::Drop(d), data) => self.dropped(d, data.map(|b| dnd::decode(mime, &b))),
                (For::Paste(w), Some(b)) => self.events.push(PlatformEvent::Ime(w, ImeEvent::Commit(String::from_utf8_lossy(&b).into_owned()))),
                (For::Paste(_), None) => {}
            }
        }
    }

    /// The clipboard's offer from another application, and which of its
    /// text types to ask for.
    fn text_offer(&self) -> Option<(u32, &'static str)> {
        let offer = self.selection_offer?;
        let mimes = self.offer_mimes.get(&offer)?;
        let mime = TEXT_MIMES.iter().find(|m| mimes.iter().any(|x| x == *m))?;
        Some((offer, mime))
    }

    fn win_by_surface(&self, s: u32) -> Option<Handle> {
        match self.objects.get(&s) {
            Some(Obj::Surface(h)) => Some(*h),
            _ => None,
        }
    }

    fn event(&mut self, id: u32, kind: Obj, op: u16, payload: &[u8]) -> io::Result<()> {
        let mut r = Rd { b: payload, p: 0 };
        match (kind, op) {
            (Obj::Display, 0) => {
                let (obj, code, msg) = (r.u(), r.u(), r.s());
                let what = self.objects.get(&obj).copied();
                return Err(err(format!("Wayland protocol error on object {obj} ({what:?}), code {code}: {msg}")));
            }
            (Obj::Display, 1) => {
                let gone = r.u();
                if self.objects.remove(&gone).is_some() && gone < 0xff00_0000 {
                    self.free_ids.push(gone);
                }
            }
            (Obj::Registry, 0) => {
                let (name, iface, ver) = (r.u(), r.s(), r.u());
                self.global(name, &iface, ver);
            }
            (Obj::Registry, 1) => {
                let name = r.u();
                if let Some(i) = self.outputs.iter().position(|o| o.global == name) {
                    let o = self.outputs.remove(i);
                    self.output_scale.remove(&o.id);
                    self.output_pending.remove(&o.id);
                    for w in self.wins.values_mut() {
                        w.outputs.retain(|x| *x != o.id);
                    }
                    self.destroy(o.id, 0);
                    self.push_outputs();
                }
            }
            (Obj::Sync, 0) => self.sync_done = true,
            (Obj::Frame(h), 0) => {
                if let Some(w) = self.wins.get_mut(&h) {
                    w.frame_pending = false;
                    self.events.push(PlatformEvent::Frame(h));
                }
            }
            (Obj::WmBase, 0) => {
                let serial = r.u();
                self.conn.send(id, 3, &[Arg::U(serial)]);
            }
            (Obj::Output, 0) => {
                let (x, y, _pw, _ph, _subpixel, make, model) = (r.i(), r.i(), r.i(), r.i(), r.i(), r.s(), r.s());
                if let Some(o) = self.output_mut(id) {
                    (o.pending.x, o.pending.y, o.pending.make, o.pending.model) = (x, y, make, model);
                }
            }
            (Obj::Output, 1) => {
                let (flags, w, h, refresh) = (r.u(), r.i(), r.i(), r.i());
                if let Some(o) = self.output_mut(id).filter(|_| flags & 1 != 0) {
                    (o.pending.width, o.pending.height, o.pending.refresh_mhz) = (w, h, refresh);
                }
            }
            (Obj::Output, 4) => {
                let name = r.s();
                if let Some(o) = self.output_mut(id) {
                    o.pending.name = name;
                }
            }
            (Obj::Output, 5) => {
                let d = r.s();
                if let Some(o) = self.output_mut(id) {
                    o.pending.description = d;
                }
            }
            (Obj::Output, 3) => {
                let s = r.i();
                self.output_pending.insert(id, s);
                if let Some(o) = self.output_mut(id) {
                    o.pending.scale = s;
                }
            }
            (Obj::Output, 2) => {
                if let Some(o) = self.output_mut(id) {
                    if o.pending.scale == 0 {
                        o.pending.scale = 1;
                    }
                    o.current = Some(o.pending.clone());
                    self.push_outputs();
                }
                if let Some(s) = self.output_pending.remove(&id) {
                    self.output_scale.insert(id, s);
                    let hs: Vec<Handle> = self.wins.iter().filter(|(_, w)| w.outputs.contains(&id)).map(|(h, _)| *h).collect();
                    for h in hs {
                        self.rescale(h);
                    }
                }
            }
            (Obj::Seat, 0) => self.seat_caps(id, r.u()),
            (Obj::Surface(h), 0 | 1) => {
                let out = r.u();
                if let Some(w) = self.wins.get_mut(&h) {
                    w.outputs.retain(|o| *o != out);
                    if op == 0 {
                        w.outputs.push(out);
                    }
                }
                self.rescale(h);
            }
            (Obj::Surface(h), 2) => {
                let s = r.i();
                if let Some(w) = self.wins.get_mut(&h) {
                    w.preferred_scale = Some(s);
                }
                self.rescale(h);
            }
            (Obj::FracScale(h), 0) => {
                let s = r.u() as f32 / 120.0;
                if let Some(w) = self.wins.get_mut(&h) {
                    w.frac_scale = Some(s);
                }
                self.rescale(h);
            }
            (Obj::Toplevel(h), 0) => {
                let (w, hgt) = (r.i(), r.i());
                let states = r.arr();
                let maximized = states.chunks_exact(4).any(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]) == 1);
                if let Some(win) = self.wins.get_mut(&h) {
                    win.pending = Some((w, hgt, maximized));
                }
            }
            (Obj::Toplevel(h), 1) => self.events.push(PlatformEvent::CloseRequested(h)),
            (Obj::LayerSurface(h), 0) => {
                let (serial, w, hgt) = (r.u(), r.u(), r.u());
                self.conn.send(id, 6, &[Arg::U(serial)]);
                if let Some(win) = self.wins.get_mut(&h) {
                    win.pending = Some((w as i32, hgt as i32, false));
                }
                self.configure(h);
            }
            (Obj::LayerSurface(h), 1) => self.events.push(PlatformEvent::SurfaceClosed(h)),
            (Obj::LockSurface(h), 0) => {
                let (serial, w, hgt) = (r.u(), r.u(), r.u());
                self.conn.send(id, 1, &[Arg::U(serial)]);
                if let Some(win) = self.wins.get_mut(&h) {
                    win.pending = Some((w as i32, hgt as i32, false));
                }
                self.configure(h);
            }
            (Obj::SessionLock, 0) => {
                if let Some(l) = self.lock.as_mut().filter(|l| l.0 == id) {
                    l.1 = true;
                    self.events.push(PlatformEvent::Locked);
                }
            }
            (Obj::SessionLock, 1) => {
                if let Some((lock, locked)) = self.lock.take_if(|l| l.0 == id) {
                    // After `locked` only unlock_and_destroy may end the object.
                    self.destroy(lock, if locked { 2 } else { 0 });
                    self.events.push(PlatformEvent::LockFinished);
                }
            }
            (Obj::XdgSurface(h), 0) => {
                let serial = r.u();
                self.conn.send(id, 4, &[Arg::U(serial)]);
                self.configure(h);
            }
            (Obj::Decoration(h), 0) => {
                let mode = r.u();
                if let Some(w) = self.wins.get_mut(&h) {
                    w.csd = mode == 1;
                }
            }
            (Obj::Buffer(h), 0) => {
                if let Some(s) = self.wins.get_mut(&h).and_then(|w| w.slots.iter_mut().find(|s| s.buffer == id)) {
                    s.busy = false;
                }
            }
            (Obj::Pointer, _) => self.pointer_event(op, &mut r),
            (Obj::Keyboard, _) => self.keyboard_event(op, &mut r),
            (Obj::Touch, _) => self.touch_event(op, &mut r),
            (Obj::TextInput, _) => self.text_input_event(op, &mut r),
            (Obj::DataDevice, 0) => {
                let offer = r.u();
                self.objects.insert(offer, Obj::DataOffer);
                self.offer_mimes.insert(offer, Vec::new());
            }
            (Obj::DataDevice, 1) => {
                let (serial, surface, x, y, offer) = (r.u(), r.u(), r.f(), r.f(), r.u());
                self.drag_gone();
                let win = self.win_by_surface(surface);
                let Some(win) = win.filter(|_| offer != 0) else {
                    if offer != 0 {
                        self.offer_mimes.remove(&offer);
                        self.destroy(offer, 2);
                    }
                    return Ok(());
                };
                let choice = self.offer_mimes.get(&offer).and_then(|m| dnd::choose(m));
                if self.g.data_manager_v >= 3 {
                    // Copy or move, preferring copy.
                    self.conn.send(offer, 4, &[Arg::U(1 | 2), Arg::U(1)]);
                }
                let pos = Point::new(x, y);
                self.drag_in = Some(DragIn { offer, serial, win, pos, choice, accepted: false });
                match choice {
                    Some((kind, _)) => self.events.push(PlatformEvent::DragOver(win, pos, kind)),
                    None => self.conn.send(offer, 0, &[Arg::U(serial), Arg::U(0)]),
                }
            }
            (Obj::DataDevice, 2) => self.drag_gone(),
            (Obj::DataDevice, 3) => {
                let (_time, x, y) = (r.u(), r.f(), r.f());
                if let Some(d) = &mut self.drag_in {
                    d.pos = Point::new(x, y);
                    if let Some((kind, _)) = d.choice {
                        self.events.push(PlatformEvent::DragOver(d.win, d.pos, kind));
                    }
                }
            }
            (Obj::DataDevice, 4) => self.drop_in(),
            (Obj::DataDevice, 5) => {
                let offer = r.u();
                if let Some(old) = self.selection_offer.take() {
                    if old != offer {
                        self.offer_mimes.remove(&old);
                        self.destroy(old, 2);
                    }
                }
                self.selection_offer = (offer != 0).then_some(offer);
            }
            (Obj::DataOffer, 0) => {
                let mime = r.s();
                if let Some(v) = self.offer_mimes.get_mut(&id) {
                    v.push(mime);
                }
            }
            (Obj::DataSource, 1) => {
                let _mime = r.s();
                if let Some(fd) = self.conn.in_fds.pop_front() {
                    // Write on a thread so a slow reader cannot stall the UI.
                    let text = self.own_text.clone();
                    std::thread::spawn(move || {
                        let _ = sys::set_nonblocking(&fd, false);
                        let _ = File::from(fd).write_all(text.as_bytes());
                    });
                }
            }
            (Obj::DataSource, 2) => {
                if self.own_source == Some(id) {
                    self.own_source = None;
                }
                self.destroy(id, 1);
            }
            (Obj::DragSource, 1) => {
                let mime = r.s();
                if let (Some(fd), Some((_, _, data))) = (self.conn.in_fds.pop_front(), &self.drag_out) {
                    let bytes = dnd::encode(data, &mime);
                    std::thread::spawn(move || {
                        let _ = sys::set_nonblocking(&fd, false);
                        let _ = File::from(fd).write_all(&bytes);
                    });
                }
            }
            // Cancelled (no target took it), or finished.
            (Obj::DragSource, 2 | 4) => {
                if let Some((src, h, _)) = self.drag_out.take_if(|d| d.0 == id) {
                    self.events.push(PlatformEvent::DragEnded(h, op == 4));
                    self.destroy(src, 1);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn global(&mut self, name: u32, iface: &str, ver: u32) {
        match iface {
            "wl_compositor" if self.g.compositor.is_none() => {
                let v = ver.min(6);
                self.g.compositor = Some((self.bind(name, iface, v, Obj::Global), v));
            }
            "wl_shm" if self.g.shm.is_none() => self.g.shm = Some(self.bind(name, iface, 1, Obj::Global)),
            "xdg_wm_base" if self.g.wm_base.is_none() => self.g.wm_base = Some(self.bind(name, iface, ver.min(6), Obj::WmBase)),
            "wl_seat" if self.g.seat.is_none() => {
                let v = ver.min(8);
                self.g.seat = Some((self.bind(name, iface, v, Obj::Seat), v));
            }
            "wl_output" => {
                let id = self.bind(name, iface, ver.min(4), Obj::Output);
                self.outputs.push(OutputSlot { id, global: name, pending: OutputInfo::default(), current: None });
            }
            "wl_data_device_manager" if self.g.data_manager.is_none() => {
                self.g.data_manager = Some(self.bind(name, iface, ver.min(3), Obj::Global));
                self.g.data_manager_v = ver.min(3);
            }
            "zxdg_decoration_manager_v1" => self.g.decoration = Some(self.bind(name, iface, 1, Obj::Global)),
            "wp_fractional_scale_manager_v1" => self.g.fractional = Some(self.bind(name, iface, 1, Obj::Global)),
            "wp_viewporter" => self.g.viewporter = Some(self.bind(name, iface, 1, Obj::Global)),
            "wp_cursor_shape_manager_v1" => self.g.cursor_shape = Some(self.bind(name, iface, 1, Obj::Global)),
            "zwp_text_input_manager_v3" => self.g.text_input_manager = Some(self.bind(name, iface, 1, Obj::Global)),
            "zwlr_layer_shell_v1" if self.g.layer_shell.is_none() => {
                let v = ver.min(4);
                self.g.layer_shell = Some((self.bind(name, iface, v, Obj::Global), v));
            }
            "ext_session_lock_manager_v1" if self.g.session_lock.is_none() => self.g.session_lock = Some(self.bind(name, iface, 1, Obj::Global)),
            _ => {}
        }
    }

    fn seat_version(&self) -> u32 {
        self.g.seat.map(|s| s.1).unwrap_or(1)
    }

    fn seat_caps(&mut self, seat: u32, caps: u32) {
        let v = self.seat_version();
        if caps & 1 != 0 && self.pointer.is_none() {
            let p = self.new_id(Obj::Pointer);
            self.conn.send(seat, 0, &[Arg::U(p)]);
            self.pointer = Some(p);
            if let Some(m) = self.g.cursor_shape {
                let d = self.new_id(Obj::Quiet);
                self.conn.send(m, 1, &[Arg::U(d), Arg::U(p)]);
                self.shape_device = Some(d);
            }
        } else if caps & 1 == 0 {
            if let Some(d) = self.shape_device.take() {
                self.destroy(d, 0);
            }
            if let Some(p) = self.pointer.take() {
                if v >= 3 {
                    self.destroy(p, 1);
                }
            }
        }
        if caps & 2 != 0 && self.keyboard.is_none() {
            let k = self.new_id(Obj::Keyboard);
            self.conn.send(seat, 1, &[Arg::U(k)]);
            self.keyboard = Some(k);
        } else if caps & 2 == 0 {
            self.repeat = None;
            if let Some(k) = self.keyboard.take() {
                if v >= 3 {
                    self.destroy(k, 0);
                }
            }
        }
        if caps & 4 != 0 && self.touchscreen.is_none() {
            let t = self.new_id(Obj::Touch);
            self.conn.send(seat, 2, &[Arg::U(t)]);
            self.touchscreen = Some(t);
        } else if caps & 4 == 0 {
            if let Some(t) = self.touchscreen.take() {
                if v >= 3 {
                    self.destroy(t, 0);
                }
            }
        }
    }

    fn touch_event(&mut self, op: u16, r: &mut Rd) {
        let (id, phase, pos) = match op {
            0 => {
                let (serial, _time, surface, id, x, y) = (r.u(), r.u(), r.u(), r.i(), r.f(), r.f());
                (self.last_serial, self.press_serial) = (serial, serial);
                if self.touch.is_idle() {
                    self.touched = self.win_by_surface(surface);
                }
                (id, Phase::Down, Point::new(x, y))
            }
            1 => {
                (self.last_serial, _) = (r.u(), r.u());
                (r.i(), Phase::Up, Point::ZERO)
            }
            2 => {
                let (_time, id, x, y) = (r.u(), r.i(), r.f(), r.f());
                (id, Phase::Move, Point::new(x, y))
            }
            // The compositor took all of them, whatever their ids.
            4 => (self.touch.id().unwrap_or(0) as i32, Phase::Cancel, Point::ZERO),
            _ => return,
        };
        let mut out = Vec::new();
        self.touch.event(id.into(), phase, pos, Instant::now(), &mut out);
        self.fingers(out);
    }

    fn fingers(&mut self, out: Vec<(PointerKind, Point)>) {
        let Some(h) = self.touched else { return };
        let mods = self.mods.modifiers();
        self.events.extend(out.into_iter().map(|(kind, pos)| PlatformEvent::Pointer(h, PointerEvent { kind, pos, mods, clicks: 1 })));
    }

    /// Apply an acknowledged configure.
    fn configure(&mut self, h: Handle) {
        let Some(w) = self.wins.get_mut(&h) else { return };
        let (cw, ch, maximized) = w.pending.take().unwrap_or((0, 0, w.maximized));
        // Zero leaves that dimension to the client.
        let mut size = Size::new(if cw > 0 { cw as f32 } else { w.size.w }, if ch > 0 { ch as f32 } else { w.size.h });
        if let Some(m) = w.min_size {
            size = Size::new(size.w.max(m.w), size.h.max(m.h));
        }
        let scale = w.scale(&self.output_scale);
        let changed = !w.configured || size != w.size || maximized != w.maximized || scale != w.applied_scale;
        w.size = size;
        w.maximized = maximized;
        w.configured = true;
        w.applied_scale = scale;
        if changed {
            self.events.push(PlatformEvent::Configure { window: h, size, scale, maximized });
        }
    }

    fn rescale(&mut self, h: Handle) {
        let Some(w) = self.wins.get_mut(&h) else { return };
        let scale = w.scale(&self.output_scale);
        if w.configured && scale != w.applied_scale {
            w.applied_scale = scale;
            self.events.push(PlatformEvent::Configure { window: h, size: w.size, scale, maximized: w.maximized });
            if self.pointer_focus == Some(h) {
                self.apply_cursor(h);
            }
        }
    }

    fn emit_pointer(&mut self, kind: PointerKind) {
        if let Some(h) = self.pointer_focus {
            let pe = PointerEvent { kind, pos: self.pointer_pos, mods: self.mods.modifiers(), clicks: 1 };
            self.events.push(PlatformEvent::Pointer(h, pe));
        }
    }

    fn flush_wheel(&mut self) {
        let (dx, dy) = if self.wheel_steps != (0.0, 0.0) {
            (self.wheel_steps.0 * WHEEL_STEP, self.wheel_steps.1 * WHEEL_STEP)
        } else {
            self.wheel
        };
        self.wheel = (0.0, 0.0);
        self.wheel_steps = (0.0, 0.0);
        if dx != 0.0 || dy != 0.0 {
            self.emit_pointer(PointerKind::Wheel { dx, dy });
        }
    }

    fn pointer_event(&mut self, op: u16, r: &mut Rd) {
        match op {
            0 => {
                let (serial, surface, x, y) = (r.u(), r.u(), r.f(), r.f());
                self.enter_serial = serial;
                self.pointer_focus = self.win_by_surface(surface);
                self.pointer_pos = Point::new(x, y);
                if let Some(h) = self.pointer_focus {
                    self.apply_cursor(h);
                    self.emit_pointer(PointerKind::Move);
                }
            }
            1 => {
                self.emit_pointer(PointerKind::Leave);
                self.pointer_focus = None;
            }
            2 => {
                let (_time, x, y) = (r.u(), r.f(), r.f());
                self.pointer_pos = Point::new(x, y);
                self.emit_pointer(PointerKind::Move);
            }
            3 => {
                let (serial, _time, button, state) = (r.u(), r.u(), r.u(), r.u());
                self.last_serial = serial;
                if state == 1 {
                    self.press_serial = serial;
                }
                let b = match button {
                    0x110 => MouseButton::Left,
                    0x111 => MouseButton::Right,
                    0x112 => MouseButton::Middle,
                    0x113 | 0x116 => MouseButton::Back,
                    0x114 | 0x115 => MouseButton::Forward,
                    _ => return,
                };
                self.emit_pointer(if state == 1 { PointerKind::Down(b) } else { PointerKind::Up(b) });
            }
            4 => {
                let (_time, axis, v) = (r.u(), r.u(), r.f());
                if axis == 0 {
                    self.wheel.1 += v;
                } else {
                    self.wheel.0 += v;
                }
                if self.seat_version() < 5 {
                    self.flush_wheel();
                }
            }
            5 => self.flush_wheel(),
            8 | 9 => {
                let (axis, v) = (r.u(), r.i());
                let steps = if op == 9 { v as f32 / 120.0 } else { v as f32 };
                if axis == 0 {
                    self.wheel_steps.1 += steps;
                } else {
                    self.wheel_steps.0 += steps;
                }
            }
            _ => {}
        }
    }

    fn key_event(&self, key: u32, repeat: bool) -> KeyEvent {
        let sym = self.keymap.as_ref().and_then(|k| k.keysym(key + 8, &self.mods)).or_else(|| keys::us_fallback(key, self.mods.shift ^ self.mods.caps));
        let k = sym.map(keys::keysym_to_key).unwrap_or(Key::Unknown(key));
        let text = if self.mods.ctrl || self.mods.alt || self.mods.logo {
            None
        } else {
            sym.and_then(keys::keysym_to_char).filter(|c| !c.is_control()).map(String::from)
        };
        KeyEvent { key: k, text, mods: self.mods.modifiers(), repeat }
    }

    fn keyboard_event(&mut self, op: u16, r: &mut Rd) {
        match op {
            0 => {
                let (format, size) = (r.u(), r.u() as usize);
                let Some(fd) = self.conn.in_fds.pop_front() else { return };
                if format != 1 {
                    return;
                }
                if let Ok(m) = Mmap::read_only(&fd, size) {
                    let b = m.bytes();
                    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                    self.keymap = Some(Keymap::parse(&String::from_utf8_lossy(&b[..end])));
                }
            }
            1 => {
                let (serial, surface) = (r.u(), r.u());
                self.last_serial = serial;
                self.kb_focus = self.win_by_surface(surface);
                if let Some(h) = self.kb_focus {
                    self.events.push(PlatformEvent::Focus(h, true));
                }
            }
            2 => {
                if let Some(h) = self.kb_focus.take() {
                    self.events.push(PlatformEvent::Focus(h, false));
                }
                self.repeat = None;
            }
            3 => {
                let (serial, _time, key, state) = (r.u(), r.u(), r.u(), r.u());
                self.last_serial = serial;
                if state == 0 {
                    if self.repeat.as_ref().is_some_and(|rp| rp.code == key) {
                        self.repeat = None;
                    }
                    return;
                }
                let ev = self.key_event(key, state == 2);
                let repeats = !is_modifier(&ev.key);
                if let Some(h) = self.kb_focus {
                    self.events.push(PlatformEvent::Key(h, ev));
                }
                if state == 1 && repeats && self.repeat_rate > 0 {
                    let next = Instant::now() + Duration::from_millis(self.repeat_delay.max(0) as u64);
                    self.repeat = Some(Repeat { code: key, next });
                }
            }
            4 => {
                let (_serial, dep, lat, lock, group) = (r.u(), r.u(), r.u(), r.u(), r.u());
                self.mods = match &self.keymap {
                    Some(k) => k.mod_state(dep, lat, lock, group),
                    None => Keymap::default().mod_state(dep, lat, lock, group),
                };
            }
            5 => {
                self.repeat_rate = r.i();
                self.repeat_delay = r.i();
            }
            _ => {}
        }
    }

    fn text_input_event(&mut self, op: u16, r: &mut Rd) {
        match op {
            0 => {
                self.ti_focus = self.win_by_surface(r.u());
                self.ti_sent = None;
                self.ti_sync();
            }
            1 => {
                // The input method is gone from this window: drop what it
                // was composing.
                if let Some(h) = self.ti_focus.take() {
                    if std::mem::take(&mut self.ti_preedit_shown) {
                        self.events.push(PlatformEvent::Ime(h, ImeEvent::Preedit { text: String::new(), cursor: None }));
                    }
                }
                self.ti_sent = None;
                self.ti_pending = TiPending::default();
            }
            2 => self.ti_pending.preedit = Some((r.s(), r.i(), r.i())),
            3 => self.ti_pending.commit = Some(r.s()),
            4 => self.ti_pending.delete = (r.u(), r.u()),
            5 => {
                // Applied in the protocol's order: delete, commit, preedit.
                let p = std::mem::take(&mut self.ti_pending);
                let Some(h) = self.ti_focus else { return };
                let mut push = |e| self.events.push(PlatformEvent::Ime(h, e));
                if p.delete != (0, 0) {
                    push(ImeEvent::DeleteSurrounding { before: p.delete.0 as usize, after: p.delete.1 as usize });
                }
                if let Some(c) = p.commit.filter(|c| !c.is_empty()) {
                    push(ImeEvent::Commit(c));
                }
                let (text, b, e) = p.preedit.unwrap_or_default();
                if !text.is_empty() || self.ti_preedit_shown {
                    let cursor = (b >= 0 && e >= 0).then_some((b as usize, e as usize));
                    self.ti_preedit_shown = !text.is_empty();
                    self.events.push(PlatformEvent::Ime(h, ImeEvent::Preedit { text, cursor }));
                }
                self.ti_from_ime = true;
            }
            _ => {}
        }
    }

    /// Bring the compositor's view of the focused text field up to date.
    fn ti_sync(&mut self) {
        let Some(ti) = self.text_input else { return };
        let want = self.ti_focus.and_then(|h| self.ime_want.get(&h)).cloned();
        let sent = self.ti_sent.take();
        match (&want, &sent) {
            (None, None) => return,
            (None, Some(_)) => self.conn.send(ti, 2, &[]),
            (Some(w), _) => {
                // Another field, or the field ended composing itself: start over.
                let restart = sent.as_ref().is_none_or(|s| s.id != w.id || s.serial != w.serial);
                if restart {
                    if sent.is_some() {
                        self.conn.send(ti, 2, &[]);
                        self.conn.send(ti, 7, &[]);
                    }
                    self.conn.send(ti, 1, &[]);
                }
                let changed = |f: &dyn Fn(&ImeState) -> bool| restart || sent.as_ref().is_some_and(|s| f(s) != f(w));
                if restart || sent.as_ref().is_some_and(|s| (&s.surrounding, s.cursor, s.anchor) != (&w.surrounding, w.cursor, w.anchor)) {
                    if !restart && !self.ti_from_ime {
                        self.conn.send(ti, 4, &[Arg::U(1)]);
                    }
                    let (text, cursor, anchor) = clip_surrounding(&w.surrounding, w.cursor, w.anchor);
                    self.conn.send(ti, 3, &[Arg::S(text), Arg::I(cursor as i32), Arg::I(anchor as i32)]);
                }
                if changed(&|s| s.password) || changed(&|s| s.multiline) {
                    let (hint, purpose) = match (w.password, w.multiline) {
                        (true, _) => (0x40 | 0x80, 8),
                        (false, true) => (0x200, 0),
                        _ => (0, 0),
                    };
                    self.conn.send(ti, 5, &[Arg::U(hint), Arg::U(purpose)]);
                }
                if restart || sent.as_ref().is_some_and(|s| s.caret != w.caret) {
                    let c = w.caret;
                    self.conn.send(ti, 6, &[Arg::I(c.x.round() as i32), Arg::I(c.y.round() as i32), Arg::I(c.w.ceil().max(1.0) as i32), Arg::I(c.h.ceil() as i32)]);
                }
            }
        }
        self.conn.send(ti, 7, &[]);
        self.ti_from_ime = false;
        self.ti_sent = want;
        let _ = self.conn.flush();
    }

    fn fire_repeat(&mut self) {
        let Some(rp) = &self.repeat else { return };
        let now = Instant::now();
        if now < rp.next {
            return;
        }
        let code = rp.code;
        let interval = Duration::from_secs_f64(1.0 / self.repeat_rate.max(1) as f64);
        if let Some(h) = self.kb_focus {
            let ev = self.key_event(code, true);
            self.events.push(PlatformEvent::Key(h, ev));
        }
        if let Some(rp) = &mut self.repeat {
            rp.next += interval;
            if rp.next < now {
                rp.next = now + interval;
            }
        }
    }

    /// A shared-memory buffer with `pixels` copied in (cursors).
    fn shm_buffer(&mut self, w: i32, h: i32, kind: Obj) -> io::Result<(File, Mmap, u32)> {
        let len = (w as usize) * (h as usize) * 4;
        let file = sys::memfd("wisp-buffer")?;
        file.set_len(len as u64)?;
        let map = Mmap::shared(&file, len)?;
        let shm = self.g.shm.unwrap_or(0);
        let pool = self.new_id(Obj::Quiet);
        self.conn.send(shm, 0, &[Arg::U(pool), Arg::Fd(file.as_fd()), Arg::I(len as i32)]);
        let buffer = self.new_id(kind);
        self.conn.send(pool, 0, &[Arg::U(buffer), Arg::I(0), Arg::I(w), Arg::I(h), Arg::I(w * 4), Arg::U(ARGB8888)]);
        // The buffer keeps the memory alive; the pool is no longer needed.
        self.destroy(pool, 1);
        Ok((file, map, buffer))
    }

    fn make_cursor(&mut self, kind: Cursor, scale: i32) -> Option<CursorBuf> {
        let (_, base) = cursor::theme_and_size();
        let img = cursor::load(kind, base * scale as u32)?;
        let (w, h) = (img.width as i32, img.height as i32);
        // Buffer size must be a multiple of the buffer scale.
        let s = if w % scale == 0 && h % scale == 0 { scale } else { 1 };
        let (file, mut map, buffer) = self.shm_buffer(w, h, Obj::Quiet).ok()?;
        map.pixels_mut()[..img.pixels.len()].copy_from_slice(&img.pixels);
        Some(CursorBuf { _file: file, buffer, size: (w, h), hot: (img.hot_x as i32, img.hot_y as i32), scale: s })
    }

    fn apply_cursor(&mut self, h: Handle) {
        let (Some(p), Some(w)) = (self.pointer, self.wins.get(&h)) else { return };
        let kind = w.cursor;
        if let Some(d) = self.shape_device {
            self.conn.send(d, 1, &[Arg::U(self.enter_serial), Arg::U(cursor_shape(kind))]);
            return;
        }
        let scale = w.scale(&self.output_scale).ceil().max(1.0) as i32;
        if !self.cursor_cache.contains_key(&(kind, scale)) {
            let c = self.make_cursor(kind, scale);
            self.cursor_cache.insert((kind, scale), c);
        }
        let Some(Some(c)) = self.cursor_cache.get(&(kind, scale)) else { return };
        let (buffer, size, hot, cs) = (c.buffer, c.size, c.hot, c.scale);
        let (comp, cver) = self.compositor();
        let surf = match self.cursor_surface {
            Some(s) => s,
            None => {
                let s = self.new_id(Obj::Quiet);
                self.conn.send(comp, 0, &[Arg::U(s)]);
                self.cursor_surface = Some(s);
                s
            }
        };
        if cver >= 3 {
            self.conn.send(surf, 8, &[Arg::I(cs)]);
        }
        self.conn.send(surf, 1, &[Arg::U(buffer), Arg::I(0), Arg::I(0)]);
        self.conn.send(surf, 2, &[Arg::I(0), Arg::I(0), Arg::I(size.0), Arg::I(size.1)]);
        self.conn.send(surf, 6, &[]);
        self.conn.send(p, 0, &[Arg::U(self.enter_serial), Arg::U(surf), Arg::I(hot.0 / cs), Arg::I(hot.1 / cs)]);
    }

    /// Index of a free buffer of the right size, creating one if needed.
    fn pick_slot(&mut self, h: Handle, bw: i32, bh: i32) -> Option<usize> {
        let w = self.wins.get(&h)?;
        if let Some(i) = w.slots.iter().position(|s| !s.busy && s.w == bw && s.h == bh) {
            return Some(i);
        }
        let reuse = w.slots.iter().position(|s| !s.busy);
        if reuse.is_none() && w.slots.len() >= 3 {
            return None;
        }
        let i = reuse.unwrap_or(w.slots.len());
        let (file, map, buffer) = match self.shm_buffer(bw, bh, Obj::Buffer(h)) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("wisp: cannot allocate a {bw}x{bh} buffer: {e}");
                return None;
            }
        };
        let slot = Slot { file, map, buffer, w: bw, h: bh, busy: false, stale: None };
        let old = {
            let w = self.wins.get_mut(&h)?;
            if i < w.slots.len() { Some(std::mem::replace(&mut w.slots[i], slot).buffer) } else {
                w.slots.push(slot);
                None
            }
        };
        if let Some(b) = old {
            self.destroy(b, 0);
        }
        Some(i)
    }

    /// Lets go of what windows that have stopped changing hold beyond the
    /// buffer they show: the spare ones, which only save copying it when
    /// the next change comes, and the memory of its transparent parts.
    /// Runs when the loop wakes for something else, never on a timer.
    fn rest(&mut self) {
        let mut spare = Vec::new();
        for w in self.wins.values_mut() {
            if w.at_rest || w.last_present.is_none_or(|t| t.elapsed() <= SPARE_KEPT) {
                continue;
            }
            let shown = w.shown;
            w.slots.retain(|s| {
                let keep = s.busy || Some(s.buffer) == shown;
                if !keep {
                    spare.push(s.buffer);
                }
                keep
            });
            if let [s] = &mut w.slots[..] {
                sys::free_zero_pages(&s.file, &mut s.map);
                w.at_rest = true;
            }
        }
        for b in spare {
            self.destroy(b, 0);
        }
    }

    /// Bring buffer scale, viewport and opaque region in line with the size.
    fn sync_surface_state(&mut self, h: Handle) {
        let (comp, cver) = self.compositor();
        let outputs = &self.output_scale;
        let Some(w) = self.wins.get_mut(&h) else { return };
        let logical = (w.size.w.round() as i32, w.size.h.round() as i32);
        let (want_scale, dest) = match (w.fractional(), w.viewport) {
            (Some(_), Some(vp)) => (1, Some(vp)),
            _ => (w.int_scale(outputs), None),
        };
        let mut msgs: Vec<(u32, u16, Vec<i32>)> = Vec::new();
        if want_scale != w.buffer_scale_sent && cver >= 3 {
            msgs.push((w.surface, 8, vec![want_scale]));
            w.buffer_scale_sent = want_scale;
        }
        match dest {
            Some(vp) if w.dest_sent != logical => {
                msgs.push((vp, 2, vec![logical.0, logical.1]));
                w.dest_sent = logical;
            }
            None if w.dest_sent != (-1, -1) && w.viewport.is_some() => {
                // Back to integer scaling: unset the destination.
                msgs.push((w.viewport.unwrap_or(0), 2, vec![-1, -1]));
                w.dest_sent = (-1, -1);
            }
            _ => {}
        }
        let opaque = !w.csd && !w.transparent && w.opaque_sent != logical;
        if opaque {
            w.opaque_sent = logical;
        }
        let surface = w.surface;
        for (obj, op, args) in msgs {
            let a: Vec<Arg> = args.into_iter().map(Arg::I).collect();
            self.conn.send(obj, op, &a);
        }
        if opaque {
            let region = self.new_id(Obj::Quiet);
            self.conn.send(comp, 1, &[Arg::U(region)]);
            self.conn.send(region, 1, &[Arg::I(0), Arg::I(0), Arg::I(logical.0), Arg::I(logical.1)]);
            self.conn.send(surface, 4, &[Arg::U(region)]);
            self.destroy(region, 0);
        }
    }

    /// Show an invisible window: the transparent pixel, stretched to its
    /// size. Nothing is drawn, and nothing more is sent until it is resized.
    fn present_invisible(&mut self, h: Handle, viewport: u32) {
        let Some(logical) = self.wins.get(&h).map(|w| (w.size.w.round() as i32, w.size.h.round() as i32)) else { return };
        if self.wins.get(&h).is_some_and(|w| w.dest_sent == logical) {
            return;
        }
        if self.clear_pixel.is_none() {
            // A new memfd reads as zeros: transparent black.
            match self.shm_buffer(1, 1, Obj::Quiet) {
                Ok(b) => self.clear_pixel = Some(b),
                Err(e) => {
                    eprintln!("wisp: cannot allocate a pixel buffer: {e}");
                    return;
                }
            }
        }
        let buffer = self.clear_pixel.as_ref().map(|b| b.2).unwrap_or(0);
        let (_, cver) = self.compositor();
        let Some(w) = self.wins.get_mut(&h) else { return };
        let surface = w.surface;
        w.dest_sent = logical;
        let rescale = w.buffer_scale_sent != 1 && cver >= 3;
        w.buffer_scale_sent = 1;
        if rescale {
            self.conn.send(surface, 8, &[Arg::I(1)]);
        }
        self.conn.send(viewport, 2, &[Arg::I(logical.0), Arg::I(logical.1)]);
        self.conn.send(surface, 1, &[Arg::U(buffer), Arg::I(0), Arg::I(0)]);
        self.conn.send(surface, 2, &[Arg::I(0), Arg::I(0), Arg::I(logical.0), Arg::I(logical.1)]);
        self.conn.send(surface, 6, &[]);
    }

    fn release_capture(&mut self, h: Handle) {
        // The compositor takes over the pointer for interactive moves and
        // resizes and the button release never reaches us.
        let pe = PointerEvent { kind: PointerKind::Up(MouseButton::Left), pos: self.pointer_pos, mods: self.mods.modifiers(), clicks: 1 };
        self.events.push(PlatformEvent::Pointer(h, pe));
    }
}

impl Backend for Wayland {
    fn create_window(&mut self, opts: &WindowOptions) -> io::Result<Handle> {
        // Check what the role needs before creating anything.
        let output = match &opts.role {
            SurfaceRole::Toplevel => 0,
            SurfaceRole::Layer(_) if self.g.layer_shell.is_none() => return Err(io::Error::new(io::ErrorKind::Unsupported, "wisp: the compositor has no zwlr_layer_shell_v1")),
            SurfaceRole::Lock if self.g.session_lock.is_none() => return Err(io::Error::new(io::ErrorKind::Unsupported, "wisp: the compositor has no ext_session_lock_manager_v1")),
            SurfaceRole::Layer(_) => match &opts.output {
                Some(name) => self.find_output(Some(name))?,
                None => 0,
            },
            SurfaceRole::Lock => self.find_output(opts.output.as_deref())?,
        };
        let h = self.next_handle;
        self.next_handle += 1;
        let (comp, _) = self.compositor();
        let surface = self.new_id(Obj::Surface(h));
        self.conn.send(comp, 0, &[Arg::U(surface)]);
        if opts.click_through {
            // An empty input region: pointer events go to what is below.
            let region = self.new_id(Obj::Quiet);
            self.conn.send(comp, 1, &[Arg::U(region)]);
            self.conn.send(surface, 5, &[Arg::U(region)]);
            self.destroy(region, 0);
        }
        let size = Size::new(opts.size.w.round().max(1.0), opts.size.h.round().max(1.0));
        let (mut xdg_surface, mut toplevel, mut decoration, mut layer, mut lock_surface) = (0, 0, None, None, None);
        match &opts.role {
            SurfaceRole::Toplevel => {
                let wm = self.g.wm_base.unwrap_or(0);
                xdg_surface = self.new_id(Obj::XdgSurface(h));
                self.conn.send(wm, 2, &[Arg::U(xdg_surface), Arg::U(surface)]);
                toplevel = self.new_id(Obj::Toplevel(h));
                self.conn.send(xdg_surface, 1, &[Arg::U(toplevel)]);
                self.conn.send(toplevel, 2, &[Arg::S(&opts.title)]);
                self.conn.send(toplevel, 3, &[Arg::S(&opts.app_id)]);
                if !opts.resizable {
                    for op in [7, 8] {
                        self.conn.send(toplevel, op, &[Arg::I(size.w as i32), Arg::I(size.h as i32)]);
                    }
                } else if let Some(m) = opts.min_size {
                    self.conn.send(toplevel, 8, &[Arg::I(m.w as i32), Arg::I(m.h as i32)]);
                }
                if opts.maximized {
                    self.conn.send(toplevel, 9, &[]);
                }
                // `WISP_CSD=1` draws wisp's own title bar even where the compositor
                // offers server-side decorations (identical look on every desktop).
                let force_csd = std::env::var_os("WISP_CSD").is_some_and(|v| v != "0");
                decoration = self.g.decoration.map(|m| {
                    let d = self.new_id(Obj::Decoration(h));
                    self.conn.send(m, 1, &[Arg::U(d), Arg::U(toplevel)]);
                    let mode = if opts.decorations && !force_csd { 2 } else { 1 };
                    self.conn.send(d, 1, &[Arg::U(mode)]);
                    d
                });
            }
            SurfaceRole::Layer(l) => {
                let (shell, version) = self.g.layer_shell.unwrap_or((0, 0));
                let ls = self.new_id(Obj::LayerSurface(h));
                let tier = match l.layer {
                    Layer::Background => 0,
                    Layer::Bottom => 1,
                    Layer::Top => 2,
                    Layer::Overlay => 3,
                };
                self.conn.send(shell, 0, &[Arg::U(ls), Arg::U(surface), Arg::U(output), Arg::U(tier), Arg::S(&l.namespace)]);
                // A dimension between two opposite anchors is the compositor's to fill.
                let w = if l.anchor.contains(Anchor::LEFT | Anchor::RIGHT) { 0 } else { size.w as u32 };
                let hgt = if l.anchor.contains(Anchor::TOP | Anchor::BOTTOM) { 0 } else { size.h as u32 };
                self.conn.send(ls, 0, &[Arg::U(w), Arg::U(hgt)]);
                self.conn.send(ls, 1, &[Arg::U(l.anchor.0 & 15)]);
                self.conn.send(ls, 2, &[Arg::I(l.exclusive_zone)]);
                let [top, right, bottom, left] = l.margin;
                self.conn.send(ls, 3, &[Arg::I(top), Arg::I(right), Arg::I(bottom), Arg::I(left)]);
                let kb = match l.keyboard {
                    KeyboardMode::None => 0,
                    KeyboardMode::Exclusive => 1,
                    KeyboardMode::OnDemand if version >= 4 => 2,
                    KeyboardMode::OnDemand => 1,
                };
                self.conn.send(ls, 4, &[Arg::U(kb)]);
                layer = Some(ls);
            }
            SurfaceRole::Lock => {
                let lock = match self.lock {
                    Some((lock, _)) => lock,
                    None => {
                        let lock = self.new_id(Obj::SessionLock);
                        self.conn.send(self.g.session_lock.unwrap_or(0), 1, &[Arg::U(lock)]);
                        self.lock = Some((lock, false));
                        lock
                    }
                };
                let ls = self.new_id(Obj::LockSurface(h));
                self.conn.send(lock, 1, &[Arg::U(ls), Arg::U(surface), Arg::U(output)]);
                lock_surface = Some(ls);
            }
        }
        let (frac, viewport) = match (self.g.fractional, self.g.viewporter) {
            // An invisible window needs only the viewport that stretches its pixel.
            (_, Some(vp)) if opts.invisible => {
                let v = self.new_id(Obj::Quiet);
                self.conn.send(vp, 1, &[Arg::U(v), Arg::U(surface)]);
                (None, Some(v))
            }
            (Some(fm), Some(vp)) => {
                let f = self.new_id(Obj::FracScale(h));
                self.conn.send(fm, 1, &[Arg::U(f), Arg::U(surface)]);
                let v = self.new_id(Obj::Quiet);
                self.conn.send(vp, 1, &[Arg::U(v), Arg::U(surface)]);
                (Some(f), Some(v))
            }
            _ => (None, None),
        };
        self.wins.insert(
            h,
            Win {
                surface,
                xdg_surface,
                toplevel,
                layer,
                lock_surface,
                transparent: opts.transparent || opts.invisible,
                invisible: opts.invisible,
                decoration,
                frac,
                viewport,
                size,
                csd: toplevel != 0 && decoration.is_none(),
                configured: false,
                maximized: false,
                min_size: if toplevel == 0 { None } else if opts.resizable { opts.min_size } else { Some(size) },
                pending: None,
                outputs: Vec::new(),
                preferred_scale: None,
                frac_scale: None,
                applied_scale: 1.0,
                buffer_scale_sent: 1,
                dest_sent: (-1, -1),
                opaque_sent: (0, 0),
                frame_pending: false,
                last_present: None,
                shown: None,
                at_rest: false,
                slots: Vec::new(),
                cursor: Cursor::Default,
            },
        );
        // A lock surface is configured without a first commit; committing
        // before that configure is a protocol error.
        if lock_surface.is_none() {
            self.conn.send(surface, 6, &[]);
        }
        // Wait for the first configure, which also settles the decoration
        // mode. Compositors may send it after answering a sync, so wait for
        // the configure itself. A refused lock ends the wait at once.
        let fail = |wl: &mut Self, msg: &str| {
            wl.destroy_window(h);
            Err(err(msg))
        };
        self.roundtrip()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.wins.get(&h).is_some_and(|w| w.configured) {
            if lock_surface.is_some() && self.lock.is_none() {
                return fail(self, "wisp: the compositor refused to lock the session");
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return fail(self, "the Wayland compositor never configured the window");
            }
            let mut p = [PollFd { fd: self.conn.sock.as_raw_fd(), events: POLLIN, revents: 0 }];
            sys::poll_fds(&mut p, sys::timeout_ms(left))?;
            self.conn.read()?;
            self.dispatch()?;
        }
        Ok(h)
    }

    fn destroy_window(&mut self, h: Handle) {
        let Some(w) = self.wins.remove(&h) else { return };
        for s in &w.slots {
            self.destroy(s.buffer, 0);
        }
        for id in [w.viewport, w.frac, w.decoration, w.lock_surface].into_iter().flatten() {
            self.destroy(id, 0);
        }
        if let Some(ls) = w.layer {
            self.destroy(ls, 7);
        }
        if w.toplevel != 0 {
            self.destroy(w.toplevel, 0);
            self.destroy(w.xdg_surface, 0);
        }
        self.destroy(w.surface, 0);
        if self.pointer_focus == Some(h) {
            self.pointer_focus = None;
        }
        if self.touched == Some(h) {
            self.touched = None;
        }
        if self.kb_focus == Some(h) {
            self.kb_focus = None;
            self.repeat = None;
        }
        if self.drag_in.as_ref().is_some_and(|d| d.win == h) {
            self.drag_gone();
        }
        self.ime_want.remove(&h);
        if self.ti_focus == Some(h) {
            self.ti_focus = None;
            self.ti_sent = None;
        }
        let _ = self.conn.flush();
    }

    fn set_title(&mut self, h: Handle, title: &str) {
        if let Some(t) = self.wins.get(&h).map(|w| w.toplevel).filter(|t| *t != 0) {
            self.conn.send(t, 2, &[Arg::S(title)]);
        }
    }

    fn set_cursor(&mut self, h: Handle, cursor: Cursor) {
        if let Some(w) = self.wins.get_mut(&h) {
            w.cursor = cursor;
        }
        if self.pointer_focus == Some(h) {
            self.apply_cursor(h);
        }
    }

    fn window_request(&mut self, h: Handle, r: WindowRequest) {
        let Some(w) = self.wins.get(&h) else { return };
        let (t, maximized) = (w.toplevel, w.maximized);
        if t == 0 {
            // Layer and lock surfaces are placed by the compositor.
            if r == WindowRequest::Close {
                self.events.push(PlatformEvent::CloseRequested(h));
            }
            return;
        }
        let seat = self.g.seat.map(|s| s.0).unwrap_or(0);
        match r {
            WindowRequest::StartMove => {
                self.conn.send(t, 5, &[Arg::U(seat), Arg::U(self.last_serial)]);
                self.release_capture(h);
            }
            WindowRequest::StartResize(e) => {
                self.conn.send(t, 6, &[Arg::U(seat), Arg::U(self.last_serial), Arg::U(resize_edge(e))]);
                self.release_capture(h);
            }
            WindowRequest::Minimize => self.conn.send(t, 13, &[]),
            WindowRequest::ToggleMaximize => self.conn.send(t, if maximized { 10 } else { 9 }, &[]),
            WindowRequest::Close => self.events.push(PlatformEvent::CloseRequested(h)),
        }
    }

    fn needs_client_decorations(&self, h: Handle) -> bool {
        self.wins.get(&h).is_some_and(|w| w.csd)
    }

    fn can_present(&self, h: Handle) -> bool {
        self.wins.get(&h).is_some_and(|w| w.configured && !w.frame_pending && (w.slots.len() < 3 || w.slots.iter().any(|s| !s.busy)))
    }

    fn present(&mut self, h: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        if let Some(vp) = self.wins.get(&h).filter(|w| w.invisible).and_then(|w| w.viewport) {
            self.present_invisible(h, vp);
            return;
        }
        let Some((bw, bh)) = self.wins.get(&h).map(|w| w.buffer_size(&self.output_scale)) else { return };
        let Some(i) = self.pick_slot(h, bw, bh) else { return };
        self.sync_surface_state(h);
        let (_, cver) = self.compositor();
        let Some(w) = self.wins.get_mut(&h) else { return };
        let full = IRect::new(0, 0, bw, bh);
        let shown = w.slots.iter().position(|s| Some(s.buffer) == w.shown && s.w == bw && s.h == bh);
        // What changes on screen: this frame's damage over what is shown.
        let changed = match (damage, shown) {
            (Some(d), Some(_)) => clipped(d.to_vec(), &full),
            _ => vec![full],
        };
        // A new buffer starts as a copy of the one shown, which is cheaper
        // than drawing the whole window again.
        if let (Some(_), Some(j), None) = (damage, shown, &w.slots[i].stale) {
            let (a, b) = w.slots.split_at_mut(i.max(j));
            let (to, from) = if i < j { (&mut a[i], &mut b[0]) } else { (&mut b[0], &mut a[j]) };
            sys::copy_shared((&from.file, &mut from.map), &mut to.map);
            to.stale.clone_from(&from.stale);
        }
        // Every buffer accumulates the damage; the one drawn now repaints
        // everything that changed since it was last shown.
        for s in w.slots.iter_mut() {
            match (&mut s.stale, damage) {
                (Some(v), Some(d)) => {
                    v.extend_from_slice(d);
                    // A spare buffer can wait for hours while two others take
                    // turns; what it missed must not add up without end.
                    if v.len() > 32 {
                        *v = merge_rects(std::mem::take(v), 8);
                    }
                }
                (st @ Some(_), None) => *st = None,
                (None, _) => {}
            }
        }
        let slot = &mut w.slots[i];
        let rects: Vec<IRect> = match slot.stale.take() {
            None => vec![full],
            Some(v) => clipped(v, &full),
        };
        slot.stale = Some(Vec::new());
        if rects.is_empty() {
            return;
        }
        {
            let px = slot.map.pixels_mut();
            let n = (bw as usize) * (bh as usize);
            let mut t = Target::new(&mut px[..n], bw, bh, bw as usize);
            draw(&mut t, &rects);
        }
        slot.busy = true;
        w.shown = Some(slot.buffer);
        let (surface, buffer, scale) = (w.surface, slot.buffer, w.applied_scale);
        // A frame callback paces presents that come in a burst (input, an
        // animation) to the display. A present long after the last one (a
        // timer's: a clock, a sensor) needs no pacing, and its callback's
        // `done` would wake the app once more for nothing. Within a burst,
        // every present from the third on waits for the display as before:
        // at most one present more than with a callback on every present.
        let now = Instant::now();
        let burst = w.last_present.is_some_and(|t| now - t < PACE);
        w.last_present = Some(now);
        w.at_rest = false;
        w.frame_pending = burst;
        self.conn.send(surface, 1, &[Arg::U(buffer), Arg::I(0), Arg::I(0)]);
        for r in &changed {
            if cver >= 4 {
                self.conn.send(surface, 9, &[Arg::I(r.x), Arg::I(r.y), Arg::I(r.w), Arg::I(r.h)]);
            } else {
                let l = r.to_rect().scale(1.0 / scale).round_out();
                self.conn.send(surface, 2, &[Arg::I(l.x), Arg::I(l.y), Arg::I(l.w), Arg::I(l.h)]);
            }
        }
        if burst {
            let cb = self.new_id(Obj::Frame(h));
            self.conn.send(surface, 3, &[Arg::U(cb)]);
        }
        self.conn.send(surface, 6, &[]);
    }

    fn request_frame(&mut self, h: Handle) {
        let Some(w) = self.wins.get(&h) else { return };
        if w.frame_pending || !w.configured {
            return;
        }
        let surface = w.surface;
        let cb = self.new_id(Obj::Frame(h));
        self.conn.send(surface, 3, &[Arg::U(cb)]);
        self.conn.send(surface, 6, &[]);
        if let Some(w) = self.wins.get_mut(&h) {
            w.frame_pending = true;
        }
    }

    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> io::Result<()> {
        self.rest();
        if let Err(e) = self.conn.flush() {
            // A compositor that hangs up over a protocol error said why first.
            let _ = self.conn.read();
            self.dispatch()?;
            return Err(e);
        }
        // Poll even with events waiting, without sleeping, so that add-ons'
        // loop sources (crate::ext) are served on every turn.
        {
            let now = Instant::now();
            let mut deadline = timeout.map(|t| now + t);
            for t in [self.repeat.as_ref().map(|r| r.next), self.touch.deadline()].into_iter().flatten() {
                deadline = Some(deadline.map_or(t, |d| d.min(t)));
            }
            let ms = match deadline {
                None => -1,
                Some(d) => sys::timeout_ms(d.saturating_duration_since(now)),
            };
            let ms = if self.events.is_empty() { ms } else { 0 };
            let mut p = [PollFd { fd: self.conn.sock.as_raw_fd(), events: POLLIN, revents: 0 }, PollFd { fd: self.wake_r.as_raw_fd(), events: POLLIN, revents: 0 }];
            crate::ext::poll(&mut p, ms)?;
            if p[0].revents != 0 {
                self.conn.read()?;
            }
            if p[1].revents != 0 {
                let mut buf = [0u8; 64];
                while matches!(io::Read::read(&mut File::from(self.wake_r.try_clone()?), &mut buf), Ok(n) if n == buf.len()) {}
                self.received();
            }
        }
        self.dispatch()?;
        self.fire_repeat();
        let mut fingers = Vec::new();
        self.touch.tick(Instant::now(), &mut fingers);
        self.fingers(fingers);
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
        let (Some(m), Some(dd)) = (self.g.data_manager, self.data_device) else { return };
        if let Some(old) = self.own_source.take() {
            self.destroy(old, 1);
        }
        let src = self.new_id(Obj::DataSource);
        self.conn.send(m, 0, &[Arg::U(src)]);
        for mime in TEXT_MIMES {
            self.conn.send(src, 0, &[Arg::S(mime)]);
        }
        self.conn.send(dd, 1, &[Arg::U(src), Arg::U(self.last_serial)]);
        self.own_source = Some(src);
        self.own_text = Arc::from(text);
        let _ = self.conn.flush();
    }

    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        match state {
            Some(st) => self.ime_want.insert(w, st),
            None => self.ime_want.remove(&w),
        };
        if self.ti_focus == Some(w) {
            self.ti_sync();
        }
    }

    fn drag_status(&mut self, w: Handle, accept: bool) {
        let Some(d) = self.drag_in.as_mut().filter(|d| d.win == w && d.accepted != accept) else { return };
        let Some((_, mime)) = d.choice else { return };
        d.accepted = accept;
        let (offer, serial) = (d.offer, d.serial);
        // A null type refuses.
        self.conn.send(offer, 0, &[Arg::U(serial), if accept { Arg::S(mime) } else { Arg::U(0) }]);
        let _ = self.conn.flush();
    }

    fn start_drag(&mut self, w: Handle, data: DragData) {
        let (Some(m), Some(dd)) = (self.g.data_manager, self.data_device) else { return };
        let Some(surface) = self.wins.get(&w).map(|x| x.surface) else { return };
        if let Some((old, ..)) = self.drag_out.take() {
            self.destroy(old, 1);
        }
        let src = self.new_id(Obj::DragSource);
        self.conn.send(m, 0, &[Arg::U(src)]);
        for mime in dnd::offered(&data) {
            self.conn.send(src, 0, &[Arg::S(mime)]);
        }
        if self.g.data_manager_v >= 3 {
            self.conn.send(src, 2, &[Arg::U(1)]); // copy
        }
        // No drag icon: the compositor shows the pointer.
        self.conn.send(dd, 0, &[Arg::U(src), Arg::U(surface), Arg::U(0), Arg::U(self.press_serial)]);
        self.drag_out = Some((src, w, Arc::new(data)));
        let _ = self.conn.flush();
    }
    fn unlock_session(&mut self) {
        let Some((lock, locked)) = self.lock.take() else { return };
        self.destroy(lock, if locked { 2 } else { 0 });
        // The unlock must reach the compositor even if the app exits next.
        let _ = self.roundtrip();
    }

    fn clipboard_get(&mut self) -> Option<String> {
        if self.own_source.is_some() {
            return Some(self.own_text.to_string());
        }
        let (offer, mime) = self.text_offer()?;
        let mut data = Vec::new();
        sys::read_all_timeout(&self.ask(offer, mime).ok()?, Duration::from_secs(2), TRANSFER_MAX, &mut data).ok()?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    fn clipboard_paste(&mut self, w: Handle) -> Option<String> {
        if self.own_source.is_some() {
            return Some(self.own_text.to_string());
        }
        let (offer, mime) = self.text_offer()?;
        let data = self.receive(offer, mime, For::Paste(w))??;
        Some(String::from_utf8_lossy(&data).into_owned())
    }
}

#[cfg(test)]
mod tests {
    //! The wire protocol of the shell roles, against a fake compositor on a
    //! socket pair: what wisp asks for, and how the compositor's answers
    //! come back as platform events.
    use super::*;
    use crate::platform::LayerOptions;
    use std::sync::mpsc;

    /// A request the fake compositor received: interface, opcode, payload.
    type Log = Arc<Mutex<Vec<(String, u16, Vec<u8>)>>>;
    /// The file descriptors that came with them.
    type Fds = Arc<Mutex<Vec<OwnedFd>>>;

    fn u(b: &[u8], i: usize) -> u32 {
        u32::from_ne_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
    }

    fn msg(obj: u32, op: u16, args: &[Arg]) -> Vec<u8> {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut c = Conn::new(a);
        c.send(obj, op, args);
        c.flush().unwrap();
        let mut out = vec![0; c.out.len().max(64)];
        let n = std::io::Read::read(&mut b, &mut out).unwrap();
        out.truncate(n);
        out
    }

    /// What the test asks the fake compositor to do next.
    enum Do {
        /// Send this event to the object that has this interface.
        Event(&'static str, u16, Vec<u32>),
        Quit,
    }

    /// Serves the registry, syncs and outputs, configures layer and lock
    /// surfaces, and logs every request. `refuse_lock` answers `lock` with
    /// `finished`.
    fn fake_compositor(sock: UnixStream, log: Log, fds: Fds, todo: mpsc::Receiver<Do>, refuse_lock: bool) {
        let globals = [("wl_compositor", 6), ("wl_shm", 1), ("xdg_wm_base", 6), ("wl_output", 4), ("zwlr_layer_shell_v1", 4), ("ext_session_lock_manager_v1", 1), ("wp_viewporter", 1)];
        let mut ifaces: HashMap<u32, String> = HashMap::from([(1, "wl_display".to_string())]);
        let mut sock = sock;
        sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            match todo.try_recv() {
                Ok(Do::Event(iface, op, args)) => {
                    let obj = *ifaces.iter().find(|(_, i)| i.as_str() == iface).unwrap().0;
                    out.extend(msg(obj, op, &args.iter().map(|a| Arg::U(*a)).collect::<Vec<_>>()));
                }
                Ok(Do::Quit) => return,
                Err(_) => {}
            }
            let mut chunk = [0u8; 4096];
            let mut got = Vec::new();
            match sys::recv_with_fds(sock.as_raw_fd(), &mut chunk, &mut got) {
                Ok(0) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
            fds.lock().unwrap().extend(got);
            while buf.len() >= 8 {
                let size = (u(&buf, 1) >> 16) as usize;
                if buf.len() < size {
                    break;
                }
                let (obj, op) = (u(&buf, 0), (u(&buf, 1) & 0xffff) as u16);
                let p: Vec<u8> = buf[8..size].to_vec();
                buf.drain(..size);
                let iface = ifaces.get(&obj).cloned().unwrap_or_default();
                match (iface.as_str(), op) {
                    ("wl_display", 1) => {
                        ifaces.insert(u(&p, 0), "wl_registry".into());
                        for (name, (g, v)) in globals.iter().enumerate() {
                            out.extend(msg(u(&p, 0), 0, &[Arg::U(name as u32 + 1), Arg::S(g), Arg::U(*v)]));
                        }
                    }
                    ("wl_display", 0) => {
                        out.extend(msg(u(&p, 0), 0, &[Arg::U(0)]));
                        out.extend(msg(1, 1, &[Arg::U(u(&p, 0))]));
                    }
                    ("wl_registry", 0) => {
                        // name, interface (length-prefixed), version, new id
                        let len = u(&p, 1) as usize;
                        let iface = String::from_utf8_lossy(&p[8..8 + len - 1]).into_owned();
                        let id = u(&p, 2 + len.div_ceil(4) + 1);
                        if iface == "wl_output" {
                            out.extend(msg(id, 0, &[Arg::I(0), Arg::I(0), Arg::I(600), Arg::I(340), Arg::I(0), Arg::S("Make"), Arg::S("Model"), Arg::I(0)]));
                            out.extend(msg(id, 1, &[Arg::U(1), Arg::I(1920), Arg::I(1080), Arg::I(239_760)]));
                            out.extend(msg(id, 4, &[Arg::S("DP-3")]));
                            out.extend(msg(id, 3, &[Arg::I(1)]));
                            out.extend(msg(id, 2, &[]));
                        }
                        ifaces.insert(id, iface);
                    }
                    ("wl_compositor", 0) => drop(ifaces.insert(u(&p, 0), "wl_surface".into())),
                    ("wl_compositor", 1) => drop(ifaces.insert(u(&p, 0), "wl_region".into())),
                    ("wl_shm", 0) => drop(ifaces.insert(u(&p, 0), "wl_shm_pool".into())),
                    ("wp_viewporter", 1) => drop(ifaces.insert(u(&p, 0), "wp_viewport".into())),
                    ("zwlr_layer_shell_v1", 0) => drop(ifaces.insert(u(&p, 0), "zwlr_layer_surface_v1".into())),
                    ("ext_session_lock_manager_v1", 1) => {
                        ifaces.insert(u(&p, 0), "ext_session_lock_v1".into());
                        out.extend(msg(u(&p, 0), if refuse_lock { 1 } else { 0 }, &[]));
                    }
                    ("ext_session_lock_v1", 1) => {
                        ifaces.insert(u(&p, 0), "ext_session_lock_surface_v1".into());
                        out.extend(msg(u(&p, 0), 0, &[Arg::U(9), Arg::U(1920), Arg::U(1080)]));
                    }
                    ("wl_surface", 6) => {
                        // The initial commit of a layer surface asks for its configure.
                        let configured = log.lock().unwrap().iter().any(|(i, o, _)| i == "zwlr_layer_surface_v1" && *o == 6);
                        let layer = ifaces.iter().find(|(_, i)| i.as_str() == "zwlr_layer_surface_v1").map(|(id, _)| *id);
                        if let (Some(ls), false) = (layer, configured) {
                            out.extend(msg(ls, 0, &[Arg::U(7), Arg::U(1920), Arg::U(46)]));
                        }
                    }
                    _ => {}
                }
                log.lock().unwrap().push((iface, op, p));
            }
            if !out.is_empty() {
                sock.write_all(&out).unwrap();
                out.clear();
            }
        }
    }

    struct Fake {
        wl: Wayland,
        log: Log,
        fds: Fds,
        todo: mpsc::Sender<Do>,
        server: Option<std::thread::JoinHandle<()>>,
    }

    impl Fake {
        fn start(refuse_lock: bool) -> Fake {
            let (a, b) = UnixStream::pair().unwrap();
            let log: Log = Arc::default();
            let (todo, rx) = mpsc::channel();
            let fds = Fds::default();
            let (l, d) = (log.clone(), fds.clone());
            let server = Some(std::thread::spawn(move || fake_compositor(b, l, d, rx, refuse_lock)));
            let wl = Wayland::start(Conn::new(a)).unwrap();
            Fake { wl, log, fds, todo, server }
        }

        fn requests(&self, iface: &str) -> Vec<(u16, Vec<u8>)> {
            self.log.lock().unwrap().iter().filter(|(i, ..)| i == iface).map(|(_, op, p)| (*op, p.clone())).collect()
        }

        fn events(&mut self) -> Vec<PlatformEvent> {
            let mut out = Vec::new();
            for _ in 0..20 {
                self.wl.wait(Some(Duration::from_millis(5)), &mut out).unwrap();
            }
            out
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.todo.send(Do::Quit);
            if let Some(s) = self.server.take() {
                let _ = s.join();
            }
        }
    }

    #[test]
    fn a_protocol_error_is_told_even_when_the_next_request_finds_the_line_cut() {
        let mut f = Fake::start(false);
        let text = b"bad move\0\0\0\0";
        let words = text.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap()));
        f.todo.send(Do::Event("wl_display", 0, [1, 2, 9].into_iter().chain(words).collect())).unwrap();
        f.todo.send(Do::Quit).unwrap();
        f.server.take().unwrap().join().unwrap();
        f.wl.conn.send(1, 0, &[Arg::U(4000)]);
        let e = f.wl.wait(Some(Duration::ZERO), &mut Vec::new()).unwrap_err();
        assert!(e.to_string().contains("bad move"), "{e}");
    }

    #[test]
    fn outputs_are_named_and_described() {
        let mut f = Fake::start(false);
        let outs = f.wl.outputs.iter().filter_map(|o| o.current.clone()).collect::<Vec<_>>();
        assert_eq!(outs.len(), 1);
        let o = &outs[0];
        assert_eq!((o.name.as_str(), o.make.as_str(), o.width, o.height, o.refresh_mhz, o.scale), ("DP-3", "Make", 1920, 1080, 239_760, 1));
        assert!(f.events().iter().any(|e| matches!(e, PlatformEvent::Outputs(l) if l.len() == 1)));
    }

    #[test]
    fn a_panel_is_asked_for_and_configured_as_a_layer_surface() {
        let mut f = Fake::start(false);
        let layer = LayerOptions::new(Layer::Top, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT).exclusive_zone(46).namespace("panel");
        let opts = WindowOptions::new("panel").size(0.0, 46.0).layer(layer).output("DP-3");
        let h = f.wl.create_window(&opts).unwrap();
        f.events();
        let output = f.wl.outputs[0].id;
        let get = f.requests("zwlr_layer_shell_v1");
        assert_eq!(get[0].0, 0, "get_layer_surface");
        let p = &get[0].1;
        assert_eq!((u(p, 2), u(p, 3)), (output, 2), "on DP-3, in the top layer");
        assert_eq!(&p[20..25], b"panel");
        let reqs = f.requests("zwlr_layer_surface_v1");
        let find = |op: u16| reqs.iter().find(|r| r.0 == op).map(|r| r.1.clone()).unwrap_or_else(|| panic!("no request {op}"));
        assert_eq!((u(&find(0), 0), u(&find(0), 1)), (0, 46), "set_size leaves the width to the compositor");
        assert_eq!(u(&find(1), 0), 2 | 4 | 8, "set_anchor");
        assert_eq!(u(&find(2), 0), 46, "set_exclusive_zone");
        assert_eq!((0..4).map(|i| u(&find(3), i)).collect::<Vec<_>>(), [0, 0, 0, 0], "set_margin");
        assert_eq!(u(&find(4), 0), 0, "set_keyboard_interactivity: none");
        assert_eq!(u(&find(6), 0), 7, "ack_configure with the configure's serial");
        let w = &f.wl.wins[&h];
        assert!(w.toplevel == 0 && w.configured);
        assert_eq!(w.size, Size::new(1920.0, 46.0));
        assert!(f.requests("xdg_wm_base").is_empty(), "no xdg surface");

        f.todo.send(Do::Event("zwlr_layer_surface_v1", 1, vec![])).unwrap();
        let ev = f.events();
        assert!(ev.iter().any(|e| matches!(e, PlatformEvent::SurfaceClosed(x) if *x == h)), "closed: {ev:?}");
        f.wl.destroy_window(h);
        f.events();
        assert!(f.requests("zwlr_layer_surface_v1").iter().any(|r| r.0 == 7), "destroyed");
    }

    #[test]
    fn spare_buffers_start_as_copies_and_go_when_the_window_rests() {
        let mut f = Fake::start(false);
        let layer = LayerOptions::new(Layer::Top, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        let h = f.wl.create_window(&WindowOptions::new("panel").size(0.0, 46.0).layer(layer).output("DP-3")).unwrap();
        f.events();
        let fill = |f: &mut Fake, damage: Option<&[IRect]>, color: u32| {
            let mut drawn = Vec::new();
            f.wl.present(h, damage, &mut |t, rects| {
                drawn = rects.to_vec();
                for r in rects {
                    for y in r.y..r.y + r.h {
                        for x in r.x..r.x + r.w {
                            t.data[y as usize * t.stride + x as usize] = color;
                        }
                    }
                }
            });
            drawn
        };
        assert_eq!(fill(&mut f, None, 1), [IRect::new(0, 0, 1920, 46)], "the first frame is whole");
        // The first buffer is still with the compositor: a second one.
        let changed = IRect::new(10, 5, 20, 8);
        assert_eq!(fill(&mut f, Some(&[changed]), 2), [changed], "only the change is drawn");
        let w = f.wl.wins.get_mut(&h).unwrap();
        assert_eq!(w.slots.len(), 2);
        let px = w.slots[1].map.pixels_mut();
        assert_eq!((px[0], px[5 * 1920 + 10], px[12 * 1920 + 29], px[13 * 1920 + 29]), (1, 2, 2, 1), "the rest is copied");
        // A buffer drawn again catches up, and tells the compositor only what changes on screen.
        w.slots[0].busy = false;
        let next = IRect::new(100, 0, 4, 4);
        let mut drawn = fill(&mut f, Some(&[next]), 3);
        drawn.sort_by_key(|r| r.x);
        assert_eq!(drawn, [changed, next]);
        f.wl.conn.flush().unwrap();
        f.events();
        let damage: Vec<Vec<u32>> = f.requests("wl_surface").iter().filter(|r| r.0 == 9).map(|r| (0..4).map(|i| u(&r.1, i)).collect()).collect();
        assert_eq!(damage, [vec![0, 0, 1920, 46], vec![10, 5, 20, 8], vec![100, 0, 4, 4]]);
        // At rest, the free buffer goes; one the compositor holds stays.
        let w = f.wl.wins.get_mut(&h).unwrap();
        (w.slots[1].busy, w.last_present) = (true, Instant::now().checked_sub(SPARE_KEPT * 2));
        f.events();
        assert_eq!(f.wl.wins[&h].slots.len(), 2);
        f.wl.wins.get_mut(&h).unwrap().slots[1].busy = false;
        f.events();
        let w = &f.wl.wins[&h];
        assert_eq!((w.slots.len(), Some(w.slots[0].buffer)), (1, w.shown));
    }

    #[test]
    fn a_spare_buffer_that_waited_for_hours_catches_up_at_once() {
        let mut f = Fake::start(false);
        let layer = LayerOptions::new(Layer::Top, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        let h = f.wl.create_window(&WindowOptions::new("panel").size(0.0, 46.0).layer(layer).output("DP-3")).unwrap();
        f.events();
        let fill = |f: &mut Fake, damage: Option<&[IRect]>, color: u32| {
            f.wl.wins.get_mut(&h).unwrap().frame_pending = false;
            f.wl.present(h, damage, &mut |t, rects| {
                for r in rects {
                    for y in r.y..r.y + r.h {
                        for x in r.x..r.x + r.w {
                            t.data[y as usize * t.stride + x as usize] = color;
                        }
                    }
                }
            });
        };
        // A burst makes three buffers; then a clock, a graph and a cat, each
        // in its own place, keep the first two busy by turns.
        for (i, d) in [None, Some([IRect::new(0, 0, 9, 9)]), Some([IRect::new(9, 0, 9, 9)])].iter().enumerate() {
            fill(&mut f, d.as_ref().map(|d| &d[..]), i as u32);
        }
        let place = |i: usize| IRect::new([1700, 1200, 300][i % 3] + (i / 3 % 40) as i32 * 2, 10 + (i % 7) as i32, 1, 20);
        let mut most = 0;
        for i in 0..40_000 {
            let w = f.wl.wins.get_mut(&h).unwrap();
            assert_eq!(w.slots.len(), 3);
            (w.slots[0].busy, w.slots[1].busy) = (i % 2 == 1, i % 2 == 0);
            fill(&mut f, Some(&[place(i)]), 7);
            most = most.max(f.wl.wins[&h].slots[2].stale.as_ref().unwrap().len());
            if i % 500 == 0 {
                f.wl.conn.flush().unwrap();
                f.events();
            }
        }
        assert!(most <= 40, "the third buffer's list grew to {most} pieces");
        let w = f.wl.wins.get_mut(&h).unwrap();
        (w.slots[0].busy, w.slots[1].busy, w.slots[2].busy) = (true, true, false);
        let t = Instant::now();
        fill(&mut f, Some(&[IRect::new(20, 0, 4, 4)]), 7);
        assert!(t.elapsed() < Duration::from_millis(250), "{:?}", t.elapsed());
        let px = f.wl.wins.get_mut(&h).unwrap().slots[2].map.pixels_mut();
        assert!((0..120).all(|i| { let r = place(i); px[(r.y * 1920 + r.x) as usize] == 7 }), "it shows what it missed");
    }

    #[test]
    fn a_missing_output_is_an_error_before_anything_is_created() {
        let mut f = Fake::start(false);
        let opts = WindowOptions::new("panel").layer(LayerOptions::new(Layer::Top, Anchor::BOTTOM)).output("HDMI-9");
        assert_eq!(f.wl.create_window(&opts).unwrap_err().kind(), io::ErrorKind::NotFound);
        f.events();
        assert!(f.requests("wl_compositor").is_empty());
    }

    #[test]
    fn the_session_locks_and_unlocks() {
        let mut f = Fake::start(false);
        let h = f.wl.create_window(&WindowOptions::new("lock").lock()).unwrap();
        let ev = f.events();
        let get = f.requests("ext_session_lock_v1");
        assert_eq!(get[0].0, 1, "get_lock_surface");
        assert_eq!(u(&get[0].1, 2), f.wl.outputs[0].id, "on the first output");
        assert_eq!(f.requests("ext_session_lock_surface_v1")[0], (1, 9u32.to_ne_bytes().to_vec()), "ack_configure");
        assert_eq!(f.wl.wins[&h].size, Size::new(1920.0, 1080.0));
        assert!(ev.iter().any(|e| matches!(e, PlatformEvent::Locked)));
        f.wl.unlock_session();
        f.wl.destroy_window(h);
        f.events();
        assert!(f.requests("ext_session_lock_v1").iter().any(|r| r.0 == 2), "unlock_and_destroy after locked");
        assert!(f.requests("ext_session_lock_surface_v1").iter().any(|r| r.0 == 0), "lock surface destroyed");
    }

    #[test]
    fn a_refused_lock_fails_at_once_and_is_destroyed_not_unlocked() {
        let mut f = Fake::start(true);
        let t = Instant::now();
        // The fake configures lock surfaces even for a refused lock, as a
        // compositor may; what matters is that the lock object is ended.
        let _ = f.wl.create_window(&WindowOptions::new("lock").lock());
        assert!(t.elapsed() < Duration::from_secs(2));
        let ev = f.events();
        assert!(ev.iter().any(|e| matches!(e, PlatformEvent::LockFinished)), "{ev:?}");
        let ends: Vec<u16> = f.requests("ext_session_lock_v1").iter().map(|r| r.0).filter(|op| *op != 1).collect();
        assert_eq!(ends, [0], "destroy, since locked never came");
    }

    /// Another application's offer of text.
    fn offer(f: &mut Fake) -> u32 {
        let id = f.wl.new_id(Obj::DataOffer);
        f.wl.offer_mimes.insert(id, vec!["text/plain;charset=utf-8".into(), "text/uri-list".into()]);
        id
    }

    /// Answers the next request for data with `text` after `after`.
    fn answer(f: &Fake, after: Duration, text: &'static str) -> std::thread::JoinHandle<()> {
        let fds = f.fds.clone();
        std::thread::spawn(move || {
            let mut to = loop {
                if let Some(fd) = fds.lock().unwrap().pop() {
                    break File::from(fd);
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            to.write_all(&text.as_bytes()[..1]).unwrap();
            std::thread::sleep(after);
            to.write_all(&text.as_bytes()[1..]).unwrap();
        })
    }

    #[test]
    fn a_paste_from_a_slow_application_does_not_hold_the_interface() {
        let mut f = Fake::start(false);
        f.wl.selection_offer = Some(offer(&mut f));
        let quick = answer(&f, Duration::ZERO, "at once");
        assert_eq!(f.wl.clipboard_paste(3).as_deref(), Some("at once"));
        quick.join().unwrap();

        let slow = answer(&f, Duration::from_millis(400), "at last");
        let t = Instant::now();
        assert_eq!(f.wl.clipboard_paste(3), None);
        assert!(t.elapsed() < Duration::from_millis(200), "held for {:?}", t.elapsed());
        slow.join().unwrap();
        let ev = f.events();
        assert!(matches!(&ev[..], [.., PlatformEvent::Ime(3, ImeEvent::Commit(s))] if s == "at last"), "{ev:?}");
    }

    #[test]
    fn a_drop_from_a_slow_application_does_not_hold_the_interface() {
        let mut f = Fake::start(false);
        f.wl.g.data_manager_v = 3;
        let id = offer(&mut f);
        f.wl.drag_in = Some(DragIn { offer: id, serial: 1, win: 3, pos: Point::new(4.0, 5.0), choice: Some((DragKind::Files, "text/uri-list")), accepted: true });
        let slow = answer(&f, Duration::from_millis(400), "file:///tmp/a\r\n");
        let t = Instant::now();
        f.wl.drop_in();
        assert!(t.elapsed() < Duration::from_millis(200), "held for {:?}", t.elapsed());
        f.wl.wait(Some(Duration::from_millis(5)), &mut Vec::new()).unwrap();
        assert!(!f.requests("").iter().any(|r| r.0 == 3), "the source must keep the data until it is read");
        slow.join().unwrap();
        let ev = f.events();
        assert!(matches!(&ev[..], [.., PlatformEvent::Drop(3, _, DragData::Files(l))] if l.len() == 1), "{ev:?}");
        assert!(f.wl.offer_mimes.is_empty(), "the offer is done with");
    }

    #[test]
    fn an_invisible_window_shows_one_stretched_pixel() {
        let mut f = Fake::start(false);
        let opts = WindowOptions::new("catcher").layer(LayerOptions::new(Layer::Overlay, Anchor::ALL)).invisible(true);
        let h = f.wl.create_window(&opts).unwrap();
        assert!(f.wl.wins[&h].transparent);
        f.wl.present(h, None, &mut |_, _| panic!("an invisible window is never drawn"));
        f.wl.present(h, None, &mut |_, _| panic!("an invisible window is never drawn"));
        f.events();
        let pools = f.requests("wl_shm_pool");
        let buffers: Vec<(u32, u32)> = pools.iter().filter(|r| r.0 == 0).map(|r| (u(&r.1, 2), u(&r.1, 3))).collect();
        assert_eq!(buffers, [(1, 1)], "one 1x1 buffer, no full-size one");
        let dest: Vec<(u32, u32)> = f.requests("wp_viewport").iter().filter(|r| r.0 == 2).map(|r| (u(&r.1, 0), u(&r.1, 1))).collect();
        assert_eq!(dest, [(1920, 46)], "stretched to the configured size, once");
        assert_eq!(f.requests("wl_surface").iter().filter(|r| r.0 == 1).count(), 1, "attached once");
    }

    #[test]
    fn a_click_through_window_has_an_empty_input_region_from_the_start() {
        let mut f = Fake::start(false);
        let opts = WindowOptions::new("osd").layer(LayerOptions::new(Layer::Overlay, Anchor::BOTTOM)).size(300.0, 56.0).click_through(true);
        f.wl.create_window(&opts).unwrap();
        f.events();
        let surface: Vec<u16> = f.requests("wl_surface").iter().map(|r| r.0).collect();
        let input = surface.iter().position(|&op| op == 5).expect("set_input_region sent");
        let commit = surface.iter().position(|&op| op == 6).expect("committed");
        assert!(input < commit, "the region applies from the first commit: {surface:?}");
        assert!(f.requests("wl_compositor").iter().any(|r| r.0 == 1), "an (empty) region was made");
        let region: Vec<u16> = f.requests("wl_region").iter().map(|r| r.0).collect();
        assert_eq!(region, [0], "destroyed with nothing added to it");
    }
}
