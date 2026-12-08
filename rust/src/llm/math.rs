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

pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + expf(-x))
}

pub fn silu(x: f32) -> f32 {
    x / (1.0 + expf(-x))
}

/// log(1 + e^x), as ggml_softplus (which passes large x through)
pub fn softplus(x: f32) -> f32 {
    if x > 20.0 { x } else { logf(1.0 + expf(x)) }
}

/// x / sqrt(mean(x^2) + eps), times `w` if given
pub fn rms_norm(x: &mut [f32], w: Option<&[f32]>, eps: f32) {
    let mut ss = 0.0f32;
    for v in x.iter() {
        ss += v * v;
    }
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
        *v = expf(*v - m);
        s += *v;
    }
    for v in x.iter_mut() {
        *v /= s;
    }
}
