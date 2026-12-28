//! Screen-reader support on Linux: an AT-SPI2 bridge.
//!
//! A thread connects to the accessibility bus (its address comes from
//! `org.a11y.Bus` on the session bus), registers the app with the AT-SPI
//! registry and serves each window's [`AccessTree`] through AT-SPI's D-Bus
//! interfaces: Accessible, Application, Component, Action, Value and Text.
//! The UI thread sends a fresh tree after it paints; the thread compares it
//! with the last one and emits the events screen readers follow (focus,
//! names, states, values, text and caret). Requests from assistive
//! technology (press, focus, set a value, move the caret) go back to the UI
//! thread as [`AccessAction`]s.
//!
//! Most sessions have the bus and no assistive technology on it, so the
//! trees are asked for only while a client has registered for events with
//! the registry (as GTK does) or has called the app in the last half
//! minute. The first call after that waits for the UI thread's trees.
//!
//! Signatures follow at-spi2-core 2.60 as GTK serves them; role and state
//! numbers are libatspi's. `NO_AT_BRIDGE=1` turns the bridge off, as it
//! does for GTK and Qt.

use super::dbus::{Connection, Kind, Message, Value};
use super::sys::{self, POLLIN, PollFd};
use crate::geom::{Point, Rect};
use crate::platform::{Handle, Waker};
use crate::ui::WidgetId;
use crate::ui::access::{Access, AccessAction, AccessTree, Role, TextState, TextUnit as Unit, text_unit};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const NULL: &str = "/org/a11y/atspi/null";
/// Windows are `…/w<handle>`, their nodes `…/w<handle>_<widget id in
/// hex>_<role>`. Clients cache an object's role and interfaces, so a widget
/// that changes role at the same place in the tree is a new object.
const PREFIX: &str = "/org/a11y/atspi/accessible/w";
const CACHE: &str = "/org/a11y/atspi/cache";

const REGISTRY: &str = "org.a11y.atspi.Registry";
/// How long after a client's last call the trees are kept up to date.
const CALLED: Duration = Duration::from_secs(30);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const APPLICATION: &str = "org.a11y.atspi.Application";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const VALUE: &str = "org.a11y.atspi.Value";
const TEXT: &str = "org.a11y.atspi.Text";

/// Properties each interface serves (for `GetAll`).
const PROPERTIES: &[(&str, &[&str])] = &[
    (ACCESSIBLE, &["Name", "Description", "Parent", "ChildCount", "Locale", "AccessibleId", "HelpText"]),
    (APPLICATION, &["ToolkitName", "Version", "ToolkitVersion", "AtspiVersion", "Id"]),
    (ACTION, &["NActions"]),
    (VALUE, &["MinimumValue", "MaximumValue", "MinimumIncrement", "CurrentValue", "Text"]),
    (TEXT, &["CharacterCount", "CaretOffset"]),
];

// AtspiStateType bits.
const ACTIVE: u32 = 1;
const BUSY: u32 = 3;
const CHECKED: u32 = 4;
const EDITABLE: u32 = 7;
const ENABLED: u32 = 8;
const FOCUSABLE: u32 = 11;
const FOCUSED: u32 = 12;
const HORIZONTAL: u32 = 14;
const MULTI_LINE: u32 = 17;
const RESIZABLE: u32 = 21;
const SENSITIVE: u32 = 24;
const SHOWING: u32 = 25;
const SINGLE_LINE: u32 = 26;
const VISIBLE: u32 = 30;
const INDETERMINATE: u32 = 32;
const SELECTABLE_TEXT: u32 = 38;
const CHECKABLE: u32 = 41;
const READ_ONLY: u32 = 43;

// AtspiRole numbers.
const ROLE_APPLICATION: u32 = 75;
const ROLE_FRAME: u32 = 23;

type Act = (Handle, WidgetId, AccessAction);

/// The UI thread's side of the bridge.
pub struct Bridge {
    shared: Arc<Mutex<Shared>>,
    wake: File,
    /// [`Backend::access_session`](crate::platform::Backend::access_session).
    session: Arc<AtomicU32>,
}

#[derive(Default)]
struct Shared {
    /// Latest tree per window; `None` when the window closed.
    updates: Vec<(Handle, Option<AccessTree>)>,
    actions: Vec<Act>,
}

