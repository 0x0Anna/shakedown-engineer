---
name: add-format-parser
description: Use when adding a new telemetry log format parser under crates/sde-formats/ (e.g. AiM XRK, RaceLogic VBOX, ECUMaster ADULOG, Race Technology RUN, MegaLogViewer MLG) — the steps and crate structure to follow.
---

# Adding a format parser

One crate per format under `crates/sde-formats/<format>/`. Use
`crates/sde-formats/motec/` as the model.

1. **Find the reference.** Prefer TrackDataAnalysis's own parser
   (`../TrackDataAnalysis/data/<format>.py`, MIT). Use other parsers only as a
   cross-check, and find out why when they disagree. For a format with its own
   specification, such as shtep, use that.
2. **Document the layout** in `docs/FORMATS.md` before writing Rust. Take offsets from
   the reference's unpacking code, not from second-hand descriptions.
3. **Make a fixture.** Without a redistributable real file, generate a synthetic one
   with known values and check it against the reference parser. List missing real-file
   validation under "Known gaps" in `PROJECT_PLAN.md`.
4. **Write the crate:**
   - `Cargo.toml`: minimal dependencies, no GUI.
   - `src/raw.rs`: `binrw` structs for fixed records.
   - `src/bytes.rs`: offset helpers for sparse or pointer-linked data, if needed.
   - `src/error.rs`: the format's error type. Malformed input must return an error,
     never panic.
   - `src/lib.rs`: public API shaped like `sde-motec`'s `LdFile` and `LdChannel`.
   - `tests/`: fixture, expected values, and an integration test that checks every
     channel's name, unit, rate and values (floats within a tolerance).
5. **Connect it:** add `Session::load_<format>` and the file extension in `sde-core`'s
   `load` module. Lap detection belongs in `sde-core`, not in the parser.
6. **Verify:** `cargo test --workspace`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo fmt --all -- --check`.
7. **Update** the status table in `PROJECT_PLAN.md`.

Do not add GUI code or depend on `sde-setup`, `sde-analysis` or `sde-gis` here.
