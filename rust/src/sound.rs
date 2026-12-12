// SPDX-License-Identifier: GPL-2.0-only
//! Sound for apps: a small software synthesizer (tones, melodies, samples),
//! mixed at 48 kHz mono, and where what it mixes goes:
//!
//! - the machine's sound card, when it has one (arch/*/sound.rs: AC'97 on
//!   the PC), which asks for more as it plays;
//! - the computer the screen is mirrored to (mirror.rs), which gets it at
//!   24 kHz in blocks numbered by their place in time. Without a sound card
//!   the clock decides when to mix, a little ahead.
//!
//! Silence is not sent. Apps see sound as available when either listens.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::rt::KCell;
use crate::{arch, cpu};

const RATE: i64 = 48000;
const MAX_VOICES: usize = 96;
/// for one app, so that the others can be heard
const MAX_OF_ONE: usize = 64;
const LONGEST_MS: i32 = 60_000;
/// frames mixed at once when only the clock asks: 10 ms
const BLOCK: usize = 480;
/// the most mixed at once
pub const MOST: usize = 512;
/// how far ahead of the clock it is mixed when there is no sound card
const AHEAD: i64 = RATE * 30 / 1000;
/// blocks kept for the mirror at most (about a second)
const TAPPED_MOST: usize = 100;
/// the rate of what goes to the mirror
pub const TAP_RATE: u32 = 24000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    Square,
    Sine,
    Triangle,
    Saw,
    Noise,
    /// a struck string: a tone and its octaves, fading away (only octaves:
    /// a small speaker that loses the low tone still plays the same note,
    /// where a third overtone, a fifth higher, would be heard instead)
    Piano,
}

/// What a voice plays.
enum Source {
    Wave { wave: Wave, phase: u32, step: u32, noise: u32 },
    /// sampled sound; position and step are 16.16 fixed point
    Samples { data: Vec<i16>, pos: u32, step: u32 },
}

struct Voice {
    source: Source,
    /// frames before it starts
    delay: i64,
    /// frames
    len: i64,
    pos: i64,
    /// peak amplitude
    amp: i32,
    /// frames in which it fades to half (0: it does not fade)
    half: i64,
    /// groups sounds for `stop` and `busy`
    owner: usize,
}

impl Source {
    fn next(&mut self, sine: &[i16; 256]) -> i32 {
        match self {
            Source::Samples { data, pos, step } => {
                let s = data.get((*pos >> 16) as usize).copied().unwrap_or(0) as i32;
                *pos = pos.wrapping_add(*step);
                s
            }
            Source::Wave { wave, phase, step, noise } => {
                let p = *phase;
                *phase = p.wrapping_add(*step);
                match wave {
                    Wave::Sine => sine[(p >> 24) as usize] as i32,
                    Wave::Piano => {
                        let at = |m: u32| sine[(p.wrapping_mul(m) >> 24) as usize] as i32;
                        // (at most 7 times a sine: brought to the others' 24000)
                        (at(1) * 4 + at(2) * 2 + at(4)) * 24 / (7 * 32)
                    }
                    Wave::Triangle => {
                        let t = (p >> 16) as i32; // 0..65535
                        if t < 32768 { t * 2 - 32768 } else { 98303 - t * 2 }
                    }
                    Wave::Saw => (p >> 16) as i32 - 32768,
                    Wave::Noise => {
                        if p.checked_add(*step).is_none() || *noise == 0 {
                            // a new random value each period
                            *noise ^= *noise << 13;
                            *noise ^= *noise >> 17;
                            *noise ^= *noise << 5;
                            if *noise == 0 {
                                *noise = 0x123_4567;
                            }
                        }
                        (*noise & 0xFFFF) as i32 - 32768
                    }
                    Wave::Square => {
                        if p < 0x8000_0000 { 24000 } else { -24000 } // a little softer
                    }
                }
            }
        }
    }
}