fn lock(m: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Bridge {
    /// Start the bridge thread (unless `NO_AT_BRIDGE=1`). It connects in
    /// the background and calls `waker` when it wants the windows' trees
    /// and when an action arrives. Without an accessibility bus it ends
    /// quietly.
    pub fn start(waker: Waker) -> Option<Bridge> {
        if std::env::var_os("NO_AT_BRIDGE").is_some_and(|v| v == "1") {
            return None;
        }
        let (r, w) = sys::pipe().ok()?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let session = Arc::new(AtomicU32::new(0));
        let mut link = Link { shared: shared.clone(), wake: File::from(r), session: session.clone(), waker, sessions: 0 };
        std::thread::Builder::new()
            .name("wisp-atspi".into())
            .spawn(move || {
                if let Ok((bus, st)) = register() {
                    if let Err(e) = run(bus, st, &mut link) {
                        eprintln!("wisp: accessibility bridge stopped: {e}");
                    }
                }
                link.session.store(0, Ordering::Relaxed);
            })
            .ok()?;
        Some(Bridge { shared, wake: File::from(w), session })
    }

    pub fn session(&self) -> u32 {
        self.session.load(Ordering::Relaxed)
    }

    /// What assistive technology should now see of some windows (`None`
    /// once one is closed).
    pub fn update(&self, trees: impl IntoIterator<Item = (Handle, Option<AccessTree>)>) {
        if self.session() == 0 {
            return;
        }
        let mut s = lock(&self.shared);
        for (w, tree) in trees {
            s.updates.retain(|u| u.0 != w);
            s.updates.push((w, tree));
        }
        drop(s);
        let _ = (&self.wake).write(&[1]);
    }

    /// Requests that arrived since the last call.
    pub fn take_actions(&self) -> Vec<Act> {
        std::mem::take(&mut lock(&self.shared).actions)
    }
}

/// The bridge thread's side.
struct Link {
    shared: Arc<Mutex<Shared>>,
    wake: File,
    session: Arc<AtomicU32>,
    waker: Waker,
    /// Sessions so far.
    sessions: u32,
}

impl Link {
    /// Asks the UI thread for every window's tree, now and as they change.
    fn begin(&mut self, st: &mut State) -> io::Result<()> {
        st.wins.clear();
        // Whatever the last session's end left unread.
        if self.trees_wait(0)? {
            let _ = self.wake.read(&mut [0u8; 256])?;
        }
        lock(&self.shared).updates.clear();
        self.sessions += 1;
        self.session.store(self.sessions, Ordering::Relaxed);
        (self.waker)();
        Ok(())
    }

    /// Waits up to `ms` for the UI thread to send trees.
    fn trees_wait(&self, ms: i32) -> io::Result<bool> {
        Ok(sys::poll_fds(&mut [PollFd { fd: self.wake.as_raw_fd(), events: POLLIN, revents: 0 }], ms)? > 0)
    }

    fn end(&mut self, st: &mut State) {
        self.session.store(0, Ordering::Relaxed);
        st.wins.clear();
    }

    /// Takes the trees the UI thread sent (after `wake` became readable)
    /// and sends the events they make.
    fn receive(&mut self, st: &mut State, bus: &mut Connection) -> io::Result<()> {
        let mut buf = [0u8; 256];
        let _ = self.wake.read(&mut buf)?;
        let updates = std::mem::take(&mut lock(&self.shared).updates);
        for (h, tree) in updates {
            for m in st.apply(h, tree) {
                bus.send(&m)?;
            }
        }
        Ok(())
    }
}

/// Whether a client has registered for events. If the registry does not
/// say, assume so.
fn listeners(bus: &mut Connection) -> bool {
    let m = Message::call(REGISTRY, "/org/a11y/atspi/registry", REGISTRY, "GetRegisteredEvents", vec![]);
    match bus.call(m, Duration::from_secs(5)) {
        Ok(r) => r.body.first().is_none_or(|v| !v.items().is_empty()),
        Err(_) => true,
    }
}

/// Connects to the accessibility bus and registers the app.
fn register() -> io::Result<(Connection, State)> {
    let address = {
        let mut session = Connection::session()?;
        let r = session.call(Message::call("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", vec![]), Duration::from_secs(10))?;
        r.body.first().and_then(|v| v.as_str()).map(String::from).ok_or_else(|| io::Error::other("no accessibility bus address"))?
    };
    let mut bus = Connection::open(&address)?;
    let mut st = State::new(bus.unique_name.clone());
    let r = bus.call(Message::call(REGISTRY, ROOT, "org.a11y.atspi.Socket", "Embed", vec![st.reference(ROOT)]), Duration::from_secs(5))?;
    st.registry = r.sender.unwrap_or_default();
    if let Some(desktop) = r.body.into_iter().next() {
        st.desktop = desktop;
    }
    for member in ["EventListenerRegistered", "EventListenerDeregistered"] {
        bus.add_match(&format!("type='signal',interface='{REGISTRY}',member='{member}'"))?;
    }
    Ok((bus, st))
}

/// The bridge thread, registered: serve calls and send events.
fn run(mut bus: Connection, mut st: State, link: &mut Link) -> io::Result<()> {
    let mut listening = listeners(&mut bus);
    let mut called: Option<Instant> = None;
    let mut on = false;
    // Calls that arrived while registering (the registry sets our id).
    let mut incoming = bus.read_available()?;
    loop {
        let mut changed = false;
        for m in incoming.drain(..) {
            changed |= m.kind == Kind::Signal && m.interface.as_deref() == Some(REGISTRY);
            if st.is_client_call(&m) {
                called = Some(Instant::now());
                if !on {
                    on = true;
                    link.begin(&mut st)?;
                    if link.trees_wait(1000)? {
                        link.receive(&mut st, &mut bus)?;
                    }
                }
            }
            let (reply, act) = st.handle(&m);
            if let Some(r) = reply {
                bus.send(&r)?;
            }
            if let Some(a) = act {
                lock(&link.shared).actions.push(a);
                (link.waker)();
            }
        }
        if changed {
            listening = listeners(&mut bus);
        }
        let left = called.and_then(|t| CALLED.checked_sub(t.elapsed()));
        let want = listening || left.is_some();
        if want != on {
            on = want;
            if on {
                link.begin(&mut st)?;
            } else {
                link.end(&mut st);
            }
        }
        // `listeners` may have held back messages for us.
        incoming = if changed { bus.read_available()? } else { Vec::new() };
        if !incoming.is_empty() {
            continue;
        }
        let timeout = left.filter(|_| !listening).map_or(-1, sys::timeout_ms);
        let mut p = [PollFd { fd: bus.fd(), events: POLLIN, revents: 0 }, PollFd { fd: link.wake.as_raw_fd(), events: POLLIN, revents: 0 }];
        sys::poll_fds(&mut p, timeout)?;
        if p[1].revents != 0 {
            link.receive(&mut st, &mut bus)?;
        }
        if p[0].revents != 0 {
            incoming = bus.read_available()?;
        }
    }
}

/// An object the bridge serves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Obj {
    /// The application.
    Root,
    /// A window, by index.
    Frame(usize),
    /// A node of window `.0`.
    Node(usize, WidgetId),
}

struct State {
    me: String,
    /// The registry's unique name.
    registry: String,
    /// The registry's desktop object, our parent.
    desktop: Value,
    app: String,
    /// Set by the registry.
    id: i32,
    wins: Vec<(Handle, AccessTree)>,
}

impl State {
    fn new(me: String) -> State {
        let app = std::env::args_os().next().and_then(|a| std::path::Path::new(&a).file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "wisp".into());
        let desktop = Value::Struct(vec![Value::str("org.a11y.atspi.Registry"), Value::Path(ROOT.into())]);
        State { me, registry: String::new(), desktop, app, id: 0, wins: Vec::new() }
    }

    fn reference(&self, path: &str) -> Value {
        Value::Struct(vec![Value::str(self.me.clone()), Value::Path(path.into())])
    }

