//! Keyboard mapping: X keysyms, a parser for the XKB text keymaps Wayland
//! compositors send, and translation to [`Key`] and text.

use crate::event::{Key, Modifiers};
use std::collections::HashMap;

/// Keysym → named key or produced character.
pub fn keysym_to_key(sym: u32) -> Key {
    match sym {
        0xff08 => Key::Backspace,
        0xff09 | 0xfe20 => Key::Tab,
        0xff0d | 0xff8d => Key::Enter,
        0xff1b => Key::Escape,
        0xffff | 0xff9f => Key::Delete,
        0xff50 | 0xff95 => Key::Home,
        0xff51 | 0xff96 => Key::Left,
        0xff52 | 0xff97 => Key::Up,
        0xff53 | 0xff98 => Key::Right,
        0xff54 | 0xff99 => Key::Down,
        0xff55 | 0xff9a => Key::PageUp,
        0xff56 | 0xff9b => Key::PageDown,
        0xff57 | 0xff9c => Key::End,
        0xff63 | 0xff9e => Key::Insert,
        0xff67 => Key::Menu,
        0xffbe..=0xffe0 => Key::F((sym - 0xffbe + 1) as u8),
        0xffe1 | 0xffe2 => Key::Shift,
        0xffe3 | 0xffe4 => Key::Control,
        0xffe5 => Key::CapsLock,
        0xffe9 | 0xffea | 0xffe7 | 0xffe8 | 0xfe03 => Key::Alt,
        0xffeb | 0xffec => Key::Logo,
        0x20 => Key::Space,
        _ => match keysym_to_char(sym) {
            Some(c) => Key::Char(c.to_lowercase().next().unwrap_or(c)),
            None => Key::Unknown(sym),
        },
    }
}

/// Character a keysym types, if any.
pub fn keysym_to_char(sym: u32) -> Option<char> {
    match sym {
        0x20..=0x7e | 0xa0..=0xff => char::from_u32(sym),
        0x0100_0000..=0x0110_ffff => char::from_u32(sym - 0x0100_0000),
        0x20ac => Some('€'),
        // Keypad digits and operators.
        0xffb0..=0xffb9 => char::from_u32('0' as u32 + sym - 0xffb0),
        0xffaa => Some('*'),
        0xffab => Some('+'),
        0xffad => Some('-'),
        0xffae => Some('.'),
        0xffaf => Some('/'),
        0xffbd => Some('='),
        _ => None,
    }
}

const LATIN1: [&str; 96] = [
    "nobreakspace", "exclamdown", "cent", "sterling", "currency", "yen", "brokenbar", "section", "diaeresis", "copyright", "ordfeminine",
    "guillemotleft", "notsign", "hyphen", "registered", "macron", "degree", "plusminus", "twosuperior", "threesuperior", "acute", "mu",
    "paragraph", "periodcentered", "cedilla", "onesuperior", "masculine", "guillemotright", "onequarter", "onehalf", "threequarters",
    "questiondown", "Agrave", "Aacute", "Acircumflex", "Atilde", "Adiaeresis", "Aring", "AE", "Ccedilla", "Egrave", "Eacute",
    "Ecircumflex", "Ediaeresis", "Igrave", "Iacute", "Icircumflex", "Idiaeresis", "ETH", "Ntilde", "Ograve", "Oacute", "Ocircumflex",
    "Otilde", "Odiaeresis", "multiply", "Oslash", "Ugrave", "Uacute", "Ucircumflex", "Udiaeresis", "Yacute", "THORN", "ssharp", "agrave",
    "aacute", "acircumflex", "atilde", "adiaeresis", "aring", "ae", "ccedilla", "egrave", "eacute", "ecircumflex", "ediaeresis", "igrave",
    "iacute", "icircumflex", "idiaeresis", "eth", "ntilde", "ograve", "oacute", "ocircumflex", "otilde", "odiaeresis", "division", "oslash",
    "ugrave", "uacute", "ucircumflex", "udiaeresis", "yacute", "thorn", "ydiaeresis",
];

