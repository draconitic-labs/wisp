//! The narrow interface between the runtime and an operating system's
//! windowing system. Each backend speaks its protocol directly (Wayland and
//! X11 wire protocols over Unix sockets, Win32 through the system's DLLs,
//! AppKit through the Objective-C runtime), with no C windowing libraries.

pub mod headless;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg_attr(not(any(target_os = "linux", target_os = "wasi")), allow(dead_code))]
pub(crate) mod touch;
#[cfg(target_os = "wasi")]
pub mod web;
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
    /// Initial inner size in logical pixels. For a layer surface, a
    /// dimension spanned by two opposite anchors is left to the compositor.
    pub size: Size,
    pub min_size: Option<Size>,
    pub resizable: bool,
    /// Draw a title bar and border. With `false` the app draws its own
    /// (see `DragArea` and `WindowControls`).
    pub decorations: bool,
    /// Desktop-file / WM_CLASS identity.
    pub app_id: String,
    pub maximized: bool,
    /// What the window is to the window system: an application window, a
    /// desktop-shell layer, or a lock screen.
    pub role: SurfaceRole,
    /// The output (connector name, as in [`OutputInfo::name`]) to show a
    /// layer or lock surface on. `None`: the compositor chooses for a layer
    /// surface, the first output for a lock surface.
    pub output: Option<String>,
    /// Pixels the app leaves undrawn show what is behind the window, so
    /// shaped popups can have rounded corners.
    pub transparent: bool,
    /// The window shows nothing at all and only takes pointer input, such as
    /// a surface that catches clicks outside a popup. Implies `transparent`.
    /// On Wayland it costs one pixel of buffer, scaled to its size.
    pub invisible: bool,
    /// Pointer input passes through the window to whatever is below it, as
    /// for an on-screen display or a notification. Wayland only (an empty
    /// input region); the other backends ignore it.
    pub click_through: bool,
}

impl WindowOptions {
    pub fn new(title: impl Into<String>) -> Self {
        WindowOptions {
            title: title.into(),
            size: Size::new(800.0, 600.0),
            min_size: None,
            resizable: true,
            decorations: true,
            app_id: "wisp-app".into(),
            maximized: false,
            role: SurfaceRole::Toplevel,
            output: None,
            transparent: false,
            invisible: false,
            click_through: false,
        }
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
    /// Make the window a desktop-shell layer surface (Wayland only).
    pub fn layer(mut self, layer: LayerOptions) -> Self {
        self.role = SurfaceRole::Layer(layer);
        self
    }
    /// Make the window a lock surface (Wayland only); see [`SurfaceRole::Lock`].
    pub fn lock(mut self) -> Self {
        self.role = SurfaceRole::Lock;
        self
    }
    /// Show a layer or lock surface on the output with this connector name.
    pub fn output(mut self, name: impl Into<String>) -> Self {
        self.output = Some(name.into());
        self
    }
    pub fn transparent(mut self, t: bool) -> Self {
        self.transparent = t;
        self
    }
    pub fn invisible(mut self, i: bool) -> Self {
        self.invisible = i;
        self
    }
    pub fn click_through(mut self, c: bool) -> Self {
        self.click_through = c;
        self
    }
    /// The error a backend returns for a role it does not have.
    #[cfg(not(target_os = "wasi"))]
    pub(crate) fn role_unsupported(&self, backend: &str) -> Option<std::io::Error> {
        let what = match self.role {
            SurfaceRole::Toplevel => return None,
            SurfaceRole::Layer(_) => "layer surfaces",
            SurfaceRole::Lock => "lock surfaces",
        };
        Some(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("wisp: {backend} has no {what} (they need a Wayland compositor)")))
    }
}

/// What a window is to the window system.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SurfaceRole {
    /// An application window (an xdg-shell toplevel on Wayland).
    #[default]
    Toplevel,
    /// A desktop-shell surface the compositor places in a layer of an
    /// output: a panel, dock, wallpaper, notification or a shell's popup
    /// (`zwlr_layer_shell_v1`). Wayland only. If the compositor closes it
    /// (its output went away), the app hears [`DisplayEvent::Closed`](crate::app::DisplayEvent).
    Layer(LayerOptions),
    /// What one output shows while the session is locked
    /// (`ext_session_lock_v1`). Opening the first one asks the compositor
    /// to lock the session; open one per output. The app hears
    /// [`DisplayEvent::Locked`](crate::app::DisplayEvent) once nothing else
    /// is visible, and ends the lock with
    /// [`Ctx::unlock_session`](crate::app::Ctx::unlock_session). Wayland only.
    Lock,
}

/// The layers of an output, bottom-most first. Application windows sit
/// between `Bottom` and `Top`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Layer {
    Background,
    Bottom,
    #[default]
    Top,
    Overlay,
}

/// Output edges a layer surface is attached to; combine with `|`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Anchor(pub u32);

impl Anchor {
    pub const NONE: Anchor = Anchor(0);
    pub const TOP: Anchor = Anchor(1);
    pub const BOTTOM: Anchor = Anchor(2);
    pub const LEFT: Anchor = Anchor(4);
    pub const RIGHT: Anchor = Anchor(8);
    pub const ALL: Anchor = Anchor(15);

    pub fn contains(self, edges: Anchor) -> bool {
        self.0 & edges.0 == edges.0
    }
}

