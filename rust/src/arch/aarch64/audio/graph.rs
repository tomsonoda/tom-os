// SPDX-License-Identifier: GPL-2.0-only
//! What the audio processor is asked to do, in its own terms (Qualcomm's
//! "AudioReach"): a clock for the wires to the amplifiers, a piece of
//! memory it reads sound from, and a graph of its modules that leads from
//! that memory to the wires: shared memory -> decoder -> converter (16 to
//! 32 bit) -> I2S, at 48 kHz in stereo. Follows Linux's sound/soc/qcom/qdsp6
//! (audioreach.c, q6apm.c, q6prm.c); the graph is the one Linux would read
//! from a topology file.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::adsp::{AUDIO, Adsp, crash};
use super::{pause, words};
use crate::cpu;

/// the service's two parts: graphs, and clocks
const GRAPHS: (u32, u32) = (1, 1);
const CLOCKS: (u32, u32) = (2, 2);
/// our port for the stream, and the module that reads the shared memory
const STREAM: (u32, u32) = (0x1000_0000, MEMORY_READER);

const RESULT: u32 = 0x0200_1005;
const SET: u32 = 0x0100_1006;
const OPEN: u32 = 0x0100_1000;
const PREPARE: u32 = 0x0100_1001;
const START: u32 = 0x0100_1002;
const CLOCK_ANSWER: u32 = 0x0200_1002;
const MAPPED: u32 = 0x0200_1001;
const STATE_ANSWER: u32 = 0x0200_1007;
const WRITE: u32 = 0x0400_100A;
pub const WRITTEN: u32 = 0x0500_1004;

/// the two halves of the graph, their containers and modules (numbers of
/// our choosing, in the ranges Linux keeps for them)
const STREAM_HALF: u32 = 0x4001;
const DEVICE_HALF: u32 = 0x4002;
const STREAM_BOX: u32 = 0x5001;
const DEVICE_BOX: u32 = 0x5002;
const MEMORY_READER: u32 = 0x6001;
const DECODER: u32 = 0x6002;
const CONVERTER: u32 = 0x6003;
const WIRES: u32 = 0x6004;
/// the kinds of module
const KIND_MEMORY_READER: u32 = 0x0700_1000;
const KIND_DECODER: u32 = 0x0700_1005;
const KIND_CONVERTER: u32 = 0x0700_1003;
const KIND_WIRES: u32 = 0x0700_100A;

/// A message: header (version 0, six words, the length; to the audio
/// processor from us), and the contents.
fn message(command: u32, ports: (u32, u32), token: u32, body: &[u32]) -> Vec<u8> {
    let len = 24 + 4 * body.len() as u32;
    let mut m = words(&[6 << 4 | len << 8, 2 | 3 << 8, ports.0, ports.1, token, command]);
    m.extend_from_slice(&words(body));
    m
}

/// A command with settings: says how long they are.
fn with_length(body: &[u32]) -> Vec<u32> {
    let mut b = alloc::vec![0, 0, 0, 4 * body.len() as u32];
    b.extend_from_slice(body);
    b
}

/// One group of settings for a module: whose, which, how long.
fn setting(module: u32, which: u32, values: &[u32], room: usize) -> Vec<u32> {
    let mut s = alloc::vec![module, which, 4 * (room as u32 - 4), 0];
    s.extend_from_slice(values);
    s.resize(room, 0);
    s
}

/// A half of the graph: what it is for, its container, its modules (kind,
/// number, inputs, outputs), and the connections (from, port, to, port).
fn half(number: u32, container: u32, position: u32, modules: &[[u32; 4]], connections: &[[u32; 4]]) -> Vec<u32> {
    const ALL: u32 = 1;
    let n = modules.len();
    // low power, to be played, a playback
    let about = [1, number, 3, 0x0800_100E, 4, 1, 0x0800_100F, 4, 2, 0x0800_1010, 4, 1];
    // a general container of the audio processor's, where it is in the
    // graph, 8 KiB of stack
    let in_what = [1, container, 4, 0x0800_1011, 8, 1, 0x0B00_1001, 0x0800_1012, 4, position, 0x0800_1013, 4, 0x2000, 0x0800_1014, 4, 2];
    let mut list = alloc::vec![1, number, container, n as u32];
    modules.iter().for_each(|m| list.extend_from_slice(&[m[0], m[1]]));
    let mut ports = alloc::vec![n as u32];
    modules.iter().for_each(|m| ports.extend_from_slice(&[m[1], 1, 0x0800_1015, 8, m[2], m[3]]));
    let mut joined = alloc::vec![connections.len() as u32];
    connections.iter().for_each(|c| joined.extend_from_slice(c));
    let even = |len: usize| (4 + len).next_multiple_of(2);
    let mut body = setting(ALL, 0x0800_1001, &about, even(about.len()));
    body.extend(setting(ALL, 0x0800_1000, &in_what, even(in_what.len())));
    body.extend(setting(ALL, 0x0800_1002, &list, even(list.len())));
    body.extend(setting(ALL, 0x0800_1003, &ports, even(ports.len())));
    body.extend(setting(ALL, 0x0800_1004, &joined, even(joined.len())));
    with_length(&body)
}

