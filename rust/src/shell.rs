// SPDX-License-Identifier: GPL-2.0-only
//! The top-level prompt: slash commands are handled locally, everything
//! else goes to the agent.


use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};

use crate::apps::{self, Started};
use crate::rt::{self, console, lossy, plain, plain_line, ui};
use crate::vault::{self, Access};
use crate::{agent, cpu, fs, home, kprint, mem, net, package, run, share, sound, store, wm};

const HELP: &str = "Type what you want in plain language; the agent answers or builds an app for it.
Commands:
  /apps          list apps: where each came from, and what it takes
  /delete <name> remove an app with what it has kept (asks first); also
                 /delete old/<name>, /delete share
  /files         list every file (an app is apps/<name>/main.lua)
  /run <name>    start an app (Ctrl-C, or the stop key on a phone, stops it)
  /ps, /kill <id>  list and stop running apps (graphical mode)
  /display <w>x<h> [scale]  change the screen size (graphical mode)
  /layout full|windows      one app at a time, or overlapping windows
Editing: arrows or Ctrl-B/F move, Home/End or Ctrl-A/E jump, Ctrl-K/U/W cut,
  up/down recall earlier lines.
Japanese input: Option/Alt+Space switches romaji -> kana (あ) on and off.
  Space: convert to kanji (again: another candidate), Enter: accept,
  Ctrl+K: katakana, Backspace/Esc: undo. Lines starting with / stay in letters.
  /cat <path>    show a file
  /rm <path>     delete a file
  /lua <code>    run one line of Lua
  /pack <name> [author]  make one file of an app, to pass on (in a browser
                 you can save or share it)
  /install <path>  add an app from such a file (asks first); in a browser,
                 /install alone lets you choose a file
  /send <name> [author]  offer an app to people on the same Wi-Fi
  /receive       fetch an app somebody there offers (asks before adding it)
  /key           the code of this device's key, with which apps made here are
                 signed when they are passed on
  /clear         forget the conversation (and work that stopped)
  /work          the work that stopped, kept to go on with: type continue
  /info          memory, network and LLM settings
  /wifi [name]   list Wi-Fi networks, or join one (Nothing Phone 3a);
                 /wifi forget  leaves it and forgets its key
  /apikey        whether a key for an LLM service is kept;  /apikey new  takes
                 one from a computer this machine is connected to (python3
                 tools/give_key.py there);  /apikey forget  removes it
  /mirror <ip>   show this screen, and taps, on a computer in the same
                 network (python3 tools/mirror_view.py there); /mirror off
  /llm           choose which model writes the apps: the phone's own, Claude
                 directly, or a server in the network (asked at the first start)
  /set llm <ip:port> | model <name> | path <url path>
                 change which LLM server and model are used
  /set llm anthropic, /set key <sk-ant-...>
                 call Claude directly over TLS, with this API key
                 (kept on this device, unencrypted); /set key off
  /reboot, /halt
";

fn graphical() -> bool {
    wm::active()
}

fn full_screen() -> bool {
    wm::layout() == wm::LAYOUT_FULL
}

/// The number a text starts with (0 if none), like C's atoi.
fn number(s: &str) -> i32 {
    let digits = s.trim_start().bytes().take_while(u8::is_ascii_digit).count();
    s.trim_start()[..digits].parse().unwrap_or(0)
}

fn error(text: &str) {
    kprint!("{}[error] {text}\n{}", ui::ERROR, ui::END);
}

