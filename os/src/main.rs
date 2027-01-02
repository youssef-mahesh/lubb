//! The operating system: the composition root.
//!
//! The kernel does the machine; the desktop does the picture. This crate owns
//! the frame loop that joins them: it takes the Limine handover and the
//! services from the kernel, builds the desktop and its glass panels, polls
//! input, steps the animations, repaints exactly the damaged regions at a fixed
//! 60 frames a second, and writes what it measured back onto the screen.
//!
//! The interesting number is the last one: milliseconds from the machine
//! powering on to the first frame, and milliseconds of work per frame after it.

#![no_std]
#![no_main]

// Everything below the desktop comes from the kernel library. This crate is the
// composition root: it is the only place that knows both that a kernel exists
// and that a desktop exists, which is what lets the kernel itself be built and
// tested without either.
mod peer;

use kernel::arch::{clock, power};
use kernel::boot;
use kernel::fault;
use kernel::core::services;
use kernel::drivers::{framebuffer, keyboard, ps2};

use abi::service::InputService;
use abi::surface::{Rect, Surface};

/// The four zones at the design size. The buffers are sized from these, so
/// they are constants rather than something computed at boot; the layout the
/// desktop actually uses is checked against them before anything is drawn.



/// Appends bytes to the little program the kernel builds in memory.
fn emit(prefix: &[u8], bytes: &[u8], code: &mut [u8; 4096], at: &mut usize) {
    code[*at..*at + prefix.len()].copy_from_slice(prefix);
    *at += prefix.len();
    code[*at..*at + bytes.len()].copy_from_slice(bytes);
    *at += bytes.len();
}

/// One syscall in the stub: number, pointer and length, the call, then the
/// result left where the kernel can read it.
fn syscall_call(number: u32, pointer: u64, len: u64, slot: u64, code: &mut [u8; 4096], at: &mut usize) {
    emit(&[0x48, 0xC7, 0xC0], &number.to_le_bytes(), code, at);
    emit(&[0x48, 0xBF], &pointer.to_le_bytes(), code, at);
    emit(&[0x48, 0xC7, 0xC6], &(len as u32).to_le_bytes(), code, at);
    emit(&[0x0F, 0x05], &[], code, at);
    emit(&[0x48, 0xA3], &slot.to_le_bytes(), code, at);
}

/// One syscall whose length comes from a word in the program's memory, so a
/// program can print what a read returned instead of guessing a length.
fn print_slot(pointer: u64, len_slot: u64, code: &mut [u8; 4096], at: &mut usize) {
    // movabs rax, len_slot; mov rsi, [rax] - absolute disp32 cannot reach the
    // program's page at 0x8000002000, and truncating it faults on a low address.
    emit(&[0x48, 0xB8], &len_slot.to_le_bytes(), code, at);
    emit(&[0x48, 0x8B, 0x30], &[], code, at);
    emit(&[0x48, 0xC7, 0xC0], &60u32.to_le_bytes(), code, at);
    emit(&[0x48, 0xBF], &pointer.to_le_bytes(), code, at);
    emit(&[0x0F, 0x05], &[], code, at);
}

/// A syscall whose first argument comes from a word in memory.
/// A call with four arguments: the two a program's `create` needs, a name and
/// the bytes to put in it, both in the caller's own memory.
fn syscall_call4(
    number: u32,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    slot: u64,
    code: &mut [u8; 4096],
    at: &mut usize,
) {
    emit(&[0x48, 0xC7, 0xC0], &number.to_le_bytes(), code, at);
    emit(&[0x48, 0xBF], &a.to_le_bytes(), code, at);
    emit(&[0x48, 0xBE], &b.to_le_bytes(), code, at);
    emit(&[0x48, 0xBA], &c.to_le_bytes(), code, at);
    // The fourth argument travels in r10, which is where Linux puts it for the
    // same reason: the SYSCALL instruction itself writes rcx and r11, so rcx
    // cannot carry an argument across the gate.
    emit(&[0x49, 0xBA], &d.to_le_bytes(), code, at);
    emit(&[0x0F, 0x05], &[], code, at);
    emit(&[0x48, 0xA3], &slot.to_le_bytes(), code, at);
}

fn call_with_slot(number: u32, slot: u64, second: u64, third: u64, out: u64, code: &mut [u8; 4096], at: &mut usize) {
    // movabs rax, slot; mov rdi, [rax]
    emit(&[0x48, 0xB8], &slot.to_le_bytes(), code, at);
    emit(&[0x48, 0x8B, 0x38], &[], code, at);
    emit(&[0x48, 0xC7, 0xC0], &number.to_le_bytes(), code, at);
    emit(&[0x48, 0xBE], &second.to_le_bytes(), code, at);
    emit(&[0x48, 0xC7, 0xC2], &(third as u32).to_le_bytes(), code, at);
    emit(&[0x0F, 0x05], &[], code, at);
    emit(&[0x48, 0xA3], &out.to_le_bytes(), code, at);
}

