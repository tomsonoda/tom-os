// SPDX-License-Identifier: GPL-2.0-only
//! Window manager and compositor.
//!
//! Two layouts:
//! - Full screen (default), like a phone: the home screen is the shell (the
//!   prompt). Apps open on top of it, one at a time, filling the screen.
//!   Click or drag up the bar at the bottom to go home; drag it sideways to
//!   switch between running apps; the card view shows all running apps.
//! - Windows: overlapping windows with title bars, dragged with the mouse.
//!
//! The compositor draws into a shadow buffer at 1/scale of the display size
//! and redraws only what changed.
//!
//! Windows are named by an id that is never reused. Code outside (the
//! scheduler, apps) only holds ids, so a window that has been closed is
//! simply not found any more.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::console::{self, TERM_CONT, TtyId};
use crate::gfx::{self, Surface, font_wide};
use crate::rt::{KCell, lossy};
use crate::sched::{self, ThreadId};
use crate::{cpu, home};

const MAX_WINDOWS: usize = 12;
const CELL_W: i32 = 8;
const CELL_H: i32 = 16;

// windows layout
const TITLE_H: i32 = 20;
const BORDER: i32 = 1;
// full-screen layout
const STATUS_H: i32 = 24;
const BAR_H: i32 = 28;
/// a press that has moved less than this is a click
const TAP: i32 = 24;
const ARROW_W: i32 = 40;

const COL_DESKTOP: u32 = 0x1F4E5F;
const COL_HINT: u32 = 0x9FC3CF;
const COL_BORDER: u32 = 0x10181C;
const COL_TITLE_ON: u32 = 0x2F6DB5;
const COL_TITLE_OFF: u32 = 0x5A6268;
const COL_TITLE_TEXT: u32 = 0xFFFFFF;
const COL_CLOSE: u32 = 0xC8473E;
// full-screen layout: soft, light bars matching the home screen
const COL_BAR: u32 = 0xF2F6F5;
const COL_BAR_LINE: u32 = 0xDCE5E3;
const COL_BAR_TEXT: u32 = 0x1E2B2E;
const COL_BAR_DIM: u32 = 0x8A9A9C;
const COL_PILL: u32 = 0x24383B;
const COL_OVERVIEW: u32 = 0xDDE8E6;
const COL_ACCENT: u32 = 0x0E9F8E;
const COL_APP_BG: u32 = 0x000000;

const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xC0C0C0, 0x555555, 0x5555FF, 0x55FF55,
    0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

const CURSOR: [&[u8]; 17] = [
    b"X           ",
    b"XX          ",
    b"X.X         ",
    b"X..X        ",
    b"X...X       ",
    b"X....X      ",
    b"X.....X     ",
    b"X......X    ",
    b"X.......X   ",
    b"X........X  ",
    b"X.....XXXXX ",
    b"X..X..X     ",
    b"X.X X..X    ",
    b"XX  X..X    ",
    b"X    X..X   ",
    b"     X..X   ",
    b"      XX    ",
];
const CURSOR_W: i32 = 12;
const CURSOR_H: i32 = 17;

const MIN_W: i32 = crate::arch::display::MIN_SIZE.0;
const MIN_H: i32 = crate::arch::display::MIN_SIZE.1;

pub const LAYOUT_FULL: i32 = 0;
pub const LAYOUT_WINDOWS: i32 = 1;

// scancodes (extended keys have 0x80 added)
const KEY_ESC: i32 = 0x01;
const KEY_TAB: i32 = 0x0F;
const KEY_Q: i32 = 0x10;
const KEY_ENTER: i32 = 0x1C;
const KEY_H: i32 = 0x23;
const KEY_KP_ENTER: i32 = 0x9C;
const KEY_UP: i32 = 0xC8;
const KEY_PGUP: i32 = 0xC9;
const KEY_LEFT: i32 = 0xCB;
const KEY_RIGHT: i32 = 0xCD;
const KEY_DOWN: i32 = 0xD0;
const KEY_PGDN: i32 = 0xD1;

/// Names a window; never 0, never reused.
pub type Id = usize;

fn redraw_term(tty: TtyId) {
    console::with_term(tty, |t| t.dirty = !0);
}

/// Does this tty's output go to the home screen's chat view?
fn has_view(tty: TtyId) -> bool {
    console::has_home(tty)
}

// ----------------------------------------------------------------- state

/// How a point on the screen becomes one on an app's canvas.
struct PointMap {
    id: Id,
    vx: i32,
    vy: i32,
    k: i32,
    turned: bool,
    /// the canvas's width and height, and its size on the screen
    w: i32,
    h: i32,
    vw: i32,
    vh: i32,
}

impl PointMap {
    fn at(&self, x: i32, y: i32) -> (i32, i32) {
        if self.turned {
            // (in proportion: a turned canvas may be shown smaller)
            let (vw, vh) = (self.vw.max(1) as i64, self.vh.max(1) as i64);
            (((y - self.vy) as i64 * self.w as i64 / vh) as i32, self.h - 1 - ((x - self.vx) as i64 * self.h as i64 / vw) as i32)
        } else {
            ((x - self.vx) / self.k, (y - self.vy) / self.k)
        }
    }
}

struct Window {
    id: Id,
    /// content rectangle on screen (windows layout)
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// what the kernel calls it; a title the app gives comes after it
    label: String,
    title: String,
    /// what the compositor shows
    front: Vec<u32>,
    /// the canvas the app draws on (graphics windows)
    back: Vec<u32>,
    /// false: shows the tty's terminal, true: shows the canvas
    canvas: bool,
    /// the canvas is wider than tall and shown turned a quarter, for the
    /// phone held sideways (gfx.landscape)
    turned: bool,
    /// the app has asked about keys: it gets the on-screen keyboard
    asks_keys: bool,
    /// it asks where the pointer (a finger) is: it can do without keys
    asks_mouse: bool,
    /// a line the app's user is writing (tomos.readline in an app that
    /// draws): shown in a box over the app, with the on-screen keyboard
    ask: Option<Ask>,
    tty: TtyId,
    /// the thread stopped when the window is closed; 0 = not closable
    owner: ThreadId,
    /// keys currently held (scancode, +0x80 for extended)
    keys: [bool; 256],
    /// keys pressed since the app last asked about them, so that a short
    /// press between two frames is not missed
    key_latch: [bool; 256],
    /// mouse position inside the content, buttons
    mx: i32,
    my: i32,
    mb: i32,
    /// buttons pressed since the app last looked (short clicks)
    mb_latch: i32,
    /// where the left button went down and the app has not asked yet (gfx.tap)
    /// (and when: one the app did not ask about for a while is forgotten)
    taps: Vec<(i32, i32, u64)>,
    /// whether the app asked for presses (gfx.tap) in this frame, and in
    /// the one before: presses made while it showed no buttons (a game pad
    /// read with gfx.mouse, on a map) are not presses on the buttons of
    /// the next scene (a shop)
    tap_asked: bool,
    tap_asked_before: bool,
    /// every finger on the app, in its own coordinates (a touch screen
    /// that tells fingers apart)
    fingers: Vec<(i32, i32)>,
    last_flip: u64,
}

// ------------------------------------------------------------ mirroring
// The screen, at half size on a large one, in datagrams for a viewer on
// another computer (tools/mirror_view.py). A copy of what the viewer was
// sent is kept, so that of a row that was drawn again only the pixels
// that differ go out (a game redraws all of its window every frame, but
// little of it changes). Rows waiting to be sent are taken in turn, so
// that none waits behind others; and all rows are sent again, slowly, so
// that a lost datagram is made good. Colors are RGB565 in runs.
// Datagrams (little-endian):
//   "TM" 1 0, width, height, row, first column, pixels (u16 each), then
//       runs of (count: u8, color: u16)
//   "TM" 2 0, width, height, x, y, finger down (u8): where the finger is

struct Mirror {
    /// size of the mirror image, and screen pixels per mirror pixel
    size: (i32, i32),
    d: i32,
    /// what the viewer was sent (RGB565, row by row)
    sent: Vec<u16>,
    /// columns of each row drawn since it was looked at (a..b; empty: none)
    drawn: Vec<(i32, i32)>,
    /// the row to look at first next time
    next: i32,
    /// the next row of the slow round
    sweep: i32,
    /// the finger as last told, and when
    finger: (i32, i32, bool),
    finger_at: u64,
}

impl Mirror {
    fn new(sw: i32, sh: i32) -> Mirror {
        let d = if sw >= 720 { 2 } else { 1 };
        let (mw, mh) = (sw / d, sh / d);
        Mirror {
            size: (mw, mh),
            d,
            // the viewer starts black
            sent: alloc::vec![0; (mw * mh).max(0) as usize],
            drawn: alloc::vec![(0, mw); mh.max(0) as usize],
            next: 0,
            sweep: 0,
            finger: (-1, -1, false),
            finger_at: 0,
        }
    }

    /// Screen pixels (x0, y0, x1, y1) were drawn.
    fn mark(&mut self, (x0, y0, x1, y1): (i32, i32, i32, i32)) {
        let d = self.d;
        let (a, b) = ((x0 / d).max(0), ((x1 + d - 1) / d).min(self.size.0));
        if a >= b {
            return;
        }
        for my in (y0 / d).max(0)..((y1 + d - 1) / d).min(self.size.1) {
            let r = &mut self.drawn[my as usize];
            *r = if r.0 >= r.1 { (a, b) } else { (r.0.min(a), r.1.max(b)) };
        }
    }
}

/// Columns `a..b` of mirror row `my`, averaged from `d` x `d` screen pixels.
fn mirror_pixels(shadow: &[u32], sw: i32, d: i32, my: i32, a: i32, b: i32, out: &mut Vec<u16>) {
    out.clear();
    for mx in a..b {
        let (mut r, mut g, mut bl) = (0u32, 0u32, 0u32);
        for dy in 0..d {
            let at = ((my * d + dy) * sw + mx * d) as usize;
            for dx in 0..d as usize {
                let c = shadow.get(at + dx).copied().unwrap_or(0);
                (r, g, bl) = (r + (c >> 16 & 0xFF), g + (c >> 8 & 0xFF), bl + (c & 0xFF));
            }
        }
        let n = (d * d) as u32;
        out.push(((r / n >> 3) << 11 | (g / n >> 2) << 5 | bl / n >> 3) as u16);
    }
}

/// Datagrams of mirror row `my`, whose columns from `first` on are
/// `pixels`; gives their size.
fn mirror_row((mw, mh): (i32, i32), my: i32, first: i32, pixels: &[u16], out: &mut Vec<Vec<u8>>) -> usize {
    let mut total = 0;
    let mut i = 0;
    while i < pixels.len() {
        let mut p = Vec::with_capacity(1200);
        p.extend_from_slice(b"TM\x01\x00");
        for v in [mw, mh, my, first + i as i32, 0] {
            p.extend_from_slice(&(v as u16).to_le_bytes());
        }
        let start = i;
        while i < pixels.len() && p.len() < 1190 {
            let c = pixels[i];
            let mut n = 1;
            while i + n < pixels.len() && n < 255 && pixels[i + n] == c {
                n += 1;
            }
            p.push(n as u8);
            p.extend_from_slice(&c.to_le_bytes());
            i += n;
        }
        p[12..14].copy_from_slice(&((i - start) as u16).to_le_bytes());
        total += p.len();
        out.push(p);
    }
    total
}

impl Wm {
    /// Up to about `budget` bytes of datagrams for the viewer; `sweep_rows`
    /// rows of the slow round at most.
    fn mirror_packets(&mut self, budget: usize, sweep_rows: i32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let Some(mut m) = self.mirror.take() else { return out };
        if !self.shadow.is_empty() {
            if Mirror::new(self.sw, self.sh).size != m.size {
                // the screen changed size
                m = Mirror::new(self.sw, self.sh);
            }
            let (d, size) = (m.d, m.size);
            let finger = (self.mouse_x / d, self.mouse_y / d, self.mouse_b & 1 != 0);
            let t = now();
            if finger != m.finger || t - m.finger_at >= 250 {
                let mut p = Vec::from(&b"TM\x02\x00"[..]);
                for v in [size.0, size.1, finger.0, finger.1] {
                    p.extend_from_slice(&(v as u16).to_le_bytes());
                }
                p.push(finger.2 as u8);
                out.push(p);
                (m.finger, m.finger_at) = (finger, t);
            }
            let mut used = 0;
            let mut row = Vec::with_capacity(size.0 as usize);
            // rows drawn, from where the last look stopped
            for k in 0..size.1 {
                let my = (m.next + k) % size.1;
                let (a, b) = m.drawn[my as usize];
                if a >= b {
                    continue;
                }
                if used >= budget {
                    m.next = my;
                    break;
                }
                m.drawn[my as usize] = (0, 0);
                mirror_pixels(&self.shadow, self.sw, d, my, a, b, &mut row);
                let at = (my * size.0) as usize;
                let sent = &mut m.sent[at + a as usize..at + b as usize];
                let Some(first) = (0..row.len()).find(|&i| row[i] != sent[i]) else { continue };
                let last = (0..row.len()).rfind(|&i| row[i] != sent[i]).unwrap_or(first);
                sent[first..=last].copy_from_slice(&row[first..=last]);
                used += mirror_row(size, my, a + first as i32, &row[first..=last], &mut out);
            }
            for _ in 0..sweep_rows {
                if used >= budget {
                    break;
                }
                m.sweep = if m.sweep + 1 >= size.1 { 0 } else { m.sweep + 1 };
                let at = (m.sweep * size.0) as usize;
                used += mirror_row(size, m.sweep, 0, &m.sent[at..at + size.0 as usize], &mut out);
            }
        }
        self.mirror = Some(m);
        out
    }
}

