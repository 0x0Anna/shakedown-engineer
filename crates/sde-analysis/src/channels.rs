//! Which channel carries which quantity, and in which unit.
//!
//! Every analysis asks a [`Resolver`] for a [`Role`] and gets a [`Signal`]
//! back: finite samples, strictly increasing timecodes and a fixed unit per
//! role. Unit labels are only a hint. AC Rally exports made before
//! `acr_telemetry`'s unit-label fix call Kelvin `C`, metres `mm` and radians
//! `deg`, so the magnitude over the whole session (all four corners together)
//! has the last word. Every such correction is recorded in [`Signal::note`].

use std::collections::HashMap;
use std::fmt;

use sde_core::{Channel, Session};

use crate::AnalysisError;

/// One wheel position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Corner {
    FrontLeft,
    FrontRight,
    RearLeft,
    RearRight,
}

impl Corner {
    pub const ALL: [Self; 4] = [
        Self::FrontLeft,
        Self::FrontRight,
        Self::RearLeft,
        Self::RearRight,
    ];

    /// `"FL"`, `"FR"`, `"RL"` or `"RR"`.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::FrontLeft => "FL",
            Self::FrontRight => "FR",
            Self::RearLeft => "RL",
            Self::RearRight => "RR",
        }
    }

    #[must_use]
    pub const fn is_front(self) -> bool {
        matches!(self, Self::FrontLeft | Self::FrontRight)
    }
}

/// One value per wheel, in [`Corner::ALL`] order.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PerCorner<T>(pub [T; 4]);

impl<T> PerCorner<T> {
    pub fn from_fn(f: impl FnMut(Corner) -> T) -> Self {
        Self(Corner::ALL.map(f))
    }

    pub(crate) fn try_from_fn<E>(mut f: impl FnMut(Corner) -> Result<T, E>) -> Result<Self, E> {
        let [a, b, c, d] = Corner::ALL;
        Ok(Self([f(a)?, f(b)?, f(c)?, f(d)?]))
    }

    pub fn get(&self, corner: Corner) -> &T {
        &self.0[corner as usize]
    }

    pub fn iter(&self) -> impl Iterator<Item = (Corner, &T)> {
        Corner::ALL.into_iter().zip(&self.0)
    }
}

/// A quantity measured at each wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WheelQuantity {
    /// mm, positive in compression.
    SuspensionTravel,
    /// N.
    Load,
    /// Dimensionless: -1 is a locked wheel, positive is wheelspin.
    SlipRatio,
    /// Degrees.
    SlipAngle,
    /// Longitudinal tyre force in N, negative under braking.
    LongitudinalForce,
    /// psi.
    TyrePressure,
    /// Degrees Celsius.
    TyreCoreTemp,
    /// Degrees Celsius.
    BrakeTemp,
    /// Degrees, negative with the top of the wheel leaning inboard. No
    /// supported game logs it yet: AC Rally has the channel but leaves it
    /// zero, and RBR has none. The sign and reference (road or body) are to
    /// be checked when one does.
    Camber,
}

