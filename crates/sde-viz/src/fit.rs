//! Least squares that ignores outliers and refuses weak evidence.

/// How many times the typical error a sample may be off and still count.
const OUTLIER: f64 = 3.0;
/// At least this share of the samples must agree with the fit.
const MIN_KEPT: f64 = 0.8;
/// The first unknown must explain at least this share of what the others
/// leave open.
const MIN_EXPLAINED: f64 = 0.9;

/// The `N` unknowns that best turn each row of `x` into its `y`.
///
/// `None` unless the first of them is well supported: its column must vary by
/// `min_spread` (standard deviation, and not just along with the others), and
/// explain nearly all of what the other columns leave. Errors below
/// `tolerance` are never outliers.
pub(crate) fn robust<const N: usize>(
    x: &[[f64; N]],
    y: &[f64],
    min_spread: f64,
    tolerance: f64,
) -> Option<[f64; N]> {
    const ROUNDS: usize = 6;
    let error = |unknowns: &[f64; N], row: &[f64; N], y: f64| {
        y - row.iter().zip(unknowns).map(|(a, b)| a * b).sum::<f64>()
    };
    let mut kept = vec![true; x.len().min(y.len())];
    for _ in 0..ROUNDS {
        let unknowns = Sums::of(x, y, &kept).solve()?;
        let sizes: Vec<f64> = x
            .iter()
            .zip(y)
            .map(|(row, &y)| error(&unknowns, row, y).abs())
            .collect();
        let mut sorted = sizes.clone();
        sorted.sort_by(f64::total_cmp);
        // 1.48 medians are one standard deviation of ordinary noise.
        let typical = 1.48 * sorted.get(sorted.len() / 2)?;
        let limit = (OUTLIER * typical).max(tolerance);
        kept = sizes.iter().map(|e| *e <= limit).collect();
    }
    let sums = Sums::of(x, y, &kept);
    let unknowns = sums.solve()?;
    let mut first = [0.0; N];
    first[0] = 1.0;
    // What is left of the first column once the others are taken out of it.
    let own = 1.0 / solve(sums.xx, first)?[0];
    let left: f64 = (0..kept.len())
        .filter(|&i| kept[i])
        .map(|i| error(&unknowns, &x[i], y[i]).powi(2))
        .sum();
    let explained = unknowns[0] * unknowns[0] * own;
    #[allow(clippy::cast_precision_loss)]
    let share = sums.count / kept.len() as f64;
    let good = share >= MIN_KEPT
        && (own / sums.count).sqrt() >= min_spread
        && explained >= MIN_EXPLAINED * (explained + left)
        && unknowns.iter().all(|v| v.is_finite());
    good.then_some(unknowns)
}

/// The normal equations.
struct Sums<const N: usize> {
    xx: [[f64; N]; N],
    xy: [f64; N],
    count: f64,
}

impl<const N: usize> Sums<N> {
    fn of(x: &[[f64; N]], y: &[f64], kept: &[bool]) -> Self {
        let mut sums = Self {
            xx: [[0.0; N]; N],
            xy: [0.0; N],
            count: 0.0,
        };
        for ((row, y), _) in x.iter().zip(y).zip(kept).filter(|(_, kept)| **kept) {
            for (i, a) in row.iter().enumerate() {
                for (sum, b) in sums.xx[i].iter_mut().zip(row) {
                    *sum += a * b;
                }
                sums.xy[i] += a * y;
            }
            sums.count += 1.0;
        }
        sums
    }

    fn solve(&self) -> Option<[f64; N]> {
        solve(self.xx, self.xy)
    }
}

/// Gaussian elimination with pivoting. `None` if the rows say too little.
fn solve<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    let largest = a.iter().flatten().fold(0.0, |m: f64, v| m.max(v.abs()));
    for step in 0..N {
        let pivot = (step..N).max_by(|&i, &j| a[i][step].abs().total_cmp(&a[j][step].abs()))?;
        let size = a[pivot][step].abs();
        if size.is_nan() || size <= 1e-12 * largest {
            return None;
        }
        a.swap(step, pivot);
        b.swap(step, pivot);
        let from = a[step];
        for row in step + 1..N {
            let share = a[row][step] / from[step];
            for (value, above) in a[row].iter_mut().zip(from) {
                *value -= share * above;
            }
            b[row] -= share * b[step];
        }
    }
    for step in (0..N).rev() {
        let known: f64 = (step + 1..N).map(|i| a[step][i] * b[i]).sum();
        b[step] = (b[step] - known) / a[step][step];
    }
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeatable noise in -1..1.
    fn noise(i: usize) -> f64 {
        (i as f64 * 12.9898).sin() * 43_758.545_3 % 1.0
    }

    #[test]
    fn a_line_is_found_despite_outliers_and_noise() {
        let x: Vec<[f64; 2]> = (0..500).map(|i| [(i as f64 / 9.0).sin(), 1.0]).collect();
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, x)| match i % 10 {
                0 => 25.0,
                _ => 1.4 * x[0] - 0.3 + 0.1 * noise(i),
            })
            .collect();
        let [factor, offset] = robust(&x, &y, 0.1, 1e-6).unwrap();
        assert!((factor - 1.4).abs() < 0.02, "{factor}");
        assert!((offset + 0.3).abs() < 0.02, "{offset}");
        // The same data, had it to vary more.
        assert_eq!(robust(&x, &y, 2.0, 1e-6), None);
    }

    #[test]
    fn weak_evidence_gives_nothing() {
        let x: Vec<[f64; 2]> = (0..500).map(|i| [(i as f64 / 9.0).sin(), 1.0]).collect();
        let unrelated: Vec<f64> = (0..500).map(noise).collect();
        assert_eq!(robust(&x, &unrelated, 0.1, 1e-6), None);
        let still = vec![[0.0, 1.0]; 500];
        assert_eq!(robust(&still, &unrelated, 0.0, 1e-6), None);
        assert_eq!(robust::<2>(&[], &[], 0.0, 1e-6), None);
        assert_eq!(robust(&[[f64::NAN, 1.0]; 9], &[1.0; 9], 0.0, 1e-6), None);
        // A column that only follows another says nothing of its own.
        let twins: Vec<[f64; 3]> = x.iter().map(|x| [x[0], 2.0 * x[0], 1.0]).collect();
        let y: Vec<f64> = x.iter().map(|x| x[0]).collect();
        assert_eq!(robust(&twins, &y, 0.1, 1e-6), None);
    }
}