/// Starts (true) or stops keeping track of what to show on another computer.
pub fn mirror(on: bool) {
    WM.with(|wm| wm.mirror = on.then(|| Mirror::new(wm.sw, wm.sh)))
}

/// The next datagrams for the viewer (see Wm::mirror_packets).
pub fn mirror_packets(budget: usize, sweep_rows: i32) -> Vec<Vec<u8>> {
    WM.with(|wm| wm.mirror_packets(budget, sweep_rows))
}

// ------------------------------------------------- on-screen keyboard
// For machines with a touch screen and no keys (a phone started without
// Android). It sits above the home bar in the full-screen layout and types
// by pressing the keys of a PC keyboard, so that everything a keyboard
// does (shift, the input method) works the same.

const OSK_ROW: i32 = 40;
const OSK_ROWS: usize = 6;
const OSK_H: i32 = OSK_ROWS as i32 * OSK_ROW + 8;
/// The keyboard along the side, for an app held sideways: the keys of
/// games (the arrows, space, enter, esc and letters games use), two rows,
/// so that the game keeps most of the narrow side.
const OSK_SIDE_H: i32 = 2 * OSK_ROW + 8;

fn osk_side_rows() -> Vec<Vec<OskKey>> {
    let wide = |label: &'static str, act: OskAct, halves: i32| OskKey { label, act, halves };
    let mut first = Vec::from([wide("esc", OskAct::Key(0x01, false), 2)]);
    first.extend([("←", 0x4B), ("↑", 0x48), ("↓", 0x50), ("→", 0x4D)].map(|(label, code)| wide(label, OskAct::Ext(code), 3)));
    first.extend([wide("space", OskAct::Key(0x39, false), 4), wide("enter", OskAct::Key(0x1C, false), 2)]);
    let second = [("q", 0x10), ("w", 0x11), ("e", 0x12), ("r", 0x13), ("a", 0x1E), ("s", 0x1F), ("d", 0x20), ("f", 0x21), ("z", 0x2C), ("x", 0x2D)]
        .map(|(label, code)| wide(label, OskAct::Key(code, false), 2))
        .to_vec();
    Vec::from([first, second])
}
const SC_SHIFT: u8 = 0x2A;
const SC_CTRL: u8 = 0x1D;
const SC_C: u8 = 0x2E;

#[derive(Clone, Copy, PartialEq)]
enum OskAct {
    /// presses the key with this scancode, with shift held or not
    Key(u8, bool),
    /// presses it with Ctrl held (Ctrl-C: stop)
    Ctrl(u8),
    /// presses a key that has an E0 prefix on a PC keyboard (the arrows)
    Ext(u8),
    /// capitals and back
    Shift,
    /// signs and back
    Signs,
}

#[derive(Clone, Copy)]
struct OskKey {
    label: &'static str,
    act: OskAct,
    /// width in halves of a tenth of the screen
    halves: i32,
}

/// The rows of a layer: 0 letters, 1 capitals, 2 signs. The last row,
/// esc and the arrows, is the same in all: the arrows move the cursor in a line and go
/// through the lines typed before.
fn osk_rows(layer: i32) -> [Vec<OskKey>; OSK_ROWS] {
    // one key per character of `labels`, with the scancodes `codes`
    let keys = |labels: &'static str, codes: &[u8], shift: &[bool]| -> Vec<OskKey> {
        (0..labels.len())
            .map(|i| OskKey { label: &labels[i..i + 1], act: OskAct::Key(codes[i], shift[i % shift.len()]), halves: 2 })
            .collect()
    };
    let wide = |label: &'static str, act: OskAct, halves: i32| OskKey { label, act, halves };
    let run = |first: u8, n: u8| (first..first + n).collect::<Vec<u8>>();
    let (digits, top, middle, bottom) = (run(0x02, 10), run(0x10, 10), run(0x1E, 9), run(0x2C, 7));
    let space = wide("", OskAct::Key(0x39, false), 8);
    let enter = wide("enter", OskAct::Key(0x1C, false), 5);
    // del is at the end of the row of a..l, two rows above enter and not
    // next to it: a finger that misses del must not send the line
    let back = wide("del", OskAct::Key(0x0E, false), 2);
    let shift = wide("shift", OskAct::Shift, 3);
    // esc ends most games; the arrows steer them
    let mut arrows = Vec::from([wide("esc", OskAct::Key(0x01, false), 4)]);
    arrows.extend([("←", 0x4B), ("↑", 0x48), ("↓", 0x50), ("→", 0x4D)].map(|(label, code)| wide(label, OskAct::Ext(code), 4)));
    let mut rows = [keys("1234567890", &digits, &[false]), Vec::new(), Vec::new(), Vec::new(), Vec::new(), arrows];
    match layer {
        2 => {
            rows[1] = keys("!@#$%^&*()", &digits, &[true]);
            rows[2] = keys("~[]{}\\|=+", &[0x29, 0x1A, 0x1B, 0x1A, 0x1B, 0x2B, 0x2B, 0x0D, 0x0D], &[true, false, false, true, true, false, true, false, true]);
            rows[2].push(back);
            rows[3].push(wide("tab", OskAct::Key(0x0F, false), 4));
            rows[3].extend(keys("`;:'\"<>?", &[0x29, 0x27, 0x27, 0x28, 0x28, 0x33, 0x34, 0x35], &[false, false, true, false, true, true, true, true]));
            rows[4] = [wide("abc", OskAct::Signs, 3), wide("_", OskAct::Key(0x0C, true), 2), space, wide(",", OskAct::Key(0x33, false), 2), enter].into();
        }
        _ => {
            let up = layer == 1;
            rows[1] = keys(if up { "QWERTYUIOP" } else { "qwertyuiop" }, &top, &[up]);
            rows[2] = keys(if up { "ASDFGHJKL" } else { "asdfghjkl" }, &middle, &[up]);
            rows[2].push(back);
            rows[3].push(shift);
            rows[3].extend(keys(if up { "ZXCVBNM" } else { "zxcvbnm" }, &bottom, &[up]));
            rows[3].push(wide(if up { "_" } else { "-" }, OskAct::Key(0x0C, up), 3));
            let (slash, dot) = if up { (wide("?", OskAct::Key(0x35, true), 2), wide(",", OskAct::Key(0x33, false), 2)) } else { (wide("/", OskAct::Key(0x35, false), 2), wide(".", OskAct::Key(0x34, false), 2)) };
            // what Ctrl-C does on a keyboard: stops /send, an app, a question
            let stop = wide("stop", OskAct::Ctrl(SC_C), 3);
            rows[4] = [wide("#+=", OskAct::Signs, 3), stop, slash, wide("", OskAct::Key(0x39, false), 5), dot, enter].into();
        }
    }
    rows
}

struct Wm {
    active: bool,
    layout: i32,
    /// the on-screen keyboard: wanted on this machine, its layer, the key
    /// presses (scancode, down) it has made and not yet passed on, whether
    /// the pointer went down on it, and the key shown as pressed
    osk: bool,
    osk_was: bool,
    volume_was: Option<(usize, usize)>,
    battery_was: Option<(u8, bool)>,
    /// an answer was being written when the screen was last looked at
    writing_was: bool,
    osk_layer: i32,
    osk_out: Vec<(u8, bool, bool)>,
    /// the releases of the key the finger is on, passed on when it is lifted
    osk_up: Vec<(u8, bool, bool)>,
    osk_held: bool,
    osk_lit: Option<(i32, i32)>,
    /// composed image at 1/scale size, copied to the framebuffer
    shadow: Vec<u32>,
    sw: i32,
    sh: i32,
    scale: i32,
    /// scratch: one scaled-up row
    line: Vec<u32>,
    windows: Vec<Window>,
    /// bottom .. top; the top window has the focus
    zorder: Vec<Id>,
    /// creation order: the left-to-right order of apps
    order: Vec<Id>,
    next_id: Id,
    cascade: i32,
    mouse_x: i32,
    mouse_y: i32,
    mouse_b: i32,
    /// the screen shown on another computer (mirror.rs), if it is
    mirror: Option<Mirror>,
    /// pending damage: x0, y0, x1, y1 (empty if x1 <= x0)
    damage: (i32, i32, i32, i32),
    last_compose: u64,
    last_minute: i64,
    last_home_render: u64,

    // windows layout: dragging a window by its title bar
    drag: Option<Id>,
    drag_dx: i32,
    drag_dy: i32,

    // full-screen layout
    /// the shell; apps open on top of it
    home: Option<Id>,
    /// the home bar is being dragged
    gesture: bool,
    /// where the left button went down
    press_x: i32,
    press_y: i32,
    /// horizontal offset while switching apps
    slide_off: i32,
    anim: bool,
    anim_target: i32,
    /// focused once the animation reaches its target
    anim_next: Option<Id>,
    /// vertical: an app sliding up (opening) or down (to home)
    vanim: bool,
    voff: i32,
    vtarget: i32,
    vtop: Option<Id>,
    vbehind: Option<Id>,
    vnext: Option<Id>,

    /// the chat is being dragged: where the pointer was
    chat_drag: Option<i32>,
    /// the fingers that are down, by the touch screen's numbers for them
    finger_ids: Vec<u8>,

    // full-screen layout: the card view of running apps
    overview: bool,
    /// index (among apps) of the card in the middle
    ov_sel: i32,
    /// extra horizontal offset while dragging the row
    ov_scroll: i32,
    /// how far the pressed card has been dragged up
    ov_lift: i32,
    /// card under the pointer when the button went down; -2: the home bar
    ov_press_card: i32,
    ov_dragging: bool,
    /// where Esc goes back to
    ov_return: Option<Id>,
    /// the button went down inside the card view
    ov_pressed: bool,
}

/// No function here waits or yields while it holds the state.
static WM: KCell<Wm> = KCell::new(Wm {
    active: false,
    layout: LAYOUT_FULL,
    osk: false,
    osk_was: false,
    volume_was: None,
    battery_was: None,
    writing_was: false,
    osk_layer: 0,
    osk_out: Vec::new(),
    osk_up: Vec::new(),
    osk_held: false,
    osk_lit: None,
    shadow: Vec::new(),
    sw: 0,
    sh: 0,
    scale: 1,
    line: Vec::new(),
    windows: Vec::new(),
    zorder: Vec::new(),
    order: Vec::new(),
    next_id: 1,
    cascade: 0,
    mouse_x: 0,
    mouse_y: 0,
    mouse_b: 0,
    mirror: None,
    damage: (0, 0, 0, 0),
    last_compose: 0,
    last_minute: -1,
    last_home_render: 0,
    drag: None,
    drag_dx: 0,
    drag_dy: 0,
    home: None,
    gesture: false,
    press_x: 0,
    press_y: 0,
    slide_off: 0,
    anim: false,
    anim_target: 0,
    anim_next: None,
    vanim: false,
    voff: 0,
    vtarget: 0,
    vtop: None,
    vbehind: None,
    vnext: None,
    chat_drag: None,
    finger_ids: Vec::new(),
    overview: false,
    ov_sel: 0,
    ov_scroll: 0,
    ov_lift: 0,
    ov_press_card: -1,
    ov_dragging: false,
    ov_return: None,
    ov_pressed: false,
});

/// How long a press waits for the app to ask about it (ms).
const STALE_TAP: u64 = 700;

fn now() -> u64 {
    cpu::time_ms()
}

fn kill(owner: ThreadId) {
    if owner != 0 {
        sched::kill(owner);
    }
}

/// Zero-filled pixels, or None if there is not enough memory.
fn alloc_pixels(w: i32, h: i32) -> Option<Vec<u32>> {
    let n = (w.max(0) as usize).checked_mul(h.max(0) as usize)?;
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0);
    Some(v)
}

/// Large screens get everything drawn twice as big, so text stays readable.
pub fn default_scale(w: i32, h: i32) -> i32 {
    if w >= 2048 && h >= 1200 { 2 } else { 1 }
}

