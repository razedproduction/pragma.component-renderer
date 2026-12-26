//! Well-known models for pictures: the Utah teapot from its Bezier patches, and Suzanne.
//! `models/README.md` tells where the data is from and its licences.
// Fixed tables and small grids. Not everyone who includes this uses all of it.
#![allow(dead_code, clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::error::Error;

use pragma_renderer::core::{MeshData, MeshLod};
use pragma_renderer::pragma_math::{Vec2, Vec3};

mod simplify;

/// The first six patches are a quarter of the pot and turned to all four, the others are half of
/// the handle and the spout and mirrored. z is up.
const PATCHES: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [
        12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
    ],
    [
        24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39,
    ],
    [
        40, 41, 42, 40, 43, 44, 45, 46, 47, 47, 47, 47, 48, 49, 50, 51,
    ],
    [
        48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
    ],
    [
        64, 64, 64, 64, 65, 66, 67, 68, 69, 70, 71, 72, 39, 38, 37, 36,
    ],
    [
        73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88,
    ],
    [
        85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100,
    ],
    [
        101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116,
    ],
    [
        113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128,
    ],
];
const TURNED: usize = 6;

const POINTS: [[f32; 3]; 129] = [
    [1.4, 0.0, 2.4],
    [1.4, -0.784, 2.4],
    [0.784, -1.4, 2.4],
    [0.0, -1.4, 2.4],
    [1.3375, 0.0, 2.53125],
    [1.3375, -0.749, 2.53125],
    [0.749, -1.3375, 2.53125],
    [0.0, -1.3375, 2.53125],
    [1.4375, 0.0, 2.53125],
    [1.4375, -0.805, 2.53125],
    [0.805, -1.4375, 2.53125],
    [0.0, -1.4375, 2.53125],
    [1.5, 0.0, 2.4],
    [1.5, -0.84, 2.4],
    [0.84, -1.5, 2.4],
    [0.0, -1.5, 2.4],
    [1.75, 0.0, 1.875],
    [1.75, -0.98, 1.875],
    [0.98, -1.75, 1.875],
    [0.0, -1.75, 1.875],
    [2.0, 0.0, 1.35],
    [2.0, -1.12, 1.35],
    [1.12, -2.0, 1.35],
    [0.0, -2.0, 1.35],
    [2.0, 0.0, 0.9],
    [2.0, -1.12, 0.9],
    [1.12, -2.0, 0.9],
    [0.0, -2.0, 0.9],
    [2.0, 0.0, 0.45],
    [2.0, -1.12, 0.45],
    [1.12, -2.0, 0.45],
    [0.0, -2.0, 0.45],
    [1.5, 0.0, 0.225],
    [1.5, -0.84, 0.225],
    [0.84, -1.5, 0.225],
    [0.0, -1.5, 0.225],
    [1.5, 0.0, 0.15],
    [1.5, -0.84, 0.15],
    [0.84, -1.5, 0.15],
    [0.0, -1.5, 0.15],
    [0.0, 0.0, 3.15],
    [0.0, -0.002, 3.15],
    [0.002, 0.0, 3.15],
    [0.8, 0.0, 3.15],
    [0.8, -0.45, 3.15],
    [0.45, -0.8, 3.15],
    [0.0, -0.8, 3.15],
    [0.0, 0.0, 2.85],
    [0.2, 0.0, 2.7],
    [0.2, -0.112, 2.7],
    [0.112, -0.2, 2.7],
    [0.0, -0.2, 2.7],
    [0.4, 0.0, 2.55],
    [0.4, -0.224, 2.55],
    [0.224, -0.4, 2.55],
    [0.0, -0.4, 2.55],
    [1.3, 0.0, 2.55],
    [1.3, -0.728, 2.55],
    [0.728, -1.3, 2.55],
    [0.0, -1.3, 2.55],
    [1.3, 0.0, 2.4],
    [1.3, -0.728, 2.4],
    [0.728, -1.3, 2.4],
    [0.0, -1.3, 2.4],
    [0.0, 0.0, 0.0],
    [0.0, -1.425, 0.0],
    [0.798, -1.425, 0.0],
    [1.425, -0.798, 0.0],
    [1.425, 0.0, 0.0],
    [0.0, -1.5, 0.075],
    [0.84, -1.5, 0.075],
    [1.5, -0.84, 0.075],
    [1.5, 0.0, 0.075],
    [-1.6, 0.0, 2.025],
    [-1.6, -0.3, 2.025],
    [-1.5, -0.3, 2.25],
    [-1.5, 0.0, 2.25],
    [-2.3, 0.0, 2.025],
    [-2.3, -0.3, 2.025],
    [-2.5, -0.3, 2.25],
    [-2.5, 0.0, 2.25],
    [-2.7, 0.0, 2.025],
    [-2.7, -0.3, 2.025],
    [-3.0, -0.3, 2.25],
    [-3.0, 0.0, 2.25],
    [-2.7, 0.0, 1.8],
    [-2.7, -0.3, 1.8],
    [-3.0, -0.3, 1.8],
    [-3.0, 0.0, 1.8],
    [-2.7, 0.0, 1.575],
    [-2.7, -0.3, 1.575],
    [-3.0, -0.3, 1.35],
    [-3.0, 0.0, 1.35],
    [-2.5, 0.0, 1.125],
    [-2.5, -0.3, 1.125],
    [-2.65, -0.3, 0.9375],
    [-2.65, 0.0, 0.9375],
    [-2.0, 0.0, 0.9],
    [-2.0, -0.3, 0.9],
    [-1.9, -0.3, 0.6],
    [-1.9, 0.0, 0.6],
    [1.7, 0.0, 1.425],
    [1.7, -0.66, 1.425],
    [1.7, -0.66, 0.6],
    [1.7, 0.0, 0.6],
    [2.6, 0.0, 1.425],
    [2.6, -0.66, 1.425],
    [3.1, -0.66, 0.825],
    [3.1, 0.0, 0.825],
    [2.3, 0.0, 2.1],
    [2.3, -0.25, 2.1],
    [2.4, -0.25, 2.025],
    [2.4, 0.0, 2.025],
    [2.7, 0.0, 2.4],
    [2.7, -0.25, 2.4],
    [3.3, -0.25, 2.4],
    [3.3, 0.0, 2.4],
    [2.8, 0.0, 2.475],
    [2.8, -0.25, 2.475],
    [3.525, -0.25, 2.49375],
    [3.525, 0.0, 2.49375],
    [2.9, 0.0, 2.475],
    [2.9, -0.15, 2.475],
    [3.45, -0.15, 2.5125],
    [3.45, 0.0, 2.5125],
    [2.8, 0.0, 2.4],
    [2.8, -0.15, 2.4],
    [3.2, -0.15, 2.4],
    [3.2, 0.0, 2.4],
];

