//! Display lists, damage tracking and the frame renderer.
//!
//! Widgets record drawing commands into a [`DisplayList`] through a
//! [`Painter`]. Each command carries its device-space bounds and a content
//! hash. Comparing two consecutive lists yields the damaged regions; only
//! those pixels are re-rasterized and handed to the compositor.

pub mod path;
pub mod raster;

use crate::color::Color;
use crate::geom::{IRect, Point, Radii, Rect};
use crate::image::Image;
use crate::text::{FaceId, Fonts, GlyphCache, TextLayout, subpixel_position};
use path::{LineCap, Path};
use raster::{Paint, Scratch, Target};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// Small, fast non-cryptographic hasher (FxHash).
#[derive(Default, Clone, Copy)]
pub struct FxHasher(u64);

impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..chunk.len()].copy_from_slice(chunk);
            self.write_u64(u64::from_le_bytes(b));
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64)
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64)
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64)
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

fn hf(h: &mut FxHasher, v: f32) {
    h.write_u32(v.to_bits());
}

fn hash_rect(h: &mut FxHasher, r: &Rect) {
    hf(h, r.x);
    hf(h, r.y);
    hf(h, r.w);
    hf(h, r.h);
}

fn hash_radii(h: &mut FxHasher, r: &Radii) {
    hf(h, r.tl);
    hf(h, r.tr);
    hf(h, r.br);
    hf(h, r.bl);
}

fn hash_paint(h: &mut FxHasher, p: &Paint) {
    match p {
        Paint::Solid(c) => {
            h.write_u8(0);
            c.hash(h);
        }
        Paint::Linear { from, to, stops } => {
            h.write_u8(1);
            for v in [from.x, from.y, to.x, to.y] {
                hf(h, v);
            }
            for (t, c) in stops {
                hf(h, *t);
                c.hash(h);
            }
        }
        Paint::Radial { center, radius, stops } => {
            h.write_u8(2);
            for v in [center.x, center.y, *radius] {
                hf(h, v);
            }
            for (t, c) in stops {
                hf(h, *t);
                c.hash(h);
            }
        }
    }
}

/// A glyph placed in device space.
#[derive(Clone, Copy, Debug)]
pub struct PlacedGlyph {
    pub face: FaceId,
    pub id: u16,
    pub x: f32,
    pub y: i32,
}

/// One drawing operation in device pixels.
#[derive(Clone, Debug)]
pub enum DrawCmd {
    Rect { rect: Rect, radii: Radii, paint: Paint },
    Border { rect: Rect, radii: Radii, width: f32, paint: Paint },
    /// Outer box shadow of the rounded box `hole`, cast at `rect`. Like CSS
    /// `box-shadow`, it is not drawn inside the box itself.
    Shadow { rect: Rect, hole: Rect, radius: f32, sigma: f32, color: Color },
    Glyphs { glyphs: Vec<PlacedGlyph>, px: f32, color: Color, bold: bool },
    Image { image: Image, rect: Rect, radii: Radii, opacity: f32 },
    Path { path: Rc<Path>, scale: f32, offset: Point, stroke: Option<(f32, LineCap)>, paint: Paint },
    PushClip(IRect),
    PopClip,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub cmd: DrawCmd,
    /// Device-space pixels this item may touch (after clipping).
    pub bounds: IRect,
    pub hash: u64,
}

/// An ordered list of drawing commands for one frame.
#[derive(Default, Clone, Debug)]
pub struct DisplayList {
    pub items: Vec<Item>,
}

