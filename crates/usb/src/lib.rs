#![cfg_attr(not(test), no_std)]

//! The parts of USB and xHCI that touch no device.
//!
//! Descriptors are bytes a device sent and a walk over them is arithmetic; a
//! port's status word is bits and what to do about them is a decision; an event
//! TRB is fields. None of that needs a controller, and all of it is where the
//! faults were: a driver that walked descriptors by a fixed stride read a
//! string descriptor as an endpoint, and one that read a masked signature as a
//! disk spent three days on a volume that would not mount. So the arithmetic
//! lives here, in a crate with no port I/O and no unsafe, and it is tested on
//! the host - `cargo test -p lubb-usb --target x86_64-unknown-linux-gnu` - while
//! the kernel keeps only the part that must talk to silicon.
//!
//! The source for every rule here is the USB 2.0 specification (chapter 9,
//! descriptors), the USB 3.2 specification (chapter 9), and the xHCI
//! specification 1.1 (chapter 4, data structures; chapter 6, completion codes).
//! Where this code departs from them it says so where it departs.

pub mod controller;
pub mod descriptor;
pub mod event;

/// A descriptor walk that could not finish, with the reason rather than a zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walk {
    /// Fewer bytes than the descriptor's own fixed part.
    TooShort,
    /// The bytes are not the descriptor kind that was asked for.
    NotThatKind,
    /// The header says the set is longer than the bytes that arrived.
    Truncated,
    /// A descriptor's length field is impossible: below two, or past the end.
    BadLength(usize),
}
