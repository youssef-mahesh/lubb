//! The ABI: the contract between a program and the machine under it.
//!
//! Four things and no more: a surface to draw on, a queue of events, a
//! millisecond clock, and the act of presenting what was drawn. Everything
//! else in this system is built on these, and any one of them can be replaced
//! by another implementation without anything above noticing.

#![no_std]

pub mod arena;
pub mod bootstrap;
pub mod color;
pub mod fmt;
pub mod service;
pub mod ipc;
pub mod machine;
pub mod memory;
pub mod space;
pub mod surface;
pub mod thread;

pub use color::Color;
pub use surface::{PixelFormat, Rect, Surface};

/// The frame handoff. A compositor presents a rectangle of a surface; what
/// happens next - a framebuffer write, a virtio queue, a scanout - is the
/// implementation's business.
pub trait Present {
    /// Hand the pixels in `area` of `surface` to the display.
    fn present(&mut self, surface: &Surface, area: Rect);
}
