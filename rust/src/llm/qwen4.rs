// SPDX-License-Identifier: GPL-2.0-only
//! Qwen4-35B-A3B ("qwen4exp" in llama.cpp), one token at a time.
//!
//! The residual is four streams of 2048 ("hyper-connections"). Each of the
//! 40 layers mixes the streams down to one vector, runs a token mixer on it
//! (Gated DeltaNet in three of four layers, gated attention in the fourth),
//! spreads the result back over the streams, and does the same with a
//! mixture of experts (8 of 96 routed experts and one shared one). Layer 1
//! also adds hashed n-gram embeddings ("PLE") read from a large table that
//! stays on storage: 16 rows of 128 per token.
//!
//! Attention is sparse ("QSA"): keys are grouped in blocks of 4 tokens;
//! an indexer scores each complete block by one pooled key, and a token
//! attends to the best 512 blocks it can see plus its own unfinished block.
//! Up to 2048 tokens that is everything, so the scoring is skipped there.
//!
//! The arithmetic follows llama.cpp's src/models/qwen4exp.cpp and ggml.

use super::gguf::{Header, Kind};
use super::math::*;
use super::list::List;
use super::quant::{dot_f32, Act, Mat};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// The longest conversation the engine takes (the model was made for a
/// million tokens; how long one may be on a machine is its memory's say).
pub const MAX_CONTEXT: usize = 131072;

/// Time spent, by part, in nanoseconds.
pub static PROF: [core::sync::atomic::AtomicU64; 30] = [const { core::sync::atomic::AtomicU64::new(0) }; 30];
/// time spent in finished inner `timed` calls (the forward is one thread)
static INNER: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub const PROF_NAMES: [&str; 30] = ["mm F32", "mm Q4_0", "mm Q2_0", "mm other", "hc_mix", "attention", "deltanet", "moe", "ple", "output", "acts", "embed", "hc norm", "hc down", "hc lo", "hc up", "hc mix", "hc combine", "dn conv", "dn recur", "attn core", "moe route", "moe act", "moe sum", "at keys", "at query", "at scores", "at softmax", "at values", "at sum"];

/// A clock in nanoseconds (0 where there is none).
fn now_ns() -> u64 {
    #[cfg(host)]
    {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
    #[cfg(all(not(host), target_arch = "aarch64"))]
    {
        let (t, f): (u64, u64);
        // SAFETY: reads the timer
        unsafe { core::arch::asm!("mrs {}, cntvct_el0", "mrs {}, cntfrq_el0", out(reg) t, out(reg) f) };
        (t as u128 * 1_000_000_000 / f.max(1) as u128) as u64
    }
    #[cfg(all(not(host), not(target_arch = "aarch64")))]
    {
        0
    }
}

/// Counts the time since `t` (with no `timed` call in it) for part `i`.
fn spent(i: usize, t: u64) {
    use core::sync::atomic::Ordering::Relaxed;
    let dt = now_ns() - t;
    PROF[i].fetch_add(dt, Relaxed);
    INNER.fetch_add(dt, Relaxed);
}

fn timed<R>(i: usize, f: impl FnOnce() -> R) -> R {
    use core::sync::atomic::Ordering::Relaxed;
    let outer = INNER.swap(0, Relaxed);
    let t = now_ns();
    let r = f();
    let dt = now_ns() - t;
    // its own time only: what inner calls took is theirs
    PROF[i].fetch_add(dt.saturating_sub(INNER.load(Relaxed)), Relaxed);
    INNER.store(outer + dt, Relaxed);
    r
}

/// For checking the engine against llama.cpp: called with names like
/// llama.cpp's and the last token's values.
pub static mut TRACE: Option<fn(&str, &[f32])> = None;

fn trace(name: &dyn Fn() -> String, v: &[f32]) {
    // SAFETY: set once before the engine runs
    if let Some(f) = unsafe { TRACE } {
        f(&name(), v);
    }
}

/// Runs jobs, perhaps on several cores. `run(n, f)` calls f(0)..f(n-1),
/// each once, in any order, and returns when all are done.
pub trait Pool: Sync {
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync));
}

/// One core.
pub struct Alone;
impl Pool for Alone {
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        for i in 0..n {
            f(i);
        }
    }
}

#[derive(Clone, Copy)]
struct Out(*mut f32);
// SAFETY: jobs write disjoint parts of the buffer
unsafe impl Sync for Out {}
unsafe impl Send for Out {}


pub struct Config {
    pub n_layer: usize,
    pub n_embd: usize,
    pub n_vocab: usize,
    pub n_head: usize,
    pub n_head_kv: usize,
    pub head_dim: usize,
    pub n_rot: usize,
    pub rope_base: f32,
    pub eps: f32,
    pub n_expert: usize,
    pub n_expert_used: usize,
    pub n_ff_exp: usize,
    pub n_ff_shexp: usize,
    pub hc: usize,
    pub hc_lr: usize,
    pub ssm_state: usize,
    pub ssm_groups: usize,
    pub ssm_heads: usize,
    pub ssm_conv: usize,
    pub recurrent: Vec<bool>,
    pub ple_layer: Option<usize>,
    pub ple_ngram: usize,
    pub ple_per_gram: usize,
    pub ple_conv: usize,
    pub ple_dim: usize,
    pub ple_eos: u32,
    pub ple_mult: Vec<u64>,
    pub ple_off: Vec<u64>,
    pub ple_vocab: Vec<u64>,
}

struct Attn<'a> {
    q: Mat<'a>,
    k: Mat<'a>,
    v: Mat<'a>,
    o: Mat<'a>,
    q_norm: Vec<f32>,
    k_norm: Vec<f32>,
    idx_q: Mat<'a>,
    idx_k: Mat<'a>,
    idx_q_norm: Vec<f32>,
    idx_k_norm: Vec<f32>,
}

struct Delta<'a> {
    qkvz: Mat<'a>,
    conv: Vec<f32>,
    dt: Vec<f32>,
    a: Vec<f32>,
    beta_alpha: Mat<'a>,
    norm: Vec<f32>,
    out: Mat<'a>,
}

struct Ple<'a> {
    key: Mat<'a>,
    value: Mat<'a>,
    norm_key: Vec<f32>,
    norm_query: Vec<f32>,
    norm_conv: Vec<f32>,
    conv: Vec<f32>,
}

struct Hc<'a> {
    norm: Vec<f32>,
    down: Mat<'a>,
    up: Mat<'a>,
}

struct Layer<'a> {
    hc_attn: Hc<'a>,
    hc_ffn: Hc<'a>,
    attn: Option<Attn<'a>>,
    delta: Option<Delta<'a>>,
    ple: Option<Ple<'a>>,
    router: Mat<'a>,
    gate_exps: Mat<'a>,
    up_exps: Mat<'a>,
    down_exps: Mat<'a>,
    shared_gate: Mat<'a>,
    gate_sh: Mat<'a>,
    /// signs of the rotation before the experts' gate and up (empty: none)
    had_in: Vec<f32>,
    /// and of the one before their down
    had_mid: Vec<f32>,
    up_sh: Mat<'a>,
    down_sh: Mat<'a>,
}

/// What one sequence has seen so far.
#[derive(Clone)]
struct State {
    pos: usize,
    /// the two tokens before the current one, newest first (None: none/EOS)
    prev: [Option<u32>; 2],
    /// per attention layer: keys and values, [pos][kv head][dim], in 16
    /// bits each (they are most of what a conversation takes in memory,
    /// and half as much lets it be twice as long)
    k: Vec<List<u16>>,
    v: Vec<List<u16>>,
    /// per attention layer: the indexer's raw key of each token, and the
    /// pooled key of each complete block
    idx_raw: Vec<List<f32>>,
    idx_pool: Vec<List<f32>>,
    /// per DeltaNet layer: [head][128 x 128] (transposed: row j is column j)
    s: Vec<List<f32>>,
    /// per DeltaNet layer: the last (conv - 1) inputs of the convolution, oldest first
    conv: Vec<List<f32>>,
    /// the PLE convolution's history: (conv - 1) * ngram inputs, oldest first
    ple_hist: Vec<f32>,
}

/// See `Model::mark`.
pub struct Mark {
    pos: usize,
    prev: [Option<u32>; 2],
    s: Vec<Vec<f32>>,
    conv: Vec<Vec<f32>>,
    ple_hist: Vec<f32>,
}

impl Mark {
    /// How many tokens of the text it is after.
    pub fn pos(&self) -> usize {
        self.pos
    }
}

/// See `Model::save`.
pub struct Saved(State);

impl Saved {
    /// How many bytes `pieces` gives.
    pub fn len(&self) -> usize {
        let s = &self.0;
        let halves = [&s.k, &s.v];
        let lists = [&s.idx_raw, &s.idx_pool, &s.s, &s.conv];
        8 * 3
            + halves.iter().map(|l| 8 + l.iter().map(|v| 8 + v.len() * 2).sum::<usize>()).sum::<usize>()
            + lists.iter().map(|l| 8 + l.iter().map(|v| 8 + v.len() * 4).sum::<usize>()).sum::<usize>()
            + 8
            + s.ple_hist.len() * 4
    }

