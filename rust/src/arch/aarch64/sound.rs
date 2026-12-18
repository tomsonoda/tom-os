// SPDX-License-Identifier: GPL-2.0-only
//! The sound card: the phone's speakers (audio/), where the image has
//! what they need from the phone's own firmware; nothing otherwise. Sound
//! also reaches the computer the screen is mirrored to (sound.rs,
//! mirror.rs).

use super::audio;

pub fn init() -> bool {
    audio::present()
}

/// Called when threads can be started.
pub fn start() {
    audio::start();
}

/// The volume set with the phone's buttons, while it is worth showing
/// (just changed): the level and the highest level.
pub fn volume_shown() -> Option<(usize, usize)> {
    let (level, most, changed) = audio::volume();
    (changed != 0 && crate::cpu::time_ms() < changed + 1500).then_some((level, most))
}

/// How full the battery is (percent), and whether it is charging, once
/// the battery's manager (in the audio processor) has said.
pub fn battery() -> Option<(u8, bool)> {
    audio::battery()
}

/// The power drawn from the battery on average with the screen on, and
/// asleep (milliwatts, and how many measures).
pub fn battery_drawn() -> Option<[(u32, u64); 2]> {
    audio::battery_drawn()
}

pub fn name() -> &'static str {
    match audio::state() {
        2 => "the phone's speakers",
        3 => "the phone's speakers (they did not start)",
        _ => "the phone's speakers (starting)",
    }
}

pub fn poll(mix: &mut dyn FnMut(&mut [i16])) {
    audio::poll(mix);
}
