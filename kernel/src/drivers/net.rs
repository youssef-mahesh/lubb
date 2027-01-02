//! The ethernet card: rings, one ARP exchange, and a DHCP lease.
//!
//! The register names and offsets are the ones the Intel 8254x manual gives and
//! the ones Linux's e1000e driver uses: RCTL and TCTL for the two directions,
//! RDBAL/RDBAH/RDLEN/RDH/RDT and TDBAL/TDBAH/TDLEN/TDH/TDT for the two rings,
//! RAL and RAH for the card's own address. Descriptors are sixteen bytes, eight
//! to a ring, buffers two kilobytes each.
//!
//! Everything the card reads or writes is DMA memory: rings and buffers are
//! frames the kernel owns, reached through the direct map, written and flushed
//! before the tail moves. The card's registers are reached through a window
//! mapped with the cache off. The CPU's cache is not the card's memory.
//!
//! The receive path is polled rather than interrupt-driven for this first pass:
//! a reply sitting in a ring the kernel polled is unambiguous, and it leaves the
//! interrupt wiring out of the proof.

//! One card, by design, and it is the one the emulator gave us: the driver
//! matches 8086:10d3, the Intel 82574L that QEMU's e1000e emulates. A real
//! machine most likely has an I219 (a different device with a PHY to bring up)
//! or a Realtek part (a different register set entirely), and on that machine
//! this layer would find no card and report none. A second driver is not
//! written here because there is no machine to prove it on, and an unproven
//! driver is the thing this project has refused all night.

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

/// Descriptors in each ring.
const DESCRIPTORS: usize = 8;
/// Bytes in a receive buffer.
const BUFFER: usize = 2048;

/// The gateway on the emulator's private network, and the address it leases.
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
const DNS_IP: [u8; 4] = [10, 0, 2, 3];
/// Ticks of the boot counter in a millisecond, as the program prints it at
/// boot. It is a measurement of this machine, not a law: it is used to turn
/// the counters below into milliseconds for a comparison between two stacks on
/// the same machine, and for nothing else.
const TICKS_PER_MILLISECOND: u64 = 2_304_214;

/// The counter, in milliseconds since it started.
fn milliseconds(ticks: u64) -> u64 {
    ticks / TICKS_PER_MILLISECOND
}

fn line(text: &[u8]) {
    // SAFETY: every caller passes ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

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
            let pair = [digits[(byte >> 4) as usize], digits[(byte & 0xf) as usize]];
            text.push_str(" ");
            // SAFETY: two ASCII hex digits.
            text.push_str(unsafe { core::str::from_utf8_unchecked(&pair) });
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        offset = end;
    }
}