    /// As bytes, to keep in a file (for the same model only): given to
    /// `to` piece by piece, in order, so that no second copy of the whole
    /// is needed (it is large). Stops at the first error.
    pub fn pieces(&self, to: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        let s = &self.0;
        to(&(s.pos as u64).to_le_bytes())?;
        for p in s.prev {
            to(&p.map_or(u64::MAX, |t| t as u64).to_le_bytes())?;
        }
        let floats = |to: &mut dyn FnMut(&[u8]) -> Result<(), String>, v: &[f32]| {
            to(&(v.len() as u64).to_le_bytes())?;
            // SAFETY: floats are plain bytes
            to(unsafe { core::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 4) })
        };
        for list in [&s.k, &s.v] {
            to(&(list.len() as u64).to_le_bytes())?;
            for v in list {
                to(&(v.len() as u64).to_le_bytes())?;
                // SAFETY: halves are plain bytes
                to(unsafe { core::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) })?;
            }
        }
        for list in [&s.idx_raw, &s.idx_pool, &s.s, &s.conv] {
            to(&(list.len() as u64).to_le_bytes())?;
            for v in list {
                floats(to, v)?;
            }
        }
        floats(to, &s.ple_hist)
    }

    /// All of it at once.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.len());
        _ = self.pieces(&mut |p| {
            b.extend_from_slice(p);
            Ok(())
        });
        b
    }

    /// The reverse of `to_bytes`; None if the bytes are not whole.
    pub fn from_bytes(b: &[u8]) -> Option<Saved> {
        let mut at = 0;
        let mut num = |at: &mut usize| -> Option<u64> {
            let v = u64::from_le_bytes(b.get(*at..*at + 8)?.try_into().ok()?);
            *at += 8;
            Some(v)
        };
        let pos = num(&mut at)? as usize;
        let mut prev = [None; 2];
        for p in prev.iter_mut() {
            let v = num(&mut at)?;
            *p = (v != u64::MAX).then_some(v as u32);
        }
        let floats = |at: &mut usize| -> Option<Vec<f32>> {
            let n = u64::from_le_bytes(b.get(*at..*at + 8)?.try_into().ok()?) as usize;
            *at += 8;
            let bytes = b.get(*at..at.checked_add(n.checked_mul(4)?)?)?;
            *at += n * 4;
            Some(bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        };
        let mut halves: Vec<Vec<List<u16>>> = Vec::new();
        for _ in 0..2 {
            let n = num(&mut at)? as usize;
            let mut list = Vec::new();
            for _ in 0..n {
                let len = num(&mut at)? as usize;
                let bytes = b.get(at..at.checked_add(len.checked_mul(2)?)?)?;
                at += len * 2;
                list.push(bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect());
            }
            halves.push(list);
        }
        let mut lists: Vec<Vec<List<f32>>> = Vec::new();
        for _ in 0..4 {
            let n = num(&mut at)? as usize;
            let mut list = Vec::new();
            for _ in 0..n {
                list.push(List::from(floats(&mut at)?));
            }
            lists.push(list);
        }
        let ple_hist = floats(&mut at)?;
        let mut l = lists.into_iter();
        let mut h = halves.into_iter();
        Some(Saved(State {
            pos,
            prev,
            k: h.next()?,
            v: h.next()?,
            idx_raw: l.next()?,
            idx_pool: l.next()?,
            s: l.next()?,
            conv: l.next()?,
            ple_hist,
        }))
    }
}

/// Where the routed experts are when the model's file does not fit in
/// the memory (see `experts`).
pub trait Experts {
    /// The first byte of the gate, up and down rows of each expert of
    /// `which` in `layer`; they stay there until the next call.
    fn get(&mut self, layer: usize, which: &[usize]) -> Result<Vec<[*const u8; 3]>, String>;
    /// How many it had in memory, and how many it had to read.
    fn counts(&self) -> (u64, u64);
}

pub struct Model<'a> {
    pub cfg: Config,
    embed: Mat<'a>,
    output: Mat<'a>,
    head: Hc<'a>,
    /// the PLE table: rows of `ple_dim` in Q2_0, read through `ple_rows`
    pub ple_table: Option<(u64, usize, Kind)>,
    layers: Vec<Layer<'a>>,
    st: State,
    /// the scores of every token of the vocabulary, after the last token fed
    pub logits: Vec<f32>,
    /// after `verify`: the scores after each of its tokens
    pub all_logits: Vec<f32>,
    spec: Option<Spec>,
    /// if set, the only tokens that are scored (the others get minus
    /// infinity, and their rows of the last matrix are not read)
    pub only: Option<Vec<u32>>,
    /// (layer * experts + expert): where the expert's finer copy is (see
    /// `finer`), zeros if it has none
    fine: Vec<[usize; 3]>,
    fine_kind: Kind,
    /// if not empty: how often each expert was used (layer * experts + expert)
    pub uses: Vec<u32>,
    /// set by the owner if `place` left the routed experts out
    pub experts: Option<alloc::boxed::Box<dyn Experts + Send + 'a>>,
    /// the tokens for which memory is taken ahead (see `room`); 0: none
    room: usize,
}

fn floats(m: &Mat) -> Vec<f32> {
    let mut v = vec![0.0; m.cols * m.rows];
    for r in 0..m.rows {
        m.dequant(r, &mut v[r * m.cols..(r + 1) * m.cols]);
    }
    v
}

