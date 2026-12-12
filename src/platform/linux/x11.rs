//! X11 backend. Speaks the core X protocol over the display socket
//! directly: no Xlib or XCB. Frames are sent with `PutImage` for the
//! damaged rectangles only; the window keeps a client-side back buffer so
//! `Expose` is answered without re-rendering.

use super::dnd;
use super::ibus::{self, Ibus, IbusEvent};
use super::keys;
use super::sys::{self, POLLIN, POLLOUT, PollFd};
use crate::event::{Cursor, DragData, DragKind, ImeEvent, ImeState, Key, KeyEvent, Modifiers, MouseButton, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::platform::{Backend, Handle, PlatformEvent, Waker, WindowOptions, clip_surrounding};
use crate::render::raster::Target;
use crate::ui::{ResizeEdge, WindowRequest};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    fn fd(&self) -> RawFd {
        match self {
            Stream::Unix(s) => s.as_raw_fd(),
            Stream::Tcp(s) => s.as_raw_fd(),
        }
    }
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.read(b),
            Stream::Tcp(s) => s.read(b),
        }
    }
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.write(b),
            Stream::Tcp(s) => s.write(b),
        }
    }
    fn set_nonblocking(&self) -> io::Result<()> {
        match self {
            Stream::Unix(s) => s.set_nonblocking(true),
            Stream::Tcp(s) => s.set_nonblocking(true),
        }
    }
}

/// Parsed `DISPLAY`: host (empty for local), display number.
fn parse_display(d: &str) -> Option<(String, u32)> {
    let (host, rest) = d.rsplit_once(':')?;
    let num = rest.split('.').next()?.parse().ok()?;
    let host = host.strip_prefix("unix").unwrap_or(host);
    Some((host.to_string(), num))
}

fn read_be16(b: &[u8], p: &mut usize) -> Option<u16> {
    let v = u16::from_be_bytes([*b.get(*p)?, *b.get(*p + 1)?]);
    *p += 2;
    Some(v)
}

fn read_counted<'a>(b: &'a [u8], p: &mut usize) -> Option<&'a [u8]> {
    let n = read_be16(b, p)? as usize;
    let s = b.get(*p..*p + n)?;
    *p += n;
    Some(s)
}

/// MIT-MAGIC-COOKIE-1 for this display from the Xauthority file.
fn xauth_cookie(display: u32) -> Option<Vec<u8>> {
    let path = std::env::var_os("XAUTHORITY").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".Xauthority")))?;
    let data = std::fs::read(path).ok()?;
    let host = sys::hostname();
    let num = display.to_string();
    let mut p = 0;
    let mut fallback = None;
    while p < data.len() {
        let family = read_be16(&data, &mut p)?;
        let addr = read_counted(&data, &mut p)?;
        let number = read_counted(&data, &mut p)?;
        let name = read_counted(&data, &mut p)?;
        let cookie = read_counted(&data, &mut p)?;
        if name != b"MIT-MAGIC-COOKIE-1" || !(number.is_empty() || number == num.as_bytes()) {
            continue;
        }
        let local = family == 256 && addr == host.as_bytes();
        if local || family == 65535 {
            return Some(cookie.to_vec());
        }
        fallback.get_or_insert_with(|| cookie.to_vec());
    }
    fallback
}

fn p8(b: &mut Vec<u8>, v: u8) {
    b.push(v);
}
fn p16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn p32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn pad4(b: &mut Vec<u8>) {
    while b.len() % 4 != 0 {
        b.push(0);
    }
}
fn g16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).unwrap_or(0)
}
fn g32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).unwrap_or(0)
}

macro_rules! atoms {
    ($($field:ident = $name:expr),* $(,)?) => {
        #[derive(Default)]
        #[allow(non_snake_case)]
        struct Atoms { $($field: u32),* }
        const ATOM_NAMES: &[&str] = &[$($name),*];
        impl Atoms {
            fn from(v: &[u32]) -> Atoms {
                let mut it = v.iter().copied();
                Atoms { $($field: it.next().unwrap_or(0)),* }
            }
        }
    };
}

atoms! {
    wm_protocols = "WM_PROTOCOLS",
    wm_delete = "WM_DELETE_WINDOW",
    net_wm_ping = "_NET_WM_PING",
    net_wm_name = "_NET_WM_NAME",
    utf8 = "UTF8_STRING",
    net_wm_pid = "_NET_WM_PID",
    net_wm_state = "_NET_WM_STATE",
    max_vert = "_NET_WM_STATE_MAXIMIZED_VERT",
    max_horz = "_NET_WM_STATE_MAXIMIZED_HORZ",
    net_wm_moveresize = "_NET_WM_MOVERESIZE",
    motif_hints = "_MOTIF_WM_HINTS",
    clipboard = "CLIPBOARD",
    targets = "TARGETS",
    text = "TEXT",
    text_plain = "text/plain;charset=utf-8",
    wisp_sel = "WISP_SELECTION",
    wm_change_state = "WM_CHANGE_STATE",
    window_type = "_NET_WM_WINDOW_TYPE",
    window_type_normal = "_NET_WM_WINDOW_TYPE_NORMAL",
    incr = "INCR",
    xdnd_aware = "XdndAware",
    xdnd_enter = "XdndEnter",
    xdnd_position = "XdndPosition",
    xdnd_status = "XdndStatus",
    xdnd_leave = "XdndLeave",
    xdnd_drop = "XdndDrop",
    xdnd_finished = "XdndFinished",
    xdnd_selection = "XdndSelection",
    xdnd_type_list = "XdndTypeList",
    xdnd_copy = "XdndActionCopy",
    uri_list = "text/uri-list",
    text_plain_any = "text/plain",
}

const ATOM: u32 = 4;
const CARDINAL: u32 = 6;
const STRING: u32 = 31;
const WM_NAME: u32 = 39;
const WM_NORMAL_HINTS: u32 = 40;
const WM_SIZE_HINTS: u32 = 41;
const WM_CLASS: u32 = 67;
const WM_CLIENT_MACHINE: u32 = 36;
const RESOURCE_MANAGER: u32 = 23;

const EVENT_MASK: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x8000 | 0x20000 | 0x200000 | 0x400000;

struct XWin {
    size: (i32, i32),
    buf: Vec<u32>,
    mapped: bool,
    maximized: bool,
    frame_due: Option<Instant>,
}

/// The XDND version spoken (5, the latest).
const XDND_VERSION: u32 = 5;
/// How long a drop waits for the target's `XdndFinished`.
const XDND_FINISH_WAIT: Duration = Duration::from_secs(5);

