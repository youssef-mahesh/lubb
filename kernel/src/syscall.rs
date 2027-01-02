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
use abi::ipc::Rights;
use abi::thread::Threads as _;

// The numbered ABI: six calls, and no table of promises. The nineteen numbers
// that used to sit here returned ENOSYS and were a promise that this kernel
// would grow into them; they are gone, and everything they were for is a
// capability invocation on a handle instead.
//
// EXIT and YIELD stay numbered because a thread that has just been created
// holds nothing, so there is no handle for it to invoke. DEBUG_WRITE stays for
// the same reason: it is how a program with no handles says anything at all.
pub const EXIT: u64 = 0;
pub const YIELD: u64 = 1;
pub const IPC_CALL: u64 = 21;
pub const IPC_RECV: u64 = 22;
pub const IPC_REPLY: u64 = 23;
/// The message that carries a handle: the only way one crosses a process
/// boundary. Its three arguments are the handle, the thread it is for, and the
/// rights asked for.
pub const IPC_TRANSFER: u64 = 24;
/// A call whose answer carries a handle. The handle is written into the
/// caller's own buffer, because the answer itself is one word and a second
/// return register is a calling convention the entry stub does not have.
pub const IPC_CALL_HANDLE: u64 = 25;
pub const DEBUG_WRITE: u64 = 60;
/// Files: open by path, read, close, and a directory listing. Four calls a
/// foreign program makes, numbered rather than handed out as handles for the
/// same reason the IPC calls are: this is the layer above the filesystem, not
/// the capability model, and saying so keeps the two honest.
pub const FILE_OPEN: u64 = 30;
pub const FILE_READ: u64 = 31;
pub const FILE_CLOSE: u64 = 32;
pub const FILE_LIST: u64 = 33;
pub const FILE_SEEK: u64 = 34;
pub const FILE_WRITE: u64 = 35;
pub const FILE_CREATE: u64 = 36;
pub const MEMORY_MAP: u64 = 37;
/// Windows: a surface a program draws into, which the desktop composites.
pub const WINDOW_CREATE: u64 = 40;
pub const WINDOW_ATTACH: u64 = 41;
pub const WINDOW_PRESENT: u64 = 42;
pub const WINDOW_INFO: u64 = 43;
pub const WINDOW_COUNT: u64 = 44;
/// The network, as a program sees it: a name and a port become a connection
/// handle, and the handle carries what may be done with it. A program never
/// sees an address, a card, or another program's connection - the same shape the
/// file and window calls already have, for the same reason.
pub const NET_CONNECT: u64 = 50;
pub const NET_SEND: u64 = 51;
pub const NET_RECV: u64 = 52;
pub const NET_CLOSE: u64 = 53;

pub const EBADF: i64 = -9;
pub const EAGAIN: i64 = -11;
pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;
/// The right exists but this thread may not use it here: a grant that would
/// cross a process boundary, which the first version does not do.
pub const EPERM: i64 = -1;
/// Not permitted: the handle names something this process does not own. Linux
/// uses the same number for the same refusal, and a program that has seen one
/// errno has seen both.
pub const EACCES: i64 = -13;

static mut USER_WINDOW: (usize, usize) = (0, 0);

/// The kernel's IPC, as an address, because the syscall layer is in the kernel
/// crate and the system is a local in the composition root. Registered once
/// before ring 3 can run, and never written again.
static mut SYSTEM: usize = 0;

/// Hands the syscall layer the machine's IPC. Called once, from the boot path,
/// before any thread can reach ring 3.
pub fn register_ipc(address: usize) {
    // SAFETY: written once before ring 3 exists and read only by a syscall.
    unsafe { SYSTEM = address };
}

#[repr(C)]
struct PerCpu {
    kernel_rsp: u64,
    user_rsp: u64,
}

static mut PER_CPU: PerCpu = PerCpu { kernel_rsp: 0, user_rsp: 0 };

/// The stack the next SYSCALL from ring 3 lands on: the running thread's own
/// kernel stack, written by the scheduler on every switch. A single stack for
/// the machine would mean two processes in a syscall at once share it, which is
/// why this moves with the thread.
#[no_mangle]
pub static mut KERNEL_STACK_TOP: u64 = 0;

/// The kernel's own gs base, as a value the entry and exit paths can load.
/// A symbol rather than an expression because the code that needs it is naked
/// assembly, which cannot name a Rust static any other way.
#[no_mangle]
pub static mut KERNEL_GS_VALUE: u64 = 0;

/// The alignment of the stack at the call into the dispatcher, as the entry
/// measured it. Zero means sixteen-byte aligned, which is what the SysV call
/// needs; anything else is a stack that will fault somewhere else later.
#[no_mangle]
pub static mut SYSCALL_RSP: u64 = 99;

/// Whether the running thread is a process rather than a test entered inline by
/// the kernel. A process that exits or faults finishes its thread; a test that
/// was entered inline returns to whoever entered it, which is how the boot-time
/// probes report.
static PROCESS_MODE: ::core::sync::atomic::AtomicBool =
    ::core::sync::atomic::AtomicBool::new(false);

pub fn set_process_mode(on: bool) {
    PROCESS_MODE.store(on, ::core::sync::atomic::Ordering::Relaxed);
}

/// Whether the running thread is a process. Read and written by the scheduler
/// when it switches, so it is a per-thread fact rather than a global one.
pub fn process_mode() -> bool {
    PROCESS_MODE.load(::core::sync::atomic::Ordering::Relaxed)
}

pub fn in_process_public() -> bool {
    in_process()
}

fn in_process() -> bool {
    PROCESS_MODE.load(::core::sync::atomic::Ordering::Relaxed)
}