/// How full the battery is, in the status bar at `x`: a battery filled as
/// far as it is (green while it charges, red when little is left), and
/// the percent; 41 dots wide.
fn draw_battery(s: &mut Surface, x: i32, percent: u8, charging: bool) {
    let low = percent <= 15 && !charging;
    let color = if low { 0xD83A3A } else { COL_BAR_DIM };
    // the outline, its tip, and what is in it
    s.fill(x, 7, 12, 10, color);
    s.fill(x + 1, 8, 10, 8, COL_BAR);
    s.fill(x + 12, 10, 2, 4, color);
    let full = (percent as i32 * 8 + 50) / 100;
    s.fill(x + 2, 9, full.max(1), 6, if charging { 0x3CB44A } else { color });
    text_at(s, x + 17, 4, &format!("{percent}%"), color);
}

fn text_at(s: &mut Surface, x: i32, y: i32, text: &str, color: u32) {
    s.text(x, y, text.as_bytes(), color, None, 1);
}

/// Moves `v` towards `target`; true once it has arrived.
fn approach(v: &mut i32, target: i32) -> bool {
    let diff = target - *v;
    let mut step = diff / 4;
    if step > -12 && step < 12 {
        step = if diff > 0 { 12 } else { -12 };
    }
    if diff == 0 || (diff > 0 && step >= diff) || (diff < 0 && step <= diff) {
        *v = target;
        return true;
    }
    *v += step;
    false
}

/// A window's title cut to what fits in `width` pixels.
fn title_fitting(title: &str, width: i32) -> &[u8] {
    let max = (width.max(0) / CELL_W) as usize;
    let mut end = title.len().min(max);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title.as_bytes()[..end]
}

/// The line being written for an app: what it is for, the text, the
/// cursor in it, the input method's composition, and whether that is a
/// conversion.
pub struct Ask {
    pub hint: Vec<u8>,
    pub text: Vec<u8>,
    pub cursor: usize,
    pub comp: Vec<u8>,
    pub converted: bool,
}

impl Wm {
    fn win(&self, id: Id) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn win_mut(&mut self, id: Id) -> Option<&mut Window> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    fn focused(&self) -> Option<Id> {
        self.zorder.last().copied()
    }

    fn area_y(&self) -> i32 {
        STATUS_H
    }

    fn area_h(&self) -> i32 {
        // (a line asked for is written over the app, which keeps its room)
        // (a keyboard along the side, for an app held sideways, takes no
        // room from the height)
        self.sh - STATUS_H - BAR_H - if self.osk_shown() && !self.osk_side() && self.asking().is_none() { OSK_H } else { 0 }
    }

    /// The keyboard is for an app held sideways (gfx.landscape): it lies
    /// along the edge that is the bottom then (the left one), turned as
    /// the app is, so that it reads upright with the phone held so.
    fn osk_side(&self) -> bool {
        // (a line to write gets the whole keyboard, upright)
        self.osk_shown() && self.asking().is_none() && self.focused().and_then(|id| self.win(id)).is_some_and(|w| w.turned)
    }

    /// Where the keyboard is on the screen: (x, y, width, height).
    fn osk_rect(&self) -> (i32, i32, i32, i32) {
        if self.osk_side() {
            (0, STATUS_H, OSK_SIDE_H, self.sh - STATUS_H - BAR_H)
        } else {
            (0, self.osk_y(), self.sw, OSK_H)
        }
    }

    /// Not under an app that draws and goes by the pointer, or never asks
    /// about keys (a game for fingers): it gets the room.
    fn osk_shown(&self) -> bool {
        let unused = self.focused().and_then(|id| self.win(id)).is_some_and(|w| w.canvas && w.ask.is_none() && (w.asks_mouse || !w.asks_keys));
        self.osk && self.layout == LAYOUT_FULL && !unused
    }

    /// The line the app in front is asking for.
    fn asking(&self) -> Option<&Ask> {
        self.focused().and_then(|id| self.win(id)).filter(|w| w.canvas).and_then(|w| w.ask.as_ref())
    }

    /// Where the box with that line ends: above the on-screen keyboard,
    /// or at the bottom of the screen.
    fn ask_bottom(&self) -> i32 {
        if self.osk_shown() {
            self.osk_y()
        } else if self.layout == LAYOUT_FULL {
            self.sh - BAR_H
        } else {
            self.sh
        }
    }

    fn draw_ask(&self, s: &mut Surface) {
        if let Some(a) = self.asking().filter(|_| !self.overview) {
            home::draw_ask(s, self.ask_bottom(), &a.hint, &a.text, a.cursor, &a.comp, a.converted);
        }
    }

    fn osk_y(&self) -> i32 {
        self.sh - BAR_H - OSK_H
    }

    /// The keys of the current layer with their places on a keyboard
    /// `width` wide whose top is at `top`: (row, index in the row, x, y,
    /// width, key). The keyboard as it reads: a sideways one is laid out
    /// as if the screen were turned.
    fn osk_keys(&self, width: i32, top: i32) -> Vec<(i32, i32, i32, i32, i32, OskKey)> {
        let mut out = Vec::new();
        let rows: Vec<Vec<OskKey>> = if self.osk_side() { osk_side_rows() } else { osk_rows(self.osk_layer).into_iter().collect() };
        for (r, row) in rows.iter().enumerate() {
            let mut halves = 0;
            for (i, &key) in row.iter().enumerate() {
                let (x0, x1) = (halves * width / 20, (halves + key.halves) * width / 20);
                out.push((r as i32, i as i32, x0, top + 4 + r as i32 * OSK_ROW, x1 - x0, key));
                halves += key.halves;
            }
        }
        out
    }

    /// A point on the screen in the keyboard as it reads, and the width of
    /// that keyboard (see `osk_keys`).
    fn osk_point(&self, x: i32, y: i32) -> (i32, i32, i32, i32) {
        let (_, ry, _, rh) = self.osk_rect();
        if self.osk_side() {
            // (turned as an app held sideways: its bottom on the left)
            (y - ry, OSK_SIDE_H - 1 - x, rh, 0)
        } else {
            (x, y, self.sw, self.osk_y())
        }
    }

    fn draw_osk(&self, s: &mut Surface) {
        if self.osk_side() {
            // drawn upright on a picture of its own, then put on the screen turned
            let (rx, ry, rw, rh) = self.osk_rect();
            let mut picture = alloc::vec![0u32; (rh * OSK_SIDE_H) as usize];
            gfx::draw_on(&mut picture, rh, OSK_SIDE_H, |p| self.draw_keys(p, rh, 0));
            s.blit_turned(rx, ry, rw, rh, &picture, rh);
        } else {
            self.draw_keys(s, self.sw, self.osk_y());
        }
    }

    /// The keyboard, `width` wide, its top at `y`.
    fn draw_keys(&self, s: &mut Surface, width: i32, y: i32) {
        s.fill(0, y, width, if self.osk_side() { OSK_SIDE_H } else { OSK_H }, COL_OVERVIEW);
        s.fill(0, y, width, 1, COL_BAR_LINE);
        for (r, i, x, y, w, key) in self.osk_keys(width, y) {
            let on = match key.act {
                OskAct::Shift => self.osk_layer == 1,
                OskAct::Signs => self.osk_layer == 2,
                OskAct::Key(..) | OskAct::Ctrl(..) | OskAct::Ext(..) => false,
            };
            let lit = self.osk_lit == Some((r, i));
            // enter and del are told apart at a glance: one in the accent
            // colour, the other dark
            let (enter, del) = (key.act == OskAct::Key(0x1C, false), key.act == OskAct::Key(0x0E, false));
            let color = if lit { COL_BAR_DIM } else if on || enter { COL_ACCENT } else if del { 0x6B7C80 } else { 0xFFFFFF };
            s.round(x + 2, y + 3, w - 4, OSK_ROW - 6, 6, color);
            let text = if on || lit || enter || del { 0xFFFFFF } else { COL_BAR_TEXT };
            // (a sign outside ASCII, like an arrow, is two cells wide)
            let cells: i32 = key.label.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            text_at(s, x + (w - cells * CELL_W) / 2, y + (OSK_ROW - CELL_H) / 2, key.label, text);
        }
    }

    /// The pointer went down on the keyboard at (x, y).
    fn osk_press(&mut self, x: i32, y: i32) {
        let (x, y, width, top) = self.osk_point(x, y);
        let hit = self.osk_keys(width, top).into_iter().find(|&(_, _, kx, ky, w, _)| x >= kx && x < kx + w && y >= ky && y < ky + OSK_ROW);
        let Some((r, i, _, _, _, key)) = hit else { return };
        self.osk_lit = Some((r, i));
        match key.act {
            OskAct::Shift => self.osk_layer = if self.osk_layer == 1 { 0 } else { 1 },
            OskAct::Signs => self.osk_layer = if self.osk_layer == 2 { 0 } else { 2 },
            // A key stays down while the finger is on it, as on a real
            // keyboard: games see it held (gfx.key) for as long as it is.
            OskAct::Key(code, shift) => {
                if shift {
                    self.osk_out.push((SC_SHIFT, false, true));
                }
                self.osk_out.push((code, false, true));
                self.osk_up.push((code, false, false));
                if shift {
                    self.osk_up.push((SC_SHIFT, false, false));
                }
                if self.osk_layer == 1 {
                    self.osk_layer = 0; // capitals are for one letter
                }
            }
            OskAct::Ctrl(code) => self.osk_out.extend([(SC_CTRL, false, true), (code, false, true), (code, false, false), (SC_CTRL, false, false)]),
            OskAct::Ext(code) => {
                self.osk_out.push((code, true, true));
                self.osk_up.push((code, true, false));
            }
        }
        if !matches!(key.act, OskAct::Key(..) | OskAct::Ctrl(..) | OskAct::Ext(..)) {
            self.osk_lit = None; // the layer has changed under it
        }
        let (rx, ry, rw, rh) = self.osk_rect();
        self.damage(rx, ry, rw, rh);
    }

    /// The largest canvas an app can use.
    /// (Without the on-screen keyboard, which goes away for an app that
    /// draws, until it asks about keys.)
    fn canvas_max(&self) -> (i32, i32) {
        if self.layout == LAYOUT_FULL { (self.sw, self.sh - STATUS_H - BAR_H) } else { (self.sw - 4, self.sh - TITLE_H - 8) }
    }

    fn damage(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let d = &mut self.damage;
        if d.2 <= d.0 {
            *d = (x, y, x + w, y + h);
        } else {
            *d = (d.0.min(x), d.1.min(y), d.2.max(x + w), d.3.max(y + h));
        }
    }

    fn damage_all(&mut self) {
        self.damage(0, 0, self.sw, self.sh);
    }

    /// Running apps (everything but the home screen), in the order they started.
    fn apps(&self) -> Vec<Id> {
        self.order.iter().copied().filter(|&id| Some(id) != self.home).collect()
    }

    fn app_index(&self, id: Id) -> Option<usize> {
        self.apps().iter().position(|&a| a == id)
    }

    fn app_at(&self, i: i32) -> Option<Id> {
        if i < 0 { None } else { self.apps().get(i as usize).copied() }
    }

    fn app_count(&self) -> i32 {
        self.apps().len() as i32
    }

    fn neighbour(&self, id: Id, dir: i32) -> Option<Id> {
        if Some(id) == self.home {
            return None;
        }
        self.app_at(self.app_index(id)? as i32 + dir)
    }

    /// Where a window's content appears on screen, and how much it is
    /// enlarged: (x, y, width, height, factor).
    fn view_rect(&self, w: &Window) -> (i32, i32, i32, i32, i32) {
        if self.layout == LAYOUT_WINDOWS {
            return (w.x, w.y, w.w, w.h, 1);
        }
        // (a turned canvas is as wide on the screen as it is tall; beside a
        // keyboard along the side, in the room the keyboard leaves)
        let (cw, ch) = if w.turned { (w.h, w.w) } else { (w.w, w.h) };
        let left = if w.turned && self.focused() == Some(w.id) && self.osk_side() { OSK_SIDE_H } else { 0 };
        let room = self.sw - left;
        let k = (room / cw.max(1)).min(self.area_h() / ch.max(1));
        if k == 0 && w.turned {
            // (less room than the canvas: a turned one is shown smaller,
            // in its own shape; taps are turned back in proportion)
            let vw = room.min(cw * self.area_h() / ch.max(1)).max(1);
            let vh = (ch * vw / cw.max(1)).max(1);
            return (left + (room - vw) / 2, self.area_y() + (self.area_h() - vh) / 2, vw, vh, 1);
        }
        let k = k.max(1);
        let (vw, vh) = (cw * k, ch * k);
        (left + (room - vw) / 2, self.area_y() + (self.area_h() - vh) / 2, vw, vh, k)
    }

