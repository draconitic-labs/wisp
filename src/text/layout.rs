//! Text layout. Each paragraph gets bidi levels (UAX #9), a script per
//! character and a font per grapheme; runs of equal level, script and font
//! are shaped; lines break at UAX #14 opportunities; each line is reordered
//! for display (rules L1 and L2). The result keeps one cell per grapheme,
//! which the caret, hit testing and selection work from.

use super::shape::{self, ShapedGlyph};
use super::unicode::{self, BidiClass, Script};
use super::{FaceId, FamilyId, Fonts, TextAlign, TextStyle, Weight, bidi, segment};
use crate::geom::{Point, Rect, Size};
use std::ops::Range;

/// One positioned glyph, in logical pixels. `x` is the pen position from
/// the layout's left edge; the glyph is drawn at `offset` from the pen
/// and the line's baseline (y down).
#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub face: FaceId,
    pub id: u16,
    pub x: f32,
    pub offset: Point,
    pub advance: f32,
    /// Byte offset of the first character of the glyph's cluster.
    pub byte: usize,
    /// Nothing to draw: white space or an invisible character.
    pub space: bool,
}

/// One grapheme on a line, in visual order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    /// Bytes of the grapheme.
    pub start: usize,
    pub end: usize,
    /// Left edge, from the layout's left edge.
    pub x: f32,
    pub width: f32,
    pub rtl: bool,
}

impl Cell {
    /// The byte offsets at the cell's left and right edges.
    pub fn edges(&self) -> (usize, usize) {
        if self.rtl { (self.end, self.start) } else { (self.start, self.end) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub glyphs: Range<usize>,
    pub cells: Range<usize>,
    pub text: Range<usize>,
    /// Top of the line box.
    pub y: f32,
    pub baseline: f32,
    pub height: f32,
    /// Width without trailing white space.
    pub width: f32,
    /// How far alignment moved the line.
    pub x_offset: f32,
    /// The paragraph runs right to left.
    pub rtl: bool,
}

/// Result of [`Fonts::layout`].
#[derive(Clone, Debug, Default)]
pub struct TextLayout {
    /// In visual order within each line.
    pub glyphs: Vec<Glyph>,
    /// In visual order within each line.
    pub cells: Vec<Cell>,
    pub lines: Vec<Line>,
    pub size: Size,
    pub synth_bold: bool,
    pub font_size: f32,
}

/// What a layout depends on, for the cache of recent layouts.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    text: String,
    family: FamilyId,
    weight: Weight,
    align: TextAlign,
    size: u32,
    line_height: u32,
    max_width: Option<u32>,
}

/// Longest text whose layout is cached.
const CACHE_TEXT: usize = 512;
/// Layouts kept before the cache starts over.
const CACHE_ENTRIES: usize = 1024;

/// Settings shared by every paragraph of one layout.
struct Cx<'a> {
    style: &'a TextStyle,
    primary: FaceId,
    embolden: f32,
    max_w: f32,
}

/// One paragraph's characters and what layout derives from them, indexed
/// by character.
struct Para {
    /// (byte offset in the whole text, character)
    chars: Vec<(usize, char)>,
    end: usize,
    classes: Vec<BidiClass>,
    levels: Vec<u8>,
    base: u8,
    scripts: Vec<Script>,
    faces: Vec<FaceId>,
}

impl Para {
    fn byte(&self, i: usize) -> usize {
        self.chars.get(i).map_or(self.end, |c| c.0)
    }
}

/// Characters shaped together: same level, script and font.
struct Run {
    chars: Range<usize>,
    level: u8,
    script: Script,
    face: FaceId,
}

fn runs(p: &Para, chars: Range<usize>, levels: &[u8]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for i in chars.clone() {
        let (level, script, face) = (levels[i - chars.start], p.scripts[i], p.faces[i]);
        match out.last_mut() {
            Some(r) if r.level == level && r.script == script && r.face == face => r.chars.end = i + 1,
            _ => out.push(Run { chars: i..i + 1, level, script, face }),
        }
    }
    out
}

