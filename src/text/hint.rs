//! Light hinting: outlines fitted to the pixel grid vertically, so the
//! baseline, x-height, cap height and horizontal stems land on whole pixels
//! while widths and spacing keep their design. This is what fontconfig's
//! `hintslight` asks for and what FreeType's autofitter does in light mode
//! (`FT_LOAD_TARGET_LIGHT`), which KDE and GNOME use for text.
//!
//! The code is a port of that autofitter's Latin writing system (FreeType
//! 2.14.3: `aflatin.c`, `afhints.c` and the accent and tilde adjustments
//! of `afadjust.c`) for Latin, Greek and Cyrillic glyphs, vertical direction
//! only. It keeps FreeType's 26.6 and 16.16 fixed-point arithmetic, so the
//! hinted points equal FreeType's. Not ported: glyph coverage through
//! `GSUB` (glyphs without a character are taken as Latin). Glyphs of other
//! scripts are left unhinted.

use super::ttf::{CONIC, CUBIC, Font, ON, Points};
use crate::geom::Point;
use crate::render::path::Path;
use std::collections::HashMap;

// ---- FreeType's fixed-point helpers (ftcalc.c, ftobjs.h) ----

fn mul_fix(a: i64, b: i64) -> i64 {
    let ab = a * b;
    (ab + 0x8000 + (ab >> 63)) >> 16
}

fn div_fix(a: i64, b: i64) -> i64 {
    let neg = (a < 0) != (b < 0);
    let (a, b) = (a.unsigned_abs(), b.unsigned_abs());
    let q = ((a << 16) + (b >> 1)).checked_div(b).map_or(0x7fff_ffff, |q| q as i64);
    if neg { -q } else { q }
}

fn mul_div(a: i64, b: i64, c: i64) -> i64 {
    let neg = ((a < 0) != (b < 0)) != (c < 0);
    let (a, b, c) = (a.unsigned_abs(), b.unsigned_abs(), c.unsigned_abs());
    let d = (a * b + (c >> 1)).checked_div(c).map_or(0x7fff_ffff, |d| d as i64);
    if neg { -d } else { d }
}

fn pix_round(x: i64) -> i64 {
    (x + 32) & !63
}

/// `FT_Short` fields truncate.
fn short(x: i64) -> i64 {
    x as i16 as i64
}

// ---- Constants (afhints.h, aflatin.h) ----

const DIR_NONE: i8 = 4;
const DIR_RIGHT: i8 = 1;
const DIR_LEFT: i8 = -1;
const DIR_UP: i8 = 2;
const DIR_DOWN: i8 = -2;

const P_CONIC: u8 = 1;
const P_CUBIC: u8 = 2;
const P_CONTROL: u8 = P_CONIC | P_CUBIC;
const P_TOUCH: u8 = 8;
const P_WEAK: u8 = 16;
/// A stretched tilde's point, kept out of segments.
const P_IGNORE: u8 = 64;

const E_ROUND: u8 = 1;
const E_SERIF: u8 = 2;
const E_DONE: u8 = 4;
const E_NEUTRAL: u8 = 8;
const E_NO_BLUE: u8 = 16;

const B_ACTIVE: u8 = 1;
const B_TOP: u8 = 2;
const B_SUB_TOP: u8 = 4;
const B_NEUTRAL: u8 = 8;
/// The x-height zone, which scales the outline (`X_HEIGHT` in afblue.dat).
const B_ADJUSTMENT: u8 = 16;
const B_BOTTOM: u8 = 32;
const B_BOTTOM_SMALL: u8 = 64;

// Adjustment flags (afadjust.h).
const A_UP: u16 = 0x01;
const A_DOWN: u16 = 0x02;
const A_UP2: u16 = 0x04;
const A_DOWN2: u16 = 0x08;
const A_TILDE_TOP: u16 = 0x10;
const A_TILDE_BOTTOM: u16 = 0x20;
const A_TILDE_TOP2: u16 = 0x40;
const A_TILDE_BOTTOM2: u16 = 0x80;
const A_IGNORE_CAPITAL_TOP: u16 = 0x100;
const A_IGNORE_CAPITAL_BOTTOM: u16 = 0x200;
const A_IGNORE_SMALL_TOP: u16 = 0x400;
const A_IGNORE_SMALL_BOTTOM: u16 = 0x800;
const A_NO_HEIGHT_CHECK: u16 = 0x1000;

// ---- Scripts (afscript.h, afblue.dat, afranges.c) ----

struct Script {
    /// Characters for the standard stem width; the first in the font wins.
    standard: &'static [char],
    /// Blue zone character sets and their properties.
    blues: &'static [(&'static str, u8)],
    ranges: &'static [(u32, u32)],
    nonbase: &'static [(u32, u32)],
}

/// In FreeType's style order: a glyph reachable from several scripts takes
/// the first.
const SCRIPTS: [Script; 3] = [
    Script {
        standard: &['о', 'О'],
        blues: &[("БВЕПЗОСЭ", B_TOP), ("БВЕШЗОСЭ", B_BOTTOM), ("хпншезос", B_TOP | B_ADJUSTMENT), ("хпншезос", 0), ("руф", 0)],
        ranges: &[(0x0400, 0x04ff), (0x0500, 0x052f), (0x2de0, 0x2dff), (0xa640, 0xa69f), (0x1c80, 0x1c8f), (0x1e030, 0x1e08f)],
        nonbase: &[(0x0483, 0x0489), (0x2de0, 0x2dff), (0xa66f, 0xa67f), (0xa69e, 0xa69f)],
    },
    Script {
        standard: &['ο', 'Ο'],
        blues: &[("ΓΒΕΖΘΟΩ", B_TOP), ("ΒΔΖΞΘΟ", B_BOTTOM), ("βθδζλξ", B_TOP), ("αειοπστω", B_TOP | B_ADJUSTMENT), ("αειοπστω", 0), ("βγημρφχψ", 0)],
        ranges: &[(0x0370, 0x03ff), (0x1f00, 0x1fff)],
        nonbase: &[(0x037a, 0x037a), (0x0384, 0x0385), (0x1fbd, 0x1fc1), (0x1fcd, 0x1fcf), (0x1fdd, 0x1fdf), (0x1fed, 0x1fef), (0x1ffd, 0x1ffe)],
    },
    Script {
        standard: &['o', 'O', '0'],
        blues: &[("THEZOCQS", B_TOP), ("HEZLOCUS", B_BOTTOM), ("fijkdbh", B_TOP), ("uvxzoesc", B_TOP | B_ADJUSTMENT), ("nrxzoesc", B_BOTTOM_SMALL), ("pqgjy", 0)],
        ranges: &[
            (0x0020, 0x007f), (0x00a0, 0x00a9), (0x00ab, 0x00b1), (0x00b4, 0x00b8), (0x00bb, 0x00ff), (0x0100, 0x017f), (0x0180, 0x024f),
            (0x0250, 0x02af), (0x02b9, 0x02df), (0x02e5, 0x02ff), (0x0300, 0x036f), (0x1ab0, 0x1abe), (0x1d00, 0x1d2b), (0x1d6b, 0x1d77),
            (0x1d79, 0x1d7f), (0x1d80, 0x1d9a), (0x1dc0, 0x1dff), (0x1e00, 0x1eff), (0x2000, 0x206f), (0x20a0, 0x20b8), (0x20ba, 0x20cf),
            (0x2150, 0x218f), (0x2c60, 0x2c7b), (0x2c7e, 0x2c7f), (0x2e00, 0x2e7f), (0xa720, 0xa76f), (0xa771, 0xa7f0), (0xa7f2, 0xa7f7),
            (0xa7fa, 0xa7ff), (0xab30, 0xab5b), (0xab60, 0xab68), (0xab6a, 0xab6f), (0xfb00, 0xfb06), (0x1d400, 0x1d7ff), (0x1df00, 0x1dfff),
        ],
        nonbase: &[
            (0x005e, 0x0060), (0x007e, 0x007e), (0x00a8, 0x00a9), (0x00ae, 0x00b0), (0x00b4, 0x00b4), (0x00b8, 0x00b8), (0x00bc, 0x00be),
            (0x02b9, 0x02df), (0x02e5, 0x02ff), (0x0300, 0x036f), (0x1ab0, 0x1aeb), (0x1dc0, 0x1dff), (0x2017, 0x2017), (0x203e, 0x203e),
            (0xa788, 0xa788), (0xa7f8, 0xa7fa),
        ],
    },
];

const LATIN: u8 = 2;
/// `glyph_style` value of glyphs left unhinted.
const NO_STYLE: u8 = 0x7f;
/// Flag in `glyph_style`: a combining mark, not aligned to blue zones.
const NONBASE: u8 = 0x80;

fn in_ranges(r: &[(u32, u32)], c: u32) -> bool {
    r.iter().any(|&(a, b)| (a..=b).contains(&c))
}

// ---- Per-face analysis ----

#[derive(Clone, Copy, Debug)]
struct Blue {
    ref_org: i64,
    shoot_org: i64,
    ascender: i64,
    descender: i64,
    flags: u8,
}

/// A script's metrics in font units (`AF_LatinMetrics`, vertical axis).
#[derive(Debug)]
struct Style {
    upem: i64,
    /// Horizontal stem heights of the standard character, sorted.
    widths: Vec<i64>,
    edge_distance_threshold: i64,
    blues: Vec<Blue>,
}

/// What the hinter knows about a face: each glyph's script and the
/// scripts' metrics, found once.
#[derive(Debug)]
pub(crate) struct FaceHints {
    styles: Vec<Option<Style>>,
    glyph_style: Vec<u8>,
    adjust: HashMap<u16, u16>,
}

impl FaceHints {
    pub fn new(font: &Font) -> FaceHints {
        let n = font.num_glyphs() as usize;
        // Unmapped glyphs (ligatures, alternates) count as Latin.
        let mut glyph_style = vec![LATIN; n];
        let mut mapped = vec![false; n];
        let mut maps: Vec<(u32, u16)> = Vec::new();
        font.for_each_char(|c, g| maps.push((c, g)));
        for &(c, g) in &maps {
            let gi = g as usize;
            let s = SCRIPTS.iter().position(|s| in_ranges(s.ranges, c)).map_or(NO_STYLE, |s| s as u8);
            glyph_style[gi] = if mapped[gi] { glyph_style[gi].min(s) } else { s };
            mapped[gi] = true;
        }
        // As FreeType: each glyph takes the last of the table's characters
        // that maps to it, then that character's flags.
        let mut chars = HashMap::new();
        for &(c, _) in ADJUSTMENTS {
            if let Some(g) = char::from_u32(c).and_then(|ch| font.glyph_index(ch)) {
                chars.insert(g, c);
            }
        }
        let adjust = chars.into_iter().map(|(g, c)| (g, adjustment(c))).filter(|&(_, a)| a != 0).collect();
        for &(c, g) in &maps {
            let s = glyph_style[g as usize];
            if s < NO_STYLE && in_ranges(SCRIPTS[s as usize].nonbase, c) {
                glyph_style[g as usize] |= NONBASE;
            }
        }
        let styles = SCRIPTS.iter().map(|s| Style::new(font, s)).collect();
        FaceHints { styles, glyph_style, adjust }
    }
}

impl Style {
    fn new(font: &Font, script: &Script) -> Option<Style> {
        let upem = font.units_per_em as i64;
        let mut widths = Vec::new();
        // af_latin_metrics_init_widths (vertical axis only).
        if let Some(o) = script.standard.iter().find_map(|&c| font.glyph_index(c)).and_then(|g| font_points(font, g)) {
            let mut h = Glyph::load(&o, 0x10000, 0x10000, upem);
            h.compute_segments(upem);
            h.link_segments(upem, 0);
            for (i, s) in h.segs.iter().enumerate() {
                if let Some(l) = s.link {
                    if h.segs[l].link == Some(i) && l > i && widths.len() < 16 {
                        widths.push((s.pos - h.segs[l].pos).abs());
                    }
                }
            }
            sort_and_quantize_widths(&mut widths, upem / 100);
        }
        let stdw = widths.first().copied().unwrap_or(50 * upem / 2048);
        let blues = init_blues(font, script, upem);
        if blues.is_empty() {
            return None;
        }
        Some(Style { upem, widths, edge_distance_threshold: stdw / 5, blues })
    }
}

/// A glyph's points in integer font units.
struct IntOutline {
    pts: Vec<(i64, i64)>,
    tags: Vec<u8>,
    ends: Vec<usize>,
}

fn font_points(font: &Font, g: u16) -> Option<IntOutline> {
    let p = font.points(g)?;
    // A broken font's points are kept small enough that the fixed-point
    // products cannot overflow; real ones are far inside.
    let unit = |v: f32| (v.round() as i64).clamp(-(1 << 20), 1 << 20);
    Some(IntOutline { pts: p.pts.iter().map(|q| (unit(q.x), unit(q.y))).collect(), tags: p.tags, ends: p.ends })
}

/// af_sort_and_quantize_widths, quirks included.
fn sort_and_quantize_widths(t: &mut Vec<i64>, threshold: i64) {
    if t.is_empty() {
        // FreeType reads the zeroed first entry and counts it.
        t.push(0);
        return;
    }
    if t.len() == 1 {
        return;
    }
    t.sort();
    let count = t.len();
    let (mut cur_idx, mut cur_val) = (0, t[0]);
    let mut i = 1;
    while i < count {
        if t[i] - cur_val > threshold || i == count - 1 {
            if t[i] - cur_val <= threshold && i == count - 1 {
                i += 1;
            }
            let mut sum = 0;
            let mut j = cur_idx;
            while j < i {
                sum += t[j];
                t[j] = 0;
                j += 1;
            }
            t[cur_idx] = sum / j as i64;
            if i < count - 1 {
                cur_idx = i + 1;
                cur_val = t[cur_idx];
            }
        }
        i += 1;
    }
    let mut cur = 1;
    for i in 1..count {
        if t[i] != 0 {
            t[cur] = t[i];
            cur += 1;
        }
    }
    t.truncate(cur);
}

