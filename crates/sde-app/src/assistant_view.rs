//! Slint-free logic behind the assistant panel: combining the recommendations
//! that are ticked, naming a new setup, and telling whether a game is running.

use sde_setup::edit::{Change, Checked};

/// The changes of several recommendations as one list.
///
/// # Errors
///
/// A sentence naming the value, if two of them set it differently.
pub fn combine<'a>(ticked: impl IntoIterator<Item = &'a [Checked]>) -> Result<Vec<Change>, String> {
    let mut all: Vec<&Checked> = Vec::new();
    for checked in ticked.into_iter().flatten() {
        let same = |o: &&&Checked| {
            (&o.change.group, &o.change.key) == (&checked.change.group, &checked.change.key)
        };
        match all.iter().find(same) {
            Some(other) if other.change.to == checked.change.to => {}
            Some(_) => {
                return Err(format!(
                    "Two of the ticked recommendations change {}. Untick one of them.",
                    checked.label
                ))
            }
            None => all.push(checked),
        }
    }
    Ok(all.into_iter().map(|c| c.change.clone()).collect())
}

/// A free name for a changed copy: `Gravel` becomes `Gravel v2`, `Gravel v2`
/// becomes `Gravel v3`. Never longer than `max` characters.
#[must_use]
pub fn next_name(name: &str, taken: &[String], max: usize) -> String {
    let numbered = name.rsplit_once(" v").and_then(|(stem, n)| {
        let digits = !n.is_empty() && n.len() < 5 && n.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| Some((stem, n.parse::<u32>().ok()?)))?
    });
    let (stem, first) = numbered.map_or((name, 2), |(stem, n)| (stem, n + 1));
    let mut n = first;
    loop {
        let suffix = format!(" v{n}");
        let room = max.saturating_sub(suffix.chars().count());
        let short: String = stem.chars().take(room).collect();
        let candidate = format!("{}{suffix}", short.trim_end());
        let is = |t: &String| t.to_lowercase() == candidate.to_lowercase();
        if !taken.iter().any(is) {
            return candidate;
        }
        n += 1;
    }
}

/// Whether a program with this file name runs. `None` if that cannot be told.
#[cfg(windows)]
#[must_use]
pub fn is_running(image: &str) -> Option<bool> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    Some(lists(&String::from_utf8_lossy(&output.stdout), image))
}

/// The games run through Wine or Proton here, which keep the program's Windows
/// path as the first argument.
#[cfg(not(windows))]
#[must_use]
pub fn is_running(image: &str) -> Option<bool> {
    let mut seen = false;
    for process in std::fs::read_dir("/proc").ok()?.flatten() {
        // Processes end while they are listed, and kernel threads have none.
        let Ok(arguments) = std::fs::read(process.path().join("cmdline")) else {
            continue;
        };
        seen = true;
        if runs(&arguments, image) {
            return Some(true);
        }
    }
    seen.then_some(false)
}

/// Whether a command line as in `/proc/<pid>/cmdline` starts this program.
#[cfg_attr(windows, allow(dead_code))]
fn runs(arguments: &[u8], image: &str) -> bool {
    let program = arguments.split(|b| *b == 0).next().unwrap_or_default();
    let program = String::from_utf8_lossy(program);
    let name = program.rsplit(['/', '\\']).next().unwrap_or_default();
    name.eq_ignore_ascii_case(image)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn lists(tasks: &str, image: &str) -> bool {
    tasks.lines().any(|line| {
        let name = line.trim_start_matches('"').split('"').next();
        name.is_some_and(|n| n.eq_ignore_ascii_case(image))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sde_setup::SetupValue;

    fn set(key: &str, to: f64) -> Checked {
        Checked {
            change: Change {
                group: "Axles".into(),
                key: key.into(),
                to: SetupValue::Number(to),
            },
            label: key.into(),
            from: String::new(),
            to: String::new(),
            note: None,
        }
    }

    #[test]
    fn a_game_under_wine_is_recognised_by_its_command_line() {
        for yes in [
            "Z:\\games\\acr\\acr.exe\0-windowed\0",
            "/games/ACR.exe\0",
            "acr.exe",
        ] {
            assert!(runs(yes.as_bytes(), "acr.exe"), "{yes:?}");
        }
        for no in [
            "",
            "/usr/bin/less\0acr.exe\0",
            "Z:\\notacr.exe\0",
            "/opt/acr\0",
        ] {
            assert!(!runs(no.as_bytes(), "acr.exe"), "{no:?}");
        }
    }

    #[test]
    fn ticked_changes_are_merged_unless_they_disagree() {
        let (a, b) = ([set("Front", 1.0), set("Rear", 2.0)], [set("Rear", 2.0)]);
        assert_eq!(combine([&a[..], &b[..]]).unwrap().len(), 2);
        let c = [set("Rear", 3.0)];
        assert!(combine([&a[..], &c[..]]).unwrap_err().contains("Rear"));
        assert!(combine([]).unwrap().is_empty());
    }

    #[test]
    fn a_copy_gets_the_next_free_number() {
        let name = |n: &str, taken: &[&str], max| {
            let taken: Vec<String> = taken.iter().map(ToString::to_string).collect();
            next_name(n, &taken, max)
        };
        assert_eq!(name("Gravel", &[], 38), "Gravel v2");
        assert_eq!(name("Gravel v2", &["gravel V3"], 38), "Gravel v4");
        assert_eq!(name("Gravel vet", &[], 38), "Gravel vet v2");
        assert_eq!(name("Greece Bumpy Test", &[], 12), "Greece Bu v2");
    }

    #[test]
    fn a_program_is_found_by_its_whole_name() {
        let tasks =
            "\"acr_launcher.exe\",\"13592\",\"Console\"\r\n\"ACR.exe\",\"1\",\"Console\"\r\n";
        assert!(lists(tasks, "acr.exe"));
        assert!(!lists(&tasks[..30], "acr.exe"));
        assert!(!lists("", "acr.exe"));
    }
}