/// Ends the running thread and gives the CPU to the next one. It never returns:
/// the thread's stack is abandoned with it.
pub fn finish_thread() -> ! {
    // The flag that says "a process is running" belongs to the thread that is
    // ending. It used to be left on, and the next program the loader entered
    // synchronously - which is not a process and has a kernel frame to return
    // to - then read it as its own and took the process exit path, killing the
    // thread that entered it. A flag that outlives its owner is a flag that
    // lies to the next caller.
    set_process_mode(false);
    match system() {
        Some(system) => {
            // A process that ends takes its handles with it. This is the path
            // that most needs the reference count: without it every object a
            // dying process held is leaked.
            let thread = system.sched.current();
            let closed = system.ipc.close_all(thread);
            crate::memory::print_line("thread: its process gave up handles ", closed, "");
            system.sched.finish()
        }
        None => loop {
            // SAFETY: nothing to switch to; the machine has nothing to run.
            unsafe { ::core::arch::asm!("cli", "hlt", options(nomem, nostack)) }
        },
    }
}

pub fn kernel_gs_value() -> u64 {
    // SAFETY: written once at init.
    unsafe { KERNEL_GS_VALUE }
}

pub fn set_kernel_stack(top: u64) {
    // SAFETY: written by the scheduler with one thread running, read by the
    // entry stub of the same thread.
    unsafe { KERNEL_STACK_TOP = top };
}
/// The kernel stack, with the alignment the code that runs on it assumes.
///
/// A `[u8; N]` is aligned to one byte, so the top of this stack was only
/// sixteen-byte aligned by luck: it inherited whatever the linker chose for the
/// array's address, and the entry stub then handed the compiler a stack that
/// could be eight bytes off. Code that copies a struct with `movaps` faults on
/// a stack like that, which is exactly what a runner's newer compiler produced
/// and this machine's older one never did - a fault that only shows up on
/// somebody else's toolchain. The wrapper states the alignment instead of
/// hoping for it.
#[repr(align(16))]
struct KernelStack([u8; 16 * 1024]);

static mut KERNEL_STACK: KernelStack = KernelStack([0; 16 * 1024]);
#[no_mangle]
pub static mut LEAVING: u64 = 0;
#[no_mangle]
pub static mut RETURN_RSP: u64 = 0;
/// The kernel's callee-saved registers, saved on the way into ring 3 and put
/// back on the way out. Without this the kernel resumes with whatever the user
/// program left in rbx, rbp and r12-r15, and the first function that kept
/// something live in one of them reads the wrong value - which is how a return
/// from a user process ended in a general protection fault a few instructions
/// later, most of the time.
#[used]
#[no_mangle]
pub static mut SAVED: [u64; 6] = [0; 6];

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

/// The stack pointer to hand a program when it enters ring 3.
///
/// A function compiled for the C calling convention expects, at its first
/// instruction, a stack that is eight bytes below a sixteen-byte boundary -
/// because a call pushed a return address onto an aligned stack. Handing a
/// program a sixteen-byte-aligned pointer instead puts every frame it builds
/// eight bytes off, and the compiler is entitled to store to those frames with
/// an instruction that faults when they are misaligned. That is not a theory:
/// it is a General Protection fault at a `movdqa`, on a runner's compiler and
/// not on this machine's.
///
/// So the rule lives in one place, and both callers ask for it rather than
/// subtracting sixteen and hoping.
pub fn user_stack_pointer(top: usize) -> usize {
    (top & !0xF) - 8
}

/// The kernel stack the entry stub and the TSS both use, as (bottom, top).
pub fn kernel_stack_range() -> (usize, usize) {
    // SAFETY: only the address is taken, and the stack outlives every use.
    let bottom = unsafe { ::core::ptr::addr_of!(KERNEL_STACK.0) as usize };
    (bottom, bottom + 16 * 1024)
}

