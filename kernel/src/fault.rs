//! The fault screen.
//!
//! When the kernel faults it draws a readable screen instead of going black:
//! which exception, the faulting address, the instruction pointer, the
//! registers, and the last stage the kernel said it was in. Then it stops.
//!
//! The font is built in and is part of this file. A fault path must not depend
//! on the thing that may have crashed, and the type stack is a lot of code that
//! a fault could be the result of. It is a 5x7 bitmap in an 8x8 cell, drawn at
//! 2x on the same 8 px grid and the same 48 px margin the desktop uses, so a
//! fault looks like this system having a bad day rather than a different
//! program.

use abi::surface::{Channel, PixelFormat, Rect, Surface};
use ::core::arch::asm;

/// What the kernel was doing, in order. The fault screen prints the last one
/// that was set, which is usually enough to tell a bad pointer in the driver
/// probe from one in the frame loop.
pub const STAGES: [&str; 8] = [
    "START",
    "HANDOVER",
    "FRAMEBUFFER",
    "SERVICES",
    "BACKGROUND",
    "GLASS",
    "FIRST FRAME",
    "FRAME LOOP",
];

static mut STAGE: u8 = 0;

/// The screen, as a pointer and a size. The fault handler has no arguments and
/// no context, so it needs somewhere to find the framebuffer; this is the one
/// piece of global state in the kernel, and it is set once, at boot, before
/// anything can fault.
static mut SCREEN_BASE: *mut u32 = ::core::ptr::null_mut();
static mut SCREEN_WIDTH: i32 = 0;
static mut SCREEN_HEIGHT: i32 = 0;

/// Tells the fault screen where to draw. Called once, from the boot path.
pub fn set_screen(surface: &Surface) {
    unsafe {
        SCREEN_BASE = surface.base_ptr().cast::<u32>();
        SCREEN_WIDTH = surface.width as i32;
        SCREEN_HEIGHT = surface.height as i32;
    }
}

/// Records how far the kernel got. Called from the boot path and the loop.
pub fn stage(stage: u8) {
    unsafe {
        STAGE = stage;
    }
}

/// The registers and the frame the CPU pushed, in the order the stub leaves
/// them on the stack.
#[repr(C)]
pub struct Frame {
    pub r15: u64, pub r14: u64, pub r13: u64, pub r12: u64,
    pub r11: u64, pub r10: u64, pub r9: u64, pub r8: u64,
    pub rbp: u64, pub rdi: u64, pub rsi: u64, pub rdx: u64,
    pub rcx: u64, pub rbx: u64, pub rax: u64,
    pub vector: u64, pub error: u64,
    pub rip: u64, pub cs: u64, pub rflags: u64, pub rsp: u64, pub ss: u64,
}

#[derive(Clone, Copy)]
#[repr(C, packed)]
struct Gate {
    offset_low: u16,
    selector: u16,
    ist: u8,
    flags: u8,
    offset_mid: u16,
    offset_high: u32,
    zero: u32,
}

#[repr(C, packed)]
struct Descriptor {
    limit: u16,
    base: u64,
}

static mut IDT: [Gate; 256] = [Gate {
    offset_low: 0, selector: 0, ist: 0, flags: 0, offset_mid: 0, offset_high: 0, zero: 0,
}; 256];

/// The first vector hardware interrupts use, and how many there are.
pub const IRQ_FIRST: usize = 32;
pub const IRQ_COUNT: usize = 16;

/// The vector the local APIC reports a spurious interrupt on.
const SPURIOUS_VECTOR: u8 = 0xFF;

