//! Colour glyphs from `COLR` (versions 0 and 1) with `CPAL` palettes,
//! painted into premultiplied pixels. Version 1 is a graph of paints:
//! solid colours and linear, radial and sweep gradients, clipped by glyph
//! outlines, transformed, and composited. Angles, gradient geometry and
//! clip boxes follow HarfBuzz 14.1. Variable paints use their default
//! values.

use super::GlyphImage;
use super::ot::Data;
use super::ttf::Font;
use crate::geom::Point;
use crate::render::path::Path;
use crate::render::raster::rasterize_mask;

/// Premultiplied RGBA, 0 to 1.
type Rgba = [f32; 4];
/// An affine transform `[xx, yx, xy, yy, dx, dy]`.
type M = [f32; 6];

fn mul(m: M, t: M) -> M {
    [
        m[0] * t[0] + m[2] * t[1],
        m[1] * t[0] + m[3] * t[1],
        m[0] * t[2] + m[2] * t[3],
        m[1] * t[2] + m[3] * t[3],
        m[0] * t[4] + m[2] * t[5] + m[4],
        m[1] * t[4] + m[3] * t[5] + m[5],
    ]
}

fn apply(m: &M, x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn invert(m: &M) -> Option<M> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

fn around(c: (f32, f32), t: M) -> M {
    mul(mul([1.0, 0.0, 0.0, 1.0, c.0, c.1], t), [1.0, 0.0, 0.0, 1.0, -c.0, -c.1])
}

fn u24(d: Data, o: usize) -> Option<usize> {
    let b = d.0.get(o..o + 3)?;
    Some((b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize)
}

fn f2(d: Data, o: usize) -> f32 {
    d.i16(o).map_or(0.0, |v| v as f32 / 16384.0)
}

fn fword(d: Data, o: usize) -> f32 {
    d.i16(o).map_or(0.0, |v| v as f32)
}

/// A child paint at an Offset24 inside the paint at `p`.
fn child(d: Data, p: usize, o: usize) -> Option<usize> {
    match u24(d, p + o)? {
        0 => None,
        v => Some(p + v),
    }
}

/// A parsed `COLR` table with palette 0 of `CPAL`.
pub(crate) struct Colr {
    at: usize,
    version: u16,
    /// Unpremultiplied colours of palette 0.
    palette: Vec<Rgba>,
}

impl Colr {
    pub fn parse(d: Data, at: usize, cpal: Option<usize>) -> Option<Colr> {
        let version = d.u16(at)?;
        let mut palette = Vec::new();
        if let Some(c) = cpal {
            let entries = d.u16(c + 2).unwrap_or(0) as usize;
            let records = d.off32(c, c + 8);
            let first = d.u16(c + 12).unwrap_or(0) as usize;
            if let Some(r) = records {
                for i in 0..entries {
                    let o = r + (first + i) * 4;
                    let Some(b) = d.0.get(o..o + 4) else { break };
                    palette.push([b[2] as f32 / 255.0, b[1] as f32 / 255.0, b[0] as f32 / 255.0, b[3] as f32 / 255.0]);
                }
            }
        }
        Some(Colr { at, version, palette })
    }

    fn off(&self, d: Data, o: usize) -> Option<usize> {
        d.off32(self.at, self.at + o)
    }

    /// The paint of a version 1 base glyph.
    fn paint_of(&self, d: Data, g: u16) -> Option<usize> {
        if self.version < 1 {
            return None;
        }
        let list = self.off(d, 14)?;
        let n = d.u32(list)? as usize;
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = list + 4 + mid * 6;
            match d.u16(r)?.cmp(&g) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return d.off32(list, r + 2),
            }
        }
        None
    }

    /// The layers (glyph, palette index) of a version 0 base glyph.
    fn layers_of(&self, d: Data, g: u16) -> Option<Vec<(u16, u16)>> {
        let n = d.u16(self.at + 2)? as usize;
        let base = self.off(d, 4)?;
        let layers = self.off(d, 8)?;
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = base + mid * 6;
            match d.u16(r)?.cmp(&g) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let (first, count) = (d.u16(r + 2)? as usize, d.u16(r + 4)? as usize);
                    return Some((first..first + count).filter_map(|i| Some((d.u16(layers + i * 4)?, d.u16(layers + i * 4 + 2)?))).collect());
                }
            }
        }
        None
    }

    /// The clip box of a version 1 glyph, in font units.
    fn clip_box(&self, d: Data, g: u16) -> Option<[f32; 4]> {
        if self.version < 1 {
            return None;
        }
        let list = self.off(d, 22)?;
        let n = d.u32(list + 1)? as usize;
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = list + 5 + mid * 7;
            let (start, end) = (d.u16(r)?, d.u16(r + 2)?);
            if g < start {
                hi = mid;
            } else if g > end {
                lo = mid + 1;
            } else {
                let b = list + u24(d, r + 4)?;
                return Some([fword(d, b + 1), fword(d, b + 3), fword(d, b + 5), fword(d, b + 7)]);
            }
        }
        None
    }

    fn color(&self, index: u16, alpha: f32, fg: Rgba) -> Rgba {
        let c = if index == 0xffff { fg } else { self.palette.get(index as usize).copied().unwrap_or([0.0, 0.0, 0.0, 1.0]) };
        let a = c[3] * alpha;
        [c[0] * a, c[1] * a, c[2] * a, a]
    }
}

