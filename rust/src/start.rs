// SPDX-License-Identifier: GPL-2.0-only
//! Kernel entry point.

use crate::arch::display;
use crate::rt::{self, ui};
use crate::{console, cpu, home, kprint, mem, net, shell, sound, store, wm};

/// Graphical mode unless gui=0 was passed or no suitable display exists.
fn start_graphics() {
    if mem::arg("gui").is_some_and(|v| v.starts_with('0')) {
        return;
    }
    let number = |s: &str| s.trim().parse::<i32>().unwrap_or(0);
    // a screen that cannot change size (a phone's) is used as it is, with
    // everything drawn large enough for a phone held in the hand
    let native = display::native_size();
    let asked = mem::arg("res").and_then(|r| r.split_once('x').map(|(w, h)| (number(w), number(h))));
    let (w, h) = native.or(asked).unwrap_or((1024, 768));
    let default_scale = native.map_or(0, |(w, _)| (w / 360).max(1));
    let scale = mem::arg("scale").map_or(default_scale, |s| number(&s));
    let mut gui = wm::init(w, h, scale);
    if !gui && (w, h, scale) != (1024, 768, 0) {
        let (min_w, min_h) = crate::arch::display::MIN_SIZE;
        kprint!("[display] {w}x{h} is not possible (at least {min_w}x{min_h} per scale step), using 1024x768\n");
        gui = wm::init(1024, 768, 1);
    }
    if !gui {
        return;
    }
    if mem::arg("layout").is_some_and(|v| v.starts_with('w')) {
        wm::set_layout(wm::LAYOUT_WINDOWS);
    }
    // the shell moves from the VGA text screen into the home screen
    // (its terminal is resized to fit the screen by wm::set_home)
    if console::shell_to_window(80, 30) {
        home::create();
        if let Some(window) = wm::create(b"tom-os", console::SHELL_TTY, 0) {
            wm::set_home(window);
        }
    }
}

/// Starts the kernel; called by the machine's boot code with what the
/// boot loader passed.
pub fn main(boot_arg: usize) -> ! {
    // SAFETY: the boot loader's information, used once, before anything allocates
    unsafe { mem::init(boot_arg) };
    display::early_init();
    display::progress(1, 6);
    console::init();
    display::progress(2, 6);
    cpu::init();
    display::progress(3, 6);
    net::init();
    display::progress(4, 6);
    sound::init();
    display::progress(5, 6);
    start_graphics();

    kprint!("{}\x1b[1mtom-os {}\x1b[0m - an operating system whose apps are written by an LLM\n", ui::HIDE, rt::VERSION);
    let memory = mem::total() >> 20;
    let network = if net::up() {
        "up"
    } else if crate::arch::llm::available() {
        crate::arch::llm::VIA
    } else {
        "not found"
    };
    kprint!("{memory} MiB memory, network {network}. Type /help for commands.\n\n{}", ui::END);
    // a phone has no other place to say how its touch screen's start went:
    // a note on the home screen (which hides the lines above)
    #[cfg(target_arch = "aarch64")]
    if let Some(report) = crate::arch::input::touch_report() {
        kprint!("{}{report}\n{}", ui::NOTE, ui::END);
    }
    if let Some(trouble) = store::init() {
        kprint!("{}{trouble}\n{}", ui::NOTE, ui::END);
    }
    crate::random::init();
    crate::arch::wifi_start();
    crate::arch::sound::start();
    // the first start: which model writes the apps (it then reads the
    // phone's own in, if that one was chosen)
    if shell::llm_unchosen() {
        shell::choose_llm(true);
    } else {
        crate::arch::llm::warm();
    }
    shell::run()
}