/// A script for every character: Common and Inherited characters take the
/// script of the text before them (or, at the start, after them), and a
/// closing bracket takes the script of its opening bracket.
fn resolve_scripts(chars: &[(usize, char)]) -> Vec<Script> {
    let raw: Vec<Script> = chars.iter().map(|&(_, c)| Script::of(c)).collect();
    let mut cur = raw.iter().copied().find(|s| s.is_real()).unwrap_or(Script::COMMON);
    let mut open: Vec<(u32, Script)> = Vec::new();
    let mut out = Vec::with_capacity(chars.len());
    for (&(_, c), &s) in chars.iter().zip(&raw) {
        if s.is_real() {
            cur = s;
            out.push(s);
            continue;
        }
        match bidi::bracket_key(c) {
            Some((id, true)) => {
                open.push((id, cur));
                out.push(cur);
            }
            Some((id, false)) => match open.iter().rposition(|o| o.0 == id) {
                Some(k) => {
                    cur = open[k].1;
                    open.truncate(k);
                    out.push(cur);
                }
                None => out.push(cur),
            },
            None => out.push(cur),
        }
    }
    out
}

fn is_variation_selector(c: char) -> bool {
    matches!(c as u32, 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)
}

/// How a grapheme asks to be shown (UTS #51): `Some(true)` as a colour
/// emoji (emoji variation selector, keycap, flag, modifier or ZWJ
/// sequence, or a character with Emoji_Presentation), `Some(false)` as
/// text (text variation selector), `None` when nothing says.
fn emoji_presentation(cluster: &[char]) -> Option<bool> {
    if cluster.contains(&'\u{fe0e}') {
        return Some(false);
    }
    let props = |c: char| unicode::EmojiProps::of(c);
    let regional = |c: char| matches!(c as u32, 0x1f1e6..=0x1f1ff);
    let first = cluster[0];
    let emoji = cluster.contains(&'\u{fe0f}')
        || cluster.contains(&'\u{20e3}')
        || props(first).presentation()
        || (regional(first) && cluster.len() > 1)
        || (props(first).modifier_base() && cluster[1..].iter().any(|&c| props(c).modifier()))
        || (cluster.contains(&'\u{200d}') && cluster.iter().filter(|&&c| props(c).extended_pictographic()).count() > 1);
    emoji.then_some(true)
}

impl Fonts {
    /// Lay out `text`, wrapping at `max_width` (logical px) when given.
    /// Lines end at `\n`.
    pub fn layout(&mut self, text: &str, s: &TextStyle, max_width: Option<f32>) -> TextLayout {
        if text.len() > CACHE_TEXT {
            return self.layout_uncached(text, s, max_width);
        }
        let key = Key { text: text.to_owned(), family: s.family, weight: s.weight, align: s.align, size: s.size.to_bits(), line_height: s.line_height.to_bits(), max_width: max_width.map(f32::to_bits) };
        if let Some(l) = self.layouts.get(&key) {
            return l.clone();
        }
        let l = self.layout_uncached(text, s, max_width);
        if self.layouts.len() >= CACHE_ENTRIES {
            self.layouts.clear();
        }
        self.layouts.insert(key, l.clone());
        l
    }

    fn layout_uncached(&mut self, text: &str, s: &TextStyle, max_width: Option<f32>) -> TextLayout {
        let s = &TextStyle { size: self.text_size(s.size), ..*s };
        let mut out = TextLayout { font_size: s.size, ..Default::default() };
        let Some((primary, synth)) = self.primary(s) else {
            out.size = Size::new(0.0, s.size * s.line_height);
            return out;
        };
        out.synth_bold = synth;
        let cx = Cx { style: s, primary, embolden: if synth { s.size / 24.0 } else { 0.0 }, max_w: max_width.unwrap_or(f32::INFINITY).max(0.0) };
        // For each line, where its visible content starts (trailing spaces of
        // a right-to-left line are on its left).
        let mut lefts = Vec::new();
        let mut y = 0.0;
        let mut start = 0;
        loop {
            let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            self.paragraph(text, start..end, &cx, &mut out, &mut lefts, &mut y);
            if end == text.len() {
                break;
            }
            start = end + 1;
        }
        let width = out.lines.iter().map(|l| l.width).fold(0.0, f32::max);
        out.size = Size::new(width, y);
        let box_w = if cx.max_w.is_finite() { cx.max_w } else { width };
        for (line, left) in out.lines.iter_mut().zip(lefts) {
            let dx = match (s.align, line.rtl) {
                (TextAlign::Start, false) | (TextAlign::End, true) => -left,
                (TextAlign::Start, true) | (TextAlign::End, false) => box_w - line.width - left,
                (TextAlign::Center, _) => (box_w - line.width) * 0.5 - left,
            };
            if dx != 0.0 {
                for g in &mut out.glyphs[line.glyphs.clone()] {
                    g.x += dx;
                }
                for c in &mut out.cells[line.cells.clone()] {
                    c.x += dx;
                }
            }
            line.x_offset = dx;
        }
        out
    }

