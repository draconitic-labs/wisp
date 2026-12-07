//! Input methods on X11 through IBus.
//!
//! IBus runs its own D-Bus server; its address is in `IBUS_ADDRESS` or in a
//! file under `~/.config/ibus/bus/` named for the machine and the display.
//! The app creates an input context there, sends each key to it before
//! handling the key itself, and hears what the engine composes and commits
//! as signals.

use super::dbus::{Connection, Kind, Message, Value};
use crate::event::ImeEvent;
use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

const DEST: &str = "org.freedesktop.IBus";
const IFACE: &str = "org.freedesktop.IBus.InputContext";
/// Preedit text, focus and surrounding text (`IBusCapabilite`).
const CAPS: u32 = 1 | 8 | 32;
/// `IBUS_RELEASE_MASK`, set in the state of a key release.
pub const RELEASE: u32 = 1 << 30;
/// How long a key may wait for the engine before it is handled as usual.
const KEY_TIMEOUT: Duration = Duration::from_millis(400);

/// What the engine asks of the app.
#[derive(Debug, PartialEq)]
pub enum IbusEvent {
    Ime(ImeEvent),
    /// A key the engine passes back for the app to handle.
    Key { keysym: u32, keycode: u32, state: u32 },
}

pub struct Ibus {
    conn: Connection,
    ctx: String,
    /// The engine's text being composed, its caret (bytes), whether it is
    /// shown, and whether it is committed when focus leaves.
    preedit: String,
    preedit_cursor: usize,
    preedit_visible: bool,
    commit_on_leave: bool,
}

/// IBus's address: `IBUS_ADDRESS`, or the file IBus writes for this display
/// (named as `ibus_get_socket_path` names it).
fn address() -> io::Result<String> {
    if let Some(a) = std::env::var("IBUS_ADDRESS").ok().filter(|a| !a.is_empty()) {
        return Ok(a);
    }
    let (host, number) = match std::env::var("WAYLAND_DISPLAY").ok().filter(|w| !w.is_empty()) {
        Some(w) => ("unix".to_string(), w),
        None => {
            let d = std::env::var("DISPLAY").map_err(|_| io::Error::new(io::ErrorKind::NotFound, "no DISPLAY"))?;
            let (host, rest) = d.split_once(':').unwrap_or((&d, ""));
            let number = rest.split('.').next().unwrap_or("");
            (if host.is_empty() { "unix" } else { host }.to_string(), number.to_string())
        }
    };
    let id = ["/var/lib/dbus/machine-id", "/etc/machine-id"].iter().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    let config = std::env::var("XDG_CONFIG_HOME").ok().filter(|c| !c.is_empty()).unwrap_or_else(|| format!("{}/.config", std::env::var("HOME").unwrap_or_default()));
    let file = format!("{config}/ibus/bus/{}-{host}-{number}", id.trim());
    let text = std::fs::read_to_string(&file)?;
    text.lines().find_map(|l| l.strip_prefix("IBUS_ADDRESS=")).map(str::to_string).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no IBUS_ADDRESS in {file}")))
}

/// An `IBusText` (a serialized GObject: name, attachments, text, attributes).
fn ibus_text(s: &str) -> Value {
    let attrs = Value::Struct(vec![Value::str("IBusAttrList"), Value::Dict("s".into(), "v".into(), vec![]), Value::Array("v".into(), vec![])]);
    Value::variant(Value::Struct(vec![Value::str("IBusText"), Value::Dict("s".into(), "v".into(), vec![]), Value::str(s), Value::variant(attrs)]))
}

fn text_of(v: Option<&Value>) -> String {
    v.and_then(|v| v.items().get(2)).and_then(|t| t.as_str()).unwrap_or_default().to_string()
}

/// Byte offset of character `n` in `s`.
fn byte_at(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(i, _)| i)
}

impl Ibus {
    pub fn connect() -> io::Result<Ibus> {
        let mut conn = Connection::open(&address()?)?;
        let r = conn.call(Message::call(DEST, "/org/freedesktop/IBus", "org.freedesktop.IBus", "CreateInputContext", vec![Value::str("wisp")]), Duration::from_secs(2))?;
        let ctx = r.body.first().and_then(|v| v.as_str()).ok_or_else(|| io::Error::other("IBus gave no input context"))?.to_string();
        conn.add_match(&format!("type='signal',interface='{IFACE}',path='{ctx}'"))?;
        let mut ib = Ibus { conn, ctx, preedit: String::new(), preedit_cursor: 0, preedit_visible: false, commit_on_leave: false };
        ib.call("SetCapabilities", vec![Value::U32(CAPS)])?;
        // The app commits what is being composed when the user clicks
        // elsewhere; the engine should not commit it a second time.
        // The property's type is `(b)`.
        let prop = vec![Value::str(IFACE), Value::str("ClientCommitPreedit"), Value::variant(Value::Struct(vec![Value::Bool(true)]))];
        ib.conn.call(Message::call(DEST, &ib.ctx, "org.freedesktop.DBus.Properties", "Set", prop), Duration::from_secs(2))?;
        Ok(ib)
    }

    fn call(&mut self, member: &str, body: Vec<Value>) -> io::Result<Message> {
        self.conn.call(Message::call(DEST, &self.ctx, IFACE, member, body), Duration::from_secs(1))
    }

