//! A field of Utah teapots and Suzannes (DECISIONS.md #203): two instance groups, or as many single objects in the
//! same places. Far away they can be impostors (DECISIONS.md #205).
// Placements and small counts.
#![allow(
    dead_code,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss
)]

use std::error::Error;

use crate::models;
use pragma_renderer::core::{
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, MeshLod, RenderTarget,
    SceneCommands, Tonemapping,
};
use pragma_renderer::d3::{
    Atmosphere, Background, Camera, DirectionalLight, Environment, Exposure, GroupInstance,
    InstanceGroup, InstanceGroupId, Light, MeshInstance, MeshInstanceId, Scene3dCommands,
    Surroundings,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Transform, Vec2, Vec3};

type Res<T> = Result<T, Box<dyn Error>>;

/// Metres from one to the next.
const APART: f32 = 3.5;

#[derive(Clone, Copy, PartialEq)]
pub enum Made {
    Groups,
    Singles,
}

/// Below how many pixels across the things of a pictured field are impostors.
pub const PICTURED: f32 = 24.0;

/// A model with its levels, the last ones replaced by a picture if it is to be `pictured`.
fn leveled(mut levels: Vec<MeshData>, pictured: bool) -> Res<MeshData> {
    if !pictured {
        return models::with_levels(levels);
    }
    levels.retain(|level| MeshLod::new(level.clone()).pixels() > PICTURED);
    Ok(models::with_levels(levels)?.with_impostor(PICTURED)?)
}

/// One kind of things.
struct Bed {
    group: InstanceGroup,
    made: Option<InstanceGroupId>,
    singles: Vec<MeshInstanceId>,
    things: Vec<GroupInstance>,
    /// The height of the middle of the mesh above the ground.
    lift: f32,
}

pub struct Field {
    beds: Vec<Bed>,
    material: (MaterialId, MaterialDesc),
    ground: (MeshInstanceId, MeshId, MaterialId),
}

/// Always the same from 0 to 1.
fn dice(i: u32, salt: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9e37_79b9) ^ salt.wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 15)).wrapping_mul(0x2c1b_3c6d);
    x = (x ^ (x >> 12)).wrapping_mul(0x297a_2d39);
    ((x ^ (x >> 15)) >> 8) as f32 / 16_777_216.0
}

/// How wide a field of `count` things is.
pub fn width(count: u32) -> f32 {
    (count as f32).sqrt().ceil() * APART
}

/// A low sun behind the camera, with its sky.
pub fn light(c: &mut SceneCommands) {
    sky(c);
    let _ = c.spawn_light(sun(true));
}

/// The sky alone.
pub fn sky(c: &mut SceneCommands) {
    c.set_environment(Environment {
        atmosphere: Some(Atmosphere::default()),
        surroundings: Surroundings::Sky,
        ground: Some(LinearRgba::rgb(0.24, 0.27, 0.16)),
        ..Environment::default()
    });
}

/// The sun of that sky.
pub fn sun(shadows: bool) -> Light {
    Light::Directional(DirectionalLight {
        direction: Vec3::new(0.5, -0.55, -0.7),
        illuminance: Atmosphere::SUN,
        shadows,
        ..DirectionalLight::default()
    })
}

/// Over the heads at the front edge.
pub fn camera(target: RenderTarget) -> Camera {
    Camera {
        position: DVec3::new(0.0, 4.2, 3.5),
        rotation: Quat::from_rotation_x(-0.2),
        background: Background::Sky,
        exposure: Exposure::Ev100(14.0),
        tonemapping: Tonemapping::AgX,
        object_ids: true,
        ..Camera::new(target)
    }
}

