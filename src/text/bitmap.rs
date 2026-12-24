//! Bitmap colour glyphs: PNG images in `CBDT`/`CBLC` (Noto Color Emoji on
//! Android, Debian and Ubuntu) and `sbix` (Apple Color Emoji). The strike
//! nearest the wanted size is decoded and scaled.

use super::GlyphImage;
use super::ot::Data;

/// Where a font keeps its bitmaps.
#[derive(Clone, Copy)]
pub(crate) enum Bitmaps {
    Cbdt { cblc: usize, cbdt: usize },
    Sbix(usize),
}

/// The strike to use among `ppems`: the smallest at least `px`, else the
/// largest.
fn pick(ppems: impl Iterator<Item = (usize, f32)>, px: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, p) in ppems {
        best = match best {
            None => Some((i, p)),
            Some((_, b)) if (p >= px && (b < px || p < b)) || (b < px && p > b) => Some((i, p)),
            keep => keep,
        };
    }
    best.map(|b| b.0)
}

/// A glyph's PNG with its strike's size and the position of the image's
/// left and top edges, in strike pixels (y up from the baseline).
struct Found<'a> {
    png: &'a [u8],
    ppem: f32,
    left: f32,
    top: f32,
}

fn cbdt<'a>(d: Data<'a>, cblc: usize, cbdt: usize, g: u16, px: f32) -> Option<Found<'a>> {
    let n = d.u32(cblc + 4)? as usize;
    let size = |i: usize| cblc + 8 + i * 48;
    let covering = (0..n.min(256)).filter_map(|i| {
        let s = size(i);
        (d.u16(s + 40)? <= g && g <= d.u16(s + 42)?).then(|| Some((i, *d.0.get(s + 45)? as f32)))?
    });
    let s = size(pick(covering, px)?);
    let ppem = *d.0.get(s + 45)? as f32;
    let array = cblc + d.u32(s)? as usize;
    let count = d.u32(s + 8)? as usize;
    let sub = (0..count.min(4096)).find_map(|k| {
        let e = array + k * 8;
        let (first, last) = (d.u16(e)?, d.u16(e + 2)?);
        (first <= g && g <= last).then(|| Some((first, array + d.u32(e + 4)? as usize)))?
    });
    let (first, h) = sub?;
    let (index_format, image_format) = (d.u16(h)?, d.u16(h + 2)?);
    let data = cbdt + d.u32(h + 4)? as usize;
    let i = (g - first) as usize;
    let big = |m: usize| -> Option<(f32, f32)> { Some((*d.0.get(m + 2)? as i8 as f32, *d.0.get(m + 3)? as i8 as f32)) };
    let (start, end, index_metrics) = match index_format {
        1 => (d.u32(h + 8 + i * 4)? as usize, d.u32(h + 12 + i * 4)? as usize, None),
        3 => (d.u16(h + 8 + i * 2)? as usize, d.u16(h + 10 + i * 2)? as usize, None),
        2 => {
            let len = d.u32(h + 8)? as usize;
            (i * len, (i + 1) * len, big(h + 12))
        }
        4 => {
            let k = (0..d.u32(h + 8)? as usize).find(|&k| d.u16(h + 12 + k * 4) == Some(g))?;
            (d.u16(h + 14 + k * 4)? as usize, d.u16(h + 18 + k * 4)? as usize, None)
        }
        5 => {
            let len = d.u32(h + 8)? as usize;
            let k = (0..d.u32(h + 20)? as usize).find(|&k| d.u16(h + 24 + k * 2) == Some(g))?;
            (k * len, (k + 1) * len, big(h + 12))
        }
        _ => return None,
    };
    let glyph = d.0.get(data + start..data + end)?;
    let (metrics, png_at) = match image_format {
        17 => ((*glyph.get(2)? as i8 as f32, *glyph.get(3)? as i8 as f32), 5),
        18 => ((*glyph.get(2)? as i8 as f32, *glyph.get(3)? as i8 as f32), 8),
        19 => (index_metrics?, 0),
        _ => return None,
    };
    let len = u32::from_be_bytes(glyph.get(png_at..png_at + 4)?.try_into().ok()?) as usize;
    let png = glyph.get(png_at + 4..png_at + 4 + len)?;
    Some(Found { png, ppem, left: metrics.0, top: metrics.1 })
}

