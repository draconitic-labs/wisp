//! The widget tree: elements, layout constraints, contexts and the per-window
//! [`UiTree`] that lays out, paints and routes input.
//!
//! The model is "rebuild cheaply, repaint precisely": the app's `view`
//! function produces a fresh element tree only when app state changes. Hover,
//! focus, caret and scroll changes repaint without rebuilding, and the
//! display-list diff limits rasterization to pixels that actually changed.

pub mod access;
pub mod theme;
pub mod tooltip;
pub mod widgets;

use crate::color::Color;
use crate::event::{Cursor, DragData, DragEvent, DragKind, Event, ImeEvent, ImeState, Key, KeyEvent, PointerEvent, PointerKind};
use crate::geom::{IRect, Point, Rect, Size};
use crate::render::{DisplayList, FxHasher, Painter};
use crate::text::Fonts;
use access::{Access, AccessAction, AccessNode, AccessTree, Role};
use std::any::Any;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};
pub use theme::Theme;
pub use tooltip::{Tooltip, TooltipInfo};

/// Stable identity of a widget across rebuilds: derived from its position in
/// the tree, or from an explicit key.
pub type WidgetId = u64;

/// How much space an element wants along one axis.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Length {
    /// As small as the content allows.
    #[default]
    Shrink,
    /// Take all available space (share 1 among fill siblings).
    Fill,
    /// Take a weighted share of the free space.
    Portion(u16),
    /// Exactly this many logical pixels.
    Px(f32),
}

impl From<f32> for Length {
    fn from(v: f32) -> Self {
        Length::Px(v)
    }
}

impl Length {
    pub fn weight(&self) -> Option<f32> {
        match self {
            Length::Fill => Some(1.0),
            Length::Portion(p) => Some(*p as f32),
            _ => None,
        }
    }
}

/// Box constraints: a widget must choose a size between `min` and `max`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraints {
    pub min: Size,
    pub max: Size,
}

impl Constraints {
    pub fn tight(s: Size) -> Self {
        Constraints { min: s, max: s }
    }
    pub fn loose(max: Size) -> Self {
        Constraints { min: Size::ZERO, max }
    }
    pub fn constrain(&self, s: Size) -> Size {
        Size::new(s.w.clamp(self.min.w, self.max.w.max(self.min.w)), s.h.clamp(self.min.h, self.max.h.max(self.min.h)))
    }
    /// Remove space (padding) from both bounds.
    pub fn deflate(&self, w: f32, h: f32) -> Self {
        Constraints {
            min: Size::new((self.min.w - w).max(0.0), (self.min.h - h).max(0.0)),
            max: Size::new((self.max.w - w).max(0.0), (self.max.h - h).max(0.0)),
        }
    }
    pub fn loosen(&self) -> Self {
        Constraints { min: Size::ZERO, max: self.max }
    }
}

/// A node in the tree: a widget plus layout hints and computed geometry.
pub struct Element<M> {
    pub(crate) widget: Box<dyn Widget<M>>,
    id: WidgetId,
    key: Option<u64>,
    pub width: Length,
    pub height: Length,
    pos: Point,
    size: Size,
    access_label: Option<String>,
    tooltip: Option<Box<Tooltip>>,
}

impl<M> Element<M> {
    pub fn new(w: impl Widget<M> + 'static) -> Self {
        Element { widget: Box::new(w), id: 0, key: None, width: Length::Shrink, height: Length::Shrink, pos: Point::ZERO, size: Size::ZERO, access_label: None, tooltip: None }
    }
    /// The name a screen reader announces for this element, in place of the
    /// one it would get from its content: `icon_button(IconKind::Trash)
    /// .access_label("Delete item")`.
    pub fn access_label(mut self, name: impl Into<String>) -> Self {
        self.access_label = Some(name.into());
        self
    }
    /// A tooltip shown when the pointer rests on this element (see
    /// [`tooltip`]); an empty one shows nothing.
    pub fn tooltip(mut self, tip: impl Into<Tooltip>) -> Self {
        let tip = tip.into();
        self.tooltip = (!tip.is_empty()).then(|| Box::new(tip));
        self
    }
    pub fn width(mut self, l: impl Into<Length>) -> Self {
        self.width = l.into();
        self
    }
    pub fn height(mut self, l: impl Into<Length>) -> Self {
        self.height = l.into();
        self
    }
    pub fn fill_width(self) -> Self {
        self.width(Length::Fill)
    }
    pub fn fill_height(self) -> Self {
        self.height(Length::Fill)
    }
    pub fn fill(self) -> Self {
        self.width(Length::Fill).height(Length::Fill)
    }
    pub fn size_px(self, w: f32, h: f32) -> Self {
        self.width(w).height(h)
    }
    /// Give this element an identity that survives reordering (list items).
    pub fn key(mut self, k: impl Hash) -> Self {
        let mut h = FxHasher::default();
        k.hash(&mut h);
        self.key = Some(h.finish());
        self
    }
    pub fn id(&self) -> WidgetId {
        self.id
    }
    pub fn size(&self) -> Size {
        self.size
    }
    pub fn pos(&self) -> Point {
        self.pos
    }
    pub fn set_pos(&mut self, p: Point) {
        self.pos = p;
    }

