//! The Intel HD Audio controller: one stream out, one known tone.
//!
//! The register names, offsets and verbs are the ones the Intel High Definition
//! Audio specification (1.0a) gives, and the order below is the order Linux's
//! `snd_hda_intel` and SerenityOS's HDA driver both use: reset the controller,
//! find which codec addresses answered, set up the command ring, ask the codec
//! what it is, walk from the output pin back to a converter, program the
//! converter's format, then start a stream descriptor with a buffer list.
//!
//! Nothing here is a mixer, a second stream or a recording path. One tone out of
//! one pin, because a sound that can be measured in a file is proof and a driver
//! that merely does not crash is not.


const GCAP: usize = 0x00;
const GCTL: usize = 0x08;
/// The immediate command interface: one word in, one word back, no rings. The
/// specification defines it beside the rings and QEMU's controller implements
/// both; it is here because the ring path accepts commands and answers none, and
/// a second road to the same codec is how the first one gets diagnosed.
const ICW: usize = 0x60;
const ICR: usize = 0x64;
const ICS: usize = 0x68;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;
// The command and response ring registers, at the offsets the specification
// gives them. These were wrong by one register each on the first pass - the
// command ring's base was written into the size register and its write pointer
// into the response pointer's neighbour - and the symptom was a controller that
// accepted every write and answered nothing, which reads like a dead codec
// rather than a wrong offset.
// Measured by a width probe - each offset written and read back at the same
// width, because a dword read of a byte register and a dword read of a word
// register that masks look identical. What the probe showed: 0x4a takes a word
// and its bit 15 is the reset (writing 0xa55a read back 0x805a), 0x48 takes a
// byte and masks to eight bits, 0x4c holds only bits 0 and 1, 0x4e and 0x5e
// read back the size reset value 0x42 and ignore writes, and 0x60 takes a word.
// So the write pointer is the byte at 0x48, the read pointer the word at 0x4a,
// and the control byte at 0x4c - not the order the specification lists them in.
const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4a;
const CORBCTL: usize = 0x4c;
const CORBSTS: usize = 0x4d;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
/// The response ring's write pointer. Bit 15 is its reset and the only bit that
/// is writable; the pointer itself reads zero after the reset.
///
/// This block was mapped two registers early - write pointer at 0x5c, control
/// byte at 0x5a - because the width probe above was read as if 0x58 were a
/// pointer and 0x5a a control byte. What the wrong map cost: the byte meant for
/// RIRBCTL went into RINTCNT, so the response ring's DMA was never enabled and
/// every answer the codec gave was dropped, while the register read back as the
/// write pointer was really RIRBCTL, which reads zero and looks exactly like a
/// controller that answered nothing. One wrong offset, two symptoms, and the
/// symptom that got chased was the second one.
const RIRBWP: usize = 0x58;
/// The response interrupt count. QEMU's intel_hda_corb_run returns before it
/// reads the first command entry while `rirb_count == rirb_cnt`, and at reset
/// both are zero: a driver that never writes this register has a command ring
/// that accepts a write pointer and consumes nothing. Linux writes one here in
/// azx_init_cmd_io, and on this controller that write is what makes the command
/// ring run at all, not an interrupt tuning knob.
const RINTCNT: usize = 0x5a;
const RIRBCTL: usize = 0x5c;
const RIRBSTS: usize = 0x5d;
const RIRBSIZE: usize = 0x5e;

/// The two control registers' bits, and the reason both rings sat idle for
/// three boots.
///
/// This driver wrote 0x01 into CORBCTL and called it the DMA enable, and 0x01
/// into RIRBCTL and called it the same. Both bits are the *interrupt* enables.
/// QEMU 6.2's own header, hw/audio/intel-hda-defs.h, says it plainly:
///
///     #define ICH6_CORBCTL_RUN   (1 << 1) /* enable DMA */
///     #define ICH6_CORBCTL_CMEIE (1 << 0) /* enable memory error irq */
///     #define ICH6_RBCTL_IRQ_EN  (1 << 0) /* enable IRQ */
///     #define ICH6_RBCTL_DMA_EN  (1 << 1) /* enable DMA */
///
/// and the controller's debug output said the same thing in one line: writing
/// 0x01 to CORBCTL produced "intel_hda_corb_run: !run", writing 0x02 produced
/// "intel_hda_corb_run: corb ring empty". So the command ring never ran, and
/// every response the codec did give was dropped at "rirb dma disabled, drop
/// codec response". A driver that enables the interrupt it does not use and
/// leaves the DMA it needs off is a driver that looks exactly like a dead codec.
const CORBCTL_RUN: u8 = 0x02;
const RIRBCTL_DMA_EN: u8 = 0x02;
const RIRBCTL_IRQ_EN: u8 = 0x01;
/// The response ring's status: bit zero is the response interrupt, bit two is an
/// overrun. Both are cleared by writing one to them.
const RIRBSTS_CLEAR: u8 = 0x05;
/// Output streams are descriptors four to seven, input streams zero to three.
///
/// The specification numbers the eight stream descriptors and lets the codec's
/// direction decide which is which; QEMU's controller does not, and its
/// intel_hda_xfer looks for an output stream among d->st + 4 and an input among
/// d->st. A driver that plays on descriptor zero is a driver whose stream the
/// codec's data never reaches: the descriptor runs, the position never moves,
/// and the buffer "completes" with nothing in it.
const SD_OUT_BASE: usize = 0x80 + 4 * 0x20;
const SD_STRIDE: usize = 0x20;

