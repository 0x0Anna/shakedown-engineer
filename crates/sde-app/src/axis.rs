//! Tick positions and number formats for the graphs' axes.

/// A mark on an axis: where it is, 0..1 along the axis, and its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Tick {
    pub at: f64,
    pub label: String,
}

/// How many steps to aim for. A step is rounded up, so there are never more.
const VALUE_STEPS: f64 = 4.0;
const POSITION_STEPS: f64 = 6.0;

/// The smallest of 1, 2 or 5 times a power of ten that is at least `raw`.
fn round_step(raw: f64) -> f64 {
    let power = 10f64.powf(raw.log10().floor());
    // Rounding error must not push an exact 2 up to 5.
    let share = raw / power - 1e-9;
    let factor = [1.0, 2.0, 5.0].into_iter().find(|f| share <= *f);
    factor.unwrap_or(10.0) * power
}

/// Decimals needed to tell multiples of `step` apart.
fn decimals_for(step: f64) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let decimals = (-(step.log10() + 1e-9).floor()).clamp(0.0, 9.0) as usize;
    decimals
}

/// The multiples of `step` from `from` to `to`.
fn multiples(from: f64, to: f64, step: f64) -> impl Iterator<Item = f64> {
    let slack = step * 1e-9;
    let first = ((from - slack) / step).ceil();
    (0..100)
        .map(move |i| (first + f64::from(i)) * step)
        .take_while(move |v| *v <= to + slack)
}

fn usable(from: f64, span: f64) -> bool {
    from.is_finite() && span.is_finite() && span > f64::EPSILON
}

/// `value` with `decimals`, and never as "-0".
#[must_use]
pub fn number(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.chars().all(|c| matches!(c, '0' | '.')) => rest.to_string(),
        _ => text,
    }
}

/// Decimals for reading out a channel: three significant digits or so at its
/// largest value, so that the text keeps its width while the cursor moves.
#[must_use]
pub fn readout_decimals(values: &[f64]) -> usize {
    let finite = || values.iter().filter(|v| v.is_finite());
    if finite().all(|v| v.fract() == 0.0) {
        return 0;
    }
    match finite().fold(0.0_f64, |most, v| most.max(v.abs())) {
        most if most >= 1000.0 => 0,
        most if most >= 100.0 => 1,
        most if most >= 10.0 => 2,
        _ => 3,
    }
}

/// Round values between `min` and `max`, with `at` counted from the top.
/// `whole` is for a channel of whole numbers, such as the gear.
#[must_use]
pub fn value_ticks(min: f64, max: f64, whole: bool) -> Vec<Tick> {
    let span = max - min;
    if !usable(min, span) {
        return Vec::new();
    }
    let mut step = round_step(span / VALUE_STEPS);
    if whole {
        step = step.max(1.0);
    }
    let decimals = decimals_for(step);
    multiples(min, max, step)
        .map(|v| Tick {
            at: (max - v) / span,
            label: number(v, decimals),
        })
        .collect()
}

/// Round times on an axis that starts `start_ms` into the run or lap.
#[must_use]
pub fn time_ticks(start_ms: f64, span_ms: f64) -> Vec<Tick> {
    const LONG_STEPS: [f64; 10] = [
        10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0,
    ];
    if !usable(start_ms, span_ms) {
        return Vec::new();
    }
    let (start, span) = (start_ms / 1000.0, span_ms / 1000.0);
    let raw = span / POSITION_STEPS;
    let step = if raw <= 5.0 {
        round_step(raw)
    } else {
        let long = LONG_STEPS.into_iter().find(|s| *s >= raw);
        long.unwrap_or_else(|| (raw / 3600.0).ceil() * 3600.0)
    };
    let decimals = decimals_for(step);
    multiples(start, start + span, step)
        .map(|t| Tick {
            at: (t - start) / span,
            label: clock(t, decimals),
        })
        .collect()
}

/// Seconds as `"1:05"`, or `"1:05.2"` with a decimal.
fn clock(seconds: f64, decimals: usize) -> String {
    let scale = 10f64.powi(i32::try_from(decimals).unwrap_or(0));
    let seconds = (seconds.max(0.0) * scale).round() / scale;
    let minutes = (seconds / 60.0).floor();
    let rest = seconds - minutes * 60.0;
    let width = if decimals == 0 { 2 } else { decimals + 3 };
    format!("{minutes:.0}:{rest:0width$.decimals$}")
}

