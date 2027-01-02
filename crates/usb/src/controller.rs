//! The controller's own arithmetic: how big a context is, how many scratchpad
//! buffers it wants, and what to do about a port from its status word.
//!
//! Three decisions live here because each one is a place where a controller
//! that declares itself differently from QEMU's is a controller this driver
//! would otherwise misread, and because each is a function of a register value
//! that a test can supply without a controller.

/// The xHCI context size: 32 bytes unless HCCPARAMS1 bit 2 says 64.
///
/// Every context in the device context array, the input context and the output
/// context is this size, so a driver that assumes 32 on a controller that
/// declares 64 writes its endpoint contexts into the middle of the slot context
/// and gets a parameter error from a controller that is working perfectly.
pub fn context_bytes(hccparams1: u32) -> usize {
    if hccparams1 & (1 << 2) != 0 {
        64
    } else {
        32
    }
}

/// How many scratchpad buffers the controller wants, from HCSPARAMS2: the low
/// five bits at 31:27 and the high five at 25:21, high above low.
///
/// The low field is *not* bits 4:0, which is the tempting read and the wrong
/// one: bits 3:0 are the isochronous scheduling threshold and bit 4 is part of
/// ERST Max. QEMU's xHCI declares 0x0f there, so the wrong read reports fifteen
/// scratchpad buffers on a controller that wants none - which is what this code
/// did on its first boot, and the reason the test below carries that value.
pub fn scratchpad_count(hcsparams2: u32) -> u32 {
    let low = (hcsparams2 >> 27) & 0x1f;
    let high = (hcsparams2 >> 21) & 0x1f;
    (high << 5) | low
}

/// The bytes the scratchpad buffer array needs: one 64-bit address per buffer,
/// rounded up to the 64-byte alignment the specification requires of it.
pub fn scratchpad_array_bytes(count: u32) -> usize {
    (count as usize * 8 + 63) & !63
}

/// Where each context sits inside an input or output context, for a controller
/// that lays out contexts of `bytes` each. Index zero is the input control
/// context (or, in a device context, the slot context); the endpoints follow in
/// order, so endpoint n's context is at index n + 1.
///
/// The layout is the multiplication nobody notices: at 32 bytes endpoint one IN
/// is at 128, and at 64 bytes the same endpoint is at 256. A driver that writes
/// 128 on a controller that declares 64 puts an interrupt endpoint's context
/// inside the endpoint-zero context and gets a parameter error from a controller
/// that is behaving correctly.
pub fn context_at(bytes: usize, index: usize) -> usize {
    bytes * index
}

/// Endpoint context index for a device context index: the slot is index zero of
/// a device context and the endpoints start at one, while a DCI numbers the slot
/// as one and the endpoints from two.
pub fn endpoint_context(bytes: usize, dci: u32) -> usize {
    context_at(bytes, 1 + dci as usize)
}

/// The device context base address array is one pointer per slot plus one: slot
/// zero's entry is the scratchpad array, not a device.
pub fn context_array_bytes(slots: usize) -> usize {
    (slots + 1) * 8
}

/// A port's status word, as the driver reads it: the bits it decides on.
pub const CCS: u32 = 1 << 0; // current connect status
pub const PED: u32 = 1 << 1; // port enabled, and writing one disables it
pub const PP: u32 = 1 << 9; // port power
pub const PR: u32 = 1 << 4; // port reset, still in progress while set
pub const PRC: u32 = 1 << 21; // port reset change, write one to clear
pub const SPEED_SHIFT: u32 = 10;

/// What to do about a port, given its status word and how long it has been
/// waited on. The order of the checks is the decision: a port with no device is
/// not powered, reset or waited on; an enabled port is addressed whether or not
/// its reset-change bit is still set; a port that never enables is given up on
/// rather than waited on forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing is plugged in.
    Empty,
    /// A device is there and the port is not powered: power it, then wait.
    Power,
    /// Ask for a reset.
    Reset,
    /// A reset finished and its change bit is set: clear it.
    ClearReset,
    /// The port is enabled: the device can be addressed.
    Address,
    /// Nothing to do yet.
    Wait,
    /// It never came up inside the limit.
    GiveUp,
}

