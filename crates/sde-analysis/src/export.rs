//! Markdown and CSV text for reports and comparisons.

use std::fmt::Write as _;

use crate::{Comparison, Event, Evidence, RunInfo, RunReport, Severity};

/// Round for reading: whole numbers from 100 up, else one to three decimals.
fn number(v: f64) -> String {
    let decimals = match v.abs() {
        a if a >= 100.0 => 0,
        a if a >= 10.0 => 1,
        a if a >= 1.0 || a == 0.0 => 2,
        _ => 3,
    };
    let text = format!("{v:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" { "0" } else { text }.to_string()
}

fn with_unit(v: f64, unit: &str) -> String {
    if unit.is_empty() {
        number(v)
    } else {
        format!("{} {unit}", number(v))
    }
}

/// File metadata is free text; keep it from breaking the document.
fn md(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '|' | '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '#' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn csv(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn describe(info: &RunInfo) -> String {
    let parts = [&info.car, &info.venue, &info.driver, &info.date];
    std::iter::once(&info.file_name)
        .chain(parts.into_iter().flatten())
        .filter(|s| !s.is_empty())
        .map(|s| md(s))
        .collect::<Vec<_>>()
        .join(", ")
}

fn evidence(e: &Evidence) -> String {
    format!("{} {}", e.label, with_unit(e.value, e.unit))
}

// Writing to a String cannot fail, so the results of `writeln!` are dropped.
impl RunReport {
    /// The report as a Markdown document: findings, then all metrics by
    /// group, then what could not be analysed and why.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("# Run report\n\n");
        let _ = writeln!(out, "{}\n", describe(&self.info));
        let _ = writeln!(
            out,
            "Range: {} s to {} s\n",
            number(self.range.start_ms / 1000.0),
            number(self.range.end_ms / 1000.0)
        );
        if let Some(q) = self.quality.filter(|q| q.gaps > 0) {
            let _ = writeln!(
                out,
                "The recording has {} gaps, the longest {}. They are left out of all averages.\n",
                q.gaps,
                with_unit(q.longest_gap_ms, "ms")
            );
        }

        out.push_str("## Findings\n\n");
        if self.findings.is_empty() {
            out.push_str("No threshold was exceeded in the available data.\n");
        }
        for f in &self.findings {
            let severity = match f.severity {
                Severity::Info => "Info",
                Severity::Check => "Check",
                Severity::Important => "Important",
            };
            let numbers: Vec<_> = f.evidence.iter().map(evidence).collect();
            let _ = writeln!(
                out,
                "- **{severity}: {}.** {}. Threshold: {}. {}",
                f.title,
                numbers.join("; "),
                evidence(&f.threshold),
                f.suggestion
            );
        }

        let mut group = "";
        for m in self.metrics() {
            if m.group != group {
                group = m.group;
                let _ = writeln!(out, "\n## {group}\n\n| Metric | Value |\n| --- | ---: |");
            }
            let _ = writeln!(out, "| {} | {} |", m.name, with_unit(m.value, m.unit));
        }

        let missing = self.unavailable();
        if !missing.is_empty() {
            out.push_str("\n## Not analysed\n\n");
            for (section, reason) in missing {
                let _ = writeln!(out, "- {section}: {}", md(&reason));
            }
        }
        if !self.unit_notes.is_empty() {
            out.push_str("\n## Unit corrections\n\n");
            for note in &self.unit_notes {
                let _ = writeln!(out, "- {}", md(note));
            }
        }
        out
    }

    /// Sections that could not be done, with the reason.
    #[must_use]
    pub fn unavailable(&self) -> Vec<(&'static str, String)> {
        [
            ("Driver summary", self.driver.as_ref().err()),
            ("Dampers", self.dampers.as_ref().err()),
            ("Attitude", self.attitude.as_ref().err()),
            ("ABS", self.abs.as_ref().err()),
            ("Traction control", self.tc.as_ref().err()),
            ("Lockup and wheelspin", self.wheel_slip.as_ref().err()),
            ("Brakes", self.brakes.as_ref().err()),
            ("Tyres", self.tyres.as_ref().err()),
            ("Airtime", self.airtime.as_ref().err()),
        ]
        .into_iter()
        .filter_map(|(section, error)| Some((section, error?.to_string())))
        .collect()
    }

    /// All metrics at full precision: `key,group,metric,unit,value`.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::from("key,group,metric,unit,value\n");
        for m in self.metrics() {
            let _ = writeln!(
                out,
                "{},{},{},{},{}",
                csv(&m.key),
                csv(m.group),
                csv(&m.name),
                csv(m.unit),
                m.value
            );
        }
        out
    }

    /// Every ABS, TC, lockup, wheelspin, braking and airborne event in time
    /// order: `kind,corner,start_ms,end_ms,duration_ms,entry_speed_kmh`.
    #[must_use]
    pub fn events_to_csv(&self) -> String {
        let mut rows: Vec<(&str, &str, Event)> = Vec::new();
        for (kind, stats) in [("abs", &self.abs), ("tc", &self.tc)] {
            if let Ok(stats) = stats {
                rows.extend(stats.events.iter().map(|e| (kind, "", *e)));
            }
        }
        if let Ok(slip) = &self.wheel_slip {
            for (kind, corners) in [("lockup", &slip.lockup), ("wheelspin", &slip.wheelspin)] {
                for (corner, stats) in corners.iter() {
                    rows.extend(stats.events.iter().map(|e| (kind, corner.label(), *e)));
                }
            }
        }
        if let Ok(brakes) = &self.brakes {
            rows.extend(brakes.zones.iter().map(|z| {
                let event = Event {
                    start_ms: z.start_ms,
                    end_ms: z.end_ms,
                    entry_speed_kmh: z.entry_speed_kmh,
                };
                ("braking", "", event)
            }));
        }
        if let Ok(airtime) = &self.airtime {
            rows.extend(airtime.jumps.iter().map(|j| {
                let event = Event {
                    start_ms: j.takeoff_ms,
                    end_ms: j.landing_ms,
                    entry_speed_kmh: Some(j.takeoff_speed_kmh),
                };
                ("jump", "", event)
            }));
        }
        rows.sort_by(|a, b| a.2.start_ms.total_cmp(&b.2.start_ms));

        let mut out = String::from("kind,corner,start_ms,end_ms,duration_ms,entry_speed_kmh\n");
        for (kind, corner, e) in rows {
            let speed = e.entry_speed_kmh.map(|v| v.to_string()).unwrap_or_default();
            let _ = writeln!(
                out,
                "{kind},{corner},{},{},{},{speed}",
                e.start_ms,
                e.end_ms,
                e.duration_ms()
            );
        }
        out
    }
}

