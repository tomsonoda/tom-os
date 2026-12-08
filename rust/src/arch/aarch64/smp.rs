// SPDX-License-Identifier: GPL-2.0-only
//! The other CPU cores, as helpers for heavy arithmetic (the language
//! model). They are started through PSCI CPU_ON, get the same page tables
//! as the first core, and then wait for jobs: `run(n, f)` hands out the
//! numbers 0..n to all cores, the calling one included, until each was
//! taken, and returns when all are done. Nothing else runs on them: no
//! interrupts, no threads, no devices.

use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::fdt;

const MAX_CORES: usize = 16;
const STACK: usize = 256 * 1024;

#[repr(C, align(16))]
struct Stacks([[u8; STACK]; MAX_CORES]);
static mut STACKS: Stacks = Stacks([[0; STACK]; MAX_CORES]);

/// Cores that have started and are waiting for work (not counting the first).
static READY: AtomicUsize = AtomicUsize::new(0);

// the job: a `&dyn Fn(usize)` as its two words, how many numbers, the next
// number to hand out, how many are done, and a counter that says "new job"
static JOB_DATA: AtomicUsize = AtomicUsize::new(0);
static JOB_VTABLE: AtomicUsize = AtomicUsize::new(0);
static COUNT: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static DONE: AtomicUsize = AtomicUsize::new(0);
/// cores inside `work`: `run` returns only when none is left in it
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static GENERATION: AtomicUsize = AtomicUsize::new(0);

/// The fastest of the other cores (by the tree's capacity-dmips-mhz): its
/// MPIDR, and the work handed to it alone (`on_fast`).
static FAST: AtomicU64 = AtomicU64::new(u64::MAX);
static ALONE_DATA: AtomicUsize = AtomicUsize::new(0);
static ALONE_VTABLE: AtomicUsize = AtomicUsize::new(0);
static ALONE_GENERATION: AtomicUsize = AtomicUsize::new(0);
static ALONE_DONE: AtomicBool = AtomicBool::new(true);

global_asm!(
    r#"
    .section .text, "ax"
    .global smp_entry
smp_entry:
    // x0: the top of this core's stack (PSCI's context id)
    mov x19, x0
    mrs x1, CurrentEL
    lsr x1, x1, #2
    cmp x1, #2
    b.ne 1f
    mov x1, #(1 << 31)
    msr hcr_el2, x1
    mov x1, #3
    msr cnthctl_el2, x1
    msr cntvoff_el2, xzr
    mov x1, #0x3c5
    msr spsr_el2, x1
    adr x1, 1f
    msr elr_el2, x1
    eret
1:
    mov x1, #(3 << 20)
    msr cpacr_el1, x1
    isb
    mov sp, x19
    adrp x1, smp_ttbr
    ldr x1, [x1, :lo12:smp_ttbr]
    adrp x2, smp_mair
    ldr x2, [x2, :lo12:smp_mair]
    adrp x3, smp_tcr
    ldr x3, [x3, :lo12:smp_tcr]
    adrp x4, smp_vbar
    ldr x4, [x4, :lo12:smp_vbar]
    adrp x5, smp_sctlr
    ldr x5, [x5, :lo12:smp_sctlr]
    tlbi vmalle1
    ic iallu
    dsb sy
    isb
    msr ttbr0_el1, x1
    msr mair_el1, x2
    msr tcr_el1, x3
    msr vbar_el1, x4
    isb
    msr sctlr_el1, x5
    isb
    bl smp_main
2:  wfi
    b 2b

    .section .data
    .balign 8
    .global smp_ttbr, smp_mair, smp_tcr, smp_vbar, smp_sctlr
smp_ttbr:  .quad 0
smp_mair:  .quad 0
smp_tcr:   .quad 0
smp_vbar:  .quad 0
smp_sctlr: .quad 0
"#
);

unsafe extern "C" {
    fn smp_entry();
    static mut smp_ttbr: u64;
    static mut smp_mair: u64;
    static mut smp_tcr: u64;
    static mut smp_vbar: u64;
    static mut smp_sctlr: u64;
}

fn psci_cpu_on(mpidr: u64, entry: u64, context: u64, smc: bool) -> i64 {
    let mut r: u64 = 0xC400_0003; // CPU_ON, 64-bit
    // SAFETY: a PSCI call; it takes its arguments in x0..x3
    unsafe {
        if smc {
            asm!("smc #0", inout("x0") r, inout("x1") mpidr => _, inout("x2") entry => _, inout("x3") context => _, options(nostack));
        } else {
            asm!("hvc #0", inout("x0") r, inout("x1") mpidr => _, inout("x2") entry => _, inout("x3") context => _, options(nostack));
        }
    }
    r as i64
}

