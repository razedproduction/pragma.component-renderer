//! Bricks, brushed metal and cloth, made in code: base color, normal map and the packed map of glTF 2.0
//! (occlusion, roughness, metallic) from a height for each texel.
// Fixed grids and noise.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::indexing_slicing
)]

use std::error::Error;

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, MaterialDesc, MeshData, SceneCommands, TextureId,
    TextureSampler,
};
use pragma_renderer::pragma_math::Vec3;

/// The sides of the textures, in texels.
const SIDE: usize = 512;

/// One texel before it is packed.
#[derive(Clone, Copy)]
struct Texel {
    /// In texels.
    height: f32,
    color: [f32; 3],
    occlusion: f32,
    roughness: f32,
    metallic: f32,
}

/// The maps of a surface.
#[derive(Clone, Copy)]
pub struct Surface {
    pub base_color: TextureId,
    pub normal: TextureId,
    pub packed: TextureId,
}

impl Surface {
    fn new(
        commands: &mut SceneCommands,
        texel: impl Fn(usize, usize) -> Texel,
    ) -> Result<Self, Box<dyn Error>> {
        let texels: Vec<_> = (0..SIDE * SIDE)
            .map(|i| texel(i % SIDE, i / SIDE))
            .collect();
        let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let height = |x: usize, y: usize| texels[y % SIDE * SIDE + x % SIDE].height;
        let (mut color, mut normal, mut packed) = (Vec::new(), Vec::new(), Vec::new());
        for (i, t) in texels.iter().enumerate() {
            let (x, y) = (i % SIDE + SIDE, i / SIDE + SIDE);
            // y goes down in the image and up in the normal.
            let n = Vec3::new(
                (height(x - 1, y) - height(x + 1, y)) * 0.5,
                (height(x, y + 1) - height(x, y - 1)) * 0.5,
                1.0,
            );
            let n = n.normalize_or(Vec3::Z) * 0.5 + 0.5;
            normal.extend([byte(n.x), byte(n.y), byte(n.z), 255]);
            let [r, g, b] = t.color.map(byte);
            color.extend([r, g, b, 255]);
            packed.extend([byte(t.occlusion), byte(t.roughness), byte(t.metallic), 255]);
        }
        let mut add = |format, bytes| -> Result<_, Box<dyn Error>> {
            let side = SIDE as u32;
            Ok(commands.add_texture(ImageData::new(format, side, side, bytes)?))
        };
        Ok(Self {
            base_color: add(ImageFormat::Rgba8UnormSrgb, color)?,
            normal: add(ImageFormat::Rgba8Unorm, normal)?,
            packed: add(ImageFormat::Rgba8Unorm, packed)?,
        })
    }

    /// A material with all of it.
    pub fn material(&self) -> MaterialDesc {
        MaterialDesc {
            base_color: LinearRgba::WHITE,
            base_color_texture: Some(self.base_color),
            normal_texture: Some(self.normal),
            metallic_roughness_texture: Some(self.packed),
            occlusion_texture: Some(self.packed),
            metallic: 1.0,
            roughness: 1.0,
            sampler: TextureSampler {
                anisotropy: 8,
                ..TextureSampler::default()
            },
            ..MaterialDesc::default()
        }
    }
}

/// A number from 0 to 1 for a place, the same in every run.
fn chance(x: usize, y: usize) -> f32 {
    let mut state = (x as u32).wrapping_mul(0x9E37_79B9) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
    state ^= state >> 15;
    state = state.wrapping_mul(0x2C1B_3C6D);
    state ^= state >> 12;
    state = state.wrapping_mul(0x297A_2D39);
    state ^= state >> 15;
    (state >> 8) as f32 / 16_777_216.0
}

/// Smooth noise that repeats after the texture, with cells of so many texels.
fn smooth(x: usize, y: usize, cell: (usize, usize)) -> f32 {
    let (cx, cy) = (x / cell.0, y / cell.1);
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let u = ease((x % cell.0) as f32 / cell.0 as f32);
    let v = ease((y % cell.1) as f32 / cell.1 as f32);
    let at = |i, j| chance((cx + i) % (SIDE / cell.0), (cy + j) % (SIDE / cell.1));
    let row = |j| at(0, j) * (1.0 - u) + at(1, j) * u;
    row(0) * (1.0 - v) + row(1) * v
}