pub fn next(portsc: u32, polls: u32, limit: u32) -> Step {
    if portsc & CCS == 0 {
        return Step::Empty;
    }
    if portsc & PP == 0 {
        return Step::Power;
    }
    if portsc & PED != 0 {
        return Step::Address;
    }
    if portsc & PRC != 0 {
        return Step::ClearReset;
    }
    if portsc & PR != 0 {
        return Step::Wait;
    }
    if polls == 0 {
        return Step::Reset;
    }
    if polls >= limit {
        return Step::GiveUp;
    }
    Step::Wait
}

pub fn speed(portsc: u32) -> u8 {
    ((portsc >> SPEED_SHIFT) & 0xf) as u8
}

/// The speed names the xHCI specification gives PORTSC's speed field.
pub fn speed_name(speed: u8) -> &'static str {
    match speed {
        1 => "full",
        2 => "low",
        3 => "high",
        4 => "super",
        5 => "super plus",
        _ => "unknown",
    }
}

/// The bits a write to PORTSC must carry: the ones the controller reads back as
/// state, and none of the ones where a one means "clear this" or "disable the
/// port". Writing the read value straight back would clear every change bit and
/// disable an enabled port, which is how a driver resets a device it has just
/// brought up.
pub const KEEP: u32 = (0x7ff << 16) | PP | (0xf << 5) | PR;

pub fn write_value(state: u32, set: u32) -> u32 {
    (state & KEEP) | set
}

/// The port change bits: write a one to a bit to say the change has been seen.
/// A driver that never clears them reads a port that has "just changed" for the
/// rest of the boot, and a port whose change bit is set is a port a controller
/// may refuse to reset again.
pub const CHANGES: u32 = (1 << 23) | (1 << 22) | (1 << 21) | (1 << 20) | (1 << 19) | (1 << 18) | (1 << 17);

/// A write that turns the port's power on and changes nothing else.
pub fn power_on(state: u32) -> u32 {
    write_value(state, PP)
}

