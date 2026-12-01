//! (tom-os) What the interpreter keeps "per thread", as plain statics. A host with threads
//! of its own puts it aside when it switches from one to another, so that each thread's
//! Lua states see only their own: otherwise one state's compile or memory account would
//! continue with another's.

#[allow(unused_imports)]
use crate::nostd::prelude::*;
use crate::{debug, diag, parser, stdlib, table};

/// A thread's values. `Default` is what a thread that has run no Lua has.
pub struct Parked {
    watch: Option<(stdlib::pattern::Watch, Option<crate::LimitKind>)>,
    ticks: u32,
    work: (u64, u64),
    stop: bool,
    reading: (usize, Option<usize>),
    deferred: diag::Deferred,
    deferring: bool,
    names: usize,
    owed: u64,
    held_back: usize,
    tree: usize,
    probes: u64,
}

impl Default for Parked {
    fn default() -> Parked {
        Parked {
            watch: None,
            ticks: 0,
            work: (0, u64::MAX),
            stop: false,
            reading: (0, None),
            deferred: Vec::new(),
            deferring: false,
            names: 0,
            owed: 0,
            held_back: 0,
            tree: 0,
            probes: 0,
        }
    }
}

/// Makes `new` the running thread's values, and returns the ones it had. Allocates nothing.
pub fn park(new: Parked) -> Parked {
    Parked {
        watch: diag::COMPILE_WATCH.with(|v| v.replace(new.watch)),
        ticks: diag::COMPILE_TICKS.with(|v| v.replace(new.ticks)),
        work: diag::COMPILE_WORK.with(|v| v.replace(new.work)),
        stop: diag::COMPILE_STOP.with(|v| v.replace(new.stop)),
        reading: diag::PARSE_READING.with(|v| v.replace(new.reading)),
        deferred: diag::DEFERRED.with(|v| v.replace(new.deferred)),
        deferring: diag::DEFERRING.with(|v| v.replace(new.deferring)),
        names: debug::WORK.with(|v| v.replace(new.names)),
        owed: stdlib::OWED.with(|v| v.replace(new.owed)),
        held_back: stdlib::HELD_BACK.with(|v| v.replace(new.held_back)),
        tree: parser::TREE_BYTES.with(|v| v.replace(new.tree)),
        probes: table::PROBES.with(|v| v.replace(new.probes)),
    }
}
