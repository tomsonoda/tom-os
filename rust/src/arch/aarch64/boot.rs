// SPDX-License-Identifier: GPL-2.0-only
//! Start-up: the first instructions, and what the boot loader passed (a
//! device tree).

use core::arch::global_asm;

use super::{fdt, mmio};

// The first instructions. The boot loader enters here with the address of
// the device tree in x0, the MMU off and interrupts masked.
global_asm!(
    r#"
    .section .text.boot.a, "ax"
    .global _start
_start:
    // The header of a Linux arm64 kernel image: boot loaders that can
    // start Linux (QEMU's -kernel among them) then load this file at an
    // address of their choice and enter it with the device tree in x0.
    b 0f                            // the first instruction: skip the header
    .long 0
    .quad 0x80000                   // offset from a 2 MiB boundary
    // (here the linker script puts the memory the image needs)
    .section .text.boot.b, "ax"
    .quad 0xa                       // flags: little-endian, 4 KiB pages, anywhere in memory
    .quad 0, 0, 0
    .ascii "ARM\x64"
    .long 0
    // the code goes in a section of its own: the exception vectors below
    // need 2 KiB alignment, which must not move the header
    .section .text.boot.c, "ax"
0:
    mov x19, x0

    // The image may be loaded anywhere. It is linked as if at address 0,
    // so the addresses stored in its data are off by where it really is:
    // add that to each of them (the linker lists where they are).
    adr x9, _start
    adrp x10, __rela_start
    add x10, x10, :lo12:__rela_start
    adrp x11, __rela_end
    add x11, x11, :lo12:__rela_end
8:  cmp x10, x11
    b.hs 9f
    ldp x12, x13, [x10]             // where, kind
    ldr x14, [x10, #16]             // value
    add x10, x10, #24
    cmp w13, #1027                  // "relative": value + load address
    b.ne 8b
    add x14, x14, x9
    str x14, [x9, x12]
    b 8b
9:

    // If we are started in EL2 (a hypervisor's level), drop to EL1.
    mrs x0, CurrentEL
    lsr x0, x0, #2
    cmp x0, #2
    b.ne 1f
    mov x0, #(1 << 31)              // EL1 is 64-bit
    msr hcr_el2, x0
    mov x0, #3                      // EL1 may use the timer
    msr cnthctl_el2, x0
    msr cntvoff_el2, xzr
    mov x0, #0x3c5                  // EL1h, interrupts masked
    msr spsr_el2, x0
    adr x0, 1f
    msr elr_el2, x0
    eret
1:
    mov x0, #(3 << 20)              // floating point and SIMD allowed
    msr cpacr_el1, x0
    isb

    adrp x0, __stack_top
    add x0, x0, :lo12:__stack_top
    mov sp, x0

    // zero .bss (the page table and the stack live there)
    adrp x0, __bss_start
    add x0, x0, :lo12:__bss_start
    adrp x1, __bss_end
    add x1, x1, :lo12:__bss_end
2:  cmp x0, x1
    b.hs 3f
    str xzr, [x0], #8
    b 2b
3:
    // Copy the device tree into the kernel's own memory, so that it is
    // read through ordinary cached memory later (where the boot loader put
    // it may end up mapped as device registers, which allow no unaligned
    // reads). With the MMU off every access counts as one to a device, so
    // the copy uses aligned words only.
    cbz x19, 12f
    ldr w2, [x19]
    ldr w3, =0xedfe0dd0             // the magic number 0xd00dfeed, big-endian
    cmp w2, w3
    b.ne 12f
    ldr w2, [x19, #4]
    rev w2, w2                      // its size
    mov x4, #0x200000
    cmp x2, x4
    b.hi 12f                        // too large for the room set aside: read it where it is
    adrp x0, __dtb_copy
    add x0, x0, :lo12:__dtb_copy
    mov x1, #0
11: cmp x1, x2
    b.hs 13f
    ldr w3, [x19, x1]
    str w3, [x0, x1]
    add x1, x1, #4
    b 11b
13: mov x19, x0
12:
    // Identity map of 512 GiB. Everything is mapped as device registers
    // (never read ahead by the CPU) except the kernel image, in 2 MiB
    // pieces: a phone's firmware keeps memory of its own next to the
    // kernel, and even a speculative read of it can reset the phone. The
    // memory for the heap and the framebuffer follow once the device tree
    // has been read (mmio.rs).
    adrp x0, __page_table
    add x0, x0, :lo12:__page_table
    ldr x1, =0x0060000000000405     // device registers, not executable
    mov x2, #0
    mov x3, #0x40000000
4:  str x1, [x0, x2, lsl #3]
    add x1, x1, x3
    add x2, x2, #1
    cmp x2, #512
    b.lo 4b
    // the GiB the kernel is in: a table of 2 MiB pieces
    adrp x5, __page_table_kernel
    add x5, x5, :lo12:__page_table_kernel
    adr x6, _start
    lsr x7, x6, #30
    lsl x7, x7, #30                 // where that GiB starts
    ldr x1, =0x0060000000000405
    orr x1, x1, x7
    mov x2, #0
    mov x3, #0x200000
14: str x1, [x5, x2, lsl #3]
    add x1, x1, x3
    add x2, x2, #1
    cmp x2, #512
    b.lo 14b
    sub x8, x6, x7
    lsr x8, x8, #21                 // first piece of the image
    adrp x9, __kernel_end
    add x9, x9, :lo12:__kernel_end
    sub x9, x9, #1
    sub x9, x9, x7
    lsr x9, x9, #21                 // last piece
    mov x2, #511
    cmp x9, x2
    csel x9, x9, x2, ls
15: lsl x1, x8, #21
    add x1, x1, x7
    orr x1, x1, #0x700              // memory: cached, shared
    orr x1, x1, #0x1
    str x1, [x5, x8, lsl #3]
    add x8, x8, #1
    cmp x8, x9
    b.ls 15b
    lsr x2, x6, #30
    orr x1, x5, #3                  // a table
    str x1, [x0, x2, lsl #3]

    // What was written with the MMU off went straight to memory; the
    // caches may still hold older copies of it from the boot loader (the
    // image before relocation, say). Clean and drop the whole image.
    mrs x1, ctr_el0
    ubfx x1, x1, #16, #4
    mov x2, #4
    lsl x2, x2, x1                  // cache line size
    sub x4, x2, #1
    adr x3, _start
    bic x3, x3, x4
    adrp x5, __kernel_end
    add x5, x5, :lo12:__kernel_end
16: dc civac, x3
    add x3, x3, x2
    cmp x3, x5
    b.lo 16b
    dsb sy
    ic iallu
    tlbi vmalle1                    // and translations the boot loader left
    dsb sy
    isb

    msr ttbr0_el1, x0
    ldr x1, =0x4400ff               // attributes: 0 memory, 1 device, 2 memory without caches
    msr mair_el1, x1
    ldr x1, =0x0000000200803519     // 39-bit addresses, 4 KiB pages, cached walks
    msr tcr_el1, x1
    isb
    adr x1, vectors
    msr vbar_el1, x1
    mrs x1, sctlr_el1
    mov x2, #0x1005                 // MMU, data cache, instruction cache
    orr x1, x1, x2
    bic x1, x1, #2                  // unaligned access is allowed
    msr sctlr_el1, x1
    isb

    mov x0, x19
    bl kmain
5:  wfi
    b 5b

    // Exception vectors. Interrupts stay masked, so anything that arrives
    // here is a fault: report it and stop.
    .balign 0x800
vectors:
    .rept 16
    .balign 0x80
    b 6f
    .endr
6:  mrs x0, esr_el1
    mrs x1, elr_el1
    mrs x2, far_el1
    bl exception_handler
7:  wfi
    b 7b
    .ltorg
"#
);

unsafe extern "C" {
    /// The start and the end of the kernel image (linker.ld).
    static _start: u8;
    static __kernel_end: u8;
}

/// Memory for the heap and the kernel command line.
pub struct Info {
    pub heap_base: usize,
    pub heap_len: usize,
    pub command_line: &'static [u8],
}

/// A framebuffer the boot loader left on: address, width, height, bytes
/// per row (32-bit pixels).
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base: usize,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

/// What the boot loader said, kept for the rest of start-up (written once,
/// before anything else runs).
struct Machine {
    banks: [(usize, usize); 32],
    count: usize,
    framebuffer: Option<Framebuffer>,
    /// the memory given to the heap: (address, size)
    heap: (usize, usize),
}

static mut MACHINE: Machine = Machine { banks: [(0, 0); 32], count: 0, framebuffer: None, heap: (0, 0) };

fn machine() -> &'static Machine {
    // SAFETY: written only by `info`, before anything reads it
    unsafe { &*(&raw const MACHINE) }
}

/// The memory banks the boot loader reported (its firmware's own memory is
/// not among them).
pub fn banks() -> &'static [(usize, usize)] {
    let m = machine();
    &m.banks[..m.count]
}

pub fn framebuffer() -> Option<Framebuffer> {
    machine().framebuffer
}

/// The memory given to the heap: (address, size).
pub fn heap() -> (usize, usize) {
    machine().heap
}

/// The value of `key=...` on the command line.
fn arg<'a>(line: &'a [u8], key: &str) -> Option<&'a [u8]> {
    line.split(|&b| b == b' ').find_map(|t| t.strip_prefix(key.as_bytes())?.strip_prefix(b"="))
}

fn number(text: &[u8]) -> Option<usize> {
    let text = core::str::from_utf8(text).ok()?;
    match text.strip_prefix("0x") {
        Some(hex) => usize::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

/// A framebuffer named on the command line (fb=<address> res=<w>x<h>
/// [stride=<bytes>]) or by a "simple-framebuffer" node.
fn find_framebuffer(tree: Option<&fdt::Tree>, line: &[u8]) -> Option<Framebuffer> {
    if let Some(base) = arg(line, "fb").and_then(number) {
        let res = arg(line, "res")?;
        let x = res.iter().position(|&b| b == b'x')?;
        let (width, height) = (number(&res[..x])?, number(&res[x + 1..])?);
        let stride = arg(line, "stride").and_then(number).unwrap_or(width * 4);
        return Some(Framebuffer { base, width, height, stride });
    }
    let node = tree?.compatible("simple-framebuffer")?;
    let (base, _) = node.reg(0)?;
    let (width, height) = (node.u32("width")? as usize, node.u32("height")? as usize);
    let stride = node.u32("stride").map_or(width * 4, |s| s as usize);
    Some(Framebuffer { base, width, height, stride })
}

/// The largest piece of `bank` that overlaps none of `taken`.
fn largest_free(bank: (usize, usize), taken: &[(usize, usize)]) -> (usize, usize) {
    let mut pieces = [(0usize, 0usize); 8]; // (start, end)
    pieces[0] = (bank.0, bank.0 + bank.1);
    let mut n = 1;
    for &(t0, t1) in taken.iter().filter(|t| t.0 < t.1) {
        let mut next = [(0, 0); 8];
        let mut m = 0;
        for &(a, b) in &pieces[..n] {
            let parts = if t1 <= a || t0 >= b { [(a, b), (0, 0)] } else { [(a, t0.max(a)), (t1.min(b), b)] };
            for (c, d) in parts {
                if c < d && m < next.len() {
                    next[m] = (c, d);
                    m += 1;
                }
            }
        }
        (pieces, n) = (next, m);
    }
    pieces[..n].iter().map(|&(a, b)| (a, b - a)).max_by_key(|p| p.1).unwrap_or((0, 0))
}

/// Reads the device tree and sets up memory: the heap goes into the largest
/// piece of memory that holds neither the kernel nor the framebuffer.
///
/// # Safety
/// `device_tree` must be what the boot loader gave to the kernel.
pub unsafe fn info(device_tree: usize) -> Info {
    unsafe { fdt::set(device_tree) };
    let tree = fdt::tree();
    let m = unsafe { &mut *(&raw mut MACHINE) };
    if let Some(t) = &tree {
        t.each_named("memory", |node| {
            node.each_reg(|base, size| {
                if size > 0 && m.count < m.banks.len() {
                    m.banks[m.count] = (base, size);
                    m.count += 1;
                }
            })
        });
    }
    let kernel_start = &raw const _start as usize;
    let kernel_end = &raw const __kernel_end as usize;
    if m.count == 0 {
        // no tree: assume 128 MiB from the 128 MiB boundary below the kernel
        m.banks[0] = (kernel_start & !0x7FF_FFFF, 128 << 20);
        m.count = 1;
    }
    let command_line = tree
        .as_ref()
        .and_then(|t| t.named("chosen"))
        .and_then(|n| n.property("bootargs"))
        .map_or(&[][..], |args| args.split(|&b| b == 0).next().unwrap_or(&[]));
    m.framebuffer = find_framebuffer(tree.as_ref(), command_line);

    // keep away from the kernel, the framebuffer and the tree, in whole
    // 2 MiB pieces (the unit memory is mapped in)
    const PIECE: usize = 2 << 20;
    let out = |a: usize, b: usize| (a & !(PIECE - 1), b.div_ceil(PIECE) * PIECE);
    let fb = m.framebuffer.map_or((0, 0), |f| out(f.base, f.base + f.stride * f.height));
    let dt = tree.as_ref().map_or((0, 0), |t| {
        let (at, len) = t.extent();
        out(at, at + len)
    });
    let taken = [out(kernel_start, kernel_end), fb, dt];
    let (mut base, mut len) = banks()
        .iter()
        .map(|&b| largest_free(b, &taken))
        .max_by_key(|p| p.1)
        .unwrap_or((0, 0));
    // whole pieces only, and only what the translation table covers
    let start = base.div_ceil(PIECE) * PIECE;
    let end = ((base + len) & !(PIECE - 1)).min(512 << 30);
    (base, len) = (start, end.saturating_sub(start));
    // SAFETY: memory, according to the boot loader
    unsafe { mmio::map_memory(base, len) };
    m.heap = (base, len);
    Info { heap_base: base, heap_len: len, command_line }
}

/// Called by the first instructions above.
#[unsafe(no_mangle)]
extern "C" fn kmain(device_tree: usize) -> ! {
    crate::start::main(device_tree)
}
