//! A small D-Bus client: SASL EXTERNAL authentication, the binary wire
//! format, method calls and signals. Enough to talk to desktop services
//! (notifications, XDG portals) and to serve objects (the AT-SPI bridge)
//! without libdbus or a bindings crate.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// A D-Bus value. Containers carry their element signatures so empty
/// arrays still marshal correctly.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    I16(i16),
    U16(u16),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Path(String),
    Sig(String),
    /// Element signature and elements.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    /// Key signature, value signature and entries (`a{kv}`).
    Dict(String, String, Vec<(Value, Value)>),
    Variant(Box<Value>),
}

impl Value {
    pub fn signature(&self) -> String {
        match self {
            Value::Byte(_) => "y".into(),
            Value::Bool(_) => "b".into(),
            Value::I16(_) => "n".into(),
            Value::U16(_) => "q".into(),
            Value::I32(_) => "i".into(),
            Value::U32(_) => "u".into(),
            Value::I64(_) => "x".into(),
            Value::U64(_) => "t".into(),
            Value::F64(_) => "d".into(),
            Value::Str(_) => "s".into(),
            Value::Path(_) => "o".into(),
            Value::Sig(_) => "g".into(),
            Value::Array(e, _) => format!("a{e}"),
            Value::Struct(v) => format!("({})", v.iter().map(|x| x.signature()).collect::<String>()),
            Value::Dict(k, v, _) => format!("a{{{k}{v}}}"),
            Value::Variant(_) => "v".into(),
        }
    }

    pub fn str(s: impl Into<String>) -> Value {
        Value::Str(s.into())
    }
    pub fn variant(v: Value) -> Value {
        Value::Variant(Box::new(v))
    }
    /// `a{sv}` from pairs.
    pub fn dict_sv(entries: Vec<(&str, Value)>) -> Value {
        Value::Dict("s".into(), "v".into(), entries.into_iter().map(|(k, v)| (Value::str(k), Value::variant(v))).collect())
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Path(s) | Value::Sig(s) => Some(s),
            Value::Variant(v) => v.as_str(),
            _ => None,
        }
    }
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Value::U32(v) => Some(*v),
            Value::Variant(v) => v.as_u32(),
            _ => None,
        }
    }
    /// Look up `key` in an `a{s…}` dictionary.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Dict(_, _, e) => e.iter().find(|(k, _)| k.as_str() == Some(key)).map(|(_, v)| match v {
                Value::Variant(x) => x.as_ref(),
                x => x,
            }),
            Value::Variant(v) => v.get(key),
            _ => None,
        }
    }
    pub fn items(&self) -> &[Value] {
        match self {
            Value::Array(_, v) | Value::Struct(v) => v,
            Value::Variant(v) => v.items(),
            _ => &[],
        }
    }
}

fn align_of(sig: u8) -> usize {
    match sig {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'b' | b'i' | b'u' | b's' | b'o' | b'a' | b'h' => 4,
        _ => 8, // x t d ( {
    }
}

struct Writer {
    b: Vec<u8>,
}

