//! Shaping: turn a run of text (one font, one script, one direction) into
//! positioned glyphs with OpenType GSUB and GPOS. The default shaper covers
//! Latin, Greek, Cyrillic, CJK and most other scripts; the Arabic shaper
//! joins Arabic and Syriac, Hebrew and Thai/Lao have small additions, and
//! the Indic scripts have their own shaper in `indic.rs`.
//!
//! The steps, their order and their details follow HarfBuzz, which serves
//! as the reference: mirroring, script preprocessing, normalization, masks,
//! GSUB in stages, default advances, GPOS (or the legacy `kern` table),
//! mark zeroing, and hiding of default ignorables.

use super::Font;
use super::indic::IndicPlan;
use super::ot::{self, FeatureReq as F, Glyph, Pos, Table, PROP_BASE, PROP_MARK, U_HIDDEN, U_IGNORABLE, U_ZWJ, U_ZWNJ};
use super::unicode::{self, Category, Joining, Script};

/// A shaped glyph: font units, logical cluster as a byte offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedGlyph {
    pub id: u16,
    /// Byte offset (in the text passed to [`shape`]) of the first
    /// character of this glyph's cluster.
    pub cluster: u32,
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    /// Drawn as nothing: a default-ignorable character such as ZWJ or a
    /// variation selector, shown as a zero-width space glyph.
    pub hidden: bool,
}

pub(crate) const MASK_GLOBAL: u32 = 1;
const MASK_RTLM: u32 = 1 << 1;
/// First mask bit free for a shaper's own features.
pub(crate) const MASK_SHAPER: u32 = 1 << 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shaper {
    Default,
    Arabic,
    Hebrew,
    Thai,
    Indic,
}

/// The shaper for `script`, given the script the font's GSUB chose.
fn shaper_for(script: Script, gsub_script: Option<[u8; 4]>) -> Shaper {
    let generic = matches!(&gsub_script, Some(s) if s == b"DFLT" || s == b"latn");
    match &script.iso() {
        b"Arab" => Shaper::Arabic,
        b"Syrc" if gsub_script != Some(*b"DFLT") => Shaper::Arabic,
        // HarfBuzz joins these in its universal shaper, which wisp does not
        // have; the Arabic shaper's joining is the nearest thing.
        b"Nkoo" | b"Mong" | b"Mand" | b"Mani" | b"Phlp" | b"Adlm" | b"Rohg" | b"Sogd" | b"Chrs" | b"Phag" | b"Ougr" => Shaper::Arabic,
        b"Hebr" => Shaper::Hebrew,
        b"Thai" | b"Laoo" => Shaper::Thai,
        _ if super::indic::handles(script) && !generic => Shaper::Indic,
        _ => Shaper::Default,
    }
}

/// A character on its way into the glyph buffer.
#[derive(Clone, Copy)]
struct Ch {
    c: char,
    cluster: u32,
    mask: u32,
    /// Modified combining class (0 for non-marks).
    cc: u8,
}

impl Ch {
    fn new(c: char, cluster: u32, mask: u32) -> Ch {
        Ch { c, cluster, mask, cc: cc_of(c) }
    }
    fn with(self, c: char) -> Ch {
        Ch { c, cc: cc_of(c), ..self }
    }
}

fn is_mark(c: char) -> bool {
    c as u32 >= 0x80 && Category::of(c).is_mark()
}

fn cc_of(c: char) -> u8 {
    if is_mark(c) { unicode::modified_combining_class(c) } else { 0 }
}

/// Shape `text[range]` in `font` for `script` and direction. Glyphs come
/// back in visual order (reversed for right-to-left runs); clusters are byte
/// offsets into `text`. Characters around the range give joining context.
/// What shaping a script in one direction with one font needs, built once
/// per font.
pub(crate) struct ShapePlan {
    shaper: Shaper,
    gsub: ot::Plan,
    gpos: ot::Plan,
}

impl ShapePlan {
    fn new(font: &Font, script: Script, rtl: bool) -> ShapePlan {
        let d = ot::Data(font.data());
        let t = &font.ot;
        let scripts = script.ot_tags();
        let gsub_script = ot::plan(d, t, Table::Gsub, &scripts, &[]).script;
        let shaper = shaper_for(script, gsub_script);
        let has = |tag: &[u8; 4]| [Table::Gsub, Table::Gpos].iter().any(|&w| ot::plan(d, t, w, &scripts, &[F::new(tag, MASK_GLOBAL, 0)]).has_feature(tag));
        let feats = features(shaper, script, rtl, has(b"rclt"));
        let gsub = ot::plan(d, t, Table::Gsub, &scripts, &feats);
        let gpos_feats: Vec<F> = feats.iter().map(|f| F { stage: 0, ..*f }).collect();
        let gpos = ot::plan(d, t, Table::Gpos, &scripts, &gpos_feats);
        ShapePlan { shaper, gsub, gpos }
    }

    fn get(font: &Font, script: Script, rtl: bool) -> std::sync::Arc<ShapePlan> {
        let mut plans = font.plans.lock().unwrap_or_else(|e| e.into_inner());
        plans.entry((script, rtl)).or_insert_with(|| std::sync::Arc::new(ShapePlan::new(font, script, rtl))).clone()
    }
}

