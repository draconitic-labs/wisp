//! Layout widgets: flex row/column, stack, container, spacer, divider.

use crate::color::Color;
use crate::geom::{Insets, Point, Radii, Rect, Size};
use crate::render::raster::Paint;
use crate::ui::{Constraints, Element, LayoutCx, Length, PaintCx, Widget};

/// Placement along an axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    /// Children fill the cross axis (flex only).
    Stretch,
}

/// Distribution of free space along the main axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    fn main(self, s: Size) -> f32 {
        if self == Axis::Horizontal { s.w } else { s.h }
    }
    fn cross(self, s: Size) -> f32 {
        if self == Axis::Horizontal { s.h } else { s.w }
    }
    fn size(self, main: f32, cross: f32) -> Size {
        if self == Axis::Horizontal { Size::new(main, cross) } else { Size::new(cross, main) }
    }
    fn point(self, main: f32, cross: f32) -> Point {
        if self == Axis::Horizontal { Point::new(main, cross) } else { Point::new(cross, main) }
    }
    fn main_len<M>(self, e: &Element<M>) -> Length {
        if self == Axis::Horizontal { e.width } else { e.height }
    }
    fn cross_len<M>(self, e: &Element<M>) -> Length {
        if self == Axis::Horizontal { e.height } else { e.width }
    }
}

fn align_offset(a: Align, space: f32, item: f32) -> f32 {
    match a {
        Align::Start | Align::Stretch => 0.0,
        Align::Center => ((space - item) * 0.5).max(0.0),
        Align::End => (space - item).max(0.0),
    }
}

/// A row or column of children, laid out like CSS flexbox (single line).
pub struct Flex<M> {
    pub children: Vec<Element<M>>,
    axis: Axis,
    gap: f32,
    padding: Insets,
    align: Align,
    justify: Justify,
    wrap: bool,
}

impl<M> Flex<M> {
    pub fn new(axis: Axis, children: Vec<Element<M>>) -> Self {
        Flex { children, axis, gap: 0.0, padding: Insets::ZERO, align: Align::Start, justify: Justify::Start, wrap: false }
    }
    pub fn push(mut self, e: impl Into<Element<M>>) -> Self {
        self.children.push(e.into());
        self
    }
    pub fn extend(mut self, it: impl IntoIterator<Item = Element<M>>) -> Self {
        self.children.extend(it);
        self
    }
    pub fn gap(mut self, g: f32) -> Self {
        self.gap = g;
        self
    }
    pub fn padding(mut self, p: impl Into<Insets>) -> Self {
        self.padding = p.into();
        self
    }
    /// Cross-axis alignment of children.
    pub fn align(mut self, a: Align) -> Self {
        self.align = a;
        self
    }
    pub fn justify(mut self, j: Justify) -> Self {
        self.justify = j;
        self
    }
    /// Break onto new lines when children overflow the main axis.
    pub fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }

    /// Multi-line layout: children keep their natural size and flow into
    /// lines; `gap` separates both items and lines.
    fn layout_wrapped(&mut self, cx: &mut LayoutCx, inner: Constraints) -> Size {
        let ax = self.axis;
        let max_main = ax.main(inner.max);
        let max_cross = ax.cross(inner.max);
        for c in self.children.iter_mut() {
            c.layout(cx, Constraints { min: Size::ZERO, max: ax.size(max_main, max_cross) });
        }
        // Greedy line breaking: (first index, end index, main length, cross size).
        let mut lines: Vec<(usize, usize, f32, f32)> = Vec::new();
        let (mut start, mut len, mut cross) = (0usize, 0.0f32, 0.0f32);
        for (i, c) in self.children.iter().enumerate() {
            let m = ax.main(c.size());
            let add = if i == start { m } else { self.gap + m };
            if i > start && len + add > max_main {
                lines.push((start, i, len, cross));
                start = i;
                len = m;
                cross = ax.cross(c.size());
            } else {
                len += add;
                cross = cross.max(ax.cross(c.size()));
            }
        }
        if start < self.children.len() {
            lines.push((start, self.children.len(), len, cross));
        }
        let box_main = if self.justify != Justify::Start && max_main.is_finite() {
            max_main
        } else {
            lines.iter().map(|l| l.2).fold(ax.main(inner.min), f32::max)
        };
        let origin = Point::new(self.padding.left, self.padding.top);
        let mut cy = 0.0;
        for &(a, b, len, lc) in &lines {
            let free = (box_main - len).max(0.0);
            let n = b - a;
            let (mut cursor, extra) = match self.justify {
                Justify::Start => (0.0, 0.0),
                Justify::Center => (free * 0.5, 0.0),
                Justify::End => (free, 0.0),
                Justify::SpaceBetween if n > 1 => (0.0, free / (n - 1) as f32),
                Justify::SpaceBetween => (0.0, 0.0),
                Justify::SpaceAround => (free / n as f32 * 0.5, free / n as f32),
                Justify::SpaceEvenly => (free / (n + 1) as f32, free / (n + 1) as f32),
            };
            for c in &mut self.children[a..b] {
                let s = c.size();
                let off = align_offset(self.align, lc, ax.cross(s));
                c.set_pos(origin + ax.point(cursor, cy + off));
                cursor += ax.main(s) + self.gap + extra;
            }
            cy += lc + self.gap;
        }
        let total_cross = (cy - self.gap).max(0.0);
        ax.size(box_main, total_cross)
    }
}

