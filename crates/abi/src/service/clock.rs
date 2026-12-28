//! Time: a monotonic millisecond counter, and the wall clock if there is one.

/// The wall clock, as the machine believes it is.
#[derive(Clone, Copy)]
pub struct WallClock {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    /// What the time is measured against, printed next to it: "UTC" for the
    /// real-time clock, "UPTIME" when there is no wall clock at all.
    pub label: &'static str,
}

pub trait ClockService {
    /// Milliseconds since boot. Monotonic, and the clock every animation is
    /// integrated against.
    fn millis(&self) -> u64;
    /// The time of day, if the machine has one.
    fn wall(&self) -> Option<WallClock>;
    /// Where the time comes from, for the panel that reports it.
    fn source(&self) -> &'static str;
}
