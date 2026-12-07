//! OpenType layout: GDEF glyph classes, GSUB substitution (lookup types
//! 1–8) and GPOS positioning (types 1–9), applied to a glyph buffer through a
//! plan of features. Script-specific behaviour lives in `shape.rs` and
//! `indic.rs`.
//!
//! The matching rules (which glyphs a lookup skips, how joiners and
//! ligature components behave, how nested lookups shift positions) follow
//! HarfBuzz, whose output the tests compare against.
//!
//! Font data is untrusted: every read is bounds-checked, and a malformed
//! subtable simply does not apply.

/// Big-endian reads that fail softly.
#[derive(Clone, Copy)]
pub(crate) struct Data<'a>(pub &'a [u8]);

impl<'a> Data<'a> {
    pub fn u16(&self, o: usize) -> Option<u16> {
        let b = self.0.get(o..o.checked_add(2)?)?;
        Some(u16::from_be_bytes([b[0], b[1]]))
    }
    pub fn i16(&self, o: usize) -> Option<i16> {
        self.u16(o).map(|v| v as i16)
    }
    pub fn u32(&self, o: usize) -> Option<u32> {
        let b = self.0.get(o..o.checked_add(4)?)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn tag(&self, o: usize) -> Option<[u8; 4]> {
        let b = self.0.get(o..o.checked_add(4)?)?;
        Some([b[0], b[1], b[2], b[3]])
    }
    /// An offset16 at `o`, relative to `base`; `None` when null.
    pub fn off16(&self, base: usize, o: usize) -> Option<usize> {
        match self.u16(o)? {
            0 => None,
            v => Some(base + v as usize),
        }
    }
    pub fn off32(&self, base: usize, o: usize) -> Option<usize> {
        match self.u32(o)? {
            0 => None,
            v => base.checked_add(v as usize),
        }
    }
}

/// Index of `g` in a Coverage table.
pub(crate) fn coverage(d: Data, off: usize, g: u16) -> Option<u16> {
    match d.u16(off)? {
        1 => {
            let n = d.u16(off + 2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let v = d.u16(off + 4 + mid * 2)?;
                if v < g {
                    lo = mid + 1;
                } else if v > g {
                    hi = mid;
                } else {
                    return Some(mid as u16);
                }
            }
            None
        }
        2 => {
            let n = d.u16(off + 2)? as usize;
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = off + 4 + mid * 6;
                let (s, e) = (d.u16(r)?, d.u16(r + 2)?);
                if g < s {
                    hi = mid;
                } else if g > e {
                    lo = mid + 1;
                } else {
                    return Some(d.u16(r + 4)?.wrapping_add(g - s));
                }
            }
            None
        }
        _ => None,
    }
}

/// Class of `g` in a ClassDef table (0 when absent).
pub(crate) fn class_of(d: Data, off: Option<usize>, g: u16) -> u16 {
    let Some(off) = off else { return 0 };
    let f = || -> Option<u16> {
        match d.u16(off)? {
            1 => {
                let start = d.u16(off + 2)?;
                let n = d.u16(off + 4)?;
                if g < start || g - start >= n {
                    return Some(0);
                }
                d.u16(off + 6 + (g - start) as usize * 2)
            }
            2 => {
                let n = d.u16(off + 2)? as usize;
                let (mut lo, mut hi) = (0usize, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = off + 4 + mid * 6;
                    let (s, e) = (d.u16(r)?, d.u16(r + 2)?);
                    if g < s {
                        hi = mid;
                    } else if g > e {
                        lo = mid + 1;
                    } else {
                        return d.u16(r + 4);
                    }
                }
                Some(0)
            }
            _ => Some(0),
        }
    };
    f().unwrap_or(0)
}

// Glyph properties: the GDEF class bits match the lookup flag bits that
// ignore them; the mark attachment class sits in the high byte.
pub(crate) const PROP_BASE: u16 = 0x02;
pub(crate) const PROP_LIGATURE: u16 = 0x04;
pub(crate) const PROP_MARK: u16 = 0x08;
pub(crate) const PROP_SUBSTITUTED: u16 = 0x10;
pub(crate) const PROP_LIGATED: u16 = 0x20;
pub(crate) const PROP_MULTIPLIED: u16 = 0x40;
const PROP_PRESERVE: u16 = 0x70;

// Character properties shaping needs.
pub(crate) const U_IGNORABLE: u8 = 1;
pub(crate) const U_ZWJ: u8 = 2;
pub(crate) const U_ZWNJ: u8 = 4;
/// Ignorable, but not skipped while substituting (CGJ, Mongolian free
/// variation selectors, tags).
pub(crate) const U_HIDDEN: u8 = 8;

/// Offsets of the layout tables in a font (0 = absent).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tables {
    pub gdef: usize,
    pub gsub: usize,
    pub gpos: usize,
}

impl Tables {
    /// Glyph class and mark attachment class from GDEF, as glyph props.
    pub fn glyph_props(&self, d: Data, g: u16) -> u16 {
        if self.gdef == 0 {
            return 0;
        }
        match class_of(d, d.off16(self.gdef, self.gdef + 4), g) {
            1 => PROP_BASE,
            2 => PROP_LIGATURE,
            3 => PROP_MARK | (class_of(d, d.off16(self.gdef, self.gdef + 10), g) & 0xff) << 8,
            _ => 0,
        }
    }
    pub fn has_glyph_classes(&self, d: Data) -> bool {
        self.gdef != 0 && d.off16(self.gdef, self.gdef + 4).is_some()
    }
    fn in_mark_set(&self, d: Data, set: u16, g: u16) -> bool {
        let f = || -> Option<bool> {
            if self.gdef == 0 || d.u16(self.gdef + 2)? < 2 {
                return Some(false);
            }
            let sets = d.off16(self.gdef, self.gdef + 12)?;
            if set >= d.u16(sets + 2)? {
                return Some(false);
            }
            let cov = d.off32(sets, sets + 4 + set as usize * 4)?;
            Some(coverage(d, cov, g).is_some())
        };
        f().unwrap_or(false)
    }
    fn table(&self, which: Table) -> usize {
        match which {
            Table::Gsub => self.gsub,
            Table::Gpos => self.gpos,
        }
    }
}

/// One glyph in the shaping buffer.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Glyph {
    pub id: u16,
    /// The character this glyph came from.
    pub cp: u32,
    /// Byte offset of the cluster in the text.
    pub cluster: u32,
    /// Feature bits that apply to this glyph.
    pub mask: u32,
    pub props: u16,
    /// Ligature id (high 3 bits), "is a ligature" (0x10) and the component
    /// number or count (low 4 bits).
    pub lig_props: u8,
    pub uprops: u8,
    /// Shaper-specific category, position and syllable.
    pub cat: u8,
    pub pos: u8,
    pub syllable: u8,
    /// For a space character drawn with the font's space glyph: how wide
    /// it should be (see `shape::space_fallback`), else 0.
    pub space: u8,
}

impl Glyph {
    pub fn is_mark(&self) -> bool {
        self.props & PROP_MARK != 0
    }
    pub fn is_base(&self) -> bool {
        self.props & PROP_BASE != 0
    }
    pub fn is_ligature(&self) -> bool {
        self.props & PROP_LIGATURE != 0
    }
    pub fn substituted(&self) -> bool {
        self.props & PROP_SUBSTITUTED != 0
    }
    pub fn ligated(&self) -> bool {
        self.props & PROP_LIGATED != 0
    }
    pub fn multiplied(&self) -> bool {
        self.props & PROP_MULTIPLIED != 0
    }
    pub fn ligated_and_didnt_multiply(&self) -> bool {
        self.ligated() && !self.multiplied()
    }
    pub fn lig_id(&self) -> u8 {
        self.lig_props >> 5
    }
    fn is_lig_base(&self) -> bool {
        self.lig_props & 0x10 != 0
    }
    pub fn lig_comp(&self) -> u8 {
        if self.is_lig_base() { 0 } else { self.lig_props & 0x0f }
    }
    fn lig_num_comps(&self) -> u8 {
        if self.is_ligature() && self.is_lig_base() { self.lig_props & 0x0f } else { 1 }
    }
    fn set_lig_props_for_ligature(&mut self, id: u8, n: u8) {
        self.lig_props = id << 5 | 0x10 | (n & 0x0f);
    }
    fn set_lig_props_for_mark(&mut self, id: u8, comp: u8) {
        self.lig_props = id << 5 | (comp & 0x0f);
    }
    /// A default-ignorable character that no lookup has replaced.
    pub fn is_default_ignorable(&self) -> bool {
        self.uprops & U_IGNORABLE != 0 && !self.substituted()
    }
}