/// The teapot of Newell's 28 patches and Crow's 4 of the bottom: y is up, it stands on 0, the
/// spout points to +x, and it is 3.15 high. Each patch is a grid of `steps` squares a side with
/// UVs from 0 to 1. As in the original, handle and spout run into the body and are open there,
/// and there is a gap around the lid.
pub fn teapot(steps: u16) -> Result<MeshData, Box<dyn Error>> {
    let steps = usize::from(steps.max(1));
    let (mut positions, mut normals, mut uvs) = (Vec::new(), Vec::new(), Vec::new());
    let mut indices = Vec::new();
    for (number, patch) in PATCHES.iter().enumerate() {
        let points = patch.map(|i| Vec3::from_array(POINTS[i]));
        // Quarter turns about z, or itself and its mirror image in y.
        for copy in 0..if number < TURNED { 4 } else { 2 } {
            let mirrored = number >= TURNED && copy == 1;
            let points = points.map(|p| match (number < TURNED, copy) {
                (_, 0) => p,
                (true, 1) => Vec3::new(-p.y, p.x, p.z),
                (true, 2) => Vec3::new(-p.x, -p.y, p.z),
                (true, _) => Vec3::new(p.y, -p.x, p.z),
                (false, _) => Vec3::new(p.x, -p.y, p.z),
            });
            // The rows of the data's middles of lid and bottom are one point; the lid's has two
            // of its four a five-hundredth off.
            let pole = points[1..4].iter().all(|p| p.distance(points[0]) < 0.01);
            let first = u32::try_from(positions.len())?;
            for i in 0..=steps {
                for j in 0..=steps {
                    let (u, v) = (i as f32 / steps as f32, j as f32 / steps as f32);
                    let at_pole = pole && i == 0;
                    let (position, normal) = if at_pole {
                        (points[0], pole_normal(&points, v))
                    } else {
                        evaluate(&points, u, v)
                    };
                    let turn = |p: Vec3| Vec3::new(p.x, p.z, -p.y);
                    positions.push(turn(position));
                    if normal.length() < 1e-6 {
                        return Err(format!("no normal on patch {number} at {u}, {v}").into());
                    }
                    let normal = if mirrored { -normal } else { normal };
                    normals.push(turn(normal).normalize_or(Vec3::Y));
                    uvs.push(Vec2::new(v, u));
                }
            }
            let row = u32::try_from(steps)? + 1;
            for i in 0..row - 1 {
                for j in 0..row - 1 {
                    let a = first + i * row + j;
                    let (b, c, d) = (a + 1, a + row, a + row + 1);
                    let mut triangle = |t: [u32; 3]| {
                        indices.extend(if mirrored { [t[0], t[2], t[1]] } else { t });
                    };
                    // Counter-clockwise from outside, which is against du x dv in this data.
                    if !(pole && i == 0) {
                        triangle([a, b, c]);
                    }
                    triangle([b, d, c]);
                }
            }
        }
    }
    let mesh = MeshData::new(positions, indices)?;
    Ok(mesh.with_normals(normals)?.with_uvs(uvs)?)
}

