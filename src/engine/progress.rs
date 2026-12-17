//! Progress accounting shared by the flashing and verification engine.
//!
//! The engine is deliberately UI-agnostic: it emits [`Progress`] snapshots and
//! the desktop layer formats them. All speed and ETA calculations happen here
//! so they can be unit-tested with synthetic timestamps.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The stage of a job. Kept small and serialisable because it crosses the
/// privilege boundary from the root helper back to the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Preparing,
    Writing,
    Syncing,
    Verifying,
    Finishing,
    Complete,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing",
            Self::Writing => "Writing",
            Self::Syncing => "Synchronizing",
            Self::Verifying => "Verifying",
            Self::Finishing => "Finishing",
            Self::Complete => "Complete",
        }
    }

    /// Short lowercase verb used in status lines.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Preparing => "Preparing target",
            Self::Writing => "Writing image",
            Self::Syncing => "Synchronizing writes",
            Self::Verifying => "Reading back and comparing",
            Self::Finishing => "Finalizing",
            Self::Complete => "Complete",
        }
    }
}

/// A point-in-time progress snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    pub bytes_done: u64,
    pub total: u64,
    /// Rolling-window speed, bytes per second.
    pub speed_bps: f64,
    /// Whole-job speed for the current phase, bytes per second.
    pub average_bps: f64,
    pub eta_secs: Option<f64>,
    pub elapsed_secs: f64,
}

impl Progress {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.bytes_done as f64 / self.total as f64).clamp(0.0, 1.0)
    }

    pub fn percent(&self) -> f64 {
        self.fraction() * 100.0
    }

    pub fn eta(&self) -> Option<Duration> {
        self.eta_secs
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(Duration::from_secs_f64)
    }
}

/// Sliding-window transfer speed meter.
///
/// Samples are fed as `(elapsed, bytes_done)` pairs. Instantaneous speed is
/// computed over a short trailing window (2.5 s); average speed is computed
/// from the start of the current phase. Using injected timestamps keeps tests
/// deterministic.
#[derive(Clone, Debug)]
pub struct SpeedMeter {
    window: Duration,
    samples: VecDeque<(Duration, u64)>,
    start: Option<(Duration, u64)>,
}

impl Default for SpeedMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeedMeter {
    pub fn new() -> Self {
        Self {
            window: Duration::from_millis(2500),
            samples: VecDeque::new(),
            start: None,
        }
    }

    pub fn with_window(window: Duration) -> Self {
        Self {
            window,
            samples: VecDeque::new(),
            start: None,
        }
    }

    /// Begin a new phase at `at` with `bytes` already transferred (usually 0).
    pub fn reset(&mut self, at: Duration, bytes: u64) {
        self.samples.clear();
        self.start = Some((at, bytes));
        self.samples.push_back((at, bytes));
    }

    pub fn observe(&mut self, at: Duration, bytes: u64) {
        if self.start.is_none() {
            self.reset(at, 0);
        }
        // Keep samples monotonically ordered even if a caller behaves oddly.
        if let Some(&(last_at, _)) = self.samples.back() {
            if at < last_at {
                return;
            }
        }
        self.samples.push_back((at, bytes));
        let cutoff = at.saturating_sub(self.window);
        // Retain one sample at or before the cutoff so short windows still have
        // a sensible left edge, then drop everything older.
        while self.samples.len() > 2 {
            let second = self.samples.get(1).copied();
            match second {
                Some((t, _)) if t <= cutoff => {
                    self.samples.pop_front();
                }
                _ => break,
            }
        }
    }

    fn span_rate(samples: &VecDeque<(Duration, u64)>) -> f64 {
        let Some(&(t0, b0)) = samples.front() else {
            return 0.0;
        };
        let Some(&(t1, b1)) = samples.back() else {
            return 0.0;
        };
        let dt = t1.saturating_sub(t0).as_secs_f64();
        if dt <= 0.0 || b1 <= b0 {
            return 0.0;
        }
        (b1 - b0) as f64 / dt
    }

    /// Trailing-window transfer rate in bytes per second.
    ///
    /// Uses only samples inside the window. If the window contains a single
    /// sample, the retained pre-window sample is used as the left edge.
    pub fn instantaneous(&self) -> f64 {
        let Some(&(last_t, _)) = self.samples.back() else {
            return 0.0;
        };
        let cutoff = last_t.saturating_sub(self.window);
        let first_in_window = self.samples.iter().position(|(t, _)| *t >= cutoff);
        let Some(idx) = first_in_window else {
            return Self::span_rate(&self.samples);
        };
        if self.samples.len() - idx >= 2 {
            let window: VecDeque<(Duration, u64)> =
                self.samples.iter().skip(idx).copied().collect();
            Self::span_rate(&window)
        } else if idx > 0 {
            let pair: VecDeque<(Duration, u64)> =
                self.samples.iter().skip(idx - 1).copied().collect();
            Self::span_rate(&pair)
        } else {
            0.0
        }
    }

