// SPDX-License-Identifier: GPL-2.0-only
//! The language model on the phone itself: Qwen4-35B-A3B, read from the
//! "userdata" partition (where `fastboot flash userdata MODEL.gguf` put
//! it) and run on all the CPU cores (crate::llm).
//!
//! Used when the "llm" setting is "phone", or when there is no network and
//! the model is there. The weights other than the hashed n-gram table
//! (about 4.8 GB) are read into the memory the heap leaves (boot::spare)
//! the first time; the table (5.8 GB) stays on the storage and its rows are
//! read as tokens need them.
//!
//! What the model has seen stays: a request that continues the previous
//! conversation only feeds what is new. The state after the system message
//! (the instructions and tools, the same for every request) is kept too.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{boot, smp, ufs};
use crate::llm::qwen4::{Model, Pool, Saved};
use crate::llm::draft::Writer;
use crate::llm::experts::Cache;
use crate::llm::sample::{Sampler, Sampling};
use crate::llm::tokenizer::Tokenizer;
use crate::llm::{chat, gguf};
use crate::rt::KCell;
use crate::{agent, console, cpu, json, kprint, net};

/// How the agent's requests get here, for the start-up line.
pub const VIA: &str = "on the phone";

/// What the model is doing right now, for the line shown while waiting
/// (empty: nothing to tell).
pub fn status() -> String {
    let (read, written) = (READ.load(Ordering::Relaxed), WRITTEN.load(Ordering::Relaxed));
    if written > 0 {
        format!("writing, {written} tokens")
    } else if read > 0 {
        format!("reading, {} of {} tokens", read >> 32, read & 0xffff_ffff)
    } else if LOADING.load(Ordering::Relaxed) {
        String::from("loading the model")
    } else {
        String::new()
    }
}

/// For `status`: (tokens read << 32 | to read), tokens written, loading.
static READ: AtomicU64 = AtomicU64::new(0);
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static LOADING: AtomicBool = AtomicBool::new(false);

/// What the model should know about this machine, added to the agent's
/// instructions.
pub fn about() -> &'static str {
    if ufs::this_phone() {
        "\n\nThis machine is a phone: a touch screen and no keyboard. Apps must be controlled with gfx.mouse() only (a finger on the screen is the left button, at x, y); never use gfx.key or tomos.getkey for controls. For example a paddle follows the finger's x. Every frame: update, gfx.clear, draw everything, gfx.flip(); keep looping forever (the system lets the user close the app)."
    } else {
        ""
    }
}

/// how much of the file is read to find the header (names, the vocabulary)
const HEAD: usize = 16 << 20;
/// the end of an answer
const IM_END: u32 = 248046;
const IM_START: u32 = 248045;
/// tokens fed at once while reading a prompt
const CHUNK: usize = 256;
/// the longest answer
const MOST_TOKENS: usize = 4096;

struct Cores;

impl Pool for Cores {
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        smp::run(n, f)
    }
}

struct Engine {
    disk: ufs::Userdata,
    model: Model<'static>,
    tok: Tokenizer,
    /// where the n-gram table's rows are in the file, and their size
    ple: (u64, usize),
    /// the tokens the model has seen
    seen: Vec<u32>,
    /// the end of the first system message, and the state after it
    saved: Option<(Vec<u32>, Saved)>,
    /// where on the partition that state is kept (behind the model), and
    /// a number that tells this model from others
    kept_at: u64,
    key: u64,
    /// whether the kept state has been looked at since the start
    looked: bool,
}

const KEPT: &[u8; 8] = b"TOMLLMS1";

