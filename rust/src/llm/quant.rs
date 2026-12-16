// SPDX-License-Identifier: GPL-2.0-only
//! Quantized weights times a vector, as ggml computes them: the vector is
//! first quantized to Q8_0 (blocks of 32 bytes with one scale), and each
//! weight row is multiplied with it in integers, block by block.
//!
//! Q4_0: 32 weights = f16 scale + 16 bytes; byte j holds weight j (low
//! nibble) and weight j+16 (high nibble); value (q - 8) * scale.
//! Q2_0: 64 weights = f16 scale + 16 bytes; weight j is bits 2(j%4).. of
//! byte j/4; value (q - 1) * scale.

use super::gguf::Kind;
use alloc::vec;
use alloc::vec::Vec;

/// Adds `from` to `to` in 16 bits each (what is beyond their range becomes
/// the largest they hold, not infinity).
pub fn push_halves(to: &mut impl Extend<u16>, from: &[f32]) {
    const MOST: f32 = 65504.0;
    to.extend(from.iter().map(|&f| f32_to_f16(f.clamp(-MOST, MOST))));
}

/// 16-bit floats as f32: `to` is as long as `from`.
pub fn from_halves(from: &[u16], to: &mut [f32]) {
    let n = from.len().min(to.len());
    #[allow(unused_mut)]
    let mut i = 0;
    #[cfg(target_arch = "aarch64")]
    while i + 8 <= n {
        // SAFETY: eight halves are read below n and eight floats written below n
        unsafe {
            core::arch::asm!(
                "ldr {a:q}, [{p}]",
                "fcvtl {b:v}.4s, {a:v}.4h",
                "fcvtl2 {a:v}.4s, {a:v}.8h",
                "stp {b:q}, {a:q}, [{q}]",
                p = in(reg) from.as_ptr().add(i),
                q = in(reg) to.as_mut_ptr().add(i),
                a = out(vreg) _,
                b = out(vreg) _,
                options(nostack, preserves_flags)
            );
        }
        i += 8;
    }
    for k in i..n {
        to[k] = f16_to_f32(from[k]);
    }
}

pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            // subnormal: normalise
            let mut e = 0u32;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e += 1;
            }
            sign | ((127 - 15 + 1 - e) << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

/// Round to nearest even, as the hardware does.
pub fn f32_to_f16(f: f32) -> u16 {
    let x = f.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 255 {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rest = m & ((1 << shift) - 1);
        let mut h = m >> shift;
        if rest > half || (rest == half && h & 1 == 1) {
            h += 1;
        }
        return sign | h as u16;
    }
    let rest = man & 0x1fff;
    let mut h = ((e as u32) << 10) | (man >> 13);
    if rest > 0x1000 || (rest == 0x1000 && h & 1 == 1) {
        h += 1;
    }
    sign | h as u16
}

#[inline]
fn scale(b: &[u8]) -> f32 {
    f16_to_f32(u16::from_le_bytes([b[0], b[1]]))
}

/// A vector ready to be multiplied: as floats and as Q8_0 blocks
/// (scale as f32, already rounded to f16 as ggml stores it).
#[derive(Clone)]
pub struct Act {
    pub f: Vec<f32>,
    pub d: Vec<f32>,
    pub q: Vec<i8>,
    /// the sum of every 32 of `q` (rows with a minimum, Q4_K, need it)
    pub sum: Vec<i32>,
}

impl Act {
    pub fn new(n: usize) -> Act {
        Act { f: vec![0.0; n], d: vec![0.0; n.div_ceil(32)], q: vec![0; n.div_ceil(32) * 32], sum: vec![0; n.div_ceil(32)] }
    }
    /// Takes `x` and quantizes it.
    pub fn set(&mut self, x: &[f32]) {
        if self.f.len() != x.len() {
            *self = Act::new(x.len());
        }
        self.f.copy_from_slice(x);
        #[cfg(target_arch = "aarch64")]
        if x.len() % 32 == 0 {
            // SAFETY: NEON is always there; the lengths are checked above
            unsafe { neon::quantize(x, &mut self.d, &mut self.q) };
            self.sums();
            return;
        }
        for (i, blk) in x.chunks(32).enumerate() {
            let amax = blk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let d = amax / 127.0;
            let id = if d != 0.0 { 1.0 / d } else { 0.0 };
            self.d[i] = f16_to_f32(f32_to_f16(d));
            for (j, v) in blk.iter().enumerate() {
                self.q[i * 32 + j] = round(v * id) as i8;
            }
        }
        self.sums();
    }
    fn sums(&mut self) {
        for (s, q) in self.sum.iter_mut().zip(self.q.chunks_exact(32)) {
            *s = q.iter().map(|&v| v as i32).sum();
        }
    }
}

/// roundf: halves away from zero
#[inline]
fn round(v: f32) -> f32 {
    let t = (v.abs() + 0.5) as i32 as f32;
    if v < 0.0 { -t } else { t }
}

/// A weight matrix: `rows` rows of `cols` weights, row after row.
#[derive(Clone, Copy)]
pub struct Mat<'a> {
    pub kind: Kind,
    pub data: &'a [u8],
    pub cols: usize,
    pub rows: usize,
}