/// Starts every other core the device tree lists. Returns how many run.
pub fn start() -> usize {
    let Some(tree) = fdt::tree() else { return 0 };
    let smc = tree.named("psci").and_then(|n| n.property("method")).is_some_and(|m| m.starts_with(b"smc"));
    let me: u64;
    // SAFETY: reading this core's own registers
    unsafe {
        asm!("mrs {}, mpidr_el1", out(reg) me);
        let r: u64;
        asm!("mrs {}, ttbr0_el1", out(reg) r);
        smp_ttbr = r;
        let r: u64;
        asm!("mrs {}, mair_el1", out(reg) r);
        smp_mair = r;
        let r: u64;
        asm!("mrs {}, tcr_el1", out(reg) r);
        smp_tcr = r;
        let r: u64;
        asm!("mrs {}, vbar_el1", out(reg) r);
        smp_vbar = r;
        let r: u64;
        asm!("mrs {}, sctlr_el1", out(reg) r);
        smp_sctlr = r;
    }
    let me = me & 0xff_00ff_ffff;
    // the values above must be in memory before the others read it uncached
    clean(&raw const smp_ttbr as usize, 64);
    let mut ids = [0u64; MAX_CORES];
    let mut capacity = [0u32; MAX_CORES];
    let mut n = 0;
    tree.each_named("cpu@", |node| {
        if node.property("device_type").is_some_and(|t| t.starts_with(b"cpu")) {
            if let Some(reg) = node.property("reg") {
                let id = reg.iter().fold(0u64, |v, &b| v << 8 | b as u64);
                if n < MAX_CORES {
                    ids[n] = id;
                    capacity[n] = node.u32("capacity-dmips-mhz").unwrap_or(0);
                    n += 1;
                }
            }
        }
    });
    // the fastest other core, the last of equals; none if all are alike
    let mut fast = None;
    for i in 0..n {
        if ids[i] != me && fast.is_none_or(|f: usize| capacity[i] >= capacity[f]) {
            fast = Some(i);
        }
    }
    let mine = (0..n).find(|&i| ids[i] == me).map_or(0, |i| capacity[i]);
    if let Some(f) = fast.filter(|&f| capacity[f] > mine) {
        FAST.store(ids[f], Ordering::Release);
    }
    let mut started = 0;
    for (i, &id) in ids[..n].iter().enumerate() {
        if id == me {
            continue;
        }
        // SAFETY: each core gets its own stack
        let top = unsafe { (&raw mut STACKS.0[i]) as usize + STACK };
        let before = READY.load(Ordering::Acquire);
        if psci_cpu_on(id, smp_entry as usize as u64, top as u64, smc) != 0 {
            continue;
        }
        // wait (a little) for it to report
        let t0 = super::cpu::time_ms();
        while READY.load(Ordering::Acquire) == before && super::cpu::time_ms() - t0 < 200 {
            core::hint::spin_loop();
        }
        if READY.load(Ordering::Acquire) > before {
            started += 1;
        }
    }
    started
}

/// Writes cache lines back to memory.
fn clean(at: usize, len: usize) {
    let mut a = at & !63;
    while a < at + len {
        // SAFETY: cleaning a cache line changes no data
        unsafe { asm!("dc civac, {}", in(reg) a) };
        a += 64;
    }
    // SAFETY: a barrier
    unsafe { asm!("dsb sy") };
}

/// How many cores take jobs, this one included.
pub fn cores() -> usize {
    READY.load(Ordering::Acquire) + 1
}

type Job<'a> = &'a (dyn Fn(usize) + Sync);

fn work() {
    // SeqCst, as `run`'s COUNT store and ACTIVE load: either this core sees
    // COUNT cleared or `run` sees it active (Release/Acquire alone would let
    // a late core take numbers of the next job with this job's count)
    ACTIVE.fetch_add(1, Ordering::SeqCst);
    work_inner();
    ACTIVE.fetch_sub(1, Ordering::AcqRel);
}

fn work_inner() {
    let n = COUNT.load(Ordering::SeqCst);
    let (d, v) = (JOB_DATA.load(Ordering::Acquire), JOB_VTABLE.load(Ordering::Acquire));
    // a late core sees no job (COUNT cleared): it must not take a number,
    // which would be one of the next job's
    if n == 0 || d == 0 {
        return;
    }
    // SAFETY: `run` keeps the job alive until every number is done
    let f: Job = unsafe { core::mem::transmute::<(usize, usize), Job>((d, v)) };
    loop {
        let i = NEXT.fetch_add(1, Ordering::AcqRel);
        if i >= n {
            break;
        }
        f(i);
        DONE.fetch_add(1, Ordering::AcqRel);
    }
}