/// What a channel means, independent of what each simulator calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// km/h.
    Speed,
    /// rpm.
    Rpm,
    /// 0..1.
    Throttle,
    /// 0..1.
    Brake,
    /// Raw gear number; see [`crate::GearTime`] for the labels.
    Gear,
    /// Degrees, or -1..1 where the simulator only logs a normalised value.
    Steering,
    /// g. AC Rally and RBR: negative in a right turn.
    LateralG,
    /// g, negative under braking.
    LongitudinalG,
    /// g.
    VerticalG,
    /// Front share, 0..1.
    BrakeBias,
    /// 0/1 flag.
    AbsActive,
    /// 0/1 flag.
    TcActive,
    /// Degrees Celsius.
    AirTemp,
    Wheel(WheelQuantity, Corner),
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Speed => "speed",
            Self::Rpm => "engine speed",
            Self::Throttle => "throttle",
            Self::Brake => "brake",
            Self::Gear => "gear",
            Self::Steering => "steering",
            Self::LateralG => "lateral g",
            Self::LongitudinalG => "longitudinal g",
            Self::VerticalG => "vertical g",
            Self::BrakeBias => "brake bias",
            Self::AbsActive => "ABS activity",
            Self::TcActive => "TC activity",
            Self::AirTemp => "air temperature",
            Self::Wheel(quantity, corner) => {
                let name = match quantity {
                    WheelQuantity::SuspensionTravel => "suspension travel",
                    WheelQuantity::Load => "wheel load",
                    WheelQuantity::SlipRatio => "slip ratio",
                    WheelQuantity::SlipAngle => "slip angle",
                    WheelQuantity::LongitudinalForce => "longitudinal tyre force",
                    WheelQuantity::TyrePressure => "tyre pressure",
                    WheelQuantity::TyreCoreTemp => "tyre core temperature",
                    WheelQuantity::BrakeTemp => "brake temperature",
                    WheelQuantity::Camber => "camber",
                };
                return write!(f, "{name} {}", corner.label());
            }
        };
        f.write_str(name)
    }
}

/// Channel names to use for a role ahead of the built-in candidates, for
/// exports (custom MoTeC profiles above all) whose names are not known here.
pub type ChannelOverrides = HashMap<Role, String>;

/// Known channel names for `role`, best first.
///
/// Only names evidenced in this repository are listed: AC Rally's from the
/// real export fixture, RBR NGP's, iRacing's and shtep's from the parsers,
/// `sde-app` and `docs/FORMATS.md`.
#[must_use]
pub fn candidates(role: Role) -> Vec<String> {
    let fixed: &[&str] = match role {
        Role::Speed => &["speed_kmh", "Ground Speed", "Speed", "Speed_kmh", "speed"],
        Role::Rpm => &["rpm", "RPM", "Engine0_RPM", "engineRotation"],
        Role::Throttle => &[
            "gas",
            "Throttle",
            "THROTTLE",
            "Throttle_pct",
            "ThrottleRaw",
            "throttle",
        ],
        Role::Brake => &["brake", "Brake", "BRAKE", "Brake_pct", "BrakeRaw"],
        Role::Gear => &["gear", "Gear", "GEAR"],
        Role::Steering => &[
            "steer_angle",
            "SteeringWheelAngle",
            "STEERANGLE",
            "SteerAngle_deg",
            "steering",
        ],
        Role::LateralG => &[
            "g_force_x",
            "G Force Lat",
            "LatAccel",
            "GForceX",
            NGP_LATERAL,
        ],
        Role::LongitudinalG => &[
            "g_force_z",
            "G Force Long",
            "LongAccel",
            "GForceY",
            NGP_REARWARD,
        ],
        // AC Rally only: other formats' "Y" is longitudinal, not vertical.
        Role::VerticalG => &["g_force_y"],
        Role::BrakeBias => &["brake_bias"],
        Role::AbsActive => &["abs_in_action", "abs"],
        Role::TcActive => &["tc_in_action", "tc"],
        Role::AirTemp => &["air_temp"],
        Role::Wheel(quantity, corner) => return wheel_candidates(quantity, corner),
    };
    fixed.iter().map(ToString::to_string).collect()
}

/// NGP's acceleration in the car's axes, in m/s^2: positive to the left, as in
/// AC Rally, and positive to the rear.
const NGP_LATERAL: &str = "vecLinearAccelerationCar.x";
const NGP_REARWARD: &str = "vecLinearAccelerationCar.y";
/// Impacts read in the thousands for a moment in NGP's acceleration. Samples
/// beyond this many g are left out.
const NGP_MOST_G: f64 = 6.0;

/// NGP logs the length of the strut rather than its compression, so it gets
/// smaller as the wheel moves up.
const NGP_STRUT_LENGTH: &str = ".deflection";

