//! Turns an engineer report into rows for the analysis panel. Slint-free.

use sde_analysis::{Corner, Evidence, Metric, RunReport};

/// A number per run, or one per wheel in FL, FR, RL, RR order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub cells: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub rows: Vec<Row>,
}

impl Group {
    #[must_use]
    pub fn has_wheels(&self) -> bool {
        self.rows.iter().any(|r| r.cells.len() > 1)
    }
}

/// Name and value of a number and the limit it passed, for one line each.
#[must_use]
pub fn evidence(e: &Evidence) -> String {
    format!("{}: {}", e.label, with_unit(e.value, e.unit))
}

fn with_unit(value: f64, unit: &str) -> String {
    let unit = unit_symbol(unit);
    let gap = if unit.is_empty() || unit.starts_with('\u{b0}') {
        ""
    } else {
        " "
    };
    format!("{}{gap}{unit}", number(value))
}

fn unit_symbol(unit: &str) -> &str {
    match unit {
        "deg" => "\u{b0}",
        "deg/g" => "\u{b0}/g",
        "C" => "\u{b0}C",
        other => other,
    }
}

/// Three digits or so, and no minus sign on a zero.
fn number(value: f64) -> String {
    let decimals = match value.abs() {
        a if a >= 100.0 => 0,
        a if a >= 10.0 => 1,
        _ => 2,
    };
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" { "0" } else { text }.to_string()
}

/// The report's numbers by group, with the four wheels of a metric in one row.
#[must_use]
pub fn groups(report: &RunReport) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let metrics = report.metrics();
    let mut rest = metrics.as_slice();
    while let Some(first) = rest.first() {
        let base = wheel_of(first).map(|(base, _)| base);
        let wheels = base.map(|base| {
            Corner::ALL.map(|c| {
                metrics
                    .iter()
                    .find(|m| wheel_of(m) == Some((base, c)))
                    .map(|m| m.value)
            })
        });
        let row = match wheels {
            // The wheels of a metric are reported one after the other, or
            // interleaved with others: only the first makes the row.
            Some(_) if wheel_of(first).map(|(_, c)| c) != Some(Corner::FrontLeft) => None,
            Some(values) => Some(wheel_row(first, values)),
            None => Some(Row {
                label: first.name.clone(),
                cells: vec![with_unit(first.value, first.unit)],
            }),
        };
        if let Some(row) = row {
            match groups.last_mut().filter(|g| g.name == first.group) {
                Some(group) => group.rows.push(row),
                None => groups.push(Group {
                    name: first.group.to_string(),
                    rows: vec![row],
                }),
            }
        }
        rest = &rest[1..];
    }
    groups
}

fn wheel_row(first: &Metric, mut values: [Option<f64>; 4]) -> Row {
    let mut name = first
        .name
        .strip_suffix(" FL")
        .unwrap_or(&first.name)
        .to_string();
    // RBR records strut length, which the analysis turns into travel by its
    // sign alone.
    let lengths = values.iter().flatten().all(|v| *v < 0.0);
    if first.key.starts_with("dampers.travel_max") && lengths {
        name = "Shortest strut".into();
        values = values.map(|v| v.map(|v| -v));
    }
    let unit = unit_symbol(first.unit);
    Row {
        label: if unit.is_empty() {
            name
        } else {
            format!("{name}, {unit}")
        },
        cells: values
            .into_iter()
            .map(|v| v.map_or_else(|| "-".into(), number))
            .collect(),
    }
}

/// `"dampers.high_bump.FL"` as its base and wheel.
fn wheel_of(metric: &Metric) -> Option<(&str, Corner)> {
    let (base, wheel) = metric.key.rsplit_once('.')?;
    let corner = Corner::ALL.into_iter().find(|c| c.label() == wheel)?;
    Some((base, corner))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sde_analysis::{AnalysisConfig, TimeRange};
    use sde_core::{Channel, Session};

    fn channel(name: &str, units: &str, value: impl Fn(f64) -> f64) -> (String, Channel) {
        let timecodes: Vec<f64> = (0..2000).map(|i| f64::from(i) * 10.0).collect();
        let channel = Channel {
            name: name.into(),
            units: units.into(),
            dec_pts: 0,
            interpolate: true,
            values: timecodes.iter().map(|t| value(t / 1000.0)).collect(),
            timecodes,
        };
        (name.into(), channel)
    }

    fn report() -> RunReport {
        let mut session = Session {
            channels: std::collections::HashMap::new(),
            laps: Vec::new(),
            metadata: std::collections::HashMap::new(),
            key_channel_map: sde_core::KeyChannelMap::default(),
            file_name: String::new(),
            time_penalties: Vec::new(),
        };
        session
            .channels
            .extend([channel("speed_kmh", "km/h", |_| 80.0)]);
        for wheel in ["LF", "RF", "LB", "RB"] {
            session
                .channels
                .extend([channel(&format!("{wheel}.deflection"), "", |s| {
                    0.15 + 0.02 * (s * 9.0).sin()
                })]);
        }
        let range = TimeRange::whole(&session);
        RunReport::build(&session, range, &AnalysisConfig::default()).unwrap()
    }

    #[test]
    fn wheels_share_a_row_and_strut_lengths_are_positive() {
        let groups = groups(&report());
        let dampers = groups.iter().find(|g| g.name == "Dampers").unwrap();
        assert!(dampers.has_wheels());
        assert!(dampers.rows.iter().all(|r| r.cells.len() == 4));
        let names: std::collections::HashSet<_> = dampers.rows.iter().map(|r| &r.label).collect();
        assert_eq!(names.len(), dampers.rows.len(), "one row per metric");
        let strut = dampers.rows.iter().find(|r| r.label.contains("strut"));
        assert_eq!(strut.unwrap().label, "Shortest strut, mm");
        assert_eq!(strut.unwrap().cells[0], "130");

        let run = groups.iter().find(|g| g.name == "Run").unwrap();
        let top = run.rows.iter().find(|r| r.label == "Top speed").unwrap();
        assert_eq!(top.cells, ["80 km/h"]);
        assert!(!run.has_wheels());
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(with_unit(-0.001, "deg"), "0\u{b0}");
        assert_eq!(with_unit(3.27, "deg/g"), "3.27\u{b0}/g");
        assert_eq!(with_unit(398.6, "C"), "399\u{b0}C");
        assert_eq!(with_unit(12.04, "%"), "12 %");
    }
}