impl<'a> Mat<'a> {
    pub fn row_bytes(&self) -> usize {
        let (n, b) = self.kind.block();
        self.cols / n * b
    }
    pub fn row(&self, r: usize) -> &'a [u8] {
        let rb = self.row_bytes();
        &self.data[r * rb..(r + 1) * rb]
    }
    /// Rows `r0..r0+n` as a matrix of their own (one expert, say).
    pub fn part(&self, r0: usize, n: usize) -> Mat<'a> {
        let rb = self.row_bytes();
        Mat { kind: self.kind, data: &self.data[r0 * rb..(r0 + n) * rb], cols: self.cols, rows: n }
    }
    /// One row as floats.
    pub fn dequant(&self, r: usize, out: &mut [f32]) {
        let row = self.row(r);
        match self.kind {
            Kind::F32 => {
                for (o, c) in out.iter_mut().zip(row.chunks_exact(4)) {
                    *o = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                }
            }
            Kind::F16 => {
                for (o, c) in out.iter_mut().zip(row.chunks_exact(2)) {
                    *o = f16_to_f32(u16::from_le_bytes([c[0], c[1]]));
                }
            }
            Kind::Q4_0 => {
                for (b, blk) in row.chunks_exact(18).enumerate() {
                    let d = scale(blk);
                    for j in 0..16 {
                        out[b * 32 + j] = ((blk[2 + j] & 15) as i32 - 8) as f32 * d;
                        out[b * 32 + j + 16] = ((blk[2 + j] >> 4) as i32 - 8) as f32 * d;
                    }
                }
            }
            Kind::Q2_0 => dequant_q2_0(row, out),
            Kind::Q2S => {
                for (b, blk) in row.chunks_exact(18).enumerate() {
                    let d = scale(blk);
                    for j in 0..64 {
                        let q = (blk[2 + j / 4] >> ((j % 4) * 2)) & 3;
                        out[b * 64 + j] = (2 * q as i32 - 3) as f32 * d;
                    }
                }
            }
            Kind::Q4_K => {
                for (b, blk) in row.chunks_exact(144).enumerate() {
                    let (d, dmin) = (scale(blk), scale(&blk[2..]));
                    for j in 0..8 {
                        let (sc, m) = k4_scale(&blk[4..16], j);
                        let (ds, dm) = (d * sc as f32, dmin * m as f32);
                        let qs = &blk[16 + (j / 2) * 32..16 + (j / 2) * 32 + 32];
                        for i in 0..32 {
                            let q = if j % 2 == 0 { qs[i] & 15 } else { qs[i] >> 4 };
                            out[b * 256 + j * 32 + i] = ds * q as f32 - dm;
                        }
                    }
                }
            }
            Kind::Q8_0 => {
                for (b, blk) in row.chunks_exact(34).enumerate() {
                    let d = scale(blk);
                    for j in 0..32 {
                        out[b * 32 + j] = blk[2 + j] as i8 as f32 * d;
                    }
                }
            }
            Kind::Other(_) => out.fill(0.0),
        }
    }
    /// out[i] = row(r0 + i) . x
    pub fn dot_rows(&self, x: &Act, r0: usize, out: &mut [f32]) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = dot(self.kind, self.row(r0 + i), x);
        }
    }
}

/// Scale and minimum (6 bits each) of part `j` of a Q4_K block.
#[inline]
fn k4_scale(s: &[u8], j: usize) -> (u8, u8) {
    if j < 4 {
        (s[j] & 63, s[j + 4] & 63)
    } else {
        ((s[j + 4] & 15) | ((s[j - 4] >> 6) << 4), (s[j + 4] >> 4) | ((s[j] >> 6) << 4))
    }
}

