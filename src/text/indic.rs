//! The Indic shaper: Devanagari, Bengali, Gurmukhi, Gujarati, Oriya, Tamil,
//! Telugu, Kannada and Malayalam.
//!
//! Text is split into syllables; each syllable is reordered (pre-base
//! matras to the front, reph marked) before the basic substitution
//! features, which apply one at a time; then a final reordering places
//! matras, reph and pre-base forms by what the font formed, and the
//! presentation features run. This follows Microsoft's script
//! specifications as HarfBuzz implements them, HarfBuzz being the
//! reference wisp is tested against.

use super::Font;
use super::ot::{self, FeatureReq as F, Glyph, Plan, PlannedLookup, PROP_LIGATED, PROP_MULTIPLIED};
use super::shape::{MASK_GLOBAL, MASK_SHAPER};
use super::unicode::{self, Category, Script};
use super::unicode_data as d;

// Character categories (HarfBuzz's numbering).
const X: u8 = 0;
const C: u8 = 1;
const V: u8 = 2;
const N: u8 = 3;
const H: u8 = 4;
const ZWNJ: u8 = 5;
const ZWJ: u8 = 6;
const M: u8 = 7;
const SM: u8 = 8;
/// Cantillation marks (HarfBuzz's A, which is also its VD).
const A: u8 = 9;
const PLACEHOLDER: u8 = 10;
const DOTTEDCIRCLE: u8 = 11;
const RS: u8 = 12;
/// A post-base matra that may follow a syllable modifier.
const MPST: u8 = 13;
const REPHA: u8 = 14;
const RA: u8 = 15;
const CM: u8 = 16;
const SYMBOL: u8 = 17;
const CS: u8 = 18;
/// Variation selectors: not part of any Indic syllable.
const VS: u8 = 40;
/// A syllable modifier with no position of its own.
const SMPST: u8 = 57;

// Positions within a syllable, in visual order.
const POS_START: u8 = 0;
const RA_TO_BECOME_REPH: u8 = 1;
const PRE_M: u8 = 2;
const PRE_C: u8 = 3;
const BASE_C: u8 = 4;
const AFTER_MAIN: u8 = 5;
const ABOVE_C: u8 = 6;
const BEFORE_SUB: u8 = 7;
const BELOW_C: u8 = 8;
const AFTER_SUB: u8 = 9;
const POST_C: u8 = 11;
const AFTER_POST: u8 = 12;
const SMVD: u8 = 13;
const END: u8 = 14;

// Syllable types.
const CONSONANT_SYLLABLE: u8 = 0;
const VOWEL_SYLLABLE: u8 = 1;
const STANDALONE_CLUSTER: u8 = 2;
const SYMBOL_CLUSTER: u8 = 3;
const BROKEN_CLUSTER: u8 = 4;
const NON_INDIC_CLUSTER: u8 = 5;

// Masks of the features that apply to some glyphs only.
const RPHF: u32 = MASK_SHAPER;
const PREF: u32 = MASK_SHAPER << 1;
const BLWF: u32 = MASK_SHAPER << 2;
const ABVF: u32 = MASK_SHAPER << 3;
const HALF: u32 = MASK_SHAPER << 4;
const PSTF: u32 = MASK_SHAPER << 5;
const INIT: u32 = MASK_SHAPER << 6;

