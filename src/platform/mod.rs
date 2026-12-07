//! The narrow interface between the runtime and an operating system's
//! windowing system. Each backend speaks its protocol directly (Wayland and
//! X11 wire protocols over Unix sockets, Win32 through the system's DLLs,
//! AppKit through the Objective-C runtime), with no C windowing libraries.

pub mod headless;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

use crate::event::{Cursor, DragData, DragKind, ImeEvent, ImeState, KeyEvent, PointerEvent};
use crate::geom::{IRect, Point, Size};
use crate::render::raster::Target;
use crate::ui::access::{AccessAction, AccessTree};
use crate::ui::{WidgetId, WindowRequest};
use std::sync::Arc;
use std::time::Duration;

/// Backend-assigned window handle.
pub type Handle = u64;

/// Options for opening a window.
#[derive(Clone, Debug)]
pub struct WindowOptions {
    pub title: String,
    /// Initial inner size in logical pixels.
    pub size: Size,
    pub min_size: Option<Size>,
    pub resizable: bool,
    /// Draw a title bar and border. With `false` the app draws its own
    /// (see `DragArea` and `WindowControls`).
    pub decorations: bool,
    /// Desktop-file / WM_CLASS identity.
    pub app_id: String,
    pub maximized: bool,
}

impl WindowOptions {
    pub fn new(title: impl Into<String>) -> Self {
        WindowOptions { title: title.into(), size: Size::new(800.0, 600.0), min_size: None, resizable: true, decorations: true, app_id: "wisp-app".into(), maximized: false }
    }
    pub fn size(mut self, w: f32, h: f32) -> Self {
        self.size = Size::new(w, h);
        self
    }
    pub fn min_size(mut self, w: f32, h: f32) -> Self {
        self.min_size = Some(Size::new(w, h));
        self
    }
    pub fn resizable(mut self, r: bool) -> Self {
        self.resizable = r;
        self
    }
    pub fn decorations(mut self, d: bool) -> Self {
        self.decorations = d;
        self
    }
    pub fn app_id(mut self, id: impl Into<String>) -> Self {
        self.app_id = id.into();
        self
    }
    pub fn maximized(mut self, m: bool) -> Self {
        self.maximized = m;
        self
    }
}

/// Events a backend reports.
#[derive(Clone, Debug)]
pub enum PlatformEvent {
    /// New size (logical), scale factor and state. Content must be redrawn.
    Configure { window: Handle, size: Size, scale: f32, maximized: bool },
    /// The user asked to close the window.
    CloseRequested(Handle),
    /// The compositor is ready for another frame.
    Frame(Handle),
    /// The window's pixels were lost and must be repainted entirely.
    Expose(Handle),
    Pointer(Handle, PointerEvent),
    Key(Handle, KeyEvent),
    /// Keyboard focus entered or left the window.
    Focus(Handle, bool),
    /// Assistive technology asked a widget to act.
    Access(Handle, WidgetId, AccessAction),
    /// An input method changed the focused text.
    Ime(Handle, ImeEvent),
    /// A drag entered or moved over the window (window coordinates). The
    /// app answers with `drag_status`.
    DragOver(Handle, Point, DragKind),
    /// The drag left the window or was cancelled.
    DragLeave(Handle),
    /// Data dropped on the window, after `drag_status` took it.
    Drop(Handle, Point, DragData),
    /// A drag started with `start_drag` ended; whether a target took it.
    DragEnded(Handle, bool),
}

/// Wakes the event loop from another thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What every windowing backend provides.
pub trait Backend {
    fn create_window(&mut self, opts: &WindowOptions) -> std::io::Result<Handle>;
    fn destroy_window(&mut self, w: Handle);
    fn set_title(&mut self, w: Handle, title: &str);
    fn set_cursor(&mut self, w: Handle, cursor: Cursor);
    fn window_request(&mut self, w: Handle, r: WindowRequest);
    /// Whether this window has to draw its own title bar and border.
    fn needs_client_decorations(&self, w: Handle) -> bool;
    /// False while the compositor still owns the last frame (throttling).
    fn can_present(&self, w: Handle) -> bool;
    /// Draw and show a frame. `damage == None` means the whole window.
    /// The backend may enlarge the damage (e.g. for buffer age) and calls
    /// `draw` with the target and the final regions to repaint.
    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect]));
    /// Ask for a `Frame` event when it is time to draw the next frame.
    fn request_frame(&mut self, w: Handle);
    /// Block until events arrive, the timeout passes, or the waker fires.
    fn wait(&mut self, timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> std::io::Result<()>;
    fn waker(&self) -> Waker;
    fn clipboard_set(&mut self, text: String);
    fn clipboard_get(&mut self) -> Option<String>;
    /// Whether assistive technology is connected. While it is not, the
    /// runtime does not build accessibility trees.
    fn access_active(&self) -> bool {
        false
    }
    /// What assistive technology should now see of a window.
    fn update_access(&mut self, _w: Handle, _tree: AccessTree) {}
    /// Tell the input method about the window's focused text field, or
    /// that it has none.
    fn set_ime(&mut self, _w: Handle, _state: Option<ImeState>) {}
    /// Answer the last `DragOver`: whether a drop there would be taken.
    fn drag_status(&mut self, _w: Handle, _accept: bool) {}
    /// Start dragging `data` out of the window. Called while a pointer
    /// button is held; `DragEnded` follows (never, on a backend without
    /// drag and drop).
    fn start_drag(&mut self, _w: Handle, _data: DragData) {}
}

/// At most `MAX_SURROUNDING` bytes of `text` around the caret, on character
/// boundaries, with the caret and anchor moved to match: input method
/// protocols limit how much text one message carries.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn clip_surrounding(text: &str, cursor: usize, anchor: usize) -> (&str, usize, usize) {
    const MAX_SURROUNDING: usize = 3800;
    if text.len() <= MAX_SURROUNDING {
        return (text, cursor, anchor);
    }
    let (lo, hi) = (cursor.min(anchor), cursor.max(anchor));
    // Keep the caret's side of a selection too long to fit.
    let (lo, hi) = if hi - lo > MAX_SURROUNDING / 2 { (cursor, cursor) } else { (lo, hi) };
    let spare = (MAX_SURROUNDING - (hi - lo)) / 2;
    let mut start = lo.saturating_sub(spare);
    let mut end = (hi + spare).min(text.len());
    while !text.is_char_boundary(start) {
        start += 1;
    }
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let anchor = anchor.clamp(start, end);
    (&text[start..end], cursor - start, anchor - start)
}

/// Pick the best backend for this session.
pub fn default_backend() -> std::io::Result<Box<dyn Backend>> {
    #[cfg(target_os = "linux")]
    {
        linux::open()
    }
    #[cfg(windows)]
    {
        windows::open()
    }
    #[cfg(target_os = "macos")]
    {
        macos::open()
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "wisp: no native backend for this OS yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::clip_surrounding;

    #[test]
    fn surrounding_text_is_clipped_around_the_caret() {
        assert_eq!(clip_surrounding("short", 2, 1), ("short", 2, 1));
        let s = "é".repeat(3000);
        let (t, c, a) = clip_surrounding(&s, 3000, 2000);
        assert!(t.len() <= 3800 && t.starts_with('é') && t.len() % 2 == 0);
        assert!(s[..3000].ends_with(&t[..c]), "the caret keeps its place");
        assert!(a <= c && t[a..c].len() == 1000, "the selection is kept");
    }
}