pub fn shape(font: &Font, text: &str, range: std::ops::Range<usize>, script: Script, rtl: bool) -> Vec<ShapedGlyph> {
    let d = ot::Data(font.data());
    let t = &font.ot;
    let plan = ShapePlan::get(font, script, rtl);
    let shaper = plan.shaper;

    // Characters, with clusters at grapheme starts, mirrored for RTL.
    let run = &text[range.clone()];
    let starts = super::segment::grapheme_boundaries(run);
    let mut chars: Vec<Ch> = Vec::with_capacity(run.len());
    let mut gi = 0;
    let mut cluster = range.start as u32;
    for (bi, c) in run.char_indices() {
        while gi < starts.len() && starts[gi] <= bi {
            cluster = (range.start + starts[gi]) as u32;
            gi += 1;
        }
        let mut ch = Ch::new(c, cluster, MASK_GLOBAL);
        if rtl {
            match unicode::mirror(c) {
                Some(m) if font.glyph_index(m).is_some() => ch = ch.with(m),
                _ => ch.mask |= MASK_RTLM,
            }
        }
        chars.push(ch);
    }
    match shaper {
        Shaper::Thai => decompose_sara_am(&mut chars),
        Shaper::Indic => vowel_constraints(script, &mut chars),
        _ => {}
    }

    let (gsub_plan, gpos_plan) = (&plan.gsub, &plan.gpos);
    let norm = Norm { font, shaper, hebrew_fallback: shaper == Shaper::Hebrew && !gpos_plan.has_feature(b"mark") };
    let chars = norm.run(chars);

    // The glyph buffer.
    let space_glyph = font.glyph_index(' ');
    let synth = !t.has_glyph_classes(d);
    let mut buf: Vec<Glyph> = chars
        .iter()
        .map(|ch| {
            let c = ch.c;
            let mut g = Glyph { id: font.glyph_index(c).unwrap_or(0), cp: c as u32, cluster: ch.cluster, mask: ch.mask, uprops: uprops(c as u32), ..Default::default() };
            if g.id == 0 {
                match (space_fallback(c), space_glyph) {
                    (Some(kind), Some(space)) => {
                        g.id = space;
                        g.space = kind;
                    }
                    _ if c == '\u{2011}' => g.id = font.glyph_index('\u{2010}').unwrap_or(0),
                    _ => {}
                }
            }
            g.props = if synth {
                if Category::of(c) == Category::NonspacingMark && g.uprops & U_IGNORABLE == 0 { PROP_MARK } else { PROP_BASE }
            } else {
                t.glyph_props(d, g.id)
            };
            g
        })
        .collect();

    // GSUB, in stages.
    let indic = (shaper == Shaper::Indic).then(|| IndicPlan::new(font, script, gsub_plan));
    match shaper {
        Shaper::Arabic => arabic_joining(text, range.clone(), &mut buf, script == Script::MONGOLIAN),
        Shaper::Indic => indic.as_ref().expect("indic plan").categorize(&mut buf),
        _ => {}
    }
    let mut scratch = vec![Pos::default(); buf.len()];
    let mut cx = ot::Ctx::new(d, t, Table::Gsub, rtl);
    ot::apply_plan(&mut cx, gsub_plan, &mut buf, &mut scratch, |stage, b| {
        if let Some(ip) = &indic {
            ip.pause(stage, b);
        }
    });

    // Positioning.
    let mut pos: Vec<Pos> = buf
        .iter()
        .map(|g| {
            let mut p = Pos::default();
            p.x_advance = font.advance(g.id) as i32;
            p
        })
        .collect();
    space_widths(font, &buf, &mut pos);
    let apply_gpos = t.gpos != 0 && (shaper != Shaper::Hebrew || gpos_plan.script == Some(*b"hebr"));
    let fallback_position = matches!(shaper, Shaper::Default | Shaper::Arabic | Shaper::Hebrew);
    let apply_kern = fallback_position && !(apply_gpos && gpos_plan.has_feature(b"kern")) && font.has_kern_table();
    if apply_gpos {
        let mut cx = ot::Ctx::new(d, t, Table::Gpos, rtl);
        ot::apply_plan(&mut cx, gpos_plan, &mut buf, &mut pos, |_, _| {});
    }
    if apply_kern {
        let cx = ot::Ctx::new(d, t, Table::Gpos, rtl);
        ot::kern_table(&cx, &buf, &mut pos, MASK_GLOBAL, &|a, b| font.kerning(a, b) as i32);
    }
    if shaper != Shaper::Indic {
        // Without GPOS, a left-to-right mark keeps hanging over the glyph
        // before it.
        ot::zero_mark_advances(&buf, &mut pos, !apply_gpos && !rtl);
    }
    for (g, p) in buf.iter().zip(pos.iter_mut()) {
        if g.is_default_ignorable() {
            *p = Pos::default();
        }
    }
    ot::propagate_attachments(&mut pos, rtl);

    // Clusters must not go backwards in logical order.
    let mut min = u32::MAX;
    for g in buf.iter_mut().rev() {
        min = min.min(g.cluster);
        g.cluster = min;
    }
    let mut out: Vec<ShapedGlyph> = buf
        .iter()
        .zip(&pos)
        .filter_map(|(g, p)| {
            let hidden = g.is_default_ignorable();
            let id = if hidden { space_glyph? } else { g.id };
            Some(ShapedGlyph { id, cluster: g.cluster, x_advance: p.x_advance, y_advance: p.y_advance, x_offset: p.x_offset, y_offset: p.y_offset, hidden })
        })
        .collect();
    if rtl {
        out.reverse();
    }
    out
}