/// Installs the handlers. Every vector goes to its own stub so the handler can
/// say which one fired.
pub fn install() {
    let stubs: [unsafe extern "C" fn(); 32] = [
        fault_stub_0,
        fault_stub_1,
        fault_stub_2,
        fault_stub_3,
        fault_stub_4,
        fault_stub_5,
        fault_stub_6,
        fault_stub_7,
        fault_stub_8,
        fault_stub_9,
        fault_stub_10,
        fault_stub_11,
        fault_stub_12,
        fault_stub_13,
        fault_stub_14,
        fault_stub_15,
        fault_stub_16,
        fault_stub_17,
        fault_stub_18,
        fault_stub_19,
        fault_stub_20,
        fault_stub_21,
        fault_stub_22,
        fault_stub_23,
        fault_stub_24,
        fault_stub_25,
        fault_stub_26,
        fault_stub_27,
        fault_stub_28,
        fault_stub_29,
        fault_stub_30,
        fault_stub_31,
    ];
    let irqs: [unsafe extern "C" fn(); IRQ_COUNT] = [
        irq_stub_0, irq_stub_1, irq_stub_2, irq_stub_3,
        irq_stub_4, irq_stub_5, irq_stub_6, irq_stub_7,
        irq_stub_8, irq_stub_9, irq_stub_10, irq_stub_11,
        irq_stub_12, irq_stub_13, irq_stub_14, irq_stub_15,
    ];
    let selector: u16;
    unsafe {
        asm!("mov {0:x}, cs", out(reg) selector);
        let mut set = |index: usize, stub: usize| {
            IDT[index] = Gate {
                offset_low: stub as u16,
                selector,
                ist: 0,
                // Present, ring 0, 64-bit interrupt gate: the CPU clears
                // interrupts on entry and the handler decides when to return.
                flags: 0x8E,
                offset_mid: (stub >> 16) as u16,
                offset_high: (stub >> 32) as u32,
                zero: 0,
            };
        };
        for (index, stub) in stubs.iter().enumerate() {
            set(index, *stub as usize);
        }
        for (index, stub) in irqs.iter().enumerate() {
            set(IRQ_FIRST + index, *stub as usize);
        }
        set(SPURIOUS_VECTOR as usize, irq_spurious as usize);
        let descriptor = Descriptor {
            limit: (::core::mem::size_of::<[Gate; 256]>() - 1) as u16,
            base: ::core::ptr::addr_of!(IDT) as u64,
        };
        asm!("lidt [{}]", in(reg) &descriptor, options(readonly, nostack, preserves_flags));
    }
    let _ = fault_stub_0 as unsafe extern "C" fn();
}

/// The selector every gate names. `install` runs before this kernel has a GDT
/// of its own, so it can only copy whatever the bootloader left in CS. Once
/// this kernel's GDT is loaded that value means something else, and a gate
/// pointing at the wrong descriptor fails during delivery, not in the handler.
pub fn set_selector(selector: u16) {
    // SAFETY: called once, after the GDT is loaded and before ring 3 runs.
    unsafe {
        for index in 0..IDT.len() {
            IDT[index].selector = selector;
        }
    }
}

/// Sends these vectors to an interrupt stack from the TSS.
pub fn attach_ist(vectors: &[usize], index: u8) {
    for vector in vectors {
        // SAFETY: the table is being edited before ring 3 can run, and the CPU
        // reads one gate at a time.
        unsafe { IDT[*vector].ist = index };
    }
}

extern "C" { fn fault_stub_0(); }
extern "C" { fn fault_stub_1(); }
extern "C" { fn fault_stub_2(); }
extern "C" { fn fault_stub_3(); }
extern "C" { fn fault_stub_4(); }
extern "C" { fn fault_stub_5(); }
extern "C" { fn fault_stub_6(); }
extern "C" { fn fault_stub_7(); }
extern "C" { fn fault_stub_8(); }
extern "C" { fn fault_stub_9(); }
extern "C" { fn fault_stub_10(); }
extern "C" { fn fault_stub_11(); }
extern "C" { fn fault_stub_12(); }
extern "C" { fn fault_stub_13(); }
extern "C" { fn fault_stub_14(); }
extern "C" { fn fault_stub_15(); }
extern "C" { fn fault_stub_16(); }
extern "C" { fn fault_stub_17(); }
extern "C" { fn fault_stub_18(); }
extern "C" { fn fault_stub_19(); }
extern "C" { fn fault_stub_20(); }
extern "C" { fn fault_stub_21(); }
extern "C" { fn fault_stub_22(); }
extern "C" { fn fault_stub_23(); }
extern "C" { fn fault_stub_24(); }
extern "C" { fn fault_stub_25(); }
extern "C" { fn fault_stub_26(); }
extern "C" { fn fault_stub_27(); }
extern "C" { fn fault_stub_28(); }
extern "C" { fn fault_stub_29(); }
extern "C" { fn fault_stub_30(); }
extern "C" { fn fault_stub_31(); }

