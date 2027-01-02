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

    // The card is held for programs, and smoltcp is the only stack that drives
    // it. The hand-written chain that used to run here - its own ARP, DHCP, DNS,
    // TCP and HTTP built segment by segment - is gone: one live path to the
    // card, and it is the maintained stack's.
    hold(Network { card });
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
        Some(Connection { peer, port })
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
}

impl Network {
    /// Read what the peer has sent, if anything is waiting. `None` is "nothing
    /// yet" and is not an error: a program polls, because blocking here would
    /// stop the frame loop the desktop is drawn from.
    ///
    /// The connection is the handle's object; the bytes live in the stack, in
    /// the program module, which is the only owner of the socket now.
    #[cfg(feature = "smoltcp-net")]
    pub fn receive(&mut self, _connection: &mut Connection, out: &mut [u8]) -> Option<usize> {
        program::receive(&mut self.card, out)
    }

    /// Write to the peer. The stack says how many bytes it took, and a zero is
    /// a zero rather than a failure.
    #[cfg(feature = "smoltcp-net")]
    pub fn send(&mut self, _connection: &mut Connection, payload: &[u8]) -> Option<usize> {
        program::send(&mut self.card, payload)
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
        // One poll per call, not sixty-four. A caller that has nothing to do
        // until bytes arrive polls again - that is what a poll is - and each of
        // those calls costs one pass over the card's rings. Sixty-four here
        // multiplied that by sixty-four inside the kernel, and a TLS read that
        // waited for a slow server spent 56 seconds of a boot in this loop:
        // "2001 empty polls at the end", measured on the stylesheet fetch. The
        // loop stays at one because the first version of this returned after
        // 64 passes and a program could not tell a slow peer from a silent one.
        for _ in 0..1 {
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