/// The controller's reset bit, in the global control register.
const GCTL_RESET: u32 = 1 << 0;

fn line(text: &[u8]) {
    crate::boot::debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

fn say(parts: &[&[u8]]) {
    let mut text = abi::fmt::Buf::new();
    for part in parts {
        text.push_str(unsafe { core::str::from_utf8_unchecked(part) });
    }
    text.push_str("\n");
    line(text.as_str().as_bytes());
}

struct Registers {
    window: usize,
}

impl Registers {
    fn read16(&self, offset: usize) -> u16 {
        // SAFETY: the window is the controller's register block, cache off.
        unsafe { core::ptr::read_volatile((self.window + offset) as *const u16) }
    }

    fn write16(&self, offset: usize, value: u16) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile((self.window + offset) as *mut u16, value) }
    }

    fn read32(&self, offset: usize) -> u32 {
        // SAFETY: as above.
        unsafe { core::ptr::read_volatile((self.window + offset) as *const u32) }
    }

    fn write32(&self, offset: usize, value: u32) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile((self.window + offset) as *mut u32, value) }
    }

    fn read8(&self, offset: usize) -> u8 {
        // SAFETY: as above.
        unsafe { core::ptr::read_volatile((self.window + offset) as *const u8) }
    }

    fn write8(&self, offset: usize, value: u8) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile((self.window + offset) as *mut u8, value) }
    }
}

/// The command ring and its responses.
struct Ring {
    corb: usize,
    rirb: usize,
    entries: usize,
    /// The response ring's own entry count, from its size register: this
    /// controller ignores writes to that register, so it is whatever the reset
    /// value says rather than whatever was asked for, and the index arithmetic
    /// has to use the real one.
    responses: usize,
    write: u16,
    read: u16,
}

impl Ring {
    /// The codec's answer to one command, or None when it never came.
    fn command(&mut self, registers: &Registers, codec: u8, node: u8, verb: u16, payload: u16) -> Option<u32> {
        let word = ((codec as u32) << 28) | ((node as u32) << 20) | ((verb as u32) << 8) | payload as u32;
        // Where the controller's response pointer stands before this command:
        // the wait is for it to move, not for it to reach a number this side
        // picked.
        let before = registers.read16(RIRBWP);
        // The write pointer names the last entry written, and the controller
        // reads the entry after it: QEMU's intel_hda_corb_run reads at
        // corb_rp + 1 and then sets corb_rp to that. So the command goes in at
        // write + 1 and the pointer is then set to it. Writing at the pointer
        // and moving it afterwards - which is what this did - leaves the
        // command at an entry the controller never reads, and a ring whose
        // pointers move while nothing is consumed.
        self.write = (self.write + 1) % self.entries as u16;
        // SAFETY: the ring is a frame the kernel owns, reached through the
        // direct map, and `write` is inside its entry count.
        unsafe {
            let entry = crate::memory::direct(self.corb + self.write as usize * 4) as *mut u32;
            entry.write_volatile(word);
        }
        crate::memory::flush_lines(self.corb + self.write as usize * 4, 4);
        registers.write8(CORBWP, self.write as u8);
        // The codec raises the response write pointer; the response is the
        // entry before it.
        for attempt in 0..200_000 {
            let pointer = registers.read16(RIRBWP);
            if attempt == 199_999 {
                // The pointer never moved. What the controller wrote, if it
                // wrote anything, is in the ring itself: print the first four
                // entries, so "the codec did not answer" and "the answer is
                // there and the pointer is the thing that is wrong" are told
                // apart by a number instead of by a guess.
                let mut text = abi::fmt::Buf::new();
                text.push_str("hda: rirb wp stayed at ")
                    .push_hex(pointer as u64)
                    .push_str(", ring holds");
                for entry in 0..4usize {
                    for word in 0..2usize {
                        let value = unsafe {
                            core::ptr::read_volatile(
                                crate::memory::direct(self.rirb + entry * 8 + word * 4) as *const u32,
                            )
                        };
                        text.push_str(" ")
                            .push_hex(value as u64);
                    }
                }
                text.push_str("\n");
                line(text.as_str().as_bytes());
            }
            if pointer != before {
                self.read = pointer;
                // The response write pointer names the last entry the
                // controller wrote, so that is the entry to read. Reading the
                // one before it - which is what a ring of "one more than the
                // last" arithmetic suggests - returns whatever was there
                // before, and 0xffffffff reads exactly like a codec that does
                // not understand the command.
                let index = (pointer as usize) % self.responses;
                // SAFETY: as above; the controller wrote this entry.
                let response = unsafe {
                    core::ptr::read_volatile(crate::memory::direct(self.rirb + index * 8) as *const u32)
                };
                // Collect the response, which is what an interrupt handler would
                // do and what lets the controller read the next command: with
                // the status bit left set, rirb_count stays at its limit and the
                // command ring stops dead after one verb.
                registers.write8(RIRBSTS, RIRBSTS_CLEAR);
                return Some(response);
            }
        }
        None
    }
}

