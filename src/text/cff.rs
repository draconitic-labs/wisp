//! CFF and CFF2 outlines: Type 2 charstrings (Adobe Technical Note #5177),
//! CID-keyed fonts with FDSelect, and CFF2 `blend` at the font's instance.
//! Hints are read past and ignored; widths come from `hmtx`.

use super::ot::Data;
use super::var::Store;
use crate::render::path::Path;

/// An INDEX: `count` objects whose offsets (`off_size` bytes each, from 1)
/// start at `offsets`; object data is addressed from `data`.
#[derive(Clone, Copy, Default)]
struct Index {
    count: u32,
    off_size: u8,
    offsets: usize,
    data: usize,
}

impl Index {
    /// Parse the INDEX at `at`; also returns the offset just past it.
    fn parse(d: Data, at: usize, cff2: bool) -> Option<(Index, usize)> {
        let (count, header) = if cff2 { (d.u32(at)?, 4) } else { (d.u16(at)? as u32, 2) };
        if count == 0 {
            return Some((Index::default(), at + header));
        }
        let off_size = *d.0.get(at + header)?;
        if !(1..=4).contains(&off_size) {
            return None;
        }
        let offsets = at + header + 1;
        let data = offsets.checked_add((count as usize + 1).checked_mul(off_size as usize)?)? - 1;
        let index = Index { count, off_size, offsets, data };
        let end = data.checked_add(index.offset(d, count)?)?;
        Some((index, end))
    }

    fn offset(&self, d: Data, i: u32) -> Option<usize> {
        let o = self.offsets + i as usize * self.off_size as usize;
        let b = d.0.get(o..o + self.off_size as usize)?;
        Some(b.iter().fold(0usize, |a, &x| a << 8 | x as usize))
    }

    fn get<'a>(&self, d: Data<'a>, i: u32) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        let (a, b) = (self.offset(d, i)?, self.offset(d, i + 1)?);
        if a == 0 || b < a {
            return None;
        }
        d.0.get(self.data + a..self.data + b)
    }
}

/// Call `f(operator, operands)` for each operator of a DICT. Two-byte
/// operators are numbered 1200 + their second byte.
fn dict(data: &[u8], mut f: impl FnMut(u16, &[f64])) -> Option<()> {
    let mut stack: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        i += 1;
        let byte = |k: usize| data.get(k).copied().map(f64::from);
        match b0 {
            0..=27 => {
                let op = if b0 == 12 {
                    i += 1;
                    1200 + *data.get(i - 1)? as u16
                } else {
                    b0 as u16
                };
                f(op, &stack);
                stack.clear();
            }
            28 => {
                stack.push(i16::from_be_bytes([*data.get(i)?, *data.get(i + 1)?]) as f64);
                i += 2;
            }
            29 => {
                stack.push(i32::from_be_bytes(data.get(i..i + 4)?.try_into().ok()?) as f64);
                i += 4;
            }
            30 => {
                // A real number in nibbles, ended by 0xf.
                let mut s = String::new();
                'num: while let Some(&b) = data.get(i) {
                    i += 1;
                    for n in [b >> 4, b & 0xf] {
                        match n {
                            0..=9 => s.push((b'0' + n) as char),
                            0xa => s.push('.'),
                            0xb => s.push('E'),
                            0xc => s.push_str("E-"),
                            0xe => s.push('-'),
                            0xf => break 'num,
                            _ => {}
                        }
                    }
                }
                stack.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => stack.push(b0 as f64 - 139.0),
            247..=250 => {
                stack.push((b0 as f64 - 247.0) * 256.0 + byte(i)? + 108.0);
                i += 1;
            }
            251..=254 => {
                stack.push(-(b0 as f64 - 251.0) * 256.0 - byte(i)? - 108.0);
                i += 1;
            }
            _ => return None,
        }
        if stack.len() > 513 {
            return None;
        }
    }
    Some(())
}

fn offset_arg(args: &[f64], k: usize) -> Option<usize> {
    let v = *args.get(k)?;
    (v >= 0.0 && v.fract() == 0.0).then_some(v as usize)
}

/// What a glyph's charstring needs from its Font DICT.
#[derive(Clone, Copy, Default)]
struct Fd {
    subrs: Index,
    vsindex: u16,
}

