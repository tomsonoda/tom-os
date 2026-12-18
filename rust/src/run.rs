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
    /// gfx.tap: the button was down at the last call
    was_down: bool,
    /// gfx.tap: what this frame's first call found (every call of a
    /// frame gets the same answer)
    tap: Option<Option<(i32, i32)>>,
    /// ms the app stood still in the background (its clock leaves them out)
    paused: u64,
}

#[derive(Clone, Copy)]
struct Rehearsal {
    /// frames shown so far
    frames: u32,
    /// the canvas the program asked for
    size: (i32, i32),
    /// ms the program has slept
    slept: u64,
    /// the middles of the buttons the program has shown (ui.button):
    /// every other tap goes to one of them in turn, so each is pressed
    targets: [(i32, i32); TARGETS],
    n_targets: usize,
    /// a run that holds a finger on a button (see `responds`): the frames
    /// to wait after a ui.held button is first shown, and the place held
    /// (None: nobody touches the screen)
    probe: Option<(u32, Option<(i32, i32)>)>,
    /// the frame in which a ui.held button was first shown
    held_from: Option<u32>,
}

const TARGETS: usize = 48;

/// Frames a rehearsal runs for.
const REHEARSAL_FRAMES: u32 = 300;

/// How long a finger is held on a button of ui.held to see whether the
/// program answers, and the frames after it that are looked at too.
const HOLD_FRAMES: u32 = 40;
const AFTER_HOLD: u32 = 10;
/// Frames waited after the buttons come up before the finger goes down
/// (a player that starts in the air has landed).
const SETTLE: u32 = 60;
/// At most this many ui.held buttons are tried.
const PROBED: usize = 6;
/// The next `lua_run` on this thread holds a finger (see `Rehearsal`).
static PROBE_NEXT: KCell<Option<(u32, Option<(i32, i32)>)>> = KCell::new(None);
/// What the frame being made shows and sounds, in a number (the app's own
/// shapes and texts and places, not ui's), and the numbers of the frames
/// a probe looks at.
static PRINT: KCell<u64> = KCell::new(0xcbf2_9ce4_8422_2325);
static PRINTS: KCell<Vec<u64>> = KCell::new(Vec::new());
/// The ui.held buttons of the last rehearsal: their middles and texts.
static HELD: KCell<Vec<(i32, i32, String)>> = KCell::new(Vec::new());
/// The rehearsed program asked for keys (gfx.key), and for the finger
/// (gfx.mouse, gfx.touches, gfx.tap).
static ASKED_KEYS: KCell<bool> = KCell::new(false);
static ASKED_TOUCH: KCell<bool> = KCell::new(false);

/// Shapes the rehearsal drew over an edge: (x, width, times).
static CROSSING: KCell<Vec<(i32, i32, u32)>> = KCell::new(Vec::new());
/// The rehearsed program was told of a tap.
static TAPPED: KCell<bool> = KCell::new(false);
/// The rehearsed program left with os.exit() after it was told of a tap.
static QUIT: KCell<bool> = KCell::new(false);
/// Frames of the rehearsal in which something besides gfx.clear was
/// drawn, and what was drawn in the frame now being made.
static PAINTED: KCell<(u32, u32)> = KCell::new((0, 0));
/// The first button of the rehearsal too small for a finger.
static SMALL: KCell<Option<String>> = KCell::new(None);
/// Taps of the rehearsal that went to a button.
static PRESSED: KCell<u32> = KCell::new(0);
/// What the last rehearsal did: frames, taps on buttons, buttons.
static REPORT: KCell<(u32, u32, usize)> = KCell::new((0, 0, 0));
/// What the frame being made shows: the app's own shapes (x, y, w, h,
/// what) and the buttons of ui (x, y, w, h, text, kind).
static SHAPES: KCell<Vec<(i32, i32, i32, i32, String)>> = KCell::new(Vec::new());
static SHOWN_BUTTONS: KCell<Vec<(i32, i32, i32, i32, String, String)>> = KCell::new(Vec::new());
/// ui is drawing its own parts (they are not the app's shapes).
static UI_DRAWING: KCell<bool> = KCell::new(false);
/// Filled rectangles ui draws (after all the app drew, in gfx.flip): one
/// larger than a button and over it, such as ui.pad's band, hides the
/// app's shapes there.
static UI_PANELS: KCell<Vec<(i32, i32, i32, i32)>> = KCell::new(Vec::new());
/// What was found under a button, and in how many frames.
static UNDER: KCell<Vec<(String, u32)>> = KCell::new(Vec::new());
/// The first overlap seen in enough frames to be part of the layout.
static OVERLAP: KCell<Option<String>> = KCell::new(None);
/// What the last rehearsal drew where nobody can see it.
static BEYOND: KCell<Option<String>> = KCell::new(None);
/// The first text that does not fit in its button or box.
static CRAMPED: KCell<Option<String>> = KCell::new(None);
/// Boxes a text stuck out of, and in how many frames.
static STICKING: KCell<Vec<((i32, i32, i32, i32), u32)>> = KCell::new(Vec::new());

