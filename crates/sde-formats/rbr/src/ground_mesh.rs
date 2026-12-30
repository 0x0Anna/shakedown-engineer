//! The ground a stage's cars drive on, from its collision mesh (`.col`).
//!
//! The layout was worked out from the files (see `docs/FORMATS.md`), so
//! everything is checked. Mesh files come from many authors: a damaged one
//! gives an error, never a panic or an endless loop.
//!
//! Only the mesh is read. Some stages also have loose level rectangles,
//! possibly water, and a list of line segments along the road. Neither is
//! part of the ground, so both are left out.

use std::path::Path;

use crate::RbrError;

/// The mesh in the game's own axes, the ones telemetry's `position` uses:
/// metres, z up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroundMesh {
    /// Of all blocks of the file, one after the other.
    pub vertices: Vec<[f32; 3]>,
    /// Indices into `vertices`, always in range. Corners run clockwise seen
    /// from the side that faces the car, which is from above for ground.
    /// Walls, undersides, repeated triangles and ones without area are
    /// included.
    pub triangles: Vec<[u32; 3]>,
    /// For each triangle, the numbers of its two layers of material. They
    /// count the 16 x 16 surface maps in the stage's `.mat`. Numbers past the
    /// last map occur, mostly 61 to 63 in the second layer: probably "none".
    pub materials: Vec<[u8; 2]>,
}

/// More than three times the largest known mesh.
const MAX_BYTES: u64 = 512 * 1024 * 1024;

const VERTEX_BYTES: usize = 12;
const NODE_BYTES: usize = 32;
const TRIANGLE_BYTES: usize = 18;

/// # Errors
///
/// [`RbrError::ProtectedStage`] if the author has locked the file,
/// [`RbrError::BadStageFile`] if it does not have the expected layout, and
/// [`RbrError::Io`] if it cannot be read.
pub fn read_ground_mesh(path: &Path) -> Result<GroundMesh, RbrError> {
    parse_ground_mesh(&read_limited(path, MAX_BYTES)?)
}

/// # Errors
///
/// As [`read_ground_mesh`].
pub fn parse_ground_mesh(data: &[u8]) -> Result<GroundMesh, RbrError> {
    const PROTECTED: [u8; 4] = [1, 0xa0, 0, 0];
    if data.starts_with(&PROTECTED) {
        return Err(RbrError::ProtectedStage);
    }
    if !data.starts_with(b"OC7R\x10\0\0\0") {
        return Err(bad("not a ground mesh"));
    }
    let blocks = usize_at(data, 8)?;
    let table = usize_at(data, 12)?;
    let mut mesh = GroundMesh::default();
    let mut nodes_left = data.len() / NODE_BYTES;
    for i in 0..blocks {
        // Fails at the end of the file, so a wild count ends there.
        let block = usize_at(data, add(table, i.saturating_mul(4))?)?;
        read_block(data, block, &mut mesh, &mut nodes_left)?;
    }
    if mesh.triangles.is_empty() {
        return Err(bad("the mesh has no triangles"));
    }
    Ok(mesh)
}

/// Adds the block at `start` to the mesh. Its triangles hang on the leaves of
/// a tree of boxes. `nodes_left` is shared by all blocks: no more nodes than
/// the file has room for, so that a loop in a damaged tree ends.
fn read_block(
    data: &[u8],
    start: usize,
    mesh: &mut GroundMesh,
    nodes_left: &mut usize,
) -> Result<(), RbrError> {
    /// Set in the count of the topmost node.
    const ROOT: usize = 0x20_0000;
    let count = usize_at(data, add(start, 8)?)?;
    let vertices = add(start, usize_at(data, add(start, 12)?)?)?;
    let tree = add(start, usize_at(data, add(start, 16)?)?)?;

    // Blocks may not share their bytes. If they did, a small file could ask
    // for any amount of memory.
    if mesh.vertices.len() + count > data.len() / VERTEX_BYTES {
        return Err(bad("more vertices than the file has room for"));
    }
    let base = mesh.vertices.len();
    for vertex in records::<VERTEX_BYTES>(data, vertices, count)? {
        let vertex = floats(vertex);
        if !vertex.iter().all(|v| v.is_finite()) {
            return Err(bad("a vertex is not a number"));
        }
        mesh.vertices.push(vertex);
    }

    let mut open = vec![tree];
    while let Some(node) = open.pop() {
        *nodes_left = nodes_left
            .checked_sub(1)
            .ok_or_else(|| bad("the tree of boxes has a loop"))?;
        // Before these two is the node's box, which is not needed here.
        let triangles = usize_at(data, add(node, 24)?)? & !ROOT;
        let content = add(tree, usize_at(data, add(node, 28)?)?)?;
        if triangles == 0 {
            // Two more nodes, side by side.
            open.extend([add(content, NODE_BYTES)?, content]);
            continue;
        }
        if mesh.triangles.len() + triangles > data.len() / TRIANGLE_BYTES {
            return Err(bad("more triangles than the file has room for"));
        }
        for t in records::<TRIANGLE_BYTES>(data, content, triangles)? {
            let corners = [0, 2, 4].map(|i| usize::from(u16::from_le_bytes([t[i], t[i + 1]])));
            if corners.iter().any(|&c| c >= count) {
                return Err(bad("a triangle has a corner that does not exist"));
            }
            // Fits: there are fewer vertices than bytes in the file.
            mesh.triangles.push(corners.map(|c| (base + c) as u32));
            // Between these are two 15-bit colours, and after them the
            // corners' places in the surface maps.
            mesh.materials.push([t[10], t[11]]);
        }
    }
    Ok(())
}

