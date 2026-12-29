//! The loader reads bytes, so the tests are bytes: an image built here, and
//! then one field at a time broken to prove each refusal fires.

use elf::{read, Fault, MAX_SEGMENTS, PAGE, STACK_SIZE, STACK_TOP};

/// Reading must fail, and fail for the stated reason.
#[track_caller]
fn refused(file: &[u8], expected: Fault) {
    match read(file) {
        Ok(image) => panic!("read accepted the image: {} segments, entry {:#x}", image.count, image.entry),
        Err(got) => assert_eq!(got, expected),
    }
}

const PHOFF: usize = 64;

#[derive(Clone, Copy)]
struct Header {
    kind: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    paddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

fn image(entry: u64, headers: &[Header], body: usize) -> Vec<u8> {
    let mut file = vec![0u8; PHOFF + headers.len() * 56 + body];
    file[0..4].copy_from_slice(b"\x7fELF");
    file[4] = 2;
    file[5] = 1;
    file[6] = 1;
    file[16..18].copy_from_slice(&2u16.to_le_bytes());
    file[18..20].copy_from_slice(&62u16.to_le_bytes());
    file[20..24].copy_from_slice(&1u32.to_le_bytes());
    file[24..32].copy_from_slice(&entry.to_le_bytes());
    file[32..40].copy_from_slice(&(PHOFF as u64).to_le_bytes());
    file[52..54].copy_from_slice(&64u16.to_le_bytes());
    file[54..56].copy_from_slice(&56u16.to_le_bytes());
    file[56..58].copy_from_slice(&(headers.len() as u16).to_le_bytes());
    for (index, h) in headers.iter().enumerate() {
        let at = PHOFF + index * 56;
        file[at..at + 4].copy_from_slice(&h.kind.to_le_bytes());
        file[at + 4..at + 8].copy_from_slice(&h.flags.to_le_bytes());
        file[at + 8..at + 16].copy_from_slice(&h.offset.to_le_bytes());
        file[at + 16..at + 24].copy_from_slice(&h.vaddr.to_le_bytes());
        file[at + 24..at + 32].copy_from_slice(&h.paddr.to_le_bytes());
        file[at + 32..at + 40].copy_from_slice(&h.filesz.to_le_bytes());
        file[at + 40..at + 48].copy_from_slice(&h.memsz.to_le_bytes());
        file[at + 48..at + 56].copy_from_slice(&h.align.to_le_bytes());
    }
    file
}

fn text(offset: u64, vaddr: u64, size: u64) -> Header {
    Header { kind: 1, flags: 5, offset, vaddr, paddr: vaddr, filesz: size, memsz: size, align: PAGE }
}

fn data(offset: u64, vaddr: u64, size: u64) -> Header {
    Header { kind: 1, flags: 6, offset, vaddr, paddr: vaddr, filesz: size, memsz: size, align: PAGE }
}

fn two_segments() -> Vec<u8> {
    let mut file = image(0x40_0000, &[text(4096, 0x40_0000, 4096), data(8192, 0x40_1000, 4096)], 8192);
    file.resize(12288, 0);
    file
}

#[test]
fn reads_a_text_and_data_image() {
    let bytes = two_segments();
    let image = read(&bytes).expect("a well-formed image");
    assert_eq!(image.entry, 0x40_0000);
    assert_eq!(image.count, 2);
    let segments = image.segments();
    assert!(segments[0].executable && !segments[0].writable, "text is read-execute");
    assert!(!segments[1].executable && segments[1].writable, "data is read-write");
    assert_eq!(image.base, 0x40_0000);
    assert_eq!(image.end, 0x40_2000);
    assert_eq!(image.pages(), 2);
    assert_eq!(segments[0].bytes(&bytes).len(), 4096);
}

#[test]
fn the_stack_sits_above_the_image_and_does_not_touch_it() {
    let image = read(&two_segments()).unwrap();
    assert_eq!(image.stack_top, STACK_TOP);
    assert!(STACK_TOP - STACK_SIZE > image.end);
}

#[test]
fn a_short_file_is_refused() {
    refused(&[0u8; 40], Fault::TooShort);
}

#[test]
fn bad_magic_is_refused() {
    let mut file = two_segments();
    file[1] = b'X';
    refused(&file, Fault::BadMagic);
}

#[test]
fn a_32_bit_file_is_refused() {
    let mut file = two_segments();
    file[4] = 1;
    refused(&file, Fault::Not64Bit);
}

#[test]
fn a_relocatable_object_is_refused() {
    let mut file = two_segments();
    file[16..18].copy_from_slice(&1u16.to_le_bytes());
    refused(&file, Fault::NotExecutable);
}

#[test]
fn a_file_for_another_machine_is_refused() {
    let mut file = two_segments();
    file[18..20].copy_from_slice(&3u16.to_le_bytes());
    refused(&file, Fault::NotExecutable);
}

#[test]
fn no_loadable_segments_is_refused() {
    let file = image(0x40_0000, &[], 0);
    refused(&file, Fault::NoSegments);
}

#[test]
fn a_notes_only_image_is_refused() {
    let note = Header { kind: 4, flags: 4, offset: 4096, vaddr: 0, paddr: 0, filesz: 8, memsz: 8, align: 4 };
    let mut file = image(0x40_0000, &[note], 4096);
    file.resize(8192, 0);
    refused(&file, Fault::NoSegments);
}

#[test]
fn headers_that_run_off_the_file_are_refused() {
    let mut file = two_segments();
    file.truncate(100);
    refused(&file, Fault::TruncatedHeaders);
}

#[test]
fn filesz_larger_than_memsz_is_refused() {
    let mut bad = text(4096, 0x40_0000, 4096);
    bad.memsz = 2048;
    let mut file = image(0x40_0000, &[bad], 4096);
    file.resize(8192, 0);
    refused(&file, Fault::BadSegment);
}

#[test]
fn a_segment_whose_bytes_run_off_the_file_is_refused() {
    let mut file = two_segments();
    file.truncate(6000);
    refused(&file, Fault::SegmentOutOfFile);
}

#[test]
fn a_misaligned_segment_is_refused() {
    let odd = text(4096, 0x40_0800, 4096);
    let mut file = image(0x40_0000, &[odd], 4096);
    file.resize(8192, 0);
    refused(&file, Fault::BadSegment);
}

#[test]
fn an_entry_outside_the_text_is_refused() {
    let mut file = two_segments();
    file[24..32].copy_from_slice(&0x50_0000u64.to_le_bytes());
    refused(&file, Fault::BadEntry);
}

#[test]
fn an_image_with_no_text_is_refused() {
    let mut file = image(0x40_0000, &[data(4096, 0x40_0000, 4096)], 4096);
    file.resize(8192, 0);
    refused(&file, Fault::NoText);
}

#[test]
fn a_ninth_segment_is_refused_rather_than_dropped() {
    let headers: Vec<Header> =
        (0..=MAX_SEGMENTS).map(|i| text(4096 * (i as u64 + 1), 0x40_0000 + 0x1000 * i as u64, 4096)).collect();
    let mut file = image(0x40_0000, &headers, 4096 * (headers.len() + 1));
    file.resize(4096 * (headers.len() + 2), 0);
    refused(&file, Fault::TooManySegments);
}

#[test]
fn an_image_that_reaches_its_own_stack_is_refused() {
    let high = STACK_TOP - 0x1000;
    let mut file = image(high, &[text(4096, high, 4096)], 4096);
    file.resize(8192, 0);
    refused(&file, Fault::BadStack);
}

#[test]
fn the_span_is_whole_pages() {
    let mut tail = text(4096, 0x40_0000, 4096);
    tail.memsz = 4096 + 100;
    let mut file = image(0x40_0000, &[tail], 4096);
    file.resize(8192, 0);
    let image = read(&file).unwrap();
    assert_eq!(image.pages(), 2);
}

#[test]
fn reads_a_real_program_image() {
    // The program in prog/hello, built as its own image. Skipped when it has
    // not been built: a reader tested only on hand-made headers is a reader
    // that has never seen what a compiler emits.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../prog/hello/target/x86_64-unknown-none/release/hello"
    );
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let image = read(&bytes).expect("the compiler's own output is a valid image");
    // The link address, not the first byte of text: the entry is wherever the
    // compiler put `_start` in the first segment, which moved by thirty-two
    // bytes when the image was last rebuilt. What must not move is where the
    // image is linked to load.
    assert_eq!(image.segments()[0].vaddr, 0x40_0000);
    assert!(
        image.entry >= image.segments()[0].vaddr
            && image.entry < image.segments()[0].vaddr + image.segments()[0].memsz,
        "the entry is inside the first segment"
    );
    assert!(image.count >= 1);
    assert!(image.segments()[0].executable, "the first segment is text");
    assert!(image.pages() >= 2);
    assert!(image.end < STACK_TOP - STACK_SIZE, "the image leaves the stack alone");
}