/// Position of one glyph in font units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pos {
    pub x_advance: i32,
    pub y_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    /// Relative index of the glyph this one is attached to.
    chain: i16,
    attach: u8,
}

const ATTACH_MARK: u8 = 1;
const ATTACH_CURSIVE: u8 = 2;

/// Merge the clusters of `buf[start..end]` into the smallest, widening the
/// range over neighbours that shared a changed cluster.
pub(crate) fn merge_clusters(buf: &mut [Glyph], mut start: usize, mut end: usize) {
    if end > buf.len() || start + 2 > end {
        return;
    }
    let cluster = buf[start..end].iter().map(|g| g.cluster).min().unwrap_or(0);
    if cluster != buf[end - 1].cluster {
        while end < buf.len() && buf[end - 1].cluster == buf[end].cluster {
            end += 1;
        }
    }
    if cluster != buf[start].cluster {
        while start > 0 && buf[start - 1].cluster == buf[start].cluster {
            start -= 1;
        }
    }
    for g in &mut buf[start..end] {
        g.cluster = cluster;
    }
}

/// Which table a plan or lookup belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Table {
    Gsub,
    Gpos,
}

/// A feature request: tag, mask, stage, and how joiners and syllables
/// constrain matching.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FeatureReq {
    pub tag: [u8; 4],
    pub mask: u32,
    pub stage: u8,
    pub manual_zwj: bool,
    pub manual_zwnj: bool,
    pub per_syllable: bool,
}

impl FeatureReq {
    pub fn new(tag: &[u8; 4], mask: u32, stage: u8) -> FeatureReq {
        FeatureReq { tag: *tag, mask, stage, manual_zwj: false, manual_zwnj: false, per_syllable: false }
    }
    pub fn manual_zwj(mut self) -> Self {
        self.manual_zwj = true;
        self
    }
    pub fn manual_joiners(mut self) -> Self {
        self.manual_zwj = true;
        self.manual_zwnj = true;
        self
    }
    pub fn per_syllable(mut self) -> Self {
        self.per_syllable = true;
        self
    }
}

/// A set of glyphs that may give false positives but never false
/// negatives (HarfBuzz's set digest): three 64-bit masks, each indexed by
/// a different slice of the glyph id. A lookup's digest holds the glyphs
/// it can start at, so most glyphs are rejected without reading the font.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Digest([u64; 3]);

impl Digest {
    const SHIFTS: [u32; 3] = [4, 0, 9];
    const FULL: Digest = Digest([!0; 3]);

    fn add_range(&mut self, a: u16, b: u16) {
        for (m, s) in self.0.iter_mut().zip(Self::SHIFTS) {
            let (lo, hi) = (a as u32 >> s, b as u32 >> s);
            if hi - lo >= 63 {
                *m = !0;
            } else {
                for v in lo..=hi {
                    *m |= 1 << (v & 63);
                }
            }
        }
    }

    pub fn may_have(&self, g: u16) -> bool {
        self.0.iter().zip(Self::SHIFTS).all(|(m, s)| m & (1 << ((g as u32 >> s) & 63)) != 0)
    }

    /// Add a coverage table's glyphs; `false` if its format is unknown.
    fn add_coverage(&mut self, d: Data, off: usize) -> bool {
        let Some(n) = d.u16(off + 2) else { return false };
        match d.u16(off) {
            Some(1) => (0..n as usize).filter_map(|i| d.u16(off + 4 + i * 2)).for_each(|g| self.add_range(g, g)),
            Some(2) => (0..n as usize).filter_map(|i| Some((d.u16(off + 4 + i * 6)?, d.u16(off + 6 + i * 6)?))).for_each(|(a, b)| self.add_range(a, b.max(a))),
            _ => return false,
        }
        true
    }
}

/// The digest of the glyphs a lookup can start at: the union of each
/// subtable's first coverage (the input coverage of contextual subtables,
/// the mark coverage of mark attachment).
fn lookup_digest(d: Data, table: usize, index: u16, which: Table) -> Digest {
    let Some(lk) = lookup(d, table, index, which) else { return Digest::default() };
    let mut digest = Digest::default();
    for &st in &lk.subtables {
        let format = d.u16(st);
        let cov = match (which, lk.kind, format) {
            (Table::Gsub, 5, Some(3)) | (Table::Gpos, 7, Some(3)) => d.off16(st, st + 6),
            (Table::Gsub, 6, Some(3)) | (Table::Gpos, 8, Some(3)) => d.u16(st + 2).and_then(|bt| d.off16(st, st + 6 + bt as usize * 2)),
            _ => d.off16(st, st + 2),
        };
        if !cov.is_some_and(|c| digest.add_coverage(d, c)) {
            return Digest::FULL;
        }
    }
    digest
}

/// A lookup chosen by the plan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlannedLookup {
    pub index: u16,
    pub mask: u32,
    pub auto_zwj: bool,
    pub auto_zwnj: bool,
    pub per_syllable: bool,
    pub digest: Digest,
}

/// Lookups to apply, grouped by stage.
#[derive(Clone, Debug, Default)]
pub(crate) struct Plan {
    pub stages: Vec<Vec<PlannedLookup>>,
    /// The script tag chosen in the table (`DFLT` or `latn` when it fell
    /// back).
    pub script: Option<[u8; 4]>,
    /// Requested features the font has, with their stage.
    pub found: Vec<([u8; 4], u8)>,
}

impl Plan {
    pub fn has_feature(&self, tag: &[u8; 4]) -> bool {
        self.found.iter().any(|f| &f.0 == tag)
    }
    /// Lookups in the stage of feature `tag` (empty if the font lacks it).
    pub fn stage_lookups(&self, tag: &[u8; 4]) -> &[PlannedLookup] {
        match self.found.iter().find(|f| &f.0 == tag) {
            Some(f) => self.stages.get(f.1 as usize).map(|s| s.as_slice()).unwrap_or(&[]),
            None => &[],
        }
    }
}

/// The default language system of the first script in `scripts` the table
/// has, falling back to `DFLT`, `dflt` and `latn`.
fn langsys(d: Data, table: usize, scripts: &[[u8; 4]]) -> Option<(Option<usize>, [u8; 4])> {
    let list = d.off16(table, table + 4)?;
    let n = d.u16(list)? as usize;
    let find = |want: &[u8; 4]| -> Option<usize> {
        for i in 0..n {
            let rec = list + 2 + i * 6;
            if d.tag(rec)? == *want {
                return d.off16(list, rec + 4);
            }
        }
        None
    };
    let (script, tag) = scripts.iter().chain([b"DFLT", b"dflt", b"latn"]).find_map(|s| find(s).map(|o| (o, *s)))?;
    // A script without a default language system has no features.
    Some((d.off16(script, script), tag))
}

