//! The memory the kernel owns.
//!
//! The frame allocator is built once, from the memory map the bootloader hands
//! over, and lives for the rest of the boot. It is the one allocator in the
//! system: everything that needs a page asks here.
//!
//! The kernel image, the framebuffer and the bootloader's own tables are in the
//! map as reserved regions, so nothing here has to know where they are.

use memory::frame::{Frame, FrameAllocator, FrameStats, MemoryRegion, RegionKind};
use memory::paging::PageTable;

use crate::boot::Handover;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The allocator. Single core, one boot: there is nothing to synchronise it
/// with yet, and a lock around something only one thread can reach would be a
/// claim nobody checked.
static mut FRAMES: FrameAllocator = FrameAllocator::empty();

/// Builds the allocator from the memory map. Returns what it found.
pub fn init(handover: &Handover) -> Result<FrameStats, &'static str> {
    // SAFETY: set once, before anything else in the kernel asks for a mapping.
    unsafe { DIRECT_MAP = handover.direct_map_base as usize };
    let mut regions = [MemoryRegion::reserved(0, 0); 64];
    let mut count = 0;
    for entry in handover.memory_map.iter() {
        // SAFETY: the bootloader wrote `entry_count` entries and they live for
        // as long as the kernel does.
        let entry = unsafe { &**entry };
        if count == regions.len() {
            return Err("memory: the map has more regions than the kernel has room for");
        }
        regions[count] = MemoryRegion {
            base: entry.base as usize,
            len: entry.length as usize,
            kind: if entry.kind == 0 {
                RegionKind::Usable
            } else {
                RegionKind::Reserved
            },
        };
        count += 1;
    }

    // The memory crate's layout assumes the direct map starts where Limine
    // puts it. Assert it rather than assume it: a mismatch would mean every
    // physical address the allocator writes a link into lands somewhere else.
    if handover.direct_map_base as usize != memory::layout::DIRECT_MAP_BASE {
        return Err("memory: the bootloader's direct map is not where the kernel expects it");
    }

    // SAFETY: every usable region is real RAM, and the direct map reaches all
    // of it at `direct_map_base`, which the boot path asserted.
    unsafe {
        FRAMES
            .init(&regions[..count], handover.direct_map_base as usize)
            .map_err(|_| "memory: the map claims the same page twice")?;
        Ok(FRAMES.stats())
    }
}

/// The allocator, for anything that needs a page.
///
/// # Safety
/// The caller must not hold a reference to a frame it has not allocated.
pub unsafe fn allocator() -> &'static mut FrameAllocator {
    // SAFETY: single core, and every caller goes through this function.
    unsafe { &mut *::core::ptr::addr_of_mut!(FRAMES) }
}

/// What the allocator holds right now.
pub fn stats() -> FrameStats {
    // SAFETY: reading counters cannot race on a single core.
    unsafe { (*::core::ptr::addr_of!(FRAMES)).stats() }
}

/// The real TLB hook: the kernel's own tables, on the real CPU.
pub struct X86Tlb;

impl memory::arch::Tlb for X86Tlb {
    fn flush_page(&mut self, virt: usize) {
        // SAFETY: `invlpg` only forgets a cached translation.
        unsafe {
            ::core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags))
        }
    }

    fn flush_all(&mut self) {
        // SAFETY: reloading CR3 flushes every non-global translation.
        unsafe {
            let mut cr3: u64;
            ::core::arch::asm!("mov {}, cr3", out(reg) cr3);
            ::core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags));
        }
    }
}

/// The root table the CPU is using right now.
pub fn current_root_address() -> usize {
    current_root().addr()
}

fn current_root() -> Frame {
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    Frame::from_addr((cr3 & !0xFFF) as usize)
}

/// Walks the live tables and reports what three known addresses translate to.
///
/// This is the memory crate's walker against the tables Limine built, before
/// the kernel takes them over: if these agree with what the addresses are, the
/// walker and the hardware agree, and the takeover is worth attempting.
pub fn walk_check(handover: &Handover) -> bool {
    let offset = handover.direct_map_base as usize;
    let root = current_root().addr();
    // SAFETY: the root is the table the CPU is running on, and the direct map
    // reaches every table in it.
    let table = unsafe { PageTable::with_tlb(current_root(), offset, X86Tlb) };

    let mut ok = true;
    for (name, virt) in targets(handover) {
        let entry = table.describe(virt).map(|(phys, size, _)| (phys, size));
        if entry.is_none() {
            ok = false;
        }
        print_entry(name, entry, leaf_flags(offset, root, virt));
    }
    if ok {
        crate::boot::debug_print("tables: every address the kernel uses is mapped\n");
    } else {
        crate::boot::debug_print("tables: an address the kernel uses is NOT mapped\n");
    }
    ok
}

