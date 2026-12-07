//! Drag and drop: a place to drop files or text onto, and content to drag
//! out of the app (or to another place in it).

use crate::event::{Cursor, DragData, DragEvent, DragKind, Event, MouseButton, PointerKind};
use crate::geom::{Point, Radii, Rect, Size};
use crate::ui::{Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

/// Lay out the single child to fill the space given, at the origin.
fn layout_child<M>(child: &mut [Element<M>], cx: &mut LayoutCx, bc: Constraints) -> Size {
    let Some(c) = child.first_mut() else { return bc.min };
    let s = c.layout_fill(cx, bc);
    c.set_pos(Point::ZERO);
    bc.constrain(s)
}

/// Content that takes dropped files or text. It is outlined while a drag
/// it would take is over it.
pub struct DropTarget<M> {
    child: Vec<Element<M>>,
    on_drop: Option<Box<dyn Fn(DragData) -> M>>,
    only: Option<DragKind>,
}

/// Whether a drag this target takes is over it.
#[derive(Default)]
struct Hovered(bool);

impl<M> DropTarget<M> {
    pub fn new(child: Element<M>) -> Self {
        DropTarget { child: vec![child], on_drop: None, only: None }
    }
    /// Message for what is dropped. Without one nothing is taken.
    pub fn on_drop(mut self, f: impl Fn(DragData) -> M + 'static) -> Self {
        self.on_drop = Some(Box::new(f));
        self
    }
    /// Take only files, or only text (both by default).
    pub fn only(mut self, kind: DragKind) -> Self {
        self.only = Some(kind);
        self
    }
    fn takes(&self, kind: DragKind) -> bool {
        self.on_drop.is_some() && self.only.is_none_or(|k| k == kind)
    }
}

impl<M> Widget<M> for DropTarget<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        layout_child(&mut self.child, cx, bc)
    }
    fn paint_over(&self, cx: &mut PaintCx, size: Size) {
        if cx.state::<Hovered>().is_some_and(|h| h.0) {
            let t = cx.theme;
            let r = Rect::from_origin_size(Point::ZERO, size);
            cx.painter.fill(r, Radii::all(t.radius), t.selection.with_alpha(0.35));
            cx.painter.border(r, Radii::all(t.radius), 2.0, t.focus);
        }
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        let Event::Drag(d) = ev else { return false };
        let hover = |cx: &mut EventCx<M>, on: bool| {
            if cx.state::<Hovered>().0 != on {
                cx.state::<Hovered>().0 = on;
                cx.request_paint();
            }
        };
        match d {
            DragEvent::Over { kind, .. } => {
                let takes = self.takes(*kind);
                hover(cx, takes);
                takes
            }
            DragEvent::Leave => {
                hover(cx, false);
                true
            }
            DragEvent::Drop { data, .. } => {
                hover(cx, false);
                // A list of links that are not all local files arrives as
                // text, which a files-only target does not take.
                if let Some(f) = self.on_drop.as_ref().filter(|_| self.only.is_none_or(|k| k == data.kind())) {
                    cx.emit(f(data.clone()));
                }
                true
            }
            DragEvent::Ended { .. } => false,
        }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}

/// Content the user can drag, carrying `data`, to another app or to a
/// [`DropTarget`] in this one. A press that moves a few pixels starts the
/// drag. Interactive children (buttons) keep their own presses.
pub struct DragSource<M> {
    child: Vec<Element<M>>,
    data: DragData,
    on_end: Option<Box<dyn Fn(bool) -> M>>,
}

/// Where the press that may become a drag began.
#[derive(Default)]
struct Press(Option<Point>);

/// How far a press moves before it becomes a drag (logical pixels).
const DRAG_DISTANCE: f32 = 4.0;

impl<M> DragSource<M> {
    pub fn new(data: DragData, child: Element<M>) -> Self {
        DragSource { child: vec![child], data, on_end: None }
    }
    /// Message when the drag ends: true if a target took it.
    pub fn on_end(mut self, f: impl Fn(bool) -> M + 'static) -> Self {
        self.on_end = Some(Box::new(f));
        self
    }
}

impl<M> Widget<M> for DragSource<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        layout_child(&mut self.child, cx, bc)
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Grab)
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.state::<Press>().0 = Some(p.pos);
                    cx.capture_pointer();
                    true
                }
                PointerKind::Move if cx.has_capture() => {
                    if let Some(start) = cx.state::<Press>().0 {
                        let (dx, dy) = (p.pos.x - start.x, p.pos.y - start.y);
                        if dx * dx + dy * dy >= DRAG_DISTANCE * DRAG_DISTANCE {
                            cx.state::<Press>().0 = None;
                            cx.start_drag(self.data.clone());
                        }
                    }
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    cx.state::<Press>().0 = None;
                    true
                }
                _ => false,
            },
            Event::Drag(DragEvent::Ended { accepted }) => {
                if let Some(f) = &self.on_end {
                    cx.emit(f(*accepted));
                }
                true
            }
            _ => false,
        }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}
