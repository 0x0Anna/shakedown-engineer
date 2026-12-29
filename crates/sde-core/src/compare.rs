//! Comparing runs by distance, across sessions or within one.
//!
//! A [`Run`] is a time range of a session with its distance rebased to 0 at
//! the start of the range. Two runs are aligned by that distance, so the same
//! metre of road is compared with itself even when one car got there later.
//!
//! **Sign convention:** a delta is always `other - reference`, in
//! milliseconds. Positive means the other run took *longer* to reach that
//! point (it is behind); a falling delta means it is gaining.
//!
//! ```no_run
//! use sde_core::compare::{compare, compare_sectors, Run, Sectors};
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let a = sde_core::Session::load("a.csv".as_ref())?;
//! let b = sde_core::Session::load("b.csv".as_ref())?;
//! let runs = [Run::new(&a, a.default_range())?, Run::new(&b, b.default_range())?];
//! let delta = compare(&runs[0], &runs[1], 5.0);
//! let brake = delta.resample_pair(&a.channels["brake"], &b.channels["brake"]);
//! let sectors = compare_sectors(&runs, &Sectors::Equal(3))?;
//! # Ok(()) }
//! ```
//!
//! Rules that affect the numbers:
//!
//! - Time spent standing still is charged immediately *after* the point where
//!   the car stood: the time at a distance is the first arrival there.
//! - Distance never goes backwards. After a reset that puts the car back down
//!   the road, the clock keeps running until it passes its furthest point
//!   again. A counter that drops to near zero (a new lap) is carried on.
//! - Distance is an odometer, so two runs of one stage differ by a few metres
//!   from line choice, more when it is
//!   [derived](Session::distance_is_derived) and there is wheelspin.
//!   [`Run::scaled_to`] removes that drift when both runs cover the same road.

use std::fmt;

use crate::sampling::distance_to_m_factor;
use crate::{Channel, Session};

/// Most points a distance grid will hold; the step is widened to fit.
const MAX_GRID_POINTS: f64 = 200_000.0;
/// Shorter plateaus come from a distance counter that updates more slowly
/// than the log (AC Rally: 60 Hz against 333 Hz), not from the car standing.
const MIN_STANDSTILL_MS: f64 = 250.0;
/// A counter that had passed this and falls below 5% of its value was reset.
const RESET_MIN_M: f64 = 200.0;

/// The sign convention above in words, to store or show next to a delta.
pub const DELTA_CONVENTION: &str =
    "other minus reference, in milliseconds; positive means the other run is slower";

/// How a run's distance was obtained. Every comparison result carries one per
/// run, so a stored result says how far its alignment can be trusted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DistanceBasis {
    /// Integrated from speed instead of recorded by the sim; see
    /// [`Session::distance_is_derived`].
    pub derived: bool,
    /// Factor applied by [`Run::scaled_to`], 1 if it was not used. Dividing a
    /// distance in the result by it gives the run's own odometer distance.
    pub scale: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompareError {
    /// The session has no distance channel, exported or derived.
    NoDistance { file_name: String },
    /// The range holds no samples, or the car does not move in it.
    NoMovement { file_name: String },
    /// No runs were given.
    NoRuns,
    /// The sector definition leaves no sector within the shared distance.
    NoSectors,
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDistance { file_name } => write!(f, "{file_name}: no distance channel"),
            Self::NoMovement { file_name } => {
                write!(f, "{file_name}: the car does not move in the chosen range")
            }
            Self::NoRuns => write!(f, "no runs to compare"),
            Self::NoSectors => write!(f, "no sector lies within the shared distance"),
        }
    }
}

impl std::error::Error for CompareError {}

/// A time range of a session, indexed by distance from its start.
#[derive(Debug, Clone)]
pub struct Run<'a> {
    pub session: &'a Session,
    pub start_ms: f64,
    pub end_ms: f64,
    basis: DistanceBasis,
    /// Non-decreasing metres from the start; starts at 0.
    distance: Vec<f64>,
    /// Timecode of each entry in `distance`.
    time: Vec<f64>,
}

