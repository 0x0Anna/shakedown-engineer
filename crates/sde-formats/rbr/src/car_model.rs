//! The size and outer panels of an installed car, from its `.sgc` model.
//!
//! Only what a simple drawing needs is read: the wheels, and the triangles of
//! the body, wing and windows. The layout was worked out from the models of
//! eleven cars (see `docs/FORMATS.md`), so everything is checked, and a model
//! that does not fit gives `None` rather than a wrong car.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use crate::Ini;

/// Millimetres: to the car's right, up from the ground, and ahead of the rear
/// axle.
pub type Point = [f64; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Body,
    Wing,
    Windscreen,
    RearWindow,
    /// On the car's right.
    RightWindow,
    LeftWindow,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub kind: PanelKind,
    pub triangles: Vec<[Point; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CarModel {
    pub front_track_mm: f64,
    pub rear_track_mm: f64,
    pub wheelbase_mm: f64,
    pub wheel_radius_mm: f64,
    pub wheel_width_mm: f64,
    pub panels: Vec<Panel>,
}

/// The car's name in the file name of an NGP recording, such as
/// `telemetry-NGP-Car_6-Skoda Fabia RS Rally2-Stage_410-....ld`. The
/// recording itself does not have it.
#[must_use]
pub fn car_name_in_recording(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?.strip_prefix("telemetry-NGP-")?;
    let (_slot, rest) = name.strip_prefix("Car_")?.split_once('-')?;
    let car = &rest[..rest.rfind("-Stage_")?];
    (!car.is_empty()).then_some(car)
}

/// The install a recording lies in, if it is still where NGP wrote it.
#[must_use]
pub fn install_root_of(recording: &Path) -> Option<&Path> {
    let root = recording.ancestors().nth(4)?;
    root.join("RichardBurnsRally.ini").is_file().then_some(root)
}

/// The model of the car called `name`, if it is in one of the install's car
/// slots. Slots change with every car installed, so the name decides.
#[must_use]
pub fn find_model(root: &Path, name: &str) -> Option<PathBuf> {
    let bytes = std::fs::read(root.join("Cars").join("Cars.ini")).ok()?;
    let ini = Ini::parse(&String::from_utf8_lossy(&bytes));
    let unquoted = |section: &str, key| Some(ini.get(section, key)?.trim_matches('"').trim());
    let file = (0..100)
        .map(|slot| format!("Car{slot:02}"))
        .find(|s| unquoted(s, "CarName").is_some_and(|n| n.eq_ignore_ascii_case(name.trim())))
        .and_then(|s| unquoted(&s, "FileName").map(|f| f.replace('\\', "/")))?;
    let file = PathBuf::from(file);
    let inside = file.components().all(|c| matches!(c, Component::Normal(_)));
    inside.then(|| root.join(file))
}

/// Larger than any car, and small enough to read without a pause.
const MAX_MODEL_BYTES: u64 = 256 * 1024 * 1024;

/// `None` if the file cannot be read or does not have the expected layout.
#[must_use]
pub fn read_model(path: &Path) -> Option<CarModel> {
    if std::fs::metadata(path).ok()?.len() > MAX_MODEL_BYTES {
        return None;
    }
    parse_model(&std::fs::read(path).ok()?)
}

/// Three rows of a rotation (and scale) with the translation last.
type Matrix = [[f64; 4]; 3];
const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 4]; 3];
    for (row, from) in out.iter_mut().zip(a) {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| from[k] * b[k][j]).sum();
        }
        row[3] += from[3];
    }
    out
}

fn moved(m: &Matrix, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2] + m[r][3])
}

/// A turn by `angle` about the unit vector `axis`, then a shift.
fn turn_and_shift(angle: f64, [x, y, z]: [f64; 3], shift: [f64; 3]) -> Matrix {
    let (s, c) = angle.sin_cos();
    let t = 1.0 - c;
    [
        [
            t * x * x + c,
            t * x * y - s * z,
            t * x * z + s * y,
            shift[0],
        ],
        [
            t * x * y + s * z,
            t * y * y + c,
            t * y * z - s * x,
            shift[1],
        ],
        [
            t * x * z - s * y,
            t * y * z + s * x,
            t * z * z + c,
            shift[2],
        ],
    ]
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

fn floats_at<const N: usize>(data: &[u8], at: usize) -> Option<[f64; N]> {
    let mut out = [0.0; N];
    for (i, value) in out.iter_mut().enumerate() {
        let float = f32::from_bits(u32_at(data, at + 4 * i)?);
        *value = Some(f64::from(float)).filter(|v| v.is_finite())?;
    }
    Some(out)
}

/// One named record. `body` is where its fields start, after the name.
struct Record<'a> {
    name: &'a str,
    size: usize,
    body: usize,
}

