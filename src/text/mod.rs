//! Fonts, text layout and glyph rasterization.

pub mod bidi;
mod indic;
pub(crate) mod ot;
pub mod segment;
pub mod shape;
pub mod ttf;
pub mod unicode;
pub(crate) mod unicode_data;

use crate::geom::{Point, Size};
use crate::render::raster::rasterize_mask;
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
pub use ttf::{Font, FontError};

/// Index of a loaded face in [`Fonts`].
pub type FaceId = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Weight {
    #[default]
    Regular,
    Medium,
    SemiBold,
    Bold,
}

/// A family handle. `SANS` and `MONO` always exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct FamilyId(pub u16);

impl FamilyId {
    pub const SANS: FamilyId = FamilyId(0);
    pub const MONO: FamilyId = FamilyId(1);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TextAlign {
    #[default]
    Start,
    Center,
    End,
}

/// How a run of text looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub family: FamilyId,
    pub size: f32,
    pub weight: Weight,
    /// Multiplier on the font's natural line height.
    pub line_height: f32,
    pub align: TextAlign,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle { family: FamilyId::SANS, size: 14.0, weight: Weight::Regular, line_height: 1.25, align: TextAlign::Start }
    }
}

#[derive(Default)]
struct Family {
    faces: [Option<FaceId>; 4],
}

impl Family {
    /// Best face for a weight and whether bold must be synthesized.
    fn pick(&self, w: Weight) -> Option<(FaceId, bool)> {
        let order: &[usize] = match w {
            Weight::Regular => &[0, 1, 2, 3],
            Weight::Medium => &[1, 0, 2, 3],
            Weight::SemiBold => &[2, 3, 1, 0],
            Weight::Bold => &[3, 2, 1, 0],
        };
        for &i in order {
            if let Some(f) = self.faces[i] {
                let synth = w == Weight::Bold && i < 2;
                return Some((f, synth));
            }
        }
        None
    }
}

/// The font database: loaded faces, families and the fallback chain.
pub struct Fonts {
    faces: Vec<Font>,
    families: Vec<Family>,
    fallback: Vec<FaceId>,
    pending_fallback: Vec<PathBuf>,
    /// Cache of character → face for characters not in the primary face.
    fallback_hits: HashMap<char, Option<FaceId>>,
}

const SANS: &[[&str; 4]] = &[
    ["Inter-Regular.ttf", "Inter-Medium.ttf", "Inter-SemiBold.ttf", "Inter-Bold.ttf"],
    ["NotoSans-Regular.ttf", "NotoSans-Medium.ttf", "NotoSans-SemiBold.ttf", "NotoSans-Bold.ttf"],
    ["OpenSans-Regular.ttf", "OpenSans-Medium.ttf", "OpenSans-Semibold.ttf", "OpenSans-Bold.ttf"],
    ["Roboto-Regular.ttf", "Roboto-Medium.ttf", "", "Roboto-Bold.ttf"],
    ["LiberationSans-Regular.ttf", "", "", "LiberationSans-Bold.ttf"],
    ["DejaVuSans.ttf", "", "", "DejaVuSans-Bold.ttf"],
    ["segoeui.ttf", "", "seguisb.ttf", "segoeuib.ttf"],
    ["arial.ttf", "", "", "arialbd.ttf"],
    ["FreeSans.ttf", "", "", "FreeSansBold.ttf"],
];

const MONO: &[[&str; 4]] = &[
    ["DejaVuSansMono.ttf", "", "", "DejaVuSansMono-Bold.ttf"],
    ["NotoSansMono-Regular.ttf", "NotoSansMono-Medium.ttf", "NotoSansMono-SemiBold.ttf", "NotoSansMono-Bold.ttf"],
    ["LiberationMono-Regular.ttf", "", "", "LiberationMono-Bold.ttf"],
    ["SourceCodePro-Regular.ttf", "SourceCodePro-Medium.ttf", "SourceCodePro-Semibold.ttf", "SourceCodePro-Bold.ttf"],
    ["Hack-Regular.ttf", "", "", "Hack-Bold.ttf"],
    ["consola.ttf", "", "", "consolab.ttf"],
    ["FreeMono.ttf", "", "", "FreeMonoBold.ttf"],
];