    /// Measure without keeping glyphs.
    pub fn measure(&mut self, text: &str, s: &TextStyle, max_width: Option<f32>) -> Size {
        self.layout(text, s, max_width).size
    }

    fn paragraph(&mut self, text: &str, range: Range<usize>, cx: &Cx, out: &mut TextLayout, lefts: &mut Vec<f32>, y: &mut f32) {
        let ptext = &text[range.clone()];
        let chars: Vec<(usize, char)> = ptext.char_indices().map(|(i, c)| (range.start + i, c)).collect();
        let (classes, bidi) = bidi::paragraph(ptext, None);
        let scripts = resolve_scripts(&chars);
        let mut p = Para { chars, end: range.end, classes, levels: bidi.levels, base: bidi.base, scripts, faces: Vec::new() };
        p.faces = self.choose_faces(ptext, &p, cx.primary);
        if p.chars.is_empty() {
            self.line(text, &p, 0..0, cx, out, lefts, y);
            return;
        }
        #[allow(clippy::single_range_in_vec_init)]
        let lines = if cx.max_w.is_finite() { self.break_lines(text, ptext, &p, cx) } else { vec![0..p.chars.len()] };
        for l in lines {
            self.line(text, &p, l, cx, out, lefts, y);
        }
    }

    /// The face for each character, chosen per grapheme.
    fn choose_faces(&mut self, ptext: &str, p: &Para, primary: FaceId) -> Vec<FaceId> {
        let mut faces = vec![primary; p.chars.len()];
        let base = p.byte(0).min(p.end);
        let mut ci = 0;
        // The face of the last grapheme of a real script, while the Common
        // graphemes after it stay in that face.
        let mut prev = None;
        for w in segment::grapheme_boundaries(ptext).windows(2) {
            let first = ci;
            while ci < p.chars.len() && p.chars[ci].0 < base + w[1] {
                ci += 1;
            }
            let cluster: Vec<char> = p.chars[first..ci].iter().map(|c| c.1).collect();
            let f = self.cluster_face(primary, prev, &cluster, p.scripts[first]);
            faces[first..ci].fill(f);
            if Script::of(cluster[0]).is_real() {
                prev = Some(f);
            } else if prev != Some(f) {
                prev = None;
            }
        }
        faces
    }

    /// A face for one grapheme: the primary face if it has every character,
    /// else a fallback that does (else one with the first character). A
    /// Common grapheme (space, digit, punctuation) after text of a real
    /// script stays in that text's face when the face has it, so runs hold
    /// together; emoji go to a colour font.
    fn cluster_face(&mut self, primary: FaceId, prev: Option<FaceId>, cluster: &[char], script: Script) -> FaceId {
        let need: Vec<char> = cluster.iter().copied().filter(|&c| !(unicode::is_default_ignorable(c) || c.is_control() || is_variation_selector(c))).collect();
        if need.is_empty() {
            return prev.unwrap_or(primary);
        }
        let covers = |fonts: &Fonts, f: FaceId| need.iter().all(|&c| fonts.face(f).glyph_index(c).is_some());
        let first = |fonts: &Fonts, f: FaceId| fonts.face(f).glyph_index(need[0]).is_some();
        let presentation = emoji_presentation(cluster);
        // Emoji go to a colour font, unless the primary face is one.
        if presentation == Some(true) && !(self.face(primary).has_color() && covers(self, primary)) {
            let faces = self.emoji_faces();
            if let Some(f) = faces.iter().copied().find(|&f| covers(self, f)) {
                return f;
            }
        }
        if let Some(p) = prev {
            if !Script::of(cluster[0]).is_real() && covers(self, p) {
                return p;
            }
        }
        if covers(self, primary) {
            return primary;
        }
        let candidates = self.fallback_faces(script, need[0]);
        if let Some(f) = candidates.iter().copied().find(|&f| covers(self, f)).or_else(|| candidates.iter().copied().find(|&f| first(self, f))) {
            return f;
        }
        // A pictograph that no text font has is better in colour than missing.
        let faces = self.emoji_faces();
        faces.iter().copied().find(|&f| covers(self, f)).or_else(|| faces.iter().copied().find(|&f| first(self, f))).unwrap_or(primary)
    }