/// How a text is made to fit; said with every text found too wide.
const FIT: &str = "Every text must lie inside its button or box: measure it (ui.width(text, scale): 8 dots a letter, 16 a kana or kanji, times the scale) and use fewer or shorter words, scale 1 instead of 2, or a wider box computed from W. Better still, where a picture says what a button does (moving, turning, jumping, dropping, playing, again, sound, closing), give the button a picture instead of words: ui.button(x, y, w, h, \":left\") (the pictures are listed in ui.icons).";

/// The kit drew a button's (or a label's) text that does not fit: `w`
/// is how wide the text is at the smallest size, -1 for a picture that
/// does not exist.
pub fn rehearsal_cramped(text: &str, need: i32, w: i32, h: i32) {
    if !rehearsing() {
        return;
    }
    CRAMPED.with(|c| {
        c.get_or_insert_with(|| if need < 0 {
            alloc::format!(
                "the button \"{text}\" asks for a picture that does not exist, so its words are shown instead. The pictures are :left, :right, :up, :down, :turn, :again, :drop, :jump, :fire, :play, :pause, :stop, :ok, :close, :plus, :minus, :sound, :mute, :home, :menu, :back, :next, :star, :heart, :music, :sword and :help (a word may follow, \":play Start\")."
            )
        } else {
            alloc::format!(
                "the text \"{text}\" is {need} dots wide even at the smallest size, but its button (or box) is only {w} x {h}, so it does not fit and is cut short. {FIT}"
            )
        });
    });
}

/// What makes the level of a game impossible (see kit.lua, game.move).
static LEVEL: KCell<Option<String>> = KCell::new(None);

/// The kit found that a level cannot be played through: a wall higher
/// than a jump, and nothing to climb on before it.
pub fn rehearsal_level(what: &str) {
    if rehearsing() {
        LEVEL.with(|l| {
            l.get_or_insert_with(|| String::from(what));
        });
    }
}

/// The frames of a 3D world in a rehearsal: seen through the eyes
/// (g3d.camera), and from behind a character (g3d.follow) with the
/// character drawn where the camera looks, or not.
static VIEW3D: KCell<(u32, u32, u32)> = KCell::new((0, 0, 0));
/// The same, of the last rehearsal, for the inspection.
static VIEW3D_REPORT: KCell<(u32, u32, u32)> = KCell::new((0, 0, 0));

/// The kit drew a frame of a 3D world: "eyes", "seen" or "unseen".
pub fn rehearsal_view3d(kind: &str) {
    if rehearsing() {
        VIEW3D.with(|v| match kind {
            "eyes" => v.0 += 1,
            "seen" => v.1 += 1,
            _ => v.2 += 1,
        });
    }
}

/// Frames of the last rehearsal seen through the eyes, from behind a
/// character that was drawn, and from behind one that was not.
pub fn rehearsal_view3d_report() -> (u32, u32, u32) {
    VIEW3D_REPORT.with(|v| *v)
}

/// The rehearsed program draws a world larger than the screen: it has
/// drawn a shape a whole screen or more beyond an edge (a map, a level, a
/// road at x - camera). Its shapes over the edges are then taken as meant.
static WORLD: KCell<bool> = KCell::new(false);

/// The rehearsed program has a camera (see lua.rs): its shapes over the
/// edges are a world that scrolls.
pub fn rehearsal_world() {
    WORLD.with(|w| *w = true);
}

/// Whether a shape (`at`, `size` along one axis of a canvas `span` long)
/// says nothing about the layout: it is part of a world that scrolls, or
/// reaches over both edges (a background, a near wall seen in depth).
fn shape_meant(at: i32, size: i32, span: i32) -> bool {
    if at >= 2 * span || at + size <= -span {
        WORLD.with(|w| *w = true);
    }
    (at < 0 && at + size > span) || WORLD.with(|w| *w)
}

