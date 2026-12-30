//! Files for programs that are not the kernel.
//!
//! The filesystem itself lives in `fs`, and it knows nothing about who is
//! asking. This is the layer above it: a table of open files, a position in
//! each, and the four calls a program makes - open by path, read, close, and a
//! directory listing. It is deliberately not a virtual filesystem: one volume,
//! one directory, short names, no mounts.
//!
//! A browser does not call a Rust API; it calls `read`. So this is what a
//! foreign program gets, and it is proven by a program that is not the desktop
//! opening a file by name and printing what came back.

use crate::fs::{Blocks, Fat32};

/// The most files a program can hold open at once.
const MAX_OPEN: usize = 4;

/// Not permitted. The same numbers Linux uses, so a program that has seen one
/// errno has seen these.
pub const ENOENT: i64 = -2;
pub const EBADF: i64 = -9;
pub const EEXIST: i64 = -17;
pub const EINVAL: i64 = -22;
pub const ENOSPC: i64 = -28;
pub const ENOMEM: i64 = -12;
pub const EIO: i64 = -5;

/// Turns the writer's own answer into the number a program already knows.
fn errno(space: crate::fs::Space) -> i64 {
    use crate::fs::Space;
    match space {
        Space::Full => ENOSPC,
        Space::Exists => EEXIST,
        Space::Invalid => EINVAL,
        Space::Failed => EIO,
    }
}

/// Which disk answered. The choice is made once, from what the machine turned
/// out to have: a stick is a disk behind the USB controller, an ATA disk is a
/// disk behind the SATA controller, and nothing above this line knows the
/// difference.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Disk {
    Ata,
    Usb,
}

impl Disk {
    fn name(self) -> &'static str {
        match self {
            Disk::Ata => "ata",
            Disk::Usb => "usb",
        }
    }
}

/// The volume the kernel mounted, as a block device for `fs` to read.
struct Volume(Disk);

impl Blocks for Volume {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> bool {
        match self.0 {
            Disk::Ata => crate::drivers::ahci::mounted_sector(lba, out),
            Disk::Usb => crate::drivers::xhci::disk_sector(lba, out),
        }
    }

    fn store(&self, lba: u64, bytes: &[u8; 512]) -> bool {
        match self.0 {
            // A USB disk is read-only here: the bulk-only path reads sectors
            // today, and a write that is not implemented must say so rather
            // than appear to work.
            Disk::Ata => crate::drivers::ahci::mounted_store(lba, bytes),
            Disk::Usb => false,
        }
    }
}

/// Which disk the programs' volume is on, and where its filesystem starts.
fn chosen() -> Option<(Disk, u64)> {
    if crate::drivers::xhci::disk_present() {
        // The USB disk came up during the controller's probe. Where its
        // filesystem starts is a property of the volume, not of the controller,
        // so it is worked out here the same way the ATA path works it out.
        let base = base_of(Disk::Usb)?;
        return Some((Disk::Usb, base));
    }
    let base = crate::drivers::ahci::mounted_base();
    if base == u64::MAX {
        return None;
    }
    Some((Disk::Ata, base))
}

/// The LBA a volume's filesystem starts at: zero for a bare volume, and
/// whatever the first partition table entry says for a partitioned one.
fn base_of(disk: Disk) -> Option<u64> {
    if Fat32::mount(Volume(disk), 0).is_some() {
        return Some(0);
    }
    let mut header = [0u8; 512];
    if !Volume(disk).sector(1, &mut header) || &header[0..8] != b"EFI PART" {
        return None;
    }
    let mut array = 0u64;
    for byte in 0..8 {
        array |= (header[72 + byte] as u64) << (byte * 8);
    }
    let mut entry = [0u8; 512];
    if !Volume(disk).sector(array, &mut entry) {
        return None;
    }
    let mut first = 0u64;
    for byte in 0..8 {
        first |= (entry[32 + byte] as u64) << (byte * 8);
    }
    if first == 0 {
        return None;
    }
    Fat32::mount(Volume(disk), first).map(|_| first)
}

fn volume() -> Option<Fat32<Volume>> {
    let (disk, base) = chosen()?;
    Fat32::mount(Volume(disk), base)
}

#[derive(Clone, Copy)]
struct Open {
    name: [u8; 11],
    cluster: u32,
    size: u32,
    position: u32,
    open: bool,
    /// A descriptor from `create` may be written; one from `open` may not. A
    /// program that wants to write asks for a new file, because this interface
    /// has no open flags and a read-only open that could write is a surprise
    /// nobody wants.
    writable: bool,
}

