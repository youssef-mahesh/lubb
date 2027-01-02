//! Device and configuration descriptors, walked by their own length fields.
//!
//! A configuration descriptor is a header followed by interface, endpoint and
//! class-specific descriptors in any order and any number, each starting with a
//! length byte. Walking by a fixed stride is the mistake this module exists to
//! make impossible: a superspeed endpoint is followed by a companion descriptor
//! of a different type, and a stride of seven reads it as an endpoint.

use crate::Walk;

/// How many interfaces and endpoints a configuration may report here. A mass
/// storage device reports one interface and two endpoints; the bound is what
/// the caller's storage is, and a set that exceeds it is refused rather than
/// silently truncated.
pub const MAX_INTERFACES: usize = 4;
pub const MAX_ENDPOINTS: usize = 8;

pub const KIND_DEVICE: u8 = 1;
pub const KIND_CONFIGURATION: u8 = 2;
pub const KIND_INTERFACE: u8 = 4;
pub const KIND_ENDPOINT: u8 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub usb: u16,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// The largest packet endpoint zero takes, which is what every control
    /// transfer before the device is configured has to be cut to.
    pub max_packet: u8,
    pub vendor: u16,
    pub product: u16,
    pub configurations: u8,
}

/// The device descriptor, from the first eighteen bytes of it. A device may
/// answer with only the first eight before it is addressed, which is why the
/// caller asks for the rest afterwards rather than trusting the first read.
pub fn device(bytes: &[u8]) -> Result<Device, Walk> {
    if bytes.len() < 8 {
        return Err(Walk::TooShort);
    }
    if bytes[1] != KIND_DEVICE {
        return Err(Walk::NotThatKind);
    }
    let length = bytes[0] as usize;
    if length < 18 || bytes.len() < 18 {
        return Err(Walk::TooShort);
    }
    Ok(Device {
        usb: le16(bytes, 2),
        class: bytes[4],
        subclass: bytes[5],
        protocol: bytes[6],
        max_packet: bytes[7],
        vendor: le16(bytes, 8),
        product: le16(bytes, 10),
        configurations: bytes[17],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub address: u8,
    pub attributes: u8,
    pub max_packet: usize,
    pub interval: u8,
}

impl Endpoint {
    pub const EMPTY: Endpoint = Endpoint {
        address: 0,
        attributes: 0,
        max_packet: 0,
        interval: 0,
    };

    /// The direction is bit 7 of the address, not a field of its own.
    pub fn is_in(&self) -> bool {
        self.address & 0x80 != 0
    }

    /// The transfer type is the low two bits of the attributes.
    pub fn is_bulk(&self) -> bool {
        self.attributes & 3 == 2
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub alternate: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    pub endpoints: [Endpoint; MAX_ENDPOINTS],
    pub endpoint_count: usize,
}

impl Interface {
    pub const EMPTY: Interface = Interface {
        number: 0,
        alternate: 0,
        class: 0,
        subclass: 0,
        protocol: 0,
        endpoints: [Endpoint::EMPTY; MAX_ENDPOINTS],
        endpoint_count: 0,
    };

    /// The interface a bulk-only mass storage device declares: class 8, SCSI
    /// transparent command set, bulk-only transport. The class is on the
    /// interface, not on the device - a device descriptor that says class zero
    /// is a device that leaves its interfaces to say what they are.
    pub fn is_bulk_only_storage(&self) -> bool {
        self.class == 8 && self.subclass == 6 && self.protocol == 0x50
    }

    pub fn bulk_in(&self) -> Option<Endpoint> {
        self.endpoints[..self.endpoint_count]
            .iter()
            .copied()
            .find(|endpoint| endpoint.is_bulk() && endpoint.is_in())
    }

    pub fn bulk_out(&self) -> Option<Endpoint> {
        self.endpoints[..self.endpoint_count]
            .iter()
            .copied()
            .find(|endpoint| endpoint.is_bulk() && !endpoint.is_in())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Configuration {
    pub total: usize,
    pub value: u8,
    pub attributes: u8,
    pub max_power: u8,
    pub interfaces: [Interface; MAX_INTERFACES],
    pub interface_count: usize,
}

impl Configuration {
    pub const EMPTY: Configuration = Configuration {
        total: 0,
        value: 0,
        attributes: 0,
        max_power: 0,
        interfaces: [Interface::EMPTY; MAX_INTERFACES],
        interface_count: 0,
    };

    pub fn storage(&self) -> Option<&Interface> {
        self.interfaces[..self.interface_count]
            .iter()
            .find(|interface| interface.is_bulk_only_storage())
    }
}

/// Walk a configuration descriptor set, header first.
pub fn configuration(bytes: &[u8]) -> Result<Configuration, Walk> {
    if bytes.len() < 9 {
        return Err(Walk::TooShort);
    }
    if bytes[1] != KIND_CONFIGURATION {
        return Err(Walk::NotThatKind);
    }
    let total = le16(bytes, 2) as usize;
    if total < 9 {
        return Err(Walk::BadLength(2));
    }
    if total > bytes.len() {
        return Err(Walk::Truncated);
    }
    let mut configuration = Configuration {
        total,
        value: bytes[5],
        attributes: bytes[7],
        max_power: bytes[8],
        ..Configuration::EMPTY
    };
    // The header's own length, not nine: the specification allows the fixed
    // part to grow, and a walk that steps by nine starts inside it when it does.
    let mut at = bytes[0] as usize;
    if at < 9 || at > total {
        return Err(Walk::BadLength(0));
    }
    while at + 2 <= total {
        let length = bytes[at] as usize;
        if length < 2 || at + length > total {
            return Err(Walk::BadLength(at));
        }
        match bytes[at + 1] {
            KIND_INTERFACE => {
                if length < 9 {
                    return Err(Walk::BadLength(at));
                }
                if configuration.interface_count == MAX_INTERFACES {
                    return Err(Walk::BadLength(at));
                }
                let mut interface = Interface {
                    number: bytes[at + 2],
                    alternate: bytes[at + 3],
                    class: bytes[at + 5],
                    subclass: bytes[at + 6],
                    protocol: bytes[at + 7],
                    ..Interface::EMPTY
                };
                configuration.interfaces[configuration.interface_count] = interface;
                configuration.interface_count += 1;
            }
            KIND_ENDPOINT => {
                if length < 7 {
                    return Err(Walk::BadLength(at));
                }
                if configuration.interface_count == 0 {
                    // An endpoint before any interface names no interface to
                    // belong to. The specification's order is interface first;
                    // a set that breaks it is not walked past silently.
                    return Err(Walk::BadLength(at));
                }
                let current = configuration.interface_count - 1;
                let interface = &mut configuration.interfaces[current];
                if interface.endpoint_count == MAX_ENDPOINTS {
                    return Err(Walk::BadLength(at));
                }
                // Bits 10:0 are the packet size; the two bits above them are
                // the additional-transaction opportunities, which this driver
                // does not use and must not read as part of the size.
                interface.endpoints[interface.endpoint_count] = Endpoint {
                    address: bytes[at + 2],
                    attributes: bytes[at + 3],
                    max_packet: (le16(bytes, at + 4) & 0x07ff) as usize,
                    interval: bytes[at + 6],
                };
                interface.endpoint_count += 1;
            }
            // Class-specific, superspeed companion, and anything else: skipped
            // by its own length, which is the whole point of walking this way.
            _ => {}
        }
        at += length;
    }
    Ok(configuration)
}

pub fn le16(bytes: &[u8], at: usize) -> u16 {
    if at + 2 > bytes.len() {
        return 0;
    }
    (bytes[at] as u16) | ((bytes[at + 1] as u16) << 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A configuration descriptor set captured off the wire, not written by
    /// hand: this is what a QEMU xHCI handed a kernel on 2 January 2027 when a
    /// USB 3 mass storage stick was attached, printed by the driver as hex and
    /// copied back here byte for byte (logs/usb2.log). It is 44 bytes: a
    /// configuration header, one interface, two bulk endpoints of 1024 bytes,
    /// and a superspeed companion descriptor behind each endpoint.
    const STICK: [u8; 44] = [
        0x09, 0x02, 0x2c, 0x00, 0x01, 0x01, 0x06, 0xc0, 0x00, //
        0x09, 0x04, 0x00, 0x00, 0x02, 0x08, 0x06, 0x50, 0x00, //
        0x07, 0x05, 0x81, 0x02, 0x00, 0x04, 0x00, //
        0x06, 0x30, 0x0f, 0x00, 0x00, 0x00, //
        0x07, 0x05, 0x02, 0x02, 0x00, 0x04, 0x00, //
        0x06, 0x30, 0x0f, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn the_stick_the_boot_met_walks_to_two_bulk_endpoints() {
        let configuration = configuration(&STICK).expect("the captured set walks");
        assert_eq!(configuration.total, 44);
        assert_eq!(configuration.value, 1);
        assert_eq!(configuration.interface_count, 1);
        let interface = configuration.storage().expect("it is bulk-only storage");
        assert_eq!(interface.number, 0);
        assert_eq!(interface.endpoint_count, 2);
        let input = interface.bulk_in().expect("a bulk in endpoint");
        let output = interface.bulk_out().expect("a bulk out endpoint");
        assert_eq!(input.address, 0x81);
        assert_eq!(output.address, 0x02);
        // The numbers the boot printed: bulk in 0x81 1024 bytes, bulk out 0x2.
        assert_eq!(input.max_packet, 1024);
        assert_eq!(output.max_packet, 1024);
        // The companion descriptors are 6 bytes of type 0x30. A walk by a fixed
        // stride of seven would read them as endpoints, which would make the
        // count four and the first endpoint's size wrong.
        assert_eq!(interface.endpoint_count, 2);
    }

    #[test]
    fn a_set_that_stops_short_of_its_own_length_is_refused() {
        // The header promises 44 bytes and nine arrive.
        let truncated = &STICK[..9];
        assert_eq!(configuration(truncated), Err(Walk::Truncated));
    }

    #[test]
    fn an_interface_whose_endpoints_never_arrived_has_none() {
        let only_interfaces = &STICK[..18];
        let mut bytes = only_interfaces.to_vec();
        bytes[2] = 18;
        let configuration = configuration(&bytes).expect("a set with one interface walks");
        let interface = configuration.storage().expect("still storage");
        assert_eq!(interface.endpoint_count, 0);
        assert_eq!(interface.bulk_in(), None);
        assert_eq!(interface.bulk_out(), None);
    }

    #[test]
    fn a_zero_length_stops_the_walk_instead_of_looping() {
        let mut bytes = STICK.to_vec();
        bytes[9] = 0; // the interface descriptor's length field
        assert_eq!(configuration(&bytes), Err(Walk::BadLength(9)));
    }

    #[test]
    fn the_bytes_are_checked_to_be_the_kind_that_was_asked_for() {
        assert_eq!(configuration(&STICK[9..]), Err(Walk::NotThatKind));
        assert_eq!(device(&STICK), Err(Walk::NotThatKind));
        assert_eq!(configuration(&STICK[..4]), Err(Walk::TooShort));
    }

    #[test]
    fn a_device_descriptor_is_read_by_its_fields() {
        let mut bytes = [0u8; 18];
        bytes[0] = 18;
        bytes[1] = KIND_DEVICE;
        bytes[2] = 0x00;
        bytes[3] = 0x03; // usb 3.0, little endian
        bytes[4] = 0; // class on the interface
        bytes[7] = 9; // endpoint zero's packet
        bytes[8] = 0xf4;
        bytes[9] = 0x46; // vendor 0x46f4, which is what the boot printed
        bytes[10] = 0x01;
        bytes[11] = 0x00; // product 1
        bytes[17] = 1;
        let device = device(&bytes).expect("eighteen bytes is a device descriptor");
        assert_eq!(device.usb, 0x0300);
        assert_eq!(device.vendor, 0x46f4);
        assert_eq!(device.product, 1);
        assert_eq!(device.max_packet, 9);
        assert_eq!(device.configurations, 1);
    }

    #[test]
    fn a_device_that_answers_with_only_eight_bytes_is_not_yet_a_descriptor() {
        let mut bytes = [0u8; 8];
        bytes[0] = 18;
        bytes[1] = KIND_DEVICE;
        assert_eq!(device(&bytes), Err(Walk::TooShort));
    }

    #[test]
    fn the_packet_size_does_not_include_the_burst_bits() {
        let mut bytes = STICK.to_vec();
        // 0x1400: 1024 in bits 10:0 with three additional transactions above.
        bytes[22] = 0x00;
        bytes[23] = 0x14;
        let configuration = configuration(&bytes).expect("walks");
        let input = configuration.storage().unwrap().bulk_in().unwrap();
        assert_eq!(input.max_packet, 1024);
    }
}
