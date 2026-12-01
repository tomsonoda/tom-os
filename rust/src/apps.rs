// SPDX-License-Identifier: GPL-2.0-only
//! Running apps. In text mode an app takes over the console until it exits.
//! In graphics mode each app gets its own thread, terminal and window.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::console::{self, TtyId};
use crate::package::{Facts, Origin, Package};
use crate::rt::{KCell, plain, plain_line};
use crate::sched::{self, ThreadId};
use crate::vault::{self, Access};
use crate::{cpu, fs, kprint, run, wm};

const MAX_APPS: usize = 10;

/// How a run ended, shared between the app's thread and whoever started it.
#[derive(Default)]
struct Outcome {
    done: Cell<bool>,
    failed: Cell<bool>,
    error: RefCell<String>,
}

/// What the app's thread owns.
struct App {
    id: i32,
    name: Vec<u8>,
    code: Vec<u8>, // private copy: the app may rewrite its own file
    tty: TtyId,
    window: wm::Id,
    outcome: Rc<Outcome>,
}

struct Running {
    id: i32,
    label: String,
    thread: ThreadId,
    outcome: Rc<Outcome>,
}

static RUNNING: KCell<Vec<Running>> = KCell::new(Vec::new());
static NEXT_ID: KCell<i32> = KCell::new(1);

pub enum Started {
    /// The app ran and has exited.
    Finished,
    /// The app is running in its own window.
    Running,
}

/// The app that "name", "apps/name/main.lua" or "apps/name.lua" means, and
/// its program.
fn resolve(app: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let name = match vault::whole(app) {
        Some(path) if vault::split(&path).is_some() => {
            vault::split(&path).filter(|s| s.0 == b"apps" && s.2 == b"main.lua")?.1.to_vec()
        }
        _ => app.to_vec(),
    };
    if !vault::valid_name(&name) {
        return None;
    }
    let code = fs::read(&vault::main_of(&name))?;
    Some((name, code))
}

/// Runs an app on the calling thread, with the keyboard.
fn run_app(name: &[u8], code: &[u8]) -> Result<(), String> {
    let path = plain_line(&vault::main_of(name));
    run::lua_run(&path, code, Access::App(name.to_vec()), true, 0).0.map_err(|e| plain(e.as_bytes()))
}

/// What the kernel calls the app where it can be seen.
pub fn label(name: &[u8]) -> String {
    format!("{}{}", plain_line(name), match fs::origin(name) {
        None => "",
        Some(o) if o.changed => " (received, changed)",
        Some(_) => " (received)",
    })
}

/// The app's thread.
fn app_main(app: App) {
    sched::set_window(app.window); // the scheduler keeps the id for the Lua gfx library
    let result = run_app(&app.name, &app.code);
    app.outcome.failed.set(result.is_err());
    if let Err(e) = &result {
        *app.outcome.error.borrow_mut() = e.clone();
    }
    app.outcome.done.set(true);

    if !sched::killed() {
        let graphical = wm::is_canvas(app.window);
        if result.is_err() || !graphical {
            // keep the window so the output or the error can be read
            if graphical {
                wm::set_text(app.window);
            }
            if let Err(e) = &result {
                kprint!("\x1b[0m\n\x1b[1;31m[error]\x1b[0m {e}\n");
            }
            let how = if result.is_err() { "stopped" } else { "finished" };
            kprint!("\x1b[0m\n[{how} - press a key to close this window]");
            console::clear_break();
            console::getc(-1);
        }
    }
    wm::destroy(app.window);
    console::tty_destroy(app.tty);
    RUNNING.with(|r| r.retain(|a| a.id != app.id));
}

fn launch_windowed(name: Vec<u8>, code: Vec<u8>) -> Result<Started, String> {
    if RUNNING.with(|r| r.len()) >= MAX_APPS {
        return Err(String::from("too many apps are running; close one first"));
    }
    let failed = || Err(String::from("could not start the app (out of memory or too many windows)"));
    let Some(tty) = console::tty_create(80, 25) else { return failed() };
    let Some(window) = wm::create(label(&name).as_bytes(), tty, 0) else {
        console::tty_destroy(tty);
        return failed();
    };
    let id = NEXT_ID.with(|n| {
        *n += 1;
        *n - 1
    });
    let outcome = Rc::new(Outcome::default());
    let shown = label(&name);
    let app = App { id, name, code, tty, window, outcome: outcome.clone() };
    let Some(thread) = sched::spawn(Box::new(move || app_main(app)), tty) else {
        wm::destroy(window);
        console::tty_destroy(tty);
        return failed();
    };
    wm::set_owner(window, thread); // closing the window stops the app
    RUNNING.with(|r| r.push(Running { id, label: shown, thread, outcome: outcome.clone() }));

    // Give it a moment so start-up errors can be reported to the caller.
    let until = cpu::time_ms() + 2500;
    while !outcome.done.get() && cpu::time_ms() < until {
        sched::idle();
    }
    if !outcome.done.get() {
        Ok(Started::Running)
    } else if outcome.failed.get() {
        Err(outcome.error.borrow().clone())
    } else {
        Ok(Started::Finished)
    }
}

