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
}

impl Act {
    pub fn new(n: usize) -> Act {
        Act { f: vec![0.0; n], d: vec![0.0; n.div_ceil(32)], q: vec![0; n.div_ceil(32) * 32] }
    }
    /// Takes `x` and quantizes it.
    pub fn set(&mut self, x: &[f32]) {
        if self.f.len() != x.len() {
            *self = Act::new(x.len());
        }
        self.f.copy_from_slice(x);
        for (i, blk) in x.chunks(32).enumerate() {
            let amax = blk.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let d = amax / 127.0;
            let id = if d != 0.0 { 1.0 / d } else { 0.0 };
            self.d[i] = f16_to_f32(f32_to_f16(d));
            for (j, v) in blk.iter().enumerate() {
                self.q[i * 32 + j] = round(v * id) as i8;
            }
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

/// Sum of a[i] * b[i], in eight running sums (which the compiler makes
/// vector instructions of).
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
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
    unsafe { neon::dot_q2_0(row, d, q) }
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

    #[target_feature(enable = "neon,dotprod")]
    pub unsafe fn dot_q2_0(row: &[u8], d: &[f32], q: &[i8]) -> f32 {
        let n = row.len() / 18;
        assert!(q.len() >= n * 64 && d.len() >= n * 2);
        // SAFETY: the assert keeps every load inside the slices
        unsafe {
            let m3 = vdupq_n_u8(3);
            let one = vdupq_n_s8(1);
            let mut acc = vdupq_n_f32(0.0);
            for b in 0..n {
                let blk = row.as_ptr().add(b * 18);
                // bytes 0..8 hold the first 32 weights, 8..16 the next 32;
                // weight 4j+p of a half is plane p of byte j
                let x = ld(blk.add(2));
                let p0 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(x, m3)), one);
                let p1 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(vshrq_n_u8(x, 2), m3)), one);
                let p2 = vsubq_s8(vreinterpretq_s8_u8(vandq_u8(vshrq_n_u8(x, 4), m3)), one);
                let p3 = vsubq_s8(vreinterpretq_s8_u8(vshrq_n_u8(x, 6)), one);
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
