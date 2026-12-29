//! Reading meaning out of parameter names: words, and left/right pairs.

use std::ops::Range;

use sde_setup::Setup;

/// Split a `CamelCase`, `snake_case` or dotted key into lower-case words
/// with their position. Runs of capitals stay together (`ARBStiffness` is
/// `arb`, `stiffness`; `WheelLF` is `wheel`, `lf`).
pub(crate) fn words(key: &str) -> Vec<(Range<usize>, String)> {
    let chars: Vec<(usize, char)> = key.char_indices().collect();
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut push = |range: Range<usize>| out.push((range.clone(), key[range].to_lowercase()));
    for (i, &(at, c)) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if let Some(s) = start.take() {
                push(s..at);
            }
            continue;
        }
        let Some(s) = start else {
            start = Some(at);
            continue;
        };
        let prev = chars[i - 1].1;
        let next_lower = chars.get(i + 1).is_some_and(|n| n.1.is_lowercase());
        if c.is_uppercase() && (!prev.is_uppercase() || next_lower) {
            push(s..at);
            start = Some(at);
        }
    }
    if let Some(s) = start {
        push(s..key.len());
    }
    out
}

/// What the other side of the car is called, for a word that names a side.
/// `rr` has two conventions for its partner (`RL`, or `LR` next to `LF`).
fn other_side(word: &str) -> &'static [&'static str] {
    match word {
        "left" => &["Right"],
        "right" => &["Left"],
        "lf" => &["RF"],
        "rf" => &["LF"],
        "lb" => &["RB"],
        "rb" => &["LB"],
        "fl" => &["FR"],
        "fr" => &["FL"],
        "rl" | "lr" => &["RR"],
        "rr" => &["RL", "LR"],
        _ => &[],
    }
}

/// The same parameter on the other side of the car, as the setup spells it.
/// `None` unless the name holds exactly one side word and exactly one
/// matching counterpart exists.
pub(crate) fn mirror(setup: &Setup, group: &str, key: &str) -> Option<(String, String)> {
    // Lookups ignore case, but finding the words needs the setup's spelling.
    let own = setup.group(group)?;
    let (group, key) = (own.key.as_str(), own.entry(key)?.key.as_str());
    let sided = |text: &str| -> Vec<Range<usize>> {
        words(text)
            .into_iter()
            .filter(|(_, w)| !other_side(w).is_empty())
            .map(|(r, _)| r)
            .collect()
    };
    let swaps = |text: &str, range: &Range<usize>| -> Vec<String> {
        other_side(&text[range.clone()].to_lowercase())
            .iter()
            .map(|s| format!("{}{s}{}", &text[..range.start], &text[range.end..]))
            .collect()
    };
    let candidates: Vec<(String, String)> = match (sided(group).as_slice(), sided(key).as_slice()) {
        ([g], []) => swaps(group, g)
            .into_iter()
            .map(|g| (g, key.to_string()))
            .collect(),
        ([], [k]) => swaps(key, k)
            .into_iter()
            .map(|k| (group.to_string(), k))
            .collect(),
        _ => return None,
    };
    let mut found = candidates.iter().filter_map(|(g, k)| {
        let g = setup.group(g)?;
        let e = g.entry(k)?;
        Some((g.key.clone(), e.key.clone()))
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::values::sheet;
    use sde_setup::SetupValue::Number;

    #[test]
    fn words_split_like_the_labels_do() {
        let w = |k| words(k).into_iter().map(|(_, w)| w).collect::<Vec<_>>();
        assert_eq!(w("SpringDamperLF"), ["spring", "damper", "lf"]);
        assert_eq!(
            w("FrontLeft.ARBStiffness"),
            ["front", "left", "arb", "stiffness"]
        );
        assert_eq!(w("BumpStop_NGP"), ["bump", "stop", "ngp"]);
        assert_eq!(w("éÀé.."), ["é", "àé"]);
        assert!(w("").is_empty());
    }

    #[test]
    fn mirrors_only_clear_existing_pairs() {
        let s = sheet(&[
            ("SpringDamperLF", "K", Number(1.0), None),
            ("SpringDamperRF", "K", Number(1.0), None),
            ("Wheels", "FrontLeft.Camber", Number(1.0), None),
            ("Wheels", "FrontRight.Camber", Number(1.0), None),
            ("Wheels", "RearLeft.Camber", Number(1.0), None),
            ("Car", "FrontRollBar", Number(1.0), None),
        ]);
        assert_eq!(
            mirror(&s, "springdamperlf", "K"),
            Some(("SpringDamperRF".into(), "K".into()))
        );
        assert_eq!(
            mirror(&s, "Wheels", "FrontRight.Camber"),
            Some(("Wheels".into(), "FrontLeft.Camber".into()))
        );
        assert_eq!(mirror(&s, "Wheels", "RearLeft.Camber"), None);
        assert_eq!(mirror(&s, "Car", "FrontRollBar"), None);
    }
}
