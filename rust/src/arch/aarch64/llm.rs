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
use crate::llm::qwen4::{Mark, Model, Pool, Saved};
use crate::llm::draft::Writer;
use crate::llm::experts::Cache;
use crate::llm::sample::{Sampler, Sampling};
use crate::llm::tokenizer::Tokenizer;
use crate::llm::{chat, gguf, kept};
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

/// Whether this machine has only a touch screen, no keyboard (a game
/// that reads keys cannot be played on it).
pub fn touch_only() -> bool {
    ufs::this_phone()
}

/// What the model should know about this machine, added to the agent's
/// instructions.
pub fn about() -> &'static str {
    // (tests/host/llm_run.rs reads the same file to make the kept state ahead)
    const PHONE: &str = concat!("\n\n", include_str!("../../prompts/phone.txt"));
    if ufs::this_phone() {
        PHONE
    } else {
        ""
    }
}

/// how much of the file is read to find the header (names, the vocabulary)
const HEAD: usize = 16 << 20;
/// the end of an answer
const IM_END: u32 = 248046;
/// tokens fed at once while reading a prompt
const CHUNK: usize = 256;
/// The longest a part of the work may take (a piece of the prompt, a
/// token or a few written) before the model is given up on: in the same
/// machine it can be seen working, so an answer that goes on is not cut
/// off however long it is (30 minutes in all cut off a long program).
const QUIET_MS: u64 = 300_000;
/// the longest answer
const MOST_TOKENS: usize = 16384;
/// the longest conversation, where the memory allows (about 840 MiB of
/// it, outside the heap; 102400 tokens, 2.7 GB, left the experts five
/// eighths of the heap and tom-os fell while an app was written)
const CONTEXT: usize = 32_768;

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
    /// how many tokens a conversation may have: memory for that is taken
    limit: usize,
    /// where on the partition that state is kept (behind the model), and
    /// a number that tells this model from others
    kept_at: u64,
    key: u64,
    /// whether the kept state has been looked at since the start
    looked: bool,
    /// the start of the last message of the last prompt, and the state
    /// there: a prompt that goes on from there but not from all that was
    /// seen after it is read from there, not from the system message
    mark: Option<(Vec<u32>, Mark)>,
}

const KEPT: &[u8; 8] = kept::MAGIC;

