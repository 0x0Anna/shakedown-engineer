# Format reference

Layouts and pitfalls confirmed against real files or a reference parser. All
binary formats are little-endian. Byte offsets are relative to the record.

Reference parser for ported formats:
[TrackDataAnalysis](https://github.com/racer-coder/TrackDataAnalysis) (TDA, MIT).
[ldparser](https://github.com/gotzl/ldparser) (GPL-3.0) is a cross-check only.

## MoTeC `.ld`

The file header points to a linked list of channel records.

| Offset | Type | Field |
|---|---|---|
| 0 | u32 | previous record |
| 4 | u32 | next record |
| 8 | u32 | sample data, absolute file offset |
| 12 | u32 | sample count |
| 16 | u16 | unknown |
| 18 | u16 | element type: 0, 3, 5 = integer; 7 = float |
| 20 | u16 | element size in bytes |
| 22 | u16 | sample rate, Hz |
| 24 | i16 | offset ("shift") |
| 26 | i16 | mul |
| 28 | i16 | scale |
| 30 | i16 | dec_pts |
| 32 | 32 bytes | name, NUL-padded |
| 64 | 8 bytes | short name |
| 72 | 12 bytes | unit |

### Conversion formula

`value = raw * mul / (scale * 10^dec_pts) + offset`

This is TDA's formula. ldparser's differs when `offset != 0`; do not use it.
Untested on real data, since every file seen has `offset == 0`.

### Laps and units

- Laps come from the `Beacon` or `LAP_BEACON` channel. Assetto Corsa Competizione
  leaves that channel at zero and writes laps to a `.ldx` XML file with the same
  stem (`<MarkerGroup Name="Beacons">`, times in µs), which takes priority.
- ACC writes no units at all. When every unit in a file is blank, channels are
  treated as continuous unless the name marks a state (`GEAR`, `BEACON`, `ABS`,
  `TC`, `DRS`, `FLAG`).

## iRacing `.ibt`

The variable headers, session YAML and sample buffer follow the header in that
order. Read their positions from the header.

| Offset | Type | Header field |
|---|---|---|
| 8 | i32 | tick rate, Hz |
| 16, 20 | i32 | session YAML length, offset |
| 24, 28 | i32 | variable count, variable header offset |
| 32, 36 | i32 | buffer count (only buffer 0 is read), record length |
| 52 | i32 | sample buffer offset |
| 112 | u32 | session start, Unix time |
| 120, 128 | f64 | session start and end, s |
| 136, 140 | i32 | lap count, record count |

| Offset | Type | Variable header field (144 bytes) |
|---|---|---|
| 0 | i32 | type: 0 char, 1 bool, 2 i32, 3 u32 bitfield, 4 f32, 5 f64 |
| 4 | i32 | offset within a record |
| 8 | i32 | array length; only element 0 is read |
| 16 | 32 bytes | name |
| 48 | 64 bytes | description |
| 112 | 32 bytes | unit |

- Sample `i` is at `buffer + i * record_length + offset`; its time is
  `i * 1000 / tick_rate` ms.
- Unit `%` is stored as 0..1 and multiplied by 100.
- `Lat`, `Lon` and `Alt` are 0 without a GPS lock; `sde-ibt` filters those samples.
- Every change of `Lap` is a boundary, including a drop to 0: the counter resets at
  a rallycross start. This differs from TDA on purpose. The crossing time is
  computed back from `LapDist` and `Speed`; `LapDist` resets each lap.
- A Joker lap counts as a normal lap.
- The YAML can be Latin-1, so non-ASCII names may come out garbled.

## shtep `.tsv`

Written by the companion SimHub plugin; its `SCHEMA.md` is the specification.
A `.tsv` plus a `.meta.json`. Units come from column name suffixes. Newer schema
versions are refused. Discontinuities and rewinds are parsed but not used yet.
Tested only with a hand-written fixture.

## RBR / RallySimFans

### Install layout

Relative to the install root; each path can be overridden.

| What | Path |
|---|---|
| Telemetry (`.ld`, `.tsv`) | `Plugins\NGP\telemetry\` |
| Recorded fields | `Plugins\NGP\Telemetry.ini` |
| Recording switch, `telemetryTics` | `RichardBurnsRally.ini`, `[NGP]` |
| Replays (`.rpl`, `.ini`) | `Replays\` |
| Setups (`.lsp`) | `SavedGames\<CarPhysicsFolder>\` |
| Pacenotes | `Plugins\Pacenote\` |
| Car data | `rsfdata\cars\` |
| Stage data | `Maps\` |
| Launcher settings | `RallySimFans.ini`, `rallysimfans_personal.ini` |

### Telemetry

- RSF converts NGP's `.tsv` to MoTeC `.ld`, which `sde-motec` reads. The columns
  recorded are configurable.
- `brakeDiskTemp`, `brakeDiskLayerTemp` and `brakeWear` are integers scaled by 10^6
  while the file declares no scaling. They are corrected by name, because true
  integers use the same type.
- The declared 144 Hz sample rate is right. Do not derive time from `raceTime`: it
  is 0 in the countdown, jumps 35 s per recovery, and stops at the finish while
  recording continues for about 20 s. It is used only to set t = 0 at the stage
  start and to detect penalties.
- `vecLinearAccelerationCar.x` is positive to the left and `.y` to the rear, in
  m/s^2. They match the driven path on two recordings (NGP 6 on tarmac, NGP 7 on
  snow; correlation above 0.97, scale within 4%). Impacts read in the thousands
  for a moment, so the g-g scope drops anything over 6 g. The analysis reports do
  not use them. `vecRelativeLinearAcceleration.*` is unchecked.
- `steering` is positive to the right on the same two recordings.
- The car is named only in the file name:
  `telemetry-NGP-Car_<slot>-<CarName>-Stage_<id>-<date>`.
- The `.tsv` also has `totalSteps`, `stage`, `car` and `utcSystemTime`, and names
  longer than the 32 characters `.ld` keeps.

- `LF|RF|LB|RB.deflection` is the length of the strut in metres, so it falls in
  compression. `position.x|y|z` is in metres with Z up. `yaw` is in radians, clockwise
  from the car's rearward Y axis. RBR logs no camber. These meanings come from other
  programs' descriptions; check them against a capture.

### Car models

`Cars\Cars.ini` gives each slot's `CarName` and `.sgc` model (`FileName`, relative
to the install root). The game's own cars have no `CarName`. `sde_rbr::car_model`
reads the wheels and outer panels, checked against the eleven models of one install.
Models belong to their authors: read them from the user's install and never
commit or redistribute them, or drawings made from them.

- Named records: `01 00 00 00`, a `u32` size, then a NUL-terminated name. The size
  counts the name and what follows it. All values are little-endian.
- A record with 56 or 60 bytes after the name is a node: `u32` id, `u32` parent id,
  and a 3x4 matrix of `f32` in rows, translation last.
- A longer one is that node's mesh: `u32` id, `u32` parent id, `f32` shift (3), angle,
  and axis (3), to apply before the node's matrix. At 112: centre and half size of
  its box; at 136: `u32` vertex count and `u32` flags. Vertices start at 144, with
  position and normal (6 `f32`), followed by a pair of `f32` texture coordinates
  each, 4 colour bytes each if flag 16 is set, a `u32` triangle count, and three
  `u16` corners per triangle.
- Metres; X to the left, Y up, Z to the rear. `e_` parts are the exterior, and
  `e_wheel_<gravel|snow|tarmac>_<lf|rf|lb|rb>` the wheels.

### Replay `.ini`

Plain INI: stage, car, setup file, finish time, tyres, weather, surface, versions.
`[RunkiSpots]` lists recoveries, 35 s each. Subtract them before comparing runs.

A replay and its telemetry share no name. The telemetry file was written 6 s and
41 s after the replay in two captures; runs were 7 minutes apart. Matching uses the
nearest file time within 180 s.

### Setup `.lsp`

S-expressions: 16 sections, 274 entries in the captures.

- Each section repeats its keys without values at the end; skip those.
- `vecTopMountPosition` has three values. Trailing NUL bytes can occur.
- Confirmed units: N/m, Pa, Ns/m, Nm, m. Angles and ratios are left without units.

### Not parsed yet

- **`.rpl`:** checksum at 0, length 4, version 8, driver 12 (16 bytes), map ID 28, car
  slot 32. Contains the setup sheet as text. The body has 32-byte frames with XYZ
  as f32 at frame + 8; the frame phase shifts in places, and five floats are unknown.
- **Pacenotes `.ini`:** use `type & 0xFFFF`, since the high half can be corrupt. Skip
  entries with `flag = 0`. One call can consist of several entries.

## Assetto Corsa Rally

### Telemetry CSV

From `acr_export --csv` in `acr_telemetry`; about 196 channels, game version 0.7.

- Axes are Y-up: `g_force_x` lateral, `g_force_y` vertical, `g_force_z` longitudinal.
- Always zero: damage, tyre wear, tyre zone temperatures, ride height, TC,
  `abs_in_action`, engine brake, camber. Tyre core temperature stays near ambient.
  Handbrake is not logged.
- `abs` is a 0/1 flag. Brake temperature, wheel load and slip, suspension travel
  and tyre forces carry signal.
- Old exports have wrong unit labels: temperatures are K, suspension travel m, slip
  angle rad. Labels are passed through unchanged.
- `distance_traveled` is present only when the exporter could align it.

### Saved setups

`CarSetupsDataSaveSlot.sav` is an Unreal GVAS file with an undocumented payload,
decoded from one 0.7 save (4 cars, 8 setups). It holds saved setups only. A game
update can change it; the parser reports an error rather than guessing. Confirmed
units: tyre pressure psi, master cylinder mm.

Two things matter for writing it. The `u32` right after the string
`CarSetupsSaveGameData` is the number of bytes that follow that field. The nine
bytes before a setup's name are the head of an Unreal `FText`: `u32` flags (0x02
or 0x12 seen), `0xff`, `u32` 1.

The save also holds values the driver cannot change, and does not mark them. On the
Fabia RS Rally2 the game offers no choice of brake disc or caliper, only of pad
compound; a 355 mm disc written to a Sweden setup was shown as 300 mm. The Hyundai i20 N Rally2 is
the same. Other cars do offer discs and calipers, within two limits: the large discs are
for tarmac only (the Peugeot 206 has 370 mm in Monte Carlo, 295 and 305 mm in Greece and
Sweden), and pads go with the caliper (17 calipers seen, each with one type of pads). The
surface stored with a setup is often missing, and says gravel for one made in Monte Carlo.

The game rounds numbers to steps the save does not state. On the Fabia, rebound saved as
3850 and 3150 was shown as 3750 and 3250 Ns/m, so steps of 250. Steps differ by car: the
Hyundai i20 N Rally2 has damper values that are multiples of 125 but not of 250.
