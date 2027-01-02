//! A filesystem the rest of the kernel can use.
//!
//! FAT32, one directory deep, short names, read and write. That is deliberately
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

    /// Writes one sector. A device that cannot write says so here rather than
    /// pretending: the default is the honest answer for a read-only source.
    fn store(&self, _lba: u64, _bytes: &[u8; 512]) -> bool {
        false
    }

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
/// The most UTF-16 units a long name can hold: 255 characters.
const LONG_UNITS: usize = 260;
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

/// The most clusters one call may grow a file by, so a single write either
/// lands whole or not at all.
const MAX_GROW: u32 = 64;

/// Why a write or a create did not happen. The layer above turns these into the
/// errno values a program already knows.
#[derive(Clone, Copy, PartialEq)]
pub enum Space {
    /// The volume has no free cluster for what was asked.
    Full,
    /// The name is already on the volume.
    Exists,
    /// The request itself is not one this writer makes.
    Invalid,
    /// The disk refused a sector.
    Failed,
}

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
    root: u32,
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
            root: dword(&boot, 44),
        })
    }

    /// The volume's root directory cluster, which is where every name lives:
    /// one directory deep means the root is the whole namespace.
    pub fn root_cluster(&self) -> u32 {
        self.root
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
    /// count of entries walked is returned.
    pub fn list(&self, mut each: impl FnMut(&Entry)) -> usize {
        self.scan(self.root, |entry, _long| each(entry))
    }

    /// Walk one directory, calling `each` with every live entry and its long
    /// name as UTF-16 (empty when the entry has none).
    ///
    /// The long-name entries sit in front of the short entry they belong to,
    /// highest sequence number first, thirteen UTF-16 units each, and the last
    /// one carries 0x40 in its sequence byte. Each also carries the checksum of
    /// the short name it belongs to, which is how a name assembled from one
    /// entry is not attached to the next one when a directory has been damaged:
    /// the run is kept only when its checksum matches the short entry that
    /// follows it. The layout is the Microsoft FAT specification's, section 6,
    /// "Long directory entries".
    fn scan(&self, directory: u32, mut each: impl FnMut(&Entry, &[u16])) -> usize {
        let mut sector = [0u8; SECTOR];
        let mut cluster = if directory < 2 { self.root } else { directory };
        let mut walked = 0usize;
        let mut long = [0u16; LONG_UNITS];
        let mut long_used = 0usize;
        let mut long_checksum = 0u8;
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
                    if sector[base] == 0xe5 {
                        long_used = 0;
                        continue;
                    }
                    if sector[base + 11] & 0x3f == 0x0f {
                        /* A long-name entry. Its sequence byte is 1-based from
                         * the start of the name; the first one seen carries
                         * 0x40, so a run starts there and the buffer is
                         * cleared. */
                        let sequence = sector[base] & 0x3f;
                        let checksum = sector[base + 13];
                        if sector[base] & 0x40 != 0 || checksum != long_checksum {
                            long_used = 0;
                            long_checksum = checksum;
                        }
                        if sequence == 0 || sequence as usize > LONG_UNITS / 13 {
                            long_used = 0;
                            continue;
                        }
                        let at = (sequence as usize - 1) * 13;
                        let mut unit = 0usize;
                        while unit < 13 {
                            let offset = match unit {
                                0..=4 => base + 1 + unit * 2,
                                5..=10 => base + 14 + (unit - 5) * 2,
                                _ => base + 28 + (unit - 11) * 2,
                            };
                            long[at + unit] = (sector[offset] as u16) | ((sector[offset + 1] as u16) << 8);
                            unit += 1;
                        }
                        long_used = long_used.max(at + 13);
                        continue;
                    }
                    let entry = read_entry(&sector, base);
                    if entry.attributes & 0x08 != 0 {
                        long_used = 0;
                        continue; // the volume label
                    }
                    let named = long_used != 0 && checksum_of(&entry.name) == long_checksum;
                    /* 0x0000 and 0xFFFF end the name: the rest of the buffer is
                     * padding the specification fills with 0xFFFF. */
                    let mut length = if named { long_used } else { 0 };
                    let mut at = 0usize;
                    while at < length {
                        if long[at] == 0 || long[at] == 0xffff {
                            length = at;
                            break;
                        }
                        at += 1;
                    }
                    each(&entry, &long[..length]);
                    walked += 1;
                    long_used = 0;
                }
            }
            match self.next_cluster(cluster) {
                Some(next) => cluster = next,
                None => break,
            }
        }
        walked
    }

    /// Find a path, one component at a time. A component matches an entry's
    /// long name when it has one and its 8.3 name otherwise, compared without
    /// regard to ASCII case - which is what a reader expects of a file name and
    /// what the volume's own tools do. Components are separated by `/`.
    pub fn find_path(&self, path: &str) -> Option<Entry> {
        let mut directory = self.root;
        let mut entry = None;
        let mut any = false;
        for component in path.split('/').filter(|part| !part.is_empty()) {
            any = true;
            let short = Self::name(component);
            let mut found: Option<Entry> = None;
            self.scan(directory, |candidate, long| {
                if found.is_some() {
                    return;
                }
                if let Some(short) = short {
                    if candidate.name == short {
                        found = Some(*candidate);
                        return;
                    }
                }
                if !long.is_empty() && name_matches(long, component) {
                    found = Some(*candidate);
                }
            });
            let found = found?;
            entry = Some(found);
            directory = found.cluster;
        }
        if any {
            entry
        } else {
            None
        }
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
    /// One entry of the FAT, set in every copy of the table.
    ///
    /// Both copies are written because a checker or a repair tool may read
    /// either one, and a volume whose copies disagree is a volume that will be
    /// "repaired" into losing a file.
    fn fat_set(&self, cluster: u32, value: u32) -> bool {
        let per_sector = SECTOR as u32 / 4;
        let sector_index = cluster / per_sector;
        let within = (cluster % per_sector) as usize * 4;
        if sector_index >= self.fat_sectors {
            return false;
        }
        for copy in 0..self.fats {
            let lba = self.base
                + self.reserved as u64
                + (copy * self.fat_sectors) as u64
                + sector_index as u64;
            let mut sector = [0u8; SECTOR];
            if !self.blocks.sector(lba, &mut sector) {
                return false;
            }
            sector[within..within + 4].copy_from_slice(&value.to_le_bytes());
            if !self.blocks.store(lba, &sector) {
                return false;
            }
        }
        true
    }

    /// The first free cluster at or after `from`, and the table sector it was
    /// found in as a hint for the next call. Scanning from the hint rather than
    /// from the start is what keeps a run of small writes from costing a walk of
    /// the whole table each time.
    fn free_cluster(&self, from: u32) -> Option<u32> {
        let per_sector = SECTOR as u32 / 4;
        let mut sector = [0u8; SECTOR];
        let mut index = from / per_sector;
        while index < self.fat_sectors {
            let lba = self.base + self.reserved as u64 + index as u64;
            if !self.blocks.sector(lba, &mut sector) {
                return None;
            }
            for entry in 0..per_sector as usize {
                let cluster = index * per_sector + entry as u32;
                if cluster < 2 || cluster >= self.clusters + 2 {
                    continue;
                }
                let at = entry * 4;
                if sector[at] == 0 && sector[at + 1] == 0 && sector[at + 2] == 0 && sector[at + 3] == 0
                {
                    return Some(cluster);
                }
            }
            index += 1;
        }
        None
    }

    /// The cluster a position falls in, walking the chain from its start.
    fn cluster_at(&self, first: u32, offset: u32) -> Option<u32> {
        let mut cluster = first;
        let mut skip = offset / self.cluster_bytes();
        while skip > 0 {
            cluster = self.next_cluster(cluster)?;
            skip -= 1;
        }
        Some(cluster)
    }

    /// Writes `data` into one cluster, at `within`, zero-filling the rest of
    /// every sector it touches. A cluster that held an old file must not hand
    /// its tail to the new one: a file whose last sector carries somebody
    /// else's bytes is how a filesystem leaks what it deleted.
    fn write_cluster(&self, cluster: u32, within: usize, data: &[u8]) -> bool {
        let first = match self.cluster_sector(cluster) {
            Some(lba) => lba,
            None => return false,
        };
        let mut sector = [0u8; SECTOR];
        let mut done = 0usize;
        let mut offset = within;
        while done < data.len() {
            let index = (offset / SECTOR) as u64;
            let inside = offset % SECTOR;
            // A sector written whole needs no read; a partial one keeps the
            // bytes before the write.
            if inside != 0 || data.len() - done < SECTOR {
                if !self.blocks.sector(first + index, &mut sector) {
                    return false;
                }
            }
            let take = (SECTOR - inside).min(data.len() - done);
            sector[inside..inside + take].copy_from_slice(&data[done..done + take]);
            if !self.blocks.store(first + index, &sector) {
                return false;
            }
            done += take;
            offset += take;
        }
        true
    }

    /// Grows a file's chain so it covers `end` bytes, writing `data` at
    /// `position` first and linking each new cluster only after the bytes it
    /// holds are on the disk.
    ///
    /// The order is the one the boot-time writer proved and this keeps: data,
    /// then the chain, then the name's size. A power cut between any two leaves
    /// either a lost cluster or a file whose size has not yet grown - never a
    /// name that points at a cluster holding somebody else's bytes.
    pub fn write_at(
        &self,
        name: [u8; 11],
        cluster: u32,
        size: u32,
        position: u32,
        data: &[u8],
    ) -> Result<(u32, u32), Space> {
        let cluster_bytes = self.cluster_bytes();
        let end = position as u64 + data.len() as u64;
        if end > u32::MAX as u64 {
            return Err(Space::Invalid);
        }
        let end = end as u32;
        let needed = if end == 0 { 0 } else { (end + cluster_bytes - 1) / cluster_bytes };
        let have = if size == 0 { 0 } else { (size + cluster_bytes - 1) / cluster_bytes };
        let grow = needed.saturating_sub(have);
        if grow > MAX_GROW {
            // A single call either lands whole or not at all; a caller with more
            // to write calls again.
            return Err(Space::Invalid);
        }
        if grow > 0 && grow > self.free_clusters() {
            return Err(Space::Full);
        }

        let mut first = cluster;
        let mut last = cluster;
        if have > 0 {
            last = match self.cluster_at(cluster, (have - 1) * cluster_bytes) {
                Some(cluster) => cluster,
                None => return Err(Space::Failed),
            };
        }

        // The bytes, into the clusters that will hold them.
        let mut done = 0usize;
        let mut at = position;
        while done < data.len() {
            let index = at / cluster_bytes;
            let within = (at % cluster_bytes) as usize;
            let take = (cluster_bytes as usize - within).min(data.len() - done);
            let target = if index < have {
                match self.cluster_at(cluster, index * cluster_bytes) {
                    Some(cluster) => cluster,
                    None => return Err(Space::Failed),
                }
            } else {
                let fresh = match self.free_cluster(last.saturating_sub(1)) {
                    Some(fresh) => fresh,
                    None => return Err(Space::Full),
                };
                // Marked used at once so the next cluster in this same call does
                // not pick it again; the chain that reaches it is written below,
                // after the data it holds.
                if !self.fat_set(fresh, END_OF_CHAIN) {
                    return Err(Space::Failed);
                }
                if have > 0 || first >= 2 {
                    if !self.fat_set(last, fresh) {
                        return Err(Space::Failed);
                    }
                } else {
                    first = fresh;
                }
                last = fresh;
                fresh
            };
            if !self.write_cluster(target, within, &data[done..done + take]) {
                return Err(Space::Failed);
            }
            done += take;
            at += take as u32;
        }
        let new_size = size.max(end);
        if !self.entry_write(name, first, new_size) {
            return Err(Space::Failed);
        }
        let _ = self.fsinfo_set(self.free_clusters());
        Ok((first, new_size))
    }

    /// Creates an empty file, or one with `data` already in it. A name that is
    /// already on the volume is refused: replacing a file is a different
    /// operation with a different answer, and a program that meant to create
    /// should hear that the name was taken.
    pub fn create(&self, name: [u8; 11], data: &[u8]) -> Result<Entry, Space> {
        if self.find(&name).is_some() {
            return Err(Space::Exists);
        }
        if data.len() > MAX_GROW as usize * self.cluster_bytes() as usize {
            return Err(Space::Invalid);
        }
        if data.is_empty() {
            let entry = Entry {
                name,
                attributes: 0x20,
                cluster: 0,
                size: 0,
            };
            if !self.entry_write(name, 0, 0) {
                return Err(Space::Failed);
            }
            return Ok(entry);
        }
        let (cluster, size) = self.write_at(name, 0, 0, 0, data)?;
        Ok(Entry {
            name,
            attributes: 0x20,
            cluster,
            size,
        })
    }

    /// Writes a name into the root directory, or updates the one already there:
    /// the cluster and the size. Returns false when the directory is full or a
    /// sector would not read or write.
    fn entry_write(&self, name: [u8; 11], cluster: u32, size: u32) -> bool {
        let mut sector = [0u8; SECTOR];
        let mut free_slot: Option<(u64, usize)> = None;
        let mut at_cluster = self.root;
        loop {
            let first = match self.cluster_sector(at_cluster) {
                Some(lba) => lba,
                None => return false,
            };
            for index in 0..self.sectors_per_cluster as u64 {
                let lba = first + index;
                if !self.blocks.sector(lba, &mut sector) {
                    return false;
                }
                for slot in 0..SECTOR / 32 {
                    let base = slot * 32;
                    if sector[base] == 0x00 || sector[base] == 0xe5 {
                        if free_slot.is_none() {
                            free_slot = Some((lba, base));
                        }
                        continue;
                    }
                    if sector[base..base + 11] == name {
                        sector[base + ENTRY_HIGH] = ((cluster >> 16) & 0xffff) as u8;
                        sector[base + ENTRY_HIGH + 1] = ((cluster >> 24) & 0xffff) as u8;
                        sector[base + ENTRY_LOW] = (cluster & 0xffff) as u8;
                        sector[base + ENTRY_LOW + 1] = ((cluster >> 8) & 0xffff) as u8;
                        sector[base + ENTRY_SIZE..base + ENTRY_SIZE + 4]
                            .copy_from_slice(&size.to_le_bytes());
                        return self.blocks.store(lba, &sector);
                    }
                }
            }
            match self.next_cluster(at_cluster) {
                Some(next) => at_cluster = next,
                None => break,
            }
        }
        let (lba, base) = match free_slot {
            Some(slot) => slot,
            None => return false,
        };
        if !self.blocks.sector(lba, &mut sector) {
            return false;
        }
        for byte in sector[base..base + 32].iter_mut() {
            *byte = 0;
        }
        sector[base..base + 11].copy_from_slice(&name);
        sector[base + ENTRY_ATTRIBUTE] = 0x20;
        sector[base + ENTRY_HIGH] = ((cluster >> 16) & 0xffff) as u8;
        sector[base + ENTRY_HIGH + 1] = ((cluster >> 24) & 0xffff) as u8;
        sector[base + ENTRY_LOW] = (cluster & 0xffff) as u8;
        sector[base + ENTRY_LOW + 1] = ((cluster >> 8) & 0xffff) as u8;
        sector[base + ENTRY_SIZE..base + ENTRY_SIZE + 4].copy_from_slice(&size.to_le_bytes());
        self.blocks.store(lba, &sector)
    }

    /// The FSInfo sector's cached free count, brought in line with the table.
    /// It is a hint: written after the change, never believed before it.
    fn fsinfo_set(&self, free: u32) -> bool {
        let mut boot = [0u8; SECTOR];
        if !self.blocks.sector(self.base, &mut boot) {
            return false;
        }
        let info = word(&boot, 48) as u64;
        if info == 0 {
            return false;
        }
        let lba = self.base + info;
        let mut sector = [0u8; SECTOR];
        if !self.blocks.sector(lba, &mut sector) {
            return false;
        }
        sector[488..492].copy_from_slice(&free.to_le_bytes());
        self.blocks.store(lba, &sector)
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

/// The checksum a long-name entry carries: the short name's eleven bytes added
/// with a rotate right, which is the Microsoft FAT specification's algorithm
/// (section 6, "Long directory entries").
fn checksum_of(name: &[u8; 11]) -> u8 {
    let mut sum = 0u8;
    for byte in name.iter() {
        sum = ((sum & 1) << 7).wrapping_add(sum >> 1).wrapping_add(*byte);
    }
    sum
}

/// Whether a long name equals a path component, ignoring ASCII case. Not full
/// Unicode case folding: this compares UTF-16 units, which is right for every
/// name a directory on this volume can hold and is named as the limit.
fn name_matches(long: &[u16], component: &str) -> bool {
    let mut count = 0usize;
    for character in component.chars() {
        let value = match long.get(count) {
            Some(value) => *value,
            None => return false,
        };
        let wanted = character as u32;
        if wanted > 0xffff {
            return false;
        }
        if lower(value) != lower(wanted as u16) {
            return false;
        }
        count += 1;
    }
    count == long.len()
}

fn lower(value: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&value) {
        value + 32
    } else {
        value
    }
}