    /// Lay out this element; containers call this for each child.
    /// `Px` lengths are applied here; `Fill` is applied by the parent, which
    /// knows whether "all available space" is meaningful (see [`Element::fill_bc`]).
    pub fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let mut c = bc;
        if let Length::Px(v) = self.width {
            let v = v.clamp(c.min.w, c.max.w.max(c.min.w));
            c.min.w = v;
            c.max.w = v;
        }
        if let Length::Px(v) = self.height {
            let v = v.clamp(c.min.h, c.max.h.max(c.min.h));
            c.min.h = v;
            c.max.h = v;
        }
        let saved = cx.id;
        cx.id = self.id;
        let s = self.widget.layout(cx, c);
        cx.id = saved;
        self.size = c.constrain(s);
        self.size
    }

    /// Constraints for this child given the parent's: axes with `Fill` or
    /// `Portion` become tight to the maximum when it is finite.
    pub fn fill_bc(&self, bc: Constraints) -> Constraints {
        let mut c = bc;
        if self.width.weight().is_some() && c.max.w.is_finite() {
            c.min.w = c.max.w;
        }
        if self.height.weight().is_some() && c.max.h.is_finite() {
            c.min.h = c.max.h;
        }
        c
    }

    /// Lay out with [`Element::fill_bc`] applied.
    pub fn layout_fill(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let c = self.fill_bc(bc);
        self.layout(cx, c)
    }

    /// Assign ids to this subtree. Widgets that create children during
    /// layout (virtual lists) call [`LayoutCx::adopt`] instead.
    fn assign_ids(&mut self, parent: WidgetId, index: usize, seen: &mut Vec<WidgetId>) {
        let mut h = FxHasher::default();
        parent.hash(&mut h);
        match self.key {
            Some(k) => {
                1u8.hash(&mut h);
                k.hash(&mut h);
            }
            None => index.hash(&mut h),
        }
        self.id = h.finish();
        seen.push(self.id);
        let id = self.id;
        for (i, c) in self.widget.children_mut().iter_mut().enumerate() {
            c.assign_ids(id, i, seen);
        }
    }

    /// Wrap in a container with padding.
    pub fn padding(self, p: impl Into<crate::geom::Insets>) -> Element<M>
    where
        M: 'static,
    {
        Element::new(widgets::container(self).padding(p))
    }

    /// Center within the available space.
    pub fn center(self) -> Element<M>
    where
        M: 'static,
    {
        Element::new(widgets::container(self).center()).fill()
    }
}

/// Behavior of a node. Implement this for custom widgets.
pub trait Widget<M> {
    /// Choose a size within `bc`, laying out and positioning any children.
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size;
    /// Draw this widget (children are drawn afterwards by the framework).
    fn paint(&self, _cx: &mut PaintCx, _size: Size) {}
    /// Draw on top of the children (scrollbars, overlays).
    fn paint_over(&self, _cx: &mut PaintCx, _size: Size) {}
    /// Handle input. Return true when handled; unhandled events bubble up.
    fn event(&mut self, _cx: &mut EventCx<M>, _ev: &Event, _size: Size) -> bool {
        false
    }
    fn children(&self) -> &[Element<M>] {
        &[]
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut []
    }
    /// Whether Tab can move keyboard focus here.
    fn focusable(&self) -> bool {
        false
    }
    /// Cursor shown while hovering this widget.
    fn cursor(&self) -> Option<Cursor> {
        None
    }
    /// Clip children (and hit testing) to this widget's bounds.
    fn clips(&self) -> bool {
        false
    }
    /// What assistive technology sees of this widget. The default,
    /// [`Role::None`], exposes the children in its place.
    fn access(&self, _cx: &AccessCx) -> Access {
        Access::default()
    }
    /// For a focused text field, what an input method needs to know, with
    /// the caret relative to the widget (the tree fills in `id`).
    fn ime(&self, _cx: &AccessCx) -> Option<ImeState> {
        None
    }
}

/// Context for [`Widget::access`] and [`Widget::ime`]: the widget's
/// persistent state.
pub struct AccessCx<'a> {
    store: &'a StateStore,
    id: WidgetId,
}

impl AccessCx<'_> {
    pub fn state<T: 'static>(&self) -> Option<&T> {
        self.store.get(self.id)
    }
}

/// `From` impls so built-in widgets convert with `.into()` and work in the
/// `col!`/`row!` macros. (A blanket impl over all widgets would overlap
/// with `From<T> for T`; custom widgets use [`Element::new`] or `.el()`.)
macro_rules! into_element {
    ($([$($g:tt)*] $t:ty),* $(,)?) => {
        $(impl<$($g)*> From<$t> for Element<M> {
            fn from(w: $t) -> Self {
                Element::new(w)
            }
        })*
    };
}