impl DisplayList {
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Regions that differ between `old` and `self`, merged into a few
    /// rectangles (empty when nothing changed).
    pub fn damage_since(&self, old: &DisplayList, viewport: IRect) -> Vec<IRect> {
        // An item draws exactly `cmd` inside `bounds` (its clipped extent,
        // which is part of the hash), so clip markers carry no damage of their
        // own. Match unchanged items in order; a pixel covered only by matched
        // items sees the same items composited in the same order in both
        // frames. Everything unmatched, old or new, is damage.
        let mut by_hash: HashMap<u64, std::collections::VecDeque<usize>> = HashMap::with_capacity(old.items.len());
        for (i, it) in old.items.iter().enumerate() {
            if !it.bounds.is_empty() {
                by_hash.entry(it.hash).or_default().push_back(i);
            }
        }
        let mut matched = vec![false; old.items.len()];
        let mut rects: Vec<IRect> = Vec::new();
        let mut last = 0usize;
        for it in &self.items {
            if it.bounds.is_empty() {
                continue;
            }
            let hit = by_hash.get_mut(&it.hash).and_then(|q| {
                while q.front().is_some_and(|&i| i < last) {
                    q.pop_front();
                }
                q.pop_front()
            });
            match hit {
                Some(i) => {
                    matched[i] = true;
                    last = i;
                }
                None => rects.push(it.bounds),
            }
        }
        for (it, m) in old.items.iter().zip(&matched) {
            if !m && !it.bounds.is_empty() {
                rects.push(it.bounds);
            }
        }
        let rects: Vec<IRect> = rects.iter().map(|r| r.intersect(&viewport)).filter(|r| !r.is_empty()).collect();
        merge_rects(rects, 6)
    }
}

/// Merge rectangles: overlapping or free-to-join pairs always, then the
/// pairs that waste the least area until at most `max` remain. A long list
/// (a large popup of which every piece changed) is taken in as it goes,
/// with never more than `FEW` in hand: joining the best pair of all of
/// them again and again would cost the cube of their number, seconds for a
/// few thousand.
pub fn merge_rects(rects: Vec<IRect>, max: usize) -> Vec<IRect> {
    const FEW: usize = 24;
    if rects.len() <= FEW {
        return merge_few(rects, max);
    }
    let mut kept = Vec::with_capacity(FEW + 1);
    for r in rects {
        // Most pieces of a large change lie inside one already taken in.
        if kept.iter().any(|k: &IRect| k.union(&r) == *k) {
            continue;
        }
        kept.push(r);
        if kept.len() > FEW {
            kept = merge_few(kept, FEW);
        }
    }
    merge_few(kept, max)
}

fn merge_few(mut rects: Vec<IRect>, max: usize) -> Vec<IRect> {
    'restart: loop {
        let mut best: Option<(usize, usize, i64)> = None;
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                let (a, b) = (rects[i], rects[j]);
                let u = a.union(&b);
                let inter = a.intersect(&b);
                let waste = u.area() - a.area() - b.area() + inter.area();
                if !inter.is_empty() || waste <= 0 {
                    rects[i] = u;
                    rects.swap_remove(j);
                    continue 'restart;
                }
                if best.is_none_or(|(_, _, w)| waste < w) {
                    best = Some((i, j, waste));
                }
            }
        }
        match best {
            Some((i, j, _)) if rects.len() > max => {
                rects[i] = rects[i].union(&rects[j]);
                rects.swap_remove(j);
            }
            _ => return rects,
        }
    }
}

/// Records drawing in logical coordinates into a display list.
pub struct Painter<'a> {
    list: &'a mut DisplayList,
    scale: f32,
    clips: Vec<IRect>,
    origin: Point,
}

