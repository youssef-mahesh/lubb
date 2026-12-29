//! The AHCI controller, read before it is driven.
//!
//! The same order as the USB work: find the register block, map it in the
//! kernel's own tables with the cache off, and read what the controller says
//! about itself. Nothing here starts a command or touches a disk.

use crate::boot::debug_print;

/// Generic host control, from the start of the block.
const CAP: usize = 0x00;
const GHC: usize = 0x04;
const IS: usize = 0x08;
const PI: usize = 0x0c;
const VS: usize = 0x10;
/// The port register sets: one every 0x80 bytes from 0x100, up to 32 ports.
const PORT_BASE: usize = 0x100;
const PORT_STRIDE: usize = 0x80;
/// Port 0's task file data register, which is where the signature of what is
/// attached lives: 0x00000101 is a disk.
const PORT_SIG: usize = 0x24;

fn line(text: &[u8]) {
    // SAFETY: every caller passes ASCII it built itself.
    debug_print(unsafe { core::str::from_utf8_unchecked(text) });
}

/// Maps the controller's registers and says what it is.
pub fn probe(bar: u64) {
    if bar == 0 {
        line(b"ahci: no register block\n");
        return;
    }
    // Four pages: the generic registers are in the first and the port register
    // sets run to 0x1100 for 32 ports.
    let window = match crate::memory::map_mmio(bar as usize, 4) {
        Ok(window) => window,
        Err(_) => {
            line(b"ahci: DEFECT, the register block could not be mapped\n");
            return;
        }
    };
    // SAFETY: the window maps the controller's registers, cache off, and every
    // offset used here is inside it.
    let read = |offset: usize| -> u32 {
        unsafe { core::ptr::read_volatile((window + offset) as *const u32) }
    };
    let cap = read(CAP);
    let version = cap & 0xffff;
    let slots = (cap >> 8) & 0x1f;
    let ports_implemented = read(PI);
    let ports = ports_implemented.count_ones();
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: version ")
        .push_u64((version >> 8) as u64)
        .push_str(".")
        .push_u64((version & 0xff) as u64)
        .push_str(", ")
        .push_u64(slots as u64)
        .push_str(" command slots, ")
        .push_u64(ports as u64)
        .push_str(" ports implemented\n");
    line(text.as_str().as_bytes());

    // Every implemented port, and what is attached to it. The signature is the
    // controller's own answer, not a guess from the presence of a device.
    for index in 0..32usize {
        if ports_implemented & (1 << index) == 0 {
            continue;
        }
        let at = PORT_BASE + index * PORT_STRIDE;
        let signature = read(at + PORT_SIG);
        let status = read(at + 0x28);
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: port ")
            .push_u64(index as u64)
            .push_str(" signature ")
            .push_hex(signature as u64)
            .push_str(", status ")
            .push_hex(status as u64)
            .push_str("\\n");
        line(text.as_str().as_bytes());
    }
    let _ = (GHC, IS, VS);
}
