//! Fonts, text layout and glyph rasterization.

pub mod bidi;
mod bitmap;
mod cff;
mod colr;
mod indic;
mod layout;
pub(crate) mod ot;
pub mod segment;
pub mod shape;
pub mod ttf;
pub mod unicode;
pub(crate) mod unicode_data;
mod var;

use crate::geom::Point;
use crate::render::raster::rasterize_mask;
pub use layout::{Cell, Glyph, Line, TextLayout};
use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};
pub use ttf::{Font, FontError};
use unicode::Script;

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
    /// Every font file found: lowercase file name → path.
    index: HashMap<String, PathBuf>,
    /// Faces loaded from files, so a file is loaded once.
    loaded: HashMap<PathBuf, FaceId>,
    /// Faces found for a script, tried before the general fallbacks.
    script_faces: HashMap<Script, Vec<FaceId>>,
    /// Colour emoji faces, found on first use.
    emoji: Option<Vec<FaceId>>,
    /// Recent layouts of short texts; widgets lay out the same text on
    /// every layout pass.
    layouts: HashMap<layout::Key, TextLayout>,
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

/// Colour emoji fonts: Fedora, Debian and Ubuntu, Windows, macOS, then
/// others.
const EMOJI_FONTS: &[&str] = &["Noto-COLRv1.ttf", "NotoColorEmoji.ttf", "seguiemj.ttf", "Apple Color Emoji.ttc", "TwemojiMozilla.ttf", "Twemoji.ttf"];

const FALLBACK: &[&str] = &[
    "NotoSans-Regular.ttf",
    "DejaVuSans.ttf",
    "NotoSansSymbols2-Regular.ttf",
    "NotoSansSymbols-Regular.ttf",
    "NotoSansMath-Regular.ttf",
    "NotoEmoji-Regular.ttf",
    "Symbola.ttf",
    "FreeSans.ttf",
    "seguisym.ttf",
];

/// Files known to cover a script on Windows, macOS or Linux, tried after
/// the files named for the script (Noto Sans Arabic for Arabic and so on).
const SCRIPT_FONTS: &[(&[u8; 4], &[&str])] = &[
    (b"Arab", &["segoeui.ttf", "GeezaPro.ttc", "DejaVuSans.ttf"]),
    (b"Hebr", &["segoeui.ttf", "ArialHB.ttc", "DejaVuSans.ttf"]),
    (b"Syrc", &["estre.ttf"]),
    (b"Thaa", &["mvboli.ttf"]),
    (b"Deva", &["Nirmala.ttf", "Kohinoor.ttc"]),
    (b"Beng", &["Nirmala.ttf", "KohinoorBangla.ttc"]),
    (b"Guru", &["Nirmala.ttf"]),
    (b"Gujr", &["Nirmala.ttf", "KohinoorGujarati.ttc"]),
    (b"Orya", &["Nirmala.ttf"]),
    (b"Taml", &["Nirmala.ttf"]),
    (b"Telu", &["Nirmala.ttf", "KohinoorTelugu.ttc"]),
    (b"Knda", &["Nirmala.ttf"]),
    (b"Mlym", &["Nirmala.ttf"]),
    (b"Sinh", &["Nirmala.ttf"]),
    (b"Thai", &["LeelawUI.ttf", "tahoma.ttf", "Thonburi.ttc"]),
    (b"Laoo", &["LeelawUI.ttf"]),
    (b"Khmr", &["LeelawUI.ttf"]),
    (b"Mymr", &["mmrtext.ttf"]),
    (b"Ethi", &["ebrima.ttf"]),
    (b"Tibt", &["himalaya.ttf"]),
    (b"Grek", &["DejaVuSans.ttf", "segoeui.ttf"]),
    (b"Cyrl", &["DejaVuSans.ttf", "segoeui.ttf"]),
    (b"Armn", &["DejaVuSans.ttf", "segoeui.ttf"]),
    (b"Geor", &["DejaVuSans.ttf", "segoeui.ttf"]),
    (b"Hani", &["NotoSansCJK-VF.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJKsc-Regular.otf", "DroidSansFallbackFull.ttf", "DroidSansFallback.ttf", "wqy-microhei.ttc", "wqy-zenhei.ttc", "msyh.ttc", "msgothic.ttc", "simsun.ttc", "PingFang.ttc"]),
    (b"Hira", &["NotoSansCJK-VF.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJKjp-Regular.otf", "DroidSansFallbackFull.ttf", "DroidSansFallback.ttf", "wqy-microhei.ttc", "msgothic.ttc", "YuGothR.ttc", "PingFang.ttc"]),
    (b"Kana", &["NotoSansCJK-VF.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJKjp-Regular.otf", "DroidSansFallbackFull.ttf", "DroidSansFallback.ttf", "wqy-microhei.ttc", "msgothic.ttc", "YuGothR.ttc", "PingFang.ttc"]),
    (b"Bopo", &["NotoSansCJK-VF.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJKtc-Regular.otf", "DroidSansFallbackFull.ttf", "msjh.ttc", "PingFang.ttc"]),
    (b"Hang", &["NotoSansCJK-VF.ttc", "NotoSansCJK-Regular.ttc", "NotoSansCJKkr-Regular.otf", "DroidSansFallbackFull.ttf", "wqy-microhei.ttc", "malgun.ttf", "AppleSDGothicNeo.ttc"]),
];

