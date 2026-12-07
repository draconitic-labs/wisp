#!/usr/bin/env python3
"""Generate src/text/unicode_data.rs from the Unicode Character Database.

    python3 tools/gen_unicode.py [UCD_DIR]

UCD_DIR defaults to /usr/share/unicode/ucd (Fedora's unicode-ucd package).
Each property becomes a sorted array of u32 entries, `start << 8 | value`,
where a range runs until the next entry's start. Lookups binary-search it.
Properties are reduced to the distinctions wisp's text code makes, which
keeps the tables small. This is a development tool; the generated file is
committed.
"""

import os
import re
import sys

UCD = sys.argv[1] if len(sys.argv) > 1 else "/usr/share/unicode/ucd"
OUT = os.path.join(os.path.dirname(__file__), "..", "src", "text", "unicode_data.rs")
MAXCP = 0x110000


def lines(path):
    with open(os.path.join(UCD, path), encoding="utf-8") as f:
        for raw in f:
            yield raw.rstrip("\n")


def parse_range(s):
    s = s.strip()
    if ".." in s:
        a, b = s.split("..")
        return int(a, 16), int(b, 16)
    v = int(s, 16)
    return v, v


def read_prop(path, field=1):
    """Return (@missing defaults, data lines) as lists of (start, end, value)."""
    defaults, data = [], []
    for ln in lines(path):
        m = re.match(r"#\s*@missing:\s*([0-9A-Fa-f.]+)\s*;\s*(.*)$", ln)
        if m:
            parts = [p.strip() for p in m.group(2).split(";")]
            a, b = parse_range(m.group(1))
            defaults.append((a, b, parts[field - 1]))
            continue
        ln = ln.split("#", 1)[0].strip()
        if not ln:
            continue
        parts = [p.strip() for p in ln.split(";")]
        a, b = parse_range(parts[0])
        data.append((a, b, parts[field]))
    return defaults, data


def fill(default, entries_list, mapping):
    arr = bytearray([default]) * MAXCP
    for entries in entries_list:
        for a, b, v in entries:
            if v not in mapping:
                raise SystemExit(f"unknown value {v!r}")
            val = mapping[v]
            for cp in range(a, b + 1):
                arr[cp] = val
    return arr


def ranges(arr):
    result = []
    prev = None
    for cp in range(MAXCP):
        v = arr[cp]
        if v != prev:
            result.append((cp << 8) | v)
            prev = v
    return result


def aliases(prop):
    """Long or short value name -> short name, from PropertyValueAliases."""
    m = {}
    for ln in lines("PropertyValueAliases.txt"):
        ln = ln.split("#", 1)[0].strip()
        if not ln:
            continue
        parts = [p.strip() for p in ln.split(";")]
        if parts[0] != prop:
            continue
        for name in parts[1:]:
            m[name] = parts[1]
    return m


tables = {}
consts = []


def emit_enum(name, values):
    consts.append((name, values))
    return {v: i for i, v in enumerate(values)}


# Bidi_Class.
BIDI = ["L", "R", "AL", "EN", "ES", "ET", "AN", "CS", "NSM", "BN", "B", "S", "WS", "ON",
        "LRE", "LRO", "RLE", "RLO", "PDF", "LRI", "RLI", "FSI", "PDI"]
bidi_idx = emit_enum("BIDI", BIDI)
bca = aliases("bc")
d, data = read_prop("extracted/DerivedBidiClass.txt")
d = [(a, b, bca[v]) for a, b, v in d]
tables["BIDI_CLASS"] = ranges(fill(0, [d, data], bidi_idx))

# General category, reduced to what the text code distinguishes: marks,
# format characters, separators, controls, letters ("L") and code points
# with no character ("Cn": unassigned, private use, surrogates). Numbers,
# punctuation and symbols are "Other".
GC = ["Other", "Mn", "Mc", "Me", "Zs", "Zl", "Zp", "Cc", "Cf", "L", "Cn"]
gc_idx = emit_enum("GC", GC)
gc_map = {k: 0 for k in ["Nd", "Nl", "No", "Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po", "Sm", "Sc", "Sk", "So"]}
for k in GC[1:]:
    gc_map[k] = gc_idx[k]
for k in ["Lu", "Ll", "Lt", "Lm", "Lo"]:
    gc_map[k] = gc_idx["L"]
for k in ["Cs", "Co"]:
    gc_map[k] = gc_idx["Cn"]
_, data = read_prop("extracted/DerivedGeneralCategory.txt")
gc_arr = fill(gc_idx["Cn"], [data], gc_map)
tables["GENERAL_CATEGORY"] = ranges(gc_arr)