/// The root the machine was running on before the kernel switched. Kept so a
/// switch can be undone. Single core, one boot: nothing races this.
static mut OLD_ROOT: usize = 0;

/// Prints one label, one 64-bit address and one tail to the debug console.
pub fn print_line(label: &str, value: usize, tail: &str) {
    let mut line = [b' '; 96];
    let mut at = 0;
    for byte in label.as_bytes() {
        line[at] = *byte;
        at += 1;
    }
    let digits = b"0123456789ABCDEF";
    line[at] = b'0';
    line[at + 1] = b'X';
    at += 2;
    for index in 0..16 {
        line[at] = digits[((value as u64 >> ((15 - index) * 4)) & 0xF) as usize];
        at += 1;
    }
    for byte in tail.as_bytes() {
        line[at] = *byte;
        at += 1;
    }
    line[at] = b'\n';
    at += 1;
    crate::boot::debug_print(::core::str::from_utf8(&line[..at]).unwrap_or("?\n"));
}

/// Step 1 of the takeover: build an identical copy of the live root and run on
/// it. Nothing about translation changes, so if the machine survives, the
/// mechanism works: allocate a frame, fill it through the direct map, load CR3.
pub fn switch_to_copy(handover: &Handover) -> Result<usize, &'static str> {
    let offset = handover.direct_map_base as usize;
    let old = current_root().addr();
    let fresh = unsafe { allocator() }
        .alloc()
        .ok_or("switch: no free frame for a root table")?;
    let new = fresh.addr();
    // SAFETY: both tables are one 4 KiB frame and the direct map reaches both.
    unsafe {
        let source = (offset + old) as *const u64;
        let target = (offset + new) as *mut u64;
        for index in 0..512 {
            target.add(index).write(source.add(index).read());
        }
    }
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    let flags = cr3 & 0xFFF;
    unsafe { OLD_ROOT = old };
    let value = new as u64 | flags;
    // SAFETY: the new root holds the same 512 entries as the old one, so every
    // translation the CPU is using survives the load.
    unsafe { ::core::arch::asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
    print_line("switch: root ", old, " was live");
    print_line("switch: root ", new, " is live (identical copy)");
    Ok(old)
}

/// Puts the machine back on the root it started on, for a step that fails.
pub fn restore_root() {
    let old = unsafe { OLD_ROOT };
    if old == 0 {
        return;
    }
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    let value = old as u64 | (cr3 & 0xFFF);
    // SAFETY: the old root is the table the machine booted on.
    unsafe { ::core::arch::asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
    print_line("switch: back on root ", old, "");
}

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7;
const PHYS_MASK: u64 = 0x000F_FFFF_FFFF_F000;
const NX: u64 = 1 << 63;
const WRITE_THROUGH: u64 = 1 << 3;
const NO_CACHE: u64 = 1 << 4;
const USER: u64 = 1 << 2;

pub(crate) fn alloc_frame() -> Result<usize, &'static str> {
    unsafe { allocator() }
        .alloc()
        .map(|frame| frame.addr())
        .ok_or("memory: out of frames for the takeover")
}

fn zero_frame(frame: usize, offset: usize) {
    // SAFETY: the frame is 4 KiB, reachable through the direct map and not in
    // use by anything else.
    unsafe { ::core::ptr::write_bytes((offset + frame) as *mut u8, 0, 4096) };
}

fn slot(root: usize, offset: usize, index: usize) -> u64 {
    // SAFETY: every table is 4 KiB and the direct map reaches it.
    unsafe { ((offset + root) as *const u64).add(index).read() }
}

fn set_slot(root: usize, offset: usize, index: usize, value: u64) {
    // SAFETY: as above; the entry is ours to write.
    unsafe { ((offset + root) as *mut u64).add(index).write(value) };
}

/// The leaf entry that backs `virt`, as (flags, address bits).
///
/// This reads raw entries, so it works on the bootloader's tables and on ours,
/// and it reports the flags the bootloader set, which the takeover preserves.
fn live_leaf(offset: usize, root: usize, virt: usize) -> Option<(u64, u32)> {
    let mut table = root;
    for level in 0..3 {
        let index = (virt >> (12 + 9 * (3 - level))) & 511;
        let entry = slot(table, offset, index);
        if entry & PRESENT == 0 {
            return None;
        }
        if entry & HUGE != 0 {
            return Some((entry, 12 + 9 * (3 - level) as u32));
        }
        table = (entry & PHYS_MASK) as usize;
    }
    // The last level is indexed by bits 20:12, not by the low nine bits of the
    // address: a page-aligned address would otherwise always read entry zero.
    let entry = slot(table, offset, (virt >> 12) & 511);
    if entry & PRESENT == 0 {
        return None;
    }
    Some((entry, 12))
}