/// The feature requests for a shaper, with their GSUB stages. GPOS uses
/// the same features in one stage.
fn features(shaper: Shaper, script: Script, rtl: bool, has_rclt: bool) -> Vec<F> {
    let g = MASK_GLOBAL;
    let mut f = vec![F::new(b"rvrn", g, 0)];
    if rtl {
        f.push(F::new(b"rtla", g, 1));
        f.push(F::new(b"rtlm", MASK_RTLM, 1));
    } else {
        f.push(F::new(b"ltra", g, 1));
        f.push(F::new(b"ltrm", g, 1));
    }
    let last = match shaper {
        Shaper::Arabic => {
            f.push(F::new(b"stch", g, 1));
            f.push(F::new(b"ccmp", g, 2).manual_zwj());
            f.push(F::new(b"locl", g, 2).manual_zwj());
            for (k, tag) in ARABIC_FEATURES.iter().enumerate() {
                f.push(F::new(tag, MASK_SHAPER << k, 3 + k as u8).manual_zwj());
            }
            // Stage 10 is empty.
            f.push(F::new(b"rlig", g, 11).manual_zwj());
            let mut stage = if script == Script::ARABIC { 12 } else { 11 };
            f.push(F::new(b"calt", g, stage).manual_zwj());
            if !has_rclt {
                stage += 1;
            }
            for tag in [b"liga", b"clig", b"mset"] {
                f.push(F::new(tag, g, stage).manual_zwj());
            }
            stage
        }
        Shaper::Indic => {
            super::indic::features(&mut f);
            super::indic::FINAL_STAGE
        }
        _ => 1,
    };
    // The common and horizontal features, unless the shaper asked for one
    // already (its stage and joiner handling then stand).
    for tag in [b"abvm", b"blwm", b"ccmp", b"locl", b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs", b"dist", b"kern", b"liga", b"rclt"] {
        if (shaper == Shaper::Indic && tag == b"liga") || f.iter().any(|x| &x.tag == tag) {
            continue;
        }
        let req = F::new(tag, g, last);
        f.push(if tag == b"mark" || tag == b"mkmk" { req.manual_joiners() } else { req });
    }
    f
}

/// HarfBuzz's default ignorables, with their joiner and hidden flags.
fn uprops(u: u32) -> u8 {
    let ignorable = matches!(u, 0x00ad | 0x034f | 0x061c | 0x17b4..=0x17b5 | 0x180b..=0x180e | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfe00..=0xfe0f | 0xfeff | 0xfff0..=0xfff8 | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff);
    if !ignorable {
        return 0;
    }
    U_IGNORABLE
        | match u {
            0x200c => U_ZWNJ,
            0x200d => U_ZWJ,
            0x034f | 0x180b..=0x180d | 0xe0020..=0xe007f => U_HIDDEN,
            _ => 0,
        }
}

const SPACE_FIGURE: u8 = 100;
const SPACE_PUNCTUATION: u8 = 101;
const SPACE_NARROW: u8 = 102;
const SPACE_4_EM_18: u8 = 103;
const SPACE_PLAIN: u8 = 104;

/// How wide a space character is when the font lacks it and its space
/// glyph stands in: em/n for small n, or one of the `SPACE_*` kinds.
fn space_fallback(c: char) -> Option<u8> {
    Some(match c as u32 {
        0x0020 | 0x00a0 => SPACE_PLAIN,
        0x2000 | 0x2002 => 2,
        0x2001 | 0x2003 | 0x3000 => 1,
        0x2004 => 3,
        0x2005 => 4,
        0x2006 => 6,
        0x2007 => SPACE_FIGURE,
        0x2008 => SPACE_PUNCTUATION,
        0x2009 => 5,
        0x200a => 16,
        0x202f => SPACE_NARROW,
        0x205f => SPACE_4_EM_18,
        _ => return None,
    })
}

/// Advances for spaces drawn with the font's space glyph in their place.
fn space_widths(font: &Font, buf: &[Glyph], pos: &mut [Pos]) {
    let em = font.units_per_em as i32;
    let adv = |c: char| font.glyph_index(c).map(|g| font.advance(g) as i32);
    for (g, p) in buf.iter().zip(pos.iter_mut()) {
        if g.space == 0 || g.ligated() {
            continue;
        }
        let n = g.space as i32;
        match g.space {
            1..=16 => p.x_advance = (em + n / 2) / n,
            SPACE_4_EM_18 => p.x_advance = em * 4 / 18,
            SPACE_FIGURE => p.x_advance = ('0'..='9').find_map(adv).unwrap_or(p.x_advance),
            SPACE_PUNCTUATION => p.x_advance = adv('.').or_else(|| adv(',')).unwrap_or(p.x_advance),
            SPACE_NARROW => p.x_advance /= 2,
            _ => {}
        }
    }
}