/// Every record's header ends in a 1, the record's size, and its name.
fn records(data: &[u8]) -> impl Iterator<Item = Record<'_>> {
    const LONGEST_NAME: usize = 48;
    let starts = data.windows(8).enumerate();
    let starts = starts.filter(|(_, w)| w[..7] == [0, 0, 0, 1, 0, 0, 0]);
    starts.filter_map(|(i, _)| {
        let size = u32_at(data, i + 7)? as usize;
        let rest = data.get(i + 11..)?;
        let length = rest.iter().take(LONGEST_NAME).position(|&b| b == 0)?;
        let name = std::str::from_utf8(&rest[..length]).ok()?;
        let plain = |c: char| c.is_ascii_alphanumeric() || "_ .".contains(c);
        let named = name.starts_with(|c: char| c.is_ascii_alphabetic()) && name.chars().all(plain);
        named.then_some(Record {
            name,
            size,
            body: i + 12 + length,
        })
    })
}

struct Node {
    parent: u32,
    place: Matrix,
}

/// Where a node is in the car, through all its parents.
fn world(nodes: &HashMap<u32, Node>, mut id: u32) -> Matrix {
    let mut place = IDENTITY;
    // Deeper than any model; ends a loop in a damaged one.
    for _ in 0..32 {
        let Some(node) = nodes.get(&id) else { break };
        place = product(&node.place, &place);
        id = node.parent;
    }
    place
}

struct Mesh {
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[usize; 3]>,
}

/// The mesh whose fields start at `at`, in the car's coordinates.
fn read_mesh(data: &[u8], at: usize, nodes: &HashMap<u32, Node>) -> Option<Mesh> {
    const VERTEX_BYTES: usize = 24;
    const HAS_COLOURS: u32 = 16;
    let [x, y, z, angle, ax, ay, az] = floats_at(data, at + 8)?;
    let own = turn_and_shift(angle, [ax, ay, az], [x, y, z]);
    let place = product(&world(nodes, u32_at(data, at)?), &own);
    let count = u32_at(data, at + 136)? as usize;
    let flags = u32_at(data, at + 140)?;
    // Triangles have 16-bit corners.
    if !(3..=0x1_0000).contains(&count) {
        return None;
    }
    let first = at + 144;
    let vertices = (0..count)
        .map(|i| {
            let v = moved(&place, floats_at(data, first + i * VERTEX_BYTES)?);
            // No car is this large, so this is not a vertex.
            v.iter().all(|c| c.abs() < 10.0).then_some(v)
        })
        .collect::<Option<Vec<_>>>()?;
    let colours = if flags & HAS_COLOURS == 0 { 0 } else { 4 };
    let after = first + count * (VERTEX_BYTES + 8 + colours);
    let corners = 3 * u32_at(data, after)? as usize;
    let indices = data.get(after + 4..)?.get(..corners.checked_mul(2)?)?;
    let triangles = indices
        .as_chunks::<6>()
        .0
        .iter()
        .map(|t| {
            let corner = |i| usize::from(u16::from_le_bytes([t[i], t[i + 1]]));
            let triangle = [corner(0), corner(2), corner(4)];
            triangle.iter().all(|&c| c < count).then_some(triangle)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Mesh {
        vertices,
        triangles,
    })
}

fn panel_kind(name: &str) -> Option<PanelKind> {
    let part = name.strip_prefix("e_")?;
    Some(match part {
        "window_f" => PanelKind::Windscreen,
        "window_b" => PanelKind::RearWindow,
        "window_lf" | "window_lb" => PanelKind::LeftWindow,
        "window_rf" | "window_rb" => PanelKind::RightWindow,
        "wing" => PanelKind::Wing,
        "body" | "body_a" | "body_b" | "bonnet" | "intakeroof" => PanelKind::Body,
        _ if part.starts_with("bumper_") || part.starts_with("door") => PanelKind::Body,
        _ => return None,
    })
}

/// Smallest and largest `axis` coordinate.
fn extent(mesh: &Mesh, axis: usize) -> (f64, f64) {
    let values = mesh.vertices.iter().map(|v| v[axis]);
    values.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), v| {
        (low.min(v), high.max(v))
    })
}