impl<'a> Painter<'a> {
    pub fn new(list: &'a mut DisplayList, scale: f32, viewport: IRect) -> Self {
        Painter { list, scale, clips: vec![viewport], origin: Point::ZERO }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Current logical translation applied to everything drawn.
    pub fn origin(&self) -> Point {
        self.origin
    }

    pub fn set_origin(&mut self, p: Point) {
        self.origin = p;
    }

    fn dev(&self, r: Rect) -> Rect {
        r.translate(self.origin).scale(self.scale)
    }

    fn clip(&self) -> IRect {
        *self.clips.last().expect("clip stack never empty")
    }

    /// Current clip in logical coordinates (relative to the origin).
    pub fn clip_rect(&self) -> Rect {
        let c = self.clip().to_rect();
        Rect::new(c.x / self.scale - self.origin.x, c.y / self.scale - self.origin.y, c.w / self.scale, c.h / self.scale)
    }

    fn push(&mut self, cmd: DrawCmd, bounds: Rect, h: FxHasher) {
        let b = bounds.round_out().intersect(&self.clip());
        if b.is_empty() {
            return;
        }
        let mut h = h;
        b.hash(&mut h);
        self.list.items.push(Item { cmd, bounds: b, hash: h.finish() });
    }

    fn dev_paint(&self, p: &Paint) -> Paint {
        let tp = |q: Point| (q + self.origin) * self.scale;
        match p {
            Paint::Solid(c) => Paint::Solid(*c),
            Paint::Linear { from, to, stops } => Paint::Linear { from: tp(*from), to: tp(*to), stops: stops.clone() },
            Paint::Radial { center, radius, stops } => Paint::Radial { center: tp(*center), radius: radius * self.scale, stops: stops.clone() },
        }
    }

    pub fn fill(&mut self, rect: Rect, radii: Radii, paint: impl Into<Paint>) {
        let paint = paint.into();
        if matches!(paint, Paint::Solid(c) if c.a == 0) {
            return;
        }
        let r = self.dev(rect);
        let rd = radii.scale(self.scale);
        let p = self.dev_paint(&paint);
        let mut h = FxHasher::default();
        h.write_u8(1);
        hash_rect(&mut h, &r);
        hash_radii(&mut h, &rd);
        hash_paint(&mut h, &p);
        self.push(DrawCmd::Rect { rect: r, radii: rd, paint: p }, r, h);
    }

    pub fn border(&mut self, rect: Rect, radii: Radii, width: f32, paint: impl Into<Paint>) {
        let paint = paint.into();
        if width <= 0.0 || matches!(paint, Paint::Solid(c) if c.a == 0) {
            return;
        }
        let r = self.dev(rect);
        let rd = radii.scale(self.scale);
        let w = width * self.scale;
        let p = self.dev_paint(&paint);
        let mut h = FxHasher::default();
        h.write_u8(2);
        hash_rect(&mut h, &r);
        hash_radii(&mut h, &rd);
        hf(&mut h, w);
        hash_paint(&mut h, &p);
        self.push(DrawCmd::Border { rect: r, radii: rd, width: w, paint: p }, r, h);
    }

    /// Drop shadow under a rounded rect; `offset` and `blur` in logical px.
    pub fn shadow(&mut self, rect: Rect, radius: f32, offset: Point, blur: f32, color: Color) {
        if color.a == 0 {
            return;
        }
        let r = self.dev(rect.translate(offset));
        let hole = self.dev(rect);
        let sigma = (blur * 0.5 * self.scale).max(0.5);
        let rad = radius * self.scale;
        let mut h = FxHasher::default();
        h.write_u8(3);
        hash_rect(&mut h, &r);
        hash_rect(&mut h, &hole);
        hf(&mut h, rad);
        hf(&mut h, sigma);
        color.hash(&mut h);
        self.push(DrawCmd::Shadow { rect: r, hole, radius: rad, sigma, color }, r.inflate(3.0 * sigma), h);
    }

    /// Draw laid-out text with its top-left at `origin`.
    pub fn text(&mut self, layout: &TextLayout, origin: Point, color: Color) {
        if layout.glyphs.is_empty() || color.a == 0 {
            return;
        }
        let s = self.scale;
        let o = origin + self.origin;
        let px = layout.font_size * s;
        let mut glyphs = Vec::with_capacity(layout.glyphs.len());
        let mut h = FxHasher::default();
        h.write_u8(4);
        // Horizontal extent of the glyph origins: alignment moves glyphs
        // inside the layout box, outside `layout.size` (the natural width).
        let (mut gx_min, mut gx_max) = (f32::INFINITY, f32::NEG_INFINITY);
        for line in &layout.lines {
            for g in &layout.glyphs[line.glyphs.clone()] {
                if g.space {
                    continue;
                }
                gx_min = gx_min.min(g.x + g.offset.x);
                gx_max = gx_max.max(g.x + g.offset.x);
                let x = (o.x + g.x + g.offset.x) * s;
                let y = ((o.y + line.baseline + g.offset.y) * s).round() as i32;
                h.write_u32(g.face as u32 | (g.id as u32) << 16);
                hf(&mut h, x);
                h.write_u32(y as u32);
                glyphs.push(PlacedGlyph { face: g.face, id: g.id, x, y });
            }
        }
        if glyphs.is_empty() {
            return;
        }
        hf(&mut h, px);
        color.hash(&mut h);
        h.write_u8(layout.synth_bold as u8);
        let pad = layout.font_size * 0.5;
        // A glyph's ink lies within about one em of its origin.
        let left = gx_min.min(0.0);
        let right = (gx_max + layout.font_size).max(layout.size.w);
        let bounds = self.dev(Rect::new(origin.x + left - pad, origin.y - pad, right - left + 2.0 * pad, layout.size.h + 2.0 * pad));
        self.push(DrawCmd::Glyphs { glyphs, px, color, bold: layout.synth_bold }, bounds, h);
    }

    pub fn image(&mut self, image: &Image, rect: Rect, radii: Radii, opacity: f32) {
        let r = self.dev(rect);
        let rd = radii.scale(self.scale);
        let mut h = FxHasher::default();
        h.write_u8(5);
        h.write_u64(image.id());
        hash_rect(&mut h, &r);
        hash_radii(&mut h, &rd);
        hf(&mut h, opacity);
        self.push(DrawCmd::Image { image: image.clone(), rect: r, radii: rd, opacity }, r, h);
    }

    /// Fill (`stroke == None`) or stroke a path in logical coordinates.
    pub fn path(&mut self, path: &Rc<Path>, stroke: Option<(f32, LineCap)>, paint: impl Into<Paint>) {
        let paint = paint.into();
        let off = self.origin * self.scale;
        let mut b = path.bounds().translate(self.origin).scale(self.scale);
        let stroke = stroke.map(|(w, c)| (w * self.scale, c));
        if let Some((w, _)) = stroke {
            b = b.inflate(w);
        }
        let p = self.dev_paint(&paint);
        let mut h = FxHasher::default();
        h.write_u8(6);
        // Paths are hashed by content so equal icons rebuilt each frame match.
        for v in &path.verbs {
            let (pts, n): ([Point; 3], usize) = match *v {
                path::Verb::Move(a) | path::Verb::Line(a) => ([a, a, a], 1),
                path::Verb::Quad(a, b) => ([a, b, b], 2),
                path::Verb::Cubic(a, b, c) => ([a, b, c], 3),
                path::Verb::Close => ([Point::ZERO; 3], 0),
            };
            h.write_u8(n as u8);
            for q in &pts[..n] {
                hf(&mut h, q.x);
                hf(&mut h, q.y);
            }
        }
        hf(&mut h, self.scale);
        hf(&mut h, off.x);
        hf(&mut h, off.y);
        if let Some((w, c)) = stroke {
            hf(&mut h, w);
            c.hash(&mut h);
        }
        hash_paint(&mut h, &p);
        self.push(DrawCmd::Path { path: path.clone(), scale: self.scale, offset: off, stroke, paint: p }, b, h);
    }

    /// Restrict drawing to `rect` (logical) until the matching [`Painter::pop_clip`].
    pub fn push_clip(&mut self, rect: Rect) {
        let c = self.dev(rect).round_out().intersect(&self.clip());
        self.clips.push(c);
        let mut h = FxHasher::default();
        h.write_u8(7);
        c.hash(&mut h);
        self.list.items.push(Item { cmd: DrawCmd::PushClip(c), bounds: IRect::default(), hash: h.finish() });
    }

    pub fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
            let mut h = FxHasher::default();
            h.write_u8(8);
            self.list.items.push(Item { cmd: DrawCmd::PopClip, bounds: IRect::default(), hash: h.finish() });
        }
    }
}

