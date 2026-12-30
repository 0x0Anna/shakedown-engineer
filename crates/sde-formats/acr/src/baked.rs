//! AC Rally's ground: the collision meshes of one stage, from an extracted
//! `DA_<Stage>BakedData` package.
//!
//! The game keeps them in its packed files; [`crate::import`] has `retoc`
//! take them out as a `.uexp` with the data and a `.uasset` with the names.
//! The layout is the one documented by
//! [`acr-extrastages`](https://github.com/cherrymcgerry/acr-extrastages)
//! (MIT or Apache-2.0), for game 0.7 (Unreal 5.6):
//!
//! ```text
//! .uexp
//!   property header                        which fields follow
//!   i32 collider count, then per collider:
//!     property header
//!     0 Transform    property header, f64 rotation[4], translation[3], scale[3]
//!     1 Positions    i32 count, f32 x, y, z ...
//!     2 Colors       i32 count, f32 ...
//!     3 Indices      i32 count, u32 ...    three to a triangle
//!     4 PhysMaterial i32                   see `MaterialNames`
//!     5 Owner        two 8 byte names, FString
//!   more that is not read: boxes and capsules, data layers
//!   u32 0x9E2A83C1
//! ```
//!
//! A property header is a list of u16: bits 0-6 fields to skip, bit 7 whether
//! some of the fields are zero, bit 8 last one, bits 9-15 fields that follow.
//! After the list comes one bit for each field of the entries with bit 7 set.
//! A field whose bit is set is zero, and is not in the file.
//!
//! Positions are metres, Y up, in the world the telemetry uses:
//! `tyre_contact_point_*` lies on these triangles to within a few millimetres.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use crate::bytes::{Cursor, TextSpan};
use crate::AcrError;

/// First bytes of a `.uasset` and last of a `.uexp`.
const PACKAGE_TAG: u32 = 0x9E2A_83C1;
/// The largest stage of game 0.7 has 0.27 GB.
const MAX_MESH_BYTES: u64 = 2 << 30;
const MAX_NAMES_BYTES: u64 = 64 << 20;
/// Far more than any type in these files has.
const MAX_PROPERTIES: usize = 64;

/// The collision meshes of one stage.
///
/// Holds the file as it is, up to 0.27 GB, and decodes a collider's vertices
/// and triangles only when asked. Drop it once what is needed is taken out.
#[derive(Debug, Clone)]
pub struct StageMesh {
    data: Vec<u8>,
    colliders: Vec<Spans>,
}

/// Where the parts of one collider are in the file.
#[derive(Debug, Clone, Default)]
struct Spans {
    positions: Range<usize>,
    indices: Range<usize>,
    material: i32,
    owner: TextSpan,
    moved: bool,
}

/// One collision mesh: a piece of road or terrain, a wall, a gate.
#[derive(Debug, Clone, Copy)]
pub struct Collider<'a> {
    data: &'a [u8],
    spans: &'a Spans,
}

impl StageMesh {
    /// Read an extracted `DA_<Stage>BakedData*.uexp`.
    ///
    /// # Errors
    ///
    /// [`AcrError::Io`] if the file can't be read, [`AcrError::NotStageMesh`]
    /// if it isn't such a file, or was cut short, and
    /// [`AcrError::DamagedMesh`] if its contents do not add up.
    pub fn open(path: &Path) -> Result<Self, AcrError> {
        let data = read_limited(path, MAX_MESH_BYTES)?;
        Self::from_bytes(data, &file_name(path))
    }

    /// As [`Self::open`]. `file_name` is only used in error messages.
    ///
    /// # Errors
    ///
    /// See [`Self::open`].
    pub fn from_bytes(data: Vec<u8>, file_name: &str) -> Result<Self, AcrError> {
        if !data.ends_with(&PACKAGE_TAG.to_le_bytes()) {
            return Err(AcrError::NotStageMesh {
                file_name: file_name.to_string(),
                reason: "it does not end as an Unreal package does; it may be cut short",
            });
        }
        let mut cursor = Cursor::new(&data[..data.len() - 4]);
        let Some(colliders) = read_colliders(&mut cursor) else {
            return Err(AcrError::DamagedMesh {
                file_name: file_name.to_string(),
                offset: cursor.at,
            });
        };
        Ok(Self { data, colliders })
    }

    /// Every collider, in file order.
    pub fn colliders(&self) -> impl ExactSizeIterator<Item = Collider<'_>> + '_ {
        self.colliders.iter().map(|spans| Collider {
            data: &self.data,
            spans,
        })
    }