# Joining_Type. Value 0 means "derived": Transparent for Mn, Me and Cf,
# otherwise Non_Joining. Other values are stored where they differ from that.
JT = ["DERIVED", "U", "C", "D", "R", "L", "T"]
jt_idx = emit_enum("JOINING", JT)
jta = aliases("jt")
d, data = read_prop("extracted/DerivedJoiningType.txt")
d = [(a, b, jta[v]) for a, b, v in d]
jt_full = fill(1, [d, data], jt_idx)
jt_arr = bytearray(MAXCP)
transparent_gc = (gc_idx["Mn"], gc_idx["Me"], gc_idx["Cf"])
for cp in range(MAXCP):
    derived = jt_idx["T"] if gc_arr[cp] in transparent_gc else jt_idx["U"]
    jt_arr[cp] = 0 if jt_full[cp] == derived else jt_full[cp]
tables["JOINING_TYPE"] = ranges(jt_arr)

# Script: an index into SCRIPT_TAGS (ISO 15924 codes).
sc_iso = {}
for ln in lines("PropertyValueAliases.txt"):
    ln = ln.split("#", 1)[0].strip()
    parts = [p.strip() for p in ln.split(";")] if ln else []
    if parts and parts[0] == "sc":
        for name in parts[1:]:
            sc_iso[name] = parts[1]
_, data = read_prop("Scripts.txt")
iso_list = ["Zzzz", "Zyyy", "Zinh"]
for _, _, v in data:
    if sc_iso[v] not in iso_list:
        iso_list.append(sc_iso[v])
script_idx = {name: iso_list.index(iso) for name, iso in sc_iso.items() if iso in iso_list}
tables["SCRIPT"] = ranges(fill(0, [data], script_idx))
consts.append(("SCRIPT", iso_list))
sc_long = {}
for ln in lines("PropertyValueAliases.txt"):
    ln = ln.split("#", 1)[0].strip()
    parts = [p.strip() for p in ln.split(";")] if ln else []
    if parts and parts[0] == "sc":
        sc_long[parts[1]] = parts[2]
script_names = [sc_long[iso] for iso in iso_list]

# Grapheme_Cluster_Break (low 4 bits), Extended_Pictographic (bit 4) and
# Indic_Conjunct_Break (bits 5-6: 1 Linker, 2 Consonant, 3 Extend).
GCB = ["Other", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend",
       "SpacingMark", "L", "V", "T", "LV", "LVT"]
gcb_idx = emit_enum("GCB", GCB)
_, data = read_prop("auxiliary/GraphemeBreakProperty.txt")
g = fill(0, [data], gcb_idx)
_, emoji_data = read_prop("emoji/emoji-data.txt")
for a, b, v in emoji_data:
    if v == "Extended_Pictographic":
        for cp in range(a, b + 1):
            g[cp] |= 0x10
incb = {"Linker": 1, "Consonant": 2, "Extend": 3}
for ln in lines("DerivedCoreProperties.txt"):
    ln = ln.split("#", 1)[0].strip()
    if not ln:
        continue
    parts = [p.strip() for p in ln.split(";")]
    if len(parts) >= 3 and parts[1] == "InCB":
        a, b = parse_range(parts[0])
        for cp in range(a, b + 1):
            g[cp] |= incb[parts[2]] << 5
tables["GRAPHEME"] = ranges(g)

# Emoji property flags.
EMOJI_BITS = {"Emoji": 1, "Emoji_Presentation": 2, "Emoji_Modifier": 4, "Emoji_Modifier_Base": 8,
              "Emoji_Component": 16, "Extended_Pictographic": 32}
e = bytearray(MAXCP)
for a, b, v in emoji_data:
    bit = EMOJI_BITS.get(v)
    if bit:
        for cp in range(a, b + 1):
            e[cp] |= bit
tables["EMOJI"] = ranges(e)

# Canonical_Combining_Class.
_, data = read_prop("extracted/DerivedCombiningClass.txt")
c = bytearray(MAXCP)
for a, b, v in data:
    for cp in range(a, b + 1):
        c[cp] = int(v)
tables["COMBINING_CLASS"] = ranges(c)

# Line_Break (UAX #14), low 6 bits, with rule LB1 applied: AI, SG and XX
# become AL; SA becomes CM for marks and AL otherwise; CJ becomes NS. QU is
# split by general category into QU_PI, QU_PF and QU (the rest). Bit 6 is
# East_Asian_Width F, W or H; bit 7 is Extended_Pictographic and unassigned.
lba = aliases("lb")
gc_of = bytearray(MAXCP)  # 0 other, 1 Mn/Mc, 2 Pi, 3 Pf, 4 Cn
gc_of[:] = bytes([4]) * MAXCP
_, data = read_prop("extracted/DerivedGeneralCategory.txt")
for a, b, v in data:
    k = {"Mn": 1, "Mc": 1, "Pi": 2, "Pf": 3, "Cn": 4}.get(v, 0)
    for cp in range(a, b + 1):
        gc_of[cp] = k
