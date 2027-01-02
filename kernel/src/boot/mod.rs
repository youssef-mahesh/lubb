//! The handshake with the bootloader.
//!
//! Limine reads a list of *requests* out of a special section of the kernel
//! binary before it jumps to us. For every request it understands it writes
//! back a *response*: a pointer to a struct it has filled in. There is no call
//! into the firmware from here; by the time `_start` runs, the answers are
//! already in memory.
//!
//! The struct layouts and magic numbers below are copied from Limine's own
//! `limine-protocol/include/limine.h`, version 12. They are the contract
//! between bootloader and kernel, so they must not be "tidied up".

use ::core::arch::asm;
use ::core::ptr::{addr_of, read_volatile};

use crate::drivers::framebuffer::{surface_from, RawFramebuffer};
use abi::surface::Surface;

// ---------------------------------------------------------------------------
// Protocol types
// ---------------------------------------------------------------------------

const COMMON_MAGIC_0: u64 = 0xc7b1dd30df4c8b88;
const COMMON_MAGIC_1: u64 = 0x0a82e883a194f07b;

/// One request: an ID the bootloader recognises, and a slot for the pointer to
/// its answer.
#[repr(C)]
struct Request<R> {
    id: [u64; 4],
    revision: u64,
    response: *const R,
}

// The bootloader writes the response field before the kernel starts. We only
// ever read it, so sharing is fine.
unsafe impl<R> Sync for Request<R> {}

impl<R> Request<R> {
    const fn new(id_2: u64, id_3: u64) -> Self {
        Self {
            id: [COMMON_MAGIC_0, COMMON_MAGIC_1, id_2, id_3],
            revision: 0,
            response: ::core::ptr::null(),
        }
    }

