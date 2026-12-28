//! OpenType font parser: cmap, metrics, kerning, `glyf`, `CFF ` and
//! `CFF2` outlines, and colour glyphs (`COLR`, `CBDT`, `sbix`).
//!
//! Font files are untrusted input: every read is bounds-checked and a broken
//! table degrades to "glyph missing" instead of panicking.

use crate::geom::Point;
use crate::render::path::{Path, Verb};
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Debug)]
pub enum FontError {
    NotTrueType,
    MissingTable(&'static str),
    Malformed(&'static str),
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FontError::NotTrueType => write!(f, "not an OpenType font"),
            FontError::MissingTable(t) => write!(f, "font has no '{t}' table"),
            FontError::Malformed(t) => write!(f, "malformed '{t}' table"),
        }
    }
}

impl std::error::Error for FontError {}

#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn u8(&self, o: usize) -> Option<u8> {
        self.0.get(o).copied()
    }
    fn u16(&self, o: usize) -> Option<u16> {
        let b = self.0.get(o..o + 2)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
    fn i16(&self, o: usize) -> Option<i16> {
        self.u16(o).map(|v| v as i16)
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let b = self.0.get(o..o + 4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn slice(&self, o: usize, len: usize) -> Option<&'a [u8]> {
        self.0.get(o..o.checked_add(len)?)
    }
}

#[derive(Clone, Copy, Debug)]
enum Cmap {
    Format4(usize),
    Format12(usize),
}

/// Vertical metrics in font units.
#[derive(Clone, Copy, Debug)]
pub struct VMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
}

/// A parsed TrueType font. Cheap to query; holds the file bytes.
pub struct Font {
    data: Cow<'static, [u8]>,
    pub units_per_em: f32,
    pub vmetrics: VMetrics,
    num_glyphs: u16,
    long_loca: bool,
    loca: usize,
    glyf: usize,
    glyf_len: usize,
    hmtx: usize,
    num_hmetrics: u16,
    cmap: Cmap,
    kern: HashMap<u32, i16>,
    /// Offsets of the OpenType layout tables (0 when absent).
    pub(crate) ot: super::ot::Tables,
    /// CFF or CFF2 outlines, used instead of `glyf`.
    cff: Option<super::cff::Cff>,
    /// `HVAR` advance deltas at the instance, with the advance width map.
    hvar: Option<(super::var::Store, Option<usize>)>,
    colr: Option<super::colr::Colr>,
    bitmaps: Option<super::bitmap::Bitmaps>,
    /// Shaping plans already built, by script and direction.
    pub(crate) plans: std::sync::Mutex<HashMap<(super::unicode::Script, bool), std::sync::Arc<super::shape::ShapePlan>>>,
    /// What the hinter learns about the face, on first use.
    hints: std::sync::OnceLock<super::hint::FaceHints>,
}

impl std::fmt::Debug for Font {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Font").field("units_per_em", &self.units_per_em).field("glyphs", &self.num_glyphs).finish()
    }
}

fn find_table(r: Reader, base: usize, tag: &[u8; 4]) -> Option<(usize, usize)> {
    let n = r.u16(base + 4)? as usize;
    for i in 0..n {
        let rec = base + 12 + i * 16;
        if r.slice(rec, 4)? == tag {
            let off = r.u32(rec + 8)? as usize;
            let len = r.u32(rec + 12)? as usize;
            r.slice(off, len)?;
            return Some((off, len));
        }
    }
    None
}

impl Font {
    /// Parse a `.ttf` file, or face `index` of a `.ttc` collection.
    pub fn from_bytes(data: impl Into<Cow<'static, [u8]>>, index: u32) -> Result<Font, FontError> {
        let data = data.into();
        let font = Font::parse(&data, index)?;
        Ok(Font { data, ..font })
    }

