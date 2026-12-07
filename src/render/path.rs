//! Vector paths: building, flattening to line segments, and stroking.

use crate::geom::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verb {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

/// A vector path made of subpaths.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    pub verbs: Vec<Verb>,
}

/// Distance between a circle and its four-cubic approximation is minimized
/// with this control-point factor.
const KAPPA: f32 = 0.552_284_8;

impl Path {
    pub fn new() -> Self {
        Path { verbs: Vec::new() }
    }
    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Move(Point::new(x, y)));
        self
    }
    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Line(Point::new(x, y)));
        self
    }
    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Quad(Point::new(cx, cy), Point::new(x, y)));
        self
    }
    pub fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) -> &mut Self {
        self.verbs.push(Verb::Cubic(Point::new(c1x, c1y), Point::new(c2x, c2y), Point::new(x, y)));
        self
    }
    pub fn close(&mut self) -> &mut Self {
        self.verbs.push(Verb::Close);
        self
    }

    pub fn rect(r: Rect) -> Path {
        let mut p = Path::new();
        p.move_to(r.x, r.y).line_to(r.right(), r.y).line_to(r.right(), r.bottom()).line_to(r.x, r.bottom()).close();
        p
    }

    pub fn ellipse(c: Point, rx: f32, ry: f32) -> Path {
        let (kx, ky) = (rx * KAPPA, ry * KAPPA);
        let mut p = Path::new();
        p.move_to(c.x + rx, c.y)
            .cubic_to(c.x + rx, c.y + ky, c.x + kx, c.y + ry, c.x, c.y + ry)
            .cubic_to(c.x - kx, c.y + ry, c.x - rx, c.y + ky, c.x - rx, c.y)
            .cubic_to(c.x - rx, c.y - ky, c.x - kx, c.y - ry, c.x, c.y - ry)
            .cubic_to(c.x + kx, c.y - ry, c.x + rx, c.y - ky, c.x + rx, c.y)
            .close();
        p
    }

    pub fn circle(c: Point, r: f32) -> Path {
        Path::ellipse(c, r, r)
    }

    /// Circular arc from angle `a0` to `a1` (radians, clockwise in screen space).
    /// Appends to the current subpath, starting it if `start` is true.
    pub fn arc(&mut self, c: Point, r: f32, a0: f32, a1: f32, start: bool) -> &mut Self {
        let sweep = a1 - a0;
        let n = ((sweep.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).max(1);
        let step = sweep / n as f32;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let pt = |a: f32| Point::new(c.x + r * a.cos(), c.y + r * a.sin());
        let p0 = pt(a0);
        if start {
            self.move_to(p0.x, p0.y);
        } else {
            self.line_to(p0.x, p0.y);
        }
        let mut a = a0;
        for _ in 0..n {
            let b = a + step;
            let (pa, pb) = (pt(a), pt(b));
            let c1 = Point::new(pa.x - k * r * a.sin(), pa.y + k * r * a.cos());
            let c2 = Point::new(pb.x + k * r * b.sin(), pb.y - k * r * b.cos());
            self.cubic_to(c1.x, c1.y, c2.x, c2.y, pb.x, pb.y);
            a = b;
        }
        self
    }

    pub fn bounds(&self) -> Rect {
        let mut lo = Point::new(f32::INFINITY, f32::INFINITY);
        let mut hi = Point::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut add = |p: Point| {
            lo = Point::new(lo.x.min(p.x), lo.y.min(p.y));
            hi = Point::new(hi.x.max(p.x), hi.y.max(p.y));
        };
        for v in &self.verbs {
            match *v {
                Verb::Move(p) | Verb::Line(p) => add(p),
                Verb::Quad(a, b) => {
                    add(a);
                    add(b)
                }
                Verb::Cubic(a, b, c) => {
                    add(a);
                    add(b);
                    add(c)
                }
                Verb::Close => {}
            }
        }
        if lo.x > hi.x { Rect::ZERO } else { Rect::from_points(lo, hi) }
    }

    /// Flatten to closed polylines in device space (`p * scale + offset`).
    /// Every returned polyline is implicitly closed.
    pub fn flatten(&self, scale: f32, offset: Point, tolerance: f32, out: &mut Vec<Vec<Point>>) {
        let tf = |p: Point| Point::new(p.x * scale + offset.x, p.y * scale + offset.y);
        let mut cur: Vec<Point> = Vec::new();
        let mut last = Point::ZERO;
        let flush = |cur: &mut Vec<Point>, out: &mut Vec<Vec<Point>>| {
            if cur.len() > 1 {
                out.push(std::mem::take(cur));
            } else {
                cur.clear();
            }
        };
        for v in &self.verbs {
            match *v {
                Verb::Move(p) => {
                    flush(&mut cur, out);
                    last = tf(p);
                    cur.push(last);
                }
                Verb::Line(p) => {
                    if cur.is_empty() {
                        cur.push(last);
                    }
                    last = tf(p);
                    cur.push(last);
                }
                Verb::Quad(c, p) => {
                    if cur.is_empty() {
                        cur.push(last);
                    }
                    let (c, p) = (tf(c), tf(p));
                    flatten_quad(last, c, p, tolerance, &mut cur);
                    last = p;
                }
                Verb::Cubic(c1, c2, p) => {
                    if cur.is_empty() {
                        cur.push(last);
                    }
                    let (c1, c2, p) = (tf(c1), tf(c2), tf(p));
                    flatten_cubic(last, c1, c2, p, tolerance, &mut cur);
                    last = p;
                }
                Verb::Close => {
                    // Repeat the first point so strokes draw the closing edge.
                    if let Some(&first) = cur.first() {
                        if cur.last() != Some(&first) {
                            cur.push(first);
                        }
                        last = first;
                    }
                    flush(&mut cur, out);
                }
            }
        }
        flush(&mut cur, out);
    }
}