impl Comparison {
    /// The comparison as a Markdown document, delta being B minus A.
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::from("# Run comparison\n\n");
        let _ = writeln!(
            out,
            "- A: {}\n- B: {}",
            describe(&self.a),
            describe(&self.b)
        );
        for caution in &self.cautions {
            let _ = writeln!(out, "\n{}", md(caution));
        }
        let mut group = "";
        for m in &self.metrics {
            if m.group != group {
                group = m.group;
                let _ = writeln!(
                    out,
                    "\n## {group}\n\n| Metric | A | B | B - A |\n| --- | ---: | ---: | ---: |"
                );
            }
            let cell = |v: Option<f64>| v.map_or_else(|| "n/a".into(), |v| with_unit(v, m.unit));
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                m.name,
                cell(m.a),
                cell(m.b),
                cell(m.delta())
            );
        }
        out
    }

    /// `key,group,metric,unit,a,b,delta`, empty where a run lacks the number.
    #[must_use]
    pub fn to_csv(&self) -> String {
        let mut out = String::from("key,group,metric,unit,a,b,delta\n");
        let cell = |v: Option<f64>| v.map(|v| v.to_string()).unwrap_or_default();
        for m in &self.metrics {
            let _ = writeln!(
                out,
                "{},{},{},{},{},{},{}",
                csv(&m.key),
                csv(m.group),
                csv(&m.name),
                csv(m.unit),
                cell(m.a),
                cell(m.b),
                cell(m.delta())
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_for_reading() {
        for (v, want) in [
            (1234.5, "1234"),
            (100.0, "100"),
            (12.34, "12.3"),
            (2.5, "2.5"),
            (0.1234, "0.123"),
            (-0.0001, "0"),
            (0.0, "0"),
        ] {
            assert_eq!(number(v), want);
        }
    }

    #[test]
    fn free_text_is_escaped() {
        assert_eq!(md("a|b\nc"), "a\\|b c");
        assert_eq!(csv("a,\"b\""), "\"a,\"\"b\"\"\"");
        assert_eq!(csv("plain"), "plain");
    }
}