fn wheel_candidates(quantity: WheelQuantity, corner: Corner) -> Vec<String> {
    let base = match quantity {
        WheelQuantity::SuspensionTravel => "suspension_travel",
        WheelQuantity::Load => "wheel_load",
        WheelQuantity::SlipRatio => "slip_ratio",
        WheelQuantity::SlipAngle => "slip_angle",
        WheelQuantity::LongitudinalForce => "fz",
        WheelQuantity::TyrePressure => "wheel_pressure",
        WheelQuantity::TyreCoreTemp => "tyre_core_temp",
        WheelQuantity::BrakeTemp => "brake_temp",
        WheelQuantity::Camber => "camber_rad",
    };
    let acr = corner.label();
    let mut names = vec![
        format!("{base}_{acr}"),
        format!("{base}_{}", acr.to_ascii_lowercase()),
    ];
    match quantity {
        WheelQuantity::SuspensionTravel => {
            let iracing = ["LF", "RF", "LR", "RR"][corner as usize];
            names.push(format!("{iracing}shockDefl"));
            let ngp = ["LF", "RF", "LB", "RB"][corner as usize];
            names.push(format!("{ngp}{NGP_STRUT_LENGTH}"));
        }
        WheelQuantity::BrakeTemp => {
            let ngp = ["LF", "RF", "LB", "RB"][corner as usize];
            names.push(format!("{ngp}.brakeDiskTemp"));
        }
        _ => {}
    }
    names
}

/// The unit a [`Signal`]'s values are in after normalisation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    KilometresPerHour,
    Rpm,
    /// 0..1.
    Fraction,
    /// Signed and dimensionless, such as slip ratio or -1..1 steering.
    Ratio,
    Degrees,
    G,
    Millimetres,
    Newtons,
    Psi,
    Celsius,
    /// Passed through as logged (gear numbers, flags).
    Raw,
}

impl Unit {
    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::KilometresPerHour => "km/h",
            Self::Rpm => "rpm",
            Self::Fraction | Self::Ratio | Self::Raw => "",
            Self::Degrees => "deg",
            Self::G => "g",
            Self::Millimetres => "mm",
            Self::Newtons => "N",
            Self::Psi => "psi",
            Self::Celsius => "C",
        }
    }
}

/// A role's samples in its canonical unit.
///
/// Non-finite samples and samples whose timecode does not advance are
/// dropped, so `timecodes` is strictly increasing and as long as `values`.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub role: Role,
    /// Name of the source channel.
    pub channel: String,
    pub unit: Unit,
    pub interpolate: bool,
    /// Milliseconds.
    pub timecodes: Vec<f64>,
    pub values: Vec<f64>,
    /// Set when the unit label was missing, or overruled by the magnitude.
    pub note: Option<String>,
}

/// Finds and normalises channels in one session.
#[derive(Debug, Clone, Copy)]
pub struct Resolver<'a> {
    session: &'a Session,
    overrides: &'a ChannelOverrides,
}

impl<'a> Resolver<'a> {
    #[must_use]
    pub const fn new(session: &'a Session, overrides: &'a ChannelOverrides) -> Self {
        Self { session, overrides }
    }

    /// The first candidate channel for `role` that holds real data.
    ///
    /// # Errors
    ///
    /// `MissingChannel` if no candidate exists, `NoData` if those that do are
    /// empty or all zero, `ImplausibleValues` if no unit fits.
    pub fn signal(&self, role: Role) -> Result<Signal, AnalysisError> {
        let channel = self.channel(role)?;
        let magnitude = match role {
            // One decision for all four corners, so a hot front disc and a
            // cool rear one can never end up in different units.
            Role::Wheel(quantity, _) => self.wheel_magnitude(quantity),
            _ => Magnitude::of(&channel.values),
        };
        Self::normalise(role, channel, magnitude)
    }

