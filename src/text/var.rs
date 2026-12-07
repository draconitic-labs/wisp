//! Font variations: the coordinates of an instance from `fvar` and `avar`,
//! and the item variation store that `HVAR` and `CFF2` read deltas from.
//! Coordinates are normalized and rounded the way HarfBuzz does it, so
//! instances match it exactly.

use super::ot::Data;

/// Normalized coordinates (F2Dot14) of the instance at `values` (axis tag
/// and user value, such as `wght` 400); other axes stay at their default.
pub(crate) fn instance(d: Data, fvar: usize, avar: Option<usize>, values: &[([u8; 4], f32)]) -> Vec<i32> {
    let (Some(axes), Some(count), Some(size)) = (d.off16(fvar, fvar + 4), d.u16(fvar + 8), d.u16(fvar + 10)) else { return Vec::new() };
    let fixed = |o: usize| d.u32(o).map(|v| v as i32 as f32 / 65536.0);
    let mut coords = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let a = axes + i * size as usize;
        let (Some(tag), Some(min), Some(def), Some(max)) = (d.tag(a), fixed(a + 4), fixed(a + 8), fixed(a + 12)) else { return Vec::new() };
        let v = values.iter().find(|x| x.0 == tag).map_or(def, |x| x.1).clamp(min, max);
        let n = if v == def {
            0.0
        } else if v < def {
            (v - def) / (def - min)
        } else {
            (v - def) / (max - def)
        };
        coords.push((n * 65536.0).round() as i32);
    }
    // avar version 1: a piecewise-linear map per axis.
    if let Some(avar) = avar {
        let mut o = avar + 8;
        for c in coords.iter_mut().take(d.u16(avar + 6).unwrap_or(0) as usize) {
            let Some(n) = d.u16(o) else { break };
            let pairs: Vec<(f32, f32)> =
                (0..n as usize).filter_map(|k| Some((d.i16(o + 2 + k * 4)? as f32 / 16384.0, d.i16(o + 4 + k * 4)? as f32 / 16384.0))).collect();
            *c = (segment_map(&pairs, *c as f32 / 65536.0) * 65536.0).round() as i32;
            o += 2 + n as usize * 4;
        }
    }
    // 16.16 to 2.14.
    coords.iter().map(|c| (c + 2) >> 2).collect()
}

fn segment_map(map: &[(f32, f32)], v: f32) -> f32 {
    match map {
        [] => v,
        [(f, t)] => v - f + t,
        _ => {
            if let Some(&(_, t)) = map.iter().find(|m| m.0 == v) {
                return t;
            }
            let i = map.iter().position(|m| v < m.0).unwrap_or(map.len());
            if i == 0 {
                return v - map[0].0 + map[0].1;
            }
            if i == map.len() {
                return v - map[i - 1].0 + map[i - 1].1;
            }
            let ((f0, t0), (f1, t1)) = (map[i - 1], map[i]);
            t0 + (t1 - t0) * (v - f0) / (f1 - f0)
        }
    }
}

/// An item variation store at `at`, with the scalar of each region for one
/// set of coordinates worked out up front.
pub(crate) struct Store {
    at: usize,
    scalars: Vec<f32>,
}

impl Store {
    pub fn new(d: Data, at: usize, coords: &[i32]) -> Option<Store> {
        let regions = d.off32(at, at + 2)?;
        let axes = d.u16(regions)? as usize;
        let count = d.u16(regions + 2)? as usize;
        let scalars = (0..count)
            .map(|r| {
                let mut s = 1.0;
                for a in 0..axes {
                    let coord = coords.get(a).copied().unwrap_or(0);
                    let o = regions + 4 + (r * axes + a) * 6;
                    let (Some(start), Some(peak), Some(end)) = (d.i16(o), d.i16(o + 2), d.i16(o + 4)) else { return 0.0 };
                    s *= axis_scalar(coord, start as i32, peak as i32, end as i32);
                    if s == 0.0 {
                        break;
                    }
                }
                s
            })
            .collect();
        Some(Store { at, scalars })
    }

