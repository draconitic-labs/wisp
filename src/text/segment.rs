//! Extended grapheme clusters (UAX #29), the units the caret moves over,
//! and line break opportunities (UAX #14).

use super::unicode::{self, GraphemeProps, grapheme_props};
use unicode::{GCB_CONTROL, GCB_CR, GCB_EXTEND, GCB_L, GCB_LF, GCB_LV, GCB_LVT, GCB_PREPEND, GCB_REGIONAL_INDICATOR, GCB_SPACINGMARK, GCB_T, GCB_V, GCB_ZWJ};

/// State carried across a forward scan for rules GB9c, GB11 and GB12/13.
#[derive(Clone, Copy, Default)]
struct State {
    /// GB9c (Unicode 18 form: `ConjunctLinker ConjunctExtender* × LinkingConsonant`):
    /// 2 after a linker followed only by extenders, else 0.
    incb: u8,
    /// GB11: 0 nothing, 1 pictographic (plus extends), 2 pictographic extend* ZWJ.
    emoji: u8,
    /// GB12/13: regional indicators in the current run.
    ri: u32,
}

fn boundary(prev: GraphemeProps, cur: GraphemeProps, st: &State) -> bool {
    let (p, c) = (prev.gcb, cur.gcb);
    if p == GCB_CR && c == GCB_LF {
        return false; // GB3
    }
    if matches!(p, GCB_CONTROL | GCB_CR | GCB_LF) || matches!(c, GCB_CONTROL | GCB_CR | GCB_LF) {
        return true; // GB4, GB5
    }
    if p == GCB_L && matches!(c, GCB_L | GCB_V | GCB_LV | GCB_LVT) {
        return false; // GB6
    }
    if matches!(p, GCB_LV | GCB_V) && matches!(c, GCB_V | GCB_T) {
        return false; // GB7
    }
    if matches!(p, GCB_LVT | GCB_T) && c == GCB_T {
        return false; // GB8
    }
    if matches!(c, GCB_EXTEND | GCB_ZWJ | GCB_SPACINGMARK) || p == GCB_PREPEND {
        return false; // GB9, GB9a, GB9b
    }
    if st.incb == 2 && cur.incb == 2 {
        return false; // GB9c
    }
    if st.emoji == 2 && cur.extended_pictographic {
        return false; // GB11
    }
    if p == GCB_REGIONAL_INDICATOR && c == GCB_REGIONAL_INDICATOR && st.ri % 2 == 1 {
        return false; // GB12, GB13
    }
    true // GB999
}

fn advance(st: &mut State, g: GraphemeProps) {
    st.incb = match g.incb {
        1 => 2,
        3 => st.incb,
        _ => 0,
    };
    st.emoji = if g.extended_pictographic || (g.gcb == GCB_EXTEND && st.emoji == 1) {
        1
    } else if g.gcb == GCB_ZWJ && st.emoji == 1 {
        2
    } else {
        0
    };
    st.ri = if g.gcb == GCB_REGIONAL_INDICATOR { st.ri + 1 } else { 0 };
}

/// Byte offsets where grapheme clusters start, plus `text.len()`.
pub fn grapheme_boundaries(text: &str) -> Vec<usize> {
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut st = State::default();
    let mut prev: Option<GraphemeProps> = None;
    for (i, c) in text.char_indices() {
        let g = grapheme_props(c);
        if prev.is_none_or(|p| boundary(p, g, &st)) {
            out.push(i);
        }
        advance(&mut st, g);
        prev = Some(g);
    }
    out.push(text.len());
    out
}

/// Start of the grapheme cluster after the one containing byte `i`.
pub fn next_grapheme(text: &str, i: usize) -> usize {
    if i >= text.len() {
        return text.len();
    }
    // Scanning from the start keeps the GB9c/GB11/GB12 state exact; text
    // inputs are short, and this only runs on a key press.
    let b = grapheme_boundaries(text);
    b.iter().copied().find(|&x| x > i).unwrap_or(text.len())
}

/// Start of the grapheme cluster before byte `i`.
pub fn prev_grapheme(text: &str, i: usize) -> usize {
    if i == 0 {
        return 0;
    }
    let b = grapheme_boundaries(text);
    b.iter().copied().rev().find(|&x| x < i).unwrap_or(0)
}