impl Writer {
    fn pad(&mut self, n: usize) {
        while self.b.len() % n != 0 {
            self.b.push(0);
        }
    }
    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.b.extend_from_slice(&v.to_le_bytes());
    }
    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.b.extend_from_slice(s.as_bytes());
        self.b.push(0);
    }
    fn sig(&mut self, s: &str) {
        self.b.push(s.len() as u8);
        self.b.extend_from_slice(s.as_bytes());
        self.b.push(0);
    }
    fn value(&mut self, v: &Value) {
        match v {
            Value::Byte(x) => self.b.push(*x),
            Value::Bool(x) => self.u32(*x as u32),
            Value::I16(x) => {
                self.pad(2);
                self.b.extend_from_slice(&x.to_le_bytes());
            }
            Value::U16(x) => {
                self.pad(2);
                self.b.extend_from_slice(&x.to_le_bytes());
            }
            Value::I32(x) => self.u32(*x as u32),
            Value::U32(x) => self.u32(*x),
            Value::I64(x) => {
                self.pad(8);
                self.b.extend_from_slice(&x.to_le_bytes());
            }
            Value::U64(x) => {
                self.pad(8);
                self.b.extend_from_slice(&x.to_le_bytes());
            }
            Value::F64(x) => {
                self.pad(8);
                self.b.extend_from_slice(&x.to_le_bytes());
            }
            Value::Str(s) | Value::Path(s) => self.string(s),
            Value::Sig(s) => self.sig(s),
            Value::Array(elem, items) => {
                self.array(align_of(elem.as_bytes().first().copied().unwrap_or(b'y')), |w| {
                    for it in items {
                        w.value(it);
                    }
                });
            }
            Value::Dict(_, _, entries) => {
                self.array(8, |w| {
                    for (k, v) in entries {
                        w.pad(8);
                        w.value(k);
                        w.value(v);
                    }
                });
            }
            Value::Struct(fields) => {
                self.pad(8);
                for f in fields {
                    self.value(f);
                }
            }
            Value::Variant(inner) => {
                self.sig(&inner.signature());
                self.value(inner);
            }
        }
    }
    fn array(&mut self, elem_align: usize, body: impl FnOnce(&mut Self)) {
        self.u32(0);
        let len_at = self.b.len() - 4;
        self.pad(elem_align);
        let start = self.b.len();
        body(self);
        let len = (self.b.len() - start) as u32;
        self.b[len_at..len_at + 4].copy_from_slice(&len.to_le_bytes());
    }
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl Reader<'_> {
    fn align(&mut self, n: usize) -> io::Result<()> {
        self.p = self.p.div_ceil(n) * n;
        if self.p > self.b.len() { Err(err("truncated D-Bus message")) } else { Ok(()) }
    }
    fn take(&mut self, n: usize) -> io::Result<&[u8]> {
        let s = self.b.get(self.p..self.p + n).ok_or_else(|| err("truncated D-Bus message"))?;
        self.p += n;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        self.align(4)?;
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.u32()? as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.take(1)?;
        Ok(s)
    }
    fn sig(&mut self) -> io::Result<String> {
        let n = self.take(1)?[0] as usize;
        let s = String::from_utf8_lossy(self.take(n)?).into_owned();
        self.take(1)?;
        Ok(s)
    }

    /// Read one value of the complete type at the start of `sig`; returns
    /// the value and the rest of the signature.
    fn value<'s>(&mut self, sig: &'s str, depth: u32) -> io::Result<(Value, &'s str)> {
        if depth > 32 {
            return Err(err("D-Bus value nested too deeply"));
        }
        let c = *sig.as_bytes().first().ok_or_else(|| err("empty signature"))?;
        let rest = &sig[1..];
        let v = match c {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => Value::Bool(self.u32()? != 0),
            b'n' | b'q' => {
                self.align(2)?;
                let s = self.take(2)?;
                let v = u16::from_le_bytes([s[0], s[1]]);
                if c == b'n' { Value::I16(v as i16) } else { Value::U16(v) }
            }
            b'i' => Value::I32(self.u32()? as i32),
            b'u' | b'h' => Value::U32(self.u32()?),
            b'x' | b't' | b'd' => {
                self.align(8)?;
                let s = self.take(8)?;
                let v = u64::from_le_bytes(s.try_into().map_err(|_| err("bad length"))?);
                match c {
                    b'x' => Value::I64(v as i64),
                    b't' => Value::U64(v),
                    _ => Value::F64(f64::from_bits(v)),
                }
            }
            b's' => Value::Str(self.string()?),
            b'o' => Value::Path(self.string()?),
            b'g' => Value::Sig(self.sig()?),
            b'v' => {
                let s = self.sig()?;
                let (inner, tail) = self.value(&s, depth + 1)?;
                if !tail.is_empty() {
                    return Err(err("variant holds more than one value"));
                }
                Value::Variant(Box::new(inner))
            }
            b'a' => {
                let len = self.u32()? as usize;
                let elem_end = complete_type_len(rest)?;
                let elem = &rest[..elem_end];
                let after = &rest[elem_end..];
                if len > 64 << 20 {
                    return Err(err("D-Bus array too large"));
                }
                if let Some(inner) = elem.strip_prefix('{').and_then(|e| e.strip_suffix('}')) {
                    self.align(8)?;
                    let end = self.p + len;
                    let kl = complete_type_len(inner)?;
                    let (ks, vs) = (&inner[..kl], &inner[kl..]);
                    let mut entries = Vec::new();
                    while self.p < end {
                        self.align(8)?;
                        let (k, _) = self.value(ks, depth + 1)?;
                        let (v, _) = self.value(vs, depth + 1)?;
                        entries.push((k, v));
                    }
                    return Ok((Value::Dict(ks.to_string(), vs.to_string(), entries), after));
                }
                self.align(align_of(elem.as_bytes()[0]))?;
                let end = self.p + len;
                let mut items = Vec::new();
                while self.p < end {
                    let (v, _) = self.value(elem, depth + 1)?;
                    items.push(v);
                }
                return Ok((Value::Array(elem.to_string(), items), after));
            }
            b'(' => {
                self.align(8)?;
                let inner_len = complete_type_len(sig)?;
                let mut inner = &sig[1..inner_len - 1];
                let mut fields = Vec::new();
                while !inner.is_empty() {
                    let (v, r) = self.value(inner, depth + 1)?;
                    fields.push(v);
                    inner = r;
                }
                return Ok((Value::Struct(fields), &sig[inner_len..]));
            }
            _ => return Err(err(format!("unsupported D-Bus type '{}'", c as char))),
        };
        Ok((v, rest))
    }
}

