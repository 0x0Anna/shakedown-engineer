//! Finding the driven stage inside a recording.
//!
//! An AC Rally recording runs from when the recorder starts to when it is
//! stopped, so it opens with a long wait at the start line (about 110 s in
//! the reference capture) and closes with the car parked. The game exports no
//! start or finish signal in the physics page, so the window is inferred from
//! speed alone:
//!
//! 1. The car is *moving* above 5 km/h. Pauses under 2 s do not end a spell
//!    of movement.
//! 2. A spell counts as driving once it reaches 20 km/h and covers 50 m.
//!    Shorter ones (creep on the start line, a jump start that is caught,
//!    manoeuvring after the finish) are ignored at either end.
//! 3. The run goes from the last standstill sample (at most 1 km/h) before the
//!    first driving spell to the first one after the last. Stops in between
//!    (a spin, a ditch, a "recover vehicle") stay inside it and are listed.
//! 4. A stop of 120 s or more, or a teleport back to within 50 m of where the
//!    run started (a stage restart), begins a new run.
//!
//! Consequences worth knowing: the end is where the car *stopped*, not the
//! finish line, so it includes the run-off to the stop control. Driving on
//! after the finish within 120 s is included. A puncture repaired for longer
//! than 120 s splits the run. Nothing is discarded from the session: the full
//! recording is still in [`Session::laps`] and [`Session::full_range`].

use crate::distance::cumulative_distance;
use crate::position::is_plausible_move;
use crate::sampling::speed_to_mps_factor;
use crate::Session;

const KMH: f64 = 1.0 / 3.6;
const MOVING_MPS: f64 = 5.0 * KMH;
const STANDSTILL_MPS: f64 = 1.0 * KMH;
const DRIVING_MPS: f64 = 20.0 * KMH;
const DRIVING_MIN_M: f64 = 50.0;
const MERGE_PAUSE_MS: f64 = 2_000.0;
const NEW_RUN_STOP_MS: f64 = 120_000.0;
const RESTART_RADIUS_M: f64 = 50.0;

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    /// The car came to a stop.
    Stopped,
    /// The recording ended with the car still moving, so the run may be
    /// incomplete.
    RecordingEnded,
}

/// One driven run within a recording. Times are channel timecodes in
/// milliseconds.
#[derive(Debug, Clone, PartialEq)]
pub struct StageWindow {
    pub start_ms: f64,
    pub end_ms: f64,
    /// Distance driven, integrated from speed.
    pub distance_m: f64,
    pub end: RunEnd,
    /// `(start_ms, end_ms)` of each pause of 2 s or more within the run,
    /// during which speed stayed below 5 km/h.
    pub stops: Vec<(f64, f64)>,
}

impl StageWindow {
    #[must_use]
    pub fn range(&self) -> (f64, f64) {
        (self.start_ms, self.end_ms)
    }

    #[must_use]
    pub fn duration_ms(&self) -> f64 {
        self.end_ms - self.start_ms
    }

    /// Total time spent in [`StageWindow::stops`].
    #[must_use]
    pub fn stopped_ms(&self) -> f64 {
        self.stops.iter().map(|(a, b)| b - a).sum()
    }
}

/// A spell of movement, as inclusive sample indices.
#[derive(Clone, Copy)]
struct Spell {
    first: usize,
    last: usize,
}

/// A teleport: when the car landed, and where on the ground plane.
struct Landing {
    time: f64,
    x: f64,
    z: f64,
}

