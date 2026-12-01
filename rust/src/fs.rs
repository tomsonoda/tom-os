// SPDX-License-Identifier: GPL-2.0-only
//! In-memory flat file system: path -> bytes. Kept on a disk if there is
//! one (store.rs), otherwise lost on reboot.
//!
//! Functions here take whole paths, as vault.rs makes them from what
//! programs and the LLM ask for.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::package::Origin;
use crate::rt::KCell;
use crate::vault::{self, Access};
use crate::{mem, store};

/// Sorted by name, so listings are stable.
static FILES: KCell<BTreeMap<Vec<u8>, Vec<u8>>> = KCell::new(BTreeMap::new());

/// The apps that came from somebody else. Not a file: neither apps nor the
/// LLM can change it.
static RECEIVED: KCell<BTreeMap<Vec<u8>, Origin>> = KCell::new(BTreeMap::new());

/// What has to stay free for the kernel itself.
fn reserve() -> usize {
    (mem::total() / 8).min(16 << 20)
}

/// Is there room for this much more, outside of any Lua memory limit?
pub fn room(bytes: usize) -> bool {
    (mem::total() - mem::used()).checked_sub(bytes).is_some_and(|left| left >= reserve())
}

fn copy(data: &[u8]) -> Option<Vec<u8>> {
    let mut copy = Vec::new();
    (room(data.len()) && copy.try_reserve_exact(data.len()).is_ok()).then(|| {
        copy.extend_from_slice(data);
        copy
    })
}

pub fn read(path: &[u8]) -> Option<Vec<u8>> {
    FILES.with(|f| f.get(path).and_then(|d| copy(d)))
}

pub fn exists(path: &[u8]) -> bool {
    FILES.with(|f| f.contains_key(path))
}

/// How big a file may be, by the limits there are for its folder and for
/// everything; None if there may not be one more.
pub fn most(path: &[u8]) -> Option<usize> {
    let (bytes, count, prefix) = vault::quota(path);
    let within = |prefix: &[u8], bytes: usize, count: usize| {
        FILES.with(|f| {
            let others = || f.iter().filter(|(n, _)| n.starts_with(prefix) && n.as_slice() != path);
            let taken = others().map(|(n, d)| n.len() + d.len()).sum::<usize>() + path.len();
            bytes.checked_sub(taken).filter(|_| others().count() < count)
        })
    };
    Some(within(&prefix, bytes, count)?.min(within(b"", vault::TOTAL, vault::FILES)?))
}

pub fn write(path: &[u8], data: &[u8]) -> bool {
    if path.is_empty() || path.len() > 250 || most(path).is_none_or(|most| data.len() > most) {
        return false;
    }
    let Some(copy) = copy(data) else { return false }; // the old contents stay
    let old = FILES.with(|f| f.insert(path.to_vec(), copy));
    if old.as_deref() != Some(data) && !path.starts_with(b"tmp/") {
        program_changed(path);
        store::changed();
    }
    true
}

/// A received app whose program is changed is not its author's any more;
/// one that is gone leaves its data to nobody: an app that later has the
/// same name must not find it (the user does, in old/).
fn program_changed(path: &[u8]) {
    let Some((b"apps", name, _)) = vault::split(path) else { return };
    if has_app(name) {
        return RECEIVED.with(|r| r.get_mut(name).into_iter().for_each(|o| o.changed = true));
    }
    if RECEIVED.with(|r| r.remove(name)).is_none() {
        return;
    }
    let data = [b"data/", name, b"/"].concat();
    let free = |i: &u32| !list().iter().any(|(f, _)| f.starts_with(&old_folder(name, *i)));
    let to = old_folder(name, (1..).find(free).unwrap_or(0));
    for (file, _) in list() {
        if let Some(rest) = file.strip_prefix(&data[..])
            && let Some(contents) = FILES.with(|f| f.remove(&file))
        {
            load([&to[..], rest].concat(), contents);
        }
    }
}

fn old_folder(name: &[u8], i: u32) -> Vec<u8> {
    [b"old/", name, alloc::format!("-{i}/").as_bytes()].concat()
}

/// What was kept: taken as it is, also if it is over a limit by now.
pub fn load(path: Vec<u8>, data: Vec<u8>) {
    FILES.with(|f| f.insert(path, data));
}

pub fn delete(path: &[u8]) -> bool {
    let there = FILES.with(|f| f.remove(path).is_some());
    if there && !path.starts_with(b"tmp/") {
        program_changed(path);
        store::changed();
    }
    there
}

pub fn rename(from: &[u8], to: &[u8]) -> bool {
    if from == to {
        return exists(from);
    }
    let Some(data) = FILES.with(|f| f.remove(from)) else { return false };
    if write(to, &data) {
        program_changed(from);
        store::changed();
        return true;
    }
    load(from.to_vec(), data);
    false
}

/// Names and sizes of all files.
pub fn list() -> Vec<(Vec<u8>, usize)> {
    FILES.with(|f| f.iter().map(|(name, data)| (name.clone(), data.len())).collect())
}

// ------------------------------------------------------------------ apps

/// Is there anything in the app's folder?
pub fn has_app(name: &[u8]) -> bool {
    let prefix = [b"apps/", name, b"/"].concat();
    FILES.with(|f| f.keys().any(|n| n.starts_with(&prefix)))
}

pub fn received(name: &[u8]) -> bool {
    RECEIVED.with(|r| r.contains_key(name))
}

pub fn origin(name: &[u8]) -> Option<Origin> {
    RECEIVED.with(|r| r.get(name).cloned())
}

pub fn set_origin(name: &[u8], origin: Origin) {
    RECEIVED.with(|r| r.insert(name.to_vec(), origin));
    store::changed();
}

pub fn forget_origin(name: &[u8]) {
    RECEIVED.with(|r| r.remove(name));
    store::changed();
}

pub fn origins() -> Vec<(Vec<u8>, Origin)> {
    RECEIVED.with(|r| r.iter().map(|(n, o)| (n.clone(), o.clone())).collect())
}

/// Moves apps/x.lua, as apps used to be kept, to apps/x/main.lua.
pub fn move_old_apps() {
    for (name, _) in list() {
        let now = vault::current(&name);
        if now != name && !exists(&now) {
            rename(&name, &now);
        }
    }
}

/// Removes what the LLM's tests left.
pub fn clear_tmp() {
    FILES.with(|f| f.retain(|name, _| !name.starts_with(b"tmp/")));
}

// ----------------------------------------------------- as a program asks

/// The file a program means by `path`, if it is there.
pub fn find_as(access: &Access, path: &[u8]) -> Option<Vec<u8>> {
    access.readable(path).into_iter().find(|p| exists(p))
}

pub fn read_as(access: &Access, path: &[u8]) -> Option<Vec<u8>> {
    read(&find_as(access, path)?)
}

pub fn delete_as(access: &Access, path: &[u8]) -> bool {
    access.writable(path).is_some_and(|p| delete(&p))
}

pub fn rename_as(access: &Access, from: &[u8], to: &[u8]) -> bool {
    match (access.writable(from), access.writable(to)) {
        (Some(from), Some(to)) => rename(&from, &to),
        _ => false,
    }
}

/// What a program sees, by the names it knows.
pub fn list_as(access: &Access) -> Vec<Vec<u8>> {
    let seen: BTreeSet<Vec<u8>> = FILES.with(|f| f.keys().filter_map(|n| access.name_of(n)).map(<[u8]>::to_vec).collect());
    seen.into_iter().collect()
}
