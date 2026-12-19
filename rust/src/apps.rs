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
use crate::package::AppKey;
use crate::package::{Facts, Origin, Package, Signer};
use crate::rt::{KCell, plain, plain_line};
use crate::sched::{self, ThreadId};
use crate::vault::{self, Access};
use crate::{cpu, fs, kprint, random, run, store, wm};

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
    name: Vec<u8>,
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

/// An app's folder ("apps/name", "apps/name/", "./apps/name") as the app's
/// name; anything else as it is. The LLM often gives the folder.
fn folder_name(app: &[u8]) -> &[u8] {
    let path = app.strip_prefix(b"./").or_else(|| app.strip_prefix(b"/")).unwrap_or(app);
    let path = path.strip_suffix(b"/").unwrap_or(path);
    match path.strip_prefix(b"apps/") {
        Some(name) if vault::valid_name(name) => name,
        _ => app,
    }
}

/// The app that "name", "apps/name", "apps/name/main.lua" or
/// "apps/name.lua" means, and its program.
fn resolve(app: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let app = folder_name(app);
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

/// Tries a graphical app out of sight before it is started (see
/// `run::rehearse`): the error it stopped with, if it did.
pub fn rehearse(app: &[u8]) -> Option<String> {
    let (name, code) = resolve(app)?;
    if !wm::active() || !code.windows(4).any(|w| w == b"gfx.") {
        return None;
    }
    let path = plain_line(&vault::main_of(&name));
    run::rehearse(&path, &code, Access::App(name.to_vec()), wm::canvas_limit()).err().map(|e| plain(e.as_bytes()))
}

/// The shape of the screen an app was made for, in its folder (`screen`:
/// "landscape" or "portrait"), so that a game made on a computer is played
/// with the phone held sideways, and one made on a phone keeps its shape on
/// a wide screen. Written when its program is first written here; it goes
/// with the app when it is passed on.
pub fn note_screen(main: &[u8]) {
    let Some((_, name, _)) = vault::split(main) else { return };
    let marker = vault::join(&[b"apps", name, b"screen"]);
    if !wm::active() || fs::read(&marker).is_some() {
        return;
    }
    let (w, h) = wm::canvas_limit();
    fs::write(&marker, if w > h { b"landscape" } else { b"portrait" });
}

/// The shape an app was made for (see `note_screen`): Some(true) wide,
/// Some(false) tall, None not known.
pub fn made_for(name: &[u8]) -> Option<bool> {
    match fs::read(&vault::join(&[b"apps", name, b"screen"]))?.trim_ascii() {
        b"landscape" => Some(true),
        b"portrait" => Some(false),
        _ => None,
    }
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
    let app = App { id, name: name.clone(), code, tty, window, outcome: outcome.clone() };
    let Some(thread) = sched::spawn(Box::new(move || app_main(app)), tty) else {
        wm::destroy(window);
        console::tty_destroy(tty);
        return failed();
    };
    wm::set_owner(window, thread); // closing the window stops the app
    RUNNING.with(|r| r.push(Running { id, name, label: shown, thread, outcome: outcome.clone() }));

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

// ------------------------------------------------------------ keeping order

/// Files under a folder: how many, and how many bytes.
fn folder(prefix: &[u8]) -> (Vec<Vec<u8>>, usize) {
    let files: Vec<(Vec<u8>, usize)> = fs::list().into_iter().filter(|(f, _)| f.starts_with(prefix)).collect();
    let bytes = files.iter().map(|f| f.1).sum();
    (files.into_iter().map(|f| f.0).collect(), bytes)
}

fn size(bytes: usize) -> String {
    if bytes < 10 * 1024 {
        format!("{bytes} bytes")
    } else {
        format!("{} KiB", bytes.div_ceil(1024))
    }
}

/// The names under a top folder (apps/, data/, old/), each once.
fn names_in(top: &[u8]) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    for (f, _) in fs::list() {
        if let Some(rest) = f.strip_prefix(top)
            && let Some(slash) = rest.iter().position(|&b| b == b'/')
            && !names.iter().any(|n| n[..] == rest[..slash])
        {
            names.push(rest[..slash].to_vec());
        }
    }
    names
}

/// What /apps shows: each app, with where it came from and what it takes.
pub fn overview() -> String {
    let mut out = String::new();
    let apps = names_in(b"apps/");
    let own = own_public();
    for name in &apps {
        let (_, program) = folder(&[b"apps/", &name[..], b"/"].concat());
        let (_, data) = folder(&[b"data/", &name[..], b"/"].concat());
        let from = match fs::origin(name) {
            None => String::from("made here"),
            Some(o) => {
                let key = match o.signer() {
                    Signer::Key(k) if own == Some(k) => String::from(", this device's key"),
                    Signer::Key(k) => format!(", key {}", crate::package::key_code(&k)),
                    Signer::Old(k) => format!(", old Ed25519 key {}", crate::package::key_code(&k)),
                    _ => String::from(", not signed"),
                };
                format!("{} version {}{key}", if o.changed { "received, changed" } else { "received" }, o.version())
            }
        };
        let kept = if data > 0 { format!(", keeps {}", size(data)) } else { String::new() };
        out += &format!("  {:<16} {from}; {}{kept}\n", plain_line(name), size(program));
    }
    if apps.is_empty() {
        out += "  (no apps yet - ask the agent to make one)\n";
    }
    // what is not an app (any more)
    let alone: Vec<Vec<u8>> = names_in(b"data/").into_iter().filter(|n| !apps.contains(n)).collect();
    let old = names_in(b"old/");
    let (shared, shared_bytes) = folder(b"share/");
    let loose: Vec<Vec<u8>> = fs::list().into_iter().map(|f| f.0).filter(|f| f.starts_with(b"apps/") && vault::split(f).is_none()).collect();
    for n in &alone {
        out += &format!("  data of {} (no app of that name): {}\n", plain_line(n), size(folder(&[b"data/", &n[..], b"/"].concat()).1));
    }
    for n in &old {
        out += &format!("  old/{}: what a removed app had kept, {}\n", plain_line(n), size(folder(&[b"old/", &n[..], b"/"].concat()).1));
    }
    for f in &loose {
        out += &format!("  {} (old kind: cannot be run; copy it to apps/<name>/main.lua)\n", plain_line(f));
    }
    if !shared.is_empty() {
        out += &format!("  share/: {} files made to pass on, {}\n", shared.len(), size(shared_bytes));
    }
    if !alone.is_empty() || !old.is_empty() || !shared.is_empty() {
        out += "/delete <name> removes an app or one of these; /files lists every file.\n";
    }
    out
}

/// What `/delete what` would remove: the files, and a line for each part.
pub fn to_delete(what: &[u8]) -> Result<(Vec<Vec<u8>>, Vec<String>), String> {
    let mut files = Vec::new();
    let mut lines = Vec::new();
    if let Some(n) = what.strip_prefix(b"old/") {
        let n = n.strip_suffix(b"/").unwrap_or(n);
        let (f, bytes) = folder(&[b"old/", n, b"/"].concat());
        if n.is_empty() || n.contains(&b'/') || f.is_empty() {
            return Err(String::from("there is no such folder in old/"));
        }
        lines.push(format!("old/{}/: {} files, {}", plain_line(n), f.len(), size(bytes)));
        return Ok((f, lines));
    }
    if what == b"share" || what == b"share/" {
        let (f, bytes) = folder(b"share/");
        if f.is_empty() {
            return Err(String::from("share/ is empty"));
        }
        lines.push(format!("share/: {} files, {}", f.len(), size(bytes)));
        return Ok((f, lines));
    }
    if !vault::valid_name(what) {
        return Err(String::from("usage: /delete <name> | old/<name> | share"));
    }
    if RUNNING.with(|r| r.iter().any(|a| a.name == what && !a.outcome.done.get())) {
        return Err(String::from("it is running; stop it first (/ps, /kill)"));
    }
    for (top, said) in [(&b"data/"[..], "what it has kept"), (b"apps/", "the program")] {
        let (f, bytes) = folder(&[top, what, b"/"].concat());
        if !f.is_empty() {
            lines.push(format!("{said}: {} files, {}", f.len(), size(bytes)));
            files.extend(f);
        }
    }
    let shared = [b"share/", what, b".tomapp"].concat();
    if fs::exists(&shared) {
        lines.push(format!("the file made to pass it on: {}", plain_line(&shared)));
        files.push(shared);
    }
    if files.is_empty() {
        return Err(String::from("there is no app of that name (/apps lists them)"));
    }
    Ok((files, lines))
}

/// Removes what `to_delete` found. What the app has kept goes first, so
/// that it is not put aside into old/ when the program goes.
pub fn delete(what: &[u8], files: &[Vec<u8>]) {
    for f in files.iter().filter(|f| !f.starts_with(b"apps/")) {
        fs::delete(f);
    }
    for f in files.iter().filter(|f| f.starts_with(b"apps/")) {
        fs::delete(f);
    }
    // (removing the last file of a received app forgets where it came from)
    if !fs::has_app(what) {
        fs::forget_origin(what);
    }
}

/// Which app a name or path means.
pub fn named(app: &[u8]) -> Option<Vec<u8>> {
    resolve(app).map(|(name, _)| name)
}

// ------------------------------------------------------------- passing on

/// The setting that holds this device's signing key (its seed). Neither
/// apps nor the model can read settings.
const SIGNING: &str = "signing";

/// What this device's signing key is known by, if it has one yet.
pub fn own_public() -> Option<[u8; 32]> {
    let seed: [u8; 32] = store::setting(SIGNING)?.try_into().ok()?;
    Some(AppKey::from_seed(&seed).id())
}

/// This device's signing key (ML-DSA-87 and Ed25519), made the first time
/// it is needed. A seed kept by an older version, which made an Ed25519 key
/// only, now makes both.
pub fn own_key() -> Result<AppKey, String> {
    if let Some(seed) = store::setting(SIGNING).and_then(|s| <[u8; 32]>::try_from(s).ok()) {
        return Ok(AppKey::from_seed(&seed));
    }
    let seed = random::secret::<32>().ok_or("this machine has no source of random numbers for a key (see /info)")?;
    store::set(SIGNING, Some(&seed));
    Ok(AppKey::from_seed(&seed))
}

/// The version number to pack an app of ours with: the one it was packed
/// with last, or one more if the app has changed since.
fn our_version(p: &mut Package) {
    let key = format!("packed/{}", plain_line(p.facts.get(b"name")));
    let (last_digest, last) = match store::setting(&key) {
        Some(v) if v.len() == 36 => (v[..32].to_vec(), u32::from_le_bytes([v[32], v[33], v[34], v[35]])),
        _ => (Vec::new(), 0),
    };
    let mut version = last.max(1);
    p.facts.set(b"version", format!("{version}").as_bytes());
    if p.digest()[..] != last_digest[..] && last > 0 {
        version = last + 1;
        p.facts.set(b"version", format!("{version}").as_bytes());
    }
    store::set(&key, Some(&[&p.digest()[..], &version.to_le_bytes()].concat()));
}

/// Makes a package of an app; returns the package's path. An app made here
/// (or changed here) is signed with this device's key, if it can have one.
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
    let mut p = p;
    // (passed on as it came: as its author signed it, or did not)
    if fs::origin(&name).is_none_or(|o| o.changed) {
        our_version(&mut p);
        if let Ok(key) = own_key() {
            p.sign(&key);
        }
    }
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

/// The app here that a package would update: one that came signed with the
/// same key, under the name the package gives.
/// (An app signed with an old Ed25519 key updates only one that came with
/// the same old key.)
pub fn updates(p: &Package) -> Option<(Vec<u8>, Origin)> {
    let signer = p.signer();
    if !matches!(signer, Signer::Key(_) | Signer::Old(_)) {
        return None;
    }
    fs::origins().into_iter().find(|(_, o)| o.signer() == signer && o.facts.get(b"name") == p.facts.get(b"name"))
}

/// The names of the apps here that came signed with this key (Key or Old).
pub fn signed_by(signer: Signer) -> Vec<Vec<u8>> {
    fs::origins().into_iter().filter(|(_, o)| o.signer() == signer).map(|(n, _)| n).collect()
}

/// Puts a newer version in place of the program of app `name`; what the
/// app has kept stays.
pub fn update(name: &[u8], p: &Package) -> Result<(), String> {
    let prefix = [b"apps/", name, b"/"].concat();
    let old: Vec<Vec<u8>> = fs::list().into_iter().map(|(f, _)| f).filter(|f| f.starts_with(&prefix)).collect();
    let size: usize = p.files.iter().map(|f| f.1.len()).sum();
    if !fs::room(size) {
        return Err(String::from("there is no room for it"));
    }
    // new files first: an app without files is gone, and what it kept
    // would be put aside
    let new: Vec<Vec<u8>> = p.files.iter().map(|(path, _)| [&prefix[..], path].concat()).collect();
    for (path, (_, data)) in new.iter().zip(&p.files) {
        if !fs::write(path, data) {
            fs::set_origin(name, Origin { changed: true, ..Origin::of(p) });
            return Err(String::from("there was no room for all of it; the app is not complete now"));
        }
    }
    for f in old.iter().filter(|f| !new.contains(f)) {
        fs::delete(f);
    }
    fs::set_origin(name, Origin::of(p));
    Ok(())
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