/// A unit of rule LB9: a character with the combining marks and ZWJs that
/// attach to it, classed as that character.
#[derive(Clone, Copy)]
struct Unit {
    start: usize,
    /// Line_Break class after rules LB1 and LB10.
    cls: u8,
    /// East_Asian_Width is F, W or H.
    east_asian: bool,
    /// Extended_Pictographic and unassigned.
    pict_unassigned: bool,
    /// U+25CC DOTTED CIRCLE, which rule LB28a treats as an aksara.
    dotted_circle: bool,
    /// The last character is a ZWJ (rule LB8a).
    ends_zwj: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Brk {
    No,
    Yes,
    Must,
}

/// Line break opportunities (UAX #14, Unicode 18): byte offsets before
/// which a line may break, each with `true` for a mandatory break, ending
/// with the end of the text. Complex-context scripts (Thai, Lao, Khmer,
/// Myanmar) are treated as letters, so they break only at spaces and
/// punctuation; the dictionary step UAX #14 leaves to implementations is
/// not done.
pub fn line_breaks(text: &str) -> Vec<(usize, bool)> {
    use unicode::{LB_AL, LB_BK, LB_CM, LB_CR, LB_LF, LB_NL, LB_SP, LB_ZW, LB_ZWJ};
    let mut units: Vec<Unit> = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let v = unicode::line_break(c);
        let cls = v & 0x3f;
        let zwj = cls == LB_ZWJ;
        if cls == LB_CM || zwj {
            // LB9: attach to the character before, unless that is a break
            // or a space.
            if let Some(u) = units.last_mut().filter(|u| !matches!(u.cls, LB_BK | LB_CR | LB_LF | LB_NL | LB_SP | LB_ZW)) {
                u.ends_zwj = zwj;
                continue;
            }
        }
        // LB10: an unattached mark or ZWJ is a letter.
        let cls = if cls == LB_CM || zwj { LB_AL } else { cls };
        units.push(Unit { start: i, cls, east_asian: v & 0x40 != 0, pict_unassigned: v & 0x80 != 0, dotted_circle: c == '\u{25cc}', ends_zwj: zwj });
    }
    let mut out = Vec::new();
    for k in 1..units.len() {
        match decide(&units, k) {
            Brk::No => {}
            Brk::Yes => out.push((units[k].start, false)),
            Brk::Must => out.push((units[k].start, true)),
        }
    }
    if let Some(last) = units.last() {
        // LB3: always a break at the end.
        out.push((text.len(), matches!(last.cls, LB_BK | LB_CR | LB_LF | LB_NL)));
    }
    out
}

