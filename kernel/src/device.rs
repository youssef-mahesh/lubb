//! The two drivers that move sectors, behind the one shape the ABI names.
//!
//! Nothing about how either driver works lives here. Each of these is a
//! delegation and nothing else: the ATA one calls the function the file layer
//! already called, and the USB one calls the function the fixture checks
//! already exercised. If a line in this file changed behaviour, the sector
//! reads would change, and they are compared byte for byte against fixtures.

use abi::device::{Device, DeviceError, DeviceInfo};

/// The volume on the AHCI controller.
pub struct Ata;

impl Device for Ata {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> Result<(), DeviceError> {
        if crate::drivers::ahci::mounted_sector(lba, out) {
            Ok(())
        } else {
            Err(DeviceError::Refused)
        }
    }

    fn store(&self, lba: u64, bytes: &[u8; 512]) -> Result<(), DeviceError> {
        if crate::drivers::ahci::mounted_store(lba, bytes) {
            Ok(())
        } else {
            Err(DeviceError::Refused)
        }
    }

    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            driver: "ata",
            // The mounted volume does not report a count through this path, so
            // it says zero rather than a number it would have to invent.
            sectors: 0,
            sector_bytes: 512,
        }
    }

    fn ping(&self) -> u32 {
        0xa7a
    }
}

/// The volume behind the USB stick.
pub struct Usb;

impl Device for Usb {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> Result<(), DeviceError> {
        if !crate::drivers::xhci::disk_present() {
            return Err(DeviceError::Absent);
        }
        if crate::drivers::xhci::disk_sector(lba, out) {
            Ok(())
        } else {
            Err(DeviceError::Refused)
        }
    }

    fn store(&self, _lba: u64, _bytes: &[u8; 512]) -> Result<(), DeviceError> {
        // The USB path reads only; a write would be a new driver, not a seam.
        Err(DeviceError::Unsupported)
    }

    fn info(&self) -> DeviceInfo {
        DeviceInfo {
            driver: "usb",
            sectors: crate::drivers::xhci::disk_sectors(),
            sector_bytes: 512,
        }
    }

    fn ping(&self) -> u32 {
        0x0b5
    }
}