/// Paint glyph `g` at `px` pixels per em, shifted right by `dx` pixels.
/// `fg` is the text colour, for palette entry 0xFFFF.
pub(crate) fn render(font: &Font, colr: &Colr, g: u16, px: f32, dx: f32, fg: crate::Color) -> Option<GlyphImage> {
    let d = Data(font.data());
    let k = px / font.units_per_em;
    let device: M = [k, 0.0, 0.0, -k, dx, 0.0];
    let fg = [fg.r as f32 / 255.0, fg.g as f32 / 255.0, fg.b as f32 / 255.0, fg.a as f32 / 255.0];
    let root = match colr.paint_of(d, g) {
        Some(p) => Root::Paint(p),
        None => Root::Layers(colr.layers_of(d, g)?),
    };
    let mut c = Canvas { d, font, colr, fg, w: 0, h: 0, layers: Vec::new(), bounds: None, measuring: true, visiting: Vec::new(), acc: Vec::new(), polys: Vec::new() };
    // The area to paint: the clip box, or else the outlines' bounds.
    let clip_box = colr.clip_box(d, g);
    match clip_box {
        Some(b) => c.add_bounds(&rect_path(b), &device),
        None => c.root(&root, device),
    }
    let (x0, y0, x1, y1) = c.bounds?;
    let (left, top) = (x0.floor() as i32, y0.floor() as i32);
    let w = (x1.ceil() as i32 - left).clamp(1, 2048);
    let h = (y1.ceil() as i32 - top).clamp(1, 2048);
    c.w = w as usize;
    c.h = h as usize;
    c.measuring = false;
    c.layers.push(vec![[0.0; 4]; c.w * c.h]);
    let m = mul([1.0, 0.0, 0.0, 1.0, -left as f32, -top as f32], device);
    match clip_box {
        Some(b) => {
            let clip = c.coverage(&rect_path(b), &m);
            c.root_clipped(&root, m, Some(&clip));
        }
        None => c.root(&root, m),
    }
    let px = c.layers.pop()?;
    let color = px.iter().map(|p| to_u32(*p)).collect();
    Some(GlyphImage { mask: Vec::new(), lcd: Vec::new(), color, w, h, left, top })
}

fn to_u32(p: Rgba) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a = q(p[3]);
    a << 24 | q(p[0]).min(a) << 16 | q(p[1]).min(a) << 8 | q(p[2]).min(a)
}