fn cmd_info() {
    kprint!("tom-os {}\n", rt::VERSION);
    let (used, total) = (mem::used(), mem::total());
    kprint!("memory : {} KiB used of {} MiB\n", used / 1024, total >> 20);
    let cards = net::cards();
    if cards.is_empty() {
        kprint!("network: no device\n");
    }
    for (what, [a, b, c, d, e, f], ip) in cards {
        let [i, j, k, l] = ip.to_be_bytes();
        kprint!("network: {what} {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}, ip {i}.{j}.{k}.{l}\n");
    }
    kprint!("storage: {}\n", store::describe());
    kprint!("random : {}\n", crate::random::describe());
    if graphical() {
        let (w, h, scale) = wm::display();
        let layout = if full_screen() { "full screen" } else { "windows" };
        let pointer = if crate::arch::input::pointer_absolute() { "absolute" } else { "relative" };
        kprint!("display: graphical ({layout}), {w}x{h}, scale {scale}, {pointer} pointer\n");
    } else {
        kprint!("display: text\n");
    }
    let sound = match (sound::card(), sound::available()) {
        (Some(card), true) => String::from(card),
        (None, true) => String::from("no sound card here; played where the screen is mirrored"),
        (None, false) if cfg!(target_arch = "x86_64") => String::from("no sound card (start QEMU with -device AC97)"),
        _ => String::from("no sound driver for this machine yet; /mirror plays it on the computer"),
    };
    kprint!("sound  : {sound}{}\n", if sound::card().is_some() && sound::available() && crate::mirror::on() { ", and where the screen is mirrored" } else { "" });
    if let Some((percent, charging)) = crate::arch::sound::battery() {
        kprint!("battery: {percent}%{}\n", if charging { ", charging" } else { "" });
        // (measured every 10 seconds while not charging)
        if let Some([on, off]) = crate::arch::sound::battery_drawn() {
            let shown = |(mw, n): (u32, u64)| if n == 0 { String::from("not measured yet") } else { format!("{mw} mW (over {} s)", n * 10) };
            kprint!("power drawn: screen on {}, screen off {}\n", shown(on), shown(off));
        }
    }
    let get = |key| lossy(&agent::setting(key));
    if agent::direct() {
        kprint!(
            "llm    : https://{}/v1/messages  model={}  key={}\n         TLS 1.3, X25519MLKEM768, ChaCha20-Poly1305, RSA certificates\n",
            crate::claude::HOST,
            lossy(&agent::model()),
            agent::key_shown()
        );
    } else {
        kprint!("llm    : http://{}{}  model={}\n", get("llm"), get("path"), get("model"));
    }
}

fn cmd_display(arg: &str) {
    if !graphical() {
        console(b"/display only works in graphical mode\n");
        return;
    }
    let (mut w, mut h, mut scale) = (0, 0, 0);
    if let Some((left, right)) = arg.split_once('x') {
        w = number(left);
        h = number(right);
        if let Some((_, s)) = right.split_once(' ') {
            scale = number(s);
        }
    }
    if w == 0 || h == 0 {
        let (w, h, scale) = wm::display();
        kprint!(
            "display: {w}x{h}, scale {scale}\n\
             usage: /display <width>x<height> [scale]\n  \
             e.g. /display 1920x1080      more room\n       \
             /display 2048x1536 2    the same layout, twice as big\n       \
             /display 1024x768       the default\n"
        );
        return;
    }
    if let Err(e) = wm::set_display(w, h, scale) {
        kprint!("[error] {e}\n");
    } else {
        let (w, h, scale) = wm::display();
        kprint!("display: {w}x{h}, scale {scale}\n");
    }
}

fn cmd_layout(arg: &str) {
    if !graphical() {
        console(b"/layout only works in graphical mode\n");
        return;
    }
    match arg {
        "full" => wm::set_layout(wm::LAYOUT_FULL),
        "windows" => wm::set_layout(wm::LAYOUT_WINDOWS),
        _ => kprint!(
            "layout: {}\n\
             usage: /layout full      one app fills the screen (switch by dragging the bottom bar)\n       \
             /layout windows   overlapping windows\n",
            if full_screen() { "full" } else { "windows" }
        ),
    }
}

