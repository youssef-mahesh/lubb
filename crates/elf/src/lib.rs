//! Reading an ELF image.
//!
//! A loader takes bytes. It does not assemble a program by hand, and it does
//! not trust what it is given: every number in the file is checked against the
//! file's own length before anything is mapped, and a file that fails a check
//! is refused with a reason rather than mapped and faulted later.
//!
//! This module reads and validates. It maps nothing and knows nothing about
//! page tables; it hands back the entry point, the segments and the stack a
//! loader should give the program.

#![no_std]

/// The page size the loader maps in. Every segment address must be a multiple
/// of it: a segment that starts mid-page cannot be mapped without either
/// sharing a page with something else or copying it, and a loader that does
/// either silently is a loader whose refusal nobody sees.
pub const PAGE: u64 = 4096;

/// How many segments an image may have. A file with more is refused rather
/// than truncated: this is a fixed array so that reading needs no allocator.
pub const MAX_SEGMENTS: usize = 8;

/// Where a program's stack goes, and how big it is. Below the image and above
/// nothing else, so the two cannot meet by accident.
/// Half a megabyte. A program that paints a desktop needs more than the few
/// kilobytes a program that prints a line needs, and a stack that is too small
/// does not fail politely: it walks into the page below and the fault says a
/// null pointer.
/// A program that draws a desktop keeps its buffers, its glass, its windows and
/// its frame loop's own state on this stack. It was 512 KiB until the loop
/// arrived; the frame that draws needs four times that, and a stack that is too
/// small fails as a panic or a fault somewhere unrelated rather than as
/// anything that names the stack.
pub const STACK_SIZE: u64 = 4 * 1024 * 1024;
pub const STACK_TOP: u64 = 0x0000_7fff_ffff_f000;

/// Why an image was refused. Every variant is a thing a malformed file can do.
#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// Fewer bytes than an ELF header.
    TooShort,
    /// Not `\x7fELF`.
    BadMagic,
    /// Not a 64-bit file.
    Not64Bit,
    /// Not little-endian.
    NotLittleEndian,
    /// Not an executable: a relocatable object or a shared library cannot be
    /// entered at an address.
    NotExecutable,
    /// The header's own size fields disagree with the format.
    BadHeaderSize,
    /// No `PT_LOAD` segment: nothing to run.
    NoSegments,
    /// More than `MAX_SEGMENTS` loadable segments.
    TooManySegments,
    /// A program header runs off the end of the file.
    TruncatedHeaders,
    /// `filesz > memsz`, or an address that is not page-aligned.
    BadSegment,
    /// The segment's bytes run off the end of the file.
    SegmentOutOfFile,
    /// No executable segment at all.
    NoText,
    /// The entry point is not inside an executable segment.
    BadEntry,
    /// The image and its stack overlap, or the stack is not where we put it.
    BadStack,
}

impl Fault {
    /// A number for a log line. Stable enough to read off the serial port:
    /// the variants keep their order, so a code in a log can be looked up in
    /// this enum without a decoder.
    pub fn code(self) -> u16 {
        self as u16
    }
}

/// One loadable piece of the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// Where the bytes are in the file.
    pub offset: u64,
    /// How many bytes of file content.
    pub filesz: u64,
    /// Where they go in the program's address space.
    pub vaddr: u64,
    /// How many bytes the mapping is, the tail being zero-filled.
    pub memsz: u64,
    pub executable: bool,
    pub writable: bool,
}

impl Segment {
    /// Where the file bytes for this segment are.
    pub fn bytes<'a>(&self, image: &'a [u8]) -> &'a [u8] {
        &image[self.offset as usize..(self.offset + self.filesz) as usize]
    }
}

/// A validated image: what a loader needs and nothing else.
pub struct Image {
    pub entry: u64,
    pub segments: [Segment; MAX_SEGMENTS],
    pub count: usize,
    /// Where the stack top should be.
    pub stack_top: u64,
    /// The lowest address the image wants, rounded down to a page.
    pub base: u64,
    /// One past the highest address the image wants, rounded up.
    pub end: u64,
}