fn leaf_flags(offset: usize, root: usize, virt: usize) -> u64 {
    match live_leaf(offset, root, virt) {
        Some((entry, bits)) => (entry & ((1u64 << bits) - 1)) | (entry & NX),
        None => 0,
    }
}

fn print_entry(name: &str, entry: Option<(usize, memory::paging::PageSize)>, flags: u64) {
    let digits = b"0123456789ABCDEF";
    let mut line = [b' '; 128];
    let mut at = 0;
    for byte in name.as_bytes() {
        line[at] = *byte;
        at += 1;
    }
    for byte in b" -> " {
        line[at] = *byte;
        at += 1;
    }
    match entry {
        Some((phys, size)) => {
            line[at] = b'0';
            line[at + 1] = b'X';
            at += 2;
            for index in 0..16 {
                line[at] = digits[((phys as u64 >> ((15 - index) * 4)) & 0xF) as usize];
                at += 1;
            }
            line[at] = b' ';
            at += 1;
            let text = match size {
                memory::paging::PageSize::P4K => "4K",
                memory::paging::PageSize::P2M => "2M",
                memory::paging::PageSize::P1G => "1G",
            };
            for byte in text.as_bytes() {
                line[at] = *byte;
                at += 1;
            }
            for byte in b" flags 0X" {
                line[at] = *byte;
                at += 1;
            }
            for index in 0..16 {
                line[at] = digits[((flags >> ((15 - index) * 4)) & 0xF) as usize];
                at += 1;
            }
        }
        None => {
            for byte in b"UNMAPPED" {
                line[at] = *byte;
                at += 1;
            }
        }
    }
    line[at] = b'\n';
    at += 1;
    crate::boot::debug_print(::core::str::from_utf8(&line[..at]).unwrap_or("?\n"));
}