/// Length of the first complete type in a signature.
fn complete_type_len(sig: &str) -> io::Result<usize> {
    let b = sig.as_bytes();
    match b.first() {
        None => Err(err("empty signature")),
        Some(b'a') => Ok(1 + complete_type_len(&sig[1..])?),
        Some(b'(') if b.get(1) == Some(&b')') => Err(err("empty struct in signature")),
        Some(&open @ (b'(' | b'{')) => {
            let close = if open == b'(' { b')' } else { b'}' };
            let mut depth = 0;
            for (i, &c) in b.iter().enumerate() {
                if c == b'(' || c == b'{' {
                    depth += 1;
                } else if c == b')' || c == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        return if c == close { Ok(i + 1) } else { Err(err("unbalanced signature")) };
                    }
                }
            }
            Err(err("unbalanced signature"))
        }
        Some(_) => Ok(1),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Call = 1,
    Return = 2,
    Error = 3,
    Signal = 4,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub kind: Kind,
    pub serial: u32,
    pub reply_serial: Option<u32>,
    pub path: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub error_name: Option<String>,
    pub destination: Option<String>,
    pub sender: Option<String>,
    pub body: Vec<Value>,
}

impl Message {
    pub fn call(dest: &str, path: &str, iface: &str, member: &str, body: Vec<Value>) -> Message {
        Message {
            kind: Kind::Call,
            serial: 0,
            reply_serial: None,
            path: Some(path.into()),
            interface: Some(iface.into()),
            member: Some(member.into()),
            error_name: None,
            destination: Some(dest.into()),
            sender: None,
            body,
        }
    }

    /// The reply to `call` carrying `body`.
    pub fn reply_to(call: &Message, body: Vec<Value>) -> Message {
        Message {
            kind: Kind::Return,
            serial: 0,
            reply_serial: Some(call.serial),
            path: None,
            interface: None,
            member: None,
            error_name: None,
            destination: call.sender.clone(),
            sender: None,
            body,
        }
    }

    /// An error reply to `call`.
    pub fn error(call: &Message, name: &str, text: &str) -> Message {
        Message { kind: Kind::Error, error_name: Some(name.into()), body: vec![Value::str(text)], ..Message::reply_to(call, vec![]) }
    }

    pub fn signal(path: &str, iface: &str, member: &str, body: Vec<Value>) -> Message {
        Message { kind: Kind::Signal, destination: None, ..Message::call("", path, iface, member, body) }
    }

    fn encode(&self, serial: u32) -> Vec<u8> {
        self.encode_with(serial, None, 0)
    }