/// The state after the system message that the partition keeps, if it is
/// this model's and `ids` begin with its tokens.
fn kept(e: &Engine, ids: &[u32]) -> Option<(Vec<u32>, Saved)> {
    let mut head = [0u8; 4096];
    e.disk.read(e.kept_at, &mut head).ok()?;
    let num = |at: usize| u64::from_le_bytes(core::array::from_fn(|i| head[at + i]));
    let (n, len) = (num(16) as usize, num(24) as usize);
    if &head[..8] != KEPT || num(8) != e.key || n == 0 || n > ids.len() || n > MOST_TOKENS || len > 1 << 30 {
        return None;
    }
    let mut t = vec![0u8; n * 4];
    e.disk.read(e.kept_at + 4096, &mut t).ok()?;
    let tokens: Vec<u32> = t.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if !ids.starts_with(&tokens) {
        return None;
    }
    // straight into a buffer of our own, on a cache line boundary
    let whole = len.next_multiple_of(4096);
    let mut buf = vec![0u8; whole + 64];
    let skip = (buf.as_ptr() as usize).next_multiple_of(64) - buf.as_ptr() as usize;
    let from = e.kept_at + 4096 + (n as u64 * 4).next_multiple_of(4096);
    // SAFETY: our buffer, which nothing else uses
    unsafe { e.disk.read_into(from, buf.as_mut_ptr() as usize + skip, whole, &mut |_| {}) }.ok()?;
    let saved = Saved::from_bytes(&buf[skip..skip + len])?;
    Some((tokens, saved))
}

/// Keeps the state after the system message on the partition, so that
/// the next start need not read the message again.
fn keep(e: &Engine) -> Result<(), String> {
    let Some((tokens, saved)) = &e.saved else { return Ok(()) };
    let state = saved.to_bytes();
    let mut t: Vec<u8> = tokens.iter().flat_map(|t| t.to_le_bytes()).collect();
    t.resize(t.len().next_multiple_of(4096), 0);
    let mut head = vec![0u8; 4096];
    head[8..16].copy_from_slice(&e.key.to_le_bytes());
    head[16..24].copy_from_slice(&(tokens.len() as u64).to_le_bytes());
    head[24..32].copy_from_slice(&(state.len() as u64).to_le_bytes());
    // the head without its mark first, the mark last: a write cut short leaves nothing to find
    e.disk.write(e.kept_at, &head)?;
    e.disk.write(e.kept_at + 4096, &t)?;
    let mut state = state;
    state.resize(state.len().next_multiple_of(4096), 0);
    e.disk.write(e.kept_at + 4096 + t.len() as u64, &state)?;
    head[..8].copy_from_slice(KEPT);
    e.disk.write(e.kept_at, &head)
}

/// Is there a model on the userdata partition? (Checked once.)
static FOUND: KCell<Option<bool>> = KCell::new(None);
static ENGINE: KCell<Option<Engine>> = KCell::new(None);

/// The file's first bytes, if the userdata partition holds a GGUF file.
fn head(disk: &ufs::Userdata) -> Option<Vec<u8>> {
    let mut magic = [0u8; 4];
    disk.read(0, &mut magic).ok()?;
    (&magic == b"GGUF").then_some(())?;
    // read straight into a buffer of our own, on a cache line boundary
    let mut buf = vec![0u8; HEAD + 64];
    let at = (buf.as_mut_ptr() as usize).next_multiple_of(64);
    let skip = at - buf.as_ptr() as usize;
    // SAFETY: our buffer, which nothing else uses
    unsafe { disk.read_into(0, at, HEAD, &mut |_| {}) }.ok()?;
    buf.drain(..skip);
    buf.truncate(HEAD);
    Some(buf)
}

/// True if `post` can be used even without a network card: the model is
/// on the phone.
pub fn available() -> bool {
    FOUND.with(|f| {
        *f.get_or_insert_with(|| {
            let Some(Ok(disk)) = ufs::userdata() else { return false };
            let mut magic = [0u8; 4];
            disk.read(0, &mut magic).is_ok() && &magic == b"GGUF"
        })
    })
}