/// The basic features, one stage each after the localized forms.
const BASIC: [(&[u8; 4], u32); 11] = [(b"nukt", MASK_GLOBAL), (b"akhn", MASK_GLOBAL), (b"rphf", RPHF), (b"rkrf", MASK_GLOBAL), (b"pref", PREF), (b"blwf", BLWF), (b"abvf", ABVF), (b"half", HALF), (b"pstf", PSTF), (b"vatu", MASK_GLOBAL), (b"cjct", MASK_GLOBAL)];
/// The presentation features, all in one stage.
const OTHER: [(&[u8; 4], u32); 6] = [(b"init", INIT), (b"pres", MASK_GLOBAL), (b"abvs", MASK_GLOBAL), (b"blws", MASK_GLOBAL), (b"psts", MASK_GLOBAL), (b"haln", MASK_GLOBAL)];
/// Syllables are found after this stage (direction features).
const SYLLABLE_STAGE: usize = 1;
/// `locl` and `ccmp`; initial reordering follows.
const LOCALIZED_STAGE: usize = 2;
const LAST_BASIC_STAGE: usize = LOCALIZED_STAGE + BASIC.len();
/// The stage of the presentation features (and the common ones after).
pub(crate) const FINAL_STAGE: u8 = LAST_BASIC_STAGE as u8 + 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RephPos {
    AfterMain,
    BeforeSub,
    AfterSub,
    BeforePost,
    AfterPost,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RephMode {
    /// Reph from an initial Ra, Halant.
    Implicit,
    /// Reph from an initial Ra, Halant, ZWJ.
    Explicit,
    /// An encoded repha character.
    LogicalRepha,
}

#[derive(Clone, Copy)]
struct Config {
    virama: char,
    reph_pos: RephPos,
    reph_mode: RephMode,
    /// Below-base forms before the base too (else after it only).
    blwf_pre: bool,
}

fn config(script: Script) -> Option<Config> {
    use RephMode::*;
    use RephPos::*;
    let (virama, reph_pos, reph_mode, blwf_pre) = match &script.iso() {
        b"Deva" => ('\u{094d}', BeforePost, Implicit, true),
        b"Beng" => ('\u{09cd}', AfterSub, Implicit, true),
        b"Guru" => ('\u{0a4d}', BeforeSub, Implicit, true),
        b"Gujr" => ('\u{0acd}', BeforePost, Implicit, true),
        b"Orya" => ('\u{0b4d}', AfterMain, Implicit, true),
        b"Taml" => ('\u{0bcd}', AfterPost, Implicit, true),
        b"Telu" => ('\u{0c4d}', AfterPost, Explicit, false),
        b"Knda" => ('\u{0ccd}', AfterPost, Implicit, false),
        b"Mlym" => ('\u{0d4d}', AfterMain, LogicalRepha, true),
        _ => return None,
    };
    Some(Config { virama, reph_pos, reph_mode, blwf_pre })
}

/// Whether the Indic shaper handles `script`.
pub(crate) fn handles(script: Script) -> bool {
    config(script).is_some()
}

/// The Indic GSUB features with their stages.
pub(crate) fn features(feats: &mut Vec<F>) {
    let stage = LOCALIZED_STAGE as u8;
    feats.push(F::new(b"locl", MASK_GLOBAL, stage).per_syllable());
    feats.push(F::new(b"ccmp", MASK_GLOBAL, stage).per_syllable());
    for (k, (tag, mask)) in BASIC.iter().enumerate() {
        feats.push(F::new(tag, *mask, stage + 1 + k as u8).manual_joiners().per_syllable());
    }
    for (tag, mask) in OTHER {
        feats.push(F::new(tag, mask, FINAL_STAGE).manual_joiners().per_syllable());
    }
}

/// Category and position of a character, derived from the Unicode Indic
/// properties the way HarfBuzz's table generator does it.
fn category(c: char) -> (u8, u8) {
    let u = c as u32;
    // Blocks HarfBuzz takes the Indic properties from.
    let known = matches!(u, 0x0000..=0x00ff | 0x0900..=0x0d7f | 0x1000..=0x109f | 0x1780..=0x17ff | 0x1cd0..=0x1cff | 0x2000..=0x209f | 0xa8e0..=0xa8ff | 0xa9e0..=0xa9ff | 0xaa60..=0xaa7f | 0x116d0..=0x116ff | 0x25cc);
    let (insc, inpc) = if known { (unicode::indic_syllabic(c), unicode::indic_positional(c)) } else { (d::INSC_OTHER, d::INPC_NOT_APPLICABLE) };
    let mut cat = match insc {
        d::INSC_AVAGRAHA => SYMBOL,
        d::INSC_BINDU | d::INSC_VISARGA | d::INSC_SYLLABLE_MODIFIER | d::INSC_GEMINATION_MARK => SM,
        d::INSC_BRAHMI_JOINING_NUMBER | d::INSC_NUMBER | d::INSC_NUMBER_JOINER | d::INSC_CONSONANT_PLACEHOLDER => PLACEHOLDER,
        d::INSC_CANTILLATION_MARK => A,
        d::INSC_CONSONANT | d::INSC_CONSONANT_DEAD | d::INSC_CONSONANT_HEAD_LETTER | d::INSC_CONSONANT_INITIAL_POSTFIXED => C,
        d::INSC_CONSONANT_FINAL | d::INSC_CONSONANT_MEDIAL | d::INSC_CONSONANT_SUBJOINED | d::INSC_CONSONANT_SUCCEEDING_REPHA => CM,
        d::INSC_CONSONANT_KILLER | d::INSC_PURE_KILLER | d::INSC_VOWEL_DEPENDENT => M,
        d::INSC_CONSONANT_PRECEDING_REPHA => REPHA,
        d::INSC_CONSONANT_WITH_STACKER => CS,
        d::INSC_INVISIBLE_STACKER | d::INSC_VIRAMA => H,
        d::INSC_JOINER => ZWJ,
        d::INSC_NON_JOINER => ZWNJ,
        d::INSC_NUKTA | d::INSC_TONE_MARK => N,
        d::INSC_REGISTER_SHIFTER => RS,
        d::INSC_VOWEL | d::INSC_VOWEL_INDEPENDENT => V,
        _ => X,
    };
    let side = match inpc {
        d::INPC_LEFT => PRE_C,
        d::INPC_TOP | d::INPC_TOP_AND_LEFT => ABOVE_C,
        d::INPC_BOTTOM | d::INPC_TOP_AND_BOTTOM | d::INPC_TOP_AND_BOTTOM_AND_LEFT | d::INPC_BOTTOM_AND_LEFT => BELOW_C,
        d::INPC_RIGHT | d::INPC_BOTTOM_AND_RIGHT | d::INPC_LEFT_AND_RIGHT | d::INPC_TOP_AND_BOTTOM_AND_RIGHT | d::INPC_TOP_AND_LEFT_AND_RIGHT | d::INPC_TOP_AND_RIGHT => POST_C,
        d::INPC_OVERSTRUCK => AFTER_MAIN,
        d::INPC_VISUAL_ORDER_LEFT => PRE_M,
        _ => END,
    };
    if cat == SM && inpc == d::INPC_NOT_APPLICABLE {
        cat = SMPST;
    }
    cat = match u {
        0xfe00..=0xfe0f => VS,
        0x2015 | 0x2022 | 0x25fb..=0x25fe | 0x09fc | 0x0c80 | 0x0d04 => PLACEHOLDER,
        0x0930 | 0x09b0 | 0x09f0 | 0x0a30 | 0x0ab0 | 0x0b30 | 0x0bb0 | 0x0c30 | 0x0cb0 | 0x0d30 => RA,
        0x0953 | 0x0954 | 0x11301..=0x11303 => SM,
        0x0a40 => MPST,
        0x0a72 | 0x0a73 | 0x1cf5 | 0x1cf6 => C,
        0x1ce2..=0x1ce8 | 0x1ced => A,
        0xa8f2..=0xa8f7 | 0x1ce9..=0x1cec | 0x1cee..=0x1cf1 => SYMBOL,
        0x0a51 => M,
        0x1133b | 0x1133c | 0x0afb | 0x0b55 => N,
        0x25cc => DOTTEDCIRCLE,
        _ => cat,
    };
    let mut pos = if matches!(cat, CM | SM | RS | H | M | MPST) { side } else { END };
    pos = match cat {
        C | CS | RA | CM | V | PLACEHOLDER | DOTTEDCIRCLE => BASE_C,
        M | MPST => matra_position(u, pos),
        SM | SMPST | A | SYMBOL => SMVD,
        _ => pos,
    };
    match u {
        0x0a51 => pos = BELOW_C,
        0x0b01 => pos = BEFORE_SUB,
        _ => {}
    }
    (cat, pos)
}

/// Where a matra goes, by which side it is on and its script.
fn matra_position(u: u32, side: u8) -> u8 {
    let block = match u {
        0x0900..=0x097f => b"Deva",
        0x0980..=0x09ff => b"Beng",
        0x0a00..=0x0a7f => b"Guru",
        0x0a80..=0x0aff => b"Gujr",
        0x0b00..=0x0b7f => b"Orya",
        0x0b80..=0x0bff => b"Taml",
        0x0c00..=0x0c7f => b"Telu",
        0x0c80..=0x0cff => b"Knda",
        0x0d00..=0x0d7f => b"Mlym",
        _ => b"Zyyy",
    };
    match (side, block) {
        (PRE_C, _) => PRE_M,
        (POST_C, b"Beng" | b"Guru" | b"Gujr" | b"Orya" | b"Taml" | b"Mlym") => AFTER_POST,
        (POST_C, b"Telu") if u <= 0x0c42 => BEFORE_SUB,
        (POST_C, b"Knda") if !(0x0cc3..=0x0cd6).contains(&u) => BEFORE_SUB,
        (POST_C, _) => AFTER_SUB,
        (ABOVE_C, b"Guru") => AFTER_POST,
        (ABOVE_C, b"Orya") => AFTER_MAIN,
        (ABOVE_C | BELOW_C, b"Telu" | b"Knda") => BEFORE_SUB,
        (ABOVE_C, _) => AFTER_SUB,
        (BELOW_C, b"Guru" | b"Gujr" | b"Taml" | b"Mlym") => AFTER_POST,
        (BELOW_C, _) => AFTER_SUB,
        _ => side,
    }
}

fn is_one_of(g: &Glyph, cats: &[u8]) -> bool {
    // Once ligated, a glyph's category no longer describes it.
    !g.ligated() && cats.contains(&g.cat)
}

fn is_joiner(g: &Glyph) -> bool {
    is_one_of(g, &[ZWJ, ZWNJ])
}

fn is_consonant(g: &Glyph) -> bool {
    is_one_of(g, &[C, CS, RA, CM, V, PLACEHOLDER, DOTTEDCIRCLE])
}

fn is_halant(g: &Glyph) -> bool {
    is_one_of(g, &[H])
}

fn is_matra(cat: u8) -> bool {
    cat == M || cat == MPST
}

/// The syllable grammar, run as sets of end positions (an NFA) over the
/// categories.
struct Grammar<'a>(&'a [u8]);