/// The three addresses the takeover has to get right.
fn targets(handover: &Handover) -> [(&'static str, usize); 6] {
    let stack: usize;
    // SAFETY: reading the stack pointer has no side effects.
    unsafe { ::core::arch::asm!("mov {}, rsp", out(reg) stack) };
    [
        ("framebuffer", handover.framebuffer.base_ptr() as usize),
        ("kernel", walk_check as *const () as usize),
        ("stack", stack),
        ("memory map", handover.memory_map[0] as usize),
        (
            "page tables",
            handover.direct_map_base as usize + current_root().addr(),
        ),
        ("direct map", handover.direct_map_base as usize),
    ]
}

/// Step 2 of the takeover: our own tables, with the kernel image, the direct
/// map and the framebuffer present.
///
/// The direct map is rebuilt as 2 MiB pages over every byte of RAM, the
/// framebuffer as one huge page, and both keep the cache attributes the
/// bootloader set on them. Everything else is carried over from the live root,
/// so the image, the stack and the boot data keep the 4 KiB mappings they run
/// on. The result is walked with our own code and printed before the machine
/// is allowed to run on it.
pub fn take_over(handover: &Handover) -> Result<(), &'static str> {
    let offset = handover.direct_map_base as usize;
    let framebuffer = handover.framebuffer.base_ptr() as usize;
    let old_root = current_root().addr();

    // The top of RAM, rounded up to a 2 MiB boundary: everything the allocator
    // hands out has to be reachable through the direct map.
    let mut top = 0usize;
    for entry in handover.memory_map.iter() {
        // SAFETY: the bootloader wrote the entries and they outlive the kernel.
        let entry = unsafe { &**entry };
        if entry.kind != 0 {
            continue;
        }
        let end = entry.base as usize + entry.length as usize;
        if end > top {
            top = end;
        }
    }
    top = (top + (1 << 21) - 1) & !((1 << 21) - 1);

    // 1. A fresh root, copied entry for entry: nothing the kernel is running on
    // disappears, and every 4 KiB mapping the image needs comes with it.
    let root = alloc_frame()?;
    zero_frame(root, offset);
    for index in 0..512 {
        set_slot(root, offset, index, slot(old_root, offset, index));
    }

    // 2. What the direct map has to cover: every byte of RAM, and the
    // framebuffer, which the bootloader also reaches through the direct map
    // (its pointer is a direct-map address, not the physical one).
    let (fb_entry, fb_bits) = live_leaf(offset, old_root, framebuffer)
        .ok_or("memory: the framebuffer is not mapped where the bootloader said")?;
    let frame_flags = (fb_entry & ((1u64 << fb_bits) - 1)) | (fb_entry & NX);
    let framebuffer_phys = (fb_entry & PHYS_MASK & !((1u64 << fb_bits) - 1)) as usize;
    // The bytes the framebuffer occupies, measured the way the hardware
    // measures it: the pitch a row, not the width times four. A row on a real
    // screen is often padded, and a map that stops at width * height * 4
    // leaves the bottom of a padded screen outside it - the last rows fault
    // and the desktop dies on the one machine it was written for.
    let framebuffer_end =
        framebuffer_phys + handover.framebuffer.stride() * handover.framebuffer.height;
    let direct_flags = leaf_flags(offset, old_root, offset + 0x10_0000);
    let direct_slot = (handover.direct_map_base as usize >> 39) & 511;

    // 3. The direct map, rebuilt as 2 MiB pages. RAM keeps the caching the
    // bootloader chose for it, and the framebuffer keeps its own flags too.
    // This kernel does not choose its framebuffer caching, it inherits it: the
    // page the bootloader left carries PWT and PAT and not PCD, which selects
    // write-through, not write-combining, and the MTRRs are not read here
    // either, so the effective type is only known once someone prints it. A
    // comment claiming write-combining would be a claim this code cannot make.
    let mut pdpt = alloc_frame()?;
    zero_frame(pdpt, offset);
    let mut chunk = 0usize;
    while chunk < 512 {
        let base = chunk << 30;
        let chunk_end = base + (1 << 30);
        let ram_here = base < top;
        let frame_here = base < framebuffer_end && chunk_end > framebuffer_phys;
        if !ram_here && !frame_here {
            chunk += 1;
            continue;
        }
        let pd = alloc_frame()?;
        zero_frame(pd, offset);
        set_slot(pdpt, offset, chunk, pd as u64 | PRESENT | WRITABLE);
        for index in 0..512 {
            let phys = base + (index << 21);
            if phys < top {
                set_slot(pd, offset, index, phys as u64 | direct_flags | HUGE);
            } else if phys >= framebuffer_phys && phys < framebuffer_end {
                set_slot(pd, offset, index, phys as u64 | frame_flags | HUGE);
            }
        }
        chunk += 1;
    }
    set_slot(root, offset, direct_slot, pdpt as u64 | PRESENT | WRITABLE);
    print_line("takeover: direct map frames ", (top >> 21) as usize, " of 2 MiB");
    print_line("takeover: framebuffer at ", framebuffer_phys, " through the direct map");
    print_line("takeover: framebuffer flags ", frame_flags as usize, "");

    // 4. Walk the tables we built, with our own code, before running on them.
    // SAFETY: the root is ours and the direct map reaches every table in it.
    let table = unsafe { PageTable::with_tlb(Frame::from_addr(root), offset, X86Tlb) };
    for (name, virt) in targets(handover) {
        print_entry(name, table.describe(virt).map(|(phys, size, _)| (phys, size)), leaf_flags(offset, root, virt));
    }
    match table.describe(framebuffer) {
        Some((phys, _, _)) if phys == framebuffer_phys => {}
        _ => return Err("memory: our tables do not put the framebuffer where it belongs"),
    }
    if table.describe(offset).is_none() {
        return Err("memory: our tables do not describe the direct map");
    }
    print_line("switch: our root ", root, " is built");

    // 5. Only now load it. The old root stays reachable in OLD_ROOT.
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    unsafe { OLD_ROOT = old_root };
    let value = root as u64 | (cr3 & 0xFFF);
    // SAFETY: the tables were built and walked; every address the kernel is
    // using is present in them.
    unsafe { ::core::arch::asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags)) };
    print_line("switch: root ", root, " is live");
    Ok(())
}

/// Where device registers get mapped: a part of the address space nothing else
/// uses, one 2 MiB window per device so no huge page has to be split.
const MMIO_BASE: usize = 0xFFFF_9000_0000_0000;

/// The direct map's base, kept from `init` so a mapping can be made later.
static mut DIRECT_MAP: usize = 0;

/// The next window `map_mmio` will hand out.
static mut MMIO_WINDOWS: usize = 0;

