# Shakedown Engineer

A rally race engineer's tool for developing vehicle setups per stage, surface and
condition, backed by telemetry and driver feedback. Supports Richard Burns Rally and
Assetto Corsa Rally; Dirt Rally and EA WRC are planned.

The charts, laps and lap comparison also work for circuit data.

See [`PROJECT_PLAN.md`](./PROJECT_PLAN.md) for scope, status and
architecture, and [`docs/FORMATS.md`](./docs/FORMATS.md) for file layouts.

![sde-app: charts, stage map, elevation, and the car on the road of a Richard Burns Rally stage](./content/screenshot.png)

## Status

Working in the app:

- **Telemetry parsing** — MoTeC `.ld` (+ the `.ldx` lap sidecar), iRacing `.ibt`,
  shtep `.tsv`, and AC Rally CSV, behind one `sde-core::Session` model.
- **GUI** — worksheets of channel docks (drag a dock by its header to reorder
  it, or Ctrl+drag to merge it into another as an overlay group), channel
  search, lap selection and
  comparison, math channels, timeline zoom/pan, and a distance-or-time x-axis.
  Hover to read values on every chart, click to move the playhead, drag to zoom
  and double-click to zoom out. Channels are listed by topic, and the start
  screen offers the recordings opened last.
  Panels, their sections and single docks collapse and expand, and the layout
  is remembered.
- **Playback** — play a recording like a replay: the charts' cursor, the stage
  map and the car view move together, at 0.1x to 16x, sample by sample, or
  looping the zoomed part.
- **Stage map and car view** — the driven path, and the car's travel, roll,
  pitch, camber and g-g diagram at the cursor, standing on the slope of the road,
  with an elevation profile.
