# Project plan

Shakedown Engineer is a rally race engineer's tool. Its output is a **tuned setup
per car, stage, surface and condition, together with driver feedback**. Telemetry
analysis, run comparison and maps are evidence for setup decisions.

Target sims: Richard Burns Rally (NGP / RallySimFans) and Assetto Corsa Rally
first; Dirt Rally and EA WRC later.

File layouts and data pitfalls are in [`docs/FORMATS.md`](./docs/FORMATS.md).

## Status

*Updated 2026-12-30. Update this section when it stops being true.*

| Area | Crate | State |
|---|---|---|
| Telemetry: MoTeC `.ld`, iRacing `.ibt`, shtep `.tsv`, AC Rally CSV | `sde-formats/*` | Done |
| Session model, laps, stage detection, run comparison, math channels, CSV export | `sde-core` | Done; stage detection, run comparison and CSV export of a session have no screen |
| Setup model, diff, saving changes, RBR and AC Rally adapters | `sde-setup` | Done; saved setups load in both games |
| Setup revisions, runs, driver feedback, coverage, service sheet | `sde-workbook` | Library done, no screen |
| Dampers, ABS/TC, brakes, tyres, balance, airtime, report | `sde-analysis` | Done; comparing two reports has no screen |
| Questions to Claude, OpenAI, OpenRouter, a local model or a custom server, recommended setup changes | `sde-assistant` | Done; tried with local models in LM Studio and llama.cpp, and with a short question to free models on OpenRouter; the others only against stand-ins |
| Track path, corners, overlays, GeoJSON, ground meshes | `sde-gis` | Done; corners and overlays have no screen |
| Stage ground: RBR `.col` and `.trk`, AC Rally's collision meshes | `sde-formats/rbr`, `sde-formats/acr` | Done; protected RBR stages are left alone, and no modded AC Rally stage has been tried |
| Car pose from logged data, on the slope of the road, lifted wheels, 2D views, 3D view on the stage's ground, elevation profile | `sde-viz` | Done; what is left is under "Car on the ground" |
| Graph worksheets, lap comparison, playback, collapsible panels, analysis, setup, assistant, stage map with elevation profile, car view, car on the road in 3D, reading AC Rally's stage ground from the game, RBR replay matching | `sde-app` | Done; known bugs are under "Fix first" |

### Fix first

Found by reading the code on 2026-12-30; none has been reproduced in the app yet.

1. Opening a recording drops a setup the user opened by hand, unless a replay brings one
   (`load_file` in `main.rs`). AC Rally has no replays, so there it always happens. The
   setup screens need this to work.
2. A recording that fails to load closes the open one, with its math channels and the
   assistant's talk. The setup stays on screen without its path, so the assistant refuses
   to save it ("Open a setup first.").
3. Recordings are read on the UI thread, so the window does not respond meanwhile. An AC
   Rally export can be 153 MB.
4. Comparing with a damaged `.lsp` does nothing and says nothing. The same file dialog
   does not offer `.sav`.

Order: `AppState` (see "Run comparison") with 1 and 2, then 3, then the run comparison screen. 4 can
wait.

### Next, in order

1. Run comparison screen: several runs of a stage, from different recordings, laid over each other.
   See "Run comparison" below. The layout of the map and car panel changes with it, see
   "Panels and wide screens".
2. Setup screens on `sde-workbook`: revisions, runs, feedback, coverage.
3. Stage list with photo and route map, linked to setups and recordings.
4. Personal bests beside a run.

"Car on the ground", below, is independent of these; most of it is done.

### Run comparison

One run is the reference, and any number of others are compared with it. Each has one color
everywhere. The libraries take runs from different sessions already (`sde_core::compare`,
`sde_viz::Replay`); the app compares only laps of the one recording it holds.

- **Choosing runs:** by stage and car, with date and time. Warn when runs are from different stages
  or cars, or when their distances do not match.
- **Map:** every run's line, and a marker per run turned the way the car points. Show or hide each.
  Follow a chosen run, with the map turned as it is now or with the direction of travel up. Color a line by a channel, such
  as speed or brake.
- **Vehicle view:** the same for every run at the cursor. Drawings (car, travel, roll, pitch, g-g)
  lie over each other in the run's color; numbers (tyre load and slip, travel, steering, speed, gear,
  rpm, pedals) stand side by side, with the difference from the reference.
- **Tyres at a glance:** a circle per wheel that grows with load, with load and slip in percent, to
  read during playback. RBR records no tyre load, slip or wheel speed: there the circle grows with
  `strutForce`, labelled as strut force, and slip is hidden. Compression is negative, and landings
  peak far above the rest (36,000 at the front left in one run), so limit the size.