const CLOSED: Open = Open {
    name: [0; 11],
    cluster: 0,
    size: 0,
    position: 0,
    open: false,
    writable: false,
};

/// The open files of one process. Every process has its own table, so a
/// descriptor a process holds names nothing in another: the number is only
/// meaningful inside the process that was given it.
#[derive(Clone, Copy)]
struct Files {
    open: [Open; MAX_OPEN],
}

const NO_FILES: Files = Files {
    open: [CLOSED; MAX_OPEN],
};

/// One table per process, indexed by the kernel's process number. The count is
/// the kernel's, not this module's, so the two cannot drift apart.
static mut FILES: [Files; crate::ipc::MAX_PROCESSES] = [NO_FILES; crate::ipc::MAX_PROCESSES];

/// The table a process's descriptors live in. A process number the kernel does
/// not have is not a process, and a file call from it is refused rather than
/// served out of somebody else's table.
fn files(process: usize) -> Option<&'static mut Files> {
    // SAFETY: one core, and the index is checked against the table's length.
    let tables = unsafe { &mut *core::ptr::addr_of_mut!(FILES) };
    tables.get_mut(process)
}

/// The same, for the callers that only read the table.
fn files_ro(process: usize) -> Option<&'static Files> {
    // SAFETY: as above; nothing here writes through the reference.
    let tables = unsafe { &*core::ptr::addr_of!(FILES) };
    tables.get(process)
}

/// One line for the boot log: where the volume programs use starts, whether it
/// mounts right now, and whether a name resolves on it. A file call that fails
/// because there is no volume and one that fails because the name is not there
/// look the same to a program, so the kernel says which it is.
pub fn describe(name: &[u8]) {
    let (disk, base) = match chosen() {
        Some(chosen) => chosen,
        None => (Disk::Ata, u64::MAX),
    };
    crate::boot::debug_print("file: the disk that answered is ");
    crate::boot::debug_print(disk.name());
    crate::boot::debug_print("\n");
    crate::memory::print_line("file: the volume programs get starts at LBA ", base as usize, "");
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => {
            crate::boot::debug_print("file: DEFECT, the volume programs get does not mount\n");
            return;
        }
    };
    let mut text = abi::fmt::Buf::new();
    text.push_str("file: mounted for programs, ")
        .push_u64(filesystem.cluster_count() as u64)
        .push_str(" clusters of ")
        .push_u64(filesystem.cluster_bytes() as u64)
        .push_str(" bytes\n");
    crate::boot::debug_print(text.as_str());
    // What the desktop's Storage row shows about a stick. The row reads the
    // volume's size and the kernel file's size out of the machine page, and on
    // an AHCI disk the driver publishes them. A stick has no AHCI driver behind
    // it, so they are published here instead, from the same volume and the same
    // directory entry: the size of the volume's data area, and the size of the
    // file named KERNEL, which is the name the image script writes.
    if matches!(disk, Disk::Usb) {
        if let Some(entry) = Fat32::<Volume>::name("kernel").and_then(|wanted| filesystem.find(&wanted)) {
            let volume_bytes =
                filesystem.cluster_count() as u64 * filesystem.cluster_bytes() as u64;
            if volume_bytes > 0 && entry.size > 0 {
                crate::machine::set_storage(volume_bytes, entry.size as u64);
            }
        }
    }
    if matches!(disk, Disk::Usb) {
        let (transfers, bytes_in, bytes_out) = crate::drivers::xhci::transfer_counts();
        let mut text = abi::fmt::Buf::new();
        text.push_str("usb: ")
            .push_u64(transfers)
            .push_str(" transfers, ")
            .push_u64(bytes_in)
            .push_str(" bytes in, ")
            .push_u64(bytes_out)
            .push_str(" bytes out\n");
        crate::boot::debug_print(text.as_str());
    }
    let parsed = match core::str::from_utf8(name) {
        Ok(text) => Fat32::<Volume>::name(text.trim_end_matches(['\n', '\r', '\0'])),
        Err(_) => None,
    };
    let parsed = match parsed {
        Some(parsed) => parsed,
        None => {
            crate::boot::debug_print("file: DEFECT, the name does not parse as a short name\n");
            return;
        }
    };
    match filesystem.find(&parsed) {
        Some(entry) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("file: the name resolves to ")
                .push_u64(entry.size as u64)
                .push_str(" bytes in cluster ")
                .push_u64(entry.cluster as u64)
                .push_str("\n");
            crate::boot::debug_print(text.as_str());
        }
        None => crate::boot::debug_print("file: DEFECT, the name is not on the volume\n"),
    }
}