    /// A point on the screen in the app's own coordinates.
    fn app_point(&self, w: &Window, x: i32, y: i32) -> (i32, i32) {
        self.point_map(w).at(x, y)
    }

    fn point_map(&self, w: &Window) -> PointMap {
        let (vx, vy, vw, vh, k) = self.view_rect(w);
        PointMap { id: w.id, vx, vy, k, turned: w.turned && self.layout != LAYOUT_WINDOWS, w: w.w, h: w.h, vw, vh }
    }

    /// The home screen in full-screen layout is the chat view, not the terminal.
    fn home_is_chat(&self, id: Id) -> bool {
        Some(id) == self.home
            && self.layout == LAYOUT_FULL
            && self.win(id).is_some_and(|w| has_view(w.tty))
    }

    /// Whether the user sees the window: on a phone, the app shown, not
    /// one behind it or among the cards (windows side by side are all seen).
    fn in_front(&self, id: Id) -> bool {
        self.layout != LAYOUT_FULL || (!self.overview && self.focused() == Some(id))
    }

    fn sliding(&self) -> bool {
        self.gesture || self.anim || self.slide_off != 0 || self.vanim
    }

    /// A part of a window's content changed (window coordinates).
    fn damage_content(&mut self, id: Id, x: i32, y: i32, ww: i32, hh: i32) {
        let Some(w) = self.win(id) else { return };
        if self.layout == LAYOUT_WINDOWS {
            let (wx, wy) = (w.x, w.y);
            self.damage(wx + x, wy + y, ww, hh);
        } else if self.overview || self.sliding() {
            self.damage(0, self.area_y(), self.sw, self.area_h()); // thumbnails or moving pictures
        } else if self.focused() == Some(id) {
            let (vx, vy, vw, vh, k) = self.view_rect(w);
            if w.turned {
                self.damage(vx, vy, vw, vh);
            } else {
                self.damage(vx + x * k, vy + y * k, ww * k, hh * k);
            }
        }
    }

    fn damage_window(&mut self, id: Id) {
        if self.layout == LAYOUT_FULL {
            self.damage_all();
        } else if let Some(w) = self.win(id) {
            let (x, y, ww, hh) = (w.x, w.y, w.w, w.h);
            self.damage(x - BORDER, y - TITLE_H - BORDER, ww + 2 * BORDER, hh + TITLE_H + 2 * BORDER);
        }
    }

    /// The window's text (if it shows a terminal) must be drawn again.
    fn redraw_text(&self, id: Id) {
        if let Some(w) = self.win(id).filter(|w| !w.canvas) {
            redraw_term(w.tty);
        }
    }

    fn lose_focus(&mut self, id: Id) {
        if let Some(w) = self.win_mut(id) {
            w.keys = [false; 256]; // keys do not stay held across a focus change
            w.key_latch = [false; 256];
            w.mb = 0;
        }
        self.damage_window(id);
        self.redraw_text(id);
    }

    fn raise(&mut self, id: Id) {
        let Some(i) = self.zorder.iter().position(|&z| z == id) else { return };
        let old = self.focused();
        self.zorder.remove(i);
        self.zorder.push(id);
        if let Some(old) = old.filter(|&o| o != id) {
            self.lose_focus(old);
        }
        self.damage_window(id);
        self.redraw_text(id);
    }

    /// Starts moving the current app sideways from `from` to `to`; at the
    /// end, `next` (if any) becomes the current app.
    fn start_anim(&mut self, from: i32, to: i32, next: Option<Id>) {
        self.slide_off = from;
        self.anim_target = to;
        self.anim_next = next;
        self.anim = true;
        self.damage_all();
    }

    /// Slides `top` vertically from `from` to `to` over `behind`; `next`
    /// gets the focus at the end.
    fn start_vanim(&mut self, top: Id, behind: Id, from: i32, to: i32, next: Option<Id>) {
        self.vtop = Some(top);
        self.vbehind = Some(behind);
        self.voff = from;
        self.vtarget = to;
        self.vnext = next;
        self.vanim = true;
        self.damage_all();
    }

    /// A new action finishes any animation still running, so it starts
    /// from the state the user is about to see.
    fn finish_anims(&mut self) {
        if self.anim {
            self.anim = false;
            self.slide_off = 0;
            if let Some(n) = self.anim_next.take() {
                self.raise(n);
            }
        }
        if self.vanim {
            self.vanim = false;
            if let Some(n) = self.vnext.take() {
                self.raise(n);
            }
        }
    }

    fn stop_sliding(&mut self) {
        self.gesture = false;
        self.anim = false;
        self.slide_off = 0;
    }

    /// Full-screen layout: show the app to the left (-1) or right (+1).
    fn switch_app(&mut self, dir: i32) {
        self.finish_anims();
        let Some(cur) = self.focused().filter(|&c| Some(c) != self.home) else { return };
        match self.neighbour(cur, dir) {
            Some(n) => self.start_anim(self.slide_off, -dir * self.sw, Some(n)),
            None => self.start_anim(-dir * 40, 0, None), // nothing there: a small bounce
        }
    }

    /// Full-screen layout: the current app slides down, revealing the home screen.
    fn go_home(&mut self) {
        self.finish_anims();
        self.stop_sliding();
        let (Some(f), Some(home)) = (self.focused(), self.home) else { return };
        if f != home {
            self.start_vanim(f, home, 0, self.area_h(), Some(home));
        }
    }

    fn create(&mut self, title: &[u8], tty: TtyId, owner: ThreadId) -> Option<Id> {
        if !self.active || self.windows.len() >= MAX_WINDOWS {
            return None;
        }
        let (w, h) = console::with_term(tty, |t| (t.cols * CELL_W, t.rows * CELL_H))?;
        let front = alloc_pixels(w, h)?;
        redraw_term(tty);
        let id = self.next_id;
        self.next_id += 1;
        let step = self.cascade % 8;
        self.cascade += 1;
        let old = self.focused();
        self.windows.push(Window {
            id,
            x: 24 + step * 36,
            y: TITLE_H + 12 + step * 30,
            w,
            h,
            label: lossy(&title[..title.len().min(47)]),
            title: lossy(&title[..title.len().min(47)]),
            front,
            back: Vec::new(),
            canvas: false,
            turned: false,
            asks_keys: false,
            asks_mouse: false,
            ask: None,
            tty,
            owner,
            keys: [false; 256],
            key_latch: [false; 256],
            mx: 0,
            my: 0,
            mb: 0,
            mb_latch: 0,
            taps: Vec::new(),
            tap_asked: false,
            tap_asked_before: false,
            fingers: Vec::new(),
            last_flip: 0,
        });
        self.zorder.push(id);
        self.order.push(id);
        if let Some(old) = old {
            self.lose_focus(old);
        }
        self.damage_window(id);
        if let Some(old) = old.filter(|_| self.layout == LAYOUT_FULL) {
            self.overview = false;
            self.stop_sliding();
            self.start_vanim(id, old, self.area_h(), 0, None); // opens over what was shown
        }
        Some(id)
    }

    fn destroy(&mut self, id: Id) {
        if self.win(id).is_none() {
            return;
        }
        let was_focused = self.focused() == Some(id);
        self.damage_window(id);
        self.zorder.retain(|&z| z != id);
        self.order.retain(|&z| z != id);
        self.windows.retain(|w| w.id != id);
        let gone = |slot: &mut Option<Id>| {
            if *slot == Some(id) {
                *slot = None;
            }
        };
        gone(&mut self.drag);
        gone(&mut self.anim_next);
        gone(&mut self.ov_return);
        gone(&mut self.home);
        if [self.vtop, self.vbehind, self.vnext].contains(&Some(id)) {
            self.vanim = false;
            (self.vtop, self.vbehind, self.vnext) = (None, None, None);
        }
        if self.layout == LAYOUT_FULL {
            self.stop_sliding();
            let n = self.app_count();
            self.ov_sel = self.ov_sel.min(n - 1);
            if n == 0 {
                self.overview = false;
            }
            if let Some(home) = self.home.filter(|_| was_focused) {
                self.raise(home); // a closed app returns to home
            }
            self.damage_all();
        }
        if let Some(f) = self.focused() {
            self.damage_window(f);
            self.redraw_text(f);
        }
    }

    /// Gives a window new buffers of this size; false if memory is short.
    fn resize(&mut self, id: Id, width: i32, height: i32, canvas: bool) -> bool {
        let Some(front) = alloc_pixels(width, height) else { return false };
        let back = if canvas {
            let Some(b) = alloc_pixels(width, height) else { return false };
            b
        } else {
            Vec::new()
        };
        self.damage_window(id);
        let (sw, sh) = (self.sw, self.sh);
        let Some(w) = self.win_mut(id) else { return false };
        w.front = front;
        w.back = back;
        w.w = width;
        w.h = height;
        w.canvas = canvas;
        w.turned = false;
        // keep the title bar reachable
        if w.x + width > sw {
            w.x = (sw - width).max(0);
        }
        if w.y + height > sh {
            w.y = if sh - height > TITLE_H { sh - height } else { TITLE_H + 1 };
        }
        self.damage_window(id);
        true
    }

    /// Back to showing the terminal.
    fn set_text(&mut self, id: Id) {
        let Some(tty) = self.win(id).map(|w| w.tty) else { return };
        let Some((cols, rows)) = console::with_term(tty, |t| (t.cols, t.rows)) else { return };
        if self.resize(id, cols * CELL_W, rows * CELL_H, false) {
            redraw_term(tty);
        }
    }

    fn set_title(&mut self, id: Id, title: &[u8]) {
        let Some(w) = self.win_mut(id) else { return };
        let given = crate::rt::plain_line(&title[..title.len().min(47)]);
        w.title = if given.is_empty() || given == w.label { w.label.clone() } else { format!("{}: {given}", w.label) };
        if self.layout == LAYOUT_FULL {
            self.damage(0, 0, self.sw, STATUS_H);
        } else {
            self.damage_window(id);
        }
    }

    /// Shows what the app has drawn.
    fn present(&mut self, id: Id) {
        let Some(w) = self.win_mut(id).filter(|w| w.canvas) else { return };
        w.front.copy_from_slice(&w.back);
        let (ww, hh) = (w.w, w.h);
        self.damage_content(id, 0, 0, ww, hh);
    }

    /// Redraws the rows of a terminal window that changed.
    fn render_term(&mut self, id: Id) {
        let show_cursor = self.focused() == Some(id);
        let Some(w) = self.win_mut(id) else { return };
        let (ww, hh) = (w.w, w.h);
        let front = &mut w.front;
        let drawn = console::with_term(w.tty, |t| {
            let dirty = core::mem::take(&mut t.dirty);
            let (cols, rows) = (t.cols as usize, t.rows as usize);
            if dirty == 0 || t.cells.len() < cols * rows {
                return (0, 0);
            }
            gfx::draw_on(front, ww, hh, |s| {
                for row in (0..rows.min(64)).filter(|row| dirty & (1 << row) != 0) {
                    let y = row as i32 * CELL_H;
                    for col in 0..cols {
                        let cell = t.cells[row * cols + col];
                        let uc = t.wide.get(row * cols + col).copied().unwrap_or(0);
                        if uc == TERM_CONT {
                            continue; // drawn with the left half
                        }
                        let attr = (cell >> 8) as u8;
                        let fg = PALETTE[(attr & 15) as usize];
                        let bg = Some(PALETTE[((attr >> 4) & 7) as usize]);
                        let x = col as i32 * CELL_W;
                        match font_wide(uc).filter(|_| uc != 0) {
                            Some(g) => s.glyph16(x, y, g, fg, bg, 1),
                            None => s.glyph(x, y, cell as u8, fg, bg, 1),
                        }
                    }
                    if show_cursor && row as i32 == t.cy {
                        s.fill(t.cx * CELL_W, y + CELL_H - 3, CELL_W, 2, 0xE0E0E0);
                    }
                }
            });
            (dirty, rows)
        });
        let Some((dirty, rows)) = drawn else { return };
        for row in (0..rows.min(64)).filter(|row| dirty & (1 << row) != 0) {
            self.damage_content(id, 0, row as i32 * CELL_H, ww, CELL_H);
        }
    }

    fn render_home(&mut self, id: Id) {
        if now() - self.last_home_render < 16 {
            return;
        }
        let Some(w) = self.win_mut(id) else { return };
        let (ww, hh) = (w.w, w.h);
        let front = &mut w.front;
        let drawn = home::with(|view| {
            let dirty = view.is_dirty();
            if dirty {
                gfx::draw_on(front, ww, hh, |s| view.render(s));
            }
            dirty
        });
        if drawn == Some(true) {
            self.last_home_render = now();
            self.damage_content(id, 0, 0, ww, hh);
        }
    }

    // ------------------------------------------------- windows layout