/// af_latin_metrics_init_blues: flat and round extremes of the zone's
/// characters give each zone's reference and overshoot heights.
fn init_blues(font: &Font, script: &Script, upem: i64) -> Vec<Blue> {
    let flat_threshold = upem / 14;
    let mut blues: Vec<Blue> = Vec::new();
    for &(chars, props) in script.blues {
        let top = props & (B_TOP | B_SUB_TOP) != 0;
        let (mut flats, mut rounds) = (Vec::new(), Vec::new());
        let (mut ascender, mut descender) = (0i64, 0i64);
        for c in chars.chars() {
            let Some(o) = font.glyph_index(c).and_then(|g| font_points(font, g)) else { continue };
            if o.pts.len() <= 2 {
                continue;
            }
            let pts = &o.pts;
            // Indices as in FreeType, where -1 means none yet.
            let (mut best_point, mut best_first, mut best_last) = (-1isize, -1isize, -1isize);
            let mut best_y = 0i64;
            let mut last: isize = -1;
            for &end in &o.ends {
                let first = last + 1;
                last = end as isize;
                if last <= first {
                    continue;
                }
                for pp in first..=last {
                    let y = pts[pp as usize].1;
                    if top {
                        if best_point < 0 || y > best_y {
                            best_point = pp;
                            best_y = y;
                            ascender = ascender.max(y);
                        } else {
                            descender = descender.min(y);
                        }
                    } else if best_point < 0 || y < best_y {
                        best_point = pp;
                        best_y = y;
                        descender = descender.min(y);
                    } else {
                        ascender = ascender.max(y);
                    }
                }
                if best_point > best_last {
                    best_first = first;
                    best_last = last;
                }
            }
            let mut round = false;
            if best_point >= 0 {
                let (best_point, best_first, best_last) = (best_point as usize, best_first as usize, best_last as usize);
                let best_x = pts[best_point].0;
                let on = |i: usize| o.tags[i] == ON;
                let (mut seg_first, mut seg_last) = (best_point, best_point);
                let (mut on_first, mut on_last) = if on(best_point) { (Some(best_point), Some(best_point)) } else { (None, None) };
                let mut prev = best_point;
                loop {
                    prev = if prev > best_first { prev - 1 } else { best_last };
                    let dist = (pts[prev].1 - best_y).abs();
                    if dist > 5 && (pts[prev].0 - best_x).abs() <= 20 * dist {
                        break;
                    }
                    seg_first = prev;
                    if on(prev) {
                        on_first = Some(prev);
                        on_last.get_or_insert(prev);
                    }
                    if prev == best_point {
                        break;
                    }
                }
                let mut next = best_point;
                loop {
                    next = if next < best_last { next + 1 } else { best_first };
                    let dist = (pts[next].1 - best_y).abs();
                    if dist > 5 && (pts[next].0 - best_x).abs() <= 20 * dist {
                        break;
                    }
                    seg_last = next;
                    if on(next) {
                        on_last = Some(next);
                        on_first.get_or_insert(next);
                    }
                    if next == best_point {
                        break;
                    }
                }
                round = match (on_first, on_last) {
                    (Some(f), Some(l)) if (pts[l].0 - pts[f].0).abs() > flat_threshold => false,
                    _ => !on(seg_first) || !on(seg_last),
                };
                if round && props & B_NEUTRAL != 0 {
                    continue;
                }
            }
            if round {
                rounds.push(best_y);
            } else {
                flats.push(best_y);
            }
        }
        if flats.is_empty() && rounds.is_empty() {
            continue;
        }
        rounds.sort();
        flats.sort();
        let (mut r, mut s) = match (flats.is_empty(), rounds.is_empty()) {
            (true, _) => (rounds[rounds.len() / 2], rounds[rounds.len() / 2]),
            (_, true) => (flats[flats.len() / 2], flats[flats.len() / 2]),
            _ => (flats[flats.len() / 2], rounds[rounds.len() / 2]),
        };
        // An overshoot on the wrong side of its reference takes the mean.
        if s != r && top != (s > r) {
            r = (s + r) / 2;
            s = r;
        }
        blues.push(Blue { ref_org: r, shoot_org: s, ascender, descender, flags: props });
    }
    // Zones must not overlap: sort by bottom, then lower tops that reach
    // into the next zone.
    let key = |b: &Blue| if b.flags & (B_TOP | B_SUB_TOP) != 0 { b.ref_org } else { b.shoot_org };
    let mut order: Vec<usize> = (0..blues.len()).collect();
    order.sort_by_key(|&i| key(&blues[i]));
    for w in order.windows(2) {
        let b = blues[w[1]];
        let bv = if b.flags & (B_TOP | B_SUB_TOP) != 0 { b.shoot_org } else { b.ref_org };
        let a = &mut blues[w[0]];
        if a.flags & (B_TOP | B_SUB_TOP) != 0 {
            a.shoot_org = a.shoot_org.min(bv);
        } else {
            a.ref_org = a.ref_org.min(bv);
        }
    }
    blues
}

// ---- Per-size scaling (af_latin_metrics_scale_dim) ----

#[derive(Clone, Copy, Debug)]
struct ScaledBlue {
    ref_org: i64,
    shoot_org: i64,
    ref_fit: i64,
    shoot_cur: i64,
    shoot_fit: i64,
    flags: u8,
}

struct Scaled {
    x_scale: i64,
    y_scale: i64,
    blues: Vec<ScaledBlue>,
}

fn scale(style: &Style, px: f32) -> Scaled {
    let size = (px * 64.0).round() as i64;
    let x_scale = div_fix(size, style.upem);
    let mut y_scale = x_scale;
    // Scale so the x-height lands on a whole pixel, unless that moves
    // anything by two pixels or more.
    if let Some(b) = style.blues.iter().find(|b| b.flags & B_ADJUSTMENT != 0) {
        let scaled = mul_fix(b.shoot_org, y_scale);
        let fitted = (scaled + 40) & !63;
        if scaled != fitted {
            let new_scale = mul_div(y_scale, fitted, scaled);
            let mut max_height = style.upem;
            for b in &style.blues {
                max_height = max_height.max(b.ascender).max(-b.descender);
            }
            let dist = mul_fix(max_height, new_scale - y_scale);
            if -128 < dist && dist < 128 {
                y_scale = new_scale;
            }
        }
    }
    let blues = style
        .blues
        .iter()
        .map(|b| {
            let (ref_cur, shoot_cur) = (mul_fix(b.ref_org, y_scale), mul_fix(b.shoot_org, y_scale));
            let mut s = ScaledBlue { ref_org: b.ref_org, shoot_org: b.shoot_org, ref_fit: ref_cur, shoot_cur, shoot_fit: shoot_cur, flags: b.flags & !B_ACTIVE };
            // A zone is active if it is at most 3/4 pixel tall.
            let dist = mul_fix(b.ref_org - b.shoot_org, y_scale);
            if (-48..=48).contains(&dist) {
                let d = dist.abs();
                let d2 = if d < 32 { 0 } else if d < 48 { 32 } else { 64 };
                s.ref_fit = pix_round(ref_cur);
                s.shoot_fit = s.ref_fit - if dist < 0 { -d2 } else { d2 };
                s.flags |= B_ACTIVE;
            }
            s
        })
        .collect();
    // (Sub-top zones, which these scripts lack, would be checked for
    // overlaps here.)
    Scaled { x_scale, y_scale, blues }
}

// ---- Glyph analysis (afhints.c, aflatin.c) ----

#[derive(Clone, Copy, Default)]
struct Pt {
    fx: i64,
    fy: i64,
    oy: i64,
    x: i64,
    y: i64,
    u: i64,
    v: i64,
    flags: u8,
    in_dir: i8,
    out_dir: i8,
    next: usize,
    prev: usize,
    /// Next and previous non-near points (FreeType's `u` and `v` during
    /// loading).
    nu: usize,
    pv: usize,
}

#[derive(Clone, Copy)]
struct Seg {
    dir: i8,
    flags: u8,
    pos: i64,
    delta: i64,
    min_coord: i64,
    max_coord: i64,
    height: i64,
    score: i64,
    link: Option<usize>,
    serif: Option<usize>,
    first: usize,
    last: usize,
    edge: Option<usize>,
    edge_next: usize,
}

const SEG0: Seg = Seg { dir: 0, flags: 0, pos: 0, delta: 0, min_coord: 0, max_coord: 0, height: 0, score: 32000, link: None, serif: None, first: 0, last: 0, edge: None, edge_next: 0 };

#[derive(Clone, Copy)]
struct Edge {
    fpos: i64,
    opos: i64,
    pos: i64,
    flags: u8,
    dir: i8,
    scale: i64,
    link: Option<usize>,
    serif: Option<usize>,
    /// The fitted height of the blue zone edge the edge aligns to.
    blue: Option<i64>,
    first: usize,
    last: usize,
}

struct Glyph {
    p: Vec<Pt>,
    /// First point of each contour.
    contours: Vec<usize>,
    /// Direction of the outer contours' horizontal runs.
    major_dir: i8,
    segs: Vec<Seg>,
    edges: Vec<Edge>,
}

fn direction(dx: i64, dy: i64) -> i8 {
    let (dir, ll, ss) = if dy >= dx {
        if dy >= -dx { (DIR_UP, dy, dx) } else { (DIR_LEFT, -dx, dy) }
    } else if dy >= -dx {
        (DIR_RIGHT, dx, dy)
    } else {
        (DIR_DOWN, -dy, dx)
    };
    if ll <= 14 * ss.abs() { DIR_NONE } else { dir }
}

fn corner_is_flat(in_x: i64, in_y: i64, out_x: i64, out_y: i64) -> bool {
    let hypot = |x: i64, y: i64| {
        let (x, y) = (x.abs(), y.abs());
        if x > y { x + ((3 * y) >> 3) } else { y + ((3 * x) >> 3) }
    };
    let (d_in, d_out, d_hypot) = (hypot(in_x, in_y), hypot(out_x, out_y), hypot(in_x + out_x, in_y + out_y));
    d_in + d_out - d_hypot < d_hypot >> 4
}

