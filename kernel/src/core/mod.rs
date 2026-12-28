//! The core: the frame loop and the services that feed it.
//!
//! This is the only place that knows every other part exists. It builds the
//! services from the drivers, hands them to the desktop, and presents what the
//! desktop drew.

pub mod interrupts;
pub mod services;