/// Maps `pages` of device registers and returns the address they appear at.
///
/// Device memory is not RAM: it is not in the direct map, it must not be
/// cached, and it must not be executed. The pages are mapped present, writable,
/// cache-disabled and no-execute.
pub fn map_mmio(physical: usize, pages: usize) -> Result<usize, &'static str> {
    let offset = unsafe { DIRECT_MAP };
    if offset == 0 {
        return Err("memory: the direct map is not set up");
    }
    if pages == 0 || pages > 512 {
        return Err("memory: a device window is between one and 512 pages");
    }
    let window = unsafe { MMIO_WINDOWS };
    unsafe { MMIO_WINDOWS = window + 1 };
    let virt = MMIO_BASE + window * (1 << 21);
    let root = current_root().addr();
    let pdpt = ensure_table(root, (virt >> 39) & 511, offset)?;
    let pd = ensure_table(pdpt, (virt >> 30) & 511, offset)?;
    let pt = ensure_table(pd, (virt >> 21) & 511, offset)?;
    for page in 0..pages {
        let entry = (physical + page * 4096) as u64 | PRESENT | WRITABLE | NO_CACHE | WRITE_THROUGH | NX;
        set_slot(pt, offset, ((virt >> 12) + page) & 511, entry);
    }
    // SAFETY: the new window was not in use, so flushing everything is safe and
    // simpler than tracking which translation to drop.
    unsafe {
        let mut cr3: u64;
        ::core::arch::asm!("mov {}, cr3", out(reg) cr3);
        ::core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags));
    }
    Ok(virt)
}

/// The next level's table, allocated and zeroed if it is not there yet.
fn ensure_table(parent: usize, index: usize, offset: usize) -> Result<usize, &'static str> {
    let entry = slot(parent, offset, index);
    if entry & PRESENT != 0 {
        if entry & HUGE != 0 {
            return Err("memory: a huge page is in the way of a device mapping");
        }
        return Ok((entry & PHYS_MASK) as usize);
    }
    let frame = alloc_frame()?;
    zero_frame(frame, offset);
    set_slot(parent, offset, index, frame as u64 | PRESENT | WRITABLE);
    Ok(frame)
}

/// A user page: reachable from ring 3. `USER` has to be set on every level, or
/// the page is mapped and nobody can touch it.
pub fn map_user_page(
    virt: usize,
    physical: usize,
    writable: bool,
    executable: bool,
) -> Result<(), &'static str> {
    map_user_page_quiet(virt, physical, writable, executable)?;
    flush_translations();
    Ok(())
}

/// A user page that is device memory: reachable from ring 3, writable, and
/// marked the way the framebuffer is marked in the kernel's own tables.
///
/// The flags are the point. A framebuffer mapped write-back would be correct
/// and slow, and the display would read whatever the cache had not written
/// yet; `map_user_page` cannot express this because it says nothing about
/// cache behaviour, which is why this exists.
pub fn map_user_device_page(virt: usize, physical: usize) -> Result<(), &'static str> {
    let offset = unsafe { DIRECT_MAP };
    if offset == 0 {
        return Err("memory: the direct map is not set up");
    }
    let root = current_root().addr();
    let pdpt = ensure_table_user(root, (virt >> 39) & 511, offset)?;
    let pd = ensure_table_user(pdpt, (virt >> 30) & 511, offset)?;
    let pt = ensure_table_user(pd, (virt >> 21) & 511, offset)?;
    let flags = PRESENT | USER | WRITABLE | NO_CACHE | WRITE_THROUGH | NX;
    set_slot(pt, offset, (virt >> 12) & 511, physical as u64 | flags);
    Ok(())
}

/// Drops every cached translation. One call after a batch of mappings instead
/// of one per page: a space of a thousand pages was a thousand CR3 reloads,
/// and on this machine that was most of the time it took to start a program.
pub fn flush_translations() {
    // SAFETY: reloading CR3 with its own value changes no mapping; it only
    // invalidates the cached translations, which is the point.
    unsafe {
        let mut cr3: u64;
        ::core::arch::asm!("mov {}, cr3", out(reg) cr3);
        ::core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack, preserves_flags));
    }
}

/// The one range a user page may live in: a top-level entry the kernel leaves
/// empty, so a space's own tables can never be a kernel table. Everything about
/// separate spaces depends on this staying true, so it is checked here rather
/// than trusted in a comment - a user mapping that silently replaced a kernel
/// one would be a bug that looks like anything.
/// The lower half: every top-level entry the kernel leaves empty is in it, and
/// every entry the kernel uses is above it (text, the direct map and the heap
/// all live at 0xFFFF_...). A user page outside this half would land in a table
/// the kernel is using, which is the one thing that must never happen.
pub const USER_REGION: (usize, usize) = (0x1000, 0x0000_8000_0000_0000);

fn in_user_region(virt: usize) -> bool {
    virt >= USER_REGION.0 && virt < USER_REGION.1
}

/// A user page mapped without dropping the translations afterwards. The caller
/// must call `flush_translations` once before anything uses the new mappings.