/// A Q4_K row times the vector: per part of 32,
/// act scale * (d * sc * sum(q y) - dmin * m * sum(y)).
fn dot_q4_k(row: &[u8], d: &[f32], q: &[i8], ysum: &[i32]) -> f32 {
    let mut s = 0.0f32;
    for (b, blk) in row.chunks_exact(144).enumerate() {
        let (dd, dmin) = (scale(blk), scale(&blk[2..]));
        let mut sums = [(0i32, 0i32); 8];
        #[cfg(target_arch = "aarch64")]
        // SAFETY: the block is 144 bytes, and q holds 256 values for it
        unsafe {
            neon::sums_q4_k(&blk[16..144], &q[b * 256..b * 256 + 256], &mut sums)
        };
        #[cfg(target_arch = "aarch64")]
        for j in 0..8 {
            sums[j].1 = ysum[b * 8 + j];
        }
        let _ = ysum;
        #[cfg(not(target_arch = "aarch64"))]
        for j in 0..8 {
            let qs = &blk[16 + (j / 2) * 32..16 + (j / 2) * 32 + 32];
            let y = &q[b * 256 + j * 32..b * 256 + j * 32 + 32];
            for i in 0..32 {
                let w = if j % 2 == 0 { qs[i] & 15 } else { qs[i] >> 4 };
                sums[j].0 += w as i32 * y[i] as i32;
                sums[j].1 += y[i] as i32;
            }
        }
        let mut part = 0.0f32;
        for j in 0..8 {
            let (sc, m) = k4_scale(&blk[4..16], j);
            part += d[b * 8 + j] * (dd * sc as f32 * sums[j].0 as f32 - dmin * m as f32 * sums[j].1 as f32);
        }
        s += part;
    }
    s
}

#[cfg(not(target_arch = "aarch64"))]
fn dot_q2s(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    let mut s = 0.0f32;
    for (b, blk) in row.chunks_exact(18).enumerate() {
        let d0 = scale(blk);
        for k in 0..2 {
            let y = &q[(b * 2 + k) * 32..(b * 2 + k) * 32 + 32];
            let mut si = 0i32;
            for bb in 0..8 {
                let byte = blk[2 + k * 8 + bb];
                for p in 0..4 {
                    si += (2 * ((byte >> (2 * p)) & 3) as i32 - 3) * y[bb * 4 + p] as i32;
                }
            }
            s += d0 * d[b * 2 + k] * si as f32;
        }
    }
    s
}

#[cfg(target_arch = "aarch64")]
fn dot_q2s(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    // SAFETY: as for dot_q2_0
    unsafe { neon::dot_q2::<true>(row, d, q) }
}

pub fn dequant_q2_0(row: &[u8], out: &mut [f32]) {
    for (b, blk) in row.chunks_exact(18).enumerate() {
        let d = scale(blk);
        for j in 0..64 {
            let q = (blk[2 + j / 4] >> ((j % 4) * 2)) & 3;
            out[b * 64 + j] = (q as i32 - 1) as f32 * d;
        }
    }
}

/// One row times the vector.
#[inline]
pub fn dot(kind: Kind, row: &[u8], x: &Act) -> f32 {
    match kind {
        Kind::F32 => {
            // SAFETY: any bytes are a float
            let (head, w, _) = unsafe { row.align_to::<f32>() };
            if head.is_empty() {
                dot_f32(w, &x.f)
            } else {
                let mut s = 0.0f32;
                for (c, v) in row.chunks_exact(4).zip(x.f.iter()) {
                    s += f32::from_le_bytes([c[0], c[1], c[2], c[3]]) * v;
                }
                s
            }
        }
        Kind::Q4_0 => dot_q4_0(row, &x.d, &x.q),
        Kind::Q2_0 => dot_q2_0(row, &x.d, &x.q),
        Kind::Q2S => dot_q2s(row, &x.d, &x.q),
        Kind::Q4_K => dot_q4_k(row, &x.d, &x.q, &x.sum),
        _ => {
            let mut s = 0.0f32;
            let m = Mat { kind, data: row, cols: x.f.len(), rows: 1 };
            let mut f = vec![0.0f32; x.f.len()];
            m.dequant(0, &mut f);
            for (a, b) in f.iter().zip(x.f.iter()) {
                s += a * b;
            }
            s
        }
    }
}

/// Rows of this kind can be unpacked (`unpack`) to be multiplied by
/// several vectors: each then costs less than with `dot`.
pub fn unpacks(kind: Kind) -> bool {
    cfg!(target_arch = "aarch64") && matches!(kind, Kind::Q4_0 | Kind::Q2_0 | Kind::Q2S | Kind::Q4_K)
}

