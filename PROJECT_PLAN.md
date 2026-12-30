# Project plan

Shakedown Engineer is a rally race engineer's tool. Its output is a **tuned setup
per car, stage, surface and condition, together with driver feedback**. Telemetry
analysis, run comparison and maps are evidence for setup decisions.

Target sims: Richard Burns Rally (NGP / RallySimFans) and Assetto Corsa Rally
first; Dirt Rally and EA WRC later.

File layouts and data pitfalls are in [`docs/FORMATS.md`](./docs/FORMATS.md).

## Status

*Updated 2026-12-29. Update this section when it stops being true.*

| Area | Crate | State |
|---|---|---|
| Telemetry: MoTeC `.ld`, iRacing `.ibt`, shtep `.tsv`, AC Rally CSV | `sde-formats/*` | Done |
| Session model, laps, stage detection, run comparison, math channels, CSV export | `sde-core` | Done; stage detection and run comparison have no screen |
| Setup model, diff, saving changes, RBR and AC Rally adapters | `sde-setup` | Done; saved setups load in both games |
| Setup revisions, runs, driver feedback, coverage, service sheet | `sde-workbook` | Library done, no screen |
| Dampers, ABS/TC, brakes, tyres, balance, airtime, report | `sde-analysis` | Done; comparing two reports has no screen |
| Questions to Claude, OpenAI or a local model, recommended setup changes | `sde-assistant` | Done; tried with local models in LM Studio and llama.cpp, but Claude and OpenAI only against stand-ins |
| Track path, corners, overlays, GeoJSON | `sde-gis` | Done; corners and overlays have no screen |
| Car pose from logged data, 2D views | `sde-viz` | Done; not yet checked against a full AC Rally capture |
| Graph worksheets, lap comparison, playback, collapsible panels, analysis, setup, assistant, stage map and car view, RBR replay matching | `sde-app` | Done |

### Next, in order

1. Setup screens on `sde-workbook`: revisions, runs, feedback, coverage.
2. Run comparison screen, with two analysis reports side by side. `AppState` holds one session; this
   needs two.
3. Stage list with photo and route map, linked to setups and recordings.
4. Personal bests beside a run.

### Later

- Video sync. NGP's `utcSystemTime` is a usable wall-clock anchor.
- Dirt Rally and EA WRC setup adapters.
- Indicators at the cursor for surface, ABS/TC and handbrake. iRacing enum labels
  need `irsdk_defines.h`; do not guess the values.
- RBR pacenotes and `.rpl` frames.
- AC Rally setup options from the game's own data: which values a car offers, their range, step and
  fitting parts, for every car. The game is in early access and these may change, so read them from the
  user's install where possible, note the game version, and keep hand-written rules (`acr.rs`, `brakes.rs`)
  only as a fallback. First see how other AC Rally projects do it, open and closed source: learn the
  approach, check the licence, and copy no code or assets. Then check the result against the game's setup screen.
- A driver setting for braking at the threshold without ABS: some lockup is then technique, not a setup fault.
  Judge which axle locks first and for how long, and hold back the brake bias advice when it is only brief.
- Pacenote changes for trouble spots: mark where time is lost, or where the car slides or stops, and open
  or adjust the notes there. Work with existing tools: Pacenote Pal for AC Rally, Roadbook and the pacenote
  editor for RBR. Check their file formats and licences first.
- Circuit logger formats: XRK, VBOX, ADULOG, RUN, MLG.
- 3D pose replay: `three-d` rendered off-screen to a texture, shown in Slint as an
  `Image` and synced to the timeline cursor.

### Out of scope

Vehicle dynamics simulation; mod, stage and livery management; quick launch; medals.

## Known gaps

- The analysis gives plausible values on two real AC Rally drives (333 Hz, Fabia RS
  Rally2 and Delta S4, Sweden), dampers, ABS, lockup and airtime included. Nothing
  has confirmed them independently, and all finding thresholds are starting values.