- **Tyre temperature and pressure:** the circle's color is a heat map of temperature, with the pressure
  in psi beside it.
  - RBR: the outer ring is the surface (`treadTemperature`), the middle the carcass
    (`tyreTemperature`). `temperature` follows the pressure exactly, so it is probably the air inside.
    The eight `segmentData` temperatures around the tyre could color the ring piece by piece.
  - AC Rally fills only the core temperature, so the whole circle has one color. Grey if a recording
    has no usable temperature.
  - Colors from cold to hot: bright blue, light blue, yellow, orange, red, and black for extreme heat.
    Bright, because dark blue and black look alike. A light outline keeps a black tyre visible on the
    dark background.
  - One color range per game, shared by all runs shown. Show it, and let the user change it. In one
    run each, RBR's surface went from 55 to 86 °C and AC Rally's core from 4 to 17 °C. In two others
    the core went from 15 to 60 °C.
  - RBR's pressure is in Pa. `convert()` in `sde-analysis/src/channels.rs` has no case for it and would
    read it as kPa, 1000 times too high. Add it with a test before mapping `LF.pressure`.
- **Driver strip:** steering, pedals, gear and rpm together beside the map, not only in charts.
- **Charts:** a channel of every run over distance, with a dot per run, and the time delta.
- **Playback** in two modes: *same time*, which shows the gap on the road, and *same place*, which
  compares line and car at one point of the stage. The delta to the reference shows in both, as a
  colored badge that stays in view.
- **Analysis:** the reports of two runs side by side.
- **Scale:** a scale in metres on the map, so that the gap between cars and lines can be read when
  zoomed in.

Lines can only be laid over each other when both recordings have positions in the same game's world, or
GPS projected around one shared origin (now each recording has its own). A path estimated from speed and
heading drifts, so say so instead of showing it as a difference in line.

Start with the state: replace the single session in `AppState` with a list of runs, each with its own
session, car, setup and math channels. That also fixes 1 and 2 of "Fix first".

First version: open a second recording, and show both lines, both markers, speed of both over
distance, and the delta badge. The turning map, the tyre view and the rest follow.

### Panels and wide screens

The map and car panel is 352 px wide with fixed sizes, and stacks the stage map, elevation, 3D view, car,
suspension and g-forces in one column about 1,200 px high. On a wide screen of little height most of it
is scrolled away while there is room to the side. The other panels can be dragged wider, but not this one.

- Drag the panel wider, as the others, and let its drawings grow with it.
- Put its sections in two or more columns when it is wide enough, so that the map, the car and the
  g-forces can be seen together during playback.
- Drag the height of a section, such as the map's.
- Remember the sizes with the rest of the layout.

Design it together with the run comparison, whose lines, markers and vehicle views need that room.

Also for this round of polish:

- **Setup of older RBR practice runs.** RSF writes one replay `.ini` per stage for practice
  (`<driver>_rsf_practice_<id>.ini`) and overwrites it on each run, so only the latest run of a stage
  finds its setup. Hotlaps have a file each. Nothing else says which setup an older run used: remember
  it in the app when a run is opened while its `.ini` is still there, and otherwise offer the setups of
  the recording's car. Never show a guess as the setup that was driven.
- **Folders of the file dialogs.** They always start in RBR's folders. Start in those of the open
  recording's game (AC Rally's setups are in `%LOCALAPPDATA%\acr\Saved\SaveGames`), or else where a
  file of that kind was last opened.

### Car on the ground

Show the car as it lies on the road: slope, camber and height of the ground under each wheel, and
the road around it. Telemetry is enough for the car itself; stage files only add the surroundings.

Done:

- The car's recorded roll and pitch, and the slope and bank of the ground under it. In AC Rally the
  ground is measured at the tyres. In RBR it is worked out from the suspension, times a factor fitted
  to each recording: front and rear wheels pass over the same ground, so the right factor gives both
  the same slope there. On stage 434 slope is within 0.23 degrees of the mesh for 95% of each of
  four runs, and bank within 0.62.
- Wheels off the road, in AC Rally only.
- The path driven, as a strip in the 3D view and an elevation profile, on every stage.
- The stage's own ground around the car. RBR's is read from the install. AC Rally's has to be
  taken out of the game's packed files once per game version (1.1 GB, in
  `%LOCALAPPDATA%\sde-app\acr-stages`), which needs `retoc` and the Oodle library. Neither is shipped
  or downloaded; the user puts both in `%LOCALAPPDATA%\Programs\retoc`.
- The road in its own colour. No stage file says what is road, so `sde_gis::RoadSurface` takes the
  surfaces that lie under the path but hardly beside it. Where none stands out, as on gravel through
  gravel, all the ground looks the same.

Left, none of it urgent:

