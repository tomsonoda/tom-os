// SPDX-License-Identifier: GPL-2.0-only
//! Runs the kernel's language model engine on this computer, to compare it
//! with llama.cpp before it goes to the phone:
//!
//!   cd rust && rustc --edition 2024 -O --cfg host ../tests/host/llm_run.rs -o ../build/llm_run
//!   build/llm_run MODEL.gguf 248044,9707,11 [tokens to generate] [threads]
//!
//! Prints the five best next tokens after the prompt, then generates
//! greedily and prints the token ids.
#![allow(dead_code)]
extern crate alloc;

#[path = "../../rust/src/llm/mod.rs"]
mod llm;
#[path = "../../rust/src/json.rs"]
mod json;

use llm::qwen4::{Model, Pool};
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Worker threads that spin waiting for work: each `run` hands out job
/// numbers until they are used up (the kernel's arch smp works the same way).
struct Threads {
    s: &'static Shared,
}

struct Shared {
    data: AtomicUsize,
    vtable: AtomicUsize,
    generation: AtomicUsize,
    next: AtomicUsize,
    count: AtomicUsize,
    done: AtomicUsize,
    active: AtomicUsize,
}

type Job<'a> = &'a (dyn Fn(usize) + Sync);

impl Threads {
    fn new(n: usize) -> Threads {
        let z = || AtomicUsize::new(0);
        let s: &'static Shared = Box::leak(Box::new(Shared {
            data: z(), vtable: z(), generation: z(), next: z(), count: z(), done: z(), active: z(),
        }));
        for _ in 1..n {
            std::thread::spawn(move || {
                let mut seen = 0;
                loop {
                    let g = s.generation.load(Ordering::Acquire);
                    if g == seen {
                        std::hint::spin_loop();
                        continue;
                    }
                    seen = g;
                    // SeqCst: with `run`'s count store and active load, either this core
                    // sees the count cleared or `run` sees it active
                    s.active.fetch_add(1, Ordering::SeqCst);
                    work(s);
                    s.active.fetch_sub(1, Ordering::AcqRel);
                }
            });
        }
        Threads { s }
    }
}

fn work(s: &Shared) {
    let n = s.count.load(Ordering::SeqCst);
    let (d, v) = (s.data.load(Ordering::Acquire), s.vtable.load(Ordering::Acquire));
    // a late worker sees no job: it must not take a number of the next one
    if n == 0 || d == 0 {
        return;
    }
    // SAFETY: `run` keeps the closure alive while a worker is active
    let f: Job = unsafe { std::mem::transmute::<(usize, usize), Job>((d, v)) };
    loop {
        let i = s.next.fetch_add(1, Ordering::AcqRel);
        if i >= n {
            break;
        }
        f(i);
        s.done.fetch_add(1, Ordering::AcqRel);
    }
}