struct Synth {
    voices: Vec<Voice>,
    sine: [i16; 256],
    /// the machine has a sound card, which asks for what to play
    card: bool,
    /// what was mixed for the mirror: the number of its first sample (at
    /// TAP_RATE) and the samples; None when nobody mirrors
    tap: Option<VecDeque<(u32, Vec<i16>)>>,
    /// frames mixed so far (without a card: where the clock was)
    frames: i64,
}

static SYNTH: KCell<Option<Synth>> = KCell::new(None);

/// Looks for the machine's sound card; true if there is one.
pub fn init() -> bool {
    let card = arch::sound::init();
    let mut sine = [0i16; 256];
    for (i, s) in sine.iter_mut().enumerate() {
        *s = (libm::sin(i as f64 * 2.0 * core::f64::consts::PI / 256.0) * 32767.0) as i16;
    }
    SYNTH.with(|s| *s = Some(Synth { voices: Vec::new(), sine, card, tap: None, frames: 0 }));
    card
}

/// Can apps be heard: on a sound card, or where the screen is mirrored?
pub fn available() -> bool {
    SYNTH.with(|s| s.as_ref().is_some_and(|s| s.card || s.tap.is_some()))
}

/// The name of the sound card, if there is one.
pub fn card() -> Option<&'static str> {
    SYNTH.with(|s| s.as_ref().is_some_and(|s| s.card)).then(arch::sound::name)
}

/// Several loud voices together: above KNEE the sum is squeezed instead of
/// cut off, since a wave cut flat sounds as other, wrong notes (the sum and
/// difference of what is played).
fn limit(s: i32) -> i16 {
    const KNEE: i32 = 20000;
    const ROOM: i32 = 32767 - KNEE;
    let a = s.abs();
    let a = if a <= KNEE { a } else { KNEE + ROOM * (a - KNEE) / (a - KNEE + ROOM) };
    (if s < 0 { -a } else { a }) as i16
}

impl Synth {
    /// Mixes the next `out.len()` (at most MOST) frames of all voices.
    fn mix(&mut self, out: &mut [i16]) {
        let mut acc = [0i32; MOST];
        let acc = &mut acc[..out.len()];
        let sine = &self.sine;
        self.voices.retain_mut(|v| {
            for slot in acc.iter_mut() {
                if v.delay > 0 {
                    v.delay -= 1;
                    continue;
                }
                if v.pos >= v.len {
                    return false; // finished
                }
                let s = v.source.next(sine);
                // short fade in and out, so notes do not click
                let (attack, release) = (v.pos, v.len - v.pos);
                let mut env = 256;
                if attack < 96 {
                    env = attack * 256 / 96;
                }
                if release < 480 {
                    env = env.min(release * 256 / 480);
                }
                if v.half > 0 {
                    // halves every `half` frames, in straight steps between
                    let n = v.pos / v.half;
                    let (a, b) = (256 >> n.min(9), 256 >> (n + 1).min(9));
                    env = env * (a - (a - b) * (v.pos % v.half) / v.half) / 256;
                }
                *slot += ((s * v.amp) >> 15) * env as i32 >> 8;
                v.pos += 1;
            }
            true
        });
        for (o, &s) in out.iter_mut().zip(acc.iter()) {
            *o = limit(s);
        }
        if let Some(tap) = &mut self.tap
            && out.iter().any(|&s| s != 0)
        {
            if tap.len() == TAPPED_MOST {
                tap.pop_front();
            }
            let half: Vec<i16> = out.chunks(2).map(|p| ((p[0] as i32 + *p.last().unwrap() as i32) / 2) as i16).collect();
            tap.push_back(((self.frames / 2) as u32, half));
        }
        self.frames += out.len() as i64;
    }

    /// Without a sound card: mixes what the clock has reached, a little
    /// ahead, for the mirror.
    fn by_clock(&mut self) {
        let now = cpu::time_ms() as i64 * RATE / 1000;
        // (when nothing plays, or after a long pause, time goes on without it)
        if self.voices.is_empty() || self.frames < now - RATE / 5 {
            self.frames = self.frames.max(now);
        }
        let mut block = [0i16; BLOCK];
        while !self.voices.is_empty() && self.frames < now + AHEAD {
            self.mix(&mut block);
        }
    }

