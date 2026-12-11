// SPDX-License-Identifier: GPL-2.0-only
//! The home screen in full-screen layout: the prompt as a friendly chat.
//!
//! The shell still writes plain text to its terminal (and the serial line);
//! a copy of that stream comes here. Private escape sequences, which
//! terminals ignore, say what the text is (see `rt::ui`): the agent's
//! reply, a note such as a tool step, an error, the waiting status, or text
//! to leave out (the prompt and line editing). Text without a marker is
//! shown as a note. The line being typed is shown in an input box at the
//! bottom.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::gfx::{Surface, font_wide, utf8_decode};
use crate::arch::display;
use crate::rt::KCell;
use crate::{console, sched};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Note,
    User,
    Reply,
    Error,
}

const MAX_ENTRIES: usize = 200;
/// How the text moves under a finger and after it (pixels, milliseconds):
/// a throw keeps SLOWING of its speed each millisecond and ends below
/// SLOWEST; a pull PULL pixels past an end moves the text half as far as
/// the finger; SPRING is how fast the text is drawn back from there; a
/// finger that rested for PAUSE before it left throws nothing.
const SLOWING: f32 = 0.998;
const SLOWEST: f32 = 0.02;
const FASTEST: f32 = 5.0;
const PULL: f32 = 120.0;
const SPRING: f32 = 0.012;
const PAUSE: u64 = 150;
const LINE_H: i32 = 20;
const GAP: i32 = 14;
const MAX_COL: i32 = 760;

// colours
const C_BG: u32 = 0xF2F6F5;
const C_TEXT: u32 = 0x1E2B2E;
const C_MUTED: u32 = 0x7A8B8E;
const C_ACCENT: u32 = 0x0E9F8E;
const C_USER: u32 = 0xD6EFEA;
const C_NOTE_BG: u32 = 0xE6EDEC;
const C_ERROR: u32 = 0xC2413B;
const C_ERROR_BG: u32 = 0xF5E1DC;
const C_BOX: u32 = 0xFFFFFF;
const C_BOX_LINE: u32 = 0xCFDAD8;
const C_COMP: u32 = 0xFFE9A8;
const C_CONV: u32 = 0xBFE8E0;
/// the dot in the logo
const C_SPARK: u32 = 0xFFC53D;
const C_SEND_OFF: u32 = 0xCBD6D4;
const WHITE: u32 = 0xFFFFFF;

struct Entry {
    kind: Kind,
    text: Vec<u8>,
}

pub struct HomeView {
    entries: VecDeque<Entry>,
    /// the newest entry is still receiving text
    open: bool,
    /// between HIDE and END
    hidden: bool,
    /// between STATUS and END
    status_on: bool,
    status: Vec<u8>,
    /// an escape sequence is being read into `esc_buf`
    in_esc: bool,
    /// whether the last piece of output was the kernel's
    ours: bool,
    esc_buf: Vec<u8>,
    input: Vec<u8>,
    /// the input method's composition, shown at the cursor
    comp: Vec<u8>,
    /// cursor in `input`
    cursor: usize,
    converted: bool,
    /// pixels scrolled back from the newest text
    /// (it may pass either end a little while a finger pulls it there or
    /// a throw carries it: `step` brings it back)
    scroll: f32,
    max_scroll: i32,
    /// a finger is on the text
    held: bool,
    /// pixels each millisecond the text moves at, of the finger's or its own
    speed: f32,
    /// when the finger last moved the text, and when `step` last ran
    moved_at: u64,
    stepped_at: u64,
    dirty: bool,
    send: (i32, i32, i32), // x, y, radius of the send button
}

fn char_w(cp: u32) -> i32 {
    if font_wide(cp).is_some() { 16 } else { 8 }
}

fn text_w(mut s: &[u8]) -> i32 {
    let mut w = 0;
    while !s.is_empty() {
        let (cp, used) = utf8_decode(s);
        w += char_w(cp);
        s = &s[used..];
    }
    w
}