/// A drag over one of the app's windows (XDND target side).
struct XdndIn {
    source: u32,
    win: Handle,
    version: u32,
    /// What it will deliver and the type to ask for (none usable: refused).
    choice: Option<(DragKind, &'static str)>,
    /// The window's top-left corner on the screen.
    origin: (i32, i32),
    pos: Point,
    accepted: bool,
}

/// The app's own drag (XDND source side).
struct XdndOut {
    win: Handle,
    data: DragData,
    /// The XDND-aware window under the pointer and its version.
    target: Option<(u32, u32)>,
    accepted: bool,
    /// A position was sent and its status has not come back.
    waiting: bool,
    /// The newest position, to send when the status comes.
    pending: Option<(i16, i16, u32)>,
    /// When the drop was sent; the drag ends at `XdndFinished` or soon after.
    dropped: Option<Instant>,
}

pub struct X11 {
    s: Stream,
    inbuf: Vec<u8>,
    out: Vec<u8>,
    seq: u64,
    max_req: usize,
    id_base: u32,
    id_inc: u32,
    id_next: u32,
    root: u32,
    visual: u32,
    depth: u8,
    lsb_images: bool,
    a: Atoms,
    min_keycode: u8,
    syms_per_code: usize,
    keysyms: Vec<u32>,
    gc: u32,
    wins: HashMap<Handle, XWin>,
    events: Vec<PlatformEvent>,
    raw: VecDeque<Vec<u8>>,
    scale: f32,
    cursor_font: u32,
    cursors: HashMap<Cursor, u32>,
    own_clip: Option<String>,
    clip_window: u32,
    last_time: u32,
    root_pos: (i16, i16),
    pointer_pos: Point,
    last_release: Option<(u8, u32)>,
    wake_r: OwnedFd,
    wake_w: Arc<File>,
    // Input methods (IBus), connected when a text field first takes focus.
    ibus: Option<Ibus>,
    ibus_failed: bool,
    /// Each window's focused text field.
    ime_want: HashMap<Handle, ImeState>,
    /// The window with keyboard focus.
    ime_focus: Option<Handle>,
    /// What IBus was last told (`None`: no field has focus).
    ime_sent: Option<ImeState>,
    xdnd_in: Option<XdndIn>,
    xdnd_out: Option<XdndOut>,
}

impl X11 {
    pub fn connect() -> io::Result<X11> {
        let display = std::env::var("DISPLAY").map_err(|_| err("DISPLAY not set"))?;
        let (host, num) = parse_display(&display).ok_or_else(|| err(format!("cannot parse DISPLAY={display}")))?;
        let s = if host.is_empty() {
            let path = format!("/tmp/.X11-unix/X{num}");
            match UnixStream::connect(&path) {
                Ok(s) => Stream::Unix(s),
                Err(e) => {
                    use std::os::linux::net::SocketAddrExt;
                    let addr = std::os::unix::net::SocketAddr::from_abstract_name(path.as_bytes())?;
                    Stream::Unix(UnixStream::connect_addr(&addr).map_err(|_| e)?)
                }
            }
        } else {
            Stream::Tcp(TcpStream::connect((host.as_str(), 6000 + num as u16))?)
        };
        let cookie = xauth_cookie(num);
        let mut setup = Vec::new();
        p8(&mut setup, b'l');
        p8(&mut setup, 0);
        p16(&mut setup, 11);
        p16(&mut setup, 0);
        let (name, data): (&[u8], &[u8]) = match &cookie {
            Some(c) => (b"MIT-MAGIC-COOKIE-1", c),
            None => (b"", b""),
        };
        p16(&mut setup, name.len() as u16);
        p16(&mut setup, data.len() as u16);
        p16(&mut setup, 0);
        setup.extend_from_slice(name);
        pad4(&mut setup);
        setup.extend_from_slice(data);
        pad4(&mut setup);
        let (wake_r, wake_w) = sys::pipe()?;
        sys::set_nonblocking(&wake_r, true)?;
        sys::set_nonblocking(&wake_w, true)?;
        let mut x = X11 {
            s,
            inbuf: Vec::new(),
            out: setup,
            seq: 0,
            max_req: 0,
            id_base: 0,
            id_inc: 1,
            id_next: 1,
            root: 0,
            visual: 0,
            depth: 24,
            lsb_images: true,
            a: Atoms::default(),
            min_keycode: 8,
            syms_per_code: 0,
            keysyms: Vec::new(),
            gc: 0,
            wins: HashMap::new(),
            events: Vec::new(),
            raw: VecDeque::new(),
            scale: 1.0,
            cursor_font: 0,
            cursors: HashMap::new(),
            own_clip: None,
            clip_window: 0,
            last_time: 0,
            root_pos: (0, 0),
            pointer_pos: Point::default(),
            last_release: None,
            wake_r,
            wake_w: Arc::new(File::from(wake_w)),
            ibus: None,
            ibus_failed: false,
            ime_want: HashMap::new(),
            ime_focus: None,
            ime_sent: None,
            xdnd_in: None,
            xdnd_out: None,
        };
        x.s.set_nonblocking()?;
        x.flush()?;
        x.fill(8)?;
        let len = 8 + g16(&x.inbuf, 6) as usize * 4;
        x.fill(len)?;
        let reply: Vec<u8> = x.inbuf.drain(..len).collect();
        if reply[0] != 1 {
            let n = reply[1] as usize;
            let why = String::from_utf8_lossy(reply.get(8..8 + n).unwrap_or(b"")).into_owned();
            return Err(err(format!("X server refused the connection: {why}")));
        }
        x.parse_setup(&reply)?;
        x.init()?;
        Ok(x)
    }

    fn parse_setup(&mut self, r: &[u8]) -> io::Result<()> {
        self.id_base = g32(r, 12);
        let mask = g32(r, 16);
        self.id_inc = mask & mask.wrapping_neg();
        let vendor_len = g16(r, 24) as usize;
        self.max_req = g16(r, 26) as usize * 4;
        let formats = r[29] as usize;
        self.lsb_images = r[30] == 0;
        self.min_keycode = r[34];
        let mut p = 40 + vendor_len.div_ceil(4) * 4 + formats * 8;
        // First screen.
        self.root = g32(r, p);
        self.visual = g32(r, p + 32);
        self.depth = r.get(p + 38).copied().unwrap_or(24);
        let ndepths = r.get(p + 39).copied().unwrap_or(0) as usize;
        p += 40;
        // Confirm the root visual is TrueColor with the usual masks.
        let mut ok = false;
        for _ in 0..ndepths {
            let nvis = g16(r, p + 2) as usize;
            p += 8;
            for _ in 0..nvis {
                if g32(r, p) == self.visual {
                    ok = r[p + 4] == 4 && g32(r, p + 8) == 0xff0000 && g32(r, p + 12) == 0xff00 && g32(r, p + 16) == 0xff;
                }
                p += 24;
            }
        }
        if !ok || self.depth < 24 {
            return Err(err("X server's default visual is not 24-bit TrueColor"));
        }
        Ok(())
    }

    fn init(&mut self) -> io::Result<()> {
        // Intern all atoms in one round trip.
        let seqs: Vec<u64> = ATOM_NAMES.iter().map(|n| self.intern(n)).collect();
        let mut vals = Vec::new();
        for s in seqs {
            vals.push(g32(&self.reply(s)?, 8));
        }
        self.a = Atoms::from(&vals);
        self.load_keymap()?;
        self.scale = self.detect_scale();
        self.gc = self.new_id();
        let mut b = Vec::new();
        p32(&mut b, self.gc);
        p32(&mut b, self.root);
        p32(&mut b, 0x10000); // graphics-exposures
        p32(&mut b, 0);
        self.req(55, 0, &b);
        self.cursor_font = self.new_id();
        let name = b"cursor";
        let mut b = Vec::new();
        p32(&mut b, self.cursor_font);
        p16(&mut b, name.len() as u16);
        p16(&mut b, 0);
        b.extend_from_slice(name);
        self.req(45, 0, &b);
        // A hidden window owns the clipboard so it outlives app windows.
        self.clip_window = self.new_id();
        let mut b = Vec::new();
        p32(&mut b, self.clip_window);
        p32(&mut b, self.root);
        b.extend_from_slice(&[0; 4]); // x, y
        p16(&mut b, 1);
        p16(&mut b, 1);
        p16(&mut b, 0);
        p16(&mut b, 2); // InputOnly
        p32(&mut b, 0); // CopyFromParent visual
        p32(&mut b, 0x800);
        p32(&mut b, 0x400000); // PropertyChange
        self.req(1, 0, &b);
        self.flush()
    }

    fn detect_scale(&mut self) -> f32 {
        if let Some(s) = std::env::var("WISP_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
            return s.clamp(0.5, 8.0);
        }
        let Ok(r) = self.get_property(self.root, RESOURCE_MANAGER, STRING, false) else { return 1.0 };
        let text = String::from_utf8_lossy(&r.1);
        for l in text.lines() {
            if let Some(v) = l.strip_prefix("Xft.dpi:") {
                if let Ok(dpi) = v.trim().parse::<f32>() {
                    return (dpi / 96.0).clamp(0.5, 8.0);
                }
            }
        }
        1.0
    }

    fn load_keymap(&mut self) -> io::Result<()> {
        let count = 255 - self.min_keycode as u32 + 1;
        let mut b = Vec::new();
        p8(&mut b, self.min_keycode);
        p8(&mut b, count as u8);
        p16(&mut b, 0);
        let s = self.req(101, 0, &b);
        let r = self.reply(s)?;
        self.syms_per_code = r[1] as usize;
        self.keysyms = r[32..].chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Ok(())
    }

