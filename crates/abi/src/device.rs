//! A block device, in the one shape more than one driver already has.
//!
//! Two drivers in this kernel move sectors: the ATA one over AHCI and the one
//! behind the USB stick. Their code shares nothing but its shape - one sector
//! in, a buffer out, a yes or a no - and the shape was already identical before
//! anything named it: `ahci::mounted_sector` and `xhci::disk_sector` take the
//! same arguments and answer the same way.
//!
//! Naming it makes it a seam. A caller can hold `&dyn Device` and not know
//! which driver answered; the kernel can hand the same request to a driver by
//! calling it, or to a server thread by sending it a message, and the trait is
//! the thing both paths satisfy. What the trait deliberately does not do is
//! pretend the two drivers are the same device: each keeps its own error, and
//! the completion carries the driver's own status rather than a flattened one.

/// Why a device did not do what was asked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceError {
    /// The device is not there, or never answered.
    Absent,
    /// The device answered, and the answer was no.
    Refused,
    /// The request was not one this device can carry.
    Unsupported,
}

/// What a device is, for a log line and for a panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DeviceInfo {
    /// Short name of the driver that answered: "ata" or "usb".
    pub driver: &'static str,
    /// Sectors the device says it has, or zero when it does not say.
    pub sectors: u64,
    /// Bytes in a sector as this device moves them. Both are 512 today; the
    /// field exists so a caller cannot assume it.
    pub sector_bytes: usize,
}

/// A device that moves whole sectors.
pub trait Device {
    /// Reads one sector into `out`.
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> Result<(), DeviceError>;

    /// Writes one sector from `bytes`.
    fn store(&self, lba: u64, bytes: &[u8; 512]) -> Result<(), DeviceError>;

    /// What this device is.
    fn info(&self) -> DeviceInfo;

    /// A round trip that touches no device: the seam's own cost.
    ///
    /// It exists to be measured. Without an operation that does nothing, a
    /// timing of the call path and a timing of the message path both carry the
    /// device's own latency, and the ratio between them says more about the
    /// disk than about the seam.
    fn ping(&self) -> u32;
}

/// One request, as it travels when the driver is reached by a message instead
/// of by a call.
///
/// A message cannot carry a `&mut [u8; 512]` across a boundary, so the buffer
/// travels in the request and the answer says how much of it was filled. This
/// is the shape the copy costs, and naming it here is what lets the two paths
/// be compared at all.
#[derive(Clone, Copy)]
pub struct Request {
    pub operation: Operation,
    pub lba: u64,
    /// The bytes going to the device, for a write.
    pub payload: [u8; 512],
    /// The bytes coming back, for a read.
    pub buffer: [u8; 512],
    /// How much of `buffer` the answer filled.
    pub filled: usize,
    pub status: u8,
}

/// What a request asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Ping,
    Read,
    Write,
    Info,
}

impl Request {
    pub const fn new(operation: Operation, lba: u64) -> Self {
        Self {
            operation,
            lba,
            payload: [0; 512],
            buffer: [0; 512],
            filled: 0,
            status: 0,
        }
    }
}