    /// The bootloader's answer, or `None` if it did not answer this request.
    fn get(&'static self) -> Option<&'static R> {
        // `read_volatile`: at compile time this field is a null pointer, but
        // the bootloader has replaced it with the address of its answer. A
        // plain read would be folded to `None` by the optimiser.
        let response = unsafe { read_volatile(addr_of!(self.response)) };
        unsafe { response.as_ref() }
    }
}

#[repr(C)]
struct FramebufferResponse {
    revision: u64,
    framebuffer_count: u64,
    framebuffers: *const *const RawFramebuffer,
}

/// One entry in the memory map the firmware gave the bootloader.
#[repr(C)]
pub struct MemmapEntry {
    pub base: u64,
    pub length: u64,
    /// 0 usable, 1 reserved, 2 ACPI reclaimable, 3 ACPI NVS, 4 bad memory,
    /// 5 bootloader reclaimable, 6 kernel and modules, 7 framebuffer.
    pub kind: u64,
}

#[repr(C)]
struct MemmapResponse {
    revision: u64,
    entry_count: u64,
    entries: *const *const MemmapEntry,
}

#[repr(C)]
struct HhdmResponse {
    revision: u64,
    offset: u64,
}

#[repr(C)]
struct RsdpResponse {
    revision: u64,
    address: *const u8,
}

/// The command line Limine was given for this kernel.
///
/// Layout and ID from vendor/limine-protocol/include/limine.h (0BSD), the copy
/// in this tree: { revision, char *cmdline }.
#[repr(C)]
struct ExecutableCmdlineResponse {
    revision: u64,
    cmdline: *const u8,
}

#[repr(C)]
struct FirmwareTypeResponse {
    revision: u64,
    firmware_type: u64,
}

#[repr(C)]
struct TscFrequencyResponse {
    revision: u64,
    frequency: u64,
}

#[repr(C)]
struct BootloaderPerformanceResponse {
    revision: u64,
    reset_usec: u64,
    init_usec: u64,
    exec_usec: u64,
}

#[repr(C)]
struct StackSizeResponse {
    revision: u64,
}

#[repr(C)]
struct StackSizeRequest {
    id: [u64; 4],
    revision: u64,
    response: *const StackSizeResponse,
    stack_size: u64,
}

// Only the response pointer is ever written, by the bootloader.
unsafe impl Sync for StackSizeRequest {}

// ---------------------------------------------------------------------------
// The requests themselves
//
// Every static between the two markers is offered to the bootloader. The
// markers are magic numbers it searches the loaded image for.
// ---------------------------------------------------------------------------

#[used]
#[link_section = ".limine_requests_start_marker"]
static REQUESTS_START: [u64; 4] = [
    0xf6b8f4b39de7d1ae,
    0xfab91a6940fcb9cf,
    0x785c6ed015d3e316,
    0x181e920a7852b9d9,
];

/// Which revision of the Limine protocol this kernel was written against.
/// Limine answers by writing 0 into the third word if it speaks it.
#[used]
#[link_section = ".limine_requests"]
static BASE_REVISION: [u64; 3] = [0xf9562b2d5c95a6c8, 0x6a7b384944536bdc, 3];

#[used]
#[link_section = ".limine_requests"]
static FRAMEBUFFER_REQUEST: Request<FramebufferResponse> =
    Request::new(0x9d5827dcd881dd75, 0xa3148604f6fab11b);

#[used]
#[link_section = ".limine_requests"]
static MEMMAP_REQUEST: Request<MemmapResponse> =
    Request::new(0x67cf3d9d378a806f, 0xe304acdfc50c3c62);

#[used]
#[link_section = ".limine_requests"]
static HHDM_REQUEST: Request<HhdmResponse> =
    Request::new(0x48dcf1cb8ad2b852, 0x63984e959a98244b);

#[used]
#[link_section = ".limine_requests"]
static RSDP_REQUEST: Request<RsdpResponse> =
    Request::new(0xc5e77b6b397e7b43, 0x27637845accdcf3c);

#[used]
#[link_section = ".limine_requests"]
static FIRMWARE_TYPE_REQUEST: Request<FirmwareTypeResponse> =
    Request::new(0x8c2f75d90bef28a8, 0x7045a4688eac00c3);

#[used]
#[link_section = ".limine_requests"]
static TSC_FREQUENCY_REQUEST: Request<TscFrequencyResponse> =
    Request::new(0x10f2ee1d87d195e4, 0xf747a2b78f6ddb31);

#[used]
#[link_section = ".limine_requests"]
static EXECUTABLE_CMDLINE_REQUEST: Request<ExecutableCmdlineResponse> =
    Request::new(0x4b161536e598651e, 0xb390ad4a2f1f303a);

#[used]
#[link_section = ".limine_requests"]
static BOOTLOADER_PERFORMANCE_REQUEST: Request<BootloaderPerformanceResponse> =
    Request::new(0x6b50ad9bf36d13ad, 0xdc4c7e88fc759e17);

/// Ask for a 128 KiB stack instead of the bootloader's default.
#[used]
#[link_section = ".limine_requests"]
static STACK_SIZE_REQUEST: StackSizeRequest = StackSizeRequest {
    id: [
        COMMON_MAGIC_0,
        COMMON_MAGIC_1,
        0x224ef0460a8e8926,
        0xe1cb0fc25f46ea3d,
    ],
    revision: 0,
    response: ::core::ptr::null(),
    stack_size: 128 * 1024,
};

#[used]
#[link_section = ".limine_requests_end_marker"]
static REQUESTS_END: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

// ---------------------------------------------------------------------------
// What the rest of the kernel gets
// ---------------------------------------------------------------------------

pub struct Handover {
    pub framebuffer: Surface,
    pub timing: Timing,
    pub firmware: Firmware,
    /// The firmware's memory map, as the bootloader passed it on.
    pub memory_map: &'static [*const MemmapEntry],
    /// Where the direct map starts: every physical address plus this is a
    /// virtual address that reaches it.
    pub direct_map_base: u64,
    /// The RSDP the firmware published, as a physical address. Under UEFI it
    /// is not in the BIOS area, so the bootloader is the reliable way to it.
    pub rsdp: u64,
}

#[derive(Clone, Copy)]
pub enum Firmware {
    Bios,
    Uefi32,
    Uefi64,
    Unknown,
}

impl Firmware {
    pub fn name(self) -> &'static str {
        match self {
            Firmware::Bios => "BIOS (legacy)",
            Firmware::Uefi32 => "UEFI (32-bit)",
            Firmware::Uefi64 => "UEFI (64-bit)",
            Firmware::Unknown => "unknown",
        }
    }
}