/// A region a program may be given without its frames: mapped on the fault that
/// first touches each page.
///
/// An arena is eight thousand pages and a program touches a fraction of it. The
/// loader used to map all of them before the program ran its first instruction,
/// which cost about two hundred seconds under an emulator and real time on a
/// machine with a slow memory path. The region is recorded here, the loader maps
/// nothing, and the first write to a page allocates its frame.
static LAZY_BASE: AtomicUsize = AtomicUsize::new(0);
static LAZY_PAGES: AtomicUsize = AtomicUsize::new(0);
/// How many pages the demand path has mapped, which is the number that says
/// whether the laziness was worth it.
static DEMANDED: AtomicUsize = AtomicUsize::new(0);

/// Names a region whose pages are mapped when they are first touched. Zero pages
/// clears it, which is what a program's exit should do.
pub fn set_lazy_region(base: usize, pages: usize) {
    LAZY_BASE.store(base, Ordering::Relaxed);
    LAZY_PAGES.store(pages, Ordering::Relaxed);
}

pub fn clear_lazy_region() {
    set_lazy_region(0, 0);
}

pub fn demanded_pages() -> usize {
    DEMANDED.load(Ordering::Relaxed)
}

/// Maps the page a fault was taken on, if it is inside the lazy region.
///
/// `Some(frame)` means the page is mapped and the faulting instruction can run
/// again; `None` means this fault is not the region's business and the caller
/// must handle it the way it always did.
pub fn demand_page(virt: usize) -> Option<usize> {
    let base = LAZY_BASE.load(Ordering::Relaxed);
    let pages = LAZY_PAGES.load(Ordering::Relaxed);
    if pages == 0 || virt < base || virt >= base + pages * 4096 {
        return None;
    }
    let page = virt & !0xfff;
    let frame = user_frame().ok()?;
    match map_user_page_quiet(page, frame, true, false) {
        Ok(()) => {
            let so_far = DEMANDED.fetch_add(1, Ordering::Relaxed) + 1;
            if so_far % 256 == 0 {
                print_line("demand: pages mapped so far ", so_far, "");
            }
            Some(frame)
        }
        Err(error) => {
            print_line("demand: refused a page at ", page, "");
            print_line("demand: the reason is ", error.len(), "");
            None
        }
    }
}

pub fn map_user_page_quiet(
    virt: usize,
    physical: usize,
    writable: bool,
    executable: bool,
) -> Result<(), &'static str> {
    map_user_page_in(current_root().addr(), virt, physical, writable, executable)
}

/// The same, into a root named rather than assumed: how a process is built
/// before it ever runs. `root` must be a space's own root - the kernel's
/// entries are shared, so a page mapped here is in that space and no other.
pub fn map_user_page_in(
    root: usize,
    virt: usize,
    physical: usize,
    writable: bool,
    executable: bool,
) -> Result<(), &'static str> {
    let offset = unsafe { DIRECT_MAP };
    if offset == 0 {
        return Err("memory: the direct map is not set up");
    }
    if !in_user_region(virt) {
        print_line("memory: refused a user page outside the user region at ", virt, "");
        return Err("memory: a user page outside the user region");
    }
    let pdpt = ensure_table_user(root, (virt >> 39) & 511, offset)?;
    let pd = ensure_table_user(pdpt, (virt >> 30) & 511, offset)?;
    let pt = ensure_table_user(pd, (virt >> 21) & 511, offset)?;
    let mut flags = PRESENT | USER;
    if writable {
        flags |= WRITABLE;
    }
    if !executable {
        flags |= NX;
    }
    set_slot(pt, offset, (virt >> 12) & 511, physical as u64 | flags);
    Ok(())
}

/// A table level user pages can pass through: present, writable, ring 3.
fn ensure_table_user(parent: usize, index: usize, offset: usize) -> Result<usize, &'static str> {
    let entry = slot(parent, offset, index);
    if entry & PRESENT != 0 {
        if entry & HUGE != 0 {
            return Err("memory: a huge page is in the way of a user mapping");
        }
        if entry & USER == 0 {
            set_slot(parent, offset, index, entry | USER);
        }
        return Ok((entry & PHYS_MASK) as usize);
    }
    let frame = alloc_frame()?;
    zero_frame(frame, offset);
    set_slot(parent, offset, index, frame as u64 | PRESENT | WRITABLE | USER);
    Ok(frame)
}

/// The address a physical frame has through the kernel's direct map: how the
/// kernel reads or writes a frame that is not mapped anywhere yet.
pub fn direct(physical: usize) -> *mut u8 {
    // SAFETY: the direct map is set up before anything calls this.
    let offset = unsafe { DIRECT_MAP };
    (offset + physical) as *mut u8
}

