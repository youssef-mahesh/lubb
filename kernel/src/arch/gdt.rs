//! The GDT and the TSS: the two tables ring 3 cannot work without.
//!
//! The layout is the one SYSCALL and SYSRET expect. SYSCALL takes CS and SS
//! from STAR's low half (0x08 and 0x10); SYSRET takes CS and SS from the high
//! half plus 16 and 8, which is why user data sits at 0x28 and user code at
//! 0x30 rather than next to the kernel's.
//!
//! The TSS holds RSP0, the stack the CPU switches to when an interrupt arrives
//! while ring 3 is running. Without it, the first timer tick in user mode would
//! push its frame onto the user's stack.

use ::core::arch::asm;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x2B;
pub const USER_CODE: u16 = 0x33;
const TSS_SELECTOR: u16 = 0x38;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Tss {
    reserved0: u32,
    rsp0: u64,
    rsp1: u64,
    rsp2: u64,
    reserved1: u64,
    ist: [u64; 7],
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

impl Tss {
    const fn empty() -> Tss {
        Tss {
            reserved0: 0,
            rsp0: 0,
            rsp1: 0,
            rsp2: 0,
            reserved1: 0,
            ist: [0; 7],
            reserved2: 0,
            reserved3: 0,
            iomap_base: ::core::mem::size_of::<Tss>() as u16,
        }
    }
}

static mut TSS: Tss = Tss::empty();

/// The stack an exception handler runs on when the exception arrives in ring 3.
/// It exists so the switch to ring 0 does not depend on RSP0 being usable.
static mut IST_STACK: [u8; 16 * 1024] = [0; 16 * 1024];

static mut GDT: [u64; 9] = [
    0,
    // Kernel code: present, DPL 0, 64-bit.
    0x00AF_9A00_0000_FFFF,
    // Kernel data: present, DPL 0, writable.
    0x00CF_9200_0000_FFFF,
    0,
    0,
    // User data: present, DPL 3, writable.
    0x00CF_F200_0000_FFFF,
    // User code: present, DPL 3, 64-bit.
    0x00AF_FA00_0000_FFFF,
    // The TSS: two entries, filled in at init.
    0,
    0,
];

#[repr(C, packed)]
struct Descriptor {
    limit: u16,
    base: u64,
}

/// Builds the tables and loads them. `kernel_stack` is where an interrupt that
/// arrives in ring 3 will land.
pub fn init(kernel_stack: usize) {
    unsafe {
        TSS.rsp0 = kernel_stack as u64;
        TSS.ist[0] = (::core::ptr::addr_of_mut!(IST_STACK) as usize + 16 * 1024) as u64;
        let base = ::core::ptr::addr_of!(TSS) as u64;
        let limit = (::core::mem::size_of::<Tss>() - 1) as u64;
        GDT[7] = (limit & 0xFFFF)
            | ((base & 0xFFFF) << 16)
            | (((base >> 16) & 0xFF) << 32)
            | (0x89 << 40)
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        GDT[8] = base >> 32;

        let descriptor = Descriptor {
            limit: (::core::mem::size_of::<[u64; 9]>() - 1) as u16,
            base: ::core::ptr::addr_of!(GDT) as u64,
        };
        asm!("lgdt [{}]", in(reg) &descriptor, options(readonly, nostack, preserves_flags));

        // Reload CS with a far return, then the data selectors, then the task
        // register.
        asm!(
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            code = in(reg) KERNEL_CODE as u64,
            tmp = out(reg) _,
            options(preserves_flags)
        );
        asm!("mov ds, {0:x}", "mov es, {0:x}", "mov ss, {0:x}", "mov fs, {0:x}",
            in(reg) KERNEL_DATA as u64, options(nostack, preserves_flags));
        asm!("ltr {0:x}", in(reg) TSS_SELECTOR as u64, options(nostack, preserves_flags));
        // Only now, with the TSS loaded, may a gate name an interrupt stack:
        // before this the slot the gate names holds nothing.
        crate::fault::set_selector(KERNEL_CODE);
        crate::fault::attach_ist(&[8, 13, 14], 1);
    }
}

/// The interrupt stack, as (bottom, top).
pub fn ist_range() -> (usize, usize) {
    let bottom = ::core::ptr::addr_of!(IST_STACK) as usize;
    (bottom, bottom + 16 * 1024)
}

/// Points RSP0 somewhere else, for a stack that moved.
pub fn set_kernel_stack(kernel_stack: usize) {
    unsafe { TSS.rsp0 = kernel_stack as u64 };
}