    /// Shape a run; glyphs come back in visual order.
    fn shape_run(&self, text: &str, p: &Para, run: &Run) -> Vec<ShapedGlyph> {
        let range = p.byte(run.chars.start)..p.byte(run.chars.end);
        shape::shape(self.face(run.face), text, range, run.script, run.level & 1 == 1)
    }

    /// Where the lines of a paragraph break, as character ranges: greedily,
    /// at the last break opportunity that fits, or before the grapheme that
    /// overflows when a word is wider than the line. Trailing spaces hang.
    fn break_lines(&mut self, text: &str, ptext: &str, p: &Para, cx: &Cx) -> Vec<Range<usize>> {
        let n = p.chars.len();
        let index = |byte: usize| p.chars.partition_point(|c| c.0 < byte);
        // Logical clusters with their widths.
        let mut width = vec![0.0f32; n];
        let mut starts = vec![false; n];
        for run in runs(p, 0..n, &p.levels) {
            let font = self.face(run.face);
            let k = cx.style.size / font.units_per_em;
            for g in self.shape_run(text, p, &run) {
                let i = index(g.cluster as usize);
                starts[i] = true;
                width[i] += self.advance_px(text, g.cluster as usize, &g, k, cx, run.face);
            }
        }
        let mut can_break = vec![false; n];
        for (b, _) in segment::line_breaks(ptext) {
            let i = index(p.byte(0) + b);
            if i < n {
                can_break[i] = true;
            }
        }
        let clusters: Vec<usize> = (0..n).filter(|&i| starts[i]).collect();
        let end_of = |ci: usize| clusters.get(ci + 1).copied().unwrap_or(n);
        let white = |ci: usize| p.chars[clusters[ci]..end_of(ci)].iter().all(|c| c.1.is_whitespace());
        let mut lines = Vec::new();
        let (mut first, mut i, mut w, mut last_break) = (0, 0, 0.0f32, None);
        while i < clusters.len() {
            let ch = clusters[i];
            if i > first && can_break[ch] {
                last_break = Some(i);
            }
            if i > first && !white(i) && w + width[ch] > cx.max_w + 0.001 {
                let cut = last_break.unwrap_or(i);
                lines.push(clusters[first]..clusters[cut]);
                (first, i, w, last_break) = (cut, cut, 0.0, None);
                continue;
            }
            w += width[ch];
            i += 1;
        }
        lines.push(clusters.get(first).copied().unwrap_or(0)..n);
        lines
    }

    /// A glyph's advance in pixels (tabs are four spaces wide).
    fn advance_px(&self, text: &str, cluster: usize, g: &ShapedGlyph, k: f32, cx: &Cx, face: FaceId) -> f32 {
        if text.as_bytes().get(cluster) == Some(&b'\t') {
            let font = self.face(face);
            return font.advance(font.glyph_index(' ').unwrap_or(0)) * k * 4.0;
        }
        // Hinted text advances as in Qt, so it spaces glyphs as KDE apps
        // do: FreeType's linear advance cut to 64ths of a pixel, plus the
        // shaper's adjustment (kerning) scaled as HarfBuzz scales it.
        let advance = if self.hinted(cx.style.size) && g.x_advance != 0 {
            let font = self.face(face);
            let nominal = font.advance(g.id) as i32;
            super::hint::linear_advance(nominal, cx.style.size, font.units_per_em) + super::hint::scaled_adjustment(g.x_advance - nominal, cx.style.size, font.units_per_em)
        } else {
            g.x_advance as f32 * k
        };
        advance + if g.x_advance != 0 { cx.embolden } else { 0.0 }
    }

