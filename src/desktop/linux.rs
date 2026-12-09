//! Desktop integration on Linux, through D-Bus.

use super::FileDialog;
use crate::platform::linux::dbus::{Connection, Message, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a file dialog may stay open.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Show a desktop notification. Returns its id, which `replaces` can
/// reuse to update it in place.
pub fn notify(app_name: &str, summary: &str, body: &str, replaces: Option<u32>) -> io::Result<u32> {
    let mut c = Connection::session()?;
    let m = Message::call(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        vec![
            Value::str(app_name),
            Value::U32(replaces.unwrap_or(0)),
            Value::str(""),
            Value::str(summary),
            Value::str(body),
            Value::Array("s".into(), vec![]),
            Value::dict_sv(vec![]),
            Value::I32(-1),
        ],
    );
    let r = c.call(m, CALL_TIMEOUT)?;
    r.body.first().and_then(|v| v.as_u32()).ok_or_else(|| io::Error::other("unexpected Notify reply"))
}

impl FileDialog {
    fn filters_value(&self) -> Value {
        let filters = self
            .filters
            .iter()
            .map(|(n, globs)| Value::Struct(vec![Value::str(n.clone()), Value::Array("(us)".into(), globs.iter().map(|g| Value::Struct(vec![Value::U32(0), Value::str(g.clone())])).collect())]))
            .collect();
        Value::Array("(sa(us))".into(), filters)
    }

    fn options(&self, token: &str, save: bool) -> Value {
        let mut o: Vec<(&str, Value)> = vec![("handle_token", Value::str(token)), ("modal", Value::Bool(true))];
        if let Some(l) = &self.accept_label {
            o.push(("accept_label", Value::str(l.clone())));
        }
        if !self.filters.is_empty() {
            o.push(("filters", self.filters_value()));
        }
        if let Some(f) = &self.folder {
            o.push(("current_folder", bytes_z(f)));
        }
        if save {
            if let Some(n) = &self.name {
                o.push(("current_name", Value::str(n.clone())));
            }
        } else {
            o.push(("multiple", Value::Bool(self.multiple)));
            if self.directory {
                o.push(("directory", Value::Bool(true)));
            }
        }
        Value::dict_sv(o)
    }

    /// Ask for files (or folders) to open. An empty list means cancelled.
    pub fn open(&self) -> io::Result<Vec<PathBuf>> {
        self.open_on(&mut Connection::session()?)
    }

    /// Ask where to save. `None` means cancelled.
    pub fn save(&self) -> io::Result<Option<PathBuf>> {
        self.save_on(&mut Connection::session()?)
    }

    /// [`open`](Self::open) over an existing bus connection.
    pub fn open_on(&self, c: &mut Connection) -> io::Result<Vec<PathBuf>> {
        file_chooser(c, "OpenFile", &self.title, |t| self.options(t, false))
    }

    /// [`save`](Self::save) over an existing bus connection.
    pub fn save_on(&self, c: &mut Connection) -> io::Result<Option<PathBuf>> {
        Ok(file_chooser(c, "SaveFile", &self.title, |t| self.options(t, true))?.into_iter().next())
    }
}

/// A path as a NUL-terminated byte array (`ay`), as portals expect.
fn bytes_z(p: &Path) -> Value {
    use std::os::unix::ffi::OsStrExt;
    let mut b: Vec<Value> = p.as_os_str().as_bytes().iter().map(|&x| Value::Byte(x)).collect();
    b.push(Value::Byte(0));
    Value::Array("y".into(), b)
}

/// Make a portal request and wait for its `Response` signal.
fn portal_request(c: &mut Connection, iface: &str, method: &str, args: impl FnOnce(&str) -> Vec<Value>, timeout: Duration) -> io::Result<Option<Value>> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let token = format!("wisp{}_{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    // Subscribe before calling so the response cannot be missed.
    let sender = c.unique_name.trim_start_matches(':').replace('.', "_");
    let path = format!("{PORTAL_PATH}/request/{sender}/{token}");
    c.add_match(&format!("type='signal',interface='org.freedesktop.portal.Request',member='Response',path='{path}'"))?;
    let reply = c.call(Message::call(PORTAL, PORTAL_PATH, iface, method, args(&token)), CALL_TIMEOUT)?;
    // Old portals ignore handle_token and pick their own path.
    let path = reply.body.first().and_then(|v| v.as_str()).map(String::from).unwrap_or(path);
    let Some(sig) = c.wait_signal(&path, "Response", timeout)? else {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "the desktop portal did not answer"));
    };
    match sig.body.first().and_then(|v| v.as_u32()) {
        Some(0) => Ok(sig.body.get(1).cloned()),
        Some(1) => Ok(None), // cancelled by the user
        _ => Err(io::Error::other("the desktop portal reported an error")),
    }
}

