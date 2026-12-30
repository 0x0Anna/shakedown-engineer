//! Time-base plumbing shared by the analyses.
//!
//! Recordings are irregularly sampled and may have holes, so nothing here
//! counts samples: every average and share is weighted by the real time each
//! sample stands for, and a hole stands for no time at all.

use crate::channels::{PerCorner, Resolver, Role, Signal, WheelQuantity};
use crate::{AnalysisConfig, AnalysisError, TimeRange};

/// Smallest, time-weighted mean and largest value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub min: f64,
    pub mean: f64,
    pub max: f64,
}

/// One analysis request: where to look channels up, which part of the
/// session, and with which settings.
pub(crate) struct Ctx<'a> {
    pub resolver: Resolver<'a>,
    pub range: TimeRange,
    pub config: &'a AnalysisConfig,
}

impl<'a> Ctx<'a> {
    pub fn new(
        session: &'a sde_core::Session,
        range: TimeRange,
        config: &'a AnalysisConfig,
    ) -> Result<Self, AnalysisError> {
        if range.start_ms < range.end_ms {
            Ok(Self {
                resolver: Resolver::new(session, &config.channels),
                range,
                config,
            })
        } else {
            Err(AnalysisError::InvalidRange)
        }
    }

    pub fn timeline(&self, signal: &Signal) -> Result<Timeline, AnalysisError> {
        let (from, to) = bounds(&signal.timecodes, self.range);
        if from == to {
            return Err(AnalysisError::NoSamplesInRange(signal.role));
        }
        let t = signal.timecodes[from..to].to_vec();
        let gap_ms = gap_limit(&signal.timecodes, self.config.max_gap_ms);
        let mut dt: Vec<f64> = t
            .windows(2)
            .map(|w| {
                let step = w[1] - w[0];
                if step <= gap_ms {
                    step / 1000.0
                } else {
                    0.0
                }
            })
            .collect();
        dt.push(0.0);
        Ok(Timeline { t, dt })
    }

    /// As [`Self::timeline`], refusing data too coarse to show short events.
    pub fn dense_timeline(&self, signal: &Signal) -> Result<Timeline, AnalysisError> {
        let median_interval_ms = median_interval(&signal.timecodes);
        if median_interval_ms > self.config.max_gap_ms {
            return Err(AnalysisError::TooSparse {
                role: signal.role,
                median_interval_ms,
            });
        }
        self.timeline(signal)
    }

    /// `role` sampled onto `timeline`, or `None` if the session lacks it.
    pub fn column(&self, role: Role, timeline: &Timeline) -> Option<Vec<f64>> {
        let signal = self.resolver.signal(role).ok()?;
        Some(self.sample(&signal, timeline))
    }

    pub fn sample(&self, signal: &Signal, timeline: &Timeline) -> Vec<f64> {
        sample_onto(signal, &timeline.t, self.config.max_gap_ms)
    }

    pub fn wheel_columns(
        &self,
        quantity: WheelQuantity,
        timeline: &Timeline,
    ) -> Option<PerCorner<Vec<f64>>> {
        let signals = self.resolver.corners(quantity).ok()?;
        Some(PerCorner::from_fn(|c| {
            self.sample(signals.get(c), timeline)
        }))
    }

    /// Where the car is at or above `min_kmh`; everywhere if speed is
    /// unknown.
    pub fn faster_than(&self, min_kmh: f64, timeline: &Timeline) -> Vec<bool> {
        match self.column(Role::Speed, timeline) {
            Some(speed) => speed.iter().map(|v| *v >= min_kmh).collect(),
            None => vec![true; timeline.t.len()],
        }
    }
}

/// Sample times inside the range and the time each one stands for.
pub(crate) struct Timeline {
    /// Milliseconds.
    pub t: Vec<f64>,
    /// Seconds until the next sample; zero before a hole and at the end.
    pub dt: Vec<f64>,
}

impl Timeline {
    pub fn total_s(&self) -> f64 {
        self.dt.iter().sum()
    }

    /// Time during which `mask` holds.
    pub fn time_s(&self, mask: impl Fn(usize) -> bool) -> f64 {
        (0..self.t.len())
            .filter(|&i| mask(i))
            .map(|i| self.dt[i])
            .sum()
    }

    /// Time-weighted mean of the finite values where `mask` holds.
    pub fn mean(&self, value: impl Fn(usize) -> f64, mask: impl Fn(usize) -> bool) -> Option<f64> {
        let (mut sum, mut time) = (0.0, 0.0);
        for i in (0..self.t.len()).filter(|&i| mask(i)) {
            let v = value(i);
            if v.is_finite() {
                sum += v * self.dt[i];
                time += self.dt[i];
            }
        }
        (time > 0.0).then_some(sum / time)
    }