const FALLBACK: &[&str] = &[
    "NotoSans-Regular.ttf",
    "DejaVuSans.ttf",
    "NotoSansSymbols2-Regular.ttf",
    "NotoSansSymbols-Regular.ttf",
    "NotoSansMath-Regular.ttf",
    "Symbola.ttf",
    "FreeSans.ttf",
    "seguisym.ttf",
];

fn font_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Ok(extra) = std::env::var("WISP_FONT_DIR") {
        v.push(extra.into());
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        v.push(h.join(".local/share/fonts"));
        v.push(h.join(".fonts"));
    }
    v.push("/usr/share/fonts".into());
    v.push("/usr/local/share/fonts".into());
    v.push("C:\\Windows\\Fonts".into());
    v
}

/// Map lowercase file name → path for every font file under the font dirs.
fn index_font_files() -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let mut stack = font_dirs();
    let mut visited = 0;
    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > 4000 {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p);
            } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                let lower = name.to_ascii_lowercase();
                if lower.ends_with(".ttf") || lower.ends_with(".ttc") {
                    out.entry(lower).or_insert(p);
                }
            }
        }
    }
    out
}

impl Fonts {
    /// An empty database; add faces with [`Fonts::add_family`].
    pub fn empty() -> Fonts {
        Fonts { faces: Vec::new(), families: vec![Family::default(), Family::default()], fallback: Vec::new(), pending_fallback: Vec::new(), fallback_hits: HashMap::new() }
    }

    /// Find sans and monospace families among installed fonts.
    pub fn system() -> Fonts {
        let mut f = Fonts::empty();
        let index = index_font_files();
        let load = |f: &mut Fonts, name: &str| -> Option<FaceId> {
            if name.is_empty() {
                return None;
            }
            let path = index.get(&name.to_ascii_lowercase())?;
            f.load_file(path).ok()
        };
        if let Ok(p) = std::env::var("WISP_FONT") {
            if let Ok(id) = f.load_file(FsPath::new(&p)) {
                f.families[0].faces[0] = Some(id);
            }
        }
        for (fam, list) in [(0usize, SANS), (1, MONO)] {
            if f.families[fam].faces[0].is_some() {
                continue;
            }
            for set in list {
                if let Some(reg) = load(&mut f, set[0]) {
                    let mut faces = [Some(reg), None, None, None];
                    for (slot, name) in faces.iter_mut().zip(set).skip(1) {
                        *slot = load(&mut f, name);
                    }
                    f.families[fam].faces = faces;
                    break;
                }
            }
        }
        // Without a monospace font, reuse sans so text still renders.
        if f.families[1].faces[0].is_none() {
            f.families[1].faces = f.families[0].faces;
        }
        f.pending_fallback = FALLBACK.iter().filter_map(|n| index.get(&n.to_ascii_lowercase()).cloned()).collect();
        f
    }

    pub fn load_file(&mut self, path: &FsPath) -> Result<FaceId, Box<dyn std::error::Error>> {
        let bytes = std::fs::read(path)?;
        Ok(self.add_face(Font::from_bytes(bytes, 0)?))
    }

    pub fn add_face(&mut self, font: Font) -> FaceId {
        self.faces.push(font);
        self.fallback_hits.clear();
        (self.faces.len() - 1) as FaceId
    }

    /// Register a family from font bytes (e.g. `include_bytes!`), so an app
    /// renders identically everywhere. Missing weights fall back to regular.
    pub fn add_family(&mut self, regular: Font, bold: Option<Font>) -> FamilyId {
        let r = self.add_face(regular);
        let b = bold.map(|b| self.add_face(b));
        self.families.push(Family { faces: [Some(r), None, None, b] });
        FamilyId((self.families.len() - 1) as u16)
    }

    /// Make `family` the default sans family.
    pub fn set_default(&mut self, family: FamilyId) {
        if let Some(f) = self.families.get(family.0 as usize) {
            self.families[0] = Family { faces: f.faces };
        }
    }

    pub fn face(&self, id: FaceId) -> &Font {
        &self.faces[id as usize]
    }

    pub fn has_fonts(&self) -> bool {
        !self.faces.is_empty()
    }

    fn primary(&self, s: &TextStyle) -> Option<(FaceId, bool)> {
        self.families.get(s.family.0 as usize).and_then(|f| f.pick(s.weight)).or_else(|| self.families[0].pick(s.weight))
    }