/// How well a font file name suits a script (lower is better): Noto Sans,
/// then Noto Serif, then other Noto families, then any name with the
/// script's name as a word (`lohit-devanagari.ttf`). Bold, italic and
/// other styles are skipped.
fn name_rank(file: &str, script: &str) -> Option<u8> {
    let stem = file.rsplit_once('.').map_or(file, |s| s.0);
    if ["bold", "italic", "light", "thin", "black", "medium", "condensed", "extra", "semi"].iter().any(|s| stem.contains(s)) {
        return None;
    }
    let tail_ok = |rest: &str| rest.is_empty() || rest.starts_with(['-', '[', '_']) || rest.starts_with("ui");
    for (rank, prefix) in [(0, "notosans"), (1, "notoserif")] {
        if let Some(rest) = stem.strip_prefix(prefix).and_then(|r| r.strip_prefix(script)) {
            return tail_ok(rest).then_some(rank);
        }
    }
    if stem.starts_with("noto") {
        if let Some(at) = stem.find(script) {
            if tail_ok(&stem[at + script.len()..]) {
                return Some(2);
            }
        }
    }
    let words: Vec<&str> = stem.split(['-', '_', '[']).collect();
    words.contains(&script).then_some(3)
}

/// File names to try for each face (regular, medium, semibold, bold) of
/// the family `name`: "Noto Sans" gives NotoSans-Regular.ttf, .otf, and so on.
fn family_files(name: &str) -> [Vec<String>; 4] {
    let stem: String = name.chars().filter(|c| !c.is_whitespace()).collect();
    ["Regular", "Medium", "SemiBold", "Bold"].map(|style| ["ttf", "otf"].iter().map(|ext| format!("{stem}-{style}.{ext}")).collect())
}