fn sbix<'a>(d: Data<'a>, at: usize, g: u16, px: f32, glyphs: u16) -> Option<Found<'a>> {
    if g >= glyphs {
        return None;
    }
    let n = d.u32(at + 4)? as usize;
    let strike = |i: usize| d.off32(at, at + 8 + i * 4);
    let s = strike(pick((0..n.min(256)).filter_map(|i| Some((i, d.u16(strike(i)?)? as f32))), px)?)?;
    let ppem = d.u16(s)? as f32;
    let mut g = g as usize;
    for _ in 0..4 {
        let (a, b) = (d.u32(s + 4 + g * 4)? as usize, d.u32(s + 8 + g * 4)? as usize);
        let data = d.0.get(s + a..s + b)?;
        if data.len() < 8 {
            return None;
        }
        let (x, y) = (i16::from_be_bytes([data[0], data[1]]) as f32, i16::from_be_bytes([data[2], data[3]]) as f32);
        match &data[4..8] {
            b"png " => {
                let png = &data[8..];
                // The image height, from the PNG header, places its top.
                let h = u32::from_be_bytes(png.get(20..24)?.try_into().ok()?) as f32;
                return Some(Found { png, ppem, left: x, top: y + h });
            }
            b"dupe" if data.len() >= 10 => g = u16::from_be_bytes([data[8], data[9]]) as usize,
            _ => return None,
        }
        if g >= glyphs as usize {
            return None;
        }
    }
    None
}

/// The bitmap of glyph `g` scaled to `px` pixels per em.
pub(crate) fn render(data: &[u8], b: Bitmaps, g: u16, px: f32, glyphs: u16) -> Option<GlyphImage> {
    let d = Data(data);
    let f = match b {
        Bitmaps::Cbdt { cblc, cbdt: c } => cbdt(d, cblc, c, g, px)?,
        Bitmaps::Sbix(at) => sbix(d, at, g, px, glyphs)?,
    };
    let img = crate::image::png::decode(f.png).ok()?;
    let k = px / f.ppem;
    let (sw, sh) = (img.width() as usize, img.height() as usize);
    let w = ((sw as f32 * k).round() as usize).clamp(1, 2048);
    let h = ((sh as f32 * k).round() as usize).clamp(1, 2048);
    let color = resample(img.pixels(), sw, sh, w, h);
    Some(GlyphImage { mask: Vec::new(), lcd: Vec::new(), color, w: w as i32, h: h as i32, left: (f.left * k).round() as i32, top: (-f.top * k).round() as i32 })
}

/// Source pixels and weights for each output pixel along one axis: the
/// area each covers when shrinking, linear interpolation when growing.
fn weights(src: usize, dst: usize) -> Vec<Vec<(usize, f32)>> {
    let k = src as f32 / dst as f32;
    (0..dst)
        .map(|i| {
            if k > 1.0 {
                let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
                (a.floor() as usize..(b.ceil() as usize).min(src)).map(|j| (j, ((j + 1) as f32).min(b) - (j as f32).max(a))).map(|(j, w)| (j, w / k)).collect()
            } else {
                let c = ((i as f32 + 0.5) * k - 0.5).clamp(0.0, (src - 1) as f32);
                let j = c.floor() as usize;
                let f = c - j as f32;
                if j + 1 < src { vec![(j, 1.0 - f), (j + 1, f)] } else { vec![(j, 1.0)] }
            }
        })
        .collect()
}

