//! Time on this machine: the time stamp counter for elapsed time, and the
//! CMOS real-time clock for the time of day.
//!
//! The TSC is the clock everything is measured against. Limine tells us how
//! fast it ticks, so a millisecond count is a subtraction and a division, and a
//! microsecond count is the same without the division. The RTC is a separate,
//! much slower thing: it is read over ports 0x70/0x71, in BCD, and it is in UTC
//! because nothing has told the machine otherwise.

use ::core::arch::asm;

use crate::boot::{rdtsc, Timing};
use abi::service::{ClockService, WallClock};

pub struct Clock {
    ticks_per_millisecond: u64,
    entry_ticks: u64,
}

impl Clock {
    pub fn new(timing: &Timing, entry_ticks: u64) -> Self {
        Self {
            ticks_per_millisecond: timing.ticks_per_millisecond().unwrap_or(1_000_000),
            entry_ticks,
        }
    }

    /// TSC ticks, for measuring something shorter than a millisecond.
    pub fn ticks(&self) -> u64 {
        rdtsc()
    }

    pub fn micros_since(&self, ticks: u64) -> u64 {
        if self.ticks_per_millisecond == 0 {
            return 0;
        }
        ticks.saturating_mul(1000) / self.ticks_per_millisecond
    }
}

impl ClockService for Clock {
    fn millis(&self) -> u64 {
        let now = rdtsc();
        if self.ticks_per_millisecond == 0 {
            return 0;
        }
        now.saturating_sub(self.entry_ticks) / self.ticks_per_millisecond
    }

    fn wall(&self) -> Option<WallClock> {
        wall_now()
    }

    fn source(&self) -> &'static str {
        "TSC + CMOS RTC"
    }
}

/// The wall clock, for a caller that has no `Clock` of its own - the thread
/// that answers the clock endpoint, which is handed a pointer and nothing else.
/// Same source, so the time it answers with is the time the panel showed before
/// there was an endpoint.
pub fn wall_now() -> Option<WallClock> {
    let (hours, minutes, seconds) = read_rtc()?;
    Some(WallClock {
        hours,
        minutes,
        seconds,
        label: "UTC",
    })
}

/// The date, from the same CMOS the time comes from: day, month and year, in
/// the order the FAT directory entry wants them. The year is the full one -
/// the register holds two digits and the century is this one.
pub fn date_now() -> Option<(u16, u8, u8)> {
    let status_b = cmos(0x0b);
    if cmos(0x0a) & 0x80 != 0 {
        return None;
    }
    let binary = status_b & 0x04 != 0;
    let convert = |value: u8| -> u8 {
        if binary {
            value
        } else {
            bcd_to_binary(value)
        }
    };
    let mut previous = (cmos(0x07), cmos(0x08), cmos(0x09));
    for _ in 0..4 {
        let current = (cmos(0x07), cmos(0x08), cmos(0x09));
        if current == previous {
            let day = convert(current.0);
            let month = convert(current.1);
            let year = convert(current.2) as u16 + 2000;
            if (1..=31).contains(&day) && (1..=12).contains(&month) {
                return Some((year, month, day));
            }
            return None;
        }
        previous = current;
    }
    None
}

fn cmos(register: u8) -> u8 {
    unsafe {
        asm!("out dx, al", in("dx") 0x70u16, in("al") register, options(nomem, nostack, preserves_flags));
        let value: u8;
        asm!("in al, dx", in("dx") 0x71u16, out("al") value, options(nomem, nostack, preserves_flags));
        value
    }
}

fn bcd_to_binary(value: u8) -> u8 {
    (value & 0x0f) + (value >> 4) * 10
}

/// Reads the RTC, retrying until two reads agree. The clock updates once a
/// second and a read that straddles the update can return a mixed value.
fn read_rtc() -> Option<(u8, u8, u8)> {
    let status_b = cmos(0x0b);
    // Bit 7 of register 0x0A is the update-in-progress flag; a read while it
    // is set is the mixed value above.
    if cmos(0x0a) & 0x80 != 0 {
        return None;
    }

    let mut previous = (cmos(0x00), cmos(0x02), cmos(0x04));
    for _ in 0..4 {
        let current = (cmos(0x00), cmos(0x02), cmos(0x04));
        if current == previous {
            let binary = status_b & 0x04 != 0;
            let twenty_four_hour = status_b & 0x02 != 0;
            let (mut seconds, mut minutes, mut hours) = current;
            if !binary {
                seconds = bcd_to_binary(seconds);
                minutes = bcd_to_binary(minutes);
                // The hour keeps its 12/24 flag in bit 7 when it is BCD.
                let pm = hours & 0x80 != 0;
                hours = bcd_to_binary(hours & 0x7f);
                if !twenty_four_hour {
                    if pm && hours < 12 {
                        hours += 12;
                    } else if !pm && hours == 12 {
                        hours = 0;
                    }
                }
            }
            if hours < 24 && minutes < 60 && seconds < 60 {
                return Some((hours, minutes, seconds));
            }
            return None;
        }
        previous = current;
    }
    None
}