const ASCII_NAMES: [(&str, u32); 32] = [
    ("space", 0x20), ("exclam", 0x21), ("quotedbl", 0x22), ("numbersign", 0x23), ("dollar", 0x24), ("percent", 0x25),
    ("ampersand", 0x26), ("apostrophe", 0x27), ("parenleft", 0x28), ("parenright", 0x29), ("asterisk", 0x2a), ("plus", 0x2b),
    ("comma", 0x2c), ("minus", 0x2d), ("period", 0x2e), ("slash", 0x2f), ("colon", 0x3a), ("semicolon", 0x3b), ("less", 0x3c),
    ("equal", 0x3d), ("greater", 0x3e), ("question", 0x3f), ("at", 0x40), ("bracketleft", 0x5b), ("backslash", 0x5c),
    ("bracketright", 0x5d), ("asciicircum", 0x5e), ("underscore", 0x5f), ("grave", 0x60), ("braceleft", 0x7b), ("bar", 0x7c),
    ("braceright", 0x7d),
];

const NAMED: [(&str, u32); 62] = [
    ("asciitilde", 0x7e), ("BackSpace", 0xff08), ("Tab", 0xff09), ("ISO_Left_Tab", 0xfe20), ("Return", 0xff0d), ("Escape", 0xff1b),
    ("Delete", 0xffff), ("Home", 0xff50), ("Left", 0xff51), ("Up", 0xff52), ("Right", 0xff53), ("Down", 0xff54), ("Prior", 0xff55),
    ("Page_Up", 0xff55), ("Next", 0xff56), ("Page_Down", 0xff56), ("End", 0xff57), ("Insert", 0xff63), ("Menu", 0xff67),
    ("Shift_L", 0xffe1), ("Shift_R", 0xffe2), ("Control_L", 0xffe3), ("Control_R", 0xffe4), ("Caps_Lock", 0xffe5),
    ("Meta_L", 0xffe7), ("Meta_R", 0xffe8), ("Alt_L", 0xffe9), ("Alt_R", 0xffea), ("Super_L", 0xffeb), ("Super_R", 0xffec),
    ("ISO_Level3_Shift", 0xfe03), ("Num_Lock", 0xff7f), ("KP_Enter", 0xff8d), ("KP_Home", 0xff95), ("KP_Left", 0xff96),
    ("KP_Up", 0xff97), ("KP_Right", 0xff98), ("KP_Down", 0xff99), ("KP_Prior", 0xff9a), ("KP_Next", 0xff9b), ("KP_End", 0xff9c),
    ("KP_Insert", 0xff9e), ("KP_Delete", 0xff9f), ("KP_Multiply", 0xffaa), ("KP_Add", 0xffab), ("KP_Subtract", 0xffad),
    ("KP_Decimal", 0xffae), ("KP_Divide", 0xffaf), ("KP_Equal", 0xffbd), ("EuroSign", 0x20ac), ("guillemetleft", 0xab),
    ("guillemetright", 0xbb), ("ordmasculine", 0xba), ("Eth", 0xd0), ("Thorn", 0xde), ("Ooblique", 0xd8), ("ooblique", 0xf8),
    ("NoSymbol", 0), ("VoidSymbol", 0xffffff), ("Mode_switch", 0xff7e), ("Pause", 0xff13), ("Print", 0xff61),
];

/// Keysym value for an XKB symbol name.
pub fn keysym_from_name(name: &str) -> Option<u32> {
    let b = name.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() {
        return Some(b[0] as u32);
    }
    if let Some(hex) = name.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok();
    }
    if b.len() >= 5 && b[0] == b'U' && name[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        return u32::from_str_radix(&name[1..], 16).ok().map(|u| 0x0100_0000 + u);
    }
    if let Some(n) = name.strip_prefix("KP_") {
        if n.len() == 1 && n.as_bytes()[0].is_ascii_digit() {
            return Some(0xffb0 + (n.as_bytes()[0] - b'0') as u32);
        }
    }
    if let Some(n) = name.strip_prefix('F') {
        if let Ok(k) = n.parse::<u32>() {
            if (1..=35).contains(&k) {
                return Some(0xffbe + k - 1);
            }
        }
    }
    if let Some(&(_, v)) = ASCII_NAMES.iter().find(|(n, _)| *n == name) {
        return Some(v);
    }
    if let Some(&(_, v)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(v);
    }
    LATIN1.iter().position(|n| *n == name).map(|i| 0xa0 + i as u32)
}

