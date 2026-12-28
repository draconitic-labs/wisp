//! Software rasterizer. Everything draws into a [`Target`]: a borrowed slice of
//! premultiplied ARGB pixels (often the compositor's shared-memory buffer
//! itself) with a rectangular clip.
//!
//! Rectangles and rounded rectangles, the bulk of any UI, use exact
//! per-row coverage with solid interior spans. Arbitrary paths go through a
//! signed-area accumulation rasterizer (the approach of font-rs) over just
//! their clipped bounding box.

use crate::color::{Color, blend, blend_cov, mul8x4};
use crate::geom::{IRect, Point, Radii, Rect};

/// A mutable view of pixels with a clip rectangle.
pub struct Target<'a> {
    pub data: &'a mut [u32],
    pub width: i32,
    pub height: i32,
    /// Pixels per row (≥ width).
    pub stride: usize,
    pub clip: IRect,
}

impl<'a> Target<'a> {
    pub fn new(data: &'a mut [u32], width: i32, height: i32, stride: usize) -> Self {
        assert!(data.len() >= stride * height as usize, "pixel buffer too small");
        Target { data, width, height, stride, clip: IRect::new(0, 0, width, height) }
    }
    pub fn bounds(&self) -> IRect {
        IRect::new(0, 0, self.width, self.height)
    }
    /// Run `f` with the clip narrowed to `r`, then restore it.
    pub fn with_clip<R>(&mut self, r: IRect, f: impl FnOnce(&mut Self) -> R) -> R {
        let old = self.clip;
        self.clip = self.clip.intersect(&r);
        let out = f(self);
        self.clip = old;
        out
    }
    #[inline]
    fn row(&mut self, y: i32) -> &mut [u32] {
        let s = y as usize * self.stride;
        &mut self.data[s..s + self.width as usize]
    }
    pub fn clear(&mut self, color: Color) {
        let c = color.premul();
        let clip = self.clip;
        for y in clip.y..clip.bottom() {
            self.row(y)[clip.x as usize..clip.right() as usize].fill(c);
        }
    }
}

/// Something that yields a premultiplied color per pixel.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Solid(Color),
    /// Gradient between two device-space points.
    Linear { from: Point, to: Point, stops: Vec<(f32, Color)> },
    /// Gradient from a device-space center out to `radius`.
    Radial { center: Point, radius: f32, stops: Vec<(f32, Color)> },
}

impl From<Color> for Paint {
    fn from(c: Color) -> Self {
        Paint::Solid(c)
    }
}

/// Prepared form of [`Paint`] for fast per-pixel lookup.
enum Shader {
    Solid(u32),
    Linear { x0: f32, y0: f32, dx: f32, dy: f32, inv_len2: f32, lut: Box<[u32; 256]> },
    Radial { cx: f32, cy: f32, inv_r: f32, lut: Box<[u32; 256]> },
}

fn gradient_lut(stops: &[(f32, Color)]) -> Box<[u32; 256]> {
    let mut lut = Box::new([0u32; 256]);
    if stops.is_empty() {
        return lut;
    }
    for (i, slot) in lut.iter_mut().enumerate() {
        let t = i as f32 / 255.0;
        let c = match stops.iter().position(|s| s.0 >= t) {
            None => stops[stops.len() - 1].1,
            Some(0) => stops[0].1,
            Some(k) => {
                let (a, b) = (stops[k - 1], stops[k]);
                let span = (b.0 - a.0).max(1e-6);
                a.1.lerp(b.1, (t - a.0) / span)
            }
        };
        *slot = c.premul();
    }
    lut
}