    /// A call whose reply does not matter (it is dropped with the signals).
    fn send(&mut self, member: &str, body: Vec<Value>) {
        let _ = self.conn.send(&Message::call(DEST, &self.ctx, IFACE, member, body));
    }

    pub fn fd(&self) -> RawFd {
        self.conn.fd()
    }

    pub fn focus(&mut self, on: bool) {
        self.send(if on { "FocusIn" } else { "FocusOut" }, vec![]);
    }

    /// Start over after the app has committed what was being composed.
    /// Focusing out drops the engine's state; `Reset` would make some
    /// engines (Hangul) commit it a second time, into the next field.
    pub fn restart(&mut self) {
        self.preedit.clear();
        self.preedit_visible = false;
        self.send("FocusOut", vec![]);
    }

    /// The caret, in screen pixels.
    pub fn set_cursor(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.send("SetCursorLocation", [x, y, w, h].map(Value::I32).to_vec());
    }

    /// The text around the caret, with the caret and anchor in bytes.
    pub fn set_surrounding(&mut self, text: &str, cursor: usize, anchor: usize) {
        let chars = |b: usize| text[..b.min(text.len())].chars().count() as u32;
        self.send("SetSurroundingText", vec![ibus_text(text), Value::U32(chars(cursor)), Value::U32(chars(anchor))]);
    }

    pub fn set_content_type(&mut self, password: bool) {
        // GTK's input purposes, which IBus uses: free form, or password.
        let purpose = if password { 8 } else { 0 };
        let prop = vec![Value::str(IFACE), Value::str("ContentType"), Value::variant(Value::Struct(vec![Value::U32(purpose), Value::U32(0)]))];
        let _ = self.conn.send(&Message::call(DEST, &self.ctx, "org.freedesktop.DBus.Properties", "Set", prop));
    }

    /// Offer a key to the engine; true if it took it. `keycode` is the
    /// evdev code (the X keycode less 8), `state` the X modifier state.
    pub fn process_key(&mut self, keysym: u32, keycode: u32, state: u32) -> bool {
        let m = Message::call(DEST, &self.ctx, IFACE, "ProcessKeyEvent", vec![Value::U32(keysym), Value::U32(keycode), Value::U32(state)]);
        match self.conn.call(m, KEY_TIMEOUT) {
            Ok(r) => matches!(r.body.first(), Some(Value::Bool(true))),
            Err(_) => false,
        }
    }

    /// What the engine committed when focus leaves, if it asked for that.
    pub fn take_preedit_on_leave(&mut self) -> Option<String> {
        let text = std::mem::take(&mut self.preedit);
        let shown = std::mem::take(&mut self.preedit_visible);
        (shown && self.commit_on_leave && !text.is_empty()).then_some(text)
    }

    fn preedit_event(&self) -> ImeEvent {
        if self.preedit_visible {
            let c = self.preedit_cursor.min(self.preedit.len());
            ImeEvent::Preedit { text: self.preedit.clone(), cursor: Some((c, c)) }
        } else {
            ImeEvent::Preedit { text: String::new(), cursor: None }
        }
    }

    /// Signals that have arrived, as events.
    pub fn events(&mut self) -> io::Result<Vec<IbusEvent>> {
        let mut out = Vec::new();
        for m in self.conn.read_available()? {
            if m.kind != Kind::Signal || m.path.as_deref() != Some(self.ctx.as_str()) {
                continue;
            }
            let b = &m.body;
            match m.member.as_deref().unwrap_or("") {
                "CommitText" => {
                    out.push(IbusEvent::Ime(ImeEvent::Commit(text_of(b.first()))));
                    // Committing does not end composing in IBus: what is
                    // still being composed stays shown.
                    if self.preedit_visible && !self.preedit.is_empty() {
                        out.push(IbusEvent::Ime(self.preedit_event()));
                    }
                }
                "UpdatePreeditText" | "UpdatePreeditTextWithMode" => {
                    self.preedit = text_of(b.first());
                    self.preedit_cursor = byte_at(&self.preedit, b.get(1).and_then(Value::as_u32).unwrap_or(0) as usize);
                    self.preedit_visible = matches!(b.get(2), Some(Value::Bool(true)));
                    self.commit_on_leave = b.get(3).and_then(Value::as_u32) == Some(1);
                    out.push(IbusEvent::Ime(self.preedit_event()));
                }
                "ShowPreeditText" => {
                    self.preedit_visible = true;
                    out.push(IbusEvent::Ime(self.preedit_event()));
                }
                "HidePreeditText" => {
                    self.preedit_visible = false;
                    out.push(IbusEvent::Ime(self.preedit_event()));
                }
                "ForwardKeyEvent" => {
                    let n = |i: usize| b.get(i).and_then(Value::as_u32).unwrap_or(0);
                    out.push(IbusEvent::Key { keysym: n(0), keycode: n(1), state: n(2) });
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_and_offsets_are_characters() {
        assert_eq!(text_of(Some(&ibus_text("한글"))), "한글");
        assert_eq!(byte_at("한글", 1), 3);
        assert_eq!(byte_at("한글", 5), 6);
    }
}