/// A rehearsed program draws something `w` wide at x (text: `what` is it).
pub fn rehearsal_drawn(what: &str, x: i32, w: i32) {
    let Some(width) = with_run(|r| r.rehearsal.map(|re| re.size.0)).flatten() else { return };
    let text = what.starts_with("the text");
    if !text && shape_meant(x, w, width) {
        return;
    }
    // text that is cut off, or a shape that starts beyond the edge or
    // reaches far over it (a paddle under a finger may reach a little)
    // (text cut off at either edge is lost: in a world that scrolls only
    // when it stays so, as a score does)
    let text_cut = text && w > 0 && ((x < width && x + w > width + 2) || (x < -2 && x + w > 0));
    let mut lost = if text { text_cut && !WORLD.with(|w| *w) } else { w > 0 && (x >= width || x + w > width + width / 4) };
    // a shape over the left or right edge that stays where it is (a
    // brick, a button; not a paddle that follows the finger for a moment)
    if (!text || text_cut) && !lost && w > 0 && ((x < width && x + w > width + 2) || (x < -2 && x + w > 0)) {
        lost = CROSSING.with(|c| {
            let at = c.iter().position(|s| (s.0, s.1) == (x, w));
            match at {
                Some(i) => c[i].2 += 1,
                None if c.len() < 64 => c.push((x, w, 1)),
                None => {}
            }
            at.is_some_and(|i| c[i].2 >= 30)
        });
    }
    if lost {
        BEYOND.with(|b| {
            b.get_or_insert_with(|| alloc::format!(
                "{what} drawn at x = {x} is {w} wide and reaches from x = {x} to x = {}, but the canvas goes only from 0 to {width}, so part of the app cannot be seen. Do not use fixed sizes: take `local W, H = gfx.mode()` and compute every position and width from W and H so that everything fits between 0 and W. For n columns with a gap g and a margin m on both sides, the width of one is math.floor((W - 2 * m - (n - 1) * g) / n) and column i (from 0) starts at m + i * (width + g).",
                x + w
            ));
        });
    }
}

/// Shapes the rehearsal drew over the top or the bottom: (y, height, times).
static CROSSING_Y: KCell<Vec<(i32, i32, u32)>> = KCell::new(Vec::new());

/// A rehearsed program draws something `h` high at y: what stays over the
/// top or the bottom edge, or outside them, cannot be seen (a ball that
/// falls out is there for a moment only).
pub fn rehearsal_drawn_y(what: &str, y: i32, h: i32) {
    let Some(height) = with_run(|r| r.rehearsal.map(|re| re.size.1)).flatten() else { return };
    if h <= 0 || (y >= -2 && y + h <= height + 2) || (!what.starts_with("the text") && shape_meant(y, h, height)) {
        return;
    }
    let lost = CROSSING_Y.with(|c| {
        let at = c.iter().position(|s| (s.0, s.1) == (y, h));
        match at {
            Some(i) => c[i].2 += 1,
            None if c.len() < 64 => c.push((y, h, 1)),
            None => {}
        }
        at.is_some_and(|i| c[i].2 >= 30)
    });
    if lost {
        BEYOND.with(|b| {
            b.get_or_insert_with(|| alloc::format!(
                "{what} drawn at y = {y} is {h} high and reaches from y = {y} to y = {}, but the canvas goes only from y = 0 (the top) to y = {height} (the bottom), so part of the app cannot be seen. y grows downwards: what comes first (a title, a display) has the smallest y, and rows below it have larger y. Compute every y and height from H: for n rows below a top part that is t high, with a gap g and a margin m, the height of one is math.floor((H - t - 2 * m - (n - 1) * g) / n) and row i (from 0, the top one) starts at t + m + i * (height + g).",
                y + h
            ));
        });
    }
}

/// gfx.tap: the frame's tap, looked for (`find`) at the first call of the frame.
pub fn frame_tap(find: impl FnOnce() -> Option<(i32, i32)>) -> Option<(i32, i32)> {
    if let Some(known) = with_run(|r| r.tap).flatten() {
        return known;
    }
    let found = find();
    with_run(|r| r.tap = Some(found));
    found
}

/// gfx.flip: the next frame begins.
pub fn frame_over() {
    with_run(|r| r.tap = None);
}

/// gfx.tap: true once for each time the button goes down.
pub fn tapped(down: bool) -> bool {
    with_run(|r| !core::mem::replace(&mut r.was_down, down) && down) == Some(true)
}

/// Frames the last rehearsal showed.
static REHEARSED: KCell<u32> = KCell::new(0);
/// The next `lua_run` on this thread is a rehearsal with this canvas.
static REHEARSE_NEXT: KCell<Option<(i32, i32)>> = KCell::new(None);