/// Rasterizes display lists. Holds scratch buffers and the glyph cache.
#[derive(Default)]
pub struct Renderer {
    scratch: Scratch,
    pub glyphs: GlyphCache,
}

impl Renderer {
    /// Repaint `damage` regions of `target` from `list`.
    pub fn render(&mut self, list: &DisplayList, target: &mut Target, damage: &[IRect], fonts: &Fonts, background: Color) {
        for d in damage {
            let d = d.intersect(&target.bounds());
            if d.is_empty() {
                continue;
            }
            target.with_clip(d, |t| {
                t.clear(background);
                self.paint_list(list, t, d, fonts);
            });
        }
    }

    fn paint_list(&mut self, list: &DisplayList, t: &mut Target, damage: IRect, fonts: &Fonts) {
        let mut clips: Vec<IRect> = vec![t.clip];
        for it in &list.items {
            match &it.cmd {
                DrawCmd::PushClip(c) => {
                    let nc = clips.last().copied().unwrap_or(damage).intersect(c);
                    clips.push(nc);
                    t.clip = nc;
                    continue;
                }
                DrawCmd::PopClip => {
                    if clips.len() > 1 {
                        clips.pop();
                    }
                    t.clip = *clips.last().unwrap_or(&damage);
                    continue;
                }
                _ => {}
            }
            if !it.bounds.intersects(&t.clip) {
                continue;
            }
            self.paint_item(&it.cmd, t, fonts);
        }
        t.clip = clips[0];
    }