impl<'a> Run<'a> {
    /// Index `range` (`(start_ms, end_ms)` timecodes) of `session`.
    ///
    /// # Errors
    ///
    /// [`CompareError::NoDistance`] or [`CompareError::NoMovement`].
    pub fn new(session: &'a Session, range: (f64, f64)) -> Result<Self, CompareError> {
        let file_name = || session.file_name.clone();
        let channel = session
            .distance_channel()
            .ok_or_else(|| CompareError::NoDistance {
                file_name: file_name(),
            })?;
        let (distance, time) = index_distance(channel, range);
        if distance.last().is_none_or(|&d| d <= 0.0) {
            return Err(CompareError::NoMovement {
                file_name: file_name(),
            });
        }
        Ok(Self {
            session,
            start_ms: time[0],
            end_ms: range.1.min(*time.last().unwrap_or(&range.1)),
            basis: DistanceBasis {
                derived: session.distance_is_derived(),
                scale: 1.0,
            },
            distance,
            time,
        })
    }

    /// How this run's distance was obtained.
    #[must_use]
    pub fn basis(&self) -> DistanceBasis {
        self.basis
    }

    /// Distance covered, in metres.
    #[must_use]
    pub fn length_m(&self) -> f64 {
        self.distance.last().copied().unwrap_or(0.0)
    }

    /// Time from the start of the range to reaching the final distance, in
    /// milliseconds. Standing still after that is not counted.
    #[must_use]
    pub fn duration_ms(&self) -> f64 {
        self.time_at_distance(self.length_m())
            .map_or(0.0, |t| t - self.start_ms)
    }

    /// Timecode at which the car first reached `distance_m` from the start of
    /// the run. `None` outside `0..=length_m()`.
    #[must_use]
    pub fn time_at_distance(&self, distance_m: f64) -> Option<f64> {
        if !(0.0..=self.length_m()).contains(&distance_m) {
            return None;
        }
        let i = self.distance.partition_point(|&d| d < distance_m);
        let d1 = *self.distance.get(i)?;
        if i == 0 || d1 <= distance_m {
            return Some(self.time[i]);
        }
        let (d0, t0) = (self.distance[i - 1], self.time[i - 1]);
        Some(t0 + (self.time[i] - t0) * (distance_m - d0) / (d1 - d0))
    }

    /// Distance from the start of the run at timecode `time_ms`, clamped to
    /// the run's ends. `None` only for a non-finite time.
    #[must_use]
    pub fn distance_at_time(&self, time_ms: f64) -> Option<f64> {
        if !time_ms.is_finite() {
            return None;
        }
        let i = self.time.partition_point(|&t| t <= time_ms);
        if i == 0 {
            return Some(0.0);
        }
        let Some(&t1) = self.time.get(i) else {
            return Some(self.length_m());
        };
        let (d0, t0) = (self.distance[i - 1], self.time[i - 1]);
        Some(d0 + (self.distance[i] - d0) * (time_ms - t0) / (t1 - t0))
    }

    /// The same run with its distance stretched to `length_m` in total.
    ///
    /// Use it to align two complete runs of one stage whose odometers
    /// disagree. It is wrong if either run is only part of the stage.
    /// Returned unchanged if `length_m` is not a positive number.
    #[must_use]
    pub fn scaled_to(mut self, length_m: f64) -> Self {
        let own = self.length_m();
        if length_m.is_finite() && length_m > 0.0 {
            for d in &mut self.distance {
                *d = *d / own * length_m;
            }
            self.basis.scale *= length_m / own;
        }
        self
    }
}

/// Distance channel -> (rebased non-decreasing metres, timecodes).
fn index_distance(channel: &Channel, (start, end): (f64, f64)) -> (Vec<f64>, Vec<f64>) {
    let factor = distance_to_m_factor(channel);
    let inside = channel
        .clean_samples()
        .into_iter()
        .filter(|&(t, _)| t > start && t < end);
    let samples = channel
        .value_at(start)
        .map(|v| (start, v))
        .into_iter()
        .chain(inside)
        .chain(channel.value_at(end).map(|v| (end, v)));

    let (mut distance, mut time) = (Vec::<f64>::new(), Vec::<f64>::new());
    let mut origin = 0.0; // raw value that maps to distance 0
    let mut previous_raw = 0.0;
    let mut plateau_end: Option<f64> = None;
    for (t, raw) in samples.map(|(t, v)| (t, v * factor)) {
        let Some(&furthest) = distance.last() else {
            origin = raw;
            previous_raw = raw;
            distance.push(0.0);
            time.push(t);
            continue;
        };
        if previous_raw > RESET_MIN_M && raw < 0.05 * previous_raw {
            origin -= previous_raw - raw;
        }
        previous_raw = raw;
        let d = raw - origin;
        if d > furthest {
            // Leaving a plateau: record when it ended, so the standstill is
            // not smeared over the metres that follow.
            if let Some(left) = plateau_end.take() {
                if left - time[time.len() - 1] >= MIN_STANDSTILL_MS {
                    distance.push(furthest);
                    time.push(left);
                }
            }
            distance.push(d);
            time.push(t);
        } else {
            plateau_end = Some(t);
        }
    }
    (distance, time)
}