/// Loads one image and runs it: a fresh root, the segments where the file says
/// and with the flags the file asks for, a stack at the image's stack top, the
/// counters page, and the entry point in ring 3. The same function for every
/// program, because a loader that has one path per program is not a loader.
fn run_image(bytes: &[u8], boot_millis: u64) {
    // The second half: map the image into a space of its own and enter it.
    // Nothing here is assembled by hand - the segments, their flags and the
    // entry all come from the file.
    kernel::memory::print_line("loader: run_image enters, bytes ", bytes.len(), "");
    let image = match elf::read(bytes) {
        Ok(image) => image,
        Err(fault) => {
        kernel::memory::print_line("loader: DEFECT, the good image did not read, ", fault.code() as usize, "");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    let space = kernel::memory::build_kernel_space().expect("a space for the program");
    // The second process's root is built here, from the kernel's own, before
    // the first process's space is live. Building it later, from a root that
    // already had the first process's user entries in it, copies those entries:
    // the two spaces then share the tables below the top level, and mapping the
    // second process's pages writes into tables the first one is using.
    kernel::memory::print_line("loader: run_image read the image and built the space ", space, "");
    kernel::memory::switch_to_root(space);
    let mut mapped = 0usize;
    for (index, segment) in image.segments().iter().enumerate() {
        // What the loader believes it copied, so the host can check it against
        // the file's own program headers: an image that does not start is either
        // bytes that are not the file's, or code that is. This number is the
        // first half of that question, printed before the program is entered.
        let mut copied: u64 = 0xcbf2_9ce4_8422_2325;
        let pages = ((segment.memsz + elf::PAGE - 1) / elf::PAGE) as usize;
        for page in 0..pages {
        let frame = kernel::memory::user_frame().expect("a frame for the program");
        let start = page * elf::PAGE as usize;
        let within = segment.filesz.saturating_sub(start as u64).min(elf::PAGE) as usize;
        if within > 0 {
            let from = segment.offset as usize + start;
            kernel::memory::fill_frame(frame, &bytes[from..from + within]);
            for byte in &bytes[from..from + within] {
                copied = (copied ^ *byte as u64).wrapping_mul(0x100_0000_01b3);
            }
        }
        let virt = segment.vaddr as usize + start;
        if let Err(error) =
            kernel::memory::map_user_page(virt, frame, segment.writable, segment.executable)
        {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
        mapped += 1;
        }
        kernel::memory::print_line("loader: segment ", index, "");
        kernel::memory::print_line("loader: segment vaddr ", segment.vaddr as usize, "");
        kernel::memory::print_line("loader: segment filesz ", segment.filesz as usize, "");
        kernel::memory::print_line("loader: segment fnv ", copied as usize, "");
    }
    kernel::memory::print_line("loader: run_image mapped the segments, pages ", mapped, "");
    kernel::memory::print_line("loader: segments mapped, pages ", mapped, "");
    // The counters the desktop's panel shows, as a page the program maps
    // read-only instead of a call it makes. A call would be a scheduler
    // round trip per number per frame; a page is a load.
    let stats_frame = kernel::memory::user_frame().expect("a frame for the counters");
    let memory = kernel::memory::stats();
    // SAFETY: the format is written once at boot, before any program runs.
    let display = unsafe { SCREEN_FORMAT };
    // Written by name, not by position: a slot that shifts by one is a pointer
    // reported as a tick count, and nothing says so.
    let mut counters = [0u64; abi::machine::SLOTS];
    counters[abi::machine::INTERRUPTS] = kernel::core::interrupts::total();
    counters[abi::machine::TIMER_LINE] =
        kernel::core::interrupts::line(kernel::core::interrupts::TIMER_VECTOR) as u64;
    counters[abi::machine::POLL_TICKS] = kernel::core::interrupts::poll_ticks() as u64;
    counters[abi::machine::POLL_WORST] = kernel::core::interrupts::poll_worst() as u64;
    counters[abi::machine::MEMORY_FREE] = memory.free as u64;
    counters[abi::machine::MEMORY_USED] = memory.used as u64;
    counters[abi::machine::MEMORY_RESERVED] = memory.reserved as u64;
    // The display, so a program asks the machine what the screen is instead of
    // assuming: width, height, stride, the three channels as shift and
    // maximum, and the bytes a pixel.
    counters[abi::machine::WIDTH] = display[0];
    counters[abi::machine::HEIGHT] = display[1];
    counters[abi::machine::STRIDE] = display[2];
    counters[abi::machine::RED] = display[3];
    counters[abi::machine::GREEN] = display[4];
    counters[abi::machine::BLUE] = display[5];
    counters[abi::machine::BYTES_PER_PIXEL] = display[6];
    // And where the arena is. The program used to spell this address as a
    // constant in its own source, and a constant is something the compiler may
    // fold into every use of it: the fourth panel's buffers came back with a
    // null pointer. The loader owns the address, so the loader says what it is.
    counters[abi::machine::ARENA] = 0x0000_0000_6000_0000;
    // What a program needs to time itself, and how long it took to get here.
    // SAFETY: both are written once at boot, before any program runs.
    let ticks_per_millisecond = unsafe { CLOCK_TICKS_PER_MILLISECOND };
    counters[abi::machine::TICKS_PER_MILLISECOND] = ticks_per_millisecond;
    counters[abi::machine::BOOT_MILLIS] = boot_millis;
    // And the tick the machine started at, so the program can time its own
    // first frame from power-on rather than from its own start.
    counters[abi::machine::ENTRY_TICKS] = unsafe { CLOCK_ENTRY_TICKS };
    {
        let mut bytes = [0u8; abi::machine::SLOTS * 8];
        for (index, value) in counters.iter().enumerate() {
        bytes[index * 8..index * 8 + 8].copy_from_slice(&value.to_le_bytes());
        }
        kernel::memory::fill_frame(stats_frame, &bytes);
    }
    // The same page, from the kernel's side: the interrupt rewrites the live
    // slots through the direct map, and the program keeps its read-only view.
    kernel::machine::publish(kernel::memory::direct(stats_frame) as usize);
    // SAFETY: written once before any program runs, read by the updater.
    unsafe {
        kernel::machine::set_clock(CLOCK_TICKS_PER_MILLISECOND, CLOCK_ENTRY_TICKS);
    }
    if let Err(error) = kernel::memory::map_user_page(0x0000_0000_7000_0000, stats_frame, false, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    // The program's memory: a region of its own, writable and not executable.
    // A program that needs buffers - the desktop needs six sets of them -
    // allocates them from here, which is the difference between a program that
    // was handed memory and one that asks the machine for it.
    const ARENA_BASE: usize = 0x0000_0000_6000_0000;
    // 16 MiB: the desktop's own buffers are four surfaces of 1280 x 800 and
    // the frames around the windows, and they all come out of here.
    const ARENA_PAGES: usize = 32768;
    // Nothing is mapped here. The region is recorded and the first touch of each
    // page allocates its frame: the arena is 128 MB and a program uses a
    // fraction of it, and mapping all of it up front cost about two hundred
    // seconds under an emulator before the program ran a single instruction.
    // It was 32 MB until the browser laid out a real page with a photograph in
    // it: the tree took a few megabytes and the decoded picture took 1.5, and
    // the write past the thirty-second megabyte was a page fault the demand path
    // refused, which is the guard doing its job.
    kernel::memory::set_lazy_region(ARENA_BASE, ARENA_PAGES);
    kernel::memory::print_line("loader: arena pages recorded, not mapped ", ARENA_PAGES, "");
    // A surface the size of the screen, and not the screen: a program that
    // paints here changes nothing anyone can see, which is what a first frame
    // from ring 3 should be.
    const SURFACE_BASE: usize = 0x0000_0000_5800_0000;
    // SAFETY: written once at boot, before any program runs.
    let run = unsafe { SURFACE_RUN };
    for page in 0..SURFACE_PAGES {
        let physical = if run != 0 {
            run + page * elf::PAGE as usize
        } else {
            kernel::memory::user_frame().expect("a frame for the surface")
        };
        if let Err(error) =
            kernel::memory::map_user_page_quiet(SURFACE_BASE + page * elf::PAGE as usize, physical, true, false)
        {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    kernel::memory::print_line("loader: surface pages ", SURFACE_PAGES, "");
    // The stack, as many pages as the image's format says it gets. One page
    // was enough for a program that prints a line and not for one that paints:
    // it overflowed into the page below and the fault said so.
    const STACK_PAGES: u64 = elf::STACK_SIZE / elf::PAGE;
    for page in 0..STACK_PAGES {
        let frame = kernel::memory::user_frame().expect("a frame for the stack");
        let virt = (image.stack_top - (page + 1) * elf::PAGE) as usize;
        if let Err(error) = kernel::memory::map_user_page_quiet(virt, frame, true, false) {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    // One flush for every page mapped above, not one per page.
    kernel::memory::flush_translations();
    kernel::memory::print_line("loader: stack pages ", STACK_PAGES as usize, "");
    // The screen itself, as device memory: the same flags the kernel's own
    // mapping carries, so a program's writes reach the display the way the
    // kernel's do. This is the object the desktop will present through.
    const SCREEN_AT: usize = 0x0000_0000_5400_0000;
    // SAFETY: the address was written once, before any program runs.
    let screen_base = unsafe { SCREEN_BASE };
    let (present, _, physical) = kernel::memory::probe(screen_base);
    if present {
        // SAFETY: written once, in kernel_main, before any program is loaded.
        let screen_pages = unsafe { SCREEN_PAGES };
        for page in 0..screen_pages {
            if let Err(error) = kernel::memory::map_user_device_page(
                SCREEN_AT + page * elf::PAGE as usize,
                physical + page * elf::PAGE as usize,
            ) {
                boot::debug_print(error);
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
        }
        kernel::memory::print_line("loader: the screen is mapped for the program at ", SCREEN_AT, "");
    } else {
        boot::debug_print("loader: the screen is not mapped, so a program cannot reach it\n");
    }
    // The syscall entry checks that a pointer from ring 3 names something
    // in the program's own space. That space is the image and its stack,
    // so the range registered is the whole of it, not just the image: a
    // program that could only pass pointers into its text could not write
    // a buffer it built.
    // The window a program's pointers may name is everything it was granted:
    // the image, the stack, the surfaces and the arena the loader mapped for
    // it. Registering only the image and the stack made a program's own buffer
    // in its own arena an invalid pointer, which is a rule nobody could obey.
    // The end is the further of the two: the stack sits high, the arena below
    // it, and a window that stopped at the arena would refuse the program's own
    // stack.
    let arena_end = ARENA_BASE + ARENA_PAGES * elf::PAGE as usize;
    let window_end = if image.stack_top as usize > arena_end {
        image.stack_top as usize
    } else {
        arena_end
    };
    if let Err(error) = kernel::syscall::init((image.base as usize, window_end)) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    kernel::memory::print_line("loader: mapped pages ", mapped, "");
    kernel::memory::print_line("loader: its space is root ", space, "");
    {
        let mut line = abi::fmt::Buf::new();
        line.push_str("loader: about to enter the image, in ring 3 at ")
            .push_u64(kernel::machine::millis())
            .push_str(" ms, demand-mapped ")
            .push_u64(kernel::memory::demanded_pages() as u64)
            .push_str(" pages\n");
        boot::debug_print(line.as_str());
    }
    // SAFETY: the image's text and its stack are mapped for ring 3 in this
    // root, and the GDT and TSS are the ones the demo above already loaded.
    unsafe {
        kernel::syscall::enter_user(
            image.entry as usize,
            kernel::syscall::user_stack_pointer(image.stack_top as usize),
        )
    };
    kernel::memory::restore_root();
    boot::debug_print("loader: the image returned, back on the kernel's root\n");
}

/// The program the loader is being built for, built by cargo as its own ELF.
/// It is embedded here so the machine reads the same bytes a file would give.
static IMAGE: &[u8] = include_bytes!("../../prog/hello/target/x86_64-unknown-none/release/hello");

/// How many pages the surface a program paints on takes: 1280 x 800 x 4.
const SURFACE_PAGES: usize = 1000;

/// The reserved run, written once at boot before the loader uses it.
static mut SURFACE_RUN: usize = 0;

/// The program the kernel runs as the desktop: whatever `build.sh` copied to
/// `build/program.elf`. It is a build output, not another crate's target
/// directory, so the kernel depends on a path it owns and a different program
/// dropped at that path boots with no edit here.
static DESKTOP_IMAGE: &[u8] = include_bytes!("../../build/program.elf");

/// Room to break a copy of the image's header in, to prove a bad one is
/// refused. A loader that only ever sees good input is a loader untested.
static mut BROKEN_IMAGE: [u8; 64] = [0; 64];

/// Room to break a segment in: the header and its program headers, with a
/// segment that claims more bytes than the file holds.
static mut TORN_IMAGE: [u8; 176] = [0; 176];

#[no_mangle]
pub extern "C" fn _start() -> ! {
    // The floating point unit the compiler assumes: SSE2 is baseline x86-64, so
    // any function here may contain a `movaps` or an `addss`, and without these
    // two CR4 bits the first one is an invalid opcode. This runs before
    // anything else, including the fault handler, because the fault handler is
    // Rust too and can contain one as well.
    match kernel::arch::enable_simd() {
        Ok(()) => boot::debug_print("simd: fxsr, sse and sse2 present, cr4 set\n"),
        Err(error) => {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    // The first instruction that matters: read the time stamp counter. Every
    // number printed below is measured against this one value.
    fault::install();
    fault::stage(0);
    let entry_ticks = boot::rdtsc();
    kernel_main(boot::hand_over(entry_ticks), entry_ticks)
}

/// FNV-1a, 64 bit. `build.sh` runs the same function over the same file, so the
/// hash printed at boot can be compared with the one printed at build time: a
/// frame that does not carry a change is not evidence about the change, and a
/// stale program image has already cost one wrong conclusion.
/// A program that is not the desktop, doing what a program does with a file:
/// open it by name, read it, print what came back, close it, then the
/// directory. It runs after the storage service has mounted a volume, because
/// a file API that answers before there is a volume answers nothing.
fn file_program(quiet: bool) {
    let user_code = 0x0000_0080_0000_0000usize;
    let user_stack = 0x0000_0080_0010_0000usize;
    let data_page = 0x0000_0080_0000_2000u64;
    let name = b"LIMINE~1.CON";
    // A name and a line for the writer to put on the volume, and a length for
    // the refusal: larger than any volume this system will be handed, so the
    // answer cannot depend on how much happens to be free.
    let written_name = b"NOTE.TXT";
    let written_text = b"lubb wrote this through a syscall\n";
    // A page of bytes, which is what the program has mapped to write from. On a
    // volume with room it lands; on one with less free space than that, the
    // writer must refuse it whole.
    // 3 KiB, not a page: the bytes come from the program's data page, and a
    // range that ran past it would be refused by the pointer check instead of
    // reaching the writer.
    let page = 3072usize;
    kernel::files::describe(name);
    let mut code = [0u8; 4096];
    let mut at = 0usize;
    // open(name, length) -> descriptor, read(descriptor, buffer, 64) -> bytes,
    // print the bytes, close(descriptor), list(buffer, 200) -> bytes, print.
    syscall_call(30, data_page + 0x100, name.len() as u64, data_page + 0x40, &mut code, &mut at);
    call_with_slot(31, data_page + 0x40, data_page + 0x200, 64, data_page + 0x48, &mut code, &mut at);
    print_slot(data_page + 0x200, data_page + 0x48, &mut code, &mut at);
    // The same descriptor, moved: seek to byte 46 (SEEK_SET) and read 11, which
    // is the second line of the file and nothing else.
    call_with_slot(34, data_page + 0x40, 46, 0, data_page + 0x50, &mut code, &mut at);
    call_with_slot(31, data_page + 0x40, data_page + 0x280, 11, data_page + 0x58, &mut code, &mut at);
    print_slot(data_page + 0x280, data_page + 0x58, &mut code, &mut at);
    call_with_slot(32, data_page + 0x40, 0, 0, data_page + 0x60, &mut code, &mut at);
    syscall_call(33, data_page + 0x300, 200, data_page + 0x68, &mut code, &mut at);
    print_slot(data_page + 0x300, data_page + 0x68, &mut code, &mut at);
    // The writer, through the same interface a browser would use: create a file
    // with bytes in it, open it again by name, read it back and print it, then
    // the two refusals - a name that is already taken, and a write that would
    // run the volume out of space.
    syscall_call4(
        36,
        data_page + 0x180,
        written_name.len() as u64,
        data_page + 0x1A0,
        written_text.len() as u64,
        data_page + 0x80,
        &mut code,
        &mut at,
    );
    syscall_call(30, data_page + 0x180, written_name.len() as u64, data_page + 0x88, &mut code, &mut at);
    call_with_slot(31, data_page + 0x88, data_page + 0x400, 64, data_page + 0x90, &mut code, &mut at);
    print_slot(data_page + 0x400, data_page + 0x90, &mut code, &mut at);
    call_with_slot(32, data_page + 0x88, 0, 0, data_page + 0x98, &mut code, &mut at);
    // The same name again: the writer must refuse it rather than replace it.
    syscall_call4(
        36,
        data_page + 0x180,
        written_name.len() as u64,
        data_page + 0x1A0,
        written_text.len() as u64,
        data_page + 0xA0,
        &mut code,
        &mut at,
    );
    // A write of more bytes than the volume has free: refused whole, before a
    // byte is written, so the file is exactly as it was.
    call_with_slot(35, data_page + 0x80, data_page + 0x400, page as u64, data_page + 0xB0, &mut code, &mut at);
    // Memory the program asks for and the kernel maps into its own space: the
    // address comes back, the first byte is written through it and printed, so
    // the page is proved writable from ring 3 and not merely handed over.
    emit(&[0x48, 0xC7, 0xC0], &37u32.to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xBF], &4096u64.to_le_bytes(), &mut code, &mut at);
    emit(&[0x0F, 0x05], &[], &mut code, &mut at);
    emit(&[0x48, 0xA3], &(data_page + 0xB8).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xA1], &(data_page + 0xB8).to_le_bytes(), &mut code, &mut at);
    emit(&[0xC6, 0x00, 0x7A], &[], &mut code, &mut at);
    emit(&[0x48, 0x89, 0xC7], &[], &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC6], &1u32.to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC0], &60u32.to_le_bytes(), &mut code, &mut at);
    emit(&[0x0F, 0x05], &[], &mut code, &mut at);
    syscall_call(0, 0, 0, data_page + 0x70, &mut code, &mut at);
    emit(&[0x0F, 0x0B], &[], &mut code, &mut at);

    let code_frame = kernel::memory::user_frame().expect("a frame for the file program's code");
    let data_frame = kernel::memory::user_frame().expect("a frame for the file program's data");
    let stack_frame = kernel::memory::user_frame().expect("a frame for the file program's stack");
    kernel::memory::fill_frame(code_frame, &code);
    // The name lives in the program's own page: the kernel is handed a pointer
    // into the program's memory, not a string of its own.
    // SAFETY: the data frame is the kernel's until the program runs.
    unsafe {
        let base = kernel::memory::direct(data_frame);
        for (index, byte) in name.iter().enumerate() {
            base.add(0x100 + index).write_volatile(*byte);
        }
        for (index, byte) in written_name.iter().enumerate() {
            base.add(0x180 + index).write_volatile(*byte);
        }
        for (index, byte) in written_text.iter().enumerate() {
            base.add(0x1A0 + index).write_volatile(*byte);
        }
    }
    let space = kernel::memory::build_kernel_space().expect("a space for the file program");
    kernel::memory::switch_to_root(space);
    for (address, frame, write, execute) in [
        (user_code, code_frame, false, true),
        (data_page as usize, data_frame, true, false),
        (user_stack, stack_frame, true, false),
    ] {
        if let Err(error) = kernel::memory::map_user_page(address, frame, write, execute) {
            boot::debug_print(error);
            // SAFETY: a mapping failure here is a kernel defect, not a program's.
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    boot::debug_print("file program: a program that is not the desktop enters ring 3\n");
    // SAFETY: its code, data and stack are mapped for ring 3 in its own space.
    unsafe { kernel::syscall::enter_user(user_code, user_stack + 4096 - 16) };
    kernel::memory::restore_root();
    boot::debug_print("file program: back in the kernel\n");
    let results = kernel::memory::read_frame(data_frame, 0x40, 0x80);
    let labels = [
        "file: open returned ",
        "file: read returned ",
        "file: seek returned ",
        "file: read after seek returned ",
        "file: close returned ",
        "file: list returned ",
        "file: exit ",
        "file: reserved ",
        "file: create returned ",
        "file: open of the new name returned ",
        "file: read back returned ",
        "file: close of the new name returned ",
        "file: create of a taken name returned ",
        "file: reserved ",
        "file: write of a page returned ",
        "file: memory map returned ",
    ];
    if !quiet {
        for (slot, chunk) in results.chunks(8).enumerate() {
        let mut value = 0u64;
        for (index, byte) in chunk.iter().enumerate() {
            value |= (*byte as u64) << (index * 8);
        }
            kernel::memory::print_line(labels[slot], value as usize, "");
        }
    }
    if !quiet {
        // The bytes the read returned, hashed: the same 64 bytes are hashed from
        // the image on the host, so "a read returned 64" becomes "these 64 bytes
        // are those 64 bytes".
        let read_bytes = kernel::memory::read_frame(data_frame, 0x200, 0x40);
        let after_seek = kernel::memory::read_frame(data_frame, 0x280, 0x0B);
        let mut text = abi::fmt::Buf::new();
        text.push_str("file: the 64 bytes read hash ")
            .push_hex(fnv1a(read_bytes))
            .push_str(", the 11 after the seek hash ")
            .push_hex(fnv1a(after_seek))
            .push_str("\n");
        boot::debug_print(text.as_str());
    }
    // What the disk driver carried to answer those calls, counted in the driver
    // itself: transfers completed, and bytes moved in each direction. A storage
    // path that answered six calls and moved 11 KiB is a different claim from one
    // that says "a read returned 64".
    let (transfers, bytes_in, bytes_out) = kernel::drivers::xhci::transfer_counts();
    let mut text = abi::fmt::Buf::new();
    text.push_str("usb: ")
        .push_u64(transfers as u64)
        .push_str(" transfers, ")
        .push_u64(bytes_in)
        .push_str(" bytes in, ")
        .push_u64(bytes_out)
        .push_str(" bytes out, after the file calls\n");
    boot::debug_print(text.as_str());
}

/// The window client, as a process: a space built and filled before it runs,
/// a thread whose root the scheduler loads on the switch, and a trampoline that
/// says who it is before it enters ring 3.
fn spawn_window_process(system: &mut kernel::ipc::System) {
    let user_code = 0x0000_0080_0000_0000usize;
    let user_stack = 0x0000_0080_0010_0000usize;
    let data_page = 0x0000_0080_0000_2000u64;
    // The surface this client draws into is the size the platform layer worked
    // out for this screen, not a number written here: the client fills it,
    // paints two bands in it and presents, and every one of those has to agree
    // with the size the kernel actually mapped. The bands sit a quarter and
    // three quarters of the way down, so a screenshot of a taller screen shows
    // them further apart.
    let (width, height) = kernel::windows::geometry().unwrap_or((
        kernel::windows::MIN_WIDTH,
        kernel::windows::MIN_HEIGHT,
    ));
    let surface_bytes = width * height * 4;
    let band_at = |rows: usize| kernel::windows::AT + (rows * width + width / 4) * 4;
    let mut code = [0u8; 4096];
    let mut at = 0usize;
    syscall_call(40, 0, 0, data_page + 0x40, &mut code, &mut at);
    call_with_slot(41, data_page + 0x40, 1, 0, data_page + 0x48, &mut code, &mut at);
    emit(&[0xFC], &[], &mut code, &mut at);
    emit(&[0x48, 0xBF], &(kernel::windows::AT as u64).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC1], &(surface_bytes as u32).to_le_bytes(), &mut code, &mut at);
    emit(&[0xB0, 0x5A], &[], &mut code, &mut at);
    emit(&[0xF3, 0xAA], &[], &mut code, &mut at);
    let band = band_at(height / 4);
    emit(&[0x48, 0xBF], &(band as u64).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC1], &4096u32.to_le_bytes(), &mut code, &mut at);
    emit(&[0xB0, 0xE7], &[], &mut code, &mut at);
    emit(&[0xF3, 0xAA], &[], &mut code, &mut at);
    call_with_slot(42, data_page + 0x40, 0, 0, data_page + 0x50, &mut code, &mut at);
    // A second frame, later: the program spins for a while and presents again
    // with a different band, so a compositor that is watching sees a change
    // that could only have happened while it was running.
    emit(&[0x48, 0xC7, 0xC1], &(40_000_000u32).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xFF, 0xC9, 0x75, 0xFB], &[], &mut code, &mut at);
    let band_two = band_at(height * 3 / 4);
    emit(&[0x48, 0xBF], &(band_two as u64).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC1], &4096u32.to_le_bytes(), &mut code, &mut at);
    emit(&[0xB0, 0x2A], &[], &mut code, &mut at);
    emit(&[0xF3, 0xAA], &[], &mut code, &mut at);
    call_with_slot(42, data_page + 0x40, 0, 0, data_page + 0x58, &mut code, &mut at);
    syscall_call(0, 0, 0, data_page + 0x60, &mut code, &mut at);
    emit(&[0x0F, 0x0B], &[], &mut code, &mut at);

    let code_frame = kernel::memory::user_frame().expect("a frame for the window program's code");
    let data_frame = kernel::memory::user_frame().expect("a frame for the window program's data");
    let stack_frame = kernel::memory::user_frame().expect("a frame for the window program's stack");
    kernel::memory::fill_frame(code_frame, &code);
    // The space is built and filled before the process exists: the root is
    // named, not assumed, which is what map_user_page_in is for.
    let space = kernel::memory::build_kernel_space().expect("a space for the window program");
    for (address, frame, write, execute) in [
        (user_code, code_frame, false, true),
        (data_page as usize, data_frame, true, false),
        (user_stack, stack_frame, true, false),
    ] {
        if let Err(error) = kernel::memory::map_user_page_in(space, address, frame, write, execute) {
            boot::debug_print(error);
            // SAFETY: a mapping failure here is a kernel defect.
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }
    kernel::memory::print_line("process: the window client has a space of its own at ", space, "");
    // SAFETY: the identity outlives the process and nothing else writes it.
    let identity = unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(CLIENT_IDENTITY);
        *slot = kernel::process::Identity {
            pid: 1,
            uid: 0,
            root: space,
            entry: user_code,
            stack_top: user_stack + 4096 - 16,
        };
        slot as *const kernel::process::Identity as usize
    };
    match system
        .sched
        .spawn_in(
            kernel::process::start as abi::thread::Entry,
            identity,
            space,
            (user_code, data_page as usize + 0x1000),
        )
    {
        Ok(slot) => kernel::memory::print_line("process: the window client is thread ", slot, ""),
        Err(_) => boot::debug_print("process: DEFECT, no thread for the window client\n"),
    }
}

static mut CLIENT_IDENTITY: kernel::process::Identity = kernel::process::Identity {
    pid: 0,
    uid: 0,
    root: 0,
    entry: 0,
    stack_top: 0,
};

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut index = 0;
    while index < bytes.len() {
        hash ^= bytes[index] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        index += 1;
    }
    hash
}


/// A buffer for the fixture reads, big enough for the largest fixture.
static mut FIXTURE_BUFFER: [u8; 16384] = [0; 16384];

/// Reads one range of one fixture through the filesystem, and prints what came
/// back and what it hashed to. The hash is the point: a read that returns the
/// right count of the wrong bytes passes every length check ever written.
fn fixture_read(name: &[u8], label: &str, offset: usize, length: usize) {
    let mut file = match kernel::files::open(name) {
        Ok(file) => file,
        Err(_) => {
            boot::debug_print("fixture: DEFECT, a fixture would not open\n");
            return;
        }
    };
    if offset > 0 {
        kernel::files::seek(&mut file, offset as i64, 0);
    }
    // SAFETY: one core, and the buffer is this function's alone while it runs.
    let buffer: &mut [u8] = unsafe {
        let whole: &mut [u8; 16384] = &mut *core::ptr::addr_of_mut!(FIXTURE_BUFFER);
        &mut whole[..length]
    };
    let got = kernel::files::read(&mut file, buffer);
    let hash = if got > 0 { fnv1a(&buffer[..got as usize]) } else { 0 };
    let mut text = abi::fmt::Buf::new();
    text.push_str("fixture: ")
        .push_str(unsafe { core::str::from_utf8_unchecked(name) })
        .push_str(" ")
        .push_str(label)
        .push_str(" offset ")
        .push_u64(offset as u64)
        .push_str(" length ")
        .push_u64(length as u64)
        .push_str(" got ")
        .push_u64(got as u64)
        .push_str(" hash ")
        .push_hex(hash)
        .push_str("\n");
    boot::debug_print(text.as_str());
}

/// The read cases: the whole file, its first bytes, a range that crosses a
/// sector boundary, one that crosses a cluster boundary, its last bytes, a read
/// that runs past the end, and a read that starts at the end. Each is hashed, so
/// the expected bytes and the bytes the driver returned are compared as bytes.
fn fixture_tests() {
    file_rights_check();
    window_rights_check();
    transfer_check();
    capability_checks();
    capability_cost_check();
    security_tests();
    persistence_test();
    names_test();
    let names: [&[u8]; 8] = [
        b"FIXEMPTY.BIN",
        b"FIX1.BIN",
        b"FIX100.BIN",
        b"FIX511.BIN",
        b"FIX512.BIN",
        b"FIX513.BIN",
        b"FIX4096.BIN",
        b"FIX9000.BIN",
    ];
    for name in names {
        // The whole file first: its length is what the other cases are built on.
        fixture_read(name, "whole", 0, 16384);
        let size = kernel::files::size_of(name);
        if size == 0 {
            continue;
        }
        for (label, offset, length) in [
            ("first64", 0usize, 64usize),
            ("cross_sector", 480, 64),
            ("cross_cluster", 992, 64),
            ("last16", size.saturating_sub(16), 16),
            ("past_eof", size.saturating_sub(8), 16),
            ("at_eof", size, 16),
        ] {
            if offset >= size && label != "at_eof" {
                continue;
            }
            fixture_read(name, label, offset, length);
        }
    }
}


/// The four the review found missing, plus the full-table path: an attempt to
/// escalate during a transfer, an object destroyed at the last close, a process
/// that holds no handle reaching one, and a process that ends giving its
/// handles back.
fn capability_checks() {
    use abi::ipc::Rights;
    let mut ipc = kernel::ipc::Ipc::new();
    if ipc.new_process(1, 0).is_err() {
        boot::debug_print("cap: DEFECT, no second process\n");
        return;
    }
    // Escalation: ask for everything through a handle narrowed to reading. The
    // receiver gets the intersection, which is reading.
    let window = match ipc.create_window(0) {
        Ok(handle) => handle,
        Err(_) => return,
    };
    // Reading and the right to hand it on, and nothing else: the transfer asks
    // for everything and must get this.
    let narrowed = match ipc.attenuate(0, window, Rights::MAP_READ.union(Rights::TRANSFER)) {
        Ok(handle) => handle,
        Err(_) => return,
    };
    let received = match ipc.transfer(0, narrowed, 1, Rights::ALL) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("cap: DEFECT, the narrowed transfer failed\n");
            return;
        }
    };
    let escalated = ipc.window(1, received, Rights::MAP_WRITE).is_ok();
    kernel::memory::print_line("cap: escalation during transfer succeeded ", escalated as usize, "");

    // A process whose table is empty cannot reach the object by its number,
    // even at uid zero: the number is not authority, the entry is.
    let _ = ipc.new_process(3, 0);
    let guessed = ipc.window(3, window, Rights::MAP_READ).is_err();
    kernel::memory::print_line("cap: a process with no handle is refused ", guessed as usize, "");

    // Process termination: the second process gives its handles back and the
    // reference count returns to what the sender alone holds.
    let before = ipc.refs_of(0, narrowed).unwrap_or(0);
    let closed = ipc.close_all(1);
    let after = ipc.refs_of(0, narrowed).unwrap_or(0);
    kernel::memory::print_line("cap: the ending process gave up handles ", closed, "");
    kernel::memory::print_line(
        "cap: the reference count came back to the sender alone ",
        (after + 1 == before) as usize,
        "",
    );

    // The last close destroys the object: nothing names it afterwards.
    let _ = ipc.close(0, narrowed);
    let gone = ipc.refs_of(0, narrowed).is_none();
    kernel::memory::print_line("cap: the object is gone at the last close ", gone as usize, "");

    // A thread ending in one process leaves another process's table alone.
    // This is the defect that made a service's exit take the boot's handles
    // with it: close_all is per process, and this is the check that says so.
    if ipc.new_process(4, 0).is_err() {
        return;
    }
    let survivor = match ipc.create_window(0) {
        Ok(handle) => handle,
        Err(_) => return,
    };
    let _ = ipc.close_all(4);
    let survived = ipc.window(0, survivor, Rights::MAP_READ).is_ok();
    kernel::memory::print_line(
        "cap: another process ending left this one's handle working ",
        survived as usize,
        "",
    );
    // The surface goes back: the window table holds four and the tests that run
    // after this one make surfaces of their own.
    let _ = ipc.close(0, survivor);
    let _ = ipc.close(0, window);

    // A full receiver table refuses the transfer before taking a reference.
    let mut full = kernel::ipc::Ipc::new();
    if full.new_process(2, 0).is_err() {
        return;
    }
    // A file stands in for the object here: the window table is global and the
    // checks above have taken most of it.
    let source = match full.install_file(0, kernel::files::CLOSED, Rights::READ.union(Rights::TRANSFER)) {
        Ok(handle) => handle,
        Err(_) => return,
    };
    // Eight transfers of the same object fill the receiver's table: each one
    // installs a handle of its own there.
    let mut filled = 0;
    for _ in 0..8 {
        if full
            .transfer(0, source, 2, Rights::MAP_READ.union(Rights::TRANSFER))
            .is_err()
        {
            break;
        }
        filled += 1;
    }
    let refs_before = full.refs_of(0, source).unwrap_or(0);
    let refused = full.transfer(0, source, 2, Rights::MAP_READ).is_err();
    let refs_after = full.refs_of(0, source).unwrap_or(0);
    kernel::memory::print_line("cap: the receiver's table was filled to ", filled, "");
    kernel::memory::print_line("cap: a transfer into a full table is refused ", refused as usize, "");
    kernel::memory::print_line(
        "cap: and it left the references alone ",
        (refs_before == refs_after) as usize,
        "",
    );
}

/// A file written by one boot, found by the next.
///
/// The filesystem is only end to end when the bytes leave the machine: a write
/// that lands in a cache the kernel owns and is read back from that cache proves
/// nothing. So this writes a file once, and on the boot after it looks for it -
/// the disk, and the volume on it, is the only place the content can be. The
/// image on the host is checked with mtools after the boot, which is the check
/// that does not come from the code that wrote it.
/// What the reader makes of names that are not 8.3, and of a file inside a
/// directory.
///
/// Three names on the volume, each a different way of naming a file: an 8.3
/// name at the root, a long name at the root written by Limine's own tooling,
/// and a long name inside a subdirectory. The first is the control - if it does
/// not open, the volume is not mounted and the other two say nothing. The
/// numbers printed are bytes read, so a name that opens but resolves to the
/// wrong entry reads the wrong length. Before long names were read, the second
/// and third were refused when the name was parsed, before the disk was
/// touched: 0xea each, which is the "before" of this measurement.
/// The image's root has no long-named file of its own - LONGNAME.TXT there is
/// 8.3 - so the root long name is limine.conf, whose 0x0F entry the boot
/// tooling wrote and whose checksum is therefore not this kernel's own.
fn names_test() {
    for (label, name) in [
        ("fs: 8.3 name at the root, bytes ", &b"LONGNAME.TXT"[..]),
        ("fs: long name at the root, bytes ", &b"limine.conf"[..]),
        ("fs: long name in a directory, bytes ", &b"SUB/a long name.txt"[..]),
    ] {
        match kernel::files::open(name) {
            Ok(mut file) => {
                /* Bigger than any of the three files, so the number printed is
                 * the length the name resolved to and not the buffer's. */
                let mut buffer = [0u8; 256];
                let got = kernel::files::read(&mut file, &mut buffer);
                kernel::memory::print_line(label, got as usize, "");
            }
            Err(error) => kernel::memory::print_line(label, error as usize, ""),
        }
    }
}

fn persistence_test() {
    const NAME: &[u8] = b"WRITTEST.TXT";
    const CONTENT: &[u8] = b"lubb wrote this sector by sector\n";
    match kernel::files::open(NAME) {
        Ok(mut file) => {
            let mut buffer = [0u8; 64];
            let got = kernel::files::read(&mut file, &mut buffer[..CONTENT.len()]);
            let same = got as usize == CONTENT.len() && &buffer[..CONTENT.len()] == CONTENT;
            kernel::memory::print_line("fs: the file an earlier boot wrote is there, ", same as usize, "");
            kernel::memory::print_line("fs: its bytes, as read back ", got as usize, "");
        }
        Err(_) => match kernel::files::create(NAME, CONTENT) {
            Ok(_) => {
                // Opened again rather than read from the handle that created it:
                // a created file's position is its end, and a read there is zero
                // bytes whatever the disk holds. The second open is also the
                // first proof that the directory entry exists.
                match kernel::files::open(NAME) {
                    Ok(mut file) => {
                        let mut back = [0u8; 64];
                        let got = kernel::files::read(&mut file, &mut back[..CONTENT.len()]);
                        let same =
                            got as usize == CONTENT.len() && &back[..CONTENT.len()] == CONTENT;
                        kernel::memory::print_line(
                            "fs: wrote a file for the next boot and read it back, ",
                            same as usize,
                            "",
                        );
                        kernel::memory::print_line("fs: the bytes that came back ", got as usize, "");
                    }
                    Err(error) => kernel::memory::print_line(
                        "fs: DEFECT, the file was written and cannot be opened, ",
                        error as usize,
                        "",
                    ),
                }
            }
            Err(error) => kernel::memory::print_line(
                "fs: DEFECT, the write failed with ",
                error as usize,
                "",
            ),
        },
    }
}

/// The mandatory security tests, numbered as the specification numbers them.
///
/// The other checks print most of the eighteen already - a process refused
/// another's handle, a guessed handle, a read-only handle refused a write, a
/// denied write that left the object alone, no escalation through a transfer,
/// attenuation, a transfer without TRANSFER, the receiver's handle outliving the
/// sender's, the object gone at the last close, a refused transfer that leaked
/// nothing, a process with no handle refused, a map without the right, a dying
/// process's handles released. What is left is here, one line each: the number,
/// what was asked, and the answer.
fn security_tests() {
    use abi::ipc::Rights;

    // 10. A stale handle never reaches a newly allocated object. The slot is
    // reused and the generation is not, so the old number names nothing.
    let mut ipc = kernel::ipc::Ipc::new();
    let stale = match kernel::files::open(b"FIX1.BIN") {
        Ok(file) => ipc.install_file(0, file, Rights::READ).unwrap_or(0),
        Err(_) => 0,
    };
    let _ = ipc.close(0, stale);
    let fresh = match kernel::files::open(b"FIX1.BIN") {
        Ok(file) => ipc.install_file(0, file, Rights::READ).unwrap_or(0),
        Err(_) => 0,
    };
    let stale_refused = ipc.file_mut(0, stale, Rights::READ).is_err();
    kernel::memory::print_line(
        "test: 10 the stale handle names nothing after its slot was reused ",
        (stale_refused && stale != fresh) as usize,
        "",
    );
    kernel::memory::print_line(
        "test: 10 the handle at that slot is a different number and works ",
        ipc.file_mut(0, fresh, Rights::READ).is_ok() as usize,
        "",
    );

    // 12. A refused allocation leaves the table consistent: every handle that
    // was made before the refusal still closes, and the table takes another
    // handle afterwards.
    let mut full = kernel::ipc::Ipc::new();
    let mut installed = 0;
    while installed < 16 {
        let file = match kernel::files::open(b"FIX1.BIN") {
            Ok(file) => file,
            Err(_) => break,
        };
        if full.install_file(0, file, Rights::READ).is_err() {
            break;
        }
        installed += 1;
    }
    kernel::memory::print_line("test: 12 the table filled at ", installed, "");
    let closed = full.close_all(0);
    kernel::memory::print_line(
        "test: 12 every handle made before the refusal closes ",
        (closed == installed) as usize,
        "",
    );
    let reinstall = match kernel::files::open(b"FIX1.BIN") {
        Ok(file) => full.install_file(0, file, Rights::READ).is_ok(),
        Err(_) => false,
    };
    kernel::memory::print_line("test: 12 the table takes a handle again ", reinstall as usize, "");

    // 15. A surface's owner is the process that asked for it. The call takes no
    // owner, so the only way to get this wrong is to read one from somewhere
    // else; a uid-1 process is here to show the two are different.
    let mut owners = kernel::ipc::Ipc::new();
    let _ = owners.new_process(1, 1);
    let mine = match owners.create_window(0) {
        Ok(handle) => owners.window(0, handle, Rights::MAP_READ).unwrap_or(usize::MAX),
        Err(_) => usize::MAX,
    };
    let theirs = match owners.create_window(1) {
        Ok(handle) => owners.window(1, handle, Rights::MAP_READ).unwrap_or(usize::MAX),
        Err(_) => usize::MAX,
    };
    kernel::memory::print_line(
        "test: 15 a surface made by uid 0 records uid 0 ",
        (mine != usize::MAX && kernel::windows::owner(mine) == 0) as usize,
        "",
    );
    kernel::memory::print_line(
        "test: 15 a surface made by uid 1 records uid 1, and nothing passed a number ",
        (theirs != usize::MAX && kernel::windows::owner(theirs) == 1) as usize,
        "",
    );

    // 17. Filesystem authority is the handle in this process's table. Another
    // process with the same number and no handle is refused, which is what a
    // global table would not do.
    let mut per_handle = kernel::ipc::Ipc::new();
    let _ = per_handle.new_process(1, 0);
    let held = match kernel::files::open(b"FIX100.BIN") {
        Ok(file) => per_handle.install_file(0, file, Rights::READ).unwrap_or(0),
        Err(_) => 0,
    };
    let stranger_reads = per_handle.file_mut(1, held, Rights::READ).is_ok();
    kernel::memory::print_line(
        "test: 17 the same number in another process is refused ",
        (!stranger_reads) as usize,
        "",
    );
    kernel::memory::print_line(
        "test: 17 and the process holding the handle reads it ",
        per_handle.file_mut(0, held, Rights::READ).is_ok() as usize,
        "",
    );
}

/// What the capability model costs, measured rather than asserted.
///
/// Every figure is a TSC delta around one call, repeated, reported as the median
/// and the 95th percentile of the samples. The TSC here is emulated, so the
/// absolute numbers are the emulator's and not the hardware's. What survives the
/// emulator is the ratio between a check and the loop that carries it, which is
/// why every figure is printed next to a baseline taken in the same loop with
/// nothing in it.
fn capability_cost_check() {
    use abi::ipc::Rights;
    let mut ipc = kernel::ipc::Ipc::new();
    let window = match ipc.create_window(0) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("cost: DEFECT, no surface to measure\n");
            return;
        }
    };
    let file = match kernel::files::open(b"FIX100.BIN") {
        Ok(file) => file,
        Err(_) => {
            boot::debug_print("cost: DEFECT, no fixture to measure\n");
            return;
        }
    };
    let file_handle = match ipc.install_file(0, file, Rights::READ.union(Rights::TRANSFER)) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("cost: DEFECT, the file handle was not installed\n");
            return;
        }
    };
    // A handle narrowed to reading, so that the refusal below is a refusal of
    // the right and not of the number.
    let narrowed = match ipc.attenuate(0, window, Rights::MAP_READ) {
        Ok(handle) => handle,
        Err(_) => window,
    };
    let mut receiver = match ipc.new_process(1, 0) {
        Ok(process) => process,
        Err(_) => {
            boot::debug_print("cost: DEFECT, no second process to transfer into\n");
            return;
        }
    };
    let _ = receiver;
    receiver = 1;

    measure("cost: the loop with nothing in it, median ticks ", || {});
    measure("cost: a permitted window map check, median ticks ", || {
        let _ = ipc.window(0, window, Rights::MAP_READ);
    });
    measure("cost: a refused window map check, median ticks ", || {
        let _ = ipc.window(0, narrowed, Rights::MAP_WRITE);
    });
    measure("cost: a permitted file read check, median ticks ", || {
        let _ = ipc.file_mut(0, file_handle, Rights::READ);
    });
    // A refused file write is deliberately not measured here. Its refusal path
    // prints which check refused and the numbers it compared, six lines to the
    // serial port, and a loop that includes the serial port measures the serial
    // port. The refused window map below is the same resolve and the same rights
    // comparison with nothing printed, which is why it is the one that stands
    // for what a refusal costs.
    // The transfer, with the receiver's table emptied before each sample: the
    // eight steps include the receiver's slot, so a table with no room would
    // measure a refusal.
    measure("cost: a handle across processes, median ticks ", || {
        let _ = ipc.close_all(1);
        let _ = ipc.transfer(0, window, 1, Rights::MAP_READ);
    });
}

