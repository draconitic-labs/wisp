//! An offscreen backend: windows are pixmaps, events are injected. Used for
//! snapshot tests, screenshots and rendering without a display.

use super::{Anchor, Backend, Handle, OutputInfo, PlatformEvent, SurfaceRole, WindowOptions, Waker};
use crate::event::{Cursor, DragData, ImeState};
use crate::geom::{IRect, Size};
use crate::render::Pixmap;
use crate::render::raster::Target;
use crate::ui::WindowRequest;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub struct HeadlessWindow {
    pub pixmap: Pixmap,
    pub title: String,
    pub cursor: Cursor,
    pub scale: f32,
    pub opts: WindowOptions,
    /// Damage rectangles of the most recent present (for tests).
    pub last_damage: Vec<IRect>,
    pub frames: u64,
}

pub struct HeadlessBackend {
    pub windows: HashMap<Handle, HeadlessWindow>,
    next: Handle,
    scale: f32,
    pub pending: Vec<PlatformEvent>,
    pub clipboard: Option<String>,
    pub requests: Vec<(Handle, WindowRequest)>,
    /// What the input method was last told, per window.
    pub ime: HashMap<Handle, ImeState>,
    /// The answer to the last drag over each window.
    pub drag_accepted: HashMap<Handle, bool>,
    /// Drags started from each window and not yet ended.
    pub drags: HashMap<Handle, DragData>,
    /// The outputs layer and lock surfaces are placed on: one 1920×1080
    /// `HEADLESS-1` unless a test changes it before opening windows.
    pub outputs: Vec<OutputInfo>,
    /// A lock window is open and the session counts as locked.
    pub locked: bool,
}

impl HeadlessBackend {
    pub fn new(scale: f32) -> Self {
        let outputs = vec![OutputInfo { name: "HEADLESS-1".into(), description: "wisp headless output".into(), width: 1920, height: 1080, refresh_mhz: 60_000, scale: 1, ..Default::default() }];
        HeadlessBackend {
            windows: HashMap::new(),
            next: 1,
            scale,
            pending: vec![PlatformEvent::Outputs(outputs.clone())],
            clipboard: None,
            requests: Vec::new(),
            ime: HashMap::new(),
            drag_accepted: HashMap::new(),
            drags: HashMap::new(),
            outputs,
            locked: false,
        }
    }

    /// The size a compositor would give a window: a layer surface fills the
    /// dimensions it is anchored across, a lock surface its whole output.
    fn placed_size(&self, opts: &WindowOptions) -> std::io::Result<Size> {
        let output = match &opts.output {
            Some(name) => self.outputs.iter().find(|o| &o.name == name).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("no output named {name}")))?,
            None => self.outputs.first().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no outputs"))?,
        };
        let s = output.scale.max(1) as f32;
        let (ow, oh) = (output.width as f32 / s, output.height as f32 / s);
        Ok(match &opts.role {
            SurfaceRole::Toplevel => opts.size,
            SurfaceRole::Lock => Size::new(ow, oh),
            SurfaceRole::Layer(l) => {
                let [top, right, bottom, left] = l.margin.map(|m| m as f32);
                let w = if l.anchor.contains(Anchor::LEFT | Anchor::RIGHT) { ow - left - right } else { opts.size.w };
                let h = if l.anchor.contains(Anchor::TOP | Anchor::BOTTOM) { oh - top - bottom } else { opts.size.h };
                Size::new(w.max(1.0), h.max(1.0))
            }
        })
    }
}

impl Backend for HeadlessBackend {
    fn create_window(&mut self, opts: &WindowOptions) -> std::io::Result<Handle> {
        let size = self.placed_size(opts)?;
        let h = self.next;
        self.next += 1;
        let (pw, ph) = ((size.w * self.scale).ceil() as i32, (size.h * self.scale).ceil() as i32);
        self.windows.insert(
            h,
            HeadlessWindow { pixmap: Pixmap::new(pw, ph), title: opts.title.clone(), cursor: Cursor::Default, scale: self.scale, opts: opts.clone(), last_damage: Vec::new(), frames: 0 },
        );
        self.pending.push(PlatformEvent::Configure { window: h, size, scale: self.scale, maximized: false });
        if opts.role == SurfaceRole::Lock && !self.locked {
            self.locked = true;
            self.pending.push(PlatformEvent::Locked);
        }
        Ok(h)
    }
    fn destroy_window(&mut self, w: Handle) {
        self.windows.remove(&w);
    }
    fn set_title(&mut self, w: Handle, title: &str) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.title = title.to_string();
        }
    }
    fn set_cursor(&mut self, w: Handle, cursor: Cursor) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.cursor = cursor;
        }
    }
    fn window_request(&mut self, w: Handle, r: WindowRequest) {
        self.requests.push((w, r));
    }
    fn needs_client_decorations(&self, _w: Handle) -> bool {
        false
    }
    fn can_present(&self, _w: Handle) -> bool {
        true
    }
    fn present(&mut self, w: Handle, damage: Option<&[IRect]>, draw: &mut dyn FnMut(&mut Target, &[IRect])) {
        let Some(win) = self.windows.get_mut(&w) else { return };
        let full = [IRect::new(0, 0, win.pixmap.width, win.pixmap.height)];
        let rects = damage.unwrap_or(&full);
        draw(&mut win.pixmap.target(), rects);
        win.last_damage = rects.to_vec();
        win.frames += 1;
    }
    fn request_frame(&mut self, _w: Handle) {}
    fn wait(&mut self, _timeout: Option<Duration>, out: &mut Vec<PlatformEvent>) -> std::io::Result<()> {
        out.append(&mut self.pending);
        Ok(())
    }
    fn waker(&self) -> Waker {
        Arc::new(|| {})
    }
    fn clipboard_set(&mut self, text: String) {
        self.clipboard = Some(text);
    }
    fn clipboard_get(&mut self) -> Option<String> {
        self.clipboard.clone()
    }
    fn set_ime(&mut self, w: Handle, state: Option<ImeState>) {
        match state {
            Some(st) => self.ime.insert(w, st),
            None => self.ime.remove(&w),
        };
    }
    fn drag_status(&mut self, w: Handle, accept: bool) {
        self.drag_accepted.insert(w, accept);
    }
    fn start_drag(&mut self, w: Handle, data: DragData) {
        self.drags.insert(w, data);
    }
    fn unlock_session(&mut self) {
        self.locked = false;
    }
}