/// Build a plan for one table from the requested features.
pub(crate) fn plan(d: Data, t: &Tables, which: Table, scripts: &[[u8; 4]], features: &[FeatureReq]) -> Plan {
    // Every stage exists even when the font has nothing for it: shapers
    // pause between stages whatever the font.
    let max_stage = features.iter().map(|f| f.stage).max().unwrap_or(0) as usize;
    let empty = || Plan { stages: vec![Vec::new(); max_stage + 1], ..Plan::default() };
    let table = t.table(which);
    if table == 0 {
        return empty();
    }
    let build = || -> Option<Plan> {
        let (ls, script) = langsys(d, table, scripts)?;
        let Some(ls) = ls else { return Some(Plan { script: Some(script), ..empty() }) };
        let flist = d.off16(table, table + 6)?;
        let nfeat = d.u16(flist)?;
        let nlookups = d.off16(table, table + 8).and_then(|l| d.u16(l)).unwrap_or(0);
        let req_idx = d.u16(ls + 2)?;
        let count = d.u16(ls + 4)? as usize;
        let mut indices: Vec<(u16, bool)> = (0..count).filter_map(|i| d.u16(ls + 6 + i * 2)).map(|i| (i, false)).collect();
        if req_idx != 0xffff {
            indices.push((req_idx, true));
        }
        let mut plan = Plan { script: Some(script), ..empty() };
        for (fi, required) in indices {
            if fi >= nfeat {
                continue;
            }
            let rec = flist + 2 + fi as usize * 6;
            let tag = d.tag(rec)?;
            let Some(feat) = d.off16(flist, rec + 4) else { continue };
            let mut reqs: Vec<FeatureReq> = features.iter().filter(|r| r.tag == tag).copied().collect();
            if reqs.is_empty() && required {
                reqs.push(FeatureReq::new(&tag, super::shape::MASK_GLOBAL, 0));
            }
            if let Some(r) = reqs.first() {
                if !plan.has_feature(&tag) {
                    plan.found.push((tag, r.stage));
                }
            }
            for req in reqs {
                let nl = d.u16(feat + 2).unwrap_or(0) as usize;
                for k in 0..nl {
                    let Some(li) = d.u16(feat + 4 + k * 2) else { continue };
                    if li >= nlookups {
                        continue;
                    }
                    let stage = &mut plan.stages[req.stage as usize];
                    match stage.iter_mut().find(|p| p.index == li) {
                        Some(p) => {
                            p.mask |= req.mask;
                            p.auto_zwj &= !req.manual_zwj;
                            p.auto_zwnj &= !req.manual_zwnj;
                        }
                        None => stage.push(PlannedLookup {
                            index: li,
                            mask: req.mask,
                            auto_zwj: !req.manual_zwj,
                            auto_zwnj: !req.manual_zwnj,
                            per_syllable: req.per_syllable,
                            digest: lookup_digest(d, table, li, which),
                        }),
                    }
                }
            }
        }
        for s in &mut plan.stages {
            s.sort_by_key(|p| p.index);
        }
        Some(plan)
    };
    build().unwrap_or_else(empty)
}

/// A lookup's type, flags (with the mark filtering set in the high half)
/// and subtable offsets, extension subtables resolved.
struct Lookup {
    kind: u16,
    props: u32,
    subtables: Vec<usize>,
}

fn lookup(d: Data, table: usize, index: u16, which: Table) -> Option<Lookup> {
    let list = d.off16(table, table + 8)?;
    if index >= d.u16(list)? {
        return None;
    }
    let lk = d.off16(list, list + 2 + index as usize * 2)?;
    let declared = d.u16(lk)?;
    let flag = d.u16(lk + 2)?;
    let n = d.u16(lk + 4)? as usize;
    let mut props = flag as u32;
    if flag & 0x10 != 0 {
        props |= (d.u16(lk + 6 + n * 2)? as u32) << 16;
    }
    let ext = match which {
        Table::Gsub => 7,
        Table::Gpos => 9,
    };
    let mut kind = declared;
    let mut subtables = Vec::with_capacity(n);
    for i in 0..n {
        let Some(mut st) = d.off16(lk, lk + 6 + i * 2) else { continue };
        if declared == ext {
            // Extension: format 1, real type, offset32.
            let (Some(real), Some(off)) = (d.u16(st + 2), d.off32(st, st + 4)) else { continue };
            if real == ext {
                continue;
            }
            st = off;
            kind = real;
        }
        subtables.push(st);
    }
    if kind == ext {
        return None;
    }
    Some(Lookup { kind, props, subtables })
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Skip {
    No,
    Yes,
    /// A default ignorable: matched if it is what is wanted, else skipped.
    Maybe,
}

/// How an iteration skips glyphs (HarfBuzz's skipping iterator).
#[derive(Clone, Copy)]
struct Iter {
    props: u32,
    ignore_zwnj: bool,
    ignore_zwj: bool,
    ignore_hidden: bool,
    mask: u32,
    /// Only match glyphs of this syllable (0 = any).
    syllable: u8,
}

const MAX_NESTING: u8 = 64;

/// State shared by lookups while a table is applied to a buffer.
pub(crate) struct Ctx<'a> {
    pub d: Data<'a>,
    pub t: &'a Tables,
    pub which: Table,
    pub rtl: bool,
    has_classes: bool,
    lig_serial: u8,
    nesting: u8,
    props: u32,
    mask: u32,
    auto_zwj: bool,
    auto_zwnj: bool,
    per_syllable: bool,
}

type Want<'w> = Option<&'w dyn Fn(&Glyph) -> bool>;

impl<'a> Ctx<'a> {
    pub fn new(d: Data<'a>, t: &'a Tables, which: Table, rtl: bool) -> Ctx<'a> {
        Ctx { d, t, which, rtl, has_classes: t.has_glyph_classes(d), lig_serial: 0, nesting: 0, props: 0, mask: 0, auto_zwj: true, auto_zwnj: true, per_syllable: false }
    }

    fn gpos(&self) -> bool {
        self.which == Table::Gpos
    }

    fn check_glyph_property(&self, g: &Glyph, props: u32) -> bool {
        let gp = g.props as u32;
        if gp & props & 0x0e != 0 {
            return false;
        }
        if gp & PROP_MARK as u32 != 0 {
            if props & 0x10 != 0 {
                return self.t.in_mark_set(self.d, (props >> 16) as u16, g.id);
            }
            if props & 0xff00 != 0 {
                return props & 0xff00 == gp & 0xff00;
            }
        }
        true
    }

    fn iter_input(&self, buf: &[Glyph], i: usize) -> Iter {
        Iter {
            props: self.props,
            ignore_zwnj: self.gpos(),
            ignore_zwj: self.auto_zwj,
            ignore_hidden: self.gpos(),
            mask: self.mask,
            syllable: if self.per_syllable && !self.gpos() { buf[i].syllable } else { 0 },
        }
    }

    fn iter_context(&self, buf: &[Glyph], i: usize, restrict: bool) -> Iter {
        let input = self.iter_input(buf, i);
        Iter { ignore_zwnj: self.gpos() || self.auto_zwnj, ignore_zwj: true, mask: u32::MAX, syllable: if restrict { input.syllable } else { 0 }, ..input }
    }

    fn may_skip(&self, it: &Iter, g: &Glyph) -> Skip {
        if !self.check_glyph_property(g, it.props) {
            return Skip::Yes;
        }
        let u = g.uprops;
        if g.is_default_ignorable() && (it.ignore_zwnj || u & U_ZWNJ == 0) && (it.ignore_zwj || u & U_ZWJ == 0) && (it.ignore_hidden || u & U_HIDDEN == 0) {
            return Skip::Maybe;
        }
        Skip::No
    }

    /// One step of an iteration: `Some(true)` the glyph matches,
    /// `Some(false)` matching fails, `None` the glyph is skipped.
    fn step(&self, it: &Iter, g: &Glyph, want: Want) -> Option<bool> {
        let skip = self.may_skip(it, g);
        if skip == Skip::Yes {
            return None;
        }
        let ok = g.mask & it.mask != 0 && (it.syllable == 0 || it.syllable == g.syllable);
        // A wanted glyph matches outright; with nothing wanted, a glyph
        // matches unless it is an ignorable that may be skipped.
        let matched = match want {
            Some(f) => ok && f(g),
            None => ok && skip == Skip::No,
        };
        if matched {
            Some(true)
        } else if skip == Skip::No {
            Some(false)
        } else {
            None
        }
    }

    fn next(&self, it: &Iter, buf: &[Glyph], i: usize, want: Want) -> Option<usize> {
        for (k, g) in buf.iter().enumerate().skip(i + 1) {
            match self.step(it, g, want) {
                Some(true) => return Some(k),
                Some(false) => return None,
                None => {}
            }
        }
        None
    }

    fn prev(&self, it: &Iter, buf: &[Glyph], i: usize, want: Want) -> Option<usize> {
        for k in (0..i).rev() {
            match self.step(it, &buf[k], want) {
                Some(true) => return Some(k),
                Some(false) => return None,
                None => {}
            }
        }
        None
    }

    fn next_lig_id(&mut self) -> u8 {
        self.lig_serial = self.lig_serial % 7 + 1;
        self.lig_serial
    }

    /// Update props after a substitution (HarfBuzz's `_set_glyph_class`).
    fn set_glyph_class(&self, g: &mut Glyph, class_guess: u16, ligature: bool, component: bool) {
        let mut props = g.props | PROP_SUBSTITUTED;
        if ligature {
            props |= PROP_LIGATED;
            props &= !PROP_MULTIPLIED;
        }
        if component {
            props |= PROP_MULTIPLIED;
        }
        if self.has_classes {
            props = (props & PROP_PRESERVE) | self.t.glyph_props(self.d, g.id);
        } else if class_guess != 0 {
            props = (props & PROP_PRESERVE) | class_guess;
        }
        g.props = props;
    }

    fn replace(&self, g: &mut Glyph, id: u16) {
        g.id = id;
        self.set_glyph_class(g, 0, false, false);
    }
}