    #[must_use]
    pub fn vertex_count(&self) -> usize {
        self.colliders().map(|c| c.vertices().len()).sum()
    }

    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.colliders().map(|c| c.triangles().len()).sum()
    }

    /// Lowest and highest corner of the box around all vertices. `None`
    /// without any.
    #[must_use]
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut vertices = self.colliders().flat_map(|c| c.vertices());
        let first = vertices.next()?;
        Some(vertices.fold((first, first), |(mut low, mut high), v| {
            for axis in 0..3 {
                low[axis] = low[axis].min(v[axis]);
                high[axis] = high[axis].max(v[axis]);
            }
            (low, high)
        }))
    }
}

impl<'a> Collider<'a> {
    /// `[x, y, z]` in metres, Y up, as stored.
    pub fn vertices(&self) -> impl ExactSizeIterator<Item = [f32; 3]> + 'a {
        let triples = self.data[self.spans.positions.clone()].as_chunks::<12>().0;
        triples.iter().map(|b| {
            [
                f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                f32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                f32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            ]
        })
    }

    /// Indices into [`Self::vertices`]. All of them are in range.
    pub fn triangles(&self) -> impl ExactSizeIterator<Item = [u32; 3]> + 'a {
        let triples = self.data[self.spans.indices.clone()].as_chunks::<12>().0;
        triples.iter().map(|b| {
            [
                u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            ]
        })
    }

    /// The surface, for [`MaterialNames::name`].
    #[must_use]
    pub fn material(&self) -> i32 {
        self.spans.material
    }

    /// The object in the game's level this was made from, such as
    /// `PersistentLevel.SM_GreeceS3ElatiaTerrain0404`.
    #[must_use]
    pub fn owner(&self) -> String {
        self.spans.owner.read(self.data)
    }

    /// Whether the file says to move, turn or scale the vertices. No stage of
    /// game 0.7 does, so what it would mean is not known and
    /// [`Self::vertices`] leaves it out: do not take them as places on the map.
    #[must_use]
    pub fn is_moved(&self) -> bool {
        self.spans.moved
    }
}

/// `None` where the data does not add up; the cursor is then near that place.
fn read_colliders(cursor: &mut Cursor) -> Option<Vec<Spans>> {
    let mut colliders = Vec::new();
    // The colliders are the first field.
    match properties(cursor)?.first()? {
        (0, false) => {}
        (0, true) => return Some(colliders),
        _ => return None,
    }
    let count = cursor.count()?;
    for _ in 0..count {
        // Not reserved up front, because the count can be anything. At two
        // bytes or more each, the list stays in proportion to the file.
        colliders.push(read_collider(cursor)?);
    }
    Some(colliders)
}

fn read_collider(cursor: &mut Cursor) -> Option<Spans> {
    let mut spans = Spans::default();
    let mut has_owner = false;
    for (field, zero) in properties(cursor)? {
        match field {
            0..=5 if zero => {}
            0 => spans.moved = !is_identity(cursor)?,
            1 => spans.positions = four_byte_items(cursor)?,
            2 => {
                four_byte_items(cursor)?;
            }
            3 => spans.indices = four_byte_items(cursor)?,
            4 => spans.material = cursor.i32()?,
            5 => {
                cursor.span(16)?;
                spans.owner = cursor.text()?;
                has_owner = true;
            }
            _ => return None,
        }
    }
    let whole = spans.positions.len() % 12 == 0 && spans.indices.len() % 12 == 0;
    let vertices = spans.positions.len() / 12;
    let highest = cursor.data[spans.indices.clone()]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .max();
    let in_range = highest.is_none_or(|i| (i as usize) < vertices);
    // A real collider always names its owner. Without this, two bytes would
    // do for one, and a damaged count could make millions of them.
    (whole && in_range && has_owner).then_some(spans)
}

/// An array of f32 or u32: its count, then the items.
fn four_byte_items(cursor: &mut Cursor) -> Option<Range<usize>> {
    let count = cursor.count()?;
    cursor.span(count.checked_mul(4)?)
}

/// Read a transform; whether it leaves everything where it is.
fn is_identity(cursor: &mut Cursor) -> Option<bool> {
    let mut identity = true;
    for (field, zero) in properties(cursor)? {
        let neutral: &[f64] = match field {
            0 => &[0.0, 0.0, 0.0, 1.0],
            1 => &[0.0; 3],
            2 => &[1.0; 3],
            _ => return None,
        };
        for &expected in neutral {
            let value = if zero {
                0.0
            } else {
                cursor.array().map(f64::from_le_bytes)?
            };
            identity &= value == expected;
        }
    }
    Some(identity)
}