fn rect_path(b: [f32; 4]) -> Path {
    let mut p = Path::new();
    p.move_to(b[0], b[1]).line_to(b[2], b[1]).line_to(b[2], b[3]).line_to(b[0], b[3]).close();
    p
}

enum Root {
    Paint(usize),
    Layers(Vec<(u16, u16)>),
}

/// The pixels being painted, as a stack of layers (for compositing). The
/// first pass only measures the bounds of the outlines.
struct Canvas<'a> {
    d: Data<'a>,
    font: &'a Font,
    colr: &'a Colr,
    fg: Rgba,
    w: usize,
    h: usize,
    layers: Vec<Vec<Rgba>>,
    bounds: Option<(f32, f32, f32, f32)>,
    measuring: bool,
    /// Colour glyphs being painted, to stop cycles.
    visiting: Vec<u16>,
    acc: Vec<f32>,
    polys: Vec<Vec<Point>>,
}

impl Canvas<'_> {
    fn root(&mut self, root: &Root, m: M) {
        self.root_clipped(root, m, None);
    }

    fn root_clipped(&mut self, root: &Root, m: M, clip: Option<&[f32]>) {
        match root {
            Root::Paint(p) => self.paint(*p, m, clip, 0),
            Root::Layers(layers) => {
                for &(g, index) in layers {
                    let color = self.colr.color(index, 1.0, self.fg);
                    self.glyph(g, m, clip, |c, m, clip| c.fill(m, clip, &Shader::Solid(color)));
                }
            }
        }
    }

    fn add_bounds(&mut self, path: &Path, m: &M) {
        let b = path.bounds();
        for (x, y) in [(b.x, b.y), (b.right(), b.y), (b.x, b.bottom()), (b.right(), b.bottom())] {
            let (x, y) = apply(m, x, y);
            let (x0, y0, x1, y1) = self.bounds.unwrap_or((x, y, x, y));
            self.bounds = Some((x0.min(x), y0.min(y), x1.max(x), y1.max(y)));
        }
    }

    /// Coverage (0 to 1) of `path` transformed by `m`, per pixel.
    fn coverage(&mut self, path: &Path, m: &M) -> Vec<f32> {
        let scale = (m[0] * m[3] - m[1] * m[2]).abs().sqrt().max(1e-6);
        self.polys.clear();
        path.flatten(1.0, Point::ZERO, 0.2 / scale, &mut self.polys);
        for p in self.polys.iter_mut().flatten() {
            let (x, y) = apply(m, p.x, p.y);
            *p = Point::new(x, y);
        }
        rasterize_mask(&self.polys, self.w, self.h, &mut self.acc).iter().map(|&v| v as f32 / 255.0).collect()
    }

    /// Clip to glyph `g`'s outline, then run `inner`.
    fn glyph(&mut self, g: u16, m: M, clip: Option<&[f32]>, inner: impl FnOnce(&mut Self, M, Option<&[f32]>)) {
        let Some(path) = self.font.outline(g) else { return };
        if self.measuring {
            self.add_bounds(&path, &m);
            return;
        }
        let mut mask = self.coverage(&path, &m);
        if let Some(c) = clip {
            mask.iter_mut().zip(c).for_each(|(a, b)| *a *= b);
        }
        inner(self, m, Some(&mask));
    }

    fn paint(&mut self, p: usize, m: M, clip: Option<&[f32]>, depth: u32) {
        if depth > 64 {
            return;
        }
        let d = self.d;
        let Some(&format) = d.0.get(p) else { return };
        let next = |o: usize| child(d, p, o);
        let transformed = |c: &mut Self, t: M| {
            if let Some(q) = next(1) {
                c.paint(q, mul(m, t), clip, depth + 1);
            }
        };
        match format {
            1 => {
                let (Some(&n), Some(first), Some(list)) = (d.0.get(p + 1), d.u32(p + 2), self.colr.off(d, 18)) else { return };
                for i in first as usize..first as usize + n as usize {
                    if let Some(q) = d.off32(list, list + 4 + i * 4) {
                        self.paint(q, m, clip, depth + 1);
                    }
                }
            }
            2 | 3 => {
                let color = self.colr.color(d.u16(p + 1).unwrap_or(0), f2(d, p + 3), self.fg);
                self.fill(m, clip, &Shader::Solid(color));
            }
            4..=9 => {
                let var = format % 2 == 1;
                let Some(line) = next(1).map(|l| self.color_line(l, var)) else { return };
                let shader = match format {
                    4 | 5 => {
                        let v: Vec<f32> = (0..6).map(|i| fword(d, p + 4 + i * 2)).collect();
                        Shader::Linear { p0: (v[0], v[1]), p1: (v[2], v[3]), p2: (v[4], v[5]), line }
                    }
                    6 | 7 => Shader::Radial {
                        c0: (fword(d, p + 4), fword(d, p + 6)),
                        r0: d.u16(p + 8).unwrap_or(0) as f32,
                        c1: (fword(d, p + 10), fword(d, p + 12)),
                        r1: d.u16(p + 14).unwrap_or(0) as f32,
                        line,
                    },
                    _ => Shader::Sweep { c: (fword(d, p + 4), fword(d, p + 6)), start: (f2(d, p + 8) + 1.0) * 180.0, end: (f2(d, p + 10) + 1.0) * 180.0, line },
                };
                self.fill(m, clip, &shader);
            }
            10 => {
                let (Some(q), Some(g)) = (next(1), d.u16(p + 4)) else { return };
                self.glyph(g, m, clip, |c, m, clip| c.paint(q, m, clip, depth + 1));
            }
            11 => {
                let Some(g) = d.u16(p + 1) else { return };
                if self.visiting.contains(&g) {
                    return;
                }
                let Some(q) = self.colr.paint_of(d, g) else { return };
                self.visiting.push(g);
                match self.colr.clip_box(d, g) {
                    Some(b) if !self.measuring => {
                        let mut mask = self.coverage(&rect_path(b), &m);
                        if let Some(c) = clip {
                            mask.iter_mut().zip(c).for_each(|(a, b)| *a *= b);
                        }
                        self.paint(q, m, Some(&mask), depth + 1);
                    }
                    _ => self.paint(q, m, clip, depth + 1),
                }
                self.visiting.pop();
            }
            12 | 13 => {
                let Some(t) = next(4) else { return };
                let fixed = |i: usize| d.u32(t + i * 4).map_or(0.0, |v| v as i32 as f32 / 65536.0);
                transformed(self, [fixed(0), fixed(1), fixed(2), fixed(3), fixed(4), fixed(5)]);
            }
            14 | 15 => transformed(self, [1.0, 0.0, 0.0, 1.0, fword(d, p + 4), fword(d, p + 6)]),
            16..=23 => {
                let (sx, sy, at) = if format < 20 { (f2(d, p + 4), f2(d, p + 6), 8) } else { (f2(d, p + 4), f2(d, p + 4), 6) };
                let s = [sx, 0.0, 0.0, sy, 0.0, 0.0];
                let centred = matches!(format, 18 | 19 | 22 | 23);
                transformed(self, if centred { around((fword(d, p + at), fword(d, p + at + 2)), s) } else { s });
            }
            24..=27 => {
                let (sin, cos) = (f2(d, p + 4) * std::f32::consts::PI).sin_cos();
                let r = [cos, sin, -sin, cos, 0.0, 0.0];
                transformed(self, if format >= 26 { around((fword(d, p + 6), fword(d, p + 8)), r) } else { r });
            }
            28..=31 => {
                let pi = std::f32::consts::PI;
                let s = [1.0, (f2(d, p + 6) * pi).tan(), (-f2(d, p + 4) * pi).tan(), 1.0, 0.0, 0.0];
                transformed(self, if format >= 30 { around((fword(d, p + 8), fword(d, p + 10)), s) } else { s });
            }
            32 => {
                let (Some(src), Some(&mode), Some(back)) = (next(1), d.0.get(p + 4), next(5)) else { return };
                if self.measuring {
                    self.paint(back, m, clip, depth + 1);
                    self.paint(src, m, clip, depth + 1);
                    return;
                }
                let n = self.w * self.h;
                self.layers.push(vec![[0.0; 4]; n]);
                self.paint(back, m, clip, depth + 1);
                self.layers.push(vec![[0.0; 4]; n]);
                self.paint(src, m, clip, depth + 1);
                let (Some(s), Some(mut b)) = (self.layers.pop(), self.layers.pop()) else { return };
                for (b, s) in b.iter_mut().zip(&s) {
                    *b = composite(mode, *s, *b);
                }
                if let Some(dst) = self.layers.last_mut() {
                    for (d, s) in dst.iter_mut().zip(&b) {
                        *d = over(*s, *d);
                    }
                }
            }
            _ => {}
        }
    }

    fn color_line(&self, l: usize, var: bool) -> Line {
        let d = self.d;
        let extend = d.0.get(l).copied().unwrap_or(0);
        let n = d.u16(l + 1).unwrap_or(0) as usize;
        let size = if var { 10 } else { 6 };
        let mut stops: Vec<(f32, Rgba)> = (0..n)
            .map(|i| {
                let s = l + 3 + i * size;
                (f2(d, s), self.colr.color(d.u16(s + 2).unwrap_or(0), f2(d, s + 4), self.fg))
            })
            .collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        Line { extend, stops }
    }

    /// Paint `shader` (in paint space under `m`) through `clip`.
    fn fill(&mut self, m: M, clip: Option<&[f32]>, shader: &Shader) {
        if self.measuring {
            return;
        }
        let Some(inv) = invert(&m) else { return };
        let w = self.w;
        let Some(dst) = self.layers.last_mut() else { return };
        for (i, d) in dst.iter_mut().enumerate() {
            let cov = clip.map_or(1.0, |c| c[i]);
            if cov <= 0.0 {
                continue;
            }
            let (x, y) = apply(&inv, (i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
            let c = shader.at(x, y);
            *d = over([c[0] * cov, c[1] * cov, c[2] * cov, c[3] * cov], *d);
        }
    }
}

/// A colour line: stops sorted by offset, and how it extends past them
/// (0 pad, 1 repeat, 2 reflect).
struct Line {
    extend: u8,
    stops: Vec<(f32, Rgba)>,
}

impl Line {
    fn at(&self, t: f32) -> Rgba {
        let s = &self.stops;
        let (Some(first), Some(last)) = (s.first(), s.last()) else { return [0.0; 4] };
        let span = last.0 - first.0;
        let t = if span <= 1e-6 {
            t
        } else {
            let u = (t - first.0) / span;
            let u = match self.extend {
                1 => u - u.floor(),
                2 => {
                    let r = u.rem_euclid(2.0);
                    if r > 1.0 { 2.0 - r } else { r }
                }
                _ => u.clamp(0.0, 1.0),
            };
            first.0 + u * span
        };
        if t <= first.0 {
            return first.1;
        }
        match s.iter().position(|x| x.0 > t) {
            None => last.1,
            Some(k) => {
                let ((t0, a), (t1, b)) = (s[k - 1], s[k]);
                let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
                [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f, a[3] + (b[3] - a[3]) * f]
            }
        }
    }
}

enum Shader {
    Solid(Rgba),
    Linear { p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), line: Line },
    Radial { c0: (f32, f32), r0: f32, c1: (f32, f32), r1: f32, line: Line },
    Sweep { c: (f32, f32), start: f32, end: f32, line: Line },
}