    fn add(&mut self, voice: Voice) -> bool {
        let of_one = self.voices.iter().filter(|v| v.owner == voice.owner).count();
        let room = (self.card || self.tap.is_some()) && self.voices.len() < MAX_VOICES && of_one < MAX_OF_ONE;
        if room {
            self.voices.push(voice);
        }
        room
    }
}

/// Keeps the sound going; called from the scheduler's tick.
pub fn poll() {
    SYNTH.try_with(|s| {
        let Some(s) = s else { return };
        if s.card {
            arch::sound::poll(&mut |out: &mut [i16]| s.mix(out));
        } else if s.tap.is_some() {
            s.by_clock();
        }
    });
}

/// Starts (true) or stops keeping what is mixed for the mirror.
pub fn tap(on: bool) {
    SYNTH.with(|s| {
        if let Some(s) = s {
            s.tap = on.then(VecDeque::new);
            if !on && !s.card {
                s.voices.clear();
            }
        }
    })
}

/// What was mixed for the mirror since the last call: (number of the first
/// sample, samples at TAP_RATE).
pub fn tapped() -> Vec<(u32, Vec<i16>)> {
    SYNTH.with(|s| s.as_mut().and_then(|s| s.tap.as_mut()).map(|t| t.drain(..).collect()).unwrap_or_default())
}

fn with_synth<R>(f: impl FnOnce(&mut Synth) -> R) -> Option<R> {
    SYNTH.with(|s| s.as_mut().map(f))
}

fn amplitude(vol: f64) -> i32 {
    (vol.clamp(0.0, 1.0) * 16000.0) as i32 // room for several voices at once
}

fn frames(ms: i32) -> i64 {
    ms as i64 * RATE / 1000
}

/// Starts a tone without waiting for it; false if it cannot be played.
/// `owner` groups sounds for `stop` and `busy`.
pub fn tone(freq: f64, ms: i32, vol: f64, wave: Wave, delay_ms: i32, owner: usize) -> bool {
    if !(freq > 0.0 && freq <= 20000.0) || ms <= 0 {
        return false;
    }
    // (a program that is tried out of sight is not heard either)
    if crate::run::rehearsing() {
        return true;
    }
    let (ms, delay_ms) = (ms.min(LONGEST_MS), delay_ms.clamp(0, 2 * LONGEST_MS));
    let step = (freq / RATE as f64 * 4294967296.0) as u32;
    let noise = 0x9E37_79B9 ^ cpu::time_ms() as u32 ^ step;
    let source = Source::Wave { wave, phase: 0, step, noise };
    let half = if matches!(wave, Wave::Piano) { RATE * 35 / 100 } else { 0 };
    with_synth(|s| s.add(Voice { source, delay: frames(delay_ms), len: frames(ms), pos: 0, amp: amplitude(vol), half, owner })) == Some(true)
}

/// Plays samples (-1..1) recorded at `rate` Hz.
pub fn pcm(samples: &[f32], rate: i32, vol: f64, delay_ms: i32, owner: usize) -> bool {
    if samples.is_empty() || !(1000..=96000).contains(&rate) || !available() {
        return false;
    }
    if crate::run::rehearsing() {
        return true;
    }
    let mut data = Vec::new();
    if data.try_reserve_exact(samples.len()).is_err() {
        return false;
    }
    data.extend(samples.iter().map(|f| (f.clamp(-1.0, 1.0) * 32767.0) as i16));
    let len = samples.len() as i64 * RATE / rate as i64;
    let source = Source::Samples { data, pos: 0, step: (rate as u64 * 65536 / RATE as u64) as u32 };
    with_synth(|s| s.add(Voice { source, delay: frames(delay_ms), len, pos: 0, amp: amplitude(vol) * 2, half: 0, owner })) == Some(true)
}

/// Silences the sounds of `owner`; 0 means everything.
pub fn stop(owner: usize) {
    with_synth(|s| s.voices.retain(|v| owner != 0 && v.owner != owner));
}

