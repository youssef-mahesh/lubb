//! Where a scene's memory comes from.
//!
//! Nothing here says who owns the memory: an arena is the kernel's heap on one
//! side and a region a program was granted on the other, and both sides
//! implement this trait rather than one of them defining it for the other.

pub trait Arena {
    fn words(&self, len: usize) -> Option<&'static mut [u32]>;
    fn bytes(&self, len: usize, align: usize) -> Option<&'static mut [u8]>;
}