/// FT_Outline_Get_Orientation: whether the outer contours run counter-
/// clockwise (PostScript) rather than clockwise (TrueType).
fn is_postscript(o: &IntOutline) -> bool {
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for &(x, y) in &o.pts {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    if x0 == x1 || y0 == y1 || x0 < -0x100_0000 || y0 < -0x100_0000 || x1 > 0x100_0000 || y1 > 0x100_0000 {
        return false;
    }
    let msb = |v: i64| 63 - (v as u64 | 1).leading_zeros() as i64;
    let xs = (msb(x1.abs() | x0.abs()) - 14).max(0);
    let ys = (msb(y1 - y0) - 14).max(0);
    let mut area = 0i64;
    let mut first = 0;
    for &last in &o.ends {
        let mut prev = (o.pts[last].0 >> xs, o.pts[last].1 >> ys);
        for &(x, y) in &o.pts[first..=last] {
            let cur = (x >> xs, y >> ys);
            area += (cur.1 - prev.1) * (cur.0 + prev.0);
            prev = cur;
        }
        first = last + 1;
    }
    area > 0
}

impl Glyph {
    /// af_glyph_hints_reload: scale the points, link the contours, find
    /// each point's in and out directions and which points are weak.
    fn load(o: &IntOutline, x_scale: i64, y_scale: i64, upem: i64) -> Glyph {
        let n = o.pts.len();
        let mut p = vec![Pt::default(); n];
        let mut contours = Vec::with_capacity(o.ends.len());
        let mut start = 0;
        for &end in &o.ends {
            contours.push(start);
            for (i, (&(fx, fy), &tag)) in o.pts.iter().zip(&o.tags).enumerate().take(end + 1).skip(start) {
                let flags = match tag {
                    CONIC => P_CONIC,
                    CUBIC => P_CUBIC,
                    _ => 0,
                };
                let (ox, oy) = (mul_fix(fx, x_scale), mul_fix(fy, y_scale));
                p[i] = Pt { fx, fy, oy, x: ox, y: oy, flags, in_dir: DIR_NONE, out_dir: DIR_NONE, prev: if i == start { end } else { i - 1 }, next: if i == end { start } else { i + 1 }, nu: i, pv: i, ..Pt::default() };
            }
            start = end + 1;
        }
        let major_dir = if is_postscript(o) { DIR_RIGHT } else { DIR_LEFT };

        let near_limit = 20 * upem / 2048;
        let near_limit2 = 2 * near_limit - 1;
        for &c0 in &contours {
            // Start at a point that is not near its predecessor.
            let (mut point, mut prev) = (c0, p[c0].prev);
            while prev != c0 {
                if (p[point].fx - p[prev].fx).abs() + (p[point].fy - p[prev].fy).abs() >= near_limit2 {
                    break;
                }
                point = prev;
                prev = p[prev].prev;
            }
            let first = point;
            let mut curr = first;
            p[curr].nu = first;
            p[first].pv = curr;
            let (mut out_x, mut out_y) = (0, 0);
            let mut next = first;
            loop {
                let point = next;
                next = p[point].next;
                out_x += p[next].fx - p[point].fx;
                out_y += p[next].fy - p[point].fy;
                if out_x.abs() + out_y.abs() < near_limit {
                    p[next].flags |= P_WEAK;
                    if next == first {
                        break;
                    }
                    continue;
                }
                p[curr].nu = next;
                p[next].pv = curr;
                let out_dir = direction(out_x, out_y);
                p[curr].out_dir = out_dir;
                curr = p[curr].next;
                while curr != next {
                    p[curr].in_dir = out_dir;
                    p[curr].out_dir = out_dir;
                    curr = p[curr].next;
                }
                p[next].in_dir = out_dir;
                p[curr].nu = first;
                p[first].pv = curr;
                out_x = 0;
                out_y = 0;
                if next == first {
                    break;
                }
            }
        }
        // Runs of diagonal vectors into one quadrant act as one vector.
        for i in 0..n {
            if p[i].flags & P_WEAK != 0 || p[i].in_dir != DIR_NONE || p[i].out_dir != DIR_NONE {
                continue;
            }
            let (nu, pv) = (p[i].nu, p[i].pv);
            let (in_x, in_y) = (p[i].fx - p[pv].fx, p[i].fy - p[pv].fy);
            let (out_x, out_y) = (p[nu].fx - p[i].fx, p[nu].fy - p[i].fy);
            if (in_x ^ out_x) >= 0 && (in_y ^ out_y) >= 0 {
                p[i].flags |= P_WEAK;
                p[pv].nu = nu;
                p[nu].pv = pv;
            }
        }
        for i in 0..n {
            if p[i].flags & P_WEAK != 0 {
                continue;
            }
            let weak = if p[i].flags & P_CONTROL != 0 {
                true
            } else if p[i].out_dir == p[i].in_dir {
                if p[i].out_dir != DIR_NONE {
                    true
                } else {
                    let (nu, pv) = (p[i].nu, p[i].pv);
                    let flat = corner_is_flat(p[i].fx - p[pv].fx, p[i].fy - p[pv].fy, p[nu].fx - p[i].fx, p[nu].fy - p[i].fy);
                    if flat {
                        p[pv].nu = nu;
                        p[nu].pv = pv;
                    }
                    flat
                }
            } else {
                p[i].in_dir == -p[i].out_dir
            };
            if weak {
                p[i].flags |= P_WEAK;
            }
        }
        Glyph { p, contours, major_dir, segs: Vec::new(), edges: Vec::new() }
    }

    /// af_latin_hints_compute_segments: horizontal runs of the contours.
    fn compute_segments(&mut self, upem: i64) {
        let p = &mut self.p;
        let segs = &mut self.segs;
        let flat_threshold = upem / 14;
        let major = DIR_RIGHT;
        let mut segment_dir = major;
        segs.clear();
        for q in p.iter_mut() {
            q.u = q.fy;
            q.v = q.fx;
        }
        for &c0 in &self.contours {
            let mut point = c0;
            let mut last = p[point].prev;
            let mut on_edge = false;
            let (mut min_pos, mut max_pos, mut min_coord, mut max_coord) = (32000i64, -32000i64, 32000i64, -32000i64);
            let (mut min_flags, mut max_flags) = (0u8, 0u8);
            let (mut min_on_coord, mut max_on_coord) = (32000i64, -32000i64);
            let mut prev_segment: Option<usize> = None;
            let (mut prev_min_pos, mut prev_max_pos, mut prev_min_coord, mut prev_max_coord) = (min_pos, max_pos, min_coord, max_coord);
            let (mut prev_min_flags, mut prev_max_flags) = (min_flags, max_flags);
            let (mut prev_min_on_coord, mut prev_max_on_coord) = (min_on_coord, max_on_coord);
            let mut segment: Option<usize> = None;
            if p[point].flags & P_IGNORE == 0 && p[last].out_dir.abs() == major && p[point].out_dir.abs() == major {
                // Already on an edge: find its start.
                last = point;
                loop {
                    point = p[point].prev;
                    if p[point].out_dir.abs() != major {
                        point = p[point].next;
                        break;
                    }
                    if point == last {
                        break;
                    }
                }
            }
            last = point;
            let mut passed = false;
            loop {
                if on_edge {
                    let (u, v, f) = (p[point].u, p[point].v, p[point].flags);
                    min_pos = min_pos.min(u);
                    max_pos = max_pos.max(u);
                    if v < min_coord {
                        min_coord = v;
                        min_flags = f;
                    }
                    if v > max_coord {
                        max_coord = v;
                        max_flags = f;
                    }
                    if f & P_CONTROL == 0 {
                        min_on_coord = min_on_coord.min(v);
                        max_on_coord = max_on_coord.max(v);
                    }
                    if p[point].flags & P_IGNORE != 0 || p[point].out_dir != segment_dir || point == last {
                        let sg = segment.expect("on an edge");
                        let round = (min_flags | max_flags) & P_CONTROL != 0 && max_on_coord - min_on_coord < flat_threshold;
                        match prev_segment {
                            Some(ps) if p[point].flags & P_IGNORE == 0 && segs[sg].first == segs[ps].last => {
                                // The new segment starts where the previous
                                // ends: merge them.
                                if p[segs[ps].last].in_dir == p[point].in_dir {
                                    min_pos = min_pos.min(prev_min_pos);
                                    max_pos = max_pos.max(prev_max_pos);
                                    if prev_min_coord < min_coord {
                                        min_coord = prev_min_coord;
                                        min_flags = prev_min_flags;
                                    }
                                    if prev_max_coord > max_coord {
                                        max_coord = prev_max_coord;
                                        max_flags = prev_max_flags;
                                    }
                                    min_on_coord = min_on_coord.min(prev_min_on_coord);
                                    max_on_coord = max_on_coord.max(prev_max_on_coord);
                                    let s = &mut segs[ps];
                                    s.last = point;
                                    s.pos = short((min_pos + max_pos) >> 1);
                                    s.delta = short((max_pos - min_pos) >> 1);
                                    if (min_flags | max_flags) & P_CONTROL != 0 && max_on_coord - min_on_coord < flat_threshold {
                                        s.flags |= E_ROUND;
                                    } else {
                                        s.flags &= !E_ROUND;
                                    }
                                    s.min_coord = short(min_coord);
                                    s.max_coord = short(max_coord);
                                    s.height = short(s.max_coord - s.min_coord);
                                } else if (prev_max_coord - prev_min_coord).abs() > (max_coord - min_coord).abs() {
                                    // Keep the longer, previous segment.
                                    prev_min_pos = prev_min_pos.min(min_pos);
                                    prev_max_pos = prev_max_pos.max(max_pos);
                                    let s = &mut segs[ps];
                                    s.last = point;
                                    s.pos = short((prev_min_pos + prev_max_pos) >> 1);
                                    s.delta = short((prev_max_pos - prev_min_pos) >> 1);
                                } else {
                                    min_pos = min_pos.min(prev_min_pos);
                                    max_pos = max_pos.max(prev_max_pos);
                                    let s = &mut segs[sg];
                                    s.last = point;
                                    s.pos = short((min_pos + max_pos) >> 1);
                                    s.delta = short((max_pos - min_pos) >> 1);
                                    if round {
                                        s.flags |= E_ROUND;
                                    }
                                    s.min_coord = short(min_coord);
                                    s.max_coord = short(max_coord);
                                    s.height = short(s.max_coord - s.min_coord);
                                    segs[ps] = segs[sg];
                                    (prev_min_pos, prev_max_pos, prev_min_coord, prev_max_coord) = (min_pos, max_pos, min_coord, max_coord);
                                    (prev_min_flags, prev_max_flags, prev_min_on_coord, prev_max_on_coord) = (min_flags, max_flags, min_on_coord, max_on_coord);
                                }
                                segs.pop();
                            }
                            _ => {
                                let s = &mut segs[sg];
                                s.last = point;
                                s.pos = short((min_pos + max_pos) >> 1);
                                s.delta = short((max_pos - min_pos) >> 1);
                                if round {
                                    s.flags |= E_ROUND;
                                }
                                s.min_coord = short(min_coord);
                                s.max_coord = short(max_coord);
                                s.height = short(s.max_coord - s.min_coord);
                                prev_segment = Some(sg);
                                (prev_min_pos, prev_max_pos, prev_min_coord, prev_max_coord) = (min_pos, max_pos, min_coord, max_coord);
                                (prev_min_flags, prev_max_flags, prev_min_on_coord, prev_max_on_coord) = (min_flags, max_flags, min_on_coord, max_on_coord);
                            }
                        }
                        on_edge = false;
                        segment = None;
                    }
                }
                if point == last {
                    if passed {
                        break;
                    }
                    passed = true;
                }
                if p[point].flags & P_IGNORE == 0 && !on_edge && (p[point].out_dir.abs() == major || point == p[point].prev) {
                    if segs.len() > 1000 {
                        segs.clear();
                        return;
                    }
                    segment_dir = p[point].out_dir;
                    segs.push(Seg { dir: segment_dir, first: point, last: point, ..SEG0 });
                    let sg = segs.len() - 1;
                    let (u, v, f) = (p[point].u, p[point].v, p[point].flags);
                    (min_pos, max_pos, min_coord, max_coord) = (u, u, v, v);
                    (min_flags, max_flags) = (f, f);
                    (min_on_coord, max_on_coord) = if f & P_CONTROL != 0 { (32000, -32000) } else { (v, v) };
                    on_edge = true;
                    segment = Some(sg);
                    if point == p[point].prev {
                        // A one-point contour.
                        let s = &mut segs[sg];
                        s.pos = short(min_pos);
                        if f & P_CONTROL != 0 {
                            s.flags |= E_ROUND;
                        }
                        s.min_coord = short(v);
                        s.max_coord = short(v);
                        s.height = 0;
                        on_edge = false;
                        segment = None;
                    }
                }
                point = p[point].next;
            }
        }
        // Lengthen segments by half their neighbouring slopes, so serifs
        // are told apart.
        for s in segs.iter_mut() {
            let (first, last) = (s.first, s.last);
            let (fv, lv) = (p[first].v, p[last].v);
            let (pv, nv) = (p[p[first].prev].v, p[p[last].next].v);
            if fv < lv {
                if pv < fv {
                    s.height = short(s.height + ((fv - pv) >> 1));
                }
                if nv > lv {
                    s.height = short(s.height + ((nv - lv) >> 1));
                }
            } else {
                if pv > fv {
                    s.height = short(s.height + ((pv - fv) >> 1));
                }
                if nv < lv {
                    s.height = short(s.height + ((lv - nv) >> 1));
                }
            }
        }
    }

    /// af_latin_hints_link_segments: pair segments into stems, and mark
    /// serifs.
    fn link_segments(&mut self, upem: i64, max_width: i64) {
        let segs = &mut self.segs;
        let len_threshold = (8 * upem / 2048).max(1);
        let len_score = 6000 * upem / 2048;
        let dist_score = 3000;
        for s1 in 0..segs.len() {
            if segs[s1].dir != self.major_dir {
                continue;
            }
            for s2 in 0..segs.len() {
                let (a, b) = (segs[s1], segs[s2]);
                if a.dir + b.dir != 0 || b.pos <= a.pos {
                    continue;
                }
                let len = a.max_coord.min(b.max_coord) - a.min_coord.max(b.min_coord);
                if len < len_threshold {
                    continue;
                }
                let dist = b.pos - a.pos;
                let dist_demerit = if max_width != 0 {
                    let delta = (dist << 10) / max_width - (1 << 10);
                    if delta > 10000 {
                        32000
                    } else if delta > 0 {
                        delta * delta / dist_score
                    } else {
                        0
                    }
                } else {
                    dist
                };
                let score = dist_demerit + len_score / len;
                if score < segs[s1].score {
                    segs[s1].score = score;
                    segs[s1].link = Some(s2);
                }
                if score < segs[s2].score {
                    segs[s2].score = score;
                    segs[s2].link = Some(s1);
                }
            }
        }
        for s1 in 0..segs.len() {
            if let Some(s2) = segs[s1].link {
                if segs[s2].link != Some(s1) {
                    segs[s1].link = None;
                    segs[s1].serif = segs[s2].link;
                }
            }
        }
    }

    /// af_latin_hints_compute_edges: segments at about the same height
    /// form an edge.
    fn compute_edges(&mut self, y_scale: i64, edge_distance_threshold: i64) {
        let segs = &mut self.segs;
        let edges = &mut self.edges;
        edges.clear();
        let segment_width_threshold = div_fix(32, y_scale);
        let threshold = div_fix(mul_fix(edge_distance_threshold, y_scale).min(16), y_scale);
        let major = self.major_dir;
        for sg in 0..segs.len() {
            let s = segs[sg];
            if s.height < 0 || s.delta > segment_width_threshold || s.dir == DIR_NONE {
                continue;
            }
            match edges.iter().position(|e| (s.pos - e.fpos).abs() < threshold && e.dir == s.dir) {
                Some(f) => {
                    segs[sg].edge_next = edges[f].first;
                    segs[edges[f].last].edge_next = sg;
                    edges[f].last = sg;
                }
                None => {
                    let mut i = edges.len();
                    while i > 0 && edges[i - 1].fpos >= s.pos && !(edges[i - 1].fpos == s.pos && s.dir == major) {
                        i -= 1;
                    }
                    let opos = mul_fix(s.pos, y_scale);
                    edges.insert(i, Edge { fpos: s.pos, opos, pos: opos, flags: 0, dir: s.dir, scale: 0, link: None, serif: None, blue: None, first: sg, last: sg });
                    segs[sg].edge_next = sg;
                }
            }
        }
        // One-point segments join an edge where they lie, if any.
        for sg in 0..segs.len() {
            if segs[sg].dir != DIR_NONE {
                continue;
            }
            if let Some(f) = edges.iter().position(|e| (segs[sg].pos - e.fpos).abs() < threshold) {
                segs[sg].edge_next = edges[f].first;
                segs[edges[f].last].edge_next = sg;
                edges[f].last = sg;
            }
        }
        for (e, edge) in edges.iter().enumerate() {
            let mut s = edge.first;
            loop {
                segs[s].edge = Some(e);
                s = segs[s].edge_next;
                if s == edge.first {
                    break;
                }
            }
        }
        for e in 0..edges.len() {
            let (mut is_round, mut is_straight) = (0, 0);
            let mut s = edges[e].first;
            loop {
                if segs[s].flags & E_ROUND != 0 {
                    is_round += 1;
                } else {
                    is_straight += 1;
                }
                let is_serif = segs[s].serif.is_some_and(|sr| segs[sr].edge.is_some_and(|se| se != e));
                if segs[s].link.is_some_and(|l| segs[l].edge.is_some()) || is_serif {
                    let (mut edge2, seg2) = if is_serif { (edges[e].serif, segs[s].serif.unwrap_or(s)) } else { (edges[e].link, segs[s].link.unwrap_or(s)) };
                    match edge2 {
                        Some(e2) => {
                            if (segs[s].pos - segs[seg2].pos).abs() < (edges[e].fpos - edges[e2].fpos).abs() {
                                edge2 = segs[seg2].edge;
                            }
                        }
                        None => edge2 = segs[seg2].edge,
                    }
                    if is_serif {
                        edges[e].serif = edge2;
                        if let Some(e2) = edge2 {
                            edges[e2].flags |= E_SERIF;
                        }
                    } else {
                        edges[e].link = edge2;
                    }
                }
                s = segs[s].edge_next;
                if s == edges[e].first {
                    break;
                }
            }
            edges[e].flags = if is_round > 0 && is_round >= is_straight { E_ROUND } else { 0 };
            if edges[e].serif.is_some() && edges[e].link.is_some() {
                edges[e].serif = None;
            }
        }
    }

    /// af_latin_hints_compute_blue_edges: the blue zone edge each edge is
    /// close enough to snap to.
    fn compute_blue_edges(&mut self, upem: i64, sc: &Scaled) {
        for e in self.edges.iter_mut() {
            if e.flags & E_NO_BLUE != 0 {
                continue;
            }
            let mut best_dist = mul_fix(upem / 40, sc.y_scale).min(32);
            let mut best: Option<(i64, bool)> = None;
            for b in sc.blues.iter().filter(|b| b.flags & B_ACTIVE != 0) {
                let is_top = b.flags & (B_TOP | B_SUB_TOP) != 0;
                let is_neutral = b.flags & B_NEUTRAL != 0;
                let is_major = e.dir == self.major_dir;
                if !(is_top ^ is_major || is_neutral) {
                    continue;
                }
                let dist = mul_fix((e.fpos - b.ref_org).abs(), sc.y_scale);
                if dist < best_dist {
                    best_dist = dist;
                    best = Some((b.ref_fit, is_neutral));
                }
                if e.flags & E_ROUND != 0 && dist != 0 && !is_neutral {
                    let is_under_ref = e.fpos < b.ref_org;
                    if is_top ^ is_under_ref {
                        let dist = mul_fix((e.fpos - b.shoot_org).abs(), sc.y_scale);
                        if dist < best_dist {
                            best_dist = dist;
                            best = Some((b.shoot_fit, is_neutral));
                        }
                    }
                }
            }
            if let Some((fit, neutral)) = best {
                e.blue = Some(fit);
                if neutral {
                    e.flags |= E_NEUTRAL;
                }
            }
        }
    }

    /// af_latin_hint_edges in light mode, where stems keep their heights:
    /// blue edges snap to their zones, other stems to the nearest pixel
    /// keeping their order, and lone edges follow their neighbours.
    fn hint_edges(&mut self) {
        let edges = &mut self.edges;
        let n = edges.len();
        let mut anchor: Option<usize> = None;
        let mut has_non_stem_edges = false;
        let align_linked = |edges: &mut Vec<Edge>, base: usize, stem: usize| {
            edges[stem].pos = edges[base].pos + (edges[stem].opos - edges[base].opos);
        };
        for e in 0..n {
            if edges[e].flags & E_DONE != 0 {
                continue;
            }
            let mut edge2 = edges[e].link;
            if let Some(e2) = edge2.filter(|&e2| edges[e].blue.is_some() && edges[e2].blue.is_some()) {
                // Of a neutral and a normal zone, keep the normal one.
                if edges[e2].flags & E_NEUTRAL != 0 {
                    edges[e2].blue = None;
                    edges[e2].flags &= !E_NEUTRAL;
                } else if edges[e].flags & E_NEUTRAL != 0 {
                    edges[e].blue = None;
                    edges[e].flags &= !E_NEUTRAL;
                }
            }
            let mut blue = edges[e].blue;
            let edge1 = if blue.is_some() {
                e
            } else if let Some(e2) = edge2.filter(|&e2| edges[e2].blue.is_some()) {
                blue = edges[e2].blue;
                edge2 = Some(e);
                e2
            } else {
                continue;
            };
            edges[edge1].pos = blue.unwrap_or(edges[edge1].pos);
            edges[edge1].flags |= E_DONE;
            if let Some(e2) = edge2.filter(|&e2| edges[e2].blue.is_none()) {
                align_linked(edges, edge1, e2);
                edges[e2].flags |= E_DONE;
            }
            anchor.get_or_insert(e);
        }
        let offsets = |len: i64| if len <= 64 { (32, 32) } else { (38, 26) };
        for e in 0..n {
            if edges[e].flags & E_DONE != 0 {
                continue;
            }
            let Some(e2) = edges[e].link else {
                has_non_stem_edges = true;
                continue;
            };
            if edges[e2].blue.is_some() {
                align_linked(edges, e2, e);
                edges[e].flags |= E_DONE;
                continue;
            }
            let org_len = edges[e2].opos - edges[e].opos;
            let cur_len = org_len;
            match anchor {
                None => {
                    if cur_len < 96 {
                        let (u_off, d_off) = offsets(cur_len);
                        let org_center = edges[e].opos + (org_len >> 1);
                        let mut cur_pos1 = pix_round(org_center);
                        let error1 = (org_center - (cur_pos1 - u_off)).abs();
                        let error2 = (org_center - (cur_pos1 + d_off)).abs();
                        if error1 < error2 {
                            cur_pos1 -= u_off;
                        } else {
                            cur_pos1 += d_off;
                        }
                        edges[e].pos = cur_pos1 - cur_len / 2;
                        edges[e2].pos = edges[e].pos + cur_len;
                    } else {
                        edges[e].pos = pix_round(edges[e].opos);
                    }
                    anchor = Some(e);
                    edges[e].flags |= E_DONE;
                    align_linked(edges, e, e2);
                }
                Some(a) => {
                    let org_pos = edges[a].pos + (edges[e].opos - edges[a].opos);
                    let org_center = org_pos + (org_len >> 1);
                    if edges[e2].flags & E_DONE != 0 {
                        edges[e].pos = edges[e2].pos - cur_len;
                    } else if cur_len < 96 {
                        let (u_off, d_off) = offsets(cur_len);
                        let mut cur_pos1 = pix_round(org_center);
                        let delta1 = (org_center - (cur_pos1 - u_off)).abs();
                        let delta2 = (org_center - (cur_pos1 + d_off)).abs();
                        if delta1 < delta2 {
                            cur_pos1 -= u_off;
                        } else {
                            cur_pos1 += d_off;
                        }
                        edges[e].pos = cur_pos1 - cur_len / 2;
                        edges[e2].pos = cur_pos1 + cur_len / 2;
                    } else {
                        let cur_pos1 = pix_round(org_pos);
                        let delta1 = (cur_pos1 + (cur_len >> 1) - org_center).abs();
                        let cur_pos2 = pix_round(org_pos + org_len) - cur_len;
                        let delta2 = (cur_pos2 + (cur_len >> 1) - org_center).abs();
                        edges[e].pos = if delta1 < delta2 { cur_pos1 } else { cur_pos2 };
                        edges[e2].pos = edges[e].pos + cur_len;
                    }
                    edges[e].flags |= E_DONE;
                    edges[e2].flags |= E_DONE;
                    if e > 0 && edges[e].pos < edges[e - 1].pos && edges[e].link.is_some_and(|l| (edges[l].pos - edges[e - 1].pos).abs() > 16) {
                        edges[e].pos = edges[e - 1].pos;
                    }
                }
            }
        }
        if !has_non_stem_edges && anchor.is_some() {
            return;
        }
        // Serifs and single edges.
        for e in 0..n {
            if edges[e].flags & E_DONE != 0 {
                continue;
            }
            let mut delta = 1000;
            if let Some(sr) = edges[e].serif {
                delta = edges[sr].opos - edges[e].opos;
                let (top, bottom) = if delta < 0 {
                    delta = -delta;
                    (e, sr)
                } else {
                    (sr, e)
                };
                if delta < 64 + 32 {
                    // Not a real serif if another edge lies between.
                    let ends = |ed: &Edge| {
                        let sv = |s: usize| [self.p[self.segs[s].first].v, self.p[self.segs[s].last].v];
                        let v = [sv(ed.first), sv(ed.last)];
                        let all = v.iter().flatten();
                        (*all.clone().min().unwrap_or(&0), *all.max().unwrap_or(&0))
                    };
                    let (t, b) = (ends(&edges[top]), ends(&edges[bottom]));
                    let (min_pos, max_pos) = (t.0.min(b.0), t.1.max(b.1));
                    for ee in &edges[bottom + 1..top] {
                        let (e_min, e_max) = ends(ee);
                        if !((e_min < min_pos && e_max < min_pos) || (e_min > max_pos && e_max > max_pos)) {
                            delta = 1000;
                            break;
                        }
                    }
                    if delta == 1000 {
                        continue;
                    }
                }
            }
            if delta < 64 + 16 {
                let sr = edges[e].serif.unwrap_or(e);
                edges[e].pos = edges[sr].pos + (edges[e].opos - edges[sr].opos);
            } else if let Some(a) = anchor {
                let before = (0..e).rev().find(|&b| edges[b].flags & E_DONE != 0);
                let after = (e + 1..n).find(|&a| edges[a].flags & E_DONE != 0);
                match (before, after) {
                    (Some(b), Some(af)) => {
                        edges[e].pos = if edges[af].opos == edges[b].opos {
                            edges[b].pos
                        } else {
                            edges[b].pos + mul_div(edges[e].opos - edges[b].opos, edges[af].pos - edges[b].pos, edges[af].opos - edges[b].opos)
                        };
                    }
                    _ => edges[e].pos = edges[a].pos + ((edges[e].opos - edges[a].opos + 16) & !31),
                }
            } else {
                edges[e].pos = pix_round(edges[e].opos);
                anchor = Some(e);
            }
            edges[e].flags |= E_DONE;
            let linked_far = |edges: &Vec<Edge>| e > 0 && edges[e].link.is_some_and(|l| (edges[l].pos - edges[e - 1].pos).abs() > 16);
            if e > 0 && edges[e].pos < edges[e - 1].pos && linked_far(edges) {
                edges[e].pos = edges[e - 1].pos;
            }
            if e + 1 < n && edges[e + 1].flags & E_DONE != 0 && edges[e].pos > edges[e + 1].pos && linked_far(edges) {
                edges[e].pos = edges[e + 1].pos;
            }
        }
    }

    /// af_glyph_hints_align_edge_points: segment points move with their
    /// edges.
    fn align_edge_points(&mut self) {
        for s in &self.segs {
            let Some(e) = s.edge else { continue };
            let pos = self.edges[e].pos;
            let mut point = s.first;
            loop {
                self.p[point].y = pos;
                self.p[point].flags |= P_TOUCH;
                if point == s.last {
                    break;
                }
                point = self.p[point].next;
            }
        }
    }

    /// af_glyph_hints_align_strong_points: other strong points move with
    /// the edges around them (TrueType's `IP`).
    fn align_strong_points(&mut self) {
        let edges = &mut self.edges;
        let n = edges.len();
        if n == 0 {
            return;
        }
        for pt in self.p.iter_mut() {
            if pt.flags & (P_TOUCH | P_WEAK) != 0 {
                continue;
            }
            let (u, ou) = (pt.fy, pt.oy);
            let y = if edges[0].fpos - u >= 0 {
                edges[0].pos - (edges[0].opos - ou)
            } else if u - edges[n - 1].fpos >= 0 {
                edges[n - 1].pos + (ou - edges[n - 1].opos)
            } else {
                let mut on_edge = None;
                let mut min = 0;
                if n <= 8 {
                    let nn = edges.iter().position(|e| e.fpos >= u).unwrap_or(n - 1);
                    if edges[nn].fpos == u {
                        on_edge = Some(edges[nn].pos);
                    }
                    min = nn;
                } else {
                    let mut max = n;
                    while min < max {
                        let mid = (max + min) >> 1;
                        let fpos = edges[mid].fpos;
                        if u < fpos {
                            max = mid;
                        } else if u > fpos {
                            min = mid + 1;
                        } else {
                            on_edge = Some(edges[mid].pos);
                            break;
                        }
                    }
                }
                match on_edge {
                    Some(y) => y,
                    None => {
                        let (b, a) = (min - 1, min);
                        if edges[b].scale == 0 {
                            edges[b].scale = div_fix(edges[a].pos - edges[b].pos, edges[a].fpos - edges[b].fpos);
                        }
                        edges[b].pos + mul_fix(u - edges[b].fpos, edges[b].scale)
                    }
                }
            };
            pt.y = y;
            pt.flags |= P_TOUCH;
        }
    }

    /// af_glyph_hints_align_weak_points: the rest interpolate between
    /// touched points of their contour (TrueType's `IUP`).
    fn align_weak_points(&mut self) {
        let p = &mut self.p;
        for q in p.iter_mut() {
            q.u = q.y;
            q.v = q.oy;
        }
        let touched = |p: &[Pt], i: usize| p[i].flags & P_TOUCH != 0;
        for &start in &self.contours {
            let end = p[start].prev;
            let Some(first_touched) = (start..=end).find(|&i| touched(p, i)) else { continue };
            let mut point = first_touched;
            let last_touched;
            loop {
                while point < end && touched(p, point + 1) {
                    point += 1;
                }
                let lt = point;
                point += 1;
                while point <= end && !touched(p, point) {
                    point += 1;
                }
                if point > end {
                    last_touched = lt;
                    break;
                }
                iup_interp(p, lt + 1, point - 1, lt, point);
            }
            if last_touched == first_touched {
                iup_shift(p, start, end, first_touched);
            } else {
                if last_touched < end {
                    iup_interp(p, last_touched + 1, end, last_touched, first_touched);
                }
                if first_touched > 0 {
                    iup_interp(p, start, first_touched.wrapping_sub(1), last_touched, first_touched);
                }
            }
        }
        for q in p.iter_mut() {
            q.y = q.u;
        }
    }

    /// The lowest and highest y of each contour; contours of fewer than
    /// three points get an empty range.
    fn contour_extrema(&self) -> Vec<(i64, i64)> {
        self.contours
            .iter()
            .map(|&first| {
                let mut r = (i64::MAX, i64::MIN);
                if self.p[self.p[first].next].next != first {
                    let mut pt = first;
                    loop {
                        r = (r.0.min(self.p[pt].y), r.1.max(self.p[pt].y));
                        pt = self.p[pt].next;
                        if pt == first {
                            break;
                        }
                    }
                }
                r
            })
            .collect()
    }

    fn move_contour(&mut self, c: usize, dy: i64) {
        let first = self.contours[c];
        let mut pt = first;
        loop {
            self.p[pt].y += dy;
            pt = self.p[pt].next;
            if pt == first {
                break;
            }
        }
    }

    /// Whether contour `c` overlaps the others horizontally.
    fn overlaps(&self, c: usize) -> bool {
        let (mut cmin, mut cmax, mut omin, mut omax) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
        for (k, &first) in self.contours.iter().enumerate() {
            if self.p[self.p[first].next].next == first {
                continue;
            }
            let mut pt = first;
            loop {
                pt = self.p[pt].next;
                let x = self.p[pt].x;
                if k == c {
                    (cmin, cmax) = (cmin.min(x), cmax.max(x));
                } else {
                    (omin, omax) = (omin.min(x), omax.max(x));
                }
                if pt == first {
                    break;
                }
            }
        }
        (omin <= cmax && cmax <= omax) || (omin <= cmin && cmin <= omax) || (cmax >= omax && cmin <= omin)
    }

    fn move_contours_up(&mut self, ext: &[(i64, i64)], limit: i64, dy: i64) {
        for (c, &(lo, hi)) in ext.iter().enumerate() {
            if lo < hi && lo > limit {
                self.move_contour(c, dy);
            }
        }
    }

    fn move_contours_down(&mut self, ext: &[(i64, i64)], limit: i64, dy: i64) {
        for (c, &(lo, hi)) in ext.iter().enumerate() {
            if lo < hi && hi < limit {
                self.move_contour(c, -dy);
            }
        }
    }

    /// af_touch_contour: hinting leaves the contour where it is.
    fn touch_contour(&mut self, c: usize) {
        let first = self.contours[c];
        let mut pt = first;
        loop {
            pt = self.p[pt].next;
            self.p[pt].flags |= P_IGNORE;
            if self.p[pt].flags & P_CONTROL == 0 {
                self.p[pt].flags |= P_TOUCH;
            }
            if pt == first {
                break;
            }
        }
    }

    /// af_latin_stretch_top_tilde and af_latin_stretch_bottom_tilde: make a
    /// tilde at least a pixel taller than its wiggle, so it stays a wave,
    /// and keep it and the contours beyond it out of hinting. Returns how
    /// much taller it got.
    fn stretch_tilde(&mut self, ext: &[(i64, i64)], c: usize, top: bool) -> i64 {
        let (min_y, max_y) = ext[c];
        if min_y == max_y {
            return 0;
        }
        let height = max_y.wrapping_sub(min_y);
        let threshold = height / 8;
        let first = self.contours[c];
        let p = &self.p;
        // The wiggles: round extrema other than the top and bottom; the
        // smallest distance from one to the far extreme.
        let mut min_measurement: Option<i64> = None;
        let on = |mut i: usize, step: fn(&Pt) -> usize| {
            for _ in 0..p.len() {
                if p[i].flags & P_CONTROL == 0 {
                    break;
                }
                i = step(&p[i]);
            }
            i
        };
        let mut pt = first;
        loop {
            pt = p[pt].next;
            let q = p[pt];
            let (pq, nq) = (&p[q.prev], &p[q.next]);
            if q.flags & P_CONTROL == 0 && pq.y == q.y && nq.y == q.y && q.y != min_y && q.y != max_y && pq.flags & P_CONTROL != 0 && nq.flags & P_CONTROL != 0 {
                let (prev_on, next_on) = (on(q.prev, |q| q.prev), on(q.next, |q| q.next));
                let m = if p[next_on].y > q.y && p[prev_on].y > q.y {
                    Some(q.y.wrapping_sub(min_y))
                } else if p[next_on].y < q.y && p[prev_on].y < q.y {
                    Some(max_y.wrapping_sub(q.y))
                } else {
                    None
                };
                if let Some(m) = m.filter(|&m| m >= threshold) {
                    min_measurement = Some(min_measurement.map_or(m, |o| o.min(m)));
                }
            }
            if pt == first {
                break;
            }
        }
        // FreeType takes the tilde's bottom as the limit both ways.
        let limit = min_y;
        for (k, &(lo, hi)) in ext.iter().enumerate() {
            if lo < hi && (if top { lo >= limit } else { hi <= limit }) {
                self.touch_contour(k);
            }
        }
        let target = min_measurement.unwrap_or(0) + 64;
        if height >= target {
            return 0;
        }
        let anchor = if top { min_y } else { max_y };
        let mut pt = first;
        loop {
            pt = self.p[pt].next;
            let y = self.p[pt].y;
            self.p[pt].y = (y - anchor) * target / height + anchor;
            if pt == first {
                break;
            }
        }
        target - height
    }

    /// af_latin_align_top_tilde and af_latin_align_bottom_tilde: put the
    /// tilde's base (or, under three pixels tall, its centre) on the grid.
    fn align_tilde(&mut self, c: usize, top: bool) -> i64 {
        let first = self.contours[c];
        let (mut lo, mut hi) = (self.p[first].y, self.p[first].y);
        let mut pt = first;
        loop {
            pt = self.p[pt].next;
            (lo, hi) = (lo.min(self.p[pt].y), hi.max(self.p[pt].y));
            if pt == first {
                break;
            }
        }
        let height = hi - lo;
        let centre = if height < 3 * 64 { (pix_round(height) - height) / 2 } else { 0 };
        let delta = if top { pix_round(lo) - lo + centre } else { pix_round(hi) - hi - centre };
        self.move_contour(c, delta);
        delta
    }

    /// The tilde steps of af_latin_hints_apply, before hinting.
    fn prepare_tildes(&mut self, adj: u16) {
        let ext = self.contour_extrema();
        if adj & A_TILDE_TOP2 != 0 {
            let c = second_highest(&ext);
            let dy = self.stretch_tilde(&ext, c, true) + self.align_tilde(c, true);
            self.move_contours_up(&ext, ext[c].0, dy);
        }
        if adj & A_TILDE_BOTTOM2 != 0 {
            let c = second_lowest(&ext);
            let dy = self.stretch_tilde(&ext, c, false) - self.align_tilde(c, false);
            self.move_contours_down(&ext, ext[c].1, dy);
        }
        if adj & A_TILDE_TOP != 0 {
            let c = highest(&ext);
            self.stretch_tilde(&ext, c, true);
            self.align_tilde(c, true);
        }
        if adj & A_TILDE_BOTTOM != 0 {
            let c = lowest(&ext);
            self.stretch_tilde(&ext, c, false);
            self.align_tilde(c, false);
        }
    }

    /// af_glyph_hints_apply_vertical_separation_adjustments: keep an accent
    /// (or the dot of i) at least a pixel clear of the glyph under it.
    fn separate(&mut self, adj: u16, accent_height_limit: i64) {
        let (up, up2, down, down2) = (adj & A_UP != 0, adj & A_UP2 != 0, adj & A_DOWN != 0, adj & A_DOWN2 != 0);
        let (top_tilde, top2_tilde) = (adj & A_TILDE_TOP != 0, adj & A_TILDE_TOP2 != 0);
        let (bottom_tilde, bottom2_tilde) = (adj & A_TILDE_BOTTOM != 0, adj & A_TILDE_BOTTOM2 != 0);
        let nc = self.contours.len();
        // FreeType keeps these extrema through both moves.
        let ext = self.contour_extrema();
        let height = |c: usize| ext[c].1.wrapping_sub(ext[c].0);
        if (up && nc >= 2) || (up2 && nc >= 3) {
            let high = if up2 { second_highest(&ext) } else { highest(&ext) };
            if !self.overlaps(high) {
                return;
            }
            let (high_min, high_height) = (ext[high].0, height(high));
            if high_height > accent_height_limit {
                return;
            }
            let mut min_distance = 64;
            for (c, &(lo, hi)) in ext.iter().enumerate() {
                let d = high_min.wrapping_sub(hi);
                if c != high && d < 64 && d < min_distance && lo < high_min {
                    min_distance = d;
                }
            }
            let amount = 64 - min_distance;
            let mut centering = 0;
            if top_tilde || top2_tilde {
                let th = height(if up || top2_tilde { high } else { highest(&ext) });
                let pos = high_min.wrapping_add(amount) + if up2 && top_tilde { high_height } else { 0 };
                if pos % 64 == 0 && th < 3 * 64 {
                    centering = (pix_round(th) - th) / 2;
                }
            }
            let calculated = if (up && top_tilde) || (up2 && top2_tilde) { amount + centering } else { amount };
            if calculated != 0 && calculated >= -2 && (calculated <= 66 || amount <= 66) {
                let limit = high_min - high_height / 8;
                self.move_contours_up(&ext, limit, amount);
                if up2 && top_tilde {
                    self.move_contours_up(&ext, limit + high_height, centering);
                }
            }
        }
        if (down && nc >= 2) || (down2 && nc >= 3) {
            let low = if down2 { second_lowest(&ext) } else { lowest(&ext) };
            if !self.overlaps(low) {
                return;
            }
            let (low_max, low_height) = (ext[low].1, height(low));
            if low_height > accent_height_limit {
                return;
            }
            let mut min_distance = 64;
            for (c, &(lo, hi)) in ext.iter().enumerate() {
                let d = lo.wrapping_sub(low_max);
                if c != low && d < 64 && d < min_distance && hi > low_max {
                    min_distance = d;
                }
            }
            let amount = 64 - min_distance;
            let mut centering = 0;
            if bottom_tilde || bottom2_tilde {
                let th = height(if down || bottom2_tilde { low } else { lowest(&ext) });
                let pos = low_max.wrapping_sub(amount) - if down2 && bottom_tilde { low_height } else { 0 };
                if pos % 64 == 0 && th < 3 * 64 {
                    centering = (pix_round(th) - th) / 2;
                }
            }
            let calculated = if (down && bottom_tilde) || (down2 && bottom2_tilde) { amount + centering } else { amount };
            if calculated != 0 && calculated >= -2 && (calculated <= 66 || amount <= 66) {
                let limit = low_max + low_height / 8;
                self.move_contours_down(&ext, limit, amount);
                if down2 && bottom_tilde {
                    self.move_contours_down(&ext, limit - low_height, centering);
                }
            }
        }
    }
}

// Contour picks over contour extrema (lowest, highest y), as aflatin.c's
// af_find_*_contour.

fn highest(ext: &[(i64, i64)]) -> usize {
    let mut best = (0, i64::MAX, i64::MIN);
    for (c, &(lo, hi)) in ext.iter().enumerate() {
        if hi > best.2 || (hi == best.2 && lo > best.1) {
            best = (c, lo, hi);
        }
    }
    best.0
}

/// The highest contour reaching below the highest one.
fn second_highest(ext: &[(i64, i64)]) -> usize {
    if ext.len() < 3 {
        return 0;
    }
    let h = highest(ext);
    let mut best = (0, i64::MIN);
    for (c, &(lo, hi)) in ext.iter().enumerate() {
        if c != h && hi > best.1 && lo < ext[h].0 {
            best = (c, hi);
        }
    }
    best.0
}

fn lowest(ext: &[(i64, i64)]) -> usize {
    let mut best = (0, i64::MAX, i64::MIN);
    for (c, &(lo, hi)) in ext.iter().enumerate() {
        if lo < best.1 || (lo == best.1 && hi < best.2) {
            best = (c, lo, hi);
        }
    }
    best.0
}

/// The lowest contour reaching above the lowest one.
fn second_lowest(ext: &[(i64, i64)]) -> usize {
    if ext.len() < 3 {
        return 0;
    }
    let l = lowest(ext);
    let mut best = (0, i64::MAX);
    for (c, &(lo, hi)) in ext.iter().enumerate() {
        if c != l && lo < best.1 && hi > ext[l].1 {
            best = (c, lo);
        }
    }
    best.0
}

fn iup_shift(p: &mut [Pt], p1: usize, p2: usize, r: usize) {
    let delta = p[r].u - p[r].v;
    if delta == 0 {
        return;
    }
    for i in (p1..=p2).filter(|&i| i != r) {
        p[i].u = p[i].v + delta;
    }
}

fn iup_interp(p: &mut [Pt], p1: usize, p2: usize, r1: usize, r2: usize) {
    if p1 > p2 || p2 >= p.len() {
        return;
    }
    let (r1, r2) = if p[r1].v > p[r2].v { (r2, r1) } else { (r1, r2) };
    let (v1, v2, u1, u2) = (p[r1].v, p[r2].v, p[r1].u, p[r2].u);
    let (d1, d2) = (u1 - v1, u2 - v2);
    let scale = if u1 == u2 || v1 == v2 { None } else { Some(div_fix(u2 - u1, v2 - v1)) };
    for q in &mut p[p1..=p2] {
        let u = q.v;
        q.u = if u <= v1 {
            u + d1
        } else if u >= v2 {
            u + d2
        } else {
            match scale {
                Some(s) => u1 + mul_fix(u - v1, s),
                None => u1,
            }
        };
    }
}

/// The base glyph's top and bottom zones: capital or small letters.
fn base_blues(sc: &Scaled, capital: bool) -> (Option<&ScaledBlue>, Option<&ScaledBlue>) {
    let top = (if capital { B_TOP } else { B_ADJUSTMENT }) | B_ACTIVE;
    let bottom = (if capital { B_BOTTOM } else { B_BOTTOM_SMALL }) | B_ACTIVE;
    (sc.blues.iter().find(|b| b.flags & top == top), sc.blues.iter().find(|b| b.flags & bottom == bottom))
}

/// Whether text of `px` pixels per em is hinted: from 1 to 2048 px. Past
/// that hinting moves nothing visibly and the fixed-point products could
/// overflow.
pub(crate) fn hinted_size(px: f32) -> bool {
    (1.0..=2048.0).contains(&px)
}

/// Glyph `g` hinted at `px` pixels per em: its points in 26.6 pixels, y
/// up, in the font's order with their tags. `None` if the glyph is blank
/// or not of a hinted script, or the size is not [`hinted_size`].
pub(crate) fn hint(font: &Font, g: u16, px: f32) -> Option<(Vec<(i64, i64)>, Points)> {
    if !hinted_size(px) {
        return None;
    }
    let fh = font.hints();
    let gs = *fh.glyph_style.get(g as usize)?;
    let style = fh.styles.get((gs & !NONBASE) as usize)?.as_ref()?;
    let o = font_points(font, g)?;
    let raw = font.points(g)?;
    let sc = scale(style, px);
    let mut h = Glyph::load(&o, sc.x_scale, sc.y_scale, style.upem);
    let adj = fh.adjust.get(&g).copied().unwrap_or(0);
    if adj & (A_TILDE_TOP | A_TILDE_BOTTOM | A_TILDE_TOP2 | A_TILDE_BOTTOM2) != 0 {
        h.prepare_tildes(adj);
    }
    h.compute_segments(style.upem);
    h.link_segments(style.upem, style.widths.last().copied().unwrap_or(0));
    h.compute_edges(sc.y_scale, style.edge_distance_threshold);
    let mut accent_height_limit = 0;
    if adj != 0 {
        let (cap_top, cap_bottom) = base_blues(&sc, true);
        let (small_top, small_bottom) = base_blues(&sc, false);
        if adj & A_NO_HEIGHT_CHECK == 0 {
            accent_height_limit = match (small_top, small_bottom, cap_top, cap_bottom) {
                (Some(t), Some(b), _, _) => 2 * (t.shoot_cur - b.shoot_cur) / 3,
                (_, _, Some(t), Some(b)) => (t.shoot_cur - b.shoot_cur) / 2,
                _ => mul_fix(style.upem * 4 / 10, sc.y_scale),
            };
        }
        // Parts beyond the base glyph (an accent, the tail of Q) stay out
        // of the blue zones.
        let mut ignore = |top: Option<&ScaledBlue>, bottom: Option<&ScaledBlue>, ig_top: bool, ig_bottom: bool| {
            let (Some(t), Some(b)) = (top, bottom) else { return };
            let height = t.shoot_cur - b.shoot_cur;
            if ig_top {
                let limit = t.shoot_cur + height / 7 + 16;
                h.edges.iter_mut().filter(|e| e.pos > limit).for_each(|e| e.flags |= E_NO_BLUE);
            }
            if ig_bottom {
                let limit = b.shoot_cur - height / 7 - 16;
                h.edges.iter_mut().filter(|e| e.pos < limit).for_each(|e| e.flags |= E_NO_BLUE);
            }
        };
        ignore(cap_top, cap_bottom, adj & A_IGNORE_CAPITAL_TOP != 0, adj & A_IGNORE_CAPITAL_BOTTOM != 0);
        ignore(small_top, small_bottom, adj & A_IGNORE_SMALL_TOP != 0, adj & A_IGNORE_SMALL_BOTTOM != 0);
    }
    if gs & NONBASE == 0 {
        h.compute_blue_edges(style.upem, &sc);
    }
    h.hint_edges();
    h.align_edge_points();
    h.align_strong_points();
    h.align_weak_points();
    if adj & (A_UP | A_UP2 | A_DOWN | A_DOWN2) != 0 {
        h.separate(adj, accent_height_limit);
    }
    Some((h.p.iter().map(|q| (q.x, q.y)).collect(), raw))
}

/// An advance of `units` font units at `px` pixels per em as FreeType's
/// `linearHoriAdvance` cut to 64ths of a pixel, as Qt takes it.
pub(crate) fn linear_advance(units: i32, px: f32, upem: f32) -> f32 {
    let scale = div_fix((px * 64.0).round() as i64, upem as i64);
    (mul_div(units as i64, scale, 64) >> 10) as f32 / 64.0
}

/// A positioning adjustment of `units` font units at `px` pixels per em, in
/// pixels rounded to 64ths as HarfBuzz scales `GPOS` values for Qt.
pub(crate) fn scaled_adjustment(units: i32, px: f32, upem: f32) -> f32 {
    let mult = (((px * 64.0).round() as i64) << 16) / upem as i64;
    ((units as i64 * mult + 32768) >> 16) as f32 / 64.0
}

/// Glyph `g` hinted at `px` pixels per em as a path in pixels, y up, or
/// `None` if it is not hinted.
pub(crate) fn hinted_path(font: &Font, g: u16, px: f32) -> Option<Path> {
    let (pts, mut raw) = hint(font, g, px)?;
    for (q, &(x, y)) in raw.pts.iter_mut().zip(&pts) {
        *q = Point::new(x as f32 / 64.0, y as f32 / 64.0);
    }
    let mut path = Path::new();
    raw.add_to_path(&mut path);
    if path.verbs.is_empty() { None } else { Some(path) }
}

/// af_adjustment_database_lookup: FreeType's binary search over its table,
/// whose first entries are out of order, so a few (such as `Q`) are never
/// found.
fn adjustment(c: u32) -> u16 {
    let (mut low, mut high) = (0usize, ADJUSTMENTS.len() - 1);
    while high >= low {
        let mid = (low + high) / 2;
        let (mc, flags) = ADJUSTMENTS[mid];
        if mc < c {
            low = mid + 1;
        } else if mc > c {
            if mid == 0 {
                break;
            }
            high = mid - 1;
        } else {
            return flags;
        }
    }
    0
}

/// Characters whose parts FreeType keeps apart vertically, and tildes it
/// stretches, in the order of afadjust.c.
#[rustfmt::skip]
const ADJUSTMENTS: &[(u32, u16)] = &[
    (0x0021, 0x1001), (0x0051, 0x200), (0x003f, 0x1001), (0x0069, 0x1), (0x006a, 0x1), (0x00a1, 0x1), (0x00a6, 0x1001), (0x00aa, 0x1),
    (0x00ba, 0x1), (0x00bf, 0x1), (0x00c0, 0x1), (0x00c1, 0x1), (0x00c2, 0x1), (0x00c3, 0x11), (0x00c4, 0x1), (0x00c5, 0x1),
    (0x00c7, 0x200), (0x00c8, 0x1), (0x00c9, 0x1), (0x00ca, 0x1), (0x00cb, 0x1), (0x00cc, 0x1), (0x00cd, 0x1), (0x00ce, 0x1),
    (0x00cf, 0x1), (0x00d1, 0x11), (0x00d2, 0x1), (0x00d3, 0x1), (0x00d4, 0x1), (0x00d5, 0x11), (0x00d6, 0x1), (0x00d8, 0x300),
    (0x00d9, 0x1), (0x00da, 0x1), (0x00db, 0x1), (0x00dc, 0x1), (0x00dd, 0x1), (0x00e0, 0x1), (0x00e1, 0x1), (0x00e2, 0x1),
    (0x00e3, 0x11), (0x00e4, 0x1), (0x00e5, 0x1), (0x00e7, 0x800), (0x00e8, 0x1), (0x00e9, 0x1), (0x00ea, 0x1), (0x00eb, 0x1),
    (0x00ec, 0x1), (0x00ed, 0x1), (0x00ee, 0x1), (0x00ef, 0x1), (0x00f1, 0x11), (0x00f2, 0x1), (0x00f3, 0x1), (0x00f4, 0x1),
    (0x00f5, 0x11), (0x00f6, 0x1), (0x00f8, 0xc00), (0x00f9, 0x1), (0x00fa, 0x1), (0x00fb, 0x1), (0x00fc, 0x1), (0x00fd, 0x1),
    (0x00ff, 0x1), (0x0100, 0x1), (0x0101, 0x1), (0x0102, 0x1), (0x0103, 0x1), (0x0104, 0x200), (0x0105, 0x800), (0x0106, 0x1),
    (0x0107, 0x1), (0x0108, 0x1), (0x0109, 0x1), (0x010a, 0x1), (0x010b, 0x1), (0x010c, 0x1), (0x010d, 0x1), (0x010e, 0x1),
    (0x0112, 0x1), (0x0113, 0x1), (0x0114, 0x1), (0x0115, 0x1), (0x0116, 0x1), (0x0117, 0x1), (0x0118, 0x200), (0x0119, 0x800),
    (0x011a, 0x1), (0x011b, 0x1), (0x011c, 0x1), (0x011d, 0x1), (0x011e, 0x1), (0x011f, 0x1), (0x0120, 0x1), (0x0121, 0x1),
    (0x0122, 0x2), (0x0123, 0x1), (0x0124, 0x1), (0x0125, 0x1), (0x0128, 0x11), (0x0129, 0x11), (0x012a, 0x1), (0x012b, 0x1),
    (0x012c, 0x1), (0x012d, 0x1), (0x012e, 0x200), (0x012f, 0x801), (0x0130, 0x1), (0x0133, 0x1), (0x0134, 0x1), (0x0135, 0x1),
    (0x0136, 0x2), (0x0137, 0x2), (0x0139, 0x1), (0x013a, 0x1), (0x013b, 0x2), (0x013c, 0x2), (0x0143, 0x1), (0x0144, 0x1),
    (0x0145, 0x2), (0x0146, 0x2), (0x0147, 0x1), (0x0148, 0x1), (0x014c, 0x1), (0x014d, 0x1), (0x014e, 0x1), (0x014f, 0x1),
    (0x0150, 0x1), (0x0151, 0x1), (0x0154, 0x1), (0x0155, 0x1), (0x0156, 0x2), (0x0157, 0x2), (0x0158, 0x1), (0x0159, 0x1),
    (0x015a, 0x1), (0x015b, 0x1), (0x015c, 0x1), (0x015d, 0x1), (0x015e, 0x200), (0x015f, 0x800), (0x0160, 0x1), (0x0161, 0x1),
    (0x0162, 0x200), (0x0163, 0x800), (0x0164, 0x1), (0x0168, 0x11), (0x0169, 0x11), (0x016a, 0x1), (0x016b, 0x1), (0x016c, 0x1),
    (0x016d, 0x1), (0x016e, 0x1), (0x016f, 0x1), (0x0170, 0x1), (0x0171, 0x1), (0x0172, 0x200), (0x0173, 0x800), (0x0174, 0x1),
    (0x0175, 0x1), (0x0176, 0x1), (0x0177, 0x1), (0x0178, 0x1), (0x0179, 0x1), (0x017a, 0x1), (0x017b, 0x1), (0x017c, 0x1),
    (0x017d, 0x1), (0x017e, 0x1), (0x0187, 0x100), (0x0188, 0x400), (0x01a0, 0x100), (0x01a1, 0x400), (0x01a5, 0x400), (0x01ab, 0x800),
    (0x01ae, 0x200), (0x01af, 0x100), (0x01b0, 0x400), (0x01b4, 0x400), (0x01c3, 0x1001), (0x01c4, 0x1), (0x01cc, 0x1), (0x01cd, 0x1),
    (0x01ce, 0x1), (0x01cf, 0x1), (0x01d0, 0x1), (0x01d1, 0x1), (0x01d2, 0x1), (0x01d3, 0x1), (0x01d4, 0x1), (0x01d5, 0x4),
    (0x01d6, 0x4), (0x01d7, 0x4), (0x01d8, 0x4), (0x01d9, 0x4), (0x01da, 0x4), (0x01db, 0x4), (0x01dc, 0x4), (0x01de, 0x4),
    (0x01df, 0x4), (0x01e0, 0x4), (0x01e1, 0x4), (0x01e2, 0x1), (0x01e3, 0x1), (0x01e6, 0x1), (0x01e7, 0x1), (0x01e8, 0x1),
    (0x01e9, 0x1), (0x01ea, 0x200), (0x01eb, 0x800), (0x01ec, 0x201), (0x01ed, 0x801), (0x01ee, 0x1), (0x01ef, 0x1), (0x01f0, 0x1),
    (0x01f4, 0x1), (0x01f5, 0x1), (0x01f8, 0x1), (0x01f9, 0x1), (0x01fa, 0x4), (0x01fb, 0x4), (0x01fc, 0x1), (0x01fd, 0x1),
    (0x01fe, 0x1), (0x01ff, 0x1), (0x0200, 0x1), (0x0201, 0x1), (0x0202, 0x1), (0x0203, 0x1), (0x0204, 0x1), (0x0205, 0x1),
    (0x0206, 0x1), (0x0207, 0x1), (0x0208, 0x1), (0x0209, 0x1), (0x020a, 0x1), (0x020b, 0x1), (0x020c, 0x1), (0x020d, 0x1),
    (0x020e, 0x1), (0x020f, 0x1), (0x0210, 0x1), (0x0211, 0x1), (0x0212, 0x1), (0x0213, 0x1), (0x0214, 0x1), (0x0215, 0x1),
    (0x0216, 0x1), (0x0217, 0x1), (0x0218, 0x2), (0x0219, 0x2), (0x021a, 0x2), (0x021b, 0x2), (0x021e, 0x1), (0x021f, 0x1),
    (0x0224, 0x200), (0x0225, 0x800), (0x0226, 0x1), (0x0227, 0x1), (0x0228, 0x200), (0x0229, 0x800), (0x022a, 0x4), (0x022b, 0x4),
    (0x022c, 0x4), (0x022d, 0x4), (0x022e, 0x1), (0x022f, 0x1), (0x0230, 0x4), (0x0231, 0x4), (0x0232, 0x1), (0x0233, 0x1),
    (0x023a, 0x300), (0x023b, 0x300), (0x023f, 0x800), (0x0240, 0x800), (0x0249, 0x1), (0x0256, 0x800), (0x0260, 0x400), (0x0267, 0x800),
    (0x0268, 0x1), (0x0272, 0x800), (0x0273, 0x800), (0x027b, 0x800), (0x027d, 0x800), (0x0282, 0x800), (0x0288, 0x800), (0x0290, 0x800),
    (0x029b, 0x400), (0x02a0, 0x400), (0x02b2, 0x1), (0x02b5, 0x800), (0x0390, 0x4), (0x03aa, 0x1), (0x03ab, 0x1), (0x03ac, 0x1),
    (0x03ad, 0x1), (0x03ae, 0x1), (0x03af, 0x1), (0x03b0, 0x4), (0x03ca, 0x1), (0x03cb, 0x1), (0x03cc, 0x1), (0x03cd, 0x1),
    (0x03ce, 0x1), (0x03cf, 0x200), (0x03d4, 0x1), (0x03d7, 0x800), (0x03d9, 0x800), (0x03e2, 0x200), (0x03e3, 0x800), (0x03f3, 0x1),
    (0x0400, 0x1), (0x0401, 0x1), (0x0403, 0x1), (0x0407, 0x1), (0x040c, 0x1), (0x040d, 0x1), (0x040e, 0x1), (0x040f, 0x200),
    (0x0419, 0x1), (0x0426, 0x200), (0x0429, 0x200), (0x0439, 0x1), (0x0446, 0x800), (0x0449, 0x800), (0x0450, 0x1), (0x0451, 0x1),
    (0x0453, 0x1), (0x0456, 0x1), (0x0457, 0x1), (0x0458, 0x1), (0x045c, 0x1), (0x045d, 0x1), (0x045e, 0x1), (0x045f, 0x800),
    (0x0476, 0x1), (0x0477, 0x1), (0x047c, 0x4), (0x047d, 0x4), (0x047e, 0x1), (0x047f, 0x1), (0x0480, 0x200), (0x0481, 0x800),
    (0x048a, 0x201), (0x048b, 0x801), (0x0490, 0x100), (0x0491, 0x400), (0x0496, 0x200), (0x0497, 0x800), (0x0498, 0x200), (0x0499, 0x800),
    (0x049a, 0x200), (0x049b, 0x800), (0x04a2, 0x200), (0x04a3, 0x800), (0x04aa, 0x200), (0x04ab, 0x800), (0x04ac, 0x200), (0x04ad, 0x800),
    (0x04b2, 0x200), (0x04b3, 0x800), (0x04b4, 0x200), (0x04b5, 0x800), (0x04b6, 0x200), (0x04b7, 0x800), (0x04be, 0x200), (0x04bf, 0x800),
    (0x04c1, 0x1), (0x04c2, 0x1), (0x04c5, 0x200), (0x04c6, 0x800), (0x04c9, 0x200), (0x04ca, 0x800), (0x04cb, 0x200), (0x04cc, 0x800),
    (0x04cd, 0x200), (0x04ce, 0x800), (0x04d0, 0x1), (0x04d1, 0x1), (0x04d2, 0x1), (0x04d3, 0x1), (0x04d6, 0x1), (0x04d7, 0x1),
    (0x04da, 0x1), (0x04db, 0x1), (0x04dc, 0x1), (0x04dd, 0x1), (0x04de, 0x1), (0x04df, 0x1), (0x04e2, 0x1), (0x04e3, 0x1),
    (0x04e4, 0x1), (0x04e5, 0x1), (0x04e6, 0x1), (0x04e7, 0x1), (0x04ea, 0x1), (0x04eb, 0x1), (0x04ec, 0x1), (0x04ed, 0x1),
    (0x04ee, 0x1), (0x04ef, 0x1), (0x04f0, 0x1), (0x04f1, 0x1), (0x04f2, 0x1), (0x04f3, 0x1), (0x04f4, 0x1), (0x04f5, 0x1),
    (0x04f6, 0x200), (0x04f7, 0x800), (0x04f8, 0x1), (0x04f9, 0x1), (0x04fa, 0x200), (0x04fb, 0x800), (0x0506, 0x200), (0x0507, 0x800),
    (0x0524, 0x200), (0x0525, 0x800), (0x0526, 0x200), (0x0527, 0x800), (0x052e, 0x200), (0x052f, 0x800), (0x13a5, 0x1), (0x1d09, 0x2),
    (0x1d4e, 0x2), (0x1d51, 0x800), (0x1d62, 0x1), (0x1d80, 0x800), (0x1d81, 0x800), (0x1d82, 0x800), (0x1d84, 0x800), (0x1d85, 0x800),
    (0x1d86, 0x800), (0x1d87, 0x800), (0x1d89, 0x800), (0x1d8a, 0x800), (0x1d8c, 0x800), (0x1d8d, 0x800), (0x1d8e, 0x800), (0x1d8f, 0x800),
    (0x1d90, 0x800), (0x1d91, 0x800), (0x1d92, 0x800), (0x1d93, 0x800), (0x1d94, 0x800), (0x1d95, 0x800), (0x1d96, 0x801), (0x1d97, 0x800),
    (0x1d98, 0x800), (0x1d99, 0x800), (0x1d9a, 0x800), (0x1da4, 0x1), (0x1da8, 0x1), (0x1da9, 0x800), (0x1daa, 0x800), (0x1dac, 0x800),
    (0x1dae, 0x800), (0x1daf, 0x800), (0x1db3, 0x800), (0x1db5, 0x800), (0x1dbc, 0x800), (0x1e00, 0x2), (0x1e01, 0x2), (0x1e02, 0x1),
    (0x1e03, 0x1), (0x1e04, 0x2), (0x1e05, 0x2), (0x1e06, 0x2), (0x1e07, 0x2), (0x1e08, 0x201), (0x1e09, 0x801), (0x1e0a, 0x1),
    (0x1e0b, 0x1), (0x1e0c, 0x2), (0x1e0d, 0x2), (0x1e0e, 0x2), (0x1e0f, 0x2), (0x1e10, 0x2), (0x1e11, 0x2), (0x1e12, 0x2),
    (0x1e13, 0x2), (0x1e14, 0x4), (0x1e15, 0x4), (0x1e16, 0x4), (0x1e17, 0x4), (0x1e18, 0x2), (0x1e19, 0x2), (0x1e1a, 0x22),
    (0x1e1b, 0x22), (0x1e1c, 0x201), (0x1e1d, 0x801), (0x1e1e, 0x1), (0x1e1f, 0x1), (0x1e20, 0x1), (0x1e21, 0x1), (0x1e22, 0x1),
    (0x1e23, 0x1), (0x1e24, 0x2), (0x1e25, 0x2), (0x1e26, 0x1), (0x1e27, 0x1), (0x1e28, 0x200), (0x1e29, 0x800), (0x1e2a, 0x2),
    (0x1e2b, 0x2), (0x1e2c, 0x22), (0x1e2d, 0x23), (0x1e2e, 0x4), (0x1e2f, 0x4), (0x1e30, 0x1), (0x1e31, 0x1), (0x1e32, 0x2),
    (0x1e33, 0x2), (0x1e34, 0x2), (0x1e35, 0x2), (0x1e36, 0x2), (0x1e37, 0x2), (0x1e38, 0x3), (0x1e39, 0x3), (0x1e3a, 0x2),
    (0x1e3b, 0x2), (0x1e3c, 0x2), (0x1e3d, 0x2), (0x1e3e, 0x1), (0x1e3f, 0x1), (0x1e40, 0x1), (0x1e41, 0x1), (0x1e42, 0x2),
    (0x1e43, 0x2), (0x1e44, 0x1), (0x1e45, 0x1), (0x1e46, 0x2), (0x1e47, 0x2), (0x1e48, 0x2), (0x1e49, 0x2), (0x1e4a, 0x2),
    (0x1e4b, 0x2), (0x1e4c, 0x44), (0x1e4d, 0x44), (0x1e4e, 0x44), (0x1e4f, 0x44), (0x1e50, 0x4), (0x1e51, 0x4), (0x1e52, 0x4),
    (0x1e53, 0x4), (0x1e54, 0x1), (0x1e55, 0x1), (0x1e56, 0x1), (0x1e57, 0x1), (0x1e58, 0x1), (0x1e59, 0x1), (0x1e5a, 0x2),
    (0x1e5b, 0x2), (0x1e5c, 0x3), (0x1e5d, 0x3), (0x1e5e, 0x2), (0x1e5f, 0x2), (0x1e60, 0x1), (0x1e61, 0x1), (0x1e62, 0x2),
    (0x1e63, 0x2), (0x1e64, 0x1), (0x1e65, 0x1), (0x1e66, 0x1), (0x1e67, 0x1), (0x1e68, 0x3), (0x1e69, 0x3), (0x1e6a, 0x1),
    (0x1e6b, 0x1), (0x1e6c, 0x2), (0x1e6d, 0x2), (0x1e6e, 0x2), (0x1e6f, 0x2), (0x1e70, 0x2), (0x1e71, 0x2), (0x1e72, 0x2),
    (0x1e73, 0x2), (0x1e74, 0x22), (0x1e75, 0x22), (0x1e76, 0x2), (0x1e77, 0x2), (0x1e78, 0x44), (0x1e79, 0x44), (0x1e7a, 0x4),
    (0x1e7b, 0x4), (0x1e7c, 0x11), (0x1e7d, 0x11), (0x1e7e, 0x2), (0x1e7f, 0x2), (0x1e80, 0x1), (0x1e81, 0x1), (0x1e82, 0x1),
    (0x1e83, 0x1), (0x1e84, 0x1), (0x1e85, 0x1), (0x1e86, 0x1), (0x1e87, 0x1), (0x1e88, 0x2), (0x1e89, 0x2), (0x1e8a, 0x1),
    (0x1e8b, 0x1), (0x1e8c, 0x1), (0x1e8d, 0x1), (0x1e8e, 0x1), (0x1e8f, 0x1), (0x1e90, 0x1), (0x1e91, 0x1), (0x1e92, 0x2),
    (0x1e93, 0x2), (0x1e94, 0x2), (0x1e95, 0x2), (0x1e96, 0x2), (0x1e97, 0x1), (0x1e98, 0x1), (0x1e99, 0x1), (0x1e9a, 0x1),
    (0x1e9b, 0x1), (0x1ea0, 0x2), (0x1ea1, 0x2), (0x1ea2, 0x1), (0x1ea3, 0x1), (0x1ea4, 0x4), (0x1ea5, 0x4), (0x1ea6, 0x4),
    (0x1ea7, 0x4), (0x1ea8, 0x4), (0x1ea9, 0x4), (0x1eaa, 0x14), (0x1eab, 0x14), (0x1eac, 0x3), (0x1ead, 0x3), (0x1eae, 0x4),
    (0x1eaf, 0x4), (0x1eb0, 0x4), (0x1eb1, 0x4), (0x1eb2, 0x4), (0x1eb3, 0x4), (0x1eb4, 0x14), (0x1eb5, 0x14), (0x1eb6, 0x3),
    (0x1eb7, 0x3), (0x1eb8, 0x2), (0x1eb9, 0x2), (0x1eba, 0x1), (0x1ebb, 0x1), (0x1ebc, 0x11), (0x1ebd, 0x11), (0x1ebe, 0x4),
    (0x1ebf, 0x4), (0x1ec0, 0x4), (0x1ec1, 0x4), (0x1ec2, 0x4), (0x1ec3, 0x4), (0x1ec4, 0x14), (0x1ec5, 0x14), (0x1ec6, 0x3),
    (0x1ec7, 0x3), (0x1ec8, 0x1), (0x1ec9, 0x1), (0x1eca, 0x2), (0x1ecb, 0x3), (0x1ecc, 0x2), (0x1ecd, 0x2), (0x1ece, 0x1),
    (0x1ecf, 0x1), (0x1ed0, 0x4), (0x1ed1, 0x4), (0x1ed2, 0x4), (0x1ed3, 0x4), (0x1ed4, 0x4), (0x1ed5, 0x4), (0x1ed6, 0x14),
    (0x1ed7, 0x14), (0x1ed8, 0x3), (0x1ed9, 0x3), (0x1eda, 0x101), (0x1edb, 0x401), (0x1edc, 0x101), (0x1edd, 0x401), (0x1ede, 0x101),
    (0x1edf, 0x401), (0x1ee0, 0x111), (0x1ee1, 0x411), (0x1ee2, 0x102), (0x1ee3, 0x402), (0x1ee4, 0x2), (0x1ee5, 0x2), (0x1ee6, 0x1),
    (0x1ee7, 0x1), (0x1ee8, 0x101), (0x1ee9, 0x401), (0x1eea, 0x101), (0x1eeb, 0x401), (0x1eec, 0x101), (0x1eed, 0x401), (0x1eee, 0x111),
    (0x1eef, 0x411), (0x1ef0, 0x102), (0x1ef1, 0x402), (0x1ef2, 0x1), (0x1ef3, 0x1), (0x1ef4, 0x2), (0x1ef5, 0x2), (0x1ef6, 0x1),
    (0x1ef7, 0x1), (0x1ef8, 0x11), (0x1ef9, 0x11), (0x1f00, 0x1), (0x1f01, 0x1), (0x1f02, 0x1), (0x1f03, 0x1), (0x1f04, 0x1),
    (0x1f05, 0x1), (0x1f06, 0x14), (0x1f07, 0x14), (0x1f10, 0x1), (0x1f11, 0x1), (0x1f12, 0x1), (0x1f13, 0x1), (0x1f14, 0x1),
    (0x1f15, 0x1), (0x1f20, 0x1), (0x1f21, 0x1), (0x1f22, 0x1), (0x1f23, 0x1), (0x1f24, 0x1), (0x1f25, 0x1), (0x1f26, 0x14),
    (0x1f27, 0x14), (0x1f30, 0x1), (0x1f31, 0x1), (0x1f32, 0x1), (0x1f33, 0x1), (0x1f34, 0x1), (0x1f35, 0x1), (0x1f36, 0x14),
    (0x1f37, 0x14), (0x1f40, 0x1), (0x1f41, 0x1), (0x1f42, 0x1), (0x1f43, 0x1), (0x1f44, 0x1), (0x1f45, 0x1), (0x1f50, 0x1),
    (0x1f51, 0x1), (0x1f52, 0x1), (0x1f53, 0x1), (0x1f54, 0x1), (0x1f55, 0x1), (0x1f56, 0x14), (0x1f57, 0x14), (0x1f60, 0x1),
    (0x1f61, 0x1), (0x1f62, 0x1), (0x1f63, 0x1), (0x1f64, 0x1), (0x1f65, 0x1), (0x1f66, 0x14), (0x1f67, 0x14), (0x1f70, 0x1),
    (0x1f71, 0x1), (0x1f72, 0x1), (0x1f73, 0x1), (0x1f74, 0x1), (0x1f75, 0x1), (0x1f76, 0x1), (0x1f77, 0x1), (0x1f78, 0x1),
    (0x1f79, 0x1), (0x1f7a, 0x1), (0x1f7b, 0x1), (0x1f7c, 0x1), (0x1f7d, 0x1), (0x1f80, 0x3), (0x1f81, 0x3), (0x1f82, 0x3),
    (0x1f83, 0x3), (0x1f84, 0x3), (0x1f85, 0x3), (0x1f86, 0x16), (0x1f87, 0x16), (0x1f88, 0x2), (0x1f89, 0x2), (0x1f8a, 0x2),
    (0x1f8b, 0x2), (0x1f8c, 0x2), (0x1f8d, 0x2), (0x1f8e, 0x2), (0x1f8f, 0x2), (0x1f90, 0x3), (0x1f91, 0x3), (0x1f92, 0x3),
    (0x1f93, 0x3), (0x1f94, 0x3), (0x1f95, 0x3), (0x1f96, 0x16), (0x1f97, 0x16), (0x1f98, 0x2), (0x1f99, 0x2), (0x1f9a, 0x2),
    (0x1f9b, 0x2), (0x1f9c, 0x2), (0x1f9d, 0x2), (0x1f9e, 0x2), (0x1f9f, 0x2), (0x1fa0, 0x3), (0x1fa1, 0x3), (0x1fa2, 0x3),
    (0x1fa3, 0x3), (0x1fa4, 0x3), (0x1fa5, 0x3), (0x1fa6, 0x16), (0x1fa7, 0x16), (0x1fa8, 0x2), (0x1fa9, 0x2), (0x1faa, 0x2),
    (0x1fab, 0x2), (0x1fac, 0x2), (0x1fad, 0x2), (0x1fae, 0x2), (0x1faf, 0x2), (0x1fb0, 0x1), (0x1fb1, 0x1), (0x1fb2, 0x3),
    (0x1fb3, 0x2), (0x1fb4, 0x3), (0x1fb6, 0x11), (0x1fb7, 0x13), (0x1fb8, 0x1), (0x1fb9, 0x1), (0x1fbc, 0x2), (0x1fc2, 0x3),
    (0x1fc3, 0x2), (0x1fc4, 0x3), (0x1fc6, 0x11), (0x1fc7, 0x13), (0x1fcc, 0x2), (0x1fd0, 0x1), (0x1fd1, 0x1), (0x1fd2, 0x4),
    (0x1fd3, 0x4), (0x1fd6, 0x11), (0x1fd7, 0x14), (0x1fd8, 0x1), (0x1fd9, 0x1), (0x1fe0, 0x1), (0x1fe1, 0x1), (0x1fe2, 0x4),
    (0x1fe3, 0x4), (0x1fe4, 0x1), (0x1fe5, 0x1), (0x1fe6, 0x11), (0x1fe7, 0x14), (0x1fe8, 0x1), (0x1fe9, 0x1), (0x1ff2, 0x3),
    (0x1ff3, 0x2), (0x1ff4, 0x3), (0x1ff6, 0x11), (0x1ff7, 0x13), (0x1ffc, 0x2), (0x203c, 0x1001), (0x203d, 0x1001), (0x2047, 0x1001),
    (0x2048, 0x1001), (0x2049, 0x1001), (0x2071, 0x1), (0x20ab, 0x2), (0x20c0, 0x2), (0x2170, 0x1), (0x2171, 0x1), (0x2172, 0x1),
    (0x2173, 0x1), (0x2175, 0x1), (0x2176, 0x1), (0x2177, 0x1), (0x2178, 0x1), (0x217a, 0x1), (0x217b, 0x1), (0x2c64, 0x200),
    (0x2c67, 0x200), (0x2c68, 0x800), (0x2c69, 0x200), (0x2c6a, 0x800), (0x2c6b, 0x200), (0x2c6c, 0x800), (0x2c6e, 0x200), (0x2c7c, 0x1),
    (0x2c7e, 0x200), (0x2c7f, 0x200), (0x2cc2, 0x1), (0x2cc3, 0x1), (0x2e18, 0x1), (0x2e2e, 0x1001), (0xa640, 0x200), (0xa641, 0x800),
    (0xa642, 0x200), (0xa643, 0x800), (0xa680, 0x100), (0xa681, 0x400), (0xa688, 0x200), (0xa689, 0x800), (0xa68a, 0x200), (0xa68b, 0x800),
    (0xa68e, 0x200), (0xa68f, 0x800), (0xa690, 0x200), (0xa691, 0x800), (0xa696, 0x200), (0xa697, 0x800), (0xa726, 0x200), (0xa727, 0x800),
    (0xa756, 0x200), (0xa758, 0x200), (0xa771, 0x800), (0xa772, 0x800), (0xa773, 0x800), (0xa774, 0x800), (0xa776, 0x800), (0xa790, 0x200),
    (0xa791, 0x800), (0xa794, 0x800), (0xa795, 0x800), (0xa7c0, 0x300), (0xa7c1, 0xc00), (0xa7c4, 0x200), (0xa7c5, 0x200), (0xa7c6, 0x200),
    (0xa7cc, 0x300), (0xa7cd, 0xc00), (0xab3c, 0x800), (0xab46, 0x800), (0xab5c, 0x800), (0xab66, 0x800), (0xab67, 0x800),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_matches_freetype() {
        assert_eq!(mul_fix(1000, 0x8000), 500);
        assert_eq!(mul_fix(-3, 0x8000), -2);
        assert_eq!(div_fix(64, 128), 0x8000);
        assert_eq!(div_fix(-1, 3), -21845);
        assert_eq!(mul_div(7, 3, 2), 11);
        assert_eq!(mul_div(-7, 3, 2), -11);
        assert_eq!(pix_round(-33), -64);
    }

    #[test]
    fn widths_quantize_like_freetype() {
        let mut w = vec![90, 84];
        sort_and_quantize_widths(&mut w, 20);
        assert_eq!(w, vec![87]);
        // FreeType divides a cluster's sum by its end index, not its size.
        let mut w = vec![10, 50, 52];
        sort_and_quantize_widths(&mut w, 5);
        assert_eq!(w, vec![10, 50, 17]);
        let mut w = Vec::new();
        sort_and_quantize_widths(&mut w, 5);
        assert_eq!(w, vec![0]);
    }

    #[test]
    fn adjustment_lookup_is_freetypes() {
        assert_eq!(adjustment('i' as u32), A_UP);
        assert_eq!(adjustment('?' as u32), A_UP | A_NO_HEIGHT_CHECK);
        // Out of order in FreeType's table, so never found.
        assert_eq!(adjustment('Q' as u32), 0);
        assert_eq!(adjustment('a' as u32), 0);
        assert_eq!(adjustment(0x20), 0);
    }

    /// Noto Sans or DejaVu Sans, if installed.
    fn sans() -> Option<Font> {
        ["/usr/share/fonts/google-noto/NotoSans-Regular.ttf", "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
            .iter()
            .find_map(|p| Font::from_bytes(std::fs::read(p).ok()?, 0).ok())
    }

    fn y_range(font: &Font, c: char, px: f32) -> (i64, i64) {
        let pts = font.hinted_points(font.glyph_index(c).unwrap(), px).expect("hinted");
        pts.iter().fold((i64::MAX, i64::MIN), |(lo, hi), &(_, y)| (lo.min(y), hi.max(y)))
    }

    #[test]
    fn flat_tops_and_bottoms_land_on_pixels() {
        let Some(font) = sans() else { return };
        for px in [9.0, 11.0, 13.0, 16.0, 20.0] {
            for c in ['x', 'z', 'H', 'E', 'T'] {
                let (lo, hi) = y_range(&font, c, px);
                assert_eq!(lo, 0, "{c} at {px} px sits on the baseline");
                assert_eq!(hi % 64, 0, "{c} at {px} px: top {hi} on a pixel");
            }
            // x and z share the x-height; H, E and T the cap height.
            assert_eq!(y_range(&font, 'x', px).1, y_range(&font, 'z', px).1);
            assert_eq!(y_range(&font, 'H', px).1, y_range(&font, 'T', px).1);
        }
    }

    #[test]
    fn widths_stay_unhinted() {
        let Some(font) = sans() else { return };
        let g = font.glyph_index('m').unwrap();
        let px = 13.0;
        let pts = font.hinted_points(g, px).unwrap();
        let raw = font.points(g).unwrap();
        let k = div_fix((px * 64.0) as i64, font.units_per_em as i64);
        for (&(x, _), q) in pts.iter().zip(&raw.pts) {
            assert_eq!(x, mul_fix(q.x.round() as i64, k));
        }
    }

    #[test]
    fn absurd_sizes_are_left_unhinted() {
        let Some(font) = sans() else { return };
        let g = font.glyph_index('m').unwrap();
        assert!(font.hinted_points(g, 2048.0).is_some());
        for px in [0.5, 2049.0, 1.0e12, f32::INFINITY, f32::NAN] {
            assert!(font.hinted_points(g, px).is_none(), "{px}");
        }
    }

    #[test]
    fn the_dot_of_i_stays_clear_of_its_stem() {
        let Some(font) = sans() else { return };
        for px in [8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0] {
            let g = font.glyph_index('i').unwrap();
            let pts = font.hinted_points(g, px).unwrap();
            let raw = font.points(g).unwrap();
            let mut first = 0;
            let mut ranges = Vec::new();
            for &end in &raw.ends {
                let ys = pts[first..=end].iter().map(|p| p.1);
                ranges.push((ys.clone().min().unwrap(), ys.max().unwrap()));
                first = end + 1;
            }
            ranges.sort();
            assert!(ranges[1].0 - ranges[0].1 >= 64, "{px} px: a pixel between dot and stem, {ranges:?}");
        }
    }

    #[test]
    fn advances_are_qts() {
        // Noto Sans at 13 px (upem 1000): FreeType's linear advances
        // 487326, 221512 and 219808 (16.16) for ~, space and l, which Qt
        // cuts to 475, 216 and 214 64ths.
        assert_eq!(linear_advance(572, 13.0, 1000.0), 475.0 / 64.0);
        assert_eq!(linear_advance(260, 13.0, 1000.0), 216.0 / 64.0);
        assert_eq!(linear_advance(258, 13.0, 1000.0), 214.0 / 64.0);
    }

    #[test]
    fn kerning_scales_as_harfbuzz() {
        // At 13 px (832 64ths) and upem 1000 HarfBuzz multiplies by
        // 832 << 16 / 1000 = 54525 and rounds the 16.16 result to the
        // nearest 64th, halves up: +-50 units is +-41.6 64ths, so +-42.
        assert_eq!(scaled_adjustment(-50, 13.0, 1000.0), -42.0 / 64.0);
        assert_eq!(scaled_adjustment(50, 13.0, 1000.0), 42.0 / 64.0);
        assert_eq!(scaled_adjustment(0, 13.0, 1000.0), 0.0);
    }

    #[test]
    fn directions() {
        assert_eq!(direction(100, 0), DIR_RIGHT);
        assert_eq!(direction(-100, 3), DIR_LEFT);
        assert_eq!(direction(0, -9), DIR_DOWN);
        assert_eq!(direction(100, 100), DIR_NONE);
    }
}
