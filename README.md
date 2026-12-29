# Shakedown Engineer

A rally race engineer's tool for developing vehicle setups per stage, surface and
condition, backed by telemetry and driver feedback. Supports Richard Burns Rally and
Assetto Corsa Rally; Dirt Rally and EA WRC are planned.

Telemetry parsing and the session model (`sde-formats`, `sde-core`) began as a Rust
port of [TrackDataAnalysis](https://github.com/racer-coder/TrackDataAnalysis) and
also work for circuit data.

See [`PROJECT_PLAN.md`](./PROJECT_PLAN.md) for scope, status and
architecture, and [`docs/FORMATS.md`](./docs/FORMATS.md) for file layouts.

![sde-app: multi-lap comparison with stacked channel docks](./content/screenshot.png)

## Status

Working in the app:

- **Telemetry parsing** — MoTeC `.ld` (+ the `.ldx` lap sidecar), iRacing `.ibt`,
  shtep `.tsv`, and AC Rally CSV, behind one `sde-core::Session` model.
- **GUI** — worksheets of channel docks (drag a dock by its header to reorder
  it, or Ctrl+drag to merge it into another as an overlay group), channel
  search, lap selection and
  comparison, math channels, timeline zoom/pan, and a time-or-distance x-axis.
  Panels, their sections and single docks collapse and expand, and the layout
  is remembered.
- **Playback** — play a recording like a replay: the charts' cursor, the stage
  map and the car view move together, at 0.1x to 16x, sample by sample, or
  looping the zoomed part.
- **Vehicle analysis** — findings and numbers on dampers, brakes, tyres, body
  attitude, ABS/TC, lockups and jumps, for the part of the run on the charts,
  with a report to save as Markdown or CSV.
- **RBR/RSF integration** — install-root discovery, replay `.rpl`/`.ini`
  metadata, and a cross-check of the replay's recovery spots against the
  telemetry's own time penalties.
- **Setups** — a `.lsp` parser, a sim-agnostic setup model, a diff engine, and
  a setup panel that auto-resolves the loaded run's sheet and can show only
  what differs from another.
- **Assistant** — ask Claude about the run on the charts and the open setup. It
  answers and recommends changes; tick the ones to try and save them as a new
  setup or over the open one, in RBR's `.lsp` or AC Rally's save. Every value is
  checked against the setup first, and a file that is replaced is backed up to
  `%APPDATA%\sde-app\setup-backups`. Close AC Rally before saving to it.
- **Assetto Corsa Rally** — telemetry from [acr_telemetry](https://github.com/0x0Anna/acr_telemetry)'s
  `acr_export --csv` (about 196 channels; on game 0.7 many, such as damage,
  tyre wear and per-zone tyre temperatures, are always zero because the game
  does not fill them), and saved setups from `CarSetupsDataSaveSlot.sav`, which
  the setup model and diff engine handle like RBR's `.lsp`. `diff_setups
  file.sav::name` diffs two saved setups from the command line.

Library crates that are done but have no screens in the app yet:

- **Setup development** (`sde-workbook`) — setup revisions per car, stage,
  surface and condition, linked to runs and driver feedback.
- **Maps and run comparison** (`sde-gis`, `sde-core`) — track map, corners,
  sector splits and time delta by distance.

Setup screens are next.

### Keys

| Key | |
|---|---|
| Space | Play or pause |
| Left, Right | One sample back or on |
| Shift+Left, Shift+Right | 5 s back or on |
| Home, End | Start or end |
| Up, Down | Faster or slower |
| Ctrl+1 to Ctrl+5 | Channels, map and car, analysis, setup, assistant panel |
| Ctrl+scroll on a chart | Zoom; add Shift to pan |

### Signing in for the assistant

The assistant uses the Claude API on your own account, which is billed for it.
Everything else works without it.

```sh
ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart
```

A question sends your text, the analysis of the run (with the car and venue
names) and the setup's values to Anthropic. The recording, the driver's name,
file names and setup names are not sent. The model, Claude Opus 5.6, needs 30-day
data retention, so it does not work for an organization with zero data retention.

## Workspace layout

```
crates/
├── sde-formats/motec/   # MoTeC .ld binary parser (binrw-based) + .ldx sidecar, UI-free
├── sde-formats/ibt/     # iRacing .ibt parser
├── sde-formats/shtep/   # SimHub telemetry export parser
├── sde-formats/acr/     # AC Rally: acr_telemetry's CSV export + the game's saved setups (.sav)
├── sde-formats/rbr/     # RBR/RSF companion files: install paths, replay .ini, .lsp setups
├── sde-core/            # Session/Channel/Lap data model, wraps sde-formats
├── sde-setup/           # Sim-agnostic setup model, diff engine, saving changes, per-sim adapters
├── sde-assistant/       # Questions to Claude and the setup changes it recommends
├── sde-analysis/        # Vehicle analysis and engineer report
├── sde-gis/             # Track path, corners, map overlays, GeoJSON
├── sde-workbook/        # Setup revisions, runs and driver feedback
├── sde-cli/             # `dump_channels`, `diff_setups`, `compare_runs`, `track_map`
└── sde-app/             # Slint GUI shell — the only crate that depends on Slint
```

## Building

Requires a stable Rust toolchain (install via [rustup](https://rustup.rs/)).

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets
```

## CLI example

```sh
cargo run -p sde-cli --bin dump_channels -- path/to/log.ld
```

Prints driver/vehicle/venue metadata, lap count, and each channel's name, unit,
sample count, and first few values.

```sh
cargo run -p sde-cli --bin diff_setups -- path/to/setup.lsp [path/to/other.lsp]
```

With one path, prints the setup sheet; with two, prints only the values that
differ, with deltas and percentages.

```sh
cargo run -p sde-cli --bin compare_runs -- reference.csv other.csv
cargo run -p sde-cli --bin track_map -- run.csv track.geojson
```

Sector splits and time delta between two runs, and a run's track as GeoJSON.

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md) for build/test/lint requirements and workspace
conventions. This project follows a [Code of Conduct](./CODE_OF_CONDUCT.md).

## Reference repos

Local clones used for format validation and domain modeling (see
`docs/FORMATS.md`):

- `../TrackDataAnalysis` — the original Python tool this project's telemetry parsing
  layer ports; primary oracle for the MoTeC LD format (`data/motec.py`, `data/base.py`).
- `../ldparser` — independent MoTeC LD parser, used for cross-validation and to
  generate synthetic test fixtures.
- `../race-engineer` — RBR domain model reference (`docs/data-model-rbr.md`) for the
  `sde-formats::rbr` / `sde-setup::rbr` setup-file adapters.