    /// Face that can draw `c`, trying the fallback chain (loaded lazily).
    fn face_for(&mut self, primary: FaceId, c: char) -> (FaceId, u16) {
        if let Some(g) = self.faces[primary as usize].glyph_index(c) {
            return (primary, g);
        }
        if c.is_control() || c.is_whitespace() {
            return (primary, 0);
        }
        if let Some(hit) = self.fallback_hits.get(&c) {
            return match hit {
                Some(f) => (*f, self.faces[*f as usize].glyph_index(c).unwrap_or(0)),
                None => (primary, 0),
            };
        }
        let mut i = 0;
        loop {
            if i == self.fallback.len() {
                // Load the next fallback file, if any remain.
                if self.pending_fallback.is_empty() {
                    break;
                }
                let p = self.pending_fallback.remove(0);
                if let Ok(id) = self.load_file(&p) {
                    self.fallback.push(id);
                }
                continue;
            }
            let f = self.fallback[i];
            if let Some(g) = self.faces[f as usize].glyph_index(c) {
                self.fallback_hits.insert(c, Some(f));
                return (f, g);
            }
            i += 1;
        }
        self.fallback_hits.insert(c, None);
        (primary, 0)
    }

    /// Line height in logical pixels for a style.
    pub fn line_height(&self, s: &TextStyle) -> f32 {
        match self.primary(s) {
            Some((f, _)) => {
                let font = self.face(f);
                let v = font.vmetrics;
                (v.ascent - v.descent + v.line_gap) / font.units_per_em * s.size * s.line_height
            }
            None => s.size * s.line_height,
        }
    }

    /// Lay out `text`, wrapping at `max_width` (logical px) when given.
    pub fn layout(&mut self, text: &str, s: &TextStyle, max_width: Option<f32>) -> TextLayout {
        let mut out = TextLayout { glyphs: Vec::new(), lines: Vec::new(), size: Size::ZERO, synth_bold: false, font_size: s.size };
        let Some((primary, synth)) = self.primary(s) else {
            out.size = Size::new(0.0, s.size * s.line_height);
            return out;
        };
        out.synth_bold = synth;
        let (ascent, natural) = {
            let f = self.face(primary);
            let v = f.vmetrics;
            let k = s.size / f.units_per_em;
            (v.ascent * k, (v.ascent - v.descent + v.line_gap) * k)
        };
        let line_h = natural * s.line_height;
        // Center the font's natural box within the line box.
        let lead = (line_h - natural) * 0.5;
        let embolden = if synth { s.size / 24.0 } else { 0.0 };
        let max_w = max_width.unwrap_or(f32::INFINITY).max(0.0);

        let mut line_start = 0usize; // glyph index where the current line starts
        let mut line_text_start = 0usize;
        let mut x = 0.0f32;
        let mut prev: Option<(FaceId, u16)> = None;
        // Last break opportunity on this line: (glyph index after the space, byte index).
        let mut brk: Option<(usize, usize)> = None;
        let finish = |out: &mut TextLayout, start: usize, end: usize, text_start: usize, text_end: usize| {
            let y = out.lines.len() as f32 * line_h;
            // Width ignores trailing spaces.
            let mut w = 0.0f32;
            for g in out.glyphs[start..end].iter().rev() {
                if !g.space {
                    w = g.x + g.advance;
                    break;
                }
            }
            out.lines.push(Line { glyphs: start..end, text: text_start..text_end, y, baseline: y + lead + ascent, height: line_h, width: w, x_offset: 0.0 });
        };
        for (bi, c) in text.char_indices() {
            if c == '\n' {
                let n = out.glyphs.len();
                finish(&mut out, line_start, n, line_text_start, bi);
                line_start = n;
                line_text_start = bi + 1;
                x = 0.0;
                prev = None;
                brk = None;
                continue;
            }
            let c2 = if c == '\t' { ' ' } else { c };
            let (face, gid) = self.face_for(primary, c2);
            let font = self.face(face);
            let k = s.size / font.units_per_em;
            let mut adv = font.advance(gid) * k + embolden;
            if c == '\t' {
                adv *= 4.0;
            }
            if let Some((pf, pg)) = prev {
                if pf == face {
                    x += font.kerning(pg, gid) * k;
                }
            }
            let space = c2 == ' ';
            if !space && x + adv > max_w && out.glyphs.len() > line_start {
                // Wrap: at the last space if there is one, else before this char.
                let (cut, cut_byte) = brk.unwrap_or((out.glyphs.len(), bi));
                finish(&mut out, line_start, cut, line_text_start, cut_byte);
                line_start = cut;
                line_text_start = cut_byte;
                let shift = out.glyphs.get(cut).map(|g| g.x).unwrap_or(x);
                for g in &mut out.glyphs[cut..] {
                    g.x -= shift;
                }
                x -= shift;
                brk = None;
            }
            out.glyphs.push(Glyph { face, id: gid, x, advance: adv, byte: bi, space });
            x += adv;
            prev = Some((face, gid));
            if space {
                brk = Some((out.glyphs.len(), bi + c.len_utf8()));
            }
        }
        let n = out.glyphs.len();
        finish(&mut out, line_start, n, line_text_start, text.len());
        let width = out.lines.iter().map(|l| l.width).fold(0.0, f32::max);
        out.size = Size::new(width, out.lines.len() as f32 * line_h);
        if s.align != TextAlign::Start {
            let box_w = if max_w.is_finite() { max_w } else { width };
            for li in 0..out.lines.len() {
                let l = &out.lines[li];
                let dx = match s.align {
                    TextAlign::Center => (box_w - l.width) * 0.5,
                    _ => box_w - l.width,
                };
                let r = l.glyphs.clone();
                for g in &mut out.glyphs[r] {
                    g.x += dx;
                }
                out.lines[li].x_offset = dx;
            }
        }
        out
    }

