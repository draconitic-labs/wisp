//! Scrolling: a scroll view for any content, and a virtualized list that
//! only builds the rows on screen (100 000 rows cost the same as 20).

use crate::event::{Event, MouseButton, PointerKind};
use crate::geom::{Point, Radii, Rect, Size};
use crate::ui::{Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

const BAR: f32 = 8.0;

#[derive(Default, Debug, Clone, Copy)]
pub struct ScrollState {
    pub offset: f32,
    content: f32,
    viewport: f32,
    /// (pointer y at grab, offset at grab) while dragging the thumb.
    drag: Option<(f32, f32)>,
}

impl ScrollState {
    fn max(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
    fn thumb(&self, width: f32) -> Option<Rect> {
        if self.content <= self.viewport + 0.5 || self.viewport <= 0.0 {
            return None;
        }
        let h = (self.viewport * self.viewport / self.content).max(24.0).min(self.viewport);
        let y = (self.viewport - h) * (self.offset / self.max().max(1e-6));
        Some(Rect::new(width - BAR - 2.0, y, BAR, h))
    }
}

fn paint_bar(cx: &mut PaintCx, st: &ScrollState, size: Size) {
    if let Some(t) = st.thumb(size.w) {
        let active = st.drag.is_some();
        let alpha = if active { 0.55 } else if cx.is_hovered() { 0.4 } else { 0.22 };
        let w = if active || cx.is_hovered() { BAR } else { BAR - 3.0 };
        let r = Rect::new(t.right() - w, t.y + 2.0, w, (t.h - 4.0).max(8.0));
        cx.painter.fill(r, Radii::all(w * 0.5), cx.theme.text.with_alpha(alpha));
    }
}

/// Shared wheel / thumb-drag handling. Returns true when it consumed the event.
fn scroll_event<M>(cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
    let Event::Pointer(p) = ev else { return false };
    match p.kind {
        PointerKind::Wheel { dy, .. } => {
            let st = cx.state::<ScrollState>();
            let before = st.offset;
            st.offset = (st.offset + dy).clamp(0.0, st.max());
            let moved = st.offset != before;
            if moved {
                cx.request_layout();
            }
            moved
        }
        PointerKind::Down(MouseButton::Left) => {
            let st = cx.state::<ScrollState>();
            let Some(thumb) = st.thumb(size.w) else { return false };
            if p.pos.x < thumb.x - 4.0 {
                return false;
            }
            if p.pos.y < thumb.y || p.pos.y > thumb.bottom() {
                // Click in the track: jump so the thumb centers on the pointer.
                let frac = ((p.pos.y - thumb.h * 0.5) / (st.viewport - thumb.h).max(1.0)).clamp(0.0, 1.0);
                st.offset = frac * st.max();
            }
            st.drag = Some((p.pos.y, st.offset));
            cx.capture_pointer();
            cx.request_layout();
            true
        }
        PointerKind::Move => {
            let st = cx.state::<ScrollState>();
            let Some((y0, o0)) = st.drag else { return false };
            let track = st.viewport - st.thumb(size.w).map(|t| t.h).unwrap_or(0.0);
            let k = st.max() / track.max(1.0);
            st.offset = (o0 + (p.pos.y - y0) * k).clamp(0.0, st.max());
            cx.request_layout();
            true
        }
        PointerKind::Up(MouseButton::Left) => {
            let st = cx.state::<ScrollState>();
            if st.drag.take().is_some() {
                cx.request_paint();
                return true;
            }
            false
        }
        _ => false,
    }
}

/// Vertical scroll view.
pub struct Scroll<M> {
    child: Vec<Element<M>>,
}

impl<M> Scroll<M> {
    pub fn new(child: Element<M>) -> Self {
        Scroll { child: vec![child] }
    }
}

impl<M> Widget<M> for Scroll<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let c = &mut self.child[0];
        let child_bc = Constraints { min: Size::new(bc.min.w, 0.0), max: Size::new(bc.max.w, f32::INFINITY) };
        let cs = c.layout_fill(cx, child_bc);
        let vh = if bc.max.h.is_finite() { bc.max.h } else { cs.h };
        let size = bc.constrain(Size::new(cs.w, vh));
        let st = cx.state::<ScrollState>();
        st.content = cs.h;
        st.viewport = size.h;
        st.offset = st.offset.clamp(0.0, st.max());
        let offset = st.offset;
        self.child[0].set_pos(Point::new(0.0, -offset));
        size
    }
    fn paint_over(&self, cx: &mut PaintCx, size: Size) {
        if let Some(st) = cx.state::<ScrollState>().copied() {
            paint_bar(cx, &st, size);
        }
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        scroll_event(cx, ev, size)
    }
    fn access(&self, _cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        crate::ui::access::Access::new(crate::ui::access::Role::ScrollArea)
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
    fn clips(&self) -> bool {
        true
    }
}

/// A scrolling list of `len` fixed-height rows built on demand.
pub struct VirtualList<M> {
    len: usize,
    row_height: f32,
    build: Box<dyn Fn(usize) -> Element<M>>,
    rows: Vec<Element<M>>,
}

impl<M> VirtualList<M> {
    pub fn new(len: usize, row_height: f32, build: impl Fn(usize) -> Element<M> + 'static) -> Self {
        VirtualList { len, row_height: row_height.max(1.0), build: Box::new(build), rows: Vec::new() }
    }
}

impl<M> Widget<M> for VirtualList<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let content = self.len as f32 * self.row_height;
        let vh = if bc.max.h.is_finite() { bc.max.h } else { content.min(600.0) };
        let w = if bc.max.w.is_finite() { bc.max.w } else { 300.0 };
        let size = bc.constrain(Size::new(w, vh));
        let offset = {
            let st = cx.state::<ScrollState>();
            st.content = content;
            st.viewport = size.h;
            st.offset = st.offset.clamp(0.0, st.max());
            st.offset
        };
        let first = (offset / self.row_height).floor() as usize;
        let last = (((offset + size.h) / self.row_height).ceil() as usize + 1).min(self.len);
        self.rows.clear();
        let row_w = (size.w - BAR - 4.0).max(0.0);
        for i in first..last {
            let mut row = (self.build)(i);
            cx.adopt(&mut row, i);
            row.layout_fill(cx, Constraints::tight(Size::new(row_w, self.row_height)));
            row.set_pos(Point::new(0.0, i as f32 * self.row_height - offset));
            self.rows.push(row);
        }
        size
    }
    fn paint_over(&self, cx: &mut PaintCx, size: Size) {
        if let Some(st) = cx.state::<ScrollState>().copied() {
            paint_bar(cx, &st, size);
        }
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        scroll_event(cx, ev, size)
    }
    fn access(&self, _cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        crate::ui::access::Access::new(crate::ui::access::Role::List)
    }
    fn children(&self) -> &[Element<M>] {
        &self.rows
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.rows
    }
    fn clips(&self) -> bool {
        true
    }
}
