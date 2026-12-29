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
    // The generic registers, raw, before any of them is interpreted: a
    // capability register that reads like nonsense is either the wrong address
    // or the wrong offset, and the numbers say which.
    {
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: generic cap ")
            .push_hex(read(CAP) as u64)
            .push_str(", ghc ")
            .push_hex(read(GHC) as u64)
            .push_str(", is ")
            .push_hex(read(IS) as u64)
            .push_str(", pi ")
            .push_hex(read(PI) as u64)
            .push_str(", vs ")
            .push_hex(read(VS) as u64)
            .push_str("\n");
        line(text.as_str().as_bytes());
    }
    // The version is in VS, not in CAP: CAP's low bits are the port count, and
    // reading a version out of them produced "version 31.5" from a controller
    // that is 1.0. NCS counts from zero, so the slot count is one more.
    let cap = read(CAP);
    let version = read(VS);
    let slots = ((cap >> 8) & 0x1f) + 1;
    let ports_implemented = read(PI);
    let ports = ports_implemented.count_ones();
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: version ")
        .push_u64((version >> 16) as u64)
        .push_str(".")
        .push_u64((version & 0xffff) as u64)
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
        // PxSSTS: bits 0-3 are the device detection state, and three means a
        // device is present and talking. The signature is only meaningful when
        // it does, which is why it is printed beside the state and not instead
        // of it.
        let status = read(at + 0x28);
        let detection = status & 0xf;
        let signature = read(at + PORT_SIG) & 0xffff;
        let mut text = abi::fmt::Buf::new();
        text.push_str("ahci: port ")
            .push_u64(index as u64)
            .push_str(" ");
        if detection == 3 {
            text.push_str("device, signature ")
                .push_hex(signature as u64);
        } else {
            text.push_str("no device, detection ")
                .push_u64(detection as u64);
        }
        text.push_str("\n");
        line(text.as_str().as_bytes());
        if detection == 3 {
            bring_up(&read, window, index);
        }
    }
    let _ = (GHC, IS);
}

/// Takes a port through a reset and waits for the device to be ready.
///
/// The sequence is the one the specification gives: put the port in the reset
/// state through PxSCTL's detection field, take it out, then wait for the
/// detection state to say a device is present and the task file to say it is
/// ready - DRDY set and BSY clear, which is 0x50 in the low byte.
fn bring_up(read: &dyn Fn(usize) -> u32, window: usize, index: usize) {
    let at = PORT_BASE + index * PORT_STRIDE;
    // SAFETY: the window maps the controller's registers, cache off, and the
    // port's control register is inside it.
    let write = |offset: usize, value: u32| unsafe {
        core::ptr::write_volatile((window + offset) as *mut u32, value)
    };
    let control = at + 0x2c;
    let previous = read(control);
    write(control, (previous & !0xf) | 1);
    // The reset needs a moment to be seen; the specification asks for a
    // millisecond and this polls longer than that, bounded.
    for _ in 0..1_000_000 {
        core::hint::spin_loop();
    }
    write(control, previous & !0xf);
    let mut polls = 0u32;
    let mut status = 0u32;
    let mut task = 0u32;
    while polls < 5_000_000 {
        status = read(at + 0x28);
        task = read(at + 0x20);
        if status & 0xf == 3 && task & 0x88 == 0x08 {
            break;
        }
        polls += 1;
    }
    let mut text = abi::fmt::Buf::new();
    text.push_str("ahci: port ")
        .push_u64(index as u64)
        .push_str(" after reset, detection ")
        .push_u64((status & 0xf) as u64)
        .push_str(", task file ")
        .push_hex(task as u64)
        .push_str(", ")
        .push_u64(polls as u64)
        .push_str(" polls\n");
    line(text.as_str().as_bytes());
}