    /// The same quantity at all four wheels.
    ///
    /// # Errors
    ///
    /// As [`Self::signal`], for the first corner that fails.
    pub fn corners(&self, quantity: WheelQuantity) -> Result<PerCorner<Signal>, AnalysisError> {
        let magnitude = self.wheel_magnitude(quantity);
        PerCorner::try_from_fn(|corner| {
            let role = Role::Wheel(quantity, corner);
            Self::normalise(role, self.channel(role)?, magnitude)
        })
    }

    fn channel(&self, role: Role) -> Result<&'a Channel, AnalysisError> {
        let mut names = candidates(role);
        if let Some(name) = self.overrides.get(&role) {
            names.insert(0, name.clone());
        }
        let mut empty = None;
        for name in names {
            let Some(channel) = self.session.channels.get(&name) else {
                continue;
            };
            if channel.values.iter().any(|v| v.is_finite() && *v != 0.0) {
                return Ok(channel);
            }
            empty.get_or_insert(name);
        }
        Err(match empty {
            Some(channel) => AnalysisError::NoData { role, channel },
            None => AnalysisError::MissingChannel(role),
        })
    }

    fn wheel_magnitude(&self, quantity: WheelQuantity) -> Magnitude {
        Corner::ALL
            .into_iter()
            .filter_map(|c| self.channel(Role::Wheel(quantity, c)).ok())
            .map(|c| Magnitude::of(&c.values))
            .fold(Magnitude::NONE, Magnitude::merge)
    }

    fn normalise(
        role: Role,
        channel: &Channel,
        magnitude: Magnitude,
    ) -> Result<Signal, AnalysisError> {
        let ngp_force = [NGP_LATERAL, NGP_REARWARD].contains(&channel.name.as_str());
        // Not every export of it carries the label.
        let units = if ngp_force { "m/s^2" } else { &channel.units };
        let conversion =
            convert(role, units, magnitude).map_err(|detail| AnalysisError::ImplausibleValues {
                role,
                channel: channel.name.clone(),
                detail,
            })?;

        let reversed = channel.name.ends_with(NGP_STRUT_LENGTH) || channel.name == NGP_REARWARD;
        let scale = if reversed {
            -conversion.scale
        } else {
            conversion.scale
        };
        let most = if ngp_force { NGP_MOST_G } else { f64::INFINITY };
        let mut timecodes = Vec::with_capacity(channel.timecodes.len());
        let mut values = Vec::with_capacity(channel.timecodes.len());
        let mut last = f64::NEG_INFINITY;
        for (&t, &v) in channel.timecodes.iter().zip(&channel.values) {
            if t.is_finite() && t > last && v.is_finite() && (v * scale).abs() <= most {
                timecodes.push(t);
                values.push(v * scale + conversion.offset);
                last = t;
            }
        }
        if values.is_empty() {
            return Err(AnalysisError::NoData {
                role,
                channel: channel.name.clone(),
            });
        }
        Ok(Signal {
            role,
            channel: channel.name.clone(),
            unit: conversion.unit,
            interpolate: channel.interpolate,
            timecodes,
            values,
            note: conversion.note.map(|n| format!("{}: {n}", channel.name)),
        })
    }
}

/// Extent of a channel's finite, non-zero values.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Magnitude {
    min: f64,
    max: f64,
}

impl Magnitude {
    const NONE: Self = Self {
        min: f64::INFINITY,
        max: f64::NEG_INFINITY,
    };

    fn of(values: &[f64]) -> Self {
        values
            .iter()
            .filter(|v| v.is_finite() && **v != 0.0)
            .fold(Self::NONE, |m, &v| m.merge(Self { min: v, max: v }))
    }