// A vector that pushes an error code already has one on the stack, so its stub
// pushes only the vector number; every other vector gets a zero in the error
// slot so one frame layout describes all of them.
extern "C" {
    fn irq_stub_0(); fn irq_stub_1(); fn irq_stub_2(); fn irq_stub_3();
    fn irq_stub_4(); fn irq_stub_5(); fn irq_stub_6(); fn irq_stub_7();
    fn irq_stub_8(); fn irq_stub_9(); fn irq_stub_10(); fn irq_stub_11();
    fn irq_stub_12(); fn irq_stub_13(); fn irq_stub_14(); fn irq_stub_15();
    fn irq_spurious();
}

/// Returns to the instruction that faulted, with every register the CPU pushed
/// put back. The demand path is the only caller: a page that was not there is
/// there now, and the program does not know its instruction was interrupted.
///
/// # Safety
/// `frame` must be the frame this fault's stub built, and the fault must have
/// been a page fault the caller has finished with.
pub unsafe fn resume(frame: *mut Frame) -> ! {
    asm!(
        "mov rsp, {frame}",
        "pop r15", "pop r14", "pop r13", "pop r12",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rbp", "pop rdi", "pop rsi", "pop rdx",
        "pop rcx", "pop rbx", "pop rax",
        "add rsp, 16",
        "iretq",
        frame = in(reg) frame,
        options(noreturn)
    )
}

::core::arch::global_asm!(
    ".global fault_stub_0\nfault_stub_0:\n    push 0\n    push 0\n    jmp fault_common\n    .global fault_stub_1\nfault_stub_1:\n    push 0\n    push 1\n    jmp fault_common\n    .global fault_stub_2\nfault_stub_2:\n    push 0\n    push 2\n    jmp fault_common\n    .global fault_stub_3\nfault_stub_3:\n    push 0\n    push 3\n    jmp fault_common\n    .global fault_stub_4\nfault_stub_4:\n    push 0\n    push 4\n    jmp fault_common\n    .global fault_stub_5\nfault_stub_5:\n    push 0\n    push 5\n    jmp fault_common\n    .global fault_stub_6\nfault_stub_6:\n    push 0\n    push 6\n    jmp fault_common\n    .global fault_stub_7\nfault_stub_7:\n    push 0\n    push 7\n    jmp fault_common\n    .global fault_stub_8\nfault_stub_8:\n    push 8\n    jmp fault_common\n    .global fault_stub_9\nfault_stub_9:\n    push 0\n    push 9\n    jmp fault_common\n    .global fault_stub_10\nfault_stub_10:\n    push 10\n    jmp fault_common\n    .global fault_stub_11\nfault_stub_11:\n    push 11\n    jmp fault_common\n    .global fault_stub_12\nfault_stub_12:\n    push 12\n    jmp fault_common\n    .global fault_stub_13\nfault_stub_13:\n    push 13\n    jmp fault_common\n    .global fault_stub_14\nfault_stub_14:\n    push 14\n    jmp fault_common\n    .global fault_stub_15\nfault_stub_15:\n    push 0\n    push 15\n    jmp fault_common\n    .global fault_stub_16\nfault_stub_16:\n    push 0\n    push 16\n    jmp fault_common\n    .global fault_stub_17\nfault_stub_17:\n    push 17\n    jmp fault_common\n    .global fault_stub_18\nfault_stub_18:\n    push 0\n    push 18\n    jmp fault_common\n    .global fault_stub_19\nfault_stub_19:\n    push 0\n    push 19\n    jmp fault_common\n    .global fault_stub_20\nfault_stub_20:\n    push 0\n    push 20\n    jmp fault_common\n    .global fault_stub_21\nfault_stub_21:\n    push 21\n    jmp fault_common\n    .global fault_stub_22\nfault_stub_22:\n    push 0\n    push 22\n    jmp fault_common\n    .global fault_stub_23\nfault_stub_23:\n    push 0\n    push 23\n    jmp fault_common\n    .global fault_stub_24\nfault_stub_24:\n    push 0\n    push 24\n    jmp fault_common\n    .global fault_stub_25\nfault_stub_25:\n    push 0\n    push 25\n    jmp fault_common\n    .global fault_stub_26\nfault_stub_26:\n    push 0\n    push 26\n    jmp fault_common\n    .global fault_stub_27\nfault_stub_27:\n    push 0\n    push 27\n    jmp fault_common\n    .global fault_stub_28\nfault_stub_28:\n    push 0\n    push 28\n    jmp fault_common\n    .global fault_stub_29\nfault_stub_29:\n    push 29\n    jmp fault_common\n    .global fault_stub_30\nfault_stub_30:\n    push 30\n    jmp fault_common\n    .global fault_stub_31\nfault_stub_31:\n    push 0\n    push 31\n    jmp fault_common\n    .global fault_common\nfault_common:\n    push rax\n    push rbx\n    push rcx\n    push rdx\n    push rsi\n    push rdi\n    push rbp\n    push r8\n    push r9\n    push r10\n    push r11\n    push r12\n    push r13\n    push r14\n    push r15\n    mov rdi, rsp\n    call fault_handle\n1:  cli\n    hlt\n    jmp 1b"
);

