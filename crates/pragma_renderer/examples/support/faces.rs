//! Suzannes and Utah teapots that change their shape (DECISIONS.md #204), one row of them with joints as well.
// Placements and small counts.
#![allow(
    dead_code,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss
)]

use std::error::Error;

use crate::models;
use pragma_renderer::core::{
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, MorphTarget,
    RenderTarget, SceneCommands, Tonemapping,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, DirectionalLight, Environment, Exposure, Light, MeshInstance,
    MeshInstanceId, Scene3dCommands, Surroundings,
};
use pragma_renderer::pragma_math::{Affine3, DVec3, Quat, Vec2, Vec3};

type Res<T> = Result<T, Box<dyn Error>>;
/// Where a shape has a vertex of the mesh.
type Shape = fn(Vec3) -> Vec3;

/// Things in a row.
const COLUMNS: u32 = 6;

/// 0 below `from`, 1 above `to`, smooth between them.
fn step(from: f32, to: f32, x: f32) -> f32 {
    let x = ((x - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The ears go up, the jaw goes down, the brow comes forward.
const SUZANNE: [Shape; 3] = [
    |p| {
        let ear = step(0.75, 1.3, p.x.abs());
        p + Vec3::new(p.x.signum() * 0.25, 0.7, 0.0) * ear
    },
    |p| {
        let jaw = step(0.35, 0.75, -p.y) * step(0.1, 0.4, p.z);
        p + Vec3::new(0.0, -0.45, 0.1) * jaw
    },
    |p| {
        let brow = step(0.25, 0.55, p.y) * step(0.2, 0.6, p.z);
        p + Vec3::new(0.0, 0.05, 0.3) * brow
    },
];

/// The belly gets wide, the spout and the handle go up, the lid jumps.
const TEAPOT: [Shape; 3] = [
    |p| {
        let belly = step(0.0, 0.4, p.y) * step(-1.5, -0.8, -p.y) * step(-2.0, -1.7, -p.x.abs());
        p + Vec3::new(p.x, 0.0, p.z) * 0.35 * belly
    },
    |p| p + Vec3::Y * 0.6 * step(1.7, 2.8, p.x.abs()),
    |p| {
        let lid = step(1.15, 1.25, p.y) * step(-1.45, -1.3, -Vec2::new(p.x, p.z).length());
        p + Vec3::Y * 0.5 * lid
    },
];

fn morphed(levels: Vec<MeshData>, shapes: &[Shape], joints: bool) -> Res<MeshData> {
    let mut done = Vec::new();
    for mesh in levels {
        let smooth = |f: Shape| {
            let positions = mesh.positions().iter().map(|p| f(*p)).collect();
            MeshData::new(positions, mesh.indices().to_vec())
        };
        // The normals of both are made alike, so that only what moves turns.
        let start = smooth(|p| p)?;
        let mut targets = Vec::new();
        for shape in shapes {
            targets.push(MorphTarget::between(&start, &smooth(*shape)?)?);
        }
        let up: Vec<f32> = mesh
            .positions()
            .iter()
            .map(|p| step(-0.4, 1.0, p.y))
            .collect();
        let mut mesh = mesh.with_morphs(targets)?;
        if joints {
            let weights = up.iter().map(|up| [1.0 - up, *up, 0.0, 0.0]).collect();
            mesh = mesh.with_skin(vec![[0, 1, 0, 0]; up.len()], weights)?;
        }
        done.push(mesh);
    }
    models::with_levels(done)
}

/// One of them.
struct Face {
    id: MeshInstanceId,
    joints: bool,
}

pub struct Faces {
    all: Vec<Face>,
    floor: MeshInstanceId,
    meshes: Vec<MeshId>,
    materials: Vec<MaterialId>,
}

/// How far into its shapes the thing `i` is.
fn weights(i: usize, time: f32) -> [f32; 3] {
    let wave = |rate: f32, start: f32| {
        let phase = time * rate + (i % 89) as f32 * start;
        phase.sin() * 0.5 + 0.5
    };
    [wave(3.1, 1.3), wave(5.3, 2.1), wave(2.3, 0.7)]
}

pub fn light(c: &mut SceneCommands) {
    sky(c);
    let _ = c.spawn_light(sun(true));
}

/// The sky alone.
pub fn sky(c: &mut SceneCommands) {
    c.set_environment(Environment {
        atmosphere: Some(Atmosphere::default()),
        surroundings: Surroundings::Sky,
        ground: Some(LinearRgba::rgb(0.3, 0.28, 0.24)),
        ..Environment::default()
    });
}

/// The sun of that sky.
pub fn sun(shadows: bool) -> Light {
    Light::Directional(DirectionalLight {
        direction: Vec3::new(0.5, -0.8, -0.6),
        illuminance: Atmosphere::SUN,
        shadows,
        ..DirectionalLight::default()
    })
}

/// In front of the first rows.
pub fn camera(target: RenderTarget) -> Camera {
    Camera {
        position: DVec3::new(0.0, 4.2, 8.0),
        rotation: Quat::from_rotation_x(-0.36),
        background: Background::Sky,
        exposure: Exposure::Ev100(14.0),
        tonemapping: Tonemapping::AgX,
        object_ids: true,
        ..Camera::new(target)
    }
}

impl Faces {
    /// `count` things in rows of six from z = 0 on away from the camera. Every third row has joints.
    pub fn new(c: &mut SceneCommands, count: u32) -> Res<Self> {
        let ground = c.add_mesh(MeshData::plane(Vec2::splat(400.0))?);
        let earth = c.add_material(MaterialDesc::lit(LinearRgba::rgb(0.3, 0.28, 0.24)));
        let floor = c.spawn_mesh(MeshInstance {
            is_static: true,
            ..MeshInstance::new(ground, earth, LargeTransform::IDENTITY)
        });
        let mut color = |r, g, b, metallic| {
            c.add_material(MaterialDesc {
                base_color: LinearRgba::rgb(r, g, b),
                roughness: 0.4,
                metallic,
                ..MaterialDesc::default()
            })
        };
        let materials = [
            color(0.55, 0.24, 0.14, 0.0),
            color(0.75, 0.6, 0.35, 1.0),
            color(0.12, 0.35, 0.4, 0.0),
        ];
        let mut meshes = Vec::new();
        for joints in [false, true] {
            let suzanne = morphed(models::suzanne_levels()?, &SUZANNE, joints)?;
            let teapot = morphed(models::teapot_levels()?, &TEAPOT, joints)?;
            meshes.push([
                (c.add_mesh(suzanne), 0.98, 0.95),
                (c.add_mesh(teapot), 0.0, 0.5),
            ]);
        }
        let mut all = Vec::new();
        for i in 0..count {
            let (row, column) = (i / COLUMNS, i % COLUMNS);
            let joints = row % 3 == 1;
            let of = meshes.get(usize::from(joints)).ok_or("no meshes")?;
            let (mesh, lift, size) = *of.get(((row + column) % 2) as usize).ok_or("no mesh")?;
            let material = *materials.get((i % 3) as usize).ok_or("no material")?;
            let place = LargeTransform::new(
                DVec3::new(
                    (f64::from(column) - 2.5) * 2.7,
                    f64::from(lift * size),
                    f64::from(row) * -3.2,
                ),
                Quat::from_rotation_y((column as f32 - 2.5) * -0.12),
                Vec3::splat(size),
            );
            let id = c
                .spawn_mesh(MeshInstance::new(mesh, material, place).with_object(u64::from(i) + 1));
            all.push(Face { id, joints });
        }
        let mut used = vec![ground];
        used.extend(meshes.iter().flatten().map(|(mesh, ..)| *mesh));
        let faces = Self {
            all,
            floor,
            meshes: used,
            materials: [&materials[..], &[earth]].concat(),
        };
        faces.pose(c, 0.0)?;
        Ok(faces)
    }

    /// The shapes, and how those with joints lean.
    pub fn pose(&self, c: &mut SceneCommands, time: f32) -> Res<()> {
        for (i, face) in self.all.iter().enumerate() {
            c.set_morph_weights(face.id, &weights(i, time))?;
            if face.joints {
                let lean = (time * 2.0 + (i % 89) as f32).sin() * 0.45;
                let joints = [Affine3::IDENTITY, Affine3::from_rotation_z(lean)];
                c.set_joint_palette(face.id, &joints)?;
            }
        }
        Ok(())
    }

    /// Takes all of it away again, but for the light.
    pub fn remove(self, c: &mut SceneCommands) {
        c.despawn_mesh(self.floor);
        for face in self.all {
            c.despawn_mesh(face.id);
        }
        for mesh in self.meshes {
            c.remove_mesh(mesh);
        }
        for material in self.materials {
            c.remove_material(material);
        }
    }

    /// No shapes any more.
    pub fn plain(&self, c: &mut SceneCommands) -> Res<()> {
        for face in &self.all {
            c.set_morph_weights(face.id, &[])?;
        }
        Ok(())
    }
}