/// A write that acknowledges every change bit and leaves the port's state
/// alone: no reset, no power change, and above all no one in the enable bit,
/// where a one disables the port.
pub fn clear_changes(state: u32) -> u32 {
    write_value(state, CHANGES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controller_that_declares_sixty_four_byte_contexts_gets_them() {
        assert_eq!(context_bytes(0), 32);
        assert_eq!(context_bytes(1 << 2), 64);
        // The bit is bit 2, not bit 0 or 3: a driver that reads the wrong bit
        // gets the wrong stride from a controller that is right.
        assert_eq!(context_bytes(1 << 0), 32);
        assert_eq!(context_bytes(1 << 3), 32);
    }

    #[test]
    fn the_scratchpad_count_is_two_fields_with_the_high_one_on_top() {
        assert_eq!(scratchpad_count(0), 0);
        assert_eq!(scratchpad_count(4 << 27), 4);
        assert_eq!(scratchpad_count(1 << 21), 32);
        assert_eq!(scratchpad_count((1 << 21) | (4 << 27)), 36);
        assert_eq!(scratchpad_count((0x1f << 21) | (0x1f << 27)), 1023);
    }

    #[test]
    fn the_isochronous_threshold_is_not_read_as_scratchpad_buffers() {
        // QEMU's xHCI declares HCSPARAMS2 = 0x0f: fifteen in the low bits, and
        // fifteen scratchpad buffers is what this code reported on its first
        // boot, refusing to drive a controller that wanted none.
        assert_eq!(scratchpad_count(0x0f), 0);
        // And ERST Max at bit 4 is not part of the count either.
        assert_eq!(scratchpad_count(0x10), 0);
    }

    #[test]
    fn the_scratchpad_array_is_aligned_and_holds_one_pointer_per_buffer() {
        assert_eq!(scratchpad_array_bytes(0), 0);
        assert_eq!(scratchpad_array_bytes(4), 64);
        assert_eq!(scratchpad_array_bytes(8), 64);
        assert_eq!(scratchpad_array_bytes(9), 128);
    }

    #[test]
    fn the_layout_moves_every_context_when_the_size_changes() {
        // 32-byte contexts: control 0, slot 32, endpoint zero 64, endpoint one
        // in (dci 3) 128 - which is where the driver wrote it before this
        // function existed, and the reason the 32-byte path still works.
        assert_eq!(context_at(32, 0), 0);
        assert_eq!(context_at(32, 1), 32);
        assert_eq!(context_at(32, 2), 64);
        assert_eq!(endpoint_context(32, 3), 128);
        // 64-byte contexts: the same contexts, twice as far apart.
        assert_eq!(context_at(64, 1), 64);
        assert_eq!(context_at(64, 2), 128);
        assert_eq!(endpoint_context(64, 3), 256);
    }

    #[test]
    fn no_two_contexts_overlap_at_either_size() {
        for bytes in [32usize, 64] {
            let mut seen = [0usize; 34];
            for index in 0..34 {
                let at = context_at(bytes, index);
                assert_eq!(at, index * bytes);
                assert!(at + bytes <= 4096, "a context runs past the frame");
                seen[index] = at;
            }
            // Every offset is its own: a context written over another is the
            // fault this layout exists to prevent.
            for first in 0..seen.len() {
                for second in (first + 1)..seen.len() {
                    assert_ne!(seen[first], seen[second]);
                }
            }
        }
    }

    #[test]
    fn the_context_array_has_an_entry_for_slot_zero() {
        assert_eq!(context_array_bytes(64), 65 * 8);
    }

    #[test]
    fn a_port_walks_from_empty_to_addressed() {
        // Empty: no device.
        assert_eq!(next(0, 0, 100), Step::Empty);
        // A device, but the port is not powered.
        assert_eq!(next(CCS, 0, 100), Step::Power);
        // Powered and connected: ask for a reset.
        assert_eq!(next(CCS | PP, 0, 100), Step::Reset);
        // The reset is running.
        assert_eq!(next(CCS | PP | PR, 1, 100), Step::Wait);
        // The reset finished with its change bit set.
        assert_eq!(next(CCS | PP | PRC, 2, 100), Step::ClearReset);
        // Enabled: address it, even with the change bit still set.
        assert_eq!(next(CCS | PP | PED | PRC, 3, 100), Step::Address);
        // The port the boot met: portsc 0x21203.
        assert_eq!(next(0x21203, 0, 100), Step::Address);
        assert_eq!(speed(0x21203), 4);
        assert_eq!(speed_name(speed(0x21203)), "super");
    }

    #[test]
    fn a_port_that_never_enables_is_given_up_on() {
        assert_eq!(next(CCS | PP, 99, 100), Step::Wait);
        assert_eq!(next(CCS | PP, 100, 100), Step::GiveUp);
    }

    #[test]
    fn writing_a_port_status_never_disables_the_port_it_just_enabled() {
        let enabled = CCS | PP | PED | (4 << SPEED_SHIFT) | PRC;
        let value = write_value(enabled, PRC);
        assert_eq!(value & PED, 0, "a one in PED disables the port");
        assert_eq!(value & CCS, 0);
        assert_eq!(value & PP, PP);
        assert_eq!(value & PRC, PRC, "the change bit is how it gets cleared");
        // The speed field is read-only in PORTSC, so a write that leaves it
        // zero changes nothing. Keeping it would only hide which bits of the
        // word a write is allowed to mean anything in.
        assert_eq!(value & (0xf << SPEED_SHIFT), 0);
    }

    #[test]
    fn powering_a_port_changes_only_its_power() {
        let state = CCS | (3 << SPEED_SHIFT);
        let value = power_on(state);
        assert_eq!(value & PP, PP);
        assert_eq!(value & PED, 0);
        assert_eq!(value & PR, 0);
        assert_eq!(value & CHANGES, 0);
    }

    #[test]
    fn clearing_the_change_bits_acknowledges_every_one_and_disables_nothing() {
        let state = CCS | PP | PED | PRC | (1 << 17) | (1 << 23) | (4 << SPEED_SHIFT);
        let value = clear_changes(state);
        assert_eq!(value & CHANGES, CHANGES, "each change bit is written one");
        assert_eq!(value & PED, 0, "a one in PED disables the port");
        assert_eq!(value & PR, 0, "a one in PR would reset it again");
        assert_eq!(value & PP, PP, "the power state is kept as it was");
    }

    #[test]
    fn a_reset_write_keeps_the_state_bits_it_must_and_none_it_must_not() {
        let connected = CCS | PP | (3 << SPEED_SHIFT);
        let value = write_value(connected, PR);
        assert_eq!(value & PR, PR);
        assert_eq!(value & PED, 0);
        assert_eq!(value & PRC, 0);
    }
}