/// Asks before adding an app somebody else made: from a file in share/, or
/// one from outside (if no path is given, and the machine has a way).
fn install(path: &[u8]) {
    let opened = if path.is_empty() {
        match crate::arch::pick_file(package::MAX) {
            None => return console(b"usage: /install <path>, such as share/name.tomapp\n"),
            Some(None) => return console(b"not added\n"),
            Some(Some(file)) => apps::read_package(&file),
        }
    } else {
        apps::open_package(path)
    };
    match opened {
        Ok(p) => add(&p),
        Err(e) => error(&e),
    }
}

/// Fetches an app somebody on the same network offers, and asks.
fn receive(address: &str) {
    match share::receive(address).and_then(|(file, code)| Ok((apps::read_package(&file)?, code))) {
        Ok((p, code)) => {
            kprint!("code: {code}\nThe sender's screen must show the same code; if it does not, it is another app.\n");
            add(&p);
        }
        Err(e) => error(&e),
    }
}

/// Says with which key a package that was just made is signed.
fn signed_how(path: &str) {
    match apps::open_package(path.as_bytes()).map(|p| p.signer()) {
        Ok(package::Signer::Key(k)) if apps::own_public() == Some(k) => kprint!("signed with this device's key: {}\n", package::key_code(&k)),
        Ok(package::Signer::Key(k)) => kprint!("signed, by its author, with key {}\n", package::key_code(&k)),
        Ok(package::Signer::Old(k)) => kprint!("signed, by its author, with an old Ed25519 key {}\n", package::key_code(&k)),
        Ok(_) => match apps::own_key() {
            Err(e) => kprint!("not signed: {e}\n"),
            Ok(_) => kprint!("not signed\n"),
        },
        Err(e) => error(&e),
    }
}

/// Shows what a package says about itself, and adds it if the user agrees.
fn add(p: &package::Package) {
    let size = p.files.iter().map(|f| f.1.len()).sum::<usize>();
    let author = match p.facts.get(b"author") {
        b"" => String::from("not given"),
        a => plain_line(a),
    };
    let signer = p.signer();
    let signed = match signer {
        package::Signer::Wrong => return error("its signature is not right: it was changed after it was signed; not added"),
        package::Signer::None => String::from("not signed"),
        package::Signer::Key(k) if apps::own_public() == Some(k) => format!("signed with this device's key ({})", package::key_code(&k)),
        package::Signer::Key(k) | package::Signer::Old(k) => {
            let known = apps::signed_by(signer);
            let names: Vec<String> = known.iter().map(|n| plain_line(n)).collect();
            format!(
                "signed with {}key {}{}",
                if matches!(signer, package::Signer::Old(_)) {
                    "an old Ed25519 key (a quantum computer could forge it), "
                } else {
                    ""
                },
                package::key_code(&k),
                if names.is_empty() { String::from(" (no app here has this key yet)") } else { format!(" (the key of: {})", names.join(", ")) }
            )
        }
    };
    kprint!(
        "app: {} ({}), version {}\nauthor, as the sender wrote it (not checked): {author}\n{signed}\n{} files, {size} bytes{}\n",
        plain_line(p.facts.get(b"name")),
        plain_line(p.facts.get(b"title")),
        plain_line(p.facts.get(b"version")),
        p.files.len(),
        if p.facts.share() { "" } else { "; not to be passed on" }
    );
    if let Some((name, had)) = apps::updates(p) {
        let (new, old) = (p.version(), had.version());
        if p.digest() == had.digest && !had.changed {
            kprint!("You have it already: {}. It can be added as another app.\n", plain_line(&name));
        } else if new > old {
            kprint!("It is a newer version of {} (you have version {old}), from the same key. It replaces the program; what the app has kept stays.\n", plain_line(&name));
            if !console_yes("update it? (y/n) ") {
                return console(b"not updated\n");
            }
            return match apps::update(&name, p) {
                Ok(()) => kprint!("updated; start it with /run {}\n", plain_line(&name)),
                Err(e) => error(&e),
            };
        } else {
            kprint!("You have version {old} of it from the same key; this one is not newer. It can be added as another app.\n");
        }
    }
    if !console_yes("add it? (y/n) ") {
        return console(b"not added\n");
    }
    match apps::install(p) {
        Ok(name) => kprint!("added; start it with /run {}\n", plain_line(&name)),
        Err(e) => error(&e),
    }
}