/// Runs `work` a fixed number of times and prints the median, the 95th
/// percentile and the smallest of the TSC deltas around one call.
fn measure<F: FnMut()>(label: &str, mut work: F) {
    const SAMPLES: usize = 256;
    let mut ticks = [0u64; SAMPLES];
    // Sixteen calls before anything is recorded: the first call through a path
    // pays for caches and branch prediction, and it is not what the steady state
    // costs.
    for _ in 0..16 {
        work();
    }
    for sample in ticks.iter_mut() {
        let start = kernel::boot::rdtsc();
        work();
        *sample = kernel::boot::rdtsc().wrapping_sub(start);
    }
    // Insertion sort: 256 samples, once each, at boot.
    for index in 1..SAMPLES {
        let value = ticks[index];
        let mut at = index;
        while at > 0 && ticks[at - 1] > value {
            ticks[at] = ticks[at - 1];
            at -= 1;
        }
        ticks[at] = value;
    }
    kernel::memory::print_line(label, ticks[SAMPLES / 2] as usize, "");
    kernel::memory::print_line("cost: the same, p95 ticks ", ticks[SAMPLES * 95 / 100] as usize, "");
    kernel::memory::print_line("cost: the same, smallest ticks ", ticks[0] as usize, "");
}

/// Proves the transfer: a handle crosses a process boundary through the one
/// operation that is allowed to move it, with rights that can only narrow, and
/// with nothing left behind when it is refused.
fn transfer_check() {
    use abi::ipc::Rights;
    let mut ipc = kernel::ipc::Ipc::new();
    // A second process, same uid: the capability is what is being tested, and
    // the uid comparison is the thing this work removes.
    if ipc.new_process(1, 0).is_err() {
        boot::debug_print("ipc: DEFECT, no second process\n");
        return;
    }
    let window = match ipc.create_window(0) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("ipc: DEFECT, no window to transfer\n");
            return;
        }
    };
    let before = ipc.refs_of(0, window).unwrap_or(0);
    let received = match ipc.transfer(0, window, 1, Rights::MAP_READ) {
        Ok(handle) => handle,
        Err(error) => {
            kernel::memory::print_line(
                "ipc: DEFECT, the transfer failed with ",
                kernel::syscall::error_code(error) as usize,
                "",
            );
            return;
        }
    };
    kernel::memory::print_line("ipc: a handle crossed into another process ", 1, "");
    let readable = ipc.window(1, received, Rights::MAP_READ).is_ok();
    kernel::memory::print_line("ipc: the receiver maps it read-only ", readable as usize, "");
    let writable = match ipc.window(1, received, Rights::MAP_WRITE) {
        Ok(_) => 0,
        Err(error) => kernel::syscall::error_code(error),
    };
    kernel::memory::print_line(
        "ipc: the receiver's writable map, -13 is EACCES ",
        writable as usize,
        "",
    );
    // The sender gives up its own handle: the receiver's must keep working,
    // because the object is still referenced.
    let _ = ipc.close(0, window);
    let still_works = ipc.window(1, received, Rights::MAP_READ).is_ok();
    kernel::memory::print_line(
        "ipc: the sender's close left the receiver's handle working ",
        still_works as usize,
        "",
    );
    // Without TRANSFER the handle cannot leave, and nothing is left behind.
    let second = ipc.create_window(0).unwrap_or(window);
    let narrowed = match ipc.attenuate(0, second, Rights::MAP_READ) {
        Ok(handle) => handle,
        Err(_) => second,
    };
    let refs_before_refusal = ipc.refs_of(0, narrowed).unwrap_or(0);
    let refused = match ipc.transfer(0, narrowed, 1, Rights::MAP_READ) {
        Ok(_) => 0,
        Err(error) => kernel::syscall::error_code(error),
    };
    kernel::memory::print_line(
        "ipc: a transfer without TRANSFER, -13 is EACCES ",
        refused as usize,
        "",
    );
    let refs_after = ipc.refs_of(0, narrowed).unwrap_or(0);
    kernel::memory::print_line(
        "ipc: the refused transfer left the references alone ",
        (refs_before_refusal == refs_after) as usize,
        "",
    );
    let _ = before;
    // Its surfaces go back for the same reason: four slots, and the checks that
    // run after this one need them.
    let _ = ipc.close(1, received);
    let _ = ipc.close(0, narrowed);
    let _ = ipc.close(0, second);
}