type Set = Vec<usize>;

fn union(a: &[usize], b: &[usize]) -> Set {
    let mut v: Set = a.iter().chain(b).copied().collect();
    v.sort_unstable();
    v.dedup();
    v
}

const SMS: [u8; 2] = [SM, SMPST];

impl Grammar<'_> {
    fn sym(&self, s: &[usize], cats: &[u8]) -> Set {
        s.iter().filter(|&&p| p < self.0.len() && cats.contains(&self.0[p])).map(|&p| p + 1).collect()
    }
    fn opt(&self, s: &[usize], f: impl Fn(&[usize]) -> Set) -> Set {
        union(s, &f(s))
    }
    fn star(&self, s: &[usize], f: impl Fn(&[usize]) -> Set) -> Set {
        let mut all = s.to_vec();
        let mut front = s.to_vec();
        while !front.is_empty() {
            let next: Set = f(&front).into_iter().filter(|p| !all.contains(p)).collect();
            all = union(&all, &next);
            front = next;
        }
        all
    }
    /// `n = (ZWNJ? RS)? (N N?)?`
    fn n(&self, s: &[usize]) -> Set {
        let s = self.opt(s, |x| self.sym(&self.opt(x, |y| self.sym(y, &[ZWNJ])), &[RS]));
        self.opt(&s, |x| self.opt(&self.sym(x, &[N]), |y| self.sym(y, &[N])))
    }
    fn z(&self, s: &[usize]) -> Set {
        self.sym(s, &[ZWJ, ZWNJ])
    }
    /// `reph = Ra H | Repha`
    fn reph(&self, s: &[usize]) -> Set {
        union(&self.sym(&self.sym(s, &[RA]), &[H]), &self.sym(s, &[REPHA]))
    }
    /// `cn = (C | Ra) ZWJ? n?`
    fn cn(&self, s: &[usize]) -> Set {
        let c = self.opt(&self.sym(s, &[C, RA]), |x| self.sym(x, &[ZWJ]));
        self.n(&c)
    }
    /// `matra_group = z* (M | sm? MPst) N? H?`
    fn matra_group(&self, s: &[usize]) -> Set {
        let a = self.star(s, |x| self.z(x));
        let b = union(&self.sym(&a, &[M]), &self.sym(&self.opt(&a, |x| self.sym(x, &SMS)), &[MPST]));
        let b = self.opt(&b, |x| self.sym(x, &[N]));
        self.opt(&b, |x| self.sym(x, &[H]))
    }
    /// `syllable_tail = (z? sm sm? ZWNJ?)? A*`
    fn syllable_tail(&self, s: &[usize]) -> Set {
        let a = self.opt(s, |x| {
            let y = self.sym(&self.opt(x, |w| self.z(w)), &SMS);
            let y = self.opt(&y, |w| self.sym(w, &SMS));
            self.opt(&y, |w| self.sym(w, &[ZWNJ]))
        });
        self.star(&a, |x| self.sym(x, &[A]))
    }
    /// `halant_group = z? H (ZWJ N?)?`
    fn halant_group(&self, s: &[usize]) -> Set {
        let a = self.sym(&self.opt(s, |x| self.z(x)), &[H]);
        self.opt(&a, |x| self.opt(&self.sym(x, &[ZWJ]), |y| self.sym(y, &[N])))
    }
    /// `(halant_group cn)* CM? (halant_group | H ZWNJ | matra_group*) syllable_tail`
    fn complex_tail(&self, s: &[usize]) -> Set {
        let a = self.star(s, |x| self.cn(&self.halant_group(x)));
        let b = self.opt(&a, |x| self.sym(x, &[CM]));
        let final_halant = union(&self.halant_group(&b), &self.sym(&self.sym(&b, &[H]), &[ZWNJ]));
        let c = union(&final_halant, &self.star(&b, |x| self.matra_group(x)));
        self.syllable_tail(&c)
    }
    /// The syllable at `p`: (length, type). The longest match wins, the
    /// earlier pattern on a tie, as in HarfBuzz's scanner.
    fn syllable(&self, p: usize) -> (usize, u8) {
        let s = vec![p];
        let consonant = self.complex_tail(&self.cn(&self.opt(&s, |x| self.sym(x, &[REPHA, CS]))));
        let vowel = {
            let b = self.n(&self.sym(&self.opt(&s, |x| self.reph(x)), &[V]));
            union(&self.sym(&b, &[ZWJ]), &self.complex_tail(&b))
        };
        let standalone = {
            let a = union(&self.sym(&self.opt(&s, |x| self.sym(x, &[REPHA, CS])), &[PLACEHOLDER]), &self.sym(&self.opt(&s, |x| self.reph(x)), &[DOTTEDCIRCLE]));
            self.complex_tail(&self.n(&a))
        };
        let symbol = self.syllable_tail(&self.opt(&self.sym(&s, &[SYMBOL]), |x| self.sym(x, &[N])));
        let smpst = self.sym(&s, &[SMPST]);
        let broken = self.complex_tail(&self.n(&self.opt(&s, |x| self.reph(x))));
        let mut best = (1, NON_INDIC_CLUSTER);
        let mut best_len = 0;
        for (set, kind) in [(consonant, CONSONANT_SYLLABLE), (vowel, VOWEL_SYLLABLE), (standalone, STANDALONE_CLUSTER), (symbol, SYMBOL_CLUSTER), (smpst, NON_INDIC_CLUSTER), (broken, BROKEN_CLUSTER)] {
            let len = set.last().map_or(0, |&e| e - p);
            if len > best_len {
                best_len = len;
                best = (len, kind);
            }
        }
        best
    }
}