    /// Measure without keeping glyphs.
    pub fn measure(&mut self, text: &str, s: &TextStyle, max_width: Option<f32>) -> Size {
        self.layout(text, s, max_width).size
    }
}

/// One positioned glyph, in logical pixels relative to its line start.
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub face: FaceId,
    pub id: u16,
    pub x: f32,
    pub advance: f32,
    /// Byte offset of the source character.
    pub byte: usize,
    pub space: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub glyphs: std::ops::Range<usize>,
    pub text: std::ops::Range<usize>,
    /// Top of the line box.
    pub y: f32,
    pub baseline: f32,
    pub height: f32,
    pub width: f32,
    pub x_offset: f32,
}

/// Result of [`Fonts::layout`].
#[derive(Clone, Debug, Default)]
pub struct TextLayout {
    pub glyphs: Vec<Glyph>,
    pub lines: Vec<Line>,
    pub size: Size,
    pub synth_bold: bool,
    pub font_size: f32,
}

impl TextLayout {
    /// Byte index of the caret position closest to `p` (layout space).
    pub fn hit_test(&self, p: Point, text_len: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let li = self.lines.iter().position(|l| p.y < l.y + l.height).unwrap_or(self.lines.len() - 1);
        let line = &self.lines[li];
        for g in &self.glyphs[line.glyphs.clone()] {
            if p.x < g.x + g.advance * 0.5 {
                return g.byte;
            }
        }
        // After the last glyph: end of this line's text (before a wrap space).
        if li + 1 < self.lines.len() {
            line.text.end.min(text_len)
        } else {
            text_len
        }
    }

    /// Caret position (x, line index) for a byte index.
    pub fn caret(&self, byte: usize) -> (f32, usize) {
        for (li, line) in self.lines.iter().enumerate() {
            let last = li + 1 == self.lines.len();
            if byte < line.text.end || last || (byte == line.text.end && self.lines[li + 1].text.start > byte) {
                for g in &self.glyphs[line.glyphs.clone()] {
                    if g.byte >= byte {
                        return (g.x, li);
                    }
                }
                let end = self.glyphs[line.glyphs.clone()].last().map(|g| g.x + g.advance).unwrap_or(line.x_offset);
                return (end, li);
            }
        }
        (0.0, 0)
    }
}

/// A rasterized glyph mask with its offset from the pen position.
pub struct GlyphImage {
    pub mask: Vec<u8>,
    pub w: i32,
    pub h: i32,
    pub left: i32,
    pub top: i32,
}

/// Rasterized glyphs keyed by face, glyph, pixel size, subpixel offset and
/// synthetic bold. Bounded: cleared when it grows past a limit.
#[derive(Default)]
pub struct GlyphCache {
    map: HashMap<(FaceId, u16, u32, u8, bool), GlyphImage>,
    acc: Vec<f32>,
    polys: Vec<Vec<Point>>,
    bytes: usize,
}