use widgets::*;
into_element!(
    [M] Text,
    [M: 'static] Flex<M>,
    [M: 'static] Stack<M>,
    [M: 'static] Container<M>,
    [M] Spacer,
    [M] Divider,
    [M: Clone + 'static] Button<M>,
    [M: 'static] Toggle<M>,
    [M: 'static] Slider<M>,
    [M] Progress,
    [M] Spinner,
    [M] Icon,
    [M: 'static] TextInput<M>,
    [M: 'static] Scroll<M>,
    [M: 'static] VirtualList<M>,
    [M] ImageView,
    [M] Canvas,
    [M: 'static] DragArea<M>,
    [M: 'static] DropTarget<M>,
    [M: 'static] DragSource<M>,
    [M: 'static] widgets::chrome::Frame<M>,
);

/// Per-widget persistent state, keyed by id; pruned when ids disappear.
#[derive(Default)]
pub struct StateStore {
    map: HashMap<WidgetId, Box<dyn Any>>,
}

impl StateStore {
    pub fn get_mut<T: Default + 'static>(&mut self, id: WidgetId) -> &mut T {
        let slot = self.map.entry(id).or_insert_with(|| Box::new(T::default()));
        if !slot.is::<T>() {
            *slot = Box::new(T::default());
        }
        slot.downcast_mut::<T>().expect("type checked above")
    }
    pub fn get<T: 'static>(&self, id: WidgetId) -> Option<&T> {
        self.map.get(&id).and_then(|b| b.downcast_ref::<T>())
    }
    fn retain(&mut self, alive: &std::collections::HashSet<WidgetId>) {
        self.map.retain(|k, _| alive.contains(k));
    }
}

/// Things widgets ask of the runtime while handling a frame.
#[derive(Default, Debug)]
pub struct Requests {
    pub paint: bool,
    pub layout: bool,
    /// Repaint on the next display frame (animations).
    pub anim_frame: bool,
    /// Deliver `Event::Timer(token)` to a widget after a delay.
    pub timers: Vec<(Duration, WidgetId, u64)>,
    pub window: Vec<WindowRequest>,
    pub clipboard_set: Option<String>,
    /// A drag to start, and the widget starting it.
    pub drag: Option<(WidgetId, DragData)>,
}

/// Window-level actions a widget can trigger (custom title bars).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    StartMove,
    StartResize(ResizeEdge),
    Minimize,
    ToggleMaximize,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

pub struct LayoutCx<'a> {
    pub fonts: &'a mut Fonts,
    pub theme: &'a Theme,
    store: &'a mut StateStore,
    id: WidgetId,
    pub scale: f32,
    seen: &'a mut Vec<WidgetId>,
}

impl LayoutCx<'_> {
    pub fn id(&self) -> WidgetId {
        self.id
    }
    /// This widget's persistent state.
    pub fn state<T: Default + 'static>(&mut self) -> &mut T {
        self.store.get_mut::<T>(self.id)
    }
    /// Give ids to a child created during layout (virtual lists).
    pub fn adopt<M>(&mut self, child: &mut Element<M>, index: usize) {
        child.assign_ids(self.id, index, self.seen);
    }
}

pub struct PaintCx<'a> {
    pub painter: Painter<'a>,
    pub theme: &'a Theme,
    store: &'a StateStore,
    id: WidgetId,
    hover: &'a [WidgetId],
    active: Option<WidgetId>,
    focus: Option<WidgetId>,
    pub window_focused: bool,
    pub now: Instant,
    /// Foreground color inherited by descendants (text without a tone).
    /// Set it in `paint`; it is restored after the children are drawn.
    pub fg: Option<Color>,
    req: &'a mut Requests,
}

impl PaintCx<'_> {
    pub fn id(&self) -> WidgetId {
        self.id
    }
    pub fn state<T: 'static>(&self) -> Option<&T> {
        self.store.get::<T>(self.id)
    }
    /// Pointer is over this widget (or a descendant).
    pub fn is_hovered(&self) -> bool {
        self.hover.contains(&self.id)
    }
    /// This widget holds the pointer (pressed and not yet released).
    pub fn is_active(&self) -> bool {
        self.active == Some(self.id)
    }
    pub fn is_focused(&self) -> bool {
        self.focus == Some(self.id)
    }
    /// Paint again on the next frame (for animation).
    pub fn request_anim_frame(&mut self) {
        self.req.anim_frame = true;
    }
    pub fn request_timer(&mut self, after: Duration, token: u64) {
        self.req.timers.push((after, self.id, token));
    }
}

/// Clipboard access available while handling events.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    /// As [`EventCx::clipboard_paste`].
    fn paste(&mut self) -> Option<String> {
        self.get()
    }
}

/// No clipboard (headless use and tests).
pub struct NoClipboard;

impl Clipboard for NoClipboard {
    fn get(&mut self) -> Option<String> {
        None
    }
}

/// Shared services passed into event routing.
pub struct Env<'a> {
    pub fonts: &'a mut Fonts,
    pub theme: &'a Theme,
    pub clipboard: &'a mut dyn Clipboard,
}

pub struct EventCx<'a, M> {
    pub fonts: &'a mut Fonts,
    pub theme: &'a Theme,
    store: &'a mut StateStore,
    id: WidgetId,
    messages: &'a mut Vec<M>,
    req: &'a mut Requests,
    focus: &'a mut FocusChange,
    capture: &'a mut Option<WidgetId>,
    clipboard: &'a mut dyn Clipboard,
    pub now: Instant,
}

/// Focus change requested during event handling.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub enum FocusChange {
    #[default]
    None,
    Set(WidgetId),
    Clear,
}

impl<M> EventCx<'_, M> {
    pub fn id(&self) -> WidgetId {
        self.id
    }
    pub fn state<T: Default + 'static>(&mut self) -> &mut T {
        self.store.get_mut::<T>(self.id)
    }
    /// Send a message to the app's `update`.
    pub fn emit(&mut self, m: M) {
        self.messages.push(m);
    }
    pub fn request_paint(&mut self) {
        self.req.paint = true;
    }
    pub fn request_layout(&mut self) {
        self.req.layout = true;
    }
    pub fn request_timer(&mut self, after: Duration, token: u64) {
        self.req.timers.push((after, self.id, token));
    }
    pub fn request_focus(&mut self) {
        *self.focus = FocusChange::Set(self.id);
    }
    pub fn release_focus(&mut self) {
        *self.focus = FocusChange::Clear;
    }
    /// Receive all pointer events until the button is released.
    pub fn capture_pointer(&mut self) {
        *self.capture = Some(self.id);
    }
    pub fn has_capture(&self) -> bool {
        *self.capture == Some(self.id)
    }
    pub fn window(&mut self, r: WindowRequest) {
        self.req.window.push(r);
    }
    pub fn clipboard_set(&mut self, text: String) {
        self.req.clipboard_set = Some(text);
    }
    /// The clipboard's text. May wait for the application that has it.
    pub fn clipboard_get(&mut self) -> Option<String> {
        self.clipboard.get()
    }
    /// The clipboard's text to insert here. `None`: there is none, or the
    /// application that has it is slow; the focused widget then gets the
    /// text as [`ImeEvent::Commit`](crate::event::ImeEvent::Commit).
    pub fn clipboard_paste(&mut self) -> Option<String> {
        self.clipboard.paste()
    }
    /// Start dragging `data` out of this widget (during a pointer press).
    /// The widget gets `DragEvent::Ended` when it is dropped or cancelled.
    pub fn start_drag(&mut self, data: DragData) {
        self.req.drag = Some((self.id, data));
    }
}