    fn path(&self, o: Obj) -> String {
        match o {
            Obj::Root => ROOT.into(),
            Obj::Frame(i) => format!("{PREFIX}{}", self.wins[i].0),
            Obj::Node(i, id) => node_path(self.wins[i].0, &self.wins[i].1, id),
        }
    }

    fn obj_ref(&self, o: Obj) -> Value {
        self.reference(&self.path(o))
    }

    fn parse(&self, path: &str) -> Option<Obj> {
        if path == ROOT {
            return Some(Obj::Root);
        }
        let mut parts = path.strip_prefix(PREFIX)?.split('_');
        let h: Handle = parts.next()?.parse().ok()?;
        let i = self.wins.iter().position(|w| w.0 == h)?;
        let Some(id) = parts.next() else { return Some(Obj::Frame(i)) };
        let id = u64::from_str_radix(id, 16).ok()?;
        let role: u32 = parts.next()?.parse().ok()?;
        let n = self.wins[i].1.nodes.get(&id)?;
        (role_code(&n.access) == role && parts.next().is_none()).then_some(Obj::Node(i, id))
    }

    fn access(&self, o: Obj) -> Option<&Access> {
        match o {
            Obj::Node(i, id) => Some(&self.wins[i].1.nodes[&id].access),
            _ => None,
        }
    }

    fn parent(&self, o: Obj) -> Value {
        match o {
            Obj::Root => self.desktop.clone(),
            Obj::Frame(_) => self.reference(ROOT),
            Obj::Node(i, id) => match self.wins[i].1.nodes[&id].parent {
                Some(p) => self.obj_ref(Obj::Node(i, p)),
                None => self.obj_ref(Obj::Frame(i)),
            },
        }
    }

    fn children(&self, o: Obj) -> Vec<Obj> {
        match o {
            Obj::Root => (0..self.wins.len()).map(Obj::Frame).collect(),
            Obj::Frame(i) => self.wins[i].1.children.iter().map(|&c| Obj::Node(i, c)).collect(),
            Obj::Node(i, id) => self.wins[i].1.nodes[&id].children.iter().map(|&c| Obj::Node(i, c)).collect(),
        }
    }

    fn index_in_parent(&self, o: Obj) -> i32 {
        match o {
            Obj::Root => -1,
            Obj::Frame(i) => i as i32,
            Obj::Node(i, id) => {
                let t = &self.wins[i].1;
                let siblings = match t.nodes[&id].parent {
                    Some(p) => &t.nodes[&p].children,
                    None => &t.children,
                };
                siblings.iter().position(|&c| c == id).map_or(-1, |k| k as i32)
            }
        }
    }

    fn role(&self, o: Obj) -> u32 {
        match o {
            Obj::Root => ROLE_APPLICATION,
            Obj::Frame(_) => ROLE_FRAME,
            Obj::Node(..) => role_code(self.access(o).expect("node")),
        }
    }

    fn name(&self, o: Obj) -> String {
        match o {
            Obj::Root => self.app.clone(),
            Obj::Frame(i) => self.wins[i].1.title.clone(),
            Obj::Node(..) => self.access(o).expect("node").name.clone(),
        }
    }

    fn states(&self, o: Obj) -> [u32; 2] {
        let mut s = 0u64;
        let mut set = |b: u32| s |= 1 << b;
        match o {
            Obj::Root => {}
            Obj::Frame(i) => {
                for b in [ENABLED, SENSITIVE, VISIBLE, SHOWING, RESIZABLE] {
                    set(b);
                }
                if self.wins[i].1.active {
                    set(ACTIVE);
                }
            }
            Obj::Node(i, id) => {
                let t = &self.wins[i].1;
                let n = &t.nodes[&id];
                let a = &n.access;
                if !a.disabled {
                    set(ENABLED);
                    set(SENSITIVE);
                    if n.focusable {
                        set(FOCUSABLE);
                    }
                }
                set(VISIBLE);
                let window = Rect::from_origin_size(Point::ZERO, t.size);
                if n.bounds.w > 0.0 && n.bounds.h > 0.0 && n.bounds.intersects(&window) {
                    set(SHOWING);
                }
                if t.active && t.focus == Some(id) {
                    set(FOCUSED);
                }
                if let Some(c) = a.checked {
                    set(CHECKABLE);
                    if c {
                        set(CHECKED);
                    }
                }
                if matches!(a.role, Role::Slider | Role::ProgressBar) {
                    set(HORIZONTAL);
                }
                if a.role == Role::ProgressBar && a.value.is_none() {
                    set(INDETERMINATE);
                    set(BUSY);
                }
                if let Some(t) = &a.text {
                    set(SELECTABLE_TEXT);
                    set(if t.multiline { MULTI_LINE } else { SINGLE_LINE });
                    set(if t.editable { EDITABLE } else { READ_ONLY });
                }
            }
        }
        [s as u32, (s >> 32) as u32]
    }

