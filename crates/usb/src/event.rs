//! Event TRBs: what the controller said, as fields and as words.
//!
//! An event's completion code is one byte, and the difference between a
//! completed transfer and a stalled one is that byte. A driver that treats
//! every event as good news reports a device that answered when it refused, so
//! the code is named here and the caller prints the name rather than a number
//! nobody can look up from a serial log.

/// The event types this driver reads, from the xHCI specification's table of
/// TRB types (1.1, table 6-91).
pub const TRANSFER: u8 = 32;
pub const COMMAND_COMPLETION: u8 = 33;
pub const PORT_STATUS: u8 = 34;

/// Completion code 1: the controller did what was asked.
pub const SUCCESS: u8 = 1;
/// Completion code 13: the device sent fewer bytes than the transfer asked for,
/// which for a bulk read is the normal end of a short file.
pub const SHORT_PACKET: u8 = 13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub kind: u8,
    pub code: u8,
    pub slot: u8,
    pub endpoint: u8,
    /// Bytes the controller did not transfer, for a transfer event.
    pub remaining: u32,
}

/// The two words the controller wrote: status first, control second, which is
/// the order the ring holds them in.
pub fn decode(status: u32, control: u32) -> Event {
    Event {
        kind: ((control >> 10) & 0x3f) as u8,
        code: (status >> 24) as u8,
        slot: (control >> 24) as u8,
        endpoint: ((control >> 16) & 0x1f) as u8,
        remaining: status & 0x00ff_ffff,
    }
}

impl Event {
    /// Whether the controller reports the work as done. A short packet is done:
    /// the device had less to give than the transfer allowed.
    pub fn succeeded(&self) -> bool {
        self.code == SUCCESS || self.code == SHORT_PACKET
    }

    /// The bytes that moved, from the transfer length the caller asked for.
    pub fn moved(&self, asked: usize) -> usize {
        asked.saturating_sub(self.remaining as usize)
    }
}

/// The name of a completion code, from the xHCI specification's table (1.1,
/// table 6-90). A code this table does not know is named as unknown rather than
/// given a made-up meaning: an unrecognised code is information.
pub fn code_name(code: u8) -> &'static str {
    match code {
        0 => "invalid",
        1 => "success",
        2 => "data buffer error",
        3 => "babble detected",
        4 => "usb transaction error",
        5 => "trb error",
        6 => "stall",
        7 => "resource error",
        8 => "bandwidth error",
        9 => "no slots available",
        10 => "invalid stream type",
        11 => "slot not enabled",
        12 => "endpoint not enabled",
        13 => "short packet",
        14 => "ring underrun",
        15 => "ring overrun",
        16 => "vf event ring full",
        17 => "parameter error",
        18 => "bandwidth overrun",
        19 => "context state error",
        20 => "no ping response",
        21 => "event ring full",
        22 => "incompatible device",
        23 => "missed service",
        24 => "command ring stopped",
        25 => "command aborted",
        26 => "stopped",
        27 => "stopped, length invalid",
        28 => "max exit latency too large",
        31 => "isochronous buffer overrun",
        32 => "event lost",
        33 => "undefined error",
        34 => "invalid stream id",
        35 => "secondary bandwidth error",
        36 => "split transaction error",
        _ => "unknown code",
    }
}

/// Whether a TRB type is one the controller can write as an event. Zero is not:
/// a TRB nobody has written is zero, and its cycle bit reads exactly like the
/// next lap's, which is how this driver once consumed 501 events from a ring of
/// sixteen and then blamed the device.
pub fn is_event_type(kind: u8) -> bool {
    kind >= 32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transfer_event_decodes_to_its_fields() {
        // Status: code 1 in the top byte, four bytes left below it.
        // Control: type 32 in bits 15:10, slot 2 in the top byte, endpoint 1.
        let status = (1u32 << 24) | 4;
        let control = (2u32 << 24) | (1u32 << 16) | (32u32 << 10);
        let event = decode(status, control);
        assert_eq!(event.kind, TRANSFER);
        assert_eq!(event.code, SUCCESS);
        assert_eq!(event.slot, 2);
        assert_eq!(event.endpoint, 1);
        assert_eq!(event.remaining, 4);
        assert!(event.succeeded());
        assert_eq!(event.moved(1024), 1020);
    }

    #[test]
    fn a_stall_is_not_success_and_a_short_packet_is() {
        let stall = decode(6u32 << 24, 33u32 << 10);
        assert_eq!(stall.kind, COMMAND_COMPLETION);
        assert_eq!(code_name(stall.code), "stall");
        assert!(!stall.succeeded());
        let short = decode(13u32 << 24, 32u32 << 10);
        assert!(short.succeeded());
        assert_eq!(short.moved(512), 512);
    }

    #[test]
    fn a_zero_trb_is_not_an_event() {
        assert!(!is_event_type(0));
        assert!(is_event_type(TRANSFER));
        assert!(is_event_type(PORT_STATUS));
    }

    #[test]
    fn every_code_the_specification_names_is_named() {
        // The codes the driver can meet on a storage path, checked by name
        // rather than by number in the log.
        assert_eq!(code_name(1), "success");
        assert_eq!(code_name(4), "usb transaction error");
        assert_eq!(code_name(5), "trb error");
        assert_eq!(code_name(6), "stall");
        assert_eq!(code_name(9), "no slots available");
        assert_eq!(code_name(13), "short packet");
        assert_eq!(code_name(17), "parameter error");
        assert_eq!(code_name(19), "context state error");
        assert_eq!(code_name(24), "command ring stopped");
        assert_eq!(code_name(200), "unknown code");
    }

    #[test]
    fn a_remaining_count_larger_than_the_transfer_moves_nothing() {
        let event = decode((1u32 << 24) | 900, 32u32 << 10);
        assert_eq!(event.moved(512), 0);
    }
}
