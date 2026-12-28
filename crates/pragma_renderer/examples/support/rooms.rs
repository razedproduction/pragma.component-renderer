//! Two rooms with a door between them, for reflection probes (DECISIONS.md #199) and the patterns of spot lights
//! (#200): a warm one with teapots and Suzannes of metal, and a blue one behind it. No light comes in from
//! outside.
// Pictures and measurements: fixed arrays and pixel loops.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;

use pragma_renderer::core::{
    AssetError, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc, MaterialId,
    MaterialLayers, MeshData, MeshId, SceneCommands, TextureId,
};
use pragma_renderer::d3::{
    Environment, Light, LightId, LightPattern, MeshInstance, MeshInstanceId, PointLight, ProbeId,
    ProbeRefresh, ProbeSettings, ReflectionProbe, Scene3dCommands, Sky, SpotLight,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3, scalar};

use crate::models;

type Res<T> = Result<T, Box<dyn Error>>;

/// What the rooms have besides walls and lamps.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rooms {
    pub probes: Option<ProbeRefresh>,
    /// A picture in front of the spot light.
    pub pattern: bool,
    /// Lacquer, brushed metal and velvet.
    pub layers: bool,
    pub shadows: bool,
    /// A ball that mirrors all of the first room, where its probe is.
    pub ball: bool,
    /// Nothing but the camera moves.
    pub still: bool,
}

/// Where to look from, how, and how wide in radians.
#[allow(dead_code)] // Not for the window.
pub fn view() -> (DVec3, Quat, f32) {
    let turn = Quat::from_rotation_y(0.12) * Quat::from_rotation_x(-0.16);
    (DVec3::new(0.9, 2.1, 3.6), turn, 1.05)
}

/// Few frames until a probe is ready.
#[allow(dead_code)] // For pictures.
pub fn settings() -> ProbeSettings {
    ProbeSettings {
        count: 2,
        samples: 32,
        ..ProbeSettings::default()
    }
}

/// Stained glass: petals around the middle in leaded panes, as bright as the light in the brightest.
fn glass() -> Result<ImageData, AssetError> {
    const SIDE: u32 = 256;
    let mut bytes = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let at = |v: u32| (v as f32 + 0.5) / SIDE as f32 * 2.0 - 1.0;
            let (x, y) = (at(x), -at(y));
            let far = scalar::sqrt(x * x + y * y);
            let turn = scalar::atan2(x, y);
            let petals = 0.62 + 0.24 * scalar::cos(turn * 6.0);
            let lead = (far - petals).abs() < 0.03
                || (far - 0.2).abs() < 0.025
                || far > 0.94
                || scalar::sin(turn * 3.0).abs() * far < 0.035 && far > 0.2;
            let color = if lead {
                [6, 6, 8]
            } else if far < 0.2 {
                [255, 226, 120]
            } else if far < petals {
                [235, 60, 48]
            } else if y > 0.0 {
                [70, 120, 245]
            } else {
                [60, 205, 120]
            };
            bytes.extend(color);
            bytes.push(255);
        }
    }
    ImageData::new(ImageFormat::Rgba8UnormSrgb, SIDE, SIDE, bytes)
}

/// What the rooms consist of, to take them away again.
#[derive(Debug, Default)]
pub struct Built {
    meshes: Vec<MeshId>,
    materials: Vec<MaterialId>,
    textures: Vec<TextureId>,
    instances: Vec<MeshInstanceId>,
    lights: Vec<LightId>,
    probes: Vec<ProbeId>,
}

impl Built {
    #[allow(dead_code)] // For the window.
    pub fn remove(self, c: &mut SceneCommands) {
        for probe in self.probes {
            c.despawn_probe(probe);
        }
        for instance in self.instances {
            c.despawn_mesh(instance);
        }
        for light in self.lights {
            c.despawn_light(light);
        }
        for mesh in self.meshes {
            c.remove_mesh(mesh);
        }
        for material in self.materials {
            c.remove_material(material);
        }
        for texture in self.textures {
            c.remove_texture(texture);
        }
    }
}