/// Asks the user; anything but y means no. What was typed before the
/// question is not an answer to it.
pub fn console_yes(question: &str) -> bool {
    crate::console::forget_typed();
    kprint!("{question}");
    let answer = crate::console::readline(8, false);
    answer.is_some_and(|a| matches!(a.trim_ascii(), b"y" | b"Y" | b"yes"))
}

// ------------------------------------------------------ choosing the model

/// Should the user be asked which model to use, at the first prompt?
/// Yes when none was chosen before (and kept) and none was given at boot.
/// (A browser's page asks by itself, on the first visit.)
pub fn llm_unchosen() -> bool {
    !cfg!(target_arch = "wasm32") && store::setting("llm").is_none() && mem::arg("llm").is_none_or(|v| v.is_empty())
}

/// Asks for one line, beginning with `start`; None if it was stopped.
fn ask_line(question: &str, start: &str) -> Option<String> {
    crate::console::forget_typed();
    kprint!("{question}");
    let line = crate::console::readline_from(127, false, start.as_bytes(), b"");
    line.map(|l| lossy(&l).trim().into())
}

/// Sets and keeps one LLM setting; false (and says so) if it is not acceptable.
fn keep_setting(key: &str, value: &str) -> bool {
    if !agent::set(key, value.as_bytes()) {
        kprint!("not acceptable for {key}: '{value}'\n");
        return false;
    }
    store::set(key, Some(value.as_bytes()));
    true
}

/// Asks for the address of a server in the same network until one is
/// acceptable; false if the user stopped.
fn ask_server(question: &str, start: &str) -> bool {
    loop {
        let Some(address) = ask_line(question, start) else { return false };
        if keep_setting("llm", &address) {
            return true;
        }
        kprint!("(an IP address and a port, such as 192.168.1.20:8080)\n");
    }
}

/// The choices of the model are on the screen: a line "1", "2" or "3" at
/// the prompt answers them. At the first start nothing but commands (such
/// as /wifi, which 2 and 3 may need first) is taken until then.
static CHOOSING: AtomicU8 = AtomicU8::new(0);
const SHOWN: u8 = 1;
const FIRST: u8 = 2;

/// Shows which models can write the apps; the answer is a line typed at
/// the prompt. `first`: at the start; otherwise from /llm.
pub fn choose_llm(first: bool) {
    if cfg!(target_arch = "wasm32") {
        return console(b"In a browser the page chooses the model: the gear at the top right.\n");
    }
    // (the model is not part of tom-os: it is downloaded on a computer and
    // written to the phone first, once)
    let here = if crate::arch::llm::available() {
        "its model is on this phone"
    } else if cfg!(target_arch = "aarch64") {
        "its model is not on this phone yet"
    } else {
        "only on a phone that has its model"
    };
    let how = if first {
        "Type 1, 2 or 3. 2 and 3 need a network first: /wifi lists the Wi-Fi networks, /wifi <name> joins one (or the USB cable)."
    } else {
        "Type 1, 2 or 3 (anything else: no change)."
    };
    kprint!(
        "\x1b[1mWhich model should write the apps?\x1b[0m\n  \
         1  Qwen4-35B-A3B, run on this phone itself ({here}). Its model (about 20 GB) is first downloaded on a computer \
         and written to the phone with a cable (docs/phone-llm.md); after that it needs no network or account. 4 to 5 tokens a second\n  \
         2  Claude, by the Anthropic API directly (over TLS; needs the Internet, Wi-Fi on a phone, and an API key)\n  \
         3  An LLM server in the same network (llama.cpp, Ollama, LM Studio, or tools/claude_gateway.py)\n\
         {how}\n"
    );
    CHOOSING.store(if first { FIRST } else { SHOWN }, Ordering::Relaxed);
}