impl Pool for Threads {
    fn run(&self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        let s = self.s;
        if n <= 1 {
            (0..n).for_each(f);
            return;
        }
        // SAFETY: only used by the workers for the duration of this call
        let (d, v): (usize, usize) = unsafe { std::mem::transmute::<Job, (usize, usize)>(f) };
        s.data.store(d, Ordering::Release);
        s.vtable.store(v, Ordering::Release);
        s.done.store(0, Ordering::Release);
        s.next.store(0, Ordering::Release);
        s.count.store(n, Ordering::Release);
        s.generation.fetch_add(1, Ordering::AcqRel);
        work(s);
        let t0 = Instant::now();
        let mut said = false;
        while s.done.load(Ordering::Acquire) < n {
            std::hint::spin_loop();
            if !said && t0.elapsed().as_secs() > 5 {
                said = true;
                eprintln!("STUCK n={} done={} next={} count={} active={} gen={}", n, s.done.load(Ordering::SeqCst), s.next.load(Ordering::SeqCst), s.count.load(Ordering::SeqCst), s.active.load(Ordering::SeqCst), s.generation.load(Ordering::SeqCst));
            }
        }
        s.count.store(0, Ordering::SeqCst);
        while s.active.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    if args[2] == "tok" {
        // tokenize each following argument (\n written as \\n)
        let mut head = Vec::new();
        File::open(path).unwrap().take(16 << 20).read_to_end(&mut head).unwrap();
        let h = llm::gguf::parse(&head).unwrap();
        let t0 = Instant::now();
        let tk = llm::tokenizer::Tokenizer::new(&h).unwrap();
        eprintln!("tokenizer ready in {:.2} s", t0.elapsed().as_secs_f32());
        for text in &args[3..] {
            let text = text.replace("\\n", "\n");
            let ids = tk.encode(text.as_bytes());
            println!("{}", ids.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(","));
            assert_eq!(tk.decode(&ids), text.as_bytes());
        }
        return;
    }
    if args[2] == "chat" {
        return chat(path, &args);
    }
    let tokens: Vec<u32> = args[2].split(',').map(|t| t.trim().parse().unwrap()).collect();
    let n_gen: usize = args.get(3).map(|v| v.parse().unwrap()).unwrap_or(8);
    let threads: usize = args.get(4).map(|v| v.parse().unwrap()).unwrap_or(8);

    let mut f = File::open(path).unwrap();
    let mut head = vec![0u8; 16 << 20];
    f.read_exact(&mut head).unwrap();
    let h = llm::gguf::parse(&head).unwrap();
    let ple = h.tensor("per_layer_token_embd.weight").map(|t| t.offset).unwrap_or(u64::MAX);
    let trunk = h.tensors.iter().filter(|t| t.offset < ple).map(|t| t.offset + t.bytes() as u64).max().unwrap();
    let t0 = Instant::now();
    let mut data = vec![0u8; trunk as usize];
    f.read_exact_at(&mut data, 0).unwrap();
    eprintln!("read {} MiB in {:.1} s", trunk >> 20, t0.elapsed().as_secs_f32());
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    let mut m = Model::new(&h, data).unwrap();
    place_room(&mut m);
    fn show(name: &str, v: &[f32]) {
        let n = v.len();
        println!("{:<16} {:>10.4} {:>10.4} {:>10.4} ... {:>10.4} {:>10.4} {:>10.4}  sum = {:.6}", name, v[0], v[1], v[2], v[n - 3], v[n - 2], v[n - 1], v.iter().sum::<f32>());
    }
    if std::env::var("LLM_TRACE").is_ok() {
        // SAFETY: before the engine runs
        unsafe { llm::qwen4::TRACE = Some(show) };
    }
    let pool = Threads::new(threads);
    let (ple_off, row_bytes, _) = m.ple_table.unwrap();
    let mut ple_row = |row: u64, out: &mut [u8]| {
        f.read_exact_at(out, ple_off + row * row_bytes as u64).unwrap();
    };
    let t0 = Instant::now();
    if std::env::var("LLM_STEP").is_ok() {
        for (i, &t) in tokens.iter().enumerate() {
            m.step(t, &mut ple_row, i + 1 == tokens.len(), &pool).unwrap();
        }
    } else if let Ok(back) = std::env::var("LLM_BACK") {
        // LLM_BACK=k:ids: the first k tokens, a mark, a detour through
        // other tokens (ids), back to the mark, and the rest; then a reset,
        // the detour once more and the whole again from the beginning:
        // the same as reading the tokens alone
        let (k, other) = back.split_once(':').unwrap();
        let k: usize = k.parse().unwrap();
        let other: Vec<u32> = other.split(',').map(|t| t.trim().parse().unwrap()).collect();
        m.feed(&tokens[..k], &mut ple_row, false, &pool).unwrap();
        let mark = m.mark(None);
        m.feed(&other, &mut ple_row, true, &pool).unwrap();
        m.back_to(&mark);
        m.feed(&tokens[k..], &mut ple_row, true, &pool).unwrap();
        let once: Vec<f32> = m.logits.clone();
        m.reset();
        m.feed(&other, &mut ple_row, true, &pool).unwrap();
        m.reset();
        m.feed(&tokens[..k], &mut ple_row, false, &pool).unwrap();
        m.feed(&tokens[k..], &mut ple_row, true, &pool).unwrap();
        assert!(once == m.logits, "after going back the scores are not the same");
        eprintln!("going back to a mark and a reset: the same scores");
    } else {
        m.feed(&tokens, &mut ple_row, true, &pool).unwrap();
    }
    let dt = t0.elapsed().as_secs_f32();
    eprintln!("prompt: {} tokens in {:.2} s ({:.2} tok/s)", tokens.len(), dt, tokens.len() as f32 / dt);
    let top = |l: &[f32]| {
        let mut idx: Vec<usize> = (0..l.len()).collect();
        idx.sort_by(|&a, &b| l[b].partial_cmp(&l[a]).unwrap());
        idx[..5].iter().map(|&i| format!("{}:{:.3}", i, l[i])).collect::<Vec<_>>().join(" ")
    };
    println!("top {}", top(&m.logits));
    let mut out = Vec::new();
    let t0 = Instant::now();
    for i in 0..n_gen {
        if i > 0 && std::env::var("LLM_TOPS").is_ok() {
            println!("top {}", top(&m.logits));
        }
        let next = (0..m.logits.len()).max_by(|&a, &b| m.logits[a].partial_cmp(&m.logits[b]).unwrap()).unwrap() as u32;
        out.push(next);
        m.step(next, &mut ple_row, true, &pool).unwrap();
    }
    let dt = t0.elapsed().as_secs_f32();
    eprintln!("generated {} tokens in {:.2} s ({:.2} tok/s)", n_gen, dt, n_gen as f32 / dt);
    for (i, n) in llm::qwen4::PROF_NAMES.iter().enumerate() {
        let ns = llm::qwen4::PROF[i].load(Ordering::Relaxed);
        if ns > 0 {
            eprintln!("  {:<10} {:>8.3} s", n, ns as f64 / 1e9);
        }
    }
    println!("gen {}", out.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(","));
    let tk = llm::tokenizer::Tokenizer::new(&h).unwrap();
    println!("text {}", String::from_utf8_lossy(&tk.decode(&out)));
}

/// llm_run MODEL chat REQUEST.json [most tokens] [threads]: answers a chat
/// request as the phone does, and prints the reply (JSON) and the speed.
fn chat(path: &str, args: &[String]) {
    let request = std::fs::read(&args[3]).unwrap();
    let most: usize = args.get(4).map(|v| v.parse().unwrap()).unwrap_or(4096);
    let threads: usize = args.get(5).map(|v| v.parse().unwrap()).unwrap_or(8);
    let mut f = File::open(path).unwrap();
    let mut head = vec![0u8; 16 << 20];
    f.read_exact(&mut head).unwrap();
    let h = llm::gguf::parse(&head).unwrap();
    let ple = h.tensor("per_layer_token_embd.weight").map(|t| t.offset).unwrap_or(u64::MAX);
    let trunk = h.tensors.iter().filter(|t| t.offset < ple).map(|t| t.offset + t.bytes() as u64).max().unwrap();
    let mut data = vec![0u8; trunk as usize];
    f.read_exact_at(&mut data, 0).unwrap();
    let data: &'static [u8] = Box::leak(data.into_boxed_slice());
    // LLM_CACHE_MB: as on the phone, the routed experts are read from the
    // file when needed, and this much memory keeps them
    let cache_mb: Option<usize> = std::env::var("LLM_CACHE_MB").ok().map(|v| v.parse().unwrap());
    let mut m = match cache_mb {
        None => Model::new(&h, data).unwrap(),
        Some(_) => Model::with(&h, &|t| (!t.name.contains("_exps.")).then(|| &data[t.offset as usize..t.offset as usize + t.bytes()])).unwrap(),
    };
    if let Some(mb) = cache_mb {
        let mem: &'static mut [u8] = Box::leak(vec![0u8; mb << 20].into_boxed_slice());
        let f2 = File::open(path).unwrap();
        let read = move |off: u64, to: *mut u8, n: usize| -> Result<(), String> {
            // SAFETY: the cache's own memory
            f2.read_exact_at(unsafe { std::slice::from_raw_parts_mut(to, n) }, off).map_err(|e| e.to_string())
        };
        let c = llm::experts::Cache::new(&h, m.cfg.n_layer, m.cfg.n_expert, &[(mem.as_ptr() as usize, mem.len())], 4096, read).unwrap();
        eprintln!("experts from the file; room for {} of {}", c.places(), m.cfg.n_layer * m.cfg.n_expert);
        m.experts = Some(Box::new(c));
    }
    place_room(&mut m);
    // LLM_FINE: files (separated by ',') with a finer copy of the routed
    // experts; LLM_FINE_SET: which experts use it, "all" (default) or a
    // file of "layer expert" lines
    if let Ok(files) = std::env::var("LLM_FINE") {
        let mut fine_data: std::collections::HashMap<String, (llm::gguf::Kind, &'static [u8])> = Default::default();
        for file in files.split(',') {
            let f2 = File::open(file).unwrap();
            let mut head2 = vec![0u8; 16 << 20];
            f2.read_exact_at(&mut head2, 0).unwrap();
            let h2 = llm::gguf::parse(&head2).unwrap();
            for t in h2.tensors.iter().filter(|t| t.name.contains("_exps.")) {
                let mut d = vec![0u8; t.bytes()];
                f2.read_exact_at(&mut d, t.offset).unwrap();
                fine_data.insert(t.name.clone(), (t.kind, &*Box::leak(d.into_boxed_slice())));
            }
        }
        let ne = m.cfg.n_expert;
        let chosen: Vec<(usize, usize)> = match std::env::var("LLM_FINE_SET") {
            Ok(list) if list != "all" => std::fs::read_to_string(list)
                .unwrap()
                .lines()
                .map(|line| {
                    let mut p = line.split_whitespace().map(|v| v.parse::<usize>().unwrap());
                    (p.next().unwrap(), p.next().unwrap())
                })
                .collect(),
            _ => (0..m.cfg.n_layer).flat_map(|l| (0..ne).map(move |e| (l, e))).collect(),
        };
        let mut n = 0;
        for &(l, e) in &chosen {
            let part = |name: &str| fine_data.get(&format!("blk.{l}.ffn_{name}_exps.weight")).map(|&(k, d)| (k, d[e * (d.len() / ne)..].as_ptr()));
            if let (Some(g), Some(u), Some(d)) = (part("gate"), part("up"), part("down")) {
                m.finer(l, e, g.0, [g.1, u.1, d.1]);
                n += 1;
            }
        }
        eprintln!("finer experts: {n} of {}", m.cfg.n_layer * ne);
    }
    // LLM_FINE_FILE: the finer experts as the phone reads them (tools/llm_fine.py)
    if let Ok(file) = std::env::var("LLM_FINE_FILE") {
        let d: &'static [u8] = Box::leak(std::fs::read(file).unwrap().into_boxed_slice());
        assert_eq!(&d[..8], b"TOMFINE1");
        let word = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap()) as usize;
        let (kind, count, sizes) = (llm::gguf::Kind::from(word(8) as u32), word(12), [word(16), word(20), word(24)]);
        // (LLM_FINE_N: only the first so many, as a phone with less memory takes)
        let count = std::env::var("LLM_FINE_N").ok().map_or(count, |v| v.parse::<usize>().unwrap().min(count));
        let data = 4096 + (count * 4).next_multiple_of(4096);
        let each = (sizes[0] + sizes[1] + sizes[2]).next_multiple_of(4096);
        for i in 0..count {
            let (l, e) = (u16::from_le_bytes([d[4096 + i * 4], d[4097 + i * 4]]) as usize, u16::from_le_bytes([d[4098 + i * 4], d[4099 + i * 4]]) as usize);
            let at = d[data + i * each..].as_ptr();
            // SAFETY: inside the file's bytes
            m.finer(l, e, kind, unsafe { [at, at.add(sizes[0]), at.add(sizes[0] + sizes[1])] });
        }
        eprintln!("finer experts from the file: {count}");
    }
    let tk = llm::tokenizer::Tokenizer::new(&h).unwrap();
    let pool = Threads::new(threads);
    let (ple_off, row_bytes, _) = m.ple_table.unwrap();
    let mut ple_row = |row: u64, out: &mut [u8]| {
        f.read_exact_at(out, ple_off + row * row_bytes as u64).unwrap();
    };
    // LLM_PLAIN=0: every token is scored even if the request is ASCII
    if std::env::var("LLM_PLAIN").as_deref() != Ok("0") && json::parse(&request).is_some_and(|r| llm::chat::render(&r).is_ascii()) {
        m.only = Some(tk.plain());
    }
    let req = json::parse(&request).expect("the request is not JSON");
    let ids = tk.encode(&llm::chat::render(&req));
    // LLM_KEEP: a file that gets the state after the system message as the
    // phone keeps it (llm/kept.rs), to go onto the phone with the model;
    // nothing is written then. LLM_FINE_FILE must be what the phone has.
    if let Ok(to) = std::env::var("LLM_KEEP") {
        use llm::kept;
        let end = kept::system_end(&ids).expect("the request has no system message");
        // (LLM_KEEP_N, LLM_KEEP_CHUNK: fewer tokens, other steps, to compare)
        let end = std::env::var("LLM_KEEP_N").ok().map_or(end, |v| v.parse().unwrap());
        let step: usize = std::env::var("LLM_KEEP_CHUNK").ok().map_or(256, |v| v.parse().unwrap());
        let t0 = Instant::now();
        // (in the phone's steps)
        for (i, part) in ids[..end].chunks(step).enumerate() {
            m.feed(part, &mut ple_row, (i + 1) * step >= end, &pool).unwrap();
        }
        // (as the phone's debug probe shows them)
        let mut idx: Vec<usize> = (0..m.logits.len()).collect();
        idx.sort_unstable_by(|&a, &b| m.logits[b].partial_cmp(&m.logits[a]).unwrap());
        eprintln!("likeliest next: {}", idx[..5].iter().map(|&i| format!("{}:{:.3}", i, m.logits[i])).collect::<Vec<_>>().join(" "));
        let saved = m.save();
        let fine: u64 = std::env::var("LLM_FINE_FILE").ok().map_or(0, |f| {
            let mut b = [0u8; 16];
            File::open(f).unwrap().read_exact(&mut b).unwrap();
            u32::from_le_bytes(b[12..16].try_into().unwrap()) as u64
        });
        let fine = std::env::var("LLM_FINE_N").ok().map_or(fine, |v| v.parse::<u64>().unwrap().min(fine));
        let mut out = kept::head(true, kept::key(&h, m.cfg.n_expert, fine), end, saved.len());
        out.extend(kept::tokens(&ids[..end]));
        out.extend(saved.to_bytes());
        out.resize(out.len().next_multiple_of(kept::BLOCK), 0);
        std::fs::write(&to, &out).unwrap();
        eprintln!("{} tokens in {:.0} s; {to}: {} bytes, to go at byte {} of the partition", end, t0.elapsed().as_secs_f32(), out.len(), kept::at(&h));
        return;
    }
    if let Ok(to) = std::env::var("LLM_IDS") {
        std::fs::write(format!("{to}.txt"), llm::chat::render(&req)).unwrap();
        // only the prompt's token numbers, for other tools
        std::fs::write(to, ids.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",")).unwrap();
        return;
    }
    let t0 = Instant::now();
    for (i, part) in ids.chunks(256).enumerate() {
        m.feed(part, &mut ple_row, (i + 1) * 256 >= ids.len(), &pool).unwrap();
    }
    let dt = t0.elapsed().as_secs_f32();
    eprintln!("prompt: {} tokens in {:.1} s ({:.1} tok/s)", ids.len(), dt, ids.len() as f32 / dt);
    if let Some(e) = &m.experts {
        eprintln!("experts after the prompt: {:?}", e.counts());
    }
    // LLM_USES: a file that gets "layer expert uses" of the writing, most used first
    if std::env::var("LLM_USES").is_ok() {
        m.uses = vec![0; m.cfg.n_layer * m.cfg.n_expert];
    }
    if std::env::var("LLM_PROF").is_ok() {
        for (i, name) in llm::qwen4::PROF_NAMES.iter().enumerate() {
            let ns = llm::qwen4::PROF[i].swap(0, Ordering::Relaxed);
            if ns > 20_000_000 {
                eprintln!("  {name:10} {:6} ms", ns / 1_000_000);
            }
        }
    }
    let end = [248046u32, tk.eos];
    // LLM_SAMPLE: ways to choose, each "temperature,top_k,top_p,presence,repeat,window,seed",
    // separated by ';' (each starts from the state after the prompt)
    use llm::sample::{Sampler, Sampling};
    let ways: Vec<(Sampling, u64)> = match std::env::var("LLM_SAMPLE") {
        Ok(v) => v
            .split(';')
            .map(|w| {
                let n: Vec<f32> = w.split(',').map(|x| x.trim().parse().unwrap()).collect();
                (Sampling { temperature: n[0], top_k: n[1] as usize, top_p: n[2], presence: n[3], repeat: n[4], window: n[5] as usize }, n[6] as u64)
            })
            .collect(),
        Err(_) => vec![(Sampling::GREEDY, 1)],
    };
    let saved = (m.save(), m.logits.clone());
    for (k, &(how, seed)) in ways.iter().enumerate() {
        m.restore(&saved.0);
        m.logits.copy_from_slice(&saved.1);
        let mut sampler = Sampler::new(how, seed);
        // LLM_THINK_T: the temperature while the model thinks
        if let Ok(t) = std::env::var("LLM_THINK_T") {
            let end = tk.encode(b"</think>");
            assert!(end.len() == 1, "</think> is not one token: {end:?}");
            sampler.thinking = Some((t.parse().unwrap(), end[0]));
        }
        let mut out = Vec::new();
        let t0 = Instant::now();
        // LLM_DRAFT: with guesses checked several at a time (the result must be the same)
        let draft = std::env::var("LLM_DRAFT").is_ok();
        let mut writer = llm::draft::Writer::new();
        let mut seen = ids.clone();
        let stop = |t: u32| end.contains(&t);
        let mut next = sampler.next(&m.logits, &out);
        while !stop(next) && out.len() < most {
            if draft {
                let room = most - out.len();
                next = writer.step(&mut m, &mut sampler, &mut seen, &mut out, next, room, &stop, &mut ple_row, &pool).unwrap();
            } else {
                out.push(next);
                m.step(next, &mut ple_row, true, &pool).unwrap();
                next = sampler.next(&m.logits, &out);
            }
        }
        let dt = t0.elapsed().as_secs_f32();
        eprintln!("\n{how:?}: generated {} tokens in {:.1} s ({:.1} tok/s); guessed {}, right {}", out.len(), dt, out.len() as f32 / dt, writer.guessed, writer.right);
        if let Ok(to) = std::env::var("LLM_USES") {
            let mut order: Vec<usize> = (0..m.uses.len()).collect();
            order.sort_by_key(|&i| std::cmp::Reverse(m.uses[i]));
            let text: String = order.iter().map(|&i| format!("{} {} {}\n", i / m.cfg.n_expert, i % m.cfg.n_expert, m.uses[i])).collect();
            std::fs::write(to, text).unwrap();
        }
        if let Some(e) = &m.experts {
            let (hit, miss) = e.counts();
            eprintln!("experts: {hit} in memory, {miss} read");
        }
        let text = tk.decode(&out);
        println!("=== {k} {how:?} seed {seed}\n--- raw\n{}", String::from_utf8_lossy(&text));
        let cut = !stop(next);
        println!("--- reply\n{}", String::from_utf8_lossy(&llm::chat::reply(&text, &req, cut)));
        // LLM_GO_ON: would the conversation go on from here without
        // reading anything again? (The answer is put back into the
        // conversation with a tool's answer after it, as the agent does.)
        if std::env::var("LLM_GO_ON").is_ok() {
            use json::Json;
            let reply = json::parse(&llm::chat::reply(&text, &req, cut)).unwrap();
            let message = reply.get("choices").map(|c| c.items()[0].get("message").unwrap().clone()).unwrap();
            let mut next_req = req.clone();
            if let Json::Obj(o) = &mut next_req {
                for (k, v) in o.iter_mut() {
                    if let (b"messages", Json::Arr(list)) = (k.as_slice(), v) {
                        list.push(message.clone());
                        list.push(Json::Obj(vec![(b"role".to_vec(), Json::Str(b"tool".to_vec())), (b"content".to_vec(), Json::Str(b"done".to_vec()))]));
                    }
                }
            }
            let text2 = llm::chat::render(&next_req);
            let ids2 = tk.encode(&text2);
            let seen_all = [ids.as_slice(), &out].concat();
            let as_tokens = ids2.starts_with(&seen_all);
            let gone_on = llm::kept::go_on(&seen_all, ids2.clone(), &text2, |t| tk.decode(t), |t| tk.encode(t));
            eprintln!(
                "going on: cut {cut}; the next prompt begins with the seen tokens: {as_tokens}; with their text: {}; new tokens to read: {}",
                gone_on.is_some(),
                gone_on.map_or(ids2.len(), |g| g.len() - seen_all.len())
            );
        }
    }
}

/// LLM_ROOM_IN: the memory of a conversation of this many tokens is
/// placed by hand, outside the heap's lists, as on the phone.
fn place_room(m: &mut Model) {
    if let Ok(tokens) = std::env::var("LLM_ROOM_IN") {
        let tokens: usize = tokens.parse().unwrap();
        let need = m.room_bytes(tokens);
        let mem: &'static mut [u8] = Box::leak(vec![0u8; need + 64].into_boxed_slice());
        // SAFETY: memory of its own, kept for as long as the program runs
        unsafe { m.room_in(tokens, mem.as_mut_ptr() as usize, mem.len()) };
        eprintln!("the conversation's memory is placed: {tokens} tokens, {} MiB", need >> 20);
    }
}
