#![no_std]

//! Where a reader is in an xHCI event ring, and when a TRB in it is an event.
//!
//! The controller writes event TRBs into a ring and software reads them in
//! order, and the only thing that says whether a TRB has been written is its
//! cycle bit: the controller flips it every time it wraps. That rule has one
//! hole, and this kernel fell into it. A TRB the controller has never written is
//! zero, and a zero TRB's cycle bit is zero - which is exactly what the reader
//! expects on every other lap. Read as an event, it is an event of type zero
//! with a zero code and a zero endpoint, and a reader that keeps finding those
//! keeps reading: the driver consumed 501 events out of a sixteen-TRB ring and
//! then reported a device that had gone quiet, when the device had answered
//! every transfer it was given.
//!
//! So the type is checked as well as the cycle: the controller never writes an
//! event of type zero, or of a type above the last one the specification
//! defines. A matching cycle with an impossible type means the reader has run
//! ahead of the controller, and the honest answer is that there is no event yet.
//!
//! The bookkeeping lives here, away from the memory it reads, so it can be
//! tested on the host against a ring of numbers: the kernel hands it a closure
//! that reads a TRB's control word out of the mapped page, and a test hands it a
//! vector.

/// Bytes per TRB. Every TRB is four dwords: parameter, status, control, and the
/// fourth is reserved.
pub const TRB_BYTES: usize = 16;

/// The cycle bit in a TRB's control word.
pub const TRB_CYCLE: u32 = 1 << 0;
/// Where the type field starts in a control word.
pub const TRB_TYPE_SHIFT: u32 = 10;
/// The width of the type field.
pub const TRB_TYPE_MASK: u32 = 0x3f;

/// A transfer event, which is what a completed transfer produces.
pub const TRB_TRANSFER_EVENT: u32 = 32;
/// The last event type the specification defines (a No-Op event). A type above
/// this is not an event, whatever its cycle bit says.
pub const TRB_LAST_EVENT: u32 = 37;

/// Where a reader is: the index of the next TRB to look at, and the cycle it
/// expects there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRing {
    index: usize,
    cycle: u32,
    trbs: usize,
}

impl EventRing {
    /// A reader at `index`, expecting `cycle`, in a ring of `trbs` entries.
    pub fn new(index: usize, cycle: u32, trbs: usize) -> Self {
        EventRing { index, cycle, trbs }
    }

    /// The index of the next TRB to look at.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The cycle the reader expects at that index.
    pub fn cycle(&self) -> u32 {
        self.cycle
    }

    /// The next event the controller has written, if it has written one.
    ///
    /// `control_at` reads the control word of the TRB at an index. The position
    /// moves past the event before it is returned, so the same event is never
    /// read twice.
    pub fn next(&mut self, control_at: impl Fn(usize) -> u32) -> Option<usize> {
        let control = control_at(self.index);
        if control & TRB_CYCLE != self.cycle {
            return None;
        }
        let kind = (control >> TRB_TYPE_SHIFT) & TRB_TYPE_MASK;
        if kind == 0 || kind > TRB_LAST_EVENT {
            // Written by nobody: a reserved type, so the position has run ahead
            // of the controller. Leave the position where it is.
            return None;
        }
        let found = self.index;
        self.index += 1;
        if self.index == self.trbs {
            self.index = 0;
            self.cycle ^= 1;
        }
        Some(found)
    }
}

