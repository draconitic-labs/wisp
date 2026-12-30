//! The application runtime: the [`App`] trait, the [`Ctx`] handed to
//! `update`, and the event loop.
//!
//! One thread owns the UI. The loop sleeps in the backend until input, a
//! timer, or a message from another thread arrives; nothing runs while the
//! app is idle (no polling, no periodic ticks).

use crate::event::{Cursor, DragData, DragKind, ImeEvent, ImeState, Key, KeyEvent, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Size};
use crate::platform::{Backend, Handle, OutputInfo, PlatformEvent, SurfaceRole, Usage, WindowOptions, Waker};
use crate::render::Renderer;
use crate::text::Fonts;
use crate::ui::widgets::chrome::{Frame, edge_cursor, frame_edge, title_bar};
use crate::ui::access::{AccessAction, AccessTree};
use crate::ui::{Clipboard, Damage, Element, Env, Theme, TooltipInfo, UiTree, WidgetId, WindowRequest};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Identifies one of the app's windows. The first window is [`WindowId::MAIN`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u32);

impl WindowId {
    pub const MAIN: WindowId = WindowId(0);
}

/// An application: state, an update function and a view function.
pub trait App: Sized + 'static {
    /// What widgets, timers and background tasks send to `update`.
    type Message: Send + 'static;

    /// Change state in response to a message.
    fn update(&mut self, msg: Self::Message, cx: &mut Ctx<Self::Message>);

    /// Describe the UI of `window` for the current state.
    fn view(&self, window: WindowId) -> Element<Self::Message>;

    /// Called once before the first frame.
    fn init(&mut self, _cx: &mut Ctx<Self::Message>) {}

    fn theme(&self) -> Theme {
        Theme::light()
    }

    /// Called once, before anything is drawn: put fonts that ship inside
    /// the program in place of the system's ([`Fonts::embed`]).
    fn fonts(&self, _fonts: &mut Fonts) {}

    /// Key presses no widget handled (application shortcuts).
    fn on_key(&mut self, _key: &KeyEvent, _window: WindowId) -> Option<Self::Message> {
        None
    }

    /// `window` opened, or changed size: the room there is for its view, in
    /// logical pixels. A message returned here arrives before the view is
    /// built, so an app can lay itself out differently in a narrow window.
    fn on_resize(&mut self, _window: WindowId, _size: Size) -> Option<Self::Message> {
        None
    }

    /// The user asked to close `window`. Return false to keep it open.
    fn close_requested(&mut self, _window: WindowId, _cx: &mut Ctx<Self::Message>) -> bool {
        true
    }

    /// Something about the display as a whole changed: the outputs, a
    /// layer surface the compositor closed, or the session lock. Apps that
    /// open only ordinary windows can ignore it.
    fn display(&mut self, _event: DisplayEvent, _cx: &mut Ctx<Self::Message>) {}

    /// A tooltip appeared, changed or went away (`None`) in `window`
    /// (see [`crate::ui::tooltip`]). Return true to show it yourself, in a
    /// surface of your own (a panel's tooltips go outside the panel);
    /// false lets wisp draw it inside the window.
    fn tooltip(&mut self, _window: WindowId, _tip: Option<&TooltipInfo>, _cx: &mut Ctx<Self::Message>) -> bool {
        false
    }

    /// How long the pointer rests on an element before its tooltip shows;
    /// `None` turns tooltips off. Read when a window opens.
    fn tooltip_delay(&self) -> Option<Duration> {
        Some(crate::ui::tooltip::DEFAULT_DELAY)
    }
}

/// Events about the display as a whole, delivered to [`App::display`].
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayEvent {
    /// Every output now. Sent once the backend knows them, and again on each
    /// change (a monitor plugged in, removed or reconfigured).
    Outputs(Vec<OutputInfo>),
    /// The compositor closed this layer surface (for example, its output
    /// went away). wisp has already closed the window; open a new one to
    /// show it again.
    Closed(WindowId),
    /// The session is locked: the compositor shows only the app's lock
    /// surfaces until [`Ctx::unlock_session`].
    Locked,
    /// The compositor refused the lock or ended it. wisp has closed the
    /// lock windows.
    LockFinished,
}

/// Sends messages to the app from any thread.
pub struct Proxy<M> {
    queue: Arc<Mutex<VecDeque<M>>>,
    waker: Waker,
}

impl<M> Clone for Proxy<M> {
    fn clone(&self) -> Self {
        Proxy { queue: self.queue.clone(), waker: self.waker.clone() }
    }
}

impl<M: Send> Proxy<M> {
    pub fn send(&self, m: M) {
        // A poisoned lock means another sender panicked mid-push; the queue
        // itself is still valid, so keep delivering.
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(m);
        (self.waker)();
    }
}

enum Command<M> {
    Quit,
    Open(WindowId, WindowOptions),
    Close(WindowId),
    Title(WindowId, String),
    After(Duration, M),
    Clipboard(String),
    Unlock,
}

/// Handed to [`App::update`] and [`App::init`] to cause effects.
pub struct Ctx<'a, M> {
    commands: &'a mut Vec<Command<M>>,
    next_window: &'a mut u32,
    proxy: &'a Proxy<M>,
    /// The windows this update can change; `None` for all of them.
    only: Option<Vec<WindowId>>,
}