pub(crate) fn bad(reason: &'static str) -> RbrError {
    RbrError::BadStageFile { reason }
}

pub(crate) fn read_limited(path: &Path, max_bytes: u64) -> Result<Vec<u8>, RbrError> {
    let io = |source| RbrError::Io {
        path: path.to_path_buf(),
        source,
    };
    if std::fs::metadata(path).map_err(io)?.len() > max_bytes {
        return Err(bad("larger than any stage file"));
    }
    std::fs::read(path).map_err(io)
}

fn add(a: usize, b: usize) -> Result<usize, RbrError> {
    a.checked_add(b)
        .ok_or_else(|| bad("an offset is out of range"))
}

pub(crate) fn usize_at(data: &[u8], at: usize) -> Result<usize, RbrError> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    let value = u32::from_le_bytes(*bytes.ok_or_else(|| bad("the file ends too early"))?);
    usize::try_from(value).map_err(|_| bad("an offset is out of range"))
}

/// `count` records of `N` bytes, starting at `at`.
pub(crate) fn records<const N: usize>(
    data: &[u8],
    at: usize,
    count: usize,
) -> Result<&[[u8; N]], RbrError> {
    data.get(at..)
        .and_then(|rest| rest.as_chunks().0.get(..count))
        .ok_or_else(|| bad("the file ends too early"))
}