/// The state after the system message that the partition keeps, if it is
/// this model's and `ids` begin with its tokens.
fn kept(e: &Engine, ids: Option<&[u32]>) -> Option<(Vec<u32>, Saved)> {
    let mut head = [0u8; 4096];
    e.disk.read(e.kept_at, &mut head).ok()?;
    let num = |at: usize| u64::from_le_bytes(core::array::from_fn(|i| head[at + i]));
    let (n, len) = (num(16) as usize, num(24) as usize);
    if &head[..8] != KEPT || num(8) != e.key || n == 0 || ids.is_some_and(|i| n > i.len()) || n > MOST_TOKENS || len > 1 << 30 {
        return None;
    }
    let mut t = vec![0u8; n * 4];
    e.disk.read(e.kept_at + 4096, &mut t).ok()?;
    let tokens: Vec<u32> = t.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    if ids.is_some_and(|i| !i.starts_with(&tokens)) {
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
    let t = kept::tokens(tokens);
    // the head without its mark first, the mark last: a write cut short leaves nothing to find
    e.disk.write(e.kept_at, &kept::head(false, e.key, tokens.len(), saved.len()))?;
    e.disk.write(e.kept_at + 4096, &t)?;
    // the state, a few MiB at a time: it is too large for a second copy
    const AT_ONCE: usize = 4 << 20;
    let mut buf: Vec<u8> = Vec::new();
    buf.try_reserve_exact(AT_ONCE).map_err(|_| String::from("not enough memory"))?;
    let mut at = e.kept_at + 4096 + t.len() as u64;
    saved.pieces(&mut |mut piece| {
        while !piece.is_empty() {
            let n = piece.len().min(AT_ONCE - buf.len());
            buf.extend_from_slice(&piece[..n]);
            piece = &piece[n..];
            if buf.len() == AT_ONCE {
                e.disk.write(at, &buf)?;
                at += AT_ONCE as u64;
                buf.clear();
            }
        }
        Ok(())
    })?;
    if !buf.is_empty() {
        buf.resize(buf.len().next_multiple_of(4096), 0);
        e.disk.write(at, &buf)?;
    }
    e.disk.write(e.kept_at, &kept::head(true, e.key, tokens.len(), saved.len()))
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
    // experts of which there is a finer copy (the kept state depends on them)
    let mut fine = 0u64;
    // how long a conversation may be: as long as the memory of its text
    // fits (in the heap where the whole model is in memory; otherwise in
    // the spare memory, taken before the experts get the rest)
    let mut limit = (boot::heap().1 / 16 * 5 / model.token_bytes().max(1)).min(CONTEXT) / 256 * 256;
    let mut placed = false;
    if !whole {
        let mut memory: Vec<(usize, usize)> = free.iter().map(|f| (f.0, f.1 - f.0)).collect();
        // the memory of a conversation: CONTEXT tokens, but never more
        // than half the spare memory left (the experts need the rest)
        let left: usize = memory.iter().map(|m| m.1).sum();
        let mut tokens = CONTEXT;
        while tokens > 4096 && model.room_bytes(tokens) > left / 2 {
            tokens -= 4096;
        }
        let need = model.room_bytes(tokens);
        if let Some(m) = memory.iter_mut().filter(|m| m.1 >= need + 4096).min_by_key(|m| m.1) {
            // SAFETY: spare memory that nothing else has been given, taken
            // off the front of its piece
            unsafe { model.room_in(tokens, m.0, need) };
            let used = (need + 4096).next_multiple_of(4096);
            *m = (m.0 + used, m.1 - used);
            (limit, placed) = (tokens, true);
        }
        // and three eighths of the heap (five eighths were too much: the
        // agent, the app being tried and the scratch of reading a long
        // text did not fit beside them)
        let mut more: Vec<u8> = Vec::new();
        let half = boot::heap().1 / 8 * 3;
        if more.try_reserve_exact(half).is_ok() {
            memory.push((more.as_ptr() as usize, half));
            core::mem::forget(more);
        }
        match finer(&disk, &mut model, &mut memory, fine_at(&h), wait) {
            Ok(0) => {}
            Ok(n) => {
                fine = n as u64;
                FINE.store(fine, Ordering::Relaxed);
                kprint!("\r\x1b[2K{n} experts are in memory in a finer copy\n")
            }
            Err(m) => kprint!("\r\x1b[2K(the finer experts were not read: {m})\n"),
        }
        let read = move |from: u64, to: *mut u8, n: usize| -> Result<(), String> {
            let t = cpu::time_us();
            // SAFETY: the cache's own piece of the spare memory
            let r = unsafe { disk.read_into(from, to as usize, n, &mut |_| {}) };
            FETCHED.fetch_add(n as u64 >> 12, Ordering::Relaxed);
            FETCHING.fetch_add(cpu::time_us() - t, Ordering::Relaxed);
            r
        };
        let cache = Cache::new(&h, model.cfg.n_layer, model.cfg.n_expert, &memory, B, read)?;
        kprint!("\r\x1b[2Kexperts are read when needed; {} of {} fit in memory\n", cache.places(), model.cfg.n_layer * model.cfg.n_expert);
        model.experts = Some(alloc::boxed::Box::new(cache));
    }
    // (in the heap: taken now in one piece)
    if !placed {
        model.room(limit);
    }
    kprint!("\r\x1b[2Ka conversation may be {limit} tokens long ({} MiB)\n", model.room_bytes(limit) >> 20);
    let tok = Tokenizer::new(&h).map_err(String::from)?;
    let (table, row_bytes, _) = model.ple_table.ok_or("the model has no n-gram table")?;
    let cores = smp::start() + 1;
    little_cores_up();
    kprint!("\r\x1b[2Kthe model is ready ({cores} cores)\n");
    let kept_at = kept_at(&h);
    let key = kept::key(&h, model.cfg.n_expert, fine);
    Ok(Engine { disk, model, tok, ple: (table, row_bytes), seen: Vec::new(), saved: None, kept_at, key, looked: false, limit, mark: None })
}

/// Where the state after the system message is kept: behind the file
/// (after the table, which is its last tensor).
fn kept_at(h: &gguf::Header) -> u64 {
    kept::at(h)
}

/// Where a finer copy of the most used experts may be (tools/llm_fine.py
/// writes it): 2 GiB behind the kept state.
fn fine_at(h: &gguf::Header) -> u64 {
    kept_at(h) + (2 << 30)
}

/// Reads the finer copy of experts at `at` of the partition, if there is
/// one, into the front of `memory` (at most 70% of it; what is left stays
/// in `memory`), and tells the model. How many it has read.
fn finer(disk: &ufs::Userdata, model: &mut Model<'static>, memory: &mut Vec<(usize, usize)>, at: u64, wait: &dyn Fn()) -> Result<usize, String> {
    const B: usize = 4096;
    if at + B as u64 > disk.len() {
        return Ok(0);
    }
    let mut head = [0u8; B];
    disk.read(at, &mut head)?;
    if &head[..8] != b"TOMFINE1" {
        return Ok(0);
    }
    let word = |i: usize| u32::from_le_bytes(core::array::from_fn(|k| head[i + k])) as usize;
    let (kind, count, sizes) = (gguf::Kind::from(word(8) as u32), word(12), [word(16), word(20), word(24)]);
    let (cfg_n, cfg_ff, ne, nl) = (model.cfg.n_embd, model.cfg.n_ff_exp, model.cfg.n_expert, model.cfg.n_layer);
    let (per, bytes) = kind.block();
    if bytes == 0 || count > nl * ne || sizes != [cfg_ff * cfg_n / per * bytes, cfg_ff * cfg_n / per * bytes, cfg_n * cfg_ff / per * bytes] {
        return Err(String::from("it is of another shape than the model"));
    }
    let mut names = vec![0u8; (count * 4).next_multiple_of(B)];
    disk.read(at + B as u64, &mut names)?;
    let data = at + (B + names.len()) as u64;
    let each = (sizes[0] + sizes[1] + sizes[2]).next_multiple_of(B);
    let room: usize = memory.iter().map(|m| m.1).sum::<usize>() / 10 * 7;
    let mut read = 0;
    let mut region = 0;
    while read < count && (read + 1) * each <= room {
        // the next piece of memory with room for one
        while region < memory.len() && memory[region].1 < each + B {
            region += 1;
        }
        let Some(m) = memory.get_mut(region) else { break };
        let to = m.0.next_multiple_of(B);
        // SAFETY: the front of spare memory that nothing else has been given
        unsafe { disk.read_into(data + (read * each) as u64, to, each, &mut |_| {})? };
        *m = (to + each, m.1 - (to + each - m.0));
        let (layer, expert) = (u16::from_le_bytes([names[read * 4], names[read * 4 + 1]]) as usize, u16::from_le_bytes([names[read * 4 + 2], names[read * 4 + 3]]) as usize);
        if layer < nl && expert < ne {
            model.finer(layer, expert, kind, [to as *const u8, (to + sizes[0]) as *const u8, (to + sizes[0] + sizes[1]) as *const u8]);
        }
        read += 1;
        if read % 16 == 0 {
            LOADING.store(true, Ordering::Relaxed);
            wait();
        }
    }
    Ok(read)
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

/// Experts read from the storage: microseconds << 24 | blocks of 4 KiB.
/// how many experts are in memory in a finer copy
static FINE: AtomicU64 = AtomicU64::new(0);
static FETCHED: AtomicU64 = AtomicU64::new(0);
/// ... and the microseconds that took (4 KiB blocks above)
static FETCHING: AtomicU64 = AtomicU64::new(0);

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
pub fn here() -> bool {
    // (with no network and nothing chosen, the model here is the one there is)
    agent::setting("llm") == b"phone" || (!net::up() && available() && crate::shell::llm_unchosen())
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
    // (never while the model answers: that would be a second use of it)
    ENGINE.try_with(|e| {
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
    .unwrap_or_else(|| Err(String::from("the model is busy")))
}

/// Answers a chat request with the model on the phone, whatever the
/// settings say (the debugger's way in).
pub fn ask(request: &[u8], wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    ask_within(request, 3_600_000, wait)
}

/// A thread is reading the model in ahead of the first request.
static WARMING: AtomicBool = AtomicBool::new(false);

/// Reads the model into memory before anybody asks, and what it has kept
/// of the last conversation's beginning: while the user thinks about what
/// to write. (A thread; only where requests are answered here.)

/// How many tokens a request is for the model on this machine, and how
/// many it can remember; None if the model is not read in (the first
/// request is short) or is not what answers.
/// Whether the model is answering (or being loaded) just now.
pub fn busy() -> bool {
    ENGINE.try_with(|_| ()).is_none() || LOADING.load(Ordering::Relaxed)
}

pub fn room(request: &[u8]) -> Option<(usize, usize)> {
    if agent::setting("llm") != b"phone" {
        return None;
    }
    ENGINE.try_with(|e| {
        let e = e.as_ref()?;
        let req = json::parse(request)?;
        Some((e.tok.encode(&chat::render(&req)).len(), e.limit))
    })?
}

pub fn warm() {
    if !here() || WARMING.swap(true, Ordering::Relaxed) {
        return;
    }
    let work = || {
        let wait = || {
            crate::tcp::wait_tick();
            crate::sched::idle();
        };
        ENGINE.with(|e| {
            if e.is_none() {
                LOADING.store(true, Ordering::Relaxed);
                match load(&wait) {
                    Ok(mut engine) => {
                        engine.saved = kept(&engine, None);
                        engine.looked = true;
                        *e = Some(engine);
                    }
                    Err(why) => kprint!("(the model was not read in ahead: {why})\n"),
                }
                LOADING.store(false, Ordering::Relaxed);
            }
        });
        WARMING.store(false, Ordering::Relaxed);
    };
    if crate::sched::spawn(alloc::boxed::Box::new(work), crate::sched::tty()).is_none() {
        WARMING.store(false, Ordering::Relaxed);
    }
}

fn ask_within(request: &[u8], timeout_ms: u64, wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    // (being read in ahead: until that is done)
    while WARMING.load(Ordering::Relaxed) {
        LOADING.store(true, Ordering::Relaxed);
        wait();
        crate::sched::idle();
    }
    ENGINE.try_with(|e| {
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
    .unwrap_or_else(|| Err(String::from("the model is answering another request; try again when that is done")))
}

fn answer(e: &mut Engine, request: &[u8], timeout_ms: u64, wait: &dyn Fn()) -> Result<(i32, Vec<u8>), String> {
    let req = json::parse(request).ok_or("the request is not JSON")?;
    let text = chat::render(&req);
    let ids = e.tok.encode(&text);
    // (a conversation that goes on from what was read, though its tokens
    // as a whole are others where the two meet)
    let ids = kept::go_on(&e.seen, ids.clone(), &text, |t| e.tok.decode(t), |t| e.tok.encode(t)).unwrap_or(ids);
    // a conversation in ASCII alone is answered in ASCII: about half the
    // vocabulary need not be scored (the screen shows nothing else but
    // Japanese, and a conversation with any of that scores everything)
    e.model.only = if text.is_ascii() { Some(e.tok.plain()) } else { None };
    if ids.len() + 64 > e.limit {
        return Err(format!("this conversation has become too long for the memory of this phone ({} tokens of {}): /clear starts a new one", ids.len(), e.limit));
    }
    let start = cpu::time_ms();
    // (what the caller would wait for in all is how long it may wait for
    // each part here)
    let quiet = timeout_ms.min(QUIET_MS);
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
        e.saved = kept(e, Some(&ids));
        if let Some((p, _)) = &e.saved {
            kprint!("\r\x1b[2K(the first {} tokens were read before: {} ms)\n", p.len(), cpu::time_ms() - t);
        }
    }
    let marked = |e: &Engine| e.mark.as_ref().is_some_and(|(p, _)| ids.starts_with(p) && e.seen.starts_with(p) && e.saved.as_ref().is_none_or(|s| p.len() > s.0.len()));
    if !e.seen.is_empty() && !ids.starts_with(&e.seen) && marked(e) {
        let (p, m) = e.mark.as_ref().unwrap();
        e.model.back_to(m);
        e.seen.truncate(p.len());
        kprint!("\r\x1b[2K(went back to token {} of the conversation, not to its beginning)\n", p.len());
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
    let system_end = kept::system_end(&ids);
    // (and the start of its last message, to come back to)
    let mark_at = kept::last_message(&ids).filter(|&m| m > e.seen.len() && system_end.is_some_and(|s| m > s));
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
        if let Some(m) = mark_at.filter(|&m| at < m && m < end) {
            end = m;
        }
        let last = end == ids.len();
        READ.store(((at as u64) << 32) | ids.len() as u64, Ordering::Relaxed);
        let began = cpu::time_ms();
        smp::on_fast_while(|| e.model.feed(&ids[at..end], &mut row, last, &pool), wait)?;
        if cpu::time_ms() - began > quiet {
            e.model.reset();
            e.seen.clear();
            return Err(format!("the model stopped making progress (nothing read for {} s)", quiet / 1000));
        }
        e.seen.extend_from_slice(&ids[at..end]);
        at = end;
        if Some(at) == mark_at {
            let old = e.mark.take().map(|m| m.1);
            e.mark = Some((e.seen.clone(), e.model.mark(old)));
        }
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
    }
    .min(e.limit - ids.len());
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
        let began = cpu::time_ms();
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
        if cpu::time_ms() - began > quiet {
            return Err(format!("the model stopped making progress (no token for {} s)", quiet / 1000));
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
        *l += &format!("conversation: {} tokens of {}; heap: {} MiB of {} used; {} finer experts\n", ids.len() + out.len(), e.limit, crate::mem::used() >> 20, boot::heap().1 >> 20, FINE.load(Ordering::Relaxed));
        if let Some(x) = &e.model.experts {
            let (hit, miss) = x.counts();
            let (f, us) = (FETCHED.swap(0, Ordering::Relaxed), FETCHING.swap(0, Ordering::Relaxed));
            *l += &format!("experts: {hit} in memory, {miss} read; since the last answer {} MiB in {} ms\n", f >> 8, us / 1000);
        }
        // where the time of writing went
        for (i, name) in crate::llm::qwen4::PROF_NAMES.iter().enumerate() {
            let ns = crate::llm::qwen4::PROF[i].load(core::sync::atomic::Ordering::Relaxed);
            if ns >= 1_000_000 {
                l.push_str(&format!("  {name}: {} ms\n", ns / 1_000_000));
            }
        }
    });
    // (not ended by the model itself: as long as an answer may be)
    let cut = !stop(next);
    Ok((200, chat::reply(&e.tok.decode(&out), &req, cut)))
}
