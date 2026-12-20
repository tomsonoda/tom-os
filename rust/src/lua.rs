// SPDX-License-Identifier: GPL-2.0-only
//! The Lua runtime for apps.
//!
//! The interpreter is RemedyLua (third_party/remedy-lua), which has no unsafe
//! code and enforces memory limits itself. This module gives apps their
//! libraries (`io`, `os`, `tomos`, `gfx`, `sound`, `require`) on top of the
//! kernel (lua/lhost.c and friends) and exports `rl_run`.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use remedy_lua::{Error, Interrupt, IoError, Libs, LimitKind, Limits, Lua, ModuleSource, Stream, Value};

use crate::sound::{self, Wave};
use crate::{cpu, fs};
use crate::run::{self, Key, Line};
use crate::gfx::Surface;
use crate::wm::{self, GfxError};
use crate::rt::console;

// -------------------------------------------------------------- arguments

type R = Result<Vec<Value>, Error>;

fn bad(i: usize, what: &str, got: Option<&Value>) -> Error {
    Error::runtime(format!("bad argument #{} ({} expected, got {})", i + 1, what, got.map_or("no value", |v| v.type_name())))
}

fn num(lua: &Lua, a: &[Value], i: usize) -> Result<f64, Error> {
    match a.get(i) {
        Some(Value::Int(n)) => Ok(*n as f64),
        Some(Value::Num(f)) => Ok(*f),
        Some(v @ Value::Str(_)) => {
            // numeric strings count, as in C Lua
            let s = lua.to_string_lossy(*v).unwrap_or_default();
            s.trim().parse::<f64>().map_err(|_| bad(i, "number", a.get(i)))
        }
        other => Err(bad(i, "number", other)),
    }
}

fn opt_num(lua: &Lua, a: &[Value], i: usize, default: f64) -> Result<f64, Error> {
    match a.get(i) {
        None | Some(Value::Nil) => Ok(default),
        _ => num(lua, a, i),
    }
}

/// An integer argument; floats are truncated and huge values clamped.
fn int(lua: &Lua, a: &[Value], i: usize) -> Result<i32, Error> {
    let f = num(lua, a, i)?;
    Ok(if f.is_nan() { 0 } else { f.clamp(-1e9, 1e9) as i32 })
}

fn opt_int(lua: &Lua, a: &[Value], i: usize, default: i32) -> Result<i32, Error> {
    match a.get(i) {
        None | Some(Value::Nil) => Ok(default),
        _ => int(lua, a, i),
    }
}

fn color(lua: &Lua, a: &[Value], i: usize, default: u32) -> Result<u32, Error> {
    match a.get(i) {
        None | Some(Value::Nil) => Ok(default),
        _ => Ok((num(lua, a, i)? as i64 as u32) & 0xFF_FFFF),
    }
}

fn bytes(lua: &Lua, a: &[Value], i: usize) -> Result<Vec<u8>, Error> {
    match a.get(i) {
        Some(v @ Value::Str(_)) => Ok(lua.str_bytes(*v).unwrap_or_default().to_vec()),
        Some(v @ (Value::Int(_) | Value::Num(_))) => Ok(display(lua, Some(v))),
        other => Err(bad(i, "string", other)),
    }
}

/// Any value as text, as `tostring` shows plain values.
fn display(lua: &Lua, v: Option<&Value>) -> Vec<u8> {
    match v {
        None | Some(Value::Nil) => b"nil".to_vec(),
        Some(Value::Bool(b)) => if *b { b"true".to_vec() } else { b"false".to_vec() },
        Some(v @ Value::Str(_)) => lua.str_bytes(*v).unwrap_or_default().to_vec(),
        // numbers as Lua writes them: 3, 3.0, 0.5
        Some(Value::Int(i)) => alloc::format!("{i}").into_bytes(),
        Some(Value::Num(n)) => alloc::format!("{n:?}").into_bytes(),
        Some(v) => lua.to_string_lossy(*v).map(String::into_bytes).unwrap_or_else(|| v.type_name().as_bytes().to_vec()),
    }
}

fn is_given(a: &[Value], i: usize) -> bool {
    !matches!(a.get(i), None | Some(Value::Nil))
}

/// Stops the script: the interpreter raises an error no `pcall` can catch
/// as soon as the host function returns.
fn stop(intr: &Interrupt) -> R {
    intr.interrupt();
    Ok(vec![])
}

fn gfx_error(e: GfxError) -> Error {
    Error::runtime(match e {
        GfxError::Unavailable => {
            "graphics are not available here (needs the GUI and an app started with /run or launch_app)"
        }
        GfxError::NoCanvas => "call gfx.mode(width, height) first",
        GfxError::OutOfMemory => "out of memory",
    })
}

/// Draws on the app's canvas.
fn draw(f: impl FnOnce(&mut Surface)) -> R {
    if run::rehearsing() {
        run::rehearsal_painted();
        return Ok(vec![]);
    }
    wm::app_draw(f).map_err(gfx_error)?;
    Ok(vec![])
}

// ------------------------------------------------------------- io streams

/// Shows text, in pieces: other threads run in between.
fn show(text: &[u8]) {
    for piece in text.chunks(2048) {
        console(piece);
        if text.len() > 2048 && run::poll() {
            return; // (the interpreter notices the stop by itself)
        }
    }
}

/// The console as `io.stdout` / `io.stderr`.
struct ConsoleOut;

impl Stream for ConsoleOut {
    fn write(&mut self, data: &[u8]) -> Result<(), IoError> {
        show(data);
        Ok(())
    }
}