LB = sorted(set(lba.values()) - {"AI", "SG", "XX", "CJ", "SA"})
LB.remove("AL")
LB = ["AL"] + LB + ["QU_PI", "QU_PF"]
lb_idx = emit_enum("LB", LB)
lb_map = {short: lb_idx[short] for short in LB if short in lba.values()}
lb_map.update({"AI": lb_idx["AL"], "SG": lb_idx["AL"], "XX": lb_idx["AL"], "CJ": lb_idx["NS"], "SA": 255})
d, data = read_prop("extracted/DerivedLineBreak.txt")
d = [(a, b, lba[v]) for a, b, v in d]
lb = fill(lb_idx["AL"], [d, [(a, b, lba[v]) for a, b, v in data]], lb_map)
for cp in range(MAXCP):
    v = lb[cp]
    if v == 255:
        lb[cp] = lb_idx["CM"] if gc_of[cp] == 1 else lb_idx["AL"]
    elif v == lb_idx["QU"] and gc_of[cp] in (2, 3):
        lb[cp] = lb_idx["QU_PI"] if gc_of[cp] == 2 else lb_idx["QU_PF"]
assert len(LB) <= 64
eaw_d, eaw = read_prop("EastAsianWidth.txt")
for a, b, v in eaw_d + eaw:
    for cp in range(a, b + 1):
        lb[cp] = (lb[cp] & 0xbf) | (0x40 if v in ("F", "W", "H") else 0)
for a, b, v in emoji_data:
    if v == "Extended_Pictographic":
        for cp in range(a, b + 1):
            if gc_of[cp] == 4:
                lb[cp] |= 0x80
tables["LINE_BREAK"] = ranges(lb)

# Indic categories (values are the long names used in the files), limited
# to the blocks the Indic shaper handles: Devanagari through Malayalam,
# Vedic Extensions, Common Indic Number Forms, Devanagari Extended and the
# dotted circle.
# The Indic properties are kept for the blocks the Indic shaper reads them
# from: the Indic scripts, Vedic signs, and the Latin-1 and punctuation
# characters (digits, NBSP, joiners, dashes, superscripts) that take part in
# Indic syllables.
INDIC_BLOCKS = [(0x0000, 0x00FF), (0x0900, 0x0DFF), (0x1CD0, 0x1CFF), (0x2000, 0x209F), (0xA830, 0xA83F), (0xA8E0, 0xA8FF), (0x25CC, 0x25CC)]


def indic(path, other):
    _, rows = read_prop(path)
    vals = [other] + sorted({v for _, _, v in rows} - {other})
    clipped = []
    for a, b, v in rows:
        for lo, hi in INDIC_BLOCKS:
            x, y = max(a, lo), min(b, hi)
            if x <= y:
                clipped.append((x, y, v))
    return vals, clipped


insc, data = indic("IndicSyllabicCategory.txt", "Other")
tables["INDIC_SYLLABIC"] = ranges(fill(0, [data], emit_enum("INSC", insc)))
inpc, data = indic("IndicPositionalCategory.txt", "Not_Applicable")
tables["INDIC_POSITIONAL"] = ranges(fill(0, [data], emit_enum("INPC", inpc)))

# Default_Ignorable_Code_Point, as a short list of ranges.
dicp = []
for ln in lines("DerivedCoreProperties.txt"):
    ln = ln.split("#", 1)[0].strip()
    if not ln:
        continue
    parts = [p.strip() for p in ln.split(";")]
    if len(parts) == 2 and parts[1] == "Default_Ignorable_Code_Point":
        a, b = parse_range(parts[0])
        if dicp and dicp[-1][1] + 1 == a:
            dicp[-1] = (dicp[-1][0], b)
        else:
            dicp.append((a, b))

# Canonical decompositions (one step each), packed as cp << 42 | a << 21 | b
# with b = 0 for singletons. Bit 63 marks entries excluded from composition
# (composition exclusions, singletons and non-starter decompositions).
ccc_of = {}
for cp, v in [(c, v) for a, b, v in read_prop("extracted/DerivedCombiningClass.txt")[1] for c in range(a, b + 1)]:
    ccc_of[cp] = int(v)
exclusions = set()
for ln in lines("CompositionExclusions.txt"):
    ln = ln.split("#", 1)[0].strip()
    if ln:
        a, b = parse_range(ln.split()[0])
        exclusions.update(range(a, b + 1))
