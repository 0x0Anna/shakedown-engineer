//! Every threshold the analyses use. The defaults are starting points for a
//! rally car on a loose surface, not measured values for any one car.

use crate::{ChannelOverrides, PerCorner};

/// Settings for all analyses.
#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisConfig {
    /// Channel names to try before the built-in ones.
    pub channels: ChannelOverrides,
    /// A longer interval between samples is a hole in the recording. Channels
    /// logged at a steady lower rate get five times their median interval.
    /// Analyses of short events refuse data whose median interval is longer.
    pub max_gap_ms: f64,
    /// Below this the car counts as standing still, and the time is left out
    /// of shares and averages.
    pub min_speed_kmh: f64,
    pub dampers: DamperConfig,
    pub interventions: InterventionConfig,
    pub geometry: GeometryConfig,
    pub brakes: BrakeConfig,
    pub tyres: TyreConfig,
    pub airtime: AirtimeConfig,
    pub driver: DriverConfig,
    pub findings: FindingThresholds,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            channels: ChannelOverrides::new(),
            max_gap_ms: 100.0,
            min_speed_kmh: 5.0,
            dampers: DamperConfig::default(),
            interventions: InterventionConfig::default(),
            geometry: GeometryConfig::default(),
            brakes: BrakeConfig::default(),
            tyres: TyreConfig::default(),
            airtime: AirtimeConfig::default(),
            driver: DriverConfig::default(),
            findings: FindingThresholds::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DamperConfig {
    /// Half width of the line fit that turns travel into velocity. Wider is
    /// smoother but flattens fast motion. Clamped to 1..100 ms.
    pub half_window_ms: f64,
    /// Histogram bin width in mm/s.
    pub bin_width_mm_s: f64,
    /// Histogram reach either side of zero in mm/s. Faster movement is
    /// counted in the outermost bins.
    pub histogram_max_mm_s: f64,
    /// Boundary between low and high speed in mm/s. This is wheel velocity;
    /// a damper data sheet's knee has to be divided by the motion ratio.
    pub high_speed_mm_s: f64,
    /// Slower than this, in mm/s, is neither bump nor rebound.
    pub static_band_mm_s: f64,
    /// Full-bump travel per corner in mm, if known.
    pub bump_limit_mm: Option<PerCorner<f64>>,
    /// Full-droop travel per corner in mm, if known.
    pub droop_limit_mm: Option<PerCorner<f64>>,
    /// Closer to a limit than this, in mm, counts as near it.
    pub limit_margin_mm: f64,
}