impl<M> Widget<M> for Flex<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let ax = self.axis;
        let pad = self.padding;
        let inner = bc.deflate(pad.horizontal(), pad.vertical());
        if self.wrap && ax.main(inner.max).is_finite() {
            let s = self.layout_wrapped(cx, inner);
            return Size::new(s.w + pad.horizontal(), s.h + pad.vertical());
        }
        let max_main = ax.main(inner.max);
        let max_cross = ax.cross(inner.max);
        let cross_tight = ax.cross(inner.min) >= max_cross && max_cross.is_finite();
        let n = self.children.len();
        let gaps = self.gap * n.saturating_sub(1) as f32;
        let mut used = gaps;
        let mut total_weight = 0.0;
        let main_finite = max_main.is_finite();
        // Pass 1: fixed-size children get the remaining space.
        for c in self.children.iter_mut() {
            let w = ax.main_len(c).weight();
            if let (Some(w), true) = (w, main_finite) {
                total_weight += w;
                continue;
            }
            let remaining = if main_finite { (max_main - used).max(0.0) } else { f32::INFINITY };
            // Cross-fill children are stretched in pass 3.
            let cc = Constraints { min: Size::ZERO, max: ax.size(remaining, max_cross) };
            let s = c.layout(cx, cc);
            used += ax.main(s);
        }
        // Pass 2: fill children share what is left.
        if total_weight > 0.0 {
            let free = (max_main - used).max(0.0);
            for c in self.children.iter_mut() {
                let Some(w) = ax.main_len(c).weight() else { continue };
                let share = free * w / total_weight;
                let cc = Constraints { min: ax.size(share, 0.0), max: ax.size(share, max_cross) };
                c.layout(cx, cc);
            }
        }
        // Line cross size: the container's when definite, else the largest child.
        let natural_cross = self.children.iter().map(|c| ax.cross(c.size())).fold(0.0, f32::max);
        let line_cross = if cross_tight { max_cross } else { natural_cross.max(ax.cross(inner.min)).min(max_cross) };
        // Pass 3: stretch children that should fill the cross axis.
        for c in self.children.iter_mut() {
            let stretch = self.align == Align::Stretch || ax.cross_len(c).weight().is_some();
            if stretch && line_cross.is_finite() && (ax.cross(c.size()) - line_cross).abs() > 0.01 {
                let m = ax.main(c.size());
                let cc = Constraints { min: ax.size(m, line_cross), max: ax.size(m, line_cross) };
                c.layout(cx, cc);
            }
        }
        let content_main: f32 = self.children.iter().map(|c| ax.main(c.size())).sum::<f32>() + gaps;
        let mut box_main = content_main.max(ax.main(inner.min));
        if total_weight > 0.0 && main_finite {
            box_main = box_main.max(max_main);
        }
        let free = (box_main - content_main).max(0.0);
        let (mut cursor, extra) = match self.justify {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (free * 0.5, 0.0),
            Justify::End => (free, 0.0),
            Justify::SpaceBetween if n > 1 => (0.0, free / (n - 1) as f32),
            Justify::SpaceBetween => (0.0, 0.0),
            Justify::SpaceAround => (free / n.max(1) as f32 * 0.5, free / n.max(1) as f32),
            Justify::SpaceEvenly => (free / (n + 1) as f32, free / (n + 1) as f32),
        };
        let origin = Point::new(pad.left, pad.top);
        for c in self.children.iter_mut() {
            let s = c.size();
            let off = align_offset(self.align, line_cross, ax.cross(s));
            c.set_pos(origin + ax.point(cursor, off));
            cursor += ax.main(s) + self.gap + extra;
        }
        let s = ax.size(box_main, line_cross);
        Size::new(s.w + pad.horizontal(), s.h + pad.vertical())
    }
    fn children(&self) -> &[Element<M>] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.children
    }
}

/// Children drawn on top of each other, each aligned within the stack.
pub struct Stack<M> {
    pub children: Vec<Element<M>>,
    align_x: Align,
    align_y: Align,
}

impl<M> Stack<M> {
    pub fn new(children: Vec<Element<M>>) -> Self {
        Stack { children, align_x: Align::Start, align_y: Align::Start }
    }
    pub fn push(mut self, e: impl Into<Element<M>>) -> Self {
        self.children.push(e.into());
        self
    }
    pub fn align(mut self, x: Align, y: Align) -> Self {
        self.align_x = x;
        self.align_y = y;
        self
    }
}

impl<M> Widget<M> for Stack<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let mut size = bc.min;
        for c in self.children.iter_mut() {
            let s = c.layout_fill(cx, bc.loosen());
            size = Size::new(size.w.max(s.w), size.h.max(s.h));
        }
        let size = bc.constrain(size);
        for c in self.children.iter_mut() {
            let s = c.size();
            c.set_pos(Point::new(align_offset(self.align_x, size.w, s.w), align_offset(self.align_y, size.h, s.h)));
        }
        size
    }
    fn children(&self) -> &[Element<M>] {
        &self.children
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.children
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub offset: Point,
    pub blur: f32,
    pub color: Color,
}