#[unsafe(no_mangle)]
extern "C" fn smp_main() -> ! {
    let me: u64;
    // SAFETY: reads this core's number
    unsafe { asm!("mrs {}, mpidr_el1", out(reg) me) };
    let fast = me & 0xff_00ff_ffff == FAST.load(Ordering::Acquire);
    READY.fetch_add(1, Ordering::AcqRel);
    let mut seen = GENERATION.load(Ordering::Acquire);
    let mut alone_seen = ALONE_GENERATION.load(Ordering::Acquire);
    loop {
        if fast {
            let a = ALONE_GENERATION.load(Ordering::Acquire);
            if a != alone_seen {
                alone_seen = a;
                let (d, v) = (ALONE_DATA.load(Ordering::Acquire), ALONE_VTABLE.load(Ordering::Acquire));
                // SAFETY: `on_fast` keeps it alive until ALONE_DONE
                let f: &(dyn Fn() + Sync) = unsafe { core::mem::transmute::<(usize, usize), &(dyn Fn() + Sync)>((d, v)) };
                f();
                ALONE_DONE.store(true, Ordering::Release);
                continue;
            }
        }
        let g = GENERATION.load(Ordering::Acquire);
        if g == seen {
            // SAFETY: waits for an event (the first core's sev)
            unsafe { asm!("wfe", options(nomem, nostack)) };
            continue;
        }
        seen = g;
        work();
    }
}

/// Runs f(0)..f(n-1) on all cores and waits for them.
pub fn run(n: usize, f: &(dyn Fn(usize) + Sync)) {
    if n <= 1 || READY.load(Ordering::Acquire) == 0 {
        (0..n).for_each(f);
        return;
    }
    // SAFETY: only used by the other cores until this call returns
    let (d, v): (usize, usize) = unsafe { core::mem::transmute::<Job, (usize, usize)>(f) };
    JOB_DATA.store(d, Ordering::Release);
    JOB_VTABLE.store(v, Ordering::Release);
    DONE.store(0, Ordering::Release);
    NEXT.store(0, Ordering::Release);
    COUNT.store(n, Ordering::Release);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    // SAFETY: wakes cores waiting in wfe
    unsafe { asm!("dsb ish", "sev", options(nomem, nostack)) };
    work_inner();
    while DONE.load(Ordering::Acquire) < n {
        core::hint::spin_loop();
    }
    // a late core sees no numbers left; one already inside is waited for
    COUNT.store(0, Ordering::SeqCst);
    while ACTIVE.load(Ordering::SeqCst) != 0 {
        core::hint::spin_loop();
    }
}

static LAST_IDLE: AtomicU64 = AtomicU64::new(0);

/// Runs `f` on the fastest core (a phone's first core is one of its slow
/// ones); meanwhile this core does the jobs `run` hands out, as the others.
/// `f` itself on this core if there is no faster one.
pub fn on_fast<R>(f: impl FnOnce() -> R) -> R {
    on_fast_while(f, &|| {})
}

/// The same; `idle` is called on this core about ten times a second
/// meanwhile (to show that time is passing).
pub fn on_fast_while<R>(f: impl FnOnce() -> R, idle: &dyn Fn()) -> R {
    struct Once<F, R>(UnsafeCell<Option<F>>, UnsafeCell<Option<R>>);
    // SAFETY: only one core touches it at a time: the fast one while this
    // one waits for ALONE_DONE
    unsafe impl<F, R> Sync for Once<F, R> {}
    let once = Once(UnsafeCell::new(Some(f)), UnsafeCell::new(None));
    let o = &once;
    let job = move || {
        // SAFETY: see above; called once
        unsafe {
            let f = (*o.0.get()).take().unwrap();
            *o.1.get() = Some(f());
        }
    };
    if READY.load(Ordering::Acquire) == 0 || FAST.load(Ordering::Acquire) == u64::MAX {
        job();
    } else {
        let job: &(dyn Fn() + Sync) = &job;
        // SAFETY: the fast core uses it only until it sets ALONE_DONE
        let (d, v): (usize, usize) = unsafe { core::mem::transmute::<&(dyn Fn() + Sync), (usize, usize)>(job) };
        ALONE_DATA.store(d, Ordering::Release);
        ALONE_VTABLE.store(v, Ordering::Release);
        ALONE_DONE.store(false, Ordering::Release);
        ALONE_GENERATION.fetch_add(1, Ordering::AcqRel);
        // SAFETY: wakes cores waiting in wfe
        unsafe { asm!("dsb ish", "sev", options(nomem, nostack)) };
        let mut seen = GENERATION.load(Ordering::Acquire);
        let mut spins = 0u32;
        while !ALONE_DONE.load(Ordering::Acquire) {
            let g = GENERATION.load(Ordering::Acquire);
            if g != seen {
                seen = g;
                work();
                spins = u32::MAX;
            } else {
                core::hint::spin_loop();
                spins = spins.saturating_add(1);
            }
            if spins >= 4096 {
                spins = 0;
                let now = super::cpu::time_ms();
                if now - LAST_IDLE.load(Ordering::Relaxed) >= 100 {
                    LAST_IDLE.store(now, Ordering::Relaxed);
                    idle();
                }
            }
        }
    }
    once.1.into_inner().unwrap()
}