pub fn init(window: (usize, usize)) -> Result<(), &'static str> {
    if !has_syscall() {
        return Err("syscall: this CPU has no SYSCALL instruction");
    }
    // SAFETY: set once, before ring 3 can run.
    unsafe {
        USER_WINDOW = window;
        crate::thread::set_window(window);
        crate::thread::record_window(window);
        // Sixteen-byte aligned at the top, because the calls made on this stack
        // are: the ABI puts a frame's return address at rsp and expects the
        // stack below it to be sixteen-byte aligned, and a compiler is entitled
        // to use an aligned store on that assumption.
        let stack = (::core::ptr::addr_of_mut!(KERNEL_STACK.0) as usize + 16 * 1024) & !0xF;
        PER_CPU.kernel_rsp = stack as u64;
        KERNEL_STACK_TOP = stack as u64;
        crate::thread::set_boot_context(crate::memory::current_root_address(), stack as u64);
        KERNEL_GS_VALUE = ::core::ptr::addr_of!(PER_CPU) as u64;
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
    // The fourth argument of a call that has one arrives in r10, which is where
    // the convention puts it because SYSCALL itself writes rcx and r11. It is
    // taken out of r10 here, first thing, because the next instruction reuses
    // r10 to hold the program's stack pointer - a call that carried its fourth
    // argument past that point handed the kernel its own stack address instead,
    // and a create wrote fifty bytes where the program asked for thirty-four.\n
    mov r8, r10\n
    mov r10, rsp\n
    mov rsp, qword ptr [rip + KERNEL_STACK_TOP]\n
    // Sixteen bytes, not eight: the call below must leave rsp sixteen-byte
    // aligned, and one push is the difference between a kernel that works and
    // one that faults at a small address inside the program that called it.\n
    sub rsp, 16\n
    mov qword ptr [rsp], r10\n
    mov qword ptr [rip + SYSCALL_RSP], rsp\n
    fxsave64 [rip + SYSCALL_AREA]\n
    push rcx\n
    push r11\n
    mov ecx, 0x10\n
    mov ds, cx\n
    mov es, cx\n
    mov rcx, rdx\n
    mov rdx, rsi\n
    mov rsi, rdi\n
    mov rdi, rax\n
    call syscall_dispatch\n
    pop r11\n
    pop rcx\n
    fxrstor64 [rip + SYSCALL_AREA]\n
    cmp qword ptr [rip + LEAVING], 0\n
    jne 2f\n
    // Through rdx, not rax: rax is the value the call returns, and loading the
    // program's stack pointer into it turned every syscall's answer into the
    // program's own stack address.\n
    mov rdx, qword ptr [rsp]\n
    add rsp, 16\n
    // The user's data segments, put back. The entry loaded the kernel's so the
    // kernel could touch its own memory; leaving them there runs ring 3 with a
    // DPL-0 data segment, which the next ordinary memory access faults on.\n
    mov r8d, 0x2B\n
    mov ds, r8w\n
    mov es, r8w\n
    // Back to ring 3 with an iretq and the selectors written out, not with
    // SYSRET. SYSRET builds CS and SS from STAR by arithmetic, and a machine
    // whose processor answers that arithmetic differently returns a frame whose
    // SS is not the user's - which is a General Protection fault three
    // instructions later, inside the next interrupt's return, with the numbers
    // already lost. A frame with 0x2B and 0x33 in it is the same on every
    // processor, and this path is not hot enough for the cycles to matter.\n
    // Interrupts off while the frame is built: the top of this stack is the one
    // the CPU switches to for an interrupt from ring 3, so a tick between the
    // pushes would land on the frame.\n
    cli\n
    push 0x2B\n
    push rdx\n
    push 0x202\n
    push 0x33\n
    push rcx\n
    swapgs\n
    iretq\n
2:  mov rsp, qword ptr [rip + RETURN_RSP]\n
    mov rbx, qword ptr [rip + SAVED + 0]\n
    mov rbp, qword ptr [rip + SAVED + 8]\n
    mov r12, qword ptr [rip + SAVED + 16]\n
    mov r13, qword ptr [rip + SAVED + 24]\n
    mov r14, qword ptr [rip + SAVED + 32]\n
    mov r15, qword ptr [rip + SAVED + 40]\n
    swapgs\n
    ret"
);

#[no_mangle]
pub extern "C" fn syscall_dispatch(number: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
    let _ = e;
    {
        // Said once per thread, measured rather than reasoned about: the
        // alignment the entry left the stack in before it called this.
        static SEEN: [::core::sync::atomic::AtomicBool; 64] =
            [const { ::core::sync::atomic::AtomicBool::new(false) }; 64];
        let slot = crate::thread::current_slot();
        if slot < 64 && !SEEN[slot].swap(true, ::core::sync::atomic::Ordering::Relaxed) {
            // SAFETY: written by the entry, read here, one thread at a time.
            let align = unsafe { SYSCALL_RSP } & 15;
            crate::memory::print_line("syscall: slot ", slot, "");
            crate::memory::print_line("syscall: stack alignment at the call ", align as usize, "");
        }
    }
    let result: i64 = match number {
        DEBUG_WRITE => debug_write(a as usize, b as usize),
        IPC_TRANSFER => ipc_transfer(a as u32, b as usize, c as u32),
        IPC_CALL_HANDLE => ipc_call_handle(a as u32, b, c as usize),
        FILE_OPEN => file_open(a as usize, b as usize),
        FILE_READ => file_read(a as i64, b as usize, c as usize),
        FILE_CLOSE => file_close(a as i64),
        FILE_LIST => file_list(a as usize, b as usize),
        FILE_SEEK => file_seek(a as i64, b as i64, c as i64),
        FILE_WRITE => file_write(a as i64, b as usize, c as usize),
        FILE_CREATE => file_create(a as usize, b as usize, c as usize, d as usize),
        MEMORY_MAP => memory_map(a as usize),
        WINDOW_CREATE => window_create(),
        WINDOW_ATTACH => window_attach(a as u32, b != 0),
        WINDOW_PRESENT => window_present(a as u32),
        WINDOW_INFO => window_info(a as u32, b as usize),
        WINDOW_COUNT => crate::windows::count() as i64,
        NET_CONNECT => net_connect(a as usize, b as usize, c as u32),
        NET_SEND => net_send(a as i64, b as usize, c as usize),
        NET_RECV => net_recv(a as i64, b as usize, c as usize),
        NET_CLOSE => net_close(a as i64),
        EXIT => exit(a as i32),
        YIELD => yield_now(),
        IPC_CALL => ipc_call(a as u32, b),
        IPC_RECV => ipc_recv(c as usize),
        IPC_REPLY => ipc_reply(a as u64, b),
        _ => ENOSYS,
    };
    result as u64
}

