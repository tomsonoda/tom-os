// SPDX-License-Identifier: GPL-2.0-only
//! A way for the computer at the other end of the phone's USB cable to read
//! and write memory and to call the firmware, for writing drivers: trying
//! something out takes no new kernel then (tools/phone_debug.py). Whoever
//! is at the other end can do anything with it, so it is off unless the
//! kernel's command line says debug=1, and it answers on the USB cable only.
//!
//! A request: "TDBG", a number (4 bytes), what to do (4 bytes), an address
//! (8 bytes), a length (4 bytes), the width of an access (4 bytes), data.
//! The answer: "TDBG", the number, 0 or why not (4 bytes), data. All
//! little-endian.

use alloc::vec::Vec;
use core::arch::asm;

use super::{qcom, wifi};
use crate::rt::KCell;

pub const PORT: u16 = 5577;
const MAGIC: &[u8] = b"TDBG";
const MAX: usize = 1400;

/// The last firmware call, answered again if asked again: the answer may
/// have been lost, and the call must not be made twice.
static LAST_CALL: KCell<(u32, Vec<u8>)> = KCell::new((0, Vec::new()));
/// a long request for the language model (ops 24 to 26), and its answer
static LONG: KCell<(Vec<u8>, Vec<u8>)> = KCell::new((Vec::new(), Vec::new()));

fn enabled() -> bool {
    crate::mem::arg("debug").is_some_and(|v| v.starts_with('1'))
}

/// Calls the firmware, with the arguments in x0 to x7; returns x0 to x3.
pub fn firmware(args: [u64; 8]) -> [u64; 4] {
    let mut r = args;
    let mut x6 = args[6];
    loop {
        let (r0, r1, r2, r3, r6);
        // SAFETY: the caller answers for what the call does
        unsafe {
            asm!("smc #0",
                inout("x0") r[0] => r0, inout("x1") args[1] => r1, inout("x2") args[2] => r2, inout("x3") args[3] => r3,
                inout("x4") args[4] => _, inout("x5") args[5] => _, inout("x6") x6 => r6, inout("x7") args[7] => _,
                out("x8") _, out("x9") _, out("x10") _, out("x11") _, out("x12") _, out("x13") _, out("x14") _,
                out("x15") _, out("x16") _, out("x17") _, options(nostack));
        }
        // 1: interrupted, to be called again to go on (Qualcomm's)
        if r0 == 1u64 {
            r[0] = 1;
            x6 = r6;
            continue;
        }
        return [r0, r1, r2, r3];
    }
}