decomp = []
for ln in lines("UnicodeData.txt"):
    f = ln.split(";")
    if len(f) < 6 or not f[5] or f[5].startswith("<"):
        continue
    cp = int(f[0], 16)
    parts = [int(x, 16) for x in f[5].split()]
    a, b = parts[0], parts[1] if len(parts) > 1 else 0
    excluded = cp in exclusions or b == 0 or ccc_of.get(cp, 0) != 0 or ccc_of.get(a, 0) != 0
    decomp.append((excluded << 63) | (cp << 42) | (a << 21) | b)
decomp.sort(key=lambda v: (v >> 42) & 0x1FFFFF)

# Brackets and mirroring.
brackets = []
for ln in lines("BidiBrackets.txt"):
    ln = ln.split("#", 1)[0].strip()
    if ln:
        a, b, t = [p.strip() for p in ln.split(";")]
        brackets.append((int(a, 16), int(b, 16), t == "o"))
mirrors = []
for ln in lines("BidiMirroring.txt"):
    ln = ln.split("#", 1)[0].strip()
    if ln:
        a, b = [p.strip() for p in ln.split(";")]
        mirrors.append((int(a, 16), int(b, 16)))

version = "unknown"
for ln in lines("Scripts.txt"):
    m = re.search(r"Scripts-(\d+\.\d+\.\d+)\.txt", ln)
    if m:
        version = m.group(1)
        break

out = [f"// Generated by tools/gen_unicode.py from the Unicode {version} Character Database. Do not edit.\n",
       "// Each table holds sorted `start << 8 | value` entries; a range ends where the next one starts.\n\n",
       "#![allow(dead_code)]\n\n",
       f"pub(crate) const UNICODE_VERSION: &str = \"{version}\";\n\n"]
for name, values in consts:
    if name == "SCRIPT":
        out.append(f"pub(crate) static SCRIPT_TAGS: [[u8; 4]; {len(values)}] = [\n")
        for i in range(0, len(values), 12):
            out.append("    " + ", ".join(f"*b\"{v}\"" for v in values[i:i + 12]) + ",\n")
        out.append("];\n\n")
        out.append(f"pub(crate) static SCRIPT_NAMES: [&str; {len(values)}] = [\n")
        for i in range(0, len(script_names), 8):
            out.append("    " + ", ".join(f"\"{v}\"" for v in script_names[i:i + 8]) + ",\n")
        out.append("];\n\n")
        continue
    for i, v in enumerate(values):
        out.append(f"pub(crate) const {name}_{v.upper()}: u8 = {i};\n")
    out.append("\n")
total = 0
for name, arr in tables.items():
    total += len(arr) * 4
    out.append(f"pub(crate) static {name}: [u32; {len(arr)}] = [\n")
    for i in range(0, len(arr), 10):
        out.append("    " + ", ".join(f"0x{v:08x}" for v in arr[i:i + 10]) + ",\n")
    out.append("];\n\n")
out.append(f"pub(crate) static BRACKETS: [(u32, u32, bool); {len(brackets)}] = [\n")
for i in range(0, len(brackets), 4):
    out.append("    " + ", ".join(f"(0x{a:04x}, 0x{b:04x}, {'true' if o else 'false'})" for a, b, o in brackets[i:i + 4]) + ",\n")
out.append("];\n\n")
out.append(f"pub(crate) static DEFAULT_IGNORABLE: [(u32, u32); {len(dicp)}] = [\n")
for i in range(0, len(dicp), 6):
    out.append("    " + ", ".join(f"(0x{a:04x}, 0x{b:04x})" for a, b in dicp[i:i + 6]) + ",\n")
out.append("];\n\n")
out.append(f"pub(crate) static DECOMPOSITIONS: [u64; {len(decomp)}] = [\n")
for i in range(0, len(decomp), 6):
    out.append("    " + ", ".join(f"0x{v:016x}" for v in decomp[i:i + 6]) + ",\n")
out.append("];\n\n")
total += len(decomp) * 8
out.append(f"pub(crate) static MIRRORS: [(u32, u32); {len(mirrors)}] = [\n")
for i in range(0, len(mirrors), 6):
    out.append("    " + ", ".join(f"(0x{a:04x}, 0x{b:04x})" for a, b in mirrors[i:i + 6]) + ",\n")
out.append("];\n")
total += len(brackets) * 12 + len(mirrors) * 8

with open(OUT, "w", encoding="utf-8") as f:
    f.write("".join(out))
for name, arr in tables.items():
    print(f"{name:20} {len(arr):6} ranges")
print(f"Unicode {version}, total {total / 1024:.1f} KiB")