impl Shader {
    fn at(&self, x: f32, y: f32) -> Rgba {
        match self {
            Shader::Solid(c) => *c,
            Shader::Linear { p0, p1, p2, line } => {
                // The colour line runs from p0 to p1 projected onto the
                // normal of p0p2, so its bands are parallel to p0p2.
                let (vx, vy) = (p2.0 - p0.0, p2.1 - p0.1);
                let (nx, ny) = (-vy, vx);
                let nn = nx * nx + ny * ny;
                let (ux, uy) = if nn > 1e-9 {
                    let k = ((p1.0 - p0.0) * nx + (p1.1 - p0.1) * ny) / nn;
                    (nx * k, ny * k)
                } else {
                    (p1.0 - p0.0, p1.1 - p0.1)
                };
                let len2 = ux * ux + uy * uy;
                if len2 <= 1e-9 {
                    return line.at(0.0);
                }
                line.at(((x - p0.0) * ux + (y - p0.1) * uy) / len2)
            }
            Shader::Radial { c0, r0, c1, r1, line } => {
                // The largest t whose circle, interpolated between the
                // two, passes through the point with a radius >= 0.
                let (cdx, cdy, dr) = (c1.0 - c0.0, c1.1 - c0.1, r1 - r0);
                let (pdx, pdy) = (x - c0.0, y - c0.1);
                let a = cdx * cdx + cdy * cdy - dr * dr;
                let b = pdx * cdx + pdy * cdy + r0 * dr;
                let c = pdx * pdx + pdy * pdy - r0 * r0;
                let ok = |t: f32| r0 + t * dr >= 0.0;
                let t = if a.abs() < 1e-6 {
                    if b.abs() < 1e-9 {
                        return [0.0; 4];
                    }
                    Some(c / (2.0 * b)).filter(|&t| ok(t))
                } else {
                    let disc = b * b - a * c;
                    if disc < 0.0 {
                        return [0.0; 4];
                    }
                    let sq = disc.sqrt();
                    let (t1, t2) = ((b + sq) / a, (b - sq) / a);
                    let (hi, lo) = if t1 > t2 { (t1, t2) } else { (t2, t1) };
                    if ok(hi) {
                        Some(hi)
                    } else {
                        Some(lo).filter(|&t| ok(t))
                    }
                };
                t.map_or([0.0; 4], |t| line.at(t))
            }
            Shader::Sweep { c, start, end, line } => {
                let mut a = (y - c.1).atan2(x - c.0).to_degrees();
                if a < 0.0 {
                    a += 360.0;
                }
                if (end - start).abs() < 1e-6 {
                    return line.at(if a < *start { 0.0 } else { 1.0 });
                }
                line.at((a - start) / (end - start))
            }
        }
    }
}