impl<'a> Model<'a> {
    /// `data` holds the file from its start to at least the end of the
    /// last tensor other than the PLE table.
    pub fn new(h: &Header, data: &'a [u8]) -> Result<Model<'a>, String> {
        Model::with(h, &|t| data.get(t.offset as usize..t.offset as usize + t.bytes()))
    }

    /// A finer copy of one routed expert (more bits, not rotated), used
    /// from now on in place of the model's own: where its gate, up and
    /// down rows are, which must stay there as long as the model.
    pub fn finer(&mut self, layer: usize, expert: usize, kind: Kind, at: [*const u8; 3]) {
        let ne = self.cfg.n_expert;
        self.fine.resize(self.cfg.n_layer * ne, [0; 3]);
        self.fine_kind = kind;
        self.fine[layer * ne + expert] = at.map(|p| p as usize);
    }

    /// The same, with each tensor wherever `place` says (the phone keeps
    /// them in several pieces of memory).
    pub fn with(h: &Header, place: &dyn Fn(&super::gguf::Tensor) -> Option<&'a [u8]>) -> Result<Model<'a>, String> {
        let int = |k: &str| -> Result<usize, String> {
            h.get(&format!("qwen4exp.{}", k)).and_then(|v| v.int()).map(|v| v as usize).ok_or(format!("{} missing", k))
        };
        let ints = |k: &str| -> Vec<i64> {
            h.get(&format!("qwen4exp.{}", k)).and_then(|v| v.ints()).map(|v| v.to_vec()).unwrap_or_default()
        };
        let arch = h.get("general.architecture");
        if !matches!(arch, Some(super::gguf::Value::Str(s)) if s == b"qwen4exp") {
            return Err(String::from("not a qwen4exp model"));
        }
        let n_layer = int("block_count")?;
        let mat = |name: &str| -> Result<Mat<'a>, String> {
            let t = h.tensor(name).ok_or(format!("tensor {} missing", name))?;
            let data = place(t).ok_or(format!("tensor {} is outside the loaded part", name))?;
            Ok(Mat { kind: t.kind, data, cols: t.row_len(), rows: t.rows() })
        };
        // a routed experts' tensor may be left out (no bytes): see `experts`
        let exps = |name: &str| -> Result<Mat<'a>, String> {
            let t = h.tensor(name).ok_or(format!("tensor {} missing", name))?;
            Ok(Mat { kind: t.kind, data: place(t).unwrap_or(&[]), cols: t.row_len(), rows: t.rows() })
        };
        let vecf = |name: &str| -> Result<Vec<f32>, String> { Ok(floats(&mat(name)?)) };
        // the routed experts of some files: 2-bit levels -3, -1, 1, 3, and
        // inputs turned by a Hadamard matrix with random signs
        let had = |k: &str| int(&format!("hadamard.{}", k)).unwrap_or(0);
        let (had_seed, had_mask, q2_sym) = (had("moe_seed") as u32, had("moe_mask"), had("q2_sym") != 0);
        let expert = |mut m: Mat<'a>| {
            if q2_sym && m.kind == Kind::Q2_0 {
                m.kind = Kind::Q2S;
            }
            m
        };
        let recurrent: Vec<bool> = ints("attention.recurrent_layers").iter().map(|&v| v != 0).collect();
        let ple_layers = ints("ple.layers");
        let ple_layer = ple_layers.first().map(|&v| v as usize);
        let cfg = Config {
            n_layer,
            n_embd: int("embedding_length")?,
            n_vocab: 0,
            n_head: int("attention.head_count")?,
            n_head_kv: int("attention.head_count_kv")?,
            head_dim: int("attention.key_length")?,
            n_rot: int("rope.dimension_count")?,
            rope_base: h.get("qwen4exp.rope.freq_base").and_then(|v| v.float()).unwrap_or(1e7) as f32,
            eps: h.get("qwen4exp.attention.layer_norm_rms_epsilon").and_then(|v| v.float()).unwrap_or(1e-6) as f32,
            n_expert: int("expert_count")?,
            n_expert_used: int("expert_used_count")?,
            n_ff_exp: int("expert_feed_forward_length")?,
            n_ff_shexp: int("expert_shared_feed_forward_length")?,
            hc: int("hyper_connection.count")?,
            hc_lr: int("hyper_connection.low_rank")?,
            ssm_state: int("ssm.state_size")?,
            ssm_groups: int("ssm.group_count")?,
            ssm_heads: int("ssm.time_step_rank")?,
            ssm_conv: int("ssm.conv_kernel")?,
            recurrent,
            ple_layer,
            ple_ngram: int("ple.ngram_size").unwrap_or(0),
            ple_per_gram: int("ple.heads_per_ngram").unwrap_or(0),
            ple_conv: int("ple.conv_kernel").unwrap_or(0),
            ple_dim: int("embedding_length_per_layer_input").unwrap_or(0),
            ple_eos: int("ple.eos_token_id").unwrap_or(0) as u32,
            ple_mult: ints("ple.layer_multipliers").iter().map(|&v| v as u64).collect(),
            ple_off: ints("ple.head_offsets").iter().map(|&v| v as u64).collect(),
            ple_vocab: ints("ple.head_vocab_sizes").iter().map(|&v| v as u64).collect(),
        };
        if cfg.recurrent.len() < n_layer {
            return Err(String::from("recurrent_layers missing"));
        }
        let hc = |p: &str| -> Result<Hc<'a>, String> {
            Ok(Hc {
                norm: vecf(&format!("{}_norm.weight", p))?,
                down: mat(&format!("{}_down_inject.weight", p)).or_else(|_| mat(&format!("{}_down.weight", p)))?,
                up: mat(&format!("{}_up.weight", p))?,
            })
        };
        let mut layers = Vec::with_capacity(n_layer);
        for il in 0..n_layer {
            let b = |n: &str| format!("blk.{}.{}", il, n);
            let attn = if !cfg.recurrent[il] {
                Some(Attn {
                    q: mat(&b("attn_q.weight"))?,
                    k: mat(&b("attn_k.weight"))?,
                    v: mat(&b("attn_v.weight"))?,
                    o: mat(&b("attn_output.weight"))?,
                    q_norm: vecf(&b("attn_q_norm.weight"))?,
                    k_norm: vecf(&b("attn_k_norm.weight"))?,
                    idx_q: mat(&b("indexer.q_proj.weight"))?,
                    idx_k: mat(&b("indexer.k_proj.weight"))?,
                    idx_q_norm: vecf(&b("indexer.q_norm.weight"))?,
                    idx_k_norm: vecf(&b("indexer.k_norm.weight"))?,
                })
            } else {
                None
            };
            let delta = if cfg.recurrent[il] {
                Some(Delta {
                    qkvz: mat(&b("attn_qkv_gate.weight"))?,
                    conv: vecf(&b("ssm_conv1d.weight"))?,
                    dt: vecf(&b("ssm_dt.bias"))?,
                    a: vecf(&b("ssm_a"))?,
                    beta_alpha: mat(&b("ssm_beta_alpha.weight"))?,
                    norm: vecf(&b("ssm_norm.weight"))?,
                    out: mat(&b("ssm_out.weight"))?,
                })
            } else {
                None
            };
            let ple = if cfg.ple_layer == Some(il) {
                Some(Ple {
                    key: mat(&b("ple_key.weight"))?,
                    value: mat(&b("ple_value.weight"))?,
                    norm_key: vecf(&b("ple_norm_key.weight"))?,
                    norm_query: vecf(&b("ple_norm_query.weight"))?,
                    norm_conv: vecf(&b("ple_norm_conv.weight"))?,
                    conv: vecf(&b("ple_conv1d.weight"))?,
                })
            } else {
                None
            };
            layers.push(Layer {
                hc_attn: hc(&b("hc_attn"))?,
                hc_ffn: hc(&b("hc_ffn"))?,
                attn,
                delta,
                ple,
                router: mat(&b("ffn_gate_inp.weight"))?,
                gate_exps: expert(exps(&b("ffn_gate_exps.weight"))?),
                up_exps: expert(exps(&b("ffn_up_exps.weight"))?),
                down_exps: expert(exps(&b("ffn_down_exps.weight"))?),
                had_in: if had_mask & 1 != 0 { had_signs(had_seed, il, 0, cfg.n_embd) } else { Vec::new() },
                had_mid: if had_mask & 2 != 0 { had_signs(had_seed, il, 1, cfg.n_ff_exp) } else { Vec::new() },
                shared_gate: mat(&b("ffn_gate_inp_shexp.weight"))?,
                gate_sh: mat(&b("ffn_gate_shexp.weight"))?,
                up_sh: mat(&b("ffn_up_shexp.weight"))?,
                down_sh: mat(&b("ffn_down_shexp.weight"))?,
            });
        }
        let embed = mat("token_embd.weight")?;
        let output = mat("output.weight").unwrap_or(embed);
        let head = Hc { norm: vecf("output_hc_norm.weight")?, down: mat("output_hc_down.weight")?, up: mat("output_hc_up.weight")? };
        let ple_table = h.tensor("per_layer_token_embd.weight").map(|t| (t.offset, t.row_bytes(), t.kind));
        let mut cfg = cfg;
        cfg.n_vocab = output.rows;
        let st = State::new(&cfg);
        let n_vocab = cfg.n_vocab;
        Ok(Model { cfg, embed, output, head, ple_table, layers, st, logits: vec![0.0; n_vocab], all_logits: Vec::new(), spec: None, only: None, fine: Vec::new(), fine_kind: Kind::Q4_K, uses: Vec::new(), experts: None, room: 0 })
    }

    /// Forgets the conversation.
    pub fn reset(&mut self) {
        // (the attention layers' lists keep their memory: it may have been
        // given by hand, outside the heap, and as much again would not
        // fit in the heap)
        let fresh = State::new(&self.cfg);
        let st = &mut self.st;
        for l in st.k.iter_mut().chain(st.v.iter_mut()) {
            l.clear();
        }
        for l in st.idx_raw.iter_mut().chain(st.idx_pool.iter_mut()) {
            l.clear();
        }
        (st.pos, st.prev, st.s, st.conv, st.ple_hist) = (fresh.pos, fresh.prev, fresh.s, fresh.conv, fresh.ple_hist);
        self.spec = None;
        self.make_room();
    }

    /// A point of the text to come back to with `back_to`: what the
    /// recurrent layers have made of the text so far (about 60 MiB), and
    /// how far it is. Attention remembers each token apart, so nothing of
    /// it need be kept. `old`: an earlier mark, whose memory is used again.
    pub fn mark(&self, old: Option<Mark>) -> Mark {
        let mut m = old.unwrap_or(Mark { pos: 0, prev: [None; 2], s: Vec::new(), conv: Vec::new(), ple_hist: Vec::new() });
        let st = &self.st;
        (m.pos, m.prev) = (st.pos, st.prev);
        for (to, from) in [(&mut m.s, &st.s), (&mut m.conv, &st.conv)] {
            to.resize_with(from.len(), Vec::new);
            for (t, f) in to.iter_mut().zip(from.iter()) {
                t.clear();
                t.extend_from_slice(f);
            }
        }
        m.ple_hist.clear();
        m.ple_hist.extend_from_slice(&st.ple_hist);
        m
    }

    /// Goes back to `m`: as if the text after it had not been read. Only
    /// where what has been read since is the text `m` was made in, and
    /// goes on from it (the caller knows the tokens).
    pub fn back_to(&mut self, m: &Mark) {
        let st = &mut self.st;
        assert!(m.pos <= st.pos);
        (st.pos, st.prev) = (m.pos, m.prev);
        for (ai, a) in self.layers.iter().filter_map(|l| l.attn.as_ref()).enumerate() {
            st.k[ai].truncate(st.pos * a.k.rows);
            st.v[ai].truncate(st.pos * a.v.rows);
            st.idx_raw[ai].truncate(st.pos * a.idx_k.rows);
            st.idx_pool[ai].truncate(st.pos / KPOOL * a.idx_k.rows);
        }
        for (to, from) in [(&mut st.s, &m.s), (&mut st.conv, &m.conv)] {
            for (t, f) in to.iter_mut().zip(from.iter()) {
                t.clear();
                t.extend_from_slice(f);
            }
        }
        st.ple_hist.clear();
        st.ple_hist.extend_from_slice(&m.ple_hist);
        self.spec = None;
    }

    /// How many floats each attention layer remembers of one token (keys,
    /// values, the indexer's keys), and of one block of KPOOL tokens.
    fn remembered(&self) -> Vec<[usize; 4]> {
        self.layers.iter().filter_map(|l| l.attn.as_ref()).map(|w| [w.k.rows, w.v.rows, w.idx_k.rows, w.idx_k.rows]).collect()
    }

    /// The bytes of memory one more token of a conversation takes.
    pub fn token_bytes(&self) -> usize {
        self.remembered().iter().map(|r| (r[0] + r[1]) * 2 + (r[2] + r[3].div_ceil(KPOOL)) * 4).sum()
    }

    /// Takes the memory for a conversation of up to `tokens` now, in one
    /// piece for each list. (A list that grows as it goes takes a new piece
    /// of twice the size each time it is full, and on a machine with little
    /// memory there is none of that size at some point.) A longer
    /// conversation still works where memory allows.
    pub fn room(&mut self, tokens: usize) {
        self.room = tokens;
        self.make_room();
    }

    /// The bytes `room_in` takes for a conversation of up to `tokens`.
    pub fn room_bytes(&self, tokens: usize) -> usize {
        self.remembered().iter().map(|r| [r[0] * tokens * 2, r[1] * tokens * 2, r[2] * tokens * 4, r[3] * (tokens / KPOOL + 1) * 4].iter().map(|b| b + 64).sum::<usize>()).sum()
    }

    /// Like `room`, in memory given by hand (`len` bytes at `at`, as
    /// `room_bytes` says), not in the heap: a phone's heap is smaller
    /// than the memory of a long conversation.
    ///
    /// # Safety
    /// The memory is ordinary memory that nothing else uses while the
    /// model lives, and `len` is at least `room_bytes(tokens)`.
    pub unsafe fn room_in(&mut self, tokens: usize, at: usize, len: usize) {
        assert!(len >= self.room_bytes(tokens));
        let mut next = at;
        let mut take = |bytes: usize| {
            let here = next.next_multiple_of(64);
            next = here + bytes;
            here
        };
        for (ai, r) in self.remembered().into_iter().enumerate() {
            let st = &mut self.st;
            // SAFETY: pieces of the memory given, one after the other, apart
            unsafe {
                st.k[ai].place(take(r[0] * tokens * 2) as *mut u16, r[0] * tokens);
                st.v[ai].place(take(r[1] * tokens * 2) as *mut u16, r[1] * tokens);
                st.idx_raw[ai].place(take(r[2] * tokens * 4) as *mut f32, r[2] * tokens);
                st.idx_pool[ai].place(take(r[3] * (tokens / KPOOL + 1) * 4) as *mut f32, r[3] * (tokens / KPOOL + 1));
            }
        }
        debug_assert!(next <= at + len);
        self.room = tokens;
    }

    fn make_room(&mut self) {
        if self.room == 0 {
            return;
        }
        for (ai, r) in self.remembered().into_iter().enumerate() {
            let st = &mut self.st;
            for (list, each) in [(&mut st.k[ai], r[0] * self.room), (&mut st.v[ai], r[1] * self.room)] {
                list.reserve_exact(each.saturating_sub(list.len()));
            }
            for (list, each) in [(&mut st.idx_raw[ai], r[2] * self.room), (&mut st.idx_pool[ai], r[3] * (self.room / KPOOL + 1))] {
                list.reserve_exact(each.saturating_sub(list.len()));
            }
        }
    }

    pub fn pos(&self) -> usize {
        self.st.pos
    }

    /// A copy of what the model has seen, to go back to (the recurrent
    /// layers cannot forget only the last tokens).
    pub fn save(&self) -> Saved {
        Saved(self.st.clone())
    }

    pub fn restore(&mut self, saved: &Saved) {
        if self.room == 0 {
            self.st = saved.0.clone();
            return;
        }
        // into the room that is there already: no second copy beside it
        let (st, s) = (&mut self.st, &saved.0);
        (st.pos, st.prev) = (s.pos, s.prev);
        for (to, from) in [(&mut st.k, &s.k), (&mut st.v, &s.v)] {
            for (to, from) in to.iter_mut().zip(from) {
                to.clear();
                to.extend_from_slice(from);
            }
        }
        for (to, from) in [(&mut st.idx_raw, &s.idx_raw), (&mut st.idx_pool, &s.idx_pool), (&mut st.s, &s.s), (&mut st.conv, &s.conv)] {
            for (to, from) in to.iter_mut().zip(from) {
                to.clear();
                to.extend_from_slice(from);
            }
        }
        st.ple_hist.clear();
        st.ple_hist.extend_from_slice(&s.ple_hist);
        self.make_room();
    }

    /// Feeds one token; see `feed`.
    pub fn step(&mut self, token: u32, ple_row: &mut dyn FnMut(u64, &mut [u8]), logits: bool, pool: &dyn Pool) -> Result<(), String> {
        self.feed(&[token], ple_row, logits, pool)
    }

    /// Feeds tokens, all at once: each weight is read once for the whole
    /// batch. `ple_row(row, out)` reads one row of the PLE table (`out` is
    /// one row's bytes). With `logits` the scores of the token after the
    /// last one are left in `self.logits`.
    pub fn feed(&mut self, tokens: &[u32], ple_row: &mut dyn FnMut(u64, &mut [u8]), logits: bool, pool: &dyn Pool) -> Result<(), String> {
        self.spec = None;
        self.feed_inner(tokens, ple_row, logits, false, pool)
    }

    /// Feeds tokens of which only the first ones may turn out to be right
    /// (a guess at what the model will write): `all_logits` gets the scores
    /// after each. `accept` must follow, with how many were right; it costs
    /// little more than feeding one token, as the weights are read once
    /// for all of them.
    pub fn verify(&mut self, tokens: &[u32], ple_row: &mut dyn FnMut(u64, &mut [u8]), pool: &dyn Pool) -> Result<(), String> {
        self.spec = Some(Spec {
            tokens: tokens.to_vec(),
            pos: self.st.pos,
            prev: self.st.prev,
            ple_hist: self.st.ple_hist.clone(),
            ple_in: Vec::new(),
            conv: self.st.conv.clone(),
            dn: Vec::new(),
        });
        let r = self.feed_inner(tokens, ple_row, true, true, pool);
        if r.is_err() {
            self.accept(0, pool);
        }
        r
    }

    /// The scores after token `i` of `verify`.
    pub fn logits_at(&self, i: usize) -> &[f32] {
        let v = self.logits.len();
        &self.all_logits[i * v..(i + 1) * v]
    }

    /// After `verify`: keeps its first `n` tokens (one at least: the
    /// first is taken in any case) and forgets the others.
    pub fn accept(&mut self, n: usize, pool: &dyn Pool) {
        let Some(mut sp) = self.spec.take() else { return };
        let c = &self.cfg;
        let n = n.min(sp.tokens.len());
        let st = &mut self.st;
        st.pos = sp.pos + n;
        st.prev = sp.prev;
        for &t in &sp.tokens[..n] {
            st.prev = [Some(t), st.prev[0]];
        }
        // attention remembers each token apart
        for (ai, a) in self.layers.iter().filter_map(|l| l.attn.as_ref()).enumerate() {
            st.k[ai].truncate(st.pos * a.k.rows);
            st.v[ai].truncate(st.pos * a.v.rows);
            st.idx_raw[ai].truncate(st.pos * a.idx_k.rows);
            st.idx_pool[ai].truncate(st.pos / KPOOL * a.idx_k.rows);
        }
        // the histories of the convolutions: as before, then the tokens kept
        let hd = c.n_embd * c.hc;
        st.ple_hist = core::mem::take(&mut sp.ple_hist);
        if st.ple_hist.len() >= hd && sp.ple_in.len() >= n * hd {
            let at = st.ple_hist.len() - hd;
            for t in 0..n {
                st.ple_hist.copy_within(hd.., 0);
                st.ple_hist[at..].copy_from_slice(&sp.ple_in[t * hd..(t + 1) * hd]);
            }
        }
        let (dk, nk, nv) = (c.ssm_state, c.ssm_groups, c.ssm_heads);
        let key_dim = dk * nk;
        let conv_ch = key_dim * 2 + dk * nv;
        st.conv = core::mem::take(&mut sp.conv);
        if sp.dn.len() < st.conv.len() {
            return; // the tokens did not get through the layers
        }
        for (hist, rec) in st.conv.iter_mut().zip(&sp.dn) {
            let last = hist.len() - conv_ch;
            for t in 0..n {
                hist.copy_within(conv_ch.., 0);
                hist[last..].copy_from_slice(&rec.conv_in[t * conv_ch..(t + 1) * conv_ch]);
            }
        }
        // the recurrent states, which `verify` left after the first token
        if n > 1 {
            let deltas: Vec<&Delta> = self.layers.iter().filter_map(|l| l.delta.as_ref()).collect();
            let states: Vec<Out> = st.s.iter_mut().map(|s| Out(s.as_mut_ptr())).collect();
            let (deltas, states, recs) = (&deltas, &states, &sp.dn);
            pool.run(deltas.len() * nv, &|j| {
                let (di, h) = (j / nv, j % nv);
                let (w, rec) = (deltas[di], &recs[di]);
                let bar = w.beta_alpha.rows;
                // SAFETY: head h of layer di is this job's alone
                let m = unsafe { core::slice::from_raw_parts_mut(states[di].0.add(h * dk * dk), dk * dk) };
                // (the first token is in them already)
                for t in 1..n {
                    let conv = &rec.kv[t * conv_ch..(t + 1) * conv_ch];
                    let (beta, decay) = dn_gates(w, &rec.ba[t * bar..(t + 1) * bar], h, nv);
                    let kh = &conv[key_dim + (h % nk) * dk..key_dim + (h % nk + 1) * dk];
                    let vh = &conv[2 * key_dim + h * dk..2 * key_dim + (h + 1) * dk];
                    for j in 0..dk {
                        let row = &mut m[j * dk..(j + 1) * dk];
                        row.iter_mut().for_each(|r| *r *= decay);
                        let delta = (vh[j] - dot_f32(row, kh)) * beta;
                        row.iter_mut().zip(kh).for_each(|(r, k)| *r += k * delta);
                    }
                }
            });
        }
        if n > 0 {
            let v = self.logits.len();
            self.logits.copy_from_slice(&self.all_logits[(n - 1) * v..n * v]);
        }
    }

    fn feed_inner(&mut self, tokens: &[u32], ple_row: &mut dyn FnMut(u64, &mut [u8]), logits: bool, record: bool, pool: &dyn Pool) -> Result<(), String> {
        let c = &self.cfg;
        let n = c.n_embd;
        let hc = c.hc;
        let nb = tokens.len();
        if nb == 0 {
            return Ok(());
        }
        if self.st.pos + nb > MAX_CONTEXT {
            return Err(String::from("the conversation is too long"));
        }
        if tokens.iter().any(|&t| t as usize >= self.embed.rows) {
            return Err(String::from("token out of range"));
        }
        // the residual of each token: hc copies of its embedding
        let mut res = vec![0.0f32; nb * hc * n];
        let mut x = vec![0.0f32; n];
        for (b, &t) in tokens.iter().enumerate() {
            self.embed.dequant(t as usize, &mut x);
            for s in 0..hc {
                res[(b * hc + s) * n..(b * hc + s + 1) * n].copy_from_slice(&x);
            }
        }
        let mut ple_emb: Option<Vec<f32>> = None;
        let mut ai = 0; // attention layer index
        let mut di = 0; // DeltaNet layer index
        for il in 0..c.n_layer {
            let layer = &self.layers[il];
            if let Some(p) = &layer.ple {
                if ple_emb.is_none() {
                    ple_emb = Some(self.ple_embeddings(tokens, ple_row)?);
                }
                let rec = self.spec.as_mut().filter(|_| record).map(|s| &mut s.ple_in);
                timed(8, || ple_apply(c, p, ple_emb.as_ref().unwrap(), &mut res, &mut self.st.ple_hist, pool, rec));
            }
            let (mix, inject) = timed(4, || hc_mix(c, &layer.hc_attn, &res, pool));
            trace(&|| format!("hc_mixed-{}", il), &mix[(nb - 1) * n..]);
            let out = if let Some(a) = &layer.attn {
                let o = timed(5, || attention(c, a, &mix, &mut self.st, ai, pool));
                ai += 1;
                o
            } else {
                let mut rec = DnRec::default();
                let o = timed(6, || deltanet(c, layer.delta.as_ref().unwrap(), &mix, &mut self.st, di, pool, record.then_some(&mut rec)));
                if let Some(s) = self.spec.as_mut().filter(|_| record) {
                    s.dn.push(rec);
                }
                di += 1;
                o
            };
            trace(&|| format!("mixer_out-{}", il), &out[(nb - 1) * n..]);
            timed(17, || hc_combine(c, &mut res, &out, &inject));
            let (mix, inject) = timed(4, || hc_mix(c, &layer.hc_ffn, &res, pool));
            let out = timed(7, || moe(c, layer, il, (&self.fine, self.fine_kind), &mut self.uses, self.experts.as_deref_mut(), &mix, pool))?;
            trace(&|| format!("ffn_out-{}", il), &out[(nb - 1) * n..]);
            timed(17, || hc_combine(c, &mut res, &out, &inject));
            trace(&|| format!("l_last-{}", il), &res[(nb - 1) * hc * n..]);
        }
        if logits && record {
            let (mix, _) = hc_mix(c, &self.head, &res, pool);
            let a = acts(&mix, n);
            self.all_logits.resize(nb * self.output.rows, 0.0);
            timed(9, || scores(pool, &self.output, self.only.as_deref(), &a, &mut self.all_logits));
        } else if logits {
            let last = &res[(nb - 1) * hc * n..];
            let (mix, _) = hc_mix(c, &self.head, last, pool);
            trace(&|| String::from("result_norm"), &mix);
            let a = acts(&mix, n);
            timed(9, || scores(pool, &self.output, self.only.as_deref(), &a, &mut self.logits));
        }
        for &t in tokens {
            self.st.prev = [Some(t), self.st.prev[0]];
        }
        self.st.pos += nb;
        Ok(())
    }

    /// The 16 hashed n-gram rows of each token, one after another.
    fn ple_embeddings(&self, tokens: &[u32], ple_row: &mut dyn FnMut(u64, &mut [u8])) -> Result<Vec<f32>, String> {
        let c = &self.cfg;
        let (_, row_bytes, kind) = self.ple_table.ok_or("the PLE table is missing")?;
        let heads = (c.ple_ngram - 1) * c.ple_per_gram;
        let width = heads * c.ple_dim;
        let mut emb = vec![0.0f32; tokens.len() * width];
        let mut raw = vec![0u8; row_bytes];
        let mut prev = self.st.prev;
        for (b, &token) in tokens.iter().enumerate() {
            let mut ctx = vec![token as u64; c.ple_ngram];
            let mut cut = false;
            for sidx in 1..c.ple_ngram {
                let t = if cut { None } else { prev.get(sidx - 1).copied().flatten() };
                cut = cut || t.is_none() || t == Some(c.ple_eos);
                ctx[sidx] = if cut { c.ple_eos as u64 } else { t.unwrap() as u64 };
            }
            for ng in 2..=c.ple_ngram {
                let mut mixed = ctx[0].wrapping_mul(c.ple_mult[0]);
                for j in 1..ng {
                    mixed ^= ctx[j].wrapping_mul(c.ple_mult[j]);
                }
                let base = (ng - 2) * c.ple_per_gram;
                for g in 0..c.ple_per_gram {
                    let h = base + g;
                    let row = mixed % c.ple_vocab[h] + c.ple_off[h];
                    ple_row(row, &mut raw);
                    let m = Mat { kind, data: &raw, cols: c.ple_dim, rows: 1 };
                    let at = b * width + h * c.ple_dim;
                    m.dequant(0, &mut emb[at..at + c.ple_dim]);
                }
            }
            prev = [Some(token), prev[0]];
        }
        Ok(emb)
    }
}