/// Its program has ended: what `owner` still has to play ends soon.
pub fn fade(owner: usize) {
    with_synth(|s| {
        let most = frames(5000);
        s.voices.retain(|v| v.owner != owner || v.delay < most);
        for v in s.voices.iter_mut().filter(|v| v.owner == owner) {
            v.len = v.len.min(v.pos + most - v.delay);
        }
    });
}

/// Is a sound of `owner` (0: any) playing or waiting to play?
pub fn busy(owner: usize) -> bool {
    with_synth(|s| s.voices.iter().any(|v| owner == 0 || v.owner == owner)) == Some(true)
}

/// The frequency of a note such as "A4", "C#5" or "Eb3" (octave 4 if none
/// is given), or None if it is not one.
pub fn note_hz(name: &[u8]) -> Option<f64> {
    const SEMITONES: [i32; 7] = [9, 11, 0, 2, 4, 5, 7]; // A B C D E F G
    let letter = name.first()?.to_ascii_uppercase();
    if !(b'A'..=b'G').contains(&letter) {
        return None;
    }
    let mut semitone = SEMITONES[(letter - b'A') as usize];
    let mut rest = &name[1..];
    match rest.first() {
        Some(b'#') => (semitone, rest) = (semitone + 1, &rest[1..]),
        Some(b'b') => (semitone, rest) = (semitone - 1, &rest[1..]),
        _ => {}
    }
    let octave = match rest {
        [] => 4,
        [d] if d.is_ascii_digit() => (d - b'0') as i32,
        _ => return None,
    };
    Some(midi_hz(12 * (octave + 1) + semitone))
}

/// The frequency of a MIDI note number (69 is A4, 440 Hz; 60 is middle C).
pub fn midi_hz(midi: i32) -> f64 {
    440.0 * libm::pow(2.0, (midi - 69) as f64 / 12.0)
}

/// Plays notes such as "C4:200 E4 G4:400 R:100 C#5" one after the other
/// and returns the total length in ms.
pub fn melody(notes: &[u8], default_ms: i32, vol: f64, wave: Wave, owner: usize) -> i32 {
    const SEMITONES: [i32; 7] = [9, 11, 0, 2, 4, 5, 7]; // A B C D E F G
    let default_ms = if default_ms <= 0 { 200 } else { default_ms };
    let mut at = 0;
    for word in notes.split(|b| matches!(b, b' ' | b',' | b'\n')).filter(|w| !w.is_empty()) {
        let (head, length) = match word.iter().position(|b| matches!(b, b':' | b'/')) {
            Some(i) => (&word[..i], Some(&word[i + 1..])),
            None => (word, None),
        };
        let digits = length.map_or(0, |l| l.iter().take_while(|b| b.is_ascii_digit()).count());
        let ms = length
            .and_then(|l| core::str::from_utf8(&l[..digits]).ok()?.parse::<i32>().ok())
            .filter(|&ms| ms > 0)
            .unwrap_or(default_ms)
            .min(LONGEST_MS);
        if at > LONGEST_MS {
            break;
        }
        let Some(name) = head.first().map(u8::to_ascii_uppercase) else { continue };
        if matches!(name, b'R' | b'-') {
            at += ms; // a rest
            continue;
        }
        if !name.is_ascii_uppercase() || name > b'G' {
            continue; // skip what we cannot read
        }
        let mut semitone = SEMITONES[(name - b'A') as usize];
        let mut rest = &head[1..];
        match rest.first() {
            Some(b'#') => (semitone, rest) = (semitone + 1, &rest[1..]),
            Some(b'b') => (semitone, rest) = (semitone - 1, &rest[1..]),
            _ => {}
        }
        let octave = rest.first().filter(|b| (b'0'..=b'8').contains(b)).map_or(4, |b| (b - b'0') as i32);
        let midi = 12 * (octave + 1) + semitone;
        tone(midi_hz(midi), ms * 9 / 10, vol, wave, at, owner);
        at += ms;
    }
    at
}
