//! Capture-to-present latency (TODO "Measured latency", `QUESTIONS.md` TIM-1): the time from the moment the
//! compositor captured a source frame to the moment the output loop returned from presenting the frame that
//! carries it.
//!
//! The start is `Direct3D11CaptureFrame::SystemRelativeTime` (the system clock `QueryPerformanceCounter` reads, in
//! 100 ns units), kept on the frame as `capture::Frame::captured_at`; the end is a read of the same clock just after
//! the present call. What it does not count: the time the game took to draw the frame before the compositor
//! captured it, the GPU still working on the presented image (the GPU time of the frame is in the stats) and the
//! wait for the next vertical blank and the scan-out of the display (up to one refresh at a FIFO present). So the
//! displayed latency is this figure plus about the GPU frame time plus up to one refresh period.
//!
//! Only the first present of each captured frame counts: a frame drawn again at a higher output refresh is not new
//! latency. Pure apart from [`qpc_100ns`].

use crate::diag::{IntervalStats, Intervals};
use std::sync::OnceLock;

/// A difference above this is not a latency (a stale or foreign timestamp): dropped.
const MAX_PLAUSIBLE_MS: f64 = 10_000.0;

/// The system clock of the capture timestamps (`QueryPerformanceCounter`), in 100 ns units.
pub fn qpc_100ns() -> i64 {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: writes one i64 through a valid pointer.
        let ok = unsafe { QueryPerformanceFrequency(&mut f) }.is_ok();
        if ok && f > 0 {
            f
        } else {
            10_000_000
        }
    });
    let mut t = 0i64;
    // SAFETY: writes one i64 through a valid pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut t) };
    (i128::from(t) * 10_000_000 / i128::from(freq)) as i64
}

/// The latency in ms between a frame's `captured_at` and `now` (both in 100 ns units of [`qpc_100ns`]); `None` for a
/// frame with no timestamp (0), a timestamp in the future, or an implausible difference.
pub fn between_ms(captured_at: i64, now: i64) -> Option<f64> {
    if captured_at <= 0 || now < captured_at {
        return None;
    }
    let ms = (now - captured_at) as f64 / 10_000.0;
    (ms <= MAX_PLAUSIBLE_MS).then_some(ms)
}

/// The latencies of the frames presented since the last [`Window::take`].
#[derive(Default)]
pub struct Window {
    values: Intervals,
}

impl Window {
    /// Records the latency of a frame presented now, whose capture timestamp is `captured_at` (0: none, ignored).
    pub fn record(&mut self, captured_at: i64) {
        if let Some(ms) = between_ms(captured_at, qpc_100ns()) {
            self.values.push(ms);
        }
    }

    /// Records a latency in ms.
    pub fn push(&mut self, ms: f64) {
        self.values.push(ms);
    }

    /// The statistics (count, median, p99, maximum) of the frames recorded since the last call, which starts a new
    /// window; `None` when none was recorded.
    pub fn take(&mut self) -> Option<IntervalStats> {
        let s = self.values.stats();
        self.values.clear();
        (s.count > 0).then_some(s)
    }
}

/// The overlay and `--stats` text of a latency readout: the median and the p99, e.g. `8.3 ms (p99 11.9)`.
pub fn text(s: &IntervalStats) -> String {
    format!("{:.1} ms (p99 {:.1})", s.median_ms, s.p99_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn between_ms_counts_100ns_units_and_rejects_bad_stamps() {
        assert_eq!(between_ms(1_000_000, 1_083_000), Some(8.3));
        assert_eq!(between_ms(0, 5_000_000), None, "no timestamp");
        assert_eq!(between_ms(-5, 5_000_000), None);
        assert_eq!(between_ms(2_000_000, 1_000_000), None, "in the future");
        assert_eq!(between_ms(1, 1 + 200_000_000), None, "20 s is not a latency");
        assert_eq!(between_ms(5, 5), Some(0.0));
    }

    #[test]
    fn the_clock_runs_forward_in_100ns_units() {
        let a = qpc_100ns();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = qpc_100ns();
        let ms = (b - a) as f64 / 10_000.0;
        assert!((19.0..200.0).contains(&ms), "{ms} ms for a 20 ms sleep");
        // A frame stamped now has a latency of a fraction of a millisecond or a little more.
        let ms = between_ms(qpc_100ns() - 30_000, qpc_100ns()).unwrap();
        assert!((3.0..50.0).contains(&ms), "{ms}");
    }

    #[test]
    fn the_window_gives_median_and_p99_then_starts_again() {
        let mut w = Window::default();
        assert!(w.take().is_none());
        w.record(0);
        assert!(w.take().is_none(), "a frame with no stamp counts for nothing");
        for ms in [4.0, 5.0, 6.0, 7.0, 50.0] {
            w.push(ms);
        }
        let s = w.take().unwrap();
        assert_eq!((s.count, s.median_ms, s.max_ms, s.p99_ms), (5, 6.0, 50.0, 50.0));
        assert_eq!(text(&s), "6.0 ms (p99 50.0)");
        assert!(w.take().is_none(), "the window was cleared");
    }
}