    pub fn stats(&self, values: &[f64], mask: impl Fn(usize) -> bool) -> Option<Stats> {
        let mean = self.mean(|i| values[i], &mask)?;
        let (min, max) = (0..values.len())
            .filter(|&i| mask(i) && self.dt[i] > 0.0 && values[i].is_finite())
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), i| {
                (lo.min(values[i]), hi.max(values[i]))
            });
        Some(Stats { min, mean, max })
    }

    /// Spans where `active` holds. Spans at most `merge_ms` apart become one,
    /// then those shorter than `min_ms` are dropped. A hole always ends one.
    pub fn spans(&self, active: impl Fn(usize) -> bool, merge_ms: f64, min_ms: f64) -> Vec<Span> {
        let mut spans: Vec<Span> = Vec::new();
        // Index of the last sample directly followed by a hole.
        let mut last_hole = None;
        for i in 0..self.t.len() {
            if active(i) {
                let end_ms = self.t[i] + self.dt[i] * 1000.0;
                match spans.last_mut() {
                    Some(s)
                        if self.t[i] - s.end_ms <= merge_ms
                            && last_hole.is_none_or(|h| h < s.last) =>
                    {
                        s.end_ms = end_ms;
                        s.last = i;
                    }
                    _ => spans.push(Span {
                        first: i,
                        last: i,
                        start_ms: self.t[i],
                        end_ms,
                    }),
                }
            }
            if self.dt[i] == 0.0 {
                last_hole = Some(i);
            }
        }
        spans.retain(|s| s.end_ms - s.start_ms >= min_ms);
        spans
    }
}

/// Sample indices (inclusive) and times of one merged event.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Span {
    pub first: usize,
    pub last: usize,
    pub start_ms: f64,
    pub end_ms: f64,
}

/// Index range of the timecodes inside `range`, ends included.
pub(crate) fn bounds(timecodes: &[f64], range: TimeRange) -> (usize, usize) {
    let from = timecodes.partition_point(|t| *t < range.start_ms);
    let to = timecodes.partition_point(|t| *t <= range.end_ms);
    (from, to.max(from))
}

/// Median sample interval in ms, or 0 for fewer than two samples.
pub(crate) fn median_interval(timecodes: &[f64]) -> f64 {
    let steps = timecodes.windows(2).map(|w| w[1] - w[0]).collect();
    percentile(steps, 0.5).unwrap_or(0.0)
}

/// Longest interval that still counts as continuous recording. Channels
/// logged slowly on purpose (temperatures at 1 Hz) get a longer one.
fn gap_limit(timecodes: &[f64], max_gap_ms: f64) -> f64 {
    max_gap_ms.max(5.0 * median_interval(timecodes))
}

