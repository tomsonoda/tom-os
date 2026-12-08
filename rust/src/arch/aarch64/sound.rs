// SPDX-License-Identifier: GPL-2.0-only
//! The sound card: this machine has no sound driver yet (the phone's speakers are
//! behind its audio DSP), so nothing plays here. Sound still reaches the
//! computer the screen is mirrored to (sound.rs, mirror.rs).

pub fn init() -> bool {
    false
}

pub fn name() -> &'static str {
    ""
}

pub fn poll(_mix: &mut dyn FnMut(&mut [i16])) {}