/// A run of physically consecutive frames, for something that will be read or
/// written in a line - a surface, a buffer. Zeroed.
pub fn user_frames_contiguous(count: usize) -> Result<usize, &'static str> {
    let frames = unsafe { allocator() };
    let first = frames.alloc_run(count).ok_or("memory: no consecutive run of frames")?;
    let offset = unsafe { DIRECT_MAP };
    for index in 0..count {
        zero_frame(first.addr() + index * 4096, offset);
    }
    Ok(first.addr())
}

/// A fresh frame for a user page, zeroed.
pub fn user_frame() -> Result<usize, &'static str> {
    let frame = alloc_frame()?;
    let offset = unsafe { DIRECT_MAP };
    zero_frame(frame, offset);
    Ok(frame)
}

/// Writes back and invalidates the cache lines covering a range, so a device
/// and the CPU agree about what is in memory.
///
/// This is the rule for every buffer a device reads or writes: the CPU's cache
/// is not the device's memory. Drivers write a structure through the direct
/// map, flush it, and only then tell the controller to look; and they read what
/// a device wrote through a window mapped with the cache off.
pub fn flush_lines(physical: usize, length: usize) {
    let base = direct(physical) as usize;
    let mut at = base;
    while at < base + length {
        // SAFETY: clflush only writes back and invalidates one line of a frame
        // the kernel owns.
        unsafe { ::core::arch::asm!("clflush [{}]", in(reg) at, options(nostack)) };
        at += 64;
    }
    // SAFETY: a fence is not privileged and orders the flushes.
    unsafe { ::core::arch::asm!("mfence", options(nostack)) };
}

/// Copies bytes into a frame through the direct map: how the kernel fills a
/// page before it is mapped anywhere.
pub fn fill_frame(frame: usize, bytes: &[u8]) {
    let offset = unsafe { DIRECT_MAP };
    // SAFETY: the frame belongs to the kernel and the direct map reaches it.
    unsafe {
        ::core::ptr::copy_nonoverlapping(bytes.as_ptr(), (offset + frame) as *mut u8, bytes.len())
    };
}

/// One word from a physical frame, through the direct map: how the kernel
/// reads something a program left behind without sharing a mapping with it.
pub fn read_word(physical: usize) -> u64 {
    // SAFETY: the direct map reaches every frame the allocator handed out.
    unsafe { ::core::ptr::read_volatile(direct(physical) as *const u64) }
}

/// Reads bytes back out of a frame, for a result the kernel wants to inspect.
pub fn read_frame(frame: usize, at: usize, len: usize) -> &'static [u8] {
    let offset = unsafe { DIRECT_MAP };
    // SAFETY: as above; the frame is the kernel's own and outlives the slice.
    unsafe { ::core::slice::from_raw_parts((offset + frame + at) as *const u8, len) }
}

/// Builds a root for a second address space that maps exactly one page - `virt`,
/// backed by whatever the live tables put there - and nothing else.
///
/// A space is defined as much by what it does not name as by what it does, so
/// the table is built empty and one entry is written into it. Everything else
/// in it is absent, which is what a process that was granted nothing gets.
pub fn build_second_space(virt: usize) -> Result<usize, &'static str> {
    let offset = unsafe { DIRECT_MAP };
    let (present, _, phys) = probe(virt);
    if !present {
        return Err("space: the address to map is not mapped in the live tables");
    }
    let frames = unsafe { allocator() };
    let root = frames.alloc().ok_or("space: no frame for a root")?.addr();
    let pdpt = frames.alloc().ok_or("space: no frame for a pdpt")?.addr();
    let pd = frames.alloc().ok_or("space: no frame for a pd")?.addr();
    let pt = frames.alloc().ok_or("space: no frame for a page table")?.addr();
    for frame in [root, pdpt, pd, pt] {
        zero_frame(frame, offset);
    }
    let link = PRESENT | WRITABLE;
    // Every frame here was just allocated by this function and the direct map
    // reaches it, which is what both helpers assume.
    set_slot(root, offset, (virt >> 39) & 511, pdpt as u64 | link);
    set_slot(pdpt, offset, (virt >> 30) & 511, pd as u64 | link);
    set_slot(pd, offset, (virt >> 21) & 511, pt as u64 | link);
    set_slot(pt, offset, (virt >> 12) & 511, phys as u64 | link | USER);
    Ok(root)
}