/// Scale premultiplied pixels from `sw`×`sh` to `dw`×`dh`.
fn resample(src: &[u32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u32> {
    let channels = |p: u32| [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32, (p >> 24) as f32];
    let (wx, wy) = (weights(sw, dw), weights(sh, dh));
    // Rows first, then columns.
    let mut rows = vec![[0.0f32; 4]; dw * sh];
    for y in 0..sh {
        for (x, ws) in wx.iter().enumerate() {
            let mut acc = [0.0; 4];
            for &(j, w) in ws {
                let c = channels(src[y * sw + j]);
                (0..4).for_each(|k| acc[k] += c[k] * w);
            }
            rows[y * dw + x] = acc;
        }
    }
    let mut out = vec![0u32; dw * dh];
    for (y, ws) in wy.iter().enumerate() {
        for x in 0..dw {
            let mut acc = [0.0; 4];
            for &(j, w) in ws {
                let c = rows[j * dw + x];
                (0..4).for_each(|k| acc[k] += c[k] * w);
            }
            let q = |v: f32| (v + 0.5).clamp(0.0, 255.0) as u32;
            let a = q(acc[3]);
            out[y * dw + x] = a << 24 | q(acc[0]).min(a) << 16 | q(acc[1]).min(a) << 8 | q(acc[2]).min(a);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strike_choice() {
        let p = |v: &[f32], px| pick(v.iter().copied().enumerate(), px);
        assert_eq!(p(&[20.0, 40.0, 109.0, 160.0], 30.0), Some(1));
        assert_eq!(p(&[160.0, 20.0, 40.0], 200.0), Some(0));
        assert_eq!(p(&[109.0], 12.0), Some(0));
    }

    /// A minimal font mapping 'A' to glyph 1, with `extra` tables.
    fn font_with(extra: Vec<(&[u8; 4], Vec<u8>)>) -> crate::text::Font {
        let be16 = |v: u16| v.to_be_bytes().to_vec();
        let mut head = vec![0u8; 54];
        head[..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5f0f_3cf5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let maxp = [0x0000_5000u32.to_be_bytes().to_vec(), be16(2)].concat();
        let mut hhea = vec![0u8; 36];
        hhea[4..6].copy_from_slice(&800u16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
        let hmtx = [be16(500), be16(0), be16(600), be16(0)].concat();
        let sub = [be16(4), be16(32), be16(0), be16(4), be16(4), be16(1), be16(0), be16(0x41), be16(0xffff), be16(0), be16(0x41), be16(0xffff), be16(1u16.wrapping_sub(0x41)), be16(1), be16(0), be16(0)].concat();
        let cmap = [be16(0), be16(1), be16(3), be16(1), 12u32.to_be_bytes().to_vec(), sub].concat();
        let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"head", head), (b"maxp", maxp), (b"hhea", hhea), (b"hmtx", hmtx), (b"cmap", cmap)];
        tables.extend(extra);
        let mut out = [0x0001_0000u32.to_be_bytes().to_vec(), be16(tables.len() as u16), vec![0; 6]].concat();
        let mut at = 12 + tables.len() * 16;
        let mut body = Vec::new();
        for (tag, data) in &tables {
            out.extend_from_slice(*tag);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(at as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            body.extend_from_slice(data);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            at = 12 + tables.len() * 16 + body.len();
        }
        out.extend(body);
        crate::text::Font::from_bytes(out, 0).unwrap()
    }

    /// A 4×2 image: red on the left, blue on the right.
    fn png() -> Vec<u8> {
        let (r, b) = (0xffff_0000u32, 0xff00_00ffu32);
        crate::image::png::encode(4, 2, &[r, r, b, b, r, r, b, b])
    }

    fn check(font: &crate::text::Font, left: i32, top: i32) {
        assert!(font.has_color());
        let g = font.glyph_index('A').unwrap();
        // The strike is 10 ppem; drawn at 20 px it doubles.
        let img = font.color_image(g, 20.0, 0.0, crate::Color::BLACK).expect("bitmap glyph");
        assert_eq!((img.w, img.h, img.left, img.top), (8, 4, left, top));
        assert_eq!((img.color[0], img.color[7]), (0xffff_0000, 0xff00_00ff));
    }

    #[test]
    fn cbdt_glyph() {
        let png = png();
        let be32 = |v: u32| v.to_be_bytes().to_vec();
        // CBLC: one strike for glyph 1 at 10 ppem, index format 1 to image format 17.
        let mut size = vec![0u8; 48];
        size[..4].copy_from_slice(&56u32.to_be_bytes());
        size[8..12].copy_from_slice(&1u32.to_be_bytes());
        size[40..44].copy_from_slice(&[0, 1, 0, 1]);
        size[44..48].copy_from_slice(&[10, 10, 32, 1]);
        let glyph = [vec![2, 4, 1, 8, 6], be32(png.len() as u32), png].concat();
        let cblc = [be32(0x0003_0000), be32(1), size, vec![0, 1, 0, 1], be32(8), vec![0, 1, 0, 17], be32(4), be32(0), be32(glyph.len() as u32)].concat();
        let cbdt = [be32(0x0003_0000), glyph].concat();
        // Bearing (1, 8) at 10 ppem: left 2, top 16 above the baseline.
        check(&font_with(vec![(b"CBLC", cblc), (b"CBDT", cbdt)]), 2, -16);
    }

    #[test]
    fn sbix_glyph() {
        let png = png();
        let be32 = |v: u32| v.to_be_bytes().to_vec();
        let data = [vec![0, 1, 0xff, 0xfe], b"png ".to_vec(), png].concat();
        let strike = [vec![0, 10, 0, 72], be32(16), be32(16), be32(16 + data.len() as u32), data].concat();
        let sbix = [vec![0, 1, 0, 1], be32(1), be32(12), strike].concat();
        // Origin (1, -2) at 10 ppem: left 2; the 2-pixel image's top is at 0.
        check(&font_with(vec![(b"sbix", sbix)]), 2, 0);
    }

    #[test]
    fn shrinking_averages() {
        // Two opaque white and two transparent pixels become one half-covered pixel.
        let src = [0xffff_ffff, 0, 0xffff_ffff, 0];
        assert_eq!(resample(&src, 2, 2, 1, 1), vec![0x8080_8080]);
    }
}