#[derive(Clone, Copy, Debug)]
struct NodeInfo {
    rect: Rect,
    parent: Option<WidgetId>,
    cursor: Option<Cursor>,
}

/// The retained tree of one window and all its interaction state.
pub struct UiTree<M> {
    root: Option<Element<M>>,
    pub store: StateStore,
    pub size: Size,
    pub scale: f32,
    focus: Option<WidgetId>,
    hover: Vec<WidgetId>,
    capture: Option<WidgetId>,
    info: HashMap<WidgetId, NodeInfo>,
    focus_order: Vec<WidgetId>,
    list: DisplayList,
    prev: DisplayList,
    pub needs_layout: bool,
    pub needs_paint: bool,
    pointer: Option<Point>,
    last_click: Option<(Instant, Point, u8)>,
    pub window_focused: bool,
    pub requests: Requests,
    /// The widget that took the drag now over the window.
    drag_target: Option<WidgetId>,
    /// The widget whose drag is under way.
    drag_source: Option<WidgetId>,
    /// Elements' tooltips, from the last layout.
    tips: HashMap<WidgetId, Tooltip>,
    tip: tooltip::TipState,
    /// The tooltip wisp draws itself (the app did not take it), and the
    /// element it belongs to.
    overlay: Option<(Element<M>, Rect)>,
}

impl<M> Default for UiTree<M> {
    fn default() -> Self {
        UiTree {
            root: None,
            store: StateStore::default(),
            size: Size::new(800.0, 600.0),
            scale: 1.0,
            focus: None,
            hover: Vec::new(),
            capture: None,
            info: HashMap::new(),
            focus_order: Vec::new(),
            list: DisplayList::default(),
            prev: DisplayList::default(),
            needs_layout: true,
            needs_paint: true,
            pointer: None,
            last_click: None,
            window_focused: true,
            requests: Requests::default(),
            drag_target: None,
            drag_source: None,
            tips: HashMap::new(),
            tip: tooltip::TipState::default(),
            overlay: None,
        }
    }
}

/// Result of painting a frame.
pub enum Damage {
    Full,
    Partial(Vec<IRect>),
}

