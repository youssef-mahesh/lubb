//! What the device seam costs, measured on the machine rather than reasoned
//! about: a call straight through the trait, and the same request sent as a
//! message to a server thread that dispatches it and answers.
//!
//! Both paths do the same work. The call path is `Ata::ping` through `&dyn
//! Device`; the message path is the same `ping` performed by the server thread
//! after a request has crossed the kernel's IPC and been dispatched. The
//! difference between the two timings is what the boundary costs, which is the
//! number that decides how far a driver can move out of the kernel.
//!
//! What the message path includes, said plainly: the request written into a
//! call record, the server thread woken, the caller blocked, the scheduler
//! switching to the server, the server resolving the handle, dispatching to the
//! device, answering, the caller woken and the scheduler switching back. What
//! it does not include: a capability check (there is none yet), a priority, or
//! an asynchronous completion. A sector read is measured separately because the
//! 512-byte payload does not cross this boundary in this version - the server
//! reads into its own buffer and answers with a value derived from it, so the
//! transfer is the device's and not the message's.

use abi::device::Device;
use abi::ipc::Endpoints;
use crate::device::{Ata, Usb};

/// Rounds per measurement. Enough for a median and a p95 that mean something.
const ROUNDS: usize = 200;

/// The operations a request can name, in the low bits of the request word.
const OP_PING: u64 = 0;
const OP_SECTOR: u64 = 1;

static mut DIRECT: [u64; ROUNDS] = [0; ROUNDS];
static mut MESSAGE: [u64; ROUNDS] = [0; ROUNDS];
static mut SECTOR_DIRECT: [u64; ROUNDS] = [0; ROUNDS];
static mut SECTOR_MESSAGE: [u64; ROUNDS] = [0; ROUNDS];
/// Where the server reads a sector to. It is the server's own buffer: the
/// caller does not see these bytes in this version, which is exactly the part
/// of the comparison that is missing and is reported as missing.
static mut SERVER_BUFFER: [u8; 512] = [0; 512];

fn system() -> Option<&'static mut crate::ipc::System> {
    crate::syscall::system()
}

/// The server: take a request, dispatch it to the device, answer.
extern "C" fn serve(_arg: usize) -> ! {
    loop {
        let Some(kernel) = system() else {
            crate::boot::halt();
        };
        let (request, token) = match kernel.recv() {
            Ok(pair) => pair,
            // Nothing to serve is not a reason to die: the caller may not have
            // called yet, and a server that exits leaves the next call blocked
            // for ever.
            Err(_) => continue,
        };
        let operation = request & 0xff;
        let answer = match operation {
            OP_PING => Ata.ping() as u64,
            OP_SECTOR => {
                let lba = request >> 8;
                // SAFETY: one server thread, and it is the only writer.
                let buffer = unsafe { &mut *core::ptr::addr_of_mut!(SERVER_BUFFER) };
                match Ata.sector(lba, buffer) {
                    Ok(()) => u64::from_le_bytes([
                        buffer[0], buffer[1], buffer[2], buffer[3], buffer[4], buffer[5],
                        buffer[6], buffer[7],
                    ]),
                    Err(_) => u64::MAX,
                }
            }
            _ => u64::MAX,
        };
        let Some(kernel) = system() else {
            crate::boot::halt();
        };
        let _ = kernel.reply(token, answer);
    }
}

fn median(samples: &mut [u64; ROUNDS]) -> u64 {
    samples.sort_unstable();
    samples[ROUNDS / 2]
}

fn percentile(samples: &mut [u64; ROUNDS], percent: usize) -> u64 {
    samples.sort_unstable();
    samples[(ROUNDS - 1) * percent / 100]
}

/// Runs the comparison and prints it. Called once, after the drivers are up and
/// before the program starts, so the numbers are of an otherwise idle machine.
pub fn run() {
    let Some(system) = system() else {
        crate::boot::debug_print("bench: no ipc, nothing measured\n");
        return;
    };
    let server = match system.sched.spawn_in(serve, 0, 0, (0, 0)) {
        Ok(slot) => slot,
        Err(_) => {
            crate::boot::debug_print("bench: no thread for the server\n");
            return;
        }
    };
    let handle = match system.create(server) {
        Ok(handle) => handle,
        Err(_) => {
            crate::boot::debug_print("bench: no endpoint\n");
            return;
        }
    };

    // Warm the paths once each, so the first sample is not a first-call cost
    // the rest do not pay.
    let _ = Ata.ping();
    let _ = system.call(handle, OP_PING);

    for round in 0..ROUNDS {
        let started = crate::boot::rdtsc();
        let _ = Ata.ping();
        // SAFETY: one thread measures; the array is this module's.
        unsafe { DIRECT[round] = crate::boot::rdtsc().wrapping_sub(started) };
    }
    for round in 0..ROUNDS {
        let started = crate::boot::rdtsc();
        let _ = system.call(handle, OP_PING);
        // SAFETY: as above.
        unsafe { MESSAGE[round] = crate::boot::rdtsc().wrapping_sub(started) };
    }

    let mut buffer = [0u8; 512];
    for round in 0..ROUNDS {
        let started = crate::boot::rdtsc();
        let _ = Ata.sector(3, &mut buffer);
        // SAFETY: as above.
        unsafe { SECTOR_DIRECT[round] = crate::boot::rdtsc().wrapping_sub(started) };
    }
    for round in 0..ROUNDS {
        let started = crate::boot::rdtsc();
        let _ = system.call(handle, (3 << 8) | OP_SECTOR);
        // SAFETY: as above.
        unsafe { SECTOR_MESSAGE[round] = crate::boot::rdtsc().wrapping_sub(started) };
    }

    // SAFETY: the arrays are this module's and the measurements are finished.
    unsafe {
        report("ping direct", &mut DIRECT);
        report("ping message", &mut MESSAGE);
        report("sector direct", &mut SECTOR_DIRECT);
        report("sector message", &mut SECTOR_MESSAGE);
    }
}

fn report(label: &str, samples: &mut [u64; ROUNDS]) {
    let median = median(samples);
    let p95 = percentile(samples, 95);
    let mut text = abi::fmt::Buf::new();
    text.push_str("bench: ")
        .push_str(label)
        .push_str(" median ")
        .push_u64(median)
        .push_str(" ticks, p95 ")
        .push_u64(p95)
        .push_str(" ticks\n");
    crate::boot::debug_print(text.as_str());
}