/// A row's weights as one byte each, and the scale of every 32 of them
/// (`m`: what their minimum takes off, for Q4_K).
pub fn unpack(kind: Kind, row: &[u8], w: &mut [i8], s: &mut [f32], m: &mut [f32]) {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: the dot product instructions are there (see dot_q4_0); the lengths are checked inside
    unsafe {
        match kind {
            Kind::Q4_0 => neon::unpack_q4_0(row, w, s),
            Kind::Q2_0 => neon::unpack_q2::<false>(row, w, s),
            Kind::Q2S => neon::unpack_q2::<true>(row, w, s),
            Kind::Q4_K => {
                for (b, blk) in row.chunks_exact(144).enumerate() {
                    let (dd, dmin) = (scale(blk), scale(&blk[2..]));
                    for j in 0..8 {
                        let (sc, mn) = k4_scale(&blk[4..16], j);
                        (s[b * 8 + j], m[b * 8 + j]) = (dd * sc as f32, dmin * mn as f32);
                    }
                    neon::unpack_q4_k(&blk[16..144], &mut w[b * 256..b * 256 + 256]);
                }
            }
            _ => unreachable!(),
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (kind, row, w, s, m);
        unreachable!()
    }
}

/// An unpacked row times the vector: the same number as `dot` gives.
#[inline]
pub fn dot_unpacked(kind: Kind, w: &[i8], s: &[f32], m: &[f32], x: &Act) -> f32 {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: as for `unpack`
    unsafe {
        match kind {
            Kind::Q4_0 => neon::dot_w4(w, s, &x.d, &x.q),
            Kind::Q4_K => neon::dot_wk(w, s, m, &x.d, &x.q, &x.sum),
            _ => neon::dot_w2(w, s, &x.d, &x.q),
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = (kind, w, s, m, x);
        unreachable!()
    }
}

/// Sum of a[i] * b[i], in eight running sums (which the compiler makes
/// vector instructions of).
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: NEON is always there; n is within both
        return unsafe { neon::dot_f32(&a[..n], &b[..n]) };
    }
    #[cfg(not(target_arch = "aarch64"))]
    dot_f32_plain(&a[..n], &b[..n])
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn dot_f32_plain(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let mut acc = [0.0f32; 8];
    let (a8, b8) = (a[..n].chunks_exact(8), b[..n].chunks_exact(8));
    let (ra, rb) = (a8.remainder(), b8.remainder());
    for (x, y) in a8.zip(b8) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s = ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for (x, y) in ra.iter().zip(rb) {
        s += x * y;
    }
    s
}

#[cfg(not(target_arch = "aarch64"))]
fn dot_q4_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    let mut s = 0.0f32;
    for (b, blk) in row.chunks_exact(18).enumerate() {
        let y = &q[b * 32..b * 32 + 32];
        let mut si = 0i32;
        for j in 0..16 {
            si += ((blk[2 + j] & 15) as i32 - 8) * y[j] as i32;
            si += ((blk[2 + j] >> 4) as i32 - 8) * y[j + 16] as i32;
        }
        s += si as f32 * scale(blk) * d[b];
    }
    s
}

#[cfg(not(target_arch = "aarch64"))]
fn dot_q2_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    let mut s = 0.0f32;
    for (b, blk) in row.chunks_exact(18).enumerate() {
        let d0 = scale(blk);
        let mut sumi = 0.0f32;
        for k in 0..2 {
            let y = &q[(b * 2 + k) * 32..(b * 2 + k) * 32 + 32];
            let mut si = 0i32;
            for bb in 0..8 {
                let byte = blk[2 + k * 8 + bb];
                for p in 0..4 {
                    si += (((byte >> (2 * p)) & 3) as i32 - 1) * y[bb * 4 + p] as i32;
                }
            }
            sumi += d[b * 2 + k] * si as f32;
        }
        s += d0 * sumi;
    }
    s
}

#[cfg(target_arch = "aarch64")]
fn dot_q4_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    // SAFETY: every ARMv8.2+ core we run on has the dot product
    // instructions (the phone's Cortex-A720/A520, Apple M-series)
    unsafe { neon::dot_q4_0(row, d, q) }
}

#[cfg(target_arch = "aarch64")]
fn dot_q2_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
    // SAFETY: as above
    unsafe { neon::dot_q2::<false>(row, d, q) }
}