const GLYPH_CACHE_BYTES: usize = 4 << 20;
/// Horizontal subpixel positions per pixel.
pub const SUBPIXEL_STEPS: f32 = 4.0;

impl GlyphCache {
    pub fn get(&mut self, fonts: &Fonts, face: FaceId, id: u16, px: f32, sub: u8, bold: bool) -> &GlyphImage {
        let key = (face, id, (px * 16.0).round() as u32, sub, bold);
        if !self.map.contains_key(&key) {
            if self.bytes > GLYPH_CACHE_BYTES {
                self.map.clear();
                self.bytes = 0;
            }
            let img = self.rasterize(fonts.face(face), id, px, sub as f32 / SUBPIXEL_STEPS, bold);
            self.bytes += img.mask.len() + 64;
            self.map.insert(key, img);
        }
        &self.map[&key]
    }

    fn rasterize(&mut self, font: &Font, id: u16, px: f32, dx: f32, bold: bool) -> GlyphImage {
        let empty = GlyphImage { mask: Vec::new(), w: 0, h: 0, left: 0, top: 0 };
        let Some(path) = font.outline(id) else { return empty };
        let k = px / font.units_per_em;
        self.polys.clear();
        path.flatten(k, Point::new(dx, 0.0), 0.15, &mut self.polys);
        // Font space is y-up; flip to screen space.
        for poly in &mut self.polys {
            for p in poly.iter_mut() {
                p.y = -p.y;
            }
        }
        if bold {
            let shift = (px / 24.0).max(0.5);
            let copies: Vec<Vec<Point>> = self.polys.iter().map(|poly| poly.iter().map(|p| Point::new(p.x + shift, p.y)).collect()).collect();
            self.polys.extend(copies);
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in self.polys.iter().flatten() {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        if x0 > x1 {
            return empty;
        }
        let (left, top) = (x0.floor() as i32, y0.floor() as i32);
        let w = (x1.ceil() as i32 - left).clamp(1, 2048);
        let h = (y1.ceil() as i32 - top).clamp(1, 2048);
        for p in self.polys.iter_mut().flatten() {
            p.x -= left as f32;
            p.y -= top as f32;
        }
        let mask = rasterize_mask(&self.polys, w as usize, h as usize, &mut self.acc);
        GlyphImage { mask, w, h, left, top }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<Fonts> {
        let f = Fonts::system();
        f.has_fonts().then_some(f)
    }

    #[test]
    fn layout_wraps_at_spaces() {
        let Some(mut f) = fonts() else { return };
        let s = TextStyle::default();
        let one = f.layout("hello world again", &s, None);
        assert_eq!(one.lines.len(), 1);
        let wrapped = f.layout("hello world again", &s, Some(one.size.w * 0.6));
        assert!(wrapped.lines.len() >= 2);
        assert!(wrapped.size.w <= one.size.w * 0.6 + 0.01);
        // Each wrapped line starts at x = 0.
        for l in &wrapped.lines {
            assert!(wrapped.glyphs[l.glyphs.start].x.abs() < 0.01);
        }
    }

    #[test]
    fn newline_and_hit_test() {
        let Some(mut f) = fonts() else { return };
        let s = TextStyle::default();
        let t = "ab\ncd";
        let l = f.layout(t, &s, None);
        assert_eq!(l.lines.len(), 2);
        assert_eq!(l.hit_test(Point::new(-5.0, 0.0), t.len()), 0);
        assert_eq!(l.hit_test(Point::new(1000.0, 0.0), t.len()), 2);
        let y2 = l.lines[1].y + 1.0;
        assert_eq!(l.hit_test(Point::new(1000.0, y2), t.len()), 5);
        assert_eq!(l.caret(3).1, 1);
    }

    #[test]
    fn glyph_rasterizes() {
        let Some(mut f) = fonts() else { return };
        let s = TextStyle::default();
        let l = f.layout("A", &s, None);
        let g = l.glyphs[0];
        let mut cache = GlyphCache::default();
        let img = cache.get(&f, g.face, g.id, 32.0, 0, false);
        assert!(img.w > 10 && img.h > 10);
        assert!(img.mask.contains(&255));
    }
}
