//! Extended grapheme clusters (UAX #29), the units the caret moves over,
//! and line break opportunities (a reduced UAX #14).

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

/// Line break opportunities: byte offsets before which a line may break,
/// with `true` for a mandatory break. This is a reduced UAX #14: it breaks
/// after spaces, around ideographs, after hyphens and zero-width spaces,
/// and not before closing punctuation or after opening punctuation.
pub fn line_breaks(text: &str) -> Vec<(usize, bool)> {
    use unicode::{LB_AL, LB_BA, LB_BB, LB_BK, LB_CL, LB_CM, LB_GL, LB_ID, LB_OP, LB_SP, LB_ZW, line_break};
    let mut out = Vec::new();
    let mut prev = LB_AL; // class of the last non-space, non-combining character
    let mut after_space = false;
    let mut after_zw = false;
    let mut first = true;
    for (i, c) in text.char_indices() {
        let cls = line_break(c);
        if first {
            first = false;
            prev = if cls == LB_CM { LB_AL } else { cls };
            after_space = cls == LB_SP;
            after_zw = cls == LB_ZW;
            if cls == LB_BK {
                // A hard break: the next character starts a line.
                out.push((i + c.len_utf8(), true));
            }
            continue;
        }
        if cls == LB_BK {
            out.push((i + c.len_utf8(), true));
            prev = LB_BK;
            after_space = false;
            after_zw = false;
            continue;
        }
        if cls == LB_SP {
            after_space = true;
            continue;
        }
        if cls == LB_CM || cls == LB_ZW && !after_space {
            if cls == LB_ZW {
                after_zw = true;
            }
            continue;
        }
        let allowed = if prev == LB_BK {
            false // already recorded as mandatory
        } else if after_zw {
            true
        } else if cls == LB_CL || cls == LB_GL || prev == LB_GL || prev == LB_OP && !after_space {
            false
        } else if after_space {
            true
        } else {
            cls == LB_ID || prev == LB_ID || prev == LB_BA || cls == LB_BB
        };
        if allowed {
            out.push((i, false));
        }
        prev = cls;
        after_space = false;
        after_zw = cls == LB_ZW;
    }
    out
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
        let b: Vec<usize> = line_breaks("hello big world").into_iter().map(|x| x.0).collect();
        assert_eq!(b, vec![6, 10]);
        let b: Vec<usize> = line_breaks("中文字").into_iter().map(|x| x.0).collect();
        assert_eq!(b, vec![3, 6]);
        // No break before a closing ideographic full stop.
        let b: Vec<usize> = line_breaks("中。文").into_iter().map(|x| x.0).collect();
        assert_eq!(b, vec![6]);
        assert_eq!(line_breaks("a\nb"), vec![(2, true)]);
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