/// How modifier state selects a shift level for a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyType {
    OneLevel,
    TwoLevel,
    Alphabetic,
    FourLevel,
    FourLevelAlphabetic,
    Keypad,
}

#[derive(Clone, Debug)]
struct KeyDef {
    groups: Vec<Vec<u32>>,
    kind: Vec<KeyType>,
}

/// Modifier state from the compositor.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModState {
    pub shift: bool,
    pub caps: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub num: bool,
    pub logo: bool,
    pub level3: bool,
    pub group: u32,
}

impl ModState {
    pub fn modifiers(&self) -> Modifiers {
        Modifiers { shift: self.shift, ctrl: self.ctrl, alt: self.alt, logo: self.logo }
    }
}

/// A parsed keymap: XKB keycode → keysyms per group and level.
#[derive(Default, Debug)]
pub struct Keymap {
    keys: HashMap<u32, KeyDef>,
    vmods: Vec<String>,
}

fn is_case_pair(a: u32, b: u32) -> bool {
    match (keysym_to_char(a), keysym_to_char(b)) {
        (Some(x), Some(y)) => x != y && x.to_uppercase().eq(std::iter::once(y)),
        _ => false,
    }
}

fn type_from_name(name: &str, syms: &[u32]) -> KeyType {
    match name {
        "ONE_LEVEL" => KeyType::OneLevel,
        "TWO_LEVEL" | "PC_ALT_LEVEL2" | "PC_CONTROL_LEVEL2" => KeyType::TwoLevel,
        "ALPHABETIC" => KeyType::Alphabetic,
        "KEYPAD" => KeyType::Keypad,
        "FOUR_LEVEL_ALPHABETIC" | "FOUR_LEVEL_SEMIALPHABETIC" => KeyType::FourLevelAlphabetic,
        n if n.starts_with("FOUR_LEVEL") || n.starts_with("EIGHT_LEVEL") => KeyType::FourLevel,
        _ => implicit_type(syms),
    }
}

/// The type XKB picks when the keymap names none.
fn implicit_type(syms: &[u32]) -> KeyType {
    let alpha = syms.len() >= 2 && is_case_pair(syms[0], syms[1]);
    match syms.len() {
        0 | 1 => KeyType::OneLevel,
        2 if alpha => KeyType::Alphabetic,
        2 => KeyType::TwoLevel,
        _ if alpha => KeyType::FourLevelAlphabetic,
        _ => KeyType::FourLevel,
    }
}

/// Text between the first `open` after `from` and its matching `close`.
fn block(s: &str, from: usize, open: u8, close: u8) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let start = from + s[from..].find(open as char)?;
    let mut depth = 0;
    for (i, &c) in b.iter().enumerate().skip(start) {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some((start + 1, i));
            }
        }
    }
    None
}

fn section<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let at = s.find(name)?;
    let (a, b) = block(s, at, b'{', b'}')?;
    Some(&s[a..b])
}