/// Runs a graphical program without showing it, for a few hundred frames
/// in which a finger taps here and there: finds the errors a user would
/// find in the first seconds. Time passes at 60 frames a second however
/// long the frames take; sounds are not played. `canvas`: the largest
/// canvas the program can get.
pub fn rehearse(name: &str, code: &[u8], access: Access, canvas: (i32, i32)) -> Result<(), String> {
    REHEARSE_NEXT.with(|r| *r = Some(canvas));
    REHEARSED.with(|f| *f = 0);
    BEYOND.with(|b| *b = None);
    CROSSING.with(|c| c.clear());
    CROSSING_Y.with(|c| c.clear());
    WORLD.with(|w| *w = false);
    QUIT.with(|q| *q = false);
    TAPPED.with(|t| *t = false);
    PAINTED.with(|p| *p = (0, 0));
    SOUNDED.with(|s| *s = 0);
    SMALL.with(|s| *s = None);
    SHAPES.with(|s| s.clear());
    SHOWN_BUTTONS.with(|b| b.clear());
    UI_PANELS.with(|p| p.clear());
    UI_DRAWING.with(|u| *u = false);
    UNDER.with(|u| u.clear());
    OVERLAP.with(|o| *o = None);
    CRAMPED.with(|c| *c = None);
    LEVEL.with(|l| *l = None);
    VIEW3D.with(|v| *v = (0, 0, 0));
    STICKING.with(|s| s.clear());
    PRESSED.with(|p| *p = 0);
    BUTTONS.with(|b| *b = 0);
    HELD.with(|h| h.clear());
    ASKED_KEYS.with(|k| *k = false);
    ASKED_TOUCH.with(|t| *t = false);
    let result = lua_run(name, code, access.clone(), false, 8_000).0;
    REHEARSE_NEXT.with(|r| *r = None);
    let frames = REHEARSED.with(|f| *f);
    REPORT.with(|r| *r = (frames, PRESSED.with(|p| *p), BUTTONS.with(|b| *b)));
    let painted = PAINTED.with(|p| p.0);
    let small = SMALL.with(|s| s.take());
    let overlap = OVERLAP.with(|o| o.take());
    let cramped = CRAMPED.with(|c| c.take());
    let level = LEVEL.with(|l| l.take());
    let view3d = VIEW3D.with(|v| *v);
    VIEW3D_REPORT.with(|v| *v = view3d);
    // (a program that waits for something a rehearsal does not give, or one
    // whose frames are slow on a busy machine, is stopped by the time limit:
    // it did not end by itself)
    let stopped = matches!(&result, Err(e) if e == "time limit exceeded");
    let result = if stopped { Ok(()) } else { result };
    let beyond = BEYOND.with(|b| b.take());
    match result {
        // it runs, but part of it cannot be seen
        Ok(()) if beyond.is_some() => Err(beyond.unwrap()),
        // one that ends by itself would be gone before anybody sees it
        Ok(()) if frames < REHEARSAL_FRAMES && !stopped && !QUIT.with(|q| *q) => Err(alloc::format!(
            "the program ended by itself after showing {frames} frames, so its window would close at once. An app must keep running: put the drawing in a loop that never ends, `while true do ... gfx.flip() end`, and call that loop (or the function that contains it) at the end of the file."
        )),
        // a screen with nothing on it, frame after frame
        Ok(()) if frames >= 30 && painted == 0 => Err(alloc::format!(
            "in {frames} frames the program drew nothing but gfx.clear: the screen stays empty. Draw the app in every frame, between gfx.clear and gfx.flip (with ui parts, or gfx.rect, gfx.text, g3d ...)."
        )),
        // a button a finger cannot hit for sure
        Ok(()) if small.is_some() => Err(small.unwrap()),
        // the game (or its score) under its buttons
        Ok(()) if overlap.is_some() => Err(overlap.unwrap()),
        // a text that sticks out of its button or box
        Ok(()) if cramped.is_some() => Err(cramped.unwrap()),
        // a wall nobody can jump over
        Ok(()) if level.is_some() => Err(level.unwrap()),
        // a camera behind a character that is not there
        Ok(()) if view3d.1 + view3d.2 >= 30 && view3d.1 * 2 < view3d.1 + view3d.2 => Err(String::from(HERO_UNSEEN)),
        // a game played with keys on a machine that has none
        Ok(()) if ASKED_KEYS.with(|k| *k) && !ASKED_TOUCH.with(|t| *t) && crate::arch::llm::touch_only() => Err(String::from(
            "the program reads only keys (gfx.key), and this machine has no keyboard: nothing the user does reaches it. Control it with the finger: buttons on the screen (ui.pad() for a player that runs and jumps, ui.held for what is held, ui.button for what is pressed once) or gfx.mouse, read in every frame of the loop."
        )),
        // buttons held that change nothing
        Ok(()) if frames >= REHEARSAL_FRAMES => {
            let sounded = SOUNDED.with(|s| *s);
            let dead = responds(name, code, &access, canvas);
            SOUNDED.with(|s| *s = sounded);
            // (a player jumps when a finger is held on its button)
            let level = LEVEL.with(|l| l.take());
            dead.or(level).map_or(Ok(()), Err)
        }
        r => r,
    }
}

const HERO_UNSEEN: &str = "the camera follows the hero (g3d.follow), but at the place it is given nothing is drawn in most frames, so the player sees no hero and cannot tell what they move. Draw the hero every frame at exactly the x, y, z given to g3d.follow (y is its feet), before g3d.draw, about 1.8 high: legs, body and head, for example `g3d.box(p.x, p.y, p.z, 0.5, 0.6, 0.4, 0x3A4A8A)`, `g3d.box(p.x, p.y + 0.6, p.z, 0.6, 0.7, 0.45, 0x2E8A3A)`, `g3d.ball(p.x, p.y + 1.55, p.z, 0.3, 0xF2C8A0)`, as the 3D action app does.";

