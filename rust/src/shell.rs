// SPDX-License-Identifier: GPL-2.0-only
//! The top-level prompt: slash commands are handled locally, everything
//! else goes to the agent.


use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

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
  /clear         forget the conversation
  /info          memory, network and LLM settings
  /wifi [name]   list Wi-Fi networks, or join one (Nothing Phone 3a);
                 /wifi forget  leaves it and forgets its key
  /mirror <ip>   show this screen, and taps, on a computer in the same
                 network (python3 tools/mirror_view.py there); /mirror off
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
    let sound = if sound::available() {
        "AC'97, 48 kHz stereo"
    } else {
        "no sound card (start QEMU with -device AC97)"
    };
    kprint!("sound  : {sound}\n");
    let get = |key| lossy(&agent::setting(key));
    if agent::direct() {
        kprint!(
            "llm    : https://{}/v1/messages  model={}  key={}\n         TLS 1.3, X25519MLKEM768, ChaCha20-Poly1305, RSA certificates\n",
            crate::claude::HOST,
            get("model"),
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
        "/clear" => {
            agent::reset();
            console(b"conversation cleared\n");
        }
        "/set" => match arg.split_once(' ').map(|(key, value)| (key, value.trim())) {
            Some(("key", "off")) => {
                agent::set("key", b"");
                match store::erase("key") {
                    Ok(()) => console(b"API key removed\n"),
                    Err(e) => kprint!("API key removed; the stored copy could not be overwritten: {e}\n"),
                }
            }
            Some((key, value)) if agent::set(key, value.as_bytes()) => {
                store::set(key, Some(value.as_bytes()));
                if key == "key" {
                    let saved = if store::kept() { " (saved on this device, unencrypted)" } else { "" };
                    kprint!("key = {}{saved}\n", agent::key_shown());
                } else {
                    kprint!("{key} = {}\n", lossy(&agent::setting(key)));
                }
                if key == "llm" && agent::direct() {
                    kprint!(
                        "calling Claude directly (https://{}, ML-KEM + X25519, RSA certificates); key: {}\n",
                        crate::claude::HOST,
                        agent::key_shown()
                    );
                }
            }
            Some(("llm", value)) => kprint!("not an address: '{value}' (expected IP:port, such as 192.168.1.10:8080, or anthropic)\n"),
            Some(("key", _)) => console(b"not an API key (it starts with sk-ant-)\n"),
            _ => console(b"usage: /set llm <ip:port> | /set llm anthropic | /set key <sk-ant-...> | /set model <name> | /set path <url path>\n"),
        },
        "/info" => cmd_info(),
        "/wifi" => crate::arch::wifi(arg),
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
        home::add_user_line(line);
        if line[0] == b'/' {
            command(line);
        } else {
            agent::turn(line);
        }
    }
}