/// Thai and Lao SARA AM becomes NIKHAHIT + SARA AA, the nikhahit moving
/// back over the above-base marks before it.
fn decompose_sara_am(chars: &mut Vec<Ch>) {
    let above = |c: char| matches!(c as u32 & !0x80, 0x0e31 | 0x0e34..=0x0e37 | 0x0e3b | 0x0e47..=0x0e4e);
    let mut i = 0;
    while i < chars.len() {
        let u = chars[i].c as u32;
        if u & !0x80 != 0x0e33 {
            i += 1;
            continue;
        }
        let nikhahit = chars[i].with(char::from_u32(u - 0x0e33 + 0x0e4d).expect("in range"));
        chars[i] = chars[i].with(char::from_u32(u - 1).expect("in range"));
        let mut start = i;
        while start > 0 && above(chars[start - 1].c) {
            start -= 1;
        }
        chars.insert(start, nikhahit);
        i += 2;
    }
}

/// Independent vowels followed by a matra that would make them look like
/// another letter get a dotted circle between the two, as HarfBuzz does.
fn vowel_constraints(script: Script, chars: &mut Vec<Ch>) {
    let pair = |a: u32, b: u32| -> bool {
        match &script.iso() {
            b"Deva" => match a {
                0x0905 => matches!(b, 0x093a | 0x093b | 0x093e | 0x0945 | 0x0946 | 0x0949 | 0x094a | 0x094b | 0x094c | 0x094f | 0x0956 | 0x0957),
                0x0906 => matches!(b, 0x093a | 0x0945..=0x0948),
                0x0909 => b == 0x0941,
                0x090f => matches!(b, 0x0945..=0x0947),
                _ => false,
            },
            b"Beng" => matches!((a, b), (0x0985, 0x09be) | (0x098b, 0x09c3) | (0x098c, 0x09e2)),
            b"Guru" => match a {
                0x0a05 => matches!(b, 0x0a3e | 0x0a48 | 0x0a4c),
                0x0a72 => matches!(b, 0x0a3f | 0x0a40 | 0x0a47),
                0x0a73 => matches!(b, 0x0a41 | 0x0a42 | 0x0a4b),
                _ => false,
            },
            b"Gujr" => match a {
                0x0a85 => matches!(b, 0x0abe | 0x0ac5 | 0x0ac7 | 0x0ac8 | 0x0ac9 | 0x0acb | 0x0acc),
                0x0ac5 => b == 0x0abe,
                _ => false,
            },
            b"Orya" => matches!((a, b), (0x0b05, 0x0b3e) | (0x0b0f | 0x0b13, 0x0b57)),
            b"Taml" => (a, b) == (0x0b85, 0x0bc2),
            b"Telu" => matches!((a, b), (0x0c12, 0x0c4c | 0x0c55) | (0x0c3f | 0x0c46 | 0x0c4a, 0x0c55)),
            b"Knda" => matches!((a, b), (0x0c89 | 0x0c8b, 0x0cbe) | (0x0c92, 0x0ccc)),
            b"Mlym" => matches!((a, b), (0x0d07 | 0x0d09, 0x0d57) | (0x0d0e, 0x0d46) | (0x0d12, 0x0d3e | 0x0d57)),
            _ => false,
        }
    };
    let mut i = 0;
    while i + 1 < chars.len() {
        let a = chars[i].c as u32;
        let mut at = None;
        if script == Script::DEVANAGARI && a == 0x0930 && chars[i + 1].c == '\u{094d}' && chars.get(i + 2).is_some_and(|c| c.c == '\u{0907}') {
            // Ra, virama, short i.
            at = Some(i + 2);
        } else if pair(a, chars[i + 1].c as u32) {
            at = Some(i + 1);
        }
        match at {
            Some(k) => {
                chars.insert(k, chars[k].with('\u{25cc}'));
                i = k + 2;
            }
            None => i += 1,
        }
    }
}

/// Unicode normalization as shaping needs it: decompose what the font
/// lacks (and, outside simple clusters, everything), sort marks, then
/// recompose marks onto their base where the font has the result.
struct Norm<'a> {
    font: &'a Font,
    shaper: Shaper,
    /// Hebrew presentation forms, for fonts that cannot position marks.
    hebrew_fallback: bool,
}