/// How samples are (for the decoder and the converter): signed, `bits`
/// wide, little-endian, two channels (left, right), either interleaved
/// (L R L R ...) or one channel after the other in each frame of the
/// processor's.
fn samples(module: u32, bits: u32, interleaved: bool) -> Vec<u32> {
    // (1: interleaved; 3: one channel after the other, "unpacked")
    let order = if interleaved { 1 } else { 3 };
    let form = [1, 0x0900_1000, 20, bits | 1 << 16, bits | (bits - 1) << 16, 1 | order << 16, 2 << 16, 1 | 2 << 8];
    with_length(&setting(module, 0x0800_1008, &form, 12))
}

pub struct Graph {
    pub adsp: Adsp,
    /// the name the processor gave the shared memory
    memory: u32,
    buffer: usize,
}

/// A period: 20 ms of stereo, 16 bit.
pub const PERIOD: usize = 3840;
pub const PERIODS: usize = 16;

impl Graph {
    /// Sends a command and waits for its answer; returns the answer's
    /// contents.
    fn ask(&mut self, what: &str, m: &[u8], answer: u32) -> Result<Vec<u32>, String> {
        let command = u32::from_le_bytes([m[20], m[21], m[22], m[23]]);
        if !self.adsp.send(AUDIO, m, true) {
            return Err(format!("{what}: cannot be sent"));
        }
        let end = cpu::time_ms() + 3000;
        loop {
            self.adsp.poll();
            while let Some(r) = self.adsp.inbox(AUDIO).pop_front() {
                let (_, kind, body) = parse(&r);
                let refused = |status: u32| format!("{what}: refused ({status:#x})");
                if kind == RESULT && body.first() == Some(&command) {
                    return if body.get(1) == Some(&0) && answer == RESULT { Ok(body) } else { Err(refused(body.get(1).copied().unwrap_or(!0))) };
                }
                if kind == answer && answer != RESULT {
                    return Ok(body);
                }
            }
            if cpu::time_ms() > end {
                return Err(crash().unwrap_or_else(|| format!("{what}: no answer")));
            }
            pause();
        }
    }