    fn parse(bytes: &[u8], index: u32) -> Result<Font, FontError> {
        let r = Reader(bytes);
        let mut base = 0usize;
        let tag = r.slice(0, 4).ok_or(FontError::NotTrueType)?;
        if tag == b"ttcf" {
            let n = r.u32(8).ok_or(FontError::Malformed("ttcf"))?;
            if index >= n {
                return Err(FontError::Malformed("ttcf index"));
            }
            base = r.u32(12 + 4 * index as usize).ok_or(FontError::Malformed("ttcf"))? as usize;
        }
        let ver = r.u32(base).ok_or(FontError::NotTrueType)?;
        if ver != 0x0001_0000 && ver != u32::from_be_bytes(*b"true") && ver != u32::from_be_bytes(*b"OTTO") {
            return Err(FontError::NotTrueType);
        }
        let table = |t: &'static [u8; 4], name: &'static str| find_table(r, base, t).ok_or(FontError::MissingTable(name));
        let (head, _) = table(b"head", "head")?;
        let (maxp, _) = table(b"maxp", "maxp")?;
        let (hhea, _) = table(b"hhea", "hhea")?;
        let (hmtx, _) = table(b"hmtx", "hmtx")?;
        let (cmap, _) = table(b"cmap", "cmap")?;
        // CFF2 fonts are variable: use the regular (wght 400) instance.
        // `glyf` fonts stay at their default, as `gvar` is not applied.
        let d = super::ot::Data(bytes);
        let at = |t: &[u8; 4]| find_table(r, base, t).map(|(o, _)| o);
        let coords = match (at(b"CFF2"), at(b"fvar")) {
            (Some(_), Some(fvar)) => super::var::instance(d, fvar, at(b"avar"), &[(*b"wght", 400.0)]),
            _ => Vec::new(),
        };
        let cff = match (at(b"CFF2"), at(b"CFF ")) {
            (Some(o), _) => Some(super::cff::Cff::parse(d, o, true, &coords).ok_or(FontError::Malformed("CFF2"))?),
            (None, Some(o)) => Some(super::cff::Cff::parse(d, o, false, &coords).ok_or(FontError::Malformed("CFF"))?),
            _ => None,
        };
        let colr = at(b"COLR").and_then(|c| super::colr::Colr::parse(d, c, at(b"CPAL")));
        let bitmaps = match (at(b"CBLC"), at(b"CBDT"), at(b"sbix")) {
            (Some(cblc), Some(cbdt), _) => Some(super::bitmap::Bitmaps::Cbdt { cblc, cbdt }),
            (_, _, Some(s)) => Some(super::bitmap::Bitmaps::Sbix(s)),
            _ => None,
        };
        // Bitmap-only fonts may have no outlines at all.
        let ((loca, _), (glyf, glyf_len)) = match (&cff, find_table(r, base, b"loca"), find_table(r, base, b"glyf")) {
            (Some(_), _, _) => ((0, 0), (0, 0)),
            (None, Some(l), Some(g)) => (l, g),
            _ if bitmaps.is_some() => ((0, 0), (0, 0)),
            _ => return Err(FontError::MissingTable("glyf")),
        };
        let hvar = match at(b"HVAR") {
            Some(h) if coords.iter().any(|&c| c != 0) => {
                d.off32(h, h + 4).and_then(|s| super::var::Store::new(d, s, &coords)).map(|s| (s, d.off32(h, h + 8)))
            }
            _ => None,
        };
        let m = |what: &'static str| FontError::Malformed(what);

        let units_per_em = r.u16(head + 18).ok_or(m("head"))?.max(16) as f32;
        let long_loca = r.i16(head + 50).ok_or(m("head"))? != 0;
        let num_glyphs = r.u16(maxp + 4).ok_or(m("maxp"))?;
        let mut vmetrics = VMetrics {
            ascent: r.i16(hhea + 4).ok_or(m("hhea"))? as f32,
            descent: r.i16(hhea + 6).ok_or(m("hhea"))? as f32,
            line_gap: r.i16(hhea + 8).ok_or(m("hhea"))? as f32,
        };
        // Prefer OS/2 typographic metrics when the font says to (USE_TYPO_METRICS).
        if let Some((os2, len)) = find_table(r, base, b"OS/2") {
            if len >= 78 && r.u16(os2 + 62).unwrap_or(0) & (1 << 7) != 0 {
                if let (Some(a), Some(d), Some(g)) = (r.i16(os2 + 68), r.i16(os2 + 70), r.i16(os2 + 72)) {
                    vmetrics = VMetrics { ascent: a as f32, descent: d as f32, line_gap: g as f32 };
                }
            }
        }
        let num_hmetrics = r.u16(hhea + 34).ok_or(m("hhea"))?.max(1);

        // Pick the best Unicode cmap subtable: full repertoire (format 12) first.
        let n = r.u16(cmap + 2).ok_or(m("cmap"))? as usize;
        let mut best: Option<(u8, Cmap)> = None;
        for i in 0..n {
            let rec = cmap + 4 + i * 8;
            let (Some(pid), Some(eid), Some(off)) = (r.u16(rec), r.u16(rec + 2), r.u32(rec + 4)) else { continue };
            let sub = cmap + off as usize;
            let unicode = pid == 0 || (pid == 3 && (eid == 1 || eid == 10));
            if !unicode {
                continue;
            }
            let cand = match r.u16(sub) {
                Some(4) => (1, Cmap::Format4(sub)),
                Some(12) => (2, Cmap::Format12(sub)),
                _ => continue,
            };
            if best.is_none_or(|b| cand.0 > b.0) {
                best = Some(cand);
            }
        }
        let cmap = best.ok_or(m("cmap: no Unicode subtable"))?.1;

        let mut kern = HashMap::new();
        if let Some((k, _)) = find_table(r, base, b"kern") {
            parse_kern(r, k, &mut kern);
        }
        let ot = super::ot::Tables { gdef: at(b"GDEF").unwrap_or(0), gsub: at(b"GSUB").unwrap_or(0), gpos: at(b"GPOS").unwrap_or(0) };

        Ok(Font {
            data: Cow::Borrowed(&[]),
            units_per_em,
            vmetrics,
            num_glyphs,
            long_loca,
            loca,
            glyf,
            glyf_len,
            hmtx,
            num_hmetrics,
            cmap,
            kern,
            ot,
            cff,
            hvar,
            colr,
            bitmaps,
            plans: Default::default(),
            hints: Default::default(),
        })
    }