/// A fresh root that carries the kernel's own entries and nothing else: the
/// starting point for a process's space, before the process's own pages are
/// mapped into it. Mappings added afterwards go into tables this root owns,
/// because an entry the kernel never had is absent here too.
pub fn build_kernel_space() -> Result<usize, &'static str> {
    let offset = unsafe { DIRECT_MAP };
    let live = current_root().addr();
    let frames = unsafe { allocator() };
    let root = frames.alloc().ok_or("space: no frame for a root")?.addr();
    zero_frame(root, offset);
    // SAFETY: both roots are one frame and the direct map reaches both.
    unsafe {
        let source = (offset + live) as *const u64;
        let target = (offset + root) as *mut u64;
        for index in 0..512 {
            target.add(index).write(source.add(index).read());
        }
    }
    Ok(root)
}

/// Builds a second root the way a process's space is built: the kernel's own
/// entries, copied, plus one page of the process's own at a user address the
/// kernel does not map. Returns the root and the address.
///
/// The copy is the part that makes it safe to run on: a space that did not
/// carry the kernel's mappings would fault the moment the machine switched to
/// it, because the code doing the switching would not be in it.
pub fn build_second_space_with_page() -> Result<(usize, usize), &'static str> {
    let offset = unsafe { DIRECT_MAP };
    let live = current_root().addr();
    let frames = unsafe { allocator() };
    let root = frames.alloc().ok_or("space: no frame for a root")?.addr();
    zero_frame(root, offset);
    // The kernel's entries, so the machine can keep running on it.
    // SAFETY: both roots are one frame and the direct map reaches both.
    unsafe {
        let source = (offset + live) as *const u64;
        let target = (offset + root) as *mut u64;
        for index in 0..512 {
            target.add(index).write(source.add(index).read());
        }
    }
    // A user address whose top-level entry the kernel leaves empty, so adding
    // one here cannot take away a mapping the kernel is using.
    let l4 = (1..256)
        .find(|index| slot(live, offset, *index) & PRESENT == 0)
        .ok_or("space: no free top-level entry")?;
    let virt = l4 << 39;
    let pdpt = frames.alloc().ok_or("space: no frame for a pdpt")?.addr();
    let pd = frames.alloc().ok_or("space: no frame for a pd")?.addr();
    let pt = frames.alloc().ok_or("space: no frame for a page table")?.addr();
    let page = frames.alloc().ok_or("space: no frame for a page")?.addr();
    for frame in [pdpt, pd, pt, page] {
        zero_frame(frame, offset);
    }
    let link = PRESENT | WRITABLE | USER;
    set_slot(root, offset, l4, pdpt as u64 | link);
    set_slot(pdpt, offset, (virt >> 30) & 511, pd as u64 | link);
    set_slot(pd, offset, (virt >> 21) & 511, pt as u64 | link);
    set_slot(pt, offset, (virt >> 12) & 511, page as u64 | link);
    Ok((root, virt))
}

/// Loads a root and nothing else: the scheduler's switch, which is not
/// entering a space for a moment but moving to a thread that lives in one.
pub fn load_root(root: usize) {
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    let value = root as u64 | (cr3 & 0xFFF);
    // SAFETY: every space carries the kernel's own entries, so the translations
    // this thread is using survive the load.
    unsafe {
        ::core::arch::asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags))
    };
}

/// Runs on `root` from here until `restore_root`.
pub fn switch_to_root(root: usize) {
    let mut cr3: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { ::core::arch::asm!("mov {}, cr3", out(reg) cr3) };
    let previous = current_root().addr();
    // SAFETY: written once here, read by `restore_root`.
    unsafe { OLD_ROOT = previous };
    let value = root as u64 | (cr3 & 0xFFF);
    // SAFETY: the root carries the kernel's own entries, so every translation
    // the machine is using survives the load.
    unsafe {
        ::core::arch::asm!("mov cr3, {}", in(reg) value, options(nostack, preserves_flags))
    };
}

/// What a given root says about one address: the physical page behind it, or
/// nothing. This walks the table it is handed, not the live one, which is how a
/// space can be checked before anything runs on it.
pub fn leaf_phys(root: usize, virt: usize) -> Option<usize> {
    let offset = unsafe { DIRECT_MAP };
    live_leaf(offset, root, virt)
        .map(|(entry, bits)| (entry & PHYS_MASK & !((1u64 << bits) - 1)) as usize)
}

/// What the live tables say about one address: present, reachable from ring 3,
/// and the physical address behind it. For diagnosing a mapping.
pub fn probe(virt: usize) -> (bool, bool, usize) {
    let offset = unsafe { DIRECT_MAP };
    let root = current_root().addr();
    match live_leaf(offset, root, virt) {
        Some((entry, bits)) => (
            entry & PRESENT != 0,
            entry & USER != 0,
            (entry & PHYS_MASK & !((1u64 << bits) - 1)) as usize,
        ),
        None => (false, false, 0),
    }
}