/// A property header: the fields it lists, and whether each is zero and
/// therefore not stored.
fn properties(cursor: &mut Cursor) -> Option<Vec<(usize, bool)>> {
    let mut fields = Vec::new();
    // Positions in `fields` that have a bit in the mask.
    let mut masked = Vec::new();
    let mut next = 0;
    loop {
        let packed = u16::from_le_bytes(cursor.array()?);
        next += usize::from(packed & 0x7f);
        for _ in 0..packed >> 9 {
            if packed & 0x80 != 0 {
                masked.push(fields.len());
            }
            fields.push((next, false));
            next += 1;
        }
        if next > MAX_PROPERTIES {
            return None;
        }
        if packed & 0x100 != 0 {
            break;
        }
    }
    let mask_bytes = match masked.len() {
        0 => 0,
        1..=8 => 1,
        9..=16 => 2,
        n => n.div_ceil(32) * 4,
    };
    let mask = cursor.span(mask_bytes)?;
    for (bit, &field) in masked.iter().enumerate() {
        fields[field].1 = cursor.data[mask.start + bit / 8] >> (bit % 8) & 1 != 0;
    }
    Some(fields)
}

/// The names behind [`Collider::material`], from the `.uasset` beside the
/// `.uexp`: `PM_SurfaceGravelFine`, `PM_SurfaceTarmacSmooth`, `PM_WallRock`.
/// In game 0.7 what is driven on starts with `PM_Surface`; the rest are
/// `PM_Wall`, `PM_Guardrail` and `PM_Dynamic`.
#[derive(Debug, Clone, Default)]
pub struct MaterialNames {
    names: Vec<String>,
    /// Per import: index into `names`, and Unreal's number for the name.
    imports: Vec<(usize, u32)>,
}

impl MaterialNames {
    /// Read the `.uasset`, or the one beside a `.uexp`.
    ///
    /// # Errors
    ///
    /// [`AcrError::Io`] if it can't be read, [`AcrError::NotStageMesh`] if it
    /// isn't a package as `retoc` writes them for Unreal 5.6.
    pub fn open(path: &Path) -> Result<Self, AcrError> {
        let path = path.with_extension("uasset");
        let data = read_limited(&path, MAX_NAMES_BYTES)?;
        Self::from_bytes(&data).ok_or_else(|| AcrError::NotStageMesh {
            file_name: file_name(&path),
            reason: "its table of names is damaged or of another Unreal version",
        })
    }

    fn from_bytes(data: &[u8]) -> Option<Self> {
        let mut header = Cursor::new(data);
        let tag = header.u32()?;
        let version = header.i32()?;
        // Older version numbers and licensee version: zero in cooked files.
        let unversioned = (0..4).all(|_| header.i32() == Some(0));
        header.span(20)?; // hash
        let size = header.count()?;
        let custom_versions = header.count()?;
        if tag != PACKAGE_TAG
            || version != -9
            || !unversioned
            || size != data.len()
            || custom_versions != 0
        {
            return None;
        }
        header.text()?; // package name
        header.u32()?; // flags
        let (name_count, names_at) = (header.count()?, header.count()?);
        // Soft object paths, texts and exports, each a count and an offset.
        header.span(3 * 8)?;
        let (import_count, imports_at) = (header.count()?, header.count()?);

        let mut cursor = Cursor { data, at: names_at };
        let mut names = Vec::new();
        for _ in 0..name_count {
            names.push(cursor.text()?.read(data));
            cursor.span(4)?; // hashes
        }
        let mut cursor = Cursor {
            data,
            at: imports_at,
        };
        let mut imports = Vec::new();
        for _ in 0..import_count {
            cursor.span(20)?; // class package, class name, outer
            let name = cursor.count().filter(|&n| n < names.len())?;
            let number = cursor.u32()?;
            cursor.span(4)?; // whether it is optional
            imports.push((name, number));
        }
        Some(Self { names, imports })
    }

    /// The name for a collider's material. `None` if it has none, or if
    /// `retoc` could not find out.
    #[must_use]
    pub fn name(&self, material: i32) -> Option<String> {
        // Import n is written as -(n + 1).
        let import = usize::try_from(material.checked_add(1)?.checked_neg()?).ok()?;
        let &(name, number) = self.imports.get(import)?;
        let name = &self.names[name];
        if name == "UnknownExport" {
            return None;
        }
        Some(match number {
            0 => name.clone(),
            n => format!("{name}_{}", n - 1),
        })
    }
}

/// Whether the end of a package is there, for a quick look at a new file.
pub(crate) fn has_package_end(path: &Path) -> std::io::Result<bool> {
    let mut file = File::open(path)?;
    let mut end = [0; 4];
    if file.metadata()?.len() < 4 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-4))?;
    file.read_exact(&mut end)?;
    Ok(u32::from_le_bytes(end) == PACKAGE_TAG)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, AcrError> {
    let io = |source| AcrError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(io)?;
    let too_large = || AcrError::NotStageMesh {
        file_name: file_name(path),
        reason: "it is far larger than any stage",
    };
    let size = file.metadata().map_err(io)?.len();
    if size > limit {
        return Err(too_large());
    }
    let mut data = Vec::with_capacity(usize::try_from(size).map_err(|_| too_large())?);
    // Limited again in case it grows meanwhile.
    file.by_ref()
        .take(limit)
        .read_to_end(&mut data)
        .map_err(io)?;
    Ok(data)
}