/// Proves the window boundary: a surface is an object, its owner is the
/// process the kernel says is running rather than an argument, and mapping it
/// writable needs the right to write it. A handle narrowed to MAP_READ maps the
/// window for reading and is refused a writable map with EACCES.
fn window_rights_check() {
    let mut ipc = kernel::ipc::Ipc::new();
    let handle = match ipc.create_window(0) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("window: DEFECT, the surface was not made\n");
            return;
        }
    };
    let read_only = match ipc.attenuate(0, handle, abi::ipc::Rights::MAP_READ) {
        Ok(narrowed) => narrowed,
        Err(_) => {
            boot::debug_print("window: DEFECT, the handle was not narrowed\n");
            return;
        }
    };
    let refused = match ipc.window(0, read_only, abi::ipc::Rights::MAP_WRITE) {
        Ok(_) => 0,
        Err(error) => kernel::syscall::error_code(error),
    };
    kernel::memory::print_line(
        "window: a writable map through a MAP_READ handle, -13 is EACCES ",
        refused as usize,
        "",
    );
    let allowed = match ipc.window(0, read_only, abi::ipc::Rights::MAP_READ) {
        Ok(_) => 1,
        Err(_) => 0,
    };
    kernel::memory::print_line("window: a read map through the same handle ", allowed, "");
    // A handle one generation on from a real one: the same slot, and not the
    // number this table issued. This is what guessing a handle looks like.
    let guessed = match ipc.window(0, handle.wrapping_add(1 << 4), abi::ipc::Rights::MAP_READ) {
        Ok(_) => 0,
        Err(error) => kernel::syscall::error_code(error),
    };
    kernel::memory::print_line(
        "window: a handle this process does not hold, -9 is EBADF ",
        guessed as usize,
        "",
    );
    // The last handle goes, so the surface goes: the window table holds four and
    // the checks that run after this one need a slot.
    let _ = ipc.close(0, read_only);
    let _ = ipc.close(0, handle);
}

