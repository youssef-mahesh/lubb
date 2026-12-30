//! Just enough string building to put numbers on the screen.
//!
//! A kernel has no `format!` and no heap to allocate a `String` from, so the
//! pattern is: format into a fixed-size buffer, then draw the buffer. Nothing
//! here can fail or allocate; text that does not fit is simply cut off.

pub struct Buf {
    bytes: [u8; 128],
    len: usize,
    /// Set when something was written that did not fit. A buffer that silently
    /// drops the end of a line is a buffer that can make a log lie: two
    /// conclusions in this project were drawn from a line that had been cut in
    /// the middle of a number. The last six bytes are held back for a marker,
    /// so a line that does not fit says so.
    cut: bool,
}

impl Buf {
    pub const fn new() -> Self {
        Self {
            bytes: [0; 128],
            len: 0,
            cut: false,
        }
    }

    pub fn push_str(&mut self, text: &str) -> &mut Self {
        for byte in text.bytes() {
            self.push_byte(byte);
        }
        self
    }

    /// A value as hexadecimal with a 0x in front, because addresses are read
    /// in hex and a base address register printed in decimal is a number
    /// nobody recognises.
    pub fn push_hex(&mut self, value: u64) -> &mut Self {
        self.push_str("0x");
        let mut started = false;
        for shift in (0..16).rev() {
            let digit = ((value >> (shift * 4)) & 0xf) as u8;
            if digit == 0 && !started && shift != 0 {
                continue;
            }
            started = true;
            self.push_byte(if digit < 10 { b'0' + digit } else { b'a' + digit - 10 });
        }
        self
    }

    pub fn push_u64(&mut self, value: u64) -> &mut Self {
        if value == 0 {
            return self.push_str("0");
        }

        // Digits come out backwards, so collect them first.
        let mut digits = [0u8; 20];
        let mut count = 0;
        let mut remaining = value;
        while remaining > 0 {
            digits[count] = b'0' + (remaining % 10) as u8;
            remaining /= 10;
            count += 1;
        }
        while count > 0 {
            count -= 1;
            self.push_byte(digits[count]);
        }
        self
    }

    /// A number with exactly two decimal places: frame times are read to a
    /// hundredth of a millisecond.
    pub fn push_fixed2(&mut self, value: f32) -> &mut Self {
        if !(value.is_finite()) || value < 0.0 {
            return self.push_str("--");
        }
        let hundredths = (value * 100.0 + 0.5) as u64;
        self.push_u64(hundredths / 100);
        self.push_byte(b'.');
        let rest = hundredths % 100;
        if rest < 10 {
            self.push_byte(b'0');
        }
        self.push_u64(rest)
    }

    /// A count of milliseconds as `h:mm:ss`, for an uptime.
    pub fn push_clock(&mut self, millis: u64) -> &mut Self {
        let total_seconds = millis / 1000;
        let seconds = total_seconds % 60;
        let minutes = (total_seconds / 60) % 60;
        let hours = total_seconds / 3600;
        self.push_u64(hours)
            .push_str(":")
            .push_padded(minutes, 2)
            .push_str(":")
            .push_padded(seconds, 2)
    }

    /// `value` padded on the left with zeroes to `width` digits.
    pub fn push_padded(&mut self, value: u64, width: usize) -> &mut Self {
        let mut digits = [0u8; 20];
        let mut count = 0;
        let mut remaining = value;
        loop {
            digits[count] = b'0' + (remaining % 10) as u8;
            remaining /= 10;
            count += 1;
            if remaining == 0 || count == 20 {
                break;
            }
        }
        for _ in count..width {
            self.push_byte(b'0');
        }
        while count > 0 {
            count -= 1;
            self.push_byte(digits[count]);
        }
        self
    }

    /// Pushes a number of milliseconds, or `unknown` if it was not measured.
    pub fn push_millis(&mut self, millis: Option<u64>) -> &mut Self {
        match millis {
            Some(millis) => self.push_u64(millis).push_str(" ms"),
            None => self.push_str("unknown"),
        }
    }

    fn push_byte(&mut self, byte: u8) {
        let limit = self.bytes.len() - 6;
        if self.len < limit {
            self.bytes[self.len] = byte;
            self.len += 1;
            return;
        }
        if !self.cut {
            self.cut = true;
            self.bytes[limit..].copy_from_slice(b" [CUT]");
            self.len = self.bytes.len();
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.cut = false;
    }

    /// Whether the line had to be cut to fit.
    pub fn cut(&self) -> bool {
        self.cut
    }
}
