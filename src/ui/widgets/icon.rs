//! A small set of vector icons drawn as strokes on a 24×24 grid.

use crate::color::Color;
use crate::geom::{Point, Size};
use crate::render::path::{LineCap, Path};
use crate::ui::{Constraints, LayoutCx, PaintCx, Widget};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconKind {
    Check,
    Close,
    Plus,
    Minus,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    ChevronRight,
    Maximize,
    Restore,
    Menu,
    Search,
    Trash,
    Circle,
}

impl IconKind {
    /// What the icon shows, for screen readers (empty when decorative).
    pub fn name(self) -> &'static str {
        match self {
            IconKind::Check => "Check",
            IconKind::Close => "Close",
            IconKind::Plus => "Plus",
            IconKind::Minus => "Minus",
            IconKind::ChevronDown => "Down",
            IconKind::ChevronUp => "Up",
            IconKind::ChevronLeft => "Left",
            IconKind::ChevronRight => "Right",
            IconKind::Maximize => "Maximize",
            IconKind::Restore => "Restore",
            IconKind::Menu => "Menu",
            IconKind::Search => "Search",
            IconKind::Trash => "Trash",
            IconKind::Circle => "",
        }
    }
}

/// Path of an icon in 24×24 units (stroke icons).
pub fn icon_path(kind: IconKind) -> Path {
    let mut p = Path::new();
    match kind {
        IconKind::Check => {
            p.move_to(5.0, 12.5).line_to(10.0, 17.5).line_to(19.0, 7.0);
        }
        IconKind::Close => {
            p.move_to(6.0, 6.0).line_to(18.0, 18.0).move_to(18.0, 6.0).line_to(6.0, 18.0);
        }
        IconKind::Plus => {
            p.move_to(12.0, 5.0).line_to(12.0, 19.0).move_to(5.0, 12.0).line_to(19.0, 12.0);
        }
        IconKind::Minus => {
            p.move_to(5.0, 12.0).line_to(19.0, 12.0);
        }
        IconKind::ChevronDown => {
            p.move_to(6.0, 9.0).line_to(12.0, 15.0).line_to(18.0, 9.0);
        }
        IconKind::ChevronUp => {
            p.move_to(6.0, 15.0).line_to(12.0, 9.0).line_to(18.0, 15.0);
        }
        IconKind::ChevronLeft => {
            p.move_to(15.0, 6.0).line_to(9.0, 12.0).line_to(15.0, 18.0);
        }
        IconKind::ChevronRight => {
            p.move_to(9.0, 6.0).line_to(15.0, 12.0).line_to(9.0, 18.0);
        }
        IconKind::Maximize => {
            p.move_to(6.0, 6.0).line_to(18.0, 6.0).line_to(18.0, 18.0).line_to(6.0, 18.0).close();
        }
        IconKind::Restore => {
            p.move_to(6.0, 9.0).line_to(15.0, 9.0).line_to(15.0, 18.0).line_to(6.0, 18.0).close();
            p.move_to(9.0, 9.0).line_to(9.0, 6.0).line_to(18.0, 6.0).line_to(18.0, 15.0).line_to(15.0, 15.0);
        }
        IconKind::Menu => {
            p.move_to(5.0, 7.0).line_to(19.0, 7.0).move_to(5.0, 12.0).line_to(19.0, 12.0).move_to(5.0, 17.0).line_to(19.0, 17.0);
        }
        IconKind::Search => {
            p.arc(Point::new(10.5, 10.5), 5.5, 0.0, std::f32::consts::TAU, true);
            p.move_to(14.5, 14.5).line_to(19.0, 19.0);
        }
        IconKind::Trash => {
            p.move_to(5.0, 7.0).line_to(19.0, 7.0).move_to(10.0, 7.0).line_to(10.0, 5.0).line_to(14.0, 5.0).line_to(14.0, 7.0);
            p.move_to(7.0, 7.0).line_to(8.0, 19.0).line_to(16.0, 19.0).line_to(17.0, 7.0);
        }
        IconKind::Circle => {
            p.arc(Point::new(12.0, 12.0), 7.0, 0.0, std::f32::consts::TAU, true);
        }
    }
    p
}

/// Draw an icon into a `size`-pixel square at `origin` (logical).
pub fn draw_icon(cx: &mut PaintCx, kind: IconKind, origin: Point, size: f32, stroke: f32, color: Color) {
    let k = size / 24.0;
    let mut path = icon_path(kind);
    // Scale the path itself so stroke width stays in logical pixels.
    for v in &mut path.verbs {
        let t = |p: &mut Point| *p = Point::new(origin.x + p.x * k, origin.y + p.y * k);
        match v {
            crate::render::path::Verb::Move(a) | crate::render::path::Verb::Line(a) => t(a),
            crate::render::path::Verb::Quad(a, b) => {
                t(a);
                t(b)
            }
            crate::render::path::Verb::Cubic(a, b, c) => {
                t(a);
                t(b);
                t(c)
            }
            crate::render::path::Verb::Close => {}
        }
    }
    cx.painter.path(&Rc::new(path), Some((stroke, LineCap::Round)), color);
}

pub struct Icon {
    kind: IconKind,
    size: f32,
    stroke: f32,
    color: Option<Color>,
}

impl Icon {
    pub fn new(kind: IconKind) -> Self {
        Icon { kind, size: 16.0, stroke: 1.75, color: None }
    }
    pub fn size(mut self, s: f32) -> Self {
        self.size = s;
        self
    }
    pub fn stroke(mut self, w: f32) -> Self {
        self.stroke = w;
        self
    }
    pub fn color(mut self, c: Color) -> Self {
        self.color = Some(c);
        self
    }
}

impl<M> Widget<M> for Icon {
    /// Not exposed on its own, but it names an icon-only button.
    fn access(&self, _cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        crate::ui::access::Access::default().name(self.kind.name())
    }
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(Size::new(self.size, self.size))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let c = self.color.or(cx.fg).unwrap_or(cx.theme.text);
        let s = size.w.min(size.h);
        draw_icon(cx, self.kind, Point::new((size.w - s) * 0.5, (size.h - s) * 0.5), s, self.stroke, c);
    }
}
