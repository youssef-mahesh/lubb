//! The syscall interface: one entry point, a numbered table, one error
//! convention, and nothing else.
//!
//! The CPU has SYSCALL and SYSRET, so that is what this uses: one instruction
//! on both sides, no IDT gate, and the hardware does not switch stacks - which
//! is why the entry stub does it itself. `int 0x80` would go through the
//! interrupt machinery and make a syscall indistinguishable from a device
//! interrupt in the counters.
//!
//! Arguments arrive in registers in the Linux order (rdi, rsi, rdx, r10, r8,
//! r9) because that is the convention every disassembler already knows. The
//! number is in rax. The result comes back in rax: zero or positive on
//! success, a negative error code on failure, so a caller checks one sign bit.

use ::core::arch::asm;

// The numbered ABI: twenty-one calls. The ones with no implementation below
// return ENOSYS rather than pretending.
pub const EXIT: u64 = 0;
pub const YIELD: u64 = 1;
pub const THREAD_CREATE: u64 = 2;
pub const PROCESS_SPAWN: u64 = 3;
pub const WAIT: u64 = 4;
pub const HANDLE_CLOSE: u64 = 5;
pub const MEM_ALLOC: u64 = 10;
pub const MEM_MAP: u64 = 11;
pub const MEM_UNMAP: u64 = 12;
pub const ENDPOINT_CREATE: u64 = 20;
pub const IPC_CALL: u64 = 21;
pub const IPC_RECV: u64 = 22;
pub const IPC_REPLY: u64 = 23;
pub const TIME_MONOTONIC: u64 = 30;
pub const DISPLAY_CONNECT: u64 = 40;
pub const DISPLAY_INFO: u64 = 41;
pub const DISPLAY_BUFFER: u64 = 42;
pub const DISPLAY_PRESENT: u64 = 43;
pub const INPUT_OPEN: u64 = 50;
pub const INPUT_READ: u64 = 51;
pub const DEBUG_WRITE: u64 = 60;

pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;

static mut USER_WINDOW: (usize, usize) = (0, 0);

#[repr(C)]
struct PerCpu {
    kernel_rsp: u64,
    user_rsp: u64,
}

static mut PER_CPU: PerCpu = PerCpu { kernel_rsp: 0, user_rsp: 0 };
static mut KERNEL_STACK: [u8; 16 * 1024] = [0; 16 * 1024];
#[no_mangle]
pub static mut LEAVING: u64 = 0;
#[no_mangle]
pub static mut RETURN_RSP: u64 = 0;

const MSR_EFER: u32 = 0xC000_0080;
const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_FMASK: u32 = 0xC000_0084;
const MSR_KERNEL_GS_BASE: u32 = 0xC000_0102;

fn rdmsr(register: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: reading a model-specific register has no side effects.
    unsafe {
        asm!("rdmsr", in("ecx") register, out("eax") low, out("edx") high,
            options(nomem, nostack, preserves_flags))
    };
    ((high as u64) << 32) | low as u64
}

fn wrmsr(register: u32, value: u64) {
    // SAFETY: writing the syscall registers is what brings the mechanism up.
    unsafe {
        asm!("wrmsr", in("ecx") register, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags))
    };
}

fn has_syscall() -> bool {
    // SAFETY: leaf 0x80000001 is defined whenever long mode is.
    let leaf = unsafe { ::core::arch::x86_64::__cpuid(0x8000_0001) };
    leaf.edx & (1 << 11) != 0
}

/// The kernel stack the entry stub and the TSS both use, as (bottom, top).
pub fn kernel_stack_range() -> (usize, usize) {
    let bottom = ::core::ptr::addr_of!(KERNEL_STACK) as usize;
    (bottom, bottom + 16 * 1024)
}

pub fn init(window: (usize, usize)) -> Result<(), &'static str> {
    if !has_syscall() {
        return Err("syscall: this CPU has no SYSCALL instruction");
    }
    // SAFETY: set once, before ring 3 can run.
    unsafe {
        USER_WINDOW = window;
        let stack = ::core::ptr::addr_of_mut!(KERNEL_STACK) as usize + KERNEL_STACK.len();
        PER_CPU.kernel_rsp = stack as u64;
        wrmsr(MSR_KERNEL_GS_BASE, ::core::ptr::addr_of!(PER_CPU) as u64);
        let efer = rdmsr(MSR_EFER);
        wrmsr(MSR_EFER, efer | 1);
        wrmsr(MSR_STAR, (0x20u64 << 48) | (0x08u64 << 32));
        wrmsr(MSR_LSTAR, syscall_entry as usize as u64);
        wrmsr(MSR_FMASK, 0x4_7700);
    }
    Ok(())
}

extern "C" {
    fn syscall_entry();
}