    /// Sets everything up; after it, what is written is heard (once the
    /// amplifiers are on). `buffer`: PERIODS * PERIOD bytes (64 KiB) the
    /// processor can read.
    pub fn start(adsp: Adsp, buffer: usize) -> Result<Graph, String> {
        let mut g = Graph { adsp, memory: 0, buffer };
        // until its audio service is ready
        // (if it does not say, what follows will tell)
        let end = cpu::time_ms() + 5000;
        loop {
            let state = g.ask("audio service", &message(0x0100_1021, GRAPHS, 0, &[0; 4]), STATE_ANSWER);
            match state {
                Ok(s) if s.first() == Some(&1) => break,
                Ok(_) if cpu::time_ms() < end => pause(),
                other => {
                    super::note(&format!("audio service: {other:x?}"));
                    break;
                }
            }
        }
        // the audio hardware on, and the bit clock of the wires: 48000
        // frames of two 32-bit samples
        let on = with_length(&[2, 0x0800_1032, 4, 0, 1]);
        g.ask("audio hardware", &message(0x0100_100F, CLOCKS, 0, &on), CLOCK_ANSWER).and_then(status)?;
        let clock = with_length(&[2, 0x0800_102C, 20, 0, 1, 0x100, 48000 * 64, 1, 0]);
        g.ask("clock", &message(0x0100_100F, CLOCKS, 0, &clock), CLOCK_ANSWER).and_then(status)?;
        // the memory we write sound to (the 1 in front: how it reaches it)
        let size = (PERIODS * PERIOD).next_multiple_of(4096) as u32;
        let map = [3 | 1 << 16, 0, buffer as u32, 1, size, 0, 0, 0, 0];
        let mapped = g.ask("memory", &message(0x0100_100C, GRAPHS, 1, &map), MAPPED)?;
        g.memory = *mapped.first().ok_or("memory: no name")?;
        let stream = half(
            STREAM_HALF,
            STREAM_BOX,
            1,
            &[[KIND_MEMORY_READER, MEMORY_READER, 0, 1], [KIND_DECODER, DECODER, 1, 1], [KIND_CONVERTER, CONVERTER, 1, 1]],
            &[[MEMORY_READER, 1, DECODER, 2], [DECODER, 1, CONVERTER, 2]],
        );
        g.ask("graph (stream)", &message(OPEN, GRAPHS, 0, &stream), RESULT)?;
        let device = half(DEVICE_HALF, DEVICE_BOX, 4, &[[KIND_WIRES, WIRES, 1, 0]], &[[CONVERTER, 1, WIRES, 2]]);
        g.ask("graph (device)", &message(OPEN, GRAPHS, 0, &device), RESULT)?;
        // the wires: the first I2S port, data on its second line (where the
        // amplifiers listen), we make the clocks; 48 kHz, 32 bit, 2 channels
        let mut wires = setting(WIRES, 0x0800_1019, &[0, 0, 2 | 1 << 16], 8);
        wires.extend(setting(WIRES, 0x0800_1017, &[48000, 32 | 2 << 16, 1], 8));
        wires.extend(setting(WIRES, 0x0800_1018, &[1], 6));
        g.ask("wires", &message(SET, GRAPHS, 0, &with_length(&wires)), RESULT)?;
        let list = |half: u32| with_length(&[1, 0x0800_1005, 8, 0, 1, half]);
        g.ask("prepare (device)", &message(PREPARE, GRAPHS, 0, &list(DEVICE_HALF)), RESULT)?;
        // what we write is interleaved; the modules after the converter
        // (the wires) take each channel on its own, as in the topologies
        // Linux reads (subgraph-stream-playback.m4): given interleaved, the
        // wires played each frame's first half, every sample twice, an
        // octave too low and broken every 5 ms
        g.ask("decoder", &message(SET, GRAPHS, 0, &samples(DECODER, 16, true)), RESULT)?;
        g.ask("converter", &message(SET, GRAPHS, 0, &samples(CONVERTER, 32, false)), RESULT)?;
        // what we write: 48 kHz, 16 bit, 2 channels
        let ours = [1, 0x0900_1000, 36, 48000, 16 | 1 << 16, 16 | 15 << 16, 1 | 2 << 16, 1 | 2 << 8];
        let ours = with_length(&setting(MEMORY_READER, 0x0800_100C, &ours, 12));
        g.ask("stream", &message(SET, STREAM, 0, &ours), RESULT)?;
        g.ask("prepare (stream)", &message(PREPARE, GRAPHS, 0, &list(STREAM_HALF)), RESULT)?;
        g.ask("start (stream)", &message(START, GRAPHS, 0, &list(STREAM_HALF)), RESULT)?;
        g.ask("start (device)", &message(START, GRAPHS, 0, &list(DEVICE_HALF)), RESULT)?;
        Ok(g)
    }

    /// Where period `index` is to be written.
    pub fn period(&self, index: usize) -> usize {
        self.buffer + index % PERIODS * PERIOD
    }

    /// Hands period `index` to the processor; false if it could not be said.
    pub fn play(&mut self, index: usize) -> bool {
        let at = self.period(index) as u32;
        let token = (index % PERIODS) as u32 | (PERIOD as u32) << 16;
        // (no time given)
        let m = message(WRITE, STREAM, token, &[at, 1, self.memory, PERIOD as u32, 0, 0, 0xFF00, 0, 0, 0, 0]);
        self.adsp.send(AUDIO, &m, false)
    }

    /// How many periods the processor has finished since the last call.
    pub fn played(&mut self) -> usize {
        self.adsp.poll();
        let mut n = 0;
        while let Some(r) = self.adsp.inbox(AUDIO).pop_front() {
            n += (parse(&r).1 == WRITTEN) as usize;
        }
        n
    }
}

fn status(answer: Vec<u32>) -> Result<(), String> {
    match answer.get(1) {
        Some(0) => Ok(()),
        s => Err(format!("refused ({s:x?})")),
    }
}

/// A message's token, command and contents.
fn parse(m: &[u8]) -> (u32, u32, Vec<u32>) {
    let word = |at: usize| m.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let head = (word(0) >> 4 & 0xF) as usize * 4;
    let body = m.get(head..).unwrap_or(&[]).chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    (word(16), word(20), body)
}