/// Proves that the authority to write a file is the rights on the handle and not
/// a flag in the filesystem, and it runs here because here the volume is known
/// to be mounted: the fixture reads just below are what prove it.
///
/// It builds its own handle table rather than using the boot's system, which is
/// created later: the question is what a handle decides, and a table of its own
/// answers that without depending on where in the boot this runs.
fn file_rights_check() {
    let mut ipc = kernel::ipc::Ipc::new();
    let file = match kernel::files::open(b"FIX100.BIN") {
        Ok(file) => file,
        Err(error) => {
            kernel::memory::print_line(
                "files: the rights check needs the fixture, open said ",
                error as usize,
                "",
            );
            return;
        }
    };
    let handle = match ipc.install_file(0, file, abi::ipc::Rights::READ) {
        Ok(handle) => handle,
        Err(_) => {
            boot::debug_print("files: DEFECT, the handle was not installed\n");
            return;
        }
    };
    let mut before = [0u8; 1];
    let read = match ipc.file_mut(0, handle, abi::ipc::Rights::READ) {
        Ok(file) => kernel::files::read(file, &mut before),
        Err(_) => -1,
    };
    kernel::memory::print_line("files: a read through a READ handle ", read as usize, "");
    let refused = match ipc.file_mut(0, handle, abi::ipc::Rights::WRITE) {
        Ok(_) => 0,
        Err(error) => kernel::syscall::error_code(error),
    };
    kernel::memory::print_line(
        "files: a write through a READ handle, 0 is a DEFECT and -13 is EACCES ",
        refused as usize,
        "",
    );
    let mut after = [0u8; 1];
    let unchanged = match kernel::files::open(b"FIX100.BIN") {
        Ok(mut file) => kernel::files::read(&mut file, &mut after) == 1 && after == before,
        Err(_) => false,
    };
    kernel::memory::print_line(
        "files: the byte on the volume after the refused write is unchanged ",
        unchanged as usize,
        "",
    );
}

/// A sector read straight off the device, hashed, and printed. This is the block
/// device, not the filesystem: the sectors it reads are outside the filesystem,
/// so nothing above can have produced them.
fn sector_read(lba: u64, label: &str) {
    let mut sector = [0u8; 512];
    let ok = kernel::drivers::xhci::disk_sector(lba, &mut sector);
    let mut text = abi::fmt::Buf::new();
    text.push_str("sector: ")
        .push_str(label)
        .push_str(" lba ")
        .push_u64(lba)
        .push_str(" read ")
        .push_u64(if ok { 1 } else { 0 });
    if ok {
        text.push_str(" hash ").push_hex(fnv1a(&sector));
    }
    text.push_str("\n");
    boot::debug_print(text.as_str());
}

