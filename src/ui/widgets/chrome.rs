//! Window chrome built from ordinary widgets: drag areas, window buttons and
//! a resizable frame. Used for client-side decorations (compositors without
//! server-side decorations) and for apps that draw their own title bar.

use super::icon::{IconKind, draw_icon};
use crate::color::Color;
use crate::event::{Cursor, Event, MouseButton, PointerKind};
use crate::geom::{Point, Radii, Rect, Size};
use crate::ui::access::{Access, AccessAction, Role};
use crate::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, ResizeEdge, Widget, WindowRequest};

/// Dragging this area moves the window; double-click toggles maximize.
/// The native equivalent of Electron's `-webkit-app-region: drag`.
pub struct DragArea<M> {
    child: Vec<Element<M>>,
}

impl<M> DragArea<M> {
    pub fn new(child: Element<M>) -> Self {
        DragArea { child: vec![child] }
    }
}

impl<M> Widget<M> for DragArea<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let s = self.child[0].layout_fill(cx, bc);
        self.child[0].set_pos(Point::ZERO);
        bc.constrain(s)
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        if let Event::Pointer(p) = ev {
            if p.kind == PointerKind::Down(MouseButton::Left) {
                cx.window(if p.clicks >= 2 { WindowRequest::ToggleMaximize } else { WindowRequest::StartMove });
                return true;
            }
        }
        false
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}

/// One title-bar button that sends a window request.
pub struct ChromeButton {
    kind: IconKind,
    req: WindowRequest,
}

impl<M> Widget<M> for ChromeButton {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(Size::new(28.0, 28.0))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let t = cx.theme;
        let close = self.req == WindowRequest::Close;
        let hot = cx.is_hovered() || cx.is_active();
        let r = Rect::from_origin_size(Point::ZERO, size).inflate(-2.0);
        if hot {
            let bg = if close { t.danger } else { t.muted.shade(if t.dark { 0.08 } else { -0.06 }) };
            cx.painter.fill(r, Radii::all(r.w * 0.5), bg);
        }
        let fg = if hot && close { t.on_danger } else { t.text_muted };
        draw_icon(cx, self.kind, Point::new((size.w - 14.0) * 0.5, (size.h - 14.0) * 0.5), 14.0, 1.5, fg);
    }
    fn access(&self, _cx: &AccessCx) -> Access {
        let name = match self.req {
            WindowRequest::Minimize => "Minimize",
            WindowRequest::Close => "Close",
            _ => self.kind.name(),
        };
        Access::new(Role::Button).name(name)
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        if *ev == Event::Access(AccessAction::Click) {
            cx.window(self.req);
            return true;
        }
        let Event::Pointer(p) = ev else { return false };
        match p.kind {
            PointerKind::Down(MouseButton::Left) => {
                cx.capture_pointer();
                cx.request_paint();
                true
            }
            PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                if p.pos.x >= 0.0 && p.pos.y >= 0.0 && p.pos.x < size.w && p.pos.y < size.h {
                    cx.window(self.req);
                }
                cx.request_paint();
                true
            }
            _ => false,
        }
    }
}

/// Minimize, maximize and close buttons in a row.
pub struct WindowControls;

impl WindowControls {
    pub fn element<M: 'static>(maximized: bool) -> Element<M> {
        let b = |kind, req| Element::new(ChromeButton { kind, req });
        super::row(vec![
            b(IconKind::Minus, WindowRequest::Minimize),
            b(if maximized { IconKind::Restore } else { IconKind::Maximize }, WindowRequest::ToggleMaximize),
            b(IconKind::Close, WindowRequest::Close),
        ])
        .gap(4.0)
        .into()
    }
}

/// A standard title bar: drag area with the title and window buttons.
pub fn title_bar<M: 'static>(title: &str, maximized: bool) -> Element<M> {
    let bar = super::row(vec![
        Element::new(super::text(title.to_string()).semibold().size(13.0).no_wrap()),
        super::spacer(),
        WindowControls::element(maximized),
    ])
    .padding((12.0, 4.0));
    let bar = Element::new(super::container(Element::new(bar).fill_width())).fill_width();
    Element::new(DragArea::new(bar)).fill_width()
}

/// What the frame and the title bar take from a window's width and height.
pub(crate) fn frame_size(maximized: bool) -> (f32, f32) {
    if maximized { (0.0, 36.0) } else { (8.0, 44.0) }
}

/// Root frame for client-side decorations: a border with resize handles
/// around the content (and title bar).
pub struct Frame<M> {
    child: Vec<Element<M>>,
    border: f32,
    radius: f32,
}

impl<M> Frame<M> {
    pub fn new(child: Element<M>, maximized: bool) -> Self {
        let (border, radius) = if maximized { (0.0, 0.0) } else { (4.0, 8.0) };
        Frame { child: vec![child], border, radius }
    }
    fn edge(&self, p: Point, size: Size) -> Option<ResizeEdge> {
        let b = self.border + 4.0;
        if self.border == 0.0 {
            return None;
        }
        let (l, r, t, bo) = (p.x < b, p.x > size.w - b, p.y < b, p.y > size.h - b);
        Some(match (l, r, t, bo) {
            (true, _, true, _) => ResizeEdge::TopLeft,
            (_, true, true, _) => ResizeEdge::TopRight,
            (true, _, _, true) => ResizeEdge::BottomLeft,
            (_, true, _, true) => ResizeEdge::BottomRight,
            (true, ..) => ResizeEdge::Left,
            (_, true, ..) => ResizeEdge::Right,
            (_, _, true, _) => ResizeEdge::Top,
            (_, _, _, true) => ResizeEdge::Bottom,
            _ => return None,
        })
    }
}

impl<M> Widget<M> for Frame<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let b = self.border;
        let size = bc.max;
        let inner = Size::new((size.w - 2.0 * b).max(0.0), (size.h - 2.0 * b).max(0.0));
        self.child[0].layout_fill(cx, Constraints::tight(inner));
        self.child[0].set_pos(Point::new(b, b));
        size
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        let t = cx.theme;
        cx.painter.fill(r, Radii::all(self.radius), t.background);
        if self.border > 0.0 {
            cx.painter.border(r.inflate(-self.border + 1.0), Radii::all(self.radius), 1.0, if t.dark { Color::hex(0x404552) } else { Color::hex(0xc4c9d2) });
        }
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        if let Event::Pointer(p) = ev {
            if let PointerKind::Down(MouseButton::Left) = p.kind {
                if let Some(e) = self.edge(p.pos, size) {
                    cx.window(WindowRequest::StartResize(e));
                    return true;
                }
            }
        }
        false
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}

/// Cursor for a resize edge.
pub fn edge_cursor(e: ResizeEdge) -> Cursor {
    match e {
        ResizeEdge::Left | ResizeEdge::Right => Cursor::ResizeEW,
        ResizeEdge::Top | ResizeEdge::Bottom => Cursor::ResizeNS,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => Cursor::ResizeNWSE,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => Cursor::ResizeNESW,
    }
}

/// Which resize edge (if any) a window-space point falls on, for CSD frames.
pub fn frame_edge(p: Point, size: Size, maximized: bool) -> Option<ResizeEdge> {
    let f: Frame<()> = Frame { child: Vec::new(), border: if maximized { 0.0 } else { 4.0 }, radius: 0.0 };
    f.edge(p, size)
}