impl Keymap {
    /// Parse the XKB text format (`xkb_keymap { ... }`).
    pub fn parse(text: &str) -> Keymap {
        let mut km = Keymap::default();
        // Strip comments.
        let clean: String = text.lines().map(|l| l.split("//").next().unwrap_or("")).collect::<Vec<_>>().join("\n");
        let text = clean.as_str();
        let mut codes: HashMap<String, u32> = HashMap::new();
        if let Some(sec) = section(text, "xkb_keycodes") {
            for stmt in sec.split(';') {
                let stmt = stmt.trim();
                if let Some(rest) = stmt.strip_prefix("alias") {
                    let mut parts = rest.split('=');
                    if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
                        let (a, b) = (a.trim().trim_matches(['<', '>']).to_string(), b.trim().trim_matches(['<', '>']).to_string());
                        if let Some(&c) = codes.get(&b) {
                            codes.insert(a, c);
                        }
                    }
                } else if stmt.starts_with('<') {
                    let mut parts = stmt.split('=');
                    if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
                        if let Ok(c) = b.trim().parse::<u32>() {
                            codes.insert(a.trim().trim_matches(['<', '>']).to_string(), c);
                        }
                    }
                }
            }
        }
        // Virtual modifier declarations give the bit index of e.g. "Alt".
        if let Some(at) = text.find("virtual_modifiers") {
            let end = text[at..].find(';').map(|e| at + e).unwrap_or(text.len());
            km.vmods = text[at + "virtual_modifiers".len()..end].split(',').map(|v| v.split('=').next().unwrap_or("").trim().to_string()).collect();
        }
        let Some(sym) = section(text, "xkb_symbols") else { return km };
        let mut pos = 0;
        while let Some(off) = sym[pos..].find("key ") {
            let at = pos + off;
            // Require a word boundary before "key".
            if at > 0 && sym.as_bytes()[at - 1].is_ascii_alphanumeric() {
                pos = at + 4;
                continue;
            }
            let Some(lt) = sym[at..].find('<').map(|i| at + i) else { break };
            let Some(gt) = sym[lt..].find('>').map(|i| lt + i) else { break };
            let name = &sym[lt + 1..gt];
            let Some((a, b)) = block(sym, gt, b'{', b'}') else { break };
            let body = &sym[a..b];
            pos = b + 1;
            let Some(&code) = codes.get(name) else { continue };
            km.keys.insert(code, parse_key_body(body));
        }
        km
    }

    fn vmod_bit(&self, name: &str) -> Option<u32> {
        self.vmods.iter().position(|v| v == name).map(|i| 1u32 << (8 + i))
    }

    /// Decode the four masks of `wl_keyboard.modifiers`.
    pub fn mod_state(&self, depressed: u32, latched: u32, locked: u32, group: u32) -> ModState {
        let all = depressed | latched | locked;
        let held = depressed | latched;
        let v = |n: &str| self.vmod_bit(n).is_some_and(|b| all & b != 0);
        let vh = |n: &str| self.vmod_bit(n).is_some_and(|b| held & b != 0);
        ModState {
            shift: held & 0x1 != 0,
            caps: locked & 0x2 != 0,
            ctrl: held & 0x4 != 0,
            alt: held & 0x8 != 0 || vh("Alt") || vh("Meta"),
            num: all & 0x10 != 0 || v("NumLock"),
            logo: held & 0x40 != 0 || vh("Super"),
            level3: held & 0x80 != 0 || vh("LevelThree"),
            group,
        }
    }

    /// Keysym for an XKB keycode (evdev code + 8) under `m`.
    pub fn keysym(&self, code: u32, m: &ModState) -> Option<u32> {
        let def = self.keys.get(&code)?;
        if def.groups.is_empty() {
            return None;
        }
        let g = (m.group as usize).min(def.groups.len() - 1);
        let syms = &def.groups[g];
        let kind = def.kind.get(g).copied().unwrap_or_else(|| implicit_type(syms));
        let level = match kind {
            KeyType::OneLevel => 0,
            KeyType::TwoLevel => m.shift as usize,
            KeyType::Alphabetic => (m.shift ^ m.caps) as usize,
            KeyType::Keypad => (m.shift ^ m.num) as usize,
            KeyType::FourLevel => m.shift as usize + 2 * m.level3 as usize,
            KeyType::FourLevelAlphabetic => (m.shift ^ m.caps) as usize + 2 * m.level3 as usize,
        };
        let s = syms.get(level).or_else(|| syms.first()).copied()?;
        if s == 0 { syms.first().copied() } else { Some(s) }
    }
}

/// Split at commas that are not inside brackets, parentheses or quotes.
fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quoted, mut start) = (0i32, false, 0usize);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '[' | '(' if !quoted => depth += 1,
            ']' | ')' if !quoted => depth -= 1,
            ',' if depth == 0 && !quoted => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