/// Everything needed to turn time stamp counter ticks into milliseconds.
pub struct Timing {
    /// How many TSC ticks happen per second.
    tsc_hz: Option<u64>,
    /// The TSC reading at the first instruction of `_start`.
    entry_ticks: u64,
    /// When the bootloader itself started and stopped, in microseconds since
    /// the machine was reset.
    init_usec: Option<u64>,
    exec_usec: Option<u64>,
}

/// The boot timing, ready to print.
pub struct BootReport {
    /// Power-on to the first frame.
    pub total_ms: Option<u64>,
    pub firmware_ms: Option<u64>,
    pub bootloader_ms: Option<u64>,
    /// Kernel entry to the first frame: the part this kernel is responsible
    /// for.
    pub kernel_ms: Option<u64>,
}

impl Timing {
    fn usec_since_reset(&self, ticks: u64) -> Option<u64> {
        let hz = self.tsc_hz?;
        Some(ticks.saturating_mul(1_000_000) / hz)
    }

    /// How many TSC ticks make up one millisecond, if the bootloader told us
    /// the frequency. The animation loop uses this as its clock.
    pub fn ticks_per_millisecond(&self) -> Option<u64> {
        let hz = self.tsc_hz?;
        Some(hz / 1000)
    }

    pub fn report(&self, first_frame_ticks: u64) -> BootReport {
        let total_ms = self.usec_since_reset(first_frame_ticks).map(|us| us / 1000);

        let entry_usec = self.usec_since_reset(self.entry_ticks);
        let kernel_ms = match (self.usec_since_reset(first_frame_ticks), entry_usec) {
            (Some(frame), Some(entry)) => Some(frame.saturating_sub(entry) / 1000),
            _ => None,
        };

        // `reset_usec` is always 0 in this Limine version; `init_usec` is when
        // Limine got control and `exec_usec` is when it jumped to us. Both are
        // measured from the reset, so the difference is Limine's own time.
        let firmware_ms = self.init_usec.map(|us| us / 1000);
        let bootloader_ms = match (self.init_usec, self.exec_usec) {
            (Some(init), Some(exec)) => Some(exec.saturating_sub(init) / 1000),
            _ => None,
        };

        BootReport {
            total_ms,
            firmware_ms,
            bootloader_ms,
            kernel_ms,
        }
    }
}

// ---------------------------------------------------------------------------
// Entry
// ---------------------------------------------------------------------------

/// Reads the CPU's time stamp counter: a 64-bit counter that ticks at a fixed
/// frequency (see `Timing::tsc_hz`). In QEMU it starts at zero when the
/// machine is reset, which is what makes "milliseconds since power-on"
/// possible at all.
#[inline]
/// The command line this kernel was started with, if the bootloader answered.
///
/// `None` means the bootloader did not answer the request at all, which is a
/// different fact from an empty command line and is printed as such: one is a
/// bootloader that does not speak this request, the other is a boot with
/// nothing on its command line.
pub fn command_line() -> Option<&'static str> {
    let response = EXECUTABLE_CMDLINE_REQUEST.get()?;
    if response.cmdline.is_null() {
        return Some("");
    }
    let mut length = 0usize;
    // SAFETY: the bootloader points at a NUL-terminated string in memory it
    // loaded for us; reading until the NUL is the contract.
    unsafe {
        while *response.cmdline.add(length) != 0 && length < 4096 {
            length += 1;
        }
        let bytes = ::core::slice::from_raw_parts(response.cmdline, length);
        ::core::str::from_utf8(bytes).ok()
    }
}

/// Whether this boot was told to skip the self-test suite.
///
/// One word, `no-selftests`, on the command line. It skips the disk and file
/// proofs only: the card bring-up, the address, the name lookup and the program
/// path all still run, and the boot prints which kind of boot it is either way.
pub fn skip_self_tests() -> bool {
    match command_line() {
        Some(line) => line.split_whitespace().any(|word| word == "no-selftests"),
        None => false,
    }
}