/// The ranges of glyphs that share a syllable.
fn syllables(buf: &[Glyph]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=buf.len() {
        if i == buf.len() || buf[i].syllable != buf[start].syllable {
            out.push((start, i));
            start = i;
        }
    }
    out
}

/// Mark each glyph with its syllable: serial number (1 to 15, repeating)
/// in the high bits, type in the low.
fn find_syllables(buf: &mut [Glyph]) {
    let cats: Vec<u8> = buf.iter().map(|g| g.cat).collect();
    let grammar = Grammar(&cats);
    let (mut p, mut serial) = (0usize, 1u8);
    while p < cats.len() {
        let (len, kind) = grammar.syllable(p);
        for g in &mut buf[p..p + len] {
            g.syllable = serial << 4 | kind;
        }
        serial = if serial == 15 { 1 } else { serial + 1 };
        p += len;
    }
}

/// What the shaper knows about a font and script.
pub(crate) struct IndicPlan<'a> {
    font: &'a Font,
    script: Script,
    config: Config,
    old_spec: bool,
    zero_context: bool,
    virama: u16,
    rphf: &'a [PlannedLookup],
    pref: &'a [PlannedLookup],
    blwf: &'a [PlannedLookup],
    pstf: &'a [PlannedLookup],
    vatu: &'a [PlannedLookup],
    /// Masks of the per-glyph features the font has (0 when it lacks one).
    mask: [u32; 7],
}