    fn r(&self) -> Reader<'_> {
        Reader(&self.data)
    }

    /// The font file's bytes (offsets in [`super::ot::Tables`] index them).
    pub(crate) fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether the font has colour glyphs (`COLR`, `CBDT` or `sbix`).
    pub fn has_color(&self) -> bool {
        self.colr.is_some() || self.bitmaps.is_some()
    }

    /// Glyph `g` in colour at `px` pixels per em, shifted right `dx`
    /// pixels, or `None` if it has no colour form. `fg` is the text colour,
    /// which some colour glyphs use.
    pub(crate) fn color_image(&self, g: u16, px: f32, dx: f32, fg: crate::Color) -> Option<super::GlyphImage> {
        if let Some(img) = self.colr.as_ref().and_then(|c| super::colr::render(self, c, g, px, dx, fg)) {
            return Some(img);
        }
        self.bitmaps.and_then(|b| super::bitmap::render(&self.data, b, g, px, self.num_glyphs))
    }

    /// Whether the font has legacy `kern` pairs.
    pub(crate) fn has_kern_table(&self) -> bool {
        !self.kern.is_empty()
    }

    /// Glyph for a character, or `None` if the font lacks it.
    pub fn glyph_index(&self, c: char) -> Option<u16> {
        let cp = c as u32;
        let r = self.r();
        let g = match self.cmap {
            Cmap::Format4(sub) => {
                if cp > 0xffff {
                    return None;
                }
                let seg2 = r.u16(sub + 6)? as usize;
                let ends = sub + 14;
                let starts = ends + seg2 + 2;
                let deltas = starts + seg2;
                let ranges = deltas + seg2;
                // Binary search the end codes.
                let (mut lo, mut hi) = (0usize, seg2 / 2);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if (r.u16(ends + mid * 2)? as u32) < cp {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                if lo >= seg2 / 2 {
                    return None;
                }
                let i = lo * 2;
                let start = r.u16(starts + i)? as u32;
                if cp < start {
                    return None;
                }
                let delta = r.u16(deltas + i)?;
                let range = r.u16(ranges + i)? as usize;
                if range == 0 {
                    (cp as u16).wrapping_add(delta)
                } else {
                    let addr = ranges + i + range + (cp - start) as usize * 2;
                    let g = r.u16(addr)?;
                    if g == 0 { 0 } else { g.wrapping_add(delta) }
                }
            }
            Cmap::Format12(sub) => {
                let n = r.u32(sub + 12)? as usize;
                let (mut lo, mut hi) = (0usize, n);
                let mut found = 0u32;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let g = sub + 16 + mid * 12;
                    let (s, e) = (r.u32(g)?, r.u32(g + 4)?);
                    if cp < s {
                        hi = mid;
                    } else if cp > e {
                        lo = mid + 1;
                    } else {
                        found = r.u32(g + 8)? + (cp - s);
                        break;
                    }
                }
                found as u16
            }
        };
        if g == 0 || g >= self.num_glyphs { None } else { Some(g) }
    }

    pub(crate) fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }

    /// The hinter's analysis of the face.
    pub(crate) fn hints(&self) -> &super::hint::FaceHints {
        self.hints.get_or_init(|| super::hint::FaceHints::new(self))
    }

    /// Call `f` with every character the font maps and its glyph, in
    /// character order.
    pub(crate) fn for_each_char(&self, mut f: impl FnMut(u32, u16)) {
        let r = self.r();
        // A broken table could claim billions of characters; no real one
        // has more than Unicode.
        let mut budget = 0x11_0000u32;
        let mut emit = |c: u32, g: u32, budget: &mut u32| {
            *budget = budget.saturating_sub(1);
            if g != 0 && g < self.num_glyphs as u32 {
                f(c, g as u16);
            }
        };
        match self.cmap {
            Cmap::Format4(sub) => {
                let Some(seg2) = r.u16(sub + 6).map(|v| v as usize) else { return };
                let (ends, starts) = (sub + 14, sub + 16 + seg2);
                let (deltas, ranges) = (starts + seg2, starts + 2 * seg2);
                for i in (0..seg2 / 2).map(|i| i * 2) {
                    let (Some(end), Some(start), Some(delta), Some(range)) = (r.u16(ends + i), r.u16(starts + i), r.u16(deltas + i), r.u16(ranges + i)) else { return };
                    for c in start..=end {
                        if c == 0xffff || budget == 0 {
                            break;
                        }
                        let g = if range == 0 {
                            c.wrapping_add(delta)
                        } else {
                            match r.u16(ranges + i + range as usize + (c - start) as usize * 2) {
                                Some(0) | None => 0,
                                Some(g) => g.wrapping_add(delta),
                            }
                        };
                        emit(c as u32, g as u32, &mut budget);
                    }
                }
            }
            Cmap::Format12(sub) => {
                let Some(n) = r.u32(sub + 12) else { return };
                for i in 0..n as usize {
                    let o = sub + 16 + i * 12;
                    let (Some(s), Some(e), Some(g0)) = (r.u32(o), r.u32(o + 4), r.u32(o + 8)) else { return };
                    for c in s..=e.min(0x10_ffff) {
                        if budget == 0 {
                            return;
                        }
                        emit(c, g0.wrapping_add(c - s) & 0xffff, &mut budget);
                    }
                }
            }
        }
    }

    /// Glyph `g`'s points hinted at `px` pixels per em, in 26.6 pixels with
    /// y up, or `None` if it is not hinted. For comparing with FreeType.
    #[doc(hidden)]
    pub fn hinted_points(&self, g: u16, px: f32) -> Option<Vec<(i64, i64)>> {
        super::hint::hint(self, g, px).map(|(p, _)| p)
    }

    /// Advance width in font units.
    pub fn advance(&self, g: u16) -> f32 {
        let i = g.min(self.num_hmetrics - 1) as usize;
        let a = self.r().u16(self.hmtx + i * 4).unwrap_or(0) as f32;
        match &self.hvar {
            Some((store, map)) => {
                let d = super::ot::Data(&self.data);
                let (outer, inner) = super::var::map_index(d, *map, g);
                (a + store.delta(d, outer, inner).round()).max(0.0)
            }
            None => a,
        }
    }

    /// Kerning adjustment between two glyphs in font units.
    pub fn kerning(&self, a: u16, b: u16) -> f32 {
        if self.kern.is_empty() {
            return 0.0;
        }
        self.kern.get(&((a as u32) << 16 | b as u32)).copied().unwrap_or(0) as f32
    }

    fn glyph_range(&self, g: u16) -> Option<(usize, usize)> {
        let r = self.r();
        let g = g as usize;
        let (a, b) = if self.long_loca {
            (r.u32(self.loca + g * 4)? as usize, r.u32(self.loca + g * 4 + 4)? as usize)
        } else {
            (r.u16(self.loca + g * 2)? as usize * 2, r.u16(self.loca + g * 2 + 2)? as usize * 2)
        };
        if b <= a || b > self.glyf_len {
            return None;
        }
        Some((self.glyf + a, b - a))
    }

    /// Glyph outline in font units (y up). `None` for blank glyphs.
    pub fn outline(&self, g: u16) -> Option<Path> {
        let mut path = Path::new();
        if let Some(cff) = &self.cff {
            cff.outline(super::ot::Data(&self.data), g, &mut path)?;
        } else {
            self.points(g)?.add_to_path(&mut path);
        }
        if path.verbs.is_empty() { None } else { Some(path) }
    }

    /// The glyph's outline points in font units, in the font's own order:
    /// what a hinter analyses. `None` for blank glyphs.
    pub(crate) fn points(&self, g: u16) -> Option<Points> {
        let mut pts = Points::default();
        if let Some(cff) = &self.cff {
            let mut path = Path::new();
            cff.outline(super::ot::Data(&self.data), g, &mut path)?;
            pts = Points::from_path(&path);
        } else {
            self.points_into(g, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &mut pts, 0)?;
        }
        if pts.pts.is_empty() { None } else { Some(pts) }
    }

    fn points_into(&self, g: u16, m: [f32; 6], out: &mut Points, depth: u32) -> Option<()> {
        if depth > 8 {
            return None;
        }
        let (off, len) = self.glyph_range(g)?;
        let r = Reader(self.r().slice(off, len)?);
        let ncont = r.i16(0)?;
        if ncont >= 0 {
            simple_glyph(r, ncont as usize, m, out)
        } else {
            self.composite_glyph(r, m, out, depth)
        }
    }

    fn composite_glyph(&self, r: Reader, m: [f32; 6], out: &mut Points, depth: u32) -> Option<()> {
        let mut o = 10;
        loop {
            let flags = r.u16(o)?;
            let glyph = r.u16(o + 2)?;
            o += 4;
            let (dx, dy) = if flags & 1 != 0 {
                let v = (r.i16(o)? as f32, r.i16(o + 2)? as f32);
                o += 4;
                v
            } else {
                let v = (r.u8(o)? as i8 as f32, r.u8(o + 1)? as i8 as f32);
                o += 2;
                v
            };
            // Point-matching placement (args not XY) is rare; treat as no offset.
            let (dx, dy) = if flags & 2 != 0 { (dx, dy) } else { (0.0, 0.0) };
            let f2 = |v: i16| v as f32 / 16384.0;
            let (mut a, mut b, mut c, mut d) = (1.0, 0.0, 0.0, 1.0);
            if flags & 0x8 != 0 {
                a = f2(r.i16(o)?);
                d = a;
                o += 2;
            } else if flags & 0x40 != 0 {
                a = f2(r.i16(o)?);
                d = f2(r.i16(o + 2)?);
                o += 4;
            } else if flags & 0x80 != 0 {
                a = f2(r.i16(o)?);
                b = f2(r.i16(o + 2)?);
                c = f2(r.i16(o + 4)?);
                d = f2(r.i16(o + 6)?);
                o += 8;
            }
            // Compose child transform [a b c d dx dy] with parent m.
            let cm = [
                m[0] * a + m[2] * b,
                m[1] * a + m[3] * b,
                m[0] * c + m[2] * d,
                m[1] * c + m[3] * d,
                m[0] * dx + m[2] * dy + m[4],
                m[1] * dx + m[3] * dy + m[5],
            ];
            self.points_into(glyph, cm, out, depth + 1);
            if flags & 0x20 == 0 {
                break;
            }
        }
        Some(())
    }
}

