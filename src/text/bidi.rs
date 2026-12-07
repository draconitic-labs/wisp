//! The Unicode Bidirectional Algorithm (UAX #9): embedding levels for a
//! paragraph (rules P2–I2), the per-line reset (L1) and visual reordering
//! (L2), including isolates and paired brackets.

use super::unicode::{BidiClass, bracket};
use BidiClass::*;

const MAX_DEPTH: u8 = 125;

/// Characters that rule X9 removes. They keep a level (that of their
/// neighbour) so that callers can still lay them out.
pub fn is_removed(c: BidiClass) -> bool {
    matches!(c, RLE | LRE | RLO | LRO | PDF | BN)
}

/// Resolved levels of one paragraph.
#[derive(Clone, Debug, PartialEq)]
pub struct Paragraph {
    /// One embedding level per character.
    pub levels: Vec<u8>,
    /// The paragraph embedding level (0 left-to-right, 1 right-to-left).
    pub base: u8,
}

/// Levels for a paragraph of text. `base` is `None` to detect the
/// direction from the first strong character (rules P2 and P3).
pub fn paragraph(text: &str, base: Option<u8>) -> (Vec<BidiClass>, Paragraph) {
    let mut classes = Vec::with_capacity(text.len());
    let mut brackets = Vec::with_capacity(text.len());
    for c in text.chars() {
        classes.push(BidiClass::of(c));
        brackets.push(bracket_key(c));
    }
    let p = resolve(&classes, &brackets, base);
    (classes, p)
}

/// Bracket identity for rule N0: the opening bracket's code point (with the
/// canonical equivalents of U+2329 and U+232A folded), and whether `c` opens.
pub fn bracket_key(c: char) -> Option<(u32, bool)> {
    let (pair, open) = bracket(c)?;
    let id = if open { c as u32 } else { pair as u32 };
    let id = match id {
        0x2329 => 0x3008,
        other => other,
    };
    Some((id, open))
}

/// The first strong direction in `classes[from..]`, skipping isolates and
/// stopping at an unmatched PDI or a paragraph separator (P2, P3).
fn first_strong(classes: &[BidiClass], from: usize, stop_at_pdi: bool) -> Option<u8> {
    let mut depth = 0usize;
    for &c in &classes[from..] {
        match c {
            L if depth == 0 => return Some(0),
            R | AL if depth == 0 => return Some(1),
            LRI | RLI | FSI => depth += 1,
            PDI => {
                if depth == 0 {
                    if stop_at_pdi {
                        return None;
                    }
                } else {
                    depth -= 1;
                }
            }
            B => return None,
            _ => {}
        }
    }
    None
}

#[derive(Clone, Copy)]
struct Entry {
    level: u8,
    over: Option<BidiClass>,
    isolate: bool,
}