/// Reads the model into memory and starts the other cores.
fn load(wait: &dyn Fn()) -> Result<Engine, String> {
    let disk = match ufs::userdata() {
        Some(r) => r?,
        None => return Err(String::from("this machine has no model of its own")),
    };
    let head = head(&disk).ok_or(String::from("no model on the userdata partition (fastboot flash userdata MODEL.gguf)"))?;
    let h = gguf::parse(&head).map_err(|e| format!("the model's header: {e}"))?;
    let ple = h.tensor("per_layer_token_embd.weight").map_or(u64::MAX, |t| t.offset);
    // the weights other than the table, placed in the spare memory: the
    // largest first, each where it fits; each is read in whole blocks, so
    // it gets the blocks around it too
    const B: u64 = 4096;
    // (file start, file end, address) of each tensor, and what is left
    // of the memory: (next address, end)
    type Laid = (Vec<(u64, u64, usize)>, Vec<(usize, usize)>);
    let lay = |with_experts: bool| -> Option<Laid> {
        let mut tensors: Vec<&gguf::Tensor> = h.tensors.iter().filter(|t| t.offset < ple && (with_experts || !t.name.contains("_exps."))).collect();
        tensors.sort_by_key(|t| core::cmp::Reverse(t.bytes()));
        let mut free: Vec<(usize, usize)> = boot::spare().to_vec();
        for f in free.iter_mut() {
            f.1 += f.0;
        }
        let mut stretches = Vec::new();
        for t in &tensors {
            let from = t.offset & !(B - 1);
            let end = (t.offset + t.bytes() as u64).next_multiple_of(B);
            let need = (end - from) as usize;
            let f = free.iter_mut().find(|f| f.1 - f.0 >= need)?;
            stretches.push((from, end, f.0));
            f.0 += need;
        }
        Some((stretches, free))
    };
    // all of it if it fits; if not, without the routed experts, which
    // are then read when a token needs them and kept in the rest
    let (whole, (mut stretches, free)) = match lay(true) {
        Some(l) => (true, l),
        None => (false, lay(false).ok_or(String::from("not enough memory for the model"))?),
    };
    // read in file order (the storage likes that better)
    stretches.sort_by_key(|s| s.0);
    let total: u64 = stretches.iter().map(|s| s.1 - s.0).sum();
    kprint!("\r\x1b[2Kreading the model ({} MiB) ...\n", total >> 20);
    let (start, mut done, mut shown) = (cpu::time_ms(), 0u64, 0u64);
    for &(from, end, at) in &stretches {
        let mut each = |n: usize| {
            let now = (done + n as u64) * 10 / total;
            if now > shown {
                shown = now;
                kprint!("  {}%\n", now * 10);
                wait();
            }
        };
        // SAFETY: spare memory, which only the model uses
        unsafe { disk.read_into(from, at, (end - from) as usize, &mut each)? };
        done += end - from;
    }
    let ms = (cpu::time_ms() - start).max(1);
    kprint!("\r\x1b[2Kread in {} s ({} MiB/s)\n", ms / 1000, total * 1000 / ms >> 20);
    let place = |t: &gguf::Tensor| -> Option<&'static [u8]> {
        let &(from, _, at) = stretches.iter().find(|s| s.0 <= t.offset && t.offset + t.bytes() as u64 <= s.1)?;
        // SAFETY: read above, and never written again
        Some(unsafe { core::slice::from_raw_parts((at + (t.offset - from) as usize) as *const u8, t.bytes()) })
    };
    let mut model = Model::with(&h, &place)?;
    if !whole {
        let mut memory: Vec<(usize, usize)> = free.iter().map(|f| (f.0, f.1 - f.0)).collect();
        // and half of the heap, which is far larger than the rest of the system needs
        let mut more: Vec<u8> = Vec::new();
        let half = boot::heap().1 / 2;
        if more.try_reserve_exact(half).is_ok() {
            memory.push((more.as_ptr() as usize, half));
            core::mem::forget(more);
        }
        let read = move |from: u64, to: *mut u8, n: usize| -> Result<(), String> {
            // SAFETY: the cache's own piece of the spare memory
            unsafe { disk.read_into(from, to as usize, n, &mut |_| {}) }
        };
        let cache = Cache::new(&h, model.cfg.n_layer, model.cfg.n_expert, &memory, B, read)?;
        kprint!("\r\x1b[2Kexperts are read when needed; {} of {} fit in memory\n", cache.places(), model.cfg.n_layer * model.cfg.n_expert);
        model.experts = Some(alloc::boxed::Box::new(cache));
    }
    let tok = Tokenizer::new(&h).map_err(String::from)?;
    let (table, row_bytes, _) = model.ple_table.ok_or("the model has no n-gram table")?;
    let cores = smp::start() + 1;
    little_cores_up();
    kprint!("\r\x1b[2Kthe model is ready ({cores} cores)\n");
    // behind the file: after the table, which is its last tensor
    let end = h.tensors.iter().map(|t| t.offset + t.bytes() as u64).max().unwrap_or(0);
    let kept_at = (end + (1 << 30)).next_multiple_of(1 << 30);
    let mut key = 0xcbf29ce484222325u64;
    for v in [end, h.data, h.tensors.len() as u64, model.cfg.n_expert as u64] {
        key = (key ^ v).wrapping_mul(0x100000001b3);
    }
    Ok(Engine { disk, model, tok, ple: (table, row_bytes), seen: Vec::new(), saved: None, kept_at, key, looked: false })
}