    fn new_id(&mut self) -> u32 {
        let id = self.id_base | (self.id_next * self.id_inc);
        self.id_next += 1;
        id
    }

    /// Queue a request; returns its sequence number.
    fn req(&mut self, op: u8, data: u8, body: &[u8]) -> u64 {
        let len = (4 + body.len()).div_ceil(4);
        self.out.push(op);
        self.out.push(data);
        self.out.extend_from_slice(&(len as u16).to_le_bytes());
        self.out.extend_from_slice(body);
        pad4(&mut self.out);
        self.seq += 1;
        if self.out.len() > 1 << 20 {
            let _ = self.flush();
        }
        self.seq
    }

    fn intern(&mut self, name: &str) -> u64 {
        let mut b = Vec::new();
        p16(&mut b, name.len() as u16);
        p16(&mut b, 0);
        b.extend_from_slice(name.as_bytes());
        self.req(16, 0, &b)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut sent = 0;
        while sent < self.out.len() {
            match self.s.write(&self.out[sent..]) {
                Ok(0) => return Err(err("X server closed the connection")),
                Ok(n) => sent += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Keep reading while the server is busy so neither side stalls.
                    let mut p = [PollFd { fd: self.s.fd(), events: POLLOUT | POLLIN, revents: 0 }];
                    sys::poll_fds(&mut p, 1000)?;
                    if p[0].revents & POLLIN != 0 {
                        self.read_some()?;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.out.clear();
        Ok(())
    }

    fn read_some(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 32768];
        loop {
            match self.s.read(&mut buf) {
                Ok(0) => return Err(err("X server closed the connection")),
                Ok(n) => {
                    self.inbuf.extend_from_slice(&buf[..n]);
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

    /// Block until `n` bytes are buffered.
    fn fill(&mut self, n: usize) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.inbuf.len() < n {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(err("X server did not answer"));
            }
            let mut p = [PollFd { fd: self.s.fd(), events: POLLIN, revents: 0 }];
            sys::poll_fds(&mut p, left.as_millis() as i32)?;
            self.read_some()?;
        }
        Ok(())
    }

    /// Next complete message from the buffer (event, reply or error).
    fn take_message(&mut self) -> Option<Vec<u8>> {
        if self.inbuf.len() < 32 {
            return None;
        }
        let kind = self.inbuf[0] & 0x7f;
        let len = if self.inbuf[0] == 1 || kind == 35 { 32 + g32(&self.inbuf, 4) as usize * 4 } else { 32 };
        if self.inbuf.len() < len {
            return None;
        }
        Some(self.inbuf.drain(..len).collect())
    }

    /// Wait for the reply to request `seq`, queueing events that arrive first.
    fn reply(&mut self, seq: u64) -> io::Result<Vec<u8>> {
        self.flush()?;
        loop {
            while let Some(m) = self.take_message() {
                let mseq = g16(&m, 2);
                match m[0] {
                    1 if mseq == seq as u16 => return Ok(m),
                    1 => {}
                    0 if mseq == seq as u16 => return Err(err(format!("X error {} for request {}", m[1], m[10]))),
                    0 => eprintln!("wisp: X error {} (request {}.{})", m[1], m[10], g16(&m, 8)),
                    _ => self.raw.push_back(m),
                }
            }
            let need = self.inbuf.len() + 1;
            self.fill(need.max(32))?;
        }
    }

    fn get_property(&mut self, w: u32, prop: u32, ty: u32, delete: bool) -> io::Result<(u32, Vec<u8>)> {
        let mut b = Vec::new();
        p32(&mut b, w);
        p32(&mut b, prop);
        p32(&mut b, ty);
        p32(&mut b, 0);
        p32(&mut b, 16 << 20); // up to 64 MiB
        let s = self.req(20, delete as u8, &b);
        let r = self.reply(s)?;
        let format = r[1] as usize;
        let n = g32(&r, 16) as usize * (format / 8).max(1);
        Ok((g32(&r, 8), r.get(32..32 + n).unwrap_or(&[]).to_vec()))
    }

    fn change_property(&mut self, w: u32, prop: u32, ty: u32, format: u8, data: &[u8]) {
        let mut b = Vec::new();
        p32(&mut b, w);
        p32(&mut b, prop);
        p32(&mut b, ty);
        p8(&mut b, format);
        b.extend_from_slice(&[0; 3]);
        p32(&mut b, (data.len() / (format as usize / 8)) as u32);
        b.extend_from_slice(data);
        self.req(18, 0, &b);
    }

    fn atoms_bytes(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|a| a.to_le_bytes()).collect()
    }

    fn send_client_message(&mut self, window: u32, ty: u32, data: [u32; 5]) {
        let mut ev = Vec::with_capacity(32);
        p8(&mut ev, 33);
        p8(&mut ev, 32);
        p16(&mut ev, 0);
        p32(&mut ev, window);
        p32(&mut ev, ty);
        for d in data {
            p32(&mut ev, d);
        }
        let mut b = Vec::new();
        p32(&mut b, self.root);
        p32(&mut b, 0x180000); // SubstructureNotify | SubstructureRedirect
        b.extend_from_slice(&ev);
        self.req(25, 0, &b);
    }

    fn put_image(&mut self, w: u32, r: IRect) {
        let Some(win) = self.wins.get(&(w as Handle)) else { return };
        let (bw, bh) = win.size;
        let r = r.intersect(&IRect::new(0, 0, bw, bh));
        if r.is_empty() || win.buf.len() < (bw * bh) as usize {
            return;
        }
        let row_bytes = r.w as usize * 4;
        let rows_per = ((self.max_req - 24) / row_bytes).max(1);
        let mut y = r.y;
        while y < r.bottom() {
            let n = (rows_per as i32).min(r.bottom() - y);
            let mut b = Vec::with_capacity(20 + row_bytes * n as usize);
            p32(&mut b, w);
            p32(&mut b, self.gc);
            p16(&mut b, r.w as u16);
            p16(&mut b, n as u16);
            p16(&mut b, r.x as u16);
            p16(&mut b, y as u16);
            p8(&mut b, 0);
            p8(&mut b, self.depth);
            p16(&mut b, 0);
            let win = &self.wins[&(w as Handle)];
            for row in y..y + n {
                let start = (row * bw + r.x) as usize;
                let px = &win.buf[start..start + r.w as usize];
                if self.lsb_images {
                    b.extend(px.iter().flat_map(|p| p.to_le_bytes()));
                } else {
                    b.extend(px.iter().flat_map(|p| p.to_be_bytes()));
                }
            }
            self.req(72, 2, &b);
            y += n;
        }
    }

    fn keysym(&self, code: u8, state: u16) -> Option<u32> {
        let idx = code.checked_sub(self.min_keycode)? as usize;
        let n = self.syms_per_code;
        let list = self.keysyms.get(idx * n..idx * n + n)?;
        let level3 = state & 0x80 != 0;
        let base = if level3 && n > 4 && list[4] != 0 { 4 } else { 0 };
        let lower = *list.get(base)?;
        let upper = list.get(base + 1).copied().filter(|s| *s != 0).unwrap_or_else(|| {
            keys::keysym_to_char(lower).and_then(|c| c.to_uppercase().next()).map(|c| if c.is_ascii() { c as u32 } else { 0x0100_0000 + c as u32 }).unwrap_or(lower)
        });
        let shift = state & 1 != 0;
        let caps = state & 2 != 0;
        let num = state & 0x10 != 0;
        let keypad = (0xff80..=0xffbd).contains(&upper);
        let alpha = keys::keysym_to_char(lower).is_some_and(|c| c.is_alphabetic()) && upper != lower;
        let use_upper = if keypad { num ^ shift } else { shift ^ (caps && alpha) };
        let s = if use_upper { upper } else { lower };
        (s != 0).then_some(s)
    }

    fn mods(state: u16) -> Modifiers {
        Modifiers { shift: state & 1 != 0, ctrl: state & 4 != 0, alt: state & 8 != 0, logo: state & 0x40 != 0 }
    }

    fn key_event(sym: Option<u32>, code: u32, state: u16, repeat: bool) -> KeyEvent {
        let key = sym.map(keys::keysym_to_key).unwrap_or(Key::Unknown(code));
        let text = if state & (4 | 8 | 0x40) != 0 { None } else { sym.and_then(keys::keysym_to_char).filter(|c| !c.is_control()).map(String::from) };
        KeyEvent { key, text, mods: Self::mods(state), repeat }
    }

    /// Keys go to IBus first while a text field in this window has focus.
    fn ime_active(&self, win: Handle) -> bool {
        self.ime_focus == Some(win) && self.ime_sent.is_some() && self.ibus.is_some()
    }

    /// Turn what IBus sent into events for the focused window.
    fn ibus_drain(&mut self) {
        let Some(ib) = &mut self.ibus else { return };
        let evs = match ib.events() {
            Ok(e) => e,
            Err(_) => {
                // IBus went away (restarted or quit): connect again next time.
                self.ibus = None;
                self.ime_sent = None;
                return;
            }
        };
        let Some(h) = self.ime_focus else { return };
        for e in evs {
            match e {
                IbusEvent::Ime(ev) => self.events.push(PlatformEvent::Ime(h, ev)),
                IbusEvent::Key { keysym, keycode, state } if state & ibus::RELEASE == 0 => {
                    self.events.push(PlatformEvent::Key(h, Self::key_event(Some(keysym), keycode + 8, state as u16, false)));
                }
                IbusEvent::Key { .. } => {}
            }
        }
    }

    /// Bring IBus's view of the focused text field up to date.
    fn ime_sync(&mut self) {
        let want = self.ime_focus.and_then(|h| self.ime_want.get(&h)).cloned();
        let sent = self.ime_sent.take();
        let Some(w) = want else {
            if let (Some(ib), Some(_)) = (&mut self.ibus, sent) {
                ib.focus(false);
            }
            return;
        };
        if self.ibus.is_none() && !self.ibus_failed {
            match Ibus::connect() {
                Ok(ib) => self.ibus = Some(ib),
                Err(e) => {
                    self.ibus_failed = true;
                    if e.kind() != io::ErrorKind::NotFound {
                        eprintln!("wisp: no input method: IBus is unavailable ({e})");
                    }
                }
            }
        }
        if self.ibus.is_none() {
            return;
        }
        let restart = sent.as_ref().is_none_or(|s| s.id != w.id || s.serial != w.serial);
        let caret_moved = restart || sent.as_ref().is_some_and(|s| s.caret != w.caret);
        // IBus wants the caret in screen pixels.
        let origin = if caret_moved { self.ime_focus.and_then(|h| self.root_origin(h).ok()) } else { None };
        let scale = self.scale;
        let Some(ib) = self.ibus.as_mut() else { return };
        if restart {
            if sent.is_some() {
                ib.restart();
            }
            ib.focus(true);
        }
        if restart || sent.as_ref().is_some_and(|s| s.password != w.password) {
            ib.set_content_type(w.password);
        }
        if restart || sent.as_ref().is_some_and(|s| (&s.surrounding, s.cursor, s.anchor) != (&w.surrounding, w.cursor, w.anchor)) {
            let (text, cursor, anchor) = clip_surrounding(&w.surrounding, w.cursor, w.anchor);
            ib.set_surrounding(text, cursor, anchor);
        }
        if let Some((ox, oy)) = origin {
            let c = w.caret;
            ib.set_cursor(ox + (c.x * scale).round() as i32, oy + (c.y * scale).round() as i32, (c.w * scale).ceil().max(1.0) as i32, (c.h * scale).ceil() as i32);
        }
        self.ime_sent = Some(w);
    }

    /// Focus left the window: commit or drop what IBus was composing.
    fn ime_leave(&mut self, h: Handle) {
        if let Some(ib) = &mut self.ibus {
            if let Some(text) = ib.take_preedit_on_leave() {
                self.events.push(PlatformEvent::Ime(h, ImeEvent::Commit(text)));
            }
            self.events.push(PlatformEvent::Ime(h, ImeEvent::Preedit { text: String::new(), cursor: None }));
            if self.ime_sent.is_some() {
                ib.focus(false);
            }
        }
        self.ime_focus = None;
        self.ime_sent = None;
    }

    /// Where a window's top-left corner is on the screen.
    fn root_origin(&mut self, h: Handle) -> io::Result<(i32, i32)> {
        let mut b = Vec::new();
        p32(&mut b, h as u32);
        p32(&mut b, self.root);
        p32(&mut b, 0);
        let seq = self.req(40, 0, &b);
        let r = self.reply(seq)?;
        Ok((g16(&r, 12) as i16 as i32, g16(&r, 14) as i16 as i32))
    }

    fn pointer(&mut self, h: Handle, kind: PointerKind, x: i16, y: i16, state: u16) {
        self.pointer_pos = Point::new(x as f32 / self.scale, y as f32 / self.scale);
        let pe = PointerEvent { kind, pos: self.pointer_pos, mods: Self::mods(state), clicks: 1 };
        self.events.push(PlatformEvent::Pointer(h, pe));
    }

    fn configure_event(&mut self, h: Handle) {
        let scale = self.scale;
        if let Some(w) = self.wins.get(&h) {
            if w.mapped {
                let size = Size::new(w.size.0 as f32 / scale, w.size.1 as f32 / scale);
                self.events.push(PlatformEvent::Configure { window: h, size, scale, maximized: w.maximized });
            }
        }
    }

    fn handle(&mut self, m: Vec<u8>) -> io::Result<()> {
        let code = m[0] & 0x7f;
        match code {
            0 => eprintln!("wisp: X error {} (request {}.{})", m[1], m[10], g16(&m, 8)),
            2..=6 => {
                let (detail, time, win, state) = (m[1], g32(&m, 4), g32(&m, 12) as Handle, g16(&m, 28));
                let (ex, ey) = (g16(&m, 24) as i16, g16(&m, 26) as i16);
                self.last_time = time;
                self.root_pos = (g16(&m, 20) as i16, g16(&m, 22) as i16);
                if !self.wins.contains_key(&win) {
                    return Ok(());
                }
                // While the app drags, the press's grab brings every motion
                // and the release here, with root coordinates.
                if self.xdnd_out.is_some() && (code == 5 || code == 6) {
                    let (rx, ry) = self.root_pos;
                    if code == 6 {
                        self.xdnd_motion(rx, ry, time);
                    } else if detail == 1 {
                        self.xdnd_release(time);
                    }
                    return Ok(());
                }
                if code == 2 && self.xdnd_out.is_some() && self.keysym(detail, state) == Some(0xff1b) {
                    self.xdnd_cancel(); // Escape
                    return Ok(());
                }
                match code {
                    2 => {
                        let repeat = self.last_release == Some((detail, time));
                        self.last_release = None;
                        let sym = self.keysym(detail, state);
                        if self.ime_active(win) {
                            let took = self.ibus.as_mut().is_some_and(|ib| ib.process_key(sym.unwrap_or(0), detail as u32 - 8, state as u32));
                            self.ibus_drain();
                            if took {
                                return Ok(());
                            }
                        }
                        self.events.push(PlatformEvent::Key(win, Self::key_event(sym, detail as u32, state, repeat)));
                    }
                    3 => {
                        self.last_release = Some((detail, time));
                        if self.ime_active(win) {
                            let sym = self.keysym(detail, state).unwrap_or(0);
                            if let Some(ib) = &mut self.ibus {
                                ib.process_key(sym, detail as u32 - 8, state as u32 | ibus::RELEASE);
                            }
                            self.ibus_drain();
                        }
                    }
                    4 | 5 => {
                        let down = code == 4;
                        let wheel = |dx: f32, dy: f32| PointerKind::Wheel { dx, dy };
                        let kind = match detail {
                            1 => Some(if down { PointerKind::Down(MouseButton::Left) } else { PointerKind::Up(MouseButton::Left) }),
                            2 => Some(if down { PointerKind::Down(MouseButton::Middle) } else { PointerKind::Up(MouseButton::Middle) }),
                            3 => Some(if down { PointerKind::Down(MouseButton::Right) } else { PointerKind::Up(MouseButton::Right) }),
                            4 if down => Some(wheel(0.0, -48.0)),
                            5 if down => Some(wheel(0.0, 48.0)),
                            6 if down => Some(wheel(-48.0, 0.0)),
                            7 if down => Some(wheel(48.0, 0.0)),
                            8 => Some(if down { PointerKind::Down(MouseButton::Back) } else { PointerKind::Up(MouseButton::Back) }),
                            9 => Some(if down { PointerKind::Down(MouseButton::Forward) } else { PointerKind::Up(MouseButton::Forward) }),
                            _ => None,
                        };
                        if let Some(k) = kind {
                            self.pointer(win, k, ex, ey, state);
                        }
                    }
                    _ => self.pointer(win, PointerKind::Move, ex, ey, state),
                }
            }
            7 | 8 => {
                let win = g32(&m, 12) as Handle;
                let (ex, ey, state) = (g16(&m, 24) as i16, g16(&m, 26) as i16, g16(&m, 28));
                if self.wins.contains_key(&win) {
                    // Ignore crossings caused by grabs (mode != Normal).
                    if m[30] == 0 {
                        let kind = if code == 7 { PointerKind::Move } else { PointerKind::Leave };
                        self.pointer(win, kind, ex, ey, state);
                    }
                }
            }
            9 | 10 => {
                let (detail, win, mode) = (m[1], g32(&m, 4) as Handle, m[8]);
                if self.wins.contains_key(&win) && detail != 5 && detail != 7 && (mode == 0 || mode == 3) {
                    self.events.push(PlatformEvent::Focus(win, code == 9));
                    if code == 9 {
                        self.ime_focus = Some(win);
                        self.ime_sync();
                    } else if self.ime_focus == Some(win) {
                        self.ime_leave(win);
                    }
                }
            }
            12 => {
                let win = g32(&m, 4);
                let r = IRect::new(g16(&m, 8) as i32, g16(&m, 10) as i32, g16(&m, 12) as i32, g16(&m, 14) as i32);
                // Answer from the back buffer; no re-render needed.
                self.put_image(win, r);
            }
            19 => {
                let win = g32(&m, 8) as Handle;
                if let Some(w) = self.wins.get_mut(&win) {
                    if !w.mapped {
                        w.mapped = true;
                        self.configure_event(win);
                    }
                }
            }
            22 => {
                let win = g32(&m, 8) as Handle;
                let size = (g16(&m, 20) as i32, g16(&m, 22) as i32);
                if let Some(w) = self.wins.get_mut(&win) {
                    if w.size != size {
                        w.size = size;
                        w.buf = vec![0; (size.0.max(1) * size.1.max(1)) as usize];
                        self.configure_event(win);
                    }
                }
            }
            28 => {
                let (win, atom) = (g32(&m, 4) as Handle, g32(&m, 8));
                if atom == self.a.net_wm_state && self.wins.contains_key(&win) {
                    let (_, data) = self.get_property(win as u32, atom, ATOM, false)?;
                    let st: Vec<u32> = data.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
                    let max = st.contains(&self.a.max_vert) && st.contains(&self.a.max_horz);
                    if let Some(w) = self.wins.get_mut(&win) {
                        if w.maximized != max {
                            w.maximized = max;
                            self.configure_event(win);
                        }
                    }
                }
            }
            29 => {
                if g32(&m, 12) == self.a.clipboard {
                    self.own_clip = None;
                }
            }
            30 => self.selection_request(&m),
            33 => {
                let (win, ty, d0) = (g32(&m, 4) as Handle, g32(&m, 8), g32(&m, 12));
                let d = [d0, g32(&m, 16), g32(&m, 20), g32(&m, 24), g32(&m, 28)];
                if self.xdnd_message(win, ty, d)? {
                    return Ok(());
                }
                if ty == self.a.wm_protocols && d0 == self.a.wm_delete {
                    self.events.push(PlatformEvent::CloseRequested(win));
                } else if ty == self.a.wm_protocols && d0 == self.a.net_wm_ping {
                    let mut ev = m.clone();
                    ev[4..8].copy_from_slice(&self.root.to_le_bytes());
                    let mut b = Vec::new();
                    p32(&mut b, self.root);
                    p32(&mut b, 0x180000);
                    b.extend_from_slice(&ev[..32]);
                    self.req(25, 0, &b);
                }
            }
            34 if m[4] == 1 => self.load_keymap()?,
            _ => {}
        }
        Ok(())
    }

    fn selection_request(&mut self, m: &[u8]) {
        let (time, requestor, selection, target, mut property) = (g32(m, 4), g32(m, 12), g32(m, 16), g32(m, 20), g32(m, 24));
        if property == 0 {
            property = target; // obsolete clients
        }
        if selection == self.a.xdnd_selection {
            return self.xdnd_selection_request(time, requestor, target, property);
        }
        let text_types = [self.a.utf8, STRING, self.a.text, self.a.text_plain];
        match &self.own_clip {
            Some(_) if target == self.a.targets => {
                let list = Self::atoms_bytes(&[self.a.targets, self.a.utf8, self.a.text_plain, STRING, self.a.text]);
                self.change_property(requestor, property, ATOM, 32, &list);
            }
            Some(text) if text_types.contains(&target) => {
                let mut data = text.clone().into_bytes();
                // Without INCR the text must fit in one request.
                data.truncate(self.max_req.saturating_sub(64));
                let ty = if target == STRING || target == self.a.text { STRING } else { target };
                self.change_property(requestor, property, ty, 8, &data);
            }
            _ => property = 0,
        }
        self.selection_notify(time, requestor, selection, target, property);
    }

    /// Tell `requestor` its selection request was answered (property 0:
    /// refused).
    fn selection_notify(&mut self, time: u32, requestor: u32, selection: u32, target: u32, property: u32) {
        let mut ev = Vec::with_capacity(32);
        p8(&mut ev, 31);
        p8(&mut ev, 0);
        p16(&mut ev, 0);
        p32(&mut ev, time);
        p32(&mut ev, requestor);
        p32(&mut ev, selection);
        p32(&mut ev, target);
        p32(&mut ev, property);
        ev.resize(32, 0);
        let mut b = Vec::new();
        p32(&mut b, requestor);
        p32(&mut b, 0);
        b.extend_from_slice(&ev);
        self.req(25, 0, &b);
    }

    fn client_message(&mut self, dest: u32, ty: u32, data: [u32; 5]) {
        let mut ev = Vec::with_capacity(32);
        p8(&mut ev, 33);
        p8(&mut ev, 32);
        p16(&mut ev, 0);
        p32(&mut ev, dest);
        p32(&mut ev, ty);
        for v in data {
            p32(&mut ev, v);
        }
        let mut b = Vec::new();
        p32(&mut b, dest);
        p32(&mut b, 0);
        b.extend_from_slice(&ev);
        self.req(25, 0, &b);
    }

    /// Type atoms and the MIME names drag and drop uses for them.
    fn mime_atoms(&self) -> [(u32, &'static str); 6] {
        let a = &self.a;
        [(a.uri_list, dnd::URI_LIST), (a.text_plain, "text/plain;charset=utf-8"), (a.utf8, "UTF8_STRING"), (a.text_plain_any, "text/plain"), (a.text, "TEXT"), (STRING, "STRING")]
    }
    fn atom_mime(&self, atom: u32) -> Option<&'static str> {
        self.mime_atoms().into_iter().find(|(a, _)| *a == atom).map(|(_, m)| m)
    }
    fn mime_atom(&self, mime: &str) -> u32 {
        self.mime_atoms().into_iter().find(|(_, m)| *m == mime).map_or(0, |(a, _)| a)
    }

    /// Ask a selection's owner for its data as `target`, waiting up to 2 s,
    /// and keep other events for later.
    fn fetch_selection(&mut self, requestor: u32, selection: u32, target: u32, time: u32) -> Option<Vec<u8>> {
        let prop = self.a.wisp_sel;
        let mut b = Vec::new();
        p32(&mut b, requestor);
        p32(&mut b, selection);
        p32(&mut b, target);
        p32(&mut b, prop);
        p32(&mut b, time);
        self.req(24, 0, &b);
        self.flush().ok()?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            while let Some(m) = self.take_message() {
                if m[0] & 0x7f == 31 && g32(&m, 8) == requestor && g32(&m, 12) == selection {
                    if g32(&m, 20) == 0 {
                        return None;
                    }
                    let (ty, data) = self.get_property(requestor, prop, 0, true).ok()?;
                    if ty == self.a.incr {
                        return None; // incremental transfers are not supported
                    }
                    return Some(data);
                }
                if m[0] != 1 {
                    self.raw.push_back(m);
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let mut p = [PollFd { fd: self.s.fd(), events: POLLIN, revents: 0 }];
            sys::poll_fds(&mut p, left.as_millis() as i32).ok()?;
            self.read_some().ok()?;
        }
    }

    /// Handle an XDND client message; false if it is not one.
    fn xdnd_message(&mut self, win: Handle, ty: u32, d: [u32; 5]) -> io::Result<bool> {
        let a = &self.a;
        let (enter, position, leave, drop, status, finished) = (a.xdnd_enter, a.xdnd_position, a.xdnd_leave, a.xdnd_drop, a.xdnd_status, a.xdnd_finished);
        let from_source = |x: &Option<XdndIn>| x.as_ref().is_some_and(|x| x.source == d[0]);
        if ty == enter {
            self.xdnd_leave_in();
            if !self.wins.contains_key(&win) {
                return Ok(true);
            }
            let (source, version) = (d[0], d[1] >> 24);
            let types: Vec<u32> = if d[1] & 1 != 0 {
                let list = self.a.xdnd_type_list;
                let (_, data) = self.get_property(source, list, ATOM, false).unwrap_or_default();
                data.chunks_exact(4).map(|c| g32(c, 0)).collect()
            } else {
                d[2..].iter().copied().filter(|&t| t != 0).collect()
            };
            let names: Vec<&str> = types.iter().filter_map(|&t| self.atom_mime(t)).collect();
            let choice = dnd::choose(&names);
            let origin = self.root_origin(win).unwrap_or((0, 0));
            self.xdnd_in = Some(XdndIn { source, win, version, choice, origin, pos: Point::ZERO, accepted: false });
        } else if ty == position {
            let scale = self.scale;
            let Some(x) = self.xdnd_in.as_mut().filter(|x| x.source == d[0]) else { return Ok(true) };
            let (rx, ry) = ((d[2] >> 16) as i16 as i32, d[2] as i16 as i32);
            x.pos = Point::new((rx - x.origin.0) as f32 / scale, (ry - x.origin.1) as f32 / scale);
            let (w, p) = (x.win, x.pos);
            match x.choice {
                Some((kind, _)) => self.events.push(PlatformEvent::DragOver(w, p, kind)),
                None => self.xdnd_status(w, false),
            }
        } else if ty == leave {
            if from_source(&self.xdnd_in) {
                self.xdnd_leave_in();
            }
        } else if ty == drop {
            if from_source(&self.xdnd_in) {
                let version = self.xdnd_in.as_ref().map_or(0, |x| x.version);
                // Version 0 sends no time.
                let time = if version >= 1 { d[2] } else { self.last_time };
                self.xdnd_drop_in(time);
            }
        } else if ty == status {
            // A target answering the app's own drag.
            let Some(o) = self.xdnd_out.as_mut().filter(|o| o.target.map(|t| t.0) == Some(d[0])) else { return Ok(true) };
            o.accepted = d[1] & 1 != 0;
            o.waiting = false;
            if let Some((x, y, t)) = o.pending.take() {
                self.xdnd_position(x, y, t);
                let _ = self.flush();
            }
        } else if ty == finished {
            if let Some(o) = self.xdnd_out.take_if(|o| o.dropped.is_some() && o.target.map(|t| t.0) == Some(d[0])) {
                // Before version 5 the target does not say.
                let accepted = if o.target.map_or(0, |t| t.1) >= 5 { d[1] & 1 != 0 } else { o.accepted };
                self.events.push(PlatformEvent::DragEnded(o.win, accepted));
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Answer the source of the drag over `win`.
    fn xdnd_status(&mut self, win: Handle, accept: bool) {
        let Some(x) = self.xdnd_in.as_mut().filter(|x| x.win == win) else { return };
        x.accepted = accept && x.choice.is_some();
        let (source, accepted) = (x.source, x.accepted);
        let action = if accepted { self.a.xdnd_copy } else { 0 };
        // Bit 1: send every position, not only outside a rectangle.
        let status = self.a.xdnd_status;
        self.client_message(source, status, [win as u32, accepted as u32 | 2, 0, 0, action]);
        let _ = self.flush();
    }

    fn xdnd_leave_in(&mut self) {
        if let Some(x) = self.xdnd_in.take() {
            if x.choice.is_some() {
                self.events.push(PlatformEvent::DragLeave(x.win));
            }
        }
    }

    /// Fetch what was dropped, hand it to the window and tell the source.
    fn xdnd_drop_in(&mut self, time: u32) {
        let Some(x) = self.xdnd_in.take() else { return };
        let data = match x.choice.filter(|_| x.accepted) {
            // The app's own drag: it could not answer its own request
            // while waiting for the answer.
            Some(_) if self.xdnd_out.is_some() => self.xdnd_out.as_ref().map(|o| o.data.clone()),
            Some((_, mime)) => {
                let (target, sel) = (self.mime_atom(mime), self.a.xdnd_selection);
                self.fetch_selection(x.win as u32, sel, target, time).map(|b| dnd::decode(mime, &b))
            }
            None => None,
        };
        let ok = data.is_some();
        let (finished, action) = (self.a.xdnd_finished, if ok { self.a.xdnd_copy } else { 0 });
        self.client_message(x.source, finished, [x.win as u32, ok as u32, action, 0, 0]);
        let _ = self.flush();
        match data {
            Some(d) => self.events.push(PlatformEvent::Drop(x.win, x.pos, d)),
            None if x.choice.is_some() => self.events.push(PlatformEvent::DragLeave(x.win)),
            None => {}
        }
    }

    /// The XDND-aware window at a root position, and its version: the
    /// top-level under the pointer, or under a window manager's frame.
    fn xdnd_target_at(&mut self, x: i16, y: i16) -> Option<(u32, u32)> {
        let mut w = self.root;
        for _ in 0..8 {
            let mut b = Vec::new();
            p32(&mut b, self.root);
            p32(&mut b, w);
            p16(&mut b, x as u16);
            p16(&mut b, y as u16);
            let seq = self.req(40, 0, &b);
            let child = g32(&self.reply(seq).ok()?, 8);
            if child == 0 {
                return None;
            }
            let aware = self.a.xdnd_aware;
            if let Ok((_, v)) = self.get_property(child, aware, ATOM, false) {
                if v.len() >= 4 {
                    return Some((child, g32(&v, 0)));
                }
            }
            w = child;
        }
        None
    }

    /// The pointer moved during the app's drag (root coordinates).
    fn xdnd_motion(&mut self, x: i16, y: i16, time: u32) {
        let Some(o) = self.xdnd_out.as_ref().filter(|o| o.dropped.is_none()) else { return };
        let (win, old) = (o.win as u32, o.target);
        let types: Vec<u32> = dnd::offered(&o.data).into_iter().map(|m| self.mime_atom(m)).filter(|&a| a != 0).collect();
        let found = self.xdnd_target_at(x, y);
        if found.map(|t| t.0) != old.map(|t| t.0) {
            if let Some((t, _)) = old {
                let leave = self.a.xdnd_leave;
                self.client_message(t, leave, [win, 0, 0, 0, 0]);
            }
            if let Some((t, v)) = found {
                let mut d = [win, v.min(XDND_VERSION) << 24, 0, 0, 0];
                if types.len() > 3 {
                    d[1] |= 1;
                    let list = self.a.xdnd_type_list;
                    self.change_property(win, list, ATOM, 32, &Self::atoms_bytes(&types));
                }
                for (i, &ty) in types.iter().take(3).enumerate() {
                    d[2 + i] = ty;
                }
                let enter = self.a.xdnd_enter;
                self.client_message(t, enter, d);
            }
            if let Some(o) = &mut self.xdnd_out {
                o.target = found;
                o.accepted = false;
                o.waiting = false;
                o.pending = None;
            }
        }
        // One position at a time: the next waits for the target's status.
        match &mut self.xdnd_out {
            Some(o) if found.is_some() && o.waiting => o.pending = Some((x, y, time)),
            Some(_) if found.is_some() => self.xdnd_position(x, y, time),
            _ => {}
        }
        let _ = self.flush();
    }

    fn xdnd_position(&mut self, x: i16, y: i16, time: u32) {
        let Some(o) = self.xdnd_out.as_mut() else { return };
        let Some((t, _)) = o.target else { return };
        o.waiting = true;
        let win = o.win as u32;
        let (position, copy) = (self.a.xdnd_position, self.a.xdnd_copy);
        self.client_message(t, position, [win, 0, ((x as u16 as u32) << 16) | y as u16 as u32, time, copy]);
    }

    /// The button was released during the app's drag.
    fn xdnd_release(&mut self, time: u32) {
        let Some(o) = self.xdnd_out.as_mut().filter(|o| o.dropped.is_none()) else { return };
        match o.target {
            Some((t, _)) if o.accepted => {
                o.dropped = Some(Instant::now());
                let win = o.win as u32;
                let drop = self.a.xdnd_drop;
                self.client_message(t, drop, [win, 0, time, 0, 0]);
                let _ = self.flush();
            }
            _ => self.xdnd_cancel(),
        }
    }

    /// End the app's drag without a drop.
    fn xdnd_cancel(&mut self) {
        let Some(o) = self.xdnd_out.take() else { return };
        if let Some((t, _)) = o.target {
            let leave = self.a.xdnd_leave;
            self.client_message(t, leave, [o.win as u32, 0, 0, 0, 0]);
        }
        self.events.push(PlatformEvent::DragEnded(o.win, false));
        let _ = self.flush();
    }

    /// Serve the app's drag data to the target that asks for it.
    fn xdnd_selection_request(&mut self, time: u32, requestor: u32, target: u32, mut property: u32) {
        let sel = self.a.xdnd_selection;
        match self.xdnd_out.as_ref().map(|o| o.data.clone()) {
            Some(data) if target == self.a.targets => {
                let mut list = vec![self.a.targets];
                list.extend(dnd::offered(&data).into_iter().map(|m| self.mime_atom(m)));
                self.change_property(requestor, property, ATOM, 32, &Self::atoms_bytes(&list));
            }
            Some(data) => match self.atom_mime(target).filter(|m| dnd::offered(&data).contains(m)) {
                Some(mime) => {
                    let mut bytes = dnd::encode(&data, mime);
                    // Without INCR the data must fit in one request.
                    bytes.truncate(self.max_req.saturating_sub(64));
                    let ty = if target == self.a.text { STRING } else { target };
                    self.change_property(requestor, property, ty, 8, &bytes);
                }
                None => property = 0,
            },
            None => property = 0,
        }
        self.selection_notify(time, requestor, sel, target, property);
    }

    fn drain(&mut self) -> io::Result<()> {
        while let Some(m) = self.raw.pop_front() {
            self.handle(m)?;
        }
        while let Some(m) = self.take_message() {
            if m[0] == 1 {
                continue; // stray reply
            }
            self.handle(m)?;
            while let Some(m) = self.raw.pop_front() {
                self.handle(m)?;
            }
        }
        Ok(())
    }

    fn cursor_id(&mut self, c: Cursor) -> u32 {
        if let Some(&id) = self.cursors.get(&c) {
            return id;
        }
        let glyph: u16 = match c {
            Cursor::Default => 68,
            Cursor::Pointer => 60,
            Cursor::Text => 152,
            Cursor::Grab => 58,
            Cursor::Grabbing | Cursor::Move => 52,
            Cursor::Crosshair => 34,
            Cursor::NotAllowed => 24,
            Cursor::ResizeEW => 108,
            Cursor::ResizeNS => 116,
            Cursor::ResizeNWSE => 14,
            Cursor::ResizeNESW => 12,
            Cursor::Wait => 150,
        };
        let id = self.new_id();
        let mut b = Vec::new();
        p32(&mut b, id);
        p32(&mut b, self.cursor_font);
        p32(&mut b, self.cursor_font);
        p16(&mut b, glyph);
        p16(&mut b, glyph + 1);
        for v in [0u16, 0, 0, 0xffff, 0xffff, 0xffff] {
            p16(&mut b, v);
        }
        self.req(94, 0, &b);
        self.cursors.insert(c, id);
        id
    }
}

impl Backend for X11 {
    fn create_window(&mut self, opts: &WindowOptions) -> io::Result<Handle> {
        if let Some(e) = opts.role_unsupported("X11") {
            return Err(e);
        }
        let id = self.new_id();
        let s = self.scale;
        let (w, h) = (((opts.size.w * s).round() as i32).max(1), ((opts.size.h * s).round() as i32).max(1));
        let mut b = Vec::new();
        p32(&mut b, id);
        p32(&mut b, self.root);
        b.extend_from_slice(&[0; 4]);
        p16(&mut b, w as u16);
        p16(&mut b, h as u16);
        p16(&mut b, 0);
        p16(&mut b, 1); // InputOutput
        p32(&mut b, 0); // CopyFromParent
        // back-pixmap None (no flash), bit-gravity NorthWest, event mask.
        p32(&mut b, 0x1 | 0x10 | 0x800);
        p32(&mut b, 0);
        p32(&mut b, 1);
        p32(&mut b, EVENT_MASK);
        self.req(1, 0, &b);
        let title = opts.title.as_bytes();
        self.change_property(id, WM_NAME, STRING, 8, title);
        let (nm, utf) = (self.a.net_wm_name, self.a.utf8);
        self.change_property(id, nm, utf, 8, title);
        let class = format!("{0}\0{0}\0", opts.app_id);
        self.change_property(id, WM_CLASS, STRING, 8, class.as_bytes());
        let protos = Self::atoms_bytes(&[self.a.wm_delete, self.a.net_wm_ping]);
        let wp = self.a.wm_protocols;
        self.change_property(id, wp, ATOM, 32, &protos);
        let pid = self.a.net_wm_pid;
        self.change_property(id, pid, CARDINAL, 32, &std::process::id().to_le_bytes());
        let aware = self.a.xdnd_aware;
        self.change_property(id, aware, ATOM, 32, &XDND_VERSION.to_le_bytes());
        self.change_property(id, WM_CLIENT_MACHINE, STRING, 8, sys::hostname().as_bytes());
        let (wt, wtn) = (self.a.window_type, self.a.window_type_normal);
        self.change_property(id, wt, ATOM, 32, &wtn.to_le_bytes());
        let mut hints = [0u32; 18];
        if !opts.resizable {
            hints[0] = 16 | 32;
            hints[5] = w as u32;
            hints[6] = h as u32;
            hints[7] = w as u32;
            hints[8] = h as u32;
        } else if let Some(m) = opts.min_size {
            hints[0] = 16;
            hints[5] = (m.w * s).round() as u32;
            hints[6] = (m.h * s).round() as u32;
        }
        self.change_property(id, WM_NORMAL_HINTS, WM_SIZE_HINTS, 32, &Self::atoms_bytes(&hints));
        if !opts.decorations {
            let mh = self.a.motif_hints;
            self.change_property(id, mh, mh, 32, &Self::atoms_bytes(&[2, 0, 0, 0, 0]));
        }
        if opts.maximized {
            let st = Self::atoms_bytes(&[self.a.max_vert, self.a.max_horz]);
            let ns = self.a.net_wm_state;
            self.change_property(id, ns, ATOM, 32, &st);
        }
        self.req(8, 0, &id.to_le_bytes()); // MapWindow
        self.flush()?;
        self.wins.insert(id as Handle, XWin { size: (w, h), buf: vec![0; (w * h) as usize], mapped: false, maximized: false, frame_due: None });
        Ok(id as Handle)
    }

    fn destroy_window(&mut self, h: Handle) {
        if self.xdnd_in.as_ref().is_some_and(|x| x.win == h) {
            self.xdnd_in = None;
        }
        if self.xdnd_out.as_ref().is_some_and(|o| o.win == h) {
            self.xdnd_cancel();
        }
        self.ime_want.remove(&h);
        if self.ime_focus == Some(h) {
            self.ime_focus = None;
            self.ime_sent = None;
        }
        if self.wins.remove(&h).is_some() {
            self.req(4, 0, &(h as u32).to_le_bytes());
            let _ = self.flush();
        }
    }

    fn set_title(&mut self, h: Handle, title: &str) {
        let (nm, utf) = (self.a.net_wm_name, self.a.utf8);
        self.change_property(h as u32, WM_NAME, STRING, 8, title.as_bytes());
        self.change_property(h as u32, nm, utf, 8, title.as_bytes());
    }

    fn set_cursor(&mut self, h: Handle, cursor: Cursor) {
        let c = self.cursor_id(cursor);
        let mut b = Vec::new();
        p32(&mut b, h as u32);
        p32(&mut b, 0x4000);
        p32(&mut b, c);
        self.req(2, 0, &b);
    }

    fn window_request(&mut self, h: Handle, r: WindowRequest) {
        let w = h as u32;
        let (rx, ry) = (self.root_pos.0 as i32 as u32, self.root_pos.1 as i32 as u32);
        let moveresize = |x: &mut Self, dir: u32| {
            // Release the implicit grab so the window manager can take over.
            x.req(27, 0, &0u32.to_le_bytes());
            let mr = x.a.net_wm_moveresize;
            x.send_client_message(w, mr, [rx, ry, dir, 1, 1]);
            let pe = PointerEvent { kind: PointerKind::Up(MouseButton::Left), pos: x.pointer_pos, mods: Modifiers::default(), clicks: 1 };
            x.events.push(PlatformEvent::Pointer(h, pe));
        };
        match r {
            WindowRequest::StartMove => moveresize(self, 8),
            WindowRequest::StartResize(e) => {
                let dir = match e {
                    ResizeEdge::TopLeft => 0,
                    ResizeEdge::Top => 1,
                    ResizeEdge::TopRight => 2,
                    ResizeEdge::Right => 3,
                    ResizeEdge::BottomRight => 4,
                    ResizeEdge::Bottom => 5,
                    ResizeEdge::BottomLeft => 6,
                    ResizeEdge::Left => 7,
                };
                moveresize(self, dir)
            }
            WindowRequest::Minimize => {
                let wcs = self.a.wm_change_state;
                self.send_client_message(w, wcs, [3, 0, 0, 0, 0]);
            }
            WindowRequest::ToggleMaximize => {
                let (ns, v, hz) = (self.a.net_wm_state, self.a.max_vert, self.a.max_horz);
                self.send_client_message(w, ns, [2, v, hz, 1, 0]);
            }
            WindowRequest::Close => self.events.push(PlatformEvent::CloseRequested(h)),
        }
    }

    fn needs_client_decorations(&self, _h: Handle) -> bool {
        false
    }

    fn can_present(&self, h: Handle) -> bool {
        self.wins.get(&h).is_some_and(|w| w.mapped)
    }

    fn present(&mut self, h: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let Some(w) = self.wins.get_mut(&h) else { return };
        let (bw, bh) = w.size;
        let full = [IRect::new(0, 0, bw, bh)];
        let rects: Vec<IRect> = damage.unwrap_or(&full).to_vec();
        {
            let mut t = Target::new(&mut w.buf, bw, bh, bw as usize);
            draw(&mut t, &rects);
        }
        for r in rects {
            self.put_image(h as u32, r);
        }
    }

    fn request_frame(&mut self, h: Handle) {
        // No compositor frame clock in core X11: pace at ~60 Hz.
        if let Some(w) = self.wins.get_mut(&h) {
            w.frame_due.get_or_insert(Instant::now() + Duration::from_millis(16));
        }
    }

    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> io::Result<()> {
        self.flush()?;
        self.drain()?;
        // Poll even with events waiting, without sleeping, so that add-ons'
        // loop sources (crate::ext) are served on every turn.
        {
            let now = Instant::now();
            let mut deadline = timeout.map(|t| now + t);
            for w in self.wins.values() {
                if let Some(d) = w.frame_due {
                    deadline = Some(deadline.map_or(d, |x| x.min(d)));
                }
            }
            if let Some(t) = self.xdnd_out.as_ref().and_then(|o| o.dropped) {
                let d = t + XDND_FINISH_WAIT;
                deadline = Some(deadline.map_or(d, |x| x.min(d)));
            }
            let ms = deadline.map(|d| d.saturating_duration_since(now).as_millis().min(i32::MAX as u128) as i32).unwrap_or(-1);
            let ms = if self.events.is_empty() { ms } else { 0 };
            // IBus's socket is polled only when IBus is in use.
            let ibus_fd = self.ibus.as_ref().map_or(-1, |ib| ib.fd());
            let mut p = [
                PollFd { fd: self.s.fd(), events: POLLIN, revents: 0 },
                PollFd { fd: self.wake_r.as_raw_fd(), events: POLLIN, revents: 0 },
                PollFd { fd: ibus_fd, events: POLLIN, revents: 0 },
            ];
            crate::ext::poll(&mut p, ms)?;
            if p[0].revents != 0 {
                self.read_some()?;
            }
            if p[1].revents != 0 {
                let mut buf = [0u8; 64];
                let mut f = File::from(self.wake_r.try_clone()?);
                while matches!(f.read(&mut buf), Ok(n) if n == buf.len()) {}
            }
            if p[2].revents != 0 {
                self.ibus_drain();
            }
            self.drain()?;
        }
        let now = Instant::now();
        if let Some(o) = self.xdnd_out.take_if(|o| o.dropped.is_some_and(|t| now >= t + XDND_FINISH_WAIT)) {
            self.events.push(PlatformEvent::DragEnded(o.win, o.accepted));
        }
        for (h, w) in self.wins.iter_mut() {
            if w.frame_due.is_some_and(|d| d <= now) {
                w.frame_due = None;
                self.events.push(PlatformEvent::Frame(*h));
            }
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

    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        match state {
            Some(st) => self.ime_want.insert(w, st),
            None => self.ime_want.remove(&w),
        };
        if self.ime_focus == Some(w) {
            self.ime_sync();
        }
    }

    fn drag_status(&mut self, w: Handle, accept: bool) {
        self.xdnd_status(w, accept);
    }

    fn start_drag(&mut self, w: Handle, data: DragData) {
        let mut b = Vec::new();
        p32(&mut b, w as u32);
        p32(&mut b, self.a.xdnd_selection);
        p32(&mut b, self.last_time);
        self.req(22, 0, &b);
        self.xdnd_out = Some(XdndOut { win: w, data, target: None, accepted: false, waiting: false, pending: None, dropped: None });
        let _ = self.flush();
    }

    fn clipboard_set(&mut self, text: String) {
        let mut b = Vec::new();
        p32(&mut b, self.clip_window);
        p32(&mut b, self.a.clipboard);
        p32(&mut b, self.last_time);
        self.req(22, 0, &b);
        self.own_clip = Some(text);
        let _ = self.flush();
    }

    fn clipboard_get(&mut self) -> Option<String> {
        if let Some(t) = &self.own_clip {
            return Some(t.clone());
        }
        let (w, sel, utf8, time) = (self.clip_window, self.a.clipboard, self.a.utf8, self.last_time);
        let data = self.fetch_selection(w, sel, utf8, time)?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_strings() {
        assert_eq!(parse_display(":0"), Some((String::new(), 0)));
        assert_eq!(parse_display(":1.0"), Some((String::new(), 1)));
        assert_eq!(parse_display("unix:2"), Some((String::new(), 2)));
        assert_eq!(parse_display("localhost:10.0"), Some(("localhost".into(), 10)));
        assert_eq!(parse_display("nonsense"), None);
    }
}