/// A line typed at the prompt while the choices are shown: true if it was
/// taken here (an answer, or a request that has to wait for one).
fn choice_line(line: &[u8]) -> bool {
    let state = CHOOSING.load(Ordering::Relaxed);
    if state == 0 {
        return false;
    }
    match line.trim_ascii() {
        &[n @ b'1'..=b'3'] => {
            home::add_user_line(line);
            if choose(n - b'0') {
                CHOOSING.store(0, Ordering::Relaxed);
            }
            true
        }
        // commands go on as always (/wifi first, for instance)
        [b'/', ..] => false,
        _ if state == FIRST => {
            home::add_user_line(line);
            kprint!("First choose which model writes the apps: type 1, 2 or 3 (/llm shows them again).\n");
            true
        }
        _ => {
            CHOOSING.store(0, Ordering::Relaxed);
            false
        }
    }
}

/// Takes choice `n` and keeps it; false if it could not be taken (the
/// choices stay open).
fn choose(n: u8) -> bool {
    if n == 1 && !crate::arch::llm::available() {
        kprint!(
            "Its model is not on this {}: it is downloaded on a computer and written to the phone first \
             (docs/phone-llm.md). Choose 2 or 3 meanwhile.\n",
            if cfg!(target_arch = "aarch64") { "phone" } else { "machine" }
        );
        return false;
    }
    if n != 1 && !crate::net::up() {
        kprint!(
            "There is no network yet: /wifi lists the Wi-Fi networks, /wifi <name> joins one (or connect the USB cable). \
             Then type {n} again.\n"
        );
        return false;
    }
    let current = agent::setting("llm");
    // what a server in the network is offered as at first: the one used now
    let server = if current == b"phone" || agent::direct() { String::from("10.0.2.2:8080") } else { lossy(&current) };
    match n {
        1 => {
            if !keep_setting("llm", "phone") {
                return false;
            }
            kprint!("The model on this phone writes the apps. It is read in now (a few minutes the first time).\n");
        }
        2 => {
            if crate::apikey::kept().is_none() {
                kprint!(
                    "No Anthropic API key is kept here (console.anthropic.com makes one).\n\
                     Type it, or leave the line empty to take it from a computer connected to this machine\n\
                     (python3 tools/give_key.py there; nothing to type here).\n"
                );
                let Some(key) = ask_line("API key (sk-ant-...): ", "") else { return false };
                if key.is_empty() {
                    crate::apikey::command("new");
                } else if !crate::apikey::keep(key.as_bytes()) {
                    kprint!("That is not an API key. /set key sk-ant-... or /apikey new gives one later.\n");
                }
            }
            // ("default": Claude Opus 5.5)
            if !keep_setting("llm", "anthropic") || !keep_setting("model", "default") {
                return false;
            }
            if crate::apikey::kept().is_none() {
                kprint!("Still no key: /apikey new (from a computer) or /set key sk-ant-... before asking.\n");
            }
        }
        _ => {
            kprint!(
                "The server must answer chat completions with tools (POST /v1/chat/completions).\n\
                 Usual ports: llama.cpp 8080, Ollama 11434, LM Studio 1234; with the USB cable the computer is 10.0.2.2.\n\
                 Claude through a computer: python3 tools/claude_gateway.py --bind 0.0.0.0 there (port 8080; the key stays there).\n"
            );
            if !ask_server("The server's address and port: ", &server) {
                return false;
            }
            let model = lossy(&agent::setting("model"));
            kprint!(
                "The model's name, as the server lists it (GET /v1/models):\n  \
                 LM Studio: the model's API identifier (Developer tab), such as qwen/qwen3.8-27b\n  \
                 Ollama: a name that `ollama list` shows, such as qwen3:30b\n  \
                 llama.cpp: any name (it answers with the model it was started with)\n"
            );
            let Some(model) = ask_line("Model name: ", &model) else { return false };
            let model = if model.is_empty() { String::from("default") } else { model };
            if !keep_setting("model", &model) || !keep_setting("path", "/v1/chat/completions") {
                return false;
            }
        }
    }
    let get = |key| lossy(&agent::setting(key));
    kprint!("llm = {}, model = {}  (/llm changes it)\n", get("llm"), get("model"));
    if !store::kept() {
        kprint!("Nothing is kept on this machine: after a restart you will be asked again.\n");
    }
    crate::arch::llm::warm();
    true
}

