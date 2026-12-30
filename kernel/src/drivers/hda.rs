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
const STATESTS: usize = 0x0e;
// The command and response ring registers, at the offsets the specification
// gives them. These were wrong by one register each on the first pass - the
// command ring's base was written into the size register and its write pointer
// into the response pointer's neighbour - and the symptom was a controller that
// accepted every write and answered nothing, which reads like a dead codec
// rather than a wrong offset.
// Measured, not assumed: the byte map of the block after reset shows the two
// size registers' reset value of 0x42 at 0x4e and 0x5e, which is where the
// specification puts them - after the write pointers, not before them. The
// layout is: bases at 0x40/0x44 and 0x50/0x54, read pointers at 0x48 and 0x58,
// control and status bytes at 0x4a/0x4b and 0x5a/0x5b, write pointers at 0x4c
// and 0x5c, and the sizes at 0x4e and 0x5e. Two earlier versions of this file
// had the pointers and sizes swapped, and the symptom was identical both times:
// every write accepted, no command ever processed.
const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBRP: usize = 0x48;
const CORBCTL: usize = 0x4a;
const CORBSTS: usize = 0x4b;
const CORBWP: usize = 0x4c;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
const RIRBRP: usize = 0x58;
const RIRBCTL: usize = 0x5a;
const RIRBSTS: usize = 0x5b;
const RIRBWP: usize = 0x5c;
const RIRBSIZE: usize = 0x5e;
const SD_OUT_BASE: usize = 0x80;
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
        // SAFETY: the ring is a frame the kernel owns, reached through the
        // direct map, and `write` is inside its entry count.
        unsafe {
            let entry = crate::memory::direct(self.corb + self.write as usize * 4) as *mut u32;
            entry.write_volatile(word);
        }
        crate::memory::flush_lines(self.corb + self.write as usize * 4, 4);
        self.write = (self.write + 1) % self.entries as u16;
        registers.write16(CORBWP, self.write);
        // The codec raises the response write pointer; the response is the
        // entry before it.
        for _ in 0..200_000 {
            let pointer = registers.read16(RIRBWP);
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
                return Some(response);
            }
        }
        None
    }
}