impl Session {
    /// Every driven run in the recording, in time order (see the
    /// [module documentation](crate::stage) for the rules). Empty when there
    /// is no speed channel with a known unit, or the car never really drives.
    #[must_use]
    pub fn stage_runs(&self) -> Vec<StageWindow> {
        let Some(speed) = self.speed_channel() else {
            return Vec::new();
        };
        let Some(factor) = speed_to_mps_factor(speed) else {
            return Vec::new();
        };
        let (t, v): (Vec<f64>, Vec<f64>) = speed
            .clean_samples()
            .into_iter()
            .map(|(t, v)| (t, v.abs() * factor))
            .unzip();
        let odometer = cumulative_distance(&t, &v);
        let spells = moving_spells(&t, &v);
        let driving: Vec<usize> = (0..spells.len())
            .filter(|&i| is_driving(spells[i], &v, &odometer))
            .collect();
        let Some(&first) = driving.first() else {
            return Vec::new();
        };

        // Group driving spells into runs of (first, last) spell index.
        let world = self.world_track();
        let landings = self.landings(world.as_ref());
        let position_at = |time: f64| {
            let w = world.as_ref()?;
            let i = w.timecodes.partition_point(|&x| x <= time);
            let i = i.saturating_sub(1);
            Some((w.x[i], w.z[i]))
        };
        let run_start = |spell: usize| t[standstill_before(&spells, spell, &v)];
        let mut groups = vec![(first, first)];
        let mut origin = position_at(run_start(first));
        for &next in &driving[1..] {
            let Some(group) = groups.last_mut() else {
                break;
            };
            let (from, to) = (t[spells[group.1].first], t[spells[next].first]);
            let stopped_for = to - t[spells[group.1].last];
            let begin = landings.partition_point(|l| l.time <= from);
            let restarted = origin.is_some_and(|(ox, oz)| {
                landings[begin..]
                    .iter()
                    .take_while(|l| l.time <= to)
                    .any(|l| (l.x - ox).hypot(l.z - oz) <= RESTART_RADIUS_M)
            });
            // Long stops are judged between neighbouring spells of any kind,
            // so slow movement in between does not count as standing still.
            let long_stop = stopped_for >= NEW_RUN_STOP_MS
                && (group.1..next)
                    .any(|i| t[spells[i + 1].first] - t[spells[i].last] >= NEW_RUN_STOP_MS);
            if restarted || long_stop {
                groups.push((next, next));
                origin = position_at(run_start(next));
            } else {
                group.1 = next;
            }
        }

        groups
            .into_iter()
            .map(|(a, b)| {
                let start = standstill_before(&spells, a, &v);
                let end = standstill_after(&spells, b, &v);
                StageWindow {
                    start_ms: t[start],
                    end_ms: t[end],
                    distance_m: odometer[end] - odometer[start],
                    end: if v[end] > MOVING_MPS {
                        RunEnd::RecordingEnded
                    } else {
                        RunEnd::Stopped
                    },
                    stops: (a..b)
                        .map(|i| (t[spells[i].last], t[spells[i + 1].first]))
                        .collect(),
                }
            })
            .collect()
    }

    /// The driven stage: the longest of [`Session::stage_runs`] by distance.
    ///
    /// `None` for a session already split into several laps, and when no run
    /// is found. Works for any single-lap session with a speed channel, not
    /// only AC Rally.
    #[must_use]
    pub fn stage_window(&self) -> Option<StageWindow> {
        if self.laps.len() > 1 {
            return None;
        }
        self.stage_runs()
            .into_iter()
            .max_by(|a, b| a.distance_m.total_cmp(&b.distance_m))
    }

    /// The range to show or compare by default: the driven stage if one is
    /// detected, otherwise the full recording.
    #[must_use]
    pub fn default_range(&self) -> (f64, f64) {
        self.stage_window()
            .map_or_else(|| self.full_range(), |w| w.range())
    }