    fn merge(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    fn peak(self) -> f64 {
        self.min.abs().max(self.max.abs())
    }
}

struct Conversion {
    unit: Unit,
    scale: f64,
    offset: f64,
    note: Option<String>,
}

const KELVIN_OFFSET: f64 = 273.15;
const STANDARD_GRAVITY: f64 = 9.806_65;
const PSI_PER_BAR: f64 = 14.503_77;

/// Decide the conversion for one role from its unit label and magnitude.
/// `Err` explains why no unit fits.
fn convert(role: Role, label: &str, m: Magnitude) -> Result<Conversion, String> {
    let label = label
        .trim()
        .trim_start_matches('\u{b0}')
        .to_ascii_lowercase();
    let label = label.as_str();
    let peak = m.peak();
    let to = |unit, scale| Conversion {
        unit,
        scale,
        offset: 0.0,
        note: None,
    };
    let noted = |unit, scale, read_as: &str| Conversion {
        unit,
        scale,
        offset: 0.0,
        note: Some(if label.is_empty() {
            format!("no unit label, read as {read_as}")
        } else {
            format!("labelled '{label}' but the values are {read_as}")
        }),
    };

    Ok(match role {
        Role::Speed => match label {
            "km/h" | "kph" | "kmh" => to(Unit::KilometresPerHour, 1.0),
            // 150 m/s is 540 km/h.
            "m/s" if peak <= 150.0 => to(Unit::KilometresPerHour, 3.6),
            "mph" => to(Unit::KilometresPerHour, 1.609_344),
            _ => noted(Unit::KilometresPerHour, 1.0, "km/h"),
        },
        Role::Rpm => to(Unit::Rpm, 1.0),
        // iRacing labels a 0..1 pedal "%", so magnitude decides alone.
        Role::Throttle | Role::Brake | Role::BrakeBias => {
            if peak <= 1.5 {
                to(Unit::Fraction, 1.0)
            } else if peak <= 105.0 {
                to(Unit::Fraction, 0.01)
            } else {
                return Err(format!("peak of {peak:.0} is neither 0..1 nor percent"));
            }
        }
        Role::Gear => to(Unit::Raw, 1.0),
        Role::AbsActive | Role::TcActive => to(Unit::Raw, 1.0),
        Role::Steering => match label {
            "rad" => to(Unit::Degrees, 1f64.to_degrees()),
            _ if peak <= 1.5 => noted(Unit::Ratio, 1.0, "normalised -1..1"),
            _ => to(Unit::Degrees, 1.0),
        },
        Role::LateralG | Role::LongitudinalG | Role::VerticalG => match label {
            "m/s^2" | "m/s\u{b2}" | "m/s2" | "m/s/s" => to(Unit::G, 1.0 / STANDARD_GRAVITY),
            "g" => to(Unit::G, 1.0),
            _ => noted(Unit::G, 1.0, "g"),
        },
        Role::AirTemp | Role::Wheel(WheelQuantity::BrakeTemp | WheelQuantity::TyreCoreTemp, _) => {
            temperature(label, m)
        }
        Role::Wheel(quantity, _) => match quantity {
            WheelQuantity::SuspensionTravel => match label {
                "m" if peak <= 5.0 => to(Unit::Millimetres, 1000.0),
                "mm" if peak > 2.0 => to(Unit::Millimetres, 1.0),
                // A whole session within 2 mm is not suspension movement.
                _ if peak <= 2.0 => noted(Unit::Millimetres, 1000.0, "metres"),
                _ => noted(Unit::Millimetres, 1.0, "millimetres"),
            },
            WheelQuantity::Load => match label {
                "kn" => to(Unit::Newtons, 1000.0),
                "kg" | "kgf" => to(Unit::Newtons, STANDARD_GRAVITY),
                "n" => to(Unit::Newtons, 1.0),
                _ => noted(Unit::Newtons, 1.0, "newtons"),
            },
            WheelQuantity::LongitudinalForce => match label {
                "kn" => to(Unit::Newtons, 1000.0),
                _ => to(Unit::Newtons, 1.0),
            },
            WheelQuantity::SlipRatio => to(Unit::Ratio, if label == "%" { 0.01 } else { 1.0 }),
            WheelQuantity::Camber => match label {
                "deg" => to(Unit::Degrees, 1.0),
                "rad" => to(Unit::Degrees, 1f64.to_degrees()),
                _ => return Err("camber without a unit".into()),
            },
            // Radian slip angles are bounded by pi/2. A rally car whose slip
            // never passes 1.6 degrees anywhere does not exist.
            WheelQuantity::SlipAngle => match label {
                "rad" if peak <= std::f64::consts::TAU => to(Unit::Degrees, 1f64.to_degrees()),
                "deg" if peak > 1.6 => to(Unit::Degrees, 1.0),
                _ if peak <= 1.6 => noted(Unit::Degrees, 1f64.to_degrees(), "radians"),
                _ => noted(Unit::Degrees, 1.0, "degrees"),
            },
            WheelQuantity::TyrePressure => match label {
                "bar" if peak <= 10.0 => to(Unit::Psi, PSI_PER_BAR),
                "kpa" if peak > 80.0 => to(Unit::Psi, PSI_PER_BAR / 100.0),
                "psi" if peak > 6.0 => to(Unit::Psi, 1.0),
                _ if peak <= 6.0 => noted(Unit::Psi, PSI_PER_BAR, "bar"),
                _ if peak > 80.0 => noted(Unit::Psi, PSI_PER_BAR / 100.0, "kPa"),
                _ => noted(Unit::Psi, 1.0, "psi"),
            },
            WheelQuantity::BrakeTemp | WheelQuantity::TyreCoreTemp => temperature(label, m),
        },
    })
}

/// Kelvin or Celsius, from the coldest reading of the session.
///
/// Four discs that never drop below 223 C (-50 C in Kelvin) would be odd in a
/// recording that includes a start, while every Kelvin reading is above it.
fn temperature(label: &str, m: Magnitude) -> Conversion {
    let celsius = |scale, offset, note: Option<&str>| Conversion {
        unit: Unit::Celsius,
        scale,
        offset,
        note: note.map(ToString::to_string),
    };
    match label {
        "f" => celsius(5.0 / 9.0, -160.0 / 9.0, None),
        "k" if m.max < 200.0 => celsius(1.0, 0.0, Some("labelled K but the values are Celsius")),
        "k" => celsius(1.0, -KELVIN_OFFSET, None),
        "" if m.min > 223.0 => celsius(1.0, -KELVIN_OFFSET, Some("no unit label, read as Kelvin")),
        _ if m.min > 223.0 => celsius(
            1.0,
            -KELVIN_OFFSET,
            Some("labelled Celsius but the values are Kelvin"),
        ),
        _ => celsius(1.0, 0.0, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{channel, session};

    fn resolve(
        name: &str,
        units: &str,
        values: &[f64],
        role: Role,
    ) -> Result<Signal, AnalysisError> {
        let t: Vec<f64> = (0..values.len()).map(|i| i as f64 * 10.0).collect();
        let s = session(vec![channel(name, units, &t, values)]);
        Resolver::new(&s, &ChannelOverrides::new()).signal(role)
    }

    const TRAVEL: Role = Role::Wheel(WheelQuantity::SuspensionTravel, Corner::FrontLeft);
    const BRAKE_TEMP: Role = Role::Wheel(WheelQuantity::BrakeTemp, Corner::FrontLeft);
    const SLIP_ANGLE: Role = Role::Wheel(WheelQuantity::SlipAngle, Corner::FrontLeft);

    #[test]
    fn mislabelled_and_correct_exports_give_the_same_travel() {
        let old = resolve("suspension_travel_FL", "mm", &[0.10, 0.15], TRAVEL).unwrap();
        let new = resolve("suspension_travel_FL", "m", &[0.10, 0.15], TRAVEL).unwrap();
        let mm = resolve("suspension_travel_FL", "mm", &[100.0, 150.0], TRAVEL).unwrap();
        for s in [&old, &new, &mm] {
            assert!((s.values[1] - 150.0).abs() < 1e-9, "{s:?}");
            assert_eq!(s.unit, Unit::Millimetres);
        }
        assert!(old.note.is_some());
        assert!(new.note.is_none() && mm.note.is_none());
    }

    #[test]
    fn mislabelled_and_correct_exports_give_the_same_temperature() {
        let old = resolve("brake_temp_FL", "C", &[264.72, 573.15], BRAKE_TEMP).unwrap();
        let kelvin = resolve("brake_temp_FL", "K", &[264.72, 573.15], BRAKE_TEMP).unwrap();
        let celsius = resolve("brake_temp_FL", "C", &[-8.43, 300.0], BRAKE_TEMP).unwrap();
        for s in [&old, &kelvin, &celsius] {
            assert!((s.values[1] - 300.0).abs() < 1e-9, "{s:?}");
        }
        assert!(old.note.is_some());
        assert!(kelvin.note.is_none() && celsius.note.is_none());
    }

    #[test]
    fn mislabelled_and_correct_exports_give_the_same_slip_angle() {
        let old = resolve("slip_angle_FL", "deg", &[0.1, -0.5], SLIP_ANGLE).unwrap();
        let rad = resolve("slip_angle_FL", "rad", &[0.1, -0.5], SLIP_ANGLE).unwrap();
        let deg = resolve("slip_angle_FL", "deg", &[5.0, -28.647_889], SLIP_ANGLE).unwrap();
        for s in [&old, &rad, &deg] {
            assert!((s.values[1] + 28.647_889).abs() < 1e-5, "{s:?}");
        }
        assert!(old.note.is_some() && rad.note.is_none());
    }

    #[test]
    fn rbr_strut_length_becomes_compression() {
        // Metres without a label; the wheel moves up by 20 mm.
        let s = resolve("LF.deflection", "", &[-0.055, -0.075], TRAVEL).unwrap();
        assert_eq!(s.unit, Unit::Millimetres);
        assert!((s.values[1] - s.values[0] - 20.0).abs() < 1e-9, "{s:?}");
    }

    #[test]
    fn rbr_acceleration_is_in_g_without_impacts() {
        let g = |name: &str, role| resolve(name, "", &[-9.806_65, 4000.0, 0.0], role).unwrap();
        let forward = g("vecLinearAccelerationCar.y", Role::LongitudinalG);
        assert!((forward.values[0] - 1.0).abs() < 1e-9, "{forward:?}");
        assert_eq!(forward.values.len(), 2, "the impact is left out");
        // Negative in a right turn, like AC Rally's.
        let lateral = g("vecLinearAccelerationCar.x", Role::LateralG);
        assert!((lateral.values[0] + 1.0).abs() < 1e-9, "{lateral:?}");
        assert!(lateral.note.is_none());
    }

    #[test]
    fn camber_is_no_data_until_the_game_fills_it_in() {
        let role = Role::Wheel(WheelQuantity::Camber, Corner::FrontLeft);
        let camber = |v: &[f64]| resolve("camber_rad_FL", "rad", v, role);
        assert!(matches!(
            camber(&[0.0, 0.0]),
            Err(AnalysisError::NoData { .. })
        ));
        assert!((camber(&[-0.05]).unwrap().values[0] + 2.864_789).abs() < 1e-5);
    }

    #[test]
    fn a_cool_corner_decides_the_unit_for_a_hot_one() {
        let t = [0.0, 10.0];
        let s = session(vec![
            channel("brake_temp_FL", "C", &t, &[300.0, 400.0]),
            channel("brake_temp_RL", "C", &t, &[90.0, 120.0]),
        ]);
        let overrides = ChannelOverrides::new();
        let fl = Resolver::new(&s, &overrides).signal(BRAKE_TEMP).unwrap();
        assert_eq!(fl.values, vec![300.0, 400.0]);
    }

    #[test]
    fn pedals_accept_fractions_and_percent_under_the_same_label() {
        let fraction = resolve("Throttle", "%", &[0.0, 1.0], Role::Throttle).unwrap();
        let percent = resolve("Throttle_pct", "%", &[0.0, 100.0], Role::Throttle).unwrap();
        assert_eq!(fraction.values, percent.values);
        assert!(matches!(
            resolve("BrakeRaw", "", &[0.0, 255.0], Role::Brake),
            Err(AnalysisError::ImplausibleValues { .. })
        ));
    }

    #[test]
    fn speed_and_acceleration_follow_their_labels() {
        let v = resolve("Speed", "m/s", &[10.0], Role::Speed).unwrap();
        assert!((v.values[0] - 36.0).abs() < 1e-9);
        let g = resolve("LongAccel", "m/s^2", &[-9.806_65], Role::LongitudinalG).unwrap();
        assert!((g.values[0] + 1.0).abs() < 1e-9);
    }

    #[test]
    fn longitudinal_g_is_never_the_vertical_acr_axis() {
        assert_eq!(
            resolve("g_force_y", "g", &[1.0], Role::LongitudinalG),
            Err(AnalysisError::MissingChannel(Role::LongitudinalG))
        );
    }

    #[test]
    fn missing_and_all_zero_are_told_apart() {
        assert_eq!(
            resolve("other", "", &[1.0], Role::AbsActive),
            Err(AnalysisError::MissingChannel(Role::AbsActive))
        );
        assert_eq!(
            resolve("abs", "", &[0.0, 0.0], Role::AbsActive),
            Err(AnalysisError::NoData {
                role: Role::AbsActive,
                channel: "abs".into()
            })
        );
    }

    #[test]
    fn an_empty_candidate_gives_way_to_one_with_data() {
        let t = [0.0, 10.0];
        let s = session(vec![
            channel("abs_in_action", "", &t, &[0.0, 0.0]),
            channel("abs", "", &t, &[0.0, 1.0]),
        ]);
        let overrides = ChannelOverrides::new();
        let abs = Resolver::new(&s, &overrides).signal(Role::AbsActive);
        assert_eq!(abs.unwrap().channel, "abs");
    }

    #[test]
    fn overrides_win_and_other_simulators_names_resolve() {
        let t = [0.0, 10.0];
        let s = session(vec![
            channel("Speed", "km/h", &t, &[1.0, 2.0]),
            channel("My Speed", "km/h", &t, &[3.0, 4.0]),
            channel("LFshockDefl", "m", &t, &[0.01, 0.02]),
            channel("LF.brakeDiskTemp", "K", &t, &[300.0, 672.5]),
        ]);
        let mut overrides = ChannelOverrides::new();
        overrides.insert(Role::Speed, "My Speed".into());
        let r = Resolver::new(&s, &overrides);
        assert_eq!(r.signal(Role::Speed).unwrap().channel, "My Speed");
        assert!(r.signal(TRAVEL).is_ok());
        assert!((r.signal(BRAKE_TEMP).unwrap().values[1] - 399.35).abs() < 1e-9);
    }

    #[test]
    fn bad_samples_and_mismatched_lengths_are_cleaned() {
        let s = session(vec![channel(
            "speed_kmh",
            "km/h",
            &[0.0, 10.0, 5.0, f64::NAN, 20.0, 30.0, 40.0],
            &[1.0, 2.0, 3.0, 4.0, f64::NAN, 6.0],
        )]);
        let overrides = ChannelOverrides::new();
        let v = Resolver::new(&s, &overrides).signal(Role::Speed).unwrap();
        assert_eq!(v.timecodes, vec![0.0, 10.0, 30.0]);
        assert_eq!(v.values, vec![1.0, 2.0, 6.0]);
    }
}
