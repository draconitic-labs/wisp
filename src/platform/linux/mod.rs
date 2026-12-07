//! Linux backends: Wayland first, X11 as fallback.

pub(crate) mod cursor;
pub mod dbus;
pub(crate) mod keys;
pub(crate) mod sys;
pub mod wayland;
pub mod x11;

use super::Backend;

/// Connect to the session's display server: Wayland when `WAYLAND_DISPLAY`
/// is set (override with `WISP_BACKEND=x11`), otherwise X11.
pub fn open() -> std::io::Result<Box<dyn Backend>> {
    let choice = std::env::var("WISP_BACKEND").unwrap_or_default();
    let wayland_session = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("WAYLAND_SOCKET").is_some();
    if choice != "x11" && wayland_session {
        match wayland::Wayland::connect() {
            Ok(w) => return Ok(Box::new(w)),
            Err(e) if choice == "wayland" => return Err(e),
            Err(e) => eprintln!("wisp: Wayland unavailable ({e}), trying X11"),
        }
    }
    if std::env::var_os("DISPLAY").is_some() {
        return Ok(Box::new(x11::X11::connect()?));
    }
    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "wisp: no display server found (neither WAYLAND_DISPLAY nor DISPLAY is set)"))
}
