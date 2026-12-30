//! The ethernet card: one receive ring, one transmit ring, and one frame.
//!
//! The register names and offsets are the ones the Intel 8254x manual gives and
//! the ones Linux's e1000e driver uses: RCTL and TCTL for the two directions,
//! RDBAL/RDBAH/RDLEN/RDH/RDT and TDBAL/TDBAH/TDLEN/TDH/TDT for the two rings,
//! RAL and RAH for the card's own address. The descriptors are sixteen bytes,
//! eight of them to a ring, and the buffers are two kilobytes each.
//!
//! Everything the card reads or writes is DMA memory: the rings and the buffers
//! are frames the kernel owns, reached through the direct map, written and then
//! flushed before the tail pointer moves. The card's registers are reached
//! through a window mapped with the cache off. The CPU's cache is not the
//! card's memory.
//!
//! The receive path is polled rather than interrupt-driven for this first pass:
//! an ARP reply sitting in a ring the kernel polled is unambiguous, and it
//! leaves the interrupt wiring out of the proof.

use crate::boot::debug_print;

const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const RAL: usize = 0x5400;
const RAH: usize = 0x5404;

/// Descriptors in each ring. Small on purpose: eight frames in flight is
/// enough to catch a reply, and a short ring is a ring that can be read.
const DESCRIPTORS: usize = 8;
/// Bytes a receive buffer. Two kilobytes is what the card calls a 2048 buffer,
/// and an ARP reply is forty-two bytes.
const BUFFER: usize = 2048;

/// Our address on the emulator's private network, and the one it answers for.
const OUR_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];

