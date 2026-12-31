# Format reference

Layouts and pitfalls. The MoTeC and iRacing layouts come from
[TrackDataAnalysis](https://github.com/racer-coder/TrackDataAnalysis) (MIT) and were then checked
on real files; most of the rest was worked out from the files themselves. All binary formats are little-endian. Byte offsets are relative to
the record.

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

Parsers disagree on where the offset goes: this follows TrackDataAnalysis, while
[ldparser](https://github.com/gotzl/ldparser) adds it before multiplying by `mul`. No real file
has settled it, since every one seen has `offset == 0`.

A scale of 0 or an impossible `dec_pts` leaves nothing to divide by. Such samples are read as
missing (NaN) and keep their place.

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
  a rallycross start. The crossing time is computed back from `LapDist` and `Speed`;
  `LapDist` resets each lap.
- A Joker lap counts as a normal lap.
- The YAML can be Latin-1, so non-ASCII names may come out garbled.

## shtep `.tsv`

Written by the companion SimHub plugin; its `SCHEMA.md` is the specification.
A `.tsv` plus a `.meta.json`. Units come from column name suffixes. Newer schema
versions are refused. Discontinuities and rewinds are parsed but not used yet.
Tested only with a hand-written fixture.

Rows whose time is not a number or breaks the order are dropped, here and in AC Rally's CSV.
Values that are not finite are read as missing (NaN) and keep their place, so that channels
stay aligned.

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
| Setup limits | `rsfdata\cars\<CarPhysicsFolder>\r_gravel.lsp`, `r_snow.lsp`, `r_tarmac.lsp` |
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
  from the car's rearward Y axis. RBR logs no camber. Checked on two runs of the Mini JCW WRC:
  `yaw` is within 0.1 degrees (median) of the direction driven, and `strutForce`, negative in
  compression, falls with `deflection`.
- `roll` and `pitch` are the car's angles against the horizon, in radians without a unit
  label: roll positive with the left side up, pitch positive nose up. Checked against the
  collision mesh of stage 434 in three runs of one car: slope and bank of the mesh plus
  suspension travel explain 99% or more of both.
- The body leans more than strut travel alone gives: 1.18 to 1.21 times on four runs of the Fiesta
  WRC 2019, 1.16 on one of the Mini JCW WRC. In AC Rally it is 1.1 to 1.3 times for pitch.
- `position` is on the axes of the stage files. On that stage its height was 0.44 m above the
  mesh (0.40 to 0.48 m for 98% of samples).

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

### Stage files

In `Maps\`, as `track-<id>_<weather letter>.<ext>`, some in a folder per stage. `Tracks.ini`,
or `Tracks<id>.ini` in the stage's folder, gives the path. The id is in a recording's file name
(`-Stage_434-`); the weather letter is not, but the replay's `TrackSetting` seems to start with it
(`562M_...`, seen in one file). Metres, Z up, on the axes of `position`. Worked out from the files:
all 563 readable `.col` and all 775 `.trk` with content in one install parse.

The weather variants of a stage nearly always have the same mesh: 193 of 203 stages.

Some stages are protected: their `.col` and `.lbs` start with `01 a0 00 00` and are not readable
(212 of 775 in one install). Leave those alone. `.trk` is plain in all of them.

**`.trk`, the driveline:** `u32` 8, 3, 20, then the size of this part and the number of points. From
20, 32 bytes per point: position (3 `f32`), tangent (3 `f32`, not of unit length), distance along the
stage (`f32`) and one that is always 0. Points are mostly 10 to 20 m apart, but can be over 100 m.
Other data follows. It runs within 5 cm of the mesh on 546 of 563 stages and floats 0.2 to 0.35 m
above it on a few (331, 460, 461, 468, 474), so take height from the mesh.

**`.col`, the ground that cars drive on:**

- `OC7R`, `u32` 16, `u32` number of blocks (2 to 914), `u32` offset of a table with the offset of each
  block, all from the start of the file.
- From 0x10 there is a section with a tree over the blocks, two lists of level rectangles (possibly
  water) and a list of line segments beside the road. None of it is needed for the ground. The
  leaves of that tree hold leftovers in older stages, so use the table.
- Block: two `u32` (tag), `u32` vertex count, `u32` offset of the vertices (20) and `u32` offset of
  the tree, both from the start of the block. A vertex is 3 `f32`.
- Tree node, 32 bytes: centre and half size of its box (6 `f32`), `u32` count, `u32` offset from
  the start of the tree. Bit 0x200000 of the count only marks the root. Of the other bits, 0 means
  two child nodes side by side at the offset, and anything else a leaf with that many triangles there.
- Triangle, 18 bytes: three `u16` vertices, two `u16` that look like 15-bit colours, two `u8`
  materials (two layers), and 6 bytes that look like each corner's place in the material maps. All
  triangles lie inside the box of their leaf.
- Corners run clockwise seen from above. Walls, undersides, repeated triangles (up to 13%) and a few
  without area are included.

**`.mat`:** `u32` number of sets (9: dry, damp and wet, each new, normal and worn). A set is a
zero-terminated name, a `u32` number of maps, and per map `u32` width, `u32` height and the bytes,
16 x 16. The materials of `.col` count these maps. What the values mean is unknown. Checked on four
files; not read by any crate.

Stages in `RX_CONTENT\Tracks` use another format, not looked into.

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
- Always zero: damage, tyre wear, tyre zone temperatures, brake pressure, pad and disc life,
  ride height, TC, `abs_in_action`, engine brake, camber. Handbrake is not logged.
- `tyre_core_temp_*` starts at the air temperature and rises slowly: to about 60 °C in two
  recordings of 4 to 7 minutes, but only to 17 °C in one from Sweden.
- `abs` is a 0/1 flag. Brake temperature, wheel load and slip, suspension travel
  and tyre forces carry signal.
- Old exports have wrong unit labels: temperatures are K, suspension travel m, slip
  angle rad. Labels are passed through unchanged.
- `distance_traveled` is present only when the exporter could align it.
- `car_pos_*` in the `.ld` is the mean of the contact points of the wheels on the ground. Older exports
  have the car's own position there, or a mean that counts wheels in the air as zeros, which is
  hundreds of metres off. So the contact points are used where there are any.
- `roll` and `pitch` are the car's angles against the horizon in radians: roll positive with the
  *right* side up, the opposite of RBR, and pitch positive nose up.
- `tyre_contact_point_<wheel>_<axis>` (`tyre_contact_<axis>_<wheel>` in the `.ld`) is on the
  ground, also below a wheel that is off it. In two recordings the plane through the four points plus
  suspension travel explains 99.9% of pitch and 99% of roll. All zero before the car is
  placed, in menus, and for wheels far off the ground, as in a roll-over.
- `wheel_load_<wheel>` is exactly 0 for a wheel off the ground.
- The stage is not in the CSV or `.ld`. The `.json` that `acr_telemetry` writes beside some recordings
  has it as `track`. The app finds it by trying the contact points on the ground of every stage.
- `tyre_contact_normal_<wheel>_<axis>` is the ground's normal, typically within 1 degree of that
  plane.

### Stage ground

In `acr\Content\Paks`, as packages `DA_<Stage>BakedData<n>` in Unreal's IoStore containers, compressed
with Oodle. 12 stages in game 0.7. `retoc` 0.1.5 unpacks them to a `.uexp` with the meshes and a
`.uasset` with the names of the surface materials. Mods are in `Paks\~mods`, which `retoc` does not
search. The layout is in the comments of `sde-formats/acr/src/baked.rs`, and was documented first by
[acr-extrastages](https://github.com/cherrymcgerry/acr-extrastages).

- Metres, Y up, on the axes of the telemetry. Contact points lie on the triangles to within a few
  millimetres.
- Import entries in the `.uasset` have 32 bytes, with the index of the name at 20 and its number at 24.
- Triangle sizes run from 50 m to thousands on a few square metres.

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