/// The phone starts its four little cores at 1.6 GHz: asks their clock
/// controller (EPSS, domain 0) for its fastest level, 1.8 GHz. (The big
/// cores already run at their fastest.)
fn little_cores_up() {
    const EPSS_DOMAIN0: usize = 0x17D9_1000;
    const PERF_STATE: usize = 0x320;
    let volcano = super::fdt::tree().is_some_and(|t| t.compatible("qcom,volcano-pinctrl").is_some());
    if volcano {
        // SAFETY: the clock controller's level register, found on this SoC
        unsafe { super::mmio::Registers::new(EPSS_DOMAIN0) }.write32(PERF_STATE, 11);
    }
}

/// How the last request went (for the debugger).
static LAST: KCell<String> = KCell::new(String::new());

pub fn last() -> String {
    LAST.with(|l| l.clone())
}

/// How the next token is chosen unless a request says otherwise: the
/// likeliest (this model, cut down to fit a phone, gets facts wrong when
/// it draws among the likely ones).
const DEFAULT: Sampling = Sampling::GREEDY;

/// Should this request be answered here?
fn here() -> bool {
    agent::setting("llm") == b"phone" || (!net::up() && available())
}

/// Answers a chat request with the model on the phone; None if requests go
/// elsewhere (see `here`).
pub fn post(request: &[u8], timeout_ms: u64, wait: &dyn Fn()) -> Option<Result<(i32, Vec<u8>), String>> {
    if !here() {
        return None;
    }
    Some(ask_within(request, timeout_ms, wait))
}

/// Feeds token numbers from the start (all at once, or one by one with
/// `step`) and tells the five likeliest next tokens and how long it took
/// (the debugger's way to compare with other engines).
pub fn probe(ids: &[u32], step: bool, wait: &dyn Fn()) -> Result<String, String> {
    ENGINE.with(|e| {
        if e.is_none() {
            *e = Some(load(wait)?);
        }
        let e = e.as_mut().unwrap();
        let (disk, (table, row_bytes)) = (&e.disk, e.ple);
        let mut row = |r: u64, out: &mut [u8]| {
            let _ = disk.read(table + r * row_bytes as u64, out);
        };
        e.model.reset();
        e.seen.clear();
        for p in &crate::llm::qwen4::PROF {
            p.store(0, core::sync::atomic::Ordering::Relaxed);
        }
        let t0 = cpu::time_ms();
        if step {
            for (i, &t) in ids.iter().enumerate() {
                smp::on_fast(|| e.model.step(t, &mut row, i + 1 == ids.len(), &Cores))?;
            }
        } else {
            smp::on_fast(|| e.model.feed(ids, &mut row, true, &Cores))?;
        }
        let ms = cpu::time_ms() - t0;
        let l = &e.model.logits;
        let mut idx: Vec<usize> = (0..l.len()).collect();
        idx.sort_unstable_by(|&a, &b| l[b].partial_cmp(&l[a]).unwrap_or(core::cmp::Ordering::Equal));
        let mut out = format!("{ms} ms, {} cores:", smp::cores());
        for &i in &idx[..5] {
            out.push_str(&format!(" {}:{:.3}", i, l[i]));
        }
        for (i, n) in crate::llm::qwen4::PROF_NAMES.iter().enumerate() {
            let ns = crate::llm::qwen4::PROF[i].load(core::sync::atomic::Ordering::Relaxed);
            if ns > 0 {
                out.push_str(&format!("\n  {n}: {} ms", ns / 1_000_000));
            }
        }
        Ok(out)
    })
}