/// Apply every planned lookup, stage by stage, calling `pause` after each
/// stage (shapers reorder glyphs between stages).
pub(crate) fn apply_plan(cx: &mut Ctx, plan: &Plan, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, mut pause: impl FnMut(usize, &mut Vec<Glyph>)) {
    for (si, stage) in plan.stages.iter().enumerate() {
        for l in stage {
            apply_lookup(cx, l, buf, pos);
        }
        pause(si, buf);
        pos.resize(buf.len(), Pos::default());
    }
}

fn apply_lookup(cx: &mut Ctx, pl: &PlannedLookup, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>) {
    if !buf.iter().any(|g| pl.digest.may_have(g.id)) {
        return;
    }
    let Some(lk) = lookup(cx.d, cx.t.table(cx.which), pl.index, cx.which) else { return };
    cx.props = lk.props;
    cx.mask = pl.mask;
    cx.auto_zwj = pl.auto_zwj;
    cx.auto_zwnj = pl.auto_zwnj;
    cx.per_syllable = pl.per_syllable;
    if cx.which == Table::Gsub && lk.kind == 8 {
        // Reverse chaining: right to left, in place.
        for i in (0..buf.len()).rev() {
            if pl.digest.may_have(buf[i].id) && buf[i].mask & pl.mask != 0 && cx.check_glyph_property(&buf[i], lk.props) {
                for &st in &lk.subtables {
                    if reverse_chain(cx, st, buf, i) {
                        break;
                    }
                }
            }
        }
        return;
    }
    let mut i = 0;
    while i < buf.len() {
        let mut next = None;
        if pl.digest.may_have(buf[i].id) && buf[i].mask & pl.mask != 0 && cx.check_glyph_property(&buf[i], lk.props) {
            let before = buf.len();
            for &st in &lk.subtables {
                if let Some(n) = apply_subtable(cx, lk.kind, st, buf, pos, i) {
                    // A step that neither moved on nor shrank the buffer
                    // would repeat forever.
                    next = Some(if n <= i && buf.len() >= before { i + 1 } else { n });
                    break;
                }
            }
        }
        i = next.unwrap_or(i + 1);
    }
}

/// Apply one subtable at `i`. Returns the index to continue from.
fn apply_subtable(cx: &mut Ctx, kind: u16, st: usize, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, i: usize) -> Option<usize> {
    let d = cx.d;
    match (cx.which, kind) {
        (Table::Gsub, 1) => {
            let g = buf[i].id;
            let ci = coverage(d, d.off16(st, st + 2)?, g)?;
            let new = match d.u16(st)? {
                1 => (g as i32 + d.i16(st + 4)? as i32) as u16,
                2 => {
                    if ci >= d.u16(st + 4)? {
                        return None;
                    }
                    d.u16(st + 6 + ci as usize * 2)?
                }
                _ => return None,
            };
            cx.replace(&mut buf[i], new);
            Some(i + 1)
        }
        (Table::Gsub, 2) => {
            if d.u16(st)? != 1 {
                return None;
            }
            let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
            if ci >= d.u16(st + 4)? {
                return None;
            }
            let seq = d.off16(st, st + 6 + ci as usize * 2)?;
            let n = d.u16(seq)? as usize;
            let glyphs: Vec<u16> = (0..n).map(|k| d.u16(seq + 2 + k * 2)).collect::<Option<_>>()?;
            match glyphs.len() {
                0 => {
                    buf.remove(i);
                    pos.truncate(buf.len());
                    Some(i)
                }
                1 => {
                    cx.replace(&mut buf[i], glyphs[0]);
                    Some(i + 1)
                }
                len => {
                    let base = buf[i];
                    let klass = if base.is_ligature() { PROP_BASE } else { 0 };
                    let out: Vec<Glyph> = glyphs
                        .iter()
                        .enumerate()
                        .map(|(k, &id)| {
                            let mut g = base;
                            if base.lig_id() == 0 {
                                g.set_lig_props_for_mark(0, k as u8);
                            }
                            g.id = id;
                            cx.set_glyph_class(&mut g, klass, false, true);
                            g
                        })
                        .collect();
                    buf.splice(i..i + 1, out);
                    pos.resize(buf.len(), Pos::default());
                    Some(i + len)
                }
            }
        }
        (Table::Gsub, 3) => {
            if d.u16(st)? != 1 {
                return None;
            }
            let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
            if ci >= d.u16(st + 4)? {
                return None;
            }
            let set = d.off16(st, st + 6 + ci as usize * 2)?;
            if d.u16(set)? == 0 {
                return None;
            }
            cx.replace(&mut buf[i], d.u16(set + 2)?);
            Some(i + 1)
        }
        (Table::Gsub, 4) => ligature(cx, st, buf, pos, i),
        (Table::Gsub, 5) | (Table::Gpos, 7) => context(cx, st, buf, pos, i),
        (Table::Gsub, 6) | (Table::Gpos, 8) => chain_context(cx, st, buf, pos, i),
        (Table::Gpos, 1) => {
            let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
            let vf = d.u16(st + 4)?;
            let rec = match d.u16(st)? {
                1 => st + 6,
                2 => {
                    if ci >= d.u16(st + 6)? {
                        return None;
                    }
                    st + 8 + ci as usize * value_size(vf)
                }
                _ => return None,
            };
            apply_value(d, vf, rec, &mut pos[i]);
            Some(i + 1)
        }
        (Table::Gpos, 2) => pair_pos(cx, st, buf, pos, i),
        (Table::Gpos, 3) => cursive(cx, st, buf, pos, i),
        (Table::Gpos, 4) => mark_base(cx, st, buf, pos, i),
        (Table::Gpos, 5) => mark_lig(cx, st, buf, pos, i),
        (Table::Gpos, 6) => mark_mark(cx, st, buf, pos, i),
        _ => None,
    }
}

/// Match `count - 1` more input glyphs after `i`, with the ligature
/// component rules. Returns positions, the end, and the total number of
/// ligature components.
fn match_input(cx: &Ctx, buf: &[Glyph], i: usize, count: usize, want: &dyn Fn(usize, &Glyph) -> bool) -> Option<(Vec<usize>, usize, u8)> {
    let it = cx.iter_input(buf, i);
    let mut positions = Vec::with_capacity(count);
    positions.push(i);
    let (first_id, first_comp) = (buf[i].lig_id(), buf[i].lig_comp());
    let mut ligbase_may_skip: Option<bool> = None;
    let mut total = buf[i].lig_num_comps() as u32;
    let mut k = i;
    for item in 1..count {
        k = cx.next(&it, buf, k, Some(&|g: &Glyph| want(item, g)))?;
        positions.push(k);
        let (id, comp) = (buf[k].lig_id(), buf[k].lig_comp());
        if first_id != 0 && first_comp != 0 {
            // Components attached to a ligature component must all be
            // attached to that same component...
            if first_id != id || first_comp != comp {
                // ...unless that ligature is itself skipped by this lookup.
                let may_skip = *ligbase_may_skip.get_or_insert_with(|| {
                    let mut j = i;
                    let mut found = false;
                    while j > 0 && buf[j - 1].lig_id() == first_id {
                        j -= 1;
                        if buf[j].lig_comp() == 0 {
                            found = true;
                            break;
                        }
                    }
                    found && cx.may_skip(&it, &buf[j]) == Skip::Yes
                });
                if !may_skip {
                    return None;
                }
            }
        } else if id != 0 && comp != 0 && id != first_id {
            return None;
        }
        total += buf[k].lig_num_comps() as u32;
    }
    Some((positions, k + 1, total.min(15) as u8))
}

