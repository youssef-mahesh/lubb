//! Lubb memory subsystem.
//!
//! Built to carry a real user program from the start: spawn-only, no
//! copy-on-write, no demand paging, no swap, no page cache.
//!
//! Architecture-specific detail is confined to [`arch`]. Nothing here
//! allocates on the heap; every structure is either caller-supplied memory or
//! a frame the allocator handed out.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod arch;
pub mod frame;
pub mod guard;
pub mod heap;
pub mod layout;
pub mod paging;
pub mod region;

/// 4 KiB pages, 512 entries per table, four levels.
pub const PAGE_SHIFT: usize = 12;
pub const PAGE_SIZE: usize = 1 << PAGE_SHIFT;
pub const ENTRY_COUNT: usize = 512;
