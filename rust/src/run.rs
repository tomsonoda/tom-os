// SPDX-License-Identifier: GPL-2.0-only
//! Running a Lua program on the calling thread: the state of the run (how
//! it can be stopped) and what the Lua libraries need from the kernel.

use alloc::string::String;
use alloc::vec::Vec;

use crate::console::{self, KEY_BREAK, KEY_TIMEOUT};
use crate::rt::KCell;
use crate::vault::Access;
use crate::{cpu, fs, lua, mem, sched, sound};

/// Why a run has to stop.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Ctrl-C, or the app's window was closed
    Break,
    Timeout,
    /// os.exit()
    Exit,
}

/// The state of one run. Several apps can run at once, each on its own
/// thread; the scheduler keeps the run's key for the thread. The key also
/// names the app's sounds.
struct Run {
    key: usize,
    /// sticky
    stop: Option<Stop>,
    /// console input allowed
    interactive: bool,
    /// 0 = none
    deadline: u64,
    /// bytes of memory it may use
    memory: usize,
    /// its files that are open
    open: usize,
    access: Access,
    /// a rehearsal (see `rehearse`): nothing is shown or heard
    rehearsal: Option<Rehearsal>,
}

#[derive(Clone, Copy)]
struct Rehearsal {
    /// frames shown so far
    frames: u32,
    /// the canvas the program asked for
    size: (i32, i32),
    /// ms the program has slept
    slept: u64,
}

/// Frames a rehearsal runs for.
const REHEARSAL_FRAMES: u32 = 300;

/// The next `lua_run` on this thread is a rehearsal with this canvas.
static REHEARSE_NEXT: KCell<Option<(i32, i32)>> = KCell::new(None);

/// Runs a graphical program without showing it, for a few hundred frames
/// in which a finger taps here and there: finds the errors a user would
/// find in the first seconds. Time passes at 60 frames a second however
/// long the frames take; sounds are not played. `canvas`: the largest
/// canvas the program can get.
pub fn rehearse(name: &str, code: &[u8], access: Access, canvas: (i32, i32)) -> Result<(), String> {
    REHEARSE_NEXT.with(|r| *r = Some(canvas));
    let result = lua_run(name, code, access, false, 8_000).0;
    REHEARSE_NEXT.with(|r| *r = None);
    match result {
        // a program that waits for something a rehearsal does not give
        Err(e) if e == "time limit exceeded" => Ok(()),
        r => r,
    }
}

pub fn rehearsing() -> bool {
    with_run(|r| r.rehearsal.is_some()) == Some(true)
}

/// gfx.mode in a rehearsal: the size the program gets.
pub fn rehearsal_mode(size: Option<(i32, i32)>) -> (i32, i32) {
    with_run(|r| {
        let Some(re) = r.rehearsal.as_mut() else { return (0, 0) };
        if let Some((w, h)) = size {
            re.size = (w.max(64).min(re.size.0), h.max(32).min(re.size.1));
        }
        re.size
    })
    .unwrap_or((0, 0))
}

/// gfx.flip in a rehearsal; true when it has run long enough.
pub fn rehearsal_flip() -> bool {
    with_run(|r| {
        let Some(re) = r.rehearsal.as_mut() else { return true };
        re.frames += 1;
        if re.frames >= REHEARSAL_FRAMES {
            r.stop = Some(Stop::Exit);
        }
        re.frames >= REHEARSAL_FRAMES
    }) != Some(false)
}

/// gfx.mouse in a rehearsal: a tap of three frames every six, each at
/// another place: (x, y, down).
pub fn rehearsal_mouse() -> (i32, i32, bool) {
    with_run(|r| {
        let Some(re) = r.rehearsal else { return (0, 0, false) };
        let tap = (re.frames / 6) as i64;
        let x = (tap * 7919 % 97) as i32 * re.size.0 / 97;
        let y = (tap * 104729 % 89) as i32 * re.size.1 / 89;
        (x, y, re.frames % 6 < 3)
    })
    .unwrap_or((0, 0, false))
}

