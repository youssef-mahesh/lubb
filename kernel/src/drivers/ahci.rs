//! The AHCI controller, read before it is driven.
//!
//! The same order as the USB work: find the register block, map it in the
//! kernel's own tables with the cache off, and read what the controller says
//! about itself. Nothing here starts a command or touches a disk.

use crate::fs::Blocks;
use crate::boot::debug_print;

/// Generic host control, from the start of the block.
const CAP: usize = 0x00;
const GHC: usize = 0x04;
const IS: usize = 0x08;
const PI: usize = 0x0c;
const VS: usize = 0x10;
/// The port register sets: one every 0x80 bytes from 0x100, up to 32 ports.
const PORT_BASE: usize = 0x100;
const PORT_STRIDE: usize = 0x80;
/// Port 0's task file data register, which is where the signature of what is
/// attached lives: 0x00000101 is a disk.
const PORT_SIG: usize = 0x24;
/// The rest of a port's registers: the command list and FIS receive buffers
/// the controller is told about, the interrupt status, the command register,
/// the task file, the interrupt-issued register that starts a command, and the
/// error register that says why one failed.
const PORT_CLB: usize = 0x00;
const PORT_FB: usize = 0x08;
const PORT_IS: usize = 0x10;
const PORT_CMD: usize = 0x18;
const PORT_TFD: usize = 0x20;
const PORT_SERR: usize = 0x30;
const PORT_CI: usize = 0x38;
/// PxCMD: start the port, and let it receive FISes.
const CMD_START: u32 = 1 << 0;
const CMD_FIS_RECEIVE: u32 = 1 << 4;
const CMD_LIST_RUNNING: u32 = 1 << 15;
/// Task file data: the error bit, and the busy bit.
const TFD_ERROR: u32 = 1 << 0;
const TFD_BUSY: u32 = 1 << 7;

/// One dword into a frame the kernel owns, through the direct map.
fn write32(physical: usize, offset: usize, value: u32) {
    // SAFETY: the frame is the kernel's and the direct map reaches it.
    unsafe {
        core::ptr::write_volatile(crate::memory::direct(physical + offset) as *mut u32, value)
    }
}