fn over(s: Rgba, d: Rgba) -> Rgba {
    let k = 1.0 - s[3];
    [s[0] + d[0] * k, s[1] + d[1] * k, s[2] + d[2] * k, s[3] + d[3] * k]
}

/// Composite source `s` onto backdrop `b` (both premultiplied) with a COLR
/// composite mode: Porter-Duff operators, then the W3C blend modes.
fn composite(mode: u8, s: Rgba, b: Rgba) -> Rgba {
    let (sa, ba) = (s[3], b[3]);
    let pd = |fs: f32, fb: f32| [s[0] * fs + b[0] * fb, s[1] * fs + b[1] * fb, s[2] * fs + b[2] * fb, sa * fs + ba * fb];
    match mode {
        0 => [0.0; 4],
        1 => s,
        2 => b,
        3 => pd(1.0, 1.0 - sa),
        4 => pd(1.0 - ba, 1.0),
        5 => pd(ba, 0.0),
        6 => pd(0.0, sa),
        7 => pd(1.0 - ba, 0.0),
        8 => pd(0.0, 1.0 - sa),
        9 => pd(ba, 1.0 - sa),
        10 => pd(1.0 - ba, sa),
        11 => pd(1.0 - ba, 1.0 - sa),
        12 => [(s[0] + b[0]).min(1.0), (s[1] + b[1]).min(1.0), (s[2] + b[2]).min(1.0), (sa + ba).min(1.0)],
        13..=27 => {
            let un = |c: Rgba| if c[3] > 0.0 { [c[0] / c[3], c[1] / c[3], c[2] / c[3]] } else { [0.0; 3] };
            let (cs, cb) = (un(s), un(b));
            let r = blend(mode, cb, cs);
            let a = sa + ba - sa * ba;
            let ch = |i: usize| (1.0 - ba) * s[i] + (1.0 - sa) * b[i] + sa * ba * r[i];
            [ch(0), ch(1), ch(2), a]
        }
        _ => over(s, b),
    }
}