    /// Where the car lands after each teleport, in time order.
    fn landings(&self, world: Option<&crate::WorldTrack>) -> Vec<Landing> {
        let Some(w) = world else {
            return Vec::new();
        };
        let speed = self
            .speed_channel()
            .and_then(|c| Some((c, speed_to_mps_factor(c)?)));
        let mut out = Vec::new();
        for i in 1..w.timecodes.len() {
            let moved = (w.x[i] - w.x[i - 1]).hypot(w.z[i] - w.z[i - 1]);
            let dt = w.timecodes[i] - w.timecodes[i - 1];
            // Cheap rejection before the speed lookups.
            if is_plausible_move(moved, dt, Some(0.0)) {
                continue;
            }
            let at = |time: f64| speed.and_then(|(c, f)| Some(c.value_at(time)?.abs() * f));
            let fastest = match (at(w.timecodes[i - 1]), at(w.timecodes[i])) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            if !is_plausible_move(moved, dt, fastest) {
                out.push(Landing {
                    time: w.timecodes[i],
                    x: w.x[i],
                    z: w.z[i],
                });
            }
        }
        out
    }
}

fn moving_spells(t: &[f64], v: &[f64]) -> Vec<Spell> {
    let mut spells: Vec<Spell> = Vec::new();
    for i in 0..v.len() {
        if v[i] <= MOVING_MPS {
            continue;
        }
        match spells.last_mut() {
            Some(s) if s.last + 1 == i || t[i] - t[s.last] < MERGE_PAUSE_MS => s.last = i,
            _ => spells.push(Spell { first: i, last: i }),
        }
    }
    spells
}

fn is_driving(s: Spell, v: &[f64], odometer: &[f64]) -> bool {
    let end = (s.last + 1).min(odometer.len() - 1);
    let distance = odometer[end] - odometer[s.first.saturating_sub(1)];
    let peak = v[s.first..=s.last].iter().copied().fold(0.0, f64::max);
    peak >= DRIVING_MPS && distance >= DRIVING_MIN_M
}

/// Last standstill sample before a spell, or the slowest sample back to the
/// previous spell if the car never fully stopped.
fn standstill_before(spells: &[Spell], spell: usize, v: &[f64]) -> usize {
    let first = spells[spell].first;
    let floor = if spell > 0 {
        spells[spell - 1].last + 1
    } else {
        0
    };
    let mut slowest = first;
    for i in (floor..first).rev() {
        if v[i] < v[slowest] {
            slowest = i;
        }
        if v[i] <= STANDSTILL_MPS {
            return i;
        }
    }
    slowest
}