    fn paint_item(&mut self, cmd: &DrawCmd, t: &mut Target, fonts: &Fonts) {
        let s = &mut self.scratch;
        match cmd {
            DrawCmd::Rect { rect, radii, paint } => t.fill_rrect(*rect, *radii, paint, s),
            DrawCmd::Border { rect, radii, width, paint } => t.stroke_rrect(*rect, *radii, *width, paint, s),
            DrawCmd::Shadow { rect, hole, radius, sigma, color } => t.shadow_rrect(*rect, *hole, *radius, *sigma, *color),
            DrawCmd::Glyphs { glyphs, px, color, bold } => {
                // Hinted glyphs are drawn at whole-pixel sizes (scaled
                // layouts can ask for fractions).
                let px = fonts.text_size(*px);
                for g in glyphs {
                    let (xi, sub) = subpixel_position(g.x);
                    let img = self.glyphs.get(fonts, g.face, g.id, px, sub, *bold, *color);
                    let (x, y) = (xi + img.left, g.y + img.top);
                    if !img.color.is_empty() {
                        // Colour glyphs fade with the text colour's alpha.
                        let r = Rect::new(x as f32, y as f32, img.w as f32, img.h as f32);
                        t.draw_image(&img.color, img.w, img.h, r, Radii::ZERO, color.a as f32 / 255.0, s);
                    } else if !img.lcd.is_empty() {
                        t.draw_lcd_mask(&img.lcd, img.w, img.h, x, y, *color, fonts.render().gamma);
                    } else if img.w > 0 {
                        t.draw_mask(&img.mask, img.w, img.h, x, y, *color);
                    }
                }
            }
            DrawCmd::Image { image, rect, radii, opacity } => {
                t.draw_image(image.pixels(), image.width() as i32, image.height() as i32, *rect, *radii, *opacity, s)
            }
            DrawCmd::Path { path, scale, offset, stroke, paint } => match stroke {
                None => t.fill_path(path, *scale, *offset, paint, s),
                Some(stroke) => t.stroke_path(path, *scale, *offset, *stroke, paint, s),
            },
            DrawCmd::PushClip(_) | DrawCmd::PopClip => {}
        }
    }
}

/// An owned pixel buffer, used for offscreen rendering and tests.
pub struct Pixmap {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u32>,
}