/// The floats at the start of a record, which must have room for them.
pub(crate) fn floats<const N: usize>(record: &[u8]) -> [f32; N] {
    std::array::from_fn(|i| {
        let at = 4 * i;
        f32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// A node; its box is not read, so it is left empty.
    fn node(count: u32, content: u32) -> Vec<u8> {
        words(&[0, 0, 0, 0, 0, 0, count, content])
    }

    fn triangle(corners: [u16; 3], materials: [u8; 2]) -> Vec<u8> {
        let mut out: Vec<u8> = corners.iter().flat_map(|c| c.to_le_bytes()).collect();
        out.extend([0xff; 4]);
        out.extend(materials);
        out.extend([0x0f; 6]);
        out
    }

    fn block(vertices: &[[f32; 3]], tree: &[u8]) -> Vec<u8> {
        let count = vertices.len() as u32;
        let mut out = words(&[0x104, 0, count, 20, 20 + 12 * count]);
        out.extend(vertices.iter().flatten().flat_map(|v| v.to_le_bytes()));
        out.extend(tree);
        out
    }

    /// A header with something between it and the table, as older stages have.
    fn file(blocks: &[Vec<u8>]) -> Vec<u8> {
        const TABLE: usize = 0x80;
        let mut out = b"OC7R".to_vec();
        out.extend(words(&[16, blocks.len() as u32, TABLE as u32, 0x304]));
        out.resize(TABLE, 0xee);
        let mut start = TABLE + 4 * blocks.len();
        for block in blocks {
            out.extend(words(&[start as u32]));
            start += block.len();
        }
        out.extend(blocks.concat());
        out
    }

    const SQUARE: [[f32; 3]; 4] = [
        [0.0, 0.0, 1.0],
        [0.0, 10.0, 1.0],
        [10.0, 10.0, 2.0],
        [10.0, 0.0, 2.0],
    ];
    const ROOT: u32 = 0x20_0000;

    /// A block whose top node is a leaf, and one with two leaves below it.
    fn two_blocks() -> Vec<u8> {
        let single = [node(ROOT | 1, 32), triangle([0, 1, 2], [3, 63])].concat();
        let split = [
            node(ROOT, 32),
            node(1, 96),
            node(1, 116),
            triangle([0, 1, 2], [4, 5]),
            vec![0; 2],
            triangle([0, 2, 3], [6, 7]),
        ];
        file(&[
            block(&SQUARE[..3], &single),
            block(&SQUARE, &split.concat()),
        ])
    }

    fn reason(data: &[u8]) -> &'static str {
        match parse_ground_mesh(data) {
            Err(RbrError::BadStageFile { reason }) => reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn all_blocks_are_joined_into_one_mesh() {
        let mesh = parse_ground_mesh(&two_blocks()).unwrap();
        assert_eq!(mesh.vertices, [&SQUARE[..3], &SQUARE[..]].concat());
        // The second block's corners count on from the first one's vertices.
        assert_eq!(mesh.triangles, [[0, 1, 2], [3, 4, 5], [3, 5, 6]]);
        assert_eq!(mesh.materials, [[3, 63], [4, 5], [6, 7]]);
    }

    #[test]
    fn a_protected_mesh_is_told_from_a_damaged_one() {
        let protected = parse_ground_mesh(&[1, 0xa0, 0, 0, 9, 9, 9, 9]);
        assert!(matches!(protected, Err(RbrError::ProtectedStage)));
        assert_eq!(reason(b"something else"), "not a ground mesh");
        assert_eq!(reason(b""), "not a ground mesh");
    }

    #[test]
    fn a_cut_off_mesh_is_an_error_at_every_length() {
        let whole = two_blocks();
        for length in 0..whole.len() {
            reason(&whole[..length]);
        }
    }

    #[test]
    fn wild_values_anywhere_do_not_panic() {
        let whole = two_blocks();
        for at in 0..whole.len() - 3 {
            for wild in [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX - 31, u32::MAX] {
                let mut damaged = whole.clone();
                damaged[at..at + 4].copy_from_slice(&u32::to_le_bytes(wild));
                if let Ok(mesh) = parse_ground_mesh(&damaged) {
                    let corners = mesh.triangles.iter().flatten();
                    assert!(corners.max().unwrap() < &(mesh.vertices.len() as u32));
                    assert_eq!(mesh.triangles.len(), mesh.materials.len());
                }
            }
        }
    }

    #[test]
    fn a_mesh_that_contradicts_itself_is_an_error() {
        let one = |tree: &[Vec<u8>]| file(&[block(&SQUARE, &tree.concat())]);
        let own_child = one(&[node(ROOT, 0), node(ROOT, 0)]);
        assert_eq!(reason(&own_child), "the tree of boxes has a loop");
        let back_to_the_top = one(&[node(ROOT, 32), node(0, 0), node(0, 0)]);
        assert_eq!(reason(&back_to_the_top), "the tree of boxes has a loop");

        let corner = one(&[node(ROOT | 1, 32), triangle([0, 1, 4], [0, 0])]);
        let expected = "a triangle has a corner that does not exist";
        assert_eq!(reason(&corner), expected);

        let mut vertices = SQUARE;
        vertices[1][2] = f32::NAN;
        let tree = [node(ROOT | 1, 32), triangle([0, 1, 2], [0, 0])].concat();
        let not_a_number = file(&[block(&vertices, &tree)]);
        assert_eq!(reason(&not_a_number), "a vertex is not a number");

        assert_eq!(reason(&file(&[])), "the mesh has no triangles");
    }

    #[test]
    fn a_block_listed_many_times_does_not_fill_the_memory() {
        let tree = [node(ROOT | 1, 32), triangle([0, 1, 2], [0, 0])].concat();
        let blocks = vec![block(&SQUARE, &tree); 1000];
        let mut data = file(&blocks);
        let first = 0x80 + 4 * blocks.len();
        for entry in data[0x80..first].as_chunks_mut().0 {
            *entry = u32::to_le_bytes(first as u32);
        }
        data.truncate(first + blocks[0].len());
        assert_eq!(reason(&data), "more vertices than the file has room for");
    }

    #[test]
    fn a_missing_file_names_its_path() {
        let error = read_ground_mesh(Path::new("no such stage.col")).unwrap_err();
        assert!(error.to_string().contains("no such stage.col"), "{error}");
    }
}