fn command(line: &[u8]) {
    let line = lossy(line);
    let (name, arg) = match line.split_once(' ') {
        Some((name, arg)) => (name, arg.trim_start_matches(' ')),
        None => (line.as_str(), ""),
    };
    match name {
        "/help" | "/?" => console(HELP.as_bytes()),
        "/apps" => console(apps::overview().as_bytes()),
        "/delete" => {
            let what = arg.trim().trim_end_matches('/').as_bytes();
            match apps::to_delete(what) {
                Err(e) => error(&e),
                Ok((files, lines)) => {
                    kprint!("This removes, and it cannot be undone:\n");
                    for l in &lines {
                        kprint!("  {l}\n");
                    }
                    if console_yes("delete it? (y/n) ") {
                        apps::delete(what, &files);
                        kprint!("deleted\n");
                    } else {
                        console(b"nothing was deleted\n");
                    }
                }
            }
        }
        "/files" | "/ls" => {
            let files = fs::list();
            for (name, len) in &files {
                let of = match vault::split(name) {
                    Some((b"apps", app, _)) if fs::received(app) => "  (received)",
                    None if name.starts_with(b"apps/") => "  (old kind: cannot be run; copy it to apps/<name>/main.lua)",
                    _ => "",
                };
                kprint!("  {:<40} {len} bytes{of}\n", plain_line(name));
            }
            if files.is_empty() {
                console(b"  (no files yet - ask the agent to make an app)\n");
            }
        }
        "/run" if arg.is_empty() => console(b"usage: /run <name>\n"),
        "/run" => match apps::launch(arg.as_bytes()) {
            Err(e) => error(&e),
            Ok(Started::Running) if full_screen() => {
                kprint!("{arg} is running full screen (drag the bottom bar to switch apps)\n")
            }
            Ok(Started::Running) => kprint!("{arg} is running in its own window\n"),
            Ok(Started::Finished) => {}
        },
        "/display" => cmd_display(arg),
        "/layout" => cmd_layout(arg),
        "/ps" => apps::list(),
        "/kill" => {
            if !apps::kill(number(arg)) {
                console(b"usage: /kill <id>   (ids are shown by /ps)\n");
            }
        }
        "/cat" => match fs::read_as(&Access::User, arg.as_bytes()) {
            None => kprint!("no such file: {arg}\n"),
            Some(data) => {
                console(plain(&data).as_bytes());
                if data.last().is_some_and(|&b| b != b'\n') {
                    console(b"\n");
                }
            }
        },
        "/rm" => {
            if fs::delete_as(&Access::User, arg.as_bytes()) {
                kprint!("deleted {arg}\n");
            } else {
                kprint!("no such file: {arg}\n");
            }
        }
        "/lua" => {
            if let Err(e) = run::lua_run("lua", arg.as_bytes(), Access::User, true, 0).0 {
                error(&plain(e.as_bytes()));
            }
        }
        "/pack" => {
            let (app, author) = arg.split_once(' ').unwrap_or((arg, ""));
            match apps::pack(app.as_bytes(), author.trim().as_bytes()) {
                Ok(path) => {
                    kprint!("made {path} (the program only, not what the app has kept)\n");
                    signed_how(&path);
                    let name = path.rsplit('/').next().unwrap_or("app.tomapp");
                    if let Some(data) = fs::read(path.as_bytes()) {
                        crate::arch::offer_file(name, &data);
                    }
                }
                Err(e) => error(&e),
            }
        }
        "/install" => install(arg.as_bytes()),
        "/key" => match apps::own_key() {
            Ok(key) => kprint!(
                "this device's key: {}\nApps made here are signed with it (ML-DSA-87 and Ed25519). A friend who has an app of yours can see \
                 whether a new one comes from the same key.{}\n",
                package::key_code(&key.id()),
                if store::kept() { "" } else { "\nNothing is kept on this machine: after a restart it has another key." }
            ),
            Err(e) => error(&e),
        },
        "/send" => {
            let (app, author) = arg.split_once(' ').unwrap_or((arg, ""));
            let author = author.trim().as_bytes();
            let sent = apps::pack(app.as_bytes(), author).and_then(|path| {
                signed_how(&path);
                share::send(&path, app.as_bytes(), author)
            });
            if let Err(e) = sent {
                error(&e);
            }
        }
        "/receive" => receive(arg.trim()),
        "/work" => console(agent::describe_work().as_bytes()),
        "/clear" => {
            agent::reset();
            console(b"conversation cleared\n");
        }
        "/set" => match arg.split_once(' ').map(|(key, value)| (key, value.trim())) {
            // (the same key /apikey keeps; typing it is for a computer's keyboard)
            Some(("key", "off")) => crate::apikey::forget(),
            Some(("key", value)) => {
                if crate::apikey::keep(value.as_bytes()) {
                    let saved = if store::kept() { " (kept on this device, unencrypted)" } else { "" };
                    kprint!("key = {}{saved}\n", agent::key_shown());
                } else {
                    console(b"not an API key (one line, 16 to 512 letters, digits and signs)\n");
                }
            }
            Some((key, value)) if agent::set(key, value.as_bytes()) => {
                store::set(key, Some(value.as_bytes()));
                kprint!("{key} = {}\n", lossy(&agent::setting(key)));
                if key == "llm" && agent::direct() {
                    kprint!(
                        "calling Claude directly (https://{}, ML-KEM + X25519, RSA certificates); key: {}\n",
                        crate::claude::HOST,
                        agent::key_shown()
                    );
                }
            }
            Some(("llm", value)) => kprint!("not an address: '{value}' (expected IP:port, such as 192.168.1.10:8080, or anthropic)\n"),
            _ => console(b"usage: /set llm <ip:port> | /set llm anthropic | /set key <sk-ant-...> | /set model <name> | /set path <url path>\n"),
        },
        "/info" => cmd_info(),
        "/llm" => choose_llm(false),
        // (for tests: fingers on the screen at "x,y x,y ...", in pixels;
        // the first is the one the pointer follows; none lifts them all)
        "/touch" => {
            let at = |p: &str| p.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
            let all: Vec<(u8, i32, i32, bool)> = arg.split_whitespace().filter_map(at).enumerate().map(|(n, (x, y))| (n as u8, x, y, n == 0)).collect();
            crate::wm::fingers_at(&all);
        }
        // (for tests: what the power button of a phone does)
        "/screen" => crate::wm::screen_button(),
        "/wifi" => crate::arch::wifi(arg),
        "/apikey" => crate::apikey::command(arg),
        "/mirror" => crate::mirror::command(arg),
        "/halt" => {
            console(b"powering off\n");
            store::flush();
            cpu::poweroff();
        }
        "/reboot" => {
            store::flush();
            cpu::reboot()
        }
        _ => kprint!("unknown command {name} (try /help)\n"),
    }
}

/// The shell's main loop; never returns.
pub fn run() -> ! {
    loop {
        kprint!("{}\x1b[1;32mtom-os>\x1b[0m ", ui::HIDE);
        let line = crate::console::readline(4095, true);
        console(ui::END.as_bytes());
        let Some(line) = line.filter(|l| !l.is_empty()) else { continue };
        let line = line.as_slice();
        if choice_line(line) {
            continue;
        }
        home::add_user_line(line);
        if line[0] == b'/' {
            command(line);
        } else {
            agent::turn(line);
        }
    }
}