/// Two runs on a common distance grid. All vectors have the same length.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// Metres from the start of each run; the last point is `overlap_m`.
    pub distance_m: Vec<f64>,
    /// `other - reference` elapsed time. Positive: the other run is behind.
    pub delta_ms: Vec<f64>,
    /// Timecode in each session at each grid distance, e.g. for placing a
    /// linked cursor or reading any channel.
    pub reference_time_ms: Vec<f64>,
    pub other_time_ms: Vec<f64>,
    /// Distance both runs cover; nothing beyond it is compared.
    pub overlap_m: f64,
    pub reference_length_m: f64,
    pub other_length_m: f64,
    pub reference_basis: DistanceBasis,
    pub other_basis: DistanceBasis,
}

/// Channel values of both runs at each point of [`Comparison::distance_m`].
/// `None` where a channel has no data at that moment.
#[derive(Debug, Clone, PartialEq)]
pub struct ResampledPair {
    pub reference: Vec<Option<f64>>,
    pub other: Vec<Option<f64>>,
}

impl Comparison {
    /// Delta at the end of the shared distance.
    #[must_use]
    pub fn final_delta_ms(&self) -> f64 {
        self.delta_ms.last().copied().unwrap_or(0.0)
    }

    /// Delta at any distance, interpolated. `None` outside the overlap.
    #[must_use]
    pub fn delta_at(&self, distance_m: f64) -> Option<f64> {
        if !(0.0..=self.overlap_m).contains(&distance_m) {
            return None;
        }
        let i = self
            .distance_m
            .partition_point(|&d| d < distance_m)
            .min(self.distance_m.len().checked_sub(1)?);
        let (d1, v1) = (self.distance_m[i], self.delta_ms[i]);
        if i == 0 || d1 <= distance_m {
            return Some(v1);
        }
        let (d0, v0) = (self.distance_m[i - 1], self.delta_ms[i - 1]);
        Some(v0 + (v1 - v0) * (distance_m - d0) / (d1 - d0))
    }

    /// Resample one channel from each session onto the distance grid.
    #[must_use]
    pub fn resample_pair(&self, reference: &Channel, other: &Channel) -> ResampledPair {
        let read = |c: &Channel, times: &[f64]| times.iter().map(|&t| c.value_at(t)).collect();
        ResampledPair {
            reference: read(reference, &self.reference_time_ms),
            other: read(other, &self.other_time_ms),
        }
    }
}

/// Compare `other` against `reference` on a grid of `step_m` metres.
///
/// An invalid `step_m` is taken as 1 m, and the step is widened if the grid
/// would exceed 200,000 points.
#[must_use]
pub fn compare(reference: &Run<'_>, other: &Run<'_>, step_m: f64) -> Comparison {
    let overlap = reference.length_m().min(other.length_m());
    let step = if step_m.is_finite() && step_m > 0.0 {
        step_m
    } else {
        1.0
    };
    let step = step.max(overlap / MAX_GRID_POINTS);

    let mut out = Comparison {
        distance_m: Vec::new(),
        delta_ms: Vec::new(),
        reference_time_ms: Vec::new(),
        other_time_ms: Vec::new(),
        overlap_m: overlap,
        reference_length_m: reference.length_m(),
        other_length_m: other.length_m(),
        reference_basis: reference.basis,
        other_basis: other.basis,
    };
    let mut i = 0.0;
    loop {
        // `i * step`, not a running sum, so rounding does not build up.
        let d = (i * step).min(overlap);
        if let (Some(tr), Some(to)) = (reference.time_at_distance(d), other.time_at_distance(d)) {
            out.distance_m.push(d);
            out.reference_time_ms.push(tr);
            out.other_time_ms.push(to);
            out.delta_ms
                .push((to - other.start_ms) - (tr - reference.start_ms));
        }
        if d >= overlap {
            break;
        }
        i += 1.0;
    }
    out
}