fn line(text: &[u8]) {
    // SAFETY: every caller passes ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

/// One row of hex, sixteen bytes at a time, so a frame can be compared against
/// the frame the other end sent rather than trusted because something arrived.
fn hex_rows(label: &str, bytes: &[u8]) {
    let digits = b"0123456789abcdef";
    let mut offset = 0;
    while offset < bytes.len() {
        let mut text = abi::fmt::Buf::new();
        text.push_str(label);
        let end = if offset + 16 < bytes.len() {
            offset + 16
        } else {
            bytes.len()
        };
        for index in offset..end {
            let byte = bytes[index];
            let pair = [
                digits[(byte >> 4) as usize],
                digits[(byte & 0xf) as usize],
            ];
            text.push_str(" ");
            // SAFETY: two ASCII hex digits.
            text.push_str(unsafe { core::str::from_utf8_unchecked(&pair) });
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        offset = end;
    }
}

/// An ARP request for the gateway: who has 10.0.2.2, tell 10.0.2.15.
///
/// Fourteen bytes of ethernet, twenty-eight of ARP, and the rest padding to the
/// sixty bytes an ethernet frame has to be. The fields are the ones RFC 826
/// names: hardware type 1, protocol 0x0800, hardware and protocol lengths, then
/// the two addresses.
fn arp_request(mac: [u8; 6]) -> [u8; 60] {
    let mut frame = [0u8; 60];
    for index in 0..6 {
        frame[index] = 0xff;
        frame[6 + index] = mac[index];
    }
    frame[12] = 0x08;
    frame[13] = 0x06;
    frame[14] = 0x00;
    frame[15] = 0x01;
    frame[16] = 0x08;
    frame[17] = 0x00;
    frame[18] = 6;
    frame[19] = 4;
    frame[20] = 0x00;
    frame[21] = 0x01;
    for index in 0..6 {
        frame[22 + index] = mac[index];
    }
    for index in 0..4 {
        frame[28 + index] = OUR_IP[index];
        frame[38 + index] = GATEWAY_IP[index];
    }
    frame
}

/// Brings the card up, sends one ARP request, and prints what came back.
pub fn start(bar: u64) {
    if bar == 0 {
        line(b"net: no card to bring up\n");
        return;
    }
    // The window is the whole 128 KiB the card decodes.
    let window = match crate::memory::map_mmio(bar as usize, 32) {
        Ok(window) => window,
        Err(why) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: DEFECT, the registers would not map: ")
                .push_str(why)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return;
        }
    };
    // SAFETY: the window maps the card's registers, cache off, and every offset
    // used here is inside it.
    let read = |offset: usize| -> u32 {
        unsafe { core::ptr::read_volatile((window + offset) as *const u32) }
    };
    let write = |offset: usize, value: u32| {
        unsafe { core::ptr::write_volatile((window + offset) as *mut u32, value) }
    };

    let low = read(RAL);
    let high = read(RAH);
    let mut mac = [0u8; 6];
    for index in 0..4 {
        mac[index] = (low >> (index * 8)) as u8;
    }
    for index in 0..2 {
        mac[4 + index] = (high >> (index * 8)) as u8;
    }

    // The rings and the buffers, all frames the kernel owns and the card reads
    // through its own view of physical memory.
    let tx_ring = match crate::memory::user_frames_contiguous(1) {
        Ok(address) => address,
        Err(why) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: DEFECT, no frame for the transmit ring: ")
                .push_str(why)
                .push_str("\n");
            line(text.as_str().as_bytes());
            return;
        }
    };
    let rx_ring = match crate::memory::user_frames_contiguous(1) {
        Ok(address) => address,
        Err(_) => {
            line(b"net: DEFECT, no frame for the receive ring\n");
            return;
        }
    };
    let tx_buffer = match crate::memory::user_frames_contiguous(1) {
        Ok(address) => address,
        Err(_) => {
            line(b"net: DEFECT, no frame for the transmit buffer\n");
            return;
        }
    };
    let mut rx_buffers = [0usize; DESCRIPTORS];
    for index in 0..DESCRIPTORS {
        rx_buffers[index] = match crate::memory::user_frames_contiguous(1) {
            Ok(address) => address,
            Err(_) => {
                line(b"net: DEFECT, no frame for a receive buffer\n");
                return;
            }
        };
    }

    // The receive descriptors point at their buffers; the frames came back
    // zeroed, so the status words start at zero, which is what the card wants.
    for index in 0..DESCRIPTORS {
        // SAFETY: the ring is a frame the kernel owns, and eight descriptors of
        // sixteen bytes fit inside it.
        unsafe {
            let descriptor = crate::memory::direct(rx_ring).add(index * 16);
            core::ptr::write_volatile(descriptor as *mut u64, rx_buffers[index] as u64);
        }
    }
    crate::memory::flush_lines(rx_ring, DESCRIPTORS * 16);

    // Receive: enable, broadcast, unicast and multicast accepted, strip the crc,
    // 2048-byte buffers, no descriptor write-back delay.
    write(RDBAL, rx_ring as u32);
    write(RDBAH, 0);
    write(RDLEN, (DESCRIPTORS * 16) as u32);
    write(RDH, 0);
    write(RDT, (DESCRIPTORS - 1) as u32);
    write(RCTL, 0x2 | 0x4 | 0x8 | 0x10 | 0x8000 | (1 << 26));

    // Transmit: enable, pad short frames, a collision threshold and distance,
    // and no retransmit-on-late-collision.
    write(TDBAL, tx_ring as u32);
    write(TDBAH, 0);
    write(TDLEN, (DESCRIPTORS * 16) as u32);
    write(TDH, 0);
    write(TDT, 0);
    write(TCTL, 0x2 | 0x8 | 0x100 | 0x40000);

    let mut text = abi::fmt::Buf::new();
    text.push_str("net: rings up, ")
        .push_u64(DESCRIPTORS as u64)
        .push_str(" descriptors of ")
        .push_str("16 bytes, buffers of ")
        .push_u64(BUFFER as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    // The frame, into its buffer, flushed before the tail moves.
    let frame = arp_request(mac);
    // SAFETY: the buffer is a frame the kernel owns.
    unsafe {
        let target = crate::memory::direct(tx_buffer);
        for index in 0..frame.len() {
            core::ptr::write_volatile(target.add(index), frame[index]);
        }
    }
    crate::memory::flush_lines(tx_buffer, frame.len());
    hex_rows("net: tx", &frame);

    // Descriptor zero: the buffer's address, its length, and the command word
    // that says this is the end of the packet, insert the checksum, and report
    // the status back.
    // SAFETY: as above.
    unsafe {
        let descriptor = crate::memory::direct(tx_ring);
        core::ptr::write_volatile(descriptor as *mut u64, tx_buffer as u64);
        core::ptr::write_volatile(descriptor.add(8) as *mut u16, frame.len() as u16);
        // Command is byte eleven and status is byte twelve: the descriptor is
        // address, length, checksum offset, command, status, checksum start,
        // special, and getting those two bytes the wrong way round is a card
        // that never reports the frame sent.
        core::ptr::write_volatile(descriptor.add(11), 0x0b);
        core::ptr::write_volatile(descriptor.add(12), 0x00);
    }
    crate::memory::flush_lines(tx_ring, 16);
    write(TDT, 1);

    // Wait for the card to say it took the frame. The status byte's low bit is
    // descriptor done.
    let mut polls = 0u64;
    let mut sent = false;
    while polls < 2_000_000 {
        // SAFETY: the ring is the kernel's own frame.
        let status = unsafe {
            core::ptr::read_volatile(crate::memory::direct(tx_ring).add(12))
        };
        if status & 1 != 0 {
            sent = true;
            break;
        }
        polls += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("net: transmit ")
        .push_str(if sent { "done after " } else { "NOT done after " })
        .push_u64(polls)
        .push_str(" polls\n");
    line(text.as_str().as_bytes());
    if !sent {
        return;
    }

    // Wait for a frame to land in the receive ring, then print it whole.
    let mut waits = 0u64;
    let mut found: Option<usize> = None;
    while waits < 20_000_000 {
        for index in 0..DESCRIPTORS {
            // SAFETY: the ring is the kernel's own frame.
            let status = unsafe {
                core::ptr::read_volatile(crate::memory::direct(rx_ring).add(index * 16 + 12))
            };
            if status & 1 != 0 {
                found = Some(index);
                break;
            }
        }
        if found.is_some() {
            break;
        }
        waits += 1;
    }

    match found {
        None => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: nothing arrived after ")
                .push_u64(waits)
                .push_str(" passes over the ring\n");
            line(text.as_str().as_bytes());
        }
        Some(index) => {
            // The length the card wrote is in the descriptor's second word.
            // SAFETY: the ring is the kernel's own frame.
            let length = unsafe {
                core::ptr::read_volatile(
                    crate::memory::direct(rx_ring).add(index * 16 + 8) as *const u16,
                )
            } as usize;
            let length = if length > BUFFER { BUFFER } else { length };
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: received ")
                .push_u64(length as u64)
                .push_str(" bytes in descriptor ")
                .push_u64(index as u64)
                .push_str(" after ")
                .push_u64(waits)
                .push_str(" passes\n");
            line(text.as_str().as_bytes());
            // The card wrote the buffer, so it is read back through the direct
            // map: the flush here invalidates what the CPU might have cached.
            crate::memory::flush_lines(rx_buffers[index], length);
            let mut bytes = [0u8; BUFFER];
            // SAFETY: the buffer is a frame the kernel owns and the length was
            // clamped to its size.
            unsafe {
                let source = crate::memory::direct(rx_buffers[index]);
                for offset in 0..length {
                    bytes[offset] = core::ptr::read_volatile(source.add(offset));
                }
            }
            hex_rows("net: rx", &bytes[..length]);

            // The reply has to answer the question that was asked: an ARP reply
            // is operation 2, it comes from the address we asked about, and its
            // sender hardware address is the one to remember.
            if length >= 42 && bytes[12] == 0x08 && bytes[13] == 0x06 {
                let operation = ((bytes[20] as u16) << 8) | bytes[21] as u16;
                let sender = [bytes[28], bytes[29], bytes[30], bytes[31]];
                let mut text = abi::fmt::Buf::new();
                text.push_str("net: arp operation ")
                    .push_u64(operation as u64)
                    .push_str(", sender ")
                    .push_u64(sender[0] as u64)
                    .push_str(".")
                    .push_u64(sender[1] as u64)
                    .push_str(".")
                    .push_u64(sender[2] as u64)
                    .push_str(".")
                    .push_u64(sender[3] as u64)
                    .push_str(if operation == 2 && sender == GATEWAY_IP {
                        ", which answers the request"
                    } else {
                        ", which does NOT answer the request"
                    })
                    .push_str("\n");
                line(text.as_str().as_bytes());
            } else {
                line(b"net: the frame is not an arp reply\n");
            }

            // Hand the descriptor back to the card so the ring keeps working.
            // SAFETY: the ring is the kernel's own frame.
            unsafe {
                core::ptr::write_volatile(
                    crate::memory::direct(rx_ring).add(index * 16 + 12),
                    0,
                );
            }
            crate::memory::flush_lines(rx_ring, DESCRIPTORS * 16);
            write(RDT, index as u32);
        }
    }
}