impl State {
    fn new(c: &Config) -> State {
        let n_attn = c.recurrent[..c.n_layer].iter().filter(|r| !**r).count();
        let n_delta = c.n_layer - n_attn;
        let conv_ch = c.ssm_state * c.ssm_groups * 2 + c.ssm_state * c.ssm_heads;
        State {
            pos: 0,
            prev: [None, None],
            k: (0..n_attn).map(|_| List::new()).collect(),
            v: (0..n_attn).map(|_| List::new()).collect(),
            idx_raw: (0..n_attn).map(|_| List::new()).collect(),
            idx_pool: (0..n_attn).map(|_| List::new()).collect(),
            s: (0..n_delta).map(|_| List::from(vec![0.0; c.ssm_heads * c.ssm_state * c.ssm_state])).collect(),
            conv: (0..n_delta).map(|_| List::from(vec![0.0; (c.ssm_conv - 1) * conv_ch])).collect(),
            ple_hist: vec![0.0; c.ple_conv.saturating_sub(1) * c.ple_ngram * c.n_embd * c.hc],
        }
    }
}

/// Splits `x` into vectors of `len` and quantizes each.
fn acts(x: &[f32], len: usize) -> Vec<Act> {
    timed(10, || acts_(x, len))
}

fn acts_(x: &[f32], len: usize) -> Vec<Act> {
    x.chunks(len)
        .map(|v| {
            let mut a = Act::new(len);
            a.set(v);
            a
        })
        .collect()
}