    fn close_box_x(w: &Window) -> i32 {
        w.x + w.w - 18
    }

    fn draw_window(&self, s: &mut Surface, w: &Window) {
        let (ox, oy) = (w.x - BORDER, w.y - TITLE_H - BORDER);
        let (ow, oh) = (w.w + 2 * BORDER, w.h + TITLE_H + 2 * BORDER);
        // skip windows entirely outside the damaged area
        if ox >= s.cx1 || oy >= s.cy1 || ox + ow <= s.cx0 || oy + oh <= s.cy0 {
            return;
        }
        s.fill(ox, oy, ow, TITLE_H + BORDER, COL_BORDER);
        s.fill(ox, oy, BORDER, oh, COL_BORDER);
        s.fill(ox + ow - BORDER, oy, BORDER, oh, COL_BORDER);
        s.fill(ox, oy + oh - BORDER, ow, BORDER, COL_BORDER);
        let bar = if self.focused() == Some(w.id) { COL_TITLE_ON } else { COL_TITLE_OFF };
        s.fill(w.x, w.y - TITLE_H, w.w, TITLE_H - 1, bar);
        s.text(w.x + 6, w.y - TITLE_H + 2, title_fitting(&w.title, w.w - 30), COL_TITLE_TEXT, None, 1);
        if w.owner != 0 {
            s.fill(Self::close_box_x(w), w.y - TITLE_H + 2, 15, 15, COL_CLOSE);
            s.glyph(Self::close_box_x(w) + 4, w.y - TITLE_H + 1, b'x', COL_TITLE_TEXT, None, 1);
        }
        s.blit(w.x, w.y, &w.front, w.w);
    }

    fn compose_windows(&self, s: &mut Surface) {
        s.fill(0, 0, self.sw, self.sh, COL_DESKTOP);
        text_at(
            s,
            8,
            self.sh - CELL_H - 4,
            "tom-os   Alt+Tab: next window   Alt+Q: close   Alt+arrows: move   /layout full: one app at a time",
            COL_HINT,
        );
        for w in self.zorder.iter().filter_map(|&id| self.win(id)) {
            self.draw_window(s, w);
        }
        self.draw_ime(s, self.sw - 32, self.sh - CELL_H - 6);
    }

    // ---------------------------------------------- full-screen layout

    /// Draws an app filling the content area, moved by (sx, sy).
    fn draw_app(&self, s: &mut Surface, id: Id, sx: i32, sy: i32) {
        let Some(w) = self.win(id) else { return };
        let (vx, vy, vw, vh, k) = self.view_rect(w);
        // never paint over the status bar or the home bar
        let (cy0, cy1) = (s.cy0, s.cy1);
        s.cy0 = s.cy0.max(self.area_y());
        s.cy1 = s.cy1.min(self.area_y() + self.area_h());
        let bg = if self.home_is_chat(id) { COL_BAR } else { COL_APP_BG };
        s.fill(sx, self.area_y() + sy, self.sw, self.area_h(), bg);
        if w.turned {
            s.blit_turned(vx + sx, vy + sy, vw, vh, &w.front, w.w);
        } else if k == 1 {
            s.blit(vx + sx, vy + sy, &w.front, w.w);
        } else {
            s.blit_resize(vx + sx, vy + sy, vw, vh, &w.front, w.w);
        }
        (s.cy0, s.cy1) = (cy0, cy1);
    }

    fn draw_status_bar(&self, s: &mut Surface) {
        let napps = self.app_count();
        s.fill(0, 0, self.sw, STATUS_H, COL_BAR);
        s.fill(0, STATUS_H - 1, self.sw, 1, COL_BAR_LINE);
        let Some(f) = self.focused().and_then(|id| self.win(id)) else { return };
        let at_home = Some(f.id) == self.home;
        if let Some((level, most)) = crate::arch::sound::volume_shown() {
            // the volume buttons were pressed: the level, for a moment
            s.text(14, 4, b"vol", COL_BAR_TEXT, None, 1);
            for i in 0..most as i32 {
                let on = i < level as i32;
                s.fill(46 + 7 * i, if on { 5 } else { 11 }, 5, if on { 14 } else { 2 }, if on { COL_ACCENT } else { COL_BAR_DIM });
            }
            return;
        }
        let title = if self.overview {
            format!("Running apps ({napps})")
        } else if at_home {
            String::from("tom-os")
        } else {
            format!("{}   {}/{napps}", f.title, self.app_index(f.id).map_or(0, |i| i + 1))
        };
        // a camera hole in the middle of the bar: everything stays left of it
        let hole = crate::arch::display::cutout().map(|(x, _)| x / self.scale.max(1));
        let running = format!("{napps} app{} running", if napps == 1 { "" } else { "s" });
        match hole {
            None => {
                // as wide as its bytes: titles are mostly ASCII
                text_at(s, (self.sw - title.len() as i32 * CELL_W) / 2, 4, &title, COL_BAR_TEXT);
                if !self.overview && at_home && napps > 0 {
                    text_at(s, 8, 4, &running, COL_BAR_DIM);
                }
            }
            Some(end) => {
                let x = if !self.overview && !at_home { 30 } else { 14 };
                let title = if at_home && !self.overview && napps > 0 { format!("{title}  ({running})") } else { title };
                let fit = title_fitting(&title, end - x);
                s.text(x, 4, fit, COL_BAR_TEXT, None, 1);
            }
        }
        if !self.overview && !at_home {
            let color = |there: Option<Id>| if there.is_some() { COL_BAR_TEXT } else { COL_BAR_DIM };
            text_at(s, 14, 4, "<", color(self.neighbour(f.id, -1)));
            text_at(s, self.sw - 22, 4, ">", color(self.neighbour(f.id, 1)));
        }
        let t = cpu::unix_time();
        text_at(s, self.sw - ARROW_W - 48, 4, &format!("{:02}:{:02}", t / 3600 % 24, t / 60 % 60), COL_BAR_DIM);
        self.draw_ime(s, self.sw - ARROW_W - 84, 3);
        if let Some((percent, charging)) = crate::arch::sound::battery() {
            draw_battery(s, self.sw - ARROW_W - 84 - 45, percent, charging);
        }
    }

    /// The input method indicator: あ when typing becomes kana, A otherwise.
    fn draw_ime(&self, s: &mut Surface, x: i32, y: i32) {
        let on = console::ime_enabled();
        let text_color = if self.layout == LAYOUT_FULL {
            s.round(x, y, 24, 18, 6, if on { COL_ACCENT } else { COL_BAR_LINE });
            if on { 0xFFFFFF } else { COL_BAR_TEXT }
        } else {
            s.fill(x, y, 24, 18, if on { COL_TITLE_ON } else { COL_BAR });
            COL_TITLE_TEXT
        };
        if on {
            text_at(s, x + 4, y + 1, "あ", text_color);
        } else {
            text_at(s, x + 8, y + 1, "A", text_color);
        }
    }

    fn ime_changed(&mut self) {
        home::with(|view| view.invalidate());
        if self.layout == LAYOUT_FULL {
            self.damage(0, 0, self.sw, STATUS_H);
        } else {
            self.damage(0, self.sh - CELL_H - 8, self.sw, CELL_H + 8);
        }
    }

    fn draw_home_bar(&self, s: &mut Surface) {
        let y = self.sh - BAR_H;
        let f = self.focused();
        let apps = self.apps();
        let n = apps.len() as i32;
        s.fill(0, y, self.sw, BAR_H, COL_BAR);
        s.fill(0, y, self.sw, 1, COL_BAR_LINE);
        // one dot per running app, the current one bright
        let dots_x = self.sw / 2 - n * 6;
        for (i, &a) in apps.iter().enumerate() {
            s.circle(dots_x + i as i32 * 12 + 6, y + 8, 3, if Some(a) == f { COL_PILL } else { COL_BAR_DIM }, true);
        }
        s.fill(self.sw / 2 - 60, y + 17, 120, 5, COL_PILL);
        let hint = if self.overview {
            "click an app to open it - drag it up or click x to close it - Esc: back"
        } else if f != self.home {
            "click or drag up: home - drag sideways: other apps"
        } else if n > 0 {
            "click or drag up: running apps"
        } else {
            ""
        };
        if self.sw >= 1000 {
            text_at(s, 8, y + 6, hint, COL_BAR_DIM);
        }
    }

    /// Cards in the card view: (width, height, gap, top).
    fn card_geometry(&self) -> (i32, i32, i32, i32) {
        let cw = self.sw * 5 / 12;
        let ch = cw * self.area_h() / self.sw.max(1);
        (cw, ch, 28, self.area_y() + (self.area_h() - ch) / 2 + 8)
    }

    fn card_x(&self, i: i32) -> i32 {
        let (cw, _, gap, _) = self.card_geometry();
        self.sw / 2 - cw / 2 + (i - self.ov_sel) * (cw + gap) + self.ov_scroll
    }

    /// The card at a point, or -1.
    fn card_at(&self, x: i32, y: i32) -> i32 {
        let (cw, ch, _, cy) = self.card_geometry();
        (0..self.app_count())
            .find(|&i| {
                let cx = self.card_x(i);
                x >= cx && x < cx + cw + 16 && y >= cy - 34 && y < cy + ch
            })
            .unwrap_or(-1)
    }

    fn on_close_box(&self, i: i32, x: i32, y: i32) -> bool {
        let (cw, _, _, cy) = self.card_geometry();
        let cx = self.card_x(i);
        let closable = self.app_at(i).and_then(|id| self.win(id)).is_some_and(|w| w.owner != 0);
        // (a finger is wide: the corner of the card around the mark)
        closable && x >= cx + cw - 56 && x < cx + cw + 16 && y >= cy - 34 && y < cy + 40
    }

    fn draw_overview(&self, s: &mut Surface) {
        let (cw, ch, _, cy) = self.card_geometry();
        s.fill(0, self.area_y(), self.sw, self.area_h(), COL_OVERVIEW);
        let waiting = crate::agent::busy();
        for (i, w) in self.apps().iter().filter_map(|&id| self.win(id)).enumerate() {
            let i = i as i32;
            let cx = self.card_x(i);
            let y = cy + if i == self.ov_press_card && self.ov_lift < 0 { self.ov_lift } else { 0 };
            if cx + cw < 0 || cx > self.sw {
                continue;
            }
            s.text(cx, y - 20, title_fitting(&w.title, cw - 24), COL_BAR_TEXT, None, 1);
            let frame = if Some(w.id) == self.ov_return { COL_PILL } else { COL_BAR_DIM };
            s.fill(cx - 2, y - 2, cw + 4, ch + 4, frame);
            s.fill(cx, y, cw, ch, COL_APP_BG);
            // the app as it looks full screen, shrunk into the card
            let (vx, vy, vw, vh, _) = self.view_rect(w);
            let (sw, ah) = (self.sw.max(1), self.area_h().max(1));
            let (tx, ty, tw, th) = (cx + vx * cw / sw, y + (vy - self.area_y()) * ch / ah, vw * cw / sw, vh * ch / ah);
            if w.turned {
                s.blit_turned(tx, ty, tw, th, &w.front, w.w);
            } else {
                s.blit_resize(tx, ty, tw, th, &w.front, w.w);
            }
            if w.owner != 0 && waiting {
                // an app stands still while an answer is written: said on its card
                s.veil(cx, y, cw, ch, COL_OVERVIEW);
                let (a, b) = ("waiting", "tom-os is writing");
                s.fill(cx, y + ch / 2 - 26, cw, 52, COL_BAR_TEXT);
                text_at(s, cx + (cw - a.len() as i32 * CELL_W) / 2, y + ch / 2 - 20, a, 0xFFFFFF);
                text_at(s, cx + (cw - b.len() as i32 * CELL_W) / 2, y + ch / 2 + 2, b, COL_BAR_DIM);
            }
            if w.owner != 0 {
                // the mark that closes it, on the card's corner
                let (mx, my) = (cx + cw - 6, y + 6);
                s.circle(mx, my, 15, COL_CLOSE, true);
                for d in -1..=1 {
                    s.line(mx - 6 + d, my - 6, mx + 6 + d, my + 6, COL_TITLE_TEXT);
                    s.line(mx - 6 + d, my + 6, mx + 6 + d, my - 6, COL_TITLE_TEXT);
                }
            }
        }
    }