impl Shader {
    fn new(p: &Paint) -> Shader {
        match p {
            Paint::Solid(c) => Shader::Solid(c.premul()),
            Paint::Linear { from, to, stops } => {
                let (dx, dy) = (to.x - from.x, to.y - from.y);
                let l2 = (dx * dx + dy * dy).max(1e-6);
                Shader::Linear { x0: from.x, y0: from.y, dx, dy, inv_len2: 1.0 / l2, lut: gradient_lut(stops) }
            }
            Paint::Radial { center, radius, stops } => {
                Shader::Radial { cx: center.x, cy: center.y, inv_r: 1.0 / radius.max(1e-6), lut: gradient_lut(stops) }
            }
        }
    }
    #[inline]
    fn at(&self, x: i32, y: i32) -> u32 {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        match self {
            Shader::Solid(c) => *c,
            Shader::Linear { x0, y0, dx, dy, inv_len2, lut } => {
                let t = ((px - x0) * dx + (py - y0) * dy) * inv_len2;
                lut[(t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize]
            }
            Shader::Radial { cx, cy, inv_r, lut } => {
                let t = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() * inv_r;
                lut[(t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize]
            }
        }
    }
    fn opaque_solid(&self) -> Option<u32> {
        match self {
            Shader::Solid(c) if c >> 24 == 255 => Some(*c),
            _ => None,
        }
    }
}

/// Blend a row of float coverage values (0..=1) with a shader.
fn blend_row(row: &mut [u32], x0: i32, y: i32, cov: &[f32], sh: &Shader) {
    let solid = sh.opaque_solid();
    for (i, &c) in cov.iter().enumerate() {
        if c <= 0.0 {
            continue;
        }
        let x = x0 + i as i32;
        let dst = &mut row[x as usize];
        if c >= 0.999 {
            match solid {
                Some(s) => *dst = s,
                None => *dst = blend(*dst, sh.at(x, y)),
            }
        } else {
            *dst = blend_cov(*dst, sh.at(x, y), (c * 255.0 + 0.5) as u32);
        }
    }
}

/// Fraction of the pixel interval `[p, p+1]` covered by `[lo, hi]`.
#[inline]
fn span_cov(p: f32, lo: f32, hi: f32) -> f32 {
    ((p + 1.0).min(hi) - p.max(lo)).clamp(0.0, 1.0)
}

/// Add `sign * coverage` of a rounded rectangle to `out` for pixel row `y`,
/// columns `x0..x0+out.len()`. Exact for straight edges, distance-field
/// approximation within the corner squares.
fn rrect_row(r: &Rect, rad: &Radii, y: i32, x0: i32, out: &mut [f32], sign: f32) {
    let (top, bot) = (r.y, r.bottom());
    let (left, right) = (r.x, r.right());
    let fy = y as f32;
    let cy = fy + 0.5;
    let cov_y = span_cov(fy, top, bot);
    if cov_y <= 0.0 {
        return;
    }
    // Which corner radius (if any) governs each side of this row.
    let lr = if cy < top + rad.tl { rad.tl } else if cy > bot - rad.bl { rad.bl } else { 0.0 };
    let rr = if cy < top + rad.tr { rad.tr } else if cy > bot - rad.br { rad.br } else { 0.0 };
    let corner_y = |radius: f32| if cy < top + radius { top + radius } else { bot - radius };
    for (i, o) in out.iter_mut().enumerate() {
        let fx = (x0 + i as i32) as f32;
        let cx = fx + 0.5;
        let c = if lr > 0.0 && cx < left + lr {
            corner_cov(cx, cy, left + lr, corner_y(lr), lr)
        } else if rr > 0.0 && cx > right - rr {
            corner_cov(cx, cy, right - rr, corner_y(rr), rr)
        } else {
            span_cov(fx, left, right) * cov_y
        };
        *o += sign * c;
    }
}

/// Coverage of a pixel centered at (px, py) by a disc of radius `r` at (cx, cy),
/// used only where the pixel lies in that corner's quadrant.
#[inline]
fn corner_cov(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// Reusable scratch memory so steady-state drawing does not allocate.
#[derive(Default)]
pub struct Scratch {
    row: Vec<f32>,
    acc: Vec<f32>,
    polys: Vec<Vec<Point>>,
    strokes: Vec<Vec<Point>>,
    /// An image's source columns for each device column, and its last two
    /// source rows scaled to the device's width.
    columns: Vec<(u32, u32, u32)>,
    lines: [Vec<u32>; 2],
}

impl Target<'_> {
    /// Fill a rounded rectangle (device pixels).
    pub fn fill_rrect(&mut self, r: Rect, radii: Radii, paint: &Paint, s: &mut Scratch) {
        let radii = radii.fit(r.w, r.h);
        let b = r.round_out().intersect(&self.clip);
        if b.is_empty() {
            return;
        }
        let sh = Shader::new(paint);
        // Fast path: opaque, axis-aligned and pixel-aligned.
        if radii.is_zero() && r.x.fract() == 0.0 && r.y.fract() == 0.0 && r.w.fract() == 0.0 && r.h.fract() == 0.0 {
            if let Some(c) = sh.opaque_solid() {
                for y in b.y..b.bottom() {
                    self.row(y)[b.x as usize..b.right() as usize].fill(c);
                }
                return;
            }
        }
        s.row.resize(b.w as usize, 0.0);
        let inner_top = r.y + radii.tl.max(radii.tr);
        let inner_bot = r.bottom() - radii.bl.max(radii.br);
        for y in b.y..b.bottom() {
            let fy = y as f32;
            let row = &mut s.row[..b.w as usize];
            // Rows fully inside the straight part: compute coverage once per
            // column only at the two fractional ends.
            if fy >= inner_top && fy + 1.0 <= inner_bot {
                for (i, o) in row.iter_mut().enumerate() {
                    *o = span_cov((b.x + i as i32) as f32, r.x, r.right());
                }
            } else {
                row.fill(0.0);
                rrect_row(&r, &radii, y, b.x, row, 1.0);
            }
            let dst = self.row(y);
            blend_row(dst, b.x, y, row, &sh);
        }
    }

    /// Stroke the inside of a rounded rectangle with `width` (CSS border-box).
    pub fn stroke_rrect(&mut self, r: Rect, radii: Radii, width: f32, paint: &Paint, s: &mut Scratch) {
        if width <= 0.0 {
            return;
        }
        let radii = radii.fit(r.w, r.h);
        let b = r.round_out().intersect(&self.clip);
        if b.is_empty() {
            return;
        }
        let inner = r.inflate(-width);
        let iradii = Radii {
            tl: (radii.tl - width).max(0.0),
            tr: (radii.tr - width).max(0.0),
            br: (radii.br - width).max(0.0),
            bl: (radii.bl - width).max(0.0),
        };
        let sh = Shader::new(paint);
        s.row.resize(b.w as usize, 0.0);
        for y in b.y..b.bottom() {
            let row = &mut s.row[..b.w as usize];
            row.fill(0.0);
            rrect_row(&r, &radii, y, b.x, row, 1.0);
            if !inner.is_empty() {
                rrect_row(&inner, &iradii, y, b.x, row, -1.0);
            }
            let dst = self.row(y);
            blend_row(dst, b.x, y, row, &sh);
        }
    }

    /// Soft shadow of a rounded rectangle, Gaussian blur `sigma` (device px).
    /// Uses Evan Wallace's closed-form approximation: exact along one axis,
    /// four-sample integration along the other.
    /// Gaussian shadow of a rounded rect `r`, skipping pixels that lie fully
    /// inside the rounded box `hole` (the shadow-casting box itself, which
    /// is painted over it; pass an empty rect to draw everywhere).
    pub fn shadow_rrect(&mut self, r: Rect, hole: Rect, radius: f32, sigma: f32, color: Color) {
        if color.a == 0 {
            return;
        }
        let sigma = sigma.max(0.5);
        let b = r.inflate(3.0 * sigma).round_out().intersect(&self.clip);
        if b.is_empty() {
            return;
        }
        let corner = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let c = color.premul();
        let center = r.center();
        let half = (r.w * 0.5, r.h * 0.5);
        // Interior where the mask is effectively 1.
        let solid = r.inflate(-(3.0 * sigma + corner));
        // Whole pixels inside the box: its rect minus the corner squares,
        // as a horizontal band (full width) and a vertical band (full height).
        let hc = radius.min(hole.w * 0.5).min(hole.h * 0.5).max(0.0);
        let band_x = (hole.x.ceil() as i32, (hole.right()).floor() as i32);
        let band_y = ((hole.y + hc).ceil() as i32, (hole.bottom() - hc).floor() as i32);
        let core_x = ((hole.x + hc).ceil() as i32, (hole.right() - hc).floor() as i32);
        let core_y = (hole.y.ceil() as i32, hole.bottom().floor() as i32);
        for y in b.y..b.bottom() {
            let py = y as f32 + 0.5;
            let row_solid = py > solid.y && py < solid.bottom();
            // Skipped span [sx0, sx1) of this row.
            let (sx0, sx1) = if hole.is_empty() {
                (0, 0)
            } else if y >= band_y.0 && y < band_y.1 {
                band_x
            } else if y >= core_y.0 && y < core_y.1 {
                core_x
            } else {
                (0, 0)
            };
            let row = y as usize * self.stride;
            let (l, r0) = (b.x, b.right());
            let spans = (l..sx0.clamp(l, r0)).chain(sx1.clamp(l, r0).max(sx0.clamp(l, r0))..r0);
            for x in spans {
                let px = x as f32 + 0.5;
                let v = if row_solid && px > solid.x && px < solid.right() {
                    1.0
                } else {
                    rounded_box_shadow(px - center.x, py - center.y, half, sigma, corner)
                };
                if v > 0.002 {
                    let i = row + x as usize;
                    self.data[i] = blend_cov(self.data[i], c, (v * 255.0 + 0.5) as u32);
                }
            }
        }
    }

    /// Fill an arbitrary path given as closed device-space polylines (nonzero).
    pub fn fill_polys(&mut self, polys: &[Vec<Point>], paint: &Paint, s: &mut Scratch) {
        let mut bb = Rect::ZERO;
        for p in polys {
            for q in p {
                bb = bb.union(&Rect::new(q.x, q.y, 0.001, 0.001));
            }
        }
        let b = bb.round_out().intersect(&self.clip);
        if b.is_empty() {
            return;
        }
        let (w, h) = (b.w as usize, b.h as usize);
        let stride = w + 2;
        s.acc.clear();
        s.acc.resize(stride * h + 2, 0.0);
        let (ox, oy) = (b.x as f32, b.y as f32);
        for poly in polys {
            for i in 0..poly.len() {
                let a = poly[i];
                let c = poly[(i + 1) % poly.len()];
                accumulate_clipped(&mut s.acc, stride, w as f32, h, Point::new(a.x - ox, a.y - oy), Point::new(c.x - ox, c.y - oy));
            }
        }
        let sh = Shader::new(paint);
        s.row.resize(w, 0.0);
        for yi in 0..h {
            let mut acc = 0.0f32;
            let line = &mut s.acc[yi * stride..yi * stride + w];
            for (x, a) in line.iter_mut().enumerate() {
                acc += *a;
                *a = 0.0;
                s.row[x] = acc.abs().min(1.0);
            }
            let y = b.y + yi as i32;
            let dst = self.row(y);
            blend_row(dst, b.x, y, &s.row[..w], &sh);
        }
    }

    /// Fill a path transformed by `scale` then `offset`.
    pub fn fill_path(&mut self, path: &super::path::Path, scale: f32, offset: Point, paint: &Paint, s: &mut Scratch) {
        let mut polys = std::mem::take(&mut s.polys);
        polys.clear();
        path.flatten(scale, offset, 0.05, &mut polys);
        self.fill_polys(&polys, paint, s);
        s.polys = polys;
    }

    /// Stroke a path with a device-space line width.
    pub fn stroke_path(
        &mut self,
        path: &super::path::Path,
        scale: f32,
        offset: Point,
        (width, cap): (f32, super::path::LineCap),
        paint: &Paint,
        s: &mut Scratch,
    ) {
        let mut polys = std::mem::take(&mut s.polys);
        let mut strokes = std::mem::take(&mut s.strokes);
        polys.clear();
        strokes.clear();
        path.flatten(scale, offset, 0.05, &mut polys);
        // Closed subpaths end on their first point (see `flatten`).
        super::path::stroke_polylines(&polys, width, false, cap, &mut strokes);
        self.fill_polys(&strokes, paint, s);
        s.polys = polys;
        s.strokes = strokes;
    }

    /// Blend an 8-bit alpha mask tinted with `color` at integer position.
    pub fn draw_mask(&mut self, mask: &[u8], mw: i32, mh: i32, x: i32, y: i32, color: Color) {
        let dst = IRect::new(x, y, mw, mh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        let c = color.premul();
        for yy in dst.y..dst.bottom() {
            let mrow = &mask[((yy - y) * mw) as usize..((yy - y + 1) * mw) as usize];
            let row = self.row(yy);
            for xx in dst.x..dst.right() {
                let a = mrow[(xx - x) as usize] as u32;
                if a != 0 {
                    row[xx as usize] = blend_cov(row[xx as usize], c, a);
                }
            }
        }
    }

    /// Blend a subpixel coverage mask ([`crate::text::GlyphImage::lcd`])
    /// tinted with `color` at integer position. Each colour channel of an
    /// opaque pixel takes its own coverage, as Qt blends subpixel text;
    /// translucent pixels, whose final background is unknown, take the
    /// plain coverage instead. With `gamma`, opaque pixels blend in linear
    /// light.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_lcd_mask(&mut self, mask: &[u32], mw: i32, mh: i32, x: i32, y: i32, color: Color, gamma: bool) {
        let dst = IRect::new(x, y, mw, mh).intersect(&self.clip);
        if dst.is_empty() {
            return;
        }
        let c = color.premul();
        let linear = gamma.then(|| (color, LinearLut::get()));
        for yy in dst.y..dst.bottom() {
            let mrow = &mask[((yy - y) * mw) as usize..((yy - y + 1) * mw) as usize];
            let row = self.row(yy);
            for xx in dst.x..dst.right() {
                let m = mrow[(xx - x) as usize];
                if m & 0x00ff_ffff != 0 {
                    let d = &mut row[xx as usize];
                    *d = match linear {
                        Some((color, lut)) if *d >> 24 == 255 => lut.blend(*d, color, m),
                        _ => lcd_blend(*d, c, m),
                    };
                }
            }
        }
    }

    /// Draw premultiplied pixels `src` (sw×sh) scaled into device rect `r`
    /// with bilinear filtering, optional rounded corners and opacity.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image(&mut self, src: &[u32], sw: i32, sh: i32, r: Rect, radii: Radii, opacity: f32, s: &mut Scratch) {
        let b = r.round_out().intersect(&self.clip);
        if b.is_empty() || sw <= 0 || sh <= 0 {
            return;
        }
        let radii = radii.fit(r.w, r.h);
        let op = (opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let (kx, ky) = (sw as f32 / r.w, sh as f32 / r.h);
        let aligned = (kx - 1.0).abs() < 1e-4 && (ky - 1.0).abs() < 1e-4 && r.x.fract() == 0.0 && r.y.fract() == 0.0;
        let (ox, oy) = (r.x as i32, r.y as i32);
        if aligned && radii.is_zero() && op == 255 && b.x >= ox && b.y >= oy && b.right() <= ox + sw && b.bottom() <= oy + sh {
            // Unscaled, square-cornered and at full opacity: every pixel is
            // fully covered, so each row is a straight source-over of the
            // source row (a copy where the source is opaque). A full-window
            // image redrawn every frame, such as an animation, stays cheap.
            for y in b.y..b.bottom() {
                let from = ((y - oy) * sw + (b.x - ox)) as usize;
                let to = y as usize * self.stride + b.x as usize;
                let src_row = &src[from..from + b.w as usize];
                for (d, &p) in self.data[to..to + b.w as usize].iter_mut().zip(src_row) {
                    *d = blend(*d, p);
                }
            }
            return;
        }
        // Scaled across first, each source row once however many device rows
        // it is part of, then down.
        let (kx, ky) = if aligned { (1.0, 1.0) } else { (kx, ky) };
        let Scratch { row, columns, lines, .. } = s;
        columns.clear();
        columns.extend((b.x..b.right()).map(|x| between((x as f32 + 0.5 - r.x) * kx - 0.5, sw)));
        let mut held = [None; 2];
        row.resize(b.w as usize, 0.0);
        for y in b.y..b.bottom() {
            let row_cov = &mut row[..b.w as usize];
            row_cov.fill(0.0);
            rrect_row(&r, &radii, y, b.x, row_cov, 1.0);
            let (y0, y1, fy) = between((y as f32 + 0.5 - r.y) * ky - 0.5, sh);
            for y in [y0 as usize, y1 as usize] {
                if held[y % 2].replace(y) != Some(y) {
                    let from = &src[y * sw as usize..][..sw as usize];
                    let line = &mut lines[y % 2];
                    line.clear();
                    line.extend(columns.iter().map(|&(x0, x1, fx)| mix(from[x0 as usize], from[x1 as usize], fx)));
                }
            }
            let (top, bottom) = (&lines[y0 as usize % 2], &lines[y1 as usize % 2]);
            let to = y as usize * self.stride + b.x as usize;
            let out = &mut self.data[to..to + b.w as usize];
            for (((d, &cov), &t), &u) in out.iter_mut().zip(&*row_cov).zip(top).zip(bottom) {
                // `blend_cov` without its branches, for the compiler to do
                // several pixels at once.
                let a = ((cov * op as f32 + 0.5) as i32).min(255);
                let p = mul8x4(mix(t, u, fy), a as u32);
                let under = p.wrapping_add(mul8x4(*d, 255 - (p >> 24)));
                *d = if p >> 24 == 0 { *d } else { under };
            }
        }
    }
}

/// The two of `n` samples that `at` lies between, and how far along in 256ths.
fn between(at: f32, n: i32) -> (u32, u32, u32) {
    let at = at.clamp(0.0, (n - 1) as f32);
    let i = at as i32;
    (i as u32, (i + 1).min(n - 1) as u32, ((at - i as f32) * 256.0) as u32)
}

/// Each channel's `a + (b - a) * t / 256`, two channels at a time.
#[inline(always)]
fn mix(a: u32, b: u32, t: u32) -> u32 {
    let rb = ((a & 0x00ff_00ff) * (256 - t) + (b & 0x00ff_00ff) * t) >> 8;
    let ag = ((a >> 8) & 0x00ff_00ff) * (256 - t) + ((b >> 8) & 0x00ff_00ff) * t;
    (rb & 0x00ff_00ff) | (ag & 0xff00_ff00)
}

/// Fast erf approximation (Abramowitz–Stegun style, max error ~5e-4).
#[inline]
fn erf(x: f32) -> f32 {
    let s = x.signum();
    let a = x.abs();
    let t = 1.0 + (0.278_393 + (0.230_389 + 0.078_108 * (a * a)) * a) * a;
    let t2 = t * t;
    s - s / (t2 * t2)
}

#[inline]
fn gaussian(x: f32, sigma: f32) -> f32 {
    (-(x * x) / (2.0 * sigma * sigma)).exp() / (2.506_628_3 * sigma)
}

fn rounded_box_shadow_x(x: f32, y: f32, sigma: f32, corner: f32, half: (f32, f32)) -> f32 {
    let delta = (half.1 - corner - y.abs()).min(0.0);
    let curved = half.0 - corner + (corner * corner - delta * delta).max(0.0).sqrt();
    let k = std::f32::consts::FRAC_1_SQRT_2 / sigma;
    let a = 0.5 + 0.5 * erf((x - curved) * k);
    let b = 0.5 + 0.5 * erf((x + curved) * k);
    b - a
}

fn rounded_box_shadow(px: f32, py: f32, half: (f32, f32), sigma: f32, corner: f32) -> f32 {
    let low = py - half.1;
    let high = py + half.1;
    let start = (-3.0 * sigma).clamp(low, high);
    let end = (3.0 * sigma).clamp(low, high);
    let step = (end - start) / 4.0;
    let mut y = start + step * 0.5;
    let mut v = 0.0;
    for _ in 0..4 {
        v += rounded_box_shadow_x(px, py - y, sigma, corner, half) * gaussian(y, sigma) * step;
        y += step;
    }
    v
}

/// Accumulate one edge into the signed-area buffer, splitting it where it
/// leaves `[0, w]` horizontally; outside parts collapse onto the border, which
/// preserves winding for every pixel inside.
fn accumulate_clipped(acc: &mut [f32], stride: usize, w: f32, h: usize, p0: Point, p1: Point) {
    let mut pts = [p0, p1, p1, p1];
    let mut n = 2;
    for edge in [0.0f32, w] {
        let mut i = 0;
        while i + 1 < n {
            let (a, b) = (pts[i], pts[i + 1]);
            if (a.x < edge) != (b.x < edge) && (a.x - b.x).abs() > 1e-9 {
                let t = (edge - a.x) / (b.x - a.x);
                let m = Point::new(edge, a.y + (b.y - a.y) * t);
                if n < 4 {
                    pts.copy_within(i + 1..n, i + 2);
                    pts[i + 1] = m;
                    n += 1;
                    i += 1;
                }
            }
            i += 1;
        }
    }
    for i in 0..n - 1 {
        let a = Point::new(pts[i].x.clamp(0.0, w), pts[i].y);
        let b = Point::new(pts[i + 1].x.clamp(0.0, w), pts[i + 1].y);
        accumulate_line(acc, stride, w, h, a, b);
    }
}

/// Signed-area accumulation for one line (after font-rs by Raph Levien).
fn accumulate_line(acc: &mut [f32], stride: usize, w: f32, h: usize, p0: Point, p1: Point) {
    if (p0.y - p1.y).abs() <= f32::EPSILON {
        return;
    }
    let (dir, p0, p1) = if p0.y < p1.y { (1.0, p0, p1) } else { (-1.0, p1, p0) };
    let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
    let mut x = p0.x;
    if p0.y < 0.0 {
        x -= p0.y * dxdy;
    }
    let y_start = p0.y.max(0.0) as usize;
    let y_end = (p1.y.ceil().max(0.0) as usize).min(h);
    for y in y_start..y_end {
        let line = y * stride;
        let dy = ((y + 1) as f32).min(p1.y) - (y as f32).max(p0.y);
        let xnext = x + dxdy * dy;
        let d = dy * dir;
        // Stepping can drift a hair outside [0, w]; a value like -1e-7 would
        // floor to -1 and move this row's coverage one pixel right.
        let (xa, xb) = (x.clamp(0.0, w), xnext.clamp(0.0, w));
        let (x0, x1) = if xa < xb { (xa, xb) } else { (xb, xa) };
        let x0f = x0.floor();
        let x0i = x0f as usize;
        let x1c = x1.ceil();
        let x1i = x1c as usize;
        if x1i <= x0i + 1 {
            let xmf = 0.5 * (xa + xb) - x0f;
            acc[line + x0i] += d - d * xmf;
            acc[line + x0i + 1] += d * xmf;
        } else {
            let s = (x1 - x0).recip();
            let x0frac = x0 - x0f;
            let a0 = 0.5 * s * (1.0 - x0frac) * (1.0 - x0frac);
            let x1frac = x1 - x1c + 1.0;
            let am = 0.5 * s * x1frac * x1frac;
            acc[line + x0i] += d * a0;
            if x1i == x0i + 2 {
                acc[line + x0i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - x0frac);
                acc[line + x0i + 1] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    acc[line + xi] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                acc[line + x1i - 1] += d * (1.0 - a2 - am);
            }
            acc[line + x1i] += d * am;
        }
        x = xnext;
    }
}

/// One pixel of [`Target::draw_lcd_mask`]: `m` is `grey << 24 | r << 16 |
/// g << 8 | b` coverage, `c` premultiplied.
#[inline]
fn lcd_blend(d: u32, c: u32, m: u32) -> u32 {
    if d >> 24 != 255 {
        return blend_cov(d, c, m >> 24);
    }
    if m & 0x00ff_ffff == 0x00ff_ffff {
        return blend(d, c);
    }
    let s = blend(d, c);
    let ch = |v: u32, sh: u32| (v >> sh) & 255;
    let mix = |sh: u32| {
        let a = ch(m, sh);
        let x = ch(s, sh) * a + ch(d, sh) * (255 - a);
        ((x + (x >> 8) + 0x80) >> 8) << sh
    };
    0xff00_0000 | mix(16) | mix(8) | mix(0)
}

/// sRGB to linear light and back, for [`Target::draw_lcd_mask`] with
/// gamma.
struct LinearLut {
    /// sRGB value to linear light, 0..=4095.
    lin: [u16; 256],
    /// Linear light (0..=4095) to sRGB value.
    srgb: [u8; 4096],
}

impl LinearLut {
    fn get() -> &'static LinearLut {
        static LUT: std::sync::OnceLock<Box<LinearLut>> = std::sync::OnceLock::new();
        LUT.get_or_init(|| {
            let to_lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            let to_srgb = |l: f32| if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
            let mut lut = Box::new(LinearLut { lin: [0; 256], srgb: [0; 4096] });
            for (i, v) in lut.lin.iter_mut().enumerate() {
                *v = (to_lin(i as f32 / 255.0) * 4095.0).round() as u16;
            }
            for (i, v) in lut.srgb.iter_mut().enumerate() {
                *v = (to_srgb(i as f32 / 4095.0) * 255.0).round() as u8;
            }
            lut
        })
    }

    /// `color` over the opaque pixel `d` with subpixel coverage `m`, each
    /// channel mixed in linear light.
    fn blend(&self, d: u32, color: Color, m: u32) -> u32 {
        let a = color.a as i32;
        let mix = |sh: u32, fg: u8| {
            let cov = ((m >> sh) & 255) as i32 * a / 255;
            let dl = self.lin[((d >> sh) & 255) as usize] as i32;
            let l = dl + (self.lin[fg as usize] as i32 - dl) * cov / 255;
            (self.srgb[l as usize] as u32) << sh
        };
        0xff00_0000 | mix(16, color.r) | mix(8, color.g) | mix(0, color.b)
    }
}

/// Rasterize closed polylines (already in mask space) into a `w`×`h` 8-bit
/// coverage mask, nonzero rule. Used for glyphs and cursor images.
pub fn rasterize_mask(polys: &[Vec<Point>], w: usize, h: usize, acc: &mut Vec<f32>) -> Vec<u8> {
    let stride = w + 2;
    acc.clear();
    acc.resize(stride * h + 2, 0.0);
    for poly in polys {
        for i in 0..poly.len() {
            accumulate_clipped(acc, stride, w as f32, h, poly[i], poly[(i + 1) % poly.len()]);
        }
    }
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        let mut a = 0.0f32;
        for x in 0..w {
            a += acc[y * stride + x];
            out[y * w + x] = (a.abs().min(1.0) * 255.0 + 0.5) as u8;
        }
    }
    out
}