/// Four by eight bricks with joints of mortar.
pub fn bricks(commands: &mut SceneCommands) -> Result<Surface, Box<dyn Error>> {
    let (long, high) = (SIDE / 4, SIDE / 8);
    Surface::new(commands, |x, y| {
        let row = y / high;
        let along = x + row % 2 * long / 2;
        // How far inside the brick, in texels.
        let edge = |at: usize, size: usize| at.min(size - at) as f32;
        let inside = edge(along % long, long).min(edge(y % high, high));
        let brick = ((inside - 3.0) / 5.0).clamp(0.0, 1.0);
        let grain = smooth(x, y, (4, 4)) - 0.5;
        let own = chance(along / long % 4 + 7, row + 3);
        let mix = |mortar: f32, clay: f32| mortar + (clay - mortar) * brick;
        Texel {
            height: brick * (5.0 + own * 1.5) + grain * 1.2,
            color: [
                mix(0.72, 0.62 + 0.18 * own) + grain * 0.1,
                mix(0.70, 0.30 + 0.12 * own) + grain * 0.1,
                mix(0.66, 0.24 + 0.08 * own) + grain * 0.1,
            ],
            occlusion: 0.35 + 0.65 * brick,
            roughness: mix(0.95, 0.65 + 0.2 * own),
            metallic: 0.0,
        }
    })
}

/// Metal with scratches along u, and spots where it is worn.
pub fn brushed(commands: &mut SceneCommands) -> Result<Surface, Box<dyn Error>> {
    Surface::new(commands, |x, y| {
        let line = smooth(x, y, (128, 1)) * 0.6 + smooth(x, y, (32, 2)) * 0.4;
        let worn = smooth(x, y, (64, 64));
        Texel {
            height: line * 0.5,
            color: [0.93, 0.88, 0.80].map(|c| c - worn * 0.08),
            occlusion: 1.0,
            roughness: 0.22 + 0.25 * worn,
            metallic: 1.0,
        }
    })
}

/// Threads over and under each other.
pub fn cloth(commands: &mut SceneCommands) -> Result<Surface, Box<dyn Error>> {
    let thread = SIDE / 32;
    Surface::new(commands, |x, y| {
        let over = (x / thread + y / thread).is_multiple_of(2);
        let round = |at: usize| {
            let t = (at % thread) as f32 / thread as f32 * 2.0 - 1.0;
            (1.0 - t * t).max(0.0).sqrt()
        };
        // The thread on top runs along u or v; it is round across and dips at its ends.
        let (across, along) = if over { (y, x) } else { (x, y) };
        let height = round(across) * (0.45 + 0.55 * round(along));
        let fibre = chance(x, y) * 0.3;
        let dye = if over { 0.85 } else { 1.0 };
        Texel {
            height: (height + fibre * 0.4) * 3.5,
            color: [0.20 * dye, 0.42 * dye, 0.62 * dye].map(|c| c + height * 0.12),
            occlusion: 0.4 + 0.6 * height,
            roughness: 0.92,
            metallic: 0.0,
        }
    })
}

/// The mesh with tangents of its vertices: the mean of those of the triangles around each. A tool for
/// assets would split the vertices of mirrored seams first; here they stay as they are.
#[allow(dead_code)] // Each example has its own use of this file.
pub fn with_tangents(mesh: MeshData) -> Result<MeshData, Box<dyn Error>> {
    let (p, uv) = (mesh.positions(), mesh.uvs());
    let mut sums = vec![(Vec3::ZERO, Vec3::ZERO); p.len()];
    for corners in mesh.indices().as_chunks::<3>().0 {
        let [a, b, c] = corners.map(|i| i as usize);
        let (e, f) = (p[b] - p[a], p[c] - p[a]);
        let (s, t) = (uv[b] - uv[a], uv[c] - uv[a]);
        let area = s.x * t.y - t.x * s.y;
        if area.abs() < 1e-12 {
            continue;
        }
        let along_u = (e * t.y - f * s.y) * area.signum();
        let along_v = (f * s.x - e * t.x) * area.signum();
        for i in [a, b, c] {
            sums[i].0 += along_u;
            sums[i].1 += along_v;
        }
    }
    let tangents = mesh.normals().iter().zip(sums).map(|(n, (u, v))| {
        let t = (u - *n * n.dot(u)).normalize_or(n.cross(Vec3::new(n.y, n.z, -n.x)));
        // v goes down in the image.
        let side = if n.cross(t).dot(v) > 0.0 { -1.0 } else { 1.0 };
        [t.x, t.y, t.z, side]
    });
    let tangents = tangents.collect();
    Ok(mesh.with_tangents(tangents)?)
}