/// The raw block-device cases: eight sectors of a pattern that changes every
/// sector, the same eight read consecutively into one buffer, the image's last
/// sector, and two reads that are out of range and must be refused rather than
/// answered with something.
fn raw_sector_tests() {
    if !kernel::drivers::xhci::disk_present() {
        boot::debug_print("sector: no USB disk, the raw sector cases did not run\n");
        return;
    }
    let first = 130000u64;
    for index in 0..8u64 {
        sector_read(first + index, "one");
    }
    // Consecutive: the same eight sectors, read in order into one buffer.
    let mut together = [0u8; 8 * 512];
    let mut read = 0u64;
    for index in 0..8usize {
        let mut sector = [0u8; 512];
        if kernel::drivers::xhci::disk_sector(first + index as u64, &mut sector) {
            together[index * 512..(index + 1) * 512].copy_from_slice(&sector);
            read += 1;
        }
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("sector: consecutive lba ")
        .push_u64(first)
        .push_str(" read ")
        .push_u64(read)
        .push_str(" hash ")
        .push_hex(if read == 8 { fnv1a(&together) } else { 0 })
        .push_str("\n");
    boot::debug_print(text.as_str());
    // The boundary: the last sector of the device.
    let sectors = kernel::drivers::xhci::disk_sectors();
    sector_read(sectors.saturating_sub(1), "last");
    // And two that are not there.
    sector_read(sectors, "past_end");
    sector_read(0xffff_ffff, "far");
}

fn kernel_main(handover: boot::Handover, entry_ticks: u64) -> ! {
    let screen = &handover.framebuffer;
    fault::set_screen(screen);
    // The window layer sizes a surface against the screen, so it hears the
    // screen's size before anything can ask for one.
    kernel::windows::set_screen(screen.width, screen.height);
    // Which boot this is, as a fact: the command line the bootloader answered
    // with, or that it answered nothing. A flag that quietly did nothing would
    // be worse than a slow boot, so the boot says which kind it is before it
    // decides anything.
    match boot::command_line() {
        Some(line) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("boot: the command line is \"").push_str(line).push_str("\"\n");
            boot::debug_print(text.as_str());
        }
        None => boot::debug_print(
            "boot: the command line response was null - the bootloader did not answer that request\n",
        ),
    }
    if boot::skip_self_tests() {
        boot::debug_print("boot: the self-tests are skipped by the command line\n");
    } else {
        boot::debug_print("boot: the self-tests run\n");
    }
    // What the kernel actually embedded, before anything else happens. Compare
    // this number with the one `build.sh` prints for the program it just built.
    {
        let mut line = abi::fmt::Buf::new();
        line.push_str("desktop image: ")
            .push_u64(fnv1a(DESKTOP_IMAGE))
            .push_str(" (fnv-1a 64), ")
            .push_u64(DESKTOP_IMAGE.len() as u64)
            .push_str(" bytes\n");
        boot::debug_print(line.as_str());
    }
    // SAFETY: written once, before the programs that read it are loaded.
    unsafe {
        SCREEN_FORMAT = [
            screen.width as u64,
            screen.height as u64,
            screen.stride() as u64,
            screen.format.red.shift as u64 | (screen.format.red.max as u64) << 8,
            screen.format.green.shift as u64 | (screen.format.green.max as u64) << 8,
            screen.format.blue.shift as u64 | (screen.format.blue.max as u64) << 8,
            screen.format.bytes_per_pixel as u64,
        ];
        SCREEN_PAGES =
            (screen.stride() * screen.height as usize + elf::PAGE as usize - 1) / elf::PAGE as usize;
    }
    // The design size is the program's business now: it asks the machine page
    // for the screen it was given. The kernel only needs to know the pixels are
    // there at all.
    if screen.width != 1280 || screen.height != 800 {
        boot::debug_print("screen: not the design size; the program places itself\n");
    }

    // The frame allocator, from the map the bootloader handed over. A map
    // that cannot be used is a fault, not a warning: a kernel that does not
    // know what memory it owns will corrupt something later and report it
    // somewhere unrelated.
    let frames = match kernel::memory::init(&handover) {
        Ok(stats) => stats,
        Err(message) => {
            boot::debug_print(message);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    {
        let mut line = abi::fmt::Buf::new();
        line.push_str("frames: ")
            .push_u64(frames.total as u64)
            .push_str(" total, ")
            .push_u64(frames.free as u64)
            .push_str(" free, ")
            .push_u64(frames.used as u64)
            .push_str(" used, ")
            .push_u64(frames.reserved as u64)
            .push_str(" reserved\n");
        boot::debug_print(line.as_str());
    }

    // Walk the tables the CPU is running on, before taking them over.
    let walk_ok = kernel::memory::walk_check(&handover);
    if !walk_ok {
        boot::debug_print("memory: the walker disagrees with the hardware\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }

    // What the firmware says about interrupts, read now because the ACPI
    // tables may sit above the top of RAM and only the bootloader's direct map
    // reaches them.
    // Step 1 of the takeover: run on an identical copy of the live root. No
    // translation changes, so this proves the switch mechanism itself.
    match kernel::memory::switch_to_copy(&handover) {
        Ok(_old) => {
            boot::debug_print("switch: loaded, the machine is still running\n");
            if !kernel::memory::walk_check(&handover) {
                boot::debug_print("switch: the copy does not describe the same addresses\n");
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
            boot::debug_print("switch: the copy describes the same three addresses\n");
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // Step 2: our own tables for the image, the direct map and the framebuffer.
    match kernel::memory::take_over(&handover) {
        Ok(()) => {
            if !kernel::memory::walk_check(&handover) {
                boot::debug_print("takeover: the walker disagrees after the switch\n");
                unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
            }
            boot::debug_print("takeover: the machine runs on our tables\n");
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // What the allocator thinks, now that the tables are ours.
    {
        let mut line = abi::fmt::Buf::new();
        let stats = kernel::memory::stats();
        line.push_str("memory after takeover: ")
            .push_u64(stats.total as u64)
            .push_str(" total, ")
            .push_u64(stats.free as u64)
            .push_str(" free, ")
            .push_u64(stats.used as u64)
            .push_str(" used, ")
            .push_u64(stats.reserved as u64)
            .push_str(" reserved\n");
        boot::debug_print(line.as_str());
    }

    // What the firmware says about interrupts. The BIOS area and the ACPI
    // tables are not RAM and are not in the direct map, so each range is
    // reached through a device window of our own address space.
    let reach = |physical: usize, len: usize| {
        let pages = (len + 0xFFF) / 4096 + 1;
        kernel::memory::map_mmio(physical & !0xFFF, pages)
            .ok()
            .map(|base| base + (physical & 0xFFF))
    };
    let machine = match kernel::arch::acpi::discover(reach, handover.rsdp as usize) {
        Some(machine) => {
            kernel::memory::print_line("acpi: MADT at ", machine.madt as usize, "");
            match machine.ioapic {
                Some((address, base)) => {
                    kernel::memory::print_line("acpi: IOAPIC at ", address as usize, "");
                    let mut line = abi::fmt::Buf::new();
                    line.push_str("acpi: gsi base ")
                        .push_u64(base as u64)
                        .push_str("\n");
                    boot::debug_print(line.as_str());
                }
                None => boot::debug_print("acpi: no IOAPIC in the table\n"),
            }
            machine
        }
        None => {
            boot::debug_print("acpi: no MADT, so no interrupt routing\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };

    // The legacy interrupt controllers are masked and the APIC pair is up. No
    // line is routed yet: this step only proves the hardware answers.
    let apic = match kernel::arch::apic::init(&machine) {
        Ok(apic) => {
            let mut line = abi::fmt::Buf::new();
            line.push_str("apic: id ")
                .push_u64(apic.id as u64)
                .push_str(", version ")
                .push_u64(apic.version as u64);
            match &apic.ioapic {
                Some(ioapic) => {
                    line.push_str(", ioapic version ")
                        .push_u64(ioapic.version() as u64)
                        .push_str(", ")
                        .push_u64(ioapic.entries() as u64)
                        .push_str(" lines");
                }
                None => {
                    line.push_str(", no ioapic");
                }
            }
            line.push_str("; 8259 masked, every line masked\n");
            boot::debug_print(line.as_str());
            let mut line = abi::fmt::Buf::new();
            line.push_str("irq1 -> gsi ")
                .push_u64(machine.gsi[1] as u64)
                .push_str(", irq12 -> gsi ")
                .push_u64(machine.gsi[12] as u64)
                .push_str("\n");
            boot::debug_print(line.as_str());
            apic
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    };
    // Route the two device lines: IRQ1 (keyboard) and IRQ12 (mouse), edge
    // triggered, active high, fixed delivery, to this CPU's local APIC.
    kernel::core::interrupts::set_screen(screen.width as i32, screen.height as i32);
    if let Some(ioapic) = &apic.ioapic {
        ioapic.route(
            machine.gsi[1],
            kernel::core::interrupts::KEYBOARD_VECTOR,
            apic.id,
            false,
        );
        ioapic.route(
            machine.gsi[12],
            kernel::core::interrupts::MOUSE_VECTOR,
            apic.id,
            false,
        );
        let mut line = abi::fmt::Buf::new();
        line.push_str("ioapic: gsi ")
            .push_u64(machine.gsi[1] as u64)
            .push_str(" -> vector ")
            .push_u64(kernel::core::interrupts::KEYBOARD_VECTOR as u64)
            .push_str(", gsi ")
            .push_u64(machine.gsi[12] as u64)
            .push_str(" -> vector ")
            .push_u64(kernel::core::interrupts::MOUSE_VECTOR as u64)
            .push_str(", edge, active high, fixed, cpu ")
            .push_u64(apic.id as u64)
            .push_str("\n");
        boot::debug_print(line.as_str());
    } else {
        boot::debug_print("ioapic: nothing to route with\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }

    // The timer, calibrated against the same clock the frame readout uses.
    match apic.start_timer(
        1000,
        kernel::core::interrupts::TIMER_VECTOR,
        handover.timing.ticks_per_millisecond().unwrap_or(1_000_000),
    ) {
        Ok(frequency) => {
            let mut line = abi::fmt::Buf::new();
            line.push_str("timer: ")
                .push_u64(frequency as u64)
                .push_str(" counts a second at divide 16, vector 32, 1000 hz\n");
            boot::debug_print(line.as_str());
        }
        Err(error) => {
            boot::debug_print(error);
            boot::debug_print("\n");
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
    }

    // The timer is running and the handler is in place: let interrupts in. The
    // 8259 is masked, so nothing arrives except what the APIC is told to send.
    unsafe { ::core::arch::asm!("sti", options(nomem, nostack)) };
    boot::debug_print("interrupts: enabled\n");

    let mut system = kernel::ipc::System::new();
    // The syscall layer serves the IPC calls out of this one system, so it has
    // to exist before ring 3 can call it.
    kernel::syscall::register_ipc(&mut system as *mut kernel::ipc::System as usize);
    // Ring 3. One page of code, one page of stack, and a stub that exercises
    // the boundary: a real write, two refused pointers, an unknown number, a
    // spin long enough for the timer to fire in user mode, then exit.
    let (_stack_bottom, stack_top) = kernel::syscall::kernel_stack_range();
    // Nothing may arrive between the new GDT going in and the gates being
    // re-pointed at it, so interrupts stay closed across both.
    unsafe { ::core::arch::asm!("cli", options(nomem, nostack)) };
    kernel::arch::gdt::init(stack_top);
    // High enough that the top-level entry is one the kernel leaves empty, so
    // the tables these pages go in belong to this space and not to the kernel.
    let user_code = 0x0000_0080_0000_0000usize;
    let user_stack = 0x0000_0080_0010_0000usize;
    let data_page = 0x0000_0080_0000_2000u64;
    // The window covers the code page and the data page after it: a program
    // that can be handed a pointer must be able to hand one back.
    if let Err(error) = kernel::syscall::init((user_code, user_code + 0x3000)) {
        boot::debug_print(error);
        boot::debug_print("\n");
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    let mut code = [0u8; 4096];
    let mut at = 0usize;
    let message = b"hello from ring 3\n";
    syscall_call(60, (user_code + 0x800) as u64, message.len() as u64, data_page, &mut code, &mut at);
    syscall_call(60, 0x90_0000, 16, data_page + 8, &mut code, &mut at);
    syscall_call(60, 0xFFFF_8000_0000_0000, 16, data_page + 16, &mut code, &mut at);
    syscall_call(999, 0, 0, data_page + 24, &mut code, &mut at);
    // The IPC primitive from ring 3, with a handle this thread does not hold:
    // it must come back as EBADF rather than ENOSYS, which is the proof that
    // the call reached the kernel's endpoint table and was refused there.
    syscall_call(21, 1, 0x1234, data_page + 32, &mut code, &mut at);
    emit(&[0x48, 0xC7, 0xC1], &(3_000_000u32).to_le_bytes(), &mut code, &mut at);
    emit(&[0x48, 0xFF, 0xC9, 0x75, 0xFB], &[], &mut code, &mut at);
    syscall_call(0, 0, 0, data_page + 40, &mut code, &mut at);
    emit(&[0x0F, 0x0B], &[], &mut code, &mut at);
    code[0x800..0x800 + message.len()].copy_from_slice(message);

    let code_frame = kernel::memory::user_frame().expect("a frame for the code");
    let data_frame = kernel::memory::user_frame().expect("a frame for the data");
    let stack_frame = kernel::memory::user_frame().expect("a frame for the stack");
    kernel::memory::fill_frame(code_frame, &code);
    // The program gets a space of its own: a root carrying the kernel's entries
    // and nothing else, and its three pages mapped into that root rather than
    // into the kernel's. The switch happens before the mapping, so the tables
    // these pages go in are the space's, not the kernel's.
    let space = kernel::memory::build_kernel_space().expect("a space for the program");
    // The second process's root is built here, from the kernel's own, before the
    // first process's space is live. Building it later, from a root that already
    // had the first process's user entries in it, copies those entries: the two
    // spaces then share the tables below the top level, and mapping the second
    // process's pages writes into tables the first one is using.
    let space_two = kernel::memory::build_kernel_space().expect("a space for the second process");
    kernel::memory::switch_to_root(space);
    kernel::memory::print_line("user: its own space is root ", space, "");
    if let Err(error) = kernel::memory::map_user_page(user_code, code_frame, false, true) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    if let Err(error) = kernel::memory::map_user_page(data_page as usize, data_frame, true, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    if let Err(error) = kernel::memory::map_user_page(user_stack, stack_frame, true, false) {
        boot::debug_print(error);
        unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
    }
    boot::debug_print("user: about to enter ring 3, in its own space\n");
    // SAFETY: both pages are mapped for ring 3 and the GDT and TSS are loaded.
    unsafe { kernel::syscall::enter_user(user_code, user_stack + 4096 - 16) };
    kernel::memory::restore_root();
    boot::debug_print("user: returned to the kernel, back on its root\n");
    let results = kernel::memory::read_frame(data_frame, 0, 48);
    for (slot, chunk) in results.chunks(8).enumerate() {
        let mut value = 0u64;
        for (index, byte) in chunk.iter().enumerate() {
            value |= (*byte as u64) << (index * 8);
        }
        let label = ["user: result 0 ", "user: result 1 ", "user: result 2 ",
                     "user: result 3 ", "user: result 4 ", "user: ipc call  "][slot];
        kernel::memory::print_line(label, value as usize, "");
    }
    let taken = kernel::fault::USER_INTERRUPTS.load(::core::sync::atomic::Ordering::Relaxed);
    kernel::memory::print_line("user: interrupts taken in ring 3 ", taken as usize, "");

    // The boundary, enforced by the CPU rather than by our code. A second
    // process gets its own tables and its own pages, in ring 3, and writes to
    // the address the first one's data lives at. It must fault, the kernel must
    // survive the fault, and the first process must still run afterwards -
    // otherwise "separate" is a word in a comment.
    {
        let mut second = [0u8; 4096];
        let mut at = 0usize;
        // movabs rax, data_page; mov qword ptr [rax], 0x1234. The address is
        // the first process's, and nothing maps it in this one.
        emit(&[0x48, 0xB8], &data_page.to_le_bytes(), &mut second, &mut at);
        emit(&[0x48, 0xC7, 0x00], &(0x1234u32).to_le_bytes(), &mut second, &mut at);
        syscall_call(0, 0, 0, data_page + 48, &mut second, &mut at);
        emit(&[0x0F, 0x0B], &[], &mut second, &mut at);

        let second_code = 0x0000_0080_0100_0000usize;
        let second_stack = 0x0000_0080_0110_0000usize;
        let code_frame_two = kernel::memory::user_frame().expect("a frame for the second code");
        let stack_frame_two = kernel::memory::user_frame().expect("a frame for the second stack");
        kernel::memory::fill_frame(code_frame_two, &second);
        say_frame("point a: before the switch,", data_frame);
        match kernel::memory::leaf_phys(space, data_page as usize) {
            Some(frame) => kernel::memory::print_line("point a: the first space maps that address to frame ", frame, ""),
            None => boot::debug_print("point a: the first space maps that address to nothing\n"),
        }
        say_frame("point b: after building the root,", data_frame);
        kernel::memory::switch_to_root(space_two);
        kernel::memory::print_line("boundary: the second process has root ", space_two, "");
        if let Err(error) = kernel::memory::map_user_page(second_code, code_frame_two, false, true) {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
        if let Err(error) = kernel::memory::map_user_page(second_stack, stack_frame_two, true, false) {
            boot::debug_print(error);
            unsafe { ::core::arch::asm!("ud2", options(noreturn)) }
        }
        // What the first process left in its page, read before the second one
        // runs and again after: the comparison is the claim.
        // Kept in memory rather than in a register: entering ring 3 does not
        // save and restore the kernel's callee-saved registers, so a local held
        // in one comes back holding whatever the user program left there. That
        // is exactly how the first version of this test "proved" a page had
        // changed when it had not.
        let mut before = 0u64;
        for (index, byte) in kernel::memory::read_frame(data_frame, 0, 8).iter().enumerate() {
            before |= (*byte as u64) << (index * 8);
        }
        // SAFETY: written here, read after the ring 3 excursion, both on the
        // boot thread.
        unsafe { BEFORE_WORD = before };
        say_frame("point c: on the second space's root,", data_frame);
        kernel::fault::RECOVER.store(true, ::core::sync::atomic::Ordering::Relaxed);
        boot::debug_print("boundary: the second process enters ring 3 and writes to the first one's page\n");
        // SAFETY: its code and stack are mapped for ring 3 in its own space,
        // and the fault it is about to take is marked recoverable.
        unsafe { kernel::syscall::enter_user(second_code, second_stack + 4096 - 16) };
        boot::debug_print("boundary: the kernel is back, the fault did not stop the machine\n");

        // The first process's space is untouched, so it runs again after the
        // fault: the memory the second one could not write is still the first
        // one's, and the process behind that boundary is still alive.
        // The first process's page, read through the kernel's own map after the
        // second one tried to write it: it still holds the word the first
        // process put there, because the second one could not reach it.
        let mut value = 0u64;
        for (index, byte) in kernel::memory::read_frame(data_frame, 0, 8).iter().enumerate() {
            value |= (*byte as u64) << (index * 8);
        }
        let mut text = abi::fmt::Buf::new();
        // SAFETY: as above.
        let before = unsafe { BEFORE_WORD };
        text.push_str("boundary: its first word was ")
            .push_hex(before)
            .push_str(" before the second ran and ")
            .push_hex(value)
            .push_str(if before == value {
                " after it faulted, unchanged\n"
            } else {
                " after it faulted, CHANGED\n"
            });
        boot::debug_print(text.as_str());
        kernel::memory::restore_root();
        say_frame("point e: back on the kernel's own root,", data_frame);
        value = frame_word(data_frame);
        let mut text = abi::fmt::Buf::new();
        text.push_str("point e: the word is ")
            .push_hex(value)
            .push_str("\n");
        boot::debug_print(text.as_str());
        boot::debug_print("boundary: back on the kernel's own root\n");
    }
    // The boundary probe masked interrupts to swap the GDT. The desktop below
    // needs them back: without this the frame loop runs and the clock stands
    // still.
    unsafe { ::core::arch::asm!("sti", options(nomem, nostack)) };

    // Stage B, first half: two threads on their own stacks, alternating, with
    // nothing else running. IPC is not here on purpose - the switch is proven
    // alone first, because every later bug would be blamed on it otherwise.
    use abi::thread::Threads;
    let address = &mut system as *mut kernel::ipc::System as usize;
    system.sched.spawn(worker_a, address).expect("a slot for thread A");
    system.sched.spawn(worker_b, address).expect("a slot for thread B");
    system.sched.run_until_alone();
    boot::debug_print("threads: both finished, back on the boot thread\n");

    // The floating point state is per thread. Two threads set different
    // rounding modes in MXCSR, yield to each other, and read their own back:
    // without the save and restore on the switch they would both read whatever
    // the last thread to run left behind.
    system.sched.spawn(float_a, address).expect("a slot for float A");
    system.sched.spawn(float_b, address).expect("a slot for float B");
    system.sched.run_until_alone();
    boot::debug_print("float: both finished, rounding modes kept apart\n");

    // An interrupt is not a thread switch, so the switch's save and restore
    // does not cover it. While this runs the timer handler copies 128 bytes
    // through xmm - what the kernel's first real memcpy will do - and the
    // thread below adds an exact half two hundred thousand times, so its total
    // is either 100000 or it is whatever the handler left in the register.
    kernel::fpu::arm_copy(true);
    let before = kernel::fpu::copy_ticks();
    let mut total = 0.0f64;
    for _ in 0..1_000_000 {
        total = ::core::hint::black_box(total + 0.5);
    }
    kernel::fpu::arm_copy(false);
    kernel::memory::print_line(
        "float: interrupts that used the vectors ",
        (kernel::fpu::copy_ticks() - before) as usize,
        "",
    );
    if total == 500_000.0 {
        boot::debug_print("float: the total is exact, the handler left it alone\n");
    } else {
        kernel::memory::print_line("float: THE TOTAL IS WRONG ", total as usize, "");
    }

    // The primitive on top of the switch: a call that blocks until it is
    // answered, a token only the server of that endpoint may use, and a handle
    // that stops working once it is closed.
    {
        use abi::ipc::Endpoints;
        let server = system.sched.spawn(ipc_server, address).expect("a slot for the server");
        let endpoint = system.create(server).expect("an endpoint");
        let client = system.sched.spawn(ipc_client, address).expect("a slot for the client");
        // The client is in the same process, so the table is shared and this is
        // the no-op the ABI says it is: it succeeds because the client already
        // holds the number, and the client below learns it by asking the table.
        system.grant(endpoint, client).expect("the client's handle");
        system.sched.spawn(ipc_impostor, address).expect("a slot for the impostor");

        // The same right, offered to a thread in another process, is refused by
        // name: a handle that crossed without a message would have to be found
        // in the receiver's table by guessing, and there is no message yet.
        // An object owned by uid zero, put into the other process's table by
        // the kernel alone, before that process exists to use it. The handle is
        // real in both tables and the object is real; what the second process
        // does not have is the right to it. This is the ownership rule with a
        // handle in hand, which is the only way to tell it apart from a handle
        // that simply is not there.
        let (owned_frame, _) = kernel::syscall::kernel_stack_range();
        let owned = system
            .create_object(&[owned_frame as u64], abi::memory::Access::ReadOnly)
            .expect("an object to refuse");
        let stranger = system.sched.spawn(ipc_stranger, address).expect("a slot for the stranger");
        // The second process is a different user, which is what makes ownership
        // a thing that can be checked rather than a number nobody compares.
        system
            .ipc
            .new_process(stranger, 1)
            .expect("a second process");
        // The handle, moved into the other user's table by the transfer - the
        // one operation allowed to move one, and not by the kernel reaching
        // across tables. The transfer succeeds because the sender holds the
        // handle and TRANSFER on it. It carries the right to hand it on and not
        // the right to map it, so what the stranger cannot do is map it: the
        // handle is in its table and the right is not on the handle. That is the
        // whole boundary now - the handle and the rights on it - and not the
        // maker's user number, which is why this is asked for with a handle in
        // hand.
        let boot_thread = system.sched.current();
        match system
            .ipc
            .transfer(boot_thread, owned, stranger, abi::ipc::Rights::TRANSFER)
        {
            Ok(handle) => unsafe { FORBIDDEN = handle },
            Err(error) => kernel::memory::print_line(
                "users: DEFECT, the handle could not be placed ",
                error_code(error),
                "",
            ),
        }
        match system.grant(endpoint, stranger) {
            Ok(_) => boot::debug_print("ipc: DEFECT, a handle crossed into another process\n"),
            Err(error) => kernel::memory::print_line(
                "ipc: across processes, refused ",
                error_code(error),
                "",
            ),
        }

        // A memory object is named in the same table. The frames are two the
        // kernel already owns - its syscall stack - because this object is here
        // to prove the naming and the refusal, not to hand memory out yet.
        use abi::memory::Memory;
        let (stack_bottom, _) = kernel::syscall::kernel_stack_range();
        let frames = [stack_bottom as u64, (stack_bottom + 4096) as u64];
        let object = system
            .create_object(&frames, abi::memory::Access::ReadWrite)
            .expect("a memory object");
        kernel::memory::print_line("memory: two frames behind handle ", object as usize, "");
        // The map, with the space it is mapped into named explicitly. One space
        // today, so the answer is the frame the object names.
        match system.map_object(object, 0) {
            Ok(address) if address == stack_bottom => boot::debug_print(
                "memory: mapped into space 0 at the frame itself, one space\n",
            ),
            Ok(address) => kernel::memory::print_line(
                "memory: DEFECT, mapped somewhere else: ",
                address,
                "",
            ),
            Err(error) => kernel::memory::print_line(
                "memory: DEFECT, the map was refused ",
                error_code(error),
                "",
            ),
        }
        match system.object_frames(object) {
            Ok(count) => kernel::memory::print_line("memory: the holder counts frames ", count, ""),
            Err(error) => kernel::memory::print_line(
                "memory: DEFECT, the holder was refused ",
                error_code(error),
                "",
            ),
        }

        // The framebuffer as a capability. The object names the frames the
        // screen lives in and the map is the address the compositor draws
        // through; the display server below is what a present goes to. A
        // process that was not granted it has no way to name these pixels.
        let base = screen.base() as u64;
        // SAFETY: written once here, read once by the stranger thread below.
        unsafe { SCREEN_BASE = base as usize };
        let framebuffer = system
            .create_object(&[base], abi::memory::Access::ReadWrite)
            .expect("the framebuffer object");
        let mapped = system
            .map_object(framebuffer, 0)
            .expect("the framebuffer mapping");
        if mapped != base as usize {
            boot::debug_print("display: DEFECT, the map is not the framebuffer\n");
        }
        kernel::memory::print_line(
            "display: framebuffer granted, handle ",
            framebuffer as usize,
            "",
        );
        // And the address space knows it: the map put a range in this process's
        // table, so the address names the framebuffer object afterwards.
        // The machine's copy: a second root, built the way a real space will be
        // built, mapping the framebuffer and nothing else. Walked rather than
        // switched to, so a mistake here prints a line instead of stopping the
        // machine.
        let second = kernel::memory::build_second_space(mapped).expect("a second space");
        kernel::memory::print_line("space: second root ", second, "");
        match kernel::memory::leaf_phys(second, mapped) {
            Some(phys) => kernel::memory::print_line("space: the screen is there, at ", phys, ""),
            None => boot::debug_print("space: DEFECT, the screen is not in its own space\n"),
        }
        match kernel::memory::leaf_phys(second, kernel::syscall::kernel_stack_range().0) {
            Some(_) => boot::debug_print("space: DEFECT, the kernel stack is in it too\n"),
            None => boot::debug_print("space: the kernel stack is not in it, as it should not be\n"),
        }

        // The switch. A root that carries the kernel's own entries plus one
        // page of its own: the machine runs on it, writes through the page only
        // that space has, and comes back to the kernel's root, where the same
        // address is not mapped at all.
        let (second_root, second_page) =
            kernel::memory::build_second_space_with_page().expect("a second space to run on");
        kernel::memory::switch_to_root(second_root);
        kernel::memory::print_line("space: running on the second root, its page at ", second_page, "");
        // SAFETY: the page is mapped writable in the root the machine is on.
        unsafe { *(second_page as *mut u64) = 0xA5A5_1234_5678_9ABC };
        // SAFETY: as above, reading back what was just written.
        let readback = unsafe { *(second_page as *const u64) };
        if readback == 0xA5A5_1234_5678_9ABC {
            boot::debug_print("space: read back through the second root, the write landed\n");
        } else {
            kernel::memory::print_line("space: DEFECT, read back ", readback as usize, "");
        }
        kernel::memory::restore_root();
        let (present, _, _) = kernel::memory::probe(second_page);
        if present {
            boot::debug_print("space: DEFECT, that address is mapped in the kernel too\n");
        } else {
            boot::debug_print("space: back on the kernel's root, and that page is not here\n");
        }
        match system.space_lookup(mapped) {
            Some((object, access)) => {
                kernel::memory::print_line("display: the space names object ", object, "");
                if !access.may_write() {
                    boot::debug_print("display: DEFECT, the framebuffer is read-only\n");
                }
            }
            None => boot::debug_print("display: DEFECT, the mapped address names nothing\n"),
        }
    }
    system.sched.run_until_alone();
    boot::debug_print("ipc: done, back on the boot thread\n");
    let t3 = boot::rdtsc();
    let mut services = services::Services::new(screen, &handover, entry_ticks);

    // The clock becomes a service with a server behind it: a thread answers the
    // endpoint and the desktop is handed a handle instead of a struct it can
    // call directly. The kernel's own timing keeps reading the TSC - a frame
    // that measured itself through a rendezvous would be measuring the
    // rendezvous and not the frame.
    let clock_client = {
        use abi::ipc::Endpoints;
        use abi::service::ClockService as _;
        // The server cannot reach `services`, so the two numbers it needs are
        // written down once, before it can run.
        unsafe {
            CLOCK_TICKS_PER_MILLISECOND = handover
                .timing
                .ticks_per_millisecond()
                .unwrap_or(1_000_000);
            CLOCK_ENTRY_TICKS = entry_ticks;
        }
        let server = system
            .sched
            .spawn(clock_server, address)
            .expect("a slot for the clock");
        let handle = system.create(server).expect("the clock's endpoint");
        system.grant(handle, 0).expect("the boot thread's handle");
        ClockClient {
            system: address as *mut kernel::ipc::System,
            handle,
            source: services.clock.source(),
        }
    };

    // The display becomes a service too: a thread answers the endpoint, and a
    // present is one word saying a frame is up. No pixels move - they are
    // already in the framebuffer the compositor was granted - which is the
    // point of the capability: what crosses the boundary is the fact that a
    // frame happened, not a copy of it.
    let display_client = {
        use abi::ipc::Endpoints;
        let server = system
            .sched
            .spawn(display_server, address)
            .expect("a slot for the display");
        let handle = system.create(server).expect("the display's endpoint");
        system.grant(handle, 0).expect("the boot thread's handle");
        DisplayClient {
            system: address as *mut kernel::ipc::System,
            handle,
        }
    };
    // The glass rebuild's cost, measured around the loop that does it. It is on
    // the panel as well as in the boot line, because the boot line is a
    // snapshot and this is the number that will move.
    // The loader's first half, on the machine. The image is a real ELF that
    // cargo built as its own program, not something assembled here; it is read
    // and checked, and then the same bytes with one field broken are handed to
    // the same reader, so the refusal is proved rather than asserted.
    {
        match elf::read(IMAGE) {
            Ok(image) => {
                kernel::memory::print_line("loader: entry ", image.entry as usize, "");
                kernel::memory::print_line("loader: segments ", image.count, "");
                kernel::memory::print_line("loader: pages ", image.pages() as usize, "");
                kernel::memory::print_line("loader: stack top ", image.stack_top as usize, "");
            }
            Err(fault) => {
                kernel::memory::print_line("loader: DEFECT, refused the good image ", fault.code() as usize, "")
            }
        }
        let broken = unsafe {
            let bytes = &mut *core::ptr::addr_of_mut!(BROKEN_IMAGE);
            bytes.copy_from_slice(&IMAGE[..64]);
            bytes[0] = b'X';
            &bytes[..]
        };
        match elf::read(broken) {
            Ok(_) => kernel::memory::print_line("loader: DEFECT, accepted a broken image ", 0, ""),
            Err(fault) => {
                kernel::memory::print_line("loader: a broken image was refused, reason ", fault.code() as usize, "")
            }
        }
        // A header that is fine and a segment that is not: the sizes say the
        // text runs past the end of the file. This is the refusal that matters
        // most, because the alternative is a loader that maps what it was told
        // and faults in the program instead of at the door.
        let torn = unsafe {
            let bytes = &mut *core::ptr::addr_of_mut!(TORN_IMAGE);
            bytes.copy_from_slice(&IMAGE[..176]);
            // Program header 0: filesz at 64 + 32, memsz at 64 + 40. Both say
            // a megabyte, which the file does not have.
            bytes[96..104].copy_from_slice(&0x10_0000u64.to_le_bytes());
            bytes[104..112].copy_from_slice(&0x10_0000u64.to_le_bytes());
            &bytes[..]
        };
        match elf::read(torn) {
            Ok(_) => kernel::memory::print_line("loader: DEFECT, accepted a torn segment ", 0, ""),
            Err(fault) => {
                kernel::memory::print_line("loader: a torn segment was refused, reason ", fault.code() as usize, "")
            }
        }

        // A file, from a program that is not the desktop, on the volume the
        // storage service mounted above.
        // Twenty rounds of the same open/read/seek/read/close/list sequence in
        // one boot, so the path is exercised repeatedly and not once: a driver
        // that only survives its first transaction is not a driver.
        // The disk and file proofs, and nothing else, are what a boot with
        // `no-selftests` on its command line skips. Everything around this -
        // the loader, the capability demonstration, the window process, the
        // desktop - still runs, because a boot that skipped those would not be
        // the boot the assertion is about.
        if boot::skip_self_tests() {
            boot::debug_print("selftests: skipped by the command line\n");
        } else {
            for round in 0..20 {
                file_program(round > 0);
            }
            fixture_tests();
            raw_sector_tests();
        }
        // The capability demonstration, from a program: the volume is up here,
        // which the server needs, and the system exists.
        peer::start(&mut system);
        // A window, from a program that is not the desktop, started as a
        // process: its own space, its own thread, and a root the scheduler
        // loads when it switches to it. It runs when the desktop below first
        // gives up the CPU, which is what makes it a process beside the desktop
        // rather than a call before it.
        spawn_window_process(&mut system);

        // Two images, loaded the same way: the small one that proves the
        // loader, and the desktop's own.
        run_image(IMAGE, handover.timing.report(boot::rdtsc()).total_ms.unwrap_or(0));
        // The program's whole run, measured where the machine can measure it:
        // load, map, enter, paint and exit. The paint dominates, so this is the
        // first honest number for what the desktop costs as a program.
        let program_started = boot::rdtsc();
        run_image(DESKTOP_IMAGE, handover.timing.report(boot::rdtsc()).total_ms.unwrap_or(0));
        let program_ticks = boot::rdtsc() - program_started;
        let per_ms = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
        {
            let mut line = abi::fmt::Buf::new();
            line.push_str("loader: the desktop program ran ")
                .push_u64(program_ticks / per_ms)
                .push_str(" ms (")
                .push_u64(program_ticks)
                .push_str(" ticks)\n");
            boot::debug_print(line.as_str());
        }
    }

    fault::stage(6);

    // The program owns the screen from here. The kernel's loop is what a kernel
    // has left to do once something else is drawing: keep the services
    // answering, say once a second that the timer is still being delivered, and
    // hand the CPU to whatever thread is ready. The frame loop that used to be
    // here - the desktop's update, its windows, its cursor, its compose - was
    // the last of the desktop in the kernel, and it is gone.
    let ticks_per_millisecond = handover.timing.ticks_per_millisecond().unwrap_or(1_000_000);
    let mut last_beat = boot::rdtsc();
    let mut beats: u64 = 0;
    loop {
        fault::stage(7);
        if boot::rdtsc().saturating_sub(last_beat) >= ticks_per_millisecond * 1000 {
            last_beat = boot::rdtsc();
            beats += 1;
            let mut line = abi::fmt::Buf::new();
            line.push_str("kernel: alive ")
                .push_u64(beats)
                .push_str(" s, timer line ")
                .push_u64(
                    kernel::core::interrupts::line(kernel::core::interrupts::TIMER_VECTOR) as u64,
                )
                .push_str(", interrupts ")
                .push_u64(kernel::core::interrupts::total())
                .push_str("\n");
            boot::debug_print(line.as_str());
        }
        if services.power.shut_down {
            boot::halt();
        }
        // Nothing here to draw, so the turn goes to the threads: the program's
        // loop and the service servers are what run now.
        ::core::hint::spin_loop();
    }
}

/// The frame rate the loop aims at.
const FRAME_MILLISECONDS: u64 = 16;
/// How often the numbers on the right are redrawn.
const READOUT_MILLISECONDS: u64 = 250;

/// Reached when the kernel panics: there is nothing to recover into, so say
/// what happened on the debug port and stop.
#[panic_handler]
fn panic(info: &::core::panic::PanicInfo) -> ! {
    use ::core::fmt::Write;
    boot::debug_print("\nPANIC: ");
    match info.message().as_str() {
        Some(text) => boot::debug_print(text),
        // A panic! with arguments, or an expect() on an error, carries a
        // formatted payload and no &str behind it. Printing nothing there is
        // what turns a five-minute fix into an afternoon of reading serial
        // logs, so the payload is written out through the port instead.
        None => {
            let _ = write!(DebugPort, "{}", info.message());
        }
    }
    if let Some(location) = info.location() {
        boot::debug_print(" at ");
        boot::debug_print(location.file());
        boot::debug_print(":");
        let _ = write!(DebugPort, "{}", location.line());
    }
    boot::debug_print("\n");
    boot::halt()
}

/// The debug port as a `fmt::Write`, so a formatted panic payload can be
/// printed without a buffer to format into.
struct DebugPort;

impl ::core::fmt::Write for DebugPort {
    fn write_str(&mut self, text: &str) -> ::core::fmt::Result {
        boot::debug_print(text);
        Ok(())
    }
}

/// Two threads that take turns. Each says which step it is on, gives the CPU up,
/// and stops when it has nothing left to say.
extern "C" fn worker_a(arg: usize) -> ! {
    worker(arg, "thread A step ")
}

extern "C" fn worker_b(arg: usize) -> ! {
    worker(arg, "thread B step ")
}

fn worker(arg: usize, label: &str) -> ! {
    use abi::thread::Threads;
    // SAFETY: the scheduler outlives both threads and only one thread runs at a
    // time, so this is the only live reference to it at this moment.
    let sched = unsafe { &mut (*(arg as *mut kernel::ipc::System)).sched };
    for step in 0..3 {
        kernel::memory::print_line(label, step, "");
        sched.switch_next();
    }
    sched.finish()
}

extern "C" fn float_a(arg: usize) -> ! {
    float_worker(arg, "float A rounding ", 1)
}

extern "C" fn float_b(arg: usize) -> ! {
    float_worker(arg, "float B rounding ", 2)
}

/// Sets this thread's rounding mode, gives the CPU up three times, and reads
/// the mode back. The value has to come from this thread's own saved state:
/// nothing else in the kernel writes MXCSR, so a mode that survives belongs to
/// the thread and a mode that changes was never saved.
fn float_worker(arg: usize, label: &str, mode: u32) -> ! {
    use abi::thread::Threads;
    // SAFETY: as in `worker`; only one thread runs at a time.
    let sched = unsafe { &mut (*(arg as *mut kernel::ipc::System)).sched };
    let mut control: u32 = 0;
    // SAFETY: MXCSR is this thread's own register and the pointer is a local.
    unsafe {
        ::core::arch::asm!("stmxcsr [{}]", in(reg) &mut control, options(nostack));
        control = (control & !0x6000) | (mode << 13);
        ::core::arch::asm!("ldmxcsr [{}]", in(reg) &control, options(nostack));
    }
    for _ in 0..3 {
        sched.switch_next();
    }
    let mut after: u32 = 0;
    // SAFETY: as above.
    unsafe { ::core::arch::asm!("stmxcsr [{}]", in(reg) &mut after, options(nostack)); }
    kernel::memory::print_line(label, ((after >> 13) & 3) as usize, "");
    sched.finish()
}

/// The server: waits for a call, answers it, then stops.
extern "C" fn ipc_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    boot::debug_print("server: waiting for a call\n");
    let (request, token) = system.recv().expect("a call to serve");
    kernel::memory::print_line("server: got ", request as usize, "");
    system.reply(token, request + 1).expect("a reply");
    boot::debug_print("server: replied\n");
    system.sched.finish()
}

/// The client: calls, and the print before the call and the print after it are
/// on either side of a block.
extern "C" fn ipc_client(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    let me = system.sched.current();
    let handle = system.ipc.first_handle(me).expect("a handle");
    boot::debug_print("client: calling, and this thread is about to block\n");
    match system.call(handle, 41) {
        Ok(reply) => kernel::memory::print_line("client: reply ", reply as usize, ""),
        Err(error) => kernel::memory::print_line("client: refused ", error_code(error), ""),
    }
    system.close(handle).expect("closing a handle it holds");
    match system.call(handle, 41) {
        Ok(_) => boot::debug_print("client: DEFECT, a closed handle was accepted\n"),
        Err(error) => kernel::memory::print_line("client: after close, refused ", error_code(error), ""),
    }
    system.sched.finish()
}

/// A thread that holds nothing and tries to answer a call anyway.
extern "C" fn ipc_impostor(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    match system.reply(1, 0xDEAD) {
        Ok(()) => boot::debug_print("impostor: DEFECT, it answered a call it never received\n"),
        Err(error) => kernel::memory::print_line("impostor: refused ", error_code(error), ""),
    }
    system.sched.finish()
}

/// A thread in a process of its own. It holds nothing, and the number its
/// neighbour in the other process holds must not resolve here: that is what
/// makes the table per process rather than one table for the machine.
extern "C" fn ipc_stranger(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    let me = system.sched.current();
    // The one handle in this table is the one the transfer put there: a handle
    // that crossed with its rights, so that the refusal that follows is about
    // the right on it and not about the number.
    match system.ipc.first_handle(me) {
        None => boot::debug_print("stranger: its own table is empty, as it should be\n"),
        // SAFETY: written by the boot thread before this one could run.
        Some(handle) if handle == unsafe { FORBIDDEN } => kernel::memory::print_line(
            "stranger: it holds only the handle the kernel placed: ",
            handle as usize,
            "",
        ),
        Some(handle) => kernel::memory::print_line(
            "stranger: DEFECT, it holds a handle it was never given: ",
            handle as usize,
            "",
        ),
    }
    match system.call(1, 41) {
        Ok(_) => boot::debug_print("stranger: DEFECT, it called another process's handle\n"),
        Err(error) => kernel::memory::print_line("stranger: refused ", error_code(error), ""),
    }
    // The same guess against a memory object: the number is right in the other
    // process and names nothing here.
    use abi::memory::Memory;
    match system.object_frames(2) {
        Ok(count) => kernel::memory::print_line(
            "stranger: DEFECT, it counted frames it does not hold: ",
            count,
            "",
        ),
        Err(error) => kernel::memory::print_line("stranger: object refused ", error_code(error), ""),
    }
    // And the framebuffer, which is the one that matters: it tries every
    // number the table could hold and not one of them maps. The screen is not
    // something this process can name, so it cannot draw on it.
    let mut mapped_any = false;
    for handle in 1..=8u32 {
        if system.map_object(handle, 0).is_ok() {
            mapped_any = true;
        }
    }
    if mapped_any {
        boot::debug_print("stranger: DEFECT, it mapped a frame it does not hold\n");
    } else {
        boot::debug_print("stranger: no handle of its own maps, only the placed one\n");
    }
    // The handle the transfer put in this process's table: the number resolves,
    // the object exists, and the right to map it is not on the handle.
    // SAFETY: written by the boot thread before this one could run.
    let forbidden = unsafe { FORBIDDEN };
    if forbidden != u32::MAX {
        match system.map_object(forbidden, 0) {
            Ok(_) => boot::debug_print("stranger: DEFECT, it mapped an object it holds no map right on\n"),
            Err(error) => kernel::memory::print_line(
                "stranger: the object without MAP_READ, refused ",
                error_code(error),
                "",
            ),
        }
    }
    // Its own address space is empty too, so the screen's address names nothing
    // in it even when the address is the right one.
    // SAFETY: written before this thread could run.
    let screen_address = unsafe { SCREEN_BASE };
    match system.space_lookup(screen_address) {
        Some(_) => boot::debug_print("stranger: DEFECT, the screen's address names something\n"),
        None => boot::debug_print("stranger: the screen's address names nothing in its space\n"),
    }
    system.sched.finish()
}

/// The framebuffer's address, written once before the threads that ask about
/// it can run.
static mut SCREEN_BASE: usize = 0;

/// The handle the kernel placed in the second process's table, naming an object
/// that process does not own.
static mut FORBIDDEN: u32 = u32::MAX;

/// What the first process's page held before the second one tried to write it,
/// kept in memory across the ring 3 excursion on purpose.
static mut BEFORE_WORD: u64 = 0;

/// The display's real format, packed as the counters page carries it: a
/// program that hand-builds a format from memory is a program that draws red
/// and blue the wrong way round, and this machine's order is not the one
/// anyone would guess. Written once, before any program runs.
static mut SCREEN_FORMAT: [u64; 7] = [0; 7];
/// How many pages of the screen a program gets. The design size until the
/// firmware says otherwise: a real screen is usually larger than 1280x800,
/// and a mapping that stops at the design size faults the moment the program
/// draws the last row of a wider screen.
static mut SCREEN_PAGES: usize = SURFACE_PAGES;

/// The two questions the clock endpoint answers.
const CLOCK_MILLIS: u64 = 0;
const CLOCK_WALL: u64 = 1;

/// The clock server's copy of the calibration, written once before the thread
/// that reads it can run.
static mut CLOCK_TICKS_PER_MILLISECOND: u64 = 1_000_000;
static mut CLOCK_ENTRY_TICKS: u64 = 0;

/// The desktop's clock, as a client of the clock endpoint. It holds a handle,
/// not a struct: the answer comes from another thread, which is the whole point
/// of the move.
struct ClockClient {
    system: *mut kernel::ipc::System,
    handle: abi::ipc::Handle,
    source: &'static str,
}

impl ClockClient {
    fn invoke(&self, request: u64) -> u64 {
        use abi::ipc::Endpoints;
        // SAFETY: the system outlives every thread in the kernel, there is one
        // core, and the only borrow that exists while this runs is this one.
        unsafe { (*self.system).call(self.handle, request).unwrap_or(0) }
    }
}

impl abi::service::ClockService for ClockClient {
    fn millis(&self) -> u64 {
        self.invoke(CLOCK_MILLIS)
    }

    /// The time of day is three bytes and the message is one word, so the three
    /// bytes are packed into it. A wider message would carry them properly; a
    /// word is what the primitive has.
    fn wall(&self) -> Option<abi::service::WallClock> {
        let packed = self.invoke(CLOCK_WALL);
        if packed == 0 {
            return None;
        }
        Some(abi::service::WallClock {
            hours: ((packed >> 16) & 0xff) as u8,
            minutes: ((packed >> 8) & 0xff) as u8,
            seconds: (packed & 0xff) as u8,
            label: "UTC",
        })
    }

    fn source(&self) -> &'static str {
        self.source
    }
}

/// The clock's server. It answers until the machine stops; nothing can ask it
/// to stop, and a server that is not there is a caller that blocks forever.
extern "C" fn clock_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    loop {
        let (request, token) = match system.recv() {
            Ok(pair) => pair,
            Err(_) => system.sched.finish(),
        };
        let answer = match request {
            CLOCK_MILLIS => {
                // SAFETY: both are written once, before this thread can run.
                let ticks_per_millisecond = unsafe { CLOCK_TICKS_PER_MILLISECOND };
                let entry_ticks = unsafe { CLOCK_ENTRY_TICKS };
                if ticks_per_millisecond == 0 {
                    0
                } else {
                    boot::rdtsc().saturating_sub(entry_ticks) / ticks_per_millisecond
                }
            }
            CLOCK_WALL => match kernel::arch::clock::wall_now() {
                Some(wall) => {
                    (wall.hours as u64) << 16 | (wall.minutes as u64) << 8 | wall.seconds as u64
                }
                None => 0,
            },
            _ => u64::MAX,
        };
        if system.reply(token, answer).is_err() {
            system.sched.finish()
        }
    }
}

/// The display, as a client of the display endpoint.
struct DisplayClient {
    system: *mut kernel::ipc::System,
    handle: abi::ipc::Handle,
}

impl DisplayClient {
    /// Says a frame is up. The reply echoes the frame number back, which
    /// nothing reads yet: what matters is that the call crossed the boundary.
    fn present(&self, frame: u64) {
        use abi::ipc::Endpoints;
        // SAFETY: the system outlives every thread in the kernel, there is one
        // core, and the only borrow that exists while this runs is this one.
        let _ = unsafe { (*self.system).call(self.handle, frame) };
    }
}

/// The display's server. The pixels are already in the framebuffer it was
/// granted; this answers the handoff and nothing else until there is a reason
/// for it to do more.
extern "C" fn display_server(arg: usize) -> ! {
    use abi::ipc::Endpoints;
    use abi::thread::Threads;
    let system = unsafe { &mut *(arg as *mut kernel::ipc::System) };
    loop {
        let (frame, token) = match system.recv() {
            Ok(pair) => pair,
            Err(_) => system.sched.finish(),
        };
        if system.reply(token, frame).is_err() {
            system.sched.finish()
        }
    }
}

/// Reads eight bytes of a frame through the kernel's own map and returns them
/// as a word.
fn frame_word(frame: usize) -> u64 {
    let mut value = 0u64;
    for (index, byte) in kernel::memory::read_frame(frame, 0, 8).iter().enumerate() {
        value |= (*byte as u64) << (index * 8);
    }
    value
}

/// Says what a frame holds, with the frame's own address in front of it, so a
/// reading can be tied to the memory it came from.
fn say_frame(label: &str, frame: usize) {
    let mut text = abi::fmt::Buf::new();
    text.push_str(label)
        .push_str(" frame ")
        .push_hex(frame as u64)
        .push_str(" holds ")
        .push_hex(frame_word(frame))
        .push_str("\n");
    boot::debug_print(text.as_str());
}

fn error_code(error: abi::ipc::IpcError) -> usize {
    match error {
        abi::ipc::IpcError::BadHandle => 1,
        abi::ipc::IpcError::NotServer => 2,
        abi::ipc::IpcError::NoCall => 3,
        abi::ipc::IpcError::AlreadyAnswered => 4,
        abi::ipc::IpcError::NoRoom => 5,
        abi::ipc::IpcError::CrossProcess => 6,
        abi::ipc::IpcError::WrongType => 7,
        abi::ipc::IpcError::NotPermitted => 8,
    }
}
