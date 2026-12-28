//! Power: ACPI's shutdown, which on QEMU is one write to one port.
//!
//! The PM1a control register lives at 0x604 on the q35 machine QEMU emulates
//! and at 0xB004 on the older i440fx one. Writing `SLP_EN | SLP_TYP_S5` asks
//! the firmware to turn the machine off. On real hardware the same write works
//! when the ACPI tables say where the register is; reading those tables is a
//! phase-2 job, so this tries the addresses QEMU uses.

use ::core::arch::asm;

use abi::service::PowerService;

pub struct Power {
    pub shut_down: bool,
}

impl Power {
    pub const fn new() -> Self {
        Self { shut_down: false }
    }
}

fn outw(port: u16, value: u16) {
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

impl PowerService for Power {
    fn shutdown(&mut self) {
        self.shut_down = true;
        // SLP_TYP = 5 (S5, soft off) shifted into bits 10..12, plus SLP_EN.
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
        outw(0x4004, 0x3400);
    }

    fn describe(&self) -> &'static str {
        "ACPI S5"
    }
}