impl Norm<'_> {
    fn has(&self, c: char) -> bool {
        self.font.glyph_index(c).is_some()
    }

    fn decomp(&self, c: char) -> Option<(char, Option<char>)> {
        if self.shaper == Shaper::Indic && matches!(c as u32, 0x0931 | 0x09dc | 0x09dd | 0x0b94) {
            return None;
        }
        unicode::decompose(c)
    }

    fn compose(&self, a: char, b: char) -> Option<char> {
        if self.shaper == Shaper::Indic {
            if Category::of(a).is_mark() {
                return None; // keep split matras split
            }
            if (a, b) == ('\u{09af}', '\u{09bc}') {
                return Some('\u{09df}');
            }
        }
        let found = unicode::compose(a, b);
        if found.is_none() && self.hebrew_fallback {
            return hebrew_presentation_form(a, b);
        }
        found
    }

    /// Decompose `c` into characters the font has; the number written.
    fn decompose(&self, c: char, shortest: bool, out: &mut Vec<Ch>, proto: Ch) -> usize {
        let Some((a, b)) = self.decomp(c) else { return 0 };
        if b.is_some_and(|b| !self.has(b)) {
            return 0;
        }
        let tail = |out: &mut Vec<Ch>| {
            if let Some(b) = b {
                out.push(proto.with(b));
            }
            b.is_some() as usize
        };
        let has_a = self.has(a);
        if shortest && has_a {
            out.push(proto.with(a));
            return 1 + tail(out);
        }
        let n = self.decompose(a, shortest, out, proto);
        if n > 0 {
            return n + tail(out);
        }
        if has_a {
            out.push(proto.with(a));
            return 1 + tail(out);
        }
        0
    }

    fn current(&self, ch: Ch, shortest: bool, out: &mut Vec<Ch>) {
        if (shortest && self.has(ch.c)) || self.decompose(ch.c, shortest, out, ch) == 0 {
            out.push(ch);
        }
    }

    fn run(&self, chars: Vec<Ch>) -> Vec<Ch> {
        let might_short_circuit = self.shaper != Shaper::Indic;
        let n = chars.len();
        let mut out = Vec::with_capacity(n + 4);
        let mut all_simple = true;
        let mut i = 0;
        while i < n {
            // Simple clusters, leaving a base for any marks that follow.
            let mut end = i + 1;
            while end < n && !is_mark(chars[end].c) {
                end += 1;
            }
            if end < n {
                end -= 1;
            }
            for &ch in &chars[i..end] {
                self.current(ch, might_short_circuit, &mut out);
            }
            i = end;
            if i == n {
                break;
            }
            all_simple = false;
            let mut end = i + 1;
            while end < n && is_mark(chars[end].c) {
                end += 1;
            }
            let cluster = &chars[i..end];
            if cluster.iter().any(|ch| matches!(ch.c as u32, 0x180b..=0x180d | 0x180f | 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)) {
                // Variation sequences are left alone.
                out.extend_from_slice(cluster);
            } else {
                for &ch in cluster {
                    self.current(ch, false, &mut out);
                }
            }
            i = end;
        }
        if all_simple {
            return out;
        }

        // Sort each run of marks by combining class.
        let mut i = 0;
        while i < out.len() {
            if out[i].cc == 0 {
                i += 1;
                continue;
            }
            let start = i;
            while i < out.len() && out[i].cc != 0 {
                i += 1;
            }
            if i - start <= 32 {
                out[start..i].sort_by_key(|ch| ch.cc);
                match self.shaper {
                    Shaper::Arabic => reorder_arabic_marks(&mut out[start..i]),
                    Shaper::Hebrew => reorder_hebrew_marks(&mut out[start..i]),
                    _ => {}
                }
            }
        }

        // Recompose marks with their starter.
        let mut res: Vec<Ch> = Vec::with_capacity(out.len());
        let mut starter = 0;
        for ch in out {
            if let Some(&last) = res.last() {
                if is_mark(ch.c) {
                    let lasti = res.len() - 1;
                    if starter == lasti || last.cc < ch.cc {
                        if let Some(comp) = self.compose(res[starter].c, ch.c).filter(|&c| self.has(c)) {
                            res[starter] = res[starter].with(comp);
                            continue;
                        }
                    } else if starter < lasti && last.cc > ch.cc {
                        starter = res.len();
                    }
                }
            }
            res.push(ch);
            if ch.cc == 0 {
                starter = res.len() - 1;
            }
        }
        res
    }
}

/// Hebrew presentation forms (HarfBuzz's fallback for fonts without mark
/// positioning).
fn hebrew_presentation_form(a: char, b: char) -> Option<char> {
    const DAGESH: [u16; 27] = [0xfb30, 0xfb31, 0xfb32, 0xfb33, 0xfb34, 0xfb35, 0xfb36, 0, 0xfb38, 0xfb39, 0xfb3a, 0xfb3b, 0xfb3c, 0, 0xfb3e, 0, 0xfb40, 0xfb41, 0, 0xfb43, 0xfb44, 0, 0xfb46, 0xfb47, 0xfb48, 0xfb49, 0xfb4a];
    let r = match (b as u32, a as u32) {
        (0x05b4, 0x05d9) => 0xfb1d,
        (0x05b7, 0x05f2) => 0xfb1f,
        (0x05b7, 0x05d0) => 0xfb2e,
        (0x05b8, 0x05d0) => 0xfb2f,
        (0x05b9, 0x05d5) => 0xfb4b,
        (0x05bc, a @ 0x05d0..=0x05ea) => DAGESH[(a - 0x05d0) as usize] as u32,
        (0x05bc, 0xfb2a) => 0xfb2c,
        (0x05bc, 0xfb2b) => 0xfb2d,
        (0x05bf, 0x05d1) => 0xfb4c,
        (0x05bf, 0x05db) => 0xfb4d,
        (0x05bf, 0x05e4) => 0xfb4e,
        (0x05c1, 0x05e9) => 0xfb2a,
        (0x05c1, 0xfb49) => 0xfb2c,
        (0x05c2, 0x05e9) => 0xfb2b,
        (0x05c2, 0xfb49) => 0xfb2d,
        _ => 0,
    };
    if r == 0 { None } else { char::from_u32(r) }
}