/// The W3C blend function B(Cb, Cs) for unpremultiplied colours.
fn blend(mode: u8, cb: [f32; 3], cs: [f32; 3]) -> [f32; 3] {
    let multiply = |b: f32, s: f32| b * s;
    let screen = |b: f32, s: f32| b + s - b * s;
    let hard = |b: f32, s: f32| if s <= 0.5 { multiply(b, 2.0 * s) } else { screen(b, 2.0 * s - 1.0) };
    let sep = |f: &dyn Fn(f32, f32) -> f32| [f(cb[0], cs[0]), f(cb[1], cs[1]), f(cb[2], cs[2])];
    match mode {
        13 => sep(&screen),
        14 => sep(&|b, s| hard(s, b)),
        15 => sep(&|b: f32, s: f32| b.min(s)),
        16 => sep(&|b: f32, s: f32| b.max(s)),
        17 => sep(&|b, s| {
            if b == 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }),
        18 => sep(&|b, s| {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }),
        19 => sep(&hard),
        20 => sep(&|b: f32, s: f32| {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        21 => sep(&|b: f32, s: f32| (b - s).abs()),
        22 => sep(&|b, s| b + s - 2.0 * b * s),
        23 => sep(&multiply),
        24 => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        25 => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        26 => set_lum(cs, lum(cb)),
        _ => set_lum(cb, lum(cs)),
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = [c[0] + d, c[1] + d, c[2] + d];
    let l = lum(c);
    let (n, x) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    let mut out = c;
    for v in &mut out {
        if n < 0.0 {
            *v = l + (*v - l) * l / (l - n);
        }
        if x > 1.0 {
            *v = l + (*v - l) * (1.0 - l) / (x - l);
        }
    }
    out
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mut i = [0usize, 1, 2];
    i.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let (lo, mid, hi) = (i[0], i[1], i[2]);
    let mut out = [0.0; 3];
    if c[hi] > c[lo] {
        out[mid] = (c[mid] - c[lo]) * s / (c[hi] - c[lo]);
        out[hi] = s;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_modes() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let half_blue = [0.0, 0.0, 0.5, 0.5];
        assert_eq!(composite(3, half_blue, red), over(half_blue, red));
        assert_eq!(composite(5, red, half_blue), [0.5, 0.0, 0.0, 0.5]);
        // Multiply by white keeps the backdrop.
        assert_eq!(composite(23, [1.0; 4], red), red);
        assert_eq!(composite(0, red, red), [0.0; 4]);
    }

    #[test]
    fn colour_line_extend() {
        let line = |extend| Line { extend, stops: vec![(0.0, [0.0; 4]), (1.0, [1.0; 4])] };
        assert_eq!(line(0).at(1.5), [1.0; 4]);
        assert_eq!(line(1).at(1.25), [0.25; 4]);
        assert_eq!(line(2).at(1.25), [0.75; 4]);
    }

    /// Colour glyphs paint like HarfBuzz 14.1 does through cairo
    /// (`hb-view`): COLRv1 gradients, transforms and composites in Noto
    /// Color Emoji, COLRv0 layers in Twemoji. Skips when `hb-view` or the
    /// fonts are absent.
    #[test]
    fn matches_hb_view() {
        let fonts = [("/usr/share/fonts/google-noto-color-emoji-fonts/Noto-COLRv1.ttf", "COLRv1"), ("/usr/lib64/firefox/fonts/TwemojiMozilla.ttf", "COLRv0")];
        let emoji = "😀🌈🎉🦀❤🔥🌍🍎🚀💡🔮🌊🥇🏀";
        let dir = std::env::temp_dir().join(format!("wisp-colr-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (path, what) in fonts {
            let Ok(bytes) = std::fs::read(path) else { continue };
            let font = Font::from_bytes(bytes, 0).unwrap();
            for c in emoji.chars() {
                let g = font.glyph_index(c).unwrap();
                let img = font.color_image(g, 96.0, 0.0, crate::Color::BLACK).unwrap();
                let mine = on_white(&img.color, img.w as usize, img.h as usize);
                let out = dir.join(format!("{:x}.png", c as u32));
                let run = std::process::Command::new("hb-view")
                    .env("LC_ALL", "C")
                    .args(["--font-size=96", "--margin=16", "--background=#FFFFFF", "--output-format=png", "-o"])
                    .arg(&out)
                    .arg(path)
                    .arg(format!("--unicodes=U+{:04X}", c as u32))
                    .status();
                if !run.is_ok_and(|s| s.success()) {
                    return;
                }
                let hb = crate::image::png::decode(&std::fs::read(&out).unwrap()).unwrap();
                let theirs = crop(hb.pixels(), hb.width() as usize, hb.height() as usize);
                let diff = difference(&crop(&mine, img.w as usize, img.h as usize), &theirs);
                assert!(diff < 2.0, "{what} {c}: mean difference {diff:.2} of 255");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn on_white(px: &[u32], w: usize, h: usize) -> Vec<u32> {
        (0..w * h).map(|i| crate::color::blend(0xffff_ffff, px[i])).collect::<Vec<_>>()
    }

    /// The pixels inside the bounding box of everything not white.
    fn crop(px: &[u32], w: usize, h: usize) -> (Vec<[i32; 3]>, usize, usize) {
        let rgb = |p: u32| [(p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32];
        let ink: Vec<(usize, usize)> = (0..w * h).filter(|&i| rgb(px[i]).iter().any(|&c| c < 245)).map(|i| (i % w, i / w)).collect();
        let (x0, y0) = (ink.iter().map(|p| p.0).min().unwrap_or(0), ink.iter().map(|p| p.1).min().unwrap_or(0));
        let (x1, y1) = (ink.iter().map(|p| p.0 + 1).max().unwrap_or(0), ink.iter().map(|p| p.1 + 1).max().unwrap_or(0));
        let out = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).map(|(x, y)| rgb(px[y * w + x])).collect();
        (out, x1 - x0, y1 - y0)
    }

    /// Mean channel difference of two crops, aligned to within a pixel.
    fn difference(a: &(Vec<[i32; 3]>, usize, usize), b: &(Vec<[i32; 3]>, usize, usize)) -> f32 {
        assert!(a.1.abs_diff(b.1) <= 2 && a.2.abs_diff(b.2) <= 2, "sizes {}x{} and {}x{}", a.1, a.2, b.1, b.2);
        let mut best = f32::MAX;
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let (w, h) = (a.1.min(b.1) - 1, a.2.min(b.2) - 1);
            let mut sum = 0;
            for y in 0..h {
                for x in 0..w {
                    let (p, q) = (a.0[(y + dy * (a.2 > b.2) as usize) * a.1 + x + dx * (a.1 > b.1) as usize], b.0[(y + dy * (b.2 > a.2) as usize) * b.1 + x + dx * (b.1 > a.1) as usize]);
                    sum += (0..3).map(|k| (p[k] - q[k]).abs()).sum::<i32>();
                }
            }
            best = best.min(sum as f32 / (w * h * 3) as f32);
        }
        best
    }
}