    /// Whole-phase average transfer rate in bytes per second.
    pub fn average(&self) -> f64 {
        let Some((start_at, start_bytes)) = self.start else {
            return 0.0;
        };
        let Some(&(now_at, now_bytes)) = self.samples.back() else {
            return 0.0;
        };
        let dt = now_at.saturating_sub(start_at).as_secs_f64();
        if dt <= 0.0 || now_bytes <= start_bytes {
            return 0.0;
        }
        (now_bytes - start_bytes) as f64 / dt
    }

    /// Estimated remaining time for `total` bytes at the current average rate.
    pub fn eta(&self, total: u64, done: u64) -> Option<Duration> {
        if done >= total {
            return Some(Duration::ZERO);
        }
        let avg = self.average();
        if avg <= 1.0 {
            return None;
        }
        let remaining = (total - done) as f64;
        let secs = remaining / avg;
        if secs.is_finite() && secs >= 0.0 && secs < 86_400.0 * 30.0 {
            Some(Duration::from_secs_f64(secs))
        } else {
            None
        }
    }

    pub fn snapshot(&self, phase: Phase, total: u64, done: u64) -> Progress {
        let elapsed_secs = self
            .start
            .and_then(|(s, _)| self.samples.back().map(|(now, _)| now.saturating_sub(s)))
            .unwrap_or_default()
            .as_secs_f64();
        Progress {
            phase,
            bytes_done: done,
            total,
            speed_bps: self.instantaneous(),
            average_bps: self.average(),
            eta_secs: self.eta(total, done).map(|d| d.as_secs_f64()),
            elapsed_secs,
        }
    }
}

/// Owns a phase start timestamp and a [`SpeedMeter`], producing UI-ready
/// snapshots from a single `observe(bytes_done)` call.
pub struct Tracker {
    phase: Phase,
    total: u64,
    started: Instant,
    meter: SpeedMeter,
}

impl Tracker {
    pub fn start(phase: Phase, total: u64) -> Self {
        Self::start_at(phase, total, 0)
    }

    /// Start a phase that begins with `bytes_done` already accounted for.
    ///
    /// Used by the syncing/finalizing phases, where the byte counter starts at
    /// the full image size; seeding the meter avoids reporting a fake speed
    /// spike from zero to the full size in the first snapshot.
    pub fn start_at(phase: Phase, total: u64, bytes_done: u64) -> Self {
        let mut meter = SpeedMeter::new();
        meter.reset(Duration::ZERO, bytes_done);
        Self {
            phase,
            total,
            started: Instant::now(),
            meter,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn observe(&mut self, bytes_done: u64) -> Progress {
        let at = self.started.elapsed();
        self.meter.observe(at, bytes_done);
        self.meter.snapshot(self.phase, self.total, bytes_done)
    }

    pub fn done(&mut self) -> Progress {
        self.observe(self.total)
    }
}

// ---------------------------------------------------------------------------
// Human-readable formatting
// ---------------------------------------------------------------------------

/// Format a byte count using decimal SI units (as drive vendors and balenaEtcher
/// do): 1 KB = 1,000 bytes, 1 GB = 1,000,000,000 bytes.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

/// Format a transfer rate in bytes per second using decimal MB/s.
pub fn format_speed(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return "0 MB/s".to_string();
    }
    if bytes_per_sec < 1_000_000.0 {
        format!("{:.1} MB/s", bytes_per_sec / 1000.0)
    } else if bytes_per_sec < 100_000_000.0 {
        format!("{:.1} MB/s", bytes_per_sec / 1_000_000.0)
    } else {
        format!("{:.0} MB/s", bytes_per_sec / 1_000_000.0)
    }
}

/// Compact duration: `0.8 s`, `12 s`, `1 m 24 s`, `2 h 05 m`.
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs_f64();
    if secs < 0.05 {
        return "0 s".to_string();
    }
    if secs < 10.0 {
        return format!("{secs:.1} s");
    }
    if secs < 60.0 {
        return format!("{:.0} s", secs);
    }
    let total = d.as_secs();
    if total < 3600 {
        format!("{} m {:02} s", total / 60, total % 60)
    } else {
        format!("{} h {:02} m", total / 3600, (total % 3600) / 60)
    }
}

