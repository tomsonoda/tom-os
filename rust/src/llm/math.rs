// SPDX-License-Identifier: GPL-2.0-only
//! The few float functions the model needs: from libm in the kernel, from
//! std when the engine is tried on the computer it is built on.
#![allow(unexpected_cfgs)]

#[cfg(any(not(host), host_libm))]
pub use libm::{cosf, expf, logf, powf, sinf, sqrtf};

#[cfg(all(host, not(host_libm)))]
pub fn expf(x: f32) -> f32 {
    x.exp()
}
#[cfg(all(host, not(host_libm)))]
pub fn sqrtf(x: f32) -> f32 {
    x.sqrt()
}
#[cfg(all(host, not(host_libm)))]
pub fn powf(x: f32, y: f32) -> f32 {
    x.powf(y)
}
#[cfg(all(host, not(host_libm)))]
pub fn sinf(x: f32) -> f32 {
    x.sin()
}
#[cfg(all(host, not(host_libm)))]
pub fn cosf(x: f32) -> f32 {
    x.cos()
}
#[cfg(all(host, not(host_libm)))]
pub fn logf(x: f32) -> f32 {
    x.ln()
}

/// e^x without a library call (libm's is slow in the kernel): 2^n times a
/// polynomial for e^r, |r| <= ln 2 / 2 (Cephes' coefficients); within about
/// two units in the last place.
#[inline]
pub fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0);
    // round to nearest, without a library call
    const MAGIC: f32 = 12_582_912.0; // 1.5 * 2^23
    let n = (x * core::f32::consts::LOG2_E + MAGIC) - MAGIC;
    let r = x - n * 0.693_359_4 + n * 2.121_944_4e-4;
    let mut p = 1.987_569_1e-4f32;
    p = p * r + 1.398_199_9e-3;
    p = p * r + 8.333_452e-3;
    p = p * r + 4.166_579_6e-2;
    p = p * r + 1.666_666_5e-1;
    p = p * r + 5.000_000_1e-1;
    let e = p * r * r + r + 1.0;
    e * f32::from_bits(((n as i32 + 127) as u32) << 23)
}

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + exp(-x))
}

pub fn silu(x: f32) -> f32 {
    x / (1.0 + exp(-x))
}

/// log(1 + e^x), as ggml_softplus (which passes large x through)
pub fn softplus(x: f32) -> f32 {
    if x > 20.0 { x } else { logf(1.0 + expf(x)) }
}

/// x / sqrt(mean(x^2) + eps), times `w` if given
pub fn rms_norm(x: &mut [f32], w: Option<&[f32]>, eps: f32) {
    let ss = super::quant::dot_f32(x, x);
    let k = 1.0 / sqrtf(ss / x.len() as f32 + eps);
    match w {
        Some(w) => x.iter_mut().zip(w).for_each(|(v, w)| *v *= k * w),
        None => x.iter_mut().for_each(|v| *v *= k),
    }
}

pub fn softmax(x: &mut [f32]) {
    let m = x.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
    let mut s = 0.0;
    for v in x.iter_mut() {
        *v = exp(*v - m);
        s += *v;
    }
    for v in x.iter_mut() {
        *v /= s;
    }
}