/// Round distances on an axis that starts `start` into the run or lap, in
/// the channel's own `units`. Long distances in metres are shown in km.
#[must_use]
pub fn distance_ticks(start: f64, span: f64, units: &str) -> Vec<Tick> {
    if !usable(start, span) {
        return Vec::new();
    }
    let step = round_step(span / POSITION_STEPS);
    let (scale, units) = if units == "m" && step >= 100.0 {
        (1000.0, "km")
    } else {
        (1.0, units)
    };
    let decimals = decimals_for(step / scale);
    multiples(start, start + span, step)
        .map(|d| Tick {
            at: (d - start) / span,
            label: format!("{} {units}", number(d / scale, decimals))
                .trim_end()
                .to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(ticks: &[Tick]) -> Vec<&str> {
        ticks.iter().map(|t| t.label.as_str()).collect()
    }

    #[test]
    fn values_are_round_and_placed_from_the_top() {
        let ticks = value_ticks(-10.0, 190.0, false);
        assert_eq!(labels(&ticks), ["0", "50", "100", "150"]);
        assert!((ticks[0].at - 0.95).abs() < 1e-9);
        assert!((ticks[3].at - 0.2).abs() < 1e-9);
        // Pedals, with the graphs' margin around 0 to 1.
        let pedal = value_ticks(-0.05, 1.05, false);
        assert_eq!(labels(&pedal), ["0.0", "0.5", "1.0"]);
        assert_eq!(
            labels(&value_ticks(-0.02, 0.02, false)),
            ["-0.02", "-0.01", "0.00", "0.01", "0.02"]
        );
    }

    #[test]
    fn gears_have_no_halves() {
        assert_eq!(labels(&value_ticks(2.95, 4.05, true)), ["3", "4"]);
        assert_eq!(
            labels(&value_ticks(-0.35, 7.35, true)),
            ["0", "2", "4", "6"]
        );
    }

    #[test]
    fn there_are_never_too_many_ticks_and_nearly_always_some() {
        for i in 1..2000 {
            let span = f64::from(i) * 0.37;
            let n = value_ticks(-0.3 * span, 0.7 * span, false).len();
            assert!((1..=5).contains(&n), "{span}: {n} values");
            let n = time_ticks(0.0, span * 1000.0).len();
            assert!((2..=7).contains(&n), "{span}: {n} times");
            let n = distance_ticks(0.0, span * 10.0, "m").len();
            assert!((2..=7).contains(&n), "{span}: {n} distances");
        }
    }

    #[test]
    fn an_empty_or_broken_axis_has_no_ticks() {
        assert!(value_ticks(5.0, 5.0, false).is_empty());
        assert!(value_ticks(f64::NAN, 5.0, false).is_empty());
        assert!(time_ticks(0.0, f64::EPSILON).is_empty());
        assert!(distance_ticks(0.0, f64::INFINITY, "m").is_empty());
    }

    #[test]
    fn times_count_from_the_start_of_the_run_also_when_zoomed() {
        assert_eq!(
            labels(&time_ticks(0.0, 530_000.0)),
            ["0:00", "2:00", "4:00", "6:00", "8:00"]
        );
        let zoomed = time_ticks(59_500.0, 2_000.0);
        assert_eq!(
            labels(&zoomed),
            ["0:59.5", "1:00.0", "1:00.5", "1:01.0", "1:01.5"]
        );
        assert!((zoomed[1].at - 0.25).abs() < 1e-9);
    }

    #[test]
    fn distances_are_in_km_when_long() {
        assert_eq!(
            labels(&distance_ticks(0.0, 9400.0, "m")),
            ["0 km", "2 km", "4 km", "6 km", "8 km"]
        );
        assert_eq!(
            labels(&distance_ticks(1210.0, 200.0, "m")),
            ["1250 m", "1300 m", "1350 m", "1400 m"]
        );
        assert_eq!(
            labels(&distance_ticks(0.0, 4.0, "")),
            ["0", "1", "2", "3", "4"]
        );
    }

    #[test]
    fn numbers_keep_a_steady_precision_and_no_negative_zero() {
        assert_eq!(number(-0.0004, 3), "0.000");
        assert_eq!(number(-0.0006, 3), "-0.001");
        assert_eq!(readout_decimals(&[1.0, 6.0]), 0);
        assert_eq!(readout_decimals(&[0.5, 1.0]), 3);
        assert_eq!(readout_decimals(&[0.5, -181.2]), 1);
        assert_eq!(readout_decimals(&[850.5, 8537.0]), 0);
        assert_eq!(readout_decimals(&[]), 0);
    }
}
