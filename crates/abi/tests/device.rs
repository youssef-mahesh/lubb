//! The device trait is a seam only if two different drivers satisfy it through
//! the same reference, and if a caller holding that reference cannot tell which
//! one answered. This is the check for both, on the host, with a stand-in for
//! each driver.

use abi::device::{Device, DeviceError, DeviceInfo};

/// A stand-in for the ATA driver: a sector read that answers from a known
/// pattern, so a wrong answer is visible rather than plausible.
struct Ata;

impl Device for Ata {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> Result<(), DeviceError> {
        if lba > 8 {
            return Err(DeviceError::Refused);
        }
        for (index, byte) in out.iter_mut().enumerate() {
            *byte = (lba as usize + index) as u8;
        }
        Ok(())
    }

    fn store(&self, lba: u64, bytes: &[u8; 512]) -> Result<(), DeviceError> {
        if bytes[0] == 0xff {
            return Err(DeviceError::Refused);
        }
        let _ = lba;
        Ok(())
    }

    fn info(&self) -> DeviceInfo {
        DeviceInfo { driver: "ata", sectors: 9, sector_bytes: 512 }
    }

    fn ping(&self) -> u32 {
        0xa7a
    }
}

/// A stand-in for the USB driver: a different answer, so a caller that gets the
/// wrong driver is caught rather than quietly served.
struct Usb;

impl Device for Usb {
    fn sector(&self, lba: u64, out: &mut [u8; 512]) -> Result<(), DeviceError> {
        if lba != 0 {
            return Err(DeviceError::Unsupported);
        }
        out.fill(0x5a);
        Ok(())
    }

    fn store(&self, _lba: u64, _bytes: &[u8; 512]) -> Result<(), DeviceError> {
        Err(DeviceError::Unsupported)
    }

    fn info(&self) -> DeviceInfo {
        DeviceInfo { driver: "usb", sectors: 1, sector_bytes: 512 }
    }

    fn ping(&self) -> u32 {
        0x0b5
    }
}

fn read(device: &dyn Device, lba: u64) -> ([u8; 512], Result<(), DeviceError>) {
    let mut buffer = [0u8; 512];
    let answer = device.sector(lba, &mut buffer);
    (buffer, answer)
}

#[test]
fn two_drivers_answer_through_the_same_reference() {
    let ata: &dyn Device = &Ata;
    let usb: &dyn Device = &Usb;

    let (buffer, answer) = read(ata, 0);
    assert_eq!(answer, Ok(()));
    assert_eq!(buffer[0], 0);
    assert_eq!(buffer[7], 7);

    let (buffer, answer) = read(usb, 0);
    assert_eq!(answer, Ok(()));
    assert_eq!(buffer[0], 0x5a);
    assert_eq!(buffer[511], 0x5a);

    assert_eq!(ata.info().driver, "ata");
    assert_eq!(usb.info().driver, "usb");
    assert_ne!(ata.ping(), usb.ping());
}

#[test]
fn a_refusal_keeps_which_kind_of_refusal_it_was() {
    let ata: &dyn Device = &Ata;
    let usb: &dyn Device = &Usb;

    // Out of range on the ATA device is the device saying no.
    assert_eq!(read(ata, 99).1, Err(DeviceError::Refused));
    // The same request on the USB device is one it cannot carry at all.
    assert_eq!(read(usb, 99).1, Err(DeviceError::Unsupported));

    // A device that is not there is neither of those.
    struct Missing;
    impl Device for Missing {
        fn sector(&self, _lba: u64, _out: &mut [u8; 512]) -> Result<(), DeviceError> {
            Err(DeviceError::Absent)
        }
        fn store(&self, _lba: u64, _bytes: &[u8; 512]) -> Result<(), DeviceError> {
            Err(DeviceError::Absent)
        }
        fn info(&self) -> DeviceInfo {
            DeviceInfo { driver: "none", sectors: 0, sector_bytes: 0 }
        }
        fn ping(&self) -> u32 {
            0
        }
    }
    let missing: &dyn Device = &Missing;
    assert_eq!(read(missing, 0).1, Err(DeviceError::Absent));
}
