/* tom-os for 64-bit ARM: a Linux-style kernel image that can be loaded
 * anywhere. It is linked as if at address 0; the first instructions add
 * the real address to the addresses listed in .rela.dyn. */
ENTRY(_start)

SECTIONS
{
    . = 0;

    .text : {
        KEEP(*(.text.boot.a))
        QUAD(__kernel_end)      /* image size, in the image header */
        KEEP(*(.text.boot.b))
        KEEP(*(.text.boot.c))
        *(.text .text.*)
    }
    .rodata : ALIGN(4096) {
        *(.rodata .rodata.*)
    }
    /* the radio firmware, in images built with it (Makefile: FIRMWARE) */
    .firmware : ALIGN(4096) {
        __firmware_start = .;
        KEEP(*firmware.pack(.data))
        __firmware_end = .;
    }
    .data : ALIGN(4096) {
        *(.data .data.*)
        *(.got .got.*)
    }
    .rela.dyn : ALIGN(8) {
        __rela_start = .;
        *(.rela .rela.*)
        __rela_end = .;
    }
    /* what a position-independent link also produces; not used */
    .dynamic : { *(.dynamic) }
    .dynsym : { *(.dynsym) }
    .dynstr : { *(.dynstr) }
    .gnu.hash : { *(.gnu.hash) }
    .hash : { *(.hash) }
    .bss : ALIGN(4096) {
        __bss_start = .;
        *(.bss .bss.* COMMON)
        . = ALIGN(4096);
        __page_table = .;
        . += 4096;
        __page_table_kernel = .; /* 2 MiB pieces of the GiB the kernel is in */
        . += 4096;
        __page_pool = .;        /* more such tables (mmio.rs) */
        . += 16 * 4096;
        __dtb_copy = .;         /* the device tree, copied at start-up */
        . += 0x200000;
        . += 0x200000;          /* the boot thread's stack */
        __stack_top = .;
        __bss_end = .;
    }
    __kernel_end = .;

    /DISCARD/ : {
        *(.comment) *(.note*) *(.eh_frame*)
    }
}