#[cfg(target_arch = "aarch64")]
mod neon {
    use core::arch::aarch64::*;
    use core::arch::asm;

    /// 16 bytes from anywhere: one ld1 (the kernel is built for strict
    /// alignment, which would make vld1q_u8 of an odd address 16 byte loads)
    #[inline(always)]
    unsafe fn ld(p: *const u8) -> uint8x16_t {
        let v: uint8x16_t;
        // SAFETY: the caller's pointer is valid for 16 bytes
        unsafe { asm!("ld1 {{ {v:v}.16b }}, [{p}]", v = out(vreg) v, p = in(reg) p, options(pure, readonly, nostack, preserves_flags)) };
        v
    }

    #[inline(always)]
    unsafe fn lds(p: *const i8) -> int8x16_t {
        unsafe { vreinterpretq_s8_u8(ld(p as *const u8)) }
    }

    /// Sum of a[i] * b[i] (as long as the shorter): four vectors of
    /// running sums.
    #[target_feature(enable = "neon")]
    pub unsafe fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len().min(b.len());
        // SAFETY: every load is below n
        unsafe {
            let (pa, pb) = (a.as_ptr(), b.as_ptr());
            let mut acc = [vdupq_n_f32(0.0); 4];
            let mut i = 0;
            while i + 16 <= n {
                for k in 0..4 {
                    acc[k] = vfmaq_f32(acc[k], vld1q_f32(pa.add(i + 4 * k)), vld1q_f32(pb.add(i + 4 * k)));
                }
                i += 16;
            }
            while i + 4 <= n {
                acc[0] = vfmaq_f32(acc[0], vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
                i += 4;
            }
            let mut s = vaddvq_f32(vaddq_f32(vaddq_f32(acc[0], acc[1]), vaddq_f32(acc[2], acc[3])));
            while i < n {
                s += *pa.add(i) * *pb.add(i);
                i += 1;
            }
            s
        }
    }

    /// Q8_0 blocks of `x` (a multiple of 32 long): scales to `d`, values
    /// to `q`, rounded as roundf does (halves away from zero).
    #[target_feature(enable = "neon")]
    pub unsafe fn quantize(x: &[f32], d: &mut [f32], q: &mut [i8]) {
        let blocks = x.len() / 32;
        assert!(d.len() >= blocks && q.len() >= blocks * 32);
        // SAFETY: the assert keeps every access inside the slices
        unsafe {
            let (xp, qp) = (x.as_ptr(), q.as_mut_ptr());
            for b in 0..blocks {
                let p = xp.add(b * 32);
                let mut v = [vdupq_n_f32(0.0); 8];
                let mut m = vdupq_n_f32(0.0);
                for k in 0..8 {
                    v[k] = vld1q_f32(p.add(k * 4));
                    m = vmaxq_f32(m, vabsq_f32(v[k]));
                }
                let scale = vmaxvq_f32(m) / 127.0;
                let id = if scale != 0.0 { 1.0 / scale } else { 0.0 };
                *d.get_unchecked_mut(b) = super::f16_to_f32(super::f32_to_f16(scale));
                let mut w = [vdup_n_s16(0); 8];
                for k in 0..8 {
                    w[k] = vqmovn_s32(vcvtaq_s32_f32(vmulq_n_f32(v[k], id)));
                }
                for k in 0..4 {
                    let bytes = vqmovn_s16(vcombine_s16(w[k * 2], w[k * 2 + 1]));
                    core::ptr::copy_nonoverlapping(&bytes as *const int8x8_t as *const i8, qp.add(b * 32 + k * 8), 8);
                }
            }
        }
    }