/// Mirror of [`standstill_before`] for the end of a spell.
fn standstill_after(spells: &[Spell], spell: usize, v: &[f64]) -> usize {
    let last = spells[spell].last;
    let ceiling = spells.get(spell + 1).map_or(v.len(), |s| s.first);
    let mut slowest = last;
    for i in last + 1..ceiling {
        if v[i] < v[slowest] {
            slowest = i;
        }
        if v[i] <= STANDSTILL_MPS {
            return i;
        }
    }
    slowest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{channel, session};

    /// Speed profile from `(seconds, km/h)` steps, sampled at 10 Hz.
    fn profile(steps: &[(u32, f64)]) -> Session {
        let mut v = Vec::new();
        for &(secs, kmh) in steps {
            v.extend(std::iter::repeat_n(kmh, secs as usize * 10));
        }
        let t: Vec<f64> = (0..v.len()).map(|i| i as f64 * 100.0).collect();
        let mut s = session(vec![channel("speed_kmh", "km/h", &t, &v)]);
        s.key_channel_map.speed = Some("speed_kmh".into());
        s
    }

    #[test]
    fn trims_the_wait_and_the_parked_tail() {
        // The 0.1 km/h creep is what the real capture shows during the wait.
        let s = profile(&[(110, 0.1), (100, 90.0), (30, 0.0)]);
        let w = s.stage_window().unwrap();
        assert!((w.start_ms - 109_900.0).abs() < 1e-6);
        assert!((w.end_ms - 210_000.0).abs() < 1e-6);
        assert!((w.distance_m - 2_500.0).abs() < 5.0);
        assert_eq!(w.end, RunEnd::Stopped);
        assert!(w.stops.is_empty());
        // The full recording is still there.
        assert_eq!(s.full_range(), (0.0, 239_900.0));
    }

    #[test]
    fn a_false_start_is_not_the_start() {
        // 2 s at 30 km/h is 17 m: caught on the line, then a real start.
        let s = profile(&[(20, 0.0), (2, 30.0), (15, 0.0), (60, 80.0), (5, 0.0)]);
        let runs = s.stage_runs();
        assert_eq!(runs.len(), 1);
        assert!((runs[0].start_ms - 36_900.0).abs() < 1e-6);
    }

    #[test]
    fn a_mid_stage_stop_stays_inside_the_run() {
        let s = profile(&[(10, 0.0), (30, 80.0), (45, 0.0), (30, 80.0), (10, 0.0)]);
        let w = s.stage_window().unwrap();
        assert_eq!(s.stage_runs().len(), 1);
        assert_eq!(w.stops.len(), 1);
        assert!((w.stopped_ms() - 45_100.0).abs() < 1e-6);
        assert!((w.end_ms - 115_000.0).abs() < 1e-6);
    }

    #[test]
    fn a_very_long_stop_separates_runs_and_the_longest_wins() {
        let s = profile(&[(30, 80.0), (130, 0.0), (90, 80.0), (5, 0.0)]);
        assert_eq!(s.stage_runs().len(), 2);
        let w = s.stage_window().unwrap();
        assert!(w.start_ms > 150_000.0);
    }

    #[test]
    fn manoeuvring_after_the_finish_is_not_part_of_the_run() {
        let s = profile(&[(5, 0.0), (60, 100.0), (5, 0.0), (8, 12.0), (5, 0.0)]);
        let w = s.stage_window().unwrap();
        assert!((w.end_ms - 65_000.0).abs() < 1e-6);
    }

    #[test]
    fn a_recording_cut_short_is_flagged() {
        let w = profile(&[(5, 0.0), (60, 100.0)]).stage_window().unwrap();
        assert_eq!(w.end, RunEnd::RecordingEnded);
    }

    #[test]
    fn a_teleport_to_the_start_begins_a_new_run() {
        let mut s = profile(&[(5, 0.0), (30, 72.0), (10, 0.0), (60, 72.0), (5, 0.0)]);
        let t = s.channels["speed_kmh"].timecodes.clone();
        let place = |restart_to: f64| -> Vec<f64> {
            t.iter()
                .map(|&ms| match ms / 1000.0 {
                    a if a < 5.0 => 1000.0,
                    a if a < 35.0 => 1000.0 + (a - 5.0) * 20.0,
                    a if a < 40.0 => 1600.0,
                    a if a < 45.0 => restart_to,
                    a if a < 105.0 => restart_to + (a - 45.0) * 20.0,
                    _ => restart_to + 1200.0,
                })
                .collect()
        };
        for (landing, runs) in [(1000.0, 2), (1500.0, 1)] {
            for (axis, values) in [
                ("x", place(landing)),
                ("y", vec![0.0; t.len()]),
                ("z", vec![0.0; t.len()]),
            ] {
                let c = channel(&format!("tyre_contact_point_FL_{axis}"), "m", &t, &values);
                s.channels.insert(c.name.clone(), c);
            }
            assert_eq!(s.stage_runs().len(), runs, "landing at {landing}");
        }
    }

    #[test]
    fn no_run_in_empty_stationary_or_nan_sessions() {
        assert!(session(vec![]).stage_window().is_none());
        assert_eq!(session(vec![]).default_range(), (0.0, 0.0));
        let parked = profile(&[(60, 0.1)]);
        assert!(parked.stage_window().is_none());
        assert_eq!(parked.default_range(), (0.0, 59_900.0));
        assert!(profile(&[(60, f64::NAN)]).stage_window().is_none());
        assert!(profile(&[]).stage_window().is_none());
    }
}