fn simple_glyph(r: Reader, ncont: usize, m: [f32; 6], out: &mut Points) -> Option<()> {
    if ncont == 0 {
        return Some(());
    }
    let mut ends = Vec::with_capacity(ncont);
    for i in 0..ncont {
        ends.push(r.u16(10 + i * 2)? as usize);
    }
    let npts = *ends.last()? + 1;
    if npts > 0xffff {
        return None;
    }
    let ins_len = r.u16(10 + ncont * 2)? as usize;
    let mut o = 12 + ncont * 2 + ins_len;
    // Flags with repeat compression.
    let mut flags = Vec::with_capacity(npts);
    while flags.len() < npts {
        let f = r.u8(o)?;
        o += 1;
        flags.push(f);
        if f & 8 != 0 {
            let n = r.u8(o)?;
            o += 1;
            for _ in 0..n {
                flags.push(f);
            }
        }
    }
    flags.truncate(npts);
    let read_coords = |short: u8, same: u8, o: &mut usize| -> Option<Vec<f32>> {
        let mut v = Vec::with_capacity(npts);
        let mut acc = 0i32;
        for &f in &flags {
            if f & short != 0 {
                let d = r.u8(*o)? as i32;
                *o += 1;
                acc += if f & same != 0 { d } else { -d };
            } else if f & same == 0 {
                acc += r.i16(*o)? as i32;
                *o += 2;
            }
            v.push(acc as f32);
        }
        Some(v)
    };
    let xs = read_coords(0x02, 0x10, &mut o)?;
    let ys = read_coords(0x04, 0x20, &mut o)?;
    let tf = |x: f32, y: f32| Point::new(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);

    let mut start = 0usize;
    for &end in &ends {
        if end < start || end >= npts {
            return None;
        }
        for i in start..=end {
            out.pts.push(tf(xs[i], ys[i]));
            out.tags.push(if flags[i] & 1 != 0 { ON } else { CONIC });
        }
        out.ends.push(out.pts.len() - 1);
        start = end + 1;
    }
    Some(())
}