    fn compose_full(&self, s: &mut Surface) {
        self.draw_status_bar(s);
        if self.overview {
            self.draw_overview(s);
        } else if self.vanim {
            if let Some(b) = self.vbehind {
                self.draw_app(s, b, 0, 0);
            }
            if let Some(t) = self.vtop {
                self.draw_app(s, t, 0, self.voff);
            }
        } else if let Some(f) = self.focused() {
            let off = self.slide_off;
            self.draw_app(s, f, off, 0);
            let next = match off {
                0 => None,
                o if o < 0 => self.neighbour(f, 1),
                _ => self.neighbour(f, -1),
            };
            if let Some(n) = next {
                self.draw_app(s, n, if off < 0 { off + self.sw } else { off - self.sw }, 0);
            } else if off != 0 {
                s.fill(if off < 0 { self.sw + off } else { 0 }, self.area_y(), off.abs(), self.area_h(), COL_OVERVIEW);
            }
        }
        if self.osk_shown() {
            self.draw_osk(s);
        }
        self.draw_ask(s);
        self.draw_home_bar(s);
    }

    /// Redraws the damaged part of the screen.
    fn compose(&mut self) {
        let (x0, y0) = (self.damage.0.max(0), self.damage.1.max(0));
        let (x1, y1) = (self.damage.2.min(self.sw), self.damage.3.min(self.sh));
        self.damage = (0, 0, 0, 0);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        // the shadow buffer leaves the state while the rest is read to draw on it
        let mut shadow = core::mem::take(&mut self.shadow);
        gfx::draw_on(&mut shadow, self.sw, self.sh, |s| {
            (s.cx0, s.cy0, s.cx1, s.cy1) = (x0, y0, x1, y1);
            if self.layout == LAYOUT_FULL {
                self.compose_full(s);
            } else {
                self.compose_windows(s);
                self.draw_ask(s);
            }
            // no arrow where there is nothing to move it with (a phone)
            let arrow = if crate::arch::input::has_pointer() { &CURSOR[..] } else { &[][..] };
            for (row, line) in arrow.iter().enumerate() {
                for (col, &c) in line.iter().enumerate() {
                    if c != b' ' {
                        let color = if c == b'X' { 0x000000 } else { 0xFFFFFF };
                        s.pixel(self.mouse_x + col as i32, self.mouse_y + row as i32, color);
                    }
                }
            }
        });
        if let Some(m) = &mut self.mirror {
            m.mark((x0, y0, x1, y1));
        }
        let rect = (x0 as usize, y0 as usize, x1 as usize, y1 as usize);
        gfx::show(&shadow, self.sw as usize, rect, self.scale as usize, &mut self.line);
        self.shadow = shadow;
    }

    fn step_anim(&mut self) {
        if !self.anim && !self.vanim {
            return;
        }
        if self.anim && approach(&mut self.slide_off, self.anim_target) {
            self.anim = false;
            self.slide_off = 0;
            if let Some(n) = self.anim_next.take() {
                self.raise(n);
            }
        }
        if self.vanim && approach(&mut self.voff, self.vtarget) {
            self.vanim = false;
            if let Some(n) = self.vnext.take() {
                self.raise(n);
            }
        }
        self.damage_all();
    }

    /// Called from the scheduler's tick: redraws what changed.
    fn tick(&mut self) {
        // the volume is shown, or no longer
        let volume = crate::arch::sound::volume_shown();
        let writing = crate::agent::busy();
        if writing != self.writing_was {
            self.writing_was = writing;
            if self.overview {
                self.damage(0, self.area_y(), self.sw, self.area_h());
            }
        }
        let battery = crate::arch::sound::battery();
        if volume != self.volume_was || battery != self.battery_was {
            (self.volume_was, self.battery_was) = (volume, battery);
            let sw = self.sw;
            self.damage(0, 0, sw, STATUS_H);
        }
        // the on-screen keyboard has come or gone
        if self.osk_shown() != self.osk_was {
            self.osk_was = !self.osk_was;
            let (sw, sh) = (self.sw, self.sh);
            self.damage(0, 0, sw, sh);
        }
        // (a screen that sleeps is not drawn: what changed meanwhile is
        // drawn when it wakes, all of it)
        if crate::gfx::asleep() {
            return;
        }
        for id in self.zorder.clone() {
            if self.win(id).is_none_or(|w| w.canvas) {
                continue;
            }
            if self.home_is_chat(id) {
                home::with(|view| view.step(now()));
                self.render_home(id);
            } else {
                self.render_term(id);
            }
        }
        let t = now();
        if t - self.last_compose < 15 {
            return;
        }
        if self.layout == LAYOUT_FULL {
            self.step_anim();
            let minute = (cpu::unix_time() / 60) as i64;
            if minute != self.last_minute {
                self.last_minute = minute;
                self.damage(0, 0, self.sw, STATUS_H);
            }
        }
        if self.damage.2 > self.damage.0 {
            self.last_compose = t;
            self.compose();
        }
    }

    fn move_window(&mut self, id: Id, nx: i32, ny: i32) {
        let Some(w) = self.win(id) else { return };
        let nx = nx.max(8 - w.w).min(self.sw - 24);
        let ny = ny.max(TITLE_H + BORDER).min(self.sh - 4);
        if (nx, ny) == (w.x, w.y) {
            return;
        }
        self.damage_window(id);
        if let Some(w) = self.win_mut(id) {
            (w.x, w.y) = (nx, ny);
        }
        self.damage_window(id);
    }

    fn enter_overview(&mut self) {
        self.finish_anims();
        let n = self.app_count();
        if n == 0 {
            return; // nothing is running
        }
        let f = self.focused();
        self.overview = true;
        self.stop_sliding();
        self.vanim = false;
        (self.anim_next, self.vnext) = (None, None);
        self.ov_return = f;
        self.ov_sel = match f {
            Some(f) if Some(f) != self.home => self.app_index(f).map_or(0, |i| i as i32),
            _ => n - 1,
        };
        (self.ov_scroll, self.ov_lift) = (0, 0);
        self.ov_press_card = -1;
        self.ov_dragging = false;
        self.ov_pressed = false; // the release of the click that opened the view is not a click in it
        self.damage_all();
    }

    fn leave_overview(&mut self, open: Option<Id>) {
        self.overview = false;
        (self.ov_scroll, self.ov_lift) = (0, 0);
        self.ov_press_card = -1;
        if let Some(target) = open.or(self.ov_return).or(self.home) {
            self.raise(target);
        }
        self.damage_all();
    }

    /// The home screen's terminal fills the screen in full-screen layout.
    fn fit_home(&mut self) {
        let Some((id, tty, w, h)) = self.home.and_then(|h| self.win(h)).map(|w| (w.id, w.tty, w.w, w.h)) else { return };
        let Some(size) = console::with_term(tty, |t| (t.cols, t.rows)) else { return };
        let full = self.layout == LAYOUT_FULL;
        let (cols, rows) = if full {
            (self.sw / CELL_W, self.area_h() / CELL_H)
        } else {
            ((80 + (self.sw - 1024) / 16).max(80), (30 + (self.sh - 768) / 32).max(30))
        };
        let (cols, rows) = (cols.min(200), rows.min(64));
        let chat = full && has_view(tty);
        let (want_w, want_h) = if chat { (self.sw, self.area_h()) } else { (cols * CELL_W, rows * CELL_H) };
        if (cols, rows, w, h) == (size.0, size.1, want_w, want_h) {
            return;
        }
        console::term_resize(tty, cols, rows);
        if chat {
            self.resize(id, want_w, want_h, false);
        } else {
            self.set_text(id);
        }
        home::with(|view| view.invalidate());
    }

    fn set_layout(&mut self, layout: i32) {
        if !self.active || layout == self.layout {
            return;
        }
        self.layout = layout;
        self.overview = false;
        self.vanim = false;
        self.stop_sliding();
        self.drag = None;
        self.fit_home();
        if let Some(home) = self.home.filter(|_| layout == LAYOUT_WINDOWS).and_then(|h| self.win_mut(h)) {
            (home.x, home.y) = (24, TITLE_H + 12); // full screen moved it to the edge
        }
        for id in self.zorder.clone() {
            self.redraw_text(id);
            if layout == LAYOUT_WINDOWS {
                self.keep_on_screen(id);
            }
        }
        self.damage_all();
    }

    fn keep_on_screen(&mut self, id: Id) {
        if let Some((x, y)) = self.win(id).map(|w| (w.x, w.y)) {
            self.move_window(id, x, y);
        }
    }

    // ------------------------------------------------------------ input

    fn key(&mut self, code: i32, down: bool, alt: bool, chars: Option<&[u8]>) {
        let Some(f) = self.focused() else { return };
        let owner = |wm: &Wm, id: Option<Id>| id.and_then(|id| wm.win(id)).map_or(0, |w| w.owner);
        if self.layout == LAYOUT_FULL && self.overview {
            if !down {
                return;
            }
            let n = self.app_count();
            if code == KEY_ESC || (alt && (code == KEY_UP || code == KEY_DOWN)) {
                self.leave_overview(None);
            } else if alt && code == KEY_H {
                self.leave_overview(self.home);
            } else if code == KEY_LEFT && self.ov_sel > 0 {
                self.ov_sel -= 1;
            } else if code == KEY_RIGHT && self.ov_sel < n - 1 {
                self.ov_sel += 1;
            } else if code == KEY_ENTER || code == KEY_KP_ENTER {
                self.leave_overview(self.app_at(self.ov_sel));
            } else if alt && code == KEY_Q {
                kill(owner(self, self.app_at(self.ov_sel)));
            }
            self.damage_all();
            return;
        }
        if down && self.home_is_chat(f) && (code == KEY_PGUP || code == KEY_PGDN) {
            home::with(|view| view.scroll_by(if code == KEY_PGUP { 300 } else { -300 }));
            return;
        }
        if alt && down && self.layout == LAYOUT_FULL {
            match code {
                KEY_TAB => {
                    // next app, round
                    let first = self.app_at(0);
                    if Some(f) == self.home {
                        if let Some(a) = first {
                            self.raise(a);
                        }
                    } else if self.neighbour(f, 1).is_some() {
                        self.switch_app(1);
                    } else if let Some(a) = first.filter(|_| self.app_count() > 1) {
                        self.raise(a);
                    }
                }
                KEY_Q => kill(owner(self, Some(f))),
                KEY_H | KEY_DOWN => self.go_home(),
                KEY_UP => self.enter_overview(),
                KEY_LEFT => self.switch_app(-1),
                KEY_RIGHT => self.switch_app(1),
                _ => return self.key_to_app(f, code, down, alt, chars),
            }
            return;
        }
        if alt && down && self.layout == LAYOUT_WINDOWS {
            let (x, y) = self.win(f).map_or((0, 0), |w| (w.x, w.y));
            match code {
                KEY_TAB => {
                    // next window
                    if let Some(&bottom) = self.zorder.first().filter(|_| self.zorder.len() > 1) {
                        self.raise(bottom);
                    }
                }
                KEY_Q => kill(owner(self, Some(f))),
                KEY_LEFT => self.move_window(f, x - 24, y),
                KEY_RIGHT => self.move_window(f, x + 24, y),
                KEY_UP => self.move_window(f, x, y - 24),
                KEY_DOWN => self.move_window(f, x, y + 24),
                _ => return self.key_to_app(f, code, down, alt, chars),
            }
            return;
        }
        self.key_to_app(f, code, down, alt, chars);
    }

    fn key_to_app(&mut self, id: Id, code: i32, down: bool, alt: bool, chars: Option<&[u8]>) {
        let Some(w) = self.win_mut(id) else { return };
        w.keys[(code & 0xFF) as usize] = down;
        if down {
            w.key_latch[(code & 0xFF) as usize] = true;
        }
        if let Some(chars) = chars.filter(|_| down && !alt) {
            console::tty_input(w.tty, chars);
        }
    }

    /// Gives the focused app the pointer position in its own coordinates.
    fn feed_app(&mut self, buttons: i32, pressed: i32) {
        let Some(f) = self.focused().and_then(|id| self.win(id)) else { return };
        let (mx, my) = self.app_point(f, self.mouse_x, self.mouse_y);
        let id = f.id;
        if let Some(w) = self.win_mut(id) {
            (w.mx, w.my, w.mb) = (mx, my, buttons);
            w.mb_latch |= pressed;
            if pressed & 1 != 0 && w.taps.len() < 16 {
                w.taps.push((mx, my, now()));
            }
        }
    }

    /// All the fingers on the screen (number, x, y, whether the pointer
    /// follows it): the app in front is told of each one that is on it,
    /// and a finger that comes down beside the pointer's is a press too.
    fn fingers(&mut self, all: &[(u8, i32, i32, bool)]) {
        let was = core::mem::replace(&mut self.finger_ids, all.iter().map(|f| f.0).collect());
        let to_app = self.layout == LAYOUT_FULL && !self.overview && !self.gesture;
        let (top, bottom) = (self.area_y(), if self.asking().is_some() { self.ask_bottom() } else { self.area_y() + self.area_h() });
        let Some(f) = self.focused().and_then(|id| self.win(id)).filter(|w| w.canvas) else { return };
        let f = self.point_map(f);
        let id = f.id;
        let mut on_app = Vec::new();
        let mut presses = Vec::new();
        for &(n, x, y, first) in all.iter().filter(|_| to_app) {
            let (x, y) = (x.min(self.sw - 1).max(0), y.min(self.sh - 1).max(0));
            if y < top || y >= bottom {
                continue;
            }
            let at = f.at(x, y);
            on_app.push(at);
            if !first && !was.contains(&n) {
                presses.push(at);
            }
        }
        if let Some(w) = self.win_mut(id) {
            w.fingers = on_app;
            for at in presses {
                if w.taps.len() < 16 {
                    w.taps.push((at.0, at.1, now()));
                }
            }
        }
    }

