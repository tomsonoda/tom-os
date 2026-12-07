// SPDX-License-Identifier: GPL-2.0-only
//! The sound card: the browser version has no sound yet, so nothing plays here. Sound still reaches the
//! computer the screen is mirrored to (sound.rs, mirror.rs).

pub fn init() -> bool {
    false
}

pub fn name() -> &'static str {
    ""
}

pub fn poll(_mix: &mut dyn FnMut(&mut [i16])) {}