/// Read the Private DICT of `size` bytes at `at`.
fn private(d: Data, at: usize, size: usize, cff2: bool) -> Fd {
    let mut fd = Fd::default();
    let Some(data) = d.0.get(at..at.saturating_add(size)) else { return fd };
    let mut subrs = None;
    dict(data, |op, args| match op {
        19 => subrs = offset_arg(args, 0),
        22 if cff2 => fd.vsindex = offset_arg(args, 0).unwrap_or(0) as u16,
        _ => {}
    });
    if let Some(s) = subrs {
        fd.subrs = Index::parse(d, at + s, cff2).map(|i| i.0).unwrap_or_default();
    }
    fd
}

/// The Private DICT a Top or Font DICT points to.
fn private_of(d: Data, cff: usize, data: &[u8], cff2: bool) -> Fd {
    let mut p = None;
    dict(data, |op, args| {
        if op == 18 {
            p = offset_arg(args, 0).zip(offset_arg(args, 1));
        }
    });
    p.map(|(size, off)| private(d, cff + off, size, cff2)).unwrap_or_default()
}

/// A parsed `CFF ` or `CFF2` table. Offsets are into the font file.
pub(crate) struct Cff {
    cff2: bool,
    charstrings: Index,
    gsubrs: Index,
    fds: Vec<Fd>,
    fd_select: Option<usize>,
    store: Option<Store>,
}

impl Cff {
    /// Parse the table at `at`; `coords` is the instance for CFF2 blending.
    pub fn parse(d: Data, at: usize, cff2: bool, coords: &[i32]) -> Option<Cff> {
        let (top, gsubrs) = if cff2 {
            if *d.0.get(at)? != 2 {
                return None;
            }
            let header = *d.0.get(at + 2)? as usize;
            let len = d.u16(at + 3)? as usize;
            (d.0.get(at + header..at + header + len)?, Index::parse(d, at + header + len, true)?.0)
        } else {
            if *d.0.get(at)? != 1 {
                return None;
            }
            let header = *d.0.get(at + 2)? as usize;
            let (_, names_end) = Index::parse(d, at + header, false)?;
            let (tops, tops_end) = Index::parse(d, names_end, false)?;
            let (_, strings_end) = Index::parse(d, tops_end, false)?;
            (tops.get(d, 0)?, Index::parse(d, strings_end, false)?.0)
        };
        let (mut charstrings, mut fd_array, mut fd_select, mut vstore, mut kind) = (None, None, None, None, 2.0);
        dict(top, |op, args| match op {
            17 => charstrings = offset_arg(args, 0),
            24 if cff2 => vstore = offset_arg(args, 0),
            1206 => kind = args.first().copied().unwrap_or(2.0),
            1236 => fd_array = offset_arg(args, 0),
            1237 => fd_select = offset_arg(args, 0),
            _ => {}
        })?;
        if kind != 2.0 {
            return None;
        }
        let charstrings = Index::parse(d, at + charstrings?, cff2)?.0;
        let fds = match fd_array {
            Some(off) => {
                let fa = Index::parse(d, at + off, cff2)?.0;
                (0..fa.count).map(|i| fa.get(d, i).map_or_else(Fd::default, |fd| private_of(d, at, fd, cff2))).collect()
            }
            None => vec![private_of(d, at, top, cff2)],
        };
        // The CFF2 variation store is prefixed by its length.
        let store = vstore.and_then(|v| Store::new(d, at + v + 2, coords));
        Some(Cff { cff2, charstrings, gsubrs, fds, fd_select: fd_select.map(|s| at + s), store })
    }

    fn fd_of(&self, d: Data, g: u16) -> usize {
        let Some(s) = self.fd_select else { return 0 };
        let g32 = g as u32;
        let found = match d.0.get(s) {
            Some(0) => d.0.get(s + 1 + g as usize).map(|&f| f as usize),
            Some(3) => {
                let n = d.u16(s + 1).unwrap_or(0) as usize;
                (0..n).take_while(|&k| d.u16(s + 3 + k * 3).is_some_and(|first| first as u32 <= g32)).last().and_then(|k| d.0.get(s + 5 + k * 3)).map(|&f| f as usize)
            }
            Some(4) => {
                let n = d.u32(s + 1).unwrap_or(0) as usize;
                (0..n).take_while(|&k| d.u32(s + 5 + k * 6).is_some_and(|first| first <= g32)).last().and_then(|k| d.u16(s + 9 + k * 6)).map(|f| f as usize)
            }
            _ => None,
        };
        found.unwrap_or(0)
    }