/// Patah or qamats, then sheva or hiriq, then meteg or a below mark: the
/// last two swap (HarfBuzz follows Uniscribe here).
fn reorder_hebrew_marks(run: &mut [Ch]) {
    for i in 2..run.len() {
        let (c0, c1, c2) = (run[i - 2].cc, run[i - 1].cc, run[i].cc);
        if matches!(c0, 20 | 21) && matches!(c1, 22 | 23) && matches!(c2, 25 | 220) {
            run.swap(i - 1, i);
            break;
        }
    }
}

/// Arabic "modifier combining marks" move to the front of the run (Unicode's
/// Arabic Mark Rendering, UTR #53), taking a class that keeps them there.
fn reorder_arabic_marks(run: &mut [Ch]) {
    const MCM: [u32; 14] = [0x0654, 0x0655, 0x0658, 0x06dc, 0x06e3, 0x06e7, 0x06e8, 0x08ca, 0x08cb, 0x08cd, 0x08ce, 0x08cf, 0x08d3, 0x08f3];
    let mut start = 0;
    let mut i = 0;
    for cc in [220u8, 230] {
        while i < run.len() && run[i].cc < cc {
            i += 1;
        }
        if i == run.len() {
            break;
        }
        if run[i].cc > cc {
            continue;
        }
        let mut j = i;
        while j < run.len() && run[j].cc == cc && MCM.contains(&(run[j].c as u32)) {
            j += 1;
        }
        if i == j {
            continue;
        }
        run[start..j].rotate_right(j - i);
        let new_cc = if cc == 220 { 25 } else { 26 };
        for ch in &mut run[start..start + (j - i)] {
            ch.cc = new_cc;
        }
        start += j - i;
        i = j;
    }
}

const ARABIC_FEATURES: [&[u8; 4]; 7] = [b"isol", b"fina", b"fin2", b"fin3", b"medi", b"med2", b"init"];

// Joining actions: indices into ARABIC_FEATURES, or NONE.
const ISOL: u8 = 0;
const FINA: u8 = 1;
const FIN2: u8 = 2;
const FIN3: u8 = 3;
const MEDI: u8 = 4;
const MED2: u8 = 5;
const INIT: u8 = 6;
const NONE: u8 = 7;