/// How to divide the shared distance.
#[derive(Debug, Clone, PartialEq)]
pub enum Sectors {
    /// This many sectors of equal length.
    Equal(usize),
    /// Split points in metres from the start, in any order. The start and the
    /// end of the shared distance are implied, and points outside it are
    /// ignored.
    At(Vec<f64>),
}

/// One run's sector times.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSectors {
    /// Milliseconds spent in each sector.
    pub times_ms: Vec<f64>,
    /// Time over the shared distance (the sum of `times_ms`).
    pub total_ms: f64,
    /// Distance and time of the whole run, including any part past the
    /// shared distance.
    pub length_m: f64,
    pub duration_ms: f64,
    pub basis: DistanceBasis,
}

/// Sector times for several runs over the distance they all cover.
///
/// Distances are metres from each run's start, times are milliseconds, and
/// deltas follow [`DELTA_CONVENTION`] with the first run as the reference.
#[derive(Debug, Clone, PartialEq)]
pub struct SectorComparison {
    /// Sector edges in metres: `n + 1` values from 0 to `overlap_m`.
    pub boundaries_m: Vec<f64>,
    pub overlap_m: f64,
    /// In the order the runs were given; the first is the reference.
    pub runs: Vec<RunSectors>,
    /// For each sector, the index of the fastest run and its time.
    pub best: Vec<(usize, f64)>,
    /// Sum of the best sectors.
    pub theoretical_best_ms: f64,
}

impl SectorComparison {
    /// `run`'s time in `sector` minus the reference run's. Positive: slower.
    #[must_use]
    pub fn delta_ms(&self, run: usize, sector: usize) -> Option<f64> {
        let time = |r: usize| self.runs.get(r)?.times_ms.get(sector).copied();
        Some(time(run)? - time(0)?)
    }
}