/// How many verbs each interface answered. A ring that is never asked a
/// question is a ring that never fails, and these numbers are what prove the
/// main road was the one travelled rather than the side road that always works.
static RING_VERBS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static IMMEDIATE_VERBS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// One verb, through whichever interface answers: the command ring first, which
/// is the specification's main road, and the immediate interface second, which
/// is a side road some controllers have and others do not.
///
/// The order was the other way round, and it hid whether the ring worked at all:
/// the immediate interface answered everything, so the ring was never asked a
/// question it could fail. A driver that prefers its fallback is a driver whose
/// main path is untested.
fn verb(
    ring: &mut Ring,
    registers: &Registers,
    codec: u8,
    node: u8,
    verb: u16,
    payload: u16,
) -> Option<u32> {
    if let Some(answer) = ring.command(registers, codec, node, verb, payload) {
        RING_VERBS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        return Some(answer);
    }
    let answer = immediate(registers, codec, node, verb, payload);
    if answer.is_some() {
        IMMEDIATE_VERBS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    }
    answer
}

fn parameter(ring: &mut Ring, registers: &Registers, codec: u8, node: u8, id: u16) -> u32 {
    verb(ring, registers, codec, node, 0x0f00, id).unwrap_or(0xffff_ffff)
}

/// One verb through the immediate command interface, if the controller has one.
///
/// ICS bit zero is "a command is in flight", bit one is "the register holds a
/// response". The command is written first and then the busy bit is waited on:
/// writing a second command while the first is in flight is what the busy bit
/// exists to prevent.
fn immediate(registers: &Registers, codec: u8, node: u8, verb: u16, payload: u16) -> Option<u32> {
    let word = ((codec as u32) << 28) | ((node as u32) << 20) | ((verb as u32) << 8) | payload as u32;
    for _ in 0..10_000 {
        if registers.read16(ICS) & 0x1 == 0 {
            break;
        }
    }
    registers.write32(ICW, word);
    // The busy bit is what starts the command: the controller sends the word in
    // ICW when software sets it, and QEMU's handler is exactly that - write ICS
    // with the busy bit and it runs the verb. Writing ICW alone leaves the word
    // sitting in a register nobody reads.
    registers.write16(ICS, 0x1);
    let mut accepted = false;
    for _ in 0..200_000 {
        let status = registers.read16(ICS);
        if status & 0x1 == 0 {
            accepted = true;
        }
        if accepted && status & 0x2 != 0 {
            return Some(registers.read32(ICR));
        }
    }
    None
}