/// The next line of `s` from `*pos` that fits in `maxw` pixels, breaking at
/// spaces if possible, as (start, length).
fn next_line(s: &[u8], pos: &mut usize, maxw: i32) -> Option<(usize, usize)> {
    if *pos >= s.len() {
        return None;
    }
    let start = *pos;
    let (mut i, mut w) = (start, 0);
    let mut space = None;
    while i < s.len() {
        if s[i] == b'\n' {
            *pos = i + 1;
            return Some((start, i - start));
        }
        let (cp, used) = utf8_decode(&s[i..]);
        let cw = char_w(cp);
        if w + cw > maxw && i > start {
            let end = match space {
                Some(k) => {
                    *pos = k + 1;
                    k
                }
                None => {
                    *pos = i;
                    i
                }
            };
            return Some((start, end - start));
        }
        if cp == ' ' as u32 {
            space = Some(i);
        }
        w += cw;
        i += used;
    }
    *pos = i;
    Some((start, i - start))
}

fn count_lines(s: &[u8], maxw: i32) -> i32 {
    let (mut pos, mut lines) = (0, 0);
    while next_line(s, &mut pos, maxw).is_some() {
        lines += 1;
    }
    lines.max(1)
}

/// Text without leading and trailing blank lines and spaces.
fn trimmed(mut t: &[u8]) -> &[u8] {
    while let [b'\n' | b' ', rest @ ..] = t {
        t = rest;
    }
    while let [rest @ .., b'\n' | b' '] = t {
        t = rest;
    }
    t
}

fn draw_lines(s: &mut Surface, t: &[u8], x: i32, mut y: i32, maxw: i32, color: u32) {
    let mut pos = 0;
    while let Some((start, len)) = next_line(t, &mut pos, maxw) {
        s.text(x, y + 2, &t[start..start + len], color, None, 1);
        y += LINE_H;
    }
}

/// The tom-os mark: a teal rounded square with a "t" and a yellow dot.
fn draw_logo(s: &mut Surface, x: i32, y: i32, size: i32) {
    s.round(x, y, size, size, size * 5 / 16, C_ACCENT);
    if size < 32 {
        // small: the letter from the font is clearer
        s.glyph(x + size / 2 - 5, y + size / 2 - 9, b't', WHITE, None, 1);
        s.circle(x + size - 5, y + 5, 3, C_SPARK, true);
        return;
    }
    // large: the same shapes as the app icon (web/icon-*.png), on a grid of
    // 16 units over the middle two thirds
    let u = size as f64 * 2.0 / 3.0 / 16.0;
    let (ox, oy) = (x as f64 + size as f64 / 2.0 - 8.0 * u, y as f64 + size as f64 / 2.0 - 8.0 * u);
    let mut bar = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let (px, py) = (libm::round(ox + x0 * u) as i32, libm::round(oy + y0 * u) as i32);
        let (w, h) = (libm::round((x1 - x0) * u) as i32, libm::round((y1 - y0) * u) as i32);
        s.round(px, py, w, h, (u * 0.9) as i32, WHITE);
    };
    bar(6.0, 2.5, 8.2, 13.0); // stem
    bar(3.5, 5.0, 11.0, 7.0); // cross bar
    bar(6.0, 11.0, 11.0, 13.0); // foot
    let r = libm::round(1.7 * u) as i32;
    s.circle((ox + 12.6 * u) as i32, (oy + 3.4 * u) as i32, r, C_SPARK, true);
}

/// The height of one entry; draws it when given a surface.
fn entry_block(mut s: Option<&mut Surface>, e: &Entry, col_x: i32, col_w: i32, y: i32) -> i32 {
    let t = trimmed(&e.text);
    if t.is_empty() {
        return -GAP; // nothing to show
    }
    match e.kind {
        Kind::User => {
            let maxw = col_w * 3 / 4 - 28;
            let lines = count_lines(t, maxw);
            let bw = (if lines == 1 { text_w(t) } else { maxw }) + 28;
            let bh = lines * LINE_H + 16;
            if let Some(s) = s.as_deref_mut() {
                s.round(col_x + col_w - bw, y, bw, bh, 14, C_USER);
                draw_lines(s, t, col_x + col_w - bw + 14, y + 8, maxw, C_TEXT);
            }
            bh
        }
        Kind::Reply => {
            let maxw = col_w - 40;
            if let Some(s) = s.as_deref_mut() {
                draw_logo(s, col_x, y, 24);
                draw_lines(s, t, col_x + 40, y + 2, maxw, C_TEXT);
            }
            (count_lines(t, maxw) * LINE_H + 4).max(26)
        }
        Kind::Note | Kind::Error => {
            // quieter, in a soft box
            let error = e.kind == Kind::Error;
            let maxw = col_w - 64;
            let lines = count_lines(t, maxw);
            let bh = lines * LINE_H + 10;
            if let Some(s) = s.as_deref_mut() {
                s.round(col_x + 40, y, col_w - 40, bh, 8, if error { C_ERROR_BG } else { C_NOTE_BG });
                // "[tool] details": the tool name in the accent colour
                let close = if t.len() > 2 && t[0] == b'[' { t[..t.len().min(40)].iter().position(|&b| b == b']') } else { None };
                match close {
                    Some(close) if !error && lines == 1 => {
                        let name = &t[1..close];
                        s.text(col_x + 52, y + 7, name, C_ACCENT, None, 1);
                        let mut rest = &t[close + 1..];
                        while let [b' ', r @ ..] = rest {
                            rest = r;
                        }
                        s.text(col_x + 52 + text_w(name) + 12, y + 7, rest, C_MUTED, None, 1);
                    }
                    _ => draw_lines(s, t, col_x + 52, y + 5, maxw, if error { C_ERROR } else { C_MUTED }),
                }
            }
            bh
        }
    }
}

