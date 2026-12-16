// SPDX-License-Identifier: GPL-2.0-only
//! Reaching the LLM by other means than the kernel's own network stack:
//! not on this machine.

use alloc::string::String;
use alloc::vec::Vec;

/// Whether requests are answered by a model on this machine itself.
pub fn here() -> bool {
    false
}

/// True if `post` can be used even without a network card.
pub fn available() -> bool {
    false
}

/// How the agent's requests get out, for the start-up line.
pub const VIA: &str = "";

/// What the model is doing right now, for the line shown while waiting
/// (empty: nothing to tell).
/// (Nothing to read in ahead here.)
pub fn warm() {}

/// How many tokens a request is for the model on this machine, and how
/// many it can remember; None where there is no such model.
pub fn room(_request: &[u8]) -> Option<(usize, usize)> {
    None
}

pub fn status() -> String {
    String::new()
}

/// Whether this machine has only a touch screen, no keyboard (a game
/// that reads keys cannot be played on it).
pub fn touch_only() -> bool {
    false
}

/// What the model should know about this machine, added to the agent's
/// instructions.
pub fn about() -> &'static str {
    ""
}

/// Sends a chat request; None if this machine has no such channel.
pub fn post(_request: &[u8], _timeout_ms: u64, _wait: &dyn Fn()) -> Option<Result<(i32, Vec<u8>), String>> {
    None
}
