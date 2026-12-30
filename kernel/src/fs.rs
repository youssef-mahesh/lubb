//! A filesystem the rest of the kernel can use.
//!
//! Read only, FAT32, one directory deep, short names. That is deliberately
//! narrow: it is the smallest thing that lets a program ask for a file by name
//! and get its bytes, and it is built over a `Blocks` trait so the same code
//! runs against a real disk and against an image file in a test.
//!
//! Nothing here knows about AHCI, ports or DMA. The driver hands in something
//! that can read a sector; this module does the arithmetic.
//!
//! The on-disk layout is the Microsoft Extensible Firmware Initiative FAT32
//! specification, version 1.03, sections 3 (boot sector and BPB) and 6 (the
//! FAT and the directory entries). Field offsets below are that document's.

/// Anything that can produce one 512-byte sector.
pub trait Blocks {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> bool;

    /// Several sectors in one go, for the passes that walk a whole table. A
    /// device that can do more than one sector a command should say so here:
    /// the default is the honest one, a loop of single-sector reads.
    fn sectors(&self, lba: u64, count: usize, out: &mut [u8]) -> bool {
        if out.len() < count * 512 {
            return false;
        }
        for index in 0..count {
            let mut sector = [0u8; 512];
            if !self.sector(lba + index as u64, &mut sector) {
                return false;
            }
            out[index * 512..(index + 1) * 512].copy_from_slice(&sector);
        }
        true
    }
}

const SECTOR: usize = 512;
/// An entry's cluster number is split across two fields: high word at 20, low
/// word at 26. The specification keeps them apart so the field offsets of
/// FAT12 and FAT16 entries still line up.
const ENTRY_HIGH: usize = 20;
const ENTRY_LOW: usize = 26;
const ENTRY_SIZE: usize = 28;
const ENTRY_ATTRIBUTE: usize = 11;
/// The end of a chain is any value at or above this one, not just 0x0fffffff:
/// disks made by different tools use different members of the range.
const END_OF_CHAIN: u32 = 0x0fff_fff8;
const BAD_CLUSTER: u32 = 0x0fff_fff7;

fn word(bytes: &[u8; 512], at: usize) -> u32 {
    bytes[at] as u32 | ((bytes[at + 1] as u32) << 8)
}

fn dword(bytes: &[u8; 512], at: usize) -> u32 {
    word(bytes, at) | (word(bytes, at + 2) << 16)
}

/// One directory entry, as much of it as a reader needs.
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; 11],
    pub attributes: u8,
    pub cluster: u32,
    pub size: u32,
}

impl Entry {
    pub fn is_directory(&self) -> bool {
        self.attributes & 0x10 != 0
    }

    /// The long-name entries carry the volume label bit pattern and have to be
    /// skipped; the specification puts them at attribute 0x0f.
    pub fn is_long_name(&self) -> bool {
        self.attributes & 0x3f == 0x0f
    }

    pub fn is_deleted(&self) -> bool {
        self.name[0] == 0xe5
    }
}

pub struct Fat32<B: Blocks> {
    blocks: B,
    base: u64,
    sectors_per_cluster: u32,
    reserved: u32,
    fats: u32,
    fat_sectors: u32,
    clusters: u32,
}

impl<B: Blocks> Fat32<B> {
    /// Read the boot sector at `base` and believe it only if its own
    /// arithmetic agrees: the signature, a power-of-two cluster, a reserved
    /// area, at least one FAT, and a cluster count in FAT32's range.
    pub fn mount(blocks: B, base: u64) -> Option<Self> {
        let mut boot = [0u8; SECTOR];
        if !blocks.sector(base, &mut boot) {
            return None;
        }
        if word(&boot, 510) != 0xaa55 {
            return None;
        }
        let per_sector = word(&boot, 11);
        let per_cluster = boot[13] as u32;
        let reserved = word(&boot, 14);
        let fats = boot[16] as u32;
        let total = if word(&boot, 19) != 0 {
            word(&boot, 19)
        } else {
            dword(&boot, 32)
        };
        let fat_sectors = if word(&boot, 22) != 0 {
            word(&boot, 22)
        } else {
            dword(&boot, 36)
        };
        if per_sector != SECTOR as u32
            || per_cluster == 0
            || !per_cluster.is_power_of_two()
            || reserved == 0
            || fats == 0
            || fat_sectors == 0
            || total == 0
        {
            return None;
        }
        let clusters = (total - (reserved + fats * fat_sectors)) / per_cluster;
        if clusters < 65_525 {
            return None;
        }
        Some(Fat32 {
            blocks,
            base,
            sectors_per_cluster: per_cluster,
            reserved,
            fats,
            fat_sectors,
            clusters,
        })
    }