/// An on-curve point.
pub(crate) const ON: u8 = 0;
/// A quadratic (`glyf`) control point.
pub(crate) const CONIC: u8 = 1;
/// A cubic (`CFF`) control point.
pub(crate) const CUBIC: u8 = 2;

/// Outline points as a font stores them: on-curve points, quadratic or
/// cubic control points, and where each contour ends.
#[derive(Clone, Debug, Default)]
pub(crate) struct Points {
    pub pts: Vec<Point>,
    /// [`ON`], [`CONIC`] or [`CUBIC`] for each point.
    pub tags: Vec<u8>,
    /// Index of each contour's last point.
    pub ends: Vec<usize>,
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

impl Points {
    /// Append the outline to `path`. A contour starts at its first
    /// on-curve point, or else at the point implied between its first two
    /// (quadratic) control points; contours of fewer than two points draw
    /// nothing.
    pub fn add_to_path(&self, path: &mut Path) {
        let mut start = 0;
        for &end in &self.ends {
            let (pts, tags) = (&self.pts[start..=end], &self.tags[start..=end]);
            start = end + 1;
            let n = pts.len();
            if n < 2 {
                continue;
            }
            // Go round from the point after `rot` (from point 1 when the
            // start is implied).
            let (s, rot) = match tags.iter().position(|&t| t == ON) {
                Some(i) => (pts[i], i),
                None => (mid(pts[0], pts[1]), 0),
            };
            path.move_to(s.x, s.y);
            let mut ctrl: Option<Point> = None;
            let mut cubic: Vec<Point> = Vec::new();
            for k in 1..=n {
                let (p, t) = (pts[(rot + k) % n], tags[(rot + k) % n]);
                match t {
                    ON => {
                        if let Some(c) = ctrl.take() {
                            path.quad_to(c.x, c.y, p.x, p.y);
                        } else if cubic.len() == 2 {
                            path.cubic_to(cubic[0].x, cubic[0].y, cubic[1].x, cubic[1].y, p.x, p.y);
                        } else {
                            path.line_to(p.x, p.y);
                        }
                        cubic.clear();
                    }
                    CUBIC => cubic.push(p),
                    _ => {
                        if let Some(c) = ctrl {
                            let mid = mid(c, p);
                            path.quad_to(c.x, c.y, mid.x, mid.y);
                        }
                        ctrl = Some(p);
                    }
                }
            }
            if let Some(c) = ctrl {
                path.quad_to(c.x, c.y, s.x, s.y);
            } else if cubic.len() == 2 {
                path.cubic_to(cubic[0].x, cubic[0].y, cubic[1].x, cubic[1].y, s.x, s.y);
            }
            path.close();
        }
    }