impl HomeView {
    const fn new() -> HomeView {
        HomeView {
            entries: VecDeque::new(),
            open: false,
            hidden: false,
            status_on: false,
            status: Vec::new(),
            in_esc: false,
            ours: true,
            esc_buf: Vec::new(),
            input: Vec::new(),
            comp: Vec::new(),
            cursor: 0,
            converted: false,
            scroll: 0.0,
            max_scroll: 0,
            held: false,
            speed: 0.0,
            moved_at: 0,
            stepped_at: 0,
            dirty: true,
            send: (0, 0, 0),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Something outside changed what the view shows (the input method).
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn new_entry(&mut self, kind: Kind) -> &mut Vec<u8> {
        if self.entries.len() == MAX_ENTRIES {
            self.entries.pop_front(); // forget the oldest
        }
        self.entries.push_back(Entry { kind, text: Vec::new() });
        self.open = true;
        (self.scroll, self.speed) = (0.0, 0.0); // new text: back to the bottom
        &mut self.entries.back_mut().unwrap().text
    }

    fn marker(&mut self, code: u32, set: bool) {
        if !set {
            // END closes whatever was open
            if self.hidden {
                self.hidden = false;
            } else if self.status_on {
                self.status_on = false;
            } else {
                self.open = false;
            }
            return;
        }
        match code {
            7101 => _ = self.new_entry(Kind::Reply),
            7102 => _ = self.new_entry(Kind::Note),
            7103 => _ = self.new_entry(Kind::Error),
            7104 => {
                self.status_on = true;
                self.status.clear();
            }
            7105 => self.hidden = true,
            _ => {}
        }
    }

    /// Takes a piece of the shell's output. What a program writes (not
    /// `ours`) is text only: it cannot pass for an answer or a note.
    fn feed(&mut self, bytes: &[u8], ours: bool) {
        if ours != self.ours {
            self.ours = ours;
            self.in_esc = false; // nobody ends what another began
        }
        for &c in bytes {
            if !ours && self.entries.back().is_some_and(|e| self.open && e.text.len() > 20_000) {
                break;
            }
            if self.in_esc {
                if self.esc_buf.len() < 23 {
                    self.esc_buf.push(c);
                }
                let n = self.esc_buf.len();
                if ((b'@'..=b'~').contains(&c) && n > 1) || (n == 1 && c != b'[') {
                    if let [b'[', b'?', digits @ .., b'h' | b'l'] = self.esc_buf.as_slice() {
                        let code = core::str::from_utf8(digits).ok().and_then(|d| d.parse().ok()).unwrap_or(0);
                        if ours {
                            self.marker(code, c == b'h');
                        }
                    }
                    self.in_esc = false;
                }
                continue;
            }
            if c == 0x1B {
                self.in_esc = true;
                self.esc_buf.clear();
                continue;
            }
            if matches!(c, b'\r' | 8 | 7) || self.hidden {
                continue;
            }
            if self.status_on {
                self.status.push(c);
            } else if self.open {
                self.entries.back_mut().unwrap().text.push(c);
            } else if c != b'\n' {
                self.new_entry(Kind::Note).push(c); // no empty notes
            }
        }
        self.dirty = true;
    }

    fn add_user(&mut self, line: &[u8]) {
        self.new_entry(Kind::User).extend_from_slice(line);
        self.open = false;
        self.dirty = true;
    }

    pub fn set_input(&mut self, line: &[u8], cursor: usize, comp: &[u8], converted: bool) {
        let cursor = cursor.min(line.len());
        if self.input == line && self.comp == comp && self.converted == converted && self.cursor == cursor {
            return;
        }
        self.input = line.to_vec();
        self.comp = comp.to_vec();
        self.converted = converted;
        self.cursor = cursor;
        self.dirty = true;
    }

    pub fn scroll_by(&mut self, dy: i32) {
        self.scroll = (self.scroll + dy as f32).clamp(0.0, self.max_scroll as f32);
        self.speed = 0.0;
        self.dirty = true;
    }

    /// How far the text is past an end: above 0 past the oldest, below
    /// past the newest.
    fn over(&self) -> f32 {
        let most = self.max_scroll as f32;
        if self.scroll > most { self.scroll - most } else { self.scroll.min(0.0) }
    }

    /// A finger came down on the text: what was moving stops under it.
    pub fn touch(&mut self) {
        (self.held, self.speed) = (true, 0.0);
    }

    /// The finger moved `dy` pixels, at `now` (milliseconds): the text goes
    /// with it, and less and less the further it is pulled past an end.
    pub fn drag(&mut self, dy: i32, now: u64) {
        let over = self.over();
        let pulling = (over > 0.0 && dy > 0) || (over < 0.0 && dy < 0);
        let by = if pulling { dy as f32 / (1.0 + over.abs() / PULL) } else { dy as f32 };
        self.scroll += by;
        // the finger's speed, evened out over its last few movements
        let dt = now.saturating_sub(self.moved_at).clamp(1, 100) as f32;
        let fresh = self.held && now.saturating_sub(self.moved_at) < PAUSE;
        self.speed = if fresh { self.speed * 0.4 + by / dt * 0.6 } else { 0.0 };
        (self.held, self.moved_at, self.dirty) = (true, now, true);
    }

    /// The finger left: the text goes on at the speed it had, unless the
    /// finger had stopped first.
    pub fn release(&mut self, now: u64) {
        if !self.held {
            return;
        }
        self.held = false;
        if now.saturating_sub(self.moved_at) >= PAUSE || self.speed.abs() < SLOWEST * 8.0 {
            self.speed = 0.0;
        }
        self.speed = self.speed.clamp(-FASTEST, FASTEST);
        self.stepped_at = now;
    }

    /// Moves the text on its own up to `now`: a throw slows down evenly,
    /// and past an end the text is drawn back like on a spring.
    pub fn step(&mut self, now: u64) {
        let dt = now.saturating_sub(self.stepped_at).min(100);
        self.stepped_at = now;
        if self.held || (self.speed == 0.0 && self.over() == 0.0) {
            return;
        }
        for _ in 0..dt {
            let over = self.over();
            if over == 0.0 {
                self.speed *= SLOWING;
                if self.speed.abs() < SLOWEST {
                    self.speed = 0.0;
                    break;
                }
            } else {
                // a spring that does not swing back and forth
                self.speed -= SPRING * SPRING * over + 2.0 * SPRING * self.speed;
                if over.abs() < 0.5 && self.speed.abs() < SLOWEST {
                    self.scroll = if over > 0.0 { self.max_scroll as f32 } else { 0.0 };
                    self.speed = 0.0;
                    break;
                }
            }
            self.scroll += self.speed;
        }
        self.dirty = true;
    }

    /// A click at (x, y) in the view; returns what it types, if anything.
    pub fn click(&mut self, x: i32, y: i32) -> Option<Vec<u8>> {
        let (sx, sy, r) = self.send;
        let (dx, dy) = (x - sx, y - sy);
        (!self.input.is_empty() && dx * dx + dy * dy <= r * r).then(|| b"\n".to_vec())
    }

    fn draw_welcome(&mut self, s: &mut Surface, bottom: i32) {
        // No words of greeting: tom-os does not know the user's language.
        // The mark, and a line in English only where it fits.
        let size = 80;
        let y = (bottom / 2 - size).max(20);
        draw_logo(s, (s.w - size) / 2, y, size);
        let sub = b"What would you like to make? Ask in any language.";
        if text_w(sub) <= s.w - 32 {
            s.text((s.w - text_w(sub)) / 2, y + size + 24, sub, C_MUTED, None, 1);
        }
    }

    pub fn render(&mut self, s: &mut Surface) {
        self.dirty = false;
        s.fill(0, 0, s.w, s.h, C_BG);
        let col_w = (s.w - 64).min(MAX_COL);
        let col_x = (s.w - col_w) / 2;

        // input box: grows with the text, up to six lines
        let inner_w = col_w - 36 - 60;
        let mut all = self.input.clone();
        all.extend_from_slice(&self.comp);
        let lines = if all.is_empty() { 1 } else { count_lines(&all, inner_w).min(6) };
        let box_h = lines * LINE_H + 24;
        let box_y = s.h - 18 - box_h;
        let bottom = box_y - 14;

        // conversation
        let shown = self.entries.iter().any(|e| !trimmed(&e.text).is_empty());
        let status = !self.status.is_empty();
        if !shown && !status {
            self.draw_welcome(s, bottom);
            self.max_scroll = 0;
        } else {
            let mut total: i32 = self.entries.iter().map(|e| entry_block(None, e, col_x, col_w, 0) + GAP).sum();
            // the status text without its brackets, on as many lines as it needs
            let mut doing = self.status.as_slice();
            while let [b'(' | b' ', rest @ ..] = doing {
                doing = rest;
            }
            while let [rest @ .., b')' | b' '] = doing {
                doing = rest;
            }
            let doing_w = (col_w - 44).max(40);
            if status {
                total += count_lines(doing, doing_w).max(1) * LINE_H + GAP;
            }
            self.max_scroll = (total - bottom + 16).max(0);
            // few messages: start at the top; past an end, all of it moves
            let (over, most) = (self.over(), self.max_scroll as f32);
            let whole = |v: f32| (v + if v < 0.0 { -0.5 } else { 0.5 }) as i32;
            let mut y = (bottom - total + whole(self.scroll.clamp(0.0, most))).min(16) + whole(over);
            let clip = s.cy1;
            s.cy1 = s.cy1.min(bottom);
            for e in &self.entries {
                let height = entry_block(None, e, col_x, col_w, y);
                if y + height >= 0 && y < bottom {
                    entry_block(Some(s), e, col_x, col_w, y);
                }
                y += height + GAP;
            }
            if status {
                // the agent is working: three dots and the status text
                for d in 0..3 {
                    s.circle(col_x + 6 + d * 9, y + 10, 3, C_ACCENT, true);
                }
                let (mut pos, mut ly) = (0, y);
                while let Some((start, len)) = next_line(doing, &mut pos, doing_w) {
                    s.text(col_x + 40, ly + 2, &doing[start..start + len], C_MUTED, None, 1);
                    ly += LINE_H;
                }
            }
            s.cy1 = clip;
            if self.scroll >= 1.0 {
                // there is newer text below
                let more = b"v newer messages (scroll down / PageDown)";
                s.round((s.w - 360) / 2, bottom - 30, 360, 26, 13, C_TEXT);
                s.text((s.w - text_w(more)) / 2, bottom - 25, more, WHITE, None, 1);
            }
        }
        self.send = draw_line_box(s, (col_x, col_w, box_y, box_h, inner_w), display::INPUT_HINT.as_bytes(), &self.input, self.cursor, &self.comp, self.converted);
    }
}

/// A box with a line being written in it: the text, the composition at the
/// cursor (highlighted), and the send and language signs. `hint` shows
/// while it is empty. Returns the send button's x, y and radius.
#[allow(clippy::too_many_arguments)]
fn draw_line_box(s: &mut Surface, (col_x, col_w, box_y, box_h, inner_w): (i32, i32, i32, i32, i32), hint: &[u8], input: &[u8], cursor: usize, comp: &[u8], converted: bool) -> (i32, i32, i32) {
    s.round(col_x, box_y, col_w, box_h, 16, C_BOX_LINE);
    s.round(col_x + 1, box_y + 1, col_w - 2, box_h - 2, 15, C_BOX);
    let (tx, ty) = (col_x + 18, box_y + 12);
    if input.is_empty() && comp.is_empty() {
        // on a narrow screen only the first part of the hint fits
        let full = core::str::from_utf8(hint).unwrap_or("");
        let short = full.split("   ").next().unwrap_or(full);
        let placeholder = if text_w(full.as_bytes()) <= inner_w { full } else { short };
        s.text(tx, ty + 2, placeholder.as_bytes(), C_MUTED, None, 1);
        s.fill(tx, ty, 2, 18, C_ACCENT);
    } else {
        // the line with the composition (highlighted) and the caret at the cursor
        let mut all = input[..cursor].to_vec();
        let comp_from = all.len();
        all.extend_from_slice(comp);
        let caret = all.len();
        all.extend_from_slice(&input[cursor..]);
        // a text longer than the box: its end is shown
        let hidden = (count_lines(&all, inner_w) - (box_h - 24) / LINE_H).max(0);
        let clip = (s.cy0, s.cy1);
        (s.cy0, s.cy1) = (s.cy0.max(box_y + 6), s.cy1.min(box_y + box_h - 6));
        let (mut pos, mut y) = (0, ty - hidden * LINE_H);
        let (mut cx, mut cy) = (tx, y);
        while let Some((start, len)) = next_line(&all, &mut pos, inner_w) {
            let end = start + len;
            let (mut x, mut i) = (tx, start);
            while i < end {
                let (cp, used) = utf8_decode(&all[i..end]);
                let w = char_w(cp);
                if i == caret {
                    (cx, cy) = (x, y);
                }
                if i >= comp_from && i < caret {
                    s.fill(x, y, w, 20, if converted { C_CONV } else { C_COMP });
                }
                s.text(x, y + 2, &all[i..i + used], C_TEXT, None, 1);
                x += w;
                i += used;
            }
            if caret >= end {
                (cx, cy) = (x, y); // at or after the end of this line
            }
            y += LINE_H;
        }
        s.fill(cx, cy, 2, 18, C_ACCENT);
        (s.cy0, s.cy1) = clip;
    }
    // language and send buttons
    let r = 14;
    let (sx, sy) = (col_x + col_w - 12 - r, box_y + box_h - 8 - r);
    s.circle(sx, sy, r, if input.is_empty() { C_SEND_OFF } else { C_ACCENT }, true);
    s.text(sx - 8, sy - 8, "↑".as_bytes(), WHITE, None, 1);
    if console::ime_enabled() {
        s.text(sx - r - 26, sy - 8, "あ".as_bytes(), C_ACCENT, None, 1);
    } else {
        s.text(sx - r - 22, sy - 8, b"A", C_MUTED, None, 1);
    }
    (sx, sy, r)
}

/// How high the box of `draw_ask` is for this text.
pub fn ask_height(w: i32, input: &[u8], comp: &[u8]) -> i32 {
    let all = [input, comp].concat();
    let lines = if all.is_empty() { 1 } else { count_lines(&all, w - 24 - 36 - 60).min(4) };
    lines * LINE_H + 24 + 16
}

/// The line an app asks for (tomos.readline in an app that draws), in a
/// box across the screen with its bottom at `bottom`.
pub fn draw_ask(s: &mut Surface, bottom: i32, hint: &[u8], input: &[u8], cursor: usize, comp: &[u8], converted: bool) {
    let h = ask_height(s.w, input, comp);
    s.fill(0, bottom - h, s.w, h, C_BG);
    draw_line_box(s, (12, s.w - 24, bottom - h + 8, h - 16, s.w - 24 - 36 - 60), hint, input, cursor, comp, converted);
}

// ---------------------------------------------------------- the one view

/// The shell's chat view; None in text mode.
static HOME: KCell<Option<HomeView>> = KCell::new(None);

/// Creates the view (graphical mode).
pub fn create() {
    HOME.with(|h| *h = Some(HomeView::new()));
}

/// Runs `f` on the view, if there is one.
pub fn with<R>(f: impl FnOnce(&mut HomeView) -> R) -> Option<R> {
    HOME.with(|h| h.as_mut().map(f))
}

/// Takes a piece of the shell's output.
pub fn feed(bytes: &[u8]) {
    let ours = !crate::run::running();
    with(|v| v.feed(bytes, ours));
}

/// Shows a line the user sent, if the calling thread writes to the view.
pub fn add_user_line(line: &[u8]) {
    if console::has_home(sched::tty()) {
        with(|v| v.add_user(line));
    }
}