/// Starts an app by name or path.
pub fn launch(name: &[u8]) -> Result<Started, String> {
    let Some((name, code)) = resolve(name) else {
        return Err(format!("no such app: {}", plain_line(name)));
    };
    if wm::active() {
        return launch_windowed(name, code);
    }
    let result = run_app(&name, &code);
    console::write(b"\x1b[0m\n");
    result.map(|()| Started::Finished)
}

/// Prints the running apps.
pub fn list() {
    let lines: Vec<String> = RUNNING.with(|r| {
        r.iter()
            .map(|a| format!("  {:2}  {}{}\n", a.id, a.label, if a.outcome.done.get() { "  (finished)" } else { "" }))
            .collect()
    });
    if lines.is_empty() {
        console::write(b"  (no apps are running)\n");
    }
    for line in lines {
        console::write(line.as_bytes());
    }
}

/// Asks an app to stop; false if there is no app with this id.
pub fn kill(id: i32) -> bool {
    let thread = RUNNING.with(|r| r.iter().find(|a| a.id == id).map(|a| a.thread));
    if let Some(t) = thread {
        sched::kill(t);
    }
    thread.is_some()
}

/// Which app a name or path means.
pub fn named(app: &[u8]) -> Option<Vec<u8>> {
    resolve(app).map(|(name, _)| name)
}

// ------------------------------------------------------------- passing on

/// Makes a package of an app; returns the package's path.
pub fn pack(app: &[u8], author: &[u8]) -> Result<String, String> {
    let name = named(app).ok_or("no such app")?;
    let prefix = [b"apps/", &name[..], b"/"].concat();
    let mut files = Vec::new();
    for (path, _) in fs::list() {
        if let Some(rest) = path.strip_prefix(&prefix[..]) {
            files.push((rest.to_vec(), fs::read(&path).ok_or("not enough memory")?));
        }
    }
    let path = format!("share/{}.tomapp", plain_line(&name));
    let p = match fs::origin(&name) {
        Some(o) if !o.facts.share() => return Err(String::from("its author does not want it passed on")),
        // passed on as it came
        Some(o) if !o.changed => {
            let p = Package { facts: o.facts, files, seals: o.seals };
            if p.digest() != o.digest {
                return Err(String::from("it is not what came any more"));
            }
            p
        }
        // somebody else's, changed: a new app that says what it is made from
        Some(o) => {
            let mut facts = Facts::new(&name, &name, author);
            let from: String = o.digest.iter().map(|b| format!("{b:02x}")).collect();
            facts.set(b"from", from.as_bytes());
            facts.set(b"from-author", o.author().as_bytes());
            Package { facts, files, seals: Vec::new() }
        }
        None => Package { facts: Facts::new(&name, &name, author), files, seals: Vec::new() },
    };
    if !fs::write(path.as_bytes(), &p.pack()?) {
        return Err(String::from("there is no room for it"));
    }
    Ok(path)
}

pub fn open_package(path: &[u8]) -> Result<Package, String> {
    let file = vault::whole(path).and_then(|p| fs::read(&p)).ok_or("no such file")?;
    read_package(&file)
}

pub fn read_package(file: &[u8]) -> Result<Package, String> {
    Package::unpack(file).map_err(String::from)
}

/// Adds an app somebody made, under its name or, if that is taken (also
/// by what an app of that name has kept), a similar one. Returns the name.
pub fn install(p: &Package) -> Result<Vec<u8>, String> {
    let taken = |name: &[u8]| {
        let data = [b"data/", name, b"/"].concat();
        fs::has_app(name) || fs::list().iter().any(|(f, _)| f.starts_with(&data))
    };
    let wanted = p.facts.get(b"name");
    let numbered = |i: u32| {
        let suffix = format!("-{i}").into_bytes();
        let keep = wanted.len().min(vault::NAME_MAX - suffix.len());
        [&wanted[..keep], &suffix].concat()
    };
    let name = core::iter::once(wanted.to_vec()).chain((2..1000).map(numbered)).find(|n| !taken(n)).ok_or("the name is taken")?;
    // (marked before there is anything to run)
    fs::set_origin(&name, Origin::of(p));
    for (path, data) in &p.files {
        if !fs::write(&[b"apps/", &name[..], b"/", path].concat(), data) {
            for (path, _) in &p.files {
                fs::delete(&[b"apps/", &name[..], b"/", path].concat());
            }
            fs::forget_origin(&name);
            return Err(String::from("there is no room for it"));
        }
    }
    // (writing the files has marked it as changed)
    fs::set_origin(&name, Origin::of(p));
    Ok(name)
}