    fn pointer_windows(&mut self, buttons: i32, pressed: i32) {
        if buttons & 1 == 0 {
            self.drag = None;
        }
        if let Some(d) = self.drag {
            self.move_window(d, self.mouse_x - self.drag_dx, self.mouse_y - self.drag_dy);
        }
        if pressed & 1 != 0 {
            let (mx, my) = (self.mouse_x, self.mouse_y);
            // topmost window under the pointer
            let hit = self.zorder.iter().rev().filter_map(|&id| self.win(id)).find(|w| {
                mx >= w.x - BORDER && mx < w.x + w.w + BORDER && my >= w.y - TITLE_H - BORDER && my < w.y + w.h + BORDER
            });
            if let Some((id, x, y, close_x, owner)) = hit.map(|w| (w.id, w.x, w.y, Self::close_box_x(w), w.owner)) {
                self.raise(id);
                if my < y {
                    if owner != 0 && mx >= close_x {
                        kill(owner);
                    } else {
                        self.drag = Some(id);
                        (self.drag_dx, self.drag_dy) = (mx - x, my - y);
                    }
                    return;
                }
            }
        }
        self.feed_app(buttons, pressed);
    }

    fn pointer_overview(&mut self, buttons: i32, pressed: i32, released: i32) {
        let (cw, ch, gap, _) = self.card_geometry();
        if pressed & 1 != 0 {
            self.ov_pressed = true;
            (self.press_x, self.press_y) = (self.mouse_x, self.mouse_y);
            self.ov_press_card = self.card_at(self.mouse_x, self.mouse_y);
            self.ov_dragging = false;
            self.ov_lift = 0;
            if self.mouse_y >= self.sh - BAR_H {
                self.ov_press_card = -2; // the home bar: go home
            }
            return;
        }
        if buttons & 1 != 0 {
            let (dx, dy) = (self.mouse_x - self.press_x, self.mouse_y - self.press_y);
            // (a finger is not as steady as a mouse)
            if !self.ov_dragging && (dx.abs() > TAP || dy.abs() > TAP) {
                self.ov_dragging = true;
            }
            if self.ov_dragging && self.ov_press_card != -2 {
                if self.ov_press_card >= 0 && dy < 0 && -dy > dx.abs() {
                    self.ov_lift = dy;
                } else {
                    self.ov_scroll = dx;
                }
                self.damage(0, self.area_y(), self.sw, self.area_h());
            }
            return;
        }
        if released & 1 == 0 || !self.ov_pressed {
            return;
        }
        self.ov_pressed = false;
        let card = core::mem::replace(&mut self.ov_press_card, -1);
        let app = self.app_at(card);
        let owner = app.and_then(|id| self.win(id)).map_or(0, |w| w.owner);
        if card == -2 {
            self.leave_overview(self.home);
        } else if self.ov_lift < -ch / 3 && owner != 0 {
            kill(owner); // flicked up: close it
        } else if self.ov_dragging {
            let half = (cw + gap) / 2;
            let moved = -(self.ov_scroll + if self.ov_scroll > 0 { half } else { -half }) / (cw + gap);
            self.ov_sel = (self.ov_sel + moved).min(self.app_count() - 1).max(0);
        } else if app.is_some() && self.on_close_box(card, self.press_x, self.press_y) {
            // (where the finger came down: it may have slid a little)
            kill(owner);
        } else {
            self.leave_overview(app);
        }
        (self.ov_scroll, self.ov_lift) = (0, 0);
        self.ov_dragging = false;
        self.damage_all();
    }

    /// The finger has left the on-screen keyboard: its key goes up.
    fn osk_release(&mut self) {
        self.osk_held = false;
        self.osk_lit = None;
        let up = core::mem::take(&mut self.osk_up);
        self.osk_out.extend(up);
        let (rx, ry, rw, rh) = self.osk_rect();
        self.damage(rx, ry, rw, rh);
    }

    fn pointer_full(&mut self, buttons: i32, pressed: i32, released: i32) {
        if self.osk_held && buttons & 1 == 0 {
            // also when the keyboard went away meanwhile
            return self.osk_release();
        }
        if self.osk_shown() {
            let (mx, my) = (self.mouse_x, self.mouse_y);
            let (rx, ry, rw, rh) = self.osk_rect();
            if pressed & 1 != 0 && mx >= rx && mx < rx + rw && my >= ry && my < ry + rh {
                self.osk_held = true;
                self.osk_press(mx, my);
                return;
            }
            if self.osk_held {
                return; // until it is lifted, the pointer belongs to the keyboard
            }
        }
        if self.overview {
            return self.pointer_overview(buttons, pressed, released);
        }
        let click = pressed & 1 != 0;
        if click {
            self.finish_anims();
        }
        let f = self.focused();
        let at_home = f == self.home;
        let (mx, my) = (self.mouse_x, self.mouse_y);
        if click {
            (self.press_x, self.press_y) = (mx, my);
            if my >= self.sh - BAR_H {
                // home bar
                self.gesture = true;
                self.anim = false;
                return;
            }
            if my < STATUS_H {
                if at_home {
                    self.enter_overview();
                } else if mx < ARROW_W {
                    self.switch_app(-1);
                } else if mx >= self.sw - ARROW_W {
                    self.switch_app(1);
                } else {
                    self.enter_overview();
                }
                return;
            }
        }
        if self.gesture {
            let (dx, up) = (mx - self.press_x, self.press_y - my);
            let towards = |wm: &Wm, dir: i32| f.and_then(|f| wm.neighbour(f, dir));
            if buttons & 1 != 0 {
                if up > 40 && up > dx.abs() {
                    // dragged up
                    self.gesture = false;
                    self.slide_off = 0;
                    if at_home { self.enter_overview() } else { self.go_home() }
                    return;
                }
                if !at_home {
                    // follow the pointer; resist where there is no app
                    let there = towards(self, if dx < 0 { 1 } else { -1 }).is_some();
                    self.slide_off = if there { dx } else { dx / 6 };
                    self.damage_all();
                }
                return;
            }
            self.gesture = false;
            if dx.abs() < TAP && up < TAP {
                // a click, or a tap: a finger is not as steady as a mouse
                self.slide_off = 0;
                if at_home { self.enter_overview() } else { self.go_home() }
            } else if at_home {
                self.slide_off = 0;
            } else if (dx < -self.sw / 5 && towards(self, 1).is_some()) || (dx > self.sw / 5 && towards(self, -1).is_some()) {
                let next = towards(self, if dx < 0 { 1 } else { -1 });
                self.start_anim(self.slide_off, if dx < 0 { -self.sw } else { self.sw }, next);
            } else {
                self.start_anim(self.slide_off, 0, None);
            }
            return;
        }
        let in_area = my >= self.area_y() && my < self.area_y() + self.area_h();
        if let Some(tty) = f.filter(|&f| self.home_is_chat(f)).and_then(|f| self.win(f)).map(|w| w.tty) {
            // dragging moves the text along, and letting go throws it
            if buttons & 1 == 0 {
                if self.chat_drag.take().is_some() {
                    home::with(|view| view.release(now()));
                }
            } else {
                match self.chat_drag.replace(my) {
                    Some(last) if !click && last != my => _ = home::with(|view| view.drag(my - last, now())),
                    Some(_) if !click => {}
                    _ => _ = home::with(|view| view.touch()),
                }
            }
            if click && in_area {
                if let Some(typed) = home::with(|view| view.click(mx, my - self.area_y())).flatten() {
                    console::tty_input(tty, &typed);
                }
            }
        } else if in_area {
            self.feed_app(buttons, pressed);
        } else {
            self.feed_app(buttons & !1, 0);
        }
    }

    fn pointer(&mut self, nx: i32, ny: i32, buttons: i32) {
        let (ox, oy) = (self.mouse_x, self.mouse_y);
        self.mouse_x = nx.min(self.sw - 1).max(0);
        self.mouse_y = ny.min(self.sh - 1).max(0);
        if (self.mouse_x, self.mouse_y) != (ox, oy) {
            self.damage(ox, oy, CURSOR_W, CURSOR_H);
            self.damage(self.mouse_x, self.mouse_y, CURSOR_W, CURSOR_H);
        }
        let (pressed, released) = (buttons & !self.mouse_b, self.mouse_b & !buttons);
        self.mouse_b = buttons;
        if self.layout == LAYOUT_FULL {
            self.pointer_full(buttons, pressed, released);
        } else {
            self.pointer_windows(buttons, pressed);
        }
    }

    // ------------------------------------------------------------ modes

    /// Allocates the buffers for a display mode and switches to it.
    fn set_mode(&mut self, w: i32, h: i32, scale: i32) -> Result<(), String> {
        let scale = if scale <= 0 { default_scale(w, h) } else { scale };
        if scale > 4 || w > 8192 || h > 8192 || w <= 0 || h <= 0 {
            return Err(String::from("unsupported size or scale (scale must be 1 to 4)"));
        }
        let (lw, lh) = (w / scale, h / scale);
        if lw < MIN_W || lh < MIN_H {
            return Err(format!("{w}x{h} at scale {scale} leaves only {lw}x{lh}; at least {MIN_W}x{MIN_H} is needed"));
        }
        let mut line = Vec::new();
        let buffers = alloc_pixels(lw, lh).filter(|_| line.try_reserve_exact(w as usize).is_ok());
        let (old_w, old_h) = gfx::screen_size();
        let r = if buffers.is_some() { gfx::fb_init(w, h) } else { -3 };
        let Some(shadow) = buffers.filter(|_| r == 0) else {
            if self.active && old_w != 0 {
                gfx::fb_init(old_w, old_h); // stay on the previous mode
            }
            return Err(match r {
                -2 => format!(
                    "{w}x{h} needs {} MiB of video memory; the display adapter has {} MiB \
                     (start QEMU with -vga none -device VGA,vgamem_mb=64)",
                    (w as usize * h as usize * 4 + (1 << 20) - 1) >> 20,
                    gfx::fb_vram() >> 20
                ),
                -3 => String::from("out of memory"),
                _ => format!("the display adapter does not support {w}x{h}"),
            });
        };
        self.shadow = shadow;
        self.line = line;
        (self.sw, self.sh, self.scale) = (lw, lh, scale);
        Ok(())
    }

    fn set_display(&mut self, w: i32, h: i32, scale: i32) -> Result<(), String> {
        if !self.active {
            return Err(String::from("only available in graphical mode"));
        }
        self.set_mode(w, h, scale)?;
        for id in self.zorder.clone() {
            self.keep_on_screen(id);
        }
        self.mouse_x = self.mouse_x.min(self.sw - 1);
        self.mouse_y = self.mouse_y.min(self.sh - 1);
        self.drag = None;
        self.overview = false;
        self.vanim = false;
        self.stop_sliding();
        self.fit_home();
        self.damage = (0, 0, 0, 0);
        self.damage_all();
        Ok(())
    }
}

// --------------------------------------------------------- for the kernel

pub fn active() -> bool {
    WM.with(|wm| wm.active)
}

pub fn layout() -> i32 {
    WM.with(|wm| wm.layout)
}

pub fn set_layout(layout: i32) {
    WM.with(|wm| wm.set_layout(layout))
}

/// The display mode: width and height in device pixels, and the scale.
pub fn display() -> (i32, i32, i32) {
    let (w, h) = gfx::screen_size();
    (w, h, WM.with(|wm| wm.scale))
}

/// Changes the display mode at run time.
pub fn set_display(w: i32, h: i32, scale: i32) -> Result<(), String> {
    WM.with(|wm| wm.set_display(w, h, scale))
}

/// A window showing the terminal of `tty`. `owner` is the thread that is
/// stopped when the window is closed (0: the window cannot be closed).
pub fn create(title: &[u8], tty: TtyId, owner: ThreadId) -> Option<Id> {
    WM.with(|wm| wm.create(title, tty, owner))
}

pub fn destroy(id: Id) {
    WM.with(|wm| wm.destroy(id))
}

pub fn set_owner(id: Id, owner: ThreadId) {
    WM.with(|wm| {
        if let Some(w) = wm.win_mut(id) {
            w.owner = owner;
        }
    })
}

/// Does the window show a canvas (rather than its terminal)?
pub fn is_canvas(id: Id) -> bool {
    WM.with(|wm| wm.win(id).is_some_and(|w| w.canvas))
}