/// `count` rows of m (which: `row`) times each of several inputs, out[b * rows + r]: the
/// rows' weights are taken apart once, not once for every input. False
/// (and nothing done) where that cannot be.
fn many(m: &Mat, xs: &[Act], count: usize, row: &dyn Fn(usize) -> usize, o: Out) -> bool {
    const ROOM: usize = 32 << 10;
    if xs.len() < 2 || !super::quant::unpacks(m.kind) || m.cols > ROOM || m.cols % 256 != 0 {
        return false;
    }
    let (mut w, mut s, mut mn) = ([0i8; ROOM], [0f32; ROOM / 32], [0f32; ROOM / 32]);
    let (cols, per, rows) = (m.cols, m.cols / 32, m.rows);
    let mut r = 0;
    while r < count {
        let n = (ROOM / cols).min(count - r);
        for k in 0..n {
            super::quant::unpack(m.kind, m.row(row(r + k)), &mut w[k * cols..(k + 1) * cols], &mut s[k * per..(k + 1) * per], &mut mn[k * per..(k + 1) * per]);
        }
        for (b, x) in xs.iter().enumerate() {
            for k in 0..n {
                let v = super::quant::dot_unpacked(m.kind, &w[k * cols..(k + 1) * cols], &s[k * per..(k + 1) * per], &mn[k * per..(k + 1) * per], x);
                // SAFETY: the caller's: (b, r) is its alone
                unsafe { *o.0.add(b * rows + row(r + k)) = v };
            }
        }
        r += n;
    }
    true
}

/// The tokens' scores: `matmul`, or with `only` just those rows.
fn scores(pool: &dyn Pool, m: &Mat, only: Option<&[u32]>, xs: &[Act], out: &mut [f32]) {
    let Some(only) = only else { return matmul(pool, m, xs, out) };
    let rows = m.rows;
    out[..rows * xs.len()].fill(f32::NEG_INFINITY);
    let o = Out(out.as_mut_ptr());
    const ROWS: usize = 32;
    timed(3, || pool.run(only.len().div_ceil(ROWS), &|j| {
        let o = o;
        let mine = &only[j * ROWS..(j * ROWS + ROWS).min(only.len())];
        if mine.iter().all(|&r| (r as usize) < rows) && many(m, xs, mine.len(), &|k| mine[k] as usize, o) {
            return;
        }
        for &r in mine {
            let r = r as usize;
            if r < rows {
                for (b, x) in xs.iter().enumerate() {
                    // SAFETY: row r of every input is this job's alone (a token is listed once)
                    unsafe { *o.0.add(b * rows + r) = super::quant::dot(m.kind, m.row(r), x) };
                }
            }
        }
    }));
}

/// out[b * rows + r] = row r of m times xs[b]; each row is read once.
fn matmul(pool: &dyn Pool, m: &Mat, xs: &[Act], out: &mut [f32]) {
    debug_assert!(out.len() >= m.rows * xs.len());
    matmuls(pool, &mut [(*m, xs, out)]);
}

/// Several products at once, in one hand-out of jobs (fewer waits for the
/// slowest core than one `matmul` each): (matrix, inputs, output).
fn matmuls(pool: &dyn Pool, list: &mut [(Mat, &[Act], &mut [f32])]) {
    // rows per job: up to 32, fewer for a small matrix so that all the
    // cores get some; with several inputs, as many as stay in the nearest
    // cache (about 16 KiB) while each input in turn is multiplied by them
    let chunk = |m: &Mat, inputs: usize| {
        let most = if inputs > 1 { ((16 << 10) / m.row_bytes().max(1)).clamp(1, 32) } else { 32 };
        (m.rows / 16).clamp(1, most)
    };
    let mut starts = Vec::with_capacity(list.len() + 1);
    starts.push(0);
    for (m, x, _) in list.iter() {
        starts.push(starts.last().unwrap() + m.rows.div_ceil(chunk(m, x.len())));
    }
    let parts: Vec<(Mat, &[Act], Out)> = list.iter_mut().map(|(m, x, o)| (*m, *x, Out(o.as_mut_ptr()))).collect();
    let k = match list.first().map(|l| l.0.kind) {
        Some(Kind::F32) => 0,
        Some(Kind::Q4_0) => 1,
        Some(Kind::Q2_0 | Kind::Q2S) => 2,
        _ => 3,
    };
    timed(k, || pool.run(*starts.last().unwrap(), &|j| {
        let i = starts.partition_point(|&s| s <= j) - 1;
        let (m, xs, o) = &parts[i];
        let rows = m.rows;
        let c = chunk(m, xs.len());
        let r0 = (j - starts[i]) * c;
        // input by input: the job's rows stay in the nearest cache, and
        // each input is fetched once (not once for every row)
        let end = (r0 + c).min(rows);
        if many(m, xs, end - r0, &|k| r0 + k, *o) {
            return;
        }
        for (b, x) in xs.iter().enumerate() {
            for r in r0..end {
                // SAFETY: (b, r) of product i belongs to this job alone
                unsafe { *o.0.add(b * rows + r) = super::quant::dot(m.kind, m.row(r), x) };
            }
        }
    }));
}