/// `GroupN` index in `name[GroupN]`, zero-based.
fn group_index(stmt: &str) -> Option<usize> {
    let g = stmt.find("Group")?;
    let digits: String = stmt[g + 5..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok().map(|n| n.saturating_sub(1))
}

/// Parse the inside of `key <X> { ... }`: symbol lists and types per group.
fn parse_key_body(body: &str) -> KeyDef {
    let mut groups: Vec<Vec<u32>> = Vec::new();
    let mut types: Vec<Option<String>> = Vec::new();
    let mut all_type: Option<String> = None;
    for stmt in split_top(body) {
        let list = |s: &str| -> Option<Vec<u32>> {
            let (a, b) = (s.find('[')?, s.rfind(']')?);
            Some(s[a + 1..b].split(',').map(|n| keysym_from_name(n.trim()).unwrap_or(0)).collect())
        };
        if stmt.starts_with('[') {
            if let Some(l) = list(stmt) {
                groups.push(l);
            }
        } else if stmt.starts_with("symbols") {
            let Some(eq) = stmt.find('=') else { continue };
            let i = group_index(&stmt[..eq]).unwrap_or(groups.len());
            if let Some(l) = list(&stmt[eq..]) {
                if groups.len() <= i {
                    groups.resize(i + 1, Vec::new());
                }
                groups[i] = l;
            }
        } else if stmt.starts_with("type") {
            let Some(eq) = stmt.find('=') else { continue };
            let name = stmt[eq + 1..].trim().trim_matches('"').to_string();
            match group_index(&stmt[..eq]) {
                Some(i) => {
                    if types.len() <= i {
                        types.resize(i + 1, None);
                    }
                    types[i] = Some(name);
                }
                None => all_type = Some(name),
            }
        }
    }
    let kind = groups
        .iter()
        .enumerate()
        .map(|(i, syms)| match types.get(i).cloned().flatten().or_else(|| all_type.clone()) {
            Some(n) => type_from_name(&n, syms),
            None => implicit_type(syms),
        })
        .collect();
    KeyDef { groups, kind }
}

/// Map an evdev keycode to a keysym with a built-in US layout (used when a
/// keymap is unavailable or fails to parse).
pub fn us_fallback(evdev: u32, shift: bool) -> Option<u32> {
    const ROW: [(u32, &str, &str); 47] = [
        (2, "1", "!"), (3, "2", "@"), (4, "3", "#"), (5, "4", "$"), (6, "5", "%"), (7, "6", "^"), (8, "7", "&"), (9, "8", "*"),
        (10, "9", "("), (11, "0", ")"), (12, "-", "_"), (13, "=", "+"), (16, "q", "Q"), (17, "w", "W"), (18, "e", "E"), (19, "r", "R"),
        (20, "t", "T"), (21, "y", "Y"), (22, "u", "U"), (23, "i", "I"), (24, "o", "O"), (25, "p", "P"), (26, "[", "{"), (27, "]", "}"),
        (30, "a", "A"), (31, "s", "S"), (32, "d", "D"), (33, "f", "F"), (34, "g", "G"), (35, "h", "H"), (36, "j", "J"), (37, "k", "K"),
        (38, "l", "L"), (39, ";", ":"), (40, "'", "\""), (41, "`", "~"), (43, "\\", "|"), (44, "z", "Z"), (45, "x", "X"), (46, "c", "C"),
        (47, "v", "V"), (48, "b", "B"), (49, "n", "N"), (50, "m", "M"), (51, ",", "<"), (52, ".", ">"), (53, "/", "?"),
    ];
    let named = match evdev {
        1 => Some(0xff1b),
        14 => Some(0xff08),
        15 => Some(0xff09),
        28 => Some(0xff0d),
        29 => Some(0xffe3),
        42 => Some(0xffe1),
        54 => Some(0xffe2),
        56 => Some(0xffe9),
        57 => Some(0x20),
        58 => Some(0xffe5),
        59..=68 => Some(0xffbe + evdev - 59),
        // The number pad, as if Num Lock were on.
        55 => Some('*' as u32),
        71..=73 => Some('7' as u32 + evdev - 71),
        74 => Some('-' as u32),
        75..=77 => Some('4' as u32 + evdev - 75),
        78 => Some('+' as u32),
        79..=81 => Some('1' as u32 + evdev - 79),
        82 => Some('0' as u32),
        83 => Some('.' as u32),
        96 => Some(0xff0d),
        98 => Some('/' as u32),
        87 => Some(0xffc8),
        88 => Some(0xffc9),
        97 => Some(0xffe4),
        100 => Some(0xffea),
        102 => Some(0xff50),
        103 => Some(0xff52),
        104 => Some(0xff55),
        105 => Some(0xff51),
        106 => Some(0xff53),
        107 => Some(0xff57),
        108 => Some(0xff54),
        109 => Some(0xff56),
        110 => Some(0xff63),
        111 => Some(0xffff),
        125 => Some(0xffeb),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    ROW.iter().find(|r| r.0 == evdev).map(|r| (if shift { r.2 } else { r.1 }).as_bytes()[0] as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"xkb_keymap {
xkb_keycodes "(unnamed)" {
	minimum = 8;
	maximum = 255;
	<ESC>                = 9;
	<AE01>               = 10;
	<AC01>               = 38;
	<AD03>               = 26;
	<SPCE>               = 65;
	<KP1>                = 87;
	alias <ALT> = <SPCE>;
};
xkb_types "(unnamed)" {
	virtual_modifiers NumLock,Alt,LevelThree,Super;
};
xkb_symbols "(unnamed)" {
	name[Group1]="English (US)";
	key <ESC>                {	[          Escape ] };
	key <AE01>               {	[               1,          exclam ] };
	key <AC01>               {	type= "ALPHABETIC", symbols[Group1]= [ a, A ], symbols[Group2]= [ Cyrillic_ef, Cyrillic_EF ] };
	key <AD03>               {	type= "FOUR_LEVEL_SEMIALPHABETIC", symbols[Group1]= [ e, E, EuroSign, cent ] };
	key <SPCE>               {	[           space ] };
	key <KP1>                {	type= "KEYPAD", symbols[Group1]= [  KP_End,  KP_1 ] };
	modifier_map Shift { <LFSH> };
};
};"#;

    #[test]
    fn parses_levels_and_types() {
        let km = Keymap::parse(SAMPLE);
        let none = ModState::default();
        let shift = ModState { shift: true, ..Default::default() };
        let caps = ModState { caps: true, ..Default::default() };
        assert_eq!(km.keysym(9, &none), Some(0xff1b));
        assert_eq!(km.keysym(10, &none), Some('1' as u32));
        assert_eq!(km.keysym(10, &shift), Some('!' as u32));
        assert_eq!(km.keysym(38, &none), Some('a' as u32));
        assert_eq!(km.keysym(38, &caps), Some('A' as u32));
        assert_eq!(km.keysym(38, &ModState { shift: true, caps: true, ..Default::default() }), Some('a' as u32));
        assert_eq!(km.keysym(26, &ModState { level3: true, ..Default::default() }), Some(0x20ac));
        assert_eq!(km.keysym(65, &none), Some(0x20));
        assert_eq!(km.keysym(87, &ModState { num: true, ..Default::default() }), Some(0xffb1));
    }

    #[test]
    fn virtual_modifiers_map_to_alt() {
        let km = Keymap::parse(SAMPLE);
        // "Alt" is the second virtual modifier: bit 8 + 1.
        let m = km.mod_state(1 << 9, 0, 0, 0);
        assert!(m.alt && !m.ctrl);
        let m = km.mod_state(0x4 | 0x1, 0, 0x2, 0);
        assert!(m.ctrl && m.shift && m.caps);
    }

    #[test]
    fn keysym_names_and_chars() {
        assert_eq!(keysym_from_name("eacute"), Some(0xe9));
        assert_eq!(keysym_from_name("U20AC"), Some(0x0100_20ac));
        assert_eq!(keysym_from_name("F12"), Some(0xffc9));
        assert_eq!(keysym_to_char(0xe9), Some('é'));
        assert_eq!(keysym_to_key(0xff0d), Key::Enter);
        assert_eq!(keysym_to_key('A' as u32), Key::Char('a'));
        assert_eq!(us_fallback(30, true), Some('A' as u32));
    }
}