/// The `q` quantile (0..=1) by nearest rank, ignoring non-finite values.
pub(crate) fn percentile(mut values: Vec<f64>, q: f64) -> Option<f64> {
    values.retain(|v| v.is_finite());
    if values.is_empty() {
        return None;
    }
    let rank = ((values.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    Some(*values.select_nth_unstable_by(rank, f64::total_cmp).1)
}

/// `signal` at each of `times` (increasing), honouring its `interpolate`
/// flag. NaN outside its coverage and inside its holes. One forward pass.
fn sample_onto(signal: &Signal, times: &[f64], max_gap_ms: f64) -> Vec<f64> {
    let (t, v) = (&signal.timecodes, &signal.values);
    let gap_ms = gap_limit(t, max_gap_ms);
    let mut next = times
        .first()
        .map_or(0, |first| t.partition_point(|x| x < first));
    times
        .iter()
        .map(|&time| {
            while next < t.len() && t[next] < time {
                next += 1;
            }
            if next < t.len() && t[next] == time {
                return v[next];
            }
            if next == 0 || next == t.len() || t[next] - t[next - 1] > gap_ms {
                return f64::NAN;
            }
            if signal.interpolate {
                let share = (time - t[next - 1]) / (t[next] - t[next - 1]);
                v[next - 1] + (v[next] - v[next - 1]) * share
            } else {
                v[next - 1]
            }
        })
        .collect()
}

/// Rate of change per second: the least-squares slope of the samples within
/// `half_window_ms` of each one, always including both neighbours.
///
/// Fitting a line instead of differencing keeps jittery timecodes (AC Rally
/// logs samples 0.05 ms apart) and 0.1 mm quantisation from turning into
/// large velocities. The price is attenuation of fast motion, about
/// `(2 pi f w)^2 / 10` for frequency `f` and half window `w`: 4 % at 10 Hz
/// with 10 ms. Windows never reach across a hole; an isolated sample gives
/// NaN.
pub(crate) fn slope(t: &[f64], v: &[f64], half_window_ms: f64, gap_ms: f64) -> Vec<f64> {
    let n = t.len().min(v.len());
    let connected = |i: usize| t[i + 1] - t[i] <= gap_ms;
    let mut out = Vec::with_capacity(n);
    let (mut lo, mut hi) = (0, 0);
    for i in 0..n {
        if i > 0 && !connected(i - 1) {
            lo = i;
        }
        while t[i] - t[lo] > half_window_ms {
            lo += 1;
        }
        hi = hi.max(i);
        while hi + 1 < n && connected(hi) && t[hi + 1] - t[i] <= half_window_ms {
            hi += 1;
        }
        let from = if lo == i && i > 0 && connected(i - 1) {
            i - 1
        } else {
            lo
        };
        let to = if hi == i && i + 1 < n && connected(i) {
            i + 1
        } else {
            hi
        };

        let count = (to - from + 1) as f64;
        let mean_t = (from..=to).map(|k| t[k] - t[i]).sum::<f64>() / count;
        let mean_v = (from..=to).map(|k| v[k]).sum::<f64>() / count;
        let (mut stt, mut stv) = (0.0, 0.0);
        for k in from..=to {
            let d = t[k] - t[i] - mean_t;
            stt += d * d;
            stv += d * (v[k] - mean_v);
        }
        out.push(if stt > 0.0 {
            1000.0 * stv / stt
        } else {
            f64::NAN
        });
    }
    out
}

/// Slope of `y` over `x` with an intercept, time-weighted. `None` without
/// enough spread in `x` to define one.
pub(crate) fn regression(
    timeline: &Timeline,
    x: &[f64],
    y: &[f64],
    mask: impl Fn(usize) -> bool,
) -> Option<f64> {
    let usable = |i: usize| mask(i) && x[i].is_finite() && y[i].is_finite();
    let mean_x = timeline.mean(|i| x[i], usable)?;
    let mean_y = timeline.mean(|i| y[i], usable)?;
    let var = timeline.mean(|i| (x[i] - mean_x).powi(2), usable)?;
    let cov = timeline.mean(|i| (x[i] - mean_x) * (y[i] - mean_y), usable)?;
    (var > 1e-4).then_some(cov / var)
}

/// `100 * part / whole`, or 0 when there is no whole.
pub(crate) fn percent(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        100.0 * part / whole
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Unit;

    fn signal(t: &[f64], v: &[f64], interpolate: bool) -> Signal {
        Signal {
            role: Role::Speed,
            channel: "x".into(),
            unit: Unit::Raw,
            interpolate,
            timecodes: t.to_vec(),
            values: v.to_vec(),
            note: None,
        }
    }

    fn timeline(t: &[f64], gap_ms: f64) -> Timeline {
        let mut dt: Vec<f64> = t
            .windows(2)
            .map(|w| w[1] - w[0])
            .map(|d| if d <= gap_ms { d / 1000.0 } else { 0.0 })
            .collect();
        dt.push(0.0);
        Timeline { t: t.to_vec(), dt }
    }

    #[test]
    fn slope_of_a_line_is_exact_with_irregular_steps() {
        let t = [0.0, 0.045, 3.0, 9.0, 11.0, 40.0, 41.0];
        let v: Vec<f64> = t.iter().map(|t| 2.0 + 0.5 * t).collect();
        for s in slope(&t, &v, 10.0, 100.0) {
            assert!((s - 500.0).abs() < 1e-6, "{s}");
        }
    }

    #[test]
    fn slope_does_not_reach_across_a_hole() {
        let t = [0.0, 10.0, 20.0, 5000.0, 5010.0, 9000.0];
        let v = [0.0, 0.0, 0.0, 100.0, 100.0, 7.0];
        let s = slope(&t, &v, 10.0, 100.0);
        assert!(s[..5].iter().all(|s| *s == 0.0), "{s:?}");
        assert!(s[5].is_nan());
        assert!(slope(&[], &[], 10.0, 100.0).is_empty());
    }

    #[test]
    fn sampling_interpolates_holds_and_leaves_holes_empty() {
        let t = [0.0, 10.0, 20.0, 1000.0];
        let v = [0.0, 1.0, 2.0, 3.0];
        let times = [-1.0, 0.0, 5.0, 20.0, 500.0, 1000.0, 1001.0];
        let lerp = sample_onto(&signal(&t, &v, true), &times, 100.0);
        assert_eq!(lerp[1..4], [0.0, 0.5, 2.0]);
        assert!(lerp[0].is_nan() && lerp[4].is_nan() && lerp[6].is_nan());
        assert_eq!(lerp[5], 3.0);
        let held = sample_onto(&signal(&t, &v, false), &times, 100.0);
        assert_eq!(held[2], 0.0);
    }

    #[test]
    fn spans_merge_filter_and_stop_at_holes() {
        // Active at 10-20, 40-50 (20 ms apart), and either side of a hole.
        let t = [0., 10., 20., 30., 40., 50., 60., 70., 80., 900., 910.];
        let tl = timeline(&t, 100.0);
        let on = [1, 4, 8, 9];
        let spans = tl.spans(|i| on.contains(&i), 25.0, 0.0);
        let times: Vec<_> = spans.iter().map(|s| (s.start_ms, s.end_ms)).collect();
        assert_eq!(times, [(10.0, 50.0), (80.0, 80.0), (900.0, 910.0)]);
        // A merge distance longer than the hole still does not bridge it.
        assert_eq!(tl.spans(|i| i == 8 || i == 9, 5000.0, 0.0).len(), 2);
        assert_eq!(tl.spans(|i| on.contains(&i), 25.0, 20.0).len(), 1);
    }

    #[test]
    fn percentile_ignores_nan() {
        assert_eq!(percentile(vec![3.0, f64::NAN, 1.0, 2.0], 0.5), Some(2.0));
        assert_eq!(percentile(vec![f64::NAN], 0.5), None);
    }
}