    /// Encodes with an explicit body signature (`h` where the body holds a
    /// `U32` fd index) and the number of fds that go with the message.
    fn encode_with(&self, serial: u32, signature: Option<&str>, unix_fds: u32) -> Vec<u8> {
        let mut body = Writer { b: Vec::new() };
        for v in &self.body {
            body.value(v);
        }
        let mut fields: Vec<Value> = Vec::new();
        let mut field = |code: u8, v: Value| fields.push(Value::Struct(vec![Value::Byte(code), Value::variant(v)]));
        if let Some(p) = &self.path {
            field(1, Value::Path(p.clone()));
        }
        if let Some(i) = &self.interface {
            field(2, Value::str(i.clone()));
        }
        if let Some(m) = &self.member {
            field(3, Value::str(m.clone()));
        }
        if let Some(e) = &self.error_name {
            field(4, Value::str(e.clone()));
        }
        if let Some(r) = self.reply_serial {
            field(5, Value::U32(r));
        }
        if let Some(d) = self.destination.as_ref().filter(|d| !d.is_empty()) {
            field(6, Value::str(d.clone()));
        }
        if let Some(sig) = signature.filter(|s| !s.is_empty()) {
            field(8, Value::Sig(sig.to_owned()));
        } else if !self.body.is_empty() {
            field(8, Value::Sig(self.body.iter().map(|v| v.signature()).collect()));
        }
        if unix_fds > 0 {
            field(9, Value::U32(unix_fds));
        }
        let mut w = Writer { b: vec![b'l', self.kind as u8, 0, 1] };
        w.u32(body.b.len() as u32);
        w.u32(serial);
        w.value(&Value::Array("(yv)".into(), fields));
        w.pad(8);
        w.b.extend_from_slice(&body.b);
        w.b
    }

    fn decode(b: &[u8]) -> io::Result<Message> {
        if b.first() != Some(&b'l') {
            return Err(err("big-endian D-Bus messages are not supported"));
        }
        let kind = match b[1] {
            1 => Kind::Call,
            2 => Kind::Return,
            3 => Kind::Error,
            4 => Kind::Signal,
            _ => return Err(err("unknown D-Bus message type")),
        };
        let mut r = Reader { b, p: 4 };
        let body_len = r.u32()? as usize;
        let serial = r.u32()?;
        let (fields, _) = r.value("a(yv)", 0)?;
        r.align(8)?;
        let mut m = Message { kind, serial, reply_serial: None, path: None, interface: None, member: None, error_name: None, destination: None, sender: None, body: Vec::new() };
        let mut sig = String::new();
        for f in fields.items() {
            let (Value::Byte(code), Some(v)) = (f.items().first().cloned().unwrap_or(Value::Byte(0)), f.items().get(1)) else { continue };
            let s = v.as_str().map(String::from);
            match code {
                1 => m.path = s,
                2 => m.interface = s,
                3 => m.member = s,
                4 => m.error_name = s,
                5 => m.reply_serial = v.as_u32(),
                6 => m.destination = s,
                7 => m.sender = s,
                8 => sig = s.unwrap_or_default(),
                _ => {}
            }
        }
        let body = b.get(r.p..r.p + body_len).ok_or_else(|| err("truncated D-Bus body"))?;
        let mut br = Reader { b: body, p: 0 };
        let mut rest = sig.as_str();
        while !rest.is_empty() {
            let (v, tail) = br.value(rest, 0)?;
            m.body.push(v);
            rest = tail;
        }
        Ok(m)
    }
}

/// A blocking connection to a message bus.
pub struct Connection {
    sock: UnixStream,
    serial: u32,
    inbuf: Vec<u8>,
    queue: VecDeque<Message>,
    pub unique_name: String,
    /// The bus agreed to pass Unix fds ([`Connection::open_with_fds`]).
    unix_fds: bool,
}

impl Connection {
    /// Connect to the session bus (`DBUS_SESSION_BUS_ADDRESS`).
    pub fn session() -> io::Result<Connection> {
        let addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().unwrap_or_else(|| {
            let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
            format!("unix:path={dir}/bus")
        });
        Connection::open(&addr)
    }

    pub fn open(address: &str) -> io::Result<Connection> {
        Connection::open_inner(address, false)
    }

    /// Like [`Connection::open`], and asks the bus to pass Unix fds
    /// (`NEGOTIATE_UNIX_FD`), which [`Connection::send_with_fds`] needs.
    /// Incoming fds are not received: an `h` argument reads as its index.
    pub fn open_with_fds(address: &str) -> io::Result<Connection> {
        Connection::open_inner(address, true)
    }