fn parameter(ring: &mut Ring, registers: &Registers, codec: u8, node: u8, id: u16) -> u32 {
    ring.command(registers, codec, node, 0x0f00, id).unwrap_or(0xffff_ffff)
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

    // A probe of the ring registers before they are used: each offset is
    // written with a value that names itself, and read back. A register that
    // does not hold what was written is not the register the specification says
    // it is, and this is the cheapest way to find that out instead of guessing
    // at a setup order. Four to a line, because the formatter's buffer is
    // bounded and a long line is silently cut in the middle.
    {
        let mut written = [0u32; 11];
        let offsets = [0x38usize, 0x3c, 0x40, 0x44, 0x48, 0x4c, 0x50, 0x54, 0x58, 0x5c, 0x60];
        for (index, offset) in offsets.iter().enumerate() {
            written[index] = 0x1122_0000 | *offset as u32;
            registers.write32(*offset, written[index]);
        }
        for chunk in offsets.chunks(4) {
            let mut text = abi::fmt::Buf::new();
            text.push_str("hda: probe");
            for offset in chunk {
                text.push_str(" ")
                    .push_hex(*offset as u64)
                    .push_str("=")
                    .push_hex(registers.read32(*offset) as u64);
            }
            text.push_str("\n");
            line(text.as_str().as_bytes());
        }
        // Read the two registers that matter as their own widths, too: a
        // sixteen-bit read of an eight-bit register and the other way round are
        // how a driver convinces itself it is looking at the wrong thing.
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: as written, 0x58 ")
            .push_hex(registers.read8(0x58) as u64)
            .push_str(", 0x5e ")
            .push_hex(registers.read16(0x5e) as u64)
            .push_str(", 0x5c ")
            .push_hex(registers.read8(0x5c) as u64)
            .push_str(", 0x60 ")
            .push_hex(registers.read16(0x60) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
        // Put back what the reset left, so the probe cannot be the reason the
        // ring fails later.
        for offset in offsets.iter() {
            registers.write32(*offset, 0);
        }
    }

    // The command ring: one frame of entries and one frame of responses, both
    // reached through the direct map. 256 entries is what CORBSIZE says when
    // its low bits are 0b10.
    let corb = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    let rirb = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    registers.write8(CORBSIZE, 0x02);
    registers.write32(CORBLBASE, (corb as u32) & !0x7f);
    registers.write32(CORBUBASE, (corb >> 32) as u32);
    registers.write16(CORBRP, 0);
    registers.write16(CORBRP, 0x8000);
    // The specification says this bit clears itself. This controller leaves it
    // set, and a command ring that is still in reset accepts every command and
    // processes none - which is what "the read pointer stays at zero" meant.
    registers.write16(CORBRP, 0);
    registers.write16(CORBWP, 0);
    registers.write8(RIRBSIZE, 0x02);
    registers.write32(RIRBLBASE, (rirb as u32) & !0x7f);
    registers.write32(RIRBUBASE, (rirb >> 32) as u32);
    registers.write16(RIRBWP, 0x8000);
    registers.write16(RIRBWP, 0);
    // Both rings have to be told to run: CORBCTL bit 1 starts the command ring
    // and RIRBCTL bit 1 lets the controller write responses. Without the second
    // one every command goes out and nothing comes back, which reads exactly
    // like a codec that answers 0xffffffff to everything.
    registers.write8(CORBCTL, 0x02);
    registers.write8(RIRBCTL, 0x02);
    // Both pointers to zero before the first command: the probe above leaves
    // the ring in whatever state its garbage writes put it in, and a response
    // pointer that starts at 66 makes the first response unreadable.
    registers.write16(CORBWP, 0);
    registers.write16(CORBRP, 0);
    registers.write16(RIRBWP, 0);
    registers.write16(RIRBRP, 0);
    // The response ring's real size: the register ignores writes on this
    // controller, and its reset value of 0 means two entries.
    let response_size = registers.read8(RIRBSIZE);
    let responses = match response_size & 0x3 {
        0 => 2,
        1 => 16,
        _ => 256,
    };
    let mut ring = Ring {
        corb,
        rirb,
        entries: 256,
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
            .push_str(", rirb size ")
            .push_hex(registers.read8(RIRBSIZE) as u64)
            .push_str("\n");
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
            .push_hex(registers.read16(CORBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    let vendor = parameter(&mut ring, &registers, codec, 0, 0x00);
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: after one command corbwp reads ")
            .push_hex(registers.read16(CORBWP) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("hda: after: corbrp ")
            .push_hex(registers.read16(CORBRP) as u64)
            .push_str(" rirbwp ")
            .push_hex(registers.read16(RIRBWP) as u64)
            .push_str(" corbsts ")
            .push_hex(registers.read8(CORBSTS) as u64)
            .push_str(" rirbsts ")
            .push_hex(registers.read8(RIRBSTS) as u64)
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
        ring.command(&registers, codec, node, 0x705, 0);
        ring.command(&registers, codec, node, 0x300, 0xb000);
        if node == pin {
            ring.command(&registers, codec, node, 0x707, 0x40);
            ring.command(&registers, codec, node, 0x70c, 0x02);
        }
    }

    // The converter's format: 48 kHz, 16 bits, two channels. The format word is
    // the spec's: channels minus one in bits 0-3, bits per sample in 4-6 (1 is
    // sixteen), base rate 48 kHz with no multiplier.
    let format: u16 = 0x0011;
    ring.command(&registers, codec, converter, 0x200, format);
    ring.command(&registers, codec, converter, 0x706, 0x10);
    let echo = parameter(&mut ring, &registers, codec, converter, 0x0a);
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

    // The buffer descriptor list: one entry, the samples, and the length.
    let bdl = match crate::memory::user_frames_contiguous(1) {
        Ok(frame) => frame,
        Err(_) => return,
    };
    // SAFETY: the frame is ours.
    unsafe {
        let entry = crate::memory::direct(bdl) as *mut u64;
        entry.write_volatile(samples as u64);
        entry.add(1).write_volatile(0);
        let length = (total * 4) as u64;
        (entry as *mut u32).add(4).write_volatile(length as u32);
        (entry as *mut u32).add(5).write_volatile(0);
        // Interrupt on completion, so the status word says it played.
        (entry as *mut u32).add(6).write_volatile(1);
        (entry as *mut u32).add(7).write_volatile(0);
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
    let mut text = abi::fmt::Buf::new();
    text.push_str("hda: stream running, ")
        .push_u64((total * 4) as u64)
        .push_str(" bytes, status ")
        .push_hex(registers.read8(stream + 0x03) as u64)
        .push_str("\n");
    line(text.as_str().as_bytes());

    // Let it play out: a quarter of a second is 250 milliseconds, and the
    // controller's own position register is what says how far it got.
    for _ in 0..40 {
        let position = registers.read32(stream + 0x04);
        if position >= (total * 4) as u32 {
            break;
        }
        // Ten milliseconds of spinning on the time stamp counter: the clock
        // rate is not known here and a fixed count is enough to let a quarter
        // of a second of samples drain.
        let start = crate::boot::rdtsc();
        while crate::boot::rdtsc() - start < 30_000_000 {
            core::hint::spin_loop();
        }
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
}
