//! Linux backends: Wayland first, X11 as fallback, and the bare screen where
//! there is neither; the first two with the AT-SPI accessibility bridge.

pub(crate) mod atspi;
mod ibus;
pub(crate) mod cursor;
mod dnd;
pub mod dbus;
mod drm;
mod evdev;
pub(crate) mod keys;
pub mod kms;
pub(crate) mod sys;
pub mod wayland;
pub mod x11;

use super::{Backend, Handle, PlatformEvent, WindowOptions, Waker};
use crate::event::{Cursor, DragData, ImeState};
use crate::geom::IRect;
use crate::render::raster::Target;
use crate::ui::WindowRequest;
use crate::ui::access::AccessTree;
use std::time::Duration;

/// Connect to the session's display server (see [`open_display`]) and start
/// the accessibility bridge.
pub fn open() -> std::io::Result<Box<dyn Backend>> {
    let display = open_display()?;
    if on_bare_screen() {
        return Ok(display);
    }
    let bridge = atspi::Bridge::start(display.waker());
    Ok(Box::new(Linux { display, bridge }))
}

/// A display backend with the accessibility bridge beside it.
struct Linux {
    display: Box<dyn Backend>,
    bridge: Option<atspi::Bridge>,
}

impl Backend for Linux {
    fn create_window(&mut self, opts: &WindowOptions) -> std::io::Result<Handle> {
        self.display.create_window(opts)
    }
    fn destroy_window(&mut self, w: Handle) {
        if let Some(b) = &self.bridge {
            b.update([(w, None)]);
        }
        self.display.destroy_window(w);
    }
    fn set_title(&mut self, w: Handle, title: &str) {
        self.display.set_title(w, title);
    }
    fn set_cursor(&mut self, w: Handle, cursor: Cursor) {
        self.display.set_cursor(w, cursor);
    }
    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        self.display.window_request(w, r);
    }
    fn needs_client_decorations(&self, w: Handle) -> bool {
        self.display.needs_client_decorations(w)
    }
    fn can_present(&self, w: Handle) -> bool {
        self.display.can_present(w)
    }
    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        self.display.present(w, damage, draw);
    }
    fn request_frame(&mut self, w: Handle) {
        self.display.request_frame(w);
    }
    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> std::io::Result<()> {
        self.display.wait(timeout, out)?;
        if let Some(b) = &self.bridge {
            out.extend(b.take_actions().into_iter().map(|(h, id, a)| PlatformEvent::Access(h, id, a)));
        }
        Ok(())
    }
    fn waker(&self) -> Waker {
        self.display.waker()
    }
    fn clipboard_set(&mut self, text: String) {
        self.display.clipboard_set(text);
    }
    fn clipboard_get(&mut self) -> Option<String> {
        self.display.clipboard_get()
    }
    fn clipboard_paste(&mut self, w: Handle) -> Option<String> {
        self.display.clipboard_paste(w)
    }
    fn access_session(&self) -> u32 {
        self.bridge.as_ref().map_or(0, |b| b.session())
    }
    fn update_access(&mut self, trees: Vec<(Handle, AccessTree)>) {
        if let Some(b) = &self.bridge {
            b.update(trees.into_iter().map(|(w, t)| (w, Some(t))));
        }
    }
    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        self.display.set_ime(w, state);
    }
    fn drag_status(&mut self, w: Handle, accept: bool) {
        self.display.drag_status(w, accept);
    }
    fn start_drag(&mut self, w: Handle, data: DragData) {
        self.display.start_drag(w, data);
    }
    fn unlock_session(&mut self) {
        self.display.unlock_session();
    }
}

/// No desktop is running, or `WISP_BACKEND=kms` says to ignore it.
fn on_bare_screen() -> bool {
    match std::env::var("WISP_BACKEND").as_deref() {
        Ok("kms") => true,
        Ok("wayland" | "x11") => false,
        _ => ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"].iter().all(|v| std::env::var_os(v).is_none()),
    }
}

/// Connect to the session's display server: Wayland when `WAYLAND_DISPLAY`
/// is set, otherwise X11. With neither, take the whole screen
/// ([`kms`]). `WISP_BACKEND=wayland|x11|kms` overrides.
pub fn open_display() -> std::io::Result<Box<dyn Backend>> {
    if on_bare_screen() {
        return Ok(Box::new(kms::Kms::open().map_err(|e| std::io::Error::new(e.kind(), format!("{e} (and neither WAYLAND_DISPLAY nor DISPLAY is set)")))?));
    }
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