/// Ask for a connection by name and port, and get a handle to it.
///
/// The name is resolved here because the resolver and the routing table are
/// here; the program asks for a name, which is what it knows. A connection that
/// does not open is EAGAIN rather than a handle that looks open: the difference
/// between "nothing yet" and "here is something" is the whole value of a handle.
fn net_connect(name_pointer: usize, name_length: usize, port: u32) -> i64 {
    let name = match user_range(name_pointer, name_length) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    if port == 0 || port > 65535 {
        return EINVAL;
    }
    let Some(system) = system() else {
        return EBADF;
    };
    // With the smoltcp feature on, the program's connect is smoltcp's: the
    // hand-written stack below stays compiled but is not reached from here.
    #[cfg(feature = "smoltcp-net")]
    {
        if let Ok(text) = core::str::from_utf8(name) {
            let opened = crate::drivers::net::with_network(|network| {
                network.connect_for_program(text, port as u16)
            });
            if let Some(Some(connection)) = opened {
                let rights = Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER);
                return match system.ipc.install_connection_in(process(), connection, rights) {
                    Ok(handle) => {
                        // The handle is the program's whole view of the
                        // connection, so it is printed once here and again on
                        // the first send and the first receive: three lines
                        // with the same number are what shows the program kept
                        // one connection across three syscalls.
                        announce_handle(0, "the program's connection is handle", handle);
                        handle as i64
                    }
                    Err(err) => error_code(err),
                };
            }
            return EBADF;
        }
    }
    #[allow(unreachable_code)]
    let opened = crate::drivers::net::with_network(|network| {
        let mut said = abi::fmt::Buf::new();
        said.push_str("net: a program asked for ")
            .push_str(core::str::from_utf8(name).unwrap_or("?"))
            .push_str(" on port ")
            .push_u64(port as u64)
            .push_str("\n");
        crate::drivers::net::announce(said.as_str().as_bytes());
        match network.resolve(name) {
            Some(peer) => {
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: that name is ")
                    .push_u64(peer[0] as u64)
                    .push_str(".")
                    .push_u64(peer[1] as u64)
                    .push_str(".")
                    .push_u64(peer[2] as u64)
                    .push_str(".")
                    .push_u64(peer[3] as u64)
                    .push_str(", opening\n");
                crate::drivers::net::announce(said.as_str().as_bytes());
                network.report_rings("before the handshake");
                // A port of its own: 40001 is the one the boot chain's own fetch
                // uses, and reusing it in the same boot put a fresh SYN on a port
                // the network still had a closed connection on. The dumps side by
                // side are what showed it - same source port, different sequence,
                // and only one of the two was answered.
                // A source port per connection. One port for every connection
                // looked fine until a second one was opened in the same boot: the
                // network still had the first one's closed connection on 45000 and
                // dropped the new SYN, which is exactly what the boot chain's own
                // fetch taught once already.
                static mut NEXT_PORT: u16 = 45000;
                let our_port = unsafe {
                    let port = NEXT_PORT;
                    NEXT_PORT = if NEXT_PORT >= 45999 { 45000 } else { NEXT_PORT + 1 };
                    port
                };
                let opened = network.connect(peer, port as u16, our_port);
                network.report_rings("after the handshake");
                crate::drivers::net::announce(if opened.is_some() {
                    b"net: the handshake completed\n"
                } else {
                    b"net: the handshake did not complete\n"
                });
                opened
            }
            None => {
                crate::drivers::net::announce(b"net: that name did not resolve\n");
                None
            }
        }
    });
    match opened {
        Some(Some(connection)) => {
            // A connection is sendable and receivable and handable on, and
            // nothing else: no right to close another program's connection, no
            // right to reach the card.
            let rights = Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER);
            match system.ipc.install_connection_in(process(), connection, rights) {
                Ok(handle) => handle as i64,
                Err(err) => error_code(err),
            }
        }
        _ => EAGAIN,
    }
}

/// Say a handle once, the first time a syscall reaches a connection through it.
///
/// The first send and the first receive are the ones worth seeing: after that
/// the same handle would be a line per poll.
fn announce_handle(kind: usize, what: &str, handle: u32) {
    static mut SAID: [[u32; 8]; 3] = [[u32::MAX; 8]; 3];
    // SAFETY: one core, and this only ever sets a slot to the handle it is
    // called with.
    let first = unsafe {
        let said = &mut (*core::ptr::addr_of_mut!(SAID))[kind];
        match said.iter().position(|seen| *seen == handle) {
            Some(_) => false,
            None => match said.iter().position(|seen| *seen == u32::MAX) {
                Some(free) => {
                    said[free] = handle;
                    true
                }
                None => false,
            },
        }
    };
    if first {
        let mut said = abi::fmt::Buf::new();
        said.push_str("net: ")
            .push_str(what)
            .push_str(" ")
            .push_u64(handle as u64)
            .push_str("\n");
        crate::drivers::net::announce(said.as_str().as_bytes());
    }
}

fn net_send(handle: i64, pointer: usize, length: usize) -> i64 {
    let bytes = match user_range(pointer, length) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    let process = process();
    let connection = match system.ipc.connection_mut_in(process, handle as u32, Rights::WRITE) {
        Ok(connection) => connection,
        Err(err) => return error_code(err),
    };
    announce_handle(1, "the program sends on handle", handle as u32);
    match crate::drivers::net::with_network(|network| network.send(connection, bytes)) {
        Some(Some(written)) => written as i64,
        _ => EAGAIN,
    }
}

fn net_recv(handle: i64, pointer: usize, length: usize) -> i64 {
    let bytes = match user_range(pointer, length) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    let process = process();
    let connection = match system.ipc.connection_mut_in(process, handle as u32, Rights::READ) {
        Ok(connection) => connection,
        Err(err) => return error_code(err),
    };
    announce_handle(2, "the program receives on handle", handle as u32);
    let answered = crate::drivers::net::with_network(|network| network.receive(connection, bytes));
    {
        let mut said = abi::fmt::Buf::new();
        said.push_str("net: recv for ")
            .push_u64(length as u64)
            .push_str(" bytes answered ");
        match answered {
            Some(Some(read)) => {
                said.push_u64(read as u64);
            }
            Some(None) => {
                said.push_str("nothing yet");
            }
            None => {
                said.push_str("no network");
            }
        }
        said.push_str("\n");
        crate::drivers::net::announce(said.as_str().as_bytes());
    }
    match answered {
        Some(Some(read)) => read as i64,
        _ => EAGAIN,
    }
}

fn net_close(handle: i64) -> i64 {
    use abi::ipc::Endpoints;
    let Some(system) = system() else {
        return EBADF;
    };
    let process = process();
    // A connection a program gives up is a FIN, not a leak. The handle is about
    // to be dropped, and the socket the stack holds has to go with it: the
    // third connection of a boot was refused EAGAIN because the process's
    // eight-object table was full of two connections nothing would ever use.
    let names_connection = system
        .ipc
        .connection_mut_in(process, handle as u32, Rights::READ)
        .is_ok();
    if names_connection {
        crate::drivers::net::with_network(|network| network.close_for_program());
    }
    match system.close(handle as u32) {
        Ok(()) => 0,
        Err(err) => error_code(err),
    }
}