/// What the inspection says of a 3D game of a hero seen through the eyes.
pub const HERO_EYES: &str = "the world is seen only through the eyes (g3d.camera), so the player never sees the hero they move: a game of a hero who walks, runs, jumps or fights is seen from behind the hero's back. Keep the hero's place (p.x, p.y, p.z, its feet) and its facing, and each frame call `g3d.follow(p.x, p.y, p.z, cam, 6, 3)` instead of g3d.camera (cam: a camera yaw of its own that turns slowly after the hero's), then draw the hero there: legs, body and head (g3d.box, g3d.box, g3d.ball), about 1.8 high. Move the hero where the stick points as seen from the camera (`local dir = cam + math.atan(sx, sy)`), as the 3D action app does.";

/// Runs the program once more, as a probe that holds `hold` (or nothing)
/// after the ui.held buttons have been up for `settle` frames: the number
/// of each frame looked at, or None if it did not get that far.
fn probe(name: &str, code: &[u8], access: &Access, canvas: (i32, i32), settle: u32, hold: Option<(i32, i32)>) -> Option<Vec<u64>> {
    REHEARSE_NEXT.with(|r| *r = Some(canvas));
    PROBE_NEXT.with(|p| *p = Some((settle, hold)));
    PRINTS.with(|p| p.clear());
    let _ = lua_run(name, code, access.clone(), false, 8_000);
    REHEARSE_NEXT.with(|r| *r = None);
    PROBE_NEXT.with(|p| *p = None);
    let prints = PRINTS.with(core::mem::take);
    (prints.len() as u32 == HOLD_FRAMES + AFTER_HOLD).then_some(prints)
}

/// Whether the program answers its buttons: a finger is held on each
/// button of ui.held in turn (as on an arrow of a game pad), and what the
/// program draws and sounds is held against a run in which nobody touches
/// the screen, with the same chance and the same clock. What it found if
/// none of them changes anything; None when one answers, when there are
/// none, or when the program does not run the same way twice (nothing can
/// be told then). (A button may answer only at some moments, such as a
/// ladder's up away from a ladder: one that does nothing is no fault as
/// long as another one does.)
fn responds(name: &str, code: &[u8], access: &Access, canvas: (i32, i32)) -> Option<String> {
    let held = HELD.with(|h| h.clone());
    if held.is_empty() {
        return None;
    }
    let still = probe(name, code, access, canvas, SETTLE, None)?;
    if probe(name, code, access, canvas, SETTLE, None)? != still {
        return None;
    }
    if held.iter().any(|b| probe(name, code, access, canvas, SETTLE, Some((b.0, b.1))).is_none_or(|p| p != still)) {
        return None;
    }
    let names: Vec<String> = held.iter().map(|b| alloc::format!("\"{}\"", b.2)).collect();
    let which = match names.len() {
        1 => alloc::format!("the button {} (ui.held)", names[0]),
        n => alloc::format!("each of the buttons {} and {} (ui.held)", names[..n - 1].join(", "), names[n - 1]),
    };
    Some(alloc::format!(
        "a finger held on {which} for {HOLD_FRAMES} frames changed nothing: the program drew and sounded exactly as when nobody touched the screen. None of its buttons answers, so it cannot be played. Read the buttons in every frame of the loop and act on what they return there, before drawing: for a player that runs and jumps, `local pad = ui.pad()`, `p.vx = (pad.right and 3 or 0) - (pad.left and 3 or 0)`, `if pad.jumped and p.on_ground then p.vy = -9 end`, `p.vy = math.min(p.vy + 0.5, 10)`, `game.move(p, p.vx, p.vy, solids)`, and draw the player at its new place (at p.x - cam). Make sure a press moves or changes what is seen at once, also right after the game starts."
    ))
}

/// Forgets what the last rehearsal did (before one that may not run).
pub fn forget_rehearsal() {
    REPORT.with(|r| *r = (0, 0, 0));
    SOUNDED.with(|s| *s = 0);
}

/// Frames, taps on buttons and buttons of the last rehearsal.
pub fn rehearsal_report() -> (u32, u32, usize) {
    REPORT.with(|r| *r)
}

/// Sounds the rehearsed program made (none is heard).
static SOUNDED: KCell<u32> = KCell::new(0);

/// A rehearsed program makes a sound.
pub fn rehearsal_sounded() {
    rehearsal_print(b"sound");
    SOUNDED.with(|s| *s += 1);
}

/// Sounds the last rehearsal made.
pub fn rehearsal_sounds() -> u32 {
    SOUNDED.with(|s| *s)
}

/// Buttons the rehearsal was shown.
static BUTTONS: KCell<usize> = KCell::new(0);

/// ui begins (true) or ends drawing its own parts.
pub fn rehearsal_ui(on: bool) {
    UI_DRAWING.with(|u| *u = on);
}