/// Makes the window show its terminal again.
pub fn set_text(id: Id) {
    WM.with(|wm| wm.set_text(id))
}

// ------------------------------------------------------------ for apps
// What the Lua `gfx` library does to the calling thread's window.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GfxError {
    /// no window: text mode, or not started as an app
    Unavailable,
    /// gfx.mode has not been called
    NoCanvas,
    OutOfMemory,
}

/// The calling thread's window, if it is an app's.
fn app_window(wm: &mut Wm) -> Result<&mut Window, GfxError> {
    let id = sched::window();
    wm.win_mut(id).filter(|w| w.owner != 0).ok_or(GfxError::Unavailable)
}

/// Gives the app a canvas (the whole usable area if `size` is None) and
/// returns its size.
/// The largest canvas an app can get.
pub fn canvas_limit() -> (i32, i32) {
    WM.with(|wm| wm.canvas_max())
}

/// `sideways`: the canvas is for the phone held sideways (gfx.landscape),
/// wider than tall; on a screen that is itself wider it is an ordinary one.
pub fn app_mode(size: Option<(i32, i32)>, title: Option<&[u8]>, sideways: bool) -> Result<(i32, i32), GfxError> {
    WM.with(|wm| {
        let id = app_window(wm)?.id;
        let (max_w, max_h) = wm.canvas_max();
        let turn = sideways && wm.layout == LAYOUT_FULL && max_w < max_h;
        let (max_w, max_h) = if turn { (max_h, max_w) } else { (max_w, max_h) };
        let whole = if sideways && !turn { (max_w, max_h.min(max_w * 9 / 16)) } else { (max_w, max_h) };
        let (w, h) = size.unwrap_or(whole);
        let (w, h) = (w.max(64).min(max_w), h.max(32).min(max_h));
        if !wm.resize(id, w, h, true) {
            return Err(GfxError::OutOfMemory);
        }
        if let Some(win) = wm.win_mut(id) {
            win.turned = turn;
        }
        if let Some(t) = title {
            wm.set_title(id, t);
        }
        Ok((w, h))
    })
}

/// Draws on the app's canvas.
pub fn app_draw(f: impl FnOnce(&mut Surface)) -> Result<(), GfxError> {
    WM.with(|wm| {
        let w = app_window(wm)?;
        if !w.canvas {
            return Err(GfxError::NoCanvas);
        }
        let (ww, hh) = (w.w, w.h);
        gfx::draw_on(&mut w.back, ww, hh, f);
        Ok(())
    })
}

/// Shows the frame and waits for the next one. `Ok(true)` if the run was
/// stopped while waiting.
pub fn app_flip(fps: f64) -> Result<bool, GfxError> {
    let frame = if fps >= 1.0 { (1000.0 / fps) as u64 } else { 1000 };
    let id = WM.with(|wm| {
        let w = app_window(wm)?;
        if !w.canvas {
            return Err(GfxError::NoCanvas);
        }
        let id = w.id;
        w.tap_asked_before = core::mem::take(&mut w.tap_asked);
        wm.present(id);
        Ok(id)
    })?;
    let last_flip = || WM.with(|wm| wm.win(id).map_or(0, |w| w.last_flip));
    loop {
        if crate::run::stopped().is_some() {
            return Ok(true);
        }
        sched::idle();
        if now() - last_flip() >= frame {
            break;
        }
    }
    // An app that is not in front (the user went home, or to the cards),
    // or any app while the screen sleeps (the power button), stands still
    // here: its game waits, its sounds stop, and its clock leaves the time
    // out, so that it goes on where it was when it comes back. Every app
    // is paused so, whether it has a pause of its own; and the CPU, with
    // nothing to do, sleeps.
    let away = || !WM.with(|wm| wm.in_front(id)) || crate::gfx::asleep();
    if away() {
        crate::sound::stop(crate::run::owner());
        let from = now();
        loop {
            if crate::run::stopped().is_some() {
                return Ok(true);
            }
            sched::idle();
            if !away() || WM.with(|wm| wm.win(id).is_none()) {
                break;
            }
        }
        crate::run::paused_for(now() - from);
    }
    WM.with(|wm| {
        if let Some(w) = wm.win_mut(id) {
            w.last_flip = now();
        }
    });
    Ok(false)
}

const KEY_NAMES: [(&str, usize); 48] = [
    ("left", 0xCB), ("right", 0xCD), ("up", 0xC8), ("down", 0xD0), ("space", 0x39), ("enter", 0x1C),
    ("escape", 0x01), ("esc", 0x01), ("tab", 0x0F), ("backspace", 0x0E), ("shift", 0x2A), ("ctrl", 0x1D),
    ("a", 0x1E), ("b", 0x30), ("c", 0x2E), ("d", 0x20), ("e", 0x12), ("f", 0x21), ("g", 0x22), ("h", 0x23),
    ("i", 0x17), ("j", 0x24), ("k", 0x25), ("l", 0x26), ("m", 0x32), ("n", 0x31), ("o", 0x18), ("p", 0x19),
    ("q", 0x10), ("r", 0x13), ("s", 0x1F), ("t", 0x14), ("u", 0x16), ("v", 0x2F), ("w", 0x11), ("x", 0x2D),
    ("y", 0x15), ("z", 0x2C), ("1", 0x02), ("2", 0x03), ("3", 0x04), ("4", 0x05), ("5", 0x06), ("6", 0x07),
    ("7", 0x08), ("8", 0x09), ("9", 0x0A), ("0", 0x0B),
];

/// Is the named key held? `Ok(None)` for an unknown name.
pub fn app_key(name: &[u8]) -> Result<Option<bool>, GfxError> {
    WM.with(|wm| {
        let w = app_window(wm)?;
        w.asks_keys = true;
        let Some(&(_, code)) = KEY_NAMES.iter().find(|k| k.0.as_bytes() == name) else { return Ok(None) };
        let also = match code {
            0x2A => 0x36, // either shift
            0x1D => 0x9D, // either ctrl
            0x1C => 0x9C, // keypad enter
            _ => code,
        };
        let pressed = core::mem::take(&mut w.key_latch[code]) | core::mem::take(&mut w.key_latch[also]);
        Ok(Some(w.keys[code] || w.keys[also] || pressed))
    })
}

/// The pointer: x, y, left button, right button. A button counts as down
/// if it is held now or was pressed since the last call, so short clicks
/// are not missed.
pub fn app_mouse() -> Result<(i32, i32, bool, bool), GfxError> {
    WM.with(|wm| {
        let w = app_window(wm)?;
        w.asks_mouse = true;
        let b = w.mb | core::mem::take(&mut w.mb_latch);
        Ok((w.mx, w.my, b & 1 != 0, b & 2 != 0))
    })
}

/// The oldest press of the left button (a finger) the app has not been
/// told of yet: where it was.
pub fn app_tap() -> Result<Option<(i32, i32)>, GfxError> {
    WM.with(|wm| {
        let w = app_window(wm)?;
        w.asks_mouse = true;
        // (a press made while the app looked at the pointer in other ways
        // only, long ago, is not a press on what it shows now)
        let t = now();
        w.taps.retain(|tap| t < tap.2 + STALE_TAP);
        // (the first frame that asks after one that did not: the presses
        // so far were made on what was shown before, which had no buttons
        // that asked; what this frame draws is not on the screen yet)
        if !w.tap_asked && !w.tap_asked_before {
            w.taps.clear();
        }
        w.tap_asked = true;
        Ok(if w.taps.is_empty() { None } else { Some(w.taps.remove(0)).map(|(x, y, _)| (x, y)) })
    })
}

/// Whether the calling app draws (a line it asks for is shown by `app_ask`).
pub fn app_draws() -> bool {
    active() && WM.with(|wm| app_window(wm).is_ok_and(|w| w.canvas))
}

/// The line the calling app's user is writing, as it is now; None when
/// it is written. Presses the app was not told of yet are forgotten then:
/// they were made while the line was written.
pub fn app_ask(ask: Option<Ask>) {
    WM.with(|wm| {
        let Ok(w) = app_window(wm) else { return };
        if ask.is_none() {
            w.taps.clear();
            w.mb_latch = 0;
        }
        w.ask = ask;
        wm.damage_all();
    });
}

/// Every finger that is on the app now, where a touch screen tells them
/// apart; elsewhere the pointer while its button is down (or was, since
/// the last call).
pub fn app_touches() -> Result<Vec<(i32, i32)>, GfxError> {
    WM.with(|wm| {
        let front = wm.focused();
        let w = app_window(wm)?;
        w.asks_mouse = true;
        let b = w.mb | core::mem::take(&mut w.mb_latch);
        Ok(if front == Some(w.id) && !w.fingers.is_empty() {
            w.fingers.clone()
        } else if b & 1 != 0 {
            alloc::vec![(w.mx, w.my)]
        } else {
            Vec::new()
        })
    })
}

/// The touch screen's fingers: number, x and y (0..65535 on both axes),
/// and whether the pointer follows it.
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn fingers(all: &[(u8, i32, i32, bool)]) {
    WM.with(|wm| {
        let px: Vec<_> = all.iter().map(|&(n, x, y, first)| (n, (x as i64 * wm.sw as i64 / 65536) as i32, (y as i64 * wm.sh as i64 / 65536) as i32, first)).collect();
        wm.fingers(&px);
    });
}

/// The same in pixels of the screen.
pub fn fingers_at(all: &[(u8, i32, i32, bool)]) {
    if active() && !gfx::asleep() {
        WM.with(|wm| wm.fingers(all));
    }
}

/// The power button: the screen goes to sleep, or wakes. Asleep it is
/// black and takes no touch; what was running goes on (an answer is
/// written to its end).
pub fn screen_button() {
    let on = !gfx::asleep();
    gfx::sleep(on);
    if !on && active() {
        WM.with(|wm| wm.damage_all());
    }
}

/// The app reads keys: it gets the on-screen keyboard.
pub fn app_asks_keys() {
    WM.with(|wm| _ = app_window(wm).map(|w| w.asks_keys = true));
}

pub fn app_size() -> Result<(i32, i32), GfxError> {
    WM.with(|wm| app_window(wm).map(|w| (w.w, w.h)))
}

// ------------------------------------------------- start-up and input

/// Starts graphics; false if they are not available in this mode.
pub fn init(w: i32, h: i32, scale: i32) -> bool {
    let ok = WM.with(|wm| {
        let ok = wm.set_mode(w, h, scale).is_ok();
        (wm.mouse_x, wm.mouse_y) = (wm.sw / 2, wm.sh / 2);
        ok
    });
    if ok {
        crate::arch::input::init_pointer();
        // a keyboard on the screen where there are no keys (or with osk=1)
        let osk = crate::arch::input::wants_keyboard() || crate::mem::arg("osk").is_some_and(|v| v.starts_with('1'));
        WM.with(|wm| {
            wm.osk = osk;
            wm.active = true;
            wm.damage_all();
        });
    }
    ok
}

/// The shell's window: the home screen apps open on top of.
pub fn set_home(id: Id) {
    WM.with(|wm| {
        wm.home = wm.win(id).map(|w| w.id);
        wm.fit_home();
    })
}

/// A key went down or up; `chars` is what it types.
pub fn key(code: i32, down: bool, alt: bool, chars: Option<&[u8]>) {
    WM.with(|wm| wm.key(code, down, alt, chars))
}

/// Relative pointer movement (PS/2 mouse).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
pub fn mouse(dx: i32, dy: i32, buttons: i32) {
    WM.with(|wm| wm.pointer(wm.mouse_x.saturating_add(dx), wm.mouse_y.saturating_add(dy), buttons));
    osk_type();
}

/// Passes on the key presses the on-screen keyboard has made (not while
/// the state is held: they come back here as keys).
fn osk_type() {
    for (code, extended, down) in WM.with(|wm| core::mem::take(&mut wm.osk_out)) {
        console::key(code, extended, down);
    }
}

/// Absolute pointer position, 0..65535 on both axes, and the wheel.
pub fn mouse_abs(x: i32, y: i32, buttons: i32, wheel: i32) {
    WM.with(|wm| {
        wm.pointer((x as i64 * wm.sw as i64 / 65536) as i32, (y as i64 * wm.sh as i64 / 65536) as i32, buttons);
        if wheel != 0 && !wm.overview && wm.focused().is_some_and(|f| wm.home_is_chat(f)) {
            home::with(|view| view.scroll_by(-wheel * 60));
        }
    });
    osk_type();
}

/// The input method was switched: redraw its indicator.
pub fn ime_changed() {
    WM.with(Wm::ime_changed)
}

/// Called from the scheduler's tick: redraws what changed.
pub fn tick() {
    if active() {
        WM.try_with(Wm::tick);
    }
}