    /// Lay out one line: levels by rule L1, runs shaped and put in visual
    /// order by rule L2, glyphs and cells placed from x = 0.
    #[allow(clippy::too_many_arguments)]
    fn line(&mut self, text: &str, p: &Para, chars: Range<usize>, cx: &Cx, out: &mut TextLayout, lefts: &mut Vec<f32>, y: &mut f32) {
        let s = cx.style;
        let levels = bidi::line_levels(&p.classes[chars.clone()], &p.levels[chars.clone()], p.base);
        let runs = runs(p, chars.clone(), &levels);
        let order = bidi::visual_order(&runs.iter().map(|r| r.level).collect::<Vec<_>>());
        let (glyph_start, cell_start) = (out.glyphs.len(), out.cells.len());
        let mut pen = 0.0f32;
        for &ri in &order {
            let run = &runs[ri];
            let rtl = run.level & 1 == 1;
            let font = self.face(run.face);
            let k = s.size / font.units_per_em;
            let glyphs = self.shape_run(text, p, run);
            let run_end = p.byte(run.chars.end);
            let mut starts: Vec<usize> = glyphs.iter().map(|g| g.cluster as usize).collect();
            starts.sort_unstable();
            starts.dedup();
            let mut gi = 0;
            while gi < glyphs.len() {
                let cluster = glyphs[gi].cluster as usize;
                let x0 = pen;
                while gi < glyphs.len() && glyphs[gi].cluster as usize == cluster {
                    let g = &glyphs[gi];
                    let c = text[cluster..].chars().next().unwrap_or(' ');
                    let advance = self.advance_px(text, cluster, g, k, cx, run.face);
                    let id = if c == '\t' { font.glyph_index(' ').unwrap_or(0) } else { g.id };
                    let space = g.hidden || c.is_whitespace();
                    out.glyphs.push(Glyph { face: run.face, id, x: pen, offset: Point::new(g.x_offset as f32 * k, -(g.y_offset as f32) * k), advance, byte: cluster, space });
                    pen += advance;
                    gi += 1;
                }
                // The cluster's graphemes share its width (a ligature may
                // cover several), in reading order.
                let end = starts.iter().copied().find(|&b| b > cluster).unwrap_or(run_end);
                let bounds = segment::grapheme_boundaries(&text[cluster..end]);
                let parts = bounds.len().saturating_sub(1).max(1);
                let w = (pen - x0) / parts as f32;
                let mut cells: Vec<Cell> = bounds.windows(2).enumerate().map(|(j, b)| Cell { start: cluster + b[0], end: cluster + b[1], x: x0 + j as f32 * w, width: w, rtl }).collect();
                if rtl {
                    let n = cells.len();
                    for (j, c) in cells.iter_mut().enumerate() {
                        c.x = x0 + (n - 1 - j) as f32 * w;
                    }
                    cells.reverse();
                }
                out.cells.extend(cells);
            }
        }
        // Trailing white space hangs; it sits at the paragraph's end side.
        let text_range = p.byte(chars.start)..p.byte(chars.end);
        let content_end = p.chars[chars.clone()].iter().rposition(|c| !c.1.is_whitespace()).map_or(chars.start, |i| chars.start + i + 1);
        let hang_from = p.byte(content_end);
        let hang: f32 = out.cells[cell_start..].iter().filter(|c| c.start >= hang_from).map(|c| c.width).sum();
        let rtl = p.base & 1 == 1;
        lefts.push(if rtl { hang } else { 0.0 });
        // The line box fits every face on the line.
        let metrics = |f: FaceId| {
            let font = self.face(f);
            let k = s.size / font.units_per_em;
            (font.vmetrics.ascent * k, -font.vmetrics.descent * k, font.vmetrics.line_gap * k)
        };
        let (mut ascent, mut descent, gap) = metrics(cx.primary);
        for run in &runs {
            let (a, d, _) = metrics(run.face);
            ascent = ascent.max(a);
            descent = descent.max(d);
        }
        let natural = ascent + descent + gap;
        let height = natural * s.line_height;
        let lead = (height - natural) * 0.5;
        out.lines.push(Line {
            glyphs: glyph_start..out.glyphs.len(),
            cells: cell_start..out.cells.len(),
            text: text_range,
            y: *y,
            baseline: *y + lead + ascent,
            height,
            width: pen - hang,
            x_offset: 0.0,
            rtl,
        });
        *y += height;
    }
}

impl TextLayout {
    /// The line a byte offset is on. At a wrap the offset belongs to the
    /// line it starts; at a newline, to the line it ends.
    fn line_of(&self, byte: usize) -> usize {
        let n = self.lines.len();
        (0..n)
            .find(|&li| {
                let l = &self.lines[li];
                byte < l.text.end || li + 1 == n || (byte == l.text.end && self.lines[li + 1].text.start > byte)
            })
            .unwrap_or(0)
    }

    fn line_cells(&self, li: usize) -> &[Cell] {
        &self.cells[self.lines[li].cells.clone()]
    }