/// A control word for an event TRB of `kind` with the given cycle bit.
pub fn control_word(kind: u32, cycle: u32) -> u32 {
    (kind << TRB_TYPE_SHIFT) | (cycle & TRB_CYCLE)
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// A ring of `trbs` control words, with a producer that writes in order the
    /// way the controller does: it writes the next TRB with its current cycle
    /// and flips the cycle when it wraps.
    struct Fake {
        words: Vec<u32>,
        at: usize,
        cycle: u32,
    }

    impl Fake {
        fn new(trbs: usize) -> Fake {
            Fake { words: vec![0; trbs], at: 0, cycle: 1 }
        }

        fn write(&mut self, kind: u32) {
            self.words[self.at] = control_word(kind, self.cycle);
            self.at += 1;
            if self.at == self.words.len() {
                self.at = 0;
                self.cycle ^= 1;
            }
        }

        fn control_at(&self) -> impl Fn(usize) -> u32 + '_ {
            move |index| self.words[index]
        }
    }

    #[test]
    fn reads_events_in_order_and_wraps() {
        let mut ring = EventRing::new(0, 1, 4);
        let mut fake = Fake::new(4);
        for _ in 0..3 {
            fake.write(TRB_TRANSFER_EVENT);
        }
        for expected in 0..3 {
            assert_eq!(ring.next(fake.control_at()), Some(expected));
        }
        // Nothing more has been written: the fourth slot is still zero.
        assert_eq!(ring.next(fake.control_at()), None);
        // The position has not moved because of that.
        assert_eq!(ring.index(), 3);
        assert_eq!(ring.cycle(), 1);
    }

    #[test]
    fn the_cycle_flips_at_the_wrap() {
        let mut ring = EventRing::new(0, 1, 2);
        let mut fake = Fake::new(2);
        fake.write(TRB_TRANSFER_EVENT);
        fake.write(TRB_TRANSFER_EVENT);
        assert_eq!(ring.next(fake.control_at()), Some(0));
        assert_eq!(ring.next(fake.control_at()), Some(1));
        // Two events consumed: the reader is at the start, expecting cycle 0.
        assert_eq!(ring.index(), 0);
        assert_eq!(ring.cycle(), 0);
    }

    #[test]
    fn an_unwritten_slot_after_a_wrap_is_not_an_event() {
        // The failure this module exists for: the reader is one lap in, expects
        // cycle zero, and the next slot has never been written - so it is zero,
        // and zero has cycle zero.
        let mut ring = EventRing::new(0, 0, 4);
        let words = vec![0u32; 4];
        assert_eq!(ring.next(|index| words[index]), None);
        assert_eq!(ring.index(), 0);
    }

    #[test]
    fn a_reserved_type_is_not_an_event() {
        let mut ring = EventRing::new(0, 1, 4);
        // Cycle matches, type zero: not written by any controller.
        let words = vec![1u32, 0, 0, 0];
        assert_eq!(ring.next(|index| words[index]), None);
        // A type above the last event type is not one either.
        let words = vec![control_word(TRB_LAST_EVENT + 1, 1), 0, 0, 0];
        assert_eq!(ring.next(|index| words[index]), None);
        // The last event type the specification defines is.
        let words = vec![control_word(TRB_LAST_EVENT, 1), 0, 0, 0];
        assert_eq!(ring.next(|index| words[index]), Some(0));
    }

    #[test]
    fn valid_events_after_a_wrap_are_read() {
        let mut ring = EventRing::new(0, 1, 4);
        let mut fake = Fake::new(4);
        // A full lap, so the producer and the reader both flip.
        for _ in 0..4 {
            fake.write(TRB_TRANSFER_EVENT);
        }
        for expected in 0..4 {
            assert_eq!(ring.next(fake.control_at()), Some(expected));
        }
        assert_eq!(ring.cycle(), 0);
        // The next lap: written with cycle zero, and read.
        fake.write(TRB_TRANSFER_EVENT);
        fake.write(TRB_TRANSFER_EVENT);
        assert_eq!(ring.next(fake.control_at()), Some(0));
        assert_eq!(ring.next(fake.control_at()), Some(1));
        assert_eq!(ring.next(fake.control_at()), None);
    }

    #[test]
    fn consecutive_events_across_two_wraps() {
        let mut ring = EventRing::new(0, 1, 3);
        let mut fake = Fake::new(3);
        let mut seen = 0;
        // Nine events over three laps, written and read one at a time.
        for _ in 0..9 {
            fake.write(TRB_TRANSFER_EVENT);
            assert!(ring.next(fake.control_at()).is_some(), "an event was pending and was not read");
            seen += 1;
        }
        assert_eq!(seen, 9);
        assert_eq!(ring.index(), fake.at);
        assert_eq!(ring.cycle(), fake.cycle);
    }

    #[test]
    fn no_false_timeout_while_events_are_arriving() {
        // A reader that polls between the producer's writes must never report
        // "nothing" while an event it has not read is waiting: that report is
        // what a driver turns into a timeout.
        let mut ring = EventRing::new(0, 1, 4);
        let mut fake = Fake::new(4);
        let mut written = 0;
        let mut read = 0;
        for step in 0..40 {
            if step % 3 != 2 {
                fake.write(TRB_TRANSFER_EVENT);
                written += 1;
            }
            while ring.next(fake.control_at()).is_some() {
                read += 1;
            }
            // Everything written so far has been read, and nothing more.
            assert_eq!(read, written);
        }
    }

    #[test]
    fn an_event_written_behind_the_reader_is_not_seen_until_it_wraps() {
        // The controller cannot do this, but the test says what the rule is: the
        // reader is at index 1 and the controller writes index 3 first. The
        // reader waits at 1 rather than skipping ahead.
        let mut ring = EventRing::new(1, 1, 4);
        let mut words = vec![0u32; 4];
        words[3] = control_word(TRB_TRANSFER_EVENT, 1);
        assert_eq!(ring.next(|index| words[index]), None);
        assert_eq!(ring.index(), 1);
    }
}