    fn open_inner(address: &str, unix_fds: bool) -> io::Result<Connection> {
        let mut last = err(format!("no usable D-Bus address in '{address}'"));
        for a in address.split(';') {
            let Some(params) = a.strip_prefix("unix:") else { continue };
            let get = |k: &str| params.split(',').find_map(|kv| kv.strip_prefix(k).and_then(|v| v.strip_prefix('='))).map(unescape);
            let sock = if let Some(p) = get("path") {
                UnixStream::connect(p)
            } else if let Some(name) = get("abstract") {
                use std::os::linux::net::SocketAddrExt;
                std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes()).and_then(|sa| UnixStream::connect_addr(&sa))
            } else {
                continue;
            };
            match sock {
                Ok(s) => return Connection::handshake(s, unix_fds),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn handshake(mut sock: UnixStream, want_fds: bool) -> io::Result<Connection> {
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self")?.uid();
        let hex: String = uid.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        sock.write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        let line = read_auth_line(&mut sock)?;
        if !line.starts_with(b"OK ") {
            return Err(err(format!("D-Bus refused authentication: {}", String::from_utf8_lossy(&line).trim())));
        }
        let mut unix_fds = false;
        if want_fds {
            sock.write_all(b"NEGOTIATE_UNIX_FD\r\n")?;
            unix_fds = read_auth_line(&mut sock)?.starts_with(b"AGREE_UNIX_FD");
        }
        sock.write_all(b"BEGIN\r\n")?;
        let mut c = Connection { sock, serial: 0, inbuf: Vec::new(), queue: VecDeque::new(), unique_name: String::new(), unix_fds };
        let r = c.call(Message::call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", vec![]), Duration::from_secs(5))?;
        c.unique_name = r.body.first().and_then(|v| v.as_str()).unwrap_or_default().to_string();
        Ok(c)
    }

    /// Whether the bus agreed to pass Unix fds.
    pub fn passes_fds(&self) -> bool {
        self.unix_fds
    }

    /// Sends `m` with `fds` attached (SCM_RIGHTS). `signature` is the body's
    /// signature with `h` for each fd argument, whose body value is its
    /// `U32` index into `fds`. Needs [`Connection::open_with_fds`].
    pub fn send_with_fds(&mut self, m: &Message, signature: &str, fds: &[RawFd]) -> io::Result<u32> {
        if !self.unix_fds {
            return Err(err("the bus did not agree to pass file descriptors"));
        }
        let mut rest = signature;
        let mut n = 0;
        while !rest.is_empty() {
            rest = &rest[complete_type_len(rest)?..];
            n += 1;
        }
        if n != m.body.len() {
            return Err(err("the signature does not match the body"));
        }
        self.serial += 1;
        let bytes = m.encode_with(self.serial, Some(signature), fds.len() as u32);
        let fd = self.sock.as_raw_fd();
        // The fds go with the first byte; the rest follows as plain data.
        let sent = loop {
            match super::sys::send_with_fds(fd, &bytes, fds) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let mut p = [super::sys::PollFd { fd, events: super::sys::POLLOUT, revents: 0 }];
                    super::sys::poll_fds(&mut p, 5000)?;
                }
                Err(e) => return Err(e),
            }
        };
        self.sock.write_all(&bytes[sent..])?;
        Ok(self.serial)
    }

    /// Send a message; returns its serial.
    pub fn send(&mut self, m: &Message) -> io::Result<u32> {
        self.serial += 1;
        let bytes = m.encode(self.serial);
        self.sock.write_all(&bytes)?;
        Ok(self.serial)
    }

    /// Next incoming message, waiting up to `timeout`.
    pub fn recv(&mut self, timeout: Duration) -> io::Result<Option<Message>> {
        match self.queue.pop_front() {
            Some(m) => Ok(Some(m)),
            None => self.read_message(timeout),
        }
    }

    /// The socket, for polling.
    pub fn fd(&self) -> RawFd {
        self.sock.as_raw_fd()
    }

    /// Every complete message, held ones first, after reading what the
    /// socket has without waiting.
    pub fn read_available(&mut self) -> io::Result<Vec<Message>> {
        self.sock.set_nonblocking(true)?;
        let mut buf = [0u8; 16384];
        let read = loop {
            match self.sock.read(&mut buf) {
                Ok(0) => break Err(err("D-Bus connection closed")),
                Ok(n) => self.inbuf.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e),
            }
        };
        self.sock.set_nonblocking(false)?;
        read?;
        let mut out: Vec<Message> = self.queue.drain(..).collect();
        while let Some(m) = self.parse_one()? {
            out.push(m);
        }
        Ok(out)
    }