/// The Arabic joining state machine: (previous action, current action,
/// next state) by state and joining type (U, L, R, D, Alaph, Dalath-Rish).
const ARABIC_STATES: [[(u8, u8, u8); 6]; 7] = [
    [(NONE, NONE, 0), (NONE, ISOL, 2), (NONE, ISOL, 1), (NONE, ISOL, 2), (NONE, ISOL, 1), (NONE, ISOL, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (NONE, ISOL, 1), (NONE, ISOL, 2), (NONE, FIN2, 5), (NONE, ISOL, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (INIT, FINA, 1), (INIT, FINA, 3), (INIT, FINA, 4), (INIT, FINA, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (MEDI, FINA, 1), (MEDI, FINA, 3), (MEDI, FINA, 4), (MEDI, FINA, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (MED2, ISOL, 1), (MED2, ISOL, 2), (MED2, FIN2, 5), (MED2, ISOL, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (ISOL, ISOL, 1), (ISOL, ISOL, 2), (ISOL, FIN2, 5), (ISOL, ISOL, 6)],
    [(NONE, NONE, 0), (NONE, ISOL, 2), (NONE, ISOL, 1), (NONE, ISOL, 2), (NONE, FIN3, 5), (NONE, ISOL, 6)],
];

/// Joining type for the state machine, or `None` for transparent.
fn joining_col(c: char) -> Option<usize> {
    match c as u32 {
        0x0710 => return Some(4),
        0x0715 | 0x0716 | 0x072a | 0x072f => return Some(5),
        _ => {}
    }
    Some(match Joining::of(c) {
        Joining::T => return None,
        Joining::U => 0,
        Joining::L => 1,
        Joining::R => 2,
        Joining::D | Joining::C => 3,
    })
}

/// Assign joining forms, with up to five characters around the run as
/// context.
fn arabic_joining(text: &str, range: std::ops::Range<usize>, buf: &mut [Glyph], mongolian: bool) {
    let mut actions = vec![NONE; buf.len()];
    let mut state = 0usize;
    if let Some(col) = text[..range.start].chars().rev().take(5).find_map(joining_col) {
        state = ARABIC_STATES[state][col].2 as usize;
    }
    let mut prev: Option<usize> = None;
    for i in 0..buf.len() {
        let Some(col) = char::from_u32(buf[i].cp).and_then(joining_col) else { continue };
        let (pa, ca, next) = ARABIC_STATES[state][col];
        if let (true, Some(p)) = (pa != NONE, prev) {
            actions[p] = pa;
        }
        actions[i] = ca;
        prev = Some(i);
        state = next as usize;
    }
    if let Some(col) = text[range.end..].chars().take(5).find_map(joining_col) {
        let pa = ARABIC_STATES[state][col].0;
        if let (true, Some(p)) = (pa != NONE, prev) {
            actions[p] = pa;
        }
    }
    if mongolian {
        // Free variation selectors take the form of the letter before.
        for i in 1..buf.len() {
            if matches!(buf[i].cp, 0x180b..=0x180d | 0x180f) {
                actions[i] = actions[i - 1];
            }
        }
    }
    for (g, a) in buf.iter_mut().zip(actions) {
        if a != NONE {
            g.mask |= MASK_SHAPER << a;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO: &str = "/usr/share/fonts/google-noto-vf";

    /// (font file, script, right-to-left, text)
    fn corpus() -> Vec<(String, Script, bool, &'static str)> {
        let noto = |name: &str| format!("{NOTO}/{name}[wght].ttf");
        let inter = "/usr/share/fonts/rsms-inter-fonts/Inter-Regular.ttf".to_string();
        let free = "/usr/share/fonts/gnu-free/FreeSans.ttf".to_string();
        vec![
            (inter.clone(), Script::LATIN, false, "Hello, World! AVATAR office fi ffl Ty Wa"),
            (inter, Script::LATIN, false, "e\u{301} a\u{323}\u{302} x\u{301}\u{323} \u{1e17} q\u{30c}\u{2003}x\u{2009}y\u{200d}z"),
            (noto("NotoSans"), Script::LATIN, false, "Tŷ fjord ǅ i\u{307}\u{301} o\u{328}\u{304} \u{fb01}"),
            (noto("NotoSans"), Script::GREEK, false, "Καλημέρα κόσμε ᾅ α\u{313}\u{301}\u{345}"),
            (noto("NotoSans"), Script::CYRILLIC, false, "Привет мир й и\u{306} ё"),
            (noto("NotoSansArabic"), Script::ARABIC, true, "السلام عليكم لا بِسْمِ ٱللَّٰهِ ٱلرَّحْمَٰنِ"),
            (noto("NotoSansArabic"), Script::ARABIC, true, "مَرْحَبًا ب\u{200d} ـبـ 123 \u{0647}\u{0652}\u{0654} \u{0628}\u{0651}\u{064e}"),
            (noto("NotoNaskhArabic"), Script::ARABIC, true, "بِسْمِ ٱللَّٰهِ ٱلرَّحْمَٰنِ ٱلرَّحِيمِ لله فى"),
            (noto("NotoSansSyriac"), Script::SYRIAC, true, "ܫܠܡܐ ܐܬܐ ܕܐ ܡܪܝܐ"),
            (noto("NotoSansHebrew"), Script::HEBREW, true, "שָׁלוֹם בְּרֵאשִׁית יִשְׂרָאֵל \u{05d0}\u{05b7}\u{05b0}\u{05bd}"),
            (noto("NotoSansDevanagari"), Script::DEVANAGARI, false, "नमस्ते दुनिया क्षत्रिय र्क कि र्कि हिन्दी प्रेम ट्र श्री द्ध"),
            (noto("NotoSansDevanagari"), Script::DEVANAGARI, false, "क्\u{200d}ष क्\u{200c}ष अा ि क़ ॐ १२३ कं कँ क्र्क र्\u{200d}"),
            (noto("NotoSansBengali"), Script::BENGALI, false, "বাংলা ভাষা কোন র্ক ক্ষ ক্য শ্রী কৌ য় ড় অা র্কি"),
            (noto("NotoSansGurmukhi"), Script::GURMUKHI, false, "ਪੰਜਾਬੀ ਕ੍ਰ ਖ਼ ਕੀ ਕਿੰ ਸ੍ਵ"),
            (noto("NotoSansGujarati"), Script::GUJARATI, false, "ગુજરાતી ર્ક ક્ષ કિ ર્કિ"),
            (noto("NotoSansOriya"), Script::ORIYA, false, "ଓଡ଼ିଆ କ୍ଷ ର୍କ କୋ କୌ କି"),
            (noto("NotoSansTamil"), Script::TAMIL, false, "தமிழ் கொ கௌ க்ஷ ஸ்ரீ தொலைபேசி"),
            (noto("NotoSansTelugu"), Script::TELUGU, false, "తెలుగు క్క ర్\u{200d}క కృ క్ష్మ స్త్రీ ర్క"),
            (noto("NotoSansKannada"), Script::KANNADA, false, "ಕನ್ನಡ ರ್ಕ ಕ್ರ ಕೊ ಕೋ ಶ್ರೀ ರ್\u{200d}ಕ"),
            (free, Script::MALAYALAM, false, "മലയാളം ക്ക ന്റ ര്\u{200d} കൊ ൎക ക്ര"),
            (noto("NotoSansThai"), Script::THAI, false, "สวัสดีครับ น้ำ กำ ป่า ฤๅ"),
            (noto("NotoSansLao"), Script::LAO, false, "ສະບາຍດີ ນ້ຳ"),
            // Harder cases: lone marks (dotted circles), deep conjuncts,
            // explicit joiners, presentation forms.
            (noto("NotoSans"), Script::LATIN, false, "AVAVA T. Ŵ ẞ ǈ a\u{300}\u{301}\u{302}\u{303} Ǡ a\u{20dd} \u{301} \u{fb00}"),
            (noto("NotoSansArabic"), Script::ARABIC, true, "ـــ لأ لآ لإ ﷲ ١٢٣ ؟ بٓ ئ ۂ \u{064b} \u{0651}\u{0650} للّه"),
            (noto("NotoSansHebrew"), Script::HEBREW, true, "שּׁ וּ בֿ יִ הּ אָ \u{05b8} \u{fb2a}"),
            (noto("NotoSansDevanagari"), Script::DEVANAGARI, false, "क्ष्म्य र्त्स्न्य ह्म ड़्ड़ क्\u{200c} ॲ ऄ क़्र स्त्र ज्ञ कै कृ र्य ऱ्य र्इ ि ् ़ ँ कि्"),
            (noto("NotoSansBengali"), Script::BENGALI, false, "ক্ষ্ম র\u{200d}্য ৎ ক্\u{200c} র্ক্ষ্ম ্র ি ক্যা ন্ত্র"),
            (noto("NotoSansTamil"), Script::TAMIL, false, "க்ஷ் கொள் ஔ ொ ஶ்ரீ"),
            (noto("NotoSansTelugu"), Script::TELUGU, false, "క్ష క్ర్య ర్క్ష్మ ర్ర ె కై"),
            (noto("NotoSansKannada"), Script::KANNADA, false, "ಕ್ಷ್ಮ ರ್ಕ್ಷ ಕೈ ಕೃ ಕೄ ಕ್ರೈ ೊ"),
            (noto("NotoSansGujarati"), Script::GUJARATI, false, "ર્ક્ષ ક્ત્ર દ્ધ િ"),
            (noto("NotoSansGurmukhi"), Script::GURMUKHI, false, "ਕ੍ਰਿ ਸ੍ਹ ੴ ਿ ਕ੍ਯ"),
            (noto("NotoSansOriya"), Script::ORIYA, false, "କ୍ଷ୍ମ ର୍କ୍ଷ କୈ ଙ୍କ ୈ"),
            (noto("NotoSansThai"), Script::THAI, false, "กิ่ ปี่ ญู ฐู ปุ่ ก็ ฬ์ \u{0e48}"),
        ]
    }

    /// A glyph as compared: (id, x advance, y advance, x offset, y offset).
    type Compared = (u16, i32, i32, i32, i32);

    /// `hb-shape`'s glyphs.
    fn harfbuzz(font: &str, script: Script, rtl: bool, text: &str) -> Option<Vec<Compared>> {
        let iso = script.iso();
        let codes: Vec<String> = text.chars().map(|c| format!("U+{:04X}", c as u32)).collect();
        let out = std::process::Command::new("hb-shape")
            .env("LC_ALL", "C")
            .args(["--output-format=json", "--no-glyph-names", "--no-clusters"])
            .arg(format!("--script={}", std::str::from_utf8(&iso).ok()?))
            .arg(format!("--direction={}", if rtl { "rtl" } else { "ltr" }))
            .arg(format!("--unicodes={}", codes.join(",")))
            .arg(font)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let json = String::from_utf8(out.stdout).ok()?;
        let field = |obj: &str, key: &str| -> Option<i32> {
            let at = obj.find(&format!("\"{key}\":"))? + key.len() + 3;
            let rest = &obj[at..];
            let end = rest.find([',', '}']).unwrap_or(rest.len());
            rest[..end].trim().parse().ok()
        };
        json.split('{')
            .skip(1)
            .map(|obj| Some((field(obj, "g")? as u16, field(obj, "ax")?, field(obj, "ay")?, field(obj, "dx")?, field(obj, "dy")?)))
            .collect()
    }

    #[test]
    fn matches_harfbuzz() {
        let (mut cases, mut failures) = (0, 0);
        for (path, script, rtl, text) in corpus() {
            let Ok(bytes) = std::fs::read(&path) else {
                eprintln!("{path} not found; skipped");
                continue;
            };
            let font = Font::from_bytes(bytes, 0).expect("font parses");
            for word in text.split(' ') {
                let Some(want) = harfbuzz(&path, script, rtl, word) else {
                    eprintln!("hb-shape unavailable; skipped");
                    return;
                };
                cases += 1;
                let got: Vec<_> = shape(&font, word, 0..word.len(), script, rtl).iter().map(|g| (g.id, g.x_advance, g.y_advance, g.x_offset, g.y_offset)).collect();
                if got != want {
                    failures += 1;
                    let codes: Vec<String> = word.chars().map(|c| format!("{:04X}", c as u32)).collect();
                    eprintln!("{} {word} [{}]\n  wisp {got:?}\n  hb   {want:?}", path.rsplit('/').next().unwrap_or(""), codes.join(" "));
                }
            }
        }
        eprintln!("{cases} words, {failures} differ from HarfBuzz");
        assert_eq!(failures, 0, "{failures} of {cases} words differ from HarfBuzz");
    }
}