    /// Append glyph `g`'s outline to `path`, in font units (y up).
    pub fn outline(&self, d: Data, g: u16, path: &mut Path) -> Option<()> {
        let cs = self.charstrings.get(d, g as u32)?;
        let fd = self.fds.get(self.fd_of(d, g)).or(self.fds.first()).copied().unwrap_or_default();
        self.run(d, cs, fd, path)
    }

    fn run(&self, d: Data, cs: &[u8], fd: Fd, path: &mut Path) -> Option<()> {
        let mut r = Run { d, cff: self, local: fd.subrs, stack: Vec::new(), x: 0.0, y: 0.0, stems: 0, width_done: self.cff2, open: false, path, scalars: Vec::new(), ended: false };
        r.set_vsindex(fd.vsindex);
        let ok = r.exec(cs, 0);
        r.end_contour();
        ok
    }
}

fn bias(count: u32) -> i64 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

/// The state of one charstring being run.
struct Run<'a, 'p> {
    d: Data<'a>,
    cff: &'a Cff,
    local: Index,
    stack: Vec<f64>,
    x: f64,
    y: f64,
    stems: usize,
    /// Whether the optional width (CFF only) has been dropped already.
    width_done: bool,
    open: bool,
    path: &'p mut Path,
    scalars: Vec<f32>,
    ended: bool,
}

impl Run<'_, '_> {
    fn set_vsindex(&mut self, i: u16) {
        match &self.cff.store {
            Some(s) => s.data_scalars(self.d, i, &mut self.scalars),
            None => self.scalars.clear(),
        }
    }

    /// Drop the width that may precede the first stack-clearing operator.
    fn width(&mut self, present: bool) {
        if !self.width_done && present && !self.stack.is_empty() {
            self.stack.remove(0);
        }
        self.width_done = true;
    }

    fn arg(&self, k: usize) -> f64 {
        self.stack.get(k).copied().unwrap_or(0.0)
    }

    fn end_contour(&mut self) {
        if self.open {
            self.path.close();
            self.open = false;
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.end_contour();
        self.x += dx;
        self.y += dy;
    }

    fn start(&mut self) {
        if !self.open {
            self.path.move_to(self.x as f32, self.y as f32);
            self.open = true;
        }
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        self.start();
        self.x += dx;
        self.y += dy;
        self.path.line_to(self.x as f32, self.y as f32);
    }

    fn curve_by(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        self.start();
        let (x1, y1) = (self.x + a, self.y + b);
        let (x2, y2) = (x1 + c, y1 + d);
        self.x = x2 + e;
        self.y = y2 + f;
        self.path.cubic_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, self.x as f32, self.y as f32);
    }

    fn push(&mut self, v: f64) -> Option<()> {
        if self.stack.len() >= 513 {
            return None;
        }
        self.stack.push(v);
        Some(())
    }

    fn exec(&mut self, cs: &[u8], depth: u8) -> Option<()> {
        if depth > 10 {
            return None;
        }
        let mut i = 0;
        while i < cs.len() && !self.ended {
            let b0 = cs[i];
            i += 1;
            match b0 {
                28 => {
                    self.push(i16::from_be_bytes([*cs.get(i)?, *cs.get(i + 1)?]) as f64)?;
                    i += 2;
                }
                32..=246 => self.push(b0 as f64 - 139.0)?,
                247..=250 => {
                    self.push((b0 as f64 - 247.0) * 256.0 + *cs.get(i)? as f64 + 108.0)?;
                    i += 1;
                }
                251..=254 => {
                    self.push(-(b0 as f64 - 251.0) * 256.0 - *cs.get(i)? as f64 - 108.0)?;
                    i += 1;
                }
                255 => {
                    self.push(i32::from_be_bytes(cs.get(i..i + 4)?.try_into().ok()?) as f64 / 65536.0)?;
                    i += 4;
                }
                _ => {
                    let op = if b0 == 12 {
                        i += 1;
                        1200 + *cs.get(i - 1)? as u16
                    } else {
                        b0 as u16
                    };
                    if !self.op(op, cs, &mut i, depth)? {
                        self.stack.clear();
                    }
                }
            }
        }
        Some(())
    }