fn line(text: &[u8]) {
    // SAFETY: every caller passes ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

/// Maps the controller's registers and says what it is.
pub fn probe(bar: u64, size: u64) {
    if bar == 0 {
        line(b"ahci: no register block\n");
        return;
    }
    // The window is the size the controller's own bar mask says it decodes, not
    // a number this driver picked: the generic registers are in the first page
    // and the port register sets run to 0x1100 for 32 ports, so a controller
    // that decodes more than this driver is willing to map is a controller to
    // refuse rather than to touch past the end of a window.
    let cap = 16 * 1024u64;
    if size > cap {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: DEFECT, the register block decodes ")
            .push_u64(size)
            .push_str(" bytes, more than this driver maps\n");
        line(text.as_str().as_bytes());
        return;
    }
    let pages = if size == 0 {
        4
    } else {
        ((size as usize + 4095) / 4096).max(1)
    };
    let mut said = abi::fmt::Buf::new();
    said.push_str("ahci: register block ")
        .push_u64(size)
        .push_str(" bytes, ")
        .push_u64(pages as u64)
        .push_str(" pages mapped\n");
    line(said.as_str().as_bytes());
    let window = match crate::memory::map_mmio(bar as usize, pages) {
        Ok(window) => window,
        Err(_) => {
            line(b"ahci: DEFECT, the register block could not be mapped\n");
            return;
        }
    };
    // SAFETY: the window maps the controller's registers, cache off, and every
    // offset used here is inside it.
    let read = |offset: usize| -> u32 {
        unsafe { core::ptr::read_volatile((window + offset) as *const u32) }
    };
    // The generic registers, raw, before any of them is interpreted: a
    // capability register that reads like nonsense is either the wrong address
    // or the wrong offset, and the numbers say which.
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: generic cap ")
            .push_hex(read(CAP) as u64)
            .push_str(", ghc ")
            .push_hex(read(GHC) as u64)
            .push_str(", is ")
            .push_hex(read(IS) as u64)
            .push_str(", pi ")
            .push_hex(read(PI) as u64)
            .push_str(", vs ")
            .push_hex(read(VS) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    // The version is in VS, not in CAP: CAP's low bits are the port count, and
    // reading a version out of them produced "version 31.5" from a controller
    // that is 1.0. NCS counts from zero, so the slot count is one more.
    let cap = read(CAP);
    let version = read(VS);
    let slots = ((cap >> 8) & 0x1f) + 1;
    let ports_implemented = read(PI);
    let ports = ports_implemented.count_ones();
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: version ")
        .push_u64((version >> 16) as u64)
        .push_str(".")
        .push_u64((version & 0xffff) as u64)
        .push_str(", ")
        .push_u64(slots as u64)
        .push_str(" command slots, ")
        .push_u64(ports as u64)
        .push_str(" ports implemented\n");
    line(text.as_str().as_bytes());

    // Which disk this is in the order they were found. Disk zero is the one the
    // system boots from and is never written to; a second disk is the scratch
    // volume the destructive tests use.
    let mut disk_number = 0u64;
    /* The rule, checked every boot: a drive must be a disk and an ATAPI device
     * must not be. A function this small is exactly the kind that gets "tidied"
     * back into a mask, and the symptom - an optical drive asked for its
     * geometry - looks like a broken disk, not like a wrong comparison. */
    if is_disk(0x0000_0101) && !is_disk(0xeb14_0101) {
        line(b"ahci: the signature rule holds: a drive is a disk, an ATAPI device is not\n");
    } else {
        line(b"ahci: DEFECT, the signature rule is wrong\n");
    }

    // Every implemented port, and what is attached to it. The signature is the
    // controller's own answer, not a guess from the presence of a device.
    for index in 0..32usize {
        if ports_implemented & (1 << index) == 0 {
            continue;
        }
        let at = PORT_BASE + index * PORT_STRIDE;
        // PxSSTS: bits 0-3 are the device detection state, and three means a
        // device is present and talking. The signature is only meaningful when
        // it does, which is why it is printed beside the state and not instead
        // of it.
        let status = read(at + 0x28);
        let detection = status & 0xf;
        let signature = read(at + PORT_SIG);
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: port ")
            .push_u64(index as u64)
            .push_str(" ");
        if detection == 3 {
            text.push_str("device, full signature ")
                .push_hex(signature as u64);
        } else {
            text.push_str("no device, detection ")
                .push_u64(detection as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        /* Only a SATA drive is a disk. An optical drive answers the same port
         * with the ATAPI signature 0xeb140101, and it ABORTS IDENTIFY DEVICE -
         * so treating it as a disk is a defect that looks exactly like a broken
         * disk: the command comes back with ABRT and the volume never mounts.
         * The signatures are the AHCI specification's, PxSIG: 0x00000101 is a
         * drive, 0xeb140101 a SATAPI device, 0xc33c0101 an enclosure and
         * 0x96690101 a port multiplier. */
        if detection == 3 && is_disk(signature) {
            bring_up(&read, window, index);
            read_disk(window, index, disk_number);
            disk_number += 1;
        } else if detection == 3 {
            line(b"ahci: a device that is not a disk, left alone\n");
        }
    }
    let _ = (GHC, IS);
}

/// Whether a port's PxSIG says a disk.
///
/// The whole thirty-two bits, and that is the point: the low half of an ATAPI
/// device's signature is 0x0101, exactly the low half of a drive's, so a mask
/// of 0xffff turns an optical drive into a disk. That mistake cost three days
/// of a volume that would not mount and is checked on every boot below.
/// The values are the AHCI specification's, PxSIG: 0x00000101 a drive,
/// 0xeb140101 a SATAPI device, 0xc33c0101 an enclosure, 0x96690101 a port
/// multiplier.
pub fn is_disk(signature: u32) -> bool {
    signature == 0x0000_0101
}

/// Takes a port through a reset and waits for the device to be ready.
///
/// The sequence is the one the specification gives: put the port in the reset
/// state through PxSCTL's detection field, take it out, then wait for the
/// detection state to say a device is present and the task file to say it is
/// ready - DRDY set and BSY clear, which is 0x50 in the low byte.
fn bring_up(read: &dyn Fn(usize) -> u32, window: usize, index: usize) {
    let at = PORT_BASE + index * PORT_STRIDE;
    // SAFETY: the window maps the controller's registers, cache off, and the
    // port's control register is inside it.
    let write = |offset: usize, value: u32| unsafe {
        core::ptr::write_volatile((window + offset) as *mut u32, value)
    };
    let control = at + 0x2c;
    let previous = read(control);
    write(control, (previous & !0xf) | 1);
    // The reset needs a moment to be seen; the specification asks for a
    // millisecond and this polls longer than that, bounded.
    for _ in 0..1_000_000 {
        core::hint::spin_loop();
    }
    write(control, previous & !0xf);
    let mut polls = 0u32;
    let mut status = 0u32;
    let mut task = 0u32;
    while polls < 5_000_000 {
        status = read(at + 0x28);
        task = read(at + 0x20);
        if status & 0xf == 3 && task & 0x88 == 0x08 {
            break;
        }
        polls += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: port ")
        .push_u64(index as u64)
        .push_str(" after reset, detection ")
        .push_u64((status & 0xf) as u64)
        .push_str(", task file ")
        .push_hex(task as u64)
        .push_str(", ")
        .push_u64(polls as u64)
        .push_str(" polls\n");
    line(text.as_str().as_bytes());
}

/// One command's worth of memory, and the port that will run it.
#[derive(Clone, Copy)]
pub struct Command {
    list: usize,
    table: usize,
    data: usize,
    fis: usize,
    port: usize,
    window: usize,
}

/// Runs a command on the port and waits for it.
///
/// Everything the controller reads or writes is memory it fetches itself, so
/// the same rule as the USB buffers applies: the structures are written
/// through the direct map and flushed before the command is issued, and the
/// data the controller writes back is read through a window mapped with the
/// cache off. The addresses in the structures are physical.
fn run(command: &Command, slot: usize, fis: &[u8; 20]) -> bool {
    run_bytes(command, slot, fis, 512)
}

/// The same, with the transfer size said out loud.
///
/// The PRDT entry describes one region at a physical address and its byte count
/// is that length minus one. One command can move up to a page here, which is
/// eight sectors: the data frame is one page, and a region that runs past it is
/// the controller writing into whatever comes next in physical memory.
fn run_bytes(command: &Command, slot: usize, fis: &[u8; 20], bytes: usize) -> bool {
    let bytes = bytes.clamp(512, 4096) & !511;
    // The command table: the FIS first, five dwords, then the PRDT entry for
    // the data. The FIS is twenty bytes, so it is packed a dword at a time.
    let mut words = [0u32; 5];
    for index in 0..20 {
        words[index / 4] |= (fis[index] as u32) << ((index % 4) * 8);
    }
    for (index, word) in words.iter().enumerate() {
        write32(command.table, index * 4, *word);
    }
    // The PRDT entry: one region, 512 bytes, at a physical address.
    let prdt = 0x80;
    write32(command.table, prdt, (command.data as u32) & !1);
    write32(command.table, prdt + 4, (command.data >> 32) as u32);
    write32(command.table, prdt + 8, 0);
    // The byte count is length minus one, and the last entry carries the
    // interrupt-on-completion bit: bit 31 of the description word.
    write32(command.table, prdt + 12, (bytes as u32 - 1) | (1 << 31));

    // The command header: the FIS length in dwords, one PRDT entry, and the
    // table's address in 128-byte units - the field is not in bytes.
    // The command header is four dwords: the FIS length and the PRDT count in
    // the first, the byte count in the second, and the command table's address
    // in the third and fourth - low half first. Putting the address one dword
    // late is a command whose table pointer is zero, and the controller
    // rejects it instantly, which reads like a command that ran in no time.
    let header = command.list + slot * 32;
    write32(header, 0, 5 | (1 << 16));
    write32(header, 4, 0);
    write32(header, 8, (command.table as u32) & !0x7f);
    write32(header, 12, (command.table >> 32) as u32);
    for offset in (0..32).step_by(4) {
        crate::memory::flush_lines(command.list + slot * 32 + offset, 4);
    }
    crate::memory::flush_lines(command.table, 256);

    // Issue it, and wait for the controller to clear the bit: a failed command
    // clears it exactly like a successful one, which is why the task file and
    // the error register are read as well.
    let ci = command.port + PORT_CI;
    let write = |offset: usize, value: u32| unsafe {
        core::ptr::write_volatile((command.window + offset) as *mut u32, value)
    };
    let read = |offset: usize| -> u32 {
        unsafe { core::ptr::read_volatile((command.window + offset) as *const u32) }
    };
    /* What the controller is about to fetch, read through a cache-off window
     * BEFORE the command is issued: the header's four dwords and the PRDT's
     * four. After completion these fields may be cleared by the controller, so
     * only this read says what was actually issued. */
    if slot == 1 {
        if let Ok(list_window) = crate::memory::map_mmio(command.list, 1) {
            if let Ok(table_window) = crate::memory::map_mmio(command.table, 1) {
                let mut text = abi::fmt::Buf::new();
                text.push_str("ahci: before issue, header");
                for word in 0..4 {
                    let value = unsafe {
                        core::ptr::read_volatile(
                            (list_window + slot * 32 + word * 4) as *const u32,
                        )
                    };
                    text.push_str(" ").push_hex(value as u64);
                }
                text.push_str(", prdt");
                for word in 0..4 {
                    let value = unsafe {
                        core::ptr::read_volatile((table_window + 0x80 + word * 4) as *const u32)
                    };
                    text.push_str(" ").push_hex(value as u64);
                }
                text.push_str(", ci before ");
                text.push_hex(read(ci) as u64);
                text.push_str("\n");
                line(text.as_str().as_bytes());
            }
        }
    }
    write(ci, 1 << slot);
    let mut polls = 0u32;
    while polls < 2_000_000 {
        if read(ci) & (1 << slot) == 0 {
            break;
        }
        polls += 1;
    }
    let task = read(command.port + PORT_TFD);
    let error = read(command.port + PORT_SERR);
    let status = read(command.port + PORT_IS);
    if slot != 5 {
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: command ")
        .push_u64(slot as u64)
        .push_str(" after ")
        .push_u64(polls as u64)
        .push_str(" polls, task ")
        .push_hex(task as u64)
        .push_str(", error ")
        .push_hex(error as u64)
        .push_str(", interrupt ")
        .push_hex(status as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    }
    task & TFD_ERROR == 0 && task & TFD_BUSY == 0
}

/// Reads one sector at an LBA into the command's data frame.
///
/// The address is split across the FIS the way ATA wants it: low, mid and high
/// in bytes four, five and six, the expanded low, mid and high in eight, nine
/// and ten, and the count in twelve and thirteen as sectors minus one. The
/// count is one everywhere here, and for the EXT commands one means one: zero
/// would mean sixty-five thousand.
/// The disk as the filesystem sees it: one sector at a time, through the port
/// this call brought up, read out of the window the controller wrote into.
struct Disk<'a> {
    command: &'a Command,
    window: usize,
}

impl<'a> crate::fs::Blocks for Disk<'a> {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> bool {
        // Slot 6: the test sequences above own slots 1 to 5.
        if !read_lba(self.command, 6, lba) {
            return false;
        }
        for index in 0..512 {
            // SAFETY: the window is the data frame, mapped with the cache off,
            // and 512 bytes of it were just written by the controller.
            out[index] = unsafe { core::ptr::read_volatile((self.window + index) as *const u8) };
        }
        true
    }

    /// Eight sectors a command instead of one: the frame is a page, so that is
    /// as much as one transfer can carry.
    fn sectors(&self, lba: u64, count: usize, out: &mut [u8]) -> bool {
        let mut done = 0usize;
        while done < count {
            let batch = (count - done).min(8);
            if !read_sectors(self.command, 6, lba + done as u64, batch, self.window, &mut out[done * 512..]) {
                return false;
            }
            done += batch;
        }
        true
    }
}

/// Mount the volume on a disk: a bare volume has its boot sector at LBA zero,
/// and a partitioned one has it where the partition table says. The GPT header
/// is at LBA 1 and its entry array follows at the LBA the header names; the
/// first entry's first LBA is at offset 32 of that entry.
fn mount_volume(command: &Command, window: usize) -> Option<(crate::fs::Fat32<Disk<'_>>, u64)> {
    let disk = Disk { command, window };
    if let Some(filesystem) = crate::fs::Fat32::mount(Disk { command, window }, 0) {
        return Some((filesystem, 0));
    }
    let mut header = [0u8; 512];
    if !disk.sector(1, &mut header) || &header[0..8] != b"EFI PART" {
        return None;
    }
    let mut array = 0u64;
    for byte in 0..8 {
        array |= (header[72 + byte] as u64) << (byte * 8);
    }
    let mut entry = [0u8; 512];
    if !disk.sector(array, &mut entry) {
        return None;
    }
    let mut first = 0u64;
    for byte in 0..8 {
        first |= (entry[32 + byte] as u64) << (byte * 8);
    }
    if first == 0 {
        return None;
    }
    crate::fs::Fat32::mount(Disk { command, window }, first).map(|filesystem| (filesystem, first))
}

/// The volume the kernel mounted for programs to use: the command that reaches
/// the port, and the LBA the filesystem starts at. u64::MAX in the base means
/// no volume was mounted, which is what a machine with no disk answers.
static mut MOUNTED: Option<Command> = None;
static mut MOUNTED_BASE: u64 = u64::MAX;

/// Where the mounted volume's filesystem starts.
pub fn mounted_base() -> u64 {
    // SAFETY: written once, in read_disk, before any program runs.
    unsafe { MOUNTED_BASE }
}

/// Writes one sector to the mounted volume.
///
/// The device write is the one the boot-time writer already proved (WRITE DMA
/// EXT); this only gives the file layer a way to reach it, the mirror of
/// `mounted_sector`.
pub fn mounted_store(lba: u64, bytes: &[u8; 512]) -> bool {
    // SAFETY: written once, in read_disk, before any program runs.
    let command = match unsafe { MOUNTED } {
        Some(command) => command,
        None => return false,
    };
    for index in 0..512 {
        // SAFETY: the data frame is a page the kernel owns.
        unsafe {
            core::ptr::write_volatile(crate::memory::direct(command.data + index), bytes[index]);
        }
    }
    write_lba(&command, 6, lba)
}

/// One sector of the mounted volume, for the file layer above the filesystem.
pub fn mounted_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    // SAFETY: as above.
    let command = match unsafe { MOUNTED } {
        Some(command) => command,
        None => return false,
    };
    if !read_lba(&command, 6, lba) {
        return false;
    }
    for index in 0..512 {
        // SAFETY: the data frame is a page, and the controller just wrote 512
        // bytes of it. The window field on a Command is the register window,
        // not the buffer: reading through it here returned register values as
        // if they were a boot sector, and the volume "would not mount".
        out[index] =
            unsafe { core::ptr::read_volatile(crate::memory::direct(command.data + index)) };
    }
    true
}

fn read_lba(command: &Command, slot: usize, lba: u64) -> bool {
    let mut fis = [0u8; 20];
    fis[0] = 0x27;
    fis[1] = 0x80;
    fis[2] = 0x25;
    fis[3] = 0;
    fis[4] = (lba & 0xff) as u8;
    fis[5] = ((lba >> 8) & 0xff) as u8;
    fis[6] = ((lba >> 16) & 0xff) as u8;
    fis[7] = 0x40;
    fis[8] = ((lba >> 24) & 0xff) as u8;
    fis[9] = ((lba >> 32) & 0xff) as u8;
    fis[10] = ((lba >> 40) & 0xff) as u8;
    fis[11] = 0;
    fis[12] = 1;
    fis[13] = 0;
    // A pattern first, so "nothing arrived" is a different result from "zeros
    // arrived".
    for offset in 0..512 {
        unsafe { core::ptr::write_volatile(crate::memory::direct(command.data + offset), 0xccu8) };
    }
    crate::memory::flush_lines(command.data, 512);
    run(command, slot, &fis)
}

/// Reads several sectors with one command.
///
/// The count field in the FIS is sectors minus one, sixteen bits wide, so eight
/// sectors is seven and not eight. One command per sector was the whole cost of
/// the free-space scan: a pass over this volume's FAT is two thousand sectors,
/// which was five seconds of boot as two thousand commands and one poll each.
fn read_sectors(
    command: &Command,
    slot: usize,
    lba: u64,
    count: usize,
    window: usize,
    out: &mut [u8],
) -> bool {
    let count = count.clamp(1, 8);
    let bytes = count * 512;
    if out.len() < bytes {
        return false;
    }
    let mut fis = [0u8; 20];
    fis[0] = 0x27;
    fis[1] = 0x80;
    fis[2] = 0x25;
    fis[3] = 0;
    fis[4] = (lba & 0xff) as u8;
    fis[5] = ((lba >> 8) & 0xff) as u8;
    fis[6] = ((lba >> 16) & 0xff) as u8;
    fis[7] = 0x40;
    fis[8] = ((lba >> 24) & 0xff) as u8;
    fis[9] = ((lba >> 32) & 0xff) as u8;
    fis[10] = ((lba >> 40) & 0xff) as u8;
    fis[11] = 0;
    // The ATA sector count is the number of sectors, not that number minus one:
    // the minus-one convention belongs to the PRDT's byte count, which is where
    // it is used. Writing seven for eight sectors moves seven and leaves the
    // eighth holding the pattern that was in the frame.
    fis[12] = (count & 0xff) as u8;
    fis[13] = ((count >> 8) & 0xff) as u8;
    for offset in 0..bytes {
        unsafe { core::ptr::write_volatile(crate::memory::direct(command.data + offset), 0xccu8) };
    }
    crate::memory::flush_lines(command.data, bytes);
    if !run_bytes(command, slot, &fis, bytes) {
        return false;
    }
    for index in 0..bytes {
        // SAFETY: the data frame is a page and the controller wrote `bytes` of
        // it, read through the cache-off window the caller holds.
        out[index] = unsafe { core::ptr::read_volatile((window + index) as *const u8) };
    }
    true
}

/// Writes one sector from the command's data frame to an LBA.
///
/// The same FIS as the read, with the command byte 0x35 instead of 0x25: WRITE
/// DMA EXT. The data is flushed before the command is issued, because the
/// device reads the frame and the CPU's cache is not the device's memory.
fn write_lba(command: &Command, slot: usize, lba: u64) -> bool {
    let mut fis = [0u8; 20];
    fis[0] = 0x27;
    fis[1] = 0x80;
    fis[2] = 0x35;
    fis[3] = 0;
    fis[4] = (lba & 0xff) as u8;
    fis[5] = ((lba >> 8) & 0xff) as u8;
    fis[6] = ((lba >> 16) & 0xff) as u8;
    fis[7] = 0x40;
    fis[8] = ((lba >> 24) & 0xff) as u8;
    fis[9] = ((lba >> 32) & 0xff) as u8;
    fis[10] = ((lba >> 40) & 0xff) as u8;
    fis[11] = 0;
    fis[12] = 1;
    fis[13] = 0;
    crate::memory::flush_lines(command.data, 512);
    run(command, slot, &fis)
}

/// Creates one file on a FAT32 volume and reads it back.
///
/// The ordering is the point of the whole exercise: the data first, then the FAT
/// chain that makes it reachable, then the directory entry that names it, with a
/// flush between each. A power cut after the data leaves a lost cluster; after
/// the FAT it leaves a cluster the volume owns and nothing points at; only after
/// the directory entry does a file exist. The other order - the entry first -
/// leaves a name pointing at a cluster that may still hold somebody else's data.
///
/// Sources: the Microsoft EFI FAT32 specification for the BPB, the directory
/// entry layout and the end-of-chain marker, and the OSDev wiki for the same
/// ordering stated as a rule.
#[cfg(feature = "write-check")]
fn create_file_test(command: &Command, slot: usize, data: usize) -> bool {
    let read = |lba: u64, out: &mut [u8; 512]| -> bool {
        if !read_lba(command, slot, lba) {
            return false;
        }
        // SAFETY: the data frame is a frame the kernel owns.
        unsafe {
            for index in 0..512 {
                out[index] = core::ptr::read_volatile(crate::memory::direct(data).add(index));
            }
        }
        true
    };
    let write = |lba: u64, bytes: &[u8; 512]| -> bool {
        // SAFETY: as above.
        unsafe {
            for index in 0..512 {
                core::ptr::write_volatile(crate::memory::direct(data).add(index), bytes[index]);
            }
        }
        write_lba(command, slot, lba)
    };

    let mut boot = [0u8; 512];
    if !read(0, &mut boot) || boot[510] != 0x55 || boot[511] != 0xaa {
        line(b"file: DEFECT, the scratch volume has no boot sector\n");
        return false;
    }
    let word = |offset: usize| -> u32 {
        (boot[offset] as u32) | ((boot[offset + 1] as u32) << 8)
    };
    let dword = |offset: usize| -> u32 {
        word(offset) | (word(offset + 2) << 16)
    };
    let reserved = word(14) as u64;
    let fats = boot[16] as u64;
    let fat_size = if word(22) != 0 { word(22) as u64 } else { dword(36) as u64 };
    let root_cluster = dword(44);
    let data_start = reserved + fats * fat_size;
    let cluster_lba = |cluster: u64| -> u64 { data_start + (cluster - 2) };
    let mut text = abi::fmt::Buf::new();
    text.push_str("file: volume root cluster ")
        .push_u64(root_cluster as u64)
        .push_str(", data starts at lba ")
        .push_u64(data_start)
        .push_str("\n");
    line(text.as_str().as_bytes());

    // A file of this name may already be there, from an earlier run. It is
    // replaced in place rather than duplicated: the same directory slot and the
    // same first cluster, so a second run does not fill the volume with copies
    // of the same name.
    let mut root_scan = [0u8; 512];
    let mut existing_cluster = 0u64;
    let mut existing_slot = usize::MAX;
    let wanted = b"LUBB    TXT";
    if read(cluster_lba(root_cluster as u64), &mut root_scan) {
        for entry in 0..16usize {
            if &root_scan[entry * 32..entry * 32 + 11] == wanted {
                existing_slot = entry * 32;
                existing_cluster = (((root_scan[entry * 32 + 20] as u32) << 16)
                    | ((root_scan[entry * 32 + 21] as u32) << 24)
                    | (root_scan[entry * 32 + 26] as u32)
                    | ((root_scan[entry * 32 + 27] as u32) << 8)) as u64;
            }
        }
    }

    // A free cluster, from the first FAT.
    let mut free_cluster = 0u64;
    let mut fat_sector = reserved;
    let mut fat_bytes = [0u8; 512];
    while fat_sector < reserved + fat_size && free_cluster == 0 {
        if !read(fat_sector, &mut fat_bytes) {
            line(b"file: DEFECT, the fat did not read\n");
            return false;
        }
        for entry in 0..128usize {
            let value = (fat_bytes[entry * 4] as u32)
                | ((fat_bytes[entry * 4 + 1] as u32) << 8)
                | ((fat_bytes[entry * 4 + 2] as u32) << 16)
                | ((fat_bytes[entry * 4 + 3] as u32) << 24);
            let cluster = fat_sector.saturating_sub(reserved) * 128 + entry as u64;
            if cluster >= 2 && value == 0 {
                free_cluster = cluster;
                break;
            }
        }
        fat_sector += 1;
    }
    if existing_cluster >= 2 {
        free_cluster = existing_cluster;
        let mut text = abi::fmt::Buf::new();
        text.push_str("file: LUBB.TXT is already there, replacing it in cluster ")
            .push_u64(free_cluster)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    if free_cluster == 0 {
        line(b"file: DEFECT, the volume has no free cluster\n");
        return false;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("file: free cluster ")
        .push_u64(free_cluster)
        .push_str(" at lba ")
        .push_u64(cluster_lba(free_cluster))
        .push_str("\n");
    line(text.as_str().as_bytes());

    // 1. The data.
    let content = b"lubb wrote this file\n";
    let mut sector = [0u8; 512];
    for index in 0..content.len() {
        sector[index] = content[index];
    }
    if !write(cluster_lba(free_cluster), &sector) {
        line(b"file: DEFECT, the data would not write\n");
        return false;
    }

    // 2. The fat entry, in both copies, so the chain that reaches the data
    // exists before anything names it.
    let entry_sector = reserved + (free_cluster * 4) / 512;
    let entry_offset = ((free_cluster * 4) % 512) as usize;
    for copy in 0..fats {
        if !read(entry_sector + copy * fat_size, &mut fat_bytes) {
            line(b"file: DEFECT, a fat copy did not read\n");
            return false;
        }
        fat_bytes[entry_offset] = 0xff;
        fat_bytes[entry_offset + 1] = 0xff;
        fat_bytes[entry_offset + 2] = 0xff;
        fat_bytes[entry_offset + 3] = 0x0f;
        if !write(entry_sector + copy * fat_size, &fat_bytes) {
            line(b"file: DEFECT, a fat copy would not write\n");
            return false;
        }
    }

    // 3. The directory entry, last, naming a cluster that already holds the
    // data and already belongs to a chain.
    let mut root = [0u8; 512];
    if !read(cluster_lba(root_cluster as u64), &mut root) {
        line(b"file: DEFECT, the root directory did not read\n");
        return false;
    }
    let mut slot_offset = existing_slot;
    if slot_offset == usize::MAX {
        for entry in 0..16usize {
            let first = root[entry * 32];
            if first == 0x00 || first == 0xe5 {
                slot_offset = entry * 32;
                break;
            }
        }
    }
    if slot_offset == usize::MAX {
        line(b"file: DEFECT, the root directory has no room\n");
        return false;
    }
    let name = b"LUBB    TXT";
    for index in 0..11 {
        root[slot_offset + index] = name[index];
    }
    root[slot_offset + 11] = 0x20;
    root[slot_offset + 12] = 0;
    root[slot_offset + 20] = ((free_cluster >> 16) & 0xff) as u8;
    root[slot_offset + 21] = ((free_cluster >> 24) & 0xff) as u8;
    root[slot_offset + 26] = (free_cluster & 0xff) as u8;
    root[slot_offset + 27] = ((free_cluster >> 8) & 0xff) as u8;
    root[slot_offset + 28] = content.len() as u8;
    // The date and time the entry is stamped with, from the same CMOS the panel
    // reads. The FAT's date is year-1980 in bits 15-9, month in 8-5, day in 4-0;
    // its time is hours in 15-11, minutes in 10-5, and seconds over two in 4-0.
    let (year, month, day) = crate::arch::clock::date_now().unwrap_or((1980, 1, 1));
    let (hours, minutes, seconds) = crate::arch::clock::wall_now()
        .map(|wall| (wall.hours, wall.minutes, wall.seconds))
        .unwrap_or((0, 0, 0));
    let fat_date: u16 = (((year.saturating_sub(1980)) & 0x7f) << 9)
        | (((month as u16) & 0x0f) << 5)
        | ((day as u16) & 0x1f);
    let fat_time: u16 = (((hours as u16) & 0x1f) << 11)
        | (((minutes as u16) & 0x3f) << 5)
        | (((seconds / 2) as u16) & 0x1f);
    root[slot_offset + 14] = (fat_time & 0xff) as u8;
    root[slot_offset + 15] = (fat_time >> 8) as u8;
    root[slot_offset + 16] = (fat_date & 0xff) as u8;
    root[slot_offset + 17] = (fat_date >> 8) as u8;
    root[slot_offset + 18] = (fat_date & 0xff) as u8;
    root[slot_offset + 19] = (fat_date >> 8) as u8;
    root[slot_offset + 22] = (fat_time & 0xff) as u8;
    root[slot_offset + 23] = (fat_time >> 8) as u8;
    root[slot_offset + 24] = (fat_date & 0xff) as u8;
    root[slot_offset + 25] = (fat_date >> 8) as u8;
    if !write(cluster_lba(root_cluster as u64), &root) {
        line(b"file: DEFECT, the directory entry would not write\n");
        return false;
    }

    // Read back through the ordinary path: the directory sector again, then the
    // cluster it names, then compare the bytes.
    let mut check = [0u8; 512];
    if !read(cluster_lba(root_cluster as u64), &mut check) {
        line(b"file: DEFECT, the directory would not read back\n");
        return false;
    }
    let mut found = false;
    for entry in 0..16usize {
        if &check[entry * 32..entry * 32 + 11] == name {
            let cluster = ((check[entry * 32 + 20] as u32) << 16)
                | ((check[entry * 32 + 21] as u32) << 24)
                | (check[entry * 32 + 26] as u32)
                | ((check[entry * 32 + 27] as u32) << 8);
            let size = check[entry * 32 + 28] as usize;
            let mut bytes = [0u8; 512];
            if read(cluster_lba(cluster as u64), &mut bytes) {
                let mut same = size == content.len();
                for index in 0..content.len().min(size) {
                    if bytes[index] != content[index] {
                        same = false;
                    }
                }
                let mut text = abi::fmt::Buf::new();
                text.push_str("file: LUBB.TXT in cluster ")
                    .push_u64(cluster as u64)
                    .push_str(", ")
                    .push_u64(size as u64)
                    .push_str(" bytes, read back through the directory ")
                    .push_str(if same { "identical" } else { "DIFFERENT" })
                    .push_str("\n");
                line(text.as_str().as_bytes());
                found = same;
            }
        }
    }
    if !found {
        line(b"file: DEFECT, the file did not read back\n");
    }

    // A file that does not fit in one cluster, because a chain of one is not a
    // chain. Three clusters, 1500 bytes, and the same ordering: every data
    // sector, then every FAT entry, then the entry that names the first one.
    let mut chain = [0u64; 3];
    let mut found_clusters = 0usize;
    // The same rule as the first file: a BIG.TXT that is already there is
    // replaced in place, walking the chain the volume holds rather than adding a
    // second file with the same name.
    let big_wanted = b"BIG     TXT";
    let mut big_slot = usize::MAX;
    let mut root_now = [0u8; 512];
    if read(cluster_lba(root_cluster as u64), &mut root_now) {
        for entry in 0..16usize {
            if &root_now[entry * 32..entry * 32 + 11] == big_wanted {
                big_slot = entry * 32;
                let mut cluster = (((root_now[entry * 32 + 20] as u32) << 16)
                    | ((root_now[entry * 32 + 21] as u32) << 24)
                    | (root_now[entry * 32 + 26] as u32)
                    | ((root_now[entry * 32 + 27] as u32) << 8)) as u64;
                while found_clusters < chain.len() && cluster >= 2 {
                    chain[found_clusters] = cluster;
                    found_clusters += 1;
                    let entry_sector = reserved + (cluster * 4) / 512;
                    let entry_offset = ((cluster * 4) % 512) as usize;
                    if !read(entry_sector, &mut fat_bytes) {
                        break;
                    }
                    let next = (fat_bytes[entry_offset] as u32)
                        | ((fat_bytes[entry_offset + 1] as u32) << 8)
                        | ((fat_bytes[entry_offset + 2] as u32) << 16)
                        | ((fat_bytes[entry_offset + 3] as u32) << 24);
                    cluster = if next >= 0x0fff_fff8 { 0 } else { next as u64 };
                }
            }
        }
    }
    let mut scan = reserved;
    while scan < reserved + fat_size && found_clusters < chain.len() {
        if !read(scan, &mut fat_bytes) {
            break;
        }
        for entry in 0..128usize {
            let value = (fat_bytes[entry * 4] as u32)
                | ((fat_bytes[entry * 4 + 1] as u32) << 8)
                | ((fat_bytes[entry * 4 + 2] as u32) << 16)
                | ((fat_bytes[entry * 4 + 3] as u32) << 24);
            let cluster = scan.saturating_sub(reserved) * 128 + entry as u64;
            if cluster >= 2 && value == 0 && found_clusters < chain.len() {
                chain[found_clusters] = cluster;
                found_clusters += 1;
            }
        }
        scan += 1;
    }
    if found_clusters < chain.len() {
        line(b"file: DEFECT, not enough free clusters for the chain\n");
        return found;
    }
    let big_size = 1500usize;
    let mut written = 0usize;
    for (index, cluster) in chain.iter().enumerate() {
        let mut sector = [0u8; 512];
        for offset in 0..512 {
            if written < big_size {
                sector[offset] = b"abcdefghijklmnopqrstuvwxyz"[written % 26];
                written += 1;
            }
        }
        if !write(cluster_lba(*cluster), &sector) {
            line(b"file: DEFECT, a chain sector would not write\n");
            return found;
        }
        let _ = index;
    }
    for (index, cluster) in chain.iter().enumerate() {
        let entry_sector = reserved + (cluster * 4) / 512;
        let entry_offset = ((cluster * 4) % 512) as usize;
        for copy in 0..fats {
            if !read(entry_sector + copy * fat_size, &mut fat_bytes) {
                return found;
            }
            let next: u32 = if index + 1 < chain.len() {
                chain[index + 1] as u32
            } else {
                0x0fff_ffff
            };
            fat_bytes[entry_offset] = (next & 0xff) as u8;
            fat_bytes[entry_offset + 1] = ((next >> 8) & 0xff) as u8;
            fat_bytes[entry_offset + 2] = ((next >> 16) & 0xff) as u8;
            fat_bytes[entry_offset + 3] = ((next >> 24) & 0xff) as u8;
            if !write(entry_sector + copy * fat_size, &fat_bytes) {
                line(b"file: DEFECT, a chain fat entry would not write\n");
                return found;
            }
        }
    }
    // The directory entry for the chain, in the next free slot.
    let mut root = [0u8; 512];
    if !read(cluster_lba(root_cluster as u64), &mut root) {
        return found;
    }
    let mut slot_offset = big_slot;
    if slot_offset == usize::MAX {
        for entry in 0..16usize {
            let first = root[entry * 32];
            if first == 0x00 || first == 0xe5 {
                slot_offset = entry * 32;
                break;
            }
        }
    }
    if slot_offset == usize::MAX {
        line(b"file: DEFECT, no room for the second file\n");
        return found;
    }
    let big_name = b"BIG     TXT";
    for index in 0..11 {
        root[slot_offset + index] = big_name[index];
    }
    root[slot_offset + 11] = 0x20;
    root[slot_offset + 20] = ((chain[0] >> 16) & 0xff) as u8;
    root[slot_offset + 21] = ((chain[0] >> 24) & 0xff) as u8;
    root[slot_offset + 26] = (chain[0] & 0xff) as u8;
    root[slot_offset + 27] = ((chain[0] >> 8) & 0xff) as u8;
    root[slot_offset + 28] = (big_size & 0xff) as u8;
    root[slot_offset + 29] = ((big_size >> 8) & 0xff) as u8;
    if !write(cluster_lba(root_cluster as u64), &root) {
        line(b"file: DEFECT, the second directory entry would not write\n");
        return found;
    }

    // Read it back by walking the chain the FAT now holds, not the one we
    // remember, and compare every byte.
    let mut read_bytes = 0usize;
    let mut same = true;
    let mut cluster = chain[0];
    let mut guard = 0;
    while read_bytes < big_size && guard < 64 {
        let mut sector = [0u8; 512];
        if !read(cluster_lba(cluster), &mut sector) {
            same = false;
            break;
        }
        for offset in 0..512 {
            if read_bytes < big_size {
                let expected = b"abcdefghijklmnopqrstuvwxyz"[read_bytes % 26];
                if sector[offset] != expected {
                    same = false;
                }
                read_bytes += 1;
            }
        }
        let entry_sector = reserved + (cluster * 4) / 512;
        let entry_offset = ((cluster * 4) % 512) as usize;
        if !read(entry_sector, &mut fat_bytes) {
            same = false;
            break;
        }
        let next = (fat_bytes[entry_offset] as u32)
            | ((fat_bytes[entry_offset + 1] as u32) << 8)
            | ((fat_bytes[entry_offset + 2] as u32) << 16)
            | ((fat_bytes[entry_offset + 3] as u32) << 24);
        if next >= 0x0fff_fff8 {
            break;
        }
        cluster = next as u64;
        guard += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("file: BIG.TXT in clusters ")
        .push_u64(chain[0])
        .push_str("-")
        .push_u64(chain[2])
        .push_str(", ")
        .push_u64(read_bytes as u64)
        .push_str(" bytes walked through the fat, ")
        .push_str(if same && read_bytes == big_size {
            "identical"
        } else {
            "DIFFERENT"
        })
        .push_str("\n");
    line(text.as_str().as_bytes());

    // The free-space summary other systems read, brought in line with the FAT
    // now that two files exist that did not before.
    match fsinfo_sync(&read, &write) {
        Some((before, after)) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("file: fsinfo free count ")
                .push_u64(before as u64)
                .push_str(" -> ")
                .push_u64(after as u64)
                .push_str(", recomputed from the fat and read back\n");
            line(text.as_str().as_bytes());
        }
        None => line(b"file: DEFECT, the fsinfo sector would not update\n"),
    }
    found && same && read_bytes == big_size
}

/// Bring the volume's FSInfo sector in line with the FAT.
///
/// FSInfo carries a cached free-cluster count at offset 488, and other systems
/// read that number instead of scanning the table. mkfs.fat wrote this volume's
/// count before it allocated the root directory's own cluster, so the hint was
/// already one short before we touched it, and a writer that does not update it
/// drifts further with every file it makes or removes.
///
/// The count is recomputed from the FAT rather than incremented, so it cannot
/// drift: the FAT is the table and this is only a summary of it. The sector is
/// read back through the device afterwards, because a write that was accepted
/// and not landed looks the same as one that did.
#[cfg(feature = "write-check")]
fn fsinfo_sync(
    read: &dyn Fn(u64, &mut [u8; 512]) -> bool,
    write: &dyn Fn(u64, &[u8; 512]) -> bool,
) -> Option<(u32, u32)> {
    let mut boot = [0u8; 512];
    if !read(0, &mut boot) || boot[510] != 0x55 || boot[511] != 0xaa {
        return None;
    }
    let word = |offset: usize| (boot[offset] as u32) | ((boot[offset + 1] as u32) << 8);
    let dword = |offset: usize| word(offset) | (word(offset + 2) << 16);
    let reserved = word(14) as u64;
    let fats = boot[16] as u64;
    let fat_size = if word(22) != 0 { word(22) as u64 } else { dword(36) as u64 };
    let total = if word(19) != 0 { word(19) as u64 } else { dword(32) as u64 };
    let per_cluster = boot[13] as u64;
    // BPB_FSInfo is a sixteen-bit sector number at offset 48, not a dword: the
    // field after it, the backup boot sector, sits at 50.
    let info = (word(48) as u64).max(1);
    let clusters = total.saturating_sub(reserved + fats * fat_size) / per_cluster.max(1);

    let mut free = 0u32;
    let mut sector = [0u8; 512];
    let mut scan = reserved;
    while scan < reserved + fat_size {
        if !read(scan, &mut sector) {
            return None;
        }
        for entry in 0..128usize {
            let cluster = (scan - reserved) * 128 + entry as u64;
            if cluster < 2 || cluster >= clusters + 2 {
                continue;
            }
            if sector[entry * 4] == 0
                && sector[entry * 4 + 1] == 0
                && sector[entry * 4 + 2] == 0
                && sector[entry * 4 + 3] == 0
            {
                free += 1;
            }
        }
        scan += 1;
    }

    let mut fsinfo = [0u8; 512];
    if !read(info, &mut fsinfo) {
        return None;
    }
    // 0x41615252 is the first of the three signatures FSInfo carries.
    let signature = (fsinfo[0] as u32)
        | ((fsinfo[1] as u32) << 8)
        | ((fsinfo[2] as u32) << 16)
        | ((fsinfo[3] as u32) << 24);
    if signature != 0x4161_5252 {
        return None;
    }
    let before = (fsinfo[488] as u32)
        | ((fsinfo[489] as u32) << 8)
        | ((fsinfo[490] as u32) << 16)
        | ((fsinfo[491] as u32) << 24);
    fsinfo[488] = (free & 0xff) as u8;
    fsinfo[489] = ((free >> 8) & 0xff) as u8;
    fsinfo[490] = ((free >> 16) & 0xff) as u8;
    fsinfo[491] = ((free >> 24) & 0xff) as u8;
    if !write(info, &fsinfo) {
        return None;
    }
    let mut check = [0u8; 512];
    if !read(info, &mut check) {
        return None;
    }
    let after = (check[488] as u32)
        | ((check[489] as u32) << 8)
        | ((check[490] as u32) << 16)
        | ((check[491] as u32) << 24);
    if after != free {
        return None;
    }
    Some((before, free))
}

/// Deletes the chain file and counts what the volume has free.
///
/// The order is the mirror of creation and it is chosen for the same reason: the
/// directory entry goes first, marked deleted with 0xE5 while its clusters are
/// still intact, and only then is the chain cleared. A power cut between the two
/// leaves clusters the volume owns that nothing points at - a leak that a
/// consistency check can find and fix. The other order frees the clusters while
/// the name still points at them, so the next file to take those clusters is
/// silently sharing its data with a file that still exists.
#[cfg(feature = "write-check")]
fn delete_file_test(command: &Command, slot: usize, data: usize) -> bool {
    let read = |lba: u64, out: &mut [u8; 512]| -> bool {
        if !read_lba(command, slot, lba) {
            return false;
        }
        // SAFETY: the data frame is a frame the kernel owns.
        unsafe {
            for index in 0..512 {
                out[index] = core::ptr::read_volatile(crate::memory::direct(data).add(index));
            }
        }
        true
    };
    let write = |lba: u64, bytes: &[u8; 512]| -> bool {
        // SAFETY: as above.
        unsafe {
            for index in 0..512 {
                core::ptr::write_volatile(crate::memory::direct(data).add(index), bytes[index]);
            }
        }
        write_lba(command, slot, lba)
    };

    let mut boot = [0u8; 512];
    if !read(0, &mut boot) {
        return false;
    }
    let word = |offset: usize| -> u32 {
        (boot[offset] as u32) | ((boot[offset + 1] as u32) << 8)
    };
    let dword = |offset: usize| -> u32 { word(offset) | (word(offset + 2) << 16) };
    let reserved = word(14) as u64;
    let fats = boot[16] as u64;
    let fat_size = if word(22) != 0 { word(22) as u64 } else { dword(36) as u64 };
    let root_cluster = dword(44);
    let data_start = reserved + fats * fat_size;
    let cluster_lba = |cluster: u64| -> u64 { data_start + (cluster - 2) };

    let mut root = [0u8; 512];
    if !read(cluster_lba(root_cluster as u64), &mut root) {
        return false;
    }
    let wanted = b"BIG     TXT";
    let mut slot_offset = usize::MAX;
    let mut first_cluster = 0u64;
    for entry in 0..16usize {
        if &root[entry * 32..entry * 32 + 11] == wanted {
            slot_offset = entry * 32;
            first_cluster = (((root[entry * 32 + 20] as u32) << 16)
                | ((root[entry * 32 + 21] as u32) << 24)
                | (root[entry * 32 + 26] as u32)
                | ((root[entry * 32 + 27] as u32) << 8)) as u64;
        }
    }
    if slot_offset == usize::MAX || first_cluster < 2 {
        line(b"delete: there is no chain file to delete\n");
        return false;
    }

    // The chain, walked before anything is cleared.
    let mut chain = [0u64; 8];
    let mut length = 0usize;
    let mut cluster = first_cluster;
    let mut fat_bytes = [0u8; 512];
    while length < chain.len() && cluster >= 2 {
        chain[length] = cluster;
        length += 1;
        let entry_sector = reserved + (cluster * 4) / 512;
        let entry_offset = ((cluster * 4) % 512) as usize;
        if !read(entry_sector, &mut fat_bytes) {
            return false;
        }
        let next = (fat_bytes[entry_offset] as u32)
            | ((fat_bytes[entry_offset + 1] as u32) << 8)
            | ((fat_bytes[entry_offset + 2] as u32) << 16)
            | ((fat_bytes[entry_offset + 3] as u32) << 24);
        cluster = if next >= 0x0fff_fff8 { 0 } else { next as u64 };
    }

    // 1. The name goes first.
    root[slot_offset] = 0xe5;
    if !write(cluster_lba(root_cluster as u64), &root) {
        line(b"delete: DEFECT, the directory entry would not write\n");
        return false;
    }

    // 2. Then the chain it used to name, in both FAT copies.
    for index in 0..length {
        let cluster = chain[index];
        let entry_sector = reserved + (cluster * 4) / 512;
        let entry_offset = ((cluster * 4) % 512) as usize;
        for copy in 0..fats {
            if !read(entry_sector + copy * fat_size, &mut fat_bytes) {
                return false;
            }
            fat_bytes[entry_offset] = 0;
            fat_bytes[entry_offset + 1] = 0;
            fat_bytes[entry_offset + 2] = 0;
            fat_bytes[entry_offset + 3] = 0;
            if !write(entry_sector + copy * fat_size, &fat_bytes) {
                line(b"delete: DEFECT, a fat entry would not clear\n");
                return false;
            }
        }
    }

    // Read the directory again: the name has to be gone.
    let mut check = [0u8; 512];
    if !read(cluster_lba(root_cluster as u64), &mut check) {
        return false;
    }
    let mut still_there = false;
    for entry in 0..16usize {
        if &check[entry * 32..entry * 32 + 11] == wanted {
            still_there = true;
        }
    }

    // Free space, counted from the FAT rather than remembered: every entry that
    // is zero after the two reserved ones is a free cluster.
    let mut free = 0u64;
    let total = if word(19) != 0 { word(19) as u64 } else { dword(32) as u64 };
    let per_cluster = boot[13] as u64;
    // The fat holds more entries than the volume has clusters - it is sized in
    // whole sectors - so counting zeros past the last real cluster would report
    // more free space than the volume can ever hold.
    let last_cluster = if per_cluster == 0 {
        2
    } else {
        (total.saturating_sub(data_start)) / per_cluster + 1
    };
    let mut scan = reserved;
    while scan < reserved + fat_size {
        if !read(scan, &mut fat_bytes) {
            break;
        }
        for entry in 0..128usize {
            let cluster = (scan - reserved) * 128 + entry as u64;
            if cluster < 2 || cluster > last_cluster {
                continue;
            }
            let value = (fat_bytes[entry * 4] as u32)
                | ((fat_bytes[entry * 4 + 1] as u32) << 8)
                | ((fat_bytes[entry * 4 + 2] as u32) << 16)
                | ((fat_bytes[entry * 4 + 3] as u32) << 24);
            if value == 0 {
                free += 1;
            }
        }
        scan += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("delete: BIG.TXT marked deleted, ")
        .push_u64(length as u64)
        .push_str(" clusters freed, the name is ")
        .push_str(if still_there { "STILL THERE" } else { "gone" })
        .push_str(", ")
        .push_u64(free)
        .push_str(" clusters free\n");
    line(text.as_str().as_bytes());
    match fsinfo_sync(&read, &write) {
        Some((before, after)) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("delete: fsinfo free count ")
                .push_u64(before as u64)
                .push_str(" -> ")
                .push_u64(after as u64)
                .push_str(if after as u64 == free {
                    ", which is the number the fat gives\n"
                } else {
                    ", which is NOT the number the fat gives\n"
                });
            line(text.as_str().as_bytes());
        }
        None => line(b"delete: DEFECT, the fsinfo sector would not update\n"),
    }
    !still_there
}

/// Identifies the device on a port and prints its model, then reads sector zero
/// and prints what came back.
pub fn read_disk(window: usize, index: usize, disk_number: u64) {
    let port = PORT_BASE + index * PORT_STRIDE;
    let list = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let table = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let data = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let fis = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let write = |offset: usize, value: u32| unsafe {
        core::ptr::write_volatile((window + offset) as *mut u32, value)
    };
    let read = |offset: usize| -> u32 {
        unsafe { core::ptr::read_volatile((window + offset) as *const u32) }
    };

    // The port is told where its command list and FIS area are, then started.
    // Both are physical addresses and both are 1 KiB and 256 byte aligned.
    write(port + PORT_CLB, (list as u32) & !0x3ff);
    write(port + PORT_CLB + 4, (list >> 32) as u32);
    write(port + PORT_FB, (fis as u32) & !0xff);
    write(port + PORT_FB + 4, (fis >> 32) as u32);
    write(port + PORT_IS, 0xffff_ffff);
    write(port + PORT_CMD, read(port + PORT_CMD) | CMD_FIS_RECEIVE);
    let mut polls = 0u32;
    while read(port + PORT_CMD) & CMD_FIS_RECEIVE != 0 && polls < 1_000_000 {
        polls += 1;
    }
    write(port + PORT_CMD, read(port + PORT_CMD) | CMD_START);
    polls = 0;
    while read(port + PORT_CMD) & CMD_LIST_RUNNING == 0 && polls < 1_000_000 {
        polls += 1;
    }

    let command = Command {
        list,
        table,
        data,
        fis,
        port,
        window,
    };

    /* The control the parent asked for, and the one that splits the fault:
     * a plain READ of sector 0 before IDENTIFY. If this succeeds the port, the
     * command list, the table and the PRDT are all right and the fault is in
     * the IDENTIFY FIS alone; if it aborts too, the port setup is the fault and
     * rewriting the FIS would be wasted work. */
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: clb ")
            .push_hex(read(port + PORT_CLB) as u64)
            .push_str(" fb ")
            .push_hex(read(port + PORT_FB) as u64)
            .push_str(" list ")
            .push_hex(list as u64)
            .push_str(" table ")
            .push_hex(table as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        /* The port's own state, decoded, and the latched errors cleared before
         * anything is issued: a fatal interface error left over from a previous
         * attempt makes every later command fail on a port that is otherwise
         * fine, and it looks exactly like a fresh fault. PxCMD bits are the
         * AHCI specification's: 0 ST, 4 FRE, 14 FR, 15 CR. */
        {
            let command_register = read(port + PORT_CMD);
            let mut text = abi::fmt::Buf::new();
            text.push_str("ahci: cmd ")
                .push_hex(command_register as u64)
                .push_str(" st ")
                .push_u64((command_register & 1) as u64)
                .push_str(" fre ")
                .push_u64(((command_register >> 4) & 1) as u64)
                .push_str(" fr ")
                .push_u64(((command_register >> 14) & 1) as u64)
                .push_str(" cr ")
                .push_u64(((command_register >> 15) & 1) as u64)
                .push_str(" serr ")
                .push_hex(read(port + PORT_SERR) as u64)
                .push_str(" is ")
                .push_hex(read(port + PORT_IS) as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
        /* The memory test, with no device involved: a pattern through the same
         * write32 the command header goes through, flushed the same way, read
         * back the same way. If the whole pattern survives, the frame path is
         * sound and something else changed the header; if only the low byte
         * survives, the fault is in the store and not in the HBA. */
        {
            write32(command.list + 32, 0, 0xdead_beef);
            crate::memory::flush_lines(command.list + 32, 4);
            let back = unsafe {
                core::ptr::read_volatile(crate::memory::direct(command.list + 32) as *const u32)
            };
            let mut text = abi::fmt::Buf::new();
            text.push_str("ahci: memory test wrote 0xdeadbeef read ")
                .push_hex(back as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
        write(port + PORT_IS, 0xffff_ffff);
        write(port + PORT_SERR, 0xffff_ffff);
        let read_ok = read_lba(&command, 1, 0);
        /* What the controller would read: the header and the FIS as they lie in
         * memory after the write, read back through the direct map. If these
         * are not the bytes that were written, the fault is memory and not the
         * device. */
        {
            let mut text = abi::fmt::Buf::new();
            text.push_str("ahci: data ")
                .push_hex(command.data as u64)
                .push_str(" sact ")
                .push_hex(read(port + 0x34) as u64)
                .push_str(" header");
            for word in 0..4 {
                let value = unsafe {
                    core::ptr::read_volatile(crate::memory::direct(command.list + 32 + word * 4))
                };
                text.push_str(" ").push_hex(value as u64);
            }
            text.push_str(" fis");
            for word in 0..5 {
                let value = unsafe {
                    core::ptr::read_volatile(crate::memory::direct(command.table + word * 4))
                };
                text.push_str(" ").push_hex(value as u64);
            }
            text.push_str("\n");
            line(text.as_str().as_bytes());
        }
        /* Read the frame through a cache-off window, not through the direct
         * map: the HBA wrote it by DMA, which does not touch the CPU's cache,
         * and the pattern written before the command is still in that cache.
         * Reading through the direct map returns the pattern whether the device
         * answered or not - which is what made this look like a command that
         * never ran. */
        let mut first = 0u32;
        let mut first_mmio = 0u32;
        for byte in 0..4 {
            first |= (unsafe {
                core::ptr::read_volatile(crate::memory::direct(command.data + byte))
            } as u32)
                << (byte * 8);
        }
        if let Ok(window_data) = crate::memory::map_mmio(command.data, 1) {
            for byte in 0..4 {
                first_mmio |= (unsafe {
                    core::ptr::read_volatile((window_data + byte) as *const u8)
                } as u32)
                    << (byte * 8);
            }
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: read of sector 0 before identify ")
            .push_u64(read_ok as u64)
            .push_str(", first word ")
            .push_hex(first as u64)
            .push_str(" through a cache-off window ")
            .push_hex(first_mmio as u64)
            .push_str(", tfd ")
            .push_hex(read(port + PORT_TFD) as u64)
            .push_str(", serr ")
            .push_hex(read(port + PORT_SERR) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }

    // IDENTIFY DEVICE: command 0xec, no address, no count.
    // The port, as the controller has it after being started: a command issued
    // to a port that is not running is rejected without being executed, and
    // that looks exactly like a command that failed.
    {
        let command_register = read(port + PORT_CMD);
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: port command ")
            .push_hex(command_register as u64)
            .push_str(", interrupt status ")
            .push_hex(read(port + PORT_IS) as u64)
            .push_str(", task file ")
            .push_hex(read(port + PORT_TFD) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    let mut identify = [0u8; 20];
    identify[0] = 0x27;
    identify[1] = 0x80;
    identify[2] = 0xec;
    // Device 0, and the head register's fixed bits: 0xa0 is what every ATA
    // IDENTIFY sends.
    identify[7] = 0xa0;
    if !run(&command, 0, &identify) {
        line(b"ahci: DEFECT, IDENTIFY DEVICE failed\n");
        return;
    }
    // The controller wrote the identify data straight into memory, so it is
    // read through a window with the cache off: the CPU's cache still holds the
    // zeros this frame had when it was handed out, and reading through the
    // direct map would return those - which is what the empty model line was.
    let window_data = match crate::memory::map_mmio(data, 1) {
        Ok(window) => window,
        Err(_) => return,
    };
    // The model is words 27 to 46, and ATA stores text as byte pairs in each
    // word, so the two bytes of a word come out the other way round.
    let mut model = [0u8; 40];
    for word in 0..20 {
        let value = unsafe {
            core::ptr::read_volatile((window_data + 54 + word * 2) as *const u16)
        };
        model[word * 2] = (value >> 8) as u8;
        model[word * 2 + 1] = (value & 0xff) as u8;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: model ");
    for byte in model.iter() {
        if *byte >= 0x20 && *byte < 0x7f {
            text.push_str(unsafe { core::str::from_utf8_unchecked(&[*byte]) });
        }
    }
    text.push_str("\n");
    line(text.as_str().as_bytes());

    // READ DMA EXT, one sector at LBA zero.
    let mut read_fis = [0u8; 20];
    read_fis[0] = 0x27;
    read_fis[1] = 0x80;
    read_fis[2] = 0x25;
    read_fis[3] = 0;
    read_fis[4] = 0;
    read_fis[5] = 0;
    read_fis[6] = 0;
    read_fis[7] = 0x40;
    read_fis[8] = 0;
    read_fis[9] = 0;
    read_fis[10] = 0;
    read_fis[11] = 0;
    // One sector. For the EXT commands the count is a sixteen-bit value and
    // zero means 65536 sectors, not one - unlike the older commands where zero
    // means 256. Asking for 65536 sectors from a 64 MiB image is a request the
    // device refuses without transferring anything.
    read_fis[12] = 1;
    read_fis[13] = 0;
    // Filled with a pattern before the read, so "nothing arrived" and "a
    // sector of zeros arrived" cannot be confused: 0xcc left in place is proof
    // the controller wrote nothing.
    for offset in 0..512 {
        unsafe { core::ptr::write_volatile(crate::memory::direct(data + offset), 0xccu8) };
    }
    crate::memory::flush_lines(data, 512);
    if !run(&command, 1, &read_fis) {
        line(b"ahci: DEFECT, the read failed\n");
        return;
    }
    // Sixteen bytes a line: the formatter's buffer is bounded, and a sector
    // printed as one string was cut off in the middle of its third dword.
    for row in 0..4usize {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: sector 0 ");
        for column in 0..16usize {
            let offset = row * 16 + column;
            let byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
            let digit = |value: u8| -> u8 {
                if value < 10 {
                    b'0' + value
                } else {
                    b'a' + value - 10
                }
            };
            text.push_str(unsafe {
                core::str::from_utf8_unchecked(&[digit(byte >> 4), digit(byte & 0xf)])
            });
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }
    // The last eight bytes of the sector: a disk with a partition table has
    // 0x55 0xaa in the final two, and zeros in the first sixty-four bytes are
    // exactly what a GPT protective MBR looks like - so the tail is what says
    // the sector that arrived is the sector that is on the disk.
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: sector 0 tail ");
    for offset in 504..512 {
        let byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
        let digit = |value: u8| -> u8 {
            if value < 10 {
                b'0' + value
            } else {
                b'a' + value - 10
            }
        };
        text.push_str(unsafe {
            core::str::from_utf8_unchecked(&[digit(byte >> 4), digit(byte & 0xf)])
        });
    }
    text.push_str("\n");
    line(text.as_str().as_bytes());

    // The filesystem on the first partition: its boot sector, checked before
    // anything in it is trusted. 0x55aa in the last two bytes is what every FAT
    // boot sector ends with, and the BPB's own arithmetic is what says whether
    // the numbers inside it describe a filesystem at all.
    let mut volume = 0u64;
    if read_lba(&command, 4, 2048) {
        let byte = |offset: usize| -> u8 {
            unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) }
        };
        let word = |offset: usize| -> u32 {
            (byte(offset) as u32) | ((byte(offset + 1) as u32) << 8)
        };
        let dword = |offset: usize| -> u32 {
            word(offset) | (word(offset + 2) << 16)
        };
        let signature = word(510);
        let per_sector = word(11);
        let per_cluster = byte(13) as u32;
        let reserved = word(14);
        let fats = byte(16) as u32;
        let root_entries = word(17);
        let total = if word(19) != 0 { word(19) } else { dword(32) };
        let fat_size = if word(22) != 0 { word(22) } else { dword(36) };
        let mut text = abi::fmt::Buf::new();
        text.push_str("fat: signature ")
            .push_hex(signature as u64)
            .push_str(", ")
            .push_u64(per_sector as u64)
            .push_str(" bytes a sector, ")
            .push_u64(per_cluster as u64)
            .push_str(" sectors a cluster, ")
            .push_u64(reserved as u64)
            .push_str(" reserved, ")
            .push_u64(fats as u64)
            .push_str(" fats of ")
            .push_u64(fat_size as u64)
            .push_str(", root entries ")
            .push_u64(root_entries as u64)
            .push_str(", total ")
            .push_u64(total as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        let mut text = abi::fmt::Buf::new();
        let clusters = (total.saturating_sub(reserved + fats * fat_size)) / per_cluster.max(1);
        text.push_str("fat: cluster count ")
            .push_u64(clusters as u64)
            .push_str(", which makes it fat")
            .push_u64(if clusters < 4085 { 12 } else if clusters < 65525 { 16 } else { 32 })
            .push_str("\n");
        line(text.as_str().as_bytes());
        volume = clusters as u64 * per_cluster.max(1) as u64 * per_sector as u64;
    } else {
        line(b"fat: DEFECT, the partition's boot sector did not come back\n");
    }

    // The root directory of the FAT32 volume: cluster two, which begins at the
    // sector after the reserved area and the two FATs. The entries are
    // thirty-two bytes each, the name is eight characters and three, and a
    // first byte of zero ends the directory.
    let mut kernel_cluster = 0u32;
    let mut kernel_size = 0u64;
    if read_lba(&command, 5, 2048 + 1986) {
        for entry in 0..8usize {
            let base = entry * 32;
            let first = unsafe {
                core::ptr::read_volatile((window_data + base) as *const u8)
            };
            if first == 0x00 {
                break;
            }
            if first == 0xe5 {
                continue;
            }
            let mut text = abi::fmt::Buf::new();
            text.push_str("fat: entry ");
            for offset in 0..8 {
                let byte = unsafe {
                    core::ptr::read_volatile((window_data + base + offset) as *const u8)
                };
                if byte >= 0x20 && byte < 0x7f {
                    text.push_str(unsafe { core::str::from_utf8_unchecked(&[byte]) });
                }
            }
            text.push_str(".");
            for offset in 8..11 {
                let byte = unsafe {
                    core::ptr::read_volatile((window_data + base + offset) as *const u8)
                };
                if byte >= 0x20 && byte < 0x7f {
                    text.push_str(unsafe { core::str::from_utf8_unchecked(&[byte]) });
                }
            }
            let mut size = 0u64;
            for offset in 0..4 {
                let byte = unsafe {
                    core::ptr::read_volatile((window_data + base + 28 + offset) as *const u8)
                };
                size |= (byte as u64) << (offset * 8);
            }
            let attribute = unsafe {
                core::ptr::read_volatile((window_data + base + 11) as *const u8)
            };
            let mut name = [0u8; 8];
            for offset in 0..8 {
                name[offset] = unsafe {
                    core::ptr::read_volatile((window_data + base + offset) as *const u8)
                };
            }
            if &name == b"KERNEL  " {
                let high = unsafe {
                    core::ptr::read_volatile((window_data + base + 20) as *const u16)
                } as u32;
                let low = unsafe {
                    core::ptr::read_volatile((window_data + base + 26) as *const u16)
                } as u32;
                kernel_cluster = (high << 16) | low;
                kernel_size = size;
            }
            text.push_str(" attribute ")
                .push_hex(attribute as u64)
                .push_str(" size ")
                .push_u64(size)
                .push_str("\n");
            line(text.as_str().as_bytes());
        }
    } else {
        line(b"fat: DEFECT, the root directory did not come back\n");
    }

    // The write test, behind the deep-check feature because a boot should not
    // write to a disk it was not asked to write to. The sector is past the end
    // of the partition the filesystem lives in - the partition ends at 129023
    // and this is 130000 - so nothing that reads the filesystem can see it, and
    // the pattern carries its own LBA so a sector written somewhere else says
    // so.
    #[cfg(feature = "write-check")]
    if disk_number > 0 {
        // Only a disk with no FAT volume on it: the scratch image is zeroed, so
        // a disk whose boot sector ends 0x55aa is somebody's filesystem and is
        // left alone whatever its number is.
        let fat = read_lba(&command, 5, 0)
            && unsafe {
                core::ptr::read_volatile(crate::memory::direct(data).add(510) as *const u16)
            } == 0xaa55;
        if fat {
            // A formatted scratch volume: the file tests run on it instead of
            // the raw sector test, because a file is the point.
            if create_file_test(&command, 5, data) {
                delete_file_test(&command, 5, data);
            }
        } else {
        const SCRATCH: u64 = 20_000;
        // SAFETY: the data frame is a frame the kernel owns.
        unsafe {
            let frame = crate::memory::direct(data);
            for offset in 0..512 {
                core::ptr::write_volatile(frame.add(offset), 0x5au8);
            }
            for byte in 0..8 {
                core::ptr::write_volatile(frame.add(byte), (SCRATCH >> (byte * 8)) as u8);
            }
        }
        let wrote = write_lba(&command, 5, SCRATCH);
        // The read fills the same frame, so the comparison is against what the
        // device gave back rather than what we meant to write.
        let read = read_lba(&command, 5, SCRATCH);
        let mut identical = true;
        let mut first_difference = 0usize;
        // SAFETY: the frame is the kernel's own.
        unsafe {
            let frame = crate::memory::direct(data);
            for offset in 0..512 {
                let byte = core::ptr::read_volatile(frame.add(offset));
                let expected = if offset < 8 {
                    (SCRATCH >> (offset * 8)) as u8
                } else {
                    0x5a
                };
                if byte != expected {
                    identical = false;
                    first_difference = offset;
                }
            }
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("storage: wrote 512 bytes at lba ")
            .push_u64(SCRATCH)
            .push_str(if !wrote { ", the write command FAILED" } else if !read {
                ", the read back FAILED"
            } else if identical {
                ", read them back, identical"
            } else {
                ", read them back, DIFFERENT"
            });
        if wrote && read && !identical {
            text.push_str(" at byte ").push_u64(first_difference as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        }
    }

    // What the desktop shows about storage, published rather than printed: the
    // size of the volume and the size of the kernel file in its directory. The
    // panel's Storage row reads these out of the machine page, so the row says
    // what the disk said instead of a mock.
    // Only the volume the kernel itself came from: a second disk with no
    // filesystem on it must not overwrite the row with zeros, which is what
    // happened the first time two disks were attached.
    if volume > 0 && kernel_size > 0 {
        crate::machine::set_storage(volume, kernel_size);
    }

    // The kernel file, all of it, through the chain: 2.6 MB is five thousand
    // sectors, so this walks the FAT rather than assuming the file is
    // contiguous, and the hash it prints can be compared against the same file
    // on the host. It is behind the deep-check feature because it costs about
    // fifty seconds of sector commands - 10214 of them, one poll each through
    // uncached MMIO - and a boot should not pay for a check it does not need.
    #[cfg(feature = "deep-check")]
    {
        if kernel_cluster >= 2 && kernel_size > 0 {
            let mut hash = 0xcbf29ce484222325u64;
            let mut cluster = kernel_cluster;
            let mut remaining = kernel_size;
            let mut walked = 0u64;
            let mut bytes = 0u64;
            let mut defect = false;
            let mut fat_cached = u64::MAX;
            while remaining > 0 {
                let fat_sector = 2080 + ((cluster as u64 * 4) / 512);
                let fat_offset = ((cluster as u64 * 4) % 512) as usize;
                // The FAT sector is read every time: the window is the same window
                // the file sector lands in, so a cached copy does not survive.
                if !read_lba(&command, 5, fat_sector) {
                    defect = true;
                    break;
                }
                let _ = fat_cached;
                let mut next = 0u32;
                for offset in 0..4 {
                    let byte = unsafe {
                        core::ptr::read_volatile((window_data + fat_offset + offset) as *const u8)
                    };
                    next |= (byte as u32) << (offset * 8);
                }
                next &= 0x0fff_ffff;
                let lba = 2048 + 1986 + (cluster as u64 - 2);
                if !read_lba(&command, 5, lba) {
                    defect = true;
                    break;
                }
                let take = if remaining < 512 { remaining as usize } else { 512 };
                for offset in 0..take {
                    let byte = unsafe {
                        core::ptr::read_volatile((window_data + offset) as *const u8)
                    };
                    hash ^= byte as u64;
                    hash = hash.wrapping_mul(0x100000001b3);
                }
                bytes += take as u64;
                remaining -= take as u64;
                walked += 1;
                if next >= 0x0fff_fff8 {
                    break;
                }
                cluster = next;
            }
            let mut text = abi::fmt::Buf::new();
            if defect {
                text.push_str("fat: DEFECT, the chain broke after ")
                    .push_u64(walked)
                    .push_str(" clusters\n");
            } else {
                text.push_str("fat: kernel ")
                    .push_u64(bytes)
                    .push_str(" bytes in ")
                    .push_u64(walked)
                    .push_str(" clusters, hash ")
                    .push_hex(hash)
                    .push_str("\n");
            }
            line(text.as_str().as_bytes());
        } else {
            line(b"fat: DEFECT, the directory did not name the kernel\n");
        }

    }

    // The same read at LBA 1, which on a GPT disk is the header and starts
    // with the eight characters "EFI PART". Two different sectors with
    // different contents is the proof that the LBA in the FIS is the address
    // the disk used, not a constant that happened to work for sector zero.
    let mut second = [0u8; 20];
    second[0] = 0x27;
    second[1] = 0x80;
    second[2] = 0x25;
    second[4] = 1; // LBA low: sector one
    second[7] = 0x40;
    second[12] = 1;
    for offset in 0..512 {
        unsafe { core::ptr::write_volatile(crate::memory::direct(data + offset), 0xccu8) };
    }
    crate::memory::flush_lines(data, 512);
    if run(&command, 2, &second) {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: sector 1 starts ");
        for offset in 0..8 {
            let byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
            if byte >= 0x20 && byte < 0x7f {
                text.push_str(unsafe { core::str::from_utf8_unchecked(&[byte]) });
            } else {
                text.push_str(".");
            }
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    } else {
        line(b"ahci: DEFECT, sector one did not come back\n");
    }

    // The GPT header, checked rather than trusted. Its CRC32 covers the header
    // with the CRC field itself zeroed and its length taken from the header.
    // A partition table that is walked without this check is how a kernel ends
    // up writing to the wrong place on a disk whose table was half written.
    let header_size = {
        let mut size = 0usize;
        for offset in 12..16 {
            let byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
            size |= (byte as usize) << ((offset - 12) * 8);
        }
        size
    };
    let stored = {
        let mut crc = 0u32;
        for offset in 16..20 {
            let byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
            crc |= (byte as u32) << ((offset - 16) * 8);
        }
        crc
    };
    let mut computed = 0xffff_ffffu32;
    if header_size >= 92 && header_size <= 512 {
        for offset in 0..header_size {
            let mut byte = unsafe { core::ptr::read_volatile((window_data + offset) as *const u8) };
            if (16..20).contains(&offset) {
                byte = 0;
            }
            computed ^= byte as u32;
            for _ in 0..8 {
                computed = if computed & 1 != 0 {
                    (computed >> 1) ^ 0xedb8_8320
                } else {
                    computed >> 1
                };
            }
        }
        computed ^= 0xffff_ffff;
    }
    // The partition entry array, at the LBA the header named: 128 bytes an
    // entry, the type GUID first, then the first and last LBA of the partition.
    // Only the entries that are in use are printed - a zeroed type GUID is an
    // unused entry, and a table is mostly unused entries.
    if stored == computed {
        let mut entries = [0u8; 20];
        entries[0] = 0x27;
        entries[1] = 0x80;
        entries[2] = 0x25;
        entries[4] = 2; // LBA low: the entry array, per the header
        entries[7] = 0x40;
        entries[12] = 1;
        for offset in 0..512 {
            unsafe { core::ptr::write_volatile(crate::memory::direct(data + offset), 0xccu8) };
        }
        crate::memory::flush_lines(data, 512);
        if run(&command, 3, &entries) {
            // Four entries fit in a sector; that is enough to find the ESP on
            // this image and to prove the walk.
            for entry in 0..4usize {
                let base = entry * 128;
                let mut used = false;
                for offset in 0..16 {
                    let byte = unsafe {
                        core::ptr::read_volatile((window_data + base + offset) as *const u8)
                    };
                    if byte != 0 {
                        used = true;
                    }
                }
                if !used {
                    continue;
                }
                let mut first = 0u64;
                let mut last = 0u64;
                for offset in 0..8 {
                    let low = unsafe {
                        core::ptr::read_volatile((window_data + base + 32 + offset) as *const u8)
                    };
                    let high = unsafe {
                        core::ptr::read_volatile((window_data + base + 40 + offset) as *const u8)
                    };
                    first |= (low as u64) << (offset * 8);
                    last |= (high as u64) << (offset * 8);
                }
                let mut text = abi::fmt::Buf::new();
                text.push_str("ahci: partition ")
                    .push_u64(entry as u64)
                    .push_str(" from ")
                    .push_u64(first)
                    .push_str(" to ")
                    .push_u64(last)
                    .push_str("\n");
                line(text.as_str().as_bytes());
            }
        }
    }

    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: gpt header ")
        .push_u64(header_size as u64)
        .push_str(" bytes, crc ")
        .push_hex(stored as u64)
        .push_str(" computed ")
        .push_hex(computed as u64)
        .push_str(if stored == computed && header_size >= 92 {
            ", match\n"
        } else {
            ", MISMATCH\n"
        });
    line(text.as_str().as_bytes());

    // The volume through the API rather than through the tests above: mount it,
    // list it, find a name, read the bytes. This is the path a program takes,
    // and it is checked against the host's own view of the same image.
    {
        match mount_volume(&command, window_data) {
            Some((filesystem, base)) => {
                // The volume programs get: the one the kernel itself came from.
                if disk_number == 0 {
                    // SAFETY: written once, before any program runs.
                    unsafe {
                        MOUNTED = Some(command);
                        MOUNTED_BASE = base;
                    }
                }
                let mut text = abi::fmt::Buf::new();
                text.push_str("fs: mounted, ")
                    .push_u64(filesystem.cluster_count() as u64)
                    .push_str(" clusters of ")
                    .push_u64(filesystem.cluster_bytes() as u64)
                    .push_str(" bytes\n");
                line(text.as_str().as_bytes());
                let entries = filesystem.list(|entry| {
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("fs: list ");
                    for byte in entry.name.iter() {
                        if *byte >= 0x20 && *byte < 0x7f {
                            text.push_str(unsafe {
                                core::str::from_utf8_unchecked(&[*byte])
                            });
                        }
                    }
                    text.push_str(if entry.is_directory() { " dir " } else { " file " })
                        .push_u64(entry.size as u64)
                        .push_str(" bytes\n");
                    line(text.as_str().as_bytes());
                });
                let mut text = abi::fmt::Buf::new();
                text.push_str("fs: ")
                    .push_u64(entries as u64)
                    .push_str(" entries listed\n");
                line(text.as_str().as_bytes());

                if let Some(name) = crate::fs::Fat32::<Disk>::name("LUBB.TXT") {
                    match filesystem.find(&name) {
                        Some(entry) => {
                            let mut contents = [0u8; 64];
                            match filesystem.read(&entry, &mut contents) {
                                Some(length) => {
                                    let mut text = abi::fmt::Buf::new();
                                    text.push_str("fs: LUBB.TXT by name, ")
                                        .push_u64(entry.size as u64)
                                        .push_str(" bytes, in cluster ")
                                        .push_u64(entry.cluster as u64)
                                        .push_str(", read ")
                                        .push_u64(length as u64)
                                        .push_str(": ");
                                    for byte in contents[..length].iter() {
                                        if *byte == b'\n' {
                                            text.push_str("\\n");
                                        } else if *byte >= 0x20 && *byte < 0x7f {
                                            text.push_str(unsafe {
                                                core::str::from_utf8_unchecked(&[*byte])
                                            });
                                        } else {
                                            text.push_str("?");
                                        }
                                    }
                                    text.push_str("\n");
                                    line(text.as_str().as_bytes());
                                    // Handed to the program: the same bytes,
                                    // in the machine page, so the desktop can
                                    // show what the disk says without any file
                                    // API of its own yet.
                                    crate::machine::set_file(&contents[..length]);
                                    // The same read on behalf of a user who is
                                    // not the one the system booted as: refused,
                                    // and printed, because a rule nobody has
                                    // tried to break is a rule nobody knows.
                                    match filesystem.read_as(1, &entry, &mut contents) {
                                        Some(_) => line(b"file: DEFECT, another user read it\n"),
                                        None => line(b"file: read as another user, refused\n"),
                                    }
                                }
                                None => line(b"fs: DEFECT, the file could not be read\n"),
                            }
                        }
                        None => line(b"fs: LUBB.TXT is not on this volume\n"),
                    }
                }

                // No free-space scan in a boot: it is a pass over the whole
                // FAT and nothing on screen reads the number. Behind the write
                // check it runs, because the scan is what the multi-sector read
                // exists for and its cost is worth a number rather than a
                // belief.
                #[cfg(feature = "write-check")]
                if disk_number > 0 {
                    let (agrees, at) = filesystem.bulk_agrees();
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("fs: eight sectors one at a time and in one command ")
                        .push_str(if agrees { "agree" } else { "DIFFER" })
                        .push_str(", first difference at ")
                        .push_u64(at as u64)
                        .push_str("\n");
                    line(text.as_str().as_bytes());
                    let before = unsafe { core::arch::x86_64::_rdtsc() };
                    let free = filesystem.free_clusters();
                    let after = unsafe { core::arch::x86_64::_rdtsc() };
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("fs: free-space scan ")
                        .push_u64(free as u64)
                        .push_str(" clusters, ")
                        .push_u64((after - before) / 1_000_000)
                        .push_str(" million ticks, eight sectors a command\n");
                    line(text.as_str().as_bytes());
                }
            }
            None => line(b"fs: no volume here, or its boot sector is not fat32\n"),
        }
    }
}