    /// The points of a path of lines and cubics (a `CFF` outline). A
    /// contour's closing point is dropped when it repeats its first.
    pub fn from_path(path: &Path) -> Points {
        let mut out = Points::default();
        let mut start = 0;
        let close = |out: &mut Points, start: &mut usize| {
            let n = out.pts.len();
            if n > *start + 1 && out.tags[n - 1] == ON && out.pts[n - 1] == out.pts[*start] {
                out.pts.pop();
                out.tags.pop();
            }
            if out.pts.len() > *start {
                out.ends.push(out.pts.len() - 1);
            }
            *start = out.pts.len();
        };
        for v in &path.verbs {
            match *v {
                Verb::Move(p) => {
                    close(&mut out, &mut start);
                    out.pts.push(p);
                    out.tags.push(ON);
                }
                Verb::Line(p) => {
                    out.pts.push(p);
                    out.tags.push(ON);
                }
                Verb::Quad(c, p) => {
                    out.pts.extend([c, p]);
                    out.tags.extend([CONIC, ON]);
                }
                Verb::Cubic(c1, c2, p) => {
                    out.pts.extend([c1, c2, p]);
                    out.tags.extend([CUBIC, CUBIC, ON]);
                }
                Verb::Close => close(&mut out, &mut start),
            }
        }
        close(&mut out, &mut start);
        out
    }
}

fn parse_kern(r: Reader, k: usize, out: &mut HashMap<u32, i16>) {
    let Some(ver) = r.u16(k) else { return };
    if ver != 0 {
        return; // Apple's version-1 kern tables are not used by fonts we load.
    }
    let n = r.u16(k + 2).unwrap_or(0) as usize;
    let mut o = k + 4;
    for _ in 0..n {
        let (Some(len), Some(cov)) = (r.u16(o + 2), r.u16(o + 4)) else { return };
        // Horizontal, format 0, not cross-stream.
        if cov & 0x1 != 0 && cov >> 8 == 0 && cov & 0x4 == 0 {
            let npairs = r.u16(o + 6).unwrap_or(0) as usize;
            for i in 0..npairs {
                let p = o + 14 + i * 6;
                if let (Some(a), Some(b), Some(v)) = (r.u16(p), r.u16(p + 2), r.i16(p + 4)) {
                    out.insert((a as u32) << 16 | b as u32, v);
                }
            }
        }
        o += len as usize;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(Font::from_bytes(vec![0u8; 3], 0).is_err());
        assert!(Font::from_bytes(vec![0, 1, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0], 0).is_err());
        let mut junk = vec![0u8, 1, 0, 0, 0, 1];
        junk.extend_from_slice(&[0; 6]);
        junk.extend_from_slice(b"head");
        junk.extend_from_slice(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 10]);
        assert!(Font::from_bytes(junk, 0).is_err());
    }

