/* Layout of the kernel image: which parts of the ELF go where, and at which
   addresses. Limine loads the PT_LOAD segments defined below and jumps to
   _start. */

OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

PHDRS
{
    requests PT_LOAD FLAGS(0x06); /* read + write: the bootloader fills it in */
    text     PT_LOAD FLAGS(0x05); /* read + execute */
    rodata   PT_LOAD FLAGS(0x04); /* read only */
    data     PT_LOAD FLAGS(0x06); /* read + write */
}

SECTIONS
{
    /* The higher half. Limine requires the kernel to live in the top 2 GiB of
       the address space. */
    . = 0xffffffff80000000;

    /* The bootloader finds the requests by scanning this section for the
       start and end markers, so it has to come first and has to be loaded. */
    .limine_requests : {
        KEEP(*(.limine_requests_start_marker))
        KEEP(*(.limine_requests))
        KEEP(*(.limine_requests_end_marker))
    } :requests

    . = ALIGN(CONSTANT(MAXPAGESIZE));

    .text : {
        *(.text .text.*)
    } :text

    . = ALIGN(CONSTANT(MAXPAGESIZE));

    .rodata : {
        *(.rodata .rodata.*)
    } :rodata

    . = ALIGN(CONSTANT(MAXPAGESIZE));

    .data : {
        *(.data .data.*)
        *(.got)
    } :data

    /* .bss comes last: it takes no space in the file and must not push
       file-backed sections past it. */
    .bss : {
        *(.bss .bss.*)
        *(COMMON)
    } :data

    /DISCARD/ : {
        *(.eh_frame*)
        *(.note .note.*)
    }
}
