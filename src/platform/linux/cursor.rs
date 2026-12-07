//! Xcursor theme loader, for compositors without `cursor-shape-v1`.
//! Format: "Xcur" header, a table of contents, then image chunks of
//! premultiplied ARGB pixels.

use crate::event::Cursor;
use std::path::PathBuf;

pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub pixels: Vec<u32>,
}

/// Freedesktop name first, then legacy X11 names.
pub fn names(c: Cursor) -> &'static [&'static str] {
    match c {
        Cursor::Default => &["default", "left_ptr"],
        Cursor::Pointer => &["pointer", "hand2", "hand1"],
        Cursor::Text => &["text", "xterm", "ibeam"],
        Cursor::Grab => &["grab", "openhand", "hand1"],
        Cursor::Grabbing => &["grabbing", "closedhand", "fleur"],
        Cursor::Crosshair => &["crosshair", "cross"],
        Cursor::NotAllowed => &["not-allowed", "crossed_circle", "circle"],
        Cursor::Move => &["move", "fleur", "all-scroll"],
        Cursor::ResizeEW => &["ew-resize", "sb_h_double_arrow", "h_double_arrow"],
        Cursor::ResizeNS => &["ns-resize", "sb_v_double_arrow", "v_double_arrow"],
        Cursor::ResizeNWSE => &["nwse-resize", "bottom_right_corner", "size_fdiag"],
        Cursor::ResizeNESW => &["nesw-resize", "bottom_left_corner", "size_bdiag"],
        Cursor::Wait => &["wait", "watch"],
    }
}

fn icon_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        v.push(h.join(".local/share/icons"));
        v.push(h.join(".icons"));
    }
    if let Some(d) = std::env::var_os("XDG_DATA_DIRS") {
        for p in std::env::split_paths(&d) {
            v.push(p.join("icons"));
        }
    }
    v.push("/usr/share/icons".into());
    v.push("/usr/share/pixmaps".into());
    v
}

fn inherits(theme: &str, dirs: &[PathBuf]) -> Vec<String> {
    for d in dirs {
        if let Ok(s) = std::fs::read_to_string(d.join(theme).join("index.theme")) {
            for l in s.lines() {
                if let Some(v) = l.trim().strip_prefix("Inherits") {
                    let v = v.trim_start().trim_start_matches('=');
                    return v.split([',', ';']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                }
            }
        }
    }
    Vec::new()
}

/// Find a cursor file by trying `names` through the theme and what it inherits.
fn find(theme: &str, names: &[&str]) -> Option<Vec<u8>> {
    let dirs = icon_dirs();
    let mut queue: Vec<String> = vec![theme.to_string()];
    let mut seen = Vec::new();
    while let Some(t) = (!queue.is_empty()).then(|| queue.remove(0)) {
        if seen.contains(&t) || seen.len() > 16 {
            continue;
        }
        for n in names {
            for d in &dirs {
                if let Ok(b) = std::fs::read(d.join(&t).join("cursors").join(n)) {
                    return Some(b);
                }
            }
        }
        queue.extend(inherits(&t, &dirs));
        seen.push(t);
    }
    None
}

/// Parse an Xcursor file and pick the image closest to `size`.
pub fn parse(b: &[u8], size: u32) -> Option<CursorImage> {
    let u = |o: usize| -> Option<u32> { b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])) };
    if b.get(0..4)? != b"Xcur" {
        return None;
    }
    let header = u(4)? as usize;
    let ntoc = u(12)?.min(4096) as usize;
    const IMAGE: u32 = 0xfffd_0002;
    let mut best: Option<(u32, usize)> = None;
    for i in 0..ntoc {
        let e = header + i * 12;
        if u(e)? != IMAGE {
            continue;
        }
        let (sub, pos) = (u(e + 4)?, u(e + 8)? as usize);
        let d = sub.abs_diff(size);
        // Keep the first image (frame 0) of the best size.
        if best.is_none_or(|(s, _)| s.abs_diff(size) > d) {
            best = Some((sub, pos));
        }
    }
    let (_, p) = best?;
    let (w, h) = (u(p + 16)?, u(p + 20)?);
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    let (hx, hy) = (u(p + 24)?.min(w - 1), u(p + 28)?.min(h - 1));
    let start = p + 36;
    let n = (w * h) as usize;
    let px = b.get(start..start + n * 4)?;
    let pixels = px.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    Some(CursorImage { width: w, height: h, hot_x: hx, hot_y: hy, pixels })
}

/// Theme and nominal size from the environment (`XCURSOR_THEME`, `XCURSOR_SIZE`).
pub fn theme_and_size() -> (String, u32) {
    let theme = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into());
    let size = std::env::var("XCURSOR_SIZE").ok().and_then(|s| s.parse().ok()).filter(|s| (8..=256).contains(s)).unwrap_or(24);
    (theme, size)
}

pub fn load(c: Cursor, size: u32) -> Option<CursorImage> {
    let (theme, _) = theme_and_size();
    let file = find(&theme, names(c)).or_else(|| {
        ["default", "Adwaita", "breeze_cursors", "Breeze_Light", "DMZ-White"].iter().find_map(|t| find(t, names(c)))
    })?;
    parse(&file, size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_xcursor() {
        let mut b = Vec::new();
        let w = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(b"Xcur");
        w(&mut b, 16);
        w(&mut b, 0x10000);
        w(&mut b, 1);
        w(&mut b, 0xfffd_0002);
        w(&mut b, 24);
        w(&mut b, 28); // chunk position
        for v in [36, 0xfffd_0002, 24, 1, 2, 2, 1, 1, 0] {
            w(&mut b, v);
        }
        for p in [0xff00_0000u32, 0xffff_ffff, 0, 0x8000_0000] {
            w(&mut b, p);
        }
        let img = parse(&b, 24).unwrap();
        assert_eq!((img.width, img.height, img.hot_x, img.hot_y), (2, 2, 1, 1));
        assert_eq!(img.pixels[1], 0xffff_ffff);
        assert!(parse(&b[..40], 24).is_none());
    }
}
