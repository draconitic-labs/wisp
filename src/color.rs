//! Colors. The public type is straight (non-premultiplied) RGBA8; the
//! rasterizer works in premultiplied ARGB packed in a `u32`, which is the
//! native byte order of Wayland `ARGB8888` and X11 32-bit TrueColor images on
//! little-endian machines, so presenting a frame never converts pixels.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }
    /// `0xRRGGBB`.
    pub const fn hex(v: u32) -> Self {
        Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
    /// Same color with alpha scaled by `f` in 0..=1.
    pub fn with_alpha(self, f: f32) -> Self {
        Color { a: (self.a as f32 * f.clamp(0.0, 1.0) + 0.5) as u8, ..self }
    }
    /// Linear interpolation in sRGB space (`t` in 0..=1).
    pub fn lerp(self, o: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t + 0.5) as u8;
        Color::rgba(m(self.r, o.r), m(self.g, o.g), m(self.b, o.b), m(self.a, o.a))
    }
    /// Mix toward white (`f` > 0) or black (`f` < 0).
    pub fn shade(self, f: f32) -> Color {
        let target = if f >= 0.0 { Color::WHITE.with_alpha(self.a as f32 / 255.0) } else { Color::BLACK.with_alpha(self.a as f32 / 255.0) };
        self.lerp(target, f.abs())
    }
    /// Premultiplied ARGB.
    pub fn premul(self) -> u32 {
        let a = self.a as u32;
        let m = |c: u8| (c as u32 * a + 127) / 255;
        (a << 24) | (m(self.r) << 16) | (m(self.g) << 8) | m(self.b)
    }
    /// Inverse of [`Color::premul`].
    pub fn from_premul(p: u32) -> Color {
        let a = p >> 24;
        if a == 0 {
            return Color::TRANSPARENT;
        }
        let u = |c: u32| ((c * 255 + a / 2) / a).min(255) as u8;
        Color::rgba(u((p >> 16) & 255), u((p >> 8) & 255), u(p & 255), a as u8)
    }
}

/// Multiply each 8-bit channel of `c` by `a / 255` (two channels per op).
#[inline(always)]
pub fn mul8x4(c: u32, a: u32) -> u32 {
    let rb = (c & 0x00ff_00ff) * a + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let ag = ((c >> 8) & 0x00ff_00ff) * a + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00ff_00ff)) & 0xff00_ff00;
    rb | ag
}

/// Premultiplied source-over.
#[inline(always)]
pub fn blend(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    src + mul8x4(dst, 255 - sa)
}

/// Source-over with an extra 0..=255 coverage applied to the source.
#[inline(always)]
pub fn blend_cov(dst: u32, src: u32, cov: u32) -> u32 {
    if cov == 0 {
        return dst;
    }
    if cov >= 255 {
        return blend(dst, src);
    }
    blend(dst, mul8x4(src, cov))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premul_round_trip() {
        let c = Color::rgba(200, 100, 50, 128);
        let back = Color::from_premul(c.premul());
        assert!((back.r as i32 - 200).abs() <= 2 && (back.g as i32 - 100).abs() <= 2);
        assert_eq!(Color::WHITE.premul(), 0xffff_ffff);
    }

    #[test]
    fn mul_is_exact_at_ends() {
        assert_eq!(mul8x4(0xffff_ffff, 255), 0xffff_ffff);
        assert_eq!(mul8x4(0xffff_ffff, 0), 0);
        assert_eq!(mul8x4(0x8080_8080, 255), 0x8080_8080);
    }

    #[test]
    fn blend_half() {
        let src = Color::rgba(255, 255, 255, 128).premul();
        let out = blend(0xff00_0000, src);
        assert_eq!(out >> 24, 255);
        assert!(((out >> 16) & 255).abs_diff(128) <= 1);
    }
}