fn font_dirs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Ok(extra) = std::env::var("WISP_FONT_DIR") {
        v.push(extra.into());
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        v.push(h.join(".local/share/fonts"));
        v.push(h.join(".fonts"));
        v.push(h.join("Library/Fonts"));
    }
    v.push("/usr/share/fonts".into());
    v.push("/usr/local/share/fonts".into());
    v.push("/System/Library/Fonts".into());
    v.push("/Library/Fonts".into());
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
                if lower.ends_with(".ttf") || lower.ends_with(".ttc") || lower.ends_with(".otf") || lower.ends_with(".otc") {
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
        Fonts {
            faces: Vec::new(),
            families: vec![Family::default(), Family::default()],
            fallback: Vec::new(),
            pending_fallback: Vec::new(),
            index: HashMap::new(),
            loaded: HashMap::new(),
            script_faces: HashMap::new(),
            emoji: None,
            layouts: HashMap::new(),
        }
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
        // A family named in the environment ("Noto Sans") comes before the
        // built-in lists: its files are found by name, NotoSans-Regular.ttf
        // and so on.
        for (fam, var) in [(0usize, "WISP_FONT_FAMILY"), (1, "WISP_MONO_FAMILY")] {
            if let Ok(name) = std::env::var(var) {
                let faces = family_files(&name).map(|face| face.iter().find_map(|n| load(&mut f, n)));
                if faces[0].is_some() {
                    f.families[fam].faces = faces;
                }
            }
        }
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
        f.index = index;
        f
    }

    /// Load a font file (the first face of a collection). Loading the same
    /// path again returns the same face.
    pub fn load_file(&mut self, path: &FsPath) -> Result<FaceId, Box<dyn std::error::Error>> {
        if let Some(&id) = self.loaded.get(path) {
            return Ok(id);
        }
        let bytes = std::fs::read(path)?;
        let id = self.add_face(Font::from_bytes(bytes, 0)?);
        self.loaded.insert(path.to_path_buf(), id);
        Ok(id)
    }

    pub fn add_face(&mut self, font: Font) -> FaceId {
        self.faces.push(font);
        self.layouts.clear();
        (self.faces.len() - 1) as FaceId
    }

    /// Add a face to the end of the fallback chain, for characters the
    /// chosen family lacks.
    pub fn add_fallback(&mut self, font: Font) -> FaceId {
        let id = self.add_face(font);
        self.fallback.push(id);
        id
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
            self.layouts.clear();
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

    /// Faces to try for a character of `script` that the primary face
    /// lacks: faces for the script, then the general chain, loading general
    /// fallbacks only until one has `c`.
    fn fallback_faces(&mut self, script: Script, c: char) -> Vec<FaceId> {
        let mut v = self.faces_for_script(script);
        for &f in &self.fallback {
            if !v.contains(&f) {
                v.push(f);
            }
        }
        while !v.iter().any(|&f| self.faces[f as usize].glyph_index(c).is_some()) && !self.pending_fallback.is_empty() {
            let p = self.pending_fallback.remove(0);
            if let Ok(id) = self.load_file(&p) {
                if !self.fallback.contains(&id) {
                    self.fallback.push(id);
                }
                if !v.contains(&id) {
                    v.push(id);
                }
            }
        }
        v
    }

    /// The colour emoji faces installed, loaded on first use.
    fn emoji_faces(&mut self) -> Vec<FaceId> {
        if let Some(v) = &self.emoji {
            return v.clone();
        }
        let paths: Vec<PathBuf> = EMOJI_FONTS.iter().filter_map(|f| self.index.get(&f.to_ascii_lowercase()).cloned()).collect();
        let faces: Vec<FaceId> = paths.iter().filter_map(|p| self.load_file(p).ok()).collect();
        self.emoji = Some(faces.clone());
        faces
    }

    /// Faces for a script, found by file name once and then remembered.
    fn faces_for_script(&mut self, script: Script) -> Vec<FaceId> {
        if let Some(v) = self.script_faces.get(&script) {
            return v.clone();
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        let name = script.name().replace('_', "").to_ascii_lowercase();
        if script.is_real() && script != Script::LATIN && name.len() >= 3 {
            let mut named: Vec<(u8, usize, &PathBuf)> = self.index.iter().filter_map(|(file, path)| Some((name_rank(file, &name)?, file.len(), path))).collect();
            named.sort();
            paths.extend(named.iter().take(3).map(|n| n.2.clone()));
        }
        if let Some((_, files)) = SCRIPT_FONTS.iter().find(|(iso, _)| **iso == script.iso()) {
            for f in *files {
                if let Some(p) = self.index.get(&f.to_ascii_lowercase()) {
                    if !paths.contains(p) {
                        paths.push(p.clone());
                    }
                }
            }
        }
        let faces: Vec<FaceId> = paths.iter().filter_map(|p| self.load_file(p).ok()).collect();
        self.script_faces.insert(script, faces.clone());
        faces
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
}

/// A rasterized glyph mask with its offset from the pen position.
pub struct GlyphImage {
    /// Coverage, for outline glyphs (drawn in the text colour).
    pub mask: Vec<u8>,
    /// Premultiplied ARGB pixels, for colour glyphs (empty otherwise).
    pub color: Vec<u32>,
    pub w: i32,
    pub h: i32,
    pub left: i32,
    pub top: i32,
}

/// Rasterized glyphs keyed by face, glyph, pixel size, subpixel offset,
/// synthetic bold and (for fonts with colour glyphs) the text colour.
/// Bounded: cleared when it grows past a limit.
#[derive(Default)]
pub struct GlyphCache {
    map: HashMap<(FaceId, u16, u32, u8, bool, u32), GlyphImage>,
    acc: Vec<f32>,
    polys: Vec<Vec<Point>>,
    bytes: usize,
}

const GLYPH_CACHE_BYTES: usize = 4 << 20;
/// Horizontal subpixel positions per pixel.
pub const SUBPIXEL_STEPS: f32 = 4.0;

impl GlyphCache {
    /// The glyph's image. Colour glyphs are drawn opaque: `color` only
    /// fills the parts of them that use the text colour.
    #[allow(clippy::too_many_arguments)]
    pub fn get(&mut self, fonts: &Fonts, face: FaceId, id: u16, px: f32, sub: u8, bold: bool, color: crate::Color) -> &GlyphImage {
        let font = fonts.face(face);
        let fg = crate::Color { a: 255, ..color };
        let key = (face, id, (px * 16.0).round() as u32, sub, bold, if font.has_color() { fg.premul() } else { 0 });
        if !self.map.contains_key(&key) {
            if self.bytes > GLYPH_CACHE_BYTES {
                self.map.clear();
                self.bytes = 0;
            }
            let dx = sub as f32 / SUBPIXEL_STEPS;
            let img = match font.color_image(id, px, dx, fg) {
                Some(img) => img,
                None => self.rasterize(font, id, px, dx, bold),
            };
            self.bytes += img.mask.len() + img.color.len() * 4 + 64;
            self.map.insert(key, img);
        }
        &self.map[&key]
    }

    fn rasterize(&mut self, font: &Font, id: u16, px: f32, dx: f32, bold: bool) -> GlyphImage {
        let empty = GlyphImage { mask: Vec::new(), color: Vec::new(), w: 0, h: 0, left: 0, top: 0 };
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
        GlyphImage { mask, color: Vec::new(), w, h, left, top }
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
    fn a_family_name_becomes_its_file_names() {
        let f = family_files("Noto Sans");
        assert_eq!(f[0], ["NotoSans-Regular.ttf", "NotoSans-Regular.otf"]);
        assert_eq!(f[3][0], "NotoSans-Bold.ttf");
        assert_eq!(family_files("Hack")[2][1], "Hack-SemiBold.otf");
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
        let img = cache.get(&f, g.face, g.id, 32.0, 0, false, crate::Color::BLACK);
        assert!(img.w > 10 && img.h > 10);
        assert!(img.mask.contains(&255));
    }
}