    /// Caret position (x, line index) for a byte offset: the leading edge of
    /// the grapheme that starts there, else the trailing edge of the one
    /// that ends there.
    pub fn caret(&self, byte: usize) -> (f32, usize) {
        if self.lines.is_empty() {
            return (0.0, 0);
        }
        let li = self.line_of(byte);
        let line = &self.lines[li];
        let cells = self.line_cells(li);
        if let Some(c) = cells.iter().find(|c| c.start == byte) {
            return (if c.rtl { c.x + c.width } else { c.x }, li);
        }
        if let Some(c) = cells.iter().find(|c| c.end == byte) {
            return (if c.rtl { c.x } else { c.x + c.width }, li);
        }
        if let Some(c) = cells.iter().find(|c| c.start < byte && byte < c.end) {
            return (if c.rtl { c.x + c.width } else { c.x }, li);
        }
        (line.x_offset, li)
    }

    /// Byte offset of the caret position closest to `p` (layout space).
    pub fn hit_test(&self, p: Point, text_len: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let li = self.lines.iter().position(|l| p.y < l.y + l.height).unwrap_or(self.lines.len() - 1);
        let cells = self.line_cells(li);
        let (Some(first), Some(last)) = (cells.first(), cells.last()) else { return self.lines[li].text.start.min(text_len) };
        let hit = if p.x < first.x {
            first.edges().0
        } else {
            match cells.iter().find(|c| p.x < c.x + c.width) {
                Some(c) => {
                    let (left, right) = c.edges();
                    if p.x < c.x + c.width * 0.5 { left } else { right }
                }
                None => last.edges().1,
            }
        };
        hit.min(text_len)
    }

    /// Rectangles covering the text in `a..b`, in layout space: on each line,
    /// one per visually contiguous stretch.
    pub fn selection_rects(&self, a: usize, b: usize) -> Vec<Rect> {
        let mut out = Vec::new();
        if a >= b {
            return out;
        }
        for (li, line) in self.lines.iter().enumerate() {
            let mut spans: Vec<(f32, f32)> = Vec::new();
            for c in self.line_cells(li) {
                if c.start < b && c.end > a {
                    match spans.last_mut() {
                        Some(s) if (s.1 - c.x).abs() < 0.5 => s.1 = c.x + c.width,
                        _ => spans.push((c.x, c.x + c.width)),
                    }
                }
            }
            // A selected newline shows as a sliver at the line's end.
            let newline = li + 1 < self.lines.len() && self.lines[li + 1].text.start > line.text.end;
            if newline && a <= line.text.end && b > line.text.end {
                let cells = self.line_cells(li);
                let x = if line.rtl { cells.iter().map(|c| c.x).fold(line.x_offset + line.width, f32::min) - 4.0 } else { cells.iter().map(|c| c.x + c.width).fold(line.x_offset, f32::max) };
                spans.push((x, x + 4.0));
            }
            out.extend(spans.into_iter().map(|(x0, x1)| Rect::new(x0, line.y, (x1 - x0).max(1.0), line.height)));
        }
        out
    }