impl<M> UiTree<M> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the tree with a freshly built one.
    pub fn set_root(&mut self, root: Element<M>) {
        self.root = Some(root);
        self.needs_layout = true;
        self.needs_paint = true;
        // Pruning happens after layout, which may add virtual children.
    }

    pub fn resize(&mut self, size: Size, scale: f32) {
        if size != self.size || scale != self.scale {
            self.size = size;
            self.scale = scale;
            self.needs_layout = true;
            self.needs_paint = true;
            self.prev.clear();
        }
    }

    pub fn focused(&self) -> Option<WidgetId> {
        self.focus
    }

    pub fn layout(&mut self, fonts: &mut Fonts, theme: &Theme) {
        let Some(root) = self.root.as_mut() else { return };
        let mut seen = Vec::new();
        root.assign_ids(0x5749_5350, 0, &mut seen);
        let mut cx = LayoutCx { fonts, theme, store: &mut self.store, id: root.id, scale: self.scale, seen: &mut seen };
        root.layout_fill(&mut cx, Constraints::tight(self.size));
        root.pos = Point::ZERO;
        if let Some((el, anchor)) = self.overlay.as_mut() {
            el.assign_ids(0x5449_5053, 0, &mut seen);
            let mut cx = LayoutCx { fonts, theme, store: &mut self.store, id: el.id, scale: self.scale, seen: &mut seen };
            let s = el.layout(&mut cx, Constraints { min: Size::ZERO, max: self.size });
            el.pos = tooltip::place_in_window(*anchor, s, self.size);
        }
        let alive: std::collections::HashSet<WidgetId> = seen.into_iter().collect();
        self.store.retain(&alive);
        self.info.clear();
        self.focus_order.clear();
        self.tips.clear();
        let viewport = Rect::from_origin_size(Point::ZERO, self.size);
        let Some(root) = self.root.as_ref() else { return };
        index_tree(root, Point::ZERO, viewport, None, &mut self.info, &mut self.focus_order, &mut self.tips);
        if let Some(f) = self.focus {
            if !alive.contains(&f) {
                self.focus = None;
            }
        }
        if let Some(c) = self.capture {
            if !alive.contains(&c) {
                self.capture = None;
            }
        }
        self.needs_layout = false;
        self.needs_paint = true;
        // Geometry changed under a still pointer: refresh hover.
        if let Some(p) = self.pointer {
            self.hover = self.hit_path(p);
        }
        self.update_tooltip();
    }

    /// Tooltips wait this long; `None` turns them off.
    pub fn set_tooltip_delay(&mut self, delay: Option<std::time::Duration>) {
        self.tip.delay = delay;
    }

    /// The tooltip to show now (call after layout).
    pub fn tooltip(&self) -> Option<TooltipInfo> {
        let id = self.tip.shown()?;
        Some(TooltipInfo { tooltip: self.tips.get(&id)?.clone(), anchor: self.info.get(&id)?.rect })
    }

    /// Draw `tip` inside the window (`None`: draw none).
    pub fn set_tooltip_overlay(&mut self, tip: Option<&TooltipInfo>)
    where
        M: 'static,
    {
        self.overlay = tip.map(|t| (tooltip::tooltip_box(&t.tooltip), t.anchor));
        self.needs_layout = true;
        self.needs_paint = true;
    }

    /// The pointer moved, the tree changed or a button went down: follow
    /// the deepest hovered element that has a tooltip.
    fn update_tooltip(&mut self) {
        let found = self.hover.iter().rev().copied().find(|id| self.tips.contains_key(id));
        if let Some((d, generation)) = self.tip.hover(found) {
            self.requests.timers.push((d, tooltip::TIMER, generation));
        }
    }

    /// Record the display list and diff it against the previous frame.
    pub fn paint(&mut self, theme: &Theme) -> Damage {
        if self.needs_layout {
            // Callers lay out first; painting stale geometry would be wrong.
            return Damage::Full;
        }
        std::mem::swap(&mut self.list, &mut self.prev);
        self.list.clear();
        let viewport = IRect::new(0, 0, (self.size.w * self.scale).ceil() as i32, (self.size.h * self.scale).ceil() as i32);
        if let Some(root) = self.root.as_ref() {
            let mut cx = PaintCx {
                painter: Painter::new(&mut self.list, self.scale, viewport),
                theme,
                store: &self.store,
                id: 0,
                hover: &self.hover,
                active: self.capture,
                focus: self.focus,
                window_focused: self.window_focused,
                now: Instant::now(),
                fg: None,
                req: &mut self.requests,
            };
            paint_tree(root, &mut cx, Point::ZERO);
            if let Some((el, _)) = &self.overlay {
                paint_tree(el, &mut cx, Point::ZERO);
            }
        }
        self.needs_paint = false;
        if self.prev.items.is_empty() {
            return Damage::Full;
        }
        Damage::Partial(self.list.damage_since(&self.prev, viewport))
    }

    pub fn display_list(&self) -> &DisplayList {
        &self.list
    }

    /// Forget the previous frame so the next paint repaints everything.
    pub fn invalidate(&mut self) {
        // `paint` swaps the lists first: the current one becomes the base
        // of the next diff, so that is the one to empty.
        self.list.clear();
        self.needs_paint = true;
    }

    /// Ids from root to the deepest widget under `p`.
    fn hit_path(&self, p: Point) -> Vec<WidgetId> {
        let mut path = Vec::new();
        if let Some(root) = &self.root {
            hit(root, Point::ZERO, p, Rect::from_origin_size(Point::ZERO, self.size), &mut path);
        }
        path.reverse();
        path
    }

    /// Cursor for the current hover position.
    pub fn cursor(&self) -> Cursor {
        if let Some(c) = self.capture {
            if let Some(cur) = self.info.get(&c).and_then(|i| i.cursor) {
                return cur;
            }
        }
        for id in self.hover.iter().rev() {
            if let Some(c) = self.info.get(id).and_then(|i| i.cursor) {
                return c;
            }
        }
        Cursor::Default
    }

    fn ancestors(&self, id: WidgetId) -> Vec<WidgetId> {
        let mut v = vec![id];
        let mut cur = id;
        while let Some(p) = self.info.get(&cur).and_then(|i| i.parent) {
            v.push(p);
            cur = p;
        }
        v
    }

    /// Deliver `ev` to widget `id`, translating pointer positions to local.
    fn deliver(&mut self, id: WidgetId, ev: &Event, env: &mut Env, out: &mut Vec<M>, focus: &mut FocusChange) -> bool {
        let Some(info) = self.info.get(&id).copied() else { return false };
        let ev = match ev {
            Event::Pointer(pe) => Event::Pointer(PointerEvent { pos: pe.pos - info.rect.origin(), ..*pe }),
            Event::Drag(DragEvent::Over { pos, kind }) => Event::Drag(DragEvent::Over { pos: *pos - info.rect.origin(), kind: *kind }),
            Event::Drag(DragEvent::Drop { pos, data }) => Event::Drag(DragEvent::Drop { pos: *pos - info.rect.origin(), data: data.clone() }),
            other => other.clone(),
        };
        let Some(root) = self.root.as_mut() else { return false };
        let Some(el) = find_mut(root, id) else { return false };
        let size = el.size;
        let mut cx = EventCx {
            fonts: env.fonts,
            theme: env.theme,
            store: &mut self.store,
            id,
            messages: out,
            req: &mut self.requests,
            focus,
            capture: &mut self.capture,
            clipboard: env.clipboard,
            now: Instant::now(),
        };
        el.widget.event(&mut cx, &ev, size)
    }

    fn apply_focus(&mut self, change: FocusChange, env: &mut Env, out: &mut Vec<M>) {
        let new = match change {
            FocusChange::None => return,
            FocusChange::Set(id) => Some(id),
            FocusChange::Clear => None,
        };
        if new == self.focus {
            return;
        }
        let mut ignore = FocusChange::None;
        if let Some(old) = self.focus.take() {
            self.deliver(old, &Event::FocusLost, env, out, &mut ignore);
        }
        self.focus = new;
        if let Some(n) = new {
            self.deliver(n, &Event::FocusGained, env, out, &mut ignore);
        }
        self.needs_paint = true;
    }

    /// Route a pointer event (window coordinates). Returns messages emitted.
    pub fn pointer(&mut self, mut pe: PointerEvent, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if pe.kind == PointerKind::Leave {
            self.pointer = None;
            if self.capture.is_none() && !self.hover.is_empty() {
                self.hover.clear();
                self.needs_paint = true;
            }
            self.update_tooltip();
            return out;
        }
        self.pointer = Some(pe.pos);
        if let PointerKind::Down(_) = pe.kind {
            self.tip.press();
            let now = Instant::now();
            let clicks = match self.last_click {
                Some((t, p, n)) if now.duration_since(t) < Duration::from_millis(450) && (p.x - pe.pos.x).abs() < 4.0 && (p.y - pe.pos.y).abs() < 4.0 => n.saturating_add(1),
                _ => 1,
            };
            self.last_click = Some((now, pe.pos, clicks));
            pe.clicks = clicks;
        }
        let path = self.hit_path(pe.pos);
        if path != self.hover && self.capture.is_none() {
            self.hover = path.clone();
            self.needs_paint = true;
        }
        let ev = Event::Pointer(pe);
        if let Some(c) = self.capture {
            self.deliver(c, &ev, env, &mut out, &mut focus);
            if let PointerKind::Up(_) = pe.kind {
                self.capture = None;
                self.hover = path;
                self.needs_paint = true;
            }
        } else {
            let was_capture = self.capture;
            for &id in path.iter().rev() {
                if self.deliver(id, &ev, env, &mut out, &mut focus) {
                    break;
                }
            }
            if self.capture != was_capture {
                self.needs_paint = true;
            }
            // Clicking outside the focused widget blurs it.
            if let PointerKind::Down(_) = pe.kind {
                if focus == FocusChange::None {
                    if let Some(f) = self.focus {
                        if !path.contains(&f) {
                            focus = FocusChange::Clear;
                        }
                    }
                }
            }
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        self.update_tooltip();
        out
    }

    /// Route a key event to the focused widget, bubbling to its ancestors.
    /// Returns messages and whether anything handled it.
    pub fn key(&mut self, ke: KeyEvent, env: &mut Env) -> (Vec<M>, bool) {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        let mut handled = false;
        let ev = Event::Key(ke.clone());
        if let Some(f) = self.focus {
            for id in self.ancestors(f) {
                if self.deliver(id, &ev, env, &mut out, &mut focus) {
                    handled = true;
                    break;
                }
            }
        }
        if !handled && ke.key == Key::Tab && !ke.mods.ctrl && !ke.mods.alt {
            self.move_focus(!ke.mods.shift, &mut focus);
            handled = true;
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        (out, handled)
    }

    /// Send text (paste from IME etc.) to the focused widget.
    pub fn text(&mut self, text: String, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if let Some(f) = self.focus {
            self.deliver(f, &Event::Text(text), env, &mut out, &mut focus);
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    /// A drag moved to `pos` (window coordinates). The deepest widget there
    /// that takes it becomes the target; returns whether there is one.
    pub fn drag_over(&mut self, pos: Point, kind: DragKind, env: &mut Env) -> (Vec<M>, bool) {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        let ev = Event::Drag(DragEvent::Over { pos, kind });
        let mut target = None;
        for id in self.hit_path(pos).into_iter().rev() {
            if self.deliver(id, &ev, env, &mut out, &mut focus) {
                target = Some(id);
                break;
            }
        }
        if target != self.drag_target {
            if let Some(old) = self.drag_target {
                self.deliver(old, &Event::Drag(DragEvent::Leave), env, &mut out, &mut focus);
            }
            self.drag_target = target;
            self.needs_paint = true;
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        (out, target.is_some())
    }

    /// The drag left the window or was cancelled.
    pub fn drag_leave(&mut self, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if let Some(t) = self.drag_target.take() {
            self.deliver(t, &Event::Drag(DragEvent::Leave), env, &mut out, &mut focus);
            self.needs_paint = true;
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    /// Data dropped at `pos`: it goes to the widget that took the drag.
    pub fn drop_data(&mut self, pos: Point, data: DragData, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if let Some(t) = self.drag_target.take() {
            self.deliver(t, &Event::Drag(DragEvent::Drop { pos, data }), env, &mut out, &mut focus);
            self.needs_paint = true;
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    /// A drag a widget here started has ended.
    pub fn drag_ended(&mut self, accepted: bool, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if let Some(s) = self.drag_source.take() {
            self.deliver(s, &Event::Drag(DragEvent::Ended { accepted }), env, &mut out, &mut focus);
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    /// Send an input method's change to the focused widget.
    pub fn ime(&mut self, ev: ImeEvent, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if let Some(f) = self.focus {
            self.deliver(f, &Event::Ime(ev), env, &mut out, &mut focus);
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    /// What the input method should know: the focused widget's text field,
    /// if it has one, with the caret in window coordinates.
    pub fn ime_state(&self) -> Option<ImeState> {
        let id = self.focus?;
        let el = find(self.root.as_ref()?, id)?;
        let mut st = el.widget.ime(&AccessCx { store: &self.store, id })?;
        st.id = id;
        st.caret = st.caret.translate(self.info.get(&id)?.rect.origin());
        Some(st)
    }

    /// Deliver a widget timer.
    pub fn timer(&mut self, id: WidgetId, token: u64, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        if id == tooltip::TIMER {
            self.tip.timer(token);
            return out;
        }
        let mut focus = FocusChange::None;
        self.deliver(id, &Event::Timer(token), env, &mut out, &mut focus);
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    fn move_focus(&mut self, forward: bool, focus: &mut FocusChange) {
        if self.focus_order.is_empty() {
            return;
        }
        let n = self.focus_order.len();
        let cur = self.focus.and_then(|f| self.focus_order.iter().position(|&x| x == f));
        let next = match (cur, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        *focus = FocusChange::Set(self.focus_order[next]);
    }

    /// Focus a widget by id (e.g. to focus an input on startup).
    pub fn set_focus(&mut self, id: Option<WidgetId>) {
        self.focus = id;
        self.needs_paint = true;
    }

    /// The first focusable widget, in tree order.
    pub fn first_focusable(&self) -> Option<WidgetId> {
        self.focus_order.first().copied()
    }

    /// The window as assistive technology sees it (call after layout).
    pub fn access_tree(&self, title: &str) -> AccessTree {
        let mut t = AccessTree { title: title.to_string(), active: self.window_focused, size: self.size, ..Default::default() };
        if let Some(root) = &self.root {
            let mut top = Vec::new();
            access_walk(root, None, &self.store, &self.info, &mut t.nodes, &mut top);
            t.children = top;
        }
        t.focus = self.focus.filter(|f| t.nodes.contains_key(f));
        t
    }

    /// Carry out a request from assistive technology. Returns messages
    /// emitted.
    pub fn access_action(&mut self, id: WidgetId, action: AccessAction, env: &mut Env) -> Vec<M> {
        let mut out = Vec::new();
        let mut focus = FocusChange::None;
        if action == AccessAction::Focus {
            if self.focus_order.contains(&id) {
                focus = FocusChange::Set(id);
            }
        } else {
            self.deliver(id, &Event::Access(action), env, &mut out, &mut focus);
        }
        self.apply_focus(focus, env, &mut out);
        self.absorb_requests();
        out
    }

    fn absorb_requests(&mut self) {
        if std::mem::take(&mut self.requests.layout) {
            self.needs_layout = true;
        }
        if std::mem::take(&mut self.requests.paint) {
            self.needs_paint = true;
        }
        // The platform owns the pointer once a drag starts: no release
        // comes back on Wayland.
        if let Some((id, _)) = &self.requests.drag {
            self.drag_source = Some(*id);
            self.capture = None;
            self.needs_paint = true;
        }
    }
}

fn index_tree<M>(el: &Element<M>, origin: Point, clip: Rect, parent: Option<WidgetId>, info: &mut HashMap<WidgetId, NodeInfo>, focus: &mut Vec<WidgetId>, tips: &mut HashMap<WidgetId, Tooltip>) {
    let rect = Rect::from_origin_size(origin + el.pos, el.size);
    let visible = rect.intersect(&clip);
    info.insert(el.id, NodeInfo { rect, parent, cursor: el.widget.cursor() });
    if let Some(t) = &el.tooltip {
        tips.insert(el.id, (**t).clone());
    }
    if el.widget.focusable() && !visible.is_empty() {
        focus.push(el.id);
    }
    let child_clip = if el.widget.clips() { clip.intersect(&rect) } else { clip };
    for c in el.widget.children() {
        index_tree(c, rect.origin(), child_clip, Some(el.id), info, focus, tips);
    }
}

/// Add the exposed nodes of `el`'s subtree under `parent`.
fn access_walk<M>(el: &Element<M>, parent: Option<WidgetId>, store: &StateStore, info: &HashMap<WidgetId, NodeInfo>, nodes: &mut HashMap<WidgetId, AccessNode>, siblings: &mut Vec<WidgetId>) {
    let mut a = el.widget.access(&AccessCx { store, id: el.id });
    if let Some(l) = &el.access_label {
        a.name = l.clone();
    }
    if a.role == Role::None {
        for c in el.widget.children() {
            access_walk(c, parent, store, info, nodes, siblings);
        }
        return;
    }
    let mut children = Vec::new();
    if a.role.is_leaf() {
        if a.name.is_empty() {
            // Text inside names the control; icons only when there is none.
            let (mut text, mut other) = (Vec::new(), Vec::new());
            for c in el.widget.children() {
                content_names(c, store, &mut text, &mut other);
            }
            a.name = if text.is_empty() { other } else { text }.join(" ");
        }
    } else {
        for c in el.widget.children() {
            access_walk(c, Some(el.id), store, info, nodes, &mut children);
        }
    }
    let bounds = info.get(&el.id).map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |i| i.rect);
    siblings.push(el.id);
    nodes.insert(el.id, AccessNode { access: a, parent, children, bounds, focusable: el.widget.focusable() });
}

/// The names inside a control: labels' text, and other names apart.
fn content_names<M>(el: &Element<M>, store: &StateStore, text: &mut Vec<String>, other: &mut Vec<String>) {
    let mut a = el.widget.access(&AccessCx { store, id: el.id });
    if let Some(l) = &el.access_label {
        a.name = l.clone();
    }
    if !a.name.is_empty() {
        if a.role == Role::Label { text } else { other }.push(a.name);
        return;
    }
    for c in el.widget.children() {
        content_names(c, store, text, other);
    }
}

fn paint_tree<M>(el: &Element<M>, cx: &mut PaintCx, origin: Point) {
    let abs = origin + el.pos;
    let rect = Rect::from_origin_size(abs, el.size);
    let clip = {
        let c = cx.painter.clip_rect();
        Rect::new(c.x + cx.painter.origin().x, c.y + cx.painter.origin().y, c.w, c.h)
    };
    // Cull subtrees entirely outside the visible region (generous margin for shadows).
    if !rect.inflate(48.0).intersects(&clip) {
        return;
    }
    cx.painter.set_origin(abs);
    cx.id = el.id;
    let saved_fg = cx.fg;
    el.widget.paint(cx, el.size);
    let clips = el.widget.clips();
    if clips {
        cx.painter.push_clip(Rect::from_origin_size(Point::ZERO, el.size));
    }
    for c in el.widget.children() {
        paint_tree(c, cx, abs);
    }
    cx.painter.set_origin(abs);
    if clips {
        cx.painter.pop_clip();
    }
    cx.id = el.id;
    el.widget.paint_over(cx, el.size);
    cx.fg = saved_fg;
}

fn hit<M>(el: &Element<M>, origin: Point, p: Point, clip: Rect, path: &mut Vec<WidgetId>) -> bool {
    let rect = Rect::from_origin_size(origin + el.pos, el.size);
    if !clip.contains(p) {
        return false;
    }
    let inside = rect.contains(p);
    let child_clip = if el.widget.clips() { clip.intersect(&rect) } else { clip };
    if el.widget.clips() && !inside {
        return false;
    }
    for c in el.widget.children().iter().rev() {
        if hit(c, rect.origin(), p, child_clip, path) {
            path.push(el.id);
            return true;
        }
    }
    if inside {
        path.push(el.id);
        return true;
    }
    false
}

fn find<M>(el: &Element<M>, id: WidgetId) -> Option<&Element<M>> {
    if el.id == id {
        return Some(el);
    }
    el.widget.children().iter().find_map(|c| find(c, id))
}

fn find_mut<M>(el: &mut Element<M>, id: WidgetId) -> Option<&mut Element<M>> {
    if el.id == id {
        return Some(el);
    }
    for c in el.widget.children_mut() {
        if let Some(f) = find_mut(c, id) {
            return Some(f);
        }
    }
    None
}