/// tomos.sleep in a rehearsal: no waiting, but the clock moves.
pub fn rehearsal_sleep(ms: f64) {
    with_run(|r| {
        if let Some(re) = r.rehearsal.as_mut() {
            re.slept += ms.max(0.0) as u64;
        }
    });
}

/// The time a program sees: in a rehearsal, 60 frames a second.
pub fn clock_ms() -> u64 {
    match with_run(|r| r.rehearsal).flatten() {
        Some(re) => 1_000_000 + re.frames as u64 * 1000 / 60 + re.slept,
        None => cpu::time_ms(),
    }
}

static RUNS: KCell<Vec<Run>> = KCell::new(Vec::new());
static NEXT_KEY: KCell<usize> = KCell::new(1);

/// Looks at the run on the calling thread, if there is one.
fn with_run<R>(f: impl FnOnce(&mut Run) -> R) -> Option<R> {
    let key = sched::data();
    RUNS.with(|runs| runs.iter_mut().find(|r| r.key == key && key != 0).map(f))
}

/// Checks whether the run must stop; the answer is sticky.
pub fn stopped() -> Option<Stop> {
    let Some((stop, deadline)) = with_run(|r| (r.stop, r.deadline)) else { return Some(Stop::Break) };
    if stop.is_some() {
        return stop;
    }
    let stop = if sched::killed() || console::break_pending() {
        Some(Stop::Break)
    } else if deadline != 0 && cpu::time_ms() > deadline {
        Some(Stop::Timeout)
    } else {
        None
    };
    with_run(|r| r.stop = stop);
    stop
}

/// Called by the interpreter every few thousand steps; true if the run
/// must stop.
pub fn poll() -> bool {
    if stopped().is_some() {
        return true;
    }
    sched::yield_now(); // share the CPU with other apps and the shell
    false
}

/// os.exit(): the run stops without an error.
pub fn exit() {
    with_run(|r| r.stop = Some(Stop::Exit));
}

fn set_break() {
    with_run(|r| r.stop = Some(Stop::Break));
}

/// Does the calling thread run a Lua program?
pub fn running() -> bool {
    with_run(|_| ()).is_some()
}

/// What the program may read and write (nothing it could reach without one).
pub fn access() -> Access {
    with_run(|r| r.access.clone()).unwrap_or(Access::App(Vec::new()))
}

const MAX_OPEN: usize = 32;

/// Counts a file as open, if it is not one too many.
pub fn file_opened() -> bool {
    with_run(|r| {
        let fine = r.open < MAX_OPEN;
        r.open += fine as usize;
        fine
    }) == Some(true)
}

pub fn file_closed() {
    with_run(|r| r.open = r.open.saturating_sub(1));
}

/// Memory for one more program: not all that is free, so that the kernel
/// and the other programs keep some.
fn share() -> Option<usize> {
    let pool = mem::total() / 2;
    let taken = RUNS.with(|runs| runs.iter().map(|r| r.memory).sum::<usize>());
    let share = (pool / 12).clamp(12 << 20, 64 << 20);
    (taken + share <= pool && fs::room(share / 2)).then_some(share)
}

fn interactive() -> bool {
    with_run(|r| r.interactive) == Some(true)
}

/// What the sound driver knows this run's sounds by.
pub fn owner() -> usize {
    sched::data()
}

/// Waits; true if the run was stopped meanwhile.
pub fn sleep(ms: f64) -> bool {
    let end = cpu::time_ms() + ms.max(0.0) as u64;
    while cpu::time_ms() < end {
        if stopped().is_some() {
            return true;
        }
        sched::idle();
    }
    false
}

pub enum Key {
    /// a key name ("up", "enter", ...) or the character typed
    Pressed(Vec<u8>),
    /// nothing in time, or there is no keyboard
    None,
    Stopped,
}