- Local models sometimes recommend a change that works against the complaint. The app
  checks that a change can be made, not that it helps.
- Stage detection ends where the car stops, not at the finish line, so its times
  are not official stage times.
- AC Rally recordings skip samples while the game is paused, but time keeps running.
  A pause adds its length to stage time, sector and delta, and is not flagged.
- The AC Rally save does not say which setup was active in a run, nor the range,
  step or (mostly) unit of a value. The user links setups to runs.
- `sde-app` remembers the RBR install root, the panel layout and the recordings opened last: no saved
  worksheets.
- Telemetry and replays are matched by file time, or picked by hand.
- No `.ld` from MoTeC hardware has been tested; every file so far has `shift == 0`.
- RSF recordings of four cars load and give plausible reports. The fixed-point channel
  list still needs checking on gravel.

## Architecture

```
sde-formats/{motec,ibt,shtep,acr,rbr}   parsers, one crate per format
sde-core                                session model; wraps the telemetry parsers
sde-setup                               setup model, diff, saving changes, per-sim adapters
sde-assistant                           questions to a language model, checked setup changes
sde-workbook  sde-analysis  sde-gis     setup development, analysis, maps
sde-viz                                 car pose and its 2D drawings
sde-cli       sde-app                   command line tools, Slint GUI
```

### Modularity

- Only `sde-app` depends on Slint. Every other crate is UI-free and usable alone.
- Format crates are leaf dependencies: they never depend on `sde-core`,
  `sde-setup` or anything above.
- A format crate returns what the file says. State shared across formats, such as
  laps, belongs in `sde-core`; fixing one format's bad data belongs in its crate.
- Per-sim setup adapters live in `sde-setup` and read the format crates' types.
- Only `sde-assistant` uses the network: when the user asks a question, and to list
  the models of a local server the user chose.
- `sde-core` does not know about replays; `sde-app` pairs a session with one.
- Arithmetic belongs in Rust, not in `.slint` markup.

### Car pose

`sde-viz` turns logged channels into a `CarPose`: position, yaw, steer angle, travel
at four wheels, roll, pitch and camber change. It is geometry, not a physics simulation:

```
roll  = atan2((FR + RR)/2 - (FL + RL)/2, track width)   positive leans right
pitch = atan2((RL + RR)/2 - (FL + FR)/2, wheelbase)     positive is nose up
```

Travel is in compression, relative to the car standing still. Roll and pitch are
estimates: tyre deflection and road slope are not in them, and track width and
wheelbase are generic until set per car.

Camber is used as recorded when a channel has data. No game provides that yet, so it
is estimated as a change from standing still: travel on a typical strut suspension,
the layout RBR uses, plus the axle's lean. RBR is the reference for what a game may
provide; a new source needs only a channel name in `sde-analysis`. The crate stays UI-free; a 3D view would be
a separate render module.

### Conventions

- **Balance:** positive is understeer, in measured data and driver feedback.
- **Time delta:** other minus reference; positive means the other run is slower.
- **Timecodes:** milliseconds. RSF countdown samples are negative.
- **Derived distance** is integrated from speed. Label it, and do not treat it as a
  stage position.
- Never invent a unit, range or enum label the data does not confirm.

## UI principles

1. One responsive window; docks reflow. No floating windows.
2. Saved views rearrange the same worksheet; they are not separate screens.
3. Distance is the primary comparison axis; time is the alternative.
4. The unit is a run. Show laps only when the session has them.
5. Indicators show engineering signals, not only raw channel values.
6. Show curated metadata first. Hide empty fields; keep the full list reachable.
7. The track map takes any overlay: pedals, ABS/TC, corners, pacenotes.
8. Show a performance difference next to what changed in the setup.
9. Light and dark themes, one shared palette, numbers and sparklines over gauges.

## House rules

- Work on a branch, never directly on `main`.
- Tests that need real captures read the gitignored `.sample-data/` and return early
  when it is absent. Never commit captures or game assets.
