//! PNG decoder (all color types and bit depths, Adam7) and encoder.

use super::inflate::{zlib_compress, zlib_decompress};
use super::Image;

#[derive(Debug)]
pub enum PngError {
    NotPng,
    Truncated,
    BadChunk(&'static str),
    Unsupported(&'static str),
    Inflate(super::inflate::InflateError),
}

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PngError::NotPng => write!(f, "not a PNG file"),
            PngError::Truncated => write!(f, "PNG data ends early"),
            PngError::BadChunk(c) => write!(f, "bad PNG chunk: {c}"),
            PngError::Unsupported(w) => write!(f, "unsupported PNG feature: {w}"),
            PngError::Inflate(e) => write!(f, "PNG {e}"),
        }
    }
}

impl std::error::Error for PngError {}

const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
/// Refuse images larger than this many pixels (decompression bombs).
const MAX_PIXELS: u64 = 1 << 26;

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (n, slot) in t.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    t
}

pub fn crc32(parts: &[&[u8]]) -> u32 {
    let t = crc_table();
    let mut c = 0xffff_ffffu32;
    for p in parts {
        for &b in *p {
            c = t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
        }
    }
    c ^ 0xffff_ffff
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

pub fn decode(data: &[u8]) -> Result<Image, PngError> {
    if data.len() < 8 || data[..8] != SIG {
        return Err(PngError::NotPng);
    }
    let mut pos = 8;
    let (mut w, mut h, mut depth, mut ctype, mut interlace) = (0u32, 0u32, 0u8, 0u8, 0u8);
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut trns: Option<Vec<u8>> = None;
    let mut idat = Vec::new();
    let mut seen_ihdr = false;
    loop {
        if pos + 8 > data.len() {
            return Err(PngError::Truncated);
        }
        let len = be32(&data[pos..]) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body = data.get(pos + 8..pos + 8 + len).ok_or(PngError::Truncated)?;
        pos += 12 + len;
        match kind {
            b"IHDR" => {
                if len < 13 {
                    return Err(PngError::BadChunk("IHDR"));
                }
                w = be32(body);
                h = be32(&body[4..]);
                depth = body[8];
                ctype = body[9];
                interlace = body[12];
                seen_ihdr = true;
                if w == 0 || h == 0 || (w as u64 * h as u64) > MAX_PIXELS {
                    return Err(PngError::Unsupported("image dimensions"));
                }
                let ok = matches!((ctype, depth), (0, 1 | 2 | 4 | 8 | 16) | (2 | 4 | 6, 8 | 16) | (3, 1 | 2 | 4 | 8));
                if !ok {
                    return Err(PngError::Unsupported("color type / bit depth"));
                }
            }
            b"PLTE" => {
                palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2], 255]).collect();
            }
            b"tRNS" => trns = Some(body.to_vec()),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
    }
    if !seen_ihdr {
        return Err(PngError::BadChunk("missing IHDR"));
    }
    if let (3, Some(t)) = (ctype, &trns) {
        for (p, &a) in palette.iter_mut().zip(t.iter()) {
            p[3] = a;
        }
    }
    let channels = match ctype {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        _ => 4,
    };
    let bpp_bits = channels * depth as usize;
    let bpp = bpp_bits.div_ceil(8).max(1);
    let (wu, hu) = (w as usize, h as usize);
    let row_bytes = |pw: usize| (pw * bpp_bits).div_ceil(8);
    let expected: usize = if interlace == 1 {
        adam7(wu, hu).iter().map(|&(_, _, pw, ph)| if pw == 0 || ph == 0 { 0 } else { ph * (1 + row_bytes(pw)) }).sum()
    } else {
        hu * (1 + row_bytes(wu))
    };
    let raw = zlib_decompress(&idat, expected + 1024).map_err(PngError::Inflate)?;
    if raw.len() < expected {
        return Err(PngError::Truncated);
    }

    let mut out = vec![0u32; wu * hu];
    let trns_key: Option<[u16; 3]> = match (&trns, ctype) {
        (Some(t), 0) if t.len() >= 2 => Some([u16::from_be_bytes([t[0], t[1]]); 3]),
        (Some(t), 2) if t.len() >= 6 => Some([u16::from_be_bytes([t[0], t[1]]), u16::from_be_bytes([t[2], t[3]]), u16::from_be_bytes([t[4], t[5]])]),
        _ => None,
    };
    let mut emit = |x: usize, y: usize, line: &[u8], i: usize| {
        let sample = |k: usize| -> u16 {
            match depth {
                16 => u16::from_be_bytes([line[(i * channels + k) * 2], line[(i * channels + k) * 2 + 1]]),
                8 => line[i * channels + k] as u16,
                d => {
                    let bit = i * d as usize;
                    let byte = line[bit / 8];
                    let shift = 8 - d as usize - (bit % 8);
                    ((byte >> shift) as u16) & ((1u16 << d) - 1)
                }
            }
        };
        let to8 = |v: u16| -> u8 {
            match depth {
                16 => (v >> 8) as u8,
                8 => v as u8,
                d => (v as u32 * 255 / ((1u32 << d) - 1)) as u8,
            }
        };
        let rgba = match ctype {
            0 => {
                let v = sample(0);
                let a = if trns_key.is_some_and(|k| k[0] == v) { 0 } else { 255 };
                let g = to8(v);
                [g, g, g, a]
            }
            2 => {
                let (r, g, b) = (sample(0), sample(1), sample(2));
                let a = if trns_key == Some([r, g, b]) { 0 } else { 255 };
                [to8(r), to8(g), to8(b), a]
            }
            3 => palette.get(sample(0) as usize).copied().unwrap_or([0, 0, 0, 255]),
            4 => {
                let g = to8(sample(0));
                [g, g, g, to8(sample(1))]
            }
            _ => [to8(sample(0)), to8(sample(1)), to8(sample(2)), to8(sample(3))],
        };
        out[y * wu + x] = crate::color::Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]).premul();
    };

    let mut off = 0usize;
    let passes: Vec<(usize, usize, usize, usize)> = if interlace == 1 { adam7(wu, hu).to_vec() } else { vec![(0, 0, wu, hu)] };
    for (pi, &(_, _, pw, ph)) in passes.iter().enumerate() {
        if pw == 0 || ph == 0 {
            continue;
        }
        let rb = row_bytes(pw);
        let mut prev = vec![0u8; rb];
        let mut cur = vec![0u8; rb];
        for py in 0..ph {
            let ft = raw[off];
            cur.copy_from_slice(&raw[off + 1..off + 1 + rb]);
            off += 1 + rb;
            unfilter(ft, &mut cur, &prev, bpp)?;
            for px in 0..pw {
                let (x, y) = if interlace == 1 {
                    let (sx, sy, dx, dy) = ADAM7[pi];
                    (sx + px * dx, sy + py * dy)
                } else {
                    (px, py)
                };
                emit(x, y, &cur, px);
            }
            std::mem::swap(&mut prev, &mut cur);
        }
    }
    Ok(Image::from_premul(w, h, out))
}

