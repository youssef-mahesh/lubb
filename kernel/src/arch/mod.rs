//! The architecture: the parts that are x86_64 and nothing else.
//!
//! The clock is the TSC and the CMOS RTC, power is the ACPI shutdown port, and
//! the port IO the drivers use lives here. Anything above this directory talks
//! to a service trait instead.

pub mod acpi;
pub mod apic;
pub mod clock;
pub mod gdt;
pub mod power;