fn flatten_quad(p0: Point, c: Point, p1: Point, tol: f32, out: &mut Vec<Point>) {
    let dd = ((p0.x - 2.0 * c.x + p1.x).powi(2) + (p0.y - 2.0 * c.y + p1.y).powi(2)).sqrt();
    let n = ((dd / (8.0 * tol)).sqrt().ceil() as usize).clamp(1, 64);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let mt = 1.0 - t;
        out.push(Point::new(
            mt * mt * p0.x + 2.0 * mt * t * c.x + t * t * p1.x,
            mt * mt * p0.y + 2.0 * mt * t * c.y + t * t * p1.y,
        ));
    }
}

fn flatten_cubic(p0: Point, c1: Point, c2: Point, p1: Point, tol: f32, out: &mut Vec<Point>) {
    let d1 = ((p0.x - 2.0 * c1.x + c2.x).powi(2) + (p0.y - 2.0 * c1.y + c2.y).powi(2)).sqrt();
    let d2 = ((c1.x - 2.0 * c2.x + p1.x).powi(2) + (c1.y - 2.0 * c2.y + p1.y).powi(2)).sqrt();
    let dd = d1.max(d2);
    let n = ((0.75 * dd / tol).sqrt().ceil() as usize).clamp(1, 128);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let mt = 1.0 - t;
        let (a, b, c, d) = (mt * mt * mt, 3.0 * mt * mt * t, 3.0 * mt * t * t, t * t * t);
        out.push(Point::new(
            a * p0.x + b * c1.x + c * c2.x + d * p1.x,
            a * p0.y + b * c1.y + c * c2.y + d * p1.y,
        ));
    }
}

/// How the ends of open strokes look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum LineCap {
    Butt,
    #[default]
    Round,
}

/// Turn a path into polygons covering its stroke of the given device width.
/// Each segment becomes a quad and every vertex gets a round join, all wound
/// the same way so the nonzero rasterizer unions them.
pub fn stroke_polylines(lines: &[Vec<Point>], width: f32, closed: bool, cap: LineCap, out: &mut Vec<Vec<Point>>) {
    let hw = width * 0.5;
    let disc = |c: Point, out: &mut Vec<Vec<Point>>| {
        let n = ((hw * 2.0).sqrt().ceil() as usize * 4).clamp(8, 48);
        let poly = (0..n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                Point::new(c.x + hw * a.cos(), c.y + hw * a.sin())
            })
            .collect();
        out.push(poly);
    };
    for line in lines {
        let segs = line.len() - 1 + usize::from(closed);
        for i in 0..segs {
            let a = line[i];
            let b = line[(i + 1) % line.len()];
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1e-6 {
                continue;
            }
            let (nx, ny) = (-dy / len * hw, dx / len * hw);
            // Positive signed area, matching the discs below, so nothing cancels.
            out.push(vec![
                Point::new(a.x + nx, a.y + ny),
                Point::new(a.x - nx, a.y - ny),
                Point::new(b.x - nx, b.y - ny),
                Point::new(b.x + nx, b.y + ny),
            ]);
        }
        let joins: Box<dyn Iterator<Item = &Point>> = if closed || cap == LineCap::Round {
            Box::new(line.iter())
        } else {
            Box::new(line.iter().skip(1).take(line.len().saturating_sub(2)))
        };
        for &p in joins {
            disc(p, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_circle_is_closed_and_round() {
        let mut out = Vec::new();
        Path::circle(Point::new(10.0, 10.0), 5.0).flatten(1.0, Point::ZERO, 0.1, &mut out);
        assert_eq!(out.len(), 1);
        for p in &out[0] {
            let r = ((p.x - 10.0).powi(2) + (p.y - 10.0).powi(2)).sqrt();
            assert!((r - 5.0).abs() < 0.05, "radius {r}");
        }
    }

    #[test]
    fn bounds_of_rect() {
        let p = Path::rect(Rect::new(1.0, 2.0, 3.0, 4.0));
        assert_eq!(p.bounds(), Rect::new(1.0, 2.0, 3.0, 4.0));
    }
}