/// Mixes each token's streams into one vector: (mixed [nb][n], injection
/// weights [nb][hc], empty if the module has none).
fn hc_mix(c: &Config, w: &Hc, res: &[f32], pool: &dyn Pool) -> (Vec<f32>, Vec<f32>) {
    let n = c.n_embd;
    let hc = c.hc;
    let hd = n * hc;
    let nb = res.len() / hd;
    let mut xn = res.to_vec();
    // rms per stream, then the gamma of stream s, w.norm[s * n..]
    let xp = Out(xn.as_mut_ptr());
    timed(12, || pool.run(nb * hc, &|bs| {
        let xp = xp;
        let s = bs % hc;
        // SAFETY: stream bs of token bs / hc is this job's alone
        let v = unsafe { core::slice::from_raw_parts_mut(xp.0.add(bs * n), n) };
        rms_norm(v, Some(&w.norm[s * n..(s + 1) * n]), c.eps);
    }));
    let a = acts(&xn, hd);
    let rows = w.down.rows;
    let mut lo = vec![0.0f32; nb * rows];
    timed(13, || matmul(pool, &w.down, &a, &mut lo));
    let t_lo = now_ns();
    let mut inject = Vec::new();
    let mut lo_act = Vec::with_capacity(nb);
    for b in 0..nb {
        let r = &mut lo[b * rows..(b + 1) * rows];
        r.iter_mut().for_each(|v| *v /= hc as f32);
        if rows > c.hc_lr {
            inject.extend_from_slice(&r[c.hc_lr..]);
        }
        let l: Vec<f32> = r[..c.hc_lr].iter().map(|&v| silu(v)).collect();
        let mut act = Act::new(c.hc_lr);
        act.set(&l);
        lo_act.push(act);
    }
    spent(14, t_lo);
    let mut gate = vec![0.0f32; nb * hd];
    timed(15, || matmul(pool, &w.up, &lo_act, &mut gate));
    let t_mix = now_ns();
    let mut mixed = vec![0.0f32; nb * n];
    const PIECE: usize = 64;
    let pieces = n.div_ceil(PIECE);
    let mp = Out(mixed.as_mut_ptr());
    let (xn, gate) = (&xn, &gate);
    pool.run(nb * pieces, &|j| {
        let mp = mp;
        let (b, i0) = (j / pieces, j % pieces * PIECE);
        let len = PIECE.min(n - i0);
        // SAFETY: this piece of token b's output is this job's alone
        let m = unsafe { core::slice::from_raw_parts_mut(mp.0.add(b * n + i0), len) };
        for s in 0..hc {
            let base = b * hd + s * n + i0;
            let (x, g) = (&xn[base..base + len], &gate[base..base + len]);
            m.iter_mut().zip(x).zip(g).for_each(|((m, x), g)| *m += x * sigmoid(*g));
        }
        m.iter_mut().for_each(|v| *v /= hc as f32);
    });
    spent(16, t_mix);
    (mixed, inject)
}

fn hc_combine(c: &Config, res: &mut [f32], out: &[f32], inject: &[f32]) {
    let n = c.n_embd;
    let hc = c.hc;
    let nb = out.len() / n;
    for b in 0..nb {
        for s in 0..hc {
            let w = 2.0 * sigmoid(inject[b * hc + s]);
            let r = &mut res[(b * hc + s) * n..(b * hc + s + 1) * n];
            for (a, o) in r.iter_mut().zip(&out[b * n..(b + 1) * n]) {
                *a += o * w;
            }
        }
    }
}

/// NEOX order: dimension i turns with i + n_rot/2.
fn rope(c: &Config, x: &mut [f32], pos: usize) {
    let half = c.n_rot / 2;
    for i in 0..half {
        let theta = pos as f32 * powf(c.rope_base, -2.0 * i as f32 / c.n_rot as f32);
        let (sn, cs) = (sinf(theta), cosf(theta));
        let (a, b) = (x[i], x[i + half]);
        x[i] = a * cs - b * sn;
        x[i + half] = a * sn + b * cs;
    }
}

fn attention(c: &Config, w: &Attn, x: &[f32], st: &mut State, ai: usize, pool: &dyn Pool) -> Vec<f32> {
    let n = c.n_embd;
    let hd = c.head_dim;
    let nb = x.len() / n;
    let xa = acts(x, n);
    let (qr, kr, vr, ir) = (w.q.rows, w.k.rows, w.v.rows, w.idx_k.rows);
    let mut qg = vec![0.0f32; nb * qr];
    let mut k = vec![0.0f32; nb * kr];
    let mut v = vec![0.0f32; nb * vr];
    let mut ik = vec![0.0f32; nb * ir];
    matmuls(pool, &mut [(w.q, &xa, &mut qg), (w.k, &xa, &mut k), (w.v, &xa, &mut v), (w.idx_k, &xa, &mut ik)]);
    // the indexer's queries, only if some token sees more than the budget
    let iq = if (st.pos + nb) / KPOOL > BUDGET / KPOOL {
        let mut q = vec![0.0f32; nb * w.idx_q.rows];
        matmul(pool, &w.idx_q, &xa, &mut q);
        q
    } else {
        Vec::new()
    };
    let kv_dim = c.n_head_kv * hd;
    let group = c.n_head / c.n_head_kv;
    let scale = 1.0 / sqrtf(hd as f32);
    let mut out = vec![0.0f32; nb * c.n_head * hd];
    let mut t_core = now_ns();
    for b in 0..nb {
        let pos = st.pos + b;
        let kb = &mut k[b * kr..(b + 1) * kr];
        for h in 0..c.n_head_kv {
            let kh = &mut kb[h * hd..(h + 1) * hd];
            rms_norm(kh, Some(&w.k_norm), c.eps);
            rope(c, kh, pos);
        }
        super::quant::push_halves(&mut st.k[ai], kb);
        super::quant::push_halves(&mut st.v[ai], &v[b * vr..(b + 1) * vr]);
        let iqb = if iq.is_empty() { None } else { Some(&iq[b * w.idx_q.rows..(b + 1) * w.idx_q.rows]) };
        let sel = qsa_select(c, w, &ik[b * ir..(b + 1) * ir], iqb, st, ai, pos);
        let n_ctx = pos + 1;
        let n_seen = sel.as_ref().map_or(n_ctx, |v| v.len());
        let qgb = &qg[b * qr..(b + 1) * qr];
        let ob = Out(out[b * c.n_head * hd..].as_mut_ptr());
        let (ks, vs) = (&st.k[ai], &st.v[ai]);
        let sel = &sel;
        let seen = |i: usize| sel.as_ref().map_or(i, |v| v[i]);
        spent(24, t_core);
        let t1 = now_ns();
        // every head's query
        let nh = c.n_head;
        let mut qs = vec![0.0f32; nh * hd];
        for h in 0..nh {
            let q = &mut qs[h * hd..(h + 1) * hd];
            q.copy_from_slice(&qgb[h * 2 * hd..h * 2 * hd + hd]);
            rms_norm(q, Some(&w.q_norm), c.eps);
            rope(c, q, pos);
        }
        // The keys and values of a long text do not fit the caches, and
        // each is shared by a group of heads: so they are gone through
        // once, a piece of the text at a time for all the heads of a group
        // (and not once for each head).
        const PIECE: usize = 32;
        // (a key or value of one head, as floats)
        const WIDE: usize = 512;
        assert!(hd <= WIDE);
        let pieces = n_seen.div_ceil(PIECE);
        spent(25, t1);
        let t1 = now_ns();
        let mut scores = vec![0.0f32; nh * n_seen];
        let sp = Out(scores.as_mut_ptr());
        let qs = &qs;
        pool.run(c.n_head_kv * pieces, &|j| {
            let sp = sp;
            let (kvh, i0) = (j / pieces, j % pieces * PIECE);
            let mut wide = [0.0f32; WIDE];
            let kt = &mut wide[..hd];
            for i in i0..(i0 + PIECE).min(n_seen) {
                let t = seen(i);
                super::quant::from_halves(&ks[t * kv_dim + kvh * hd..t * kv_dim + (kvh + 1) * hd], kt);
                for h in kvh * group..(kvh + 1) * group {
                    // SAFETY: (h, i) is this job's alone
                    unsafe { *sp.0.add(h * n_seen + i) = dot_f32(&qs[h * hd..(h + 1) * hd], kt) * scale };
                }
            }
        });
        spent(26, t1);
        let t1 = now_ns();
        scores.chunks_mut(n_seen).for_each(softmax);
        spent(27, t1);
        let t1 = now_ns();
        // each job's part of the heads' sums, added up in order afterwards
        let mut parts = vec![0.0f32; pieces * nh * hd];
        let pp = Out(parts.as_mut_ptr());
        let scores = &scores;
        pool.run(c.n_head_kv * pieces, &|j| {
            let pp = pp;
            let (kvh, piece) = (j / pieces, j % pieces);
            let i0 = piece * PIECE;
            let mut wide = [0.0f32; WIDE];
            let vt = &mut wide[..hd];
            for h in kvh * group..(kvh + 1) * group {
                // SAFETY: head h's sum of this piece is this job's alone
                let o = unsafe { core::slice::from_raw_parts_mut(pp.0.add((piece * nh + h) * hd), hd) };
                for i in i0..(i0 + PIECE).min(n_seen) {
                    let p = scores[h * n_seen + i];
                    // most of a long text gets next to no weight from a
                    // head: those values are not fetched
                    if p < 1e-7 {
                        continue;
                    }
                    let t = seen(i);
                    super::quant::from_halves(&vs[t * kv_dim + kvh * hd..t * kv_dim + (kvh + 1) * hd], vt);
                    o.iter_mut().zip(vt.iter()).for_each(|(a, b)| *a += p * b);
                }
            }
        });
        spent(28, t1);
        let t1 = now_ns();
        // SAFETY: this token's part of the output
        let o = unsafe { core::slice::from_raw_parts_mut(ob.0, nh * hd) };
        o.fill(0.0);
        for part in parts.chunks(nh * hd) {
            o.iter_mut().zip(part).for_each(|(a, b)| *a += b);
        }
        for h in 0..nh {
            let gate = &qgb[h * 2 * hd + hd..(h + 1) * 2 * hd];
            o[h * hd..(h + 1) * hd].iter_mut().zip(gate).for_each(|(a, g)| *a *= sigmoid(*g));
        }
        spent(29, t1);
        t_core = now_ns();
    }
    spent(20, t_core);
    let oa = acts(&out, c.n_head * hd);
    let mut y = vec![0.0f32; nb * n];
    matmul(pool, &w.o, &oa, &mut y);
    y
}