/// The font: five columns a glyph, low bit is the top row, in an eight pixel
/// cell.
const FONT: [(char, [u8; 5]); 51] = [
    (' ', [0x00, 0x00, 0x00, 0x00, 0x00]),
    ('A', [0x7E, 0x11, 0x11, 0x11, 0x7E]),
    ('B', [0x7F, 0x49, 0x49, 0x49, 0x36]),
    ('C', [0x3E, 0x41, 0x41, 0x41, 0x22]),
    ('D', [0x7F, 0x41, 0x41, 0x22, 0x1C]),
    ('E', [0x7F, 0x49, 0x49, 0x49, 0x41]),
    ('F', [0x7F, 0x09, 0x09, 0x09, 0x01]),
    ('G', [0x3E, 0x41, 0x49, 0x49, 0x7A]),
    ('H', [0x7F, 0x08, 0x08, 0x08, 0x7F]),
    ('I', [0x00, 0x41, 0x7F, 0x41, 0x00]),
    ('J', [0x20, 0x40, 0x41, 0x3F, 0x01]),
    ('K', [0x7F, 0x08, 0x14, 0x22, 0x41]),
    ('L', [0x7F, 0x40, 0x40, 0x40, 0x40]),
    ('M', [0x7F, 0x02, 0x0C, 0x02, 0x7F]),
    ('N', [0x7F, 0x04, 0x08, 0x10, 0x7F]),
    ('O', [0x3E, 0x41, 0x41, 0x41, 0x3E]),
    ('P', [0x7F, 0x09, 0x09, 0x09, 0x06]),
    ('Q', [0x3E, 0x41, 0x51, 0x21, 0x5E]),
    ('R', [0x7F, 0x09, 0x19, 0x29, 0x46]),
    ('S', [0x46, 0x49, 0x49, 0x49, 0x31]),
    ('T', [0x01, 0x01, 0x7F, 0x01, 0x01]),
    ('U', [0x3F, 0x40, 0x40, 0x40, 0x3F]),
    ('V', [0x1F, 0x20, 0x40, 0x20, 0x1F]),
    ('W', [0x3F, 0x40, 0x38, 0x40, 0x3F]),
    ('X', [0x63, 0x14, 0x08, 0x14, 0x63]),
    ('Y', [0x07, 0x08, 0x70, 0x08, 0x07]),
    ('Z', [0x61, 0x51, 0x49, 0x45, 0x43]),
    ('0', [0x3E, 0x51, 0x49, 0x45, 0x3E]),
    ('1', [0x00, 0x42, 0x7F, 0x40, 0x00]),
    ('2', [0x42, 0x61, 0x51, 0x49, 0x46]),
    ('3', [0x21, 0x41, 0x45, 0x4B, 0x31]),
    ('4', [0x18, 0x14, 0x12, 0x7F, 0x10]),
    ('5', [0x27, 0x45, 0x45, 0x45, 0x39]),
    ('6', [0x3C, 0x4A, 0x49, 0x49, 0x30]),
    ('7', [0x01, 0x71, 0x09, 0x05, 0x03]),
    ('8', [0x36, 0x49, 0x49, 0x49, 0x36]),
    ('9', [0x06, 0x49, 0x49, 0x29, 0x1E]),
    (':', [0x00, 0x36, 0x36, 0x00, 0x00]),
    ('.', [0x00, 0x40, 0x60, 0x00, 0x00]),
    ('-', [0x08, 0x08, 0x08, 0x08, 0x08]),
    ('/', [0x20, 0x10, 0x08, 0x04, 0x02]),
    ('#', [0x14, 0x7F, 0x14, 0x7F, 0x14]),
    ('(', [0x00, 0x1C, 0x22, 0x41, 0x00]),
    (')', [0x00, 0x41, 0x22, 0x1C, 0x00]),
    ('?', [0x02, 0x01, 0x51, 0x09, 0x06]),
    (',', [0x00, 0x50, 0x30, 0x00, 0x00]),
    ('=', [0x14, 0x14, 0x14, 0x14, 0x14]),
    ('+', [0x08, 0x08, 0x3E, 0x08, 0x08]),
    ('*', [0x14, 0x08, 0x3E, 0x08, 0x14]),
    ('\'', [0x00, 0x05, 0x03, 0x00, 0x00]),
    ('_', [0x40, 0x40, 0x40, 0x40, 0x40]),
];