pub fn rdtsc() -> u64 {
    let low: u32;
    let high: u32;
    unsafe {
        asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags));
    }
    ((high as u64) << 32) | low as u64
}

/// COM1. The debug console is a port the emulator collects; the serial line is
/// a second, independent one, and it is the only way to see anything when the
/// thing that broke is the thing that draws.
const COM1: u16 = 0x3F8;

fn serial_init() {
    // SAFETY: programming the UART's registers has no side effects beyond it.
    unsafe {
        asm!("out dx, al", in("dx") COM1 + 1, in("al") 0u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1 + 3, in("al") 0x80u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1, in("al") 0x03u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1 + 1, in("al") 0u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1 + 3, in("al") 0x03u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1 + 2, in("al") 0xC7u8, options(nomem, nostack, preserves_flags));
        asm!("out dx, al", in("dx") COM1 + 4, in("al") 0x0Bu8, options(nomem, nostack, preserves_flags));
    }
}

fn serial_byte(byte: u8) {
    // SAFETY: polling the line status and writing the data register.
    unsafe {
        for _ in 0..100_000 {
            let status: u8;
            asm!("in al, dx", in("dx") COM1 + 5, out("al") status, options(nomem, nostack, preserves_flags));
            if status & 0x20 != 0 {
                break;
            }
        }
        asm!("out dx, al", in("dx") COM1, in("al") byte, options(nomem, nostack, preserves_flags));
    }
}

pub fn debug_byte(byte: u8) {
    serial_byte(byte);
    unsafe {
        asm!("out dx, al", in("dx") 0xe9u16, in("al") byte, options(nomem, nostack, preserves_flags));
    }
}

pub fn debug_print(text: &str) {
    for byte in text.bytes() {
        debug_byte(byte);
    }
}