/// Answers a chat request with the model on the phone, whatever the
/// settings say (the debugger's way in).
pub fn ask(request: &[u8], wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    ask_within(request, 3_600_000, wait)
}

fn ask_within(request: &[u8], timeout_ms: u64, wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    ENGINE.with(|e| {
        READ.store(0, Ordering::Relaxed);
        WRITTEN.store(0, Ordering::Relaxed);
        if e.is_none() {
            LOADING.store(true, Ordering::Relaxed);
            let loaded = load(wait);
            LOADING.store(false, Ordering::Relaxed);
            *e = Some(loaded?);
        }
        let r = answer(e.as_mut().unwrap(), request, timeout_ms, wait);
        READ.store(0, Ordering::Relaxed);
        WRITTEN.store(0, Ordering::Relaxed);
        r
    })
}

fn answer(e: &mut Engine, request: &[u8], timeout_ms: u64, wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    let req = json::parse(request).ok_or("the request is not JSON")?;
    let ids = e.tok.encode(&chat::render(&req));
    let start = cpu::time_ms();
    let (disk, (table, row_bytes)) = (&e.disk, e.ple);
    let trouble = core::cell::RefCell::new(None);
    let mut row = |r: u64, out: &mut [u8]| {
        if let Err(m) = disk.read(table + r * row_bytes as u64, out) {
            *trouble.borrow_mut() = Some(m);
        }
    };
    let pool = Cores;
    // what of the prompt the model has seen already
    if e.saved.is_none() && !e.looked {
        e.looked = true;
        let t = cpu::time_ms();
        e.saved = kept(e, &ids);
        if let Some((p, _)) = &e.saved {
            kprint!("\r\x1b[2K(the first {} tokens were read before: {} ms)\n", p.len(), cpu::time_ms() - t);
        }
    }
    if e.seen.is_empty() || !ids.starts_with(&e.seen) {
        match &e.saved {
            Some((p, s)) if ids.starts_with(p) => {
                e.model.restore(s);
                e.seen = p.clone();
            }
            _ => {
                e.model.reset();
                e.seen.clear();
                e.saved = None;
            }
        }
    }
    // the end of the first system message, to keep the state after it
    // (the first turn that is not a system message: the template puts the
    // tools in a system message of their own before the request's)
    let system_end = (2..ids.len().saturating_sub(1))
        .find(|&i| ids[0] == IM_START && ids[i] == IM_START && ids[i + 1] != ids[1])
        .filter(|&i| i > 2);
    let new = ids.len() - e.seen.len();
    if new > 64 {
        kprint!("\r\x1b[2Kreading {new} tokens ...\n");
    }
    let mut at = e.seen.len();
    while at < ids.len() {
        let mut end = (at + CHUNK).min(ids.len());
        if let Some(s) = system_end.filter(|&s| e.saved.is_none() && at < s && s < end) {
            end = s;
        }
        let last = end == ids.len();
        READ.store(((at as u64) << 32) | ids.len() as u64, Ordering::Relaxed);
        smp::on_fast_while(|| e.model.feed(&ids[at..end], &mut row, last, &pool), wait)?;
        e.seen.extend_from_slice(&ids[at..end]);
        at = end;
        if e.saved.is_none() && Some(at) == system_end {
            e.saved = Some((e.seen.clone(), e.model.save()));
            if let Err(m) = keep(e) {
                kprint!("\r\x1b[2K(could not keep the state: {m})\n");
            }
        }
        if let Some(m) = trouble.borrow_mut().take() {
            e.model.reset();
            e.seen.clear();
            return Err(format!("reading the model: {m}"));
        }
        wait();
        if console::break_pending() {
            e.model.reset();
            e.seen.clear();
            return Err(String::from("interrupted"));
        }
    }
    let prompt_ms = cpu::time_ms() - start;
    // greedy: the likeliest token each time
    let most = match req.get("max_tokens") {
        Some(json::Json::Num(n)) => (*n as usize).clamp(1, MOST_TOKENS),
        _ => MOST_TOKENS,
    };
    let mut out = Vec::new();
    let t0 = cpu::time_ms();
    // as the request says, or as suits this model (which repeats itself
    // when it always takes the likeliest token)
    let number = |name: &str, or: f32| match req.get(name) {
        Some(json::Json::Num(n)) => *n as f32,
        _ => or,
    };
    let how = Sampling {
        temperature: number("temperature", DEFAULT.temperature),
        top_k: number("top_k", DEFAULT.top_k as f32) as usize,
        top_p: number("top_p", DEFAULT.top_p),
        presence: number("presence_penalty", DEFAULT.presence),
        repeat: number("repeat_penalty", DEFAULT.repeat),
        window: DEFAULT.window,
    };
    let mut sampler = Sampler::new(how, cpu::entropy());
    for p in &crate::llm::qwen4::PROF {
        p.store(0, core::sync::atomic::Ordering::Relaxed);
    }
    // guesses at what comes next are checked several at a time, unless
    // the request says "draft": false
    let guessing = !matches!(req.get("draft"), Some(json::Json::Bool(false)));
    let mut writer = Writer::new();
    let stop = |t: u32| t == IM_END || t == e.tok.eos;
    let mut next = sampler.next(&e.model.logits, &out);
    while !stop(next) && out.len() < most {
        let room = most - out.len();
        let (model, seen) = (&mut e.model, &mut e.seen);
        WRITTEN.store(out.len() as u64 + 1, Ordering::Relaxed);
        next = smp::on_fast_while(|| {
            if guessing {
                writer.step(model, &mut sampler, seen, &mut out, next, room, &stop, &mut row, &pool)
            } else {
                seen.push(next);
                out.push(next);
                model.step(next, &mut row, true, &pool)?;
                Ok(sampler.next(&model.logits, &out))
            }
        }, wait)?;
        if let Some(m) = trouble.borrow_mut().take() {
            e.model.reset();
            e.seen.clear();
            return Err(format!("reading the model: {m}"));
        }
        wait();
        if console::break_pending() {
            return Err(String::from("interrupted"));
        }
        if cpu::time_ms() - start > timeout_ms {
            return Err(String::from("the model did not finish in time"));
        }
    }
    let gen_ms = (cpu::time_ms() - t0).max(1);
    kprint!(
        "\r\x1b[2K({new} tokens read in {} s, {} written at {}.{} per second)\n",
        prompt_ms / 1000,
        out.len(),
        out.len() as u64 * 1000 / gen_ms,
        out.len() as u64 * 10000 / gen_ms % 10
    );
    if writer.guessed > 0 {
        kprint!("({} of {} guessed tokens were right)\n", writer.right, writer.guessed);
    }
    LAST.with(|l| {
        *l = format!("{new} tokens read in {prompt_ms} ms, {} written in {gen_ms} ms, {} of {} guesses right\n", out.len(), writer.right, writer.guessed);
        if let Some(x) = &e.model.experts {
            let (hit, miss) = x.counts();
            *l += &format!("experts: {hit} in memory, {miss} read\n");
        }
        // where the time of writing went
        for (i, name) in crate::llm::qwen4::PROF_NAMES.iter().enumerate() {
            let ns = crate::llm::qwen4::PROF[i].load(core::sync::atomic::Ordering::Relaxed);
            if ns >= 1_000_000 {
                l.push_str(&format!("  {name}: {} ms\n", ns / 1_000_000));
            }
        }
    });
    Ok((200, chat::reply(&e.tok.decode(&out), &req)))
}