/// Multiply every pixel in the clip by `alpha` (0..=255), for fades.
pub fn fade(t: &mut Target, alpha: u32) {
    let clip = t.clip;
    for y in clip.y..clip.bottom() {
        for p in &mut t.row(y)[clip.x as usize..clip.right() as usize] {
            *p = mul8x4(*p, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::path::Path;

    #[test]
    fn subpixel_text_blends_per_channel_on_opaque_pixels() {
        let (white, black) = (0xffff_ffffu32, 0xff00_0000u32);
        // Red subpixel covered: red goes dark, green and blue stay.
        assert_eq!(lcd_blend(white, black, 0x55ff_0000), 0xff00_ffff);
        // Half coverage rounds as Qt's qt_div_255.
        assert_eq!(lcd_blend(white, black, 0x8080_8080), 0xff7f_7f7f);
        // Full coverage is plain source-over.
        let half_red = Color::rgba(255, 0, 0, 128).premul();
        assert_eq!(lcd_blend(white, half_red, 0xffff_ffff), blend(white, half_red));
    }

    #[test]
    fn gamma_blends_subpixel_text_in_linear_light() {
        let lut = LinearLut::get();
        let (bg, fg) = (0xff00_0000u32, Color::WHITE);
        // Half coverage of white on black is mid-grey in light (188), not
        // in sRGB values (128).
        let px = lut.blend(bg, fg, 0x8080_8080);
        assert!((187..=189).contains(&(px & 255)), "{px:x}");
        assert_eq!(lut.blend(bg, fg, 0xffff_ffff), 0xffff_ffff);
        assert_eq!(lut.blend(0xff12_3456, fg, 0), 0xff12_3456);
    }

    #[test]
    fn subpixel_text_is_grey_on_translucent_pixels() {
        let white = Color::WHITE.premul();
        // The grey coverage (top byte) applies, not the channels.
        assert_eq!(lcd_blend(0, white, 0x80ff_0000), blend_cov(0, white, 0x80));
        let px = lcd_blend(0x4000_0000, white, 0x80ff_0000);
        assert!((px >> 16) & 255 == px & 255);
    }

    fn target(buf: &mut Vec<u32>, w: i32, h: i32) -> Target<'_> {
        buf.resize((w * h) as usize, 0);
        Target::new(buf, w, h, w as usize)
    }

    fn alpha(t: &Target, x: i32, y: i32) -> u32 {
        t.data[(y * t.width + x) as usize] >> 24
    }

    #[test]
    fn an_aligned_opaque_image_is_a_source_over_of_its_rows() {
        // Opaque, translucent and clear premultiplied pixels, drawn unscaled
        // and partly clipped over a background: inside, each pixel is the
        // source over the background; outside, nothing changes.
        let (w, h, sw, sh) = (12, 9, 7, 5);
        let src: Vec<u32> = (0..sw * sh)
            .map(|i| match i % 3 {
                0 => 0xff10_2030 + i as u32,
                1 => 0x8040_2010,
                _ => 0,
            })
            .collect();
        let mut buf = vec![0xff33_4455; (w * h) as usize];
        let mut t = target(&mut buf, w, h);
        t.clip = IRect::new(0, 0, 8, 9);
        let mut s = Scratch::default();
        t.draw_image(&src, sw, sh, Rect::new(3.0, 2.0, sw as f32, sh as f32), Radii::ZERO, 1.0, &mut s);
        for y in 0..h {
            for x in 0..w {
                let inside = (3..8).contains(&x) && (2..2 + sh).contains(&y);
                let expected = if inside { blend(0xff33_4455, src[((y - 2) * sw + x - 3) as usize]) } else { 0xff33_4455 };
                assert_eq!(t.data[(y * w + x) as usize], expected, "pixel {x},{y}");
            }
        }
    }

    /// Every pixel of an image sampled by itself, as the definition of what
    /// `draw_image` draws.
    fn draw_image_by_pixel(t: &mut Target, src: &[u32], (sw, sh): (i32, i32), r: Rect, radii: Radii, opacity: f32) {
        let b = r.round_out().intersect(&t.clip);
        let op = (opacity * 255.0 + 0.5) as u32;
        let mut row = vec![0.0; b.w as usize];
        for y in b.y..b.bottom() {
            row.fill(0.0);
            rrect_row(&r, &radii.fit(r.w, r.h), y, b.x, &mut row, 1.0);
            let (y0, y1, fy) = between((y as f32 + 0.5 - r.y) * (sh as f32 / r.h) - 0.5, sh);
            for x in b.x..b.right() {
                let (x0, x1, fx) = between((x as f32 + 0.5 - r.x) * (sw as f32 / r.w) - 0.5, sw);
                let p = |x: u32, y: u32| src[(y as i32 * sw + x as i32) as usize];
                let px = mix(mix(p(x0, y0), p(x1, y0), fx), mix(p(x0, y1), p(x1, y1), fx), fy);
                let d = &mut t.data[(y * t.width + x) as usize];
                *d = blend_cov(*d, px, ((row[(x - b.x) as usize] * op as f32 + 0.5) as u32).min(255));
            }
        }
    }

    #[test]
    fn a_scaled_image_is_the_same_as_pixel_by_pixel() {
        let (w, h, sw, sh) = (61, 47, 23, 19);
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let src: Vec<u32> = (0..sw * sh).map(|_| Color::rgba(next() as u8, next() as u8, next() as u8, (next() as u8).saturating_mul(2)).premul()).collect();
        let back: Vec<u32> = (0..w * h).map(|_| next() | 0xff00_0000).collect();
        let mut s = Scratch::default();
        for (r, radius) in [
            (Rect::new(3.0, 2.0, 46.0, 38.0), 0.0),
            (Rect::new(3.25, 2.5, 23.0, 19.0), 0.0),
            (Rect::new(3.0, 2.0, 23.0, 19.0), 6.0),
            (Rect::new(-9.7, -4.2, 88.3, 70.1), 12.0),
            (Rect::new(20.4, 20.6, 7.3, 5.9), 2.0),
        ] {
            for opacity in [1.0, 0.7, 0.0] {
                let (mut a, mut b) = (back.clone(), back.clone());
                let (mut t, mut u) = (target(&mut a, w, h), target(&mut b, w, h));
                t.clip = IRect::new(2, 3, 50, 40);
                u.clip = t.clip;
                t.draw_image(&src, sw, sh, r, Radii::all(radius), opacity, &mut s);
                draw_image_by_pixel(&mut u, &src, (sw, sh), r, Radii::all(radius), opacity);
                assert!(a == b, "{r:?} at {opacity}");
            }
        }
    }

    #[test]
    fn rect_fill_covers_exactly() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 10, 10);
        let mut s = Scratch::default();
        t.fill_rrect(Rect::new(2.0, 2.0, 4.0, 4.0), Radii::ZERO, &Color::WHITE.into(), &mut s);
        assert_eq!(alpha(&t, 2, 2), 255);
        assert_eq!(alpha(&t, 5, 5), 255);
        assert_eq!(alpha(&t, 6, 6), 0);
        assert_eq!(alpha(&t, 1, 2), 0);
    }

    #[test]
    fn half_pixel_edge_is_half_covered() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 10, 10);
        let mut s = Scratch::default();
        t.fill_rrect(Rect::new(2.5, 2.0, 4.0, 4.0), Radii::ZERO, &Color::WHITE.into(), &mut s);
        assert!(alpha(&t, 2, 3).abs_diff(128) <= 1);
    }

    /// Strokes against the exact shape: every point within half the width
    /// of the line, sampled 16 × 16 to the pixel.
    #[test]
    fn strokes_cover_what_lies_near_the_line() {
        use crate::render::path::{LineCap, Path};
        let c = Point::new(16.3, 15.8);
        let mut arc = Path::new();
        arc.arc(c, 11.0, 1.0, 4.4, true);
        let mut zigzag = Path::new();
        zigzag.move_to(4.0, 4.5).line_to(9.2, 25.0).line_to(13.1, 6.0).line_to(27.0, 6.8);
        let cases = [(Path::circle(c, 11.0), 3.0), (arc, 3.0), (Path::circle(c, 11.0), 1.0), (zigzag, 2.0)];
        let errors = cases.map(|(path, width)| {
            let mut buf = Vec::new();
            let mut t = target(&mut buf, 32, 32);
            t.stroke_path(&path, 1.0, Point::ZERO, (width, LineCap::Round), &Paint::Solid(Color::WHITE), &mut Scratch::default());
            let mut lines = Vec::new();
            path.flatten(1.0, Point::ZERO, 0.001, &mut lines);
            let near = |x: f32, y: f32| {
                lines[0].windows(2).any(|s| {
                    let (a, b) = (s[0], s[1]);
                    let (dx, dy) = (b.x - a.x, b.y - a.y);
                    let l = (dx * dx + dy * dy).max(1e-12);
                    let u = (((x - a.x) * dx + (y - a.y) * dy) / l).clamp(0.0, 1.0);
                    (x - a.x - u * dx).powi(2) + (y - a.y - u * dy).powi(2) <= width * width / 4.0
                })
            };
            let (mut worst, mut sum) = (0.0f32, 0.0f32);
            for y in 0..32 {
                for x in 0..32 {
                    let hits = (0..256).filter(|i| near(x as f32 + (i % 16) as f32 / 16.0 + 1.0 / 32.0, y as f32 + (i / 16) as f32 / 16.0 + 1.0 / 32.0)).count();
                    let e = ((t.data[y * 32 + x] >> 24) as f32 / 255.0 - hits as f32 / 256.0).abs();
                    worst = worst.max(e);
                    sum += e;
                }
            }
            (worst, sum / 1024.0)
        });
        // The greatest and the mean error in a pixel's coverage; round ends
        // and corners are polygons of few sides.
        let most = [(0.05, 0.004), (0.1, 0.004), (0.05, 0.004), (0.12, 0.004)];
        assert!(errors.iter().zip(most).all(|(e, m)| e.0 < m.0 && e.1 < m.1), "{errors:?}");
    }

    #[test]
    fn path_matches_rect_area() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 20, 20);
        let mut s = Scratch::default();
        t.fill_path(&Path::rect(Rect::new(3.25, 4.5, 10.0, 6.0)), 1.0, Point::ZERO, &Color::WHITE.into(), &mut s);
        let total: u32 = t.data.iter().map(|p| p >> 24).sum();
        let expect = 60.0 * 255.0;
        assert!((total as f32 - expect).abs() / expect < 0.01, "total {total}");
    }

    #[test]
    fn path_clipped_at_left_keeps_winding() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 20, 20);
        let mut s = Scratch::default();
        // Triangle mostly off the left side.
        let mut p = Path::new();
        p.move_to(-30.0, 0.0).line_to(10.0, 10.0).line_to(-30.0, 20.0).close();
        t.fill_path(&p, 1.0, Point::ZERO, &Color::WHITE.into(), &mut s);
        assert_eq!(alpha(&t, 0, 10), 255);
        assert_eq!(alpha(&t, 15, 10), 0);
    }

    #[test]
    fn edge_on_pixel_boundary_keeps_full_coverage() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 40, 40);
        let mut s = Scratch::default();
        // Leftmost point of the circle lands exactly on the bbox origin.
        t.fill_path(&Path::circle(Point::new(20.0, 20.0), 20.0), 1.0, Point::ZERO, &Color::WHITE.into(), &mut s);
        assert!(alpha(&t, 0, 19) > 200 && alpha(&t, 0, 20) > 200);
        assert!(alpha(&t, 1, 19) > 250);
    }

    #[test]
    fn circle_area() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 40, 40);
        let mut s = Scratch::default();
        t.fill_path(&Path::circle(Point::new(20.0, 20.0), 10.0), 1.0, Point::ZERO, &Color::WHITE.into(), &mut s);
        let total: f32 = t.data.iter().map(|p| (p >> 24) as f32 / 255.0).sum();
        let expect = std::f32::consts::PI * 100.0;
        assert!((total - expect).abs() / expect < 0.01, "area {total}");
    }

    #[test]
    fn rounded_rect_area() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 40, 40);
        let mut s = Scratch::default();
        t.fill_rrect(Rect::new(5.0, 5.0, 30.0, 20.0), Radii::all(6.0), &Color::WHITE.into(), &mut s);
        let total: f32 = t.data.iter().map(|p| (p >> 24) as f32 / 255.0).sum();
        let expect = 600.0 - (4.0 - std::f32::consts::PI) * 36.0;
        assert!((total - expect).abs() / expect < 0.01, "area {total} vs {expect}");
    }

    #[test]
    fn shadow_is_soft_and_bounded() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 60, 60);
        t.shadow_rrect(Rect::new(20.0, 20.0, 20.0, 20.0), Rect::ZERO, 4.0, 4.0, Color::BLACK);
        assert!(alpha(&t, 30, 30) > 240);
        let edge = alpha(&t, 20, 30);
        assert!(edge > 90 && edge < 170, "edge {edge}");
        assert_eq!(alpha(&t, 2, 2), 0);
    }

    #[test]
    fn shadow_skips_its_box() {
        let mut buf = Vec::new();
        let mut t = target(&mut buf, 60, 60);
        let r = Rect::new(20.0, 20.0, 20.0, 20.0);
        t.shadow_rrect(r.translate(Point::new(0.0, 2.0)), r, 4.0, 4.0, Color::BLACK);
        // Inside the box: untouched. Below it: shadow.
        assert_eq!(alpha(&t, 30, 30), 0);
        assert!(alpha(&t, 30, 42) > 60);
        // Corner pixels of the box are not skipped (box covers them partially).
        assert!(alpha(&t, 20, 20) > 0);
    }
}