fn glyph(c: char) -> [u8; 5] {
    for (ch, columns) in FONT.iter() {
        if *ch == c {
            return *columns;
        }
    }
    [0x7F, 0x41, 0x41, 0x41, 0x7F]
}

/// Where the screen is and how big the type is.
struct Painter {
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    scale: i32,
    ink: u32,
    paper: u32,
    dim: u32,
}

impl Painter {
    fn clear(&self, surface: &Surface) {
        for y in 0..self.height {
            for x in 0..self.width {
                surface.write(x, y, decode(self.paper));
            }
        }
    }

    fn text(&mut self, surface: &Surface, text: &str, color: u32) {
        for c in text.chars() {
            let columns = glyph(c);
            for (column, bits) in columns.iter().enumerate() {
                for row in 0..7 {
                    if bits & (1 << row) == 0 {
                        continue;
                    }
                    let px = self.x + column as i32 * self.scale;
                    let py = self.y + row as i32 * self.scale;
                    for dy in 0..self.scale {
                        for dx in 0..self.scale {
                            let (x, y) = (px + dx, py + dy);
                            if x >= 0 && y >= 0 && x < self.width && y < self.height {
                                surface.write(x, y, decode(color));
                            }
                        }
                    }
                }
            }
            self.x += 6 * self.scale;
        }
    }

    fn line(&mut self, surface: &Surface, label: &str, value: u64, color: u32) {
        self.x = MARGIN;
        self.text(surface, label, self.dim);
        self.text(surface, " ", color);
        self.hex(surface, value, color);
        self.y += LINE;
    }

    fn hex(&mut self, surface: &Surface, value: u64, color: u32) {
        let digits = b"0123456789ABCDEF";
        let mut buffer = [0u8; 18];
        buffer[0] = b'0';
        buffer[1] = b'X';
        for index in 0..16 {
            let nibble = ((value >> ((15 - index) * 4)) & 0xF) as usize;
            buffer[2 + index] = digits[nibble];
        }
        let mut start = 0;
        // Trim leading zeros, but keep one.
        while start < 14 && buffer[2 + start] == b'0' {
            start += 1;
        }
        let text = ::core::str::from_utf8(&buffer[start..]).unwrap_or("0X0");
        self.text(surface, text, color);
    }
}

const MARGIN: i32 = 48;
const LINE: i32 = 28;

fn decode(pixel: u32) -> abi::Color {
    abi::Color {
        r: (pixel & 0xFF) as u8,
        g: ((pixel >> 8) & 0xFF) as u8,
        b: ((pixel >> 16) & 0xFF) as u8,
        a: 255,
    }
}

