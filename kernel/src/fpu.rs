//! The floating point registers at the two doors into the kernel that are not a
//! thread switch.
//!
//! `thread::switch` saves and restores the FPU per thread, which covers the
//! case where a different thread runs next. It does not cover an interrupt or a
//! syscall: the same thread keeps running, and the kernel it entered is built
//! with `+sse,+sse2`, so the compiler is entitled to use xmm inside any handler
//! or any dispatch. One vectorised copy in the kernel and the interrupted
//! thread's registers are silently wrong, in a way that will be blamed on
//! something else entirely.
//!
//! So each of those two paths parks the registers in an area of its own.
//!
//! Why two areas and not one: a syscall masks interrupts (`FMASK` bit 9) and
//! every IDT gate here is an interrupt gate, so the two paths cannot overlap on
//! one core. One area would work today and break the day a handler enables
//! interrupts, which is a change nobody would connect to floating point. Two
//! areas cost 512 bytes and remove the question.

use ::core::arch::asm;
use ::core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The 512 bytes FXSAVE writes, aligned the way it requires.
#[repr(C, align(16))]
pub struct Area {
    pub bytes: [u8; 512],
}

/// Where the interrupt path parks the registers of whatever it interrupted.
#[no_mangle]
pub static mut IRQ_AREA: Area = Area { bytes: [0; 512] };

/// Where the syscall path parks the registers of its caller.
#[no_mangle]
pub static mut SYSCALL_AREA: Area = Area { bytes: [0; 512] };

/// Whether the interrupt path should also do a vectorised copy while it runs.
///
/// This exists for one test. The registers only go wrong if something inside
/// the handler actually uses them, and today nothing does - which is exactly
/// why the fault has never shown. Arming this makes the timer handler copy 128
/// bytes through xmm, which is what the kernel's first real `memcpy` will do.
static COPY_ARMED: AtomicBool = AtomicBool::new(false);

/// How many interrupts did the copy while it was armed.
static COPY_TICKS: AtomicU32 = AtomicU32::new(0);

static mut COPY_SOURCE: [u8; 128] = [0x5A; 128];
static mut COPY_DEST: [u8; 128] = [0; 128];

/// Starts or stops the copy inside the interrupt path. Called from the boot
/// thread around the float test, and nowhere else.
pub fn arm_copy(armed: bool) {
    COPY_ARMED.store(armed, Ordering::Relaxed);
}

/// How many interrupts have done the copy since boot.
pub fn copy_ticks() -> u32 {
    COPY_TICKS.load(Ordering::Relaxed)
}

/// The copy itself: eight vector moves, every xmm register the compiler would
/// reach for. Written out rather than left to `copy_from_slice`, because the
/// point of the test is that these registers change and a test that hopes the
/// optimiser picks xmm proves nothing.
///
/// Called from `irq_handle`, so it runs between the FXSAVE and the FXRSTOR of
/// the interrupt path.
pub fn copy_in_interrupt() {
    if !COPY_ARMED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: one core, interrupts masked for the length of a handler, so no
    // second copy can be in flight; both buffers are this module's statics and
    // 128 bytes each, which is what the eight moves read and write.
    unsafe {
        let source = ::core::ptr::addr_of!(COPY_SOURCE) as *const u8;
        let dest = ::core::ptr::addr_of_mut!(COPY_DEST) as *mut u8;
        asm!(
            "movdqu xmm0, [{s}]",
            "movdqu xmm1, [{s} + 16]",
            "movdqu xmm2, [{s} + 32]",
            "movdqu xmm3, [{s} + 48]",
            "movdqu xmm4, [{s} + 64]",
            "movdqu xmm5, [{s} + 80]",
            "movdqu xmm6, [{s} + 96]",
            "movdqu xmm7, [{s} + 112]",
            "movdqu [{d}], xmm0",
            "movdqu [{d} + 16], xmm1",
            "movdqu [{d} + 32], xmm2",
            "movdqu [{d} + 48], xmm3",
            "movdqu [{d} + 64], xmm4",
            "movdqu [{d} + 80], xmm5",
            "movdqu [{d} + 96], xmm6",
            "movdqu [{d} + 112], xmm7",
            s = in(reg) source,
            d = in(reg) dest,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            options(nostack)
        );
    }
    COPY_TICKS.fetch_add(1, Ordering::Relaxed);
}