fn deltanet(c: &Config, w: &Delta, x: &[f32], st: &mut State, di: usize, pool: &dyn Pool, rec: Option<&mut DnRec>) -> Vec<f32> {
    let n = c.n_embd;
    let nb = x.len() / n;
    let dk = c.ssm_state; // 128, also the value head size
    let nk = c.ssm_groups; // 16 key heads
    let nv = c.ssm_heads; // 32 value heads
    let key_dim = dk * nk;
    let conv_ch = key_dim * 2 + dk * nv;
    let xa = acts(x, n);
    let zr = w.qkvz.rows;
    let mut qkvz = vec![0.0f32; nb * zr];
    let bar = w.beta_alpha.rows;
    let mut ba_all = vec![0.0f32; nb * bar];
    matmuls(pool, &mut [(w.qkvz, &xa, &mut qkvz), (w.beta_alpha, &xa, &mut ba_all)]);
    let kc = c.ssm_conv;
    let scale = 1.0 / sqrtf(dk as f32);
    let mut out = vec![0.0f32; nb * nv * dk];
    // first every token's convolution (q, k, v of each), then the heads'
    // states, each head going through the tokens on its own
    let t_conv = now_ns();
    let mut convs = vec![0.0f32; nb * conv_ch];
    for b in 0..nb {
        let qkvz = &qkvz[b * zr..(b + 1) * zr];
        let conv = &mut convs[b * conv_ch..(b + 1) * conv_ch];
        // the causal convolution over the last `ssm_conv` inputs
        let hist = &mut st.conv[di];
        {
            const PIECE: usize = 128;
            let cp = Out(conv.as_mut_ptr());
            let hist = &*hist;
            pool.run(conv_ch.div_ceil(PIECE), &|j| {
                let cp = cp;
                let c0 = j * PIECE;
                let len = PIECE.min(conv_ch - c0);
                // SAFETY: these channels are this job's alone
                let o = unsafe { core::slice::from_raw_parts_mut(cp.0.add(c0), len) };
                for (i, o) in o.iter_mut().enumerate() {
                    let ch = c0 + i;
                    let wt = &w.conv[ch * kc..(ch + 1) * kc];
                    let mut sum = wt[kc - 1] * qkvz[ch];
                    for k in 0..kc - 1 {
                        sum += wt[k] * hist[k * conv_ch + ch];
                    }
                    *o = sum;
                }
                o.iter_mut().for_each(|v| *v = silu(*v));
            });
        }
        hist.copy_within(conv_ch.., 0);
        let last = (kc - 2) * conv_ch;
        hist[last..last + conv_ch].copy_from_slice(&qkvz[..conv_ch]);
        let (q, rest) = conv.split_at_mut(key_dim);
        let k = &mut rest[..key_dim];
        for h in 0..nk {
            for t in [&mut q[h * dk..(h + 1) * dk], &mut k[h * dk..(h + 1) * dk]] {
                let ss: f32 = t.iter().map(|a| a * a).sum();
                let r = 1.0 / sqrtf(ss + c.eps);
                t.iter_mut().for_each(|a| *a *= r);
            }
        }
    }
    spent(18, t_conv);
    let t_recur = now_ns();
    {
        // when recording, the states take only the first token (which is
        // kept in any case): for the others each head works on a copy,
        // and `Model::accept` brings the states forward afterwards
        let keep = rec.is_none();
        let sp = Out(st.s[di].as_mut_ptr());
        let op = Out(out.as_mut_ptr());
        let (convs, qkvz, ba_all) = (&convs, &qkvz, &ba_all);
        pool.run(nv, &|h| {
            let (sp, op) = (sp, op);
            // SAFETY: head h owns its state matrix and its parts of `out`
            let state = unsafe { core::slice::from_raw_parts_mut(sp.0.add(h * dk * dk), dk * dk) };
            let one = |m: &mut [f32], b: usize| {
                // SAFETY: as above
                let o = unsafe { core::slice::from_raw_parts_mut(op.0.add((b * nv + h) * dk), dk) };
                let ba = &ba_all[b * bar..(b + 1) * bar];
                let conv = &convs[b * conv_ch..(b + 1) * conv_ch];
                let z = &qkvz[b * zr + conv_ch..(b + 1) * zr];
                let (beta, decay) = dn_gates(w, ba, h, nv);
                let qh = &conv[(h % nk) * dk..(h % nk + 1) * dk];
                let kh = &conv[key_dim + (h % nk) * dk..key_dim + (h % nk + 1) * dk];
                let vh = &conv[2 * key_dim + h * dk..2 * key_dim + (h + 1) * dk];
                for j in 0..dk {
                    let row = &mut m[j * dk..(j + 1) * dk];
                    row.iter_mut().for_each(|r| *r *= decay);
                    let delta = (vh[j] - dot_f32(row, kh)) * beta;
                    row.iter_mut().zip(kh).for_each(|(r, k)| *r += k * delta);
                    o[j] = dot_f32(row, qh) * scale;
                }
                // gated norm: rms over the head, weight, sigmoid of z
                rms_norm(o, Some(&w.norm), c.eps);
                for j in 0..dk {
                    o[j] *= sigmoid(z[h * dk + j]);
                }
            };
            one(state, 0);
            if nb > 1 && keep {
                (1..nb).for_each(|b| one(state, b));
            } else if nb > 1 {
                let mut copy = state.to_vec();
                (1..nb).for_each(|b| one(&mut copy, b));
            }
        });
    }
    spent(19, t_recur);
    let oa = acts(&out, nv * dk);
    let mut y = vec![0.0f32; nb * n];
    matmul(pool, &w.out, &oa, &mut y);
    if let Some(r) = rec {
        r.conv_in = (0..nb).flat_map(|b| qkvz[b * zr..b * zr + conv_ch].iter().copied()).collect();
        r.kv = convs;
        r.ba = ba_all;
    }
    y
}

/// A head's gates for one token: how much of the new value it takes, and
/// how much of its state it keeps.
fn dn_gates(w: &Delta, ba: &[f32], h: usize, nv: usize) -> (f32, f32) {
    (sigmoid(ba[h]), expf(softplus(ba[nv + h] + w.dt[h]) * w.a[h]))
}

/// What a DeltaNet layer did with the tokens of `Model::verify`: each
/// token's convolution input and output (q, k, v) and gate values.
#[derive(Default)]
struct DnRec {
    conv_in: Vec<f32>,
    kv: Vec<f32>,
    ba: Vec<f32>,
}

/// The state before `Model::verify`, and what is needed to go on from it
/// with only the first of the tokens.
struct Spec {
    tokens: Vec<u32>,
    pos: usize,
    prev: [Option<u32>; 2],
    ple_hist: Vec<f32>,
    /// each token's input to the PLE convolution's history
    ple_in: Vec<f32>,
    conv: Vec<List<f32>>,
    dn: Vec<DnRec>,
}