impl<M: Send + 'static> Ctx<'_, M> {
    /// Promise that this update changes the view of no window but
    /// `windows` (and ones it opens), so the others are not built again.
    /// Without this, `App::view` runs for every window after each update.
    pub fn changes_only(&mut self, windows: impl IntoIterator<Item = WindowId>) {
        self.only = Some(windows.into_iter().collect());
    }
    /// Exit the event loop after this update.
    pub fn quit(&mut self) {
        self.commands.push(Command::Quit);
    }
    /// Open another window; `App::view` is called with the returned id.
    pub fn open_window(&mut self, opts: WindowOptions) -> WindowId {
        let id = WindowId(*self.next_window);
        *self.next_window += 1;
        self.commands.push(Command::Open(id, opts));
        id
    }
    pub fn close_window(&mut self, id: WindowId) {
        self.commands.push(Command::Close(id));
    }
    pub fn set_title(&mut self, id: WindowId, title: impl Into<String>) {
        self.commands.push(Command::Title(id, title.into()));
    }
    /// Deliver `msg` after `delay`.
    pub fn after(&mut self, delay: Duration, msg: M) {
        self.commands.push(Command::After(delay, msg));
    }
    /// Run `f` on a background thread and deliver its result as a message.
    pub fn spawn(&mut self, f: impl FnOnce() -> M + Send + 'static) {
        let p = self.proxy.clone();
        // A page has no threads; the work waits for a turn of its own.
        #[cfg(target_os = "wasi")]
        crate::platform::web::later(move || p.send(f()));
        #[cfg(not(target_os = "wasi"))]
        std::thread::spawn(move || p.send(f()));
    }
    /// A handle for sending messages from other threads.
    pub fn proxy(&self) -> Proxy<M> {
        self.proxy.clone()
    }
    pub fn set_clipboard(&mut self, text: impl Into<String>) {
        self.commands.push(Command::Clipboard(text.into()));
    }
    /// End the session lock and close every lock window (see
    /// [`SurfaceRole::Lock`]).
    pub fn unlock_session(&mut self) {
        self.commands.push(Command::Unlock);
    }
}

struct Win<M> {
    id: WindowId,
    handle: Handle,
    tree: UiTree<M>,
    title: String,
    /// The app asked for decorations; `csd` says whether wisp draws them.
    decorations: bool,
    /// A lock surface, closed when the lock ends.
    lock: bool,
    /// Undrawn pixels stay transparent.
    transparent: bool,
    csd: bool,
    maximized: bool,
    /// What the app was last told of the room for its view.
    room: Option<Size>,
    configured: bool,
    needs_rebuild: bool,
    anim: bool,
    full_redraw: bool,
    cursor: Cursor,
    /// Painted since assistive technology last saw the window.
    access_stale: bool,
    /// What the backend was last told for the input method.
    ime_sent: Option<ImeState>,
    /// The tooltip the app was last told of.
    tip_sent: Option<TooltipInfo>,
}

struct BackendClipboard<'a>(&'a mut dyn Backend, Handle);

