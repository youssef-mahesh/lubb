//! The drivers: the hardware this kernel can actually talk to.
//!
//! A PS/2 controller with a keyboard and a mouse, and the framebuffer the
//! firmware handed over. Each one implements a service trait from the ABI, so
//! the frame loop never sees the hardware, only the trait.

pub mod ahci;
pub mod framebuffer;
pub mod hda;
pub mod keyboard;
pub mod net;
pub mod ps2;
pub mod xhci;
