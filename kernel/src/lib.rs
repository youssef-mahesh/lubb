//! Lubb, the kernel.
//!
//! The machine and nothing that draws: the Limine handover and the memory map,
//! the framebuffer the firmware set up, the PS/2 controller, the TSC and CMOS
//! clock, the ACPI power port, and the services that put them behind the ABI's
//! traits.
//!
//! There is no desktop here. This crate compiles, and is tested, without one:
//! the frame loop and everything that paints live in the `os` crate above it.

#![no_std]

pub mod arch;
pub mod boot;
pub mod core;
pub mod drivers;
pub mod fault;
pub mod device;
pub mod device_bench;
pub mod files;
pub mod process;
pub mod windows;
pub mod fs;
pub mod fpu;
pub mod heap;
pub mod ipc;
pub mod machine;
pub mod memory;
pub mod platform;
pub mod syscall;
pub mod thread;