/// Resolve levels (rules P2–I2). `brackets[i]` is [`bracket_key`] of
/// character `i`; it may be empty when no brackets need pairing.
pub fn resolve(classes: &[BidiClass], brackets: &[Option<(u32, bool)>], base: Option<u8>) -> Paragraph {
    let n = classes.len();
    let base = base.unwrap_or_else(|| first_strong(classes, 0, false).unwrap_or(0));
    let mut levels = vec![base; n];
    let mut types = classes.to_vec();

    // BD9: matching isolate initiators and PDIs.
    let mut matching = vec![usize::MAX; n];
    let mut open: Vec<usize> = Vec::new();
    for (i, &c) in classes.iter().enumerate() {
        match c {
            LRI | RLI | FSI => open.push(i),
            PDI => {
                if let Some(j) = open.pop() {
                    matching[j] = i;
                    matching[i] = j;
                }
            }
            B => open.clear(),
            _ => {}
        }
    }

    // X1–X8: explicit levels and directions.
    let mut stack = vec![Entry { level: base, over: None, isolate: false }];
    let (mut overflow_isolate, mut overflow_embedding, mut valid_isolate) = (0usize, 0usize, 0usize);
    for i in 0..n {
        let top = *stack.last().expect("the stack keeps its base entry");
        match classes[i] {
            RLE | LRE | RLO | LRO => {
                let rtl = matches!(classes[i], RLE | RLO);
                let new = if rtl { (top.level + 1) | 1 } else { (top.level + 2) & !1 };
                levels[i] = top.level;
                if new <= MAX_DEPTH && overflow_isolate == 0 && overflow_embedding == 0 {
                    let over = match classes[i] {
                        RLO => Some(R),
                        LRO => Some(L),
                        _ => None,
                    };
                    stack.push(Entry { level: new, over, isolate: false });
                } else if overflow_isolate == 0 {
                    overflow_embedding += 1;
                }
            }
            RLI | LRI | FSI => {
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
                let rtl = match classes[i] {
                    RLI => true,
                    LRI => false,
                    _ => first_strong(classes, i + 1, true) == Some(1),
                };
                let new = if rtl { (top.level + 1) | 1 } else { (top.level + 2) & !1 };
                if new <= MAX_DEPTH && overflow_isolate == 0 && overflow_embedding == 0 {
                    valid_isolate += 1;
                    stack.push(Entry { level: new, over: None, isolate: true });
                } else {
                    overflow_isolate += 1;
                }
            }
            PDI => {
                if overflow_isolate > 0 {
                    overflow_isolate -= 1;
                } else if valid_isolate > 0 {
                    overflow_embedding = 0;
                    while stack.last().is_some_and(|e| !e.isolate) {
                        stack.pop();
                    }
                    stack.pop();
                    valid_isolate -= 1;
                }
                let top = *stack.last().expect("the isolate entry is never the base entry");
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
            }
            PDF => {
                if overflow_isolate == 0 {
                    if overflow_embedding > 0 {
                        overflow_embedding -= 1;
                    } else if !top.isolate && stack.len() >= 2 {
                        stack.pop();
                    }
                }
                levels[i] = stack.last().map(|e| e.level).unwrap_or(base);
            }
            B => {
                levels[i] = base;
                stack.truncate(1);
                overflow_isolate = 0;
                overflow_embedding = 0;
                valid_isolate = 0;
            }
            BN => levels[i] = top.level,
            _ => {
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
            }
        }
    }

    // X10: isolating run sequences over the characters X9 keeps.
    let kept: Vec<usize> = (0..n).filter(|&i| !is_removed(classes[i])).collect();
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for &i in &kept {
        match runs.last_mut() {
            Some(r) if levels[*r.last().expect("runs are non-empty")] == levels[i] => r.push(i),
            _ => runs.push(vec![i]),
        }
    }
    // Index of the run that starts with each character.
    let mut run_starting_at = std::collections::HashMap::new();
    for (ri, r) in runs.iter().enumerate() {
        run_starting_at.insert(r[0], ri);
    }
    let mut prev_kept = vec![usize::MAX; n];
    let mut next_kept = vec![usize::MAX; n];
    {
        let mut last = usize::MAX;
        for i in 0..n {
            prev_kept[i] = last;
            if !is_removed(classes[i]) {
                last = i;
            }
        }
        let mut next = usize::MAX;
        for i in (0..n).rev() {
            next_kept[i] = next;
            if !is_removed(classes[i]) {
                next = i;
            }
        }
    }
    // sos and eos compare explicit levels, before I1 and I2 raise them.
    let explicit = levels.clone();
    for ri in 0..runs.len() {
        let first = runs[ri][0];
        if classes[first] == PDI && matching[first] != usize::MAX {
            continue; // continues the sequence of its isolate initiator
        }
        let mut seq: Vec<usize> = runs[ri].clone();
        loop {
            let last = *seq.last().expect("non-empty");
            if !matches!(classes[last], LRI | RLI | FSI) || matching[last] == usize::MAX {
                break;
            }
            match run_starting_at.get(&matching[last]) {
                Some(&next) => seq.extend_from_slice(&runs[next]),
                None => break,
            }
        }
        let level = explicit[seq[0]];
        let before = prev_kept[seq[0]];
        let before_level = if before == usize::MAX { base } else { explicit[before] };
        let last = *seq.last().expect("non-empty");
        let after = next_kept[last];
        let after_level = if after == usize::MAX || matches!(classes[last], LRI | RLI | FSI) { base } else { explicit[after] };
        let sos = if level.max(before_level) % 2 == 1 { R } else { L };
        let eos = if level.max(after_level) % 2 == 1 { R } else { L };
        resolve_sequence(&seq, level, sos, eos, classes, brackets, &mut types);
        // I1, I2.
        for &i in &seq {
            let t = types[i];
            if level % 2 == 0 {
                match t {
                    R => levels[i] += 1,
                    AN | EN => levels[i] += 2,
                    _ => {}
                }
            } else if matches!(t, L | EN | AN) {
                levels[i] += 1;
            }
        }
    }

    // Removed characters take the level of the character before them (or
    // after, at the start), so they stay inside their neighbours' runs.
    for i in 0..n {
        if is_removed(classes[i]) {
            levels[i] = if prev_kept[i] != usize::MAX {
                levels[prev_kept[i]]
            } else if next_kept[i] != usize::MAX {
                levels[next_kept[i]]
            } else {
                base
            };
        }
    }
    Paragraph { levels, base }
}