/// Opens a file by path. Returns a descriptor, or a negative error.
/// The size of a file in bytes, from its directory entry, or zero when the name
/// is not there. A reader needs to know where a file ends before it asks for a
/// range, and the directory already knows: asking the filesystem rather than
/// reading until a short read is what lets a test name the last sixteen bytes of
/// a file instead of guessing at them.
pub fn size_of(path: &[u8]) -> usize {
    let text = match core::str::from_utf8(path) {
        Ok(text) => text,
        Err(_) => return 0,
    };
    let name = match Fat32::<Volume>::name(text.trim_end_matches(['\n', '\r', '\0'])) {
        Some(name) => name,
        None => return 0,
    };
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return 0,
    };
    match filesystem.find(&name) {
        Some(entry) => entry.size as usize,
        None => 0,
    }
}

pub fn open(process: usize, path: &[u8]) -> i64 {
    let text = match core::str::from_utf8(path) {
        Ok(text) => text,
        Err(_) => return EINVAL,
    };
    // A trailing newline or carriage return is what a program that read the
    // name from somewhere will have; stripping it here is cheaper than a rule
    // every caller has to remember.
    let text = text.trim_end_matches(['\n', '\r', '\0']);
    let name = match Fat32::<Volume>::name(text) {
        Some(name) => name,
        None => return EINVAL,
    };
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return ENOENT,
    };
    let entry = match filesystem.find(&name) {
        Some(entry) => entry,
        None => return ENOENT,
    };
    if entry.is_directory() {
        return EINVAL;
    }
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    for (index, slot) in table.iter_mut().enumerate() {
        if !slot.open {
            *slot = Open {
                name,
                cluster: entry.cluster,
                size: entry.size,
                position: 0,
                open: true,
                writable: false,
            };
            return index as i64;
        }
    }
    ENOSPC
}

/// Reads from a descriptor into `out`, at the position the descriptor holds.
/// Returns how many bytes were read, or a negative error. Zero means the end of
/// the file, which is what a reader loops on.
pub fn read(process: usize, descriptor: i64, out: &mut [u8]) -> i64 {
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    let slot = match table.get_mut(descriptor as usize) {
        Some(slot) if slot.open => slot,
        _ => return EBADF,
    };
    let remaining = slot.size.saturating_sub(slot.position) as usize;
    if remaining == 0 {
        return 0;
    }
    let want = remaining.min(out.len());
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return ENOENT,
    };
    let cluster_bytes = filesystem.cluster_bytes() as usize;
    // The chain is walked from the start to the cluster the position lands in:
    // a file has no index of its own, and a read of a few bytes does not pay
    // for much walking on the files this system holds.
    let mut cluster = slot.cluster;
    let mut skip = slot.position as usize / cluster_bytes;
    while skip > 0 {
        match filesystem.next_cluster(cluster) {
            Some(next) => cluster = next,
            None => return EBADF,
        }
        skip -= 1;
    }
    let within = slot.position as usize % cluster_bytes;
    let mut sector = [0u8; 512];
    let mut done = 0usize;
    let mut offset = within;
    while done < want {
        let first = match filesystem.cluster_sector(cluster) {
            Some(sector_number) => sector_number,
            None => break,
        };
        let index = (offset / 512) as u64;
        if !filesystem.sector_into(first + index, &mut sector) {
            break;
        }
        let inside = offset % 512;
        let take = (512 - inside).min(want - done);
        out[done..done + take].copy_from_slice(&sector[inside..inside + take]);
        done += take;
        offset += take;
        if offset >= cluster_bytes {
            offset = 0;
            match filesystem.next_cluster(cluster) {
                Some(next) => cluster = next,
                None => break,
            }
        }
    }
    slot.position += done as u32;
    done as i64
}

/// Creates a file with `data` in it, and returns a descriptor for it.
///
/// The data goes down before the name does, in `fs`: a name that points at a
/// cluster holding nothing yet is a file a reader can catch half made, and a
/// cluster holding bytes nobody names is only a leak.
pub fn create(process: usize, path: &[u8], data: &[u8]) -> i64 {
    let text = match core::str::from_utf8(path) {
        Ok(text) => text,
        Err(_) => return EINVAL,
    };
    let text = text.trim_end_matches(['\n', '\r', '\0']);
    let name = match Fat32::<Volume>::name(text) {
        Some(name) => name,
        None => return EINVAL,
    };
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return ENOENT,
    };
    let entry = match filesystem.create(name, data) {
        Ok(entry) => entry,
        Err(space) => return errno(space),
    };
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    for (index, slot) in table.iter_mut().enumerate() {
        if !slot.open {
            *slot = Open {
                name: entry.name,
                cluster: entry.cluster,
                size: entry.size,
                position: entry.size,
                open: true,
                writable: true,
            };
            return index as i64;
        }
    }
    ENOSPC
}

