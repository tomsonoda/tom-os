// SPDX-License-Identifier: GPL-2.0-only
//! The sound card: the browser version has no sound yet, so nothing plays here. Sound still reaches the
//! computer the screen is mirrored to (sound.rs, mirror.rs).

pub fn init() -> bool {
    false
}

/// Called when threads can be started (nothing to do here).
pub fn start() {}

/// (No volume buttons here.)
/// How full the battery is (percent), and whether it is charging: not
/// known here.
pub fn battery() -> Option<(u8, bool)> {
    None
}

/// The power drawn from the battery: not known here.
pub fn battery_drawn() -> Option<[(u32, u64); 2]> {
    None
}

pub fn volume_shown() -> Option<(usize, usize)> {
    None
}

pub fn name() -> &'static str {
    ""
}

pub fn poll(_mix: &mut dyn FnMut(&mut [i16])) {}