pub fn build(commands: &mut SceneCommands, rooms: Rooms) -> Res<Built> {
    let mut all = Built::default();
    let teapot = commands.add_mesh(models::teapot(12)?);
    let suzanne = commands.add_mesh(models::suzanne()?);
    all.meshes.extend([teapot, suzanne]);
    let mut material = |rgb: [f32; 3], metallic, roughness, layers| {
        let id = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(rgb[0], rgb[1], rgb[2]),
            metallic,
            roughness,
            layers: if rooms.layers {
                layers
            } else {
                MaterialLayers::default()
            },
            ..MaterialDesc::default()
        });
        all.materials.push(id);
        id
    };
    let none = MaterialLayers::default();
    let coat = MaterialLayers {
        clearcoat: 1.0,
        ..none
    };
    let velvet = MaterialLayers {
        sheen_color: LinearRgba::rgb(0.5, 0.6, 0.9),
        sheen_roughness: 0.35,
        ..none
    };
    let cream = material([0.72, 0.66, 0.55], 0.0, 0.9, none);
    let red = material([0.6, 0.09, 0.06], 0.0, 0.8, none);
    let green = material([0.1, 0.42, 0.16], 0.0, 0.8, none);
    let blue = material([0.08, 0.2, 0.6], 0.0, 0.8, none);
    let wood = material([0.32, 0.18, 0.09], 0.0, 0.25, none);
    let chrome = material([0.95, 0.95, 0.95], 1.0, 0.06, none);
    let gold = material([1.0, 0.76, 0.33], 1.0, 0.25, none);
    let copper = material([0.95, 0.6, 0.5], 1.0, 0.5, none);
    let paint = material([0.03, 0.12, 0.35], 0.6, 0.45, coat);
    let cloth = material([0.05, 0.07, 0.16], 0.0, 0.8, velvet);

    // The middle and the size of each wall. The first room is 10 by 4 by 8 metres, the second one 6 deep.
    for (at, size, material) in [
        ([0.0, -0.1, -3.1], [10.4, 0.2, 14.6], wood),
        ([0.0, 4.1, -3.1], [10.4, 0.2, 14.6], cream),
        ([-5.1, 2.0, 0.0], [0.2, 4.0, 8.0], red),
        ([5.1, 2.0, 0.0], [0.2, 4.0, 8.0], green),
        ([0.0, 2.0, 4.1], [10.4, 4.0, 0.2], cream),
        // Around the door.
        ([-3.2, 2.0, -4.1], [4.0, 4.0, 0.2], cream),
        ([3.2, 2.0, -4.1], [4.0, 4.0, 0.2], cream),
        ([0.0, 3.5, -4.1], [2.4, 1.0, 0.2], cream),
        ([-5.1, 2.0, -7.2], [0.2, 4.0, 6.0], blue),
        ([5.1, 2.0, -7.2], [0.2, 4.0, 6.0], blue),
        ([0.0, 2.0, -10.3], [10.4, 4.0, 0.2], blue),
    ] {
        let mesh = commands.add_mesh(MeshData::cuboid(Vec3::from_array(size))?);
        all.meshes.push(mesh);
        let place = LargeTransform::from_translation(DVec3::from_array(at));
        all.instances.push(commands.spawn_mesh(MeshInstance {
            is_static: rooms.still,
            ..MeshInstance::new(mesh, material, place)
        }));
    }
    for (mesh, material, at, turn, scale) in [
        (teapot, chrome, [-1.5, 0.0, 0.4], -0.4, 0.42),
        (suzanne, gold, [0.6, 0.62, 0.7], 0.15, 0.62),
        (teapot, copper, [3.0, 0.0, -1.0], 0.5, 0.42),
        (suzanne, paint, [-3.4, 0.8, -1.6], 0.5, 0.8),
        (suzanne, cloth, [2.4, 0.5, 1.2], -0.4, 0.5),
        (teapot, gold, [0.2, 0.0, -6.4], 0.3, 0.5),
        (suzanne, chrome, [-1.5, 0.9, -7.6], 0.5, 0.9),
    ] {
        let place = LargeTransform::new(
            DVec3::from_array(at),
            Quat::from_rotation_y(turn),
            Vec3::splat(scale),
        );
        all.instances.push(commands.spawn_mesh(MeshInstance {
            is_static: rooms.still,
            ..MeshInstance::new(mesh, material, place)
        }));
    }
    if rooms.ball {
        // The probe is in the middle of it and does not see it: the inner side is not drawn.
        let ball = commands.add_mesh(MeshData::sphere(0.75, 96, 48)?);
        let mirror = commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.95, 0.95, 0.95),
            metallic: 1.0,
            roughness: 0.0,
            ..MaterialDesc::default()
        });
        all.meshes.push(ball);
        all.materials.push(mirror);
        let place = LargeTransform::from_translation(DVec3::new(0.0, 2.0, 0.0));
        all.instances.push(commands.spawn_mesh(MeshInstance {
            is_static: rooms.still,
            ..MeshInstance::new(ball, mirror, place)
        }));
    }

    commands.set_environment(Environment {
        sky: Sky {
            zenith: LinearRgba::BLACK,
            horizon: LinearRgba::BLACK,
            ground: LinearRgba::BLACK,
        },
        ..Environment::default()
    });
    let shadows = rooms.shadows.then_some(1.0);
    for (at, rgb, lumens) in [
        ([0.6, 3.5, 0.4], [1.0, 0.82, 0.6], 2_600.0),
        ([0.0, 3.4, -7.4], [0.7, 0.85, 1.0], 3_400.0),
    ] {
        all.lights
            .push(commands.spawn_light(Light::Point(PointLight {
                position: DVec3::from_array(at),
                color: LinearRgba::rgb(rgb[0], rgb[1], rgb[2]),
                lumens,
                shadows,
                ..PointLight::default()
            })));
    }
    let pattern = if rooms.pattern {
        let glass = commands.add_texture(glass()?);
        all.textures.push(glass);
        Some(LightPattern::new(glass))
    } else {
        None
    };
    // From above the camera onto the wall beside the door.
    let from = DVec3::new(-0.6, 3.7, 3.0);
    all.lights.push(commands.spawn_light(Light::Spot(SpotLight {
        position: from,
        direction: (DVec3::new(-3.0, 2.1, -4.0) - from).as_vec3(),
        lumens: 30_000.0,
        inner_angle: 0.21,
        outer_angle: 0.24,
        shadows,
        pattern,
        ..SpotLight::default()
    })));

    if let Some(refresh) = rooms.probes {
        for (z, depth) in [(0.0, 4.0), (-7.2, 3.0)] {
            all.probes.push(commands.spawn_probe(ReflectionProbe {
                position: DVec3::new(0.0, 2.0, z),
                // Up to the middle of the wall between them, so that all of its surfaces are inside.
                half_extents: Vec3::new(5.1, 2.1, depth + 0.1),
                blend: 0.1,
                outside: 0.0,
                refresh,
                ..ReflectionProbe::default()
            }));
        }
    }
    Ok(all)
}