fn ligature(cx: &mut Ctx, st: usize, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, i: usize) -> Option<usize> {
    let d = cx.d;
    if d.u16(st)? != 1 {
        return None;
    }
    let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
    if ci >= d.u16(st + 4)? {
        return None;
    }
    let set = d.off16(st, st + 6 + ci as usize * 2)?;
    for li in 0..d.u16(set)? as usize {
        let Some(lig) = d.off16(set, set + 2 + li * 2) else { continue };
        let (Some(lig_glyph), Some(ncomp)) = (d.u16(lig), d.u16(lig + 2)) else { continue };
        let count = ncomp as usize;
        if count == 0 {
            continue;
        }
        if count == 1 {
            cx.replace(&mut buf[i], lig_glyph);
            return Some(i + 1);
        }
        let want = |k: usize, g: &Glyph| d.u16(lig + 4 + (k - 1) * 2) == Some(g.id);
        let Some((positions, end, total)) = match_input(cx, buf, i, count, &want) else { continue };
        ligate(cx, buf, &positions, end, lig_glyph, total);
        pos.truncate(buf.len());
        return Some(end - (count - 1));
    }
    None
}

/// Replace the matched components with the ligature glyph; glyphs skipped
/// between components stay, renumbered to the component they followed.
fn ligate(cx: &mut Ctx, buf: &mut Vec<Glyph>, positions: &[usize], end: usize, lig_glyph: u16, total: u8) {
    let first = positions[0];
    merge_clusters(buf, first, end);
    let rest_marks = positions[1..].iter().all(|&p| buf[p].is_mark());
    let is_base_lig = buf[first].is_base() && rest_marks;
    let is_mark_lig = buf[first].is_mark() && rest_marks;
    let is_lig = !is_base_lig && !is_mark_lig;
    let klass = if is_lig { PROP_LIGATURE } else { 0 };
    let lig_id = if is_lig { cx.next_lig_id() } else { 0 };
    let mut last_lig_id = buf[first].lig_id();
    let mut last_num = buf[first].lig_num_comps();
    let mut so_far = last_num;
    if is_lig {
        buf[first].set_lig_props_for_ligature(lig_id, total);
    }
    buf[first].id = lig_glyph;
    let mut g = buf[first];
    cx.set_glyph_class(&mut g, klass, true, false);
    buf[first] = g;
    for w in positions.windows(2) {
        if is_lig {
            for g in &mut buf[w[0] + 1..w[1]] {
                let mut comp = g.lig_comp();
                if comp == 0 {
                    comp = last_num;
                }
                let new = so_far - last_num + comp.min(last_num);
                g.set_lig_props_for_mark(lig_id, new);
            }
        }
        last_lig_id = buf[w[1]].lig_id();
        last_num = buf[w[1]].lig_num_comps();
        so_far = so_far.saturating_add(last_num);
    }
    if !is_mark_lig && last_lig_id != 0 {
        // Marks after the last component that belonged to it.
        let last = *positions.last().expect("non-empty");
        for g in &mut buf[last + 1..] {
            if g.lig_id() != last_lig_id {
                break;
            }
            let comp = g.lig_comp();
            if comp == 0 {
                break;
            }
            let new = so_far - last_num + comp.min(last_num);
            g.set_lig_props_for_mark(lig_id, new);
        }
    }
    for &p in positions[1..].iter().rev() {
        buf.remove(p);
    }
}

/// Apply nested lookups at matched positions (HarfBuzz's `apply_lookup`).
/// Returns the index to continue from.
fn apply_nested(cx: &mut Ctx, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, mut matched: Vec<usize>, match_end: usize, records: &[(u16, u16)]) -> usize {
    if cx.nesting >= MAX_NESTING {
        return match_end;
    }
    let mut end = match_end as isize;
    let table = cx.t.table(cx.which);
    let saved = cx.props;
    for &(seq, li) in records {
        let idx = seq as usize;
        let count = matched.len();
        if idx >= count || matched[idx] >= buf.len() {
            continue;
        }
        let Some(lk) = lookup(cx.d, table, li, cx.which) else { continue };
        let orig_len = buf.len();
        let at = matched[idx];
        cx.props = lk.props;
        cx.nesting += 1;
        // Reverse chaining substitutions cannot be nested.
        let applied = !(cx.which == Table::Gsub && lk.kind == 8) && lk.subtables.iter().any(|&st| apply_subtable(cx, lk.kind, st, buf, pos, at).is_some());
        cx.nesting -= 1;
        cx.props = saved;
        if !applied {
            continue;
        }
        let mut delta = buf.len() as isize - orig_len as isize;
        if delta == 0 {
            continue;
        }
        // Growth is assumed to be new glyphs right after `at`; shrinkage,
        // the loss of the match positions after it.
        end += delta;
        if end < at as isize {
            delta += at as isize - end;
            end = at as isize;
        }
        let next = idx + 1;
        if delta > 0 {
            for p in matched.iter_mut().skip(next) {
                *p = (*p as isize + delta) as usize;
            }
            matched.splice(next..next, (1..=delta as usize).map(|k| at + k));
        } else {
            let delta = delta.max(next as isize - count as isize);
            matched.drain(next..next + (-delta) as usize);
            for p in matched.iter_mut().skip(next) {
                *p = (*p as isize + delta).max(0) as usize;
            }
        }
    }
    end.max(0) as usize
}

fn read_records(d: Data, at: usize, n: usize) -> Option<Vec<(u16, u16)>> {
    (0..n).map(|k| Some((d.u16(at + k * 4)?, d.u16(at + k * 4 + 2)?))).collect()
}

fn match_backtrack(cx: &Ctx, buf: &[Glyph], i: usize, n: usize, want: &dyn Fn(usize, &Glyph) -> bool) -> bool {
    let it = cx.iter_context(buf, i, true);
    let mut k = i;
    for item in 0..n {
        match cx.prev(&it, buf, k, Some(&|g: &Glyph| want(item, g))) {
            Some(p) => k = p,
            None => return false,
        }
    }
    true
}

fn match_lookahead(cx: &Ctx, buf: &[Glyph], i: usize, last: usize, n: usize, want: &dyn Fn(usize, &Glyph) -> bool) -> bool {
    let it = cx.iter_context(buf, i, last == i);
    let mut k = last;
    for item in 0..n {
        match cx.next(&it, buf, k, Some(&|g: &Glyph| want(item, g))) {
            Some(p) => k = p,
            None => return false,
        }
    }
    true
}