impl Pixmap {
    pub fn new(width: i32, height: i32) -> Pixmap {
        Pixmap { width, height, data: vec![0; (width.max(0) * height.max(0)) as usize] }
    }
    pub fn target(&mut self) -> Target<'_> {
        Target::new(&mut self.data, self.width, self.height, self.width as usize)
    }
    pub fn to_png(&self) -> Vec<u8> {
        crate::image::png::encode(self.width as u32, self.height as u32, &self.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_with(rects: &[(f32, Color)]) -> DisplayList {
        let mut l = DisplayList::default();
        let mut p = Painter::new(&mut l, 1.0, IRect::new(0, 0, 200, 200));
        for &(x, c) in rects {
            p.fill(Rect::new(x, 10.0, 20.0, 20.0), Radii::ZERO, c);
        }
        l
    }

    #[test]
    fn identical_lists_have_no_damage() {
        let a = list_with(&[(0.0, Color::BLACK), (50.0, Color::WHITE)]);
        let b = list_with(&[(0.0, Color::BLACK), (50.0, Color::WHITE)]);
        assert_eq!(b.damage_since(&a, IRect::new(0, 0, 200, 200)), vec![]);
    }

    #[test]
    fn changed_item_damages_only_its_bounds() {
        let a = list_with(&[(0.0, Color::BLACK), (50.0, Color::WHITE)]);
        let b = list_with(&[(0.0, Color::BLACK), (50.0, Color::hex(0xff0000))]);
        let d = b.damage_since(&a, IRect::new(0, 0, 200, 200));
        assert_eq!(d, vec![IRect::new(50, 10, 20, 20)]);
    }

    #[test]
    fn moved_item_damages_old_and_new_place() {
        let a = list_with(&[(0.0, Color::BLACK)]);
        let b = list_with(&[(100.0, Color::BLACK)]);
        let d = b.damage_since(&a, IRect::new(0, 0, 200, 200));
        let total: i64 = d.iter().map(|r| r.area()).sum();
        assert!(total >= 800);
        assert!(d.iter().any(|r| r.x <= 0) && d.iter().any(|r| r.right() >= 120));
    }

    #[test]
    fn reorder_damages_the_overlap() {
        let a = list_with(&[(0.0, Color::BLACK), (10.0, Color::WHITE)]);
        let b = list_with(&[(10.0, Color::WHITE), (0.0, Color::BLACK)]);
        let d = b.damage_since(&a, IRect::new(0, 0, 200, 200));
        // The overlapping strip x in 10..20 must be repainted.
        assert!(d.iter().any(|r| r.x <= 10 && r.right() >= 20));
    }

    #[test]
    fn repeated_clip_markers_do_not_force_full_damage() {
        let build = |c: Color| {
            let mut l = DisplayList::default();
            let mut p = Painter::new(&mut l, 1.0, IRect::new(0, 0, 200, 200));
            for i in 0..3 {
                p.push_clip(Rect::new(i as f32 * 60.0, 0.0, 50.0, 50.0));
                p.fill(Rect::new(i as f32 * 60.0, 0.0, 40.0, 40.0), Radii::ZERO, if i == 2 { c } else { Color::BLACK });
                p.pop_clip();
            }
            l
        };
        let d = build(Color::WHITE).damage_since(&build(Color::BLACK), IRect::new(0, 0, 200, 200));
        assert_eq!(d, vec![IRect::new(120, 0, 40, 40)]);
    }

    #[test]
    fn a_change_of_thousands_of_pieces_is_merged_at_once() {
        // A list of 3000 separate pieces scrolled by a few pixels: 6000
        // rectangles, which took this function most of a minute.
        let rects: Vec<IRect> = (0..6000).map(|i| IRect::new(i % 60 * 30, i / 60 * 10, 20, 6)).collect();
        let all = rects.iter().fold(IRect::default(), |a, b| a.union(b));
        // The time this thread ran, which other work on the machine leaves alone.
        let used = || crate::platform::Usage::now().cpu;
        let t = used();
        let m = merge_rects(rects.clone(), 6);
        let took = used() - t;
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        assert!(m.len() <= 6, "{m:?}");
        assert!(rects.iter().all(|r| m.iter().any(|m| m.union(r) == *m)), "a piece is left out: {m:?}");
        assert_eq!(m.iter().fold(IRect::default(), |a, b| a.union(b)), all);
    }

    #[test]
    fn far_apart_changes_stay_apart_in_a_long_list() {
        // Two blocks of 100 pieces at the ends of a panel.
        let block = |x: i32| (0..100).map(move |i| IRect::new(x + i % 10 * 12, i / 10 * 4, 10, 3));
        let m = merge_rects(block(0).chain(block(1800)).collect(), 6);
        let area: i64 = m.iter().map(IRect::area).sum();
        assert!(area <= 2 * 118 * 39, "{m:?}");
    }

    #[test]
    fn merge_keeps_count_bounded() {
        let rects: Vec<IRect> = (0..20).map(|i| IRect::new(i * 30, 0, 10, 10)).collect();
        let m = merge_rects(rects, 4);
        assert!(m.len() <= 4);
        let union = m.iter().fold(IRect::default(), |a, b| a.union(b));
        assert_eq!(union, IRect::new(0, 0, 580, 10));
    }
}