/// The IPC calls, on the primitive the kernel already has.
///
/// They are three of the twenty-one numbers rather than capabilities, and that
/// is deliberate: this is the step that proves the primitive from ring 3 before
/// the table is deleted. The object they act on is named by a handle, so the
/// authority check is the same one a capability invocation will make; what is
/// still table-shaped is only the number that says "this is a call".
/// The process the running thread acts for. Every per-process table is reached
/// through this, so a syscall cannot quietly use the wrong one.
fn process() -> usize {
    system().map(|system| system.current_process()).unwrap_or(0)
}

fn system() -> Option<&'static mut crate::ipc::System> {
    // SAFETY: the address is written once before ring 3 runs, and a syscall is
    // the only reader. There is one core, so there is no concurrent writer.
    let address = unsafe { SYSTEM };
    if address == 0 {
        return None;
    }
    Some(unsafe { &mut *(address as *mut crate::ipc::System) })
}

pub fn error_code(error: abi::ipc::IpcError) -> i64 {
    use abi::thread::Threads as _;
use abi::ipc::IpcError;
    match error {
        IpcError::BadHandle => EBADF,
        IpcError::NoRoom => EAGAIN,
        IpcError::NotServer | IpcError::NoCall | IpcError::AlreadyAnswered => EINVAL,
        IpcError::CrossProcess => EPERM,
        IpcError::NotPermitted => EACCES,
        IpcError::WrongType => EINVAL,
    }
}

fn ipc_call(handle: u32, request: u64) -> i64 {
    use abi::ipc::Endpoints;
    match system() {
        None => ENOSYS,
        Some(system) => match system.call(handle, request) {
            Ok(reply) => reply as i64,
            Err(error) => self::error_code(error),
        },
    }
}

fn ipc_recv(token_out: usize) -> i64 {
    use abi::ipc::Endpoints;
    let (request, token) = match system() {
        None => return ENOSYS,
        Some(system) => match system.recv() {
            Ok(pair) => pair,
            Err(error) => return self::error_code(error),
        },
    };
    // The token has to get back to the server, and the server is the caller, so
    // it is written into the caller's own page. The same check the debug write
    // makes: the address must be inside the window ring 3 was given.
    let (base, end) = unsafe { USER_WINDOW };
    if token_out < base || token_out.saturating_add(8) > end {
        return EINVAL;
    }
    // SAFETY: the range was just checked to lie inside the mapped user window.
    unsafe { ::core::ptr::write_unaligned(token_out as *mut u64, token) };
    request as i64
}

fn ipc_reply(token: u64, reply: u64) -> i64 {
    use abi::ipc::Endpoints;
    match system() {
        None => ENOSYS,
        Some(system) => match system.reply(token, reply) {
            Ok(()) => 0,
            Err(error) => self::error_code(error),
        },
    }
}

/// A range of the program's own memory, or nothing. Every pointer a program
/// hands the kernel goes through this: a kernel that trusts a user pointer is a
/// kernel that writes wherever the program says.
/// Every page a program hands the kernel must be present *and* the program's.
/// The lower half is where the kernel's own identity map lives, so presence
/// alone is not permission: a program can name an address that is mapped and is
/// not its memory, and the kernel must refuse it here rather than trust it.
fn user_pages(pointer: usize, len: usize) -> bool {
    let (region_base, region_end) = crate::memory::USER_REGION;
    let (base, end) = crate::thread::window();
    if base == 0 && end == 0 {
        // A thread with no window has no program: nothing it names is a
        // program's pointer.
        return false;
    }
    if pointer < base || pointer.saturating_add(len) > end {
        return false;
    }
    if pointer < region_base || pointer.saturating_add(len) > region_end {
        return false;
    }
    if len == 0 {
        return true;
    }
    // Probe only what the window already allows: a page the window does not
    // name is refused above, and probing an address outside it walks tables
    // that may not be there.
    let first = pointer & !0xfff;
    let last = (pointer + len - 1) & !0xfff;
    let mut page = first;
    loop {
        let (present, user, _) = crate::memory::probe(page);
        if !present || !user {
            return false;
        }
        if page == last {
            return true;
        }
        page += 4096;
    }
}

fn user_range(pointer: usize, len: usize) -> Option<&'static mut [u8]> {
    // The window is the whole user region, not the image that happens to be
    // running: every process's pages live in it, and whether a page belongs to
    // *this* process is the MMU's answer, not a global's. The check here is for
    // the kernel's own safety - it must never dereference a pointer that is not
    // user memory at all.
    let (base, end) = crate::thread::window();
    if !user_pages(pointer, len) {
        return None;
    }
    // In the user half is not the same as mapped: a program can pass an address
    // in the half that its own space does not name, and the kernel must refuse
    // it here rather than fault on it.
    if !crate::memory::probe(pointer).0 {
        return None;
    }
    // SAFETY: the range was just checked to lie inside the mapped user window,
    // and one program is running, so nothing else holds it.
    Some(unsafe { ::core::slice::from_raw_parts_mut(pointer as *mut u8, len) })
}