const M_RPHF: usize = 0;
const M_PREF: usize = 1;
const M_BLWF: usize = 2;
const M_ABVF: usize = 3;
const M_HALF: usize = 4;
const M_PSTF: usize = 5;
const M_INIT: usize = 6;

impl<'a> IndicPlan<'a> {
    pub fn new(font: &'a Font, script: Script, plan: &'a Plan) -> IndicPlan<'a> {
        let config = config(script).expect("an Indic script");
        // Fonts for the original script tags (`deva`, not `dev2`) follow
        // the old specification.
        let old_spec = plan.script.is_none_or(|s| s[3] != b'2');
        let tags: [(&[u8; 4], u32); 7] = [(b"rphf", RPHF), (b"pref", PREF), (b"blwf", BLWF), (b"abvf", ABVF), (b"half", HALF), (b"pstf", PSTF), (b"init", INIT)];
        IndicPlan {
            font,
            script,
            config,
            old_spec,
            zero_context: !old_spec && script != Script::MALAYALAM,
            virama: font.glyph_index(config.virama).unwrap_or(0),
            rphf: plan.stage_lookups(b"rphf"),
            pref: plan.stage_lookups(b"pref"),
            blwf: plan.stage_lookups(b"blwf"),
            pstf: plan.stage_lookups(b"pstf"),
            vatu: plan.stage_lookups(b"vatu"),
            mask: tags.map(|(t, m)| if plan.has_feature(t) { m } else { 0 }),
        }
    }

    fn would(&self, lookups: &[PlannedLookup], glyphs: &[u16]) -> bool {
        ot::would_substitute(ot::Data(self.font.data()), &self.font.ot, lookups, glyphs, self.zero_context)
    }

    /// Categories and positions, before any lookup.
    pub fn categorize(&self, buf: &mut [Glyph]) {
        for g in buf.iter_mut() {
            (g.cat, g.pos) = category(char::from_u32(g.cp).unwrap_or('\0'));
        }
    }

    /// Called after each GSUB stage.
    pub fn pause(&self, stage: usize, buf: &mut Vec<Glyph>) {
        match stage {
            SYLLABLE_STAGE => find_syllables(buf),
            LOCALIZED_STAGE => self.initial_reordering(buf),
            LAST_BASIC_STAGE => self.final_reordering(buf),
            _ => {}
        }
    }

    fn consonant_position(&self, consonant: u16) -> u8 {
        let g = [self.virama, consonant, self.virama];
        let either = |l: &[PlannedLookup]| self.would(l, &g[..2]) || self.would(l, &g[1..]);
        if either(self.blwf) || either(self.vatu) {
            BELOW_C
        } else if either(self.pstf) || either(self.pref) {
            POST_C
        } else {
            BASE_C
        }
    }

    fn initial_reordering(&self, buf: &mut Vec<Glyph>) {
        if self.virama != 0 {
            for g in buf.iter_mut().filter(|g| g.pos == BASE_C) {
                g.pos = self.consonant_position(g.id);
            }
        }
        self.insert_dotted_circles(buf);
        for (start, end) in syllables(buf) {
            match buf[start].syllable & 0x0f {
                CONSONANT_SYLLABLE | VOWEL_SYLLABLE | STANDALONE_CLUSTER | BROKEN_CLUSTER => self.reorder_syllable(buf, start, end),
                _ => {}
            }
        }
    }

    /// A broken cluster (marks with nothing to sit on) gets a dotted circle
    /// as its base, after any repha.
    fn insert_dotted_circles(&self, buf: &mut Vec<Glyph>) {
        if !buf.iter().any(|g| g.syllable & 0x0f == BROKEN_CLUSTER) {
            return;
        }
        let Some(dc) = self.font.glyph_index('\u{25cc}') else { return };
        let mut out = Vec::with_capacity(buf.len() + 4);
        let mut last = 0u8;
        let mut i = 0;
        while i < buf.len() {
            let syl = buf[i].syllable;
            if syl != last && syl & 0x0f == BROKEN_CLUSTER {
                last = syl;
                let circle = Glyph { id: dc, cp: 0x25cc, cluster: buf[i].cluster, mask: buf[i].mask, syllable: syl, cat: DOTTEDCIRCLE, pos: END, ..Default::default() };
                while i < buf.len() && buf[i].syllable == last && buf[i].cat == REPHA {
                    out.push(buf[i]);
                    i += 1;
                }
                out.push(circle);
            } else {
                out.push(buf[i]);
                i += 1;
            }
        }
        *buf = out;
    }

    fn reorder_syllable(&self, buf: &mut [Glyph], start: usize, end: usize) {
        let mask = &self.mask;
        // Kannada Ra, Halant, ZWJ behaves like Ra, ZWJ, Halant.
        if self.script == Script::KANNADA && start + 3 <= end && is_one_of(&buf[start], &[RA]) && is_one_of(&buf[start + 1], &[H]) && is_one_of(&buf[start + 2], &[ZWJ]) {
            ot::merge_clusters(buf, start + 1, start + 3);
            buf.swap(start + 1, start + 2);
        }

        // 1. Find the base consonant, and whether an initial Ra is a reph.
        let mut base = end;
        let mut has_reph = false;
        let mut limit = start;
        let mode = self.config.reph_mode;
        if mask[M_RPHF] != 0 && start + 3 <= end && ((mode == RephMode::Implicit && !is_joiner(&buf[start + 2])) || (mode == RephMode::Explicit && buf[start + 2].cat == ZWJ)) {
            let g = [buf[start].id, buf[start + 1].id, buf[start + 2].id];
            if self.would(self.rphf, &g[..2]) || (mode == RephMode::Explicit && self.would(self.rphf, &g)) {
                limit += 2;
                while limit < end && is_joiner(&buf[limit]) {
                    limit += 1;
                }
                base = start;
                has_reph = true;
            }
        } else if mode == RephMode::LogicalRepha && buf[start].cat == REPHA {
            limit += 1;
            while limit < end && is_joiner(&buf[limit]) {
                limit += 1;
            }
            base = start;
            has_reph = true;
        }
        // From the end, the last consonant without a below- or post-base
        // form (post-base forms come after below-base ones).
        let mut i = end;
        let mut seen_below = false;
        loop {
            i -= 1;
            if is_consonant(&buf[i]) {
                if buf[i].pos != BELOW_C && (buf[i].pos != POST_C || seen_below) {
                    base = i;
                    break;
                }
                if buf[i].pos == BELOW_C {
                    seen_below = true;
                }
                base = i;
            } else if start < i && buf[i].cat == ZWJ && buf[i - 1].cat == H {
                // A ZWJ after a halant asks for a half form: stop here.
                break;
            }
            if i <= limit {
                break;
            }
        }
        if has_reph && base == start && limit - base <= 2 {
            // No other consonant: the Ra is the base.
            has_reph = false;
        }

        // 2. Positions, then sort.
        for g in &mut buf[start..base] {
            g.pos = g.pos.min(PRE_C);
        }
        if base < end {
            buf[base].pos = BASE_C;
        }
        if has_reph {
            buf[start].pos = RA_TO_BECOME_REPH;
        }
        if self.old_spec {
            // Old-spec fonts expect the first post-base halant after the
            // last consonant (Kannada: unless a halant is there already).
            let no_double = self.script == Script::KANNADA;
            if let Some(i) = (base + 1..end).find(|&i| buf[i].cat == H) {
                let mut j = end - 1;
                while j > i && !(is_consonant(&buf[j]) || (no_double && buf[j].cat == H)) {
                    j -= 1;
                }
                if buf[j].cat != H && j > i {
                    buf[i..=j].rotate_left(1);
                }
            }
        }
        // Marks move with the character before them.
        let mut last_pos = POS_START;
        for i in start..end {
            if matches!(buf[i].cat, ZWJ | ZWNJ | N | RS | CM | H) {
                buf[i].pos = last_pos;
                if buf[i].cat == H && buf[i].pos == PRE_M {
                    // A halant does not move with a left matra.
                    if let Some(j) = (start..i).rev().find(|&j| buf[j].pos != PRE_M) {
                        buf[i].pos = buf[j].pos;
                    }
                }
            } else if buf[i].pos != SMVD {
                if buf[i].cat == MPST && i > start && buf[i - 1].cat == SM {
                    buf[i - 1].pos = buf[i].pos;
                }
                last_pos = buf[i].pos;
            }
        }
        // Post-base consonants own what comes before them since the last
        // consonant or matra.
        let mut last = base;
        for i in base + 1..end {
            if is_consonant(&buf[i]) {
                let p = buf[i].pos;
                for g in &mut buf[last + 1..i] {
                    if g.pos < SMVD {
                        g.pos = p;
                    }
                }
                last = i;
            } else if is_matra(buf[i].cat) {
                last = i;
            }
        }

        let syllable = buf[start].syllable;
        for (k, g) in buf[start..end].iter_mut().enumerate() {
            g.syllable = k.min(255) as u8;
        }
        buf[start..end].sort_by_key(|g| g.pos);
        // Find the base again; a run of left matras is reversed back to
        // logical order.
        let (mut first_left, mut last_left) = (end, end);
        base = end;
        for (i, g) in buf.iter().enumerate().take(end).skip(start) {
            if g.pos == BASE_C {
                base = i;
                break;
            } else if g.pos == PRE_M {
                if first_left == end {
                    first_left = i;
                }
                last_left = i;
            }
        }
        if first_left < last_left {
            buf[first_left..=last_left].reverse();
            let mut i = first_left;
            for j in first_left..=last_left {
                if is_matra(buf[j].cat) {
                    buf[i..=j].reverse();
                    i = j + 1;
                }
            }
        }
        // Clusters of what moved across the base merge with it.
        if self.old_spec || end - start > 127 {
            ot::merge_clusters(buf, base, end);
        } else {
            for i in base..end {
                if buf[i].syllable == 255 {
                    continue;
                }
                let (mut min, mut max) = (i, i);
                let mut j = start + buf[i].syllable as usize;
                while j != i {
                    min = min.min(j);
                    max = max.max(j);
                    let next = start + buf[j].syllable as usize;
                    buf[j].syllable = 255;
                    j = next;
                }
                ot::merge_clusters(buf, base.max(min), max + 1);
            }
        }
        for g in &mut buf[start..end] {
            g.syllable = syllable;
        }

        // 3. Feature masks.
        let mut i = start;
        while i < end && buf[i].pos == RA_TO_BECOME_REPH {
            buf[i].mask |= mask[M_RPHF];
            i += 1;
        }
        let mut pre = mask[M_HALF];
        if !self.old_spec && self.config.blwf_pre {
            pre |= mask[M_BLWF];
        }
        for g in &mut buf[start..base] {
            g.mask |= pre;
        }
        let post = mask[M_BLWF] | mask[M_ABVF] | mask[M_PSTF];
        for g in buf[(base + 1).min(end)..end].iter_mut() {
            g.mask |= post;
        }
        if self.old_spec && self.script == Script::DEVANAGARI {
            // Old-spec eyelash Ra: below-base form for Ra, Halant before
            // the base (unless a ZWJ follows).
            for i in start..base.saturating_sub(1) {
                if buf[i].cat == RA && buf[i + 1].cat == H && (i + 2 == base || buf[i + 2].cat != ZWJ) {
                    buf[i].mask |= mask[M_BLWF];
                    buf[i + 1].mask |= mask[M_BLWF];
                }
            }
        }
        if mask[M_PREF] != 0 && base + 2 < end {
            // A Halant, Ra pair the font reorders before the base.
            for i in base + 1..end - 1 {
                if self.would(self.pref, &[buf[i].id, buf[i + 1].id]) {
                    buf[i].mask |= mask[M_PREF];
                    buf[i + 1].mask |= mask[M_PREF];
                    break;
                }
            }
        }
        // A ZWNJ keeps what precedes it (back to a consonant) from taking
        // a half form.
        for i in start + 1..end {
            if is_joiner(&buf[i]) && buf[i].cat == ZWNJ {
                let mut j = i;
                loop {
                    j -= 1;
                    buf[j].mask &= !mask[M_HALF];
                    if j <= start || is_consonant(&buf[j]) {
                        break;
                    }
                }
            }
        }
    }

    fn final_reordering(&self, buf: &mut [Glyph]) {
        if self.virama != 0 {
            // A halant that a ligature broke apart again is a halant.
            for g in buf.iter_mut() {
                if g.id == self.virama && g.ligated() && g.multiplied() {
                    g.cat = H;
                    g.props &= !(PROP_LIGATED | PROP_MULTIPLIED);
                }
            }
        }
        for (start, end) in syllables(buf) {
            self.final_syllable(buf, start, end);
        }
    }

    fn final_syllable(&self, buf: &mut [Glyph], start: usize, end: usize) {
        let mask = &self.mask;
        let mut try_pref = mask[M_PREF] != 0;
        let script = self.script;
        let no_half_forms = script == Script::MALAYALAM || script == Script::TAMIL;

        // Find the base again.
        let mut base = start;
        while base < end {
            if buf[base].pos >= BASE_C {
                if try_pref && base + 1 < end {
                    if let Some(i) = (base + 1..end).find(|&i| buf[i].mask & mask[M_PREF] != 0) {
                        if !(buf[i].substituted() && buf[i].ligated_and_didnt_multiply()) {
                            // A pref candidate the font did not form: the
                            // base is around here.
                            base = i;
                            while base < end && is_halant(&buf[base]) {
                                base += 1;
                            }
                            if base < end {
                                buf[base].pos = BASE_C;
                            }
                            try_pref = false;
                        }
                    }
                    if base == end {
                        break;
                    }
                }
                if script == Script::MALAYALAM {
                    // Skip over unformed below-base forms.
                    let mut i = base + 1;
                    while i < end {
                        while i < end && is_joiner(&buf[i]) {
                            i += 1;
                        }
                        if i == end || !is_halant(&buf[i]) {
                            break;
                        }
                        i += 1;
                        while i < end && is_joiner(&buf[i]) {
                            i += 1;
                        }
                        if i < end && is_consonant(&buf[i]) && buf[i].pos == BELOW_C {
                            base = i;
                            buf[base].pos = BASE_C;
                        }
                        i += 1;
                    }
                }
                if start < base && buf[base].pos > BASE_C {
                    base -= 1;
                }
                break;
            }
            base += 1;
        }
        if base == end && start < base && is_one_of(&buf[base - 1], &[ZWJ]) {
            base -= 1;
        }
        if base < end {
            while start < base && is_one_of(&buf[base], &[N, H]) {
                base -= 1;
            }
        }

        // Pre-base matras: after the last standalone halant, before the
        // main consonant.
        if start + 1 < end && start < base {
            let mut new_pos = if base == end { base - 2 } else { base - 1 };
            if !no_half_forms {
                loop {
                    while new_pos > start && !is_one_of(&buf[new_pos], &[M, MPST, H]) {
                        new_pos -= 1;
                    }
                    if is_halant(&buf[new_pos]) && buf[new_pos].pos != PRE_M {
                        // A halant followed by ZWJ makes a half form: keep
                        // looking before it.
                        if new_pos + 1 < end && buf[new_pos + 1].cat == ZWJ && new_pos > start {
                            new_pos -= 1;
                            continue;
                        }
                    } else {
                        new_pos = start;
                    }
                    break;
                }
            }
            if start < new_pos && buf[new_pos].pos != PRE_M {
                let mut i = new_pos;
                while i > start {
                    if buf[i - 1].pos == PRE_M {
                        let old = i - 1;
                        if old < base && base <= new_pos {
                            base -= 1;
                        }
                        buf[old..=new_pos].rotate_left(1);
                        ot::merge_clusters(buf, new_pos, end.min(base + 1));
                        new_pos -= 1;
                    }
                    i -= 1;
                }
            } else if let Some(i) = (start..base).find(|&i| buf[i].pos == PRE_M) {
                ot::merge_clusters(buf, i, end.min(base + 1));
            }
        }

        // Reph: moves if Ra, Halant formed one (or a logical repha did
        // not ligate).
        if start + 1 < end && buf[start].pos == RA_TO_BECOME_REPH && ((buf[start].cat == REPHA) ^ buf[start].ligated_and_didnt_multiply()) {
            let reph_pos = self.config.reph_pos;
            // After the first explicit halant before the main consonant.
            let after_halant = |buf: &[Glyph]| -> Option<usize> {
                let mut p = start + 1;
                while p < base && !is_halant(&buf[p]) {
                    p += 1;
                }
                if p < base && is_halant(&buf[p]) {
                    if p + 1 < base && is_joiner(&buf[p + 1]) {
                        p += 1;
                    }
                    Some(p)
                } else {
                    None
                }
            };
            let target = 'found: {
                if reph_pos != RephPos::AfterPost {
                    if let Some(p) = after_halant(buf) {
                        break 'found p;
                    }
                    if reph_pos == RephPos::AfterMain {
                        let mut p = base;
                        while p + 1 < end && buf[p + 1].pos <= AFTER_MAIN {
                            p += 1;
                        }
                        if p < end {
                            break 'found p;
                        }
                    }
                    if reph_pos == RephPos::AfterSub {
                        let mut p = base;
                        while p + 1 < end && !matches!(buf[p + 1].pos, POST_C | AFTER_POST | SMVD) {
                            p += 1;
                        }
                        if p < end {
                            break 'found p;
                        }
                    }
                }
                if let Some(p) = after_halant(buf) {
                    break 'found p;
                }
                // The end of the syllable, before final marks.
                let mut p = end - 1;
                while p > start && buf[p].pos == SMVD {
                    p -= 1;
                }
                if is_halant(&buf[p]) {
                    // Before a Matra, Halant so it can interact with it.
                    let mut i = base + 1;
                    while i < p {
                        if is_matra(buf[i].cat) {
                            p -= 1;
                        }
                        i += 1;
                    }
                }
                p
            };
            ot::merge_clusters(buf, start, target + 1);
            buf[start..=target].rotate_left(1);
            if start < base && base <= target {
                base -= 1;
            }
        }

        // A pre-base reordering form the font formed moves before the base.
        if try_pref && base + 1 < end {
            if let Some(i) = (base + 1..end).find(|&i| buf[i].mask & mask[M_PREF] != 0) {
                if buf[i].ligated_and_didnt_multiply() {
                    let mut new_pos = base;
                    if !no_half_forms {
                        while new_pos > start && !is_one_of(&buf[new_pos - 1], &[M, MPST, H]) {
                            new_pos -= 1;
                        }
                    }
                    if new_pos > start && is_halant(&buf[new_pos - 1]) && new_pos < end && is_joiner(&buf[new_pos]) {
                        new_pos += 1;
                    }
                    ot::merge_clusters(buf, new_pos, i + 1);
                    buf[new_pos..=i].rotate_right(1);
                }
            }
        }

        // `init` for a left matra at the start of a word.
        if buf[start].pos == PRE_M {
            let word_start = start == 0
                || char::from_u32(buf[start - 1].cp).is_none_or(|c| {
                    !matches!(Category::of(c), Category::Format | Category::Unassigned | Category::Letter | Category::NonspacingMark | Category::SpacingMark | Category::EnclosingMark)
                });
            if word_start {
                buf[start].mask |= mask[M_INIT];
            }
        }
    }
}