/// Set before entering ring 3 when the next fault is one the kernel means to
/// survive: the second process proving that its neighbour's memory is not its
/// own. The handler prints the fault's own facts and returns to the kernel
/// instead of painting the fault screen, because a boundary that halts the
/// machine cannot show that the process behind it is still running.
pub static RECOVER: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The one entry the stub calls. Never returns, unless a fault was marked
/// recoverable before the program that caused it was entered.
#[no_mangle]
pub extern "C" fn fault_handle(frame: *mut Frame) -> ! {
    let frame_ref = unsafe { &*frame };
    let vector = frame_ref.vector as usize;
    // A page a program has not touched yet: the lazy region is the program's
    // own memory, the fault is a write or a read from ring 3 to a page that is
    // not present, and the answer is to give it a frame and run the instruction
    // again. Anything else is a fault the way it always was.
    if vector == 14 && frame_ref.error & 1 == 0 && frame_ref.cs & 3 == 3 {
        let faulted: u64;
        // SAFETY: CR2 holds the faulting linear address after a page fault.
        unsafe { asm!("mov {}, cr2", out(reg) faulted) };
        if crate::memory::demand_page(faulted as usize).is_some() {
            // SAFETY: the page is mapped now; the frame is the CPU's own, and
            // the resume path restores it and returns to the instruction.
            unsafe { resume(frame) }
        }
    }
    let frame = frame_ref;
    let vector = frame.vector as usize;
    let name = if vector < 32 { NAMES[vector] } else { "?" };
    let long = if vector < 32 { LONG[vector] } else { "UNKNOWN" };
    if vector == 14 && RECOVER.swap(false, core::sync::atomic::Ordering::Relaxed) {
        let faulted: u64;
        // SAFETY: CR2 holds the faulting linear address after a page fault, and
        // this is that fault's handler.
        unsafe { asm!("mov {}, cr2", out(reg) faulted) };
        crate::memory::print_line("fault: page fault at address ", faulted as usize, "");
        crate::memory::print_line("fault: error code ", frame.error as usize, "");
        crate::memory::print_line("fault: the instruction was at ", frame.rip as usize, "");
        crate::memory::print_line(
            "fault: from ring ",
            (frame.cs & 3) as usize,
            ", and the kernel took it back",
        );
        if crate::syscall::in_process_public() {
            // A process faulted. The thread dies and the machine keeps running:
            // the fault is a boundary being enforced, and one client's bad
            // pointer is not the system's problem.
            crate::memory::print_line(
                "fault: a process faulted, its thread is done, pid ",
                0,
                "",
            );
            crate::syscall::finish_thread();
        }
        // SAFETY: enter_user saved the kernel's stack pointer, and the fault
        // arrived in ring 3 on the TSS stack, so nothing of the kernel's own
        // frame is below this one.
        unsafe { crate::syscall::leave_from_fault() }
    }
    let stage = unsafe { STAGE as usize };
    let stage_name = STAGES.get(stage).copied().unwrap_or("UNKNOWN");

    // The address that faulted: CR2 for a page fault, otherwise the
    // instruction that faulted.
    let address: u64 = if vector == 14 {
        let value: u64;
        unsafe { asm!("mov {}, cr2", out(reg) value) };
        value
    } else {
        frame.rip
    };

    // Say it on the debug console too: a machine that stops with only a
    // picture is harder to diagnose than one that also says what happened.
    crate::boot::debug_print("fault: ");
    crate::boot::debug_print(name);
    crate::boot::debug_print("\n");
    crate::memory::print_line("fault: address ", address as usize, "");
    crate::memory::print_line("fault: rip ", frame.rip as usize, "");
    crate::memory::print_line("fault: stage ", stage, "");
    // The last breadcrumb the running program left in its own memory. A
    // program that faults cannot say where it was, and this is the one thing
    // that survives a fault: a word it wrote before the one it did not.
    {
        let arena = crate::memory::probe(0x0000_0000_6000_0000);
        if arena.0 {
            // Four words: the step the program reached, and three numbers it
            // left for the occasion.
            for slot in 0..4 {
                let crumb = crate::memory::read_word(arena.2 + slot * 8);
                let label = ["fault: last breadcrumb ", "fault: crumb 1 ", "fault: crumb 2 ", "fault: crumb 3 "][slot];
                crate::memory::print_line(label, crumb as usize, "");
            }
        }
    }

    unsafe {
        let format = PixelFormat {
            red: Channel::new(0, 8),
            green: Channel::new(8, 8),
            blue: Channel::new(16, 8),
            bytes_per_pixel: 4,
        };
        let buffer = SCREEN_BASE;
        let (width, height) = (SCREEN_WIDTH, SCREEN_HEIGHT);
        if buffer.is_null() || width <= 0 || height <= 0 {
            loop {
                asm!("cli", "hlt", options(nomem, nostack));
            }
        }
        let surface = Surface::from_buffer(buffer, width as usize, height as usize, format);
        let mut painter = Painter {
            width,
            height,
            x: MARGIN,
            y: MARGIN,
            scale: 2,
            ink: 0x00F0F0F2,
            paper: 0x000B0B0B,
            dim: 0x009A9AA0,
        };
        painter.clear(&surface);

        painter.x = MARGIN;
        painter.text(&surface, "LUBB FAULT", painter.ink);
        painter.y += LINE + 12;

        painter.x = MARGIN;
        painter.text(&surface, "EXCEPTION ", painter.dim);
        painter.text(&surface, name, painter.ink);
        painter.text(&surface, "  ", painter.dim);
        painter.text(&surface, long, painter.ink);
        painter.y += LINE;

        painter.line(&surface, "VECTOR", frame.vector, painter.ink);
        painter.line(&surface, "ERROR", frame.error, painter.ink);
        painter.line(&surface, "ADDRESS", address, painter.ink);
        painter.line(&surface, "RIP", frame.rip, painter.ink);
        painter.line(&surface, "RSP", frame.rsp, painter.ink);
        painter.y += 8;
        painter.x = MARGIN;
        painter.text(&surface, "LAST STAGE ", painter.dim);
        painter.text(&surface, stage_name, painter.ink);
        painter.y += LINE + 8;

        painter.line(&surface, "RAX", frame.rax, painter.ink);
        painter.line(&surface, "RBX", frame.rbx, painter.ink);
        painter.line(&surface, "RCX", frame.rcx, painter.ink);
        painter.line(&surface, "RDX", frame.rdx, painter.ink);
        painter.line(&surface, "RSI", frame.rsi, painter.ink);
        painter.line(&surface, "RDI", frame.rdi, painter.ink);
        painter.line(&surface, "RBP", frame.rbp, painter.ink);
        painter.line(&surface, "R8 ", frame.r8, painter.ink);
        painter.line(&surface, "R9 ", frame.r9, painter.ink);
        painter.line(&surface, "R10", frame.r10, painter.ink);
        painter.line(&surface, "R11", frame.r11, painter.ink);
        painter.line(&surface, "R12", frame.r12, painter.ink);
        painter.line(&surface, "R13", frame.r13, painter.ink);
        painter.line(&surface, "R14", frame.r14, painter.ink);
        painter.line(&surface, "R15", frame.r15, painter.ink);
    }

    loop {
        unsafe {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}


const NAMES: [&str; 32] = ["DE","DBG","NMI","BP","OF","BR","UD","NM","DF","CSO","TS","NP","SS","GP","PF","RSV","MF","AC","MC","XM","VE","CP","23","24","25","26","27","28","VC","SX","30","31"];
const LONG: [&str; 32] = ["DIVIDE ERROR","DEBUG","NON-MASKABLE INTERRUPT","BREAKPOINT","OVERFLOW","BOUND RANGE","INVALID OPCODE","NO MATH UNIT","DOUBLE FAULT","COPROCESSOR SEGMENT","INVALID TSS","SEGMENT NOT PRESENT","STACK FAULT","GENERAL PROTECTION","PAGE FAULT","RESERVED","X87 FAULT","ALIGNMENT CHECK","MACHINE CHECK","SIMD FAULT","VIRTUALIZATION","CONTROL PROTECTION","RESERVED","RESERVED","RESERVED","RESERVED","RESERVED","RESERVED","VMM COMMUNICATION","SECURITY","RESERVED","RESERVED"];

// Hardware interrupts take a different road from exceptions: they save the same
// register frame, call a handler that acknowledges and returns, put every
// register back and resume the interrupted code. An exception never comes back,
// so it keeps its own path with the full dump.
::core::arch::global_asm!(
    ".global irq_stub_0\nirq_stub_0:\n    push 0\n    push 32\n    jmp irq_common\n",
    ".global irq_stub_1\nirq_stub_1:\n    push 0\n    push 33\n    jmp irq_common\n",
    ".global irq_stub_2\nirq_stub_2:\n    push 0\n    push 34\n    jmp irq_common\n",
    ".global irq_stub_3\nirq_stub_3:\n    push 0\n    push 35\n    jmp irq_common\n",
    ".global irq_stub_4\nirq_stub_4:\n    push 0\n    push 36\n    jmp irq_common\n",
    ".global irq_stub_5\nirq_stub_5:\n    push 0\n    push 37\n    jmp irq_common\n",
    ".global irq_stub_6\nirq_stub_6:\n    push 0\n    push 38\n    jmp irq_common\n",
    ".global irq_stub_7\nirq_stub_7:\n    push 0\n    push 39\n    jmp irq_common\n",
    ".global irq_stub_8\nirq_stub_8:\n    push 0\n    push 40\n    jmp irq_common\n",
    ".global irq_stub_9\nirq_stub_9:\n    push 0\n    push 41\n    jmp irq_common\n",
    ".global irq_stub_10\nirq_stub_10:\n    push 0\n    push 42\n    jmp irq_common\n",
    ".global irq_stub_11\nirq_stub_11:\n    push 0\n    push 43\n    jmp irq_common\n",
    ".global irq_stub_12\nirq_stub_12:\n    push 0\n    push 44\n    jmp irq_common\n",
    ".global irq_stub_13\nirq_stub_13:\n    push 0\n    push 45\n    jmp irq_common\n",
    ".global irq_stub_14\nirq_stub_14:\n    push 0\n    push 46\n    jmp irq_common\n",
    ".global irq_stub_15\nirq_stub_15:\n    push 0\n    push 47\n    jmp irq_common\n",
    ".global irq_spurious\nirq_spurious:\n    push 0\n    push 255\n    jmp irq_common\n",
    ".global irq_common\nirq_common:\n    fxsave64 [rip + IRQ_AREA]\n    push rax\n    push rbx\n    push rcx\n    push rdx\n    push rsi\n    push rdi\n    push rbp\n    push r8\n    push r9\n    push r10\n    push r11\n    push r12\n    push r13\n    push r14\n    push r15\n    mov rdi, rsp\n    call irq_handle\n    pop r15\n    pop r14\n    pop r13\n    pop r12\n    pop r11\n    pop r10\n    pop r9\n    pop r8\n    pop rbp\n    pop rdi\n    pop rsi\n    pop rdx\n    pop rcx\n    pop rbx\n    pop rax\n    fxrstor64 [rip + IRQ_AREA]\n    add rsp, 16\n    iretq"
);

/// Called from the interrupt stubs. Acknowledges the interrupt and returns to
/// whatever was running.
/// How many interrupts arrived while ring 3 was running, and the stack the
/// handler found itself on. If that stack is the user's, the machine will die
/// in a way that looks like anything but a stack bug.
pub static USER_INTERRUPTS: ::core::sync::atomic::AtomicU32 =
    ::core::sync::atomic::AtomicU32::new(0);
pub static USER_FRAME: ::core::sync::atomic::AtomicU64 =
    ::core::sync::atomic::AtomicU64::new(0);

#[no_mangle]
/// Set once, so a bad frame is reported once rather than sixty times a second.
static REPORTED_FRAME: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);

#[no_mangle]
pub extern "C" fn irq_handle(frame: *mut Frame) {
    // SAFETY: the stub built this frame on the stack the CPU switched to.
    let vector = unsafe { (*frame).vector } as u8;
    // A handler is allowed to use the vector registers: the kernel is built
    // with SSE on. The stub saved the interrupted thread's state before this
    // call and restores it after the return, so whatever runs in here is
    // invisible to the code that was interrupted.
    crate::fpu::copy_in_interrupt();
    let from_user = unsafe { (*frame).cs & 3 == 3 };
    if from_user {
        USER_INTERRUPTS.fetch_add(1, ::core::sync::atomic::Ordering::Relaxed);
        USER_FRAME.store(frame as usize as u64, ::core::sync::atomic::Ordering::Relaxed);
        // What the frame says it will return to, checked before the iretq uses
        // it. A return to ring 3 with a segment that is not the user's is a
        // general protection fault inside the return, three instructions later,
        // with the numbers already lost - which is exactly how one machine
        // failed this kernel while two others booted it. Printing the frame here
        // costs a comparison per interrupt and turns that mystery into a line.
        let cs = unsafe { (*frame).cs };
        let ss = unsafe { (*frame).ss };
        if (cs != 0x33 || ss != 0x2B) && !REPORTED_FRAME.swap(true, ::core::sync::atomic::Ordering::Relaxed) {
            let mut text = abi::fmt::Buf::new();
            text.push_str("irq: DEFECT, a frame returns to ring 3 with cs ")
                .push_hex(cs)
                .push_str(" ss ")
                .push_hex(ss)
                .push_str(" rip ")
                .push_hex(unsafe { (*frame).rip })
                .push_str(" rsp ")
                .push_hex(unsafe { (*frame).rsp })
                .push_str("\n");
            crate::boot::debug_print(text.as_str());
        }
    }
    crate::core::interrupts::dispatch(vector);
}