    /// Run one operator. Returns whether the stack is to be kept.
    fn op(&mut self, op: u16, cs: &[u8], i: &mut usize, depth: u8) -> Option<bool> {
        let n = self.stack.len();
        match op {
            // hstem, vstem, hstemhm, vstemhm
            1 | 3 | 18 | 23 => {
                self.width(n % 2 == 1);
                self.stems += self.stack.len() / 2;
            }
            // hintmask, cntrmask: stems may be given first; then mask bytes.
            19 | 20 => {
                self.width(n % 2 == 1);
                self.stems += self.stack.len() / 2;
                *i += self.stems.div_ceil(8);
            }
            21 => {
                self.width(n > 2);
                self.move_by(self.arg(0), self.arg(1));
            }
            22 => {
                self.width(n > 1);
                self.move_by(self.arg(0), 0.0);
            }
            4 => {
                self.width(n > 1);
                self.move_by(0.0, self.arg(0));
            }
            5 => {
                for k in (0..n / 2 * 2).step_by(2) {
                    self.line_by(self.stack[k], self.stack[k + 1]);
                }
            }
            6 | 7 => {
                for k in 0..n {
                    let v = self.stack[k];
                    if (k % 2 == 0) == (op == 6) {
                        self.line_by(v, 0.0);
                    } else {
                        self.line_by(0.0, v);
                    }
                }
            }
            8 => {
                for k in (0..n / 6 * 6).step_by(6) {
                    let s = &self.stack;
                    let (a, b, c, d, e, f) = (s[k], s[k + 1], s[k + 2], s[k + 3], s[k + 4], s[k + 5]);
                    self.curve_by(a, b, c, d, e, f);
                }
            }
            // rcurveline: curves, then a line.
            24 => {
                let mut k = 0;
                while n >= k + 8 {
                    let s = &self.stack;
                    let (a, b, c, d, e, f) = (s[k], s[k + 1], s[k + 2], s[k + 3], s[k + 4], s[k + 5]);
                    self.curve_by(a, b, c, d, e, f);
                    k += 6;
                }
                if n >= k + 2 {
                    self.line_by(self.stack[k], self.stack[k + 1]);
                }
            }
            // rlinecurve: lines, then a curve.
            25 => {
                let mut k = 0;
                while n >= k + 8 {
                    self.line_by(self.stack[k], self.stack[k + 1]);
                    k += 2;
                }
                if n >= k + 6 {
                    let s = &self.stack;
                    let (a, b, c, d, e, f) = (s[k], s[k + 1], s[k + 2], s[k + 3], s[k + 4], s[k + 5]);
                    self.curve_by(a, b, c, d, e, f);
                }
            }
            // vvcurveto, hhcurveto: an optional first offset across.
            26 | 27 => {
                let mut k = n % 4;
                let mut first = if k > 0 { self.stack[0] } else { 0.0 };
                k = k.min(1);
                while n >= k + 4 {
                    let s = &self.stack;
                    let (a, b, c, d) = (s[k], s[k + 1], s[k + 2], s[k + 3]);
                    if op == 26 {
                        self.curve_by(first, a, b, c, 0.0, d);
                    } else {
                        self.curve_by(a, first, b, c, d, 0.0);
                    }
                    first = 0.0;
                    k += 4;
                }
            }
            // vhcurveto, hvcurveto: curves alternating between starting
            // vertically and horizontally; an optional last offset.
            30 | 31 => {
                let mut horizontal = op == 31;
                let mut k = 0;
                while n >= k + 4 {
                    let last = if n == k + 5 { self.stack[k + 4] } else { 0.0 };
                    let s = &self.stack;
                    let (a, b, c, d) = (s[k], s[k + 1], s[k + 2], s[k + 3]);
                    if horizontal {
                        self.curve_by(a, 0.0, b, c, last, d);
                    } else {
                        self.curve_by(0.0, a, b, c, d, last);
                    }
                    horizontal = !horizontal;
                    k += 4;
                }
            }
            10 | 29 => {
                let k = self.stack.pop()? as i64;
                let subrs = if op == 10 { self.local } else { self.cff.gsubrs };
                let sub = subrs.get(self.d, u32::try_from(k + bias(subrs.count)).ok()?)?;
                self.exec(sub, depth + 1)?;
                return Some(true);
            }
            // return: the caller's loop goes on.
            11 => {
                *i = cs.len();
                return Some(true);
            }
            14 => {
                self.width(n == 1 || n == 5);
                self.ended = true;
            }
            15 if self.cff.cff2 => {
                let v = self.stack.pop()?;
                self.set_vsindex(v as u16);
            }
            16 if self.cff.cff2 => {
                let count = self.stack.pop()? as usize;
                let k = self.scalars.len();
                let total = count.checked_mul(k + 1)?;
                let base = self.stack.len().checked_sub(total)?;
                for v in 0..count {
                    let mut x = self.stack[base + v];
                    for (r, &s) in self.scalars.iter().enumerate() {
                        x += s as f64 * self.stack[base + count + v * k + r];
                    }
                    self.stack[base + v] = x;
                }
                self.stack.truncate(base + count);
                return Some(true);
            }
            // hflex
            1234 if n >= 7 => {
                let s: [f64; 7] = self.stack[..7].try_into().ok()?;
                self.curve_by(s[0], 0.0, s[1], s[2], s[3], 0.0);
                self.curve_by(s[4], 0.0, s[5], -s[2], s[6], 0.0);
            }
            // flex
            1235 if n >= 12 => {
                let s: [f64; 12] = self.stack[..12].try_into().ok()?;
                self.curve_by(s[0], s[1], s[2], s[3], s[4], s[5]);
                self.curve_by(s[6], s[7], s[8], s[9], s[10], s[11]);
            }
            // hflex1
            1236 if n >= 9 => {
                let s: [f64; 9] = self.stack[..9].try_into().ok()?;
                self.curve_by(s[0], s[1], s[2], s[3], s[4], 0.0);
                self.curve_by(s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7]));
            }
            // flex1: the last point moves along the longer direction.
            1237 if n >= 11 => {
                let s: [f64; 11] = self.stack[..11].try_into().ok()?;
                let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                let (ex, ey) = if dx.abs() > dy.abs() { (s[10], -dy) } else { (-dx, s[10]) };
                self.curve_by(s[0], s[1], s[2], s[3], s[4], s[5]);
                self.curve_by(s[6], s[7], s[8], s[9], ex, ey);
            }
            _ => {}
        }
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::path::Verb;

    fn run(cs: &[u8], cff2: bool) -> Path {
        let cff = Cff { cff2, charstrings: Index::default(), gsubrs: Index::default(), fds: vec![Fd::default()], fd_select: None, store: None };
        let mut p = Path::new();
        cff.run(Data(&[]), cs, Fd::default(), &mut p).unwrap();
        p
    }

    fn n(v: i32) -> u8 {
        (v + 139) as u8
    }

    #[test]
    fn charstring_operators() {
        // Width 50, rmoveto 10 20, hlineto 30 40, rrcurveto, endchar.
        let p = run(&[n(50), n(10), n(20), 21, n(30), n(40), 6, n(1), n(2), n(3), n(4), n(5), n(6), 8, 14], false);
        let pts: Vec<Verb> = p.verbs.clone();
        use crate::geom::Point as P;
        assert_eq!(
            pts,
            vec![
                Verb::Move(P::new(10.0, 20.0)),
                Verb::Line(P::new(40.0, 20.0)),
                Verb::Line(P::new(40.0, 60.0)),
                Verb::Cubic(P::new(41.0, 62.0), P::new(44.0, 66.0), P::new(49.0, 72.0)),
                Verb::Close,
            ]
        );
        // CFF2 has no width: two numbers before rmoveto are the move.
        let p = run(&[n(50), n(10), 21, n(5), n(0), 5], true);
        assert_eq!(p.verbs[0], Verb::Move(P::new(50.0, 10.0)));
    }

    #[test]
    fn alternating_curves() {
        use crate::geom::Point as P;
        // hvcurveto with a final offset: starts horizontal, ends with dyf.
        let p = run(&[n(0), n(0), 21, n(10), n(5), n(5), n(10), n(3), 31, 14], false);
        assert_eq!(p.verbs[1], Verb::Cubic(P::new(10.0, 0.0), P::new(15.0, 5.0), P::new(18.0, 15.0)));
    }

    /// Glyph outlines and advances match HarfBuzz's for CFF fonts, and for
    /// the CFF2 Noto Sans CJK at weight 400 (blending and HVAR). Skips when
    /// `hb-shape` or the fonts are absent.
    #[test]
    fn matches_harfbuzz_extents() {
        let cases: &[(&str, Option<&str>, &str)] = &[
            ("/usr/share/fonts/google-noto-sans-cjk-vf-fonts/NotoSansCJK-VF.ttc", Some("wght=400"), "한국어 글자 中文字體 日本語のかな ABCxyz 123 「」、。"),
            ("/usr/share/fonts/adobe-source-code-pro-fonts/SourceCodePro-Regular.otf", None, "The quick brown fox, 0123456789 {}[]@&%"),
            ("/usr/share/fonts/stix-fonts/STIXTwoText-BoldItalic.otf", None, "Ångström fjord œuvre ﬁ ß ∑∫√"),
            ("/usr/share/fonts/lm/lmroman7-regular.otf", None, "Latin Modern ÀÉÎÕÜ çñ"),
            ("/usr/share/fonts/urw-base35/NimbusMonoPS-Italic.otf", None, "Nimbus àéîõü ÇÑ"),
        ];
        let mut checked = 0;
        for &(path, variations, text) in cases {
            let Ok(bytes) = std::fs::read(path) else { continue };
            let font = super::super::Font::from_bytes(bytes, 0).expect(path);
            let unicodes: Vec<String> = text.chars().map(|c| format!("U+{:04X}", c as u32)).collect();
            let mut cmd = std::process::Command::new("hb-shape");
            cmd.env("LC_ALL", "C").args(["--output-format=json", "--no-glyph-names", "--show-extents", "--features=-kern,-liga,-calt,-ccmp,-locl"]);
            if let Some(v) = variations {
                cmd.arg(format!("--variations={v}"));
            }
            cmd.arg(path).arg(format!("--unicodes={}", unicodes.join(",")));
            let Ok(out) = cmd.output() else { return };
            let json = String::from_utf8_lossy(&out.stdout);
            for rec in json.split('{').skip(1) {
                let field = |k: &str| -> i32 {
                    let at = rec.find(&format!("\"{k}\":")).unwrap() + k.len() + 3;
                    rec[at..].split([',', '}']).next().unwrap().parse().unwrap()
                };
                let g = field("g") as u16;
                assert_eq!(font.advance(g).round() as i32, field("ax"), "{path} glyph {g} advance");
                let mine = extents(&font, g);
                assert_eq!(mine, [field("xb"), field("yb"), field("w"), field("h")], "{path} glyph {g} extents");
                checked += 1;
            }
        }
        eprintln!("{checked} glyphs match HarfBuzz");
    }

    /// Extents the way HarfBuzz gives them: bounds of every on- and
    /// off-curve point of drawn segments, rounded.
    fn extents(font: &super::super::Font, g: u16) -> [i32; 4] {
        let Some(path) = font.outline(g) else { return [0; 4] };
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        let mut add = |p: crate::geom::Point| {
            x0 = x0.min(p.x as f64);
            x1 = x1.max(p.x as f64);
            y0 = y0.min(p.y as f64);
            y1 = y1.max(p.y as f64);
        };
        let mut pending = None;
        for v in &path.verbs {
            match *v {
                Verb::Move(p) => pending = Some(p),
                Verb::Line(p) => {
                    pending.take().map(&mut add);
                    add(p);
                }
                Verb::Quad(a, b) => {
                    pending.take().map(&mut add);
                    add(a);
                    add(b);
                }
                Verb::Cubic(a, b, c) => {
                    pending.take().map(&mut add);
                    add(a);
                    add(b);
                    add(c);
                }
                Verb::Close => {}
            }
        }
        let xb = x0.round();
        let yb = y1.round();
        [xb as i32, yb as i32, (x1 - xb).round() as i32, (y0 - yb).round() as i32]
    }
}