    /// Next message from the socket, ignoring the queue.
    fn read_message(&mut self, timeout: Duration) -> io::Result<Option<Message>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(m) = self.parse_one()? {
                return Ok(Some(m));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.sock.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            let mut buf = [0u8; 16384];
            match self.sock.read(&mut buf) {
                Ok(0) => return Err(err("D-Bus connection closed")),
                Ok(n) => self.inbuf.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn parse_one(&mut self) -> io::Result<Option<Message>> {
        if self.inbuf.len() < 16 {
            return Ok(None);
        }
        let body_len = u32::from_le_bytes([self.inbuf[4], self.inbuf[5], self.inbuf[6], self.inbuf[7]]) as usize;
        let fields_len = u32::from_le_bytes([self.inbuf[12], self.inbuf[13], self.inbuf[14], self.inbuf[15]]) as usize;
        let total = (16 + fields_len).div_ceil(8) * 8 + body_len;
        if total > 128 << 20 {
            return Err(err("D-Bus message too large"));
        }
        if self.inbuf.len() < total {
            return Ok(None);
        }
        let m = Message::decode(&self.inbuf[..total]);
        self.inbuf.drain(..total);
        m.map(Some)
    }

    /// Call a method and wait for its reply. Messages that arrive in the
    /// meantime are kept for `recv`.
    pub fn call(&mut self, m: Message, timeout: Duration) -> io::Result<Message> {
        let serial = self.send(&m)?;
        let deadline = Instant::now() + timeout;
        let mut held = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(r) = self.read_message(left)? else {
                break Err(err(format!("no reply to {}", m.member.as_deref().unwrap_or("call"))));
            };
            if r.reply_serial == Some(serial) {
                break match r.kind {
                    Kind::Error => {
                        let detail = r.body.first().and_then(|v| v.as_str()).unwrap_or("");
                        Err(err(format!("{}: {detail}", r.error_name.as_deref().unwrap_or("D-Bus error"))))
                    }
                    _ => Ok(r),
                };
            }
            held.push(r);
        };
        self.queue.extend(held);
        result
    }

    /// Subscribe to signals matching a rule, e.g. `type='signal',path='/x'`.
    pub fn add_match(&mut self, rule: &str) -> io::Result<()> {
        self.call(Message::call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch", vec![Value::str(rule)]), Duration::from_secs(5))?;
        Ok(())
    }

    /// Wait for a signal on `path` named `member`.
    pub fn wait_signal(&mut self, path: &str, member: &str, timeout: Duration) -> io::Result<Option<Message>> {
        let is_it = |m: &Message| m.kind == Kind::Signal && m.path.as_deref() == Some(path) && m.member.as_deref() == Some(member);
        if let Some(i) = self.queue.iter().position(is_it) {
            return Ok(self.queue.remove(i));
        }
        let deadline = Instant::now() + timeout;
        let mut held = Vec::new();
        let found = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.read_message(left)? {
                None => break None,
                Some(m) if is_it(&m) => break Some(m),
                Some(m) => held.push(m),
            }
        };
        self.queue.extend(held);
        Ok(found)
    }
}

/// Undo D-Bus address escaping (`%xx`).
/// One line of the SASL exchange, ending in CRLF.
fn read_auth_line(sock: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        if sock.read(&mut byte)? == 0 || line.len() > 512 {
            return Err(err("D-Bus authentication failed"));
        }
        line.push(byte[0]);
    }
    Ok(line)
}

fn unescape(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode(s)).into_owned()
}