fn is_ni(t: BidiClass) -> bool {
    matches!(t, B | S | WS | ON | LRI | RLI | FSI | PDI)
}

/// Strong direction for N0 and N1: EN and AN count as R.
fn strong(t: BidiClass) -> Option<BidiClass> {
    match t {
        L => Some(L),
        R | AL | EN | AN => Some(R),
        _ => None,
    }
}

/// Rules W1–W7 and N0–N2 on one isolating run sequence.
fn resolve_sequence(seq: &[usize], level: u8, sos: BidiClass, eos: BidiClass, classes: &[BidiClass], brackets: &[Option<(u32, bool)>], types: &mut [BidiClass]) {
    let len = seq.len();
    // W1: NSM takes the type of the previous character (ON after isolates).
    let mut prev = sos;
    for &i in seq {
        if types[i] == NSM {
            types[i] = if matches!(prev, LRI | RLI | FSI | PDI) { ON } else { prev };
        }
        prev = types[i];
    }
    // W2, W3: EN after AL becomes AN; AL becomes R.
    let mut last_strong = sos;
    for &i in seq {
        match types[i] {
            L | R => last_strong = types[i],
            AL => {
                last_strong = AL;
                types[i] = R;
            }
            EN if last_strong == AL => types[i] = AN,
            _ => {}
        }
    }
    // W4: a single separator between numbers of the same type.
    for k in 1..len.saturating_sub(1) {
        let (a, t, b) = (types[seq[k - 1]], types[seq[k]], types[seq[k + 1]]);
        if t == ES && a == EN && b == EN {
            types[seq[k]] = EN;
        } else if t == CS && a == b && matches!(a, EN | AN) {
            types[seq[k]] = a;
        }
    }
    // W5: terminators next to European numbers.
    let mut k = 0;
    while k < len {
        if types[seq[k]] != ET {
            k += 1;
            continue;
        }
        let start = k;
        while k < len && types[seq[k]] == ET {
            k += 1;
        }
        let touches = (start > 0 && types[seq[start - 1]] == EN) || (k < len && types[seq[k]] == EN);
        if touches {
            for &i in &seq[start..k] {
                types[i] = EN;
            }
        }
    }
    // W6: remaining separators and terminators become neutral.
    for &i in seq {
        if matches!(types[i], ES | ET | CS) {
            types[i] = ON;
        }
    }
    // W7: EN after L becomes L.
    let mut last_strong = sos;
    for &i in seq {
        match types[i] {
            L | R => last_strong = types[i],
            EN if last_strong == L => types[i] = L,
            _ => {}
        }
    }

    let embedding = if level % 2 == 1 { R } else { L };
    // N0: paired brackets (BD16).
    if !brackets.is_empty() {
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let mut stack: Vec<(u32, usize)> = Vec::new();
        'scan: for (k, &i) in seq.iter().enumerate() {
            if types[i] != ON {
                continue;
            }
            let Some((id, open)) = brackets.get(i).copied().flatten() else { continue };
            if open {
                if stack.len() == 63 {
                    break 'scan;
                }
                stack.push((id, k));
            } else if let Some(pos) = stack.iter().rposition(|e| e.0 == id) {
                pairs.push((stack[pos].1, k));
                stack.truncate(pos);
            }
        }
        pairs.sort_unstable();
        for (o, c) in pairs {
            let mut found_e = false;
            let mut found_other = false;
            for &i in &seq[o + 1..c] {
                match strong(types[i]) {
                    Some(t) if t == embedding => found_e = true,
                    Some(_) => found_other = true,
                    None => {}
                }
            }
            let new = if found_e {
                Some(embedding)
            } else if found_other {
                let mut before = sos;
                for &i in seq[..o].iter().rev() {
                    if let Some(t) = strong(types[i]) {
                        before = t;
                        break;
                    }
                }
                Some(if before != embedding { before } else { embedding })
            } else {
                None
            };
            if let Some(t) = new {
                for k in [o, c] {
                    types[seq[k]] = t;
                    // NSMs that followed the bracket (W1 made them ON) follow it.
                    for &j in &seq[k + 1..] {
                        if classes[j] == NSM {
                            types[j] = t;
                        } else {
                            break;
                        }
                    }
                }
            }
        }
    }
    // N1, N2: neutrals between strong types of one direction take it,
    // others the embedding direction.
    let mut k = 0;
    while k < len {
        if !is_ni(types[seq[k]]) {
            k += 1;
            continue;
        }
        let start = k;
        while k < len && is_ni(types[seq[k]]) {
            k += 1;
        }
        let before = if start == 0 { sos } else { strong(types[seq[start - 1]]).unwrap_or(embedding) };
        let after = if k == len { eos } else { strong(types[seq[k]]).unwrap_or(embedding) };
        let t = if before == after { before } else { embedding };
        for &i in &seq[start..k] {
            types[i] = t;
        }
    }
}