fn file_chooser(c: &mut Connection, method: &str, title: &str, options: impl FnOnce(&str) -> Value) -> io::Result<Vec<PathBuf>> {
    let results = portal_request(c, "org.freedesktop.portal.FileChooser", method, |t| vec![Value::str(""), Value::str(title), options(t)], DIALOG_TIMEOUT)?;
    let Some(results) = results else { return Ok(Vec::new()) };
    Ok(results.get("uris").map(|u| u.items().iter().filter_map(|v| v.as_str()).filter_map(file_uri_to_path).collect()).unwrap_or_default())
}

/// Open a URL (or local file) with the user's preferred application.
pub fn open_uri(uri: &str) -> io::Result<()> {
    let is_remote = uri.contains("://") && !uri.starts_with("file://");
    if is_remote || uri.starts_with("mailto:") {
        if let Ok(mut c) = Connection::session() {
            let req = portal_request(&mut c, "org.freedesktop.portal.OpenURI", "OpenURI", |t| vec![Value::str(""), Value::str(uri), Value::dict_sv(vec![("handle_token", Value::str(t))])], Duration::from_secs(30));
            if req.is_ok() {
                return Ok(());
            }
        }
    }
    // Local files, or no portal: hand it to xdg-open.
    std::process::Command::new("xdg-open").arg(uri).stdin(std::process::Stdio::null()).spawn().map(|_| ())
}

/// Show `path` in the file manager, selected in its folder: through the
/// file manager's D-Bus service (`org.freedesktop.FileManager1`), and when
/// no file manager offers it, by opening the folder that holds `path`.
pub fn reveal(path: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    if let Ok(mut c) = Connection::session() {
        let m = Message::call(
            "org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1",
            "ShowItems",
            vec![Value::Array("s".into(), vec![Value::str(path_to_file_uri(&path))]), Value::str("")],
        );
        if c.call(m, CALL_TIMEOUT).is_ok() {
            return Ok(());
        }
    }
    let folder = if path.is_dir() { path.as_path() } else { path.parent().unwrap_or(&path) };
    open_uri(&path_to_file_uri(folder))
}

/// `/a b` → `file:///a%20b`, for an absolute path.
fn path_to_file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// `file:///a%20b` → `/a b`.
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?;
    let path = rest.find('/').map(|i| &rest[i..])?; // skip an authority (host)
    Some(PathBuf::from(std::ffi::OsString::from_vec(crate::platform::linux::dbus::percent_decode(path))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris() {
        assert_eq!(file_uri_to_path("file:///home/a%20b/c.png"), Some(PathBuf::from("/home/a b/c.png")));
        assert_eq!(file_uri_to_path("file://host/x"), Some(PathBuf::from("/x")));
        assert_eq!(file_uri_to_path("http://x/y"), None);
        assert_eq!(file_uri_to_path("file:///caf%C3%A9%2"), Some(PathBuf::from("/café%2")));
    }

    #[test]
    fn paths_become_file_uris_and_back() {
        use std::os::unix::ffi::OsStrExt;
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/a b/caf\xc3\xa9 #1?/x%y\xff"));
        let uri = path_to_file_uri(odd);
        assert_eq!(uri, "file:///tmp/a%20b/caf%C3%A9%20%231%3F/x%25y%FF");
        assert_eq!(file_uri_to_path(&uri).as_deref(), Some(odd));
    }

    #[test]
    fn dialog_options_marshal() {
        let d = FileDialog::new().title("Pick").filter("Images", &["*.png"]).folder("/tmp").multiple(true);
        let o = d.options("tok", false);
        assert_eq!(o.get("handle_token").and_then(|v| v.as_str()), Some("tok"));
        assert_eq!(o.get("multiple"), Some(&Value::Bool(true)));
        assert_eq!(o.signature(), "a{sv}");
        assert_eq!(d.filters_value().signature(), "a(sa(us))");
    }
}