/// Plays one tone: reset, find the codec, walk to a converter, program the
/// format, and start a stream.
pub fn play(bar: u64, size: u64) {
    let pages = ((size as usize + 4095) / 4096).max(1).min(64);
    let window = match crate::memory::map_mmio(bar as usize, pages) {
        Ok(window) => window,
        Err(why) => {
            say(&[b"hda: DEFECT, the registers would not map: ", why.as_bytes()]);
            return;
        }
    };
    let registers = Registers { window };
    let capability = registers.read16(GCAP);
    let mut text = abi::fmt::Buf::new();
    // The capability word, raw: bits 15-12 count output streams, 11-8 count
    // input streams, and the rest is version and the 64-bit address bit. The
    // raw word goes in the log beside the two numbers so a wrong decode is
    // visible rather than plausible.
    text.push_str("hda: capability ")
        .push_hex(capability as u64)
        .push_str(", ")
        .push_u64(((capability >> 12) & 0xf) as u64)
        .push_str(" output streams, ")
        .push_u64(((capability >> 8) & 0xf) as u64)
        .push_str(" input streams\n");
    line(text.as_str().as_bytes());

    // Reset: clear the reset bit, wait for the controller to say it is out of
    // reset, then set it and wait for it to say it is in.
    registers.write32(GCTL, registers.read32(GCTL) & !GCTL_RESET);
    for _ in 0..10_000 {
        if registers.read32(GCTL) & GCTL_RESET == 0 {
            break;
        }
    }
    registers.write32(GCTL, registers.read32(GCTL) | GCTL_RESET);
    let mut ready = false;
    for _ in 0..100_000 {
        if registers.read32(GCTL) & GCTL_RESET != 0 {
            ready = true;
            break;
        }
    }
    if !ready {
        line(b"hda: DEFECT, the controller never came out of reset\n");
        return;
    }
    // The controller's own interrupt enables: bit 31 is the global enable and
    // bit 0 is command completion. Linux sets these before it touches the rings,
    // and a controller whose global enable is off may accept writes to the ring
    // registers without ever running the ring.
    registers.write32(INTCTL, 0xc000_0000);
    let states = registers.read16(STATESTS);
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: after reset, codec states ")
        .push_hex(states as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    if states == 0 {
        line(b"hda: no codec answered, so there is nothing to play to\n");
        return;
    }
    let codec = states.trailing_zeros() as u8;

    // The ring register block as it stands after reset, byte by byte: the two
    // size registers have a known reset value of 0x42, so where those two bytes
    // are is where the block really starts, and every other offset follows from
    // that rather than from an assumption about where the specification puts
    // them.
    for row in 0..3usize {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: reset map ")
            .push_hex((0x38 + row * 16) as u64)
            .push_str(":");
        for column in 0..16usize {
            text.push_str(" ")
                .push_hex(registers.read8(0x38 + row * 16 + column) as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }

    // A width probe: each offset is written with a byte and read back as a
    // byte, then written with a word and read back as a word. The earlier
    // 32-bit probe could not tell a byte-wide register from a word-wide one,
    // because a byte-wide register holding 0x4c and a word-wide register that
    // masked look the same when both are read as a dword.
    for chunk in [0x48usize, 0x50, 0x58, 0x60].chunks(1) {
        for base in chunk {
            let mut text = abi::fmt::Buf::new();
            text.push_str("hda: width probe");
            for step in 0..4usize {
                let offset = base + step * 2;
                if offset > 0x60 {
                    break;
                }
                registers.write8(offset, 0xa5);
                let byte = registers.read8(offset);
                registers.write8(offset, 0);
                registers.write16(offset, 0xa55a);
                let word = registers.read16(offset);
                registers.write16(offset, 0);
                text.push_str(" ")
                    .push_hex(offset as u64)
                    .push_str(" b")
                    .push_hex(byte as u64)
                    .push_str(" w")
                    .push_hex(word as u64);
            }
            text.push_str("\n");
            line(text.as_str().as_bytes());
        }
    }

    // The write probe that settled the layout has been removed: writing a
    // value into the command ring's write pointer makes the controller process
    // that many commands from whatever address the base register holds at the
    // time, and the probe zeroes the base between writing and reading. That is
    // a probe that changes the thing it measures - it left the ring's internal
    // pointers at 76 while this driver thought they were at 0, and the byte map
    // above answers the same question without touching anything.

    // The command ring: one frame of entries and one frame of responses, both
    // reached through the direct map. The order is Linux's azx_init_cmd_io:
    // write pointer to zero, bases, size, write pointer to zero again, then the
    // read pointer's reset, then the DMA enable. Doing it in another order is
    // what left the controller accepting a write pointer and never consuming
    // it.
    let corb = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let rirb = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    // Both frames are zeroed before the controller is told where they are: a
    // frame that still holds an old verb is a command the controller executes
    // the moment its write pointer moves past it, and "the ring played something
    // nobody asked for" costs a day to find.
    for offset in 0..256usize {
        // SAFETY: the frames are ours, both are one page, and 256 entries of
        // four and eight bytes are inside a page.
        unsafe {
            (crate::memory::direct(corb + offset * 4) as *mut u32).write_volatile(0);
            (crate::memory::direct(rirb + offset * 8) as *mut u32).write_volatile(0);
            (crate::memory::direct(rirb + offset * 8 + 4) as *mut u32).write_volatile(0);
        }
    }
    registers.write8(CORBWP, 0);
    registers.write32(CORBLBASE, (corb as u32) & !0x7f);
    registers.write32(CORBUBASE, (corb >> 32) as u32);
    registers.write8(CORBSIZE, 0x02);
    registers.write8(CORBWP, 0);
    // CORBRP's bit 15 is the ring's reset. The specification says the bit clears
    // itself; this controller keeps it set until software writes the pointer
    // back to zero, so the write of zero below is not belt and braces but the
    // thing that ends the reset. Linux writes both, unconditionally, in
    // azx_init_cmd_io.
    registers.write16(CORBRP, 0x8000);
    let corbrp_reset = registers.read16(CORBRP);
    registers.write16(CORBRP, 0);
    let corbrp_clear = registers.read16(CORBRP);
    // Bit one is the command ring's DMA enable; bit zero is the memory error
    // interrupt, which this driver does not use. A ring whose DMA is off takes
    // every write to its write pointer and processes none of them.
    registers.write8(CORBCTL, CORBCTL_RUN);

    // The response write pointer is reset by writing bit 15; the pointer itself
    // reads zero afterwards. Writing zero here - which is what this did - asks
    // the controller for nothing at all.
    registers.write16(RIRBWP, 0x8000);
    let rirbwp_reset = registers.read16(RIRBWP);
    registers.write32(RIRBLBASE, (rirb as u32) & !0x7f);
    registers.write32(RIRBUBASE, (rirb >> 32) as u32);
    registers.write8(RIRBSIZE, 0x02);
    // One response per interrupt, which is Linux's setting and also the reason
    // the ring stopped after exactly one verb: QEMU's intel_hda_corb_run refuses
    // to read the command ring again while rirb_count == rirb_cnt, and the count
    // is only reset by clearing the response ring's interrupt status. So the
    // interrupt is enabled here not to be delivered - INTCTL stays off, and no
    // interrupt line is routed - but because the status bit it sets is the only
    // way to tell the controller that a response has been collected.
    registers.write16(RINTCNT, 1);
    // Bit one is the response ring's DMA enable, the same as the command
    // ring's; bit zero is its interrupt control, which this driver polls rather
    // than serves but still needs, for the reason above.
    registers.write8(RIRBCTL, RIRBCTL_DMA_EN | RIRBCTL_IRQ_EN);
    registers.write8(RIRBSTS, RIRBSTS_CLEAR);
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: corbrp after reset ")
            .push_hex(corbrp_reset as u64)
            .push_str(", after clear ")
            .push_hex(corbrp_clear as u64)
            .push_str(", rirbwp after reset ")
            .push_hex(rirbwp_reset as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    // One number a line: the formatter's buffer truncates a long line, and a
    // truncated line is where two runs of this driver were lost.
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: corbctl ")
            .push_hex(registers.read8(CORBCTL) as u64)
            .push_str(" rirbctl ")
            .push_hex(registers.read8(RIRBCTL) as u64)
            .push_str(" rintcnt ")
            .push_hex(registers.read16(RINTCNT) as u64)
            .push_str(" corbwp ")
            .push_hex(registers.read8(CORBWP) as u64)
            .push_str(" rirbwp ")
            .push_hex(registers.read16(RIRBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }

    // The ring sizes as the controller reports them, not as they were asked for:
    // these registers ignore writes on this controller and keep their reset
    // value, so the index arithmetic has to use the read-back number. Bits 3-0
    // are the size in use: zero is two entries, one is sixteen, two is 256.
    let corb_size = registers.read8(CORBSIZE);
    let entries = match corb_size & 0x0f {
        0 => 2,
        1 => 16,
        _ => 256,
    };
    let response_size = registers.read8(RIRBSIZE);
    let responses = match response_size & 0x0f {
        0 => 2,
        1 => 16,
        _ => 256,
    };
    let mut ring = Ring {
        corb,
        rirb,
        entries,
        responses,
        write: 0,
        read: 0,
    };

    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: corb base reads ")
            .push_hex(registers.read32(CORBLBASE) as u64)
            .push_str(" / ")
            .push_hex(registers.read32(CORBUBASE) as u64)
            .push_str(", rirb base reads ")
            .push_hex(registers.read32(RIRBLBASE) as u64)
            .push_str(" / ")
            .push_hex(registers.read32(RIRBUBASE) as u64)
            .push_str(", corb size ")
            .push_hex(registers.read8(CORBSIZE) as u64)
            .push_str(" (")
            .push_u64(entries as u64)
            .push_str(" entries), rirb size ")
            .push_hex(registers.read8(RIRBSIZE) as u64)
            .push_str(" (")
            .push_u64(responses as u64)
            .push_str(" entries)\n");
        text.push_str("hda: before: rirbwp ")
            .push_hex(registers.read16(RIRBWP) as u64)
            .push_str(" corbrp ")
            .push_hex(registers.read16(CORBRP) as u64)
            .push_str(" corbwp ")
            .push_hex(registers.read16(CORBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    // One number a line: the formatter's buffer truncates a long line, and a
    // truncated line is where two runs of this driver were lost.
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: corbwp reads ")
            .push_hex(registers.read8(CORBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    let immediate_vendor = immediate(&registers, codec, 0, 0x0f00, 0x00);
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: the immediate command interface says vendor ");
        match immediate_vendor {
            Some(value) => text.push_hex(value as u64),
            None => text.push_str("nothing"),
        };
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }
    let ring_before = RING_VERBS.load(core::sync::atomic::Ordering::Relaxed);
    let vendor = parameter(&mut ring, &registers, codec, 0, 0x00);
    let ring_after = RING_VERBS.load(core::sync::atomic::Ordering::Relaxed);
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: after one command corbwp reads ")
            .push_hex(registers.read8(CORBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    {
        // The pointers after one command, and which interface answered it: a
        // verb that came back through the side road says nothing about the ring,
        // and this line is what tells the two apart without a second boot.
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: after: corbrp ")
            .push_hex(registers.read16(CORBRP) as u64)
            .push_str(" rirbwp ")
            .push_hex(registers.read16(RIRBWP) as u64)
            .push_str(" corbsts ")
            .push_hex(registers.read8(CORBSTS) as u64)
            .push_str(" rirbsts ")
            .push_hex(registers.read8(RIRBSTS) as u64)
            .push_str(" ring verbs ")
            .push_u64(ring_after.wrapping_sub(ring_before) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    let subsystem = parameter(&mut ring, &registers, codec, 0, 0x01);
    let nodes = parameter(&mut ring, &registers, codec, 0, 0x04);
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: codec ")
        .push_u64(codec as u64)
        .push_str(" vendor ")
        .push_hex(vendor as u64)
        .push_str(" subsystem ")
        .push_hex(subsystem as u64)
        .push_str(", root nodes ")
        .push_hex(nodes as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    if vendor == 0xffff_ffff {
        line(b"hda: DEFECT, the command ring never answered\n");
        return;
    }

    // Walk every node the root names, and print what each one says it is. The
    // converter is the one whose widget capability says audio output, and the
    // pin is the one that says pin complex; the path between them is the
    // connection list.
    let mut converter = 0u8;
    let mut pin = 0u8;
    let mut start = nodes & 0xff;
    let mut count = (nodes >> 16) & 0xff;
    while count > 0 {
        let at = start as u8;
        let capability = parameter(&mut ring, &registers, codec, at, 0x09);
        let kind = (capability >> 20) & 0xf;
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: node ")
            .push_u64(at as u64)
            .push_str(" type ")
            .push_u64(kind as u64)
            .push_str(" caps ")
            .push_hex(capability as u64);
        if kind == 0 && converter == 0 {
            converter = at;
            text.push_str(", which is an output converter");
        }
        if kind == 4 && pin == 0 {
            pin = at;
            text.push_str(", which is a pin complex");
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        // The subordinate nodes, when the widget is a function group.
        let below = parameter(&mut ring, &registers, codec, at, 0x04);
        if below != 0 && below != 0xffff_ffff && kind == 0 {
            let first = (below & 0xff) as u8;
            let many = ((below >> 16) & 0xff) as u8;
            start = first as u32;
            count = many as u32;
            continue;
        }
        start += 1;
        count -= 1;
    }
    if converter == 0 || pin == 0 {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: DEFECT, no path to a pin: converter ")
            .push_u64(converter as u64)
            .push_str(", pin ")
            .push_u64(pin as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        return;
    }

    // The path from the pin back to the converter, one step at a time, so the
    // amplifiers in between are unmuted rather than assumed to be.
    let mut path = [0u8; 8];
    let mut length = 0usize;
    let mut at = pin;
    while length < path.len() {
        path[length] = at;
        length += 1;
        if at == converter {
            break;
        }
        let connections = parameter(&mut ring, &registers, codec, at, 0x0e);
        let count = (connections & 0x7f) as u8;
        if count == 0 {
            // A pin whose connection list is empty names nothing to walk to.
            // QEMU's hda-duplex codec is exactly that: node 5 reports 0x0 for
            // its list and is wired to the converter behind the controller's
            // back. Stopping here - which is what this did - leaves the path as
            // the pin alone, so the converter's amplifier is never unmuted and
            // the pin is never told which converter it drives; the tone played
            // anyway because this codec's reset values happen to be permissive.
            // The converter the widget walk found is the only candidate, so the
            // path ends there, and the number says why.
            let mut text = abi::fmt::Buf::new();
            text.push_str("hda: node ")
                .push_u64(at as u64)
                .push_str(" says its connection list is ")
                .push_hex(connections as u64)
                .push_str(", so the path goes straight to converter ")
                .push_u64(converter as u64)
                .push_str("\n");
            line(text.as_str().as_bytes());
            if length < path.len() {
                path[length] = converter;
                length += 1;
            }
            break;
        }
        let list = parameter(&mut ring, &registers, codec, at, 0x0e);
        let _ = list;
        at = ((connections >> 8) & 0xff) as u8;
    }
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: the path from the pin ");
        for index in 0..length {
            if index > 0 {
                text.push_str(" <- ");
            }
            text.push_u64(path[index] as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }

    // Every widget on the path: power on, unmute the output amplifier, and set
    // a gain that is not silence. The pin also has to be told to drive its
    // output.
    for index in 0..length {
        let node = path[index];
        verb(&mut ring, &registers, codec, node, 0x705, 0);
        // SET_AMP_GAIN_MUTE: bit 15 is mute and bits 14-8 are the gain. This
        // passed 0xb000, which has bit 15 set - the amplifier was told to mute
        // itself, so the codec carried the stream and multiplied it by zero. A
        // wav of the right length and no sound is a muted amplifier, not a
        // broken stream.
        verb(&mut ring, &registers, codec, node, 0x300, 0x0000);
        if node == pin {
            verb(&mut ring, &registers, codec, node, 0x707, 0x40);
            verb(&mut ring, &registers, codec, node, 0x70c, 0x02);
            // SET_CONVERTER_SELECT: which of the pin's connections it drives.
            // Without it the pin is a jack with nothing wired to it, and a
            // converter that plays into a pin nobody selected is a stream with
            // no destination.
            verb(&mut ring, &registers, codec, node, 0x701, 0x00);
        }
    }

    // The converter's format: 48 kHz, 16 bits, two channels. The format word is
    // the spec's: channels minus one in bits 0-3, bits per sample in 4-6 (1 is
    // sixteen), base rate 48 kHz with no multiplier.
    let format: u16 = 0x0011;
    verb(&mut ring, &registers, codec, converter, 0x200, format);
    // SET_CONVERTER_STREAM_CHANNEL: bits 3-0 are the stream tag and bit 4 is the
    // direction, zero for an output converter. This passed 0x10, which is tag
    // zero going *in*: an output converter told it carries an input stream, and
    // a stream descriptor with nothing behind it that plays.
    verb(&mut ring, &registers, codec, converter, 0x706, 0x00);
    // GET_STREAM_FORMAT is verb 0x0A00, not GET_PARAMETER 0x0a: the parameter
    // returns the *formats the widget supports*, and comparing it with what was
    // asked for says every format is wrong.
    let echo = verb(&mut ring, &registers, codec, converter, 0x0a00, 0)
        .unwrap_or(0xffff_ffff) as u16;
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: converter ")
        .push_u64(converter as u64)
        .push_str(" says its format is ")
        .push_hex(echo as u64)
        .push_str(if echo as u16 == format { ", which is the one asked for\n" } else { ", which is NOT the one asked for\n" });
    line(text.as_str().as_bytes());

    // The tone: a quarter of a second of 440 Hz at 48 kHz, sixteen bits, two
    // channels, in a frame the controller can read.
    let samples = match crate::memory::user_frames_contiguous(16) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let rate = 48_000u32;
    let total = (rate / 4) as usize;
    for index in 0..total {
        // A sine by a small table-free approximation: the phase steps by
        // 440/48000 of a cycle each sample and the value is a triangle rounded
        // towards the sine by the square of the phase, which is close enough to
        // be measured as a frequency and cheap enough to compute here.
        let phase = (index as u32 * 440) % rate;
        let half = (phase as i64 * 2) as i64 / (rate as i64 / 2) - 2;
        let triangle = if half < 0 { -half } else { half } - 1;
        let value = (triangle * 8000) as i16;
        let bytes = value.to_le_bytes();
        let at = index * 4;
        // SAFETY: the frame is ours and `at` is inside it: total is 12000
        // samples of four bytes, which is 48000 bytes of the sixteen frames.
        unsafe {
            let base = crate::memory::direct(samples + at);
            base.write_volatile(bytes[0]);
            base.add(1).write_volatile(bytes[1]);
            base.add(2).write_volatile(bytes[0]);
            base.add(3).write_volatile(bytes[1]);
        }
    }
    crate::memory::flush_lines(samples, total * 4);
    {
        // The buffer as it is in memory, read back through the same window the
        // fill wrote through: a stream that plays silence is either a buffer of
        // silence or a descriptor pointing somewhere else, and these numbers say
        // which.
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: samples at ")
            .push_hex(samples as u64)
            .push_str(" hold");
        for index in 0..4usize {
            let value = unsafe {
                core::ptr::read_volatile(crate::memory::direct(samples + index * 4) as *const u32)
            };
            text.push_str(" ").push_hex(value as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }

    // The buffer descriptor list: one entry, the samples, and the length.
    let bdl = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    // SAFETY: the frame is ours.
    unsafe {
        // One descriptor is sixteen bytes: the address, then the length, then
        // the flags. This wrote the length at byte sixteen and the flags at
        // byte twenty-four, which are the *second* descriptor's address and
        // length: the first descriptor's length stayed zero, so the stream
        // completed a zero-length buffer at once and the position never left
        // zero while the status said it had finished.
        let entry = crate::memory::direct(bdl) as *mut u64;
        entry.write_volatile(samples as u64);
        entry.add(1).write_volatile(0);
        let length = (total * 4) as u32;
        (entry as *mut u32).add(2).write_volatile(length);
        // Interrupt on completion, so the status word says it played.
        (entry as *mut u32).add(3).write_volatile(1);
    }
    crate::memory::flush_lines(bdl, 32);

    // The stream descriptor for output stream 0.
    let stream = SD_OUT_BASE;
    registers.write8(stream + 0x00, 0); // stop
    registers.write32(stream + 0x18, (bdl as u32) & !0x7f);
    registers.write32(stream + 0x1c, (bdl >> 32) as u32);
    registers.write32(stream + 0x08, (total * 4) as u32);
    registers.write16(stream + 0x0c, 0); // last valid entry: the first
    registers.write16(stream + 0x12, format);
    registers.write8(stream + 0x00, 0x02); // run
    // The descriptor as it is in memory, and the stream's registers as the
    // controller holds them: a stream that does not move is one of two things,
    // a descriptor the controller cannot read or a stream it will not run, and
    // these numbers tell them apart without a guess.
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: descriptor says");
        for word in 0..4usize {
            let value = unsafe {
                core::ptr::read_volatile(crate::memory::direct(bdl + word * 4) as *const u32)
            };
            text.push_str(" ").push_hex(value as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }
    for (name, offset, wide) in [
        ("ctl", 0x00usize, true),
        ("sts", 0x03, false),
        ("lpib", 0x04, true),
        ("cbl", 0x08, true),
        ("lvi", 0x0c, false),
        ("fmt", 0x12, false),
        ("bdpl", 0x18, true),
        ("bdpu", 0x1c, true),
    ] {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: sd ").push_str(name).push_str(" ");
        if wide {
            text.push_hex(registers.read32(stream + offset) as u64);
        } else {
            text.push_hex(registers.read16(stream + offset) as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: stream running, ")
        .push_u64((total * 4) as u64)
        .push_str(" bytes, status ")
        .push_hex(registers.read8(stream + 0x03) as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    // Let it start, and report where the device says it got to.
    //
    // Three attempts at waiting for this stream to finish, all measured:
    // forty polls of ten milliseconds reported 46008 of 48000 here and 4116 on
    // the CI runner, where the recording left behind held the tone at full
    // amplitude - the stream had not stalled, the wait had ended. Twenty thousand
    // polls that stopped only when the position stopped moving reported 1772 of
    // 48000 and a recording twenty-two seconds long. A one-second wait and twenty
    // hundred-millisecond ones reported 22432. The reason is not this driver: the
    // emulator advances this register on the host's clock, and a guest spinning
    // in a tight loop starves the timer that moves it, so waiting harder moves it
    // less. What the position is good for is proving the stream runs and the codec
    // is consuming this buffer; what proves the tone is the recording.
    let length = (total * 4) as u32;
    let mut position_now = 0u32;
    for _ in 0..4 {
        let start = crate::boot::rdtsc();
        while crate::boot::rdtsc() - start < 100_000_000 {
            core::hint::spin_loop();
        }
        position_now = registers.read32(stream + 0x04);
        if position_now >= length {
            break;
        }
    }
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: the stream moved ")
            .push_u64(position_now as u64)
            .push_str(" of ")
            .push_u64(length as u64)
            .push_str(" bytes while this driver watched, and the recording is the proof of the tone\n");
        line(text.as_str().as_bytes());
    }
    let position = registers.read32(stream + 0x04);
    let status = registers.read8(stream + 0x03);
    registers.write8(stream + 0x00, 0);
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: played to position ")
        .push_u64(position as u64)
        .push_str(" of ")
        .push_u64((total * 4) as u64)
        .push_str(", status ")
        .push_hex(status as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());
    {
        // Which road every verb in this run took. A driver whose ring answered
        // every one of them is a driver whose main path works; one that fell
        // back is one whose ring is still a guess.
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: verbs through the ring ")
            .push_u64(RING_VERBS.load(core::sync::atomic::Ordering::Relaxed) as u64)
            .push_str(", through the immediate interface ")
            .push_u64(IMMEDIATE_VERBS.load(core::sync::atomic::Ordering::Relaxed) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
}
