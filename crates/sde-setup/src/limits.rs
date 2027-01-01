//! What RBR allows for each value of a setup: the `r_gravel.lsp`,
//! `r_snow.lsp` and `r_tarmac.lsp` of a car's physics.
//!
//! They name things in their own way (`DampBumpHiSpeed` for the setup's
//! `DampingBumpHighSpeed`). Only names that were checked against the setups
//! of real cars are matched; the rest has no known limit.

use std::path::Path;

use sde_rbr::ini::decode_text;
use sde_rbr::setup::{parse_lsp_str, LspSetup};

use crate::model::{Setup, SetupValue};
use crate::rbr;

const FILES: [&str; 3] = ["r_gravel.lsp", "r_snow.lsp", "r_tarmac.lsp"];
/// For decimals that have no exact binary form.
const TOLERANCE: f64 = 1e-9;

/// What the game allows for one value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limit {
    pub min: f64,
    pub max: f64,
    /// How far one click in the game's menu goes. `None` if not stated.
    pub step: Option<f64>,
}

impl Limit {
    #[must_use]
    pub fn allows(&self, value: f64) -> bool {
        (self.min - TOLERANCE..=self.max + TOLERANCE).contains(&value)
    }

    /// Whether there is no room for even one step.
    #[must_use]
    pub fn is_fixed(&self) -> bool {
        self.max - self.min + TOLERANCE < self.step.unwrap_or(0.0)
            || self.max - self.min <= TOLERANCE
    }

    /// `1000 to 10000`.
    #[must_use]
    pub fn display(&self) -> String {
        let show = |v| SetupValue::Number(v).display();
        format!("{} to {}", show(self.min), show(self.max))
    }
}

/// The limits of one car. Empty where the game's files are not found, and for
/// AC Rally, whose save does not state any.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// One for each surface. A setup does not say which it is for.
    surfaces: Vec<LspSetup>,
}

impl Limits {
    /// The limits for the setup at `path`, which is in a folder named like
    /// that of the car's physics. `cars_dir` has the physics of all cars;
    /// without it, it is looked for in the install `path` is in.
    #[must_use]
    pub fn find(path: &Path, setup: &Setup, cars_dir: Option<&Path>) -> Self {
        if setup.source != rbr::SOURCE {
            return Self::default();
        }
        let Some(folder) = path.parent() else {
            return Self::default();
        };
        let beside = || Some(folder.parent()?.parent()?.join("rsfdata").join("cars"));
        let car = |cars: &Path| Some(Self::read(&cars.join(folder.file_name()?)));
        let found = cars_dir.and_then(car).filter(|l| !l.is_empty());
        found
            .or_else(|| car(&beside()?).filter(|l| !l.is_empty()))
            // The setups that come with a car are in a folder of its physics.
            .or_else(|| Some(Self::read(folder.parent()?)))
            .unwrap_or_default()
    }

    fn read(car: &Path) -> Self {
        let texts = FILES.iter().filter_map(|f| std::fs::read(car.join(f)).ok());
        Self::parse(texts.map(|bytes| decode_text(&bytes)))
    }