/// The internet checksum, RFC 1071: the one's complement of the one's
/// complement sum of sixteen-bit words. A correct checksum over a message that
/// includes its own checksum comes out as zero, which is how a received packet
/// is checked without knowing what the sender computed.
fn checksum(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut index = 0;
    while index + 1 < bytes.len() {
        sum += ((bytes[index] as u32) << 8) | bytes[index + 1] as u32;
        index += 2;
    }
    if index < bytes.len() {
        sum += (bytes[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn put_u16(target: &mut [u8], offset: usize, value: u16) {
    target[offset] = (value >> 8) as u8;
    target[offset + 1] = value as u8;
}

fn put_u32(target: &mut [u8], offset: usize, value: u32) {
    target[offset] = (value >> 24) as u8;
    target[offset + 1] = (value >> 16) as u8;
    target[offset + 2] = (value >> 8) as u8;
    target[offset + 3] = value as u8;
}

fn get_u16(source: &[u8], offset: usize) -> u16 {
    ((source[offset] as u16) << 8) | source[offset + 1] as u16
}

fn ip_text(address: [u8; 4]) -> abi::fmt::Buf {
    let mut text = abi::fmt::Buf::new();
    text.push_u64(address[0] as u64)
        .push_str(".")
        .push_u64(address[1] as u64)
        .push_str(".")
        .push_u64(address[2] as u64)
        .push_str(".")
        .push_u64(address[3] as u64);
    text
}

/// An ARP reply: the gateway asked who has our address, and this is the answer.
/// RFC 826 again: operation two, our hardware and protocol addresses in the
/// sender fields, theirs in the target fields.
fn arp_reply(mac: [u8; 6], our_ip: [u8; 4], target_mac: [u8; 6], target_ip: [u8; 4]) -> [u8; 42] {
    let mut frame = [0u8; 42];
    for index in 0..6 {
        frame[index] = target_mac[index];
        frame[6 + index] = mac[index];
    }
    put_u16(&mut frame, 12, 0x0806);
    put_u16(&mut frame, 14, 1);
    put_u16(&mut frame, 16, 0x0800);
    frame[18] = 6;
    frame[19] = 4;
    put_u16(&mut frame, 20, 2);
    for index in 0..6 {
        frame[22 + index] = mac[index];
    }
    for index in 0..4 {
        frame[28 + index] = our_ip[index];
    }
    for index in 0..6 {
        frame[32 + index] = target_mac[index];
    }
    for index in 0..4 {
        frame[38 + index] = target_ip[index];
    }
    frame
}

/// An ARP request for the gateway: who has 10.0.2.2, tell 10.0.2.15.
fn arp_request(mac: [u8; 6], our_ip: [u8; 4], target: [u8; 4]) -> [u8; 60] {
    let mut frame = [0u8; 60];
    for index in 0..6 {
        frame[index] = 0xff;
        frame[6 + index] = mac[index];
    }
    put_u16(&mut frame, 12, 0x0806);
    put_u16(&mut frame, 14, 1);
    put_u16(&mut frame, 16, 0x0800);
    frame[18] = 6;
    frame[19] = 4;
    put_u16(&mut frame, 20, 1);
    for index in 0..6 {
        frame[22 + index] = mac[index];
    }
    for index in 0..4 {
        frame[28 + index] = our_ip[index];
        frame[38 + index] = target[index];
    }
    frame
}

/// Wraps a payload in UDP and IPv4 and an ethernet header, filling both
/// checksums. The UDP checksum covers a pseudo header of the two addresses, the
/// protocol and the UDP length, then the UDP header and payload, which is what
/// RFC 768 says.
fn ipv4_udp(
    out: &mut [u8],
    source_mac: [u8; 6],
    target_mac: [u8; 6],
    source_ip: [u8; 4],
    target_ip: [u8; 4],
    source_port: u16,
    target_port: u16,
    payload: &[u8],
) -> usize {
    let total = 20 + 8 + payload.len();
    for index in 0..6 {
        out[index] = target_mac[index];
        out[6 + index] = source_mac[index];
    }
    put_u16(out, 12, 0x0800);
    // IPv4 header.
    out[14] = 0x45;
    out[15] = 0;
    put_u16(out, 16, total as u16);
    put_u16(out, 18, 0x1234);
    put_u16(out, 20, 0);
    out[22] = 64;
    out[23] = 17;
    put_u16(out, 24, 0);
    for index in 0..4 {
        out[26 + index] = source_ip[index];
        out[30 + index] = target_ip[index];
    }
    let header = checksum(&out[14..34]);
    put_u16(out, 24, header);
    // UDP header.
    put_u16(out, 34, source_port);
    put_u16(out, 36, target_port);
    put_u16(out, 38, (8 + payload.len()) as u16);
    put_u16(out, 40, 0);
    for index in 0..payload.len() {
        out[42 + index] = payload[index];
    }
    // The pseudo header, then the UDP header and payload as they now stand.
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&source_ip);
    pseudo[4..8].copy_from_slice(&target_ip);
    pseudo[8] = 0;
    pseudo[9] = 17;
    put_u16(&mut pseudo, 10, (8 + payload.len()) as u16);
    let mut sum = !checksum(&pseudo) as u32;
    let mut index = 34;
    while index + 1 < total + 14 {
        sum += ((out[index] as u32) << 8) | out[index + 1] as u32;
        index += 2;
    }
    if index < total + 14 {
        sum += (out[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    let udp = !(sum as u16);
    put_u16(out, 40, if udp == 0 { 0xffff } else { udp });
    // The frame's length, not the IP packet's: fourteen bytes of ethernet come
    // first, and returning the IP length here sent a packet fourteen bytes short
    // of what its own header claimed, which is a packet every receiver drops.
    14 + total
}

/// Wraps a TCP segment in IPv4 and an ethernet header, filling both checksums.
/// The TCP checksum covers the same pseudo header UDP's does, with protocol six,
/// then the segment: RFC 793.
fn ipv4_tcp(
    out: &mut [u8],
    source_mac: [u8; 6],
    target_mac: [u8; 6],
    source_ip: [u8; 4],
    target_ip: [u8; 4],
    segment: &[u8],
) -> usize {
    let total = 20 + segment.len();
    for index in 0..6 {
        out[index] = target_mac[index];
        out[6 + index] = source_mac[index];
    }
    put_u16(out, 12, 0x0800);
    out[14] = 0x45;
    out[15] = 0;
    put_u16(out, 16, total as u16);
    put_u16(out, 18, 0x3333);
    put_u16(out, 20, 0);
    out[22] = 64;
    out[23] = 6;
    put_u16(out, 24, 0);
    for index in 0..4 {
        out[26 + index] = source_ip[index];
        out[30 + index] = target_ip[index];
    }
    let header = checksum(&out[14..34]);
    put_u16(out, 24, header);
    for index in 0..segment.len() {
        out[34 + index] = segment[index];
    }
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&source_ip);
    pseudo[4..8].copy_from_slice(&target_ip);
    pseudo[8] = 0;
    pseudo[9] = 6;
    put_u16(&mut pseudo, 10, segment.len() as u16);
    let mut sum = !checksum(&pseudo) as u32;
    let mut index = 34;
    while index + 1 < total + 14 {
        sum += ((out[index] as u32) << 8) | out[index + 1] as u32;
        index += 2;
    }
    if index < total + 14 {
        sum += (out[index] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    let tcp = !(sum as u16);
    put_u16(out, 50, if tcp == 0 { 0xffff } else { tcp });
    14 + total
}

/// One TCP segment: the twenty-byte header and no payload, which is enough for
/// a handshake and a close. Flags are the header's byte thirteen.
fn tcp_segment(out: &mut [u8], source_port: u16, target_port: u16, sequence: u32, acknowledgement: u32, flags: u8) -> usize {
    for byte in out.iter_mut() {
        *byte = 0;
    }
    put_u16(out, 0, source_port);
    put_u16(out, 2, target_port);
    put_u32(out, 4, sequence);
    put_u32(out, 8, acknowledgement);
    out[12] = 5 << 4;
    out[13] = flags;
    put_u16(out, 14, 8192);
    put_u16(out, 16, 0);
    put_u16(out, 18, 0);
    20
}

/// A segment with data after the header. The checksum covers the header and the
/// payload together, which is what makes a payload a different problem from a
/// handshake: a wrong length or a wrong checksum here is a segment the peer
/// acknowledges and then throws away.
fn tcp_segment_with(
    out: &mut [u8],
    source_port: u16,
    target_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
) -> usize {
    let header = tcp_segment(out, source_port, target_port, sequence, acknowledgement, flags);
    let length = header + payload.len();
    out[header..length].copy_from_slice(payload);
    length
}

/// The TCP header's fields, from a received segment.
struct Segment {
    source_port: u16,
    target_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    checksum_ok: bool,
}

fn segment_of(frame: &[u8], length: usize) -> Option<Segment> {
    if length < 54 || get_u16(frame, 12) != 0x0800 || frame[23] != 6 {
        return None;
    }
    let header = ((frame[14] & 0xf) as usize) * 4;
    let start = 14 + header;
    if start + 20 > length {
        return None;
    }
    let tcp_length = get_u16(frame, 16) as usize - header;
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&frame[30..34]);
    pseudo[4..8].copy_from_slice(&frame[26..30]);
    pseudo[8] = 0;
    pseudo[9] = 6;
    put_u16(&mut pseudo, 10, tcp_length as u16);
    let mut sum = !checksum(&pseudo) as u32;
    let mut index = start;
    while index + 1 < start + tcp_length {
        sum += ((frame[index] as u32) << 8) | frame[index + 1] as u32;
        index += 2;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    Some(Segment {
        source_port: get_u16(frame, start),
        target_port: get_u16(frame, start + 2),
        sequence: get_u32(frame, start + 4),
        acknowledgement: get_u32(frame, start + 8),
        flags: frame[start + 13],
        checksum_ok: !(sum as u16) == 0,
    })
}

/// Wraps an ICMP message in IPv4 and an ethernet header.
fn ipv4_icmp(
    out: &mut [u8],
    source_mac: [u8; 6],
    target_mac: [u8; 6],
    source_ip: [u8; 4],
    target_ip: [u8; 4],
    icmp: &[u8],
) -> usize {
    let total = 20 + icmp.len();
    for index in 0..6 {
        out[index] = target_mac[index];
        out[6 + index] = source_mac[index];
    }
    put_u16(out, 12, 0x0800);
    out[14] = 0x45;
    out[15] = 0;
    put_u16(out, 16, total as u16);
    put_u16(out, 18, 0x2222);
    put_u16(out, 20, 0);
    out[22] = 64;
    out[23] = 1;
    put_u16(out, 24, 0);
    for index in 0..4 {
        out[26 + index] = source_ip[index];
        out[30 + index] = target_ip[index];
    }
    let header = checksum(&out[14..34]);
    put_u16(out, 24, header);
    for index in 0..icmp.len() {
        out[34 + index] = icmp[index];
    }
    14 + total
}

/// A DHCP message, BOOTP-shaped: the fixed header, the magic cookie and the
/// options. RFC 2131 for the message, RFC 2132 for the options.
fn dhcp_message(out: &mut [u8], kind: u8, mac: [u8; 6], xid: u32, requested: Option<[u8; 4]>, server: Option<[u8; 4]>) -> usize {
    for byte in out.iter_mut() {
        *byte = 0;
    }
    out[0] = 1;
    out[1] = 1;
    out[2] = 6;
    put_u32(out, 4, xid);
    put_u16(out, 10, 0x8000);
    for index in 0..6 {
        out[28 + index] = mac[index];
    }
    put_u32(out, 236, 0x6382_5363);
    let mut at = 240;
    out[at] = 53;
    out[at + 1] = 1;
    out[at + 2] = kind;
    at += 3;
    if let Some(address) = requested {
        out[at] = 50;
        out[at + 1] = 4;
        out[at + 2..at + 6].copy_from_slice(&address);
        at += 6;
    }
    if let Some(address) = server {
        out[at] = 54;
        out[at + 1] = 4;
        out[at + 2..at + 6].copy_from_slice(&address);
        at += 6;
    }
    out[at] = 55;
    out[at + 1] = 3;
    out[at + 2] = 1;
    out[at + 3] = 3;
    out[at + 4] = 6;
    at += 5;
    out[at] = 255;
    at += 1;
    at.max(300)
}

/// One segment out, one segment in, with the reply's fields returned. The
/// buffers come from the caller so the closure that used to be here could stop
/// borrowing them twice.
#[allow(clippy::too_many_arguments)]
fn tcp_send_wait(
    card: &mut Card,
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    our_ip: [u8; 4],
    peer: [u8; 4],
    port: u16,
    our_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    frame: &mut [u8],
    segment: &mut [u8],
) -> Option<Segment> {
    let length = tcp_segment(segment, our_port, port, sequence, acknowledgement, flags);
    let total = ipv4_tcp(frame, mac, gateway_mac, our_ip, peer, &segment[..length]);
    if flags & 0x02 != 0 {
        // The syn's bytes, from either path. The boot chain's syn to this same
        // host is answered every boot and a program's is not, so the two dumps
        // side by side are the comparison that settles it.
        hex_rows("net: syn", &frame[..total]);
    }
    if !card.send(&frame[..total]) {
        // Not transmitted is not the same as not answered, and a program's
        // connection is where that difference costs a boot per guess.
        line(b"net: tcp, a segment was not transmitted\n");
        return None;
    }
    for _ in 0..8 {
        let received = card.receive(frame, 4_000_000)?;
        if let Some(reply) = segment_of(frame, received) {
            if reply.source_port == port && reply.target_port == our_port {
                return Some(reply);
            }
        }
    }
    None
}

/// The same, with data after the header. The reply is whatever the peer sends
/// back, which may be an acknowledgement, data of its own, or a reset.
#[allow(clippy::too_many_arguments)]
fn tcp_send_payload(
    card: &mut Card,
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    our_ip: [u8; 4],
    peer: [u8; 4],
    port: u16,
    our_port: u16,
    sequence: u32,
    acknowledgement: u32,
    flags: u8,
    payload: &[u8],
    frame: &mut [u8],
    segment: &mut [u8],
) -> Option<Segment> {
    let length = tcp_segment_with(
        segment,
        our_port,
        port,
        sequence,
        acknowledgement,
        flags,
        payload,
    );
    let total = ipv4_tcp(frame, mac, gateway_mac, our_ip, peer, &segment[..length]);
    if !card.send(&frame[..total]) {
        return None;
    }
    for _ in 0..8 {
        let received = card.receive(frame, 4_000_000)?;
        if let Some(reply) = segment_of(frame, received) {
            if reply.source_port == port && reply.target_port == our_port {
                return Some(reply);
            }
        }
    }
    None
}

/// One DNS question over UDP, and the answer read back field by field.
///
/// Not a resolver: one question, one answer, printed. The transaction id is
/// checked against the one we sent, because a reply accepted without it is a
/// reply from anyone who can reach this port.
///
/// Sources: RFC 1035 sections 4.1 (the message format), 4.1.4 (the question)
/// and 3.1 (the resource record), and RFC 3596 for the same layout with 28 as
/// the address type.
fn dns_query(
    card: &mut Card,
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    our_ip: [u8; 4],
    name: &[u8],
) -> Option<[u8; 4]> {
    const ID: u16 = 0x4c42;
    let mut query = [0u8; 260];
    put_u16(&mut query, 0, ID);
    // Recursion desired: slirp's name server does the walking, which is what
    // makes this a question rather than a resolver.
    put_u16(&mut query, 2, 0x0100);
    put_u16(&mut query, 4, 1);
    let mut at = 12usize;
    // The name is what the caller asked for, split into labels at the dots. A
    // name longer than the buffer is refused rather than truncated: a truncated
    // name is a question about a different machine.
    if name.len() > 200 {
        return None;
    }
    let mut label_start = 0usize;
    for index in 0..=name.len() {
        if index == name.len() || name[index] == b'.' {
            let label = &name[label_start..index];
            if label.is_empty() || label.len() > 63 {
                return None;
            }
            query[at] = label.len() as u8;
            at += 1;
            query[at..at + label.len()].copy_from_slice(label);
            at += label.len();
            label_start = index + 1;
        }
    }
    query[at] = 0;
    at += 1;
    put_u16(&mut query, at, 1); // type A
    put_u16(&mut query, at + 2, 1); // class IN
    at += 4;

    let mut frame = [0u8; BUFFER];
    let total = ipv4_udp(
        &mut frame,
        mac,
        gateway_mac,
        our_ip,
        DNS_IP,
        53000,
        53,
        &query[..at],
    );
    if !card.send(&frame[..total]) {
        line(b"dns: the question was not transmitted\n");
        return None;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("dns: asked ")
        .push_u64(at as u64)
        .push_str(" bytes for example.com A, id ")
        .push_hex(ID as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    for _ in 0..8 {
        let received = match card.receive(&mut frame, 4_000_000) {
            Some(received) => received,
            None => break,
        };
        let (start, length, source, source_port, target_port) = match udp_of(&frame, received) {
            Some(parts) => parts,
            None => continue,
        };
        if source != DNS_IP || source_port != 53 || target_port != 53000 {
            continue;
        }
        let message = &frame[start..start + length];
        if message.len() < 12 {
            line(b"dns: DEFECT, the answer is shorter than its header\n");
            return None;
        }
        let id = get_u16(message, 0);
        let flags = get_u16(message, 2);
        let questions = get_u16(message, 4);
        let answers = get_u16(message, 6);
        let mut text = abi::fmt::Buf::new();
        text.push_str("dns: id ")
            .push_hex(id as u64)
            .push_str(if id == ID { ", which is ours" } else { ", which is NOT ours" })
            .push_str(", flags ")
            .push_hex(flags as u64)
            .push_str(", ")
            .push_u64(questions as u64)
            .push_str(" questions, ")
            .push_u64(answers as u64)
            .push_str(" answers, rcode ")
            .push_u64((flags & 0xf) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        if id != ID {
            return None;
        }
        if flags & 0x8000 == 0 {
            line(b"dns: that is a query, not an answer\n");
            return None;
        }
        if answers == 0 {
            return None;
        }
        // Past the question: labels until a zero length, then type and class.
        let mut at = 12usize;
        while at < message.len() && message[at] != 0 {
            at += 1 + message[at] as usize;
        }
        at += 1 + 4;
        if at + 12 > message.len() {
            line(b"dns: DEFECT, the answer is cut short\n");
            return None;
        }
        // The answer's name is usually a pointer back to the question, two
        // bytes with the top two bits set.
        if message[at] & 0xc0 == 0xc0 {
            at += 2;
        } else {
            while at < message.len() && message[at] != 0 {
                at += 1 + message[at] as usize;
            }
            at += 1;
        }
        if at + 10 > message.len() {
            line(b"dns: DEFECT, the answer is cut short\n");
            return None;
        }
        let kind = get_u16(message, at);
        let class = get_u16(message, at + 2);
        let mut ttl = 0u32;
        for byte in 0..4 {
            ttl = (ttl << 8) | message[at + 4 + byte] as u32;
        }
        let size = get_u16(message, at + 8) as usize;
        at += 10;
        let mut text = abi::fmt::Buf::new();
        text.push_str("dns: answer type ")
            .push_u64(kind as u64)
            .push_str(", class ")
            .push_u64(class as u64)
            .push_str(", ttl ")
            .push_u64(ttl as u64)
            .push_str(", ");
        if kind == 1 && size == 4 && at + 4 <= message.len() {
            let mut address = [0u8; 4];
            address.copy_from_slice(&message[at..at + 4]);
            text.push_str("address ").push_str(ip_text(address).as_str());
        } else if kind == 5 {
            text.push_str("a name, not an address");
        } else {
            text.push_str("rdlength ").push_u64(size as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        if kind == 1 && size == 4 && at + 4 <= message.len() {
            let mut address = [0u8; 4];
            address.copy_from_slice(&message[at..at + 4]);
            return Some(address);
        }
        return None;
    }
    line(b"dns: no answer from the name server\n");
    None
}

/// One HTTP request over the connection the handshake opened, and the response
/// read back far enough to say what the server said.
///
/// A browser's job is to read a stream until the headers end and then until the
/// body does; this reads until the headers end, prints the status line and the
/// header count, and stops. HTTP/1.0 in the request means the server closes the
/// connection after the body, which is what makes a close rather than a length
/// the end of the message.
///
/// Source: RFC 9112 section 2.1 for the request line and 6 for the message body
/// length rules; the header block ending at an empty line is RFC 9110 section 5.
fn http_get(
    card: &mut Card,
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    our_ip: [u8; 4],
    peer: [u8; 4],
    host: &[u8],
) {
    let our_port: u16 = 40001;
    let mut sequence: u32 = 2000;
    let mut frame = [0u8; BUFFER];
    let mut segment = [0u8; 20];
    let syn = match tcp_send_wait(
        card, mac, gateway_mac, our_ip, peer, 80, our_port, sequence, 0, 0x02, &mut frame, &mut segment,
    ) {
        Some(syn) if syn.flags & 0x12 == 0x12 && syn.acknowledgement == sequence + 1 => syn,
        _ => {
            line(b"http: no handshake with the server\n");
            return;
        }
    };
    sequence += 1;
    let mut peer_sequence = syn.sequence + 1;
    let length = tcp_segment(&mut segment, our_port, 80, sequence, peer_sequence, 0x10);
    let total = ipv4_tcp(&mut frame, mac, gateway_mac, our_ip, peer, &segment[..length]);
    if !card.send(&frame[..total]) {
        line(b"http: the handshake's third segment was not transmitted\n");
        return;
    }

    let mut request = [0u8; 96];
    let mut at = 0usize;
    for part in [b"GET / HTTP/1.0\r\nHost: ".as_slice(), host, b"\r\n\r\n".as_slice()] {
        request[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("http: GET / to ")
        .push_str(ip_text(peer).as_str())
        .push_str(":80, ")
        .push_u64(at as u64)
        .push_str(" bytes of request\n");
    line(text.as_str().as_bytes());

    let mut payload_segment = [0u8; 128];
    let sent = tcp_segment_with(&mut payload_segment, our_port, 80, sequence, peer_sequence, 0x18, &request[..at]);
    let total = ipv4_tcp(&mut frame, mac, gateway_mac, our_ip, peer, &payload_segment[..sent]);
    if !card.send(&frame[..total]) {
        line(b"http: the request was not transmitted\n");
        return;
    }
    sequence += at as u32;

    let mut body = [0u8; 512];
    let mut received_bytes = 0usize;
    let mut segments = 0usize;
    let mut headers_end = 0usize;
    for _ in 0..16 {
        let got = match card.receive(&mut frame, 4_000_000) {
            Some(got) => got,
            None => break,
        };
        let reply = match segment_of(&frame, got) {
            Some(reply) => reply,
            None => continue,
        };
        if reply.source_port != 80 || reply.target_port != our_port {
            continue;
        }
        segments += 1;
        let (start, len) = payload_of(&frame, got).unwrap_or((0, 0));
        for index in 0..len {
            if received_bytes < body.len() {
                body[received_bytes] = frame[start + index];
                received_bytes += 1;
            }
        }
        if reply.checksum_ok {
            peer_sequence += len as u32;
        }
        if reply.flags & 0x01 != 0 {
            peer_sequence += 1;
        }
        // Acknowledge what arrived, which is what keeps the server sending.
        let ack = tcp_segment(&mut segment, our_port, 80, sequence, peer_sequence, 0x10);
        let total = ipv4_tcp(&mut frame, mac, gateway_mac, our_ip, peer, &segment[..ack]);
        let _ = card.send(&frame[..total]);
        if headers_end == 0 {
            let mut index = 0usize;
            while index + 3 < received_bytes {
                if body[index] == b'\r'
                    && body[index + 1] == b'\n'
                    && body[index + 2] == b'\r'
                    && body[index + 3] == b'\n'
                {
                    headers_end = index + 4;
                    break;
                }
                index += 1;
            }
        }
        if headers_end != 0 {
            break;
        }
        if reply.flags & 0x01 != 0 {
            break;
        }
    }

    let mut text = abi::fmt::Buf::new();
    text.push_str("http: ")
        .push_u64(segments as u64)
        .push_str(" segments, ")
        .push_u64(received_bytes as u64)
        .push_str(" bytes, headers end at ")
        .push_u64(headers_end as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    if received_bytes > 0 {
        // The status line, which is the first line of the response and the one
        // fact a reader needs before anything else in it.
        let mut end = 0usize;
        while end + 1 < received_bytes && !(body[end] == b'\r' && body[end + 1] == b'\n') {
            end += 1;
        }
        let mut text = abi::fmt::Buf::new();
        text.push_str("http: status \"");
        for byte in body[..end].iter() {
            let byte = *byte;
            if byte >= 0x20 && byte < 0x7f {
                text.push_str(unsafe { core::str::from_utf8_unchecked(&[byte]) });
            }
        }
        text.push_str("\"\n");
        line(text.as_str().as_bytes());
    }

    // Close, the same way the other exchange does: our fin, then theirs.
    let fin = tcp_send_wait(card, mac, gateway_mac, our_ip, peer, 80, our_port, sequence, peer_sequence, 0x11, &mut frame, &mut segment);
    if let Some(reply) = fin {
        let mut text = abi::fmt::Buf::new();
        text.push_str("http: closed, flags ")
            .push_hex(reply.flags as u64)
            .push_str(", acknowledgement ")
            .push_u64(reply.acknowledgement as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
}

/// A TCP connection opened and closed, with every number checked: the
/// handshake's two acknowledgements and the close's two. Nothing is sent in
/// between, because a handshake that completes is the proof that the segment
/// path works and a payload would only add a second thing that could be wrong.
fn tcp_exchange(card: &mut Card, mac: [u8; 6], gateway_mac: [u8; 6], our_ip: [u8; 4], peer: [u8; 4], port: u16) {
    let our_port: u16 = 40000;
    let mut sequence: u32 = 1000;
    let mut frame = [0u8; BUFFER];
    let mut segment = [0u8; 20];

    let syn = tcp_send_wait(card, mac, gateway_mac, our_ip, peer, port, our_port, sequence, 0, 0x02, &mut frame, &mut segment);
    let syn = match syn {
        Some(syn) => syn,
        None => {
            line(b"net: tcp, no answer to the syn\n");
            return;
        }
    };
    let mut text = abi::fmt::Buf::new();
    text.push_str("net: tcp syn/ack flags ")
        .push_hex(syn.flags as u64)
        .push_str(", sequence ")
        .push_u64(syn.sequence as u64)
        .push_str(", acknowledgement ")
        .push_u64(syn.acknowledgement as u64)
        .push_str(", checksum ")
        .push_str(if syn.checksum_ok { "verifies" } else { "DOES NOT verify" })
        .push_str(if syn.flags & 0x12 == 0x12 && syn.acknowledgement == sequence + 1 {
            ", which completes the handshake"
        } else {
            ", which does NOT complete the handshake"
        })
        .push_str("\n");
    line(text.as_str().as_bytes());
    if syn.flags & 0x12 != 0x12 || syn.acknowledgement != sequence + 1 {
        return;
    }

    // The third segment of the handshake, then the close.
    sequence += 1;
    let peer_sequence = syn.sequence + 1;
    // The third segment is an acknowledgement on its own, and an
    // acknowledgement is never answered: that is what TCP does, not a fault.
    let length = tcp_segment(&mut segment, our_port, port, sequence, peer_sequence, 0x10);
    let total = ipv4_tcp(&mut frame, mac, gateway_mac, our_ip, peer, &segment[..length]);
    if !card.send(&frame[..total]) {
        line(b"net: tcp, the handshake's third segment was not transmitted\n");
        return;
    }
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("net: tcp established, acknowledging ")
            .push_u64(peer_sequence as u64)
            .push_str(" after their ")
            .push_u64(syn.sequence as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }

    // The payload. Twenty bytes with PSH and ACK, and the proof that they
    // arrived is the peer's own acknowledgement number: TCP acknowledges bytes,
    // not segments, so an acknowledgement of our sequence plus twenty says the
    // peer took all twenty.
    let payload = b"lubb says hello, 20\n";
    let payload_length = payload.len() as u32;
    let mut payload_segment = [0u8; 64];
    match tcp_send_payload(
        card,
        mac,
        gateway_mac,
        our_ip,
        peer,
        port,
        our_port,
        sequence,
        peer_sequence,
        0x18,
        payload,
        &mut frame,
        &mut payload_segment,
    ) {
        Some(reply) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: tcp payload ")
                .push_u64(payload_length as u64)
                .push_str(" bytes, reply flags ")
                .push_hex(reply.flags as u64)
                .push_str(", acknowledgement ")
                .push_u64(reply.acknowledgement as u64)
                .push_str(", checksum ")
                .push_str(if reply.checksum_ok { "verifies" } else { "DOES NOT verify" })
                .push_str(if reply.acknowledgement == sequence + payload_length {
                    ", which acknowledges every byte sent"
                } else if reply.flags & 0x04 != 0 {
                    ", and the peer reset the connection"
                } else {
                    ", which does NOT acknowledge the bytes"
                })
                .push_str("\n");
            line(text.as_str().as_bytes());
            if reply.acknowledgement == sequence + payload_length {
                sequence += payload_length;
            }
        }
        None => line(b"net: tcp payload, nothing came back\n"),
    }

    // Close: our fin, their fin and ack, our ack.
    let fin = tcp_send_wait(card, mac, gateway_mac, our_ip, peer, port, our_port, sequence, peer_sequence, 0x11, &mut frame, &mut segment);
    match fin {
        Some(reply) => {
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: tcp close, flags ")
                .push_hex(reply.flags as u64)
                .push_str(", sequence ")
                .push_u64(reply.sequence as u64)
                .push_str(", acknowledgement ")
                .push_u64(reply.acknowledgement as u64)
                .push_str(", checksum ")
                .push_str(if reply.checksum_ok { "verifies" } else { "DOES NOT verify" })
                .push_str(if reply.acknowledgement == sequence + 1 {
                    ", which acknowledges our fin\n"
                } else {
                    ", which does NOT acknowledge our fin\n"
                });
            line(text.as_str().as_bytes());
            if reply.acknowledgement == sequence && reply.flags & 0x01 != 0 {
                // Their fin crossed ours: it acknowledges our data and not our
                // fin, because it was already on the wire when our fin arrived.
                // The reply is an acknowledgement of their fin, and our own fin
                // is then sent again, since a fin the peer has not acknowledged
                // is a fin that may not have arrived.
                let _ = tcp_send_wait(
                    card,
                    mac,
                    gateway_mac,
                    our_ip,
                    peer,
                    port,
                    our_port,
                    sequence,
                    reply.sequence + 1,
                    0x10,
                    &mut frame,
                    &mut segment,
                );
                let again = tcp_send_wait(
                    card,
                    mac,
                    gateway_mac,
                    our_ip,
                    peer,
                    port,
                    our_port,
                    sequence,
                    reply.sequence + 1,
                    0x11,
                    &mut frame,
                    &mut segment,
                );
                match again {
                    Some(last) => {
                        let mut text = abi::fmt::Buf::new();
                        text.push_str("net: tcp simultaneous close, our fin again, flags ")
                            .push_hex(last.flags as u64)
                            .push_str(", acknowledgement ")
                            .push_u64(last.acknowledgement as u64)
                            .push_str(if last.acknowledgement == sequence + 1 {
                                ", which closes it\n"
                            } else {
                                ", which leaves it open\n"
                            });
                        line(text.as_str().as_bytes());
                    }
                    None => line(b"net: tcp simultaneous close, our second fin unanswered\n"),
                }
                return;
            }
            if reply.acknowledgement == sequence + 1 {
                // Our fin is acknowledged. Their fin is a separate segment and
                // the name server sends it when it has nothing more to say, so
                // wait for it rather than assume it.
                // Their fin may be one segment away or several: the peer
                // acknowledges our fin first and closes when it has nothing more
                // to say, and an acknowledgement on its own is not a close. Each
                // attempt sends an acknowledgement of our own, which is what a
                // peer waiting for one needs, and looks at what comes back.
                let mut closed = false;
                for attempt in 0..4u64 {
                    let theirs = tcp_send_wait(
                        card,
                        mac,
                        gateway_mac,
                        our_ip,
                        peer,
                        port,
                        our_port,
                        sequence + 1,
                        reply.sequence + 1,
                        0x10,
                        &mut frame,
                        &mut segment,
                    );
                    match theirs {
                        Some(fin) if fin.flags & 0x01 != 0 => {
                            let mut text = abi::fmt::Buf::new();
                            text.push_str("net: tcp closed by the peer, flags ")
                                .push_hex(fin.flags as u64)
                                .push_str(", sequence ")
                                .push_u64(fin.sequence as u64)
                                .push_str(", attempt ")
                                .push_u64(attempt)
                                .push_str("\n");
                            line(text.as_str().as_bytes());
                            let _ = tcp_send_wait(
                                card,
                                mac,
                                gateway_mac,
                                our_ip,
                                peer,
                                port,
                                our_port,
                                sequence + 2,
                                fin.sequence + 1,
                                0x10,
                                &mut frame,
                                &mut segment,
                            );
                            line(b"net: tcp closed, both sides acknowledged\n");
                            closed = true;
                            break;
                        }
                        Some(other) => {
                            let mut text = abi::fmt::Buf::new();
                            text.push_str("net: tcp, an acknowledgement and not a close, flags ")
                                .push_hex(other.flags as u64)
                                .push_str("\n");
                            line(text.as_str().as_bytes());
                        }
                        None => {
                            let mut text = abi::fmt::Buf::new();
                            text.push_str("net: tcp, their fin did not arrive on attempt ")
                                .push_u64(attempt)
                                .push_str("\n");
                            line(text.as_str().as_bytes());
                            break;
                        }
                    }
                }
                if !closed {
                    // Half-closed, and that is legal: our fin is acknowledged, so
                    // this side is closed, and a peer that has nothing more to say
                    // may keep its half open indefinitely. The emulator's own
                    // service does exactly that, which is why the four attempts
                    // above end here rather than in a close.
                    line(b"net: tcp, our fin acknowledged, the peer's half still open, which is legal\n");
                }
            }
        }
        None => line(b"net: tcp, the fin went unanswered\n"),
    }
}

/// One ICMP echo request to the gateway, with the reply checked rather than
/// trusted: the reply's own checksum has to verify, its sequence number has to
/// be ours, and the payload has to come back byte for byte.
fn ping(card: &mut Card, mac: [u8; 6], gateway_mac: [u8; 6], our_ip: [u8; 4]) {
    let payload = b"lubb ping 12";
    let mut icmp = [0u8; 20];
    icmp[0] = 8;
    icmp[4] = 0x4c;
    icmp[5] = 0x55;
    put_u16(&mut icmp, 6, 1);
    for index in 0..payload.len() {
        icmp[8 + index] = payload[index];
    }
    let sum = checksum(&icmp);
    put_u16(&mut icmp, 2, sum);
    let mut frame = [0u8; BUFFER];
    let total = ipv4_icmp(&mut frame, mac, gateway_mac, our_ip, GATEWAY_IP, &icmp);
    let mut text = abi::fmt::Buf::new();
    text.push_str("net: icmp echo request, checksum ")
        .push_hex(sum as u64)
        .push_str(", ")
        .push_u64(total as u64)
        .push_str(" bytes\n");
    line(text.as_str().as_bytes());
    if !card.send(&frame[..total]) {
        line(b"net: the echo request was not transmitted\n");
        return;
    }
    // The gateway may resolve our address first: answer any arp request for it
    // and keep waiting for the echo.
    for _ in 0..8 {
        let length = match card.receive(&mut frame, 4_000_000) {
            Some(length) => length,
            None => break,
        };
        if length >= 42 && get_u16(&frame, 12) == 0x0806 && get_u16(&frame, 20) == 1 {
            let mut asker = [0u8; 6];
            asker.copy_from_slice(&frame[22..28]);
            let mut asker_ip = [0u8; 4];
            asker_ip.copy_from_slice(&frame[28..32]);
            let answer = arp_reply(mac, our_ip, asker, asker_ip);
            card.send(&answer);
            continue;
        }
        if length >= 42 && frame[23] == 1 {
            hex_rows("net: echo", &frame[..length.min(64)]);
            let reply_sum = checksum(&frame[34..length]);
            let sequence = get_u16(&frame, 40);
            let mut same = length >= 42 + payload.len();
            if same {
                for index in 0..payload.len() {
                    if frame[42 + index] != payload[index] {
                        same = false;
                    }
                }
            }
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: icmp reply type ")
                .push_u64(frame[34] as u64)
                .push_str(", sequence ")
                .push_u64(sequence as u64)
                .push_str(", checksum ")
                .push_str(if reply_sum == 0 {
                    "verifies"
                } else {
                    "DOES NOT verify"
                })
                .push_str(", payload ")
                .push_str(if same { "comes back unchanged" } else { "DIFFERS" })
                .push_str("\n");
            line(text.as_str().as_bytes());
            return;
        }
    }
    line(b"net: the echo request was not answered\n");
}

struct Card {
    window: usize,
    mac: [u8; 6],
    tx_ring: usize,
    tx_buffer: usize,
    tx_next: usize,
    rx_ring: usize,
    rx_buffers: [usize; DESCRIPTORS],
    /// The descriptor the receive path looks at next. Frames are taken in the
    /// order the card wrote them, which is the only order that keeps a byte
    /// stream a byte stream across the end of the ring.
    rx_next: usize,
}

impl Card {
    fn read(&self, offset: usize) -> u32 {
        // SAFETY: the window maps the card's registers, cache off, and every
        // offset used here is inside it.
        unsafe { core::ptr::read_volatile((self.window + offset) as *const u32) }
    }

    fn write(&self, offset: usize, value: u32) {
        // SAFETY: as read.
        unsafe { core::ptr::write_volatile((self.window + offset) as *mut u32, value) }
    }

    /// One frame out: the buffer written and flushed, then the tail moved, then
    /// the card asked whether it took it.
    fn send(&mut self, frame: &[u8]) -> bool {
        // SAFETY: the buffer is a frame the kernel owns.
        unsafe {
            let target = crate::memory::direct(self.tx_buffer);
            for index in 0..frame.len() {
                core::ptr::write_volatile(target.add(index), frame[index]);
            }
        }
        crate::memory::flush_lines(self.tx_buffer, frame.len());
        let slot = self.tx_next % DESCRIPTORS;
        // SAFETY: the ring is a frame the kernel owns and holds eight
        // descriptors of sixteen bytes.
        unsafe {
            let descriptor = crate::memory::direct(self.tx_ring).add(slot * 16);
            core::ptr::write_volatile(descriptor as *mut u64, self.tx_buffer as u64);
            core::ptr::write_volatile(descriptor.add(8) as *mut u16, frame.len() as u16);
            // Command is byte eleven, status byte twelve.
            core::ptr::write_volatile(descriptor.add(11), 0x0b);
            core::ptr::write_volatile(descriptor.add(12), 0x00);
        }
        crate::memory::flush_lines(self.tx_ring + slot * 16, 16);
        self.tx_next = slot + 1;
        self.write(TDT, ((slot + 1) % DESCRIPTORS) as u32);
        let mut polls = 0u64;
        while polls < 4_000_000 {
            // SAFETY: the ring is the kernel's own frame.
            let status = unsafe {
                core::ptr::read_volatile(crate::memory::direct(self.tx_ring).add(slot * 16 + 12))
            };
            if status & 1 != 0 {
                return true;
            }
            polls += 1;
        }
        false
    }

    /// One frame in, from the ring the card fills. Returns the length and
    /// leaves the bytes in `out`.
    ///
    /// Two things here are the difference between a stream and a pile of
    /// frames. Frames are taken in the order the card wrote them, so a frame in
    /// descriptor seven is delivered before one in descriptor zero. And the tail
    /// is moved past every descriptor that still holds a frame, because the tail
    /// is the first descriptor the card may write to: pointing it back at the
    /// descriptor just consumed hands the card the next queued frame as scratch
    /// and destroys it.
    ///
    /// That is what happened to the third segment of a TLS flight. The card had
    /// queued two frames while the client was chewing through the first one, and
    /// the tail went back one descriptor instead of forward two. The record
    /// arrived 1055 bytes short, the client waited, the peer retransmitted the
    /// start of the flight, and the handshake failed with a tag computed over
    /// the wrong bytes - a MAC failure with the key schedule entirely innocent.
    fn receive(&mut self, out: &mut [u8], passes: u64) -> Option<usize> {
        let mut waited = 0u64;
        while waited < passes {
            let index = self.rx_next;
            // SAFETY: the ring is the kernel's own frame.
            let status = unsafe {
                core::ptr::read_volatile(crate::memory::direct(self.rx_ring).add(index * 16 + 12))
            };
            if status & 1 == 0 {
                waited += 1;
                continue;
            }
            // SAFETY: as above; the length is the descriptor's second word.
            let length = unsafe {
                core::ptr::read_volatile(
                    crate::memory::direct(self.rx_ring).add(index * 16 + 8) as *const u16,
                )
            } as usize;
            let length = length.min(BUFFER);
            if length > out.len() {
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: a frame of ")
                    .push_u64(length as u64)
                    .push_str(" bytes does not fit a buffer of ")
                    .push_u64(out.len() as u64)
                    .push_str(", dropped whole\n");
                line(said.as_str().as_bytes());
            }
            let take = length.min(out.len());
            crate::memory::flush_lines(self.rx_buffers[index], take);
            // SAFETY: the buffer is a frame the kernel owns and the length
            // was clamped to it and to the caller's slice.
            unsafe {
                let source = crate::memory::direct(self.rx_buffers[index]);
                for offset in 0..take {
                    out[offset] = core::ptr::read_volatile(source.add(offset));
                }
            }
            // Hand the descriptor back so the ring keeps working.
            // SAFETY: the ring is the kernel's own frame.
            unsafe {
                core::ptr::write_volatile(
                    crate::memory::direct(self.rx_ring).add(index * 16 + 12),
                    0,
                );
            }
            crate::memory::flush_lines(self.rx_ring, DESCRIPTORS * 16);
            self.rx_next = (index + 1) % DESCRIPTORS;
            // The tail is the last descriptor the card may write to, and it goes
            // one behind the read cursor: everything from the card's head round
            // to there is free, and everything from the cursor onward is a frame
            // that has not been read yet. The ring is brought up with the tail on
            // the last descriptor, which is the same rule with nothing read yet.
            //
            // A tail set to the first *free* descriptor instead was measured to
            // stop the card dead: with the ring drained that leaves the head and
            // the tail equal and no descriptor the card may write to, and the
            // next boot could not open a connection at all.
            self.write(RDT, ((self.rx_next + DESCRIPTORS - 1) % DESCRIPTORS) as u32);
            return Some(take);
        }
        None
    }
}

/// The payload of a UDP datagram in an ethernet frame, with where it came from.
fn udp_of(frame: &[u8], length: usize) -> Option<(usize, usize, [u8; 4], u16, u16)> {
    if length < 42 || get_u16(frame, 12) != 0x0800 || frame[23] != 17 {
        return None;
    }
    let header = ((frame[14] & 0xf) as usize) * 4;
    let start = 14 + header + 8;
    if start > length {
        return None;
    }
    let mut source = [0u8; 4];
    source.copy_from_slice(&frame[26..30]);
    Some((start, length - start, source, get_u16(frame, 34), get_u16(frame, 36)))
}

/// Where a TCP segment's payload is in the frame, and how long it is. A segment
/// with no payload is a length of zero and not an error: an acknowledgement is
/// a segment with nothing in it.
fn payload_of(frame: &[u8], length: usize) -> Option<(usize, usize)> {
    if length < 54 || get_u16(frame, 12) != 0x0800 || frame[23] != 6 {
        return None;
    }
    let header = ((frame[14] & 0xf) as usize) * 4;
    let tcp = 14 + header;
    if tcp + 20 > length {
        return None;
    }
    let data_offset = ((frame[tcp + 12] >> 4) as usize) * 4;
    let start = tcp + data_offset;
    let end = 14 + get_u16(frame, 16) as usize;
    if start > end || end > length {
        return Some((start.min(length), 0));
    }
    Some((start, end - start))
}

/// Finds a DHCP option's value.
fn option<'a>(message: &'a [u8], wanted: u8) -> Option<&'a [u8]> {
    let mut at = 240;
    while at + 1 < message.len() {
        let code = message[at];
        if code == 255 {
            return None;
        }
        if code == 0 {
            at += 1;
            continue;
        }
        let length = message[at + 1] as usize;
        if at + 2 + length > message.len() {
            return None;
        }
        if code == wanted {
            return Some(&message[at + 2..at + 2 + length]);
        }
        at += 2 + length;
    }
    None
}

/// Brings the card up, sends one ARP request, then takes a DHCP lease.
pub fn start(bar: u64) {
    if bar == 0 {
        line(b"net: no card to bring up\n");
        return;
    }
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
    let low = unsafe { core::ptr::read_volatile((window + RAL) as *const u32) };
    let high = unsafe { core::ptr::read_volatile((window + RAH) as *const u32) };
    let mut mac = [0u8; 6];
    for index in 0..4 {
        mac[index] = (low >> (index * 8)) as u8;
    }
    for index in 0..2 {
        mac[4 + index] = (high >> (index * 8)) as u8;
    }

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

    let mut card = Card {
        window,
        mac,
        tx_ring,
        tx_buffer,
        tx_next: 0,
        rx_ring,
        rx_buffers,
        rx_next: 0,
    };

    // The receive descriptors point at their buffers; the frames came back
    // zeroed, so the status words start at zero, which is what the card wants.
    for index in 0..DESCRIPTORS {
        // SAFETY: the ring is a frame the kernel owns.
        unsafe {
            let descriptor = crate::memory::direct(rx_ring).add(index * 16);
            core::ptr::write_volatile(descriptor as *mut u64, rx_buffers[index] as u64);
        }
    }
    crate::memory::flush_lines(rx_ring, DESCRIPTORS * 16);

    // Receive: enable, broadcast, unicast and multicast accepted, strip the crc,
    // 2048-byte buffers.
    card.write(RDBAL, rx_ring as u32);
    card.write(RDBAH, 0);
    card.write(RDLEN, (DESCRIPTORS * 16) as u32);
    card.write(RDH, 0);
    card.write(RDT, (DESCRIPTORS - 1) as u32);
    card.write(RCTL, 0x2 | 0x4 | 0x8 | 0x10 | 0x8000 | (1 << 26));

    // Transmit: enable, pad short frames, collision threshold and distance.
    card.write(TDBAL, tx_ring as u32);
    card.write(TDBAH, 0);
    card.write(TDLEN, (DESCRIPTORS * 16) as u32);
    card.write(TDH, 0);
    card.write(TDT, 0);
    card.write(TCTL, 0x2 | 0x8 | 0x100 | 0x40000);

    let mut text = abi::fmt::Buf::new();
    text.push_str("net: rings up, ")
        .push_u64(DESCRIPTORS as u64)
        .push_str(" descriptors of 16 bytes, buffers of ")
        .push_u64(BUFFER as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    // The fit check replaces the hand-written chain wholesale when it is asked
    // for, on this same card in this same boot, so the two stacks' numbers are
    // measured under the same conditions.
    #[cfg(feature = "smoltcp-net")]
    {
        fit::run(&mut card);
        // The card is held for programs on this path too. With the feature on,
        // a program's connect belongs to smoltcp, and smoltcp needs the card
        // reachable from the syscall path - which is what holding it means. The
        // hand-written chain below does not run: one live path to the card.
        hold(Network {
            card,
            mac,
            gateway_mac: [0, 0, 0, 0, 0, 0],
            our_ip: [0, 0, 0, 0],
        });
        return;
    }

    // When the card started answering, so every later stage can be timed from
    // the same instant the fit check times from.
    let opened = crate::boot::rdtsc();

    // The first exchange: ask who has the gateway, and see who answers.
    let request = arp_request(mac, [0, 0, 0, 0], GATEWAY_IP);
    hex_rows("net: tx", &request);
    let mut answered = false;
    let mut gateway_mac = [0u8; 6];
    if card.send(&request) {
        let mut frame = [0u8; BUFFER];
        match card.receive(&mut frame, 4_000_000) {
            Some(length) => {
                let mut text = abi::fmt::Buf::new();
                text.push_str("net: received ")
                    .push_u64(length as u64)
                    .push_str(" bytes\n");
                line(text.as_str().as_bytes());
                hex_rows("net: rx", &frame[..length]);
                if length >= 42 && get_u16(&frame, 12) == 0x0806 && get_u16(&frame, 20) == 2 {
                    let mut sender = [0u8; 4];
                    sender.copy_from_slice(&frame[28..32]);
                    gateway_mac.copy_from_slice(&frame[22..28]);
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("net: arp reply from ")
                        .push_str(ip_text(sender).as_str())
                        .push_str(if sender == GATEWAY_IP {
                            ", which answers the request"
                        } else {
                            ", which does NOT answer the request"
                        })
                        .push_str("\n");
                    line(text.as_str().as_bytes());
                    answered = sender == GATEWAY_IP;
                }
            }
            None => line(b"net: nothing came back from the arp request\n"),
        }
    } else {
        line(b"net: the arp request was not transmitted\n");
    }
    if !answered {
        return;
    }

    // DHCP: discover, offer, request, acknowledge. The address we ask for is
    // the one the offer names, and the server is the one that offered.
    let xid = 0x4c55_4242;
    let mut payload = [0u8; 300];
    let mut frame = [0u8; BUFFER];
    let length = dhcp_message(&mut payload, 1, mac, xid, None, None);
    let total = ipv4_udp(
        &mut frame,
        mac,
        [0xff; 6],
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        68,
        67,
        &payload[..length],
    );
    let mut text = abi::fmt::Buf::new();
    text.push_str("net: discover ")
        .push_u64(total as u64)
        .push_str(" bytes, ipv4 checksum ")
        .push_hex(get_u16(&frame, 24) as u64)
        .push_str(", udp checksum ")
        .push_hex(get_u16(&frame, 40) as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    if !card.send(&frame[..total]) {
        line(b"net: the dhcp discover was not transmitted\n");
        return;
    }
    line(b"net: dhcp discover sent\n");

    let mut offered: Option<[u8; 4]> = None;
    let mut server: Option<[u8; 4]> = None;
    let mut mask: Option<[u8; 4]> = None;
    let mut router: Option<[u8; 4]> = None;
    let mut dns: Option<[u8; 4]> = None;

    let mut tries = 0;
    while tries < 8 && offered.is_none() {
        tries += 1;
        match card.receive(&mut frame, 4_000_000) {
            None => break,
            Some(received) => {
                let mut seen = abi::fmt::Buf::new();
                seen.push_str("net: while waiting, a frame of ")
                    .push_u64(received as u64)
                    .push_str(" bytes, ethertype ")
                    .push_hex(get_u16(&frame, 12) as u64)
                    .push_str("\n");
                line(seen.as_str().as_bytes());
                hex_rows("net: during", &frame[..received.min(64)]);
                let parsed = udp_of(&frame, received);
                if let Some((start, size, source, from_port, to_port)) = parsed {
                    let message = &frame[start..start + size];
                    if message.len() >= 240 && get_u32(message, 4) == xid {
                        // The reply's own checksums are checked rather than
                        // trusted: a correct message sums to zero.
                        let ip_ok = checksum(&frame[14..14 + ((frame[14] & 0xf) as usize) * 4]) == 0;
                        let mut text = abi::fmt::Buf::new();
                        text.push_str("net: dhcp from ")
                            .push_str(ip_text(source).as_str())
                            .push_str(" port ")
                            .push_u64(from_port as u64)
                            .push_str(" to ")
                            .push_u64(to_port as u64)
                            .push_str(", ipv4 header checksum ")
                            .push_str(if ip_ok { "verifies" } else { "DOES NOT verify" })
                            .push_str("\n");
                        line(text.as_str().as_bytes());
                        if let Some(kind) = option(message, 53) {
                            let kind = kind[0];
                            let mut text = abi::fmt::Buf::new();
                            text.push_str("net: dhcp message type ")
                                .push_u64(kind as u64)
                                .push_str("\n");
                            line(text.as_str().as_bytes());
                            if kind == 2 {
                                let mut address = [0u8; 4];
                                address.copy_from_slice(&message[16..20]);
                                offered = Some(address);
                                if let Some(id) = option(message, 54) {
                                    let mut value = [0u8; 4];
                                    value.copy_from_slice(&id[0..4]);
                                    server = Some(value);
                                }
                                if let Some(value) = option(message, 1) {
                                    let mut value4 = [0u8; 4];
                                    value4.copy_from_slice(&value[0..4]);
                                    mask = Some(value4);
                                }
                                if let Some(value) = option(message, 3) {
                                    let mut value4 = [0u8; 4];
                                    value4.copy_from_slice(&value[0..4]);
                                    router = Some(value4);
                                }
                                if let Some(value) = option(message, 6) {
                                    let mut value4 = [0u8; 4];
                                    value4.copy_from_slice(&value[0..4]);
                                    dns = Some(value4);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let address = match offered {
        Some(address) => address,
        None => {
            line(b"net: no dhcp offer arrived\n");
            // An echo request, which needs no lease: if this is answered the
            // card and the wire are fine and the silence is the server's.
            let mut icmp = [0u8; 20];
            icmp[0] = 8;
            icmp[4] = 0x4c;
            icmp[5] = 0x55;
            put_u16(&mut icmp, 6, 1);
            for index in 0..12 {
                icmp[8 + index] = b"lubb ping 12"[index];
            }
            let sum = checksum(&icmp);
            put_u16(&mut icmp, 2, sum);
            let total = ipv4_icmp(
                &mut frame,
                mac,
                gateway_mac,
                [10, 0, 2, 15],
                GATEWAY_IP,
                &icmp,
            );
            let mut text = abi::fmt::Buf::new();
            text.push_str("net: icmp echo request, checksum ")
                .push_hex(sum as u64)
                .push_str(", ")
                .push_u64(total as u64)
                .push_str(" bytes\n");
            line(text.as_str().as_bytes());
            if card.send(&frame[..total]) {
                // The gateway resolves our address before it answers, so an ARP
                // request for us can arrive first: answer it and keep waiting.
                let mut answered_arp = 0u64;
                let mut replied: Option<usize> = None;
                for _ in 0..8 {
                    let length = match card.receive(&mut frame, 4_000_000) {
                        Some(length) => length,
                        None => break,
                    };
                    if length >= 42 && get_u16(&frame, 12) == 0x0806 && get_u16(&frame, 20) == 1 {
                        let mut asked = [0u8; 4];
                        asked.copy_from_slice(&frame[38..42]);
                        let mut asker = [0u8; 6];
                        asker.copy_from_slice(&frame[22..28]);
                        let mut asker_ip = [0u8; 4];
                        asker_ip.copy_from_slice(&frame[28..32]);
                        let answer = arp_reply(mac, [10, 0, 2, 15], asker, asker_ip);
                        if card.send(&answer) {
                            answered_arp += 1;
                        }
                        let _ = asked;
                        continue;
                    }
                    replied = Some(length);
                    break;
                }
                if answered_arp > 0 {
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("net: answered ")
                        .push_u64(answered_arp)
                        .push_str(" arp requests for our own address\n");
                    line(text.as_str().as_bytes());
                }
                if let Some(length) = replied {
                    hex_rows("net: echo", &frame[..length.min(64)]);
                    if length >= 42 && frame[23] == 1 {
                        let reply_sum = checksum(&frame[34..length]);
                        let mut text = abi::fmt::Buf::new();
                        text.push_str("net: icmp reply type ")
                            .push_u64(frame[34] as u64)
                            .push_str(", sequence ")
                            .push_u64(get_u16(&frame, 40) as u64)
                            .push_str(", checksum ")
                            .push_str(if reply_sum == 0 {
                                "verifies"
                            } else {
                                "DOES NOT verify"
                            })
                            .push_str("\n");
                        line(text.as_str().as_bytes());
                    }
                } else {
                    line(b"net: the echo request was not answered\n");
                }
            }
            // A second question, to tell a silent server from a card that
            // stopped transmitting after its first frame.
            let probe = arp_request(mac, [0, 0, 0, 0], DNS_IP);
            if card.send(&probe) {
                line(b"net: a second arp request went out\n");
                if let Some(length) = card.receive(&mut frame, 4_000_000) {
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("net: and ")
                        .push_u64(length as u64)
                        .push_str(" bytes came back, ethertype ")
                        .push_hex(get_u16(&frame, 12) as u64)
                        .push_str("\n");
                    line(text.as_str().as_bytes());
                } else {
                    line(b"net: and nothing came back to the second request\n");
                }
            }
            return;
        }
    };
    let mut text = abi::fmt::Buf::new();
    text.push_str("net: dhcp offer ")
        .push_str(ip_text(address).as_str());
    if let Some(value) = mask {
        text.push_str(" mask ").push_str(ip_text(value).as_str());
    }
    if let Some(value) = router {
        text.push_str(" router ").push_str(ip_text(value).as_str());
    }
    if let Some(value) = dns {
        text.push_str(" dns ").push_str(ip_text(value).as_str());
    }
    text.push_str("\n");
    line(text.as_str().as_bytes());

    // Request it, then wait for the acknowledgement.
    let length = dhcp_message(&mut payload, 3, mac, xid, Some(address), server);
    let total = ipv4_udp(
        &mut frame,
        mac,
        [0xff; 6],
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        68,
        67,
        &payload[..length],
    );
    if !card.send(&frame[..total]) {
        line(b"net: the dhcp request was not transmitted\n");
        return;
    }
    line(b"net: dhcp request sent\n");

    let mut tries = 0;
    while tries < 8 {
        tries += 1;
        match card.receive(&mut frame, 4_000_000) {
            None => break,
            Some(received) => {
                if let Some((start, size, _, _, _)) = udp_of(&frame, received) {
                    let message = &frame[start..start + size];
                    if message.len() >= 240 && get_u32(message, 4) == xid {
                        if let Some(kind) = option(message, 53) {
                            let kind = kind[0];
                            if kind == 5 {
                                let mut text = abi::fmt::Buf::new();
                                text.push_str("net: dhcp acknowledged ")
                                    .push_str(ip_text(address).as_str())
                                    .push_str(", our address is ours\n");
                                text.push_str(", ")
                                    .push_u64(milliseconds(crate::boot::rdtsc() - opened))
                                    .push_str(" ms after the card came up\n");
                                line(text.as_str().as_bytes());
                                crate::machine::set_network(address, GATEWAY_IP);
                                ping(&mut card, mac, gateway_mac, address);
                                // The name server answers on tcp 53 as well as
                                // udp, which makes it the one port on this
                                // network that will complete a handshake.
                                tcp_exchange(&mut card, mac, gateway_mac, address, DNS_IP, 53);
                                let asked = crate::boot::rdtsc();
                                if let Some(server) = dns_query(&mut card, mac, gateway_mac, address, b"example.com") {
                                    let mut text = abi::fmt::Buf::new();
                                    text.push_str("net: dns answered in ")
                                        .push_u64(milliseconds(crate::boot::rdtsc() - asked))
                                        .push_str(" ms\n");
                                    line(text.as_str().as_bytes());
                                    let fetched = crate::boot::rdtsc();
                                    http_get(&mut card, mac, gateway_mac, address, server, b"example.com");
                                    let mut text = abi::fmt::Buf::new();
                                    text.push_str("net: http finished in ")
                                        .push_u64(milliseconds(crate::boot::rdtsc() - fetched))
                                        .push_str(" ms\n");
                                    line(text.as_str().as_bytes());
                                }
                                // The card does not disappear when this chain
                                // ends. It is held here so a program can hold a
                                // connection later, and the boot chain becomes
                                // the first client instead of the only one.
                                hold(Network {
                                    card,
                                    mac,
                                    gateway_mac,
                                    our_ip: address,
                                });
                                return;
                            }
                            if kind == 6 {
                                line(b"net: dhcp refused the request\n");
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
    line(b"net: no dhcp acknowledgement arrived\n");
}

fn get_u32(source: &[u8], offset: usize) -> u32 {
    ((source[offset] as u32) << 24)
        | ((source[offset + 1] as u32) << 16)
        | ((source[offset + 2] as u32) << 8)
        | source[offset + 3] as u32
}

/// The network after boot: the card, the addresses it was given, and - in the
/// next step - the connections a program holds.
///
/// It exists because the boot chain used to end with `return` and take the card
/// with it, which made the network a thing that happened once rather than a
/// thing a program can use. Keeping it is the first half of that change; the
/// syscalls are the second, and docs/sockets.md says what shape they take.
pub struct Network {
    card: Card,
    mac: [u8; 6],
    gateway_mac: [u8; 6],
    our_ip: [u8; 4],
}

/// Written once, at the end of the boot chain, before any program runs.
static mut NETWORK: Option<Network> = None;

/// Say a line from outside this module, on the same serial channel and with the
/// same framing as everything else here. The syscall layer is where a program's
/// request arrives, and a refusal there has to be readable here.
pub fn announce(text: &[u8]) {
    line(text);
}

fn hold(network: Network) {
    // SAFETY: this runs once on the boot path, on one core, before ring 3
    // starts, and nothing else writes it.
    unsafe {
        NETWORK = Some(network);
    }
    line(b"net: the card is held after boot, so a program can hold a connection\n");
}

/// The network, for a caller that needs it. `None` before the chain has run and
/// on a machine with no card, which is the honest answer in both cases.
impl Network {
    /// The card, for a caller that drives it with another stack. The syscall
    /// path is the only caller: with the smoltcp feature on, a program's
    /// connect belongs to smoltcp and needs the card itself, not the
    /// hand-written stack's view of it.
    pub fn card(&mut self) -> &mut Card {
        &mut self.card
    }

    /// A program's connect, with smoltcp doing the work. Here rather than in
    /// the syscall layer so the card never leaves this module. The connection
    /// object is the same one the hand-written path returns, because the IPC
    /// layer hands it to the program the same way - only the owner differs.
    #[cfg(feature = "smoltcp-net")]
    pub fn connect_for_program(&mut self, name: &str, port: u16) -> Option<Connection> {
        program::connect(&mut self.card, name, port)?;
        let (peer, port) = program::peer()?;
        Some(Connection {
            peer,
            port,
            our_port: 0,
            smoltcp: true,
            sequence: 0,
            acknowledgement: 0,
            pending: [0; 2048],
            pending_at: 0,
            pending_length: 0,
        })
    }

    /// The program gave its connection up: send the FIN and stop holding the
    /// socket. Without this the process's handle table filled with connections
    /// nothing would ever use again, and the third connection of a boot could
    /// not be installed at all (it came back EAGAIN, the table's NoRoom).
    #[cfg(feature = "smoltcp-net")]
    pub fn close_for_program(&mut self) -> bool {
        program::close(&mut self.card)
    }
}

pub fn with_network<R>(body: impl FnOnce(&mut Network) -> R) -> Option<R> {
    // SAFETY: written once before ring 3 and read only from the syscall path,
    // on one core. A second writer would be a second boot.
    unsafe { NETWORK.as_mut().map(body) }
}

/// A connection a program holds: the peer, the ports, and where the two
/// sequence numbers have got to. The handshake is the one the boot chain
/// already performs; what is new is that the result is an object rather than a
/// run of prints.
pub struct Connection {
    pub peer: [u8; 4],
    pub port: u16,
    pub our_port: u16,
    /// Which stack owns this connection. True means smoltcp holds it, in the
    /// program module, and the sequence numbers below are not used: the fields
    /// stay until step three deletes the hand-written path that needs them.
    pub smoltcp: bool,
    sequence: u32,
    acknowledgement: u32,
    /// Bytes that arrived while the connection was waiting for something else.
    /// A send waits for its acknowledgement, and the peer's first data segment
    /// often carries that acknowledgement: throwing the data away there is how
    /// a TLS handshake stalls with the ServerHello already on the wire.
    pending: [u8; 2048],
    pending_at: usize,
    pending_length: usize,
}

impl Network {
    /// The address a name resolves to, through the same question the boot chain
    /// asks. A name that does not resolve is `None`, which is an answer.
    pub fn resolve(&mut self, name: &[u8]) -> Option<[u8; 4]> {
        dns_query(&mut self.card, self.mac, self.gateway_mac, self.our_ip, name)
    }

    /// Read what the peer has sent, if anything is waiting. `None` is "nothing
    /// yet" and is not an error: a program polls, because blocking here would
    /// stop the frame loop the desktop is drawn from.
    pub fn receive(&mut self, connection: &mut Connection, out: &mut [u8]) -> Option<usize> {
        #[cfg(feature = "smoltcp-net")]
        if connection.smoltcp {
            return program::receive(&mut self.card, out);
        }
        // What is already in hand comes first: a segment that arrived with an
        // acknowledgement was kept, and a caller asking for five bytes of a
        // record header must get them from there.
        if connection.pending_at < connection.pending_length {
            let available = connection.pending_length - connection.pending_at;
            let take = available.min(out.len());
            out[..take].copy_from_slice(
                &connection.pending[connection.pending_at..connection.pending_at + take],
            );
            connection.pending_at += take;
            if connection.pending_at == connection.pending_length {
                connection.pending_at = 0;
                connection.pending_length = 0;
            }
            return Some(take);
        }
        let mut frame = [0u8; BUFFER];
        // A bounded wait, not a spin: a program that polls in a tight loop
        // burns its retries before the reply has crossed the wire, which is what
        // the first ring-3 fetch did - two thousand reads, no bytes, five
        // milliseconds. Twenty milliseconds is long enough for a local network
        // and short enough that a frame loop still paints.
        let started = crate::boot::rdtsc();
        let budget = 20 * TICKS_PER_MILLISECOND;
        loop {
            if crate::boot::rdtsc() - started > budget {
                return None;
            }
            let received = match self.card.receive(&mut frame, 4_000_000) {
                Some(received) => received,
                None => continue,
            };
            let Some(segment) = segment_of(&frame, received) else {
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: a frame of ")
                    .push_u64(received as u64)
                    .push_str(" bytes that is not a tcp segment\n");
                line(said.as_str().as_bytes());
                continue;
            };
            {
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: rx ")
                    .push_u64(segment.source_port as u64)
                    .push_str(" -> ")
                    .push_u64(segment.target_port as u64)
                    .push_str(" flags ")
                    .push_hex(segment.flags as u64)
                    .push_str(" seq ")
                    .push_u64(segment.sequence as u64)
                    .push_str("\n");
                line(said.as_str().as_bytes());
            }
            if segment.source_port != connection.port || segment.target_port != connection.our_port {
                continue;
            }
            let Some((start, size)) = payload_of(&frame, received) else {
                line(b"net: a tcp segment with no payload at all\n");
                continue;
            };
            {
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: payload ")
                    .push_u64(size as u64)
                    .push_str(" bytes at ")
                    .push_u64(start as u64)
                    .push_str(" in a frame of ")
                    .push_u64(received as u64)
                    .push_str("\n");
                line(said.as_str().as_bytes());
            }
            if size == 0 {
                continue;
            }
            if segment.sequence != connection.acknowledgement {
                // Bytes already read, or a segment from beyond a gap. Neither
                // can go into the stream where they arrive: one is a repeat,
                // the other would leave a hole. Acknowledging the last byte we
                // do hold is the answer to both - it stops the peer resending
                // what we have and asks for what is missing - and it is the
                // reason a duplicated flight cannot poison the stream.
                let mut said = abi::fmt::Buf::new();
                said.push_str("net: out of order, seq ")
                    .push_u64(segment.sequence as u64)
                    .push_str(" where the stream is at ")
                    .push_u64(connection.acknowledgement as u64)
                    .push_str(", acknowledged and dropped\n");
                line(said.as_str().as_bytes());
                self.acknowledge(connection);
                continue;
            }
            let take = size.min(out.len());
            out[..take].copy_from_slice(&frame[start..start + take]);
            connection.acknowledgement = segment.sequence.wrapping_add(size as u32);
            if size > take {
                // The rest of the record is kept for the next read instead of
                // being acknowledged and forgotten.
                let rest = (size - take).min(connection.pending.len());
                connection.pending[..rest].copy_from_slice(&frame[start + take..start + take + rest]);
                connection.pending_at = 0;
                connection.pending_length = rest;
            }
            // The peer is told what arrived before the program has finished
            // reading it. A flight of three segments is not a flight a peer
            // resends when the first one is acknowledged, and a record half read
            // is a record a peer has no reason to complete: the client was
            // waiting 1055 bytes that had arrived, been acknowledged by nobody,
            // and been overwritten in the ring.
            self.acknowledge(connection);
            return Some(take);
        }
    }

    /// A bare acknowledgement: our sequence where it is, the peer's where their
    /// bytes have got to. A segment that carries data and nothing of ours is
    /// answered with one of these, because TCP has no other way to say
    /// "received".
    fn acknowledge(&mut self, connection: &mut Connection) -> bool {
        let mut frame = [0u8; BUFFER];
        let mut segment = [0u8; 20];
        let length = tcp_segment(
            &mut segment,
            connection.our_port,
            connection.port,
            connection.sequence,
            connection.acknowledgement,
            0x10,
        );
        let total = ipv4_tcp(
            &mut frame,
            self.mac,
            self.gateway_mac,
            self.our_ip,
            connection.peer,
            &segment[..length],
        );
        {
            let mut said = abi::fmt::Buf::new();
            said.push_str("net: ack up to ")
                .push_u64(connection.acknowledgement as u64)
                .push_str("\n");
            line(said.as_str().as_bytes());
        }
        self.card.send(&frame[..total])
    }

    /// What the card's rings think they are doing. Four numbers, because the
    /// difference between "the segment never left" and "the answer never came"
    /// is exactly the difference between these four moving and not.
    pub fn report_rings(&self, when: &str) {
        let mut said = abi::fmt::Buf::new();
        said.push_str("net: rings ")
            .push_str(when)
            .push_str(" td h/t ")
            .push_u64(self.card.read(TDH) as u64)
            .push_str("/")
            .push_u64(self.card.read(TDT) as u64)
            .push_str(" rd h/t ")
            .push_u64(self.card.read(RDH) as u64)
            .push_str("/")
            .push_u64(self.card.read(RDT) as u64)
            .push_str("\n");
        line(said.as_str().as_bytes());
    }

    /// Open a connection: SYN, the peer's SYN/ACK, and our acknowledgement of
    /// it. Everything the handshake needs is checked, and a handshake that does
    /// not complete is a refusal rather than a connection that looks open.
    pub fn connect(&mut self, peer: [u8; 4], port: u16, our_port: u16) -> Option<Connection> {
        let mut frame = [0u8; BUFFER];
        let mut segment = [0u8; 20];
        let sequence: u32 = 1000;
        // Three attempts, because the first SYN of a boot can be lost: the card
        // has just finished the boot chain's own exchange and the first frame a
        // program sends is sometimes the one that goes missing. One lost
        // handshake is not a refusal, and a program that cannot tell the two
        // apart will retry in the wrong place.
        let mut answered = None;
        for _ in 0..3 {
            answered = tcp_send_wait(
                &mut self.card,
                self.mac,
                self.gateway_mac,
                self.our_ip,
                peer,
                port,
                our_port,
                sequence,
                0,
                0x02,
                &mut frame,
                &mut segment,
            );
            if answered.is_some() {
                break;
            }
        }
        let syn = match answered {
            Some(syn) => syn,
            None => {
                line(b"net: no answer to the syn from a program's connection\n");
                return None;
            }
        };
        let mut said = abi::fmt::Buf::new();
        said.push_str("net: syn/ack flags ")
            .push_hex(syn.flags as u64)
            .push_str(", sequence ")
            .push_u64(syn.sequence as u64)
            .push_str(", acknowledgement ")
            .push_u64(syn.acknowledgement as u64)
            .push_str(", wanted ")
            .push_u64(sequence.wrapping_add(1) as u64)
            .push_str("\n");
        line(said.as_str().as_bytes());
        if syn.flags & 0x12 != 0x12 || syn.acknowledgement != sequence + 1 {
            return None;
        }
        let our = sequence + 1;
        let their = syn.sequence + 1;
        let length = tcp_segment(&mut segment, our_port, port, our, their, 0x10);
        let total = ipv4_tcp(&mut frame, self.mac, self.gateway_mac, self.our_ip, peer, &segment[..length]);
        if !self.card.send(&frame[..total]) {
            return None;
        }
        Some(Connection {
            smoltcp: false,
            peer,
            port,
            our_port,
            sequence: our,
            acknowledgement: their,
            pending: [0u8; 2048],
            pending_at: 0,
            pending_length: 0,
        })
    }

    /// Write bytes to the peer and wait for the acknowledgement that says they
    /// arrived. The acknowledgement number is the proof, as it is in the boot
    /// chain: TCP acknowledges bytes, so an acknowledgement of our sequence plus
    /// the length says the peer took all of them.
    pub fn send(&mut self, connection: &mut Connection, payload: &[u8]) -> Option<usize> {
        #[cfg(feature = "smoltcp-net")]
        if connection.smoltcp {
            return program::send(&mut self.card, payload);
        }
        if payload.is_empty() || payload.len() > 1024 {
            return None;
        }
        let mut frame = [0u8; BUFFER];
        let mut segment = [0u8; 1200];
        let length = tcp_segment_with(
            &mut segment,
            connection.our_port,
            connection.port,
            connection.sequence,
            connection.acknowledgement,
            0x18,
            payload,
        );
        let total = ipv4_tcp(
            &mut frame,
            self.mac,
            self.gateway_mac,
            self.our_ip,
            connection.peer,
            &segment[..length],
        );
        {
            let mut said = abi::fmt::Buf::new();
            said.push_str("net: sending ")
                .push_u64(payload.len() as u64)
                .push_str(" bytes on ")
                .push_u64(connection.our_port as u64)
                .push_str(" -> ")
                .push_u64(connection.port as u64)
                .push_str(" seq ")
                .push_u64(connection.sequence as u64)
                .push_str(", first bytes ");
            for index in 0..payload.len().min(12) {
                said.push_hex(payload[index] as u64).push_str(" ");
            }
            said.push_str("\n");
            line(said.as_str().as_bytes());
        }
        if !self.card.send(&frame[..total]) {
            return None;
        }
        let wanted = connection.sequence.wrapping_add(payload.len() as u32);
        for _ in 0..8 {
            let received = self.card.receive(&mut frame, 4_000_000)?;
            let Some(reply) = segment_of(&frame, received) else {
                continue;
            };
            if reply.source_port != connection.port || reply.target_port != connection.our_port {
                continue;
            }
            // A reply that acknowledges our bytes and carries none of its own
            // leaves their sequence where it was, which is the case here: data
            // from the peer is what `receive` handles. Whatever it does carry is
            // kept, and the acknowledgement moves past it as well - acknowledging
            // only the segment's first byte is how the same bytes arrive twice.
            if let Some((start, size)) = payload_of(&frame, received) {
                if size > 0 {
                    let room = connection.pending.len() - connection.pending_length;
                    let take = size.min(room);
                    connection.pending[connection.pending_length..connection.pending_length + take]
                        .copy_from_slice(&frame[start..start + take]);
                    connection.pending_length += take;
                }
                connection.acknowledgement = reply.sequence.wrapping_add(size as u32);
            }
            if reply.acknowledgement == wanted {
                connection.sequence = wanted;
                return Some(payload.len());
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// The smoltcp fit check.
//
// smoltcp is 0BSD, written for bare metal, with a tested TCP implementation. The
// question this module answers is whether the kernel's card can be presented to
// it, so the question is the Device trait and nothing else: receive and transmit
// over the same descriptor rings `Card` already owns, with the clock from the
// TSC and the poll driven by the frame loop. It is behind a feature so the boot
// path CI proves keeps running on the hand-written stack until the replacement
// has proved it does at least as much.
#[cfg(feature = "smoltcp-net")]
pub mod smoltcp_device {
    use super::{Card, BUFFER};
    use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
    use smoltcp::time::Instant;

    /// How many times the receive path looks for a frame before it gives up. The
    /// hand-written stack uses the same number, so a comparison between the two
    /// is a comparison and not a change of pace.
    pub const RECEIVE_PASSES: u64 = 4_000_000;

    /// A received frame, borrowed from the ring until the token is consumed.
    pub struct Rx<'a> {
        bytes: &'a [u8],
    }

    /// A frame about to be sent: `consume` hands the bytes to the card, which is
    /// where the descriptor is written and the tail moved.
    pub struct Tx<'a> {
        card: &'a mut Card,
    }

    impl RxToken for Rx<'_> {
        fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
            f(self.bytes)
        }
    }

    impl TxToken for Tx<'_> {
        fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
            // The card writes from its own transmit buffer, so the closure fills
            // a frame-sized scratch and the result is sent once, whole: a
            // partially filled buffer sent twice would be two broken frames.
            let mut frame = [0u8; BUFFER];
            let len = len.min(BUFFER);
            let result = f(&mut frame[..len]);
            self.card.send(&frame[..len]);
            result
        }
    }

    /// The kernel's card, seen as a smoltcp device.
    pub struct CardDevice<'a> {
        pub card: &'a mut Card,
        pub received: [u8; BUFFER],
        pub received_length: usize,
    }

    impl<'a> CardDevice<'a> {
        pub fn new(card: &'a mut Card) -> Self {
            Self { card, received: [0u8; BUFFER], received_length: 0 }
        }
    }

    impl Device for CardDevice<'_> {
        type RxToken<'b> = Rx<'b> where Self: 'b;
        type TxToken<'b> = Tx<'b> where Self: 'b;

        fn receive(&mut self, _at: Instant) -> Option<(Rx<'_>, Tx<'_>)> {
            if self.received_length == 0 {
                let mut frame = [0u8; BUFFER];
                let length = self.card.receive(&mut frame, RECEIVE_PASSES)?;
                self.received[..length].copy_from_slice(&frame[..length]);
                self.received_length = length;
            }
            let length = core::mem::take(&mut self.received_length);
            Some((Rx { bytes: &self.received[..length] }, Tx { card: self.card }))
        }

        fn transmit(&mut self, _at: Instant) -> Option<Tx<'_>> {
            Some(Tx { card: self.card })
        }

        fn capabilities(&self) -> DeviceCapabilities {
            let mut capabilities = DeviceCapabilities::default();
            capabilities.medium = Medium::Ethernet;
            capabilities.max_transmission_unit = 1500;
            capabilities
        }
    }

    /// The clock smoltcp asks for, from the same counter the rest of the kernel
    /// measures with.
    pub fn now() -> Instant {
        let ticks = crate::boot::rdtsc();
        let per_millisecond = 2_304_214u64; // printed by the program at boot
        Instant::from_millis((ticks / per_millisecond) as i64)
    }
}

// ---------------------------------------------------------------------------
// The program's own path: a blocking connect served by smoltcp.
//
// Step one of making smoltcp the one socket layer. The hand-written stack is
// still compiled and still answers send and receive; what changes here is that a
// program's connect is resolved, dialled and established by smoltcp, and says so
// with the milliseconds it took. The connection is closed before this returns
// because nothing yet holds it across syscalls - step two is exactly that - and
// a handle that pretended otherwise would be a handle a program could not use.
#[cfg(feature = "smoltcp-net")]
pub mod program {
    use super::smoltcp_device::{now, CardDevice};
    use super::{line, Card};
    use smoltcp::iface::{Config, Interface, SocketSet, SocketStorage};
    use smoltcp::socket::{dhcpv4, dns, tcp};
    use smoltcp::wire::{DnsQueryType, EthernetAddress, HardwareAddress, IpAddress, Ipv4Address};
    use smoltcp::iface::SocketHandle;

    const DNS_SERVER: [u8; 4] = [10, 0, 2, 3];
    const STAGE_BUDGET_MS: u64 = 8_000;
    const MAX_SOCKETS: usize = 4;

    /// The connection a program holds, alive between syscalls. One program at a
    /// time: the browser opens one connection and asks for one page, and a
    /// second connection would be a second owner of the same card. When that
    /// changes, this becomes a table, and the table is where the next reader
    /// should look.
    struct Program {
        interface: Interface,
        sockets: SocketSet<'static>,
        socket: SocketHandle,
        peer: Ipv4Address,
        port: u16,
        sent: usize,
        received: usize,
    }

    static mut STORAGE: [SocketStorage<'static>; MAX_SOCKETS] = [SocketStorage::EMPTY; MAX_SOCKETS];
    static mut QUERIES: [Option<dns::DnsQuery>; 1] = [None];
    static mut SERVERS: [IpAddress; 1] = [IpAddress::Ipv4(Ipv4Address::new(
        DNS_SERVER[0], DNS_SERVER[1], DNS_SERVER[2], DNS_SERVER[3],
    ))];
    static mut RECEIVE: [u8; 8192] = [0; 8192];
    static mut SEND: [u8; 8192] = [0; 8192];
    static mut PROGRAM: Option<Program> = None;

    /// The connection's state as a word, for a bounded wait that has to say
    /// what it was waiting on. A number would be cheaper and unreadable.
    fn state_name(state: tcp::State) -> &'static str {
        match state {
            tcp::State::Closed => "closed",
            tcp::State::Listen => "listen",
            tcp::State::SynSent => "syn sent",
            tcp::State::SynReceived => "syn received",
            tcp::State::Established => "established",
            tcp::State::FinWait1 => "fin wait 1",
            tcp::State::FinWait2 => "fin wait 2",
            tcp::State::CloseWait => "close wait",
            tcp::State::Closing => "closing",
            tcp::State::LastAck => "last ack",
            tcp::State::TimeWait => "time wait",
        }
    }

    fn say(text: &str) {
        let mut out = abi::fmt::Buf::new();
        out.push_str("net: ").push_str(text).push_str("\n");
        line(out.as_str().as_bytes());
    }

    fn say_stage(label: &str, address: Ipv4Address, milliseconds: u64) {
        let mut out = abi::fmt::Buf::new();
        out.push_str("net: ")
            .push_str(label)
            .push_str(" ")
            .push_str(ipv4_text(address).as_str())
            .push_str(" after ")
            .push_u64(milliseconds)
            .push_str(" ms\n");
        line(out.as_str().as_bytes());
    }

    fn ipv4_text(address: Ipv4Address) -> abi::fmt::Buf {
        let octets = address.octets();
        let mut out = abi::fmt::Buf::new();
        for (index, octet) in octets.iter().enumerate() {
            if index > 0 {
                out.push_str(".");
            }
            out.push_u64(*octet as u64);
        }
        out
    }

    fn as_v4(address: IpAddress) -> Option<Ipv4Address> {
        match address {
            IpAddress::Ipv4(v4) => Some(v4),
            _ => None,
        }
    }

    fn elapsed_ms(started: u64) -> u64 {
        super::milliseconds(crate::boot::rdtsc() - started)
    }

    fn budget() -> u64 {
        STAGE_BUDGET_MS * super::TICKS_PER_MILLISECOND
    }

    /// Bring up the address, the name and the connection, and keep it: the
    /// interface, the sockets and the socket handle outlive this call, which is
    /// what makes a program's send and receive possible at all.
    pub fn connect(card: &mut Card, name: &str, port: u16) -> Option<()> {
        // SAFETY: one program at a time, one core, and the syscall path is the
        // only caller. Dropping the old state first is what makes the second
        // connect in a boot start from a clean interface rather than a closed
        // connection's leftovers.
        unsafe { PROGRAM = None };
        let mac = card.mac;
        let mut device = CardDevice::new(card);
        let config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
        let mut interface = Interface::new(config, &mut device, now());
        interface.set_any_ip(true);

        // SAFETY: the storage is a static array owned by this module and used
        // by exactly one SocketSet at a time; the old set was dropped above.
        let storage: &'static mut [SocketStorage<'static>] =
            unsafe { &mut *core::ptr::addr_of_mut!(STORAGE) };
        // smoltcp's SocketSet::new does not clear the storage it is handed: it
        // only records which slot each added socket took. A second connect in
        // the same boot therefore started with the first connection's three
        // sockets still in the array, and adding the fifth socket in a
        // four-slot array panicked the kernel. Found by the second connect this
        // boot makes, the browser's name-check attempt.
        for slot in storage.iter_mut() {
            *slot = SocketStorage::EMPTY;
        }
        let mut sockets = SocketSet::new(storage);
        // SAFETY: the same single-owner argument as the storage: these live for
        // the boot and one connection at a time uses them.
        let queries: &'static mut [Option<dns::DnsQuery>] =
            unsafe { &mut *core::ptr::addr_of_mut!(QUERIES) };
        let servers: &'static [IpAddress] = unsafe { &*core::ptr::addr_of!(SERVERS) };

        let dhcp = sockets.add(dhcpv4::Socket::new());
        let started = crate::boot::rdtsc();
        let mut address = None;
        while crate::boot::rdtsc() - started < budget() {
            interface.poll(now(), &mut device, &mut sockets);
            if let Some(dhcpv4::Event::Configured(lease)) =
                sockets.get_mut::<dhcpv4::Socket>(dhcp).poll()
            {
                address = Some(lease.address.address());
                let cidr = lease.address;
                interface.update_ip_addrs(|addrs| {
                    addrs.clear();
                    let _ = addrs.push(smoltcp::wire::IpCidr::Ipv4(cidr));
                });
                if let Some(gateway) = lease.router {
                    let _ = interface.routes_mut().add_default_ipv4_route(gateway);
                }
                break;
            }
        }
        let Some(address) = address else {
            say("DEFECT, smoltcp never got an address from dhcp for a program");
            return None;
        };
        say_stage("the address is", address, elapsed_ms(started));

        let dns_socket = sockets.add(dns::Socket::new(servers, queries));
        let started = crate::boot::rdtsc();
        let query = loop {
            if crate::boot::rdtsc() - started > budget() {
                say("DEFECT, the dns query for a program never finished");
                return None;
            }
            interface.poll(now(), &mut device, &mut sockets);
            let socket = sockets.get_mut::<dns::Socket>(dns_socket);
            if let Ok(handle) = socket.start_query(interface.context(), name, DnsQueryType::A) {
                break handle;
            }
        };
        let peer = loop {
            if crate::boot::rdtsc() - started > budget() {
                say("DEFECT, the dns answer for a program never arrived");
                return None;
            }
            interface.poll(now(), &mut device, &mut sockets);
            let socket = sockets.get_mut::<dns::Socket>(dns_socket);
            if let Ok(addresses) = socket.get_query_result(query) {
                if let Some(first) = addresses.first().and_then(|a| as_v4(*a)) {
                    break first;
                }
            }
        };
        say_stage("the name resolves to", peer, elapsed_ms(started));

        // SAFETY: as for the storage above; one connection at a time.
        let receive: &'static mut [u8] = unsafe { &mut *core::ptr::addr_of_mut!(RECEIVE) };
        let send: &'static mut [u8] = unsafe { &mut *core::ptr::addr_of_mut!(SEND) };
        let socket = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(receive),
            tcp::SocketBuffer::new(send),
        ));
        let started = crate::boot::rdtsc();
        loop {
            if crate::boot::rdtsc() - started > budget() {
                let state = sockets.get_mut::<tcp::Socket>(socket).state();
                let mut out = abi::fmt::Buf::new();
                out.push_str("DEFECT, the connect to a program's peer never completed, state ")
                    .push_str(state_name(state))
                    .push_str(" after ")
                    .push_u64(elapsed_ms(started))
                    .push_str(" ms\n");
                line(out.as_str().as_bytes());
                return None;
            }
            interface.poll(now(), &mut device, &mut sockets);
            let connection = sockets.get_mut::<tcp::Socket>(socket);
            // Established, not merely active: is_active is true from the moment
            // the SYN is sent, and the first version of this line said
            // "connected after 23 ms" while the SYN-ACK was still in flight.
            // The program's first send then found the socket unable to send and
            // was refused, which is what made the difference visible.
            if connection.state() == tcp::State::Established {
                let mut out = abi::fmt::Buf::new();
                out.push_str("net: connected to ")
                    .push_str(ipv4_text(peer).as_str())
                    .push_str(":")
                    .push_u64(port as u64)
                    .push_str(" after ")
                    .push_u64(elapsed_ms(started))
                    .push_str(" ms\n");
                line(out.as_str().as_bytes());
                break;
            }
            if !connection.is_open() && !connection.is_active() {
                // A local port of its own per connection. A fixed 49152 worked
                // for the first connection of a boot and then the third one's
                // SYN was never answered at all: the peer still had a
                // connection on that source port from a different sequence
                // number, and dropped the new SYN as stale. The hand-written
                // path learned this the same way; smoltcp does not choose the
                // local port, so the caller does.
                // SAFETY: one core, one program at a time.
                let local = unsafe {
                    static mut NEXT_LOCAL: u16 = 49152;
                    let port = NEXT_LOCAL;
                    NEXT_LOCAL = if NEXT_LOCAL >= 60000 { 49152 } else { NEXT_LOCAL + 1 };
                    port
                };
                if connection
                    .connect(interface.context(), (IpAddress::Ipv4(peer), port), local)
                    .is_err()
                {
                    say("DEFECT, smoltcp refused to start the connection");
                    return None;
                }
            }
        }
        // SAFETY: as above; the previous state was dropped at the top.
        unsafe {
            PROGRAM = Some(Program {
                interface,
                sockets,
                socket,
                peer,
                port,
                sent: 0,
                received: 0,
            })
        };
        Some(())
    }

    /// Bytes out, on the connection the program was given. Returns how many the
    /// socket took, and prints the running count so a zero is visible.
    pub fn send(card: &mut Card, bytes: &[u8]) -> Option<usize> {
        // SAFETY: one core, one program, and the syscall path is the only
        // caller; nothing else borrows PROGRAM.
        let program = unsafe { (*core::ptr::addr_of_mut!(PROGRAM)).as_mut() }?;
        let mut device = CardDevice::new(card);
        for _ in 0..64 {
            program.interface.poll(now(), &mut device, &mut program.sockets);
            let connection = program.sockets.get_mut::<tcp::Socket>(program.socket);
            if connection.may_send() {
                if let Ok(sent) = connection.send_slice(bytes) {
                    program.sent += sent;
                    let mut out = abi::fmt::Buf::new();
                    out.push_str("net: the program sent ")
                        .push_u64(sent as u64)
                        .push_str(" of ")
                        .push_u64(bytes.len() as u64)
                        .push_str(" bytes, ")
                        .push_u64(program.sent as u64)
                        .push_str(" in all\n");
                    line(out.as_str().as_bytes());
                    return Some(sent);
                }
            }
        }
        let state = program.sockets.get_mut::<tcp::Socket>(program.socket).state();
        let mut out = abi::fmt::Buf::new();
        out.push_str("DEFECT, the connection would not take ")
            .push_u64(bytes.len() as u64)
            .push_str(" bytes, state ")
            .push_str(state_name(state))
            .push_str("\n");
        line(out.as_str().as_bytes());
        None
    }

    /// Bytes in, from the connection the program holds. Returns what arrived,
    /// or zero when nothing has yet - a poll, not a block.
    pub fn receive(card: &mut Card, out: &mut [u8]) -> Option<usize> {
        // SAFETY: as in `send`.
        let program = unsafe { (*core::ptr::addr_of_mut!(PROGRAM)).as_mut() }?;
        let mut device = CardDevice::new(card);
        for _ in 0..64 {
            program.interface.poll(now(), &mut device, &mut program.sockets);
            let connection = program.sockets.get_mut::<tcp::Socket>(program.socket);
            if connection.can_recv() {
                if let Ok(received) = connection.recv_slice(out) {
                    program.received += received;
                    let mut text = abi::fmt::Buf::new();
                    text.push_str("net: the program received ")
                        .push_u64(received as u64)
                        .push_str(" bytes, ")
                        .push_u64(program.received as u64)
                        .push_str(" in all\n");
                    line(text.as_str().as_bytes());
                    return Some(received);
                }
            }
            if !connection.is_open() && !connection.is_active() {
                return Some(0);
            }
            // Nothing to wait for once the peer has closed: the wait is for
            // bytes, and there will be none.
            if !connection.may_recv() && connection.can_recv() == false {
                return Some(0);
            }
        }
        Some(0)
    }

    /// Give the connection up: a FIN, a few polls to let it go, and the state
    /// dropped. The counts come out here because this is the last place they
    /// exist: a connection's totals are the only evidence a program used it.
    pub fn close(card: &mut Card) -> bool {
        // SAFETY: one core, one program, and the syscall path is the only
        // caller; nothing else borrows PROGRAM.
        let program = unsafe { (*core::ptr::addr_of_mut!(PROGRAM)).as_mut() };
        let Some(program) = program else {
            return false;
        };
        let mut device = CardDevice::new(card);
        program.sockets.get_mut::<tcp::Socket>(program.socket).close();
        for _ in 0..16 {
            program.interface.poll(now(), &mut device, &mut program.sockets);
        }
        let mut out = abi::fmt::Buf::new();
        out.push_str("net: the program closed the connection, ")
            .push_u64(program.sent as u64)
            .push_str(" bytes out and ")
            .push_u64(program.received as u64)
            .push_str(" bytes in\n");
        line(out.as_str().as_bytes());
        // SAFETY: as above; the socket is closed and the state goes with it.
        unsafe { PROGRAM = None };
        true
    }

    /// Where the connection points, for the connection object the syscall layer
    /// hands a program.
    pub fn peer() -> Option<([u8; 4], u16)> {
        // SAFETY: as above.
        let program = unsafe { (*core::ptr::addr_of!(PROGRAM)).as_ref() }?;
        Some((program.peer.octets(), program.port))
    }
}

// ---------------------------------------------------------------------------
// The fit check itself: the same chain the hand-written stack runs, driven by
// smoltcp instead of hand-built segments, on the same card in the same boot.
// DHCP, then DNS, then a TCP connection to the same host and the first bytes of
// the same response, each stage printed with the milliseconds it took so a
// failure names its own stage and the numbers compare with the other stack's.
#[cfg(feature = "smoltcp-net")]
pub mod fit {
    use super::smoltcp_device::{now, CardDevice};
    use super::{line, Card};
    use smoltcp::iface::{Config, Interface, SocketSet, SocketStorage};
    use smoltcp::socket::{dhcpv4, dns, tcp};
    use smoltcp::wire::{DnsQueryType, EthernetAddress, HardwareAddress, IpAddress, Ipv4Address};
    use smoltcp::wire::IpCidr;

    /// The DNS server the hand-written stack asks, so both stacks ask the same
    /// question of the same machine.
    const DNS_SERVER: [u8; 4] = [10, 0, 2, 3];

    /// The name the hand-written stack fetches.
    const HOST: &str = "example.com";
    const PORT: u16 = 80;

    /// How long any one stage may take before it is called stuck.
    const STAGE_BUDGET_MS: u64 = 8_000;

    fn elapsed_ms(started: u64) -> u64 {
        super::milliseconds(crate::boot::rdtsc() - started)
    }

    fn ticks_per_millisecond() -> u64 {
        super::TICKS_PER_MILLISECOND
    }

    fn say(text: &str) {
        let mut out = abi::fmt::Buf::new();
        out.push_str("fit: ").push_str(text).push_str("\n");
        line(out.as_str().as_bytes());
    }

    fn say_stage(label: &str, address: Ipv4Address, milliseconds: u64) {
        let mut out = abi::fmt::Buf::new();
        out.push_str("fit: ")
            .push_str(label)
            .push_str(" ")
            .push_str(ipv4_text(address).as_str())
            .push_str(" after ")
            .push_u64(milliseconds)
            .push_str(" ms\n");
        line(out.as_str().as_bytes());
    }

    fn ipv4_text(address: Ipv4Address) -> abi::fmt::Buf {
        let octets = address.octets();
        let mut out = abi::fmt::Buf::new();
        for (index, octet) in octets.iter().enumerate() {
            if index > 0 {
                out.push_str(".");
            }
            out.push_u64(*octet as u64);
        }
        out
    }

    fn as_v4(address: IpAddress) -> Option<Ipv4Address> {
        match address {
            IpAddress::Ipv4(v4) => Some(v4),
            _ => None,
        }
    }

    pub fn run(card: &mut Card) {
        let mac = card.mac;
        let mut device = CardDevice::new(card);
        let config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
        let mut interface = Interface::new(config, &mut device, now());
        interface.set_any_ip(true);

        let mut storage = [SocketStorage::EMPTY; 4];
        let mut sockets = SocketSet::new(&mut storage[..]);
        let mut queries = [None, None];
        let mut http_rx = [0u8; 2048];
        let mut http_tx = [0u8; 512];

        let dhcp = sockets.add(dhcpv4::Socket::new());

        // Stage one: the address, from the same server the hand-written stack
        // asks. Nothing else can start until it lands.
        let started = crate::boot::rdtsc();
        let budget = STAGE_BUDGET_MS * ticks_per_millisecond();
        let mut address = None;
        let mut router = None;
        while crate::boot::rdtsc() - started < budget {
            interface.poll(now(), &mut device, &mut sockets);
            if let Some(event) = sockets.get_mut::<dhcpv4::Socket>(dhcp).poll() {
                match event {
                    dhcpv4::Event::Configured(config) => {
                        // smoltcp's dhcp socket reports the lease; it does not
                        // apply it. Nothing can be sent until the interface
                        // holds the address and the route, which is what the
                        // hand-written stack writes into its own frames.
                        address = Some(config.address.address());
                        router = config.router;
                        let lease = config.address;
                        interface.update_ip_addrs(|addrs| {
                            addrs.clear();
                            let _ = addrs.push(IpCidr::Ipv4(lease));
                        });
                        if let Some(gateway) = config.router {
                            let _ = interface.routes_mut().add_default_ipv4_route(gateway);
                        }
                        break;
                    }
                    dhcpv4::Event::Deconfigured => {}
                }
            }
        }
        let Some(address) = address else {
            say("DEFECT, smoltcp never got an address from dhcp");
            return;
        };
        say_stage("smoltcp dhcp gave", address, elapsed_ms(started));
        match router {
            Some(gateway) => say_stage("smoltcp dhcp gateway", gateway, elapsed_ms(started)),
            None => say("DEFECT, dhcp gave an address but no gateway"),
        }

        // Stage two: the name to an address.
        let servers = [IpAddress::v4(DNS_SERVER[0], DNS_SERVER[1], DNS_SERVER[2], DNS_SERVER[3])];
        let dns_socket = sockets.add(dns::Socket::new(&servers, &mut queries[..]));
        let started = crate::boot::rdtsc();
        let mut query = None;
        let peer = loop {
            if crate::boot::rdtsc() - started > budget {
                say("DEFECT, the dns query never finished");
                return;
            }
            interface.poll(now(), &mut device, &mut sockets);
            if query.is_none() {
                let context = interface.context();
                let socket = sockets.get_mut::<dns::Socket>(dns_socket);
                match socket.start_query(context, HOST, DnsQueryType::A) {
                    Ok(handle) => query = Some(handle),
                    Err(dns::StartQueryError::NoFreeSlot) => {}
                    Err(_) => {
                        say("DEFECT, the dns query was refused");
                        return;
                    }
                }
            }
            let Some(handle) = query else { continue };
            match sockets.get_mut::<dns::Socket>(dns_socket).get_query_result(handle) {
                Ok(results) => match results.iter().next().copied().and_then(as_v4) {
                    Some(peer) => {
                        say_stage("smoltcp dns answered", peer, elapsed_ms(started));
                        break peer;
                    }
                    None => {
                        say("DEFECT, the dns answer held no ipv4 address");
                        return;
                    }
                },
                Err(dns::GetQueryResultError::Pending) => {}
                Err(_) => {
                    say("DEFECT, the dns query failed");
                    return;
                }
            }
        };

        // Stage three: the connection and the first bytes of the response.
        let socket = sockets.add(tcp::Socket::new(
            tcp::SocketBuffer::new(&mut http_rx[..]),
            tcp::SocketBuffer::new(&mut http_tx[..]),
        ));
        let started = crate::boot::rdtsc();
        let request = b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n";
        let mut asked = false;
        let mut response = [0u8; 512];
        let mut received = 0usize;
        loop {
            if crate::boot::rdtsc() - started > budget * 2 {
                let mut out = abi::fmt::Buf::new();
                out.push_str("fit: DEFECT, the http exchange stopped with ")
                    .push_u64(received as u64)
                    .push_str(" bytes after ")
                    .push_u64(elapsed_ms(started))
                    .push_str(" ms\n");
                line(out.as_str().as_bytes());
                return;
            }
            interface.poll(now(), &mut device, &mut sockets);
            let connection = sockets.get_mut::<tcp::Socket>(socket);
            if !connection.is_open() && !connection.is_active() {
                if asked {
                    let mut out = abi::fmt::Buf::new();
                    out.push_str("fit: the connection closed after ")
                        .push_u64(received as u64)
                        .push_str(" bytes\n");
                    line(out.as_str().as_bytes());
                    break;
                }
                match connection.connect(interface.context(), (IpAddress::Ipv4(peer), PORT), 49152) {
                    Ok(()) => {}
                    Err(tcp::ConnectError::InvalidState) => {}
                    Err(_) => {
                        say("DEFECT, the connection was refused");
                        return;
                    }
                }
            } else if connection.may_send() && !asked {
                match connection.send_slice(request) {
                    Ok(sent) if sent == request.len() => asked = true,
                    Ok(_) => {}
                    Err(_) => {}
                }
            }
            if received < response.len() {
                match connection.recv_slice(&mut response[received..]) {
                    Ok(0) => {}
                    Ok(count) => received += count,
                    Err(_) => {}
                }
            }
            if received >= response.len() {
                let mut out = abi::fmt::Buf::new();
                out.push_str("fit: smoltcp fetched ")
                    .push_u64(received as u64)
                    .push_str(" bytes in ")
                    .push_u64(elapsed_ms(started))
                    .push_str(" ms, first line: ");
                let end = response
                    .iter()
                    .position(|byte| *byte == b'\r')
                    .unwrap_or(received);
                for byte in &response[..end] {
                    out.push_str(core::str::from_utf8(&[*byte]).unwrap_or("?"));
                }
                out.push_str("\n");
                line(out.as_str().as_bytes());
                return;
            }
        }
        let mut out = abi::fmt::Buf::new();
        out.push_str("fit: the connection ended with ")
            .push_u64(received as u64)
            .push_str(" bytes in ")
            .push_u64(elapsed_ms(started))
            .push_str(" ms\n");
        line(out.as_str().as_bytes());
    }
}