    /// The scalars of the regions that item variation data `outer` uses, in
    /// its order (what a CFF2 `blend` multiplies its deltas by).
    pub fn data_scalars(&self, d: Data, outer: u16, out: &mut Vec<f32>) {
        out.clear();
        let Some(data) = self.data(d, outer) else { return };
        let n = d.u16(data + 4).unwrap_or(0) as usize;
        out.extend((0..n).map(|k| d.u16(data + 6 + k * 2).and_then(|r| self.scalars.get(r as usize)).copied().unwrap_or(0.0)));
    }

    fn data(&self, d: Data, outer: u16) -> Option<usize> {
        if outer >= d.u16(self.at + 6)? {
            return None;
        }
        d.off32(self.at, self.at + 8 + outer as usize * 4)
    }

    /// The interpolated delta of item (`outer`, `inner`).
    pub fn delta(&self, d: Data, outer: u16, inner: u16) -> f32 {
        let Some(data) = self.data(d, outer) else { return 0.0 };
        let (Some(items), Some(words), Some(nregions)) = (d.u16(data), d.u16(data + 2), d.u16(data + 4)) else { return 0.0 };
        if inner >= items {
            return 0.0;
        }
        let long = words & 0x8000 != 0;
        let (words, nregions) = ((words & 0x7fff) as usize, nregions as usize);
        let (wide, narrow) = if long { (4, 2) } else { (2, 1) };
        let row = words * wide + nregions.saturating_sub(words) * narrow;
        let mut o = data + 6 + nregions * 2 + inner as usize * row;
        let mut sum = 0.0;
        for k in 0..nregions {
            let size = if k < words { wide } else { narrow };
            let v = match size {
                4 => d.u32(o).map(|v| v as i32),
                2 => d.i16(o).map(i32::from),
                _ => d.0.get(o).map(|&b| b as i8 as i32),
            };
            o += size;
            let r = d.u16(data + 6 + k * 2).and_then(|r| self.scalars.get(r as usize)).copied().unwrap_or(0.0);
            sum += r * v.unwrap_or(0) as f32;
        }
        sum
    }
}

fn axis_scalar(coord: i32, start: i32, peak: i32, end: i32) -> f32 {
    if peak == 0 || coord == peak {
        return 1.0;
    }
    if coord == 0 {
        return 0.0;
    }
    if start > peak || peak > end || (start < 0 && end > 0) {
        return 1.0;
    }
    if coord <= start || end <= coord {
        return 0.0;
    }
    if coord < peak { (coord - start) as f32 / (peak - start) as f32 } else { (end - coord) as f32 / (end - peak) as f32 }
}

/// The (outer, inner) item a `DeltaSetIndexMap` gives glyph `g`; glyphs past
/// its end use its last entry. Without a map the item is (0, `g`).
pub(crate) fn map_index(d: Data, map: Option<usize>, g: u16) -> (u16, u16) {
    let Some(m) = map else { return (0, g) };
    let read = || -> Option<(u16, u16)> {
        let format = *d.0.get(m)?;
        let entry = *d.0.get(m + 1)?;
        let (count, start) = if format == 1 { (d.u32(m + 2)? as usize, m + 6) } else { (d.u16(m + 2)? as usize, m + 4) };
        if count == 0 {
            return None;
        }
        let size = ((entry >> 4) & 3) as usize + 1;
        let inner_bits = (entry & 0xf) as u32 + 1;
        let i = (g as usize).min(count - 1);
        let bytes = d.0.get(start + i * size..start + (i + 1) * size)?;
        let v = bytes.iter().fold(0u32, |a, &b| a << 8 | b as u32);
        Some(((v >> inner_bits) as u16, (v & ((1 << inner_bits) - 1)) as u16))
    };
    read().unwrap_or((0, g))
}