/// A box around one child: padding, background, border, radius, shadow,
/// alignment and size limits.
pub struct Container<M> {
    child: Vec<Element<M>>,
    padding: Insets,
    background: Option<Paint>,
    border: Option<(f32, Color)>,
    radius: Radii,
    shadow: Option<Shadow>,
    align_x: Align,
    align_y: Align,
    max_w: f32,
    max_h: f32,
    clip: bool,
}

impl<M> Container<M> {
    pub fn new(child: Option<Element<M>>) -> Self {
        Container {
            child: child.into_iter().collect(),
            padding: Insets::ZERO,
            background: None,
            border: None,
            radius: Radii::ZERO,
            shadow: None,
            align_x: Align::Start,
            align_y: Align::Start,
            max_w: f32::INFINITY,
            max_h: f32::INFINITY,
            clip: false,
        }
    }
    pub fn padding(mut self, p: impl Into<Insets>) -> Self {
        self.padding = p.into();
        self
    }
    /// Solid color or gradient (gradient points are relative to the box).
    pub fn background(mut self, p: impl Into<Paint>) -> Self {
        self.background = Some(p.into());
        self
    }
    pub fn border(mut self, width: f32, color: Color) -> Self {
        self.border = Some((width, color));
        self
    }
    pub fn radius(mut self, r: impl Into<Radii>) -> Self {
        self.radius = r.into();
        self
    }
    pub fn shadow(mut self, offset_y: f32, blur: f32, color: Color) -> Self {
        self.shadow = Some(Shadow { offset: Point::new(0.0, offset_y), blur, color });
        self
    }
    pub fn align(mut self, x: Align, y: Align) -> Self {
        self.align_x = x;
        self.align_y = y;
        self
    }
    pub fn center(self) -> Self {
        self.align(Align::Center, Align::Center)
    }
    pub fn max_width(mut self, w: f32) -> Self {
        self.max_w = w;
        self
    }
    pub fn max_height(mut self, h: f32) -> Self {
        self.max_h = h;
        self
    }
    /// Clip the child to the (rounded) bounds; corners clip as a rectangle.
    pub fn clip(mut self, on: bool) -> Self {
        self.clip = on;
        self
    }
}

impl<M> Widget<M> for Container<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let mut bc = bc;
        bc.max.w = bc.max.w.min(self.max_w.max(bc.min.w));
        bc.max.h = bc.max.h.min(self.max_h.max(bc.min.h));
        let pad = self.padding;
        let inner = bc.deflate(pad.horizontal(), pad.vertical());
        let mut content = Size::ZERO;
        if let Some(c) = self.child.first_mut() {
            content = c.layout_fill(cx, inner.loosen());
        }
        let size = bc.constrain(Size::new(content.w + pad.horizontal(), content.h + pad.vertical()));
        if let Some(c) = self.child.first_mut() {
            let (iw, ih) = (size.w - pad.horizontal(), size.h - pad.vertical());
            let s = c.size();
            c.set_pos(Point::new(pad.left + align_offset(self.align_x, iw, s.w), pad.top + align_offset(self.align_y, ih, s.h)));
        }
        size
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        if let Some(s) = self.shadow {
            cx.painter.shadow(r, self.radius.max(), s.offset, s.blur, s.color);
        }
        if let Some(bg) = &self.background {
            cx.painter.fill(r, self.radius, bg.clone());
        }
        if let Some((w, c)) = self.border {
            cx.painter.border(r, self.radius, w, c);
        }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
    fn clips(&self) -> bool {
        self.clip
    }
}

/// Empty space; with `fill` lengths it pushes siblings apart.
pub struct Spacer {
    size: Size,
}

impl Spacer {
    pub fn new(w: f32, h: f32) -> Self {
        Spacer { size: Size::new(w, h) }
    }
}

impl<M> Widget<M> for Spacer {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(self.size)
    }
}

/// A thin line separating content.
pub struct Divider {
    axis: Axis,
    color: Option<Color>,
}

impl Divider {
    pub fn new(axis: Axis) -> Self {
        Divider { axis, color: None }
    }
    pub fn color(mut self, c: Color) -> Self {
        self.color = Some(c);
        self
    }
}

impl<M> Widget<M> for Divider {
    fn access(&self, _cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        crate::ui::access::Access::new(crate::ui::access::Role::Separator)
    }
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        match self.axis {
            Axis::Horizontal => bc.constrain(Size::new(if bc.max.w.is_finite() { bc.max.w } else { 0.0 }, 1.0)),
            Axis::Vertical => bc.constrain(Size::new(1.0, if bc.max.h.is_finite() { bc.max.h } else { 0.0 })),
        }
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let c = self.color.unwrap_or(cx.theme.border);
        cx.painter.fill(Rect::from_origin_size(Point::ZERO, size), Radii::ZERO, c);
    }
}