- Review the 3D view on more stages of both games. So far it has been checked on few recordings.
- Gravel beside a gravel road can count as road, as in places on Loutraki.
- Offer to clear the ground of older AC Rally versions, 1.1 GB each.
- Lifted wheels in RBR. The log has no contact points, but the mesh is there on readable stages.
- Check the fitted factor against a mesh for more cars than the Fiesta WRC.
- Try stages made with `acr-extrastages`.
- AC Rally's car models would need a mappings file made from the running game, so they come last.

Read stage files from the user's install only. Never commit or redistribute them, or meshes made from
them, and do not try to open protected ones.

### Upkeep

- Replace `async-openai` with direct `reqwest` calls: 22 fewer crates on Linux and about
  13 s less compile time. Its retries (429, 5xx, lost connections) must be rewritten and tested.
- Decide on `ring` instead of `aws-lc-rs`. Building `aws-lc-sys` takes 64 s, the slowest
  step of a clean build, but `ring` has no post-quantum key exchange.
- Replace `serde_yaml`, which is no longer maintained. Only `sde-ibt` uses it, for four fields.
- Ask Slint to make the `image` features of its compiler optional: they bring in about
  30 crates for AVIF.
- Put `diff_setups`, `compare_runs` and `track_map` in the release archives, which now
  hold only `sde-app` and `dump_channels`.
- Run the tests on real setup files in CI with synthetic ones (see "House rules").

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
- Circuit logger formats: XRK, VBOX, ADULOG, RUN, MLG. TrackDataAnalysis (MIT) has parsers to start from.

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
- `sde-app` remembers the RBR install root, the panel layout, the recordings opened last and the
  assistant's settings: no saved worksheets. Math channels are lost when another recording is opened.
- Telemetry and replays are matched by file time, or picked by hand.
- `.tsv` files are read as shtep only. NGP's own `.tsv`, which lies in the same folder as its `.ld`, does
  not open.
- Gaps and rewinds that a shtep file reports are read but not used.
- iRacing recordings show no car name.
- No `.ld` from MoTeC hardware has been tested; every file so far has `shift == 0`.
- RSF recordings of four cars load and give plausible reports. The fixed-point channel
  list still needs checking on gravel.

## Architecture

```
sde-formats/{motec,ibt,shtep,acr,rbr}   parsers, one crate per format
sde-core                                session model; wraps the telemetry parsers
sde-setup                               setup model, diff, saving changes, per-sim adapters
sde-assistant                           questions to a language model, checked setup changes
sde-workbook  sde-analysis  sde-gis     setup development, analysis, maps and ground
sde-viz                                 car pose, its 2D drawings and the 3D road view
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
  the models of a server the user chose (local, OpenRouter or custom).
- `sde-core` does not know about replays; `sde-app` pairs a session with one.
- Arithmetic belongs in Rust, not in `.slint` markup.

### Car pose

`sde-viz` turns logged channels into a `CarPose`: position, yaw, steer angle, travel
at four wheels, roll, pitch, camber change, and the ground. It is geometry, not a physics
simulation. The body on its wheels:

```
roll  = atan2((FR + RR)/2 - (FL + RL)/2, track width)   positive leans right
pitch = atan2((RL + RR)/2 - (FL + FR)/2, wheelbase)     positive is nose up
```

Travel is in compression, relative to the car standing still. These angles leave out tyres and
struts, so they are used as they are only when there is nothing better: AC Rally's body angle is
measured against the ground, and RBR's is these angles times a factor fitted to the recording. Track
width and wheelbase come from the car's model in RBR and from the contact points in AC Rally, and
are generic otherwise.

Against the horizon, the car's angles are as recorded, with the same signs. The ground is
the plane through the four tyre contact points in AC Rally. RBR records none, so there it is
the car's angles less those above. With the car on its roof the ground is not known.

`scene` draws the car on its road in 3D, to scale, as plain lines and shapes. It works on heights
on a 1 m grid, not on the triangles of the mesh, whose sizes vary too much to draw. The edges of the
road are looked up between the points of the grid.

Camber is used as recorded when a channel has data. No game provides that yet, so it
is estimated as a change from standing still: travel on a typical strut suspension,
the layout RBR uses, plus the axle's lean. RBR is the reference for what a game may
provide; a new source needs only a channel name in `sde-analysis`. The crate stays UI-free.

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
- `SDE_RBR_DIR` (an RBR install) turns on a test that reads some of its real stages. It writes
  nothing.
- `SDE_ACR_GROUND` (a folder of extracted AC Rally stages) turns on tests that read them, together with
  `SDE_ACR_RECORDINGS` (recordings on those stages) one that finds the stage of each. `SDE_ACR_GAME`
  (the game's folder) turns on one that runs a real import into a temporary folder. Use `--release`.
- Two tests that save real setups run only when told where to find them: `SDE_LSP_DIR` (a
  folder of `.lsp`) and `SDE_ACR_SAVE` (a `.sav`). They work on copies. CI sets neither, so run
  them before a change to how setups are saved.