/// One key; `timeout_ms` < 0 waits.
pub fn getkey(timeout_ms: i32) -> Key {
    if !interactive() {
        return Key::None;
    }
    let now = cpu::time_ms;
    let end = if timeout_ms < 0 { u64::MAX } else { now() + timeout_ms as u64 };
    let c = loop {
        // in slices, so a time limit or a closed window still applies
        let c = console::getc(end.saturating_sub(now()).min(50) as i32);
        if c != KEY_TIMEOUT {
            break c;
        }
        if stopped().is_some() {
            return Key::Stopped;
        }
        if now() >= end {
            return Key::None;
        }
    };
    let name: &[u8] = match c {
        KEY_BREAK => {
            set_break();
            return Key::Stopped;
        }
        0x1B => match console::getc(30) {
            0x5B | 0x4F => match console::getc(30) {
                0x41 => b"up",
                0x42 => b"down",
                0x43 => b"right",
                0x44 => b"left",
                _ => b"esc",
            },
            _ => b"esc",
        },
        0x0A => b"enter",
        0x08 => b"backspace",
        0x09 => b"tab",
        _ => {
            // a character: UTF-8 arrives byte by byte
            let mut ch = alloc::vec![c as u8];
            let extra = if c >= 0xF0 { 3 } else if c >= 0xE0 { 2 } else if c >= 0xC0 { 1 } else { 0 };
            for _ in 0..extra {
                match console::getc(30) {
                    cc if cc < 0 => break,
                    cc => ch.push(cc as u8),
                }
            }
            return Key::Pressed(ch);
        }
    };
    Key::Pressed(name.to_vec())
}

pub enum Line {
    Text(Vec<u8>),
    /// no keyboard
    EndOfInput,
    Stopped,
}

/// A line of input, edited by the user.
pub fn readline() -> Line {
    if !interactive() {
        return Line::EndOfInput;
    }
    match console::readline(1023, false) {
        Some(text) => Line::Text(text),
        None => {
            set_break();
            Line::Stopped
        }
    }
}

/// Waits until the run's sounds have played; true if the run was stopped.
pub fn sound_wait() -> bool {
    while sound::busy(owner()) {
        if stopped().is_some() {
            return true;
        }
        sched::idle();
    }
    false
}

/// Runs a Lua program on the calling thread.
///
/// Interactive runs use the console; the others have no keyboard and their
/// output (up to 16 KiB) is returned. `timeout_ms` 0 means no time limit.
pub fn lua_run(name: &str, code: &[u8], access: Access, interactive: bool, timeout_ms: u64) -> (Result<(), String>, Vec<u8>) {
    if with_run(|_| ()).is_some() {
        return (Err(String::from("a Lua program is already running on this thread")), Vec::new());
    }
    let Some(memory) = share() else {
        return (Err(String::from("not enough memory; close an app first")), Vec::new());
    };
    let now = cpu::time_ms();
    let deadline = if timeout_ms > 0 { now + timeout_ms } else { 0 };
    let key = NEXT_KEY.with(|k| core::mem::replace(k, *k + 1));
    let rehearsal = REHEARSE_NEXT.with(|r| r.take()).map(|size| Rehearsal { frames: 0, size, slept: 0 });
    RUNS.with(|runs| runs.push(Run { key, stop: None, interactive, deadline, memory, open: 0, access, rehearsal }));
    sched::set_data(key);
    console::clear_break();
    if !interactive {
        console::capture_start(16384);
    }

    let result = lua::exec(name, code, memory);
    let stop = with_run(|r| r.stop).flatten();
    let result = match (result, stop) {
        (Err(_), Some(Stop::Exit)) => Ok(()),
        (Err(_), Some(Stop::Timeout)) => Err(String::from("time limit exceeded")),
        (Err(_), Some(Stop::Break)) => Err(String::from("interrupted (Ctrl-C)")),
        (result, _) => result,
    };
    // Sounds may outlive a program that ends normally (a short jingle);
    // a stopped one is silenced.
    if matches!(stop, Some(Stop::Break | Stop::Timeout)) || sched::killed() {
        sound::stop(key);
    } else {
        sound::fade(key);
    }
    let output = if interactive { Vec::new() } else { console::capture_end() };
    sched::set_data(0);
    RUNS.with(|runs| runs.retain(|r| r.key != key));
    (result, output)
}