/// Bernstein weights and their derivatives.
fn weights(t: f32) -> ([f32; 4], [f32; 4]) {
    let s = 1.0 - t;
    (
        [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t],
        [
            -3.0 * s * s,
            3.0 * s * s - 6.0 * t * s,
            6.0 * t * s - 3.0 * t * t,
            3.0 * t * t,
        ],
    )
}

fn sum(points: &[Vec3], weights: [f32; 4]) -> Vec3 {
    points
        .iter()
        .zip(weights)
        .fold(Vec3::ZERO, |sum, (p, w)| sum + *p * w)
}

/// The position and the outward direction (dv x du: every patch of the data faces inward).
fn evaluate(points: &[Vec3; 16], u: f32, v: f32) -> (Vec3, Vec3) {
    let ((bu, du), (bv, dv)) = (weights(u), weights(v));
    let rows = |w| [0, 4, 8, 12].map(|i| sum(&points[i..i + 4], w));
    let (across, slopes) = (rows(bv), rows(dv));
    (sum(&across, bu), sum(&slopes, bu).cross(sum(&across, du)))
}

/// The outward direction where the first row is one point: there dv is zero, and this is the
/// limit of dv x du, from the second row.
fn pole_normal(points: &[Vec3; 16], v: f32) -> Vec3 {
    let (b, d) = weights(v);
    let second = &points[4..8];
    sum(second, d).cross(sum(second, b) - points[0])
}

/// Suzanne: about 2.7 wide and 1.9 high around the origin, y up, facing +z.
pub fn suzanne() -> Result<MeshData, Box<dyn Error>> {
    let data = include_bytes!("suzanne.bin");
    let (words, _) = data.as_chunks::<4>();
    let count = |i: usize| usize::try_from(u32::from_le_bytes(words[i]));
    let (vertices, indices) = (count(0)?, count(1)?);
    let end = 2 + vertices * 8;
    let (mut positions, mut normals, mut uvs) = (Vec::new(), Vec::new(), Vec::new());
    for vertex in words[2..end].as_chunks::<8>().0 {
        let [x, y, z, nx, ny, nz, u, v] = vertex.map(f32::from_le_bytes);
        positions.push(Vec3::new(x, y, z));
        normals.push(Vec3::new(nx, ny, nz));
        uvs.push(Vec2::new(u, v));
    }
    let list = &data[end * 4..end * 4 + indices * 2];
    let list = list.as_chunks::<2>().0.iter();
    let indices = list.map(|i| u32::from(u16::from_le_bytes(*i))).collect();
    let mesh = MeshData::new(positions, indices)?;
    Ok(mesh.with_normals(normals)?.with_uvs(uvs)?)
}

/// The teapot from fine to coarse: the same patches with fewer steps.
pub fn teapot_levels() -> Result<Vec<MeshData>, Box<dyn Error>> {
    [12, 6, 3].map(teapot).into_iter().collect()
}

/// Suzanne from fine to coarse. There is no other version of the model, so the coarse ones are made
/// from it by [`simplify::simplify`], each from the full one.
pub fn suzanne_levels() -> Result<Vec<MeshData>, Box<dyn Error>> {
    let full = suzanne()?;
    let mut levels = Vec::new();
    for triangles in [1_000, 250, 64] {
        levels.push(simplify::simplify(&full, triangles)?);
    }
    levels.insert(0, full);
    Ok(levels)
}

/// The mesh of a model with its levels from fine to coarse, at the sizes that the renderer proposes.
pub fn with_levels(levels: Vec<MeshData>) -> Result<MeshData, Box<dyn Error>> {
    let mut levels = levels.into_iter();
    let finest = levels.next().ok_or("no levels")?;
    Ok(finest.with_lods(levels.map(MeshLod::new).collect())?)
}

/// What would make a picture wrong: a face against the normals of its corners, or a normal that is
/// not of unit length.
pub fn check(name: &str, mesh: &MeshData) -> Result<(), Box<dyn Error>> {
    let (p, n) = (mesh.positions(), mesh.normals());
    let mut against = 0;
    let (corners, _) = mesh.indices().as_chunks::<3>();
    for t in corners {
        let [a, b, c] = t.map(|i| i as usize);
        let face = (p[b] - p[a]).cross(p[c] - p[a]);
        if face.dot(n[a] + n[b] + n[c]) <= 0.0 {
            against += 1;
        }
    }
    let unit = n.iter().all(|n| (n.length() - 1.0).abs() < 1e-3);
    if against > 0 || !unit {
        return Err(format!("{name}: {against} faces against their normals, unit: {unit}").into());
    }
    Ok(())
}