/// Rule L1 for one line: separators, and whitespace (with isolate and
/// removed formatting characters) before them or at the line's end, go back
/// to the paragraph level. `classes` and `levels` cover the line only.
pub fn line_levels(classes: &[BidiClass], levels: &[u8], base: u8) -> Vec<u8> {
    let mut out = levels.to_vec();
    let mut trailing = true;
    for i in (0..classes.len()).rev() {
        let c = classes[i];
        match c {
            S | B => {
                out[i] = base;
                trailing = true;
            }
            WS | FSI | LRI | RLI | PDI => {
                if trailing {
                    out[i] = base;
                }
            }
            _ if is_removed(c) => {
                if trailing {
                    out[i] = base;
                }
            }
            _ => trailing = false,
        }
    }
    out
}

/// Rule L2: visual order (left to right) of the positions of `levels`.
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&max) = levels.iter().max() else { return order };
    let min_odd = levels.iter().copied().filter(|l| l % 2 == 1).min().unwrap_or(max + 1);
    let mut lvl = max;
    while lvl >= min_odd && lvl > 0 {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] < lvl {
                i += 1;
                continue;
            }
            let start = i;
            while i < order.len() && levels[order[i]] >= lvl {
                i += 1;
            }
            order[start..i].reverse();
        }
        lvl -= 1;
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    const UCD: &str = "/usr/share/unicode/ucd";

    fn ucd_file(name: &str) -> Option<String> {
        let dir = std::env::var("WISP_UCD").unwrap_or_else(|_| UCD.to_string());
        std::fs::read_to_string(format!("{dir}/{name}")).ok()
    }

    /// Levels after L1, and the visual order of the characters X9 keeps.
    fn run(classes: &[BidiClass], brackets: &[Option<(u32, bool)>], base: Option<u8>) -> (u8, Vec<Option<u8>>, Vec<usize>) {
        let p = resolve(classes, brackets, base);
        let lv = line_levels(classes, &p.levels, p.base);
        let kept: Vec<usize> = (0..classes.len()).filter(|&i| !is_removed(classes[i])).collect();
        let kept_levels: Vec<u8> = kept.iter().map(|&i| lv[i]).collect();
        let order = visual_order(&kept_levels).into_iter().map(|k| kept[k]).collect();
        let shown = (0..classes.len()).map(|i| if is_removed(classes[i]) { None } else { Some(lv[i]) }).collect();
        (p.base, shown, order)
    }

    fn parse_levels(s: &str) -> Vec<Option<u8>> {
        s.split_whitespace().map(|t| if t == "x" { None } else { Some(t.parse().unwrap()) }).collect()
    }

    #[test]
    fn simple_mixed_text() {
        let (_, p) = paragraph("abc אבג def", None);
        assert_eq!(p.base, 0);
        assert_eq!(&p.levels[4..7], &[1, 1, 1]);
        let (_, p) = paragraph("אבג abc!", None);
        assert_eq!(p.base, 1);
        assert_eq!(p.levels[4], 2);
        // A trailing "!" in an RTL paragraph after LTR text resolves to R.
        assert_eq!(p.levels[7], 1);
    }

    #[test]
    fn reorder() {
        assert_eq!(visual_order(&[0, 0, 1, 1, 1, 0]), vec![0, 1, 4, 3, 2, 5]);
        assert_eq!(visual_order(&[1, 1, 2, 2, 1]), vec![4, 2, 3, 1, 0]);
    }

    #[test]
    fn bidi_test_conformance() {
        let Some(data) = ucd_file("BidiTest.txt") else {
            eprintln!("BidiTest.txt not found; skipped");
            return;
        };
        let mut levels: Vec<Option<u8>> = Vec::new();
        let mut reorder: Vec<usize> = Vec::new();
        let (mut cases, mut failures) = (0usize, 0usize);
        for line in data.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("@Levels:") {
                levels = parse_levels(rest);
                continue;
            }
            if let Some(rest) = line.strip_prefix("@Reorder:") {
                reorder = rest.split_whitespace().map(|t| t.parse().unwrap()).collect();
                continue;
            }
            if line.starts_with('@') {
                continue;
            }
            let (input, bits) = line.split_once(';').unwrap();
            let classes: Vec<BidiClass> = input.split_whitespace().map(|t| BidiClass::from_name(t).unwrap()).collect();
            let bits = u8::from_str_radix(bits.trim(), 16).unwrap();
            for (bit, base) in [(1, None), (2, Some(0)), (4, Some(1))] {
                if bits & bit == 0 {
                    continue;
                }
                cases += 1;
                let (_, got, order) = run(&classes, &[], base);
                if got != levels || order != reorder {
                    failures += 1;
                    if failures <= 10 {
                        eprintln!("BidiTest: {input} base {base:?}: levels {got:?} want {levels:?}, order {order:?} want {reorder:?}");
                    }
                }
            }
        }
        assert!(cases > 100_000, "only {cases} cases read");
        assert_eq!(failures, 0, "{failures} of {cases} BidiTest cases failed");
    }

    #[test]
    fn bidi_character_test_conformance() {
        let Some(data) = ucd_file("BidiCharacterTest.txt") else {
            eprintln!("BidiCharacterTest.txt not found; skipped");
            return;
        };
        let (mut cases, mut failures) = (0usize, 0usize);
        for line in data.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let f: Vec<&str> = line.split(';').collect();
            let chars: Vec<char> = f[0].split_whitespace().map(|h| char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap()).collect();
            let base = match f[1].trim() {
                "0" => Some(0),
                "1" => Some(1),
                _ => None,
            };
            let want_base: u8 = f[2].trim().parse().unwrap();
            let want_levels = parse_levels(f[3]);
            let want_order: Vec<usize> = f[4].split_whitespace().map(|t| t.parse().unwrap()).collect();
            let classes: Vec<BidiClass> = chars.iter().map(|&c| BidiClass::of(c)).collect();
            let brackets: Vec<Option<(u32, bool)>> = chars.iter().map(|&c| bracket_key(c)).collect();
            cases += 1;
            let (b, got, order) = run(&classes, &brackets, base);
            if b != want_base || got != want_levels || order != want_order {
                failures += 1;
                if failures <= 10 {
                    eprintln!("BidiCharacterTest: {}: base {b} want {want_base}, levels {got:?} want {want_levels:?}, order {order:?} want {want_order:?}", f[0]);
                }
            }
        }
        assert!(cases > 90_000, "only {cases} cases read");
        assert_eq!(failures, 0, "{failures} of {cases} BidiCharacterTest cases failed");
    }
}