    pub fn cluster_count(&self) -> u32 {
        self.clusters
    }

    pub fn cluster_bytes(&self) -> u32 {
        self.sectors_per_cluster * SECTOR as u32
    }

    fn data_start(&self) -> u64 {
        self.base + self.reserved as u64 + (self.fats * self.fat_sectors) as u64
    }

    pub fn cluster_sector(&self, cluster: u32) -> Option<u64> {
        if cluster < 2 || cluster >= self.clusters + 2 {
            return None;
        }
        Some(self.data_start() + (cluster - 2) as u64 * self.sectors_per_cluster as u64)
    }

    /// The FAT entry for a cluster, read from the first copy: both copies are
    /// written together and the first is what every reader in practice uses.
    pub fn next_cluster(&self, cluster: u32) -> Option<u32> {
        if cluster < 2 || cluster >= self.clusters + 2 {
            return None;
        }
        let offset = cluster as u64 * 4;
        let lba = self.base + self.reserved as u64 + offset / SECTOR as u64;
        let at = (offset % SECTOR as u64) as usize;
        let mut fat = [0u8; SECTOR];
        if !self.blocks.sector(lba, &mut fat) {
            return None;
        }
        let value = (fat[at] as u32
            | ((fat[at + 1] as u32) << 8)
            | ((fat[at + 2] as u32) << 16)
            | ((fat[at + 3] as u32) << 24))
            & 0x0fff_ffff;
        if value >= END_OF_CHAIN {
            None
        } else if value == BAD_CLUSTER || value < 2 {
            None
        } else {
            Some(value)
        }
    }

    /// Walk the root directory. `each` is called once per live entry, and the
    /// count of entries walked is returned. The chain is followed rather than
    /// assuming the root is one cluster, because on a volume this size it is.
    pub fn list(&self, mut each: impl FnMut(&Entry)) -> usize {
        let mut sector = [0u8; SECTOR];
        let mut cluster = 2u32;
        let mut walked = 0usize;
        loop {
            let first = match self.cluster_sector(cluster) {
                Some(lba) => lba,
                None => break,
            };
            for index in 0..self.sectors_per_cluster as u64 {
                if !self.blocks.sector(first + index, &mut sector) {
                    return walked;
                }
                for slot in 0..SECTOR / 32 {
                    let base = slot * 32;
                    if sector[base] == 0x00 {
                        return walked;
                    }
                    let entry = read_entry(&sector, base);
                    if entry.is_deleted() || entry.is_long_name() {
                        continue;
                    }
                    if entry.attributes & 0x08 != 0 {
                        continue; // the volume label
                    }
                    each(&entry);
                    walked += 1;
                }
            }
            match self.next_cluster(cluster) {
                Some(next) => cluster = next,
                None => break,
            }
        }
        walked
    }

    /// Find one name in the root directory.
    pub fn find(&self, name: &[u8; 11]) -> Option<Entry> {
        let mut found = None;
        self.list(|entry| {
            if found.is_none() && &entry.name == name {
                found = Some(*entry);
            }
        });
        found
    }

    /// Read a file's contents into `out`, following its cluster chain. Returns
    /// how many bytes were copied, which is the file's size when `out` is big
    /// enough and the buffer's length when it is not.
    pub fn read(&self, entry: &Entry, out: &mut [u8]) -> Option<usize> {
        if entry.is_directory() {
            return None;
        }
        let mut sector = [0u8; SECTOR];
        let mut written = 0usize;
        let mut cluster = entry.cluster;
        let want = (entry.size as usize).min(out.len());
        while written < want {
            let first = self.cluster_sector(cluster)?;
            for index in 0..self.sectors_per_cluster as u64 {
                if written >= want {
                    break;
                }
                if !self.blocks.sector(first + index, &mut sector) {
                    return None;
                }
                let take = (SECTOR).min(want - written);
                out[written..written + take].copy_from_slice(&sector[..take]);
                written += take;
            }
            if written >= want {
                break;
            }
            match self.next_cluster(cluster) {
                Some(next) => cluster = next,
                None => return None, // a chain shorter than the size says
            }
        }
        Some(written)
    }