impl Image {
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.count]
    }

    /// Total mapped size, in pages.
    pub fn pages(&self) -> u64 {
        (self.end - self.base) / PAGE
    }
}

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(w)
}

/// Read and check an image. On success the caller has an entry point, a set of
/// page-aligned segments that all lie inside the file, and a stack that does
/// not overlap any of them.
pub fn read(image: &[u8]) -> Result<Image, Fault> {
    // The header: 64 bytes, of which we check every field that changes meaning.
    if image.len() < 64 {
        return Err(Fault::TooShort);
    }
    if &image[0..4] != b"\x7fELF" {
        return Err(Fault::BadMagic);
    }
    if image[4] != 2 {
        return Err(Fault::Not64Bit);
    }
    if image[5] != 1 {
        return Err(Fault::NotLittleEndian);
    }
    let kind = u16_at(image, 16);
    if kind != ET_EXEC {
        return Err(Fault::NotExecutable);
    }
    if u16_at(image, 18) != EM_X86_64 {
        return Err(Fault::NotExecutable);
    }
    let entry = u64_at(image, 24);
    let phoff = u64_at(image, 32);
    let ehsize = u16_at(image, 52);
    let phentsize = u16_at(image, 54);
    let phnum = u16_at(image, 56);
    if ehsize as usize != 64 || phentsize as usize != 56 {
        return Err(Fault::BadHeaderSize);
    }
    if phnum == 0 {
        return Err(Fault::NoSegments);
    }
    let table_end = phoff as usize + phnum as usize * 56;
    if table_end > image.len() {
        return Err(Fault::TruncatedHeaders);
    }

    let mut out = Image {
        entry,
        segments: [Segment { offset: 0, filesz: 0, vaddr: 0, memsz: 0, executable: false, writable: false };
            MAX_SEGMENTS],
        count: 0,
        stack_top: STACK_TOP,
        base: u64::MAX,
        end: 0,
    };

    for index in 0..phnum as usize {
        let at = phoff as usize + index * 56;
        if u32_at(image, at) != PT_LOAD {
            continue;
        }
        let flags = u32_at(image, at + 4);
        let offset = u64_at(image, at + 8);
        let vaddr = u64_at(image, at + 16);
        let filesz = u64_at(image, at + 32);
        let memsz = u64_at(image, at + 40);

        if filesz > memsz || memsz == 0 {
            return Err(Fault::BadSegment);
        }
        if vaddr % PAGE != 0 || offset % PAGE != 0 {
            return Err(Fault::BadSegment);
        }
        if offset.checked_add(filesz).map_or(true, |end| end > image.len() as u64) {
            return Err(Fault::SegmentOutOfFile);
        }
        if vaddr.checked_add(memsz).is_none() {
            return Err(Fault::BadSegment);
        }
        if out.count == MAX_SEGMENTS {
            return Err(Fault::TooManySegments);
        }
        out.segments[out.count] = Segment {
            offset,
            filesz,
            vaddr,
            memsz,
            executable: flags & PF_X != 0,
            writable: flags & PF_W != 0,
        };
        out.count += 1;
        out.base = out.base.min(vaddr);
        out.end = out.end.max(vaddr + memsz);
    }

    if out.count == 0 {
        return Err(Fault::NoSegments);
    }
    // Round the span out to whole pages: the mapping is pages, so the image's
    // own bounds must be pages too or a caller's arithmetic is off by one.
    out.base -= out.base % PAGE;
    out.end = (out.end + PAGE - 1) / PAGE * PAGE;

    let mut has_text = false;
    for segment in out.segments() {
        if segment.executable {
            has_text = true;
        }
    }
    if !has_text {
        return Err(Fault::NoText);
    }
    let entry_inside_text = out
        .segments()
        .iter()
        .any(|s| s.executable && entry >= s.vaddr && entry < s.vaddr + s.memsz);
    if !entry_inside_text {
        return Err(Fault::BadEntry);
    }

    // The stack lives above the image and must not touch it.
    let stack_bottom = STACK_TOP - STACK_SIZE;
    if out.end > stack_bottom {
        return Err(Fault::BadStack);
    }
    Ok(out)
}