/// A shape the rehearsed program draws itself (not ui's parts).
pub fn rehearsal_shape(what: &str, x: i32, y: i32, w: i32, h: i32) {
    if !rehearsing() || w <= 0 || h <= 0 {
        return;
    }
    if UI_DRAWING.with(|u| *u) {
        if what == "a rectangle" {
            UI_PANELS.with(|p| {
                if p.len() < 256 {
                    p.push((x, y, w, h));
                }
            });
        }
        return;
    }
    SHAPES.with(|s| {
        if s.len() < 4000 {
            s.push((x, y, w, h, String::from(what)));
        }
    });
    let mut bytes = Vec::with_capacity(what.len() + 16);
    bytes.extend_from_slice(what.as_bytes());
    for v in [x, y, w, h] {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    rehearsal_print(&bytes);
}

/// Something the rehearsed program draws or sounds goes into the number
/// of its frame (FNV-1a).
pub fn rehearsal_print(bytes: &[u8]) {
    PRINT.with(|p| {
        for &b in bytes {
            *p = (*p ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    });
}

/// The rehearsed program asks whether a key is held.
pub fn rehearsal_keys() {
    ASKED_KEYS.with(|k| *k = true);
}

/// Frames in which a thing must be under a button for it to be the
/// layout, not a moment (a ball that passes by).
const UNDER_FRAMES: u32 = 8;

/// At the end of a rehearsed frame: what lies partly under a button. The
/// field of play, the score and other text must stay clear of the
/// buttons; a shape that holds a button (a panel behind the buttons), or
/// is held by it (a mark drawn on it), and a background are no matter.
/// Of the buttons, only ui.held ones may lie on each other (a piano's
/// black key over its white ones); and a message's button (ui.message)
/// lies over the game on purpose.
fn overlaps_of_frame(size: (i32, i32)) {
    let shapes = SHAPES.with(|s| core::mem::take(s));
    let buttons = SHOWN_BUTTONS.with(|b| core::mem::take(b));
    let panels = UI_PANELS.with(|p| core::mem::take(p));
    let holds = |p: (i32, i32, i32, i32), q: (i32, i32, i32, i32)| p.0 <= q.0 && p.1 <= q.1 && p.0 + p.2 >= q.0 + q.2 && p.1 + p.3 >= q.1 + q.3;
    let crosses = |a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)| {
        let meet = a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3;
        meet && !holds(a, b) && !holds(b, a)
    };
    let big = (size.0 as i64 * size.1 as i64) / 3;
    sticking_out(&shapes, big);
    let mut seen: Vec<String> = Vec::new();
    for (i, b) in buttons.iter().enumerate() {
        if b.5 == "modal" {
            continue;
        }
        let rb = (b.0, b.1, b.2, b.3);
        if panels.iter().any(|&p| holds(p, rb) && (p.2 as i64) * (p.3 as i64) > (b.2 as i64) * (b.3 as i64)) {
            continue;
        }
        // (what was drawn before a filled rectangle over the whole button,
        // a band behind the controls, cannot be seen there)
        let panel = shapes.iter().rposition(|s| s.4 == "a rectangle" && holds((s.0, s.1, s.2, s.3), rb)).map_or(0, |i| i + 1);
        for s in &shapes[panel..] {
            if (s.2 as i64) * (s.3 as i64) >= big || !crosses((s.0, s.1, s.2, s.3), rb) {
                continue;
            }
            // (where the button is, too: told only where the text is, a model
            // moves it a little, and again, and still under the button)
            let key = alloc::format!(
                "{} at x = {}, y = {} ({} x {}) lies partly under the button \"{}\", which covers x = {} to {}, y = {} to {}",
                s.4, s.0, s.1, s.2, s.3, b.4, b.0, b.0 + b.2, b.1, b.1 + b.3
            );
            let short = alloc::format!("{}|{}", s.4, b.4);
            if !seen.contains(&short) {
                seen.push(short);
                count_under(key, &b.4);
            }
        }
        for c in &buttons[i + 1..] {
            if c.5 == "modal" || (b.5 == "held" && c.5 == "held") || !crosses((c.0, c.1, c.2, c.3), rb) {
                continue;
            }
            let short = alloc::format!("button|{}|{}", b.4, c.4);
            if !seen.contains(&short) {
                seen.push(short);
                count_under(alloc::format!("the buttons \"{}\" and \"{}\" lie partly on each other", b.4, c.4), &b.4);
            }
        }
    }
}

/// The app's own text that sticks out of the box it is written on (a
/// button of its own: a rectangle with a word on it). The box is the last
/// one drawn before the text that holds its middle and all of its height;
/// text that goes on over a box next to it (a row of cells, tiles) is no
/// matter, nor is a box as large as a third of the screen (a background).
fn sticking_out(shapes: &[(i32, i32, i32, i32, String)], big: i64) {
    let is_box = |s: &(i32, i32, i32, i32, String)| s.4 == "a rectangle" || s.4 == "a frame (gfx.box)";
    for (k, t) in shapes.iter().enumerate() {
        if !t.4.starts_with("the text") {
            continue;
        }
        let (tx, ty, tw, th) = (t.0, t.1, t.2, t.3);
        let (mid, row) = (tx + tw / 2, ty + th / 2);
        let Some(at) = shapes[..k].iter().rposition(|s| is_box(s) && s.0 <= mid && mid < s.0 + s.2 && s.1 <= ty && ty + th <= s.1 + s.3) else {
            continue;
        };
        let b = &shapes[at];
        if (b.2 as i64) * (b.3 as i64) >= big {
            continue;
        }
        let (left, right) = (tx < b.0 - 2, tx + tw > b.0 + b.2 + 2);
        if !left && !right {
            continue;
        }
        let next_to = |px: i32| shapes[..k].iter().enumerate().any(|(j, s)| j != at && is_box(s) && s.0 <= px && px < s.0 + s.2 && s.1 <= row && row < s.1 + s.3);
        if (right && (1..=6).any(|d| next_to(b.0 + b.2 - 1 + d))) || (left && (1..=6).any(|d| next_to(b.0 - d))) {
            continue;
        }
        // (the same box in enough frames: the layout, not a moment)
        let place = (b.0, b.1, b.2, b.3);
        let reached = STICKING.with(|s| match s.iter().position(|e| e.0 == place) {
            Some(i) => {
                s[i].1 += 1;
                s[i].1 == UNDER_FRAMES
            }
            None if s.len() < 64 => {
                s.push((place, 1));
                false
            }
            None => false,
        });
        if reached {
            CRAMPED.with(|c| {
                c.get_or_insert_with(|| alloc::format!(
                    "{} drawn at x = {tx} is {tw} dots wide, but {} it is written on (at x = {}, y = {}, {} x {}) is only {} wide, so the text sticks out of it{}. {FIT}",
                    t.4, if b.4 == "a rectangle" { "the rectangle" } else { "the frame" }, b.0, b.1, b.2, b.3, b.2,
                    match (left, right) { (true, true) => " on both sides", (true, false) => " on the left", _ => " on the right" }
                ));
            });
        }
    }
}

fn count_under(key: String, _button: &str) {
    // (counted by what it is, not where: a thing that moves under a
    // button is the same thing in every frame)
    let what: String = key.split(" at x = ").next().unwrap_or(&key).into();
    let what = alloc::format!("{what}{}", key.split(" lies partly under").nth(1).map(|b| alloc::format!(" under{b}")).unwrap_or_default());
    let reached = UNDER.with(|u| {
        let at = u.iter().position(|e| e.0 == what);
        match at {
            Some(i) => {
                u[i].1 += 1;
                u[i].1 == UNDER_FRAMES
            }
            None if u.len() < 64 => {
                u.push((what, 1));
                UNDER_FRAMES == 1
            }
            None => false,
        }
    });
    if reached {
        OVERLAP.with(|o| {
            o.get_or_insert_with(|| alloc::format!(
                "{key}, frame after frame: the field of play, the score and other text must stay clear of the buttons, so that nothing is hidden under a finger and no tap is taken for the wrong thing. Give the buttons a band of their own (below the field, like ui.pad: the field ends at H - band), put text where no button is, and compute all of it from W and H."
            ));
        });
    }
}

/// Something besides gfx.clear is drawn in a rehearsal.
pub fn rehearsal_painted() {
    PAINTED.with(|p| p.1 += 1);
}

/// The app the calling thread runs, if it is one.
pub fn app_name() -> Option<Vec<u8>> {
    with_run(|r| match &r.access {
        Access::App(name) => Some(name.clone()),
        _ => None,
    })
    .flatten()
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

/// gfx.landscape in a rehearsal: the canvas turned, the long side across.
pub fn rehearsal_turn() -> (i32, i32) {
    with_run(|r| {
        let Some(re) = r.rehearsal.as_mut() else { return (0, 0) };
        if re.size.0 < re.size.1 {
            re.size = (re.size.1, re.size.0);
        }
        re.size
    })
    .unwrap_or((0, 0))
}

/// gfx.flip in a rehearsal; true when it has run long enough.
pub fn rehearsal_flip() -> bool {
    with_run(|r| {
        let Some(re) = r.rehearsal.as_mut() else { return true };
        // (a probe keeps the number of each frame it looks at, and ends
        // after the last)
        let print = PRINT.with(|p| core::mem::replace(p, 0xcbf2_9ce4_8422_2325));
        if let (Some((settle, _)), Some(from)) = (re.probe, re.held_from) {
            let start = from + settle;
            if re.frames > start {
                PRINTS.with(|p| p.push(print));
            }
            if re.frames >= start + HOLD_FRAMES + AFTER_HOLD {
                r.stop = Some(Stop::Exit);
                return true;
            }
        }
        re.frames += 1;
        REHEARSED.with(|f| *f = re.frames);
        overlaps_of_frame(re.size);
        PAINTED.with(|p| *p = (p.0 + u32::from(p.1 > 0), 0));
        // (a probe may need longer: the buttons come up within the
        // rehearsal's frames, and then it waits and holds)
        let last = if re.probe.is_some() { 2 * REHEARSAL_FRAMES } else { REHEARSAL_FRAMES };
        if re.frames >= last {
            r.stop = Some(Stop::Exit);
        }
        re.frames >= last
    }) != Some(false)
}

/// gfx.mouse in a rehearsal: a tap of three frames every six, each at
/// another place: (x, y, down).
pub fn rehearsal_mouse() -> (i32, i32, bool) {
    with_run(|r| {
        let Some(re) = r.rehearsal else { return (0, 0, false) };
        ASKED_TOUCH.with(|t| *t = true);
        // (a probe: once the held buttons are up, nobody touches the
        // screen but the finger held on one of them for a while)
        if let (Some((settle, hold)), Some(from)) = (re.probe, re.held_from) {
            if re.frames > from {
                let start = from + settle;
                return match hold {
                    Some((x, y)) if re.frames > start && re.frames <= start + HOLD_FRAMES => (x, y, true),
                    _ => (-1, -1, false),
                };
            }
        }
        let tap = (re.frames / 6) as i64;
        let mut x = (tap * 7919 % 97) as i32 * re.size.0 / 97;
        let mut y = (tap * 104729 % 89) as i32 * re.size.1 / 89;
        if tap % 2 == 1 && re.n_targets > 0 {
            (x, y) = re.targets[(tap / 2) as usize % re.n_targets];
            if re.frames % 6 == 0 {
                PRESSED.with(|p| *p += 1);
            }
        }
        if re.frames % 6 < 3 {
            TAPPED.with(|t| *t = true);
        }
        (x, y, re.frames % 6 < 3)
    })
    .unwrap_or((0, 0, false))
}

/// A button the rehearsed program shows, with its middle at (x, y), `w`
/// by `h` (0: not known), and its text. A stick (kind "stick", held) is
/// pressed above its middle, so that it is pushed forward; what it covers
/// on the screen is where it is drawn all the same.
pub fn rehearsal_target(x: i32, y: i32, w: i32, h: i32, text: &str, kind: &str) {
    let (mid, stick) = (y, kind == "stick");
    let (y, kind) = if stick { (y - h * 7 / 20, "held") } else { (y, kind) };
    with_run(|r| {
        let Some(re) = r.rehearsal.as_mut() else { return };
        if kind == "held" {
            re.held_from.get_or_insert(re.frames);
            if re.probe.is_none() {
                HELD.with(|b| {
                    if b.len() < PROBED && !b.iter().any(|o| (o.0, o.1) == (x, y)) {
                        b.push((x, y, String::from(text)));
                    }
                });
            }
        }
        if w > 0 && h > 0 {
            SHOWN_BUTTONS.with(|b| {
                if b.len() < 256 {
                    b.push((x - w / 2, mid - h / 2, w, h, String::from(text), String::from(kind)));
                }
            });
        }
        if re.n_targets < TARGETS && !re.targets[..re.n_targets].contains(&(x, y)) {
            re.targets[re.n_targets] = (x, y);
            re.n_targets += 1;
            BUTTONS.with(|b| *b = re.n_targets);
        }
        // (a finger is about 7 mm across; on a phone held in the hand
        // that is about a twentieth of the screen's shorter side)
        let least = (re.size.0.min(re.size.1) / 20).max(32);
        if w > 0 && h > 0 && w.min(h) < least {
            SMALL.with(|s| {
                s.get_or_insert_with(|| alloc::format!(
                    "the button \"{text}\" is {w} x {h} pixels: too small to be hit for sure with a finger. Make every button (ui.button, ui.held) at least {least} pixels on its shorter side, computed from W and H, and leave room between buttons."
                ));
            });
        }
    });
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
        None => cpu::time_ms() - with_run(|r| r.paused).unwrap_or(0),
    }
}

/// The app stood still for `ms` while it was not in front (see
/// wm::app_flip): its clock does not count them, so its game and its
/// music go on from where they stopped.
pub fn paused_for(ms: u64) {
    with_run(|r| r.paused += ms);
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
    // (in a rehearsal, after it was told of a tap: the tap found the
    // program's own way out, a quit button; that is no fault)
    if rehearsing() && TAPPED.with(|t| *t) {
        QUIT.with(|q| *q = true);
    }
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
pub fn readline(start: &[u8], hint: &[u8]) -> Line {
    if !interactive() {
        return Line::EndOfInput;
    }
    match console::readline_from(1023, false, start, hint) {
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
    let rehearsal = REHEARSE_NEXT.with(|r| r.take()).map(|size| Rehearsal { frames: 0, size, slept: 0, targets: [(0, 0); TARGETS], n_targets: 0, probe: PROBE_NEXT.with(|p| p.take()), held_from: None });
    RUNS.with(|runs| runs.push(Run { key, stop: None, interactive, deadline, memory, open: 0, access, rehearsal, was_down: false, tap: None, paused: 0 }));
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