/// Decode `%xx` escapes (D-Bus addresses, `file://` URIs). Invalid escapes
/// are kept as written.
pub(crate) fn percent_decode(s: &str) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if let (b'%', Some(Some(hi)), Some(Some(lo))) = (b[i], b.get(i + 1).map(|&c| hex(c)), b.get(i + 2).map(|&c| hex(c))) {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_lengths() {
        assert_eq!(complete_type_len("a{sv}i").unwrap(), 5);
        assert_eq!(complete_type_len("(ia(us))s").unwrap(), 8);
        assert_eq!(complete_type_len("aas").unwrap(), 3);
        assert!(complete_type_len("(ii").is_err());
    }

    #[test]
    fn message_round_trip() {
        let body = vec![
            Value::str("héllo"),
            Value::U32(7),
            Value::Array("s".into(), vec![Value::str("a"), Value::str("bc")]),
            Value::dict_sv(vec![("modal", Value::Bool(true)), ("n", Value::F64(1.5))]),
            Value::Struct(vec![Value::Byte(3), Value::I64(-9), Value::Array("(us)".into(), vec![])]),
            Value::Array("y".into(), b"/tmp\0".iter().map(|b| Value::Byte(*b)).collect()),
        ];
        let m = Message::call("org.x", "/a/b", "org.x.I", "M", body.clone());
        let bytes = m.encode(42);
        let d = Message::decode(&bytes).unwrap();
        assert_eq!(d.serial, 42);
        assert_eq!(d.member.as_deref(), Some("M"));
        assert_eq!(d.path.as_deref(), Some("/a/b"));
        assert_eq!(d.body, body);
        assert_eq!(d.body[3].get("modal"), Some(&Value::Bool(true)));
    }

    #[test]
    fn reply_carries_an_fd() {
        use std::os::fd::AsRawFd;
        let (a, b) = UnixStream::pair().unwrap();
        let mut c = Connection { sock: a, serial: 0, inbuf: Vec::new(), queue: VecDeque::new(), unique_name: String::new(), unix_fds: false };
        let call = Message { serial: 5, sender: Some(":1.9".into()), ..Message::call("x", "/", "i", "M", vec![]) };
        let reply = Message::reply_to(&call, vec![Value::U32(0)]);
        let file = std::fs::File::open("/proc/self/stat").unwrap();
        // Without the bus's agreement nothing is sent.
        assert!(c.send_with_fds(&reply, "h", &[file.as_raw_fd()]).is_err());
        c.unix_fds = true;
        assert!(c.send_with_fds(&reply, "hu", &[file.as_raw_fd()]).is_err());
        c.send_with_fds(&reply, "h", &[file.as_raw_fd()]).unwrap();
        let mut buf = vec![0u8; 4096];
        let mut fds = Vec::new();
        let n = super::super::sys::recv_with_fds(b.as_raw_fd(), &mut buf, &mut fds).unwrap();
        let d = Message::decode(&buf[..n]).unwrap();
        assert_eq!(d.reply_serial, Some(5));
        assert_eq!(d.body, vec![Value::U32(0)]);
        assert_eq!(fds.len(), 1);
        // The header names the body `h` and one fd (field 9, UNIX_FDS).
        let (fields, _) = Reader { b: &buf[..n], p: 12 }.value("a(yv)", 0).unwrap();
        let field = |code: u8| fields.items().iter().find(|f| f.items().first() == Some(&Value::Byte(code))).and_then(|f| f.items().get(1).cloned());
        assert_eq!(field(8), Some(Value::Variant(Box::new(Value::Sig("h".into())))));
        assert_eq!(field(9), Some(Value::Variant(Box::new(Value::U32(1)))));
    }

    #[test]
    fn rejects_truncated() {
        let m = Message::call("org.x", "/a", "org.x.I", "M", vec![Value::str("x")]);
        let bytes = m.encode(1);
        for cut in [10, 20, bytes.len() - 1] {
            assert!(Message::decode(&bytes[..cut]).is_err());
        }
    }

    #[test]
    fn address_unescape() {
        assert_eq!(unescape("/run/user/1000/bus"), "/run/user/1000/bus");
        assert_eq!(unescape("/tmp/a%20b"), "/tmp/a b");
        assert_eq!(unescape("%aé%zz%4"), "%aé%zz%4");
    }

    #[test]
    fn rejects_empty_struct_arrays() {
        // A peer could otherwise send `a()` and loop the reader forever.
        let mut b = vec![b'l', 2, 0, 1, 8, 0, 0, 0, 1, 0, 0, 0];
        let mut w = Writer { b: Vec::new() };
        w.value(&Value::Array("(yv)".into(), vec![Value::Struct(vec![Value::Byte(8), Value::variant(Value::Sig("a()".into()))])]));
        b.extend_from_slice(&w.b);
        while b.len() % 8 != 0 {
            b.push(0);
        }
        b.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(Message::decode(&b).is_err());
    }
}