    /// The caret position one grapheme to the left or right of `byte` on
    /// screen, or `None` at the line's edge. Where runs of opposite
    /// direction meet, one screen position has two offsets; the one whose
    /// caret shows there is chosen.
    pub fn move_visual(&self, byte: usize, right: bool) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        let (x, li) = self.caret(byte);
        let cells = self.line_cells(li);
        let (target, candidates) = if right {
            let i = cells.iter().position(|c| c.width > 0.0 && near(c.x, x))?;
            let c = cells[i];
            let mut v = vec![c.edges().1];
            v.extend(cells[i + 1..].iter().find(|n| n.width > 0.0).filter(|n| near(n.x, c.x + c.width)).map(|n| n.edges().0));
            (c.x + c.width, v)
        } else {
            let i = cells.iter().rposition(|c| c.width > 0.0 && near(c.x + c.width, x))?;
            let c = cells[i];
            let mut v = vec![c.edges().0];
            v.extend(cells[..i].iter().rev().find(|p| p.width > 0.0).filter(|p| near(p.x + p.width, c.x)).map(|p| p.edges().1));
            (c.x, v)
        };
        let shown_there = |b: usize| {
            let (cx, cl) = self.caret(b);
            cl == li && near(cx, target)
        };
        let pick = candidates.iter().copied().find(|&b| shown_there(b)).unwrap_or(candidates[0]);
        (pick != byte).then_some(pick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO: &str = "/usr/share/fonts/google-noto-vf";

    /// Inter (Latin only) as the primary face, Noto Arabic and Devanagari
    /// as fallbacks, when installed.
    fn fonts() -> Option<Fonts> {
        let mut f = Fonts::empty();
        let inter = std::fs::read("/usr/share/fonts/rsms-inter-fonts/Inter-Regular.ttf").ok()?;
        let id = f.add_face(super::super::Font::from_bytes(inter, 0).ok()?);
        f.families[0].faces[0] = Some(id);
        f.pending_fallback = ["NotoSansArabic[wght].ttf", "NotoSansDevanagari[wght].ttf", "NotoSansHebrew[wght].ttf"].iter().map(|n| format!("{NOTO}/{n}").into()).collect();
        Some(f)
    }

    fn style() -> TextStyle {
        TextStyle { size: 20.0, ..Default::default() }
    }

    #[test]
    fn aligned_text_damage_covers_its_glyphs() {
        // End-aligned text in a 180 px box sits at the right end, past its
        // natural width: its draw bounds (and so its damage) must reach there.
        use crate::color::Color;
        use crate::geom::{IRect, Point};
        use crate::render::{DisplayList, Painter};
        let Some(mut f) = fonts() else { return };
        let l = f.layout("31", &TextStyle { align: TextAlign::End, ..style() }, Some(180.0));
        assert!(l.size.w < 60.0);
        let mut list = DisplayList::default();
        Painter::new(&mut list, 1.0, IRect::new(0, 0, 200, 200)).text(&l, Point::ZERO, Color::BLACK);
        let d = list.damage_since(&DisplayList::default(), IRect::new(0, 0, 200, 200));
        assert!(d.iter().any(|r| r.right() >= 180), "{d:?}");
    }

    #[test]
    fn scripts_resolve_through_common_and_brackets() {
        let chars: Vec<(usize, char)> = "a (б) 1".char_indices().collect();
        let s = resolve_scripts(&chars);
        assert_eq!(s, vec![Script::LATIN, Script::LATIN, Script::LATIN, Script::CYRILLIC, Script::LATIN, Script::LATIN, Script::LATIN]);
    }

    #[test]
    fn arabic_is_shaped_right_to_left_with_a_fallback_face() {
        let Some(mut f) = fonts() else { return };
        let t = "مرحبا";
        let l = f.layout(t, &style(), None);
        assert_eq!(l.lines.len(), 1);
        assert!(l.lines[0].rtl);
        // Shaped, not one glyph per character: five letters, joined forms.
        let ids: Vec<u16> = l.glyphs.iter().map(|g| g.id).collect();
        let lone: Vec<u16> = t.chars().map(|c| f.face(l.glyphs[0].face).glyph_index(c).unwrap()).collect();
        assert_ne!(ids, lone.iter().rev().copied().collect::<Vec<_>>());
        assert!(l.glyphs.iter().all(|g| g.face != 0));
        // The first letter is at the right end.
        let (x0, _) = l.caret(0);
        let (x1, _) = l.caret(t.len());
        assert!(x0 > x1, "caret at start {x0} should be right of end {x1}");
        assert!((x0 - l.size.w).abs() < 0.5);
    }

    #[test]
    fn mixed_direction_line_reorders_runs() {
        let Some(mut f) = fonts() else { return };
        let t = "abc שלום def";
        let l = f.layout(t, &style(), None);
        let cells = &l.cells[l.lines[0].cells.clone()];
        let order: Vec<usize> = cells.iter().map(|c| c.start).collect();
        // Visual order: abc, space, the Hebrew word reversed, space, def.
        let heb: Vec<usize> = t.char_indices().filter(|(_, c)| ('\u{05d0}'..='\u{05ea}').contains(c)).map(|(i, _)| i).collect();
        let mut want: Vec<usize> = vec![0, 1, 2, 3];
        want.extend(heb.iter().rev());
        want.extend([12, 13, 14, 15]);
        assert_eq!(order, want);
        // Cells tile the line left to right.
        for w in cells.windows(2) {
            assert!((w[0].x + w[0].width - w[1].x).abs() < 0.01);
        }
    }

    #[test]
    fn caret_and_hit_test_agree() {
        let Some(mut f) = fonts() else { return };
        for t in ["abc שלום def", "مرحبا بالعالم", "नमस्ते दुनिया", "שלום abc עולם"] {
            let l = f.layout(t, &style(), None);
            for b in segment::grapheme_boundaries(t) {
                let (x, li) = l.caret(b);
                let y = l.lines[li].y + 1.0;
                let back = l.hit_test(Point::new(x, y), t.len());
                // The same position on screen: equal offsets, or two offsets
                // whose carets coincide (the ends of adjacent runs).
                assert!(back == b || (l.caret(back).0 - x).abs() < 0.01, "{t:?}: byte {b} at x {x} hit back to {back}");
            }
        }
    }

    #[test]
    fn devanagari_conjunct_is_one_cell_and_unbroken() {
        let Some(mut f) = fonts() else { return };
        let t = "क्षत्रिय";
        let one = f.layout(t, &style(), None);
        assert_eq!(one.cells.len(), segment::grapheme_boundaries(t).len() - 1);
        // Too narrow for the word: it breaks only between graphemes.
        let narrow = f.layout(t, &style(), Some(one.size.w * 0.5));
        assert!(narrow.lines.len() >= 2);
        let bounds = segment::grapheme_boundaries(t);
        for l in &narrow.lines[1..] {
            assert!(bounds.contains(&l.text.start));
        }
    }

    #[test]
    fn rtl_paragraph_aligns_right_and_wraps() {
        let Some(mut f) = fonts() else { return };
        let t = "שלום עולם שלום עולם";
        let one = f.layout(t, &style(), None);
        let w = one.size.w * 0.6;
        let l = f.layout(t, &style(), Some(w));
        assert!(l.lines.len() >= 2);
        for line in &l.lines {
            let cells = &l.cells[line.cells.clone()];
            // Visible content ends at the right edge of the box.
            let right = cells.iter().filter(|c| !t[c.start..c.end].chars().all(char::is_whitespace)).map(|c| c.x + c.width).fold(0.0, f32::max);
            assert!((right - w).abs() < 0.5, "line {:?} ends at {right}, box {w}", line.text);
        }
    }

    #[test]
    fn selection_splits_across_direction_change() {
        let Some(mut f) = fonts() else { return };
        let t = "abc שלום";
        let l = f.layout(t, &style(), None);
        // "c" and the first Hebrew letter: logically adjacent, visually apart.
        let he = t.find('ש').unwrap();
        let rects = l.selection_rects(2, he + 'ש'.len_utf8());
        assert_eq!(rects.len(), 2, "{rects:?}");
    }

    #[test]
    fn emoji_use_a_colour_font_unless_text_is_asked_for() {
        // Inter is primary; the system's font files supply the emoji fonts,
        // and a monochrome font, where one is installed, a text ☺.
        let Some(mut f) = fonts() else { return };
        f.index = super::super::index_font_files();
        let mono = ["NotoEmoji-Regular.ttf", "Symbola.ttf", "DejaVuSans.ttf"];
        f.pending_fallback.extend(mono.iter().filter_map(|m| f.index.get(&m.to_ascii_lowercase()).cloned()));
        if f.emoji_faces().is_empty() {
            return;
        }
        let face_of = |f: &mut Fonts, text: &str, at: usize| {
            let l = f.layout(text, &style(), None);
            l.glyphs.iter().find(|g| g.byte == at).map(|g| g.face).unwrap()
        };
        // An emoji, a flag and a keycap (with VS16) go to a colour face; the
        // space after the emoji goes back to Inter.
        for (text, at) in [("a😀 b", 1), ("🇯🇵", 0), ("#\u{fe0f}\u{20e3}", 0)] {
            let face = face_of(&mut f, text, at);
            assert!(f.face(face).has_color(), "{text:?}");
        }
        let space = face_of(&mut f, "a😀 b", 5);
        assert!(!f.face(space).has_color());
        // VS15 asks for text: a monochrome face when one has the character.
        let smile = face_of(&mut f, "\u{263a}\u{fe0e}", 0);
        if f.faces.iter().any(|x| !x.has_color() && x.glyph_index('\u{263a}').is_some()) {
            assert!(!f.face(smile).has_color());
        }
    }

    #[test]
    fn visual_motion_crosses_runs() {
        let Some(mut f) = fonts() else { return };
        let t = "ab שלום";
        let l = f.layout(t, &style(), None);
        // From the start, moving right visits every cell once.
        let mut b = 0;
        let mut seen = vec![b];
        while let Some(n) = l.move_visual(b, true) {
            b = n;
            seen.push(b);
            assert!(seen.len() < 20);
        }
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, segment::grapheme_boundaries(t));
    }
}