/// The keyboard as `io.stdin`: one edited line at a time.
struct ConsoleIn {
    line: Vec<u8>,
    pos: usize,
    intr: Interrupt,
}

impl Stream for ConsoleIn {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoError> {
        if self.pos >= self.line.len() {
            match run::readline(b"", b"") {
                Line::Text(text) => self.line = text,
                Line::EndOfInput => return Ok(0),
                Line::Stopped => {
                    self.intr.interrupt();
                    return Ok(0);
                }
            }
            self.line.push(b'\n');
            self.pos = 0;
        }
        let n = buf.len().min(self.line.len() - self.pos);
        buf[..n].copy_from_slice(&self.line[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn no_room() -> IoError {
    IoError::new("No space left on device", 28)
}

/// A file of the in-memory filesystem; written back when flushed or closed.
/// `path` is whole, as the program's access allowed when it was opened.
struct RamFile {
    path: Vec<u8>,
    data: Vec<u8>,
    pos: usize,
    readable: bool,
    writable: bool,
    append: bool,
    dirty: bool,
    /// how long it may get
    most: usize,
}

impl RamFile {
    fn save(&mut self) -> Result<(), IoError> {
        if self.dirty {
            self.dirty = false;
            if !fs::write(&self.path, &self.data) {
                return Err(no_room());
            }
        }
        Ok(())
    }
}

impl Stream for RamFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoError> {
        if !self.readable {
            return Err(IoError::new("Bad file descriptor", 9));
        }
        let rest = self.data.get(self.pos..).unwrap_or_default();
        let n = buf.len().min(rest.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.pos += n;
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> Result<(), IoError> {
        if !self.writable {
            return Err(IoError::new("Bad file descriptor", 9));
        }
        if self.append {
            self.pos = self.data.len();
        }
        // (what is held here is outside the program's memory limit)
        let end = self.pos.checked_add(data.len()).filter(|&end| end <= self.most).ok_or_else(no_room)?;
        if end > self.data.capacity() && (!fs::room(2 * end) || self.data.try_reserve(end - self.data.len()).is_err()) {
            return Err(no_room());
        }
        if self.pos > self.data.len() {
            self.data.resize(self.pos, 0);
        }
        let overlap = data.len().min(self.data.len() - self.pos);
        self.data[self.pos..self.pos + overlap].copy_from_slice(&data[..overlap]);
        self.data.extend_from_slice(&data[overlap..]);
        self.pos += data.len();
        self.dirty = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), IoError> {
        self.save()
    }

    fn seek(&mut self, pos: remedy_lua::nostd::io::SeekFrom) -> Result<u64, IoError> {
        use remedy_lua::nostd::io::SeekFrom;
        let target = match pos {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => (self.pos as i64).saturating_add(d),
            SeekFrom::End(d) => (self.data.len() as i64).saturating_add(d),
        };
        if !(0..1 << 31).contains(&target) {
            return Err(IoError::new("Invalid argument", 22));
        }
        self.pos = target as usize;
        Ok(target as u64)
    }

    fn close(&mut self) -> Result<(), IoError> {
        self.save()
    }
}

impl Drop for RamFile {
    fn drop(&mut self) {
        _ = self.save();
        run::file_closed();
    }
}

fn open_file(path: &str, mode: &str) -> Result<Box<dyn Stream>, IoError> {
    let kind = mode.as_bytes().first().copied().unwrap_or(b'r');
    let plus = mode.contains('+');
    let access = run::access();
    let file = match kind {
        b'r' if !plus => fs::find_as(&access, path.as_bytes()),
        // (changed from what it is now, which may be part of the program)
        _ => access.writable(path.as_bytes()),
    };
    let Some(file) = file else {
        return Err(IoError::new("No such file or directory", 2));
    };
    let existing = fs::find_as(&access, path.as_bytes());
    if kind == b'r' && existing.is_none() {
        return Err(IoError::new("No such file or directory", 2));
    }
    let data = match existing {
        Some(from) if kind != b'w' => fs::read(&from).ok_or(IoError::new("Cannot allocate memory", 12))?,
        _ => Vec::new(),
    };
    if !run::file_opened() {
        return Err(IoError::new("Too many open files", 24));
    }
    let most = fs::most(&file).unwrap_or(0);
    let mut f = RamFile {
        most,
        path: file,
        data,
        pos: 0,
        readable: kind == b'r' || plus,
        writable: kind != b'r' || plus,
        append: kind == b'a',
        dirty: kind == b'w', // create or truncate even if nothing is written
    };
    if kind == b'w' {
        f.save()?;
    }
    Ok(Box::new(f))
}

/// `require`: an app's modules are in its own folder.
fn find_module(name: &str) -> Option<ModuleSource> {
    let file = run::access().modules(name).into_iter().find(|f| fs::exists(f))?;
    let code = fs::read(&file)?;
    Some(ModuleSource::new(code, format!("@{}", String::from_utf8_lossy(&file))))
}

// -------------------------------------------------------------- libraries

/// Functions and values that are simplest to define in Lua itself.
const PRELUDE: &str = r#"
function loadfile(path, mode, env)
  local f = io.open(path, "r")
  if not f then return nil, "cannot open " .. tostring(path) end
  local src = f:read("a")
  f:close()
  if env ~= nil then return load(src, "@" .. path, "t", env) end
  return load(src, "@" .. path)
end
function dofile(path)
  local f, err = loadfile(path)
  if not f then error(err, 2) end
  return f()
end
os.getenv = os.getenv or function() return nil end
tomos.version = "0.1"
tomos.width, tomos.height = 80, 25
"#;

fn register_tomos(lua: &mut Lua, intr: &Interrupt) -> Result<(), Error> {
    lua.register("tomos.cls", |_, _| {
        console(b"\x1b[2J\x1b[H");
        Ok(vec![])
    })?;
    let i = intr.clone();
    lua.register("tomos.sleep", move |lua, a| {
        let ms = num(lua, a, 0)?;
        if run::rehearsing() {
            run::rehearsal_sleep(ms);
            return Ok(vec![]);
        }
        if run::sleep(ms) {
            return stop(&i);
        }
        Ok(vec![])
    })?;
    let i = intr.clone();
    lua.register("tomos.getkey", move |lua, a| {
        let timeout = if is_given(a, 0) { int(lua, a, 0)?.max(0) } else { -1 };
        wm::app_asks_keys();
        match run::getkey(timeout) {
            Key::Stopped => stop(&i),
            Key::None => Ok(vec![Value::Nil]),
            Key::Pressed(key) => Ok(vec![lua.create_string(key)?]),
        }
    })?;
    let i = intr.clone();
    lua.register("tomos.readline", move |lua, a| {
        // (in an app that draws, the line is written in a box over the
        // app: what it is for shows in the box while it is empty)
        let hint = if is_given(a, 0) { bytes(lua, a, 0)? } else { Vec::new() };
        let start = if is_given(a, 1) { bytes(lua, a, 1)? } else { Vec::new() };
        if !wm::app_draws() {
            show(&hint);
        }
        match run::readline(&start, &hint) {
            Line::Stopped => stop(&i),
            Line::EndOfInput => Ok(vec![Value::Nil]),
            Line::Text(text) => Ok(vec![lua.create_string(text)?]),
        }
    })?;
    lua.register("tomos.time_ms", |_, _| Ok(vec![Value::Int(run::clock_ms() as i64)]))?;
    lua.register("tomos.files", |lua, _| {
        let t = lua.create_table()?;
        for (n, name) in fs::list_as(&run::access()).into_iter().enumerate() {
            let v = lua.create_string(name)?;
            lua.table_set(t, Value::Int(n as i64 + 1), v)?;
        }
        Ok(vec![Value::Table(t)])
    })?;
    lua.register("tomos.read_file", |lua, a| match fs::read_as(&run::access(), &bytes(lua, a, 0)?) {
        Some(d) => Ok(vec![lua.create_string(d)?]),
        None => Ok(vec![Value::Nil]),
    })?;
    lua.register("tomos.write_file", |lua, a| {
        let (path, data) = (run::access().writable(&bytes(lua, a, 0)?), bytes(lua, a, 1)?);
        Ok(vec![Value::Bool(path.is_some_and(|p| fs::write(&p, &data)))])
    })?;
    Ok(())
}

fn register_os(lua: &mut Lua, intr: &Interrupt) -> Result<(), Error> {
    let i = intr.clone();
    lua.register("os.exit", move |_, _| {
        run::exit();
        stop(&i)
    })?;
    lua.register("os.remove", |lua, a| {
        let path = bytes(lua, a, 0)?;
        if fs::delete_as(&run::access(), &path) {
            return Ok(vec![Value::Bool(true)]);
        }
        let msg = lua.create_string(format!("{}: No such file or directory", String::from_utf8_lossy(&path)))?;
        Ok(vec![Value::Nil, msg, Value::Int(2)])
    })?;
    lua.register("os.rename", |lua, a| {
        let (from, to) = (bytes(lua, a, 0)?, bytes(lua, a, 1)?);
        if fs::rename_as(&run::access(), &from, &to) {
            return Ok(vec![Value::Bool(true)]);
        }
        let msg = lua.create_string(format!("{}: No such file or directory", String::from_utf8_lossy(&from)))?;
        Ok(vec![Value::Nil, msg, Value::Int(2)])
    })?;
    Ok(())
}

fn register_gfx(lua: &mut Lua, intr: &Interrupt) -> Result<(), Error> {
    lua.register("gfx.landscape", |lua, a| {
        // the whole screen with the phone held sideways: W is the long side
        let title = if matches!(a.first(), Some(Value::Str(_))) { Some(bytes(lua, a, 0)?) } else { None };
        if run::rehearsing() {
            let (w, h) = run::rehearsal_turn();
            return Ok(vec![Value::Int(w as i64), Value::Int(h as i64)]);
        }
        let (w, h) = wm::app_mode(None, title.as_deref(), true).map_err(gfx_error)?;
        Ok(vec![Value::Int(w as i64), Value::Int(h as i64)])
    })?;
    lua.register("gfx.mode", |lua, a| {
        // gfx.mode() or gfx.mode(title): the whole screen; gfx.mode(w, h [, title])
        let whole = !is_given(a, 0) || matches!(a.first(), Some(Value::Str(_)));
        let size = if whole { None } else { Some((int(lua, a, 0)?, int(lua, a, 1)?)) };
        let title_at = if whole { 0 } else { 2 };
        let title = if matches!(a.get(title_at), Some(Value::Str(_))) { Some(bytes(lua, a, title_at)?) } else { None };
        // (the whole screen of an app made for another shape of screen: a
        // game made on a computer is played with the phone held sideways;
        // one made on a phone keeps its tall shape on a wide screen)
        let made = if whole { run::app_name().and_then(|n| crate::apps::made_for(&n)) } else { None };
        if run::rehearsing() {
            // (tried in the shape it will have)
            let (rw, rh) = run::rehearsal_mode(None);
            let (w, h) = match made {
                Some(true) if rw < rh => run::rehearsal_turn(),
                Some(false) if rw > rh => run::rehearsal_mode(Some((rh * 9 / 16, rh))),
                _ => run::rehearsal_mode(size),
            };
            return Ok(vec![Value::Int(w as i64), Value::Int(h as i64)]);
        }
        let (max_w, max_h) = wm::canvas_limit();
        let (w, h) = match made {
            Some(true) if max_w < max_h => wm::app_mode(None, title.as_deref(), true),
            Some(false) if max_w > max_h => wm::app_mode(Some((max_h * 9 / 16, max_h)), title.as_deref(), false),
            _ => wm::app_mode(size, title.as_deref(), false),
        }
        .map_err(gfx_error)?;
        Ok(vec![Value::Int(w as i64), Value::Int(h as i64)])
    })?;
    lua.register("gfx.clear", |lua, a| {
        let c = color(lua, a, 0, 0)?;
        // (in a rehearsal: a clear screen is not something drawn)
        if run::rehearsing() {
            return Ok(vec![]);
        }
        draw(|s| s.fill(0, 0, s.w, s.h, c))
    })?;
    lua.register("gfx.rect", |lua, a| {
        let (x, y, w, h) = (int(lua, a, 0)?, int(lua, a, 1)?, int(lua, a, 2)?, int(lua, a, 3)?);
        let c = color(lua, a, 4, 0xFF_FFFF)?;
        run::rehearsal_drawn("a rectangle", x, w);
        run::rehearsal_drawn_y("a rectangle", y, h);
        run::rehearsal_shape("a rectangle", x, y, w, h);
        draw(|s| s.fill(x, y, w, h, c))
    })?;
    lua.register("gfx.box", |lua, a| {
        let (x, y, w, h) = (int(lua, a, 0)?, int(lua, a, 1)?, int(lua, a, 2)?, int(lua, a, 3)?);
        let c = color(lua, a, 4, 0xFF_FFFF)?;
        run::rehearsal_shape("a frame (gfx.box)", x, y, w, h);
        draw(|s| {
            s.fill(x, y, w, 1, c);
            s.fill(x, y.saturating_add(h).saturating_sub(1), w, 1, c);
            s.fill(x, y, 1, h, c);
            s.fill(x.saturating_add(w).saturating_sub(1), y, 1, h, c);
        })
    })?;
    lua.register("gfx.pixel", |lua, a| {
        let (x, y, c) = (int(lua, a, 0)?, int(lua, a, 1)?, color(lua, a, 2, 0xFF_FFFF)?);
        if run::rehearsing() {
            run::rehearsal_print(&[x.to_le_bytes(), y.to_le_bytes()].concat());
        }
        draw(|s| s.pixel(x, y, c))
    })?;
    lua.register("gfx.line", |lua, a| {
        let (x0, y0, x1, y1) = (int(lua, a, 0)?, int(lua, a, 1)?, int(lua, a, 2)?, int(lua, a, 3)?);
        let c = color(lua, a, 4, 0xFF_FFFF)?;
        run::rehearsal_shape("a line", x0.min(x1), y0.min(y1), (x1 - x0).abs() + 1, (y1 - y0).abs() + 1);
        draw(|s| s.line(x0, y0, x1, y1, c))
    })?;
    lua.register("gfx.tri", |lua, a| {
        let mut p = [(0, 0); 3];
        for (k, q) in p.iter_mut().enumerate() {
            *q = (int(lua, a, 2 * k)?, int(lua, a, 2 * k + 1)?);
        }
        let c = color(lua, a, 6, 0xFF_FFFF)?;
        if run::rehearsing() {
            let (x0, x1) = (p.iter().map(|q| q.0).min().unwrap_or(0), p.iter().map(|q| q.0).max().unwrap_or(0));
            let (y0, y1) = (p.iter().map(|q| q.1).min().unwrap_or(0), p.iter().map(|q| q.1).max().unwrap_or(0));
            run::rehearsal_shape("a triangle", x0, y0, x1 - x0, y1 - y0);
        }
        draw(|s| s.triangle(p, c))
    })?;
    // the 3D world of the kit (g3d), which takes these names away from apps
    let world = Arc::new(crate::rt::KCell::new(crate::gfx::World::default()));
    let w3 = world.clone();
    // x, y, w, h of the view, its canvas, the light (x, y, z), and the
    // character followed: x, y, radius, distance
    lua.register("gfx.__world", move |lua, a| {
        let view = (int(lua, a, 0)?, int(lua, a, 1)?, int(lua, a, 2)?, int(lua, a, 3)?);
        let canvas = (int(lua, a, 4)?, int(lua, a, 5)?);
        let light = [num(lua, a, 6)? as f32, num(lua, a, 7)? as f32, num(lua, a, 8)? as f32];
        let hero = if is_given(a, 9) { Some([num(lua, a, 9)?, num(lua, a, 10)?, num(lua, a, 11)?, num(lua, a, 12)?]) } else { None };
        if !w3.with(|w| w.begin(view, canvas, light, hero)) {
            return Err(gfx_error(GfxError::OutOfMemory));
        }
        Ok(vec![])
    })?;
    let w3 = world.clone();
    // color, solid (never seen through), then x, y, distance of each corner
    lua.register("gfx.__side", move |lua, a| {
        let (c, solid) = (color(lua, a, 0, 0)?, a.get(1).is_some_and(|v| v.truthy()));
        let mut p = [(0.0, 0.0, 0.0); 24];
        let n = (a.len().saturating_sub(2) / 3).min(p.len());
        for (k, q) in p[..n].iter_mut().enumerate() {
            *q = (num(lua, a, 2 + 3 * k)?, num(lua, a, 3 + 3 * k)?, num(lua, a, 4 + 3 * k)?);
        }
        if run::rehearsing() {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for q in &p[..n] {
                (x0, y0, x1, y1) = (x0.min(q.0), y0.min(q.1), x1.max(q.0), y1.max(q.1));
            }
            let Some((x, y, w, h)) = w3.with(|w| w.inside(x0, y0, x1, y1)) else { return Ok(vec![]) };
            run::rehearsal_shape("a triangle", x, y, w, h);
        }
        draw(|s| w3.with(|w| w.side(s, &p[..n], c, solid)))
    })?;
    // color, lit, x, y, distance, radius on the canvas, radius in the world
    lua.register("gfx.__sphere", move |lua, a| {
        let (c, lit) = (color(lua, a, 0, 0)?, a.get(1).is_some_and(|v| v.truthy()));
        let (x, y, z, r, size) = (num(lua, a, 2)?, num(lua, a, 3)?, num(lua, a, 4)?, num(lua, a, 5)?, num(lua, a, 6)?);
        if run::rehearsing() {
            let Some((x, y, w, h)) = world.with(|w| w.inside(x - r, y - r, x + r, y + r)) else { return Ok(vec![]) };
            run::rehearsal_shape("a triangle", x, y, w, h);
        }
        draw(|s| world.with(|w| w.ball(s, x, y, z, r, size, c, lit)))
    })?;
    lua.register("gfx.circle", |lua, a| {
        let fill = a.get(4).is_some_and(|v| v.truthy());
        let (x, y, r, c) = (int(lua, a, 0)?, int(lua, a, 1)?, int(lua, a, 2)?, color(lua, a, 3, 0xFF_FFFF)?);
        run::rehearsal_shape("a circle", x.saturating_sub(r), y.saturating_sub(r), r.saturating_mul(2), r.saturating_mul(2));
        draw(|s| s.circle(x, y, r, c, fill))
    })?;
    lua.register("gfx.text", |lua, a| {
        let mut text = display(lua, a.get(2));
        text.truncate(2000);
        let (x, y) = (int(lua, a, 0)?, int(lua, a, 1)?);
        let (c, scale) = (color(lua, a, 3, 0xFF_FFFF)?, opt_int(lua, a, 4, 1)?);
        if run::rehearsing() {
            let shown: String = String::from_utf8_lossy(&text).chars().take(24).collect();
            // (as wide as it is drawn: 8 dots a letter, 16 a wide one
            // such as a kana or a kanji; lines after a newline are not
            // looked at)
            let first = String::from_utf8_lossy(text.split(|&c| c == b'\n').next().unwrap_or(b""));
            let wide: i32 = first.chars().map(|c| if (c as u32) < 128 { 8 } else { 16 }).sum();
            let (w, h) = (wide * scale.clamp(1, 16), 16 * scale.clamp(1, 16));
            let what = format!("the text \"{shown}\"");
            run::rehearsal_drawn(&what, x, w);
            run::rehearsal_drawn_y(&what, y, h);
            run::rehearsal_shape(&what, x, y, w, h);
        }
        draw(|s| s.text(x, y, &text, c, None, scale))
    })?;
    let i = intr.clone();
    lua.register("gfx.flip", move |lua, a| {
        run::frame_over();
        if run::rehearsing() {
            opt_num(lua, a, 0, 60.0)?;
            return if run::rehearsal_flip() { stop(&i) } else { Ok(vec![]) };
        }
        if wm::app_flip(opt_num(lua, a, 0, 60.0)?).map_err(gfx_error)? {
            return stop(&i);
        }
        Ok(vec![])
    })?;
    lua.register("gfx.key", |lua, a| {
        let name = bytes(lua, a, 0)?;
        if run::rehearsing() {
            run::rehearsal_keys();
            return Ok(vec![Value::Bool(false)]);
        }
        match wm::app_key(&name).map_err(gfx_error)? {
            Some(held) => Ok(vec![Value::Bool(held)]),
            None => Err(Error::runtime(format!("unknown key name '{}'", String::from_utf8_lossy(&name)))),
        }
    })?;
    lua.register("gfx.mouse", |_, _| {
        if run::rehearsing() {
            let (x, y, down) = run::rehearsal_mouse();
            return Ok(vec![Value::Int(x as i64), Value::Int(y as i64), Value::Bool(down), Value::Bool(false)]);
        }
        let (x, y, left, right) = wm::app_mouse().map_err(gfx_error)?;
        Ok(vec![Value::Int(x as i64), Value::Int(y as i64), Value::Bool(left), Value::Bool(right)])
    })?;
    lua.register("gfx.touches", |lua, _| {
        // every finger on the app: a list of {x = , y = }
        let all = if run::rehearsing() {
            let (x, y, down) = run::rehearsal_mouse();
            if down { vec![(x, y)] } else { Vec::new() }
        } else {
            wm::app_touches().map_err(gfx_error)?
        };
        let list = lua.create_table()?;
        for (n, (x, y)) in all.into_iter().enumerate() {
            let one = lua.create_table()?;
            let (kx, ky) = (lua.create_string("x")?, lua.create_string("y")?);
            lua.table_set(one, kx, Value::Int(x as i64))?;
            lua.table_set(one, ky, Value::Int(y as i64))?;
            lua.table_set(list, Value::Int(n as i64 + 1), Value::Table(one))?;
        }
        Ok(vec![Value::Table(list)])
    })?;
    lua.register("gfx.tap", |_, _| {
        // the place of a new touch, once: (x, y), or nothing
        // (presses are remembered one by one: none is lost between two
        // frames, or to a gfx.mouse call in the same frame)
        // and every call between two gfx.flip gets the same answer: a
        // program may ask once for each of its buttons)
        let mut failed = None;
        let tap = run::frame_tap(|| {
            if run::rehearsing() {
                let (x, y, down) = run::rehearsal_mouse();
                run::tapped(down).then_some((x, y))
            } else {
                wm::app_tap().unwrap_or_else(|e| {
                    failed = Some(e);
                    None
                })
            }
        });
        if let Some(e) = failed {
            return Err(gfx_error(e));
        }
        Ok(match tap {
            Some((x, y)) => vec![Value::Int(x as i64), Value::Int(y as i64)],
            None => vec![Value::Nil],
        })
    })?;
    lua.register("gfx.size", |_, _| {
        if run::rehearsing() {
            let (w, h) = run::rehearsal_mode(None);
            return Ok(vec![Value::Int(w as i64), Value::Int(h as i64)]);
        }
        let (w, h) = wm::app_size().map_err(gfx_error)?;
        Ok(vec![Value::Int(w as i64), Value::Int(h as i64)])
    })?;
    lua.register("gfx.rgb", |lua, a| {
        let c = |i| -> Result<i64, Error> { Ok(int(lua, a, i)?.clamp(0, 255) as i64) };
        Ok(vec![Value::Int((c(0)? << 16) | (c(1)? << 8) | c(2)?)])
    })?;
    Ok(())
}

const WAVES: [(&str, Wave); 6] = [
    ("square", Wave::Square),
    ("sine", Wave::Sine),
    ("triangle", Wave::Triangle),
    ("saw", Wave::Saw),
    ("noise", Wave::Noise),
    ("piano", Wave::Piano),
];

fn wave_named(lua: &Lua, v: Value, i: usize) -> Result<Wave, Error> {
    let name = lua.to_string_lossy(v).unwrap_or_default();
    WAVES.iter().find(|w| w.0 == name).map(|w| w.1).ok_or_else(|| {
        Error::runtime(format!("bad argument #{} (invalid wave '{}': square, sine, triangle, saw, noise or piano)", i + 1, name))
    })
}

/// Optional sound arguments from index `i`: (wave, volume) or a table
/// {wave=, volume=, delay=}. Returns (wave, volume, delay_ms).
fn sound_opts(lua: &mut Lua, a: &[Value], i: usize) -> Result<(Wave, f64, i32), Error> {
    let (mut wave, mut vol, mut delay) = (Wave::Square, 0.5, 0);
    if let Some(t @ Value::Table(_)) = a.get(i) {
        let key = |lua: &mut Lua, k: &str| -> Result<Value, Error> {
            let k = lua.create_string(k)?;
            lua.get(*t, k)
        };
        let w = key(lua, "wave")?;
        if !w.is_nil() {
            wave = wave_named(lua, w, i)?;
        }
        if let Some(v) = key(lua, "volume")?.as_num() {
            vol = v;
        }
        if let Some(d) = key(lua, "delay")?.as_num() {
            delay = d as i32;
        }
    } else {
        if is_given(a, i) {
            wave = wave_named(lua, a[i], i)?;
        }
        vol = opt_num(lua, a, i + 1, 0.5)?;
    }
    Ok((wave, vol, delay))
}

fn register_sound(lua: &mut Lua, intr: &Interrupt) -> Result<(), Error> {
    lua.register("sound.available", |_, _| Ok(vec![Value::Bool(sound::available())]))?;
    lua.register("sound.tone", |lua, a| {
        let (freq, ms) = (num(lua, a, 0)?, int(lua, a, 1)?);
        let (wave, vol, delay) = sound_opts(lua, a, 2)?;
        let ok = sound::tone(freq, ms, vol, wave, delay, run::owner());
        Ok(vec![Value::Bool(ok)])
    })?;
    lua.register("sound.note", |lua, a| {
        let mut name = bytes(lua, a, 0)?;
        name.truncate(8);
        let ms = opt_int(lua, a, 1, 200)?;
        let (wave, vol, _) = sound_opts(lua, a, 2)?;
        let mut spec = name;
        spec.extend_from_slice(format!(":{ms}").as_bytes());
        sound::melody(&spec, ms, vol, wave, run::owner());
        Ok(vec![])
    })?;
    lua.register("sound.freq", |lua, a| {
        // sound.freq("C#5") or sound.freq(61): the note's frequency in Hz
        let hz = match a.first() {
            Some(Value::Int(m)) => Some(sound::midi_hz(*m as i32)),
            Some(Value::Num(m)) => Some(sound::midi_hz(*m as i32)),
            _ => sound::note_hz(&bytes(lua, a, 0)?),
        };
        Ok(vec![hz.map_or(Value::Nil, Value::Num)])
    })?;
    lua.register("sound.melody", |lua, a| {
        let mut notes = bytes(lua, a, 0)?;
        notes.truncate(8000);
        let mut len = 200;
        let (wave, vol, _) = if let Some(t @ Value::Table(_)) = a.get(1) {
            let k = lua.create_string("length")?;
            if let Some(l) = lua.get(*t, k)?.as_num() {
                len = l as i32;
            }
            sound_opts(lua, a, 1)?
        } else {
            len = opt_int(lua, a, 1, 200)?;
            sound_opts(lua, a, 2)?
        };
        let total = sound::melody(&notes, len, vol, wave, run::owner());
        Ok(vec![Value::Int(total as i64)])
    })?;
    lua.register("sound.play", |lua, a| {
        let Some(Value::Table(t)) = a.first() else { return Err(bad(0, "table", a.first())) };
        let rate = opt_int(lua, a, 1, 22050)?;
        let vol = opt_num(lua, a, 2, 0.5)?;
        let n = lua.table_len(*t).max(0) as usize;
        if n > 48000 * 30 {
            return Err(Error::runtime("too many samples (at most 30 seconds)"));
        }
        if !fs::room(n * 8) {
            return Err(Error::runtime("not enough memory"));
        }
        let mut samples = Vec::with_capacity(n);
        for i in 1..=n {
            samples.push(lua.table_get(*t, Value::Int(i as i64)).as_num().unwrap_or(0.0) as f32);
        }
        let ok = sound::pcm(&samples, rate, vol, 0, run::owner());
        Ok(vec![Value::Bool(ok)])
    })?;
    lua.register("sound.beep", |_, _| {
        sound::tone(880.0, 90, 0.4, Wave::Square, 0, run::owner());
        Ok(vec![])
    })?;
    lua.register("sound.stop", |_, _| {
        sound::stop(run::owner());
        Ok(vec![])
    })?;
    lua.register("sound.playing", |_, _| Ok(vec![Value::Bool(sound::busy(run::owner()))]))?;
    let i = intr.clone();
    lua.register("sound.wait", move |_, _| {
        if run::sound_wait() {
            return stop(&i);
        }
        Ok(vec![])
    })?;
    Ok(())
}

/// Ready-made parts for apps (`ui`, `game`): see the file.
const KIT: &str = include_str!("prelude/kit.lua");
/// Music for apps (`music`): songs as notes, sound effects, samples.
const MUSIC: &str = include_str!("prelude/music.lua");
/// Reads a program before it is tried: what cannot work whatever the user
/// does (a name that is nothing, a part of gfx that does not exist).
const LINT: &str = include_str!("prelude/lint.lua");
/// A program that can be read at all (one that cannot is told so by
/// running it) is looked through; what is found stops the test run.
const LINT_RUN: &str = "local src = tomos.__source() tomos.__source = nil local found = load(src) and lint(src, _G) lint = nil if found then error(found, 0) end";

/// In a rehearsal the time of day follows the rehearsal's clock, and a
/// seed left to chance is a fixed one: a run goes the same way each time.
const SAME_EVERY_TIME: &str = "do local time, seed = os.time, math.randomseed \
os.time = function(t) if t ~= nil then return time(t) end return 1700000000 + tomos.time_ms() // 1000 end \
os.clock = function() return tomos.time_ms() / 1000 end \
math.randomseed = function(...) if select('#', ...) == 0 then return seed(7) end return seed(...) end end";

fn setup(lua: &mut Lua) -> Result<(), Error> {
    let intr = lua.interrupt_handle();

    // Every few thousand steps the interpreter reads this clock: the moment
    // to let other threads run and to notice Ctrl-C, a closed window or the
    // time limit.
    let i = intr.clone();
    let clock: remedy_lua::Clock = Arc::new(move || {
        if run::poll() {
            i.interrupt();
        }
        Duration::from_millis(cpu::time_ms())
    });
    lua.set_time_limit(Some((clock, Duration::from_secs(1 << 40))));

    lua.set_print(|s| show(s.as_bytes()));
    lua.set_stdout(Some(Box::new(ConsoleOut)));
    lua.set_stderr(Some(Box::new(ConsoleOut)));
    lua.set_stdin(Some(Box::new(ConsoleIn { line: Vec::new(), pos: 0, intr: intr.clone() })));
    lua.set_file_opener(Some(open_file));
    lua.set_module_loader(Some(find_module));

    register_tomos(lua, &intr)?;
    register_os(lua, &intr)?;
    register_gfx(lua, &intr)?;
    register_sound(lua, &intr)?;
    if run::rehearsing() {
        // nothing is heard: the calls that make sound do nothing
        // (but they are counted: a game without a sound is sent back)
        for name in ["sound.tone", "sound.note", "sound.play", "sound.beep"] {
            lua.register(name, |_, _| {
                run::rehearsal_sounded();
                Ok(vec![Value::Bool(true)])
            })?;
        }
        for name in ["sound.wait", "sound.stop"] {
            lua.register(name, |_, _| Ok(vec![Value::Bool(true)]))?;
        }
        lua.register("sound.melody", |_, _| {
            run::rehearsal_sounded();
            Ok(vec![Value::Int(0)])
        })?;
        // (as on a machine that has sound, whatever this one has)
        lua.register("sound.available", |_, _| Ok(vec![Value::Bool(true)]))?;
        lua.register("sound.playing", |_, _| Ok(vec![Value::Bool(false)]))?;
    }
    if run::rehearsing() {
        // (the kit tells where its buttons are, and takes this away again)
        lua.register("gfx.__target", |lua, a| {
            let text = String::from_utf8_lossy(&display(lua, a.get(4))).chars().take(24).collect::<String>();
            let kind = String::from_utf8_lossy(&display(lua, a.get(5))).into_owned();
            run::rehearsal_target(int(lua, a, 0)?, int(lua, a, 1)?, opt_int(lua, a, 2, 0)?, opt_int(lua, a, 3, 0)?, &text, &kind);
            Ok(vec![])
        })?;
        // (a text that does not fit in its button or box, or a picture
        // that does not exist: width -1)
        lua.register("gfx.__cramped", |lua, a| {
            let text = String::from_utf8_lossy(&display(lua, a.get(0))).chars().take(40).collect::<String>();
            run::rehearsal_cramped(&text, int(lua, a, 1)?, int(lua, a, 2)?, int(lua, a, 3)?);
            Ok(vec![])
        })?;
        // (a frame of a 3D world, and whether its hero was seen)
        lua.register("gfx.__view3d", |lua, a| {
            run::rehearsal_view3d(&String::from_utf8_lossy(&display(lua, a.first())));
            Ok(vec![])
        })?;
        // (a level that cannot be played through)
        lua.register("gfx.__level", |lua, a| {
            run::rehearsal_level(&String::from_utf8_lossy(&display(lua, a.first())));
            Ok(vec![])
        })?;
        // (and when it draws its own parts, which are not the app's)
        lua.register("gfx.__ui", |_, a| {
            run::rehearsal_ui(a.first().is_some_and(|v| v.truthy()));
            Ok(vec![])
        })?;
    }
    lua.exec(PRELUDE, "=prelude")?;
    lua.exec(KIT, "=kit")?;
    lua.exec(MUSIC, "=music")?;
    let gui = Value::Bool(wm::active());
    let tomos = lua.get_global("tomos")?;
    let key = lua.create_string("gui")?;
    lua.set(tomos, key, gui)?;
    Ok(())
}

fn describe(e: &Error) -> String {
    match e {
        Error::Runtime { message, traceback } if !traceback.is_empty() => {
            kit_call(message, traceback).unwrap_or_else(|| format!("{message}\n{traceback}"))
        }
        Error::Limit(LimitKind::Memory) => String::from("out of memory (the app used more than its share)"),
        Error::Limit(LimitKind::Interrupted | LimitKind::Time) => String::from("interrupted"),
        other => format!("{other}"),
    }
}

/// An error inside the kit (g3d, ui, game ...) told where the app called
/// it, with the way the function is called: "kit:1274: ... (local 'y')"
/// says nothing to the writer of the app, who cannot see the kit, and
/// they look for the mistake in the wrong place.
fn kit_call(message: &str, traceback: &str) -> Option<String> {
    let rest = message.strip_prefix("kit:")?;
    let what = rest.split_once(": ").map_or(rest, |(_, m)| m);
    // the last frame in the kit before the first one of the app: the
    // kit's function the app called, "kit:1274: in function <kit:1272>"
    let frames: Vec<&str> = traceback.lines().map(str::trim).collect();
    let app = frames.iter().position(|f| !f.starts_with("kit:") && !f.starts_with("[") && f.contains(".lua:"))?;
    let called = frames[..app].iter().rev().find(|f| f.starts_with("kit:"))?;
    let place = frames[app].split(": in ").next()?;
    let def: usize = called.rsplit_once("<kit:")?.1.trim_end_matches('>').parse().ok()?;
    let line = KIT.lines().nth(def.checked_sub(1)?)?.trim();
    let sign = line.strip_prefix("function ")?;
    Some(format!(
        "{place}: the call of {sign} on this line failed inside it: {what}. Look at the values this line gives it: each one in its place and of its kind (a number where a number goes; not nil)."
    ))
}

/// Runs a program in a fresh Lua state that may use up to `mem_limit`
/// bytes; an error comes back as its message with a traceback.
/// Whether a program has a camera (a name cam, camx, cam_y, camera,
/// scroll...): it draws its world at x - cam, larger than the screen.
fn camera(code: &[u8]) -> bool {
    let mut words = code.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_'));
    words.any(|w| {
        let w = w.to_ascii_lowercase();
        w.starts_with(b"cam") && (w.len() <= 5 || w.starts_with(b"camera") || w.starts_with(b"cam_")) && !w.starts_with(b"came") || w.starts_with(b"scroll") || w == b"camera"
    })
}

pub fn exec(name: &str, code: &[u8], mem_limit: usize) -> Result<(), String> {
    let limits = Limits::unmetered().memory(mem_limit).native_depth(200).stack_bytes(400 << 10);
    // (a rehearsal runs the same way every time: the same chance, and a
    // clock that follows its frames; see run::responds)
    let limits = if run::rehearsing() { limits.hash_seed(0x7e5e_a75e) } else { limits };
    let mut lua = Lua::new(limits, Libs::ALL | Libs::IO | Libs::REQUIRE | Libs::DEBUG_INFO);
    if run::rehearsing() {
        // a program with a camera draws a world larger than its screen
        if camera(code) {
            run::rehearsal_world();
        }
        let looked = setup(&mut lua).and_then(|()| {
            lua.exec(SAME_EVERY_TIME, "=rehearsal")?;
            let src = code.to_vec();
            lua.register("tomos.__source", move |lua, _| Ok(vec![lua.create_string(&src)?]))?;
            lua.exec(LINT, "=lint")?;
            lua.exec(LINT_RUN, "=lint").map(|_| ())
        });
        return match looked.and_then(|()| lua.exec(code, &format!("@{name}"))) {
            Ok(_) => Ok(()),
            // (what the look found is one sentence; where it was found in
            // the looking is of no use to the writer)
            Err(Error::Runtime { message, traceback }) if traceback.contains("lint") && !message.contains(name) => Err(message),
            Err(e) => Err(describe(&e)),
        };
    }
    match setup(&mut lua).and_then(|()| lua.exec(code, &format!("@{name}"))) {
        Ok(_) => Ok(()),
        Err(e) => Err(describe(&e)),
    }
}