fn context(cx: &mut Ctx, st: usize, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, i: usize) -> Option<usize> {
    let d = cx.d;
    match d.u16(st)? {
        fmt @ (1 | 2) => {
            let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
            let cd = if fmt == 2 { d.off16(st, st + 4) } else { None };
            let sets_at = if fmt == 2 { st + 6 } else { st + 4 };
            let key = if fmt == 2 { class_of(d, cd, buf[i].id) } else { ci };
            if key >= d.u16(sets_at)? {
                return None;
            }
            let set = d.off16(st, sets_at + 2 + key as usize * 2)?;
            let val = |g: &Glyph| if fmt == 2 { class_of(d, cd, g.id) } else { g.id };
            for r in 0..d.u16(set)? as usize {
                let Some(rule) = d.off16(set, set + 2 + r * 2) else { continue };
                let (Some(gc), Some(lc)) = (d.u16(rule), d.u16(rule + 2)) else { continue };
                let gc = gc as usize;
                if gc == 0 {
                    continue;
                }
                let want = |k: usize, g: &Glyph| d.u16(rule + 4 + (k - 1) * 2) == Some(val(g));
                if let Some((m, end, _)) = match_input(cx, buf, i, gc, &want) {
                    let recs = read_records(d, rule + 4 + (gc - 1) * 2, lc as usize)?;
                    return Some(apply_nested(cx, buf, pos, m, end, &recs));
                }
            }
            None
        }
        3 => {
            let gc = d.u16(st + 2)? as usize;
            let lc = d.u16(st + 4)? as usize;
            if gc == 0 {
                return None;
            }
            coverage(d, d.off16(st, st + 6)?, buf[i].id)?;
            let want = |k: usize, g: &Glyph| d.off16(st, st + 6 + k * 2).and_then(|c| coverage(d, c, g.id)).is_some();
            let (m, end, _) = match_input(cx, buf, i, gc, &want)?;
            let recs = read_records(d, st + 6 + gc * 2, lc)?;
            Some(apply_nested(cx, buf, pos, m, end, &recs))
        }
        _ => None,
    }
}

fn chain_context(cx: &mut Ctx, st: usize, buf: &mut Vec<Glyph>, pos: &mut Vec<Pos>, i: usize) -> Option<usize> {
    let d = cx.d;
    match d.u16(st)? {
        fmt @ (1 | 2) => {
            let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
            let (bcd, icd, lcd, sets_at) = if fmt == 2 { (d.off16(st, st + 4), d.off16(st, st + 6), d.off16(st, st + 8), st + 10) } else { (None, None, None, st + 4) };
            let key = if fmt == 2 { class_of(d, icd, buf[i].id) } else { ci };
            if key >= d.u16(sets_at)? {
                return None;
            }
            let set = d.off16(st, sets_at + 2 + key as usize * 2)?;
            let val = |cd: Option<usize>, g: &Glyph| if fmt == 2 { class_of(d, cd, g.id) } else { g.id };
            for r in 0..d.u16(set)? as usize {
                let Some(rule) = d.off16(set, set + 2 + r * 2) else { continue };
                let Some(bc) = d.u16(rule) else { continue };
                let bc = bc as usize;
                let ip = rule + 2 + bc * 2;
                let Some(ic) = d.u16(ip) else { continue };
                let ic = ic as usize;
                if ic == 0 {
                    continue;
                }
                let lp = ip + 2 + (ic - 1) * 2;
                let Some(lac) = d.u16(lp) else { continue };
                let lac = lac as usize;
                let rp = lp + 2 + lac * 2;
                let Some(rc) = d.u16(rp) else { continue };
                let inw = |k: usize, g: &Glyph| d.u16(ip + 2 + (k - 1) * 2) == Some(val(icd, g));
                let Some((m, end, _)) = match_input(cx, buf, i, ic, &inw) else { continue };
                let lw = |k: usize, g: &Glyph| d.u16(lp + 2 + k * 2) == Some(val(lcd, g));
                if !match_lookahead(cx, buf, i, end - 1, lac, &lw) {
                    continue;
                }
                let bw = |k: usize, g: &Glyph| d.u16(rule + 2 + k * 2) == Some(val(bcd, g));
                if !match_backtrack(cx, buf, i, bc, &bw) {
                    continue;
                }
                let recs = read_records(d, rp + 2, rc as usize)?;
                return Some(apply_nested(cx, buf, pos, m, end, &recs));
            }
            None
        }
        3 => {
            let bc = d.u16(st + 2)? as usize;
            let ip = st + 4 + bc * 2;
            let ic = d.u16(ip)? as usize;
            if ic == 0 {
                return None;
            }
            let lp = ip + 2 + ic * 2;
            let lac = d.u16(lp)? as usize;
            let rp = lp + 2 + lac * 2;
            let rc = d.u16(rp)? as usize;
            let cov = |at: usize, g: &Glyph| d.off16(st, at).and_then(|c| coverage(d, c, g.id)).is_some();
            if !cov(ip + 2, &buf[i]) {
                return None;
            }
            let (m, end, _) = match_input(cx, buf, i, ic, &|k, g| cov(ip + 2 + k * 2, g))?;
            if !match_lookahead(cx, buf, i, end - 1, lac, &|k, g| cov(lp + 2 + k * 2, g)) {
                return None;
            }
            if !match_backtrack(cx, buf, i, bc, &|k, g| cov(st + 4 + k * 2, g)) {
                return None;
            }
            let recs = read_records(d, rp + 2, rc)?;
            Some(apply_nested(cx, buf, pos, m, end, &recs))
        }
        _ => None,
    }
}

fn reverse_chain(cx: &mut Ctx, st: usize, buf: &mut [Glyph], i: usize) -> bool {
    let d = cx.d;
    let f = || -> Option<u16> {
        if d.u16(st)? != 1 {
            return None;
        }
        let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
        let bc = d.u16(st + 4)? as usize;
        let lp = st + 6 + bc * 2;
        let lac = d.u16(lp)? as usize;
        let sp = lp + 2 + lac * 2;
        if ci >= d.u16(sp)? {
            return None;
        }
        let cov = |at: usize, g: &Glyph| d.off16(st, at).and_then(|c| coverage(d, c, g.id)).is_some();
        if !match_backtrack(cx, buf, i, bc, &|k, g| cov(st + 6 + k * 2, g)) {
            return None;
        }
        if !match_lookahead(cx, buf, i, i, lac, &|k, g| cov(lp + 2 + k * 2, g)) {
            return None;
        }
        d.u16(sp + 2 + ci as usize * 2)
    };
    match f() {
        Some(id) => {
            cx.replace(&mut buf[i], id);
            true
        }
        None => false,
    }
}

/// Whether one of `lookups` would substitute exactly `glyphs`, ignoring
/// lookup flags (HarfBuzz's `would_substitute`). With `zero_context`,
/// chaining rules that need backtrack or lookahead do not count.
pub(crate) fn would_substitute(d: Data, t: &Tables, lookups: &[PlannedLookup], glyphs: &[u16], zero_context: bool) -> bool {
    lookups.iter().any(|l| {
        let Some(lk) = lookup(d, t.gsub, l.index, Table::Gsub) else { return false };
        lk.subtables.iter().any(|&st| would_apply(d, lk.kind, st, glyphs, zero_context).unwrap_or(false))
    })
}