impl Clipboard for BackendClipboard<'_> {
    fn get(&mut self) -> Option<String> {
        self.0.clipboard_get()
    }
    fn paste(&mut self) -> Option<String> {
        self.0.clipboard_paste(self.1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TimerKey(WindowId, WidgetId, u64);

/// Everything except the backend: shared by the live loop and [`Headless`].
pub(crate) struct Core<A: App> {
    pub app: A,
    pub fonts: Fonts,
    renderer: Renderer,
    theme: Theme,
    wins: Vec<Win<A::Message>>,
    commands: Vec<Command<A::Message>>,
    next_window: u32,
    proxy: Proxy<A::Message>,
    quit: bool,
    app_timers: Vec<(Instant, A::Message)>,
    widget_timers: HashMap<TimerKey, Instant>,
    /// The accessibility session the windows were last described to.
    access_session: u32,
    /// The longest step of this turn of the event loop, if one was long.
    slowest: Option<(Duration, &'static str, String)>,
}

impl<A: App> Core<A> {
    fn new(app: A, waker: Waker) -> Self {
        let theme = app.theme();
        let mut fonts = Fonts::system();
        app.fonts(&mut fonts);
        if !fonts.has_fonts() {
            eprintln!("wisp: no TrueType fonts found; text will be invisible (set WISP_FONT=/path/to/font.ttf)");
        }
        Core {
            app,
            fonts,
            renderer: Renderer::default(),
            theme,
            wins: Vec::new(),
            commands: Vec::new(),
            next_window: 1,
            proxy: Proxy { queue: Arc::new(Mutex::new(VecDeque::new())), waker },
            quit: false,
            app_timers: Vec::new(),
            widget_timers: HashMap::new(),
            access_session: 0,
            slowest: None,
        }
    }

    /// Notes how long `what` took for window `i`, for [`report`].
    fn took(&mut self, since: Instant, what: &'static str, i: usize) {
        let d = since.elapsed();
        if d >= SLOW_STEP && self.slowest.as_ref().is_none_or(|s| s.0 < d) {
            self.slowest = Some((d, what, self.wins[i].title.clone()));
        }
    }

    fn init(&mut self, first: Option<WindowOptions>, backend: &mut dyn Backend) -> std::io::Result<()> {
        if let Some(opts) = first {
            self.open_window(WindowId::MAIN, opts, backend)?;
        }
        let mut cmds = std::mem::take(&mut self.commands);
        let mut cx = Ctx { commands: &mut cmds, next_window: &mut self.next_window, proxy: &self.proxy, only: None };
        self.app.init(&mut cx);
        self.commands = cmds;
        self.process_commands(backend);
        Ok(())
    }

    fn open_window(&mut self, id: WindowId, opts: WindowOptions, backend: &mut dyn Backend) -> std::io::Result<()> {
        let handle = backend.create_window(&opts)?;
        let csd = opts.decorations && opts.role == SurfaceRole::Toplevel && backend.needs_client_decorations(handle);
        let mut tree = UiTree::new();
        tree.resize(opts.size, 1.0);
        tree.set_tooltip_delay(self.app.tooltip_delay());
        self.wins.push(Win {
            id,
            handle,
            tree,
            title: opts.title.clone(),
            decorations: opts.decorations && opts.role == SurfaceRole::Toplevel,
            lock: opts.role == SurfaceRole::Lock,
            transparent: opts.transparent || opts.invisible,
            csd,
            maximized: false,
            room: None,
            configured: false,
            needs_rebuild: true,
            anim: false,
            full_redraw: true,
            cursor: Cursor::Default,
            access_stale: true,
            ime_sent: None,
            tip_sent: None,
        });
        Ok(())
    }

    fn win_by_handle(&mut self, h: Handle) -> Option<usize> {
        self.wins.iter().position(|w| w.handle == h)
    }

    fn update_app(&mut self, msgs: Vec<A::Message>) {
        if msgs.is_empty() {
            return;
        }
        let mut cmds = std::mem::take(&mut self.commands);
        let mut only = Some(Vec::new());
        for m in msgs {
            let mut cx = Ctx { commands: &mut cmds, next_window: &mut self.next_window, proxy: &self.proxy, only: None };
            self.app.update(m, &mut cx);
            only = only.zip(cx.only).map(|(mut all, o)| {
                all.extend(o);
                all
            });
        }
        self.commands = cmds;
        let theme = self.app.theme();
        let theme_changed = theme != self.theme;
        self.theme = theme;
        for w in &mut self.wins {
            w.needs_rebuild |= theme_changed || only.as_ref().is_none_or(|o| o.contains(&w.id));
            if theme_changed {
                w.full_redraw = true;
            }
        }
    }

    fn process_commands(&mut self, backend: &mut dyn Backend) {
        while !self.commands.is_empty() {
            for c in std::mem::take(&mut self.commands) {
                match c {
                    Command::Quit => self.quit = true,
                    Command::Open(id, opts) => {
                        if let Err(e) = self.open_window(id, opts, backend) {
                            eprintln!("wisp: could not open window: {e}");
                        }
                    }
                    Command::Close(id) => self.close_window(id, backend),
                    Command::Title(id, t) => {
                        if let Some(w) = self.wins.iter_mut().find(|w| w.id == id) {
                            backend.set_title(w.handle, &t);
                            w.title = t;
                            w.needs_rebuild |= w.csd;
                        }
                    }
                    Command::After(d, m) => self.app_timers.push((Instant::now() + d, m)),
                    Command::Clipboard(t) => backend.clipboard_set(t),
                    Command::Unlock => {
                        backend.unlock_session();
                        self.close_lock_windows(backend);
                    }
                }
            }
        }
    }

    fn close_window(&mut self, id: WindowId, backend: &mut dyn Backend) {
        if let Some(i) = self.wins.iter().position(|w| w.id == id) {
            let w = self.wins.remove(i);
            backend.destroy_window(w.handle);
            self.widget_timers.retain(|k, _| k.0 != id);
            if w.tip_sent.is_some() {
                self.tell_tooltip(id, None);
            }
        }
    }

    /// Tells the app of `window`'s tooltip; returns whether it shows it.
    fn tell_tooltip(&mut self, window: WindowId, tip: Option<&TooltipInfo>) -> bool {
        let mut cmds = std::mem::take(&mut self.commands);
        let mut cx = Ctx { commands: &mut cmds, next_window: &mut self.next_window, proxy: &self.proxy, only: None };
        let taken = self.app.tooltip(window, tip, &mut cx);
        self.commands = cmds;
        for w in &mut self.wins {
            w.needs_rebuild = true;
        }
        taken
    }

    /// Tells the app of tooltips that appeared, changed or went away since
    /// the last call. Returns whether anything changed (the windows then
    /// need another update).
    fn sync_tooltips(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.wins.len() {
            let w = &self.wins[i];
            if w.tree.needs_layout {
                continue;
            }
            let now = w.tree.tooltip();
            if now == w.tip_sent {
                continue;
            }
            let id = w.id;
            let taken = self.tell_tooltip(id, now.as_ref());
            if let Some(w) = self.wins.iter_mut().find(|w| w.id == id) {
                w.tree.set_tooltip_overlay(if taken { None } else { now.as_ref() });
                w.tip_sent = now;
            }
            changed = true;
        }
        changed
    }

    fn close_lock_windows(&mut self, backend: &mut dyn Backend) {
        let locks: Vec<WindowId> = self.wins.iter().filter(|w| w.lock).map(|w| w.id).collect();
        for id in locks {
            self.close_window(id, backend);
        }
    }

    fn display_event(&mut self, ev: DisplayEvent) {
        let mut cmds = std::mem::take(&mut self.commands);
        let mut cx = Ctx { commands: &mut cmds, next_window: &mut self.next_window, proxy: &self.proxy, only: None };
        self.app.display(ev, &mut cx);
        self.commands = cmds;
        for w in &mut self.wins {
            w.needs_rebuild = true;
        }
    }

    fn rebuild(&mut self, i: usize) {
        let w = &mut self.wins[i];
        let mut root = self.app.view(w.id);
        if w.csd {
            root = Element::new(Frame::new(
                crate::ui::widgets::column(vec![title_bar(&w.title, w.maximized), root.fill()]).into(),
                w.maximized,
            ));
        }
        w.tree.set_root(root);
        w.needs_rebuild = false;
    }

    /// Rebuild, lay out, paint and present every window that needs it.
    fn update_windows(&mut self, backend: &mut dyn Backend) {
        for i in 0..self.wins.len() {
            // Compositors may switch decoration mode after mapping.
            let w = &mut self.wins[i];
            let csd = w.decorations && backend.needs_client_decorations(w.handle);
            if csd != w.csd {
                w.csd = csd;
                w.needs_rebuild = true;
                w.full_redraw = true;
            }
            if self.wins[i].needs_rebuild {
                let t = Instant::now();
                self.rebuild(i);
                self.took(t, "view", i);
            }
            let w = &mut self.wins[i];
            if !w.configured {
                continue;
            }
            let t0 = Instant::now();
            if w.tree.needs_layout {
                w.tree.layout(&mut self.fonts, &self.theme);
            }
            self.took(t0, "layout", i);
            let w = &mut self.wins[i];
            for (d, id, token) in std::mem::take(&mut w.tree.requests.timers) {
                self.widget_timers.insert(TimerKey(w.id, id, token), Instant::now() + d);
            }
            if !(w.tree.needs_paint || w.full_redraw) || !backend.can_present(w.handle) {
                continue;
            }
            if w.full_redraw {
                w.tree.invalidate();
            }
            let t1 = Instant::now();
            let damage = w.tree.paint(&self.theme);
            w.access_stale = true;
            let t2 = Instant::now();
            let anim = std::mem::take(&mut w.tree.requests.anim_frame);
            for (d, id, token) in std::mem::take(&mut w.tree.requests.timers) {
                self.widget_timers.insert(TimerKey(w.id, id, token), Instant::now() + d);
            }
            let rects: Option<Vec<IRect>> = match damage {
                Damage::Full => None,
                Damage::Partial(v) => Some(v),
            };
            let skip = matches!(&rects, Some(v) if v.is_empty());
            if !skip {
                let list = w.tree.display_list();
                let renderer = &mut self.renderer;
                let fonts = &self.fonts;
                // Client-side frames have rounded, transparent corners.
                let bg = if w.csd || w.transparent { crate::color::Color::TRANSPARENT } else { self.theme.background };
                let mut drawn = 0i64;
                backend.present(w.handle, rects.as_deref(), &mut |target, regions| {
                    drawn = regions.iter().map(|r| r.area()).sum();
                    renderer.render(list, target, regions, fonts, bg);
                });
                if stats_enabled() {
                    let t3 = Instant::now();
                    eprintln!(
                        "wisp: frame layout {:>6.2}ms  paint {:>6.2}ms  render+present {:>6.2}ms  items {:>4}  pixels {}",
                        (t1 - t0).as_secs_f64() * 1e3,
                        (t2 - t1).as_secs_f64() * 1e3,
                        (t3 - t2).as_secs_f64() * 1e3,
                        list.items.len(),
                        drawn
                    );
                }
            }
            w.full_redraw = false;
            w.anim = anim;
            if anim {
                backend.request_frame(w.handle);
            }
            self.took(t1, "drawing", i);
        }
        // Assistive technology sees what was just painted; one that has just
        // begun to listen sees every window. A tree not yet laid out has no
        // widget ids; it is sent once it is painted.
        let session = backend.access_session();
        let fresh = session != self.access_session;
        self.access_session = session;
        if session != 0 {
            let mut trees = Vec::new();
            for w in &mut self.wins {
                if (w.access_stale || fresh) && !w.tree.needs_layout {
                    trees.push((w.handle, w.tree.access_tree(&w.title)));
                    w.access_stale = false;
                }
            }
            if fresh || !trees.is_empty() {
                backend.update_access(trees);
            }
        }
        // The input method follows the focused text field.
        for w in &mut self.wins {
            if !w.tree.needs_layout {
                let ime = w.tree.ime_state();
                if ime != w.ime_sent {
                    backend.set_ime(w.handle, ime.clone());
                    w.ime_sent = ime;
                }
            }
        }
    }

    fn route_messages(&mut self, i: usize, backend: &mut dyn Backend) {
        let w = &mut self.wins[i];
        if let Some(t) = w.tree.requests.clipboard_set.take() {
            backend.clipboard_set(t);
        }
        if let Some((_, data)) = w.tree.requests.drag.take() {
            backend.start_drag(w.handle, data);
        }
        let reqs = std::mem::take(&mut w.tree.requests.window);
        let (id, handle) = (w.id, w.handle);
        for r in reqs {
            if r == WindowRequest::Close {
                self.request_close(id, backend);
            } else {
                backend.window_request(handle, r);
            }
        }
    }

    fn request_close(&mut self, id: WindowId, backend: &mut dyn Backend) {
        let mut cmds = std::mem::take(&mut self.commands);
        let mut cx = Ctx { commands: &mut cmds, next_window: &mut self.next_window, proxy: &self.proxy, only: None };
        let close = self.app.close_requested(id, &mut cx);
        self.commands = cmds;
        if close {
            self.close_window(id, backend);
        }
        for w in &mut self.wins {
            w.needs_rebuild = true;
        }
    }

    fn handle_event(&mut self, ev: PlatformEvent, backend: &mut dyn Backend) {
        match ev {
            PlatformEvent::Configure { window, size, scale, maximized } => {
                let Some(i) = self.win_by_handle(window) else { return };
                let w = &mut self.wins[i];
                if w.maximized != maximized && w.csd {
                    w.needs_rebuild = true;
                }
                w.maximized = maximized;
                w.configured = true;
                w.tree.resize(size, scale);
                w.full_redraw = true;
                let (fw, fh) = if w.csd { crate::ui::widgets::frame_size(maximized) } else { (0.0, 0.0) };
                let room = Size::new((size.w - fw).max(0.0), (size.h - fh).max(0.0));
                if w.room.replace(room) != Some(room) {
                    let id = w.id;
                    let msg = self.app.on_resize(id, room);
                    self.update_app(msg.into_iter().collect());
                }
            }
            PlatformEvent::CloseRequested(h) => {
                if let Some(i) = self.win_by_handle(h) {
                    let id = self.wins[i].id;
                    self.request_close(id, backend);
                }
            }
            PlatformEvent::Frame(h) => {
                if let Some(i) = self.win_by_handle(h) {
                    if self.wins[i].anim {
                        self.wins[i].tree.needs_paint = true;
                    }
                }
            }
            PlatformEvent::Expose(h) => {
                if let Some(i) = self.win_by_handle(h) {
                    self.wins[i].full_redraw = true;
                }
            }
            PlatformEvent::Focus(h, focused) => {
                if let Some(i) = self.win_by_handle(h) {
                    let t = &mut self.wins[i].tree;
                    t.window_focused = focused;
                    t.needs_paint = true;
                }
            }
            PlatformEvent::Pointer(h, pe) => self.pointer(h, pe, backend),
            PlatformEvent::Outputs(list) => self.display_event(DisplayEvent::Outputs(list)),
            PlatformEvent::SurfaceClosed(h) => {
                if let Some(i) = self.win_by_handle(h) {
                    let id = self.wins[i].id;
                    self.close_window(id, backend);
                    self.display_event(DisplayEvent::Closed(id));
                }
            }
            PlatformEvent::Locked => self.display_event(DisplayEvent::Locked),
            PlatformEvent::LockFinished => {
                self.close_lock_windows(backend);
                self.display_event(DisplayEvent::LockFinished);
            }
            PlatformEvent::Access(h, id, action) => {
                let Some(i) = self.win_by_handle(h) else { return };
                let msgs = {
                    let w = &mut self.wins[i];
                    let mut clip = BackendClipboard(backend, h);
                    let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                    w.tree.access_action(id, action, &mut env)
                };
                self.route_messages(i, backend);
                self.update_app(msgs);
            }
            PlatformEvent::DragOver(h, pos, kind) => {
                let Some(i) = self.win_by_handle(h) else { return };
                let (msgs, accept) = {
                    let w = &mut self.wins[i];
                    let mut clip = BackendClipboard(backend, h);
                    let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                    w.tree.drag_over(pos, kind, &mut env)
                };
                backend.drag_status(h, accept);
                self.route_messages(i, backend);
                self.update_app(msgs);
            }
            PlatformEvent::DragLeave(h) | PlatformEvent::Drop(h, ..) | PlatformEvent::DragEnded(h, _) => {
                let Some(i) = self.win_by_handle(h) else { return };
                let msgs = {
                    let w = &mut self.wins[i];
                    let mut clip = BackendClipboard(backend, h);
                    let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                    match ev {
                        PlatformEvent::Drop(_, pos, data) => w.tree.drop_data(pos, data, &mut env),
                        PlatformEvent::DragEnded(_, accepted) => w.tree.drag_ended(accepted, &mut env),
                        _ => w.tree.drag_leave(&mut env),
                    }
                };
                self.route_messages(i, backend);
                self.update_app(msgs);
            }
            PlatformEvent::Ime(h, ev) => {
                let Some(i) = self.win_by_handle(h) else { return };
                let msgs = {
                    let w = &mut self.wins[i];
                    let mut clip = BackendClipboard(backend, h);
                    let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                    w.tree.ime(ev, &mut env)
                };
                self.route_messages(i, backend);
                self.update_app(msgs);
            }
            PlatformEvent::Key(h, ke) => {
                let Some(i) = self.win_by_handle(h) else { return };
                let (msgs, handled) = {
                    let w = &mut self.wins[i];
                    let mut clip = BackendClipboard(backend, h);
                    let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                    w.tree.key(ke.clone(), &mut env)
                };
                let id = self.wins[i].id;
                self.route_messages(i, backend);
                let mut msgs = msgs;
                if !handled {
                    if let Some(m) = self.app.on_key(&ke, id) {
                        msgs.push(m);
                    }
                }
                self.update_app(msgs);
            }
        }
    }

    fn pointer(&mut self, h: Handle, pe: PointerEvent, backend: &mut dyn Backend) {
        let Some(i) = self.win_by_handle(h) else { return };
        let msgs = {
            let w = &mut self.wins[i];
            let mut clip = BackendClipboard(backend, h);
            let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
            w.tree.pointer(pe, &mut env)
        };
        self.route_messages(i, backend);
        self.update_app(msgs);
        // The window may have closed in response.
        let Some(i) = self.win_by_handle(h) else { return };
        let w = &mut self.wins[i];
        let mut cursor = w.tree.cursor();
        if w.csd && pe.kind != PointerKind::Leave {
            if let Some(e) = frame_edge(pe.pos, w.tree.size, w.maximized) {
                cursor = edge_cursor(e);
            }
        }
        if cursor != w.cursor {
            w.cursor = cursor;
            backend.set_cursor(w.handle, cursor);
        }
    }

    fn drain_proxy(&mut self) {
        let msgs: Vec<A::Message> = self.proxy.queue.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        self.update_app(msgs);
    }

    fn fire_timers(&mut self, backend: &mut dyn Backend) {
        let now = Instant::now();
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.app_timers.len() {
            if self.app_timers[i].0 <= now {
                due.push(self.app_timers.swap_remove(i).1);
            } else {
                i += 1;
            }
        }
        self.update_app(due);
        let fired: Vec<TimerKey> = self.widget_timers.iter().filter(|(_, t)| **t <= now).map(|(k, _)| *k).collect();
        for k in fired {
            self.widget_timers.remove(&k);
            let Some(i) = self.wins.iter().position(|w| w.id == k.0) else { continue };
            let msgs = {
                let w = &mut self.wins[i];
                let mut clip = BackendClipboard(backend, w.handle);
                let mut env = Env { fonts: &mut self.fonts, theme: &self.theme, clipboard: &mut clip };
                w.tree.timer(k.1, k.2, &mut env)
            };
            self.route_messages(i, backend);
            self.update_app(msgs);
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        let a = self.app_timers.iter().map(|t| t.0).min();
        let b = self.widget_timers.values().copied().min();
        match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn step(&mut self, backend: &mut dyn Backend, events: Vec<PlatformEvent>) {
        for ev in events {
            self.handle_event(ev, backend);
        }
        self.drain_proxy();
        self.fire_timers(backend);
        self.process_commands(backend);
    }
}

/// `WISP_STATS=1` prints per-frame timings to stderr.
fn stats_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WISP_STATS").is_some_and(|v| v != "0"))
}

/// Run an app until its last window closes or it calls [`Ctx::quit`].
pub fn run<A: App>(app: A, opts: WindowOptions) -> std::io::Result<()> {
    #[cfg(target_os = "wasi")]
    return run_in_page(app, Some(opts));
    #[cfg(not(target_os = "wasi"))]
    run_native(app, Some(opts))
}

/// In a web page: set the app up and return; the page turns the loop
/// (`platform::web`).
#[cfg(target_os = "wasi")]
fn run_in_page<A: App>(app: A, first: Option<WindowOptions>) -> std::io::Result<()> {
    let mut backend = crate::platform::default_backend()?;
    let until_quit = first.is_none();
    let mut core = Core::new(app, backend.waker());
    core.init(first, backend.as_mut())?;
    let mut events = Vec::new();
    let mut done = false;
    crate::platform::web::keep_running(move || {
        if done {
            return None;
        }
        let _ = backend.wait(None, &mut events);
        core.step(backend.as_mut(), std::mem::take(&mut events));
        core.process_commands(backend.as_mut());
        if core.quit || (core.wins.is_empty() && !until_quit) {
            done = true;
            return None;
        }
        core.update_windows(backend.as_mut());
        for _ in 0..3 {
            if !core.sync_tooltips() {
                break;
            }
            core.process_commands(backend.as_mut());
            core.update_windows(backend.as_mut());
        }
        core.slowest = None;
        core.next_deadline().map(|d| d.saturating_duration_since(Instant::now()))
    });
    Ok(())
}

#[cfg(not(target_os = "wasi"))]
fn run_native<A: App>(app: A, first: Option<WindowOptions>) -> std::io::Result<()> {
    let mut backend = crate::platform::default_backend()?;
    run_loop(app, first, backend.as_mut())
}

/// Run with a specific backend.
pub fn run_with<A: App>(app: A, opts: WindowOptions, backend: &mut dyn Backend) -> std::io::Result<()> {
    run_loop(app, Some(opts), backend)
}

/// Run an app that starts with no wisp window, until it calls [`Ctx::quit`].
///
/// For apps whose windows come from an add-on (see [`crate::ext`]), such as
/// a webview: the loop keeps running while no wisp window is open, so the
/// app decides when it is done. [`App::init`] runs first. Windows opened
/// with [`Ctx::open_window`] work as in [`run`]; there is no
/// [`WindowId::MAIN`] unless the app opens one.
pub fn run_until_quit<A: App>(app: A) -> std::io::Result<()> {
    #[cfg(target_os = "wasi")]
    return run_in_page(app, None);
    #[cfg(not(target_os = "wasi"))]
    run_native(app, None)
}

/// [`run_until_quit`] with a specific backend.
pub fn run_until_quit_with<A: App>(app: A, backend: &mut dyn Backend) -> std::io::Result<()> {
    run_loop(app, None, backend)
}

/// A turn of the event loop this long is reported on stderr: the app looked
/// frozen, and its display server may have given up on it.
const SLOW_TURN: Duration = Duration::from_millis(300);
/// A step this long is named in that report.
const SLOW_STEP: Duration = Duration::from_millis(100);

/// Why a turn took `busy`, `step` of it before drawing: its longest step,
/// and whether the thread computed (`used` near `busy`), waited for
/// something (few waits), or for a processor (preempted often).
fn report(busy: Duration, step: Duration, slowest: Option<(Duration, &str, String)>, used: Usage) -> String {
    let mut s = format!("wisp: not responding for {} ms ({} ms in events and messages, {} ms in drawing", busy.as_millis(), step.as_millis(), (busy - step).as_millis());
    if let Some((d, what, title)) = slowest {
        s += &format!("; longest the {what} of \"{title}\", {} ms", d.as_millis());
    }
    s + &format!("; ran {} ms, waited {}, preempted {}, page-ins {})", used.cpu.as_millis(), used.waits, used.preempted, used.page_ins)
}

/// The event loop. With a first window it ends when the last window closes;
/// without one, only on [`Ctx::quit`].
fn run_loop<A: App>(app: A, first: Option<WindowOptions>, backend: &mut dyn Backend) -> std::io::Result<()> {
    let until_quit = first.is_none();
    let mut core = Core::new(app, backend.waker());
    core.init(first, backend)?;
    let mut events = Vec::new();
    let mut woke = Instant::now();
    let mut stepped = woke;
    let mut before = Usage::now();
    loop {
        core.process_commands(backend);
        if core.quit || (core.wins.is_empty() && !until_quit) {
            return Ok(());
        }
        core.update_windows(backend);
        // A tooltip the app shows itself opens or changes its surface now.
        for _ in 0..3 {
            if !core.sync_tooltips() {
                break;
            }
            core.process_commands(backend);
            core.update_windows(backend);
        }
        let timeout = core.next_deadline().map(|d| d.saturating_duration_since(Instant::now()));
        let busy = woke.elapsed();
        if busy >= SLOW_TURN {
            let now = Usage::now();
            let used = Usage {
                cpu: now.cpu.saturating_sub(before.cpu),
                waits: now.waits - before.waits,
                preempted: now.preempted - before.preempted,
                page_ins: now.page_ins - before.page_ins,
            };
            eprintln!("{}", report(busy, stepped - woke, core.slowest.take(), used));
        }
        core.slowest = None;
        backend.wait(timeout, &mut events)?;
        woke = Instant::now();
        before = Usage::now();
        let batch = std::mem::take(&mut events);
        core.step(backend, batch);
        stepped = Instant::now();
    }
}

/// Drive an app without a display: render frames to pixmaps and inject
/// input. For snapshot tests, screenshots and CI.
pub struct Headless<A: App> {
    core: Core<A>,
    backend: crate::platform::headless::HeadlessBackend,
}

impl<A: App> Headless<A> {
    pub fn new(app: A, opts: WindowOptions, scale: f32) -> Self {
        let mut backend = crate::platform::headless::HeadlessBackend::new(scale);
        let mut core = Core::new(app, Arc::new(|| {}));
        core.init(Some(opts), &mut backend).expect("headless window creation cannot fail");
        let mut h = Headless { core, backend };
        h.settle();
        h
    }

    /// Like [`run_until_quit`]: no window until the app opens one (from
    /// [`App::init`] or later).
    pub fn without_window(app: A, scale: f32) -> Self {
        let backend = crate::platform::headless::HeadlessBackend::new(scale);
        let core = Core::new(app, Arc::new(|| {}));
        let mut h = Headless { core, backend };
        h.core.init(None, &mut h.backend).expect("headless init cannot fail");
        h.settle();
        h
    }

    /// Process pending events, messages and timers that are due, then render.
    pub fn settle(&mut self) {
        for _ in 0..8 {
            let mut events = Vec::new();
            let _ = Backend::wait(&mut self.backend, None, &mut events);
            self.core.step(&mut self.backend, events);
            self.core.update_windows(&mut self.backend);
            for _ in 0..3 {
                if !self.core.sync_tooltips() {
                    break;
                }
                self.core.process_commands(&mut self.backend);
                self.core.update_windows(&mut self.backend);
            }
            if self.backend.pending.is_empty() && self.core.proxy.queue.lock().map(|q| q.is_empty()).unwrap_or(true) {
                break;
            }
        }
    }

    fn handle(&self, w: WindowId) -> Option<Handle> {
        self.core.wins.iter().find(|x| x.id == w).map(|x| x.handle)
    }

    /// The last rendered frame of a window.
    pub fn pixmap(&self, w: WindowId) -> Option<&crate::render::Pixmap> {
        self.handle(w).and_then(|h| self.backend.windows.get(&h)).map(|x| &x.pixmap)
    }

    /// Damage rectangles of the last present (device pixels).
    pub fn last_damage(&self, w: WindowId) -> Vec<IRect> {
        self.handle(w).and_then(|h| self.backend.windows.get(&h)).map(|x| x.last_damage.clone()).unwrap_or_default()
    }

    pub fn app(&self) -> &A {
        &self.core.app
    }

    /// The tooltip `w` shows now (wisp's own or the app's).
    pub fn tooltip(&self, w: WindowId) -> Option<TooltipInfo> {
        self.core.wins.iter().find(|x| x.id == w).and_then(|x| x.tip_sent.clone())
    }

    pub fn send(&mut self, m: A::Message) {
        self.core.update_app(vec![m]);
        self.core.process_commands(&mut self.backend);
        self.settle();
    }

    fn inject(&mut self, w: WindowId, ev: impl FnOnce(Handle) -> PlatformEvent) {
        if let Some(h) = self.handle(w) {
            self.backend.pending.push(ev(h));
            self.settle();
        }
    }

    pub fn pointer(&mut self, w: WindowId, kind: PointerKind, pos: Point) {
        self.inject(w, |h| PlatformEvent::Pointer(h, PointerEvent { kind, pos, mods: Default::default(), clicks: 1 }));
    }

    /// Move, press and release the left button at `pos` (logical pixels).
    pub fn click(&mut self, w: WindowId, pos: Point) {
        use crate::event::MouseButton;
        self.pointer(w, PointerKind::Move, pos);
        self.pointer(w, PointerKind::Down(MouseButton::Left), pos);
        self.pointer(w, PointerKind::Up(MouseButton::Left), pos);
    }

    pub fn key(&mut self, w: WindowId, ke: KeyEvent) {
        self.inject(w, |h| PlatformEvent::Key(h, ke));
    }

    /// Type text into the focused widget, one key event per character.
    /// Types `s`; a line break presses Enter.
    pub fn type_text(&mut self, w: WindowId, s: &str) {
        for c in s.chars() {
            let (key, text) = if c == '\n' { (Key::Enter, None) } else { (Key::Char(c), Some(c.to_string())) };
            self.key(w, KeyEvent { key, text, mods: Default::default(), repeat: false });
        }
    }
    pub fn resize(&mut self, w: WindowId, size: Size) {
        let scale = self.backend.windows.values().next().map(|x| x.scale).unwrap_or(1.0);
        if let Some(h) = self.handle(w) {
            if let Some(win) = self.backend.windows.get_mut(&h) {
                win.pixmap = crate::render::Pixmap::new((size.w * scale).ceil() as i32, (size.h * scale).ceil() as i32);
            }
        }
        self.inject(w, |h| PlatformEvent::Configure { window: h, size, scale, maximized: false });
    }

    pub fn clipboard(&self) -> Option<&str> {
        self.backend.clipboard.as_deref()
    }

    /// What assistive technology sees of a window now.
    pub fn access_tree(&self, w: WindowId) -> Option<AccessTree> {
        self.core.wins.iter().find(|x| x.id == w).map(|x| x.tree.access_tree(&x.title))
    }

    /// Act as an input method would on the focused text field.
    pub fn ime(&mut self, w: WindowId, ev: ImeEvent) {
        self.inject(w, |h| PlatformEvent::Ime(h, ev));
    }

    /// A drag from elsewhere moved to `pos`; returns whether a widget there
    /// takes it.
    pub fn drag_over(&mut self, w: WindowId, pos: Point, kind: DragKind) -> bool {
        self.inject(w, |h| PlatformEvent::DragOver(h, pos, kind));
        self.handle(w).is_some_and(|h| self.backend.drag_accepted.get(&h) == Some(&true))
    }

    pub fn drag_leave(&mut self, w: WindowId) {
        self.inject(w, PlatformEvent::DragLeave);
    }

    /// Drop data where the last `drag_over` was.
    pub fn drop_data(&mut self, w: WindowId, pos: Point, data: DragData) {
        self.inject(w, |h| PlatformEvent::Drop(h, pos, data));
    }

    /// The drag a widget in this window started, if any.
    pub fn dragging(&self, w: WindowId) -> Option<DragData> {
        self.handle(w).and_then(|h| self.backend.drags.get(&h).cloned())
    }

    /// End the drag a widget started, as a target would.
    pub fn end_drag(&mut self, w: WindowId, accepted: bool) {
        if let Some(h) = self.handle(w) {
            self.backend.drags.remove(&h);
        }
        self.inject(w, |h| PlatformEvent::DragEnded(h, accepted));
    }

    /// What the input method was last told about a window's focused field.
    pub fn ime_state(&self, w: WindowId) -> Option<ImeState> {
        self.handle(w).and_then(|h| self.backend.ime.get(&h).cloned())
    }

    /// Act as assistive technology would: press, focus, set a value.
    pub fn access_action(&mut self, w: WindowId, id: WidgetId, action: AccessAction) {
        self.inject(w, |h| PlatformEvent::Access(h, id, action));
    }

    /// The app's open windows, in the order they were opened.
    pub fn windows(&self) -> Vec<WindowId> {
        self.core.wins.iter().map(|w| w.id).collect()
    }

    /// The options a window was opened with.
    pub fn window_options(&self, w: WindowId) -> Option<&WindowOptions> {
        self.handle(w).and_then(|h| self.backend.windows.get(&h)).map(|x| &x.opts)
    }

    /// Whether a lock window is open and the unlock has not come.
    pub fn locked(&self) -> bool {
        self.backend.locked
    }

    /// Act as the compositor closing a layer surface, as when its output
    /// is unplugged.
    pub fn compositor_closes(&mut self, w: WindowId) {
        self.inject(w, PlatformEvent::SurfaceClosed);
    }

    /// Act as the compositor reporting its outputs anew, as when a monitor
    /// is plugged in, removed or reconfigured. Starts as one 1920×1080
    /// output named `HEADLESS-1`.
    pub fn set_outputs(&mut self, outputs: Vec<crate::platform::OutputInfo>) {
        self.backend.outputs.clone_from(&outputs);
        self.backend.pending.push(PlatformEvent::Outputs(outputs));
        self.settle();
    }

    /// The outputs the headless compositor reports.
    pub fn outputs(&self) -> &[crate::platform::OutputInfo] {
        &self.backend.outputs
    }

    /// Act as the compositor ending a session lock by itself.
    pub fn compositor_ends_lock(&mut self) {
        self.backend.locked = false;
        self.backend.pending.push(PlatformEvent::LockFinished);
        self.settle();
    }

    /// Write a window's last frame as PNG.
    pub fn save_png(&self, w: WindowId, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        let p = self.pixmap(w).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such window"))?;
        std::fs::write(path, p.to_png())
    }

    /// Pixel at device coordinates as straight RGBA.
    pub fn pixel(&self, w: WindowId, x: i32, y: i32) -> Option<crate::color::Color> {
        let p = self.pixmap(w)?;
        if x < 0 || y < 0 || x >= p.width || y >= p.height {
            return None;
        }
        Some(crate::color::Color::from_premul(p.data[(y * p.width + x) as usize]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slow;

    impl App for Slow {
        type Message = ();
        fn update(&mut self, _: (), _: &mut Ctx<()>) {}
        fn view(&self, _: WindowId) -> Element<()> {
            std::thread::sleep(Duration::from_millis(120));
            crate::ui::widgets::gap(1.0)
        }
    }

    #[test]
    fn a_slow_turn_names_its_longest_step() {
        let h = Headless::new(Slow, WindowOptions::new("panel"), 1.0);
        let (d, what, title) = h.core.slowest.clone().expect("noted");
        assert!(d >= Duration::from_millis(120));
        assert_eq!((what, title.as_str()), ("view", "panel"));
        let used = Usage { cpu: Duration::from_millis(3), waits: 1, preempted: 2, page_ins: 0 };
        let ms = Duration::from_millis;
        assert_eq!(
            report(ms(400), ms(1), Some((ms(390), what, title)), used),
            "wisp: not responding for 400 ms (1 ms in events and messages, 399 ms in drawing; longest the view of \"panel\", 390 ms; ran 3 ms, waited 1, preempted 2, page-ins 0)"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn usage_tells_work_from_waiting() {
        let a = Usage::now();
        std::thread::sleep(Duration::from_millis(60));
        let b = Usage::now();
        assert!(b.cpu - a.cpu < Duration::from_millis(30) && b.waits > a.waits);
        let t = Instant::now();
        while Usage::now().cpu - b.cpu < Duration::from_millis(30) {
            assert!(t.elapsed() < Duration::from_secs(20));
        }
    }
}