/// Split runs into sectors and find the theoretical best.
///
/// Every sector lies within the distance all runs cover, so one short run
/// (a retirement) shortens the comparison for all; leave it out if that is
/// not wanted.
///
/// # Errors
///
/// [`CompareError::NoRuns`], or [`CompareError::NoSectors`] for
/// `Sectors::Equal(0)`.
pub fn compare_sectors(
    runs: &[Run<'_>],
    sectors: &Sectors,
) -> Result<SectorComparison, CompareError> {
    let overlap = runs
        .iter()
        .map(Run::length_m)
        .min_by(f64::total_cmp)
        .ok_or(CompareError::NoRuns)?;
    let mut edges = vec![0.0];
    match sectors {
        Sectors::Equal(0) => return Err(CompareError::NoSectors),
        Sectors::Equal(n) => {
            #[allow(clippy::cast_precision_loss)]
            edges.extend((1..*n).map(|i| overlap * i as f64 / *n as f64));
        }
        Sectors::At(points) => {
            edges.extend(points.iter().copied().filter(|&p| p > 0.0 && p < overlap));
            edges.sort_by(f64::total_cmp);
            edges.dedup();
        }
    }
    edges.push(overlap);

    let results: Vec<RunSectors> = runs
        .iter()
        .map(|run| {
            // Every edge is within the run, so the lookups always succeed.
            let at: Vec<f64> = edges
                .iter()
                .map(|&d| run.time_at_distance(d).unwrap_or(run.end_ms))
                .collect();
            RunSectors {
                times_ms: at.windows(2).map(|w| w[1] - w[0]).collect(),
                total_ms: at[at.len() - 1] - at[0],
                length_m: run.length_m(),
                duration_ms: run.duration_ms(),
                basis: run.basis,
            }
        })
        .collect();
    let best: Vec<(usize, f64)> = (0..edges.len() - 1)
        .filter_map(|s| {
            results
                .iter()
                .enumerate()
                .map(|(i, r)| (i, r.times_ms[s]))
                .min_by(|a, b| a.1.total_cmp(&b.1))
        })
        .collect();
    Ok(SectorComparison {
        boundaries_m: edges,
        overlap_m: overlap,
        runs: results,
        theoretical_best_ms: best.iter().map(|b| b.1).sum(),
        best,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, session};

    /// A session with a distance channel only, from `(ms, m)` samples.
    fn from_distance(samples: &[(f64, f64)]) -> Session {
        let (t, d): (Vec<f64>, Vec<f64>) = samples.iter().copied().unzip();
        let mut s = session(vec![channel("Distance", "m", &t, &d)]);
        s.key_channel_map.distance = Some("Distance".into());
        s
    }

    fn constant_speed(mps: f64, length: f64, start_ms: f64) -> Session {
        let n = 1000;
        let samples: Vec<(f64, f64)> = (0..=n)
            .map(|i| {
                let d = length * f64::from(i) / f64::from(n);
                (start_ms + d / mps * 1000.0, d)
            })
            .collect();
        from_distance(&samples)
    }

    fn whole(s: &Session) -> Run<'_> {
        Run::new(s, s.full_range()).unwrap()
    }

    #[test]
    fn constant_speeds_give_a_linear_delta_with_the_documented_sign() {
        let (a, b) = (
            constant_speed(20.0, 1000.0, 0.0),
            constant_speed(10.0, 1000.0, 7_000.0),
        );
        let c = compare(&whole(&a), &whole(&b), 10.0);
        assert_eq!(c.distance_m.len(), 101);
        for (d, delta) in c.distance_m.iter().zip(&c.delta_ms) {
            // b needs 100 ms per metre against 50, so it falls behind.
            assert!((delta - d * 50.0).abs() < 1e-6, "{d}: {delta}");
        }
        assert!((c.final_delta_ms() - 50_000.0).abs() < 1e-6);
        assert!((c.delta_at(123.0).unwrap() - 6_150.0).abs() < 1e-6);
        assert_eq!(c.delta_at(1001.0), None);
        let back = compare(&whole(&b), &whole(&a), 10.0);
        assert!((back.final_delta_ms() + 50_000.0).abs() < 1e-6);
    }

    #[test]
    fn different_lengths_compare_over_the_overlap_only() {
        let (a, b) = (
            constant_speed(20.0, 1000.0, 0.0),
            constant_speed(20.0, 640.0, 0.0),
        );
        let c = compare(&whole(&a), &whole(&b), 50.0);
        assert!((c.overlap_m - 640.0).abs() < 1e-9);
        assert!((c.distance_m.last().unwrap() - 640.0).abs() < 1e-9);
        assert!((c.reference_length_m - 1000.0).abs() < 1e-9);
        assert!(c.delta_ms.iter().all(|d| d.abs() < 1e-6));
    }

    #[test]
    fn a_standstill_shows_as_a_step_after_the_place_it_happened() {
        let mut samples: Vec<(f64, f64)> = (0..=50)
            .map(|i| (f64::from(i) * 100.0, f64::from(i)))
            .collect();
        samples.extend((1..=30).map(|i| (5_000.0 + f64::from(i) * 100.0, 50.0)));
        samples.extend((1..=50).map(|i| (8_000.0 + f64::from(i) * 100.0, 50.0 + f64::from(i))));
        let (a, b) = (constant_speed(10.0, 100.0, 0.0), from_distance(&samples));
        let c = compare(&whole(&a), &whole(&b), 1.0);
        assert!(c.delta_at(50.0).unwrap().abs() < 1e-6);
        assert!((c.delta_at(51.0).unwrap() - 3_000.0).abs() < 1e-6);
        assert!((c.final_delta_ms() - 3_000.0).abs() < 1e-6);
    }

    #[test]
    fn a_slow_updating_counter_is_not_read_as_many_stops() {
        // 10 m/s, with the counter refreshed every 50 ms of a 5 ms log.
        let samples: Vec<(f64, f64)> = (0..2000)
            .map(|i| (f64::from(i) * 5.0, f64::from(i / 10) * 0.5))
            .collect();
        let (a, b) = (constant_speed(10.0, 99.0, 0.0), from_distance(&samples));
        let c = compare(&whole(&a), &whole(&b), 0.3);
        assert!(c.delta_ms.iter().all(|d| d.abs() < 1e-6));
    }

    #[test]
    fn backwards_distance_costs_time_and_a_counter_reset_carries_on() {
        // Put back 100 m at t=30 s, then re-driven.
        let mut samples: Vec<(f64, f64)> = (0..=30)
            .map(|i| (f64::from(i) * 1000.0, f64::from(i) * 10.0))
            .collect();
        samples.extend((1..=30).map(|i| {
            (
                30_000.0 + f64::from(i) * 1000.0,
                200.0 + f64::from(i) * 10.0,
            )
        }));
        let s = from_distance(&samples);
        let run = whole(&s);
        assert!((run.length_m() - 500.0).abs() < 1e-9);
        assert!((run.time_at_distance(310.0).unwrap() - 41_000.0).abs() < 1e-6);

        let laps: Vec<(f64, f64)> = (0..=60)
            .map(|i| (f64::from(i) * 1000.0, f64::from(i % 30) * 10.0))
            .collect();
        let s = from_distance(&laps);
        assert!((whole(&s).length_m() - 580.0).abs() < 1e-9);
    }

    #[test]
    fn sectors_and_theoretical_best() {
        // a is quick then slow, b slow then quick, over 200 m.
        let a = from_distance(&[(0.0, 0.0), (5_000.0, 100.0), (15_000.0, 200.0)]);
        let b = from_distance(&[(0.0, 0.0), (8_000.0, 100.0), (14_000.0, 200.0)]);
        let runs = [whole(&a), whole(&b)];
        let s = compare_sectors(&runs, &Sectors::Equal(2)).unwrap();
        assert_eq!(s.boundaries_m, vec![0.0, 100.0, 200.0]);
        assert_eq!(s.runs[0].times_ms, vec![5_000.0, 10_000.0]);
        assert_eq!(s.runs[1].times_ms, vec![8_000.0, 6_000.0]);
        assert_eq!(s.best, vec![(0, 5_000.0), (1, 6_000.0)]);
        assert_eq!(s.theoretical_best_ms, 11_000.0);
        assert_eq!(s.delta_ms(1, 0), Some(3_000.0));
        assert_eq!(s.delta_ms(1, 1), Some(-4_000.0));
        assert_eq!(s.delta_ms(2, 0), None);

        let at = Sectors::At(vec![150.0, 50.0, 50.0, -3.0, 900.0, f64::NAN]);
        let s = compare_sectors(&runs, &at).unwrap();
        assert_eq!(s.boundaries_m, vec![0.0, 50.0, 150.0, 200.0]);
        assert!((s.runs[0].total_ms - 15_000.0).abs() < 1e-9);
    }

    #[test]
    fn scaling_removes_odometer_drift() {
        let (a, b) = (
            constant_speed(20.0, 1000.0, 0.0),
            constant_speed(20.2, 1010.0, 0.0),
        );
        let (ra, rb) = (whole(&a), whole(&b));
        let length = ra.length_m();
        let c = compare(&ra, &rb.scaled_to(length), 10.0);
        assert!(c.delta_ms.iter().all(|d| d.abs() < 1e-6));
        assert_eq!(
            c.reference_basis,
            DistanceBasis {
                derived: false,
                scale: 1.0
            }
        );
        assert!((c.other_basis.scale - 1000.0 / 1010.0).abs() < 1e-12);
    }

    #[test]
    fn resampled_pairs_line_up_on_the_road_not_in_time() {
        let mut a = constant_speed(20.0, 100.0, 0.0);
        let mut b = constant_speed(10.0, 100.0, 0.0);
        for s in [&mut a, &mut b] {
            let d = s.channels["Distance"].clone();
            s.channels.insert(
                "copy".into(),
                Channel {
                    name: "copy".into(),
                    ..d
                },
            );
        }
        let c = compare(&whole(&a), &whole(&b), 10.0);
        let p = c.resample_pair(&a.channels["copy"], &b.channels["copy"]);
        for (x, y) in p.reference.iter().zip(&p.other) {
            assert!((x.unwrap() - y.unwrap()).abs() < 1e-6);
        }
    }

    #[test]
    fn degenerate_input_is_an_error_not_a_panic() {
        let none = session(vec![]);
        assert!(matches!(
            Run::new(&none, (0.0, 1.0)),
            Err(CompareError::NoDistance { .. })
        ));
        for samples in [
            &[][..],
            &[(0.0, 5.0)],
            &[(0.0, 5.0), (1.0, 5.0)],
            &[(0.0, f64::NAN), (1.0, f64::NAN)],
        ] {
            let s = from_distance(samples);
            assert!(Run::new(&s, (0.0, 1.0)).is_err());
        }
        let ok = constant_speed(20.0, 100.0, 0.0);
        assert!(Run::new(&ok, (50.0, 10.0)).is_err());
        assert!(Run::new(&ok, (f64::NAN, f64::NAN)).is_err());
        assert_eq!(
            compare_sectors(&[], &Sectors::Equal(3)),
            Err(CompareError::NoRuns)
        );
        assert_eq!(
            compare_sectors(&[whole(&ok)], &Sectors::Equal(0)),
            Err(CompareError::NoSectors)
        );
        let c = compare(&whole(&ok), &whole(&ok), f64::NAN);
        assert!((c.distance_m.last().unwrap() - 100.0).abs() < 1e-9);
    }
}