/// Estimated time remaining with distinct wording for very short or unknown ETA.
pub fn format_eta(eta: Option<Duration>, done: bool) -> String {
    if done {
        return "0 s".to_string();
    }
    match eta {
        Some(d) if d.as_secs_f64() < 1.0 => "under 1 s".to_string(),
        Some(d) => format_duration(d),
        None => "estimating…".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn speed_meter_computes_instantaneous_and_average() {
        let mut m = SpeedMeter::new();
        m.reset(d(0), 0);
        m.observe(d(500), 10_000_000);
        assert!((m.average() - 20_000_000.0).abs() < 1.0);
        assert!((m.instantaneous() - 20_000_000.0).abs() < 1.0);
        m.observe(d(1000), 20_000_000);
        assert!((m.average() - 20_000_000.0).abs() < 1.0);
    }

    #[test]
    fn sliding_window_forgets_old_slow_samples() {
        let mut m = SpeedMeter::new();
        m.reset(d(0), 0);
        m.observe(d(1000), 1_000_000); // slow first second
        // now much faster
        m.observe(d(4000), 101_000_000);
        m.observe(d(4500), 151_000_000);
        // window is 2.5 s: samples older than 2.0 s (cutoff 2000ms) are dropped
        let inst = m.instantaneous();
        assert!((inst - 100_000_000.0).abs() < 1.0, "inst={inst}");
        // Average still includes the slow start.
        assert!(m.average() < inst);
    }

    #[test]
    fn eta_is_none_until_there_is_a_rate() {
        let mut m = SpeedMeter::new();
        m.reset(d(0), 0);
        assert_eq!(m.eta(1000, 0), None);
        m.observe(d(1000), 500);
        let eta = m.eta(1000, 500).unwrap();
        assert!((eta.as_secs_f64() - 1.0).abs() < 0.001);
        assert_eq!(m.eta(1000, 1000), Some(Duration::ZERO));
    }

    #[test]
    fn eta_capped_for_absurdly_long_estimates() {
        let mut m = SpeedMeter::new();
        m.reset(d(0), 0);
        m.observe(d(1000), 1); // 1 byte/s, 10 TB remaining
        assert_eq!(m.eta(10_000_000_000_000, 0), None);
    }

    #[test]
    fn progress_fraction_is_clamped() {
        let p = Progress {
            phase: Phase::Writing,
            bytes_done: 150,
            total: 100,
            speed_bps: 0.0,
            average_bps: 0.0,
            eta_secs: None,
            elapsed_secs: 0.0,
        };
        assert_eq!(p.fraction(), 1.0);
        assert_eq!(p.percent(), 100.0);
        let empty = Progress { total: 0, ..p };
        assert_eq!(empty.fraction(), 0.0);
    }

    #[test]
    fn phase_tracker_starting_at_existing_bytes_reports_no_speed_spike() {
        let total = 1_333_084_160u64;
        let mut tracker = Tracker::start_at(Phase::Syncing, total, total);
        let snapshot = tracker.observe(total);
        assert_eq!(snapshot.phase, Phase::Syncing);
        assert_eq!(snapshot.bytes_done, total);
        assert_eq!(snapshot.speed_bps, 0.0);
        assert_eq!(snapshot.average_bps, 0.0);
        assert_eq!(snapshot.eta_secs, Some(0.0));
    }

    #[test]
    fn zero_elapsed_time_never_divides_by_zero() {
        let mut m = SpeedMeter::new();
        m.reset(d(100), 0);
        m.observe(d(100), 5_000_000);
        assert_eq!(m.instantaneous(), 0.0);
        assert_eq!(m.average(), 0.0);
        assert_eq!(m.eta(10_000_000, 5_000_000), None);
    }

    #[test]
    fn byte_formatting_uses_decimal_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_000), "1.00 KB");
        assert_eq!(format_bytes(32_000_000_000), "32.0 GB");
        assert_eq!(format_bytes(1_500_000), "1.50 MB");
    }

    #[test]
    fn speed_and_duration_formatting() {
        assert_eq!(format_speed(0.0), "0 MB/s");
        assert_eq!(format_speed(42_800_000.0), "42.8 MB/s");
        assert_eq!(format_duration(Duration::from_millis(800)), "0.8 s");
        assert_eq!(format_duration(Duration::from_secs(12)), "12 s");
        assert_eq!(format_duration(Duration::from_secs(84)), "1 m 24 s");
        assert_eq!(format_duration(Duration::from_secs(7500)), "2 h 05 m");
        assert_eq!(
            format_eta(Some(Duration::from_millis(300)), false),
            "under 1 s"
        );
        assert_eq!(format_eta(None, false), "estimating…");
        assert_eq!(format_eta(None, true), "0 s");
    }
}
