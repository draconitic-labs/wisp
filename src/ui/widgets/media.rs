//! Images and free-form drawing.

use crate::geom::{Point, Radii, Rect, Size};
use crate::image::Image;
use crate::ui::{Constraints, LayoutCx, PaintCx, Widget};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Fit {
    /// Scale to fit entirely, keeping aspect ratio.
    #[default]
    Contain,
    /// Scale to cover the box, cropping overflow.
    Cover,
    /// Stretch to the box.
    Fill,
    /// Natural size.
    None,
}

pub struct ImageView {
    image: Image,
    fit: Fit,
    radius: Radii,
    opacity: f32,
}

impl ImageView {
    pub fn new(image: Image) -> Self {
        ImageView { image, fit: Fit::Contain, radius: Radii::ZERO, opacity: 1.0 }
    }
    pub fn fit(mut self, f: Fit) -> Self {
        self.fit = f;
        self
    }
    pub fn radius(mut self, r: impl Into<Radii>) -> Self {
        self.radius = r.into();
        self
    }
    pub fn opacity(mut self, o: f32) -> Self {
        self.opacity = o;
        self
    }
}

impl<M> Widget<M> for ImageView {
    fn access(&self, _cx: &crate::ui::AccessCx) -> crate::ui::access::Access {
        crate::ui::access::Access::new(crate::ui::access::Role::Image)
    }
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        let (iw, ih) = (self.image.width() as f32, self.image.height() as f32);
        // Natural size, shrunk proportionally to fit the maximum.
        let k = (bc.max.w / iw).min(bc.max.h / ih).min(1.0);
        bc.constrain(Size::new(iw * k, ih * k))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let (iw, ih) = (self.image.width() as f32, self.image.height() as f32);
        if iw <= 0.0 || ih <= 0.0 {
            return;
        }
        let dest = match self.fit {
            Fit::Fill => Rect::from_origin_size(Point::ZERO, size),
            Fit::None => Rect::new((size.w - iw) * 0.5, (size.h - ih) * 0.5, iw, ih),
            Fit::Contain | Fit::Cover => {
                let k = if self.fit == Fit::Contain { (size.w / iw).min(size.h / ih) } else { (size.w / iw).max(size.h / ih) };
                let (w, h) = (iw * k, ih * k);
                Rect::new((size.w - w) * 0.5, (size.h - h) * 0.5, w, h)
            }
        };
        let clip = self.fit == Fit::Cover || self.fit == Fit::None;
        if clip {
            cx.painter.push_clip(Rect::from_origin_size(Point::ZERO, size));
        }
        cx.painter.image(&self.image, dest, self.radius, self.opacity);
        if clip {
            cx.painter.pop_clip();
        }
    }
}

type DrawFn = Box<dyn Fn(&mut PaintCx, Size)>;

/// Custom drawing with the [`crate::render::Painter`] API.
pub struct Canvas {
    draw: DrawFn,
    size: Size,
}

impl Canvas {
    /// `draw` receives the paint context (origin at the canvas corner) and the
    /// canvas size. The default size is 100×100; set lengths on the element.
    pub fn new(draw: impl Fn(&mut PaintCx, Size) + 'static) -> Self {
        Canvas { draw: Box::new(draw), size: Size::new(100.0, 100.0) }
    }
}

impl<M> Widget<M> for Canvas {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(self.size)
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        cx.painter.push_clip(Rect::from_origin_size(Point::ZERO, size));
        (self.draw)(cx, size);
        cx.painter.pop_clip();
    }
}