const ADAM7: [(usize, usize, usize, usize); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];

fn adam7(w: usize, h: usize) -> [(usize, usize, usize, usize); 7] {
    let mut r = [(0, 0, 0, 0); 7];
    for (i, &(sx, sy, dx, dy)) in ADAM7.iter().enumerate() {
        let pw = if w > sx { (w - sx).div_ceil(dx) } else { 0 };
        let ph = if h > sy { (h - sy).div_ceil(dy) } else { 0 };
        r[i] = (sx, sy, pw, ph);
    }
    r
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn unfilter(ft: u8, cur: &mut [u8], prev: &[u8], bpp: usize) -> Result<(), PngError> {
    match ft {
        0 => {}
        1 => {
            for i in bpp..cur.len() {
                cur[i] = cur[i].wrapping_add(cur[i - bpp]);
            }
        }
        2 => {
            for (c, &p) in cur.iter_mut().zip(prev) {
                *c = c.wrapping_add(p);
            }
        }
        3 => {
            for i in 0..cur.len() {
                let left = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                cur[i] = cur[i].wrapping_add(((left + prev[i] as u16) / 2) as u8);
            }
        }
        4 => {
            for i in 0..cur.len() {
                let (a, c) = if i >= bpp { (cur[i - bpp], prev[i - bpp]) } else { (0, 0) };
                cur[i] = cur[i].wrapping_add(paeth(a, prev[i], c));
            }
        }
        _ => return Err(PngError::BadChunk("filter type")),
    }
    Ok(())
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out.extend_from_slice(&crc32(&[kind, body]).to_be_bytes());
}

/// Encode premultiplied ARGB pixels as an RGBA PNG.
pub fn encode(w: u32, h: u32, premul: &[u32]) -> Vec<u8> {
    let (wu, hu) = (w as usize, h as usize);
    let stride = wu * 4;
    let mut raw = Vec::with_capacity(hu * (stride + 1));
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut cand = vec![0u8; stride];
    for y in 0..hu {
        for x in 0..wu {
            let c = crate::color::Color::from_premul(premul[y * wu + x]);
            cur[x * 4..x * 4 + 4].copy_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        // Pick the filter with the smallest sum of absolute residuals.
        let mut best_ft = 0u8;
        let mut best_score = u64::MAX;
        let mut best = vec![0u8; stride];
        for ft in 0..5u8 {
            for i in 0..stride {
                let a = if i >= 4 { cur[i - 4] } else { 0 };
                let b = prev[i];
                let c = if i >= 4 { prev[i - 4] } else { 0 };
                let pred = match ft {
                    0 => 0,
                    1 => a,
                    2 => b,
                    3 => ((a as u16 + b as u16) / 2) as u8,
                    _ => paeth(a, b, c),
                };
                cand[i] = cur[i].wrapping_sub(pred);
            }
            let score: u64 = cand.iter().map(|&v| (v as i8).unsigned_abs() as u64).sum();
            if score < best_score {
                best_score = score;
                best_ft = ft;
                best.copy_from_slice(&cand);
            }
        }
        raw.push(best_ft);
        raw.extend_from_slice(&best);
        std::mem::swap(&mut prev, &mut cur);
    }
    let mut out = SIG.to_vec();
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_compress(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;

    #[test]
    fn encode_decode_round_trip() {
        let (w, h) = (37u32, 23u32);
        let px: Vec<u32> = (0..w * h).map(|i| Color::rgba((i * 7) as u8, (i * 13) as u8, (i * 3) as u8, if i % 5 == 0 { 255 } else { 128 }).premul()).collect();
        let png = encode(w, h, &px);
        let img = decode(&png).unwrap();
        assert_eq!((img.width(), img.height()), (w, h));
        for (a, b) in img.pixels().iter().zip(&px) {
            for s in [0, 8, 16, 24] {
                assert!(((a >> s) & 255).abs_diff((b >> s) & 255) <= 2);
            }
        }
    }

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(&[b"IEND"]), 0xae42_6082);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a png").is_err());
        let mut png = encode(4, 4, &[0xff00_00ff; 16]);
        png.truncate(png.len() - 20);
        assert!(decode(&png).is_err());
    }
}