/// Stops the CPU for good, waking only for interrupts (of which there are
/// none yet).
pub fn halt() -> ! {
    loop {
        unsafe {
            asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}

/// Called once, from `_start`. Checks that the bootloader understood us and
/// collects everything the rest of the kernel needs.
/// Writes `value` in decimal into `line` at `at`, and returns the new position.
fn put_u64(line: &mut [u8], mut at: usize, mut value: u64) -> usize {
    let mut digits = [0u8; 20];
    let mut count = 0;
    if value == 0 {
        line[at] = b'0';
        return at + 1;
    }
    while value > 0 {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
    }
    while count > 0 {
        count -= 1;
        line[at] = digits[count];
        at += 1;
    }
    at
}

/// Writes `value` in hex, with a 0X prefix.
fn put_hex(line: &mut [u8], mut at: usize, value: u64) -> usize {
    let digits = b"0123456789ABCDEF";
    line[at] = b'0';
    line[at + 1] = b'X';
    at += 2;
    for index in 0..16 {
        line[at] = digits[((value >> ((15 - index) * 4)) & 0xF) as usize];
        at += 1;
    }
    at
}

pub fn hand_over(entry_ticks: u64) -> Handover {
    serial_init();
    let base_revision = unsafe { read_volatile(addr_of!(BASE_REVISION)) };
    if base_revision[2] != 0 {
        debug_print("limine: this bootloader does not support base revision 3\n");
        halt();
    }

    let framebuffer = FRAMEBUFFER_REQUEST
        .get()
        .filter(|response| response.framebuffer_count > 0)
        .and_then(|response| {
            let raw = unsafe { *response.framebuffers };
            unsafe { raw.as_ref() }
        })
        .and_then(surface_from)
        .unwrap_or_else(|| {
            debug_print("limine: no usable framebuffer\n");
            halt()
        });

    // The format the firmware really handed over, field by field: a program
    // that hand-builds one has nothing to compare against unless this is
    // printed, and a channel in the wrong place is a wrong picture that still
    // draws.
    crate::memory::print_line("display: real base ", framebuffer.base() as usize, "");
    crate::memory::print_line("display: real stride ", framebuffer.stride(), "");
    crate::memory::print_line("display: real width ", framebuffer.width, "");
    crate::memory::print_line("display: real height ", framebuffer.height, "");
    crate::memory::print_line("display: real red shift ", framebuffer.format.red.shift as usize, "");
    crate::memory::print_line("display: real red max ", framebuffer.format.red.max as usize, "");
    crate::memory::print_line("display: real green shift ", framebuffer.format.green.shift as usize, "");
    crate::memory::print_line("display: real green max ", framebuffer.format.green.max as usize, "");
    crate::memory::print_line("display: real blue shift ", framebuffer.format.blue.shift as usize, "");
    crate::memory::print_line("display: real blue max ", framebuffer.format.blue.max as usize, "");
    crate::memory::print_line("display: real bpp ", framebuffer.format.bytes_per_pixel, "");

    // The memory map: the frame allocator is built from this, so a missing map
    // is a boot failure rather than something to work around.
    let memory_map: &'static [*const MemmapEntry] = match MEMMAP_REQUEST.get() {
        Some(response) => {
            let entries = response.entries;
            let count = response.entry_count as usize;
            // SAFETY: the bootloader wrote `count` entries at `entries` and
            // they live for as long as the kernel does.
            unsafe { ::core::slice::from_raw_parts(entries, count) }
        }
        // A kernel that does not know what memory it owns will corrupt
        // something later and report it somewhere unrelated. No map is a
        // boot failure.
        None => {
            debug_print("limine: no memory map\n");
            halt()
        }
    };

    let direct_map_base = HHDM_REQUEST.get().map(|response| response.offset).unwrap_or(0);
    let direct_map_base = direct_map_base;
    {
        let mut usable = 0u64;
        for entry in memory_map.iter() {
            let entry = unsafe { &**entry };
            if entry.kind == 0 {
                usable += entry.length;
            }
        }
        let mut line = [b' '; 128];
        let mut at = 0;
        for byte in b"memory: ".iter() {
            line[at] = *byte;
            at += 1;
        }
        at = put_u64(&mut line, at, memory_map.len() as u64);
        for byte in b" regions, usable ".iter() {
            line[at] = *byte;
            at += 1;
        }
        at = put_u64(&mut line, at, usable / (1024 * 1024));
        for byte in b" MiB, direct map ".iter() {
            line[at] = *byte;
            at += 1;
        }
        at = put_hex(&mut line, at, direct_map_base);
        line[at] = b'\n';
        at += 1;
        debug_print(::core::str::from_utf8(&line[..at]).unwrap_or("memory: ?\n"));

        for entry in memory_map.iter() {
            let entry = unsafe { &**entry };
            let mut row = [b' '; 128];
            let mut at = 0;
            for byte in b"  base ".iter() {
                row[at] = *byte;
                at += 1;
            }
            at = put_hex(&mut row, at, entry.base);
            for byte in b" len ".iter() {
                row[at] = *byte;
                at += 1;
            }
            at = put_u64(&mut row, at, entry.length / (1024 * 1024));
            for byte in b" MiB type ".iter() {
                row[at] = *byte;
                at += 1;
            }
            at = put_u64(&mut row, at, entry.kind);
            row[at] = b'\n';
            at += 1;
            debug_print(::core::str::from_utf8(&row[..at]).unwrap_or("  ?\n"));
        }
    }

    let firmware = match FIRMWARE_TYPE_REQUEST.get() {
        Some(response) => match response.firmware_type {
            0 => Firmware::Bios,
            1 => Firmware::Uefi32,
            2 => Firmware::Uefi64,
            _ => Firmware::Unknown,
        },
        None => Firmware::Unknown,
    };

    let tsc_hz = TSC_FREQUENCY_REQUEST
        .get()
        .map(|response| response.frequency)
        .filter(|frequency| *frequency > 0);

    let (init_usec, exec_usec) = match BOOTLOADER_PERFORMANCE_REQUEST.get() {
        Some(response) => (Some(response.init_usec), Some(response.exec_usec)),
        None => (None, None),
    };

    Handover {
        memory_map,
        direct_map_base,
        rsdp: RSDP_REQUEST
            .get()
            .map(|response| response.address as u64)
            .unwrap_or(0),
        framebuffer,
        firmware,
        timing: Timing {
            tsc_hz,
            entry_ticks,
            init_usec,
            exec_usec,
        },
    }
}