    /// A cross-check for the multi-sector path: the same eight sectors read one
    /// at a time and in one command. Returns whether they agree and the first
    /// differing offset, or u32::MAX when they agree.
    pub fn bulk_agrees(&self) -> (bool, u32) {
        let mut single = [0u8; 8 * SECTOR];
        let mut bulk = [0u8; 8 * SECTOR];
        let lba = self.base + self.reserved as u64;
        for index in 0..8u64 {
            let mut sector = [0u8; SECTOR];
            if !self.blocks.sector(lba + index, &mut sector) {
                return (false, 0);
            }
            single[index as usize * SECTOR..(index as usize + 1) * SECTOR]
                .copy_from_slice(&sector);
        }
        if !self.blocks.sectors(lba, 8, &mut bulk) {
            return (false, 1);
        }
        for index in 0..single.len() {
            if single[index] != bulk[index] {
                return (false, index as u32);
            }
        }
        (true, u32::MAX)
    }


    /// Read a file on behalf of a user.
    ///
    /// FAT32 has no field for an owner: the directory entry is a name, a size
    /// and a date, and nothing about who may read it. So the rule here is the
    /// only one this filesystem can carry - every file on the volume belongs to
    /// the user the system booted as, uid zero, and another user is refused.
    /// That is a real refusal and a thin one, and it is thin because the format
    /// is: a permission model that survives a second filesystem needs a
    /// filesystem that can store an owner.
    pub fn read_as(&self, uid: u32, entry: &Entry, out: &mut [u8]) -> Option<usize> {
        if uid != 0 {
            return None;
        }
        self.read(entry, out)
    }

    /// One sector, for a reader that walks a chain itself.
    pub fn sector_into(&self, lba: u64, out: &mut [u8; 512]) -> bool {
        self.blocks.sector(lba, out)
    }

    /// A path as an 8.3 entry name: "LUBB.TXT" becomes "LUBB    TXT".
    pub fn name(path: &str) -> Option<[u8; 11]> {
        let bytes = path.as_bytes();
        if bytes.is_empty() {
            return None;
        }
        let mut name = [b' '; 11];
        let mut part = 0usize; // 0 is the base name, 1 the extension
        let mut at = 0usize;
        for &byte in bytes {
            match byte {
                b'.' => {
                    if part == 1 {
                        return None;
                    }
                    part = 1;
                    at = 8;
                }
                b'/' => return None,
                _ => {
                    let upper = if byte >= b'a' && byte <= b'z' { byte - 32 } else { byte };
                    if at >= if part == 0 { 8 } else { 11 } {
                        return None;
                    }
                    name[at] = upper;
                    at += 1;
                }
            }
        }
        Some(name)
    }

    /// How many clusters the FAT says are unused. Scanned from the table
    /// itself rather than taken from the FSInfo sector: FSInfo is a hint that
    /// tools forget to update, and one of them left this volume's count one
    /// short of the truth.
    pub fn free_clusters(&self) -> u32 {
        let mut used = 0u32;
        let mut buffer = [0u8; 8 * SECTOR];
        let fat_start = self.base + self.reserved as u64;
        // One copy only: both copies hold the same entries, so scanning the
        // whole FAT area counts every used cluster twice and reports a volume
        // with far less free space than it has.
        let fat_sectors = self.fat_sectors;
        // Eight sectors a call, which is what a device with a page of DMA can
        // carry in one command. One sector a command made this pass cost five
        // seconds of boot on a 64 MiB volume.
        let mut index = 0u32;
        while index < fat_sectors {
            let batch = (fat_sectors - index).min(8);
            if !self
                .blocks
                .sectors(fat_start + index as u64, batch as usize, &mut buffer)
            {
                return self.clusters.saturating_sub(used);
            }
            for entry in 0..(batch as usize * SECTOR) / 4 {
                let cluster = index * (SECTOR as u32 / 4) + entry as u32;
                if cluster < 2 || cluster >= self.clusters + 2 {
                    continue;
                }
                let at = entry * 4;
                if buffer[at] == 0 && buffer[at + 1] == 0 && buffer[at + 2] == 0 && buffer[at + 3] == 0
                {
                    continue;
                }
                used += 1;
            }
            index += batch;
        }
        self.clusters.saturating_sub(used)
    }
}

fn read_entry(sector: &[u8; 512], base: usize) -> Entry {
    let mut name = [0u8; 11];
    name.copy_from_slice(&sector[base..base + 11]);
    let high = word(sector, base + ENTRY_HIGH) as u32;
    let low = word(sector, base + ENTRY_LOW) as u32;
    Entry {
        name,
        attributes: sector[base + ENTRY_ATTRIBUTE],
        cluster: (high << 16) | low,
        size: dword(sector, base + ENTRY_SIZE),
    }
}