/// The signs (+1 or -1) of a layer's rotation; kind 0: before gate and
/// up, 1: before down. The file's writer drew them the same way.
fn had_signs(seed: u32, layer: usize, kind: u64, n: usize) -> Vec<f32> {
    let mut s = ((seed as u64) << 32) ^ (layer as u32 as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ kind.wrapping_mul(0xBF58476D1CE4E5B9);
    (0..n)
        .map(|_| {
            s = s.wrapping_add(0x9E3779B97F4A7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
            z ^= z >> 31;
            if z & 1 != 0 { -1.0 } else { 1.0 }
        })
        .collect()
}

/// x = H (signs * x) in blocks of 128, H the Hadamard matrix / sqrt(128).
fn had_rotate(x: &mut [f32], signs: &[f32]) {
    x.iter_mut().zip(signs).for_each(|(x, s)| *x *= s);
    for b in x.chunks_exact_mut(128) {
        let mut len = 1;
        while len < 128 {
            for i in (0..128).step_by(2 * len) {
                for j in i..i + len {
                    let (p, q) = (b[j], b[j + len]);
                    b[j] = p + q;
                    b[j + len] = p - q;
                }
            }
            len *= 2;
        }
        b.iter_mut().for_each(|v| *v *= 0.08838834764831845);
    }
}

fn moe<'a>(c: &Config, w: &Layer<'a>, il: usize, finer: (&[[usize; 3]], Kind), uses: &mut [u32], ex: Option<&mut (dyn Experts + Send + 'a)>, x: &[f32], pool: &dyn Pool) -> Result<Vec<f32>, String> {
    let n = c.n_embd;
    let ff = c.n_ff_exp;
    let nb = x.len() / n;
    let xa = acts(x, n);
    let ne = c.n_expert;
    let mut probs = vec![0.0f32; nb * ne];
    matmul(pool, &w.router, &xa, &mut probs);
    let mut sg = vec![0.0f32; nb];
    matmul(pool, &w.shared_gate, &xa, &mut sg);
    // which tokens go to which expert, with what weight
    let t_route = now_ns();
    let mut users: Vec<Vec<(usize, f32)>> = vec![Vec::new(); ne];
    for b in 0..nb {
        let p = &mut probs[b * ne..(b + 1) * ne];
        softmax(p);
        let mut order: Vec<usize> = (0..ne).collect();
        order.sort_by(|&a, &bb| p[bb].partial_cmp(&p[a]).unwrap_or(core::cmp::Ordering::Equal));
        let chosen = &order[..c.n_expert_used];
        let total: f32 = chosen.iter().map(|&e| p[e]).sum();
        for &e in chosen {
            if let Some(u) = uses.get_mut(il * ne + e) {
                *u += 1;
            }
            users[e].push((b, p[e] / total));
        }
    }
    let mut y = vec![0.0f32; nb * n];
    // the routed experts, then the shared one (all tokens, gate sigmoid(sg)):
    // every expert's gate and up in one go, then every down
    let mut work: Vec<(usize, Vec<(usize, f32)>)> = Vec::new();
    for e in 0..=ne {
        if e < ne {
            if !users[e].is_empty() {
                work.push((e, core::mem::take(&mut users[e])));
            }
        } else {
            work.push((e, (0..nb).map(|b| (b, sigmoid(sg[b]))).collect()));
        }
    }
    // experts that are not in memory as whole tensors: asked for now
    // an expert of which there is a finer copy to use
    let fine = |e: usize| e < ne && finer.0.get(il * ne + e).is_some_and(|f| f[0] != 0);
    let fetched: Vec<[*const u8; 3]> = if w.gate_exps.data.is_empty() {
        let which: Vec<usize> = work.iter().map(|w| w.0).filter(|&e| e < ne && !fine(e)).collect();
        ex.ok_or(String::from("the model's experts are not loaded"))?.get(il, &which)?
    } else {
        Vec::new()
    };
    let order: Vec<usize> = work.iter().map(|w| w.0).filter(|&e| !fine(e)).collect();
    let mats = |e: usize| -> (Mat, Mat, Mat) {
        if fine(e) {
            let f = finer.0[il * ne + e];
            let m = |k: usize, cols: usize, rows: usize| {
                let mut m = Mat { kind: finer.1, data: &[], cols, rows };
                // SAFETY: `finer`'s caller keeps these rows for the model's life
                m.data = unsafe { core::slice::from_raw_parts(f[k] as *const u8, rows * m.row_bytes()) };
                m
            };
            (m(0, n, ff), m(1, n, ff), m(2, ff, n))
        } else if e < ne && !fetched.is_empty() {
            let p = fetched[order.iter().position(|&o| o == e).unwrap()];
            let m = |k: usize, from: &Mat<'a>, rows: usize| Mat {
                kind: from.kind,
                // SAFETY: `get` read these rows, and keeps them until its next call
                data: unsafe { core::slice::from_raw_parts(p[k], rows * from.row_bytes()) },
                cols: from.cols,
                rows,
            };
            (m(0, &w.gate_exps, ff), m(1, &w.up_exps, ff), m(2, &w.down_exps, n))
        } else if e < ne {
            (w.gate_exps.part(e * ff, ff), w.up_exps.part(e * ff, ff), w.down_exps.part(e * n, n))
        } else {
            (w.gate_sh, w.up_sh, w.down_sh)
        }
    };
    spent(21, t_route);
    let t_in = now_ns();
    // the routed experts may want the input rotated
    let xr = if w.had_in.is_empty() {
        Vec::new()
    } else {
        let mut r = x.to_vec();
        r.chunks_exact_mut(n).for_each(|t| had_rotate(t, &w.had_in));
        acts(&r, n)
    };
    let ins: Vec<Vec<Act>> = work
        .iter()
        .map(|&(e, ref who)| who.iter().map(|&(b, _)| if e < ne && !fine(e) && !xr.is_empty() { xr[b].clone() } else { xa[b].clone() }).collect())
        .collect();
    let mut gs: Vec<Vec<f32>> = work.iter().map(|(_, who)| vec![0.0f32; who.len() * ff]).collect();
    let mut us: Vec<Vec<f32>> = gs.clone();
    {
        let mut list: Vec<(Mat, &[Act], &mut [f32])> = Vec::new();
        for (((&(e, _), x), g), u) in work.iter().zip(&ins).zip(gs.iter_mut()).zip(us.iter_mut()) {
            let (gm, um, _) = mats(e);
            list.push((gm, x, g));
            list.push((um, x, u));
        }
        spent(22, t_in);
        matmuls(pool, &mut list);
    }
    let t_act = now_ns();
    // silu(gate) * up of every (expert, token), each a job
    let mut hs: Vec<Vec<Act>> = gs.iter().map(|g| (0..g.len() / ff).map(|_| Act::new(ff)).collect()).collect();
    {
        let mut slots: Vec<(Out, *mut Act, usize, bool)> = Vec::new();
        for (((g, u), h), &(e, _)) in gs.iter_mut().zip(&us).zip(hs.iter_mut()).zip(&work) {
            for (i, a) in h.iter_mut().enumerate() {
                slots.push((Out(g[i * ff..].as_mut_ptr()), a as *mut Act, u[i * ff..].as_ptr() as usize, e < ne && !fine(e) && !w.had_mid.is_empty()));
            }
        }
        struct Slots(Vec<(Out, *mut Act, usize, bool)>);
        // SAFETY: each job takes one slot, and the slots do not overlap
        unsafe impl Sync for Slots {}
        let slots = Slots(slots);
        pool.run(slots.0.len(), &|j| {
            let slots = &slots;
            let (g, a, u, turn) = &slots.0[j];
            // SAFETY: slot j is this job's alone
            let (g, a, u) = unsafe { (core::slice::from_raw_parts_mut(g.0, ff), &mut **a, core::slice::from_raw_parts(*u as *const f32, ff)) };
            g.iter_mut().zip(u).for_each(|(g, u)| *g = silu(*g) * u);
            if *turn {
                had_rotate(g, &w.had_mid);
            }
            a.set(g);
        });
    }
    let mut ds: Vec<Vec<f32>> = work.iter().map(|(_, who)| vec![0.0f32; who.len() * n]).collect();
    spent(22, t_act);
    {
        let mut list: Vec<(Mat, &[Act], &mut [f32])> = Vec::new();
        for ((&(e, _), h), d) in work.iter().zip(&hs).zip(ds.iter_mut()) {
            list.push((mats(e).2, h, d));
        }
        matmuls(pool, &mut list);
    }
    let t_sum = now_ns();
    for ((_, who), d) in work.iter().zip(&ds) {
        for (i, &(b, wt)) in who.iter().enumerate() {
            y[b * n..(b + 1) * n].iter_mut().zip(&d[i * n..(i + 1) * n]).for_each(|(y, d)| *y += d * wt);
        }
    }
    spent(23, t_sum);
    Ok(y)
}

fn ple_apply(c: &Config, w: &Ple, emb: &[f32], res: &mut [f32], hist: &mut [f32], pool: &dyn Pool, mut rec: Option<&mut Vec<f32>>) {
    let n = c.n_embd;
    let hc = c.hc;
    let hd = n * hc;
    let width = w.key.cols;
    let nb = emb.len() / width;
    let ea = acts(emb, width);
    let kr = w.key.rows;
    let mut key_all = vec![0.0f32; nb * kr];
    matmul(pool, &w.key, &ea, &mut key_all);
    let mut value_all = vec![0.0f32; nb * n];
    matmul(pool, &w.value, &ea, &mut value_all);
    let kern = c.ple_conv;
    let dil = c.ple_ngram;
    let h = (kern - 1) * dil; // history length
    let mut gated = vec![0.0f32; hd];
    for b in 0..nb {
        let key = &mut key_all[b * kr..(b + 1) * kr];
        let value = &value_all[b * n..(b + 1) * n];
        let resb = &mut res[b * hd..(b + 1) * hd];
        for st in 0..hc {
            let r = st * n..(st + 1) * n;
            rms_norm(&mut key[r.clone()], Some(&w.norm_key[r.clone()]), c.eps);
            let mut q = resb[r.clone()].to_vec();
            rms_norm(&mut q, Some(&w.norm_query[r.clone()]), c.eps);
            let sc = key[r.clone()].iter().zip(&q).map(|(a, b)| a * b).sum::<f32>() / sqrtf(n as f32);
            let mag = sqrtf(sc.abs().max(1e-6));
            let sign = if sc > 0.0 {
                1.0
            } else if sc < 0.0 {
                -1.0
            } else {
                0.0
            };
            let gate = sigmoid(sign * mag);
            for i in 0..n {
                gated[st * n + i] = value[i] * gate;
            }
        }
        let mut normed = gated.clone();
        for st in 0..hc {
            let r = st * n..(st + 1) * n;
            rms_norm(&mut normed[r.clone()], Some(&w.norm_conv[r]), c.eps);
        }
        // depthwise causal convolution, dilated by the n-gram size:
        // out[ch] = sum_k w[ch][k] * x[ch][t - (K-1-k)*dil]
        for ch in 0..hd {
            let wt = &w.conv[ch * kern..(ch + 1) * kern];
            let mut sum = wt[kern - 1] * normed[ch];
            for k in 0..kern - 1 {
                let back = (kern - 1 - k) * dil; // 1..=h steps back
                sum += wt[k] * hist[(h - back) * hd + ch];
            }
            resb[ch] += gated[ch] + silu(sum);
        }
        hist.copy_within(hd.., 0);
        hist[(h - 1) * hd..].copy_from_slice(&normed);
        if let Some(r) = rec.as_mut() {
            r.extend_from_slice(&normed);
        }
    }
}

const KPOOL: usize = 4;
const BUDGET: usize = 2048;

/// Keeps the indexer's keys up to date (`raw`: this token's raw key) and,
/// when the token sees more blocks than the budget, picks the positions it
/// attends to (`iq`: its indexer queries, given then).
fn qsa_select(c: &Config, w: &Attn, raw: &[f32], iq: Option<&[f32]>, st: &mut State, ai: usize, pos: usize) -> Option<Vec<usize>> {
    let d = w.idx_k.rows; // 128
    st.idx_raw[ai].extend_from_slice(raw);
    if (pos + 1) % KPOOL == 0 {
        // a block is complete: mean of the raw keys, normed, turned to its first position
        let first = pos + 1 - KPOOL;
        let mut k = vec![0.0f32; d];
        for t in first..=pos {
            for (a, b) in k.iter_mut().zip(&st.idx_raw[ai][t * d..(t + 1) * d]) {
                *a += b;
            }
        }
        k.iter_mut().for_each(|a| *a /= KPOOL as f32);
        rms_norm(&mut k, Some(&w.idx_k_norm), c.eps);
        rope(c, &mut k, first);
        st.idx_pool[ai].extend_from_slice(&k);
    }
    let visible = (pos + 1) / KPOOL;
    let top = BUDGET / KPOOL;
    if visible <= top {
        return None;
    }
    let mut q = iq?.to_vec();
    let heads = q.len() / d;
    for h in 0..heads {
        let qh = &mut q[h * d..(h + 1) * d];
        rms_norm(qh, Some(&w.idx_q_norm), c.eps);
        rope(c, qh, pos);
    }
    let scale = 1.0 / sqrtf(d as f32);
    let mut scores: Vec<(f32, usize)> = (0..visible)
        .map(|b| {
            let kb = &st.idx_pool[ai][b * d..(b + 1) * d];
            let mut sc = 0.0f32;
            for h in 0..heads {
                let dot = dot_f32(&q[h * d..(h + 1) * d], kb);
                sc += dot.max(0.0) * scale;
            }
            (sc, b)
        })
        .collect();
    scores.select_nth_unstable_by(top - 1, |a, b| b.0.partial_cmp(&a.0).unwrap_or(core::cmp::Ordering::Equal));
    let mut sel: Vec<usize> = Vec::with_capacity(top * KPOOL + KPOOL);
    for &(_, b) in &scores[..top] {
        sel.extend(b * KPOOL..(b + 1) * KPOOL);
    }
    sel.extend(visible * KPOOL..=pos);
    sel.sort_unstable();
    Some(sel)
}