impl std::ops::BitOr for Anchor {
    type Output = Anchor;
    fn bitor(self, o: Anchor) -> Anchor {
        Anchor(self.0 | o.0)
    }
}

/// Whether a layer surface takes keyboard focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyboardMode {
    /// Never.
    #[default]
    None,
    /// All keyboard input while it is shown (on the top and overlay layers).
    Exclusive,
    /// Like a window: focused and unfocused by the user, by the
    /// compositor's rules. Compositors too old for it give `Exclusive`.
    OnDemand,
}

/// How a layer surface is placed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerOptions {
    pub layer: Layer,
    pub anchor: Anchor,
    /// Logical pixels from the anchored edge that windows should leave
    /// free (a panel's thickness). 0: the surface itself avoids other
    /// surfaces' zones. -1: it extends under them.
    pub exclusive_zone: i32,
    /// Distance from the anchored edges in logical pixels: top, right,
    /// bottom, left.
    pub margin: [i32; 4],
    pub keyboard: KeyboardMode,
    /// What the surface is for, such as `panel` or `notification`;
    /// compositors use it in their rules.
    pub namespace: String,
}

impl LayerOptions {
    pub fn new(layer: Layer, anchor: Anchor) -> Self {
        LayerOptions { layer, anchor, ..Default::default() }
    }
    pub fn exclusive_zone(mut self, z: i32) -> Self {
        self.exclusive_zone = z;
        self
    }
    /// Top, right, bottom, left.
    pub fn margin(mut self, m: [i32; 4]) -> Self {
        self.margin = m;
        self
    }
    pub fn keyboard(mut self, k: KeyboardMode) -> Self {
        self.keyboard = k;
        self
    }
    pub fn namespace(mut self, n: impl Into<String>) -> Self {
        self.namespace = n.into();
        self
    }
}

/// A monitor, as the window system describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputInfo {
    /// Connector name, such as `DP-3` (empty when the system gives none).
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    /// Top-left corner in the compositor's global space.
    pub x: i32,
    pub y: i32,
    /// The current mode in physical pixels, and its refresh rate in
    /// millihertz (0 when unknown).
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    /// Integer scale factor.
    pub scale: i32,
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
    /// The outputs changed (or were first described); every output now.
    Outputs(Vec<OutputInfo>),
    /// The compositor closed a layer surface; it will not be shown again.
    SurfaceClosed(Handle),
    /// The session is locked: only lock surfaces are visible.
    Locked,
    /// The compositor refused or ended the session lock.
    LockFinished,
}

/// Wakes the event loop from another thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// What a thread has used: tells an interface that computes from one that
/// waits for a file or a lock, or for a processor.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Usage {
    pub cpu: std::time::Duration,
    pub waits: i64,
    pub preempted: i64,
    pub page_ins: i64,
}

impl Usage {
    /// The calling thread's so far; zeros where the system does not say.
    pub fn now() -> Usage {
        #[cfg(target_os = "linux")]
        return linux::sys::thread_usage();
        #[cfg(not(target_os = "linux"))]
        Usage::default()
    }
}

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
    /// The clipboard's text. May wait for the application that has it.
    fn clipboard_get(&mut self) -> Option<String>;
    /// The clipboard's text for window `w`'s focused field. `None`: there is
    /// none, or its owner is slow and the text comes as `ImeEvent::Commit`.
    fn clipboard_paste(&mut self, _w: Handle) -> Option<String> {
        self.clipboard_get()
    }
    /// 0 while no assistive technology wants to know what the windows
    /// show; the runtime then builds no accessibility trees. Another
    /// number than before asks for every window's tree again.
    fn access_session(&self) -> u32 {
        0
    }
    /// What assistive technology should now see of these windows.
    fn update_access(&mut self, _trees: Vec<(Handle, AccessTree)>) {}
    /// Tell the input method about the window's focused text field, or
    /// that it has none.
    fn set_ime(&mut self, _w: Handle, _state: Option<ImeState>) {}
    /// Answer the last `DragOver`: whether a drop there would be taken.
    fn drag_status(&mut self, _w: Handle, _accept: bool) {}
    /// Start dragging `data` out of the window. Called while a pointer
    /// button is held; `DragEnded` follows (never, on a backend without
    /// drag and drop).
    fn start_drag(&mut self, _w: Handle, _data: DragData) {}
    /// End the session lock (the app then closes its lock windows). A
    /// backend without lock surfaces never locked, so it does nothing.
    fn unlock_session(&mut self) {}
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
    #[cfg(target_os = "wasi")]
    {
        web::open()
    }
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos", target_os = "wasi")))]
    {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "wisp: no native backend for this OS yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::{Anchor, Layer, LayerOptions, WindowOptions, clip_surrounding};

    #[test]
    fn roles_other_backends_lack_are_refused_not_faked() {
        assert!(WindowOptions::new("w").role_unsupported("X11").is_none());
        let e = WindowOptions::new("p").layer(LayerOptions::new(Layer::Top, Anchor::BOTTOM)).role_unsupported("X11").unwrap();
        assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
        assert!(e.to_string().contains("layer surfaces"));
        assert_eq!(WindowOptions::new("l").lock().role_unsupported("Windows").unwrap().kind(), std::io::ErrorKind::Unsupported);
        assert!((Anchor::LEFT | Anchor::RIGHT).contains(Anchor::RIGHT) && !Anchor::TOP.contains(Anchor::ALL));
    }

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
