//! Power: the one thing the desktop can do to the machine.

pub trait PowerService {
    /// Turns the machine off. On QEMU this is ACPI's shutdown port; on real
    /// hardware it is the same write.
    fn shutdown(&mut self);
    fn describe(&self) -> &'static str;
}
