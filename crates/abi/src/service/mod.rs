//! The services: everything the desktop needs from the machine, behind a
//! trait.
//!
//! The desktop never touches a port, a register or a piece of hardware. It
//! asks a service. Phase 1 ships two implementations of each: the real one in
//! the kernel, and a mock in `mock.rs` that the gallery runs on, so the kit can
//! be rendered on the build machine with no hardware at all.
//!
//! A service is deliberately small. It answers questions the desktop actually
//! asks; anything else would be an abstraction with no caller.

pub mod clock;
pub mod display;
pub mod input;
pub mod mock;
pub mod power;
pub mod storage;

pub use clock::{ClockService, WallClock};
pub use display::{DisplayInfo, DisplayService};
pub use input::{
    Button, ButtonEvent, Event, Events, InputService, Key, KeyEvent, Modifiers, Pointer,
    ScrollEvent,
};
pub use mock::Mock;
pub use power::PowerService;
pub use storage::{Entry, EntryKind, StorageService};