::core::arch::global_asm!(
    // The CPU does not switch stacks on SYSCALL, so this does. The number
    // arrives in rax and the arguments in the Linux order; syscall_dispatch is
    // an ordinary C function, so the arguments are moved into its order here.
    // Every write below is to a whole register or to a register already saved:
    // a partial write to rax is what put a segment selector in a stack pointer.
    ".global syscall_entry\nsyscall_entry:\n
    swapgs\n
    mov qword ptr gs:[8], rsp\n
    mov rsp, qword ptr gs:[0]\n
    push rcx\n
    push r11\n
    mov ecx, 0x10\n
    mov ds, cx\n
    mov es, cx\n
    mov rcx, rdx\n
    mov rdx, rsi\n
    mov rsi, rdi\n
    mov rdi, rax\n
    mov r8, r10\n
    call syscall_dispatch\n
    pop r11\n
    pop rcx\n
    cmp qword ptr [rip + LEAVING], 0\n
    jne 2f\n
    mov rsp, qword ptr gs:[8]\n
    swapgs\n
    sysretq\n
2:  mov rsp, qword ptr [rip + RETURN_RSP]\n
    mov rbp, 0\n
    jmp user_returned"
);

#[no_mangle]
pub extern "C" fn syscall_dispatch(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
    let _ = (d, e);
    let result: i64 = match number {
        DEBUG_WRITE => debug_write(a as usize, b as usize),
        EXIT => exit(a as i32),
        _ => ENOSYS,
    };
    result as u64
}

fn debug_write(pointer: usize, len: usize) -> i64 {
    let (base, end) = unsafe { USER_WINDOW };
    if pointer < base || pointer.saturating_add(len) > end {
        return EINVAL;
    }
    // SAFETY: the range was just checked to lie inside the mapped user window.
    let bytes = unsafe { ::core::slice::from_raw_parts(pointer as *const u8, len) };
    crate::boot::debug_print("user: ");
    for byte in bytes {
        crate::boot::debug_byte(*byte);
    }
    if !bytes.ends_with(b"\n") {
        crate::boot::debug_byte(b'\n');
    }
    len as i64
}

fn exit(code: i32) -> i64 {
    crate::memory::print_line("user: exit code ", code as usize, "");
    // SAFETY: read by the entry stub, the only other reader.
    unsafe { LEAVING = 1 };
    0
}

#[repr(C)]
struct Frame {
    rip: u64,
    cs: u64,
    rflags: u64,
    rsp: u64,
    ss: u64,
}

/// Where the kernel picks up when a program leaves through `exit`. A jump to a
/// known entry point, not a `ret`: the iretq abandoned the caller's frame, so
/// there is no return address left to trust.
#[no_mangle]
pub extern "C" fn user_returned() -> ! {
    crate::boot::debug_print("user: returned to the kernel\n");
    let frame = unsafe { RESULT_FRAME };
    let results = crate::memory::read_frame(frame, 0, 40);
    for (slot, chunk) in results.chunks(8).enumerate() {
        let mut value = 0u64;
        for (index, byte) in chunk.iter().enumerate() {
            value |= (*byte as u64) << (index * 8);
        }
        let label = ["user: result 0 ", "user: result 1 ", "user: result 2 ",
                     "user: result 3 ", "user: result 4 "][slot];
        crate::memory::print_line(label, value as usize, "");
    }
    let taken = crate::fault::USER_INTERRUPTS.load(::core::sync::atomic::Ordering::Relaxed);
    let handler = crate::fault::USER_FRAME.load(::core::sync::atomic::Ordering::Relaxed);
    crate::memory::print_line("user: interrupts taken in ring 3 ", taken as usize, "");
    crate::memory::print_line("user: handler frame at ", handler as usize, "");
    loop {
        // SAFETY: nothing left to do; the machine is stopped on purpose.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
    }
}

/// The frame the user program writes its results into, read when it exits.
static mut RESULT_FRAME: usize = 0;

pub fn set_result_frame(frame: usize) {
    // SAFETY: written once, before ring 3 runs.
    unsafe { RESULT_FRAME = frame };
}

pub fn enter_user(entry: usize, stack_top: usize) -> ! {
    let frame = Frame {
        rip: entry as u64,
        cs: crate::arch::gdt::USER_CODE as u64,
        rflags: 0x202,
        rsp: stack_top as u64,
        ss: crate::arch::gdt::USER_DATA as u64,
    };
    // SAFETY: the frame is built here, and iretq is the only way into ring 3.
    unsafe {
        let mut rsp: u64;
        asm!("mov {}, rsp", out(reg) rsp);
        RETURN_RSP = rsp;
        LEAVING = 0;
        // Loading the ring 3 data selectors writes the low half of rax, so it
        // happens in its own block where that is declared, not in the one that
        // builds the frame.
        asm!(
            "mov ax, 0x2B",
            "mov ds, ax",
            "mov es, ax",
            "mov fs, ax",
            out("rax") _,
            options(nostack, preserves_flags)
        );
        asm!("mov rsp, {frame}", "iretq", frame = in(reg) &frame as *const Frame as u64,
            options(noreturn));
    }
}