fn parse_model(data: &[u8]) -> Option<CarModel> {
    /// Fields of a node without a mesh, after its name.
    const NODE_BYTES: usize = 56;
    // The first characters of every model; a different first line means a
    // different format.
    if !data.starts_with(b"|-|3<|&3|") {
        return None;
    }
    let mut nodes = HashMap::new();
    let mut meshes = Vec::new();
    for record in records(data) {
        let fields = record.size.saturating_sub(record.name.len() + 1);
        if fields == NODE_BYTES || fields == NODE_BYTES + 4 {
            let id = u32_at(data, record.body).zip(u32_at(data, record.body + 4));
            let place = floats_at::<12>(data, record.body + 8);
            if let Some(((id, parent), m)) = id.zip(place) {
                let place = [0, 4, 8].map(|i| [m[i], m[i + 1], m[i + 2], m[i + 3]]);
                nodes.entry(id).or_insert(Node { parent, place });
            }
        } else if fields > NODE_BYTES + 4 {
            meshes.push((record.name, record.body));
        }
    }

    // Tyres hardly differ between surfaces, and gravel ones are in between.
    let wheel = |corner: &str| {
        let name = format!("e_wheel_gravel_{corner}");
        let (_, at) = meshes.iter().find(|(n, _)| *n == name)?;
        let mesh = read_mesh(data, *at, &nodes)?;
        let [x, y, z] = [0, 1, 2].map(|axis| extent(&mesh, axis));
        let middle = [x, y, z].map(|(low, high)| f64::midpoint(low, high));
        Some((middle, (y.1 - y.0) / 2.0, x.1 - x.0))
    };
    let (left_front, radius, width) = wheel("lf")?;
    let (right_front, ..) = wheel("rf")?;
    let (left_rear, ..) = wheel("lb")?;
    let (right_rear, ..) = wheel("rb")?;
    // The model has left, up and backwards positive, in metres.
    let average = |axis: usize, a: [f64; 3], b: [f64; 3]| f64::midpoint(a[axis], b[axis]);
    let rear_axle = average(2, left_rear, right_rear);
    let hubs = f64::midpoint(
        average(1, left_front, right_front),
        average(1, left_rear, right_rear),
    );
    let to_car = |[x, y, z]: [f64; 3]| {
        [-x, y - (hubs - radius), rear_axle - z].map(|metres| metres * 1000.0)
    };
    let mut model = CarModel {
        front_track_mm: (left_front[0] - right_front[0]) * 1000.0,
        rear_track_mm: (left_rear[0] - right_rear[0]) * 1000.0,
        wheelbase_mm: (rear_axle - average(2, left_front, right_front)) * 1000.0,
        wheel_radius_mm: radius * 1000.0,
        wheel_width_mm: width * 1000.0,
        panels: Vec::new(),
    };
    for (name, at) in &meshes {
        let Some(kind) = panel_kind(name) else {
            continue;
        };
        let mesh = read_mesh(data, *at, &nodes)?;
        let vertices: Vec<Point> = mesh.vertices.into_iter().map(to_car).collect();
        let triangles = mesh.triangles.into_iter();
        model.panels.push(Panel {
            kind,
            triangles: triangles.map(|t| t.map(|i| vertices[i])).collect(),
        });
    }
    let has_body = model.panels.iter().any(|p| p.kind == PanelKind::Body);
    let plausible = has_body
        && (2000.0..3200.0).contains(&model.wheelbase_mm)
        && (1200.0..1900.0).contains(&model.front_track_mm)
        && (1200.0..1900.0).contains(&model.rear_track_mm)
        && (250.0..400.0).contains(&model.wheel_radius_mm)
        && (100.0..350.0).contains(&model.wheel_width_mm);
    plausible.then_some(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(out: &mut Vec<u8>, name: &str, fields: &[u8]) {
        out.extend([12u32, 0, 1].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(1u32.to_le_bytes());
        out.extend(((name.len() + 1 + fields.len()) as u32).to_le_bytes());
        out.extend(name.as_bytes());
        out.push(0);
        out.extend(fields);
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn node(out: &mut Vec<u8>, id: u32, parent: u32, name: &str, [x, y, z]: [f32; 3]) {
        let mut fields = [id.to_le_bytes(), parent.to_le_bytes()].concat();
        fields.extend(floats(&[
            1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z,
        ]));
        record(out, name, &fields);
    }

    /// Two triangles across the box `half` either side of the node.
    fn mesh(out: &mut Vec<u8>, id: u32, name: &str, shift: [f32; 3], half: [f32; 3], corner: u16) {
        let mut fields = [id.to_le_bytes(), 0u32.to_le_bytes()].concat();
        fields.extend(floats(&shift));
        fields.extend(floats(&[0.0, 1.0, 0.0, 0.0]));
        fields.resize(136, 0);
        fields.extend([4u32, 23].iter().flat_map(|v| v.to_le_bytes()));
        let [x, y, z] = half;
        for v in [[-x, -y, -z], [x, y, z], [-x, y, z], [x, -y, -z]] {
            fields.extend(floats(&v));
            fields.extend([0; 12]);
        }
        fields.extend([0; 4 * 12]);
        fields.extend(2u32.to_le_bytes());
        fields.extend(
            [0, 1, 2, 0, 1, corner]
                .iter()
                .flat_map(|i: &u16| i.to_le_bytes()),
        );
        record(out, name, &fields);
    }

    /// A made-up car: 1600 mm track, 2500 mm wheelbase, 300 mm wheels.
    fn car(corner: u16) -> Vec<u8> {
        let mut out = b"|-|3<|&3|-|".to_vec();
        node(&mut out, 1, 0, "Scene Root", [0.0, 0.0, 0.0]);
        node(&mut out, 2, 1, "chassis", [0.0, 0.2, -1.0]);
        let wheels = [
            ("lf", 0.8, -1.5),
            ("rf", -0.8, -1.5),
            ("lb", 0.8, 1.0),
            ("rb", -0.8, 1.0),
        ];
        for (id, (name, x, z)) in (10..).zip(wheels) {
            node(
                &mut out,
                id,
                2,
                &format!("e_wheel_gravel_{name}"),
                [x, 0.0, z],
            );
        }
        node(&mut out, 20, 2, "e_body", [0.0, 0.5, 0.0]);
        for (id, (name, ..)) in (10..).zip(wheels) {
            let name = format!("e_wheel_gravel_{name}");
            mesh(&mut out, id, &name, [0.0; 3], [0.1, 0.3, 0.3], 3);
        }
        mesh(
            &mut out,
            20,
            "e_body",
            [0.0, 0.1, 0.0],
            [0.9, 0.5, 2.0],
            corner,
        );
        out
    }

    #[test]
    fn a_model_gives_dimensions_and_panels_in_the_cars_own_axes() {
        let model = parse_model(&car(3)).unwrap();
        let near = |a: f64, b: f64| assert!((a - b).abs() < 0.01, "{a} is not {b}");
        near(model.front_track_mm, 1600.0);
        near(model.rear_track_mm, 1600.0);
        near(model.wheelbase_mm, 2500.0);
        near(model.wheel_radius_mm, 300.0);
        near(model.wheel_width_mm, 200.0);
        let [body] = model.panels.as_slice() else {
            panic!("{:?}", model.panels)
        };
        assert_eq!((body.kind, body.triangles.len()), (PanelKind::Body, 2));
        // Left, low and to the front: hubs at 0.2, body at 0.2 + 0.5 + 0.1.
        let [right, up, ahead] = body.triangles[0][1];
        near(right, -900.0);
        near(up, 1400.0);
        near(ahead, -1000.0);
    }

    #[test]
    fn a_damaged_model_gives_nothing_and_does_not_panic() {
        assert!(parse_model(&car(4)).is_none(), "corner out of range");
        assert!(parse_model(b"").is_none());
        let whole = car(3);
        for length in 0..whole.len() {
            assert!(parse_model(&whole[..length]).is_none(), "{length}");
        }
        for at in (0..whole.len()).step_by(3) {
            let mut damaged = whole.clone();
            damaged[at] ^= 0xff;
            let _ = parse_model(&damaged);
        }
    }

    #[test]
    fn a_recording_is_matched_to_its_car_by_name() {
        let name = "telemetry-NGP-Car_6-Skoda Fabia RS Rally2-Stage_410-12_29_2026 1_34_43 AM.ld";
        let car = car_name_in_recording(Path::new(name));
        assert_eq!(car, Some("Skoda Fabia RS Rally2"));
        assert_eq!(car_name_in_recording(Path::new("lap.ld")), None);
        assert_eq!(
            car_name_in_recording(Path::new("telemetry-NGP-Car_6-Stage_1.ld")),
            None
        );

        let root = std::env::temp_dir().join(format!("sde-rbr-cars-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Cars")).unwrap();
        std::fs::write(
            root.join("Cars").join("Cars.ini"),
            "[Car05]\r\nFileName = \"Cars\\a\\a.sgc\"\r\n[Car06]\r\nCarName = Skoda Fabia RS Rally2\r\n\
             FileName = \"Cars\\fabia\\f.sgc\"\r\n[Car07]\r\nCarName = Out\r\nFileName = \"..\\x.sgc\"\r\n",
        )
        .unwrap();
        let expected = root.join("Cars").join("fabia").join("f.sgc");
        assert_eq!(find_model(&root, "skoda fabia rs rally2"), Some(expected));
        assert_eq!(find_model(&root, "Other"), None);
        assert_eq!(find_model(&root, "Out"), None, "outside the install");

        let recording = root.join("Plugins/NGP/telemetry").join(name);
        assert_eq!(install_root_of(&recording), None);
        std::fs::write(root.join("RichardBurnsRally.ini"), "").unwrap();
        assert_eq!(install_root_of(&recording), Some(root.as_path()));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