fn would_apply(d: Data, kind: u16, st: usize, g: &[u16], zero_context: bool) -> Option<bool> {
    let n = g.len();
    let fmt = d.u16(st)?;
    // The first glyph is not checked here, as in HarfBuzz.
    let input_matches = |count: usize, item: &dyn Fn(usize) -> Option<u16>, val: &dyn Fn(u16) -> u16| count == n && (1..count).all(|k| item(k - 1) == Some(val(g[k])));
    Some(match kind {
        1..=3 | 8 => n == 1 && coverage(d, d.off16(st, st + 2)?, g[0]).is_some(),
        4 => {
            let Some(ci) = coverage(d, d.off16(st, st + 2)?, g[0]) else { return Some(false) };
            if ci >= d.u16(st + 4)? {
                return Some(false);
            }
            let set = d.off16(st, st + 6 + ci as usize * 2)?;
            (0..d.u16(set)? as usize).any(|li| {
                let Some(lig) = d.off16(set, set + 2 + li * 2) else { return false };
                let count = d.u16(lig + 2).unwrap_or(0) as usize;
                input_matches(count, &|k| d.u16(lig + 4 + k * 2), &|x| x)
            })
        }
        5 if fmt == 1 || fmt == 2 => {
            let cd = if fmt == 2 { d.off16(st, st + 4) } else { None };
            let sets_at = if fmt == 2 { st + 6 } else { st + 4 };
            let key = if fmt == 2 { class_of(d, cd, g[0]) } else { coverage(d, d.off16(st, st + 2)?, g[0]).unwrap_or(0xffff) };
            if key >= d.u16(sets_at)? {
                return Some(false);
            }
            let set = d.off16(st, sets_at + 2 + key as usize * 2)?;
            let val = |x: u16| if fmt == 2 { class_of(d, cd, x) } else { x };
            (0..d.u16(set)? as usize).any(|r| {
                let Some(rule) = d.off16(set, set + 2 + r * 2) else { return false };
                let count = d.u16(rule).unwrap_or(0) as usize;
                input_matches(count, &|k| d.u16(rule + 4 + k * 2), &val)
            })
        }
        5 if fmt == 3 => {
            let count = d.u16(st + 2)? as usize;
            count == n && (1..count).all(|k| d.off16(st, st + 6 + k * 2).and_then(|c| coverage(d, c, g[k])).is_some())
        }
        6 if fmt == 1 || fmt == 2 => {
            let icd = if fmt == 2 { d.off16(st, st + 6) } else { None };
            let sets_at = if fmt == 2 { st + 10 } else { st + 4 };
            let key = if fmt == 2 { class_of(d, icd, g[0]) } else { coverage(d, d.off16(st, st + 2)?, g[0]).unwrap_or(0xffff) };
            if key >= d.u16(sets_at)? {
                return Some(false);
            }
            let set = d.off16(st, sets_at + 2 + key as usize * 2)?;
            let val = |x: u16| if fmt == 2 { class_of(d, icd, x) } else { x };
            (0..d.u16(set)? as usize).any(|r| {
                let Some(rule) = d.off16(set, set + 2 + r * 2) else { return false };
                let bc = d.u16(rule).unwrap_or(0) as usize;
                let ip = rule + 2 + bc * 2;
                let ic = d.u16(ip).unwrap_or(0) as usize;
                let lac = if ic > 0 { d.u16(ip + 2 + (ic - 1) * 2).unwrap_or(0) } else { 0 };
                (!zero_context || (bc == 0 && lac == 0)) && input_matches(ic, &|k| d.u16(ip + 2 + k * 2), &val)
            })
        }
        6 if fmt == 3 => {
            let bc = d.u16(st + 2)? as usize;
            let ip = st + 4 + bc * 2;
            let ic = d.u16(ip)? as usize;
            let lac = d.u16(ip + 2 + ic * 2)? as usize;
            (!zero_context || (bc == 0 && lac == 0)) && ic == n && (1..ic).all(|k| d.off16(st, ip + 2 + k * 2).and_then(|c| coverage(d, c, g[k])).is_some())
        }
        _ => false,
    })
}

fn value_size(vf: u16) -> usize {
    (vf & 0xff).count_ones() as usize * 2
}

/// Apply a ValueRecord (horizontal text: the y advance does not apply).
fn apply_value(d: Data, vf: u16, at: usize, p: &mut Pos) {
    let mut o = at;
    let mut next = || {
        let v = d.i16(o).unwrap_or(0) as i32;
        o += 2;
        v
    };
    if vf & 1 != 0 {
        p.x_offset += next();
    }
    if vf & 2 != 0 {
        p.y_offset += next();
    }
    if vf & 4 != 0 {
        p.x_advance += next();
    }
}

fn pair_pos(cx: &mut Ctx, st: usize, buf: &[Glyph], pos: &mut [Pos], i: usize) -> Option<usize> {
    let d = cx.d;
    let ci = coverage(d, d.off16(st, st + 2)?, buf[i].id)?;
    let j = cx.next(&cx.iter_input(buf, i), buf, i, None)?;
    let vf1 = d.u16(st + 4)?;
    let vf2 = d.u16(st + 6)?;
    let (s1, s2) = (value_size(vf1), value_size(vf2));
    let next = if s2 != 0 { j + 1 } else { j };
    match d.u16(st)? {
        1 => {
            if ci >= d.u16(st + 8)? {
                return None;
            }
            let set = d.off16(st, st + 10 + ci as usize * 2)?;
            let n = d.u16(set)? as usize;
            let rec_size = 2 + s1 + s2;
            let (mut lo, mut hi) = (0usize, n);
            let second = buf[j].id;
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = set + 2 + mid * rec_size;
                let g = d.u16(r)?;
                if g < second {
                    lo = mid + 1;
                } else if g > second {
                    hi = mid;
                } else {
                    apply_value(d, vf1, r + 2, &mut pos[i]);
                    apply_value(d, vf2, r + 2 + s1, &mut pos[j]);
                    return Some(next);
                }
            }
            None
        }
        2 => {
            let c1 = class_of(d, d.off16(st, st + 8), buf[i].id) as usize;
            let c2 = class_of(d, d.off16(st, st + 10), buf[j].id) as usize;
            let (n1, n2) = (d.u16(st + 12)? as usize, d.u16(st + 14)? as usize);
            if c1 >= n1 || c2 >= n2 {
                return None;
            }
            let r = st + 16 + (c1 * n2 + c2) * (s1 + s2);
            apply_value(d, vf1, r, &mut pos[i]);
            apply_value(d, vf2, r + s1, &mut pos[j]);
            Some(next)
        }
        _ => None,
    }
}

fn anchor(d: Data, at: usize) -> Option<(i32, i32)> {
    match d.u16(at)? {
        1..=3 => Some((d.i16(at + 2)? as i32, d.i16(at + 4)? as i32)),
        _ => None,
    }
}

fn cursive(cx: &mut Ctx, st: usize, buf: &[Glyph], pos: &mut [Pos], j: usize) -> Option<usize> {
    let d = cx.d;
    if d.u16(st)? != 1 {
        return None;
    }
    let covo = d.off16(st, st + 2)?;
    let n = d.u16(st + 4)?;
    let this = coverage(d, covo, buf[j].id)?;
    if this >= n {
        return None;
    }
    let (entry_x, entry_y) = anchor(d, d.off16(st, st + 6 + this as usize * 4)?)?;
    let i = cx.prev(&cx.iter_input(buf, j), buf, j, None)?;
    let prev = coverage(d, covo, buf[i].id)?;
    if prev >= n {
        return None;
    }
    let (exit_x, exit_y) = anchor(d, d.off16(st, st + 6 + prev as usize * 4 + 2)?)?;
    if !cx.rtl {
        pos[i].x_advance = exit_x + pos[i].x_offset;
        let dd = entry_x + pos[j].x_offset;
        pos[j].x_advance -= dd;
        pos[j].x_offset -= dd;
    } else {
        let dd = exit_x + pos[i].x_offset;
        pos[i].x_advance -= dd;
        pos[i].x_offset -= dd;
        pos[j].x_advance = entry_x + pos[j].x_offset;
    }
    let (mut child, mut parent) = (i, j);
    let mut y = entry_y - exit_y;
    if cx.props & 1 == 0 {
        std::mem::swap(&mut child, &mut parent);
        y = -y;
    }
    reverse_cursive_chain(pos, child, parent);
    pos[child].attach = ATTACH_CURSIVE;
    pos[child].chain = (parent as isize - child as isize) as i16;
    pos[child].y_offset = y;
    // If the parent was attached to the child, separate them.
    if pos[parent].chain == -pos[child].chain {
        pos[parent].chain = 0;
        pos[parent].y_offset = 0;
    }
    Some(j + 1)
}

fn reverse_cursive_chain(pos: &mut [Pos], i: usize, new_parent: usize) {
    let chain = pos[i].chain;
    if chain == 0 || pos[i].attach & ATTACH_CURSIVE == 0 {
        return;
    }
    pos[i].chain = 0;
    let j = i as isize + chain as isize;
    if j < 0 || j as usize >= pos.len() || j as usize == new_parent {
        return;
    }
    let j = j as usize;
    reverse_cursive_chain(pos, j, new_parent);
    pos[j].y_offset = -pos[i].y_offset;
    pos[j].chain = -chain;
    pos[j].attach = pos[i].attach;
}