    fn interfaces(&self, o: Obj) -> Vec<&'static str> {
        match o {
            Obj::Root => vec![ACCESSIBLE, APPLICATION],
            Obj::Frame(_) => vec![ACCESSIBLE, COMPONENT],
            Obj::Node(..) => {
                let a = self.access(o).expect("node");
                let mut v = vec![ACCESSIBLE, COMPONENT];
                if clickable(a.role) {
                    v.push(ACTION);
                }
                if a.value.is_some() {
                    v.push(VALUE);
                }
                if text_of(a).is_some() {
                    v.push(TEXT);
                }
                v
            }
        }
    }

    fn property(&self, o: Obj, iface: &str, name: &str) -> Option<Value> {
        let a = self.access(o);
        Some(match (iface, name) {
            (ACCESSIBLE, "Name") => Value::str(self.name(o)),
            (ACCESSIBLE, "Description") => Value::str(a.map(|a| a.description.clone()).unwrap_or_default()),
            (ACCESSIBLE, "Parent") => self.parent(o),
            (ACCESSIBLE, "ChildCount") => Value::I32(self.children(o).len() as i32),
            (ACCESSIBLE, "Locale") => Value::str(locale()),
            (ACCESSIBLE, "AccessibleId" | "HelpText") => Value::str(""),
            (APPLICATION, _) if o == Obj::Root => match name {
                "ToolkitName" => Value::str("wisp"),
                "Version" | "ToolkitVersion" => Value::str(env!("CARGO_PKG_VERSION")),
                "AtspiVersion" => Value::str("2.1"),
                "Id" => Value::I32(self.id),
                _ => return None,
            },
            (ACTION, "NActions") if a.is_some_and(|a| clickable(a.role)) => Value::I32(1),
            (VALUE, _) => {
                let r = a?.value?;
                match name {
                    "MinimumValue" => Value::F64(r.min),
                    "MaximumValue" => Value::F64(r.max),
                    "MinimumIncrement" => Value::F64(r.step),
                    "CurrentValue" => Value::F64(r.value),
                    "Text" => Value::str(""),
                    _ => return None,
                }
            }
            (TEXT, _) => {
                let t = text_of(a?)?;
                match name {
                    "CharacterCount" => Value::I32(t.text.chars().count() as i32),
                    "CaretOffset" => Value::I32(t.caret as i32),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// Whether `m` is assistive technology asking about the app: not the
    /// registry's own calls, nor the pings it and the bus send.
    fn is_client_call(&self, m: &Message) -> bool {
        m.kind == Kind::Call && m.interface.as_deref() != Some("org.freedesktop.DBus.Peer") && m.sender.as_deref() != Some(&self.registry)
    }

    /// Answer a call: the reply (or error), and an action for the UI thread.
    fn handle(&mut self, m: &Message) -> (Option<Message>, Option<Act>) {
        if m.kind != Kind::Call {
            return (None, None);
        }
        let (path, iface, member) = (m.path.as_deref().unwrap_or(""), m.interface.as_deref().unwrap_or(""), m.member.as_deref().unwrap_or(""));
        // An empty cache: clients ask for each object as they need it.
        if (path, iface, member) == (CACHE, "org.a11y.atspi.Cache", "GetItems") {
            return (Some(Message::reply_to(m, vec![Value::Array("((so)(so)(so)iiassusau)".into(), vec![])])), None);
        }
        // The registry pings apps (at `/`) and drops those that do not answer.
        if iface == "org.freedesktop.DBus.Peer" {
            let body = match member {
                "Ping" => vec![],
                _ => vec![Value::str(std::fs::read_to_string("/etc/machine-id").unwrap_or_default().trim())],
            };
            return (Some(Message::reply_to(m, body)), None);
        }
        let Some(o) = self.parse(path) else {
            return (Some(Message::error(m, "org.freedesktop.DBus.Error.UnknownObject", &format!("no object at {path}"))), None);
        };
        let mut act = None;
        let body = match iface {
            "org.freedesktop.DBus.Properties" => self.properties(o, member, &m.body, &mut act),
            ACCESSIBLE => self.accessible(o, member, &m.body),
            // GetApplicationBusAddress is left unknown, so clients stay on the bus.
            APPLICATION if o == Obj::Root && member == "GetLocale" => Some(vec![Value::str(locale())]),
            COMPONENT => self.component(o, member, &m.body, &mut act),
            ACTION => self.action(o, member, &m.body, &mut act),
            TEXT => self.text(o, member, &m.body, &mut act),
            _ => None,
        };
        let reply = match body {
            Some(b) => Message::reply_to(m, b),
            None => Message::error(m, "org.freedesktop.DBus.Error.UnknownMethod", &format!("no method {iface}.{member} on {path}")),
        };
        (Some(reply), act)
    }

    fn properties(&mut self, o: Obj, member: &str, body: &[Value], act: &mut Option<Act>) -> Option<Vec<Value>> {
        let iface = body.first()?.as_str()?;
        match member {
            "Get" => self.property(o, iface, body.get(1)?.as_str()?).map(|v| vec![Value::variant(v)]),
            "GetAll" => {
                let names = PROPERTIES.iter().find(|p| p.0 == iface).map_or(&[][..], |p| p.1);
                let entries = names.iter().filter_map(|n| self.property(o, iface, n).map(|v| (Value::str(*n), Value::variant(v)))).collect();
                Some(vec![Value::Dict("s".into(), "v".into(), entries)])
            }
            "Set" => {
                let (name, v) = (body.get(1)?.as_str()?, body.get(2));
                match (o, iface, name) {
                    (Obj::Root, APPLICATION, "Id") => self.id = int(v),
                    (Obj::Node(i, id), VALUE, "CurrentValue") if self.access(o)?.value.is_some() => *act = Some((self.wins[i].0, id, AccessAction::SetValue(float(v)))),
                    _ => return None,
                }
                Some(vec![])
            }
            _ => None,
        }
    }

    fn accessible(&self, o: Obj, member: &str, body: &[Value]) -> Option<Vec<Value>> {
        let refs = |v: Vec<Obj>| Value::Array("(so)".into(), v.into_iter().map(|c| self.obj_ref(c)).collect());
        Some(vec![match member {
            "GetChildAtIndex" => {
                let k = int(body.first());
                self.children(o).get(usize::try_from(k).unwrap_or(usize::MAX)).map_or_else(|| self.reference(NULL), |c| self.obj_ref(*c))
            }
            "GetChildren" => refs(self.children(o)),
            "GetIndexInParent" => Value::I32(self.index_in_parent(o)),
            "GetRelationSet" => Value::Array("(ua(so))".into(), vec![]),
            "GetRole" => Value::U32(self.role(o)),
            "GetRoleName" | "GetLocalizedRoleName" => Value::str(role_name(self.role(o))),
            "GetState" => Value::Array("u".into(), self.states(o).iter().map(|&s| Value::U32(s)).collect()),
            "GetAttributes" => {
                let mut attrs = vec![(Value::str("toolkit"), Value::str("wisp"))];
                if let Some(t) = self.access(o).and_then(|a| a.text.as_ref()).filter(|t| !t.placeholder.is_empty()) {
                    attrs.push((Value::str("placeholder-text"), Value::str(t.placeholder.clone())));
                }
                Value::Dict("s".into(), "s".into(), attrs)
            }
            "GetApplication" => self.reference(ROOT),
            "GetInterfaces" => Value::Array("s".into(), self.interfaces(o).into_iter().map(Value::str).collect()),
            _ => return None,
        }])
    }

    /// Bounds of a window or node, and the origin of its parent.
    fn bounds(&self, o: Obj) -> Option<(Rect, Point)> {
        match o {
            Obj::Root => None,
            Obj::Frame(i) => Some((Rect::from_origin_size(Point::ZERO, self.wins[i].1.size), Point::ZERO)),
            Obj::Node(i, id) => {
                let t = &self.wins[i].1;
                let n = &t.nodes[&id];
                Some((n.bounds, n.parent.map_or(Point::ZERO, |p| t.nodes[&p].bounds.origin())))
            }
        }
    }

    fn component(&self, o: Obj, member: &str, body: &[Value], act: &mut Option<Act>) -> Option<Vec<Value>> {
        let (r, parent) = self.bounds(o)?;
        // Screen and window coordinates are the same: Wayland does not tell
        // a client where its window is. Coordinate type 2 is the parent's.
        let origin = |k: usize| if int(body.get(k)) == 2 { parent } else { Point::ZERO };
        let rect = |o: Point| [r.x - o.x, r.y - o.y, r.w, r.h].map(|v| Value::I32(v.round() as i32));
        let point = |o: Point| Point::new(int(body.first()) as f32 + o.x, int(body.get(1)) as f32 + o.y);
        Some(match member {
            "GetExtents" => vec![Value::Struct(rect(origin(0)).to_vec())],
            "GetPosition" => rect(origin(0))[..2].to_vec(),
            "GetSize" => rect(Point::ZERO)[2..].to_vec(),
            "Contains" => vec![Value::Bool(r.contains(point(origin(2))))],
            "GetAccessibleAtPoint" => {
                let p = point(origin(2));
                let found = match o {
                    Obj::Frame(i) | Obj::Node(i, _) => {
                        let t = &self.wins[i].1;
                        let start = match o {
                            Obj::Node(_, id) => &t.nodes[&id].children,
                            _ => &t.children,
                        };
                        t.node_at_below(start, p).map(|id| Obj::Node(i, id))
                    }
                    Obj::Root => None,
                };
                vec![found.map_or_else(|| self.reference(NULL), |f| self.obj_ref(f))]
            }
            "GetLayer" => vec![Value::U32(if matches!(o, Obj::Frame(_)) { 7 } else { 3 })],
            "GetMDIZOrder" => vec![Value::I16(0)],
            "GrabFocus" => {
                let ok = match o {
                    Obj::Node(i, id) if self.wins[i].1.nodes[&id].focusable => {
                        *act = Some((self.wins[i].0, id, AccessAction::Focus));
                        true
                    }
                    _ => false,
                };
                vec![Value::Bool(ok)]
            }
            "GetAlpha" => vec![Value::F64(1.0)],
            "ScrollTo" | "ScrollToPoint" | "SetExtents" | "SetPosition" | "SetSize" => vec![Value::Bool(false)],
            _ => return None,
        })
    }

    fn action(&self, o: Obj, member: &str, body: &[Value], act: &mut Option<Act>) -> Option<Vec<Value>> {
        let Obj::Node(i, id) = o else { return None };
        let a = self.access(o)?;
        if !clickable(a.role) {
            return None;
        }
        Some(vec![match member {
            "GetName" => Value::str("click"),
            "GetLocalizedName" => Value::str("Click"),
            "GetDescription" | "GetKeyBinding" => Value::str(""),
            "GetActions" => Value::Array("(sss)".into(), vec![Value::Struct(vec![Value::str("Click"), Value::str(""), Value::str("")])]),
            "DoAction" => {
                let ok = int(body.first()) == 0 && !a.disabled;
                if ok {
                    *act = Some((self.wins[i].0, id, AccessAction::Click));
                }
                Value::Bool(ok)
            }
            _ => return None,
        }])
    }

    fn text(&self, o: Obj, member: &str, body: &[Value], act: &mut Option<Act>) -> Option<Vec<Value>> {
        let Obj::Node(i, id) = o else { return None };
        let a = self.access(o)?;
        let t = text_of(a)?;
        let chars: Vec<char> = t.text.chars().collect();
        let len = chars.len() as i32;
        let sub = |s: i32, e: i32| -> Value {
            let s = s.clamp(0, len) as usize;
            let e = if e < 0 { len } else { e.min(len) } as usize;
            Value::str(chars[s..e.max(s)].iter().collect::<String>())
        };
        let arg = |k: usize| int(body.get(k));
        let (lo, hi) = (t.caret.min(t.anchor) as i32, t.caret.max(t.anchor) as i32);
        let mut select = |anchor: i32, caret: i32| {
            let ok = a.role == Role::TextInput;
            if ok {
                *act = Some((self.wins[i].0, id, AccessAction::SetSelection { anchor: anchor.clamp(0, len) as usize, caret: caret.clamp(0, len) as usize }));
            }
            vec![Value::Bool(ok)]
        };
        let no_attrs = || Value::Dict("s".into(), "s".into(), vec![]);
        Some(match member {
            "GetText" => vec![sub(arg(0), arg(1))],
            "GetCharacterAtOffset" => vec![Value::I32(if (0..len).contains(&arg(0)) { chars[arg(0) as usize] as i32 } else { 0 })],
            "GetStringAtOffset" => {
                let (s, e) = unit(&chars, &t.line_starts, granularity(int(body.get(1)) as u32), arg(0));
                vec![sub(s, e), Value::I32(s), Value::I32(e)]
            }
            "GetTextAtOffset" | "GetTextBeforeOffset" | "GetTextAfterOffset" => {
                let g = boundary(int(body.get(1)) as u32);
                let (mut s, mut e) = unit(&chars, &t.line_starts, g, arg(0));
                if member == "GetTextBeforeOffset" {
                    (s, e) = if s > 0 { unit(&chars, &t.line_starts, g, s - 1) } else { (0, 0) };
                } else if member == "GetTextAfterOffset" {
                    (s, e) = if e < len { unit(&chars, &t.line_starts, g, e) } else { (len, len) };
                }
                vec![sub(s, e), Value::I32(s), Value::I32(e)]
            }
            "GetNSelections" => vec![Value::I32((lo < hi) as i32)],
            "GetSelection" if lo < hi && arg(0) == 0 => vec![Value::I32(lo), Value::I32(hi)],
            "GetSelection" => vec![Value::I32(0), Value::I32(0)],
            "SetCaretOffset" => select(arg(0), arg(0)),
            "AddSelection" => select(arg(0), arg(1)),
            "SetSelection" if arg(0) == 0 => select(arg(1), arg(2)),
            "SetSelection" => vec![Value::Bool(false)],
            "RemoveSelection" => select(t.caret as i32, t.caret as i32),
            "GetAttributes" | "GetAttributeRun" => vec![no_attrs(), Value::I32(0), Value::I32(len)],
            "GetDefaultAttributes" | "GetDefaultAttributeSet" => vec![no_attrs()],
            "GetAttributeValue" => vec![Value::str("")],
            // Approximated by the whole node: glyph positions are not in the tree.
            "GetCharacterExtents" | "GetRangeExtents" => {
                let (r, parent) = self.bounds(o)?;
                let k = if member == "GetCharacterExtents" { 1 } else { 2 };
                let org = if int(body.get(k)) == 2 { parent } else { Point::ZERO };
                [r.x - org.x, r.y - org.y, r.w, r.h].map(|v| Value::I32(v.round() as i32)).to_vec()
            }
            "GetOffsetAtPoint" => vec![Value::I32(-1)],
            "GetBoundedRanges" => vec![Value::Array("(iisv)".into(), vec![])],
            "ScrollSubstringTo" | "ScrollSubstringToPoint" => vec![Value::Bool(false)],
            _ => return None,
        })
    }

    /// Take window `h`'s new tree (`None`: closed) and return the events
    /// that describe the change.
    fn apply(&mut self, h: Handle, tree: Option<AccessTree>) -> Vec<Message> {
        let mut out = Vec::new();
        match (self.wins.iter().position(|w| w.0 == h), tree) {
            (None, Some(t)) => {
                let empty = AccessTree { title: t.title.clone(), size: t.size, ..Default::default() };
                self.wins.push((h, t));
                let i = self.wins.len() - 1;
                out.push(event(ROOT, "ChildrenChanged", "add", i as i32, 0, self.obj_ref(Obj::Frame(i))));
                self.diff(i, &empty, &mut out);
            }
            (Some(i), None) => {
                out.push(event(ROOT, "ChildrenChanged", "remove", i as i32, 0, self.obj_ref(Obj::Frame(i))));
                self.wins.remove(i);
            }
            (Some(i), Some(t)) => {
                let old = std::mem::replace(&mut self.wins[i].1, t);
                self.diff(i, &old, &mut out);
            }
            (None, None) => {}
        }
        out
    }

    fn diff(&self, i: usize, old: &AccessTree, out: &mut Vec<Message>) {
        let (h, new) = (self.wins[i].0, &self.wins[i].1);
        let frame = self.path(Obj::Frame(i));
        if old.title != new.title {
            out.push(event(&frame, "PropertyChange", "accessible-name", 0, 0, Value::str(new.title.clone())));
        }
        if old.active != new.active {
            let member = if new.active { "Activate" } else { "Deactivate" };
            let mut m = event(&frame, member, "", 0, 0, Value::str(""));
            m.interface = Some("org.a11y.atspi.Event.Window".into());
            out.push(m);
            out.push(event(&frame, "StateChanged", "active", new.active as i32, 0, Value::I32(0)));
        }
        self.children_changed(h, &frame, (old, &old.children), (new, &new.children), out);
        for (id, n) in &new.nodes {
            // A node that changed role is a new object (see PREFIX).
            let Some(o) = old.nodes.get(id).filter(|o| role_code(&o.access) == role_code(&n.access)) else { continue };
            let path = node_path(h, new, *id);
            let (oa, na) = (&o.access, &n.access);
            if oa.name != na.name {
                out.push(event(&path, "PropertyChange", "accessible-name", 0, 0, Value::str(na.name.clone())));
            }
            if oa.description != na.description {
                out.push(event(&path, "PropertyChange", "accessible-description", 0, 0, Value::str(na.description.clone())));
            }
            if oa.checked != na.checked {
                out.push(event(&path, "StateChanged", "checked", (na.checked == Some(true)) as i32, 0, Value::I32(0)));
            }
            if oa.disabled != na.disabled {
                for s in ["enabled", "sensitive"] {
                    out.push(event(&path, "StateChanged", s, !na.disabled as i32, 0, Value::I32(0)));
                }
            }
            if oa.value != na.value {
                out.push(event(&path, "PropertyChange", "accessible-value", 0, 0, Value::F64(na.value.map_or(0.0, |r| r.value))));
            }
            if let (Some(ot), Some(nt)) = (text_of(oa), text_of(na)) {
                text_changed(&path, &ot.text, &nt.text, out);
                if ot.caret != nt.caret {
                    out.push(event(&path, "TextCaretMoved", "", nt.caret as i32, 0, Value::I32(0)));
                }
                // As GTK does: only when a selection appears, changes or goes.
                let sel = |t: &TextState| (t.caret != t.anchor).then(|| (t.caret.min(t.anchor), t.caret.max(t.anchor)));
                if sel(&ot) != sel(&nt) {
                    out.push(event(&path, "TextSelectionChanged", "", 0, 0, Value::str("")));
                }
            }
            self.children_changed(h, &path, (old, &o.children), (new, &n.children), out);
        }
        // Focus last, after the window's activation and the content.
        let was = old.focus.filter(|_| old.active).map(|f| node_path(h, old, f));
        let now = new.focus.filter(|_| new.active).map(|f| node_path(h, new, f));
        if was != now {
            if let Some(w) = was.filter(|w| self.parse(w).is_some()) {
                out.push(event(&w, "StateChanged", "focused", 0, 0, Value::I32(0)));
            }
            if let Some(n) = now {
                out.push(event(&n, "StateChanged", "focused", 1, 0, Value::I32(0)));
            }
        }
    }

    /// Remove and add events for a parent at `path` whose children were
    /// `old` (in tree `.0`) and are now `new`.
    fn children_changed(&self, h: Handle, path: &str, old: (&AccessTree, &[WidgetId]), new: (&AccessTree, &[WidgetId]), out: &mut Vec<Message>) {
        let paths = |(t, ids): (&AccessTree, &[WidgetId])| ids.iter().map(|&c| node_path(h, t, c)).collect::<Vec<_>>();
        let (old, new) = (paths(old), paths(new));
        if old == new {
            return;
        }
        for (k, c) in old.iter().enumerate().filter(|(_, c)| !new.contains(c)) {
            out.push(event(path, "ChildrenChanged", "remove", k as i32, 0, self.reference(c)));
        }
        for (k, c) in new.iter().enumerate().filter(|(_, c)| !old.contains(c)) {
            out.push(event(path, "ChildrenChanged", "add", k as i32, 0, self.reference(c)));
        }
    }
}

/// The path of node `id` of window `h`, whose tree is `t`.
fn node_path(h: Handle, t: &AccessTree, id: WidgetId) -> String {
    format!("{PREFIX}{h}_{id:x}_{}", role_code(&t.nodes[&id].access))
}

/// An `org.a11y.atspi.Event.Object` signal.
fn event(path: &str, member: &str, detail: &str, d1: i32, d2: i32, data: Value) -> Message {
    Message::signal(path, "org.a11y.atspi.Event.Object", member, vec![Value::str(detail), Value::I32(d1), Value::I32(d2), Value::variant(data), Value::Dict("s".into(), "v".into(), vec![])])
}

/// Delete and insert events for the part of the text that changed.
fn text_changed(path: &str, old: &str, new: &str, out: &mut Vec<Message>) {
    if old == new {
        return;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let p = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let s = a[p..].iter().rev().zip(b[p..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (gone, added) = (&a[p..a.len() - s], &b[p..b.len() - s]);
    if !gone.is_empty() {
        out.push(event(path, "TextChanged", "delete", p as i32, gone.len() as i32, Value::str(gone.iter().collect::<String>())));
    }
    if !added.is_empty() {
        out.push(event(path, "TextChanged", "insert", p as i32, added.len() as i32, Value::str(added.iter().collect::<String>())));
    }
}

fn clickable(r: Role) -> bool {
    matches!(r, Role::Button | Role::CheckBox | Role::RadioButton | Role::Switch)
}

/// The text a node serves: an input's, or a label's name.
fn text_of(a: &Access) -> Option<TextState> {
    match (&a.text, a.role) {
        (Some(t), _) => Some(t.clone()),
        (None, Role::Label) => Some(TextState { text: a.name.clone(), ..Default::default() }),
        _ => None,
    }
}

fn role_code(a: &Access) -> u32 {
    match a.role {
        Role::Label => 29,
        Role::Button => 43,
        Role::CheckBox => 7,
        Role::RadioButton => 44,
        Role::Switch => 130,
        Role::Slider => 51,
        Role::ProgressBar => 42,
        Role::TextInput => match &a.text {
            Some(t) if t.password => 40,
            Some(t) if t.multiline => 61,
            _ => 79,
        },
        Role::ScrollArea => 49,
        Role::List => 31,
        Role::Image => 27,
        Role::Separator => 50,
        Role::None => 67,
    }
}

/// libatspi's names for the roles above.
fn role_name(code: u32) -> &'static str {
    match code {
        ROLE_APPLICATION => "application",
        ROLE_FRAME => "frame",
        29 => "label",
        43 => "button",
        7 => "check box",
        44 => "radio button",
        130 => "switch",
        51 => "slider",
        42 => "progress bar",
        40 => "password text",
        61 => "text",
        79 => "entry",
        49 => "scroll pane",
        31 => "list",
        27 => "image",
        50 => "separator",
        _ => "unknown",
    }
}


/// AtspiTextGranularity.
fn granularity(g: u32) -> Unit {
    match g {
        1 => Unit::Word,
        2 => Unit::Sentence,
        3 => Unit::Line,
        4 => Unit::Paragraph,
        _ => Unit::Char,
    }
}

/// AtspiTextBoundaryType (start and end boundaries alike).
fn boundary(b: u32) -> Unit {
    match b {
        1 | 2 => Unit::Word,
        3 | 4 => Unit::Sentence,
        5 | 6 => Unit::Line,
        _ => Unit::Char,
    }
}

/// The unit of text around offset `o`, from its start to the next one's.
fn unit(chars: &[char], line_starts: &[usize], u: Unit, o: i32) -> (i32, i32) {
    let (s, e) = text_unit(chars, line_starts, u, o.max(0) as usize);
    (s as i32, e as i32)
}

fn locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty())).unwrap_or_else(|| "C".into())
}

fn int(v: Option<&Value>) -> i32 {
    match v {
        Some(Value::I32(x)) => *x,
        Some(Value::U32(x)) => *x as i32,
        Some(Value::I16(x)) => *x as i32,
        Some(Value::U16(x)) => *x as i32,
        Some(Value::Variant(b)) => int(Some(b)),
        _ => 0,
    }
}

fn float(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::F64(x)) => *x,
        Some(Value::Variant(b)) => float(Some(b)),
        other => int(other) as f64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::access::{AccessNode, Range};

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn text_units() {
        let c = chars("Hi there. Next one!\nLast");
        assert_eq!(unit(&c, &[], Unit::Char, 1), (1, 2));
        assert_eq!(unit(&c, &[], Unit::Char, 99), (24, 24));
        assert_eq!(unit(&c, &[], Unit::Word, 4), (3, 10)); // "there. "
        assert_eq!(unit(&c, &[], Unit::Word, 0), (0, 3));
        assert_eq!(unit(&c, &[], Unit::Sentence, 12), (10, 20));
        assert_eq!(unit(&c, &[], Unit::Sentence, 2), (0, 10));
        assert_eq!(unit(&c, &[], Unit::Paragraph, 21), (20, 24));
        // Visual lines from the layout split a paragraph.
        assert_eq!(unit(&c, &[5], Unit::Line, 7), (5, 20));
        assert_eq!(unit(&c, &[5], Unit::Line, 2), (0, 5));
    }

    fn tree() -> AccessTree {
        let node = |access: Access, parent, children: Vec<u64>, x: f32| AccessNode { access, parent, children, bounds: Rect::new(x, 0.0, 50.0, 20.0), focusable: true };
        let mut t = AccessTree { title: "T".into(), active: true, size: crate::geom::Size::new(200.0, 100.0), ..Default::default() };
        t.children = vec![1, 2];
        t.nodes.insert(1, node(Access::new(Role::Button).name("OK"), None, vec![], 0.0));
        let value = Some(Range { value: 3.0, min: 0.0, max: 10.0, step: 1.0 });
        t.nodes.insert(2, node(Access { value, ..Access::new(Role::Slider) }, None, vec![], 60.0));
        t
    }

    fn call(st: &mut State, path: &str, iface: &str, member: &str, body: Vec<Value>) -> (Message, Option<Act>) {
        let mut m = Message::call(":1.9", path, iface, member, body);
        m.sender = Some(":1.1".into());
        let (r, a) = st.handle(&m);
        (r.unwrap(), a)
    }

    #[test]
    fn serves_tree_and_turns_calls_into_actions() {
        let mut st = State::new(":1.9".into());
        st.apply(7, Some(tree()));
        let frame = format!("{PREFIX}7");
        let (r, _) = call(&mut st, &frame, ACCESSIBLE, "GetChildren", vec![]);
        let kids: Vec<String> = r.body[0].items().iter().map(|s| s.items()[1].as_str().unwrap().to_string()).collect();
        assert_eq!(kids, vec![format!("{PREFIX}7_1_43"), format!("{PREFIX}7_2_51")]);
        let (r, _) = call(&mut st, &kids[0], ACCESSIBLE, "GetRole", vec![]);
        assert_eq!(r.body, vec![Value::U32(43)]);
        let (r, _) = call(&mut st, &kids[0], "org.freedesktop.DBus.Properties", "Get", vec![Value::str(ACCESSIBLE), Value::str("Name")]);
        assert_eq!(r.body, vec![Value::variant(Value::str("OK"))]);
        let (r, a) = call(&mut st, &kids[0], ACTION, "DoAction", vec![Value::I32(0)]);
        assert_eq!((r.body[0].clone(), a), (Value::Bool(true), Some((7, 1, AccessAction::Click))));
        let (_, a) = call(&mut st, &kids[1], "org.freedesktop.DBus.Properties", "Set", vec![Value::str(VALUE), Value::str("CurrentValue"), Value::variant(Value::F64(4.0))]);
        assert_eq!(a, Some((7, 2, AccessAction::SetValue(4.0))));
        // A slider has no Action interface; unknown objects are errors.
        assert_eq!(call(&mut st, &kids[1], ACTION, "DoAction", vec![Value::I32(0)]).0.kind, Kind::Error);
        // The registry's liveness check.
        let (r, _) = call(&mut st, "/", "org.freedesktop.DBus.Peer", "Ping", vec![]);
        assert_eq!((r.kind, r.body.len()), (Kind::Return, 0));
        // Unknown objects, and known ones under a stale role, are errors.
        for stale in ["7_63_43", "7_1_29", "7_1"] {
            let e = call(&mut st, &format!("{PREFIX}{stale}"), ACCESSIBLE, "GetRole", vec![]).0;
            assert_eq!(e.error_name.as_deref(), Some("org.freedesktop.DBus.Error.UnknownObject"), "{stale}");
        }
        let (r, _) = call(&mut st, &kids[1], COMPONENT, "GetExtents", vec![Value::U32(1)]);
        assert_eq!(r.body, vec![Value::Struct([60, 0, 50, 20].map(Value::I32).to_vec())]);
        let (r, _) = call(&mut st, &frame, COMPONENT, "GetAccessibleAtPoint", vec![Value::I32(70), Value::I32(5), Value::U32(1)]);
        assert_eq!(r.body[0].items()[1].as_str(), Some(kids[1].as_str()));
    }

    #[test]
    fn changes_become_events() {
        let mut st = State::new(":1.9".into());
        let first = st.apply(7, Some(tree()));
        assert!(first.iter().any(|m| m.member.as_deref() == Some("Activate")));
        let mut t = tree();
        t.nodes.get_mut(&1).unwrap().access.name = "Done".into();
        t.nodes.get_mut(&2).unwrap().access.value.as_mut().unwrap().value = 5.0;
        t.focus = Some(2);
        let ev: Vec<(String, String)> = st.apply(7, Some(t)).iter().map(|m| (m.member.clone().unwrap(), m.body[0].as_str().unwrap().to_string())).collect();
        assert!(ev.contains(&("PropertyChange".into(), "accessible-name".into())));
        assert!(ev.contains(&("PropertyChange".into(), "accessible-value".into())));
        assert_eq!(ev.last(), Some(&("StateChanged".into(), "focused".into())));
        let mut out = Vec::new();
        text_changed("/p", "abc def", "abXc def", &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].body[1..3], [Value::I32(2), Value::I32(1)]);
        // A widget that becomes a label is a new object: removed and added.
        let mut t = tree();
        t.nodes.get_mut(&1).unwrap().access = Access::new(Role::Label).name("OK");
        let ev: Vec<(String, String, String)> = st
            .apply(7, Some(t))
            .iter()
            .filter(|m| m.member.as_deref() == Some("ChildrenChanged"))
            .map(|m| (m.body[0].as_str().unwrap().to_string(), m.path.clone().unwrap(), m.body[3].items()[1].as_str().unwrap().to_string()))
            .collect();
        let frame = format!("{PREFIX}7");
        assert_eq!(ev, vec![("remove".into(), frame.clone(), format!("{PREFIX}7_1_43")), ("add".into(), frame, format!("{PREFIX}7_1_29"))]);
        st.apply(7, None);
        assert!(st.wins.is_empty());
    }
}