/// Writes at the descriptor's position and moves it. Returns the bytes written,
/// or a negative error. The whole call lands or none of it does: a write that
/// would run the volume out of space is refused before anything is written, so
/// a caller that hears ENOSPC has a file exactly as it was.
pub fn write(process: usize, descriptor: i64, data: &[u8]) -> i64 {
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    let slot = match table.get_mut(descriptor as usize) {
        Some(slot) if slot.open => slot,
        _ => return EBADF,
    };
    if !slot.writable {
        return EBADF;
    }
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return ENOENT,
    };
    match filesystem.write_at(slot.name, slot.cluster, slot.size, slot.position, data) {
        Ok((cluster, size)) => {
            slot.cluster = cluster;
            slot.size = size;
            slot.position = size;
            data.len() as i64
        }
        Err(space) => errno(space),
    }
}

/// Gives up a descriptor. A close on one that was never open is an error, not a
/// no-op: a program that closes twice has a bug and should hear about it.
pub fn close(process: usize, descriptor: i64) -> i64 {
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    match table.get_mut(descriptor as usize) {
        Some(slot) if slot.open => {
            *slot = CLOSED;
            0
        }
        _ => EBADF,
    }
}

/// Moves the descriptor's position. SEEK_SET is 0, SEEK_CUR is 1, SEEK_END is
/// 2: the numbers Linux's lseek(2) uses, so a program written against that
/// contract asks for the offset it means. A position outside the file is
/// refused rather than clamped - a silent clamp turns a program's bug into a
/// short read that looks like the end of the file. Seeking to exactly the size
/// is allowed, and the next read returns zero, which is how a reader finds the
/// end.
pub fn seek(process: usize, descriptor: i64, offset: i64, whence: i64) -> i64 {
    let table = match files(process) {
        Some(files) => &mut files.open,
        None => return EBADF,
    };
    let slot = match table.get_mut(descriptor as usize) {
        Some(slot) if slot.open => slot,
        _ => return EBADF,
    };
    let base = match whence {
        0 => 0i64,
        1 => slot.position as i64,
        2 => slot.size as i64,
        _ => return EINVAL,
    };
    let target = match base.checked_add(offset) {
        Some(target) => target,
        None => return EINVAL,
    };
    if target < 0 || target > slot.size as i64 {
        return EINVAL;
    }
    slot.position = target as u32;
    target
}

/// Writes the root directory into `out` as lines of "NAME.EXT size", and
/// returns how many bytes it wrote.
///
/// It truncates rather than overruns, and it returns the truncated length: a
/// caller that prints the return value prints what is in the buffer and nothing
/// else. It used to return the length the listing *would* have needed when that
/// was larger than the buffer, which turned a full root directory into a caller
/// printing past the end of its buffer - three files added to the volume were
/// enough to put the serial log's tail into memory that was never text. A count
/// that describes bytes not written is not a count of anything the caller holds.
pub fn list(out: &mut [u8]) -> i64 {
    let filesystem = match volume() {
        Some(filesystem) => filesystem,
        None => return ENOENT,
    };
    let mut written = 0usize;
    let mut needed = 0usize;
    filesystem.list(|entry| {
        let mut line = [0u8; 40];
        let mut at = 0usize;
        for byte in entry.name.iter() {
            if *byte == b' ' {
                continue;
            }
            line[at] = *byte;
            at += 1;
            if at == 8 {
                line[at] = b'.';
                at += 1;
            }
        }
        line[at] = b' ';
        at += 1;
        let mut value = entry.size as u64;
        let mut digits = [0u8; 12];
        let mut count = 0usize;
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
            line[at] = digits[count];
            at += 1;
        }
        line[at] = b'\n';
        at += 1;
        needed += at;
        for byte in &line[..at] {
            if written < out.len() {
                out[written] = *byte;
                written += 1;
            }
        }
    });
    // `needed` is how long the listing is; `written` is how much of it fits.
    // The return value is the second, because that is the only number the caller
    // can safely act on.
    let _ = needed;
    written as i64
}