fn act(what: u32, address: usize, len: usize, width: usize, data: &[u8]) -> Result<Vec<u8>, u32> {
    let aligned = matches!(width, 1 | 2 | 4 | 8) && address % width == 0;
    let mut out = Vec::new();
    match what {
        // read
        1 if aligned && len <= MAX && len % width == 0 => {
            for at in (address..address + len).step_by(width) {
                // SAFETY: the other end answers for the address
                unsafe {
                    match width {
                        1 => out.push((at as *const u8).read_volatile()),
                        2 => out.extend((at as *const u16).read_volatile().to_le_bytes()),
                        4 => out.extend((at as *const u32).read_volatile().to_le_bytes()),
                        _ => out.extend((at as *const u64).read_volatile().to_le_bytes()),
                    }
                }
            }
        }
        // write
        2 if aligned && data.len() % width == 0 => {
            for (i, b) in data.chunks_exact(width).enumerate() {
                let at = address + i * width;
                let value = b.iter().rev().fold(0u64, |v, &b| v << 8 | b as u64);
                // SAFETY: as above
                unsafe {
                    match width {
                        1 => (at as *mut u8).write_volatile(value as u8),
                        2 => (at as *mut u16).write_volatile(value as u16),
                        4 => (at as *mut u32).write_volatile(value as u32),
                        _ => (at as *mut u64).write_volatile(value),
                    }
                }
            }
            // SAFETY: waits for the above
            unsafe { asm!("dsb sy", options(nostack, preserves_flags)) };
        }
        // call the firmware
        3 if data.len() == 64 => {
            let args = core::array::from_fn(|i| u64::from_le_bytes(core::array::from_fn(|j| data[8 * i + j])));
            firmware(args).iter().for_each(|r| out.extend(r.to_le_bytes()));
        }
        // write back and drop caches
        4 if len <= 64 << 20 => qcom::flush(address, len),
        // zeroes
        5 if address % 8 == 0 && len % 8 == 0 && len <= 4 << 20 => {
            for at in (address..address + len).step_by(8) {
                // SAFETY: as above
                unsafe { (at as *mut u64).write_volatile(0) };
            }
        }
        // a supply's or a bus's register at the power controller, by name
        6 => out.extend(qcom::supply(data).unwrap_or(0).to_le_bytes()),
        // a request to the power controller
        7 => {
            let ok = qcom::power_request(address as u32, len as u32);
            out.push(ok as u8);
        }
        // memory for tries: where it is
        8 => {
            let at = qcom::low_memory(0x8_0000, 0x10_0000).unwrap_or(0);
            out.extend((at as u64).to_le_bytes());
        }
        // text for the shell
        9 => crate::console::type_text(data),
        // what the sound driver has done
        28 => out.extend(super::audio::log().into_bytes()),
        // what the Wi-Fi driver has done
        10 => out.extend(wifi::log().into_bytes()),
        // the key of a Wi-Fi network, and its name
        11 if data.len() > 32 => {
            let key = core::array::from_fn(|i| data[i]);
            wifi::know(&data[32..], key);
        }
        // where the device tree is, and how long (to read it with 1)
        12 => {
            let (at, len) = super::fdt::tree().map_or((0, 0), |t| t.extent());
            out.extend((at as u64).to_le_bytes());
            out.extend((len as u64).to_le_bytes());
        }
        // the memory: heap and spare pieces; the userdata partition
        13 => {
            use core::fmt::Write;
            let mut t = alloc::string::String::new();
            let (h, hl) = super::boot::heap();
            let _ = writeln!(t, "heap {h:#x} {} MiB", hl >> 20);
            for &(a, l) in super::boot::spare() {
                let _ = writeln!(t, "spare {a:#x} {} MiB", l >> 20);
            }
            match super::ufs::userdata() {
                Some(Ok(u)) => {
                    let mut m = [0u8; 4];
                    let r = u.read(0, &mut m);
                    let _ = writeln!(t, "userdata {} MiB, starts {:x?} {:?}", u.len() >> 20, m, r.err());
                }
                Some(Err(e)) => {
                    let _ = writeln!(t, "userdata: {e}");
                }
                None => t.push_str("userdata: none\n"),
            }
            out.extend(t.into_bytes());
        }
        // what `len` bytes of userdata at `address` are: the SHA-256 of the
        // SHA-256s of its pieces of 4 MiB (nothing is written)
        29 => {
            // (never beside the model: it reads the same storage, and a
            // read of ours in its way would be an error for it)
            if super::llm::busy() {
                out.extend(b"the model is busy");
                return Ok(out);
            }
            let Some(Ok(u)) = super::ufs::userdata() else { return Err(2) };
            if address % 4096 != 0 || address as u64 + len as u64 > u.len() {
                return Err(1);
            }
            let mut piece = alloc::vec![0u8; 4 << 20];
            let mut sums = Vec::new();
            let mut done = 0;
            while done < len {
                let n = (len - done).min(piece.len());
                // (whole blocks are read; what is beyond `len` is not counted)
                let whole = n.next_multiple_of(4096);
                if let Err(e) = u.read((address + done) as u64, &mut piece[..whole]) {
                    out.extend(e.into_bytes());
                    return Ok(out);
                }
                sums.extend(crate::sha256::sha256(&piece[..n]));
                done += n;
            }
            out.extend(crate::sha256::sha256(&sums));
        }
        // read `len` bytes of userdata into the largest spare piece: ms
        14 => {
            let (Some(&(to, size)), Some(Ok(u))) = (super::boot::spare().first(), super::ufs::userdata()) else { return Err(2) };
            let len = len.min(size) & !4095;
            let t0 = crate::cpu::time_ms();
            // SAFETY: spare memory, unused while nothing has loaded a model
            let r = unsafe { u.read_into(0, to, len, &mut |_| {}) };
            out.extend((crate::cpu::time_ms() - t0).to_le_bytes());
            out.extend(r.err().unwrap_or_default().into_bytes());
        }
        // start the other cores, and have each say who it is
        15 => {
            let n = super::smp::start();
            let seen = core::sync::atomic::AtomicUsize::new(0);
            super::smp::run(64, &|_| {
                let id: u64;
                // SAFETY: reads this core's number
                unsafe { asm!("mrs {}, mpidr_el1", out(reg) id) };
                seen.fetch_or(1 << ((id >> 8) & 0xF), core::sync::atomic::Ordering::Relaxed);
            });
            out.extend((n as u64).to_le_bytes());
            out.extend((seen.into_inner() as u64).to_le_bytes());
        }
        // a chat request to the model on the phone: its answer (the
        // status, then the body)
        16 => match super::llm::ask(data, &|| {}) {
            Ok((status, body)) => {
                out.extend((status as u32).to_le_bytes());
                out.extend(body);
            }
            Err(e) => {
                out.extend(0u32.to_le_bytes());
                out.extend(e.into_bytes());
            }
        },
        // token numbers (comma-separated; len 1: one by one): the five
        // likeliest next tokens
        17 => {
            let ids: Vec<u32> = data.split(|&b| b == b',').filter_map(|t| core::str::from_utf8(t).ok()?.trim().parse().ok()).collect();
            let r = super::llm::probe(&ids, len == 1, &|| {});
            out.extend(r.unwrap_or_else(|e| e).into_bytes());
        }
        // timings: memory read by one core and by all, the pool's cost, a
        // small read of userdata
        18 => {
            use core::fmt::Write;
            let mut t = alloc::string::String::new();
            let Some(&(base, size)) = super::boot::spare().first() else { return Err(2) };
            let len = size.min(512 << 20);
            let sum = |a: usize, n: usize| -> u64 {
                let mut s = 0u64;
                let mut p = a;
                while p < a + n {
                    // SAFETY: mapped spare memory
                    unsafe { s = s.wrapping_add((p as *const u64).read_volatile()) };
                    p += 64;
                }
                s
            };
            let t0 = crate::cpu::time_ms();
            let s1 = sum(base, len);
            let ms = (crate::cpu::time_ms() - t0).max(1);
            let _ = writeln!(t, "one core: {} MiB in {ms} ms = {} MiB/s ({s1:x})", len >> 20, (len >> 20) as u64 * 1000 / ms);
            let parts = 64;
            let t0 = crate::cpu::time_ms();
            super::smp::run(parts, &|i| {
                core::hint::black_box(sum(base + i * len / parts, len / parts));
            });
            let ms = (crate::cpu::time_ms() - t0).max(1);
            let _ = writeln!(t, "{} cores: {} MiB in {ms} ms = {} MiB/s", super::smp::cores(), len >> 20, (len >> 20) as u64 * 1000 / ms);
            let t0 = crate::cpu::time_ms();
            for _ in 0..1000 {
                super::smp::run(16, &|_| {});
            }
            let _ = writeln!(t, "1000 empty runs: {} ms", crate::cpu::time_ms() - t0);
            if let Some(Ok(u)) = super::ufs::userdata() {
                let mut b = [0u8; 36];
                let t0 = crate::cpu::time_ms();
                for i in 0..100u64 {
                    let _ = u.read(6_000_000_000 + i * 7_777_777, &mut b);
                }
                let _ = writeln!(t, "100 small reads: {} ms", crate::cpu::time_ms() - t0);
            }
            out.extend(t.into_bytes());
        }
        // the same loop on every core: (core, microseconds) for each job
        19 => {
            use core::fmt::Write;
            use core::sync::atomic::{AtomicU64, Ordering};
            let rec: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
            super::smp::run(32, &|i| {
                let id: u64;
                let (t0, t1, f): (u64, u64, u64);
                // SAFETY: reads registers
                unsafe {
                    asm!("mrs {}, mpidr_el1", out(reg) id);
                    asm!("isb", "mrs {}, cntvct_el0", out(reg) t0);
                }
                let mut x = 1u64;
                for k in 0..20_000_000u64 {
                    x = core::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(k));
                }
                unsafe {
                    asm!("isb", "mrs {}, cntvct_el0", out(reg) t1);
                    asm!("mrs {}, cntfrq_el0", out(reg) f);
                }
                let us = (t1 - t0) * 1_000_000 / f.max(1);
                rec[i].store((id >> 8 & 0xF) << 32 | us, Ordering::Relaxed);
            });
            let mut t = alloc::string::String::new();
            for r in &rec {
                let v = r.load(Ordering::Relaxed);
                let _ = write!(t, "{}:{} ", v >> 32, v & 0xFFFF_FFFF);
            }
            out.extend(t.into_bytes());
        }
        // each core's clock, from its cycle counter over 20 ms: (core, MHz)
        20 => {
            use core::fmt::Write;
            use core::sync::atomic::{AtomicU64, Ordering};
            let rec: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
            super::smp::run(32, &|i| {
                let (id, f, c0, c1, t0, t1): (u64, u64, u64, u64, u64, u64);
                // SAFETY: the cycle counter of this core (PMU), and the timer
                unsafe {
                    asm!("mrs {}, mpidr_el1", out(reg) id);
                    asm!("mrs {}, cntfrq_el0", out(reg) f);
                    asm!("msr pmcr_el0, {}", in(reg) 1u64 | 1 << 2);
                    asm!("msr pmcntenset_el0, {}", in(reg) 1u64 << 31);
                    asm!("msr pmccfiltr_el0, xzr");
                    asm!("isb", "mrs {}, cntvct_el0", "mrs {}, pmccntr_el0", out(reg) t0, out(reg) c0);
                    let mut t = t0;
                    while t - t0 < f / 50 {
                        asm!("isb", "mrs {}, cntvct_el0", out(reg) t);
                    }
                    asm!("isb", "mrs {}, cntvct_el0", "mrs {}, pmccntr_el0", out(reg) t1, out(reg) c1);
                }
                let mhz = (c1 - c0) * f / (t1 - t0) / 1_000_000;
                rec[i].store((id >> 8 & 0xF) << 32 | mhz, Ordering::Relaxed);
            });
            let mut t = alloc::string::String::new();
            for r in &rec {
                let v = r.load(Ordering::Relaxed);
                let _ = write!(t, "{}:{} ", v >> 32, v & 0xFFFF_FFFF);
            }
            out.extend(t.into_bytes());
        }
        // the Q4_0 and Q2_0 dot products over 32 MiB of spare memory taken as
        // rows of 2048: on this core, on the fast core, on all
        21 => {
            use crate::llm::gguf::Kind;
            use crate::llm::quant::{Act, dot};
            use core::fmt::Write;
            let Some(&(base, _)) = super::boot::spare().first() else { return Err(2) };
            let mut x = Act::new(2048);
            let v: Vec<f32> = (0..2048).map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0).collect();
            x.set(&v);
            let mut t = alloc::string::String::new();
            for (kind, rb) in [(Kind::Q4_0, 2048 / 32 * 18), (Kind::Q2_0, 2048 / 64 * 18)] {
                let rows = (32 << 20) / rb;
                // SAFETY: spare memory (whatever it holds)
                let data = unsafe { core::slice::from_raw_parts(base as *const u8, rows * rb) };
                let one = || {
                    let t0 = crate::cpu::time_ms();
                    let mut s = 0.0f32;
                    for r in 0..rows {
                        s += dot(kind, &data[r * rb..(r + 1) * rb], &x);
                    }
                    (crate::cpu::time_ms() - t0, s)
                };
                let (ms0, s0) = one();
                let (ms1, s1) = super::smp::on_fast(one);
                let t0 = crate::cpu::time_ms();
                super::smp::run(rows / 256, &|j| {
                    let mut s = 0.0f32;
                    for r in j * 256..(j + 1) * 256 {
                        s += dot(kind, &data[r * rb..(r + 1) * rb], &x);
                    }
                    core::hint::black_box(s);
                });
                let ms2 = crate::cpu::time_ms() - t0;
                let gmac = |ms: u64| (rows * 2048) as u64 / ms.max(1) / 1000;
                let _ = writeln!(t, "{kind:?}: {rows} rows; this core {ms0} ms ({} M/s), fast core {ms1} ms ({} M/s), all {ms2} ms ({} M/s) [{s0} {s1}]", gmac(ms0), gmac(ms1), gmac(ms2));
            }
            out.extend(t.into_bytes());
        }
        // memory read with ld1 of 64 bytes: `len` jobs at once, each 64 MiB:
        // (core, MiB/s) of each, and the total
        22 => {
            use core::fmt::Write;
            use core::sync::atomic::{AtomicU64, Ordering};
            let Some(&(base, size)) = super::boot::spare().first() else { return Err(2) };
            let jobs = len.clamp(1, 16);
            let each = (size / jobs).min(64 << 20) & !63;
            let rec: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
            let t0 = crate::cpu::time_ms();
            super::smp::run(jobs, &|i| {
                let (id, f, a, b): (u64, u64, u64, u64);
                let start = base + i * each;
                // SAFETY: reads mapped spare memory
                unsafe {
                    asm!("mrs {}, mpidr_el1", out(reg) id);
                    asm!("mrs {}, cntfrq_el0", out(reg) f);
                    asm!("isb", "mrs {}, cntvct_el0", out(reg) a);
                    let mut p = start;
                    while p < start + each {
                        asm!("ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p}]", p = in(reg) p, out("v0") _, out("v1") _, out("v2") _, out("v3") _, options(readonly, nostack));
                        p += 64;
                    }
                    asm!("isb", "mrs {}, cntvct_el0", out(reg) b);
                }
                let mibs = (each as u64 >> 20) * f / (b - a).max(1);
                rec[i].store((id >> 8 & 0xF) << 32 | mibs, Ordering::Relaxed);
            });
            let ms = (crate::cpu::time_ms() - t0).max(1);
            let mut t = alloc::string::String::new();
            for r in &rec[..jobs] {
                let v = r.load(Ordering::Relaxed);
                let _ = write!(t, "{}:{} ", v >> 32, v & 0xFFFF_FFFF);
            }
            let _ = write!(t, "total {} MiB/s", (jobs * each) as u64 / ms * 1000 >> 20);
            out.extend(t.into_bytes());
        }
        // read bandwidth over a working set: `address` KiB for each of `len`
        // jobs, read over and over (256 MiB each): MiB/s in all
        23 => {
            let Some(&(base, size)) = super::boot::spare().first() else { return Err(2) };
            let jobs = len.clamp(1, 16);
            let set = ((address as usize) << 10).clamp(4096, size / jobs) & !63;
            let rounds = ((256usize << 20) / set).max(1);
            let t0 = crate::cpu::time_us();
            super::smp::run(jobs, &|i| {
                let start = base + i * set;
                for _ in 0..rounds {
                    let mut p = start;
                    while p < start + set {
                        // SAFETY: reads mapped spare memory (prefetches may
                        // run past it, harmlessly)
                        unsafe {
                            match width {
                                1 => asm!("ldnp q0, q1, [{p}]", "ldnp q2, q3, [{p}, #32]", "ldnp q0, q1, [{p}, #64]", "ldnp q2, q3, [{p}, #96]", p = in(reg) p, out("v0") _, out("v1") _, out("v2") _, out("v3") _, options(readonly, nostack)),
                                2 => asm!("prfm pldl1strm, [{p}, #1024]", "prfm pldl1strm, [{p}, #1088]", "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p}]", "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p2}]", p = in(reg) p, p2 = in(reg) p + 64, out("v0") _, out("v1") _, out("v2") _, out("v3") _, options(readonly, nostack)),
                                3 => asm!("prfm pldl2keep, [{p}, #4096]", "prfm pldl2keep, [{p}, #4160]", "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p}]", "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p2}]", p = in(reg) p, p2 = in(reg) p + 64, out("v0") _, out("v1") _, out("v2") _, out("v3") _, options(readonly, nostack)),
                                _ => asm!("ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p}]", "ld1 {{v0.16b, v1.16b, v2.16b, v3.16b}}, [{p2}]", p = in(reg) p, p2 = in(reg) p + 64, out("v0") _, out("v1") _, out("v2") _, out("v3") _, options(readonly, nostack)),
                            }
                        }
                        p += 128;
                    }
                }
            });
            let us = (crate::cpu::time_us() - t0).max(1);
            let mibs = (jobs * set * rounds) as u64 / us * 1_000_000 >> 20;
            out.extend(alloc::format!("{jobs} x {} KiB: {mibs} MiB/s", set >> 10).into_bytes());
        }
        // a request too long for one message: its bytes from `address` on
        // (address 0 starts it anew)
        24 => LONG.with(|l| {
            if address == 0 {
                l.0.clear();
            }
            if address == l.0.len() {
                l.0.extend_from_slice(data);
            }
            out.extend((l.0.len() as u32).to_le_bytes());
        }),
        // asks the language model with that request; the answer is kept:
        // its status and length
        25 => {
            let request = LONG.with(|l| l.0.clone());
            let (status, body) = match super::llm::ask(&request, &|| {}) {
                Ok(r) => r,
                Err(e) => (0, e.into_bytes()),
            };
            out.extend((status as u32).to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            LONG.with(|l| l.1 = body);
        }
        // `len` bytes of the answer from `address` on
        26 => LONG.with(|l| {
            let from = address.min(l.1.len());
            out.extend_from_slice(&l.1[from..(from + len.min(MAX)).min(l.1.len())]);
        }),
        // how the language model's last request went
        27 => {
            // (first, whether it is at work now: the figures below are of
            // the answer before)
            out.extend(if super::llm::busy() { &b"now: answering\n"[..] } else { &b"now: idle\n"[..] });
            out.extend(super::llm::last().into_bytes());
        }
        // the agent's last calls of tools and what they answered
        // (from byte `address` on, as much as one answer holds)
        30 => {
            let t = crate::agent::traced().into_bytes();
            let from = address.min(t.len());
            out.extend(&t[from..t.len().min(from + 1024)]);
        }
        _ => return Err(1),
    }
    Ok(out)
}

/// Handles a request; returns the answer, if it was one.
pub fn request(p: &[u8]) -> Option<Vec<u8>> {
    if p.len() < 28 || &p[..4] != MAGIC || !enabled() {
        return None;
    }
    let word = |at: usize| u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
    let (number, what) = (word(4), word(8));
    let address = word(12) as usize | (word(16) as usize) << 32;
    if what == 3 {
        let again = LAST_CALL.with(|c| (c.0 == number).then(|| c.1.clone()));
        if again.is_some() {
            return again;
        }
    }
    let result = act(what, address, word(20) as usize, word(24) as usize, &p[28..]);
    let mut answer = MAGIC.to_vec();
    answer.extend(number.to_le_bytes());
    answer.extend(result.as_ref().err().unwrap_or(&0).to_le_bytes());
    answer.extend(result.unwrap_or_default());
    if what == 3 {
        LAST_CALL.with(|c| *c = (number, answer.clone()));
    }
    Some(answer)
}