    fn parse(texts: impl IntoIterator<Item = String>) -> Self {
        let surfaces = texts.into_iter().map(|text| {
            // Unlike setups, these have comments, with brackets in them.
            let lines = text.lines().map(|line| {
                let line = line.split(';').next().unwrap_or_default();
                line.split("//").next().unwrap_or_default()
            });
            parse_lsp_str(&lines.collect::<Vec<_>>().join("\n"))
        });
        Self {
            surfaces: surfaces.filter(|s| !s.sections.is_empty()).collect(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    /// The limit of a setup's value, or `None` if it is not known. Where the
    /// surfaces differ, it is what all of them allow.
    #[must_use]
    pub fn get(&self, group: &str, key: &str) -> Option<Limit> {
        let (section, name, suffix) = source_of(group, key)?;
        let mut all = self.surfaces.iter().filter_map(|surface| {
            let section = surface.section(&section)?;
            let of = |what| section.entry(&format!("{name}{what}{suffix}"))?.scalar();
            let mut limit = Limit {
                min: of("Min")?,
                max: of("Max")?,
                step: of("Step").filter(|s| *s > 0.0),
            };
            if let Some(percent) = lock_percent(surface, key) {
                limit.max = limit.max.min(percent / 100.0);
            }
            Some(limit)
        });
        let first = all.next()?;
        let limit = all.fold(first, |a, b| Limit {
            min: a.min.max(b.min),
            max: a.max.min(b.max),
            step: a.step.or(b.step),
        });
        (limit.min <= limit.max).then_some(limit)
    }
}

/// NGP states for each differential how far its maps may lock, next to the
/// range for all of them.
fn lock_percent(surface: &LspSetup, key: &str) -> Option<f64> {
    if !is_lock_map(key) {
        return None;
    }
    let axle = ["Center", "Front", "Rear"]
        .into_iter()
        .find(|a| key.contains(&format!("{a}Diff")))?;
    let name = format!("{axle}DiffMapLockPctMax_NGP");
    surface.section("DriveOptions")?.entry(&name)?.scalar()
}

fn is_lock_map(key: &str) -> bool {
    key.contains("DiffThrottle_") || key.contains("DiffBrake_")
}

/// Where the limit of a setup's value is: the section, and the name before
/// and after `Min`, `Max` and `Step`.
fn source_of(group: &str, key: &str) -> Option<(String, String, &'static str)> {
    let at = |section: &str, name: &str| Some((section.to_string(), name.to_string(), ""));
    match group {
        "Car" => match key {
            "MaxSteeringLock" => at("CarOptions", "MaxSteeringLockRange"),
            "FrontRollBarStiffness" | "RearRollBarStiffness" => at("CarOptions", key),
            _ => None,
        },
        "Drive" => {
            if let Some(axle) = key.strip_suffix("DiffMaxTorque") {
                return at("DriveOptions", &format!("{axle}DiffTorque"));
            }
            if let Some(axle) = key.strip_prefix("MaxBrakePressure") {
                return at("DriveOptions", &format!("{axle}BrakePressure"));
            }
            let ngp = |name: &str| Some(("DriveOptions".to_string(), name.to_string(), "_NGP"));
            match key {
                "FinalDriveId" => at("DriveOptions", "FinalDriveOptions"),
                "DropGearId" => at("DriveOptions", "DropGearOptions"),
                _ if key.starts_with("BumpStopStiffness") => ngp("BumpStopStiffness"),
                _ if key.starts_with("BumpStopDamping") => ngp("BumpStopDamping"),
                _ => None,
            }
        }
        "VehicleControlUnit" => match key {
            "CenterDiffHandbrakeRelease" | "LeftFootBrakeThreshold" => {
                at("ControlOptions", &format!("{key}Range"))
            }
            _ if is_lock_map(key) => at("ControlOptions", "DiffMapLockRange"),
            _ if key.contains("SpeedMapVelocity_") => at("ControlOptions", "DiffMapSpeedRange"),
            _ => None,
        },
        _ => {
            let (kind, wheel) = group.split_at_checked(group.len().checked_sub(2)?)?;
            let name = match (kind, key) {
                ("Wheel", "SteeringRodLength") => "SteeringRod",
                ("Wheel", "StrutPlatformHeight") => "PlatformHeight",
                ("Wheel", "WheelAxisInclination") => "WheelAxisIncl",
                ("SpringDamper", "DampingBump") => "DampBump",
                ("SpringDamper", "DampingRebound") => "DampRebound",
                ("SpringDamper", "DampingBumpHighSpeed") => "DampBumpHiSpeed",
                ("SpringDamper", "BumpHighSpeedBreak") => "DampSpeedBrake",
                (
                    "SpringDamper",
                    "SpringLength"
                    | "SpringStiffness"
                    | "HelperSpringLength"
                    | "HelperSpringStiffness",
                )
                | ("Tyre", "Pressure") => key,
                _ => return None,
            };
            at(&format!("{kind}Options{wheel}"), name)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Written like the game's, comments included.
    const RANGES: &str = "((\"(null)\"\r\n CarOptions\r\n (\"(null)\"\r\n\
        FrontRollBarStiffnessMax 50000.0\r\n FrontRollBarStiffnessMin 0.0\r\n\
        FrontRollBarStiffnessStep 200.0\r\n\
        MaxSteeringLockRangeMax 0.596\r\n MaxSteeringLockRangeMin 0.594\r\n\
        MaxSteeringLockRangeStep 0.010\r\n )\r\n\
        DriveOptions\r\n (\"(null)\"\r\n\
        RearBrakePressureMax 9000000.0\r\n RearBrakePressureMin 0.0\r\n\
        FinalDriveOptionsMin 9\r\n FinalDriveOptionsMax 9\r\n\
        ; 6 := AWD w/o torque split (50:50)\r\n\
        CenterDiffMapLockPctMax_NGP 0\r\n FrontDiffMapLockPctMax_NGP 60\r\n\
        BumpStopStiffnessMin_NGP 50000\r\n BumpStopStiffnessMax_NGP 500000\r\n )\r\n\
        ControlOptions\r\n (\"(null)\"\r\n\
        DiffMapLockRangeMax 0.75\r\n DiffMapLockRangeMin 0.0\r\n )\r\n\
        SpringDamperOptionsLF\r\n (\"(null)\"\r\n\
        DampBumpHiSpeedMin 1000.0\r\n DampBumpHiSpeedMax 10000.0\r\n\
        DampBumpHiSpeedStep 10.0\r\n )\r\n))";

    pub fn limits() -> Limits {
        Limits::parse([RANGES.to_string()])
    }

    #[test]
    fn limits_are_found_by_the_names_of_the_setup() {
        let limits = limits();
        let show = |g, k| limits.get(g, k).map(|l| l.display()).unwrap_or_default();
        assert_eq!(show("Car", "FrontRollBarStiffness"), "0 to 50000");
        assert_eq!(show("Drive", "MaxBrakePressureRear"), "0 to 9000000");
        // Behind the comment with brackets.
        assert_eq!(
            show("Drive", "BumpStopStiffnessFront_NGP"),
            "50000 to 500000"
        );
        let damper = limits
            .get("SpringDamperLF", "DampingBumpHighSpeed")
            .unwrap();
        assert_eq!((damper.min, damper.step), (1000.0, Some(10.0)));
        assert_eq!(
            show("VehicleControlUnit", "FrontDiffThrottle_00"),
            "0 to 0.6"
        );
        assert_eq!(show("VehicleControlUnit", "RearDiffBrake_00"), "0 to 0.75");
        for (group, key) in [
            ("Drive", "GearId0"),
            ("Car", "Nothing"),
            ("é", "x"),
            ("", ""),
        ] {
            assert_eq!(limits.get(group, key), None);
        }
        assert_eq!(Limits::default().get("Car", "FrontRollBarStiffness"), None);
    }

    #[test]
    fn a_range_below_one_step_is_fixed() {
        let limits = limits();
        let fixed = |g, k| limits.get(g, k).unwrap().is_fixed();
        assert!(fixed("Car", "MaxSteeringLock"));
        assert!(fixed("Drive", "FinalDriveId"));
        assert!(fixed("VehicleControlUnit", "LFCenterDiffThrottle_03"));
        assert!(!fixed("Car", "FrontRollBarStiffness"));
    }

    #[test]
    fn where_surfaces_differ_all_must_allow_it() {
        let gravel = RANGES.replace(
            "FrontRollBarStiffnessMax 50000",
            "FrontRollBarStiffnessMax 30000",
        );
        let limits = Limits::parse([gravel, RANGES.to_string()]);
        let bar = limits.get("Car", "FrontRollBarStiffness").unwrap();
        assert!(bar.allows(30000.0) && !bar.allows(30200.0));
    }

    #[test]
    fn they_are_read_from_the_install_the_setup_is_in() {
        let root = std::env::temp_dir().join(format!("sde-limits-{}", std::process::id()));
        let physics = root.join("rsfdata").join("cars").join("Fabia");
        std::fs::create_dir_all(&physics).unwrap();
        std::fs::write(physics.join("r_snow.lsp"), RANGES).unwrap();
        let setup = |source: &str| Setup {
            source: source.into(),
            ..Setup::default()
        };
        let find = |path: &Path, cars| Limits::find(path, &setup(rbr::SOURCE), cars).is_empty();
        let saved = root.join("SavedGames").join("Fabia").join("a.lsp");
        assert!(!find(&saved, None));
        assert!(!find(&physics.join("setups").join("d_snow.lsp"), None));
        let elsewhere = Path::new("x").join("Fabia").join("a.lsp");
        assert!(find(&elsewhere, None));
        assert!(!find(&elsewhere, physics.parent()));
        assert!(Limits::find(&saved, &setup("other"), None).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Runs on a real install: `SDE_RBR_ROOT=folder cargo test`.
    #[test]
    fn real_setups_are_within_the_limits() {
        let Some(root) = std::env::var_os("SDE_RBR_ROOT") else {
            return;
        };
        let saves = Path::new(&root).join("SavedGames");
        let (mut inside, mut outside) = (0, Vec::new());
        for folder in std::fs::read_dir(saves).unwrap().flatten() {
            for file in std::fs::read_dir(folder.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = file.path();
                let Ok(setup) = rbr::load_lsp(&path) else {
                    continue;
                };
                let limits = Limits::find(&path, &setup, None);
                for group in &setup.groups {
                    for entry in &group.entries {
                        let Ok(value) = entry.value.display().parse::<f64>() else {
                            continue;
                        };
                        match limits.get(&group.key, &entry.key) {
                            Some(l) if l.allows(value) => inside += 1,
                            Some(_) => outside.push(entry.key.clone()),
                            None => {}
                        }
                    }
                }
            }
        }
        println!("{inside} inside, outside: {outside:?}");
        // Some authors set the steering lock past what the menu offers.
        assert!(inside > 0 && outside.iter().all(|k| k == "MaxSteeringLock"));
    }
}
