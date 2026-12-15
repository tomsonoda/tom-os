// SPDX-License-Identifier: GPL-2.0-only
//! What outlives a restart: the files, and settings. Kept on a disk if the
//! machine has one that may be used (the Nothing Phone (3a), and browsers).
//! Settings are not files, so that apps and the LLM do not see them.
#![cfg_attr(target_arch = "x86_64", allow(dead_code))]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::package::Origin;
use crate::rt::KCell;
use crate::snapshot::{Area, Disk, Record, encode};
use crate::{agent, arch, cpu, fs, sched};

const FILE: u8 = b'F';
const SETTING: u8 = b'S';
/// where an app came from, that came from somebody else
const RECEIVED: u8 = b'A';

static AREA: KCell<Option<Area<Box<dyn Disk>>>> = KCell::new(None);
static SETTINGS: KCell<BTreeMap<Vec<u8>, Vec<u8>>> = KCell::new(BTreeMap::new());
/// What was found that this version does not know.
static OTHERS: KCell<Vec<Record>> = KCell::new(Vec::new());
/// When the first and the last change not yet kept were made.
static CHANGED: KCell<Option<(u64, u64)>> = KCell::new(None);
/// Why nothing can be kept, or what went wrong last.
static TROUBLE: KCell<Option<String>> = KCell::new(None);

impl Disk for Box<dyn Disk> {
    fn blocks(&self) -> usize {
        (**self).blocks()
    }
    fn read(&mut self, at: usize, data: &mut [u8]) -> Result<(), String> {
        (**self).read(at, data)
    }
    fn write(&mut self, at: usize, data: &[u8]) -> Result<(), String> {
        (**self).write(at, data)
    }
    fn flush(&mut self) -> Result<(), String> {
        (**self).flush()
    }
}

/// Loads what is kept. Returns what went wrong, if something did.
pub fn init() -> Option<String> {
    let opened = match arch::storage()? {
        Ok(disk) => Area::open(disk),
        Err(why) => Err(why),
    };
    match opened {
        Ok((area, records)) => {
            for (kind, name, data) in records {
                match kind {
                    FILE => fs::load(name, data),
                    RECEIVED => fs::set_origin(&name, Origin::decode(&data).unwrap_or_default()),
                    SETTING => {
                        match core::str::from_utf8(&name) {
                            // (work on a request that stopped, kept to go on with)
                            Ok("work") => agent::load_work(&data),
                            Ok(key) => {
                                agent::set(key, &data);
                            }
                            Err(_) => {}
                        }
                        SETTINGS.with(|s| s.insert(name, data));
                    }
                    // a later version's (which may be worth money): kept as it is
                    _ => OTHERS.with(|o| o.push((kind, name, data))),
                }
            }
            CHANGED.with(|c| *c = None);
            fs::move_old_apps();
            AREA.with(|a| *a = Some(area));
            sched::spawn(Box::new(keeper), sched::tty());
            None
        }
        Err(why) => {
            TROUBLE.with(|t| *t = Some(why.clone()));
            Some(format!("nothing can be saved: {why}"))
        }
    }
}

/// Something that is kept has changed.
pub fn changed() {
    let now = cpu::time_ms();
    CHANGED.with(|c| *c = Some((c.map_or(now, |c| c.0), now)));
}

/// Whether things are kept on a disk (and not only until the machine stops).
pub fn kept() -> bool {
    AREA.with(|a| a.is_some())
}

pub fn setting(key: &str) -> Option<Vec<u8>> {
    SETTINGS.with(|s| s.get(key.as_bytes()).cloned())
}

/// Changes or removes a setting.
pub fn set(key: &str, value: Option<&[u8]>) {
    SETTINGS.with(|s| match value {
        Some(v) => s.insert(key.as_bytes().to_vec(), v.to_vec()),
        None => s.remove(key.as_bytes()),
    });
    changed();
}

/// Removes a setting, and overwrites the copies it is still in.
pub fn erase(key: &str) -> Result<(), String> {
    set(key, None);
    if AREA.with(|a| a.is_none()) {
        return Ok(());
    }
    if !flush() {
        return Err(TROUBLE.with(|t| t.clone()).unwrap_or_default());
    }
    AREA.with(|a| a.as_mut().map_or(Ok(()), Area::scrub))?;
    arch::storage_wait()
}

/// Saves what has changed now; false if that failed (what has changed then
/// remains to be saved).
pub fn flush() -> bool {
    if AREA.with(|a| a.is_none()) {
        return true;
    }
    let Some(since) = CHANGED.with(Option::take) else { return arch::storage_wait().is_ok() };
    let mut records: Vec<Record> = Vec::new();
    for (name, _) in fs::list().into_iter().filter(|(name, _)| !name.starts_with(b"tmp/")) {
        // (without one of them, the copy kept before is the better one)
        let Some(data) = fs::read(&name) else {
            CHANGED.with(|c| *c = Some(since));
            TROUBLE.with(|t| *t = Some(String::from("too little memory to save")));
            return false;
        };
        records.push((FILE, name, data));
    }
    records.extend(fs::origins().into_iter().map(|(name, o)| (RECEIVED, name, o.encode())));
    OTHERS.with(|o| records.extend(o.iter().cloned()));
    SETTINGS.with(|s| records.extend(s.iter().map(|(k, v)| (SETTING, k.clone(), v.clone()))));
    let data = encode(&records);
    let result = AREA.with(|a| a.as_mut().map(|a| a.save(&data)));
    // (the area is not borrowed any more: other threads run while this waits)
    let trouble = result.unwrap_or(Ok(())).and_then(|()| arch::storage_wait()).err();
    let saved = trouble.is_none();
    if !saved {
        CHANGED.with(|c| *c = Some((since.0, c.map_or(since.1, |c| c.1))));
    }
    TROUBLE.with(|t| *t = trouble);
    saved
}

/// Saves a while after changes (a thread): soon after the last one, and
/// not too long after the first.
fn keeper() {
    loop {
        sched::sleep_ms(250);
        let now = cpu::time_ms();
        if CHANGED.with(|c| c.is_some_and(|(first, last)| now - last >= 1000 || now - first >= 10_000)) && !flush() {
            sched::sleep_ms(10_000);
        }
    }
}

/// For /info.
pub fn describe() -> String {
    let trouble = TROUBLE.with(|t| t.clone());
    let area = AREA.with(|a| a.as_ref().map(|a| (a.used, a.capacity())));
    match (area, trouble) {
        (Some(_), Some(why)) => format!("not saved ({why})"),
        (Some((used, room)), None) => format!("{} KiB of {} MiB", used.div_ceil(1024), room >> 20),
        (None, Some(why)) => format!("none ({why}); files are kept in memory only"),
        (None, None) => String::from("none; files are kept in memory only"),
    }
}