/// Mark record of `g`: (class, anchor offset, class count).
fn mark_record(d: Data, st: usize, g: u16) -> Option<(u16, usize, u16)> {
    let mi = coverage(d, d.off16(st, st + 2)?, g)?;
    let class_count = d.u16(st + 6)?;
    let marks = d.off16(st, st + 8)?;
    if mi >= d.u16(marks)? {
        return None;
    }
    let rec = marks + 2 + mi as usize * 4;
    Some((d.u16(rec)?, d.off16(marks, rec + 2)?, class_count))
}

/// Attach mark `i` to glyph `j` through row `row`, column `col` of the
/// anchor matrix at `matrix` (`rows` rows of `cols` offsets).
#[allow(clippy::too_many_arguments)]
fn attach_mark(d: Data, pos: &mut [Pos], i: usize, j: usize, mark_anchor: usize, matrix: usize, row: usize, col: u16, cols: u16) -> Option<usize> {
    if row >= d.u16(matrix)? as usize || col >= cols {
        return None;
    }
    let banchor = d.off16(matrix, matrix + 2 + (row * cols as usize + col as usize) * 2)?;
    let (mx, my) = anchor(d, mark_anchor)?;
    let (bx, by) = anchor(d, banchor)?;
    pos[i].x_offset = bx - mx;
    pos[i].y_offset = by - my;
    pos[i].attach = ATTACH_MARK;
    pos[i].chain = (j as isize - i as isize) as i16;
    Some(i + 1)
}

/// The nearest earlier glyph that is not a mark, skipping ignorables.
fn find_base(cx: &Ctx, buf: &[Glyph], i: usize, accept: &dyn Fn(usize) -> bool) -> Option<usize> {
    let it = Iter { props: 0x08, ..cx.iter_input(buf, i) };
    (0..i).rev().find(|&k| cx.step(&it, &buf[k], None) == Some(true) && accept(k))
}

fn mark_base(cx: &mut Ctx, st: usize, buf: &[Glyph], pos: &mut [Pos], i: usize) -> Option<usize> {
    let d = cx.d;
    if d.u16(st)? != 1 {
        return None;
    }
    let (class, manchor, class_count) = mark_record(d, st, buf[i].id)?;
    let base_cov = d.off16(st, st + 4)?;
    // Attach to the first glyph of a multiple substitution, unless the
    // font covers the others.
    let accept = |k: usize| {
        let g = &buf[k];
        let first_of_seq = !g.multiplied() || g.lig_comp() == 0 || k == 0 || buf[k - 1].is_mark() || !buf[k - 1].multiplied() || g.lig_id() != buf[k - 1].lig_id() || g.lig_comp() != buf[k - 1].lig_comp() + 1;
        first_of_seq || coverage(d, base_cov, g.id).is_some()
    };
    let j = find_base(cx, buf, i, &accept)?;
    let bi = coverage(d, base_cov, buf[j].id)?;
    attach_mark(d, pos, i, j, manchor, d.off16(st, st + 10)?, bi as usize, class, class_count)
}

fn mark_lig(cx: &mut Ctx, st: usize, buf: &[Glyph], pos: &mut [Pos], i: usize) -> Option<usize> {
    let d = cx.d;
    if d.u16(st)? != 1 {
        return None;
    }
    let (class, manchor, class_count) = mark_record(d, st, buf[i].id)?;
    let j = find_base(cx, buf, i, &|_| true)?;
    let li = coverage(d, d.off16(st, st + 4)?, buf[j].id)?;
    let ligs = d.off16(st, st + 10)?;
    if li >= d.u16(ligs)? {
        return None;
    }
    let attach = d.off16(ligs, ligs + 2 + li as usize * 2)?;
    let comps = d.u16(attach)?;
    if comps == 0 {
        return None;
    }
    let (lig_id, mark_id, mark_comp) = (buf[j].lig_id(), buf[i].lig_id(), buf[i].lig_comp());
    let comp = if lig_id != 0 && lig_id == mark_id && mark_comp > 0 { (mark_comp as u16).min(comps) - 1 } else { comps - 1 };
    attach_mark(d, pos, i, j, manchor, attach, comp as usize, class, class_count)
}

fn mark_mark(cx: &mut Ctx, st: usize, buf: &[Glyph], pos: &mut [Pos], i: usize) -> Option<usize> {
    let d = cx.d;
    if d.u16(st)? != 1 {
        return None;
    }
    let (class, manchor, class_count) = mark_record(d, st, buf[i].id)?;
    let it = Iter { props: cx.props & !0x0e, ..cx.iter_input(buf, i) };
    let j = cx.prev(&it, buf, i, None)?;
    if !buf[j].is_mark() {
        return None;
    }
    let (id1, id2) = (buf[i].lig_id(), buf[j].lig_id());
    let (c1, c2) = (buf[i].lig_comp(), buf[j].lig_comp());
    let ok = if id1 == id2 { id1 == 0 || c1 == c2 } else { (id1 > 0 && c1 == 0) || (id2 > 0 && c2 == 0) };
    if !ok {
        return None;
    }
    let mi = coverage(d, d.off16(st, st + 4)?, buf[j].id)?;
    attach_mark(d, pos, i, j, manchor, d.off16(st, st + 10)?, mi as usize, class, class_count)
}

/// Kerning from the legacy `kern` table, as HarfBuzz applies it: each
/// glyph with `mask` pairs with the next one, skipping marks, in visual
/// order; half the value goes on each glyph.
pub(crate) fn kern_table(cx: &Ctx, buf: &[Glyph], pos: &mut [Pos], mask: u32, kern: &dyn Fn(u16, u16) -> i32) {
    let n = buf.len();
    let order: Vec<usize> = if cx.rtl { (0..n).rev().collect() } else { (0..n).collect() };
    let visual: Vec<Glyph> = order.iter().map(|&i| buf[i]).collect();
    let it = Iter { props: 0x08, ignore_zwnj: true, ignore_zwj: true, ignore_hidden: true, mask, syllable: 0 };
    let mut i = 0;
    while i < n {
        if visual[i].mask & mask == 0 {
            i += 1;
            continue;
        }
        let Some(j) = cx.next(&it, &visual, i, None) else {
            i += 1;
            continue;
        };
        let k = kern(visual[i].id, visual[j].id);
        if k != 0 {
            let k1 = k >> 1;
            let k2 = k - k1;
            pos[order[i]].x_advance += k1;
            pos[order[j]].x_advance += k2;
            pos[order[j]].x_offset += k2;
        }
        i = j;
    }
}

/// Zero the advance of mark glyphs (by GDEF class).
pub(crate) fn zero_mark_advances(buf: &[Glyph], pos: &mut [Pos], adjust_offsets: bool) {
    for (g, p) in buf.iter().zip(pos.iter_mut()) {
        if g.is_mark() {
            if adjust_offsets {
                p.x_offset -= p.x_advance;
                p.y_offset -= p.y_advance;
            }
            p.x_advance = 0;
            p.y_advance = 0;
        }
    }
}

/// Resolve attachment chains into offsets (logical order).
pub(crate) fn propagate_attachments(pos: &mut [Pos], rtl: bool) {
    for i in 0..pos.len() {
        propagate(pos, i, rtl, 0);
    }
}

fn propagate(pos: &mut [Pos], i: usize, rtl: bool, depth: u8) {
    let chain = pos[i].chain;
    if chain == 0 {
        return;
    }
    pos[i].chain = 0;
    let j = i as isize + chain as isize;
    if j < 0 || j as usize >= pos.len() || depth >= MAX_NESTING {
        return;
    }
    let j = j as usize;
    propagate(pos, j, rtl, depth + 1);
    if pos[i].attach & ATTACH_CURSIVE != 0 {
        pos[i].y_offset += pos[j].y_offset;
    } else {
        pos[i].x_offset += pos[j].x_offset;
        pos[i].y_offset += pos[j].y_offset;
        if j < i {
            if !rtl {
                for k in j..i {
                    pos[i].x_offset -= pos[k].x_advance;
                    pos[i].y_offset -= pos[k].y_advance;
                }
            } else {
                for k in j + 1..=i {
                    pos[i].x_offset += pos[k].x_advance;
                    pos[i].y_offset += pos[k].y_advance;
                }
            }
        }
    }
}