    /// f16 to f32 in one instruction
    #[inline(always)]
    unsafe fn h2f(p: *const u8) -> f32 {
        let h = unsafe { (p as *const u16).read_unaligned() };
        let f: f32;
        // SAFETY: a register conversion
        unsafe { asm!("fmov {t:s}, {h:w}", "fcvt {f:s}, {t:h}", h = in(reg) h as u32, t = out(vreg) _, f = lateout(vreg) f, options(pure, nomem, nostack)) };
        f
    }

    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_q4_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
        let n = row.len() / 18;
        assert!(q.len() >= n * 32 && d.len() >= n);
        // SAFETY: the assert keeps every load inside the slices
        // (written out, not with a closure: a closure would not get this
        // function's target features and would call each instruction)
        unsafe {
            let m4 = vdupq_n_u8(15);
            let s8 = vdupq_n_s8(8);
            let mut acc0 = vdupq_n_f32(0.0);
            let mut acc1 = vdupq_n_f32(0.0);
            let (rp, qp) = (row.as_ptr(), q.as_ptr());
            let mut b = 0;
            while b + 1 < n {
                let (x0, x1) = (rp.add(b * 18), rp.add(b * 18 + 18));
                let (v0, v1) = (ld(x0.add(2)), ld(x1.add(2)));
                let lo0 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(v0, m4)), s8);
                let hi0 = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(v0, 4)), s8);
                let lo1 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(v1, m4)), s8);
                let hi1 = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(v1, 4)), s8);
                let y = qp.add(b * 32);
                let p0 = vdotq_s32(vdotq_s32(vdupq_n_s32(0), lo0, lds(y)), hi0, lds(y.add(16)));
                let p1 = vdotq_s32(vdotq_s32(vdupq_n_s32(0), lo1, lds(y.add(32))), hi1, lds(y.add(48)));
                acc0 = vmlaq_n_f32(acc0, vcvtq_f32_s32(p0), h2f(x0) * *d.get_unchecked(b));
                acc1 = vmlaq_n_f32(acc1, vcvtq_f32_s32(p1), h2f(x1) * *d.get_unchecked(b + 1));
                b += 2;
            }
            if b < n {
                let x0 = rp.add(b * 18);
                let v0 = ld(x0.add(2));
                let lo0 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(v0, m4)), s8);
                let hi0 = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(v0, 4)), s8);
                let y = qp.add(b * 32);
                let p0 = vdotq_s32(vdotq_s32(vdupq_n_s32(0), lo0, lds(y)), hi0, lds(y.add(16)));
                acc0 = vmlaq_n_f32(acc0, vcvtq_f32_s32(p0), h2f(x0) * *d.get_unchecked(b));
            }
            vaddvq_f32(vaddq_f32(acc0, acc1))
        }
    }

    /// For each of the 8 parts of a Q4_K block: (sum of q * y, nothing).
    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn sums_q4_k(qs: &[u8], y: &[i8], out: &mut [(i32, i32); 8]) {
        assert!(qs.len() >= 128 && y.len() >= 256);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let m = vdupq_n_u8(15);
            let z = vdupq_n_s32(0);
            for p in 0..4 {
                let (a, b) = (ld(qs.as_ptr().add(p * 32)), ld(qs.as_ptr().add(p * 32 + 16)));
                let ylo = (lds(y.as_ptr().add(p * 64)), lds(y.as_ptr().add(p * 64 + 16)));
                let yhi = (lds(y.as_ptr().add(p * 64 + 32)), lds(y.as_ptr().add(p * 64 + 48)));
                let lo = vdotq_s32(vdotq_s32(z, vreinterpretq_s8_u8(vandq_u8(a, m)), ylo.0), vreinterpretq_s8_u8(vandq_u8(b, m)), ylo.1);
                let hi = vdotq_s32(vdotq_s32(z, vreinterpretq_s8_u8(vshrq_n_u8(a, 4)), yhi.0), vreinterpretq_s8_u8(vshrq_n_u8(b, 4)), yhi.1);
                out[p * 2] = (vaddvq_s32(lo), 0);
                out[p * 2 + 1] = (vaddvq_s32(hi), 0);
            }
        }
    }

    #[inline(always)]
    unsafe fn st(p: *mut i8, v: int8x16_t) {
        // SAFETY: the caller's pointer is valid for 16 bytes
        unsafe { asm!("st1 {{ {v:v}.16b }}, [{p}]", v = in(vreg) v, p = in(reg) p, options(nostack, preserves_flags)) };
    }

    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn unpack_q4_0(row: &[u8], w: &mut [i8], s: &mut [f32]) {
        let n = row.len() / 18;
        assert!(w.len() >= n * 32 && s.len() >= n);
        // SAFETY: the assert keeps everything inside the slices
        unsafe {
            let m4 = vdupq_n_u8(15);
            let s8 = vdupq_n_s8(8);
            for b in 0..n {
                let x = row.as_ptr().add(b * 18);
                let v = ld(x.add(2));
                st(w.as_mut_ptr().add(b * 32), vsubq_s8(vreinterpretq_s8_u8(vandq_u8(v, m4)), s8));
                st(w.as_mut_ptr().add(b * 32 + 16), vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(v, 4)), s8));
                *s.get_unchecked_mut(b) = h2f(x);
            }
        }
    }

    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn unpack_q2<const SYM: bool>(row: &[u8], w: &mut [i8], s: &mut [f32]) {
        let n = row.len() / 18;
        assert!(w.len() >= n * 64 && s.len() >= n * 2);
        // SAFETY: the assert keeps everything inside the slices
        unsafe {
            let m3 = vdupq_n_u8(3);
            let one = vdupq_n_s8(1);
            let three = vdupq_n_s8(3);
            for b in 0..n {
                let blk = row.as_ptr().add(b * 18);
                let x = ld(blk.add(2));
                let lev = |v: uint8x16_t| {
                    let v = vreinterpretq_s8_u8(v);
                    if SYM { vsubq_s8(vshlq_n_s8(v, 1), three) } else { vsubq_s8(v, one) }
                };
                let p0 = lev(vandq_u8(x, m3));
                let p1 = lev(vandq_u8(vshrq_n_u8(x, 2), m3));
                let p2 = lev(vandq_u8(vshrq_n_u8(x, 4), m3));
                let p3 = lev(vshrq_n_u8(x, 6));
                // weight 4j + p is lane j of plane p
                let (a, c) = (vzipq_s8(p0, p2), vzipq_s8(p1, p3));
                let (lo, hi) = (vzipq_s8(a.0, c.0), vzipq_s8(a.1, c.1));
                let o = w.as_mut_ptr().add(b * 64);
                st(o, lo.0);
                st(o.add(16), lo.1);
                st(o.add(32), hi.0);
                st(o.add(48), hi.1);
                let dx = h2f(blk);
                *s.get_unchecked_mut(b * 2) = dx;
                *s.get_unchecked_mut(b * 2 + 1) = dx;
            }
        }
    }

    /// The 256 weights of a Q4_K block, 0..15 each, in their order.
    #[target_feature(enable = "neon")]
    pub unsafe fn unpack_q4_k(qs: &[u8], w: &mut [i8]) {
        assert!(qs.len() >= 128 && w.len() >= 256);
        // SAFETY: the assert keeps everything inside the slices
        unsafe {
            let m = vdupq_n_u8(15);
            for p in 0..4 {
                let (a, b) = (ld(qs.as_ptr().add(p * 32)), ld(qs.as_ptr().add(p * 32 + 16)));
                let o = w.as_mut_ptr().add(p * 64);
                st(o, vreinterpretq_s8_u8(vandq_u8(a, m)));
                st(o.add(16), vreinterpretq_s8_u8(vandq_u8(b, m)));
                st(o.add(32), vreinterpretq_s8_u8(vshrq_n_u8(a, 4)));
                st(o.add(48), vreinterpretq_s8_u8(vshrq_n_u8(b, 4)));
            }
        }
    }

    /// Unpacked Q4_K weights times the vector, summed as `dot_q4_k` does.
    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_wk(w: &[i8], s: &[f32], m: &[f32], d: &[f32], q: &[i8], ysum: &[i32]) -> f32 {
        let n = w.len() / 256;
        assert!(q.len() >= n * 256 && d.len() >= n * 8 && s.len() >= n * 8 && m.len() >= n * 8 && ysum.len() >= n * 8);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let z = vdupq_n_s32(0);
            let mut total = 0.0f32;
            for b in 0..n {
                let mut part = 0.0f32;
                for j in 0..8 {
                    let i = b * 8 + j;
                    let (x, y) = (w.as_ptr().add(i * 32), q.as_ptr().add(i * 32));
                    let p = vaddvq_s32(vdotq_s32(vdotq_s32(z, lds(x), lds(y)), lds(x.add(16)), lds(y.add(16))));
                    part += *d.get_unchecked(i) * (*s.get_unchecked(i) * p as f32 - *m.get_unchecked(i) * *ysum.get_unchecked(i) as f32);
                }
                total += part;
            }
            total
        }
    }

    /// Unpacked Q4_0 weights times the vector, summed as `dot_q4_0` does.
    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_w4(w: &[i8], s: &[f32], d: &[f32], q: &[i8]) -> f32 {
        let n = w.len() / 32;
        assert!(q.len() >= n * 32 && d.len() >= n && s.len() >= n);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let z = vdupq_n_s32(0);
            let mut acc0 = vdupq_n_f32(0.0);
            let mut acc1 = vdupq_n_f32(0.0);
            let (wp, qp) = (w.as_ptr(), q.as_ptr());
            let mut b = 0;
            while b + 1 < n {
                let (x, y) = (wp.add(b * 32), qp.add(b * 32));
                let p0 = vdotq_s32(vdotq_s32(z, lds(x), lds(y)), lds(x.add(16)), lds(y.add(16)));
                let p1 = vdotq_s32(vdotq_s32(z, lds(x.add(32)), lds(y.add(32))), lds(x.add(48)), lds(y.add(48)));
                acc0 = vmlaq_n_f32(acc0, vcvtq_f32_s32(p0), *s.get_unchecked(b) * *d.get_unchecked(b));
                acc1 = vmlaq_n_f32(acc1, vcvtq_f32_s32(p1), *s.get_unchecked(b + 1) * *d.get_unchecked(b + 1));
                b += 2;
            }
            if b < n {
                let (x, y) = (wp.add(b * 32), qp.add(b * 32));
                let p0 = vdotq_s32(vdotq_s32(z, lds(x), lds(y)), lds(x.add(16)), lds(y.add(16)));
                acc0 = vmlaq_n_f32(acc0, vcvtq_f32_s32(p0), *s.get_unchecked(b) * *d.get_unchecked(b));
            }
            vaddvq_f32(vaddq_f32(acc0, acc1))
        }
    }

    /// Unpacked Q2 weights times the vector, summed as `dot_q2` does.
    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_w2(w: &[i8], s: &[f32], d: &[f32], q: &[i8]) -> f32 {
        let n = w.len() / 64;
        assert!(q.len() >= n * 64 && d.len() >= n * 2 && s.len() >= n * 2);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let z = vdupq_n_s32(0);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..n {
                let (x, y) = (w.as_ptr().add(b * 64), q.as_ptr().add(b * 64));
                let s0 = vdotq_s32(z, lds(x), lds(y));
                let s1 = vdotq_s32(z, lds(x.add(16)), lds(y.add(16)));
                let s2 = vdotq_s32(z, lds(x.add(32)), lds(y.add(32)));
                let s3 = vdotq_s32(z, lds(x.add(48)), lds(y.add(48)));
                // each sixteen weights' sum in a lane, as dot_q2 has them
                let sums = vpaddq_s32(vpaddq_s32(s0, s1), vpaddq_s32(s2, s3));
                let dx = *s.get_unchecked(b * 2);
                let (d0, d1) = (*d.get_unchecked(b * 2) * dx, *d.get_unchecked(b * 2 + 1) * dx);
                let sc = vcombine_f32(vdup_n_f32(d0), vdup_n_f32(d1));
                acc = vmlaq_f32(acc, vcvtq_f32_s32(sums), sc);
            }
            vaddvq_f32(acc)
        }
    }

    /// Q2_0 row times the vector; SYM: the levels are 2q - 3, not q - 1.
    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_q2<const SYM: bool>(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
        let n = row.len() / 18;
        assert!(q.len() >= n * 64 && d.len() >= n * 2);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let m3 = vdupq_n_u8(3);
            let one = vdupq_n_s8(1);
            let three = vdupq_n_s8(3);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..n {
                let blk = row.as_ptr().add(b * 18);
                // bytes 0..8 hold the first 32 weights, 8..16 the next 32;
                // weight 4j+p of a half is plane p of byte j
                let x = ld(blk.add(2));
                let lev = |v: uint8x16_t| {
                    let v = vreinterpretq_s8_u8(v);
                    if SYM { vsubq_s8(vshlq_n_s8(v, 1), three) } else { vsubq_s8(v, one) }
                };
                let p0 = lev(vandq_u8(x, m3));
                let p1 = lev(vandq_u8(vshrq_n_u8(x, 2), m3));
                let p2 = lev(vandq_u8(vshrq_n_u8(x, 4), m3));
                let p3 = lev(vshrq_n_u8(x, 6));
                // y deinterleaved: lane j of vector p is y[4j + p], over both halves
                let y = vld4q_s8(q.as_ptr().add(b * 64));
                let mut s = vdotq_s32(vdupq_n_s32(0), p0, y.0);
                s = vdotq_s32(s, p1, y.1);
                s = vdotq_s32(s, p2, y.2);
                s = vdotq_s32(s, p3, y.3);
                // lanes 0, 1 belong to the first half, 2, 3 to the second
                let dx = h2f(blk);
                let (d0, d1) = (*d.get_unchecked(b * 2) * dx, *d.get_unchecked(b * 2 + 1) * dx);
                let sc = vcombine_f32(vdup_n_f32(d0), vdup_n_f32(d1));
                acc = vmlaq_f32(acc, vcvtq_f32_s32(s), sc);
            }
            vaddvq_f32(acc)
        }
    }
}