/// Whether the line may break between `u[k - 1]` and `u[k]`: rules LB4 to
/// LB31, in order, the first that applies deciding.
fn decide(u: &[Unit], k: usize) -> Brk {
    use unicode::{
        LB_AK as AK, LB_AL as AL, LB_AP as AP, LB_AS as AS, LB_B2 as B2, LB_BA as BA, LB_BB as BB, LB_BK as BK, LB_CB as CB, LB_CL as CL, LB_CP as CP, LB_CR as CR, LB_EB as EB, LB_EM as EM, LB_EX as EX, LB_GL as GL,
        LB_H2 as H2, LB_H3 as H3, LB_HH as HH, LB_HL as HL, LB_HY as HY, LB_ID as ID, LB_IN as IN, LB_IS as IS, LB_JL as JL, LB_JT as JT, LB_JV as JV, LB_LF as LF, LB_NL as NL, LB_NS as NS, LB_NU as NU, LB_OP as OP,
        LB_PO as PO, LB_PR as PR, LB_QU as QU, LB_QU_PF as QU_PF, LB_QU_PI as QU_PI, LB_RI as RI, LB_SP as SP, LB_SY as SY, LB_VF as VF, LB_VI as VI, LB_WJ as WJ, LB_ZW as ZW,
    };
    use Brk::*;
    let (a, b) = (u[k - 1].cls, u[k].cls);
    // Class of unit `j`, `None` past the end (eot).
    let at = |j: usize| u.get(j).map(|x| x.cls);
    // Class of the unit before unit `j`, `None` at the start (sot).
    let before = |j: usize| if j == 0 { None } else { Some(u[j - 1].cls) };
    let quote = |c: u8| matches!(c, QU | QU_PI | QU_PF);
    let aksara = |x: &Unit| matches!(x.cls, AK | AS) || x.dotted_circle;

    // LB4, LB5: hard breaks.
    if a == BK {
        return Must;
    }
    if a == CR && b == LF {
        return No;
    }
    if matches!(a, CR | LF | NL) {
        return Must;
    }
    // LB6, LB7.
    if matches!(b, BK | CR | LF | NL | SP | ZW) {
        return No;
    }
    // The last unit before the boundary that is not a space, for the rules
    // of the form `X SP* ×`.
    let mut j = k - 1;
    while j > 0 && u[j].cls == SP {
        j -= 1;
    }
    let ns = u[j].cls;
    // LB8, LB8a.
    if ns == ZW {
        return Yes;
    }
    if u[k - 1].ends_zwj {
        return No;
    }
    // LB11, LB12, LB12a: word joiners and glue.
    if a == WJ || b == WJ || a == GL {
        return No;
    }
    if b == GL && !matches!(a, SP | HY | HH) {
        return No;
    }
    // LB13, LB14.
    if matches!(b, EX | CL | CP | SY) || ns == OP {
        return No;
    }
    // LB15a, LB15b: initial and final quotation marks.
    if ns == QU_PI && before(j).is_none_or(|c| matches!(c, BK | CR | LF | NL | OP | QU | QU_PI | QU_PF | GL | SP | ZW)) {
        return No;
    }
    if b == QU_PF && at(k + 1).is_none_or(|c| matches!(c, SP | GL | WJ | CL | QU | QU_PI | QU_PF | CP | EX | IS | SY | BK | CR | LF | NL | ZW)) {
        return No;
    }
    // LB15c, LB15d.
    if a == SP && b == IS && at(k + 1) == Some(NU) {
        return Yes;
    }
    if b == IS {
        return No;
    }
    // LB16, LB17.
    if b == NS && matches!(ns, CL | CP) || b == B2 && ns == B2 {
        return No;
    }
    // LB18.
    if a == SP {
        return Yes;
    }
    // LB19, LB19a: quotation marks, except between East Asian characters.
    if matches!(b, QU | QU_PF) || matches!(a, QU | QU_PI) {
        return No;
    }
    if quote(b) && (!u[k - 1].east_asian || u.get(k + 1).is_none_or(|x| !x.east_asian)) {
        return No;
    }
    if quote(a) && (!u[k].east_asian || k < 2 || !u[k - 2].east_asian) {
        return No;
    }
    // LB20, LB20a.
    if a == CB || b == CB {
        return Yes;
    }
    if matches!(a, HY | HH) && matches!(b, AL | HL) && before(k - 1).is_none_or(|c| matches!(c, BK | CR | LF | NL | SP | ZW | CB | GL)) {
        return No;
    }
    // LB21, LB21a, LB21b.
    if matches!(b, BA | HH | HY | NS) || a == BB {
        return No;
    }
    if matches!(a, HY | HH) && before(k - 1) == Some(HL) && b != HL {
        return No;
    }
    if a == SY && b == HL {
        return No;
    }
    // LB22, LB23, LB23a, LB24.
    if b == IN
        || matches!(a, AL | HL) && b == NU
        || a == NU && matches!(b, AL | HL)
        || a == PR && matches!(b, ID | EB | EM)
        || matches!(a, ID | EB | EM) && b == PO
        || matches!(a, PR | PO) && matches!(b, AL | HL)
        || matches!(a, AL | HL) && matches!(b, PR | PO)
    {
        return No;
    }
    // LB25: numbers, `NU (SY | IS)* (CL | CP)?` before the boundary.
    let numeric = {
        let mut j = k;
        let close = matches!(a, CL | CP);
        if close {
            j -= 1;
        }
        while j > 0 && matches!(u[j - 1].cls, SY | IS) {
            j -= 1;
        }
        match (j > 0 && u[j - 1].cls == NU, close) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        }
    };
    if numeric != 0 && matches!(b, PO | PR)
        || matches!(a, PO | PR) && b == OP && (at(k + 1) == Some(NU) || at(k + 1) == Some(IS) && at(k + 2) == Some(NU))
        || matches!(a, PO | PR | HY | IS) && b == NU
        || numeric == 1 && b == NU
    {
        return No;
    }
    // LB26, LB27: Korean syllables.
    let hangul = |c: u8| matches!(c, JL | JV | JT | H2 | H3);
    if a == JL && matches!(b, JL | JV | H2 | H3) || matches!(a, JV | H2) && matches!(b, JV | JT) || matches!(a, JT | H3) && b == JT || hangul(a) && b == PO || a == PR && hangul(b) {
        return No;
    }
    // LB28.
    if matches!(a, AL | HL) && matches!(b, AL | HL) {
        return No;
    }
    // LB28a: Brahmic orthographic syllables.
    if a == AP && aksara(&u[k])
        || aksara(&u[k - 1]) && matches!(b, VF | VI)
        || a == VI && k >= 2 && aksara(&u[k - 2]) && (b == AK || u[k].dotted_circle)
        || aksara(&u[k - 1]) && aksara(&u[k]) && at(k + 1) == Some(VF)
    {
        return No;
    }
    // LB29, LB30.
    if a == IS && matches!(b, AL | HL) || matches!(a, AL | HL | NU) && b == OP && !u[k].east_asian || a == CP && !u[k - 1].east_asian && matches!(b, AL | HL | NU) {
        return No;
    }
    // LB30a: regional indicators pair up.
    if a == RI && b == RI && u[..k].iter().rev().take_while(|x| x.cls == RI).count() % 2 == 1 {
        return No;
    }
    // LB30b.
    if b == EM && (a == EB || u[k - 1].pict_unassigned) {
        return No;
    }
    // LB31.
    Yes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters() {
        assert_eq!(grapheme_boundaries("ab"), vec![0, 1, 2]);
        assert_eq!(grapheme_boundaries("e\u{301}x"), vec![0, 3, 4]);
        assert_eq!(grapheme_boundaries("\r\n"), vec![0, 2]);
        // Family emoji: one cluster.
        let fam = "👨\u{200d}👩\u{200d}👧";
        assert_eq!(grapheme_boundaries(fam), vec![0, fam.len()]);
        // Two flags.
        let flags = "🇯🇵🇫🇷";
        assert_eq!(grapheme_boundaries(flags), vec![0, 8, 16]);
        // Devanagari conjunct (GB9c): क्ष is one cluster.
        assert_eq!(grapheme_boundaries("क्ष"), vec![0, 9]);
        assert_eq!(next_grapheme("e\u{301}x", 0), 3);
        assert_eq!(prev_grapheme("e\u{301}x", 4), 3);
        assert_eq!(prev_grapheme("e\u{301}x", 3), 0);
    }

    #[test]
    fn breaks() {
        let at = |t: &str| -> Vec<usize> { line_breaks(t).into_iter().map(|x| x.0).collect() };
        assert_eq!(at("hello big world"), vec![6, 10, 15]);
        assert_eq!(at("中文字"), vec![3, 6, 9]);
        // No break before a closing ideographic full stop.
        assert_eq!(at("中。文"), vec![6, 9]);
        assert_eq!(line_breaks("a\nb"), vec![(2, true), (3, false)]);
        // No break inside a Devanagari conjunct (LB28a) or after an opening bracket.
        assert_eq!(at("क्षत्रिय (x)"), vec![25, 28]);
    }

    #[test]
    fn line_break_test_conformance() {
        let dir = std::env::var("WISP_UCD").unwrap_or_else(|_| "/usr/share/unicode/ucd".into());
        let Ok(data) = std::fs::read_to_string(format!("{dir}/auxiliary/LineBreakTest.txt")) else {
            eprintln!("LineBreakTest.txt not found; skipped");
            return;
        };
        let (mut cases, mut failures) = (0, 0);
        for line in data.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut text = String::new();
            let mut want = Vec::new();
            for tok in line.split_whitespace() {
                match tok {
                    "÷" => want.push(text.len()),
                    "×" => {}
                    hex => text.push(char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap()),
                }
            }
            want.retain(|&p| p > 0);
            cases += 1;
            let got: Vec<usize> = line_breaks(&text).into_iter().map(|x| x.0).collect();
            if got != want {
                failures += 1;
                if failures <= 10 {
                    eprintln!("LineBreakTest: {line}: got {got:?} want {want:?}");
                }
            }
        }
        assert!(cases > 10000);
        assert_eq!(failures, 0, "{failures} of {cases} cases failed");
    }

    #[test]
    fn grapheme_break_test_conformance() {
        let dir = std::env::var("WISP_UCD").unwrap_or_else(|_| "/usr/share/unicode/ucd".into());
        let Ok(data) = std::fs::read_to_string(format!("{dir}/auxiliary/GraphemeBreakTest.txt")) else {
            eprintln!("GraphemeBreakTest.txt not found; skipped");
            return;
        };
        let (mut cases, mut failures) = (0, 0);
        for line in data.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut text = String::new();
            let mut want = Vec::new();
            for tok in line.split_whitespace() {
                match tok {
                    "÷" => want.push(text.len()),
                    "×" => {}
                    hex => text.push(char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap()),
                }
            }
            cases += 1;
            let got = grapheme_boundaries(&text);
            if got != want {
                failures += 1;
                if failures <= 10 {
                    eprintln!("GraphemeBreakTest: {line}: got {got:?} want {want:?}");
                }
            }
        }
        assert!(cases > 500);
        assert_eq!(failures, 0, "{failures} of {cases} cases failed");
    }
}