impl Field {
    /// `count` things on the ground, in rows from z = 0 on away from the camera, half of them to each side of x = 0.
    /// `colors` gives each its own: only groups have that without more materials.
    pub fn plant(
        c: &mut SceneCommands,
        count: u32,
        made: Made,
        colors: bool,
        pictured: bool,
    ) -> Res<Self> {
        let ground = c.add_mesh(MeshData::plane(Vec2::splat(width(count) + 400.0))?);
        let earth = c.add_material(MaterialDesc::lit(LinearRgba::rgb(0.24, 0.27, 0.16)));
        let floor = c.spawn_mesh(MeshInstance {
            is_static: true,
            ..MeshInstance::new(ground, earth, LargeTransform::IDENTITY)
        });
        let clay = MaterialDesc {
            base_color: if colors {
                LinearRgba::WHITE
            } else {
                LinearRgba::rgb(0.6, 0.42, 0.3)
            },
            roughness: 0.45,
            ..MaterialDesc::default()
        };
        let material = c.add_material(clay);
        let meshes: [(MeshId, f32); 2] = [
            (
                c.add_mesh(leveled(models::teapot_levels()?, pictured)?),
                0.0,
            ),
            (
                c.add_mesh(leveled(models::suzanne_levels()?, pictured)?),
                0.98,
            ),
        ];
        let mut beds = meshes.map(|(mesh, lift)| Bed::new(mesh, material, lift));
        let columns = (count as f32).sqrt().ceil() as u32;
        for i in 0..count {
            let (row, column) = (i / columns, i % columns);
            let away = |salt| (dice(i, salt) - 0.5) * 0.4;
            let kind = usize::from(dice(i, 1) > 0.5);
            let Some(bed) = beds.get_mut(kind) else {
                continue;
            };
            let size = 0.45 + dice(i, 2) * 0.35;
            let place = Vec3::new(
                (column as f32 + 0.5 + away(3)) * APART - width(count) * 0.5,
                bed.lift * size,
                -(row as f32 + 0.5 + away(4)) * APART,
            );
            let turn = Quat::from_rotation_y(dice(i, 5) * 6.3);
            let part = |salt| 0.08 + dice(i, salt) * dice(i, salt) * 0.8;
            bed.things.push(GroupInstance {
                color: if colors {
                    LinearRgba::rgb(part(6), part(7), part(8))
                } else {
                    LinearRgba::WHITE
                },
                object: u64::from(i) + 1,
                ..GroupInstance::new(Transform::from_scale_rotation_translation(
                    Vec3::splat(size),
                    turn,
                    place,
                ))
            });
        }
        let mut beds = Vec::from(beds);
        for bed in &mut beds {
            match made {
                Made::Groups => {
                    let id = c.spawn_group(bed.group);
                    c.set_group_instances(id, 0, &bed.things)?;
                    bed.made = Some(id);
                }
                Made::Singles => {
                    for thing in &bed.things {
                        bed.singles.push(c.spawn_mesh(bed.group.instance(thing)));
                    }
                }
            }
        }
        Ok(Self {
            beds,
            material: (material, clay),
            ground: (floor, ground, earth),
        })
    }

    /// Lets the first of `parts` parts of all things hop.
    pub fn hop(&mut self, c: &mut SceneCommands, parts: usize, time: f32) -> Res<()> {
        for bed in &mut self.beds {
            let some = bed.things.len().div_ceil(parts);
            for (i, thing) in (0u16..).zip(bed.things.iter_mut().take(some)) {
                let hop = (time * 5.0 + f32::from(i % 97)).sin().max(0.0);
                let at = &mut thing.transform.translation;
                at.y = bed.lift * thing.transform.scale.x + hop * 0.5;
            }
            let some = bed.things.get(..some).unwrap_or_default();
            if let Some(id) = bed.made {
                c.set_group_instances(id, 0, some)?;
            }
            for (id, thing) in bed.singles.iter().zip(some) {
                c.set_mesh_transform(*id, bed.group.instance(thing).transform);
            }
        }
        Ok(())
    }

    /// Gives the material another roughness, which makes all pictures of it anew.
    pub fn polish(&self, c: &mut SceneCommands, roughness: f32) {
        let (material, clay) = self.material;
        c.replace_material(material, MaterialDesc { roughness, ..clay });
    }

    /// Takes all of it away again, but for the light.
    pub fn remove(self, c: &mut SceneCommands) {
        let (floor, ground, earth) = self.ground;
        c.despawn_mesh(floor);
        for bed in self.beds {
            if let Some(id) = bed.made {
                c.despawn_group(id);
            }
            for id in bed.singles {
                c.despawn_mesh(id);
            }
            c.remove_mesh(bed.group.mesh);
        }
        c.remove_mesh(ground);
        c.remove_material(earth);
        c.remove_material(self.material.0);
    }

    /// Changes what the things of a kind have in common.
    pub fn change(&mut self, c: &mut SceneCommands, change: impl Fn(&mut InstanceGroup)) {
        for bed in &mut self.beds {
            change(&mut bed.group);
            if let Some(id) = bed.made {
                c.update_group(id, bed.group);
            }
        }
    }
}

impl Bed {
    fn new(mesh: MeshId, material: MaterialId, lift: f32) -> Self {
        let place = LargeTransform::from_translation(DVec3::ZERO);
        Self {
            group: InstanceGroup::new(mesh, material, place),
            made: None,
            singles: Vec::new(),
            things: Vec::new(),
            lift,
        }
    }
}