impl Default for DamperConfig {
    fn default() -> Self {
        Self {
            half_window_ms: 10.0,
            bin_width_mm_s: 25.0,
            histogram_max_mm_s: 500.0,
            high_speed_mm_s: 100.0,
            static_band_mm_s: 5.0,
            bump_limit_mm: None,
            droop_limit_mm: None,
            limit_margin_mm: 5.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InterventionConfig {
    /// Activity pulses at most this far apart are one intervention.
    pub merge_gap_ms: f64,
    /// Shorter flag events are dropped.
    pub min_duration_ms: f64,
    /// Slip ratio at or below which a wheel counts as locking. -1 is fully
    /// locked; loose surfaces need more slip than tarmac for peak grip.
    pub lockup_slip: f64,
    /// Slip ratio at or above which a wheel counts as spinning.
    pub wheelspin_slip: f64,
    /// Shorter slip events are dropped.
    pub slip_min_duration_ms: f64,
    /// Slip ratio is meaningless near standstill.
    pub slip_min_speed_kmh: f64,
    /// A wheel carrying less than this, in N, is in the air: its slip does
    /// not count.
    pub min_wheel_load_n: f64,
}

impl Default for InterventionConfig {
    fn default() -> Self {
        Self {
            merge_gap_ms: 100.0,
            min_duration_ms: 0.0,
            lockup_slip: -0.5,
            wheelspin_slip: 0.5,
            slip_min_duration_ms: 50.0,
            slip_min_speed_kmh: 15.0,
            min_wheel_load_n: 200.0,
        }
    }
}

/// Which travel counts as level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BaselineMode {
    /// The median while standing still before the first drive-off, or failing
    /// that the median over the range.
    Auto,
    /// Known static travel per corner in mm.
    Fixed(PerCorner<f64>),
}

/// Generic hatchback dimensions; set the car's own for real angles.
#[derive(Debug, Clone, PartialEq)]
pub struct GeometryConfig {
    pub front_track_mm: f64,
    pub rear_track_mm: f64,
    pub wheelbase_mm: f64,
    pub baseline: BaselineMode,
}

impl Default for GeometryConfig {
    fn default() -> Self {
        Self {
            front_track_mm: 1550.0,
            rear_track_mm: 1550.0,
            wheelbase_mm: 2550.0,
            baseline: BaselineMode::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrakeConfig {
    /// Pedal position (0..1) from which the car counts as braking.
    pub pedal_threshold: f64,
    /// Pedal releases shorter than this do not split a braking zone.
    pub merge_gap_ms: f64,
    /// Shorter braking zones are dropped from the list.
    pub min_zone_ms: f64,
    /// Number of equal pedal bins for the deceleration curve.
    pub pedal_bins: usize,
    /// Half width of the line fit used to get deceleration from speed when no
    /// longitudinal g is logged.
    pub speed_half_window_ms: f64,
}

impl Default for BrakeConfig {
    fn default() -> Self {
        Self {
            pedal_threshold: 0.05,
            merge_gap_ms: 150.0,
            min_zone_ms: 200.0,
            pedal_bins: 5,
            speed_half_window_ms: 100.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TyreConfig {
    /// Lateral g from which the car counts as cornering.
    pub cornering_g: f64,
    /// Slower corners are ignored: slip angle is noise at walking pace.
    pub cornering_min_speed_kmh: f64,
    /// Axle slip-angle difference in degrees that still counts as neutral.
    pub neutral_band_deg: f64,
    /// Share of the car's own peak g that counts as near the limit.
    pub near_limit_share: f64,
    /// Core temperatures that stay this close to the air temperature, in C,
    /// are flagged as probably not simulated.
    pub ambient_margin_c: f64,
}

impl Default for TyreConfig {
    fn default() -> Self {
        Self {
            cornering_g: 0.3,
            cornering_min_speed_kmh: 30.0,
            neutral_band_deg: 2.0,
            near_limit_share: 0.8,
            ambient_margin_c: 15.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AirtimeConfig {
    /// A wheel carrying less than this, in N, is off the ground.
    pub max_wheel_load_n: f64,
    /// A parked or overturned car is not jumping.
    pub min_speed_kmh: f64,
    pub min_duration_ms: f64,
    /// Brief touches shorter than this do not split a jump.
    pub merge_gap_ms: f64,
    /// How long after touchdown to look for the peak load.
    pub landing_window_ms: f64,
}

impl Default for AirtimeConfig {
    fn default() -> Self {
        Self {
            max_wheel_load_n: 200.0,
            min_speed_kmh: 20.0,
            min_duration_ms: 80.0,
            merge_gap_ms: 30.0,
            landing_window_ms: 300.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DriverConfig {
    /// Throttle from which it counts as fully open.
    pub full_throttle: f64,
    /// Pedal position from which throttle or brake counts as applied.
    pub pedal_threshold: f64,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            full_throttle: 0.95,
            pedal_threshold: 0.05,
        }
    }
}

/// When a measurement becomes an observation in the report.
#[derive(Debug, Clone, PartialEq)]
pub struct FindingThresholds {
    /// No observation about a situation seen for less time than this.
    pub min_evidence_s: f64,
    /// Share of driving time near the bump limit, in %.
    pub near_bump_pct: f64,
    /// Share of driving time near the droop limit, in %.
    pub near_droop_pct: f64,
    /// Bump/rebound time asymmetry, -1..1, either sign.
    pub damper_asymmetry: f64,
    /// ABS share of braking time, in %.
    pub abs_pct: f64,
    /// TC share of throttle time, in %.
    pub tc_pct: f64,
    /// Lockup share of braking time summed over an axle's wheels, in %.
    pub lockup_pct: f64,
    /// Front share of lockup time beyond which one axle clearly locks first;
    /// the rear uses the mirrored value.
    pub lockup_axle_share: f64,
    /// Wheelspin share of throttle time at any wheel, in %.
    pub wheelspin_pct: f64,
    /// Mean front-minus-rear slip angle in degrees, either sign.
    pub balance_deg: f64,
    /// Peak brake temperature in C.
    pub brake_temp_max_c: f64,
    /// Left/right difference in mean brake temperature in C.
    pub brake_temp_side_c: f64,
    /// Left/right difference in mean tyre pressure in psi.
    pub pressure_side_psi: f64,
    /// Pressure rise over the range in psi.
    pub pressure_rise_psi: f64,
    /// Landing load as a multiple of the mean total load.
    pub landing_load_ratio: f64,
    /// Coasting share of driving time, in %.
    pub coasting_pct: f64,
    /// Share of driving time with both pedals applied, in %.
    pub overlap_pct: f64,
}

impl Default for FindingThresholds {
    fn default() -> Self {
        Self {
            min_evidence_s: 3.0,
            near_bump_pct: 2.0,
            near_droop_pct: 5.0,
            damper_asymmetry: 0.15,
            abs_pct: 30.0,
            tc_pct: 30.0,
            lockup_pct: 3.0,
            lockup_axle_share: 0.7,
            wheelspin_pct: 10.0,
            balance_deg: 2.0,
            brake_temp_max_c: 600.0,
            brake_temp_side_c: 60.0,
            pressure_side_psi: 1.5,
            pressure_rise_psi: 4.0,
            landing_load_ratio: 3.0,
            coasting_pct: 15.0,
            overlap_pct: 15.0,
        }
    }
}
