---
name: add-format-parser
description: Use when adding a new telemetry log format parser under crates/sde-formats/ (e.g. AiM XRK, RaceLogic VBOX, ECUMaster ADULOG, Race Technology RUN, MegaLogViewer MLG) — the steps and crate structure to follow.
---

# Adding a format parser

One crate per format under `crates/sde-formats/<format>/`. Use
`crates/sde-formats/motec/` as the model.

1. **Find the reference.** Use the format's own specification if it has one, as shtep
   does. For circuit loggers (XRK, VBOX, ADULOG, RUN, MLG), start from the parsers in
   [TrackDataAnalysis](https://github.com/racer-coder/TrackDataAnalysis)'s `data/` folder
   (MIT; credit what you port in `THIRD_PARTY_NOTICES.md`). For a game's own files, work
   the layout out from real files. Check the licence of any other parser first, use it
   only as a cross-check, and find out why when they disagree.
2. **Document the layout** in `docs/FORMATS.md` before writing Rust. Take offsets from
   the reference's unpacking code or real files, not from second-hand descriptions.
3. **Make a fixture.** Without a redistributable real file, generate a synthetic one
   with known values and check it against the reference parser, if there is one.
   List missing real-file validation under "Known gaps" in `PROJECT_PLAN.md`.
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
6. **Verify:** `cargo test --workspace --locked`,
   `cargo clippy --workspace --all-targets --locked -- -D warnings`,
   `cargo fmt --all -- --check`.
7. **Update** the status table in `PROJECT_PLAN.md`.

Do not add GUI code or depend on `sde-setup`, `sde-analysis` or `sde-gis` here.