/// A descriptor is a handle. Opening a file installs the file as an object in
/// the caller's table and returns the handle as the number the program uses,
/// so everything that was true of a handle is now true of a file: it belongs to
/// the process, it carries rights, it can be closed once, and a stale one names
/// nothing.
fn file_open(pointer: usize, len: usize) -> i64 {
    let bytes = match user_range(pointer, len) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let file = match crate::files::open(bytes) {
        Ok(file) => file,
        Err(err) => return err,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    // A file opened for reading is readable and handable on, and nothing else.
    match system.install_file_in(process(), file, Rights::READ.union(Rights::TRANSFER)) {
        Ok(handle) => handle as i64,
        Err(err) => error_code(err),
    }
}

fn file_read(descriptor: i64, pointer: usize, len: usize) -> i64 {
    let bytes = match user_range(pointer, len) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    let process = process();
    match system.file_mut_in(process, descriptor as u32, Rights::READ) {
        Ok(file) => crate::files::read(file, bytes),
        Err(err) => {
            // Which of the three refusals this was, and for which process: a
            // number that names nothing, an object that is not a file, and a
            // handle without the right are different defects.
            let code = error_code(err);
            crate::memory::print_line("files: read refused, process ", process, "");
            crate::memory::print_line("files: read refused, handle ", descriptor as usize, "");
            crate::memory::print_line("files: read refused, reason ", code as usize, "");
            code
        }
    }
}

fn file_write(descriptor: i64, pointer: usize, len: usize) -> i64 {
    let bytes = match user_range(pointer, len) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    match system.file_mut_in(process(), descriptor as u32, Rights::WRITE) {
        Ok(file) => crate::files::write(file, bytes),
        Err(err) => error_code(err),
    }
}

fn file_seek(descriptor: i64, offset: i64, whence: i64) -> i64 {
    let Some(system) = system() else {
        return EBADF;
    };
    match system.file_mut_in(process(), descriptor as u32, Rights::READ) {
        Ok(file) => crate::files::seek(file, offset, whence),
        Err(err) => error_code(err),
    }
}

/// Closing a file is closing a handle: the object goes when the last handle to
/// it does, which is what makes two handles to one file behave.
fn file_close(descriptor: i64) -> i64 {
    use abi::ipc::Endpoints;
    match system() {
        Some(system) => match system.close(descriptor as u32) {
            Ok(()) => 0,
            Err(err) => error_code(err),
        },
        None => EBADF,
    }
}

/// Where a program's anonymous mappings live: a region of its own, far from the
/// image, the stack and the arena the loader maps, so a growing heap can never
/// land on something that is already there. The user half runs to
/// 0x0000_8000_0000_0000, so a gigabyte from here is a range nothing else uses.
const HEAP_BASE: usize = 0x0000_4000_0000_0000;
const HEAP_LIMIT: usize = 0x0000_4000_4000_0000;
/// The most one call may map: 32 MiB, which is more than any single allocation
/// in a browser and keeps a wrong length from eating the machine.
const MAP_MAX_PAGES: usize = 8192;

/// The next free address of each thread's heap, by slot.
static mut MAP_NEXT: [usize; 64] = [0; 64];

/// Maps anonymous, zeroed, writable pages into the calling program's own space
/// and returns the address they start at.
///
/// The pages belong to the process that asked: they are mapped in its root, so
/// another process cannot reach them even if it guesses the address, which is
/// the boundary this kernel already enforces for everything else. The window a
/// program's pointers may name is extended to cover them, because a program
/// that has just been handed memory must be able to pass it back to us.
fn memory_map(bytes: usize) -> i64 {
    use crate::files::ENOMEM;
    if bytes == 0 {
        return EINVAL;
    }
    let pages = (bytes + 4095) / 4096;
    if pages > MAP_MAX_PAGES {
        return ENOMEM;
    }
    let slot = crate::thread::current_slot();
    if slot >= 64 {
        return ENOMEM;
    }
    // SAFETY: one core, and this is the only writer of the table.
    let table = unsafe { &mut *core::ptr::addr_of_mut!(MAP_NEXT) };
    let start = if table[slot] == 0 { HEAP_BASE } else { table[slot] };
    let end = match start.checked_add(pages * 4096) {
        Some(end) if end <= HEAP_LIMIT => end,
        _ => return ENOMEM,
    };
    for page in 0..pages {
        let address = start + page * 4096;
        let frame = match crate::memory::user_frame() {
            Ok(frame) => frame,
            Err(_) => return ENOMEM,
        };
        // SAFETY: the frame is the kernel's until it is mapped, and the direct
        // map is how the kernel writes to physical memory.
        unsafe {
            let at = crate::memory::direct(frame);
            for index in 0..4096 {
                core::ptr::write_volatile(at.add(index), 0u8);
            }
        }
        if crate::memory::map_user_page_quiet(address, frame, true, false).is_err() {
            return ENOMEM;
        }
    }
    crate::memory::flush_translations();
    table[slot] = end;
    let (base, window_end) = crate::thread::window();
    if end > window_end {
        crate::thread::set_window((base, end));
        crate::thread::record_window((base, end));
    }
    start as i64
}

/// Creates a file from the program's own memory: a name and the bytes to put in
/// it, both in the caller's space. The name is copied out first so the two
/// ranges are not held at once - one window, two pointers, and a checker that
/// can only be trusted if it sees each range on its own.
fn file_create(pointer: usize, len: usize, data: usize, data_len: usize) -> i64 {
    if len == 0 || len > 32 {
        return EINVAL;
    }
    let mut path = [0u8; 32];
    match user_range(pointer, len) {
        Some(bytes) => path[..len].copy_from_slice(bytes),
        None => return EINVAL,
    }
    let data = match user_range(data, data_len) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let file = match crate::files::create(&path[..len], data) {
        Ok(file) => file,
        Err(err) => return err,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    // A created file is readable and writable by the process that made it, and
    // by anybody it is handed to, at the rights it is handed over with.
    match system.install_file_in(
        process(),
        file,
        Rights::READ.union(Rights::WRITE).union(Rights::TRANSFER),
    ) {
        Ok(handle) => handle as i64,
        Err(err) => error_code(err),
    }
}

fn file_list(pointer: usize, len: usize) -> i64 {
    match user_range(pointer, len) {
        Some(bytes) => crate::files::list(bytes),
        None => EINVAL,
    }
}

/// The facts a compositor needs about a window, written into the caller's own
/// memory: width, height, and whether a frame has been presented. A program
/// that had to be told these at build time could not use a window it did not
/// open itself.
/// A window is made for the process the kernel says is running, never for a
/// process the program names. The argument is still accepted so the syscall
/// number keeps its shape, and it is deliberately not read.
fn window_create() -> i64 {
    let Some(system) = system() else {
        return EBADF;
    };
    match system.create_window() {
        Ok(handle) => handle as i64,
        Err(err) => error_code(err),
    }
}

/// Mapping a surface is a capability decision: the handle must carry MAP_READ,
/// and a writable map also needs MAP_WRITE. A compositor holds a read-only
/// handle and cannot write a client's pixels even if it asks.
fn window_attach(handle: u32, writable: bool) -> i64 {
    let Some(system) = system() else {
        return EBADF;
    };
    let mut rights = Rights::MAP_READ;
    if writable {
        rights = rights.union(Rights::MAP_WRITE);
    }
    match system.window(handle, rights) {
        Ok(index) => crate::windows::attach(index, writable),
        Err(err) => error_code(err),
    }
}

fn window_present(handle: u32) -> i64 {
    let Some(system) = system() else {
        return EBADF;
    };
    match system.window(handle, Rights::CONTROL) {
        Ok(index) => crate::windows::present(index),
        Err(err) => error_code(err),
    }
}

fn window_info(handle: u32, pointer: usize) -> i64 {
    let Some(system) = system() else {
        return EBADF;
    };
    let index = match system.window(handle, Rights::MAP_READ) {
        Ok(index) => index,
        Err(err) => return error_code(err),
    };
    let facts = match crate::windows::info(index) {
        Some(facts) => facts,
        None => return EBADF,
    };
    match user_range(pointer, 12) {
        Some(bytes) => {
            bytes[0..4].copy_from_slice(&(facts.1 as u32).to_le_bytes());
            bytes[4..8].copy_from_slice(&(facts.2 as u32).to_le_bytes());
            bytes[8..12].copy_from_slice(&facts.3.to_le_bytes());
            0
        }
        None => EINVAL,
    }
}

/// Serves one call on the endpoint this thread is the server of, and answers
/// it with a handle to `file`. Used by the boot's own server; a program would
/// call IPC_RECV and IPC_REPLY itself.
pub fn serve_one_with_file(file: crate::files::File) -> i64 {
    use abi::ipc::Endpoints;
    let Some(system) = system() else {
        return EBADF;
    };
    let (request, token) = match system.recv() {
        Ok(pair) => pair,
        Err(err) => return error_code(err),
    };
    // The file goes into the serving thread's own process, not into the
    // boot's: a service that installs its objects in somebody else's table is
    // a service whose exit takes that table with it.
    let me = system.sched.current();
    let handle = match system.install_file(
        me,
        file,
        Rights::READ.union(Rights::TRANSFER),
    ) {
        Ok(handle) => handle,
        Err(err) => return error_code(err),
    };
    match system.reply_with_handle(token, request, handle, Rights::READ.union(Rights::TRANSFER)) {
        Ok(()) => 0,
        Err(err) => error_code(err),
    }
}

fn ipc_call_handle(handle: u32, request: u64, pointer: usize) -> i64 {
    use abi::ipc::Endpoints;
    let out = match user_range(pointer, 8) {
        Some(bytes) => bytes,
        None => return EINVAL,
    };
    let Some(system) = system() else {
        return EBADF;
    };
    match system.call_with_handle(handle, request) {
        Ok((answer, carried)) => {
            out[0..8].copy_from_slice(&(carried as u64).to_le_bytes());
            answer as i64
        }
        Err(err) => {
            // The buffer carries the reason. A program that only saw a zero
            // handle could not tell "the answer carried none" from "the
            // transfer was refused", and those are different defects.
            let code = error_code(err);
            out[0..8].copy_from_slice(&code.to_le_bytes());
            code
        }
    }
}

fn ipc_transfer(handle: u32, to: usize, rights: u32) -> i64 {
    use abi::ipc::Endpoints;
    match system() {
        Some(system) => match system.transfer(handle, to, Rights::from_bits(rights)) {
            Ok(handle) => handle as i64,
            Err(err) => error_code(err),
        },
        None => EBADF,
    }
}

fn debug_write(pointer: usize, len: usize) -> i64 {
    {
        static ONCE: ::core::sync::atomic::AtomicBool = ::core::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, ::core::sync::atomic::Ordering::Relaxed) {
            let rsp: u64;
            // SAFETY: reading the stack pointer the entry landed on.
            unsafe { ::core::arch::asm!("mov {}, rsp", out(reg) rsp) };
            crate::memory::print_line("debug: first write, slot ", crate::thread::current_slot(), "");
            crate::memory::print_line("debug: its stack top ", crate::thread::kernel_stack_top(crate::thread::current_slot()) as usize, "");
            crate::memory::print_line("debug: rsp at entry ", rsp as usize, "");
        }
    }
    let (base, end) = crate::thread::window();
    if !user_pages(pointer, len) {
        // Say so. A call that is refused and says nothing is a call that looks
        // like a program printing nothing, and that has cost an hour already.
        crate::memory::print_line("user: write refused, pointer ", pointer, "");
        crate::memory::print_line("user: write refused, length ", len, "");
        crate::memory::print_line("user: window starts ", base, "");
        crate::memory::print_line("user: window ends ", end, "");
        return EINVAL;
    }
    // SAFETY: the range was just checked to lie inside the mapped user window.
    let bytes = unsafe { ::core::slice::from_raw_parts(pointer as *const u8, len) };
    // Every line a program writes is stamped with the machine's own clock, so
    // a program's own timing cannot be the only evidence of what it cost: the
    // kernel knows when the line arrived, in ticks.
    crate::boot::debug_print("user [");
    // Raw TSC ticks: the kernel's own reading of when the line arrived. The
    // calibration turns them into milliseconds, and the log keeps them exact.
    let millis = crate::boot::rdtsc();
    let mut digits = [0u8; 20];
    let mut count = 0;
    let mut value = millis;
    if value == 0 {
        digits[0] = b'0';
        count = 1;
    }
    while value > 0 {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
    }
    while count > 0 {
        count -= 1;
        crate::boot::debug_byte(digits[count]);
    }
    crate::boot::debug_print("] ");
    for byte in bytes {
        crate::boot::debug_byte(*byte);
    }
    if !bytes.ends_with(b"\n") {
        crate::boot::debug_byte(b'\n');
    }
    len as i64
}

/// Gives up the rest of this thread's turn. Numbered rather than invoked
/// because a thread with no handles could not invoke anything.
fn yield_now() -> i64 {
    match system() {
        None => ENOSYS,
        Some(system) => {
            system.sched.switch_next();
            0
        }
    }
}

/// Leaves ring 3 the way an exit does, from a fault rather than from a syscall.
///
/// A page fault is a boundary being enforced by the CPU, and a kernel that can
/// only halt on one cannot say whether the process that owns the memory it
/// protected is still there. This returns to whoever called `enter_user`, with
/// the fault's own words already printed by the handler.
///
/// # Safety
/// Only from the fault handler, and only after `enter_user` saved the kernel's
/// stack pointer in `RETURN_RSP`.
pub unsafe fn leave_from_fault() -> ! {
    // An iretq with the kernel's own selectors, not a stack swap and a `ret`.
    // The first version did the latter and worked most of the time: the user
    // data segments were still loaded and the exception frame was still on the
    // interrupt stack, and about one run in three took a general protection
    // fault a few instructions later. A return that works most of the time is a
    // return with a bug in it.
    //
    // The frame the CPU wants is RIP, CS, RFLAGS, RSP, SS, pushed in that
    // order's reverse. The values: the return address `call enter_user` left
    // for us, the kernel's code selector 0x08, the kernel's data selector 0x10,
    // interrupts on, and the stack pointer just past that return address.
    ::core::arch::asm!(
        "mov rsp, qword ptr [rip + RETURN_RSP]",
        "mov r11, qword ptr [rsp]",
        "lea r10, [rsp + 8]",
        "mov rsp, r10",
        "push 0x10",
        "push r10",
        "push 0x202",
        "push 0x08",
        "push r11",
        "mov rbx, qword ptr [rip + SAVED + 0]",
        "mov rbp, qword ptr [rip + SAVED + 8]",
        "mov r12, qword ptr [rip + SAVED + 16]",
        "mov r13, qword ptr [rip + SAVED + 24]",
        "mov r14, qword ptr [rip + SAVED + 32]",
        "mov r15, qword ptr [rip + SAVED + 40]",
        "iretq",
        options(noreturn)
    )
}

fn exit(code: i32) -> i64 {
    crate::memory::print_line("user: exit code ", code as usize, "");
    if in_process() {
        // A process's exit is the end of its thread: there is nothing to return
        // to, because nothing called it.
        crate::memory::print_line("process: pid ", 0, " exited, its thread is done");
        finish_thread();
    }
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

/// Enters ring 3 with a frame built on the kernel stack.
///
/// Naked on purpose: the `call` into this leaves the return address at `rsp`,
/// and a Rust prologue would push over it before any inline asm could read it.
/// `exit` comes back through that address, so it has to be the real one.
///
/// # Safety
/// The entry and stack addresses must be mapped for ring 3, and the GDT and TSS
/// must already be loaded.
#[unsafe(naked)]
pub unsafe extern "C" fn enter_user(_entry: usize, _stack_top: usize) {
    ::core::arch::naked_asm!(
        // rdi = entry, rsi = stack top, per the C calling convention.
        "mov qword ptr [rip + RETURN_RSP], rsp",
        "mov qword ptr [rip + LEAVING], 0",
        "mov qword ptr [rip + SAVED + 0], rbx",
        "mov qword ptr [rip + SAVED + 8], rbp",
        "mov qword ptr [rip + SAVED + 16], r12",
        "mov qword ptr [rip + SAVED + 24], r13",
        "mov qword ptr [rip + SAVED + 32], r14",
        "mov qword ptr [rip + SAVED + 40], r15",
        // The ring 3 data selectors. ecx is dead here, so writing all of it
        // cannot destroy an operand the way a write to ax did.
        "mov ecx, 0x2B",
        "mov ds, cx",
        "mov es, cx",
        "mov fs, cx",
        // The general-purpose segment base, set explicitly rather than left to
        // whatever the last syscall left behind. A process entered from a
        // switch that happened inside another thread's syscall inherited the
        // kernel's gs base, and its first syscall then swapped in zero and
        // faulted writing gs:8. Ring 3 gets gs 0; the kernel keeps PER_CPU in
        // KERNEL_GS_BASE, which is what swapgs swaps to.
        "xor eax, eax",
        "xor edx, edx",
        "mov ecx, 0xC0000101",
        "wrmsr",
        "lea rax, [rip + KERNEL_GS_VALUE]",
        "mov rax, [rax]",
        "mov rdx, rax",
        "shr rdx, 32",
        "mov ecx, 0xC0000102",
        "wrmsr",
        // SS, RSP, RFLAGS with interrupts on, CS, RIP: the frame iretq wants.
        "push 0x2B",
        "push rsi",
        "push 0x202",
        "push 0x33",
        "push rdi",
        "iretq",
    )
}