    /// A contour of off-curve points only starts at the point implied
    /// between the first two and passes through every implied point.
    #[test]
    fn contour_of_off_curve_points() {
        use crate::geom::Point as P;
        let mut g: Vec<u8> = Vec::new();
        for v in [1i16, -100, -100, 100, 100] {
            g.extend_from_slice(&v.to_be_bytes());
        }
        g.extend_from_slice(&[0, 3, 0, 0, 0, 0, 0, 0]);
        for v in [100i16, -200, 0, 200, 100, 0, -200, 0] {
            g.extend_from_slice(&v.to_be_bytes());
        }
        let mut pts = Points::default();
        simple_glyph(Reader(&g), 1, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &mut pts).unwrap();
        let mut path = Path::new();
        pts.add_to_path(&mut path);
        assert_eq!(
            path.verbs,
            vec![
                Verb::Move(P::new(0.0, 100.0)),
                Verb::Quad(P::new(-100.0, 100.0), P::new(-100.0, 0.0)),
                Verb::Quad(P::new(-100.0, -100.0), P::new(0.0, -100.0)),
                Verb::Quad(P::new(100.0, -100.0), P::new(100.0, 0.0)),
                Verb::Quad(P::new(100.0, 100.0), P::new(0.0, 100.0)),
                Verb::Close,
            ]
        );
    }
}