- **Car on the road** — the car in 3D with the path it drove in magenta, and the
  stage's own ground around it: the road in grey, the rest in green. RBR's is read
  from the install, except for stages whose authors protected them. AC Rally's is
  read from the game once per version, and needs
  [retoc](https://github.com/trumank/retoc) and the Oodle library
  (`oo2core_9_win64.dll`) together in `%LOCALAPPDATA%\Programs\retoc`.
- **Vehicle analysis** — findings and numbers on dampers, brakes, tyres, body
  attitude, ABS/TC, lockups and jumps, for the part of the run on the charts,
  with a report to save as Markdown or CSV.
- **RBR/RSF integration** — install-root discovery, replay metadata from the
  `.ini` next to each `.rpl` (the `.rpl` itself is not read yet), and a
  cross-check of the replay's recovery spots against the telemetry's own time
  penalties.
- **Setups** — a `.lsp` parser, a sim-agnostic setup model, a diff engine, and
  a setup panel that auto-resolves the loaded run's sheet and can show only
  what differs from another.
- **Assistant** — ask Claude, an OpenAI model, a local one (LM Studio,
  llama.cpp), or one behind OpenRouter or any OpenAI-compatible server, about the run on the charts and the open setup. It
  answers and recommends changes; tick the ones to try and save them as a new
  setup or over the open one, in RBR's `.lsp` or AC Rally's save. Every value is
  checked against the setup first, and in RBR against the limits in the car's own files. If a
  model recommends something that cannot be used, it is asked once more to correct it, which
  takes a second request. A file that is replaced is backed up to
  `%APPDATA%\sde-app\setup-backups` (on Linux, `~/.config/sde-app/setup-backups`).
  Close AC Rally before saving to it.
- **Assetto Corsa Rally** — telemetry from [acr_telemetry](https://github.com/0x0Anna/acr_telemetry)'s
  `acr_export --csv` (about 196 channels; on game 0.7 many, such as damage,
  tyre wear and per-zone tyre temperatures, are always zero because the game
  does not fill them), and saved setups from `CarSetupsDataSaveSlot.sav`, which
  the setup model and diff engine handle like RBR's `.lsp`. `diff_setups
  file.sav::name` diffs two saved setups from the command line.

Library crates that are done but have no screens in the app yet:

- **Setup development** (`sde-workbook`) — setup revisions per car, stage,
  surface and condition, linked to runs and driver feedback.
- **Corners and run comparison** (`sde-gis`, `sde-core`) — corners, map
  overlays, stage detection, sector splits and time delta by distance.

Some known bugs come first, then comparing runs, then the setup screens: see
"Fix first" and "Next, in order" in [`PROJECT_PLAN.md`](./PROJECT_PLAN.md).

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

### Who answers in the assistant

Choose it above the question. The line below the choice says where a question
goes.

- **Claude** (Claude Opus 5.6), on your own API account:

  ```sh
  ant auth login   # or set ANTHROPIC_API_KEY, ant CLI: https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart
  ```

  The model needs 30-day data retention, unless your organization is eligible to use
  it with zero data retention.
- **OpenAI**, on your own API account: enter its key and press Save key. To use a model that
  is not in the list, set `openai_model` in `%APPDATA%\sde-app\assistant.txt`
  (on Linux, `~/.config/sde-app/assistant.txt`).
- **OpenRouter**, on your own account: enter its key and press Save key, then pick a model
  or type its name, such as `vendor/model`, and press Use. The list has the models
  that support structured outputs and have the context the assistant needs. OpenRouter passes a
  question on to a host of that model.
- **Custom**, any other server with OpenAI's chat completions format: enter its
  address, such as `https://api.example.com/v1`, and press Connect. If it wants a
  key, enter it and press Save key; it is kept for that server alone. If the server
  does not list its models, type the name and press Use. The model must support
  structured outputs (`response_format` with a JSON schema).
- **LM Studio** or **llama.cpp**, on this computer or another one in your
  network: start the server, then press Connect. For another computer, enter its
  address, such as `192.168.1.5:1234`, and let its server accept connections from
  the network. LM Studio listens on port 1234. llama.cpp's port depends on its
  version (9931 now, 8080 before), so change the address if it does not answer.
  Load the model with a context of 16384 or more, since a setup alone can take
  6000 tokens:

  ```sh
  llama-server -m Muse-Glimmer-1.5-30B-INT4-Q4_K.gguf -c 32768 -np 1 --min-p 0 --load-mode none --reasoning-effort high
  ```

  Of the local models tried, Muse Glimmer 1.5 (16 GB of video memory) did best,
  with Gemma 4 31B (20 GB) close behind; an answer takes one to two minutes. Still
  judge each change yourself: both sometimes suggest one that works against the
  complaint. `--load-mode none` keeps the model out of system memory. The app
  sends no temperature, so the values in the model's file apply. In LM Studio, set
  the reasoning effort to high where you load the model.

  If the server wants a key, set `LM_API_TOKEN` or `LLAMA_API_KEY`.

Saved keys are kept in Windows Credential Manager, under `shakedown-engineer` (on
Linux, in the keyring of the desktop, such as GNOME Keyring or KWallet), and never in
a file of the app. Remove key deletes one. `OPENAI_API_KEY`, `OPENROUTER_API_KEY` and
`CUSTOM_API_KEY` go before a saved key if they are set when the app starts; the last
goes to whichever custom address is entered. Each key is sent only to the provider it
is for.

A question sends your text, the analysis of the run (with the car and venue
names) and the setup's values. The recording, the driver's name, file names and
setup names are not sent. After a change of model, the next question also sends
the talk so far; "New talk" starts afresh.

## Workspace layout

```
crates/
├── sde-formats/motec/   # MoTeC .ld binary parser (binrw-based) + .ldx sidecar, UI-free
├── sde-formats/ibt/     # iRacing .ibt parser
├── sde-formats/shtep/   # SimHub telemetry export parser
├── sde-formats/acr/     # AC Rally: acr_telemetry's CSV export, saved setups (.sav), stage ground
├── sde-formats/rbr/     # RBR/RSF files: install paths, replay .ini, .lsp setups, car models, stage ground
├── sde-core/            # Session/Channel/Lap data model, wraps sde-formats
├── sde-setup/           # Sim-agnostic setup model, diff engine, saving changes, per-sim adapters
├── sde-assistant/       # Questions to Claude, OpenAI, OpenRouter, a local or a custom server, and the setup changes they recommend
├── sde-analysis/        # Vehicle analysis and engineer report
├── sde-gis/             # Track path, corners, map overlays, GeoJSON, stage ground and road
├── sde-viz/             # Car pose from logged channels, its 2D drawings and the 3D road view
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

## Credits

- [TrackDataAnalysis](https://github.com/racer-coder/TrackDataAnalysis) by Scott Smith: the
  MoTeC and iRacing parsers and their lap detection began as a port of it.
- [itelem](https://github.com/gmartsenkov/itelem) by Georgi Martsenkov, which
  TrackDataAnalysis's iRacing reader builds on.
- [acr-extrastages](https://github.com/cherrymcgerry/acr-extrastages), which first documented
  the layout of AC Rally's stage ground.
- [acr_telemetry](https://github.com/decnet100/acr_telemetry), which records AC Rally.
- [ldparser](https://github.com/gotzl/ldparser), used to make and cross-check test files.

Licences are in [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
