//! Scenes with known light: the color chart (DECISIONS.md #139), and four places that take their numbers
//! from `docs/light-reference.md` (#140): by a candle, in a room, in a street at night and at noon. Each
//! has surfaces whose light can be worked out by hand. `tests/reference.rs` does that.
// Fixed tables and small sums. Not everyone who includes this uses all of it.
#![allow(
    dead_code,
    clippy::arithmetic_side_effects,
    clippy::cast_precision_loss
)]

use std::error::Error;
use std::f32::consts::{FRAC_PI_2, PI};

use pragma_renderer::core::{
    LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId, RenderTarget,
    SceneCommands, Tonemapping,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Environment, Exposure, Light, LightId, MeshInstance, MeshInstanceId,
    PointLight, Scene3dCommands, Sky, SpotLight,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2, Vec3};

use super::models;

/// The patches of the chart from the top left, a row after the other: how much of red, green and blue
/// they reflect. Our own numbers: gray, the pure hues, pale ones, and things of the world.
pub const PATCHES: [[f32; 3]; 24] = [
    [0.90, 0.90, 0.90],
    [0.59, 0.59, 0.59],
    [0.36, 0.36, 0.36],
    [0.18, 0.18, 0.18],
    [0.09, 0.09, 0.09],
    [0.03, 0.03, 0.03],
    [0.60, 0.04, 0.03],
    [0.70, 0.55, 0.03],
    [0.05, 0.42, 0.06],
    [0.03, 0.40, 0.48],
    [0.03, 0.06, 0.45],
    [0.50, 0.05, 0.35],
    [0.62, 0.36, 0.33],
    [0.70, 0.64, 0.38],
    [0.38, 0.60, 0.40],
    [0.36, 0.58, 0.64],
    [0.34, 0.40, 0.66],
    [0.60, 0.38, 0.56],
    // Dry and wet earth, a leaf, dark and light skin, the sky.
    [0.30, 0.20, 0.12],
    [0.10, 0.06, 0.04],
    [0.09, 0.17, 0.04],
    [0.14, 0.07, 0.04],
    [0.58, 0.34, 0.24],
    [0.17, 0.30, 0.56],
];

/// What a gray card reflects.
pub const CARD: f32 = 0.18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Chart,
    Candle,
    Room,
    Street,
    Noon,
}

/// A flat matte surface that faces `normal`.
#[derive(Debug, Clone, Copy)]
pub struct Patch {
    pub center: DVec3,
    pub normal: Vec3,
    pub color: LinearRgba,
}

/// The light of a place, its camera and what is measured there.
pub struct Scene {
    pub lights: Vec<Light>,
    pub sky: Sky,
    /// The illuminance of the patches in lux, worked out by hand.
    pub lux: f32,
    pub patches: Vec<Patch>,
    /// The side of a patch in metres.
    side: f32,
    /// The size of the models: 1 is a teapot of about 3 m.
    scale: f32,
    /// What is seen of the light sources: a box with a size at a place, in nits.
    glows: Vec<(DVec3, Vec3, LinearRgba)>,
}

fn even(nits: LinearRgba) -> Sky {
    Sky {
        zenith: nits,
        horizon: nits,
        ground: nits,
    }
}

fn gray(value: f32) -> LinearRgba {
    LinearRgba::rgb(value, value, value)
}

/// What an incident light meter shows for so many lux, with its usual constant of 250.
pub fn incident_ev100(lux: f32) -> f32 {
    (lux / 2.5).log2()
}

impl Place {
    pub const ALL: [Self; 5] = [
        Self::Chart,
        Self::Candle,
        Self::Room,
        Self::Street,
        Self::Noon,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Chart => "chart",
            Self::Candle => "candle",
            Self::Room => "room",
            Self::Street => "street",
            Self::Noon => "noon",
        }
    }

    pub fn scene(self) -> Scene {
        // A card that lies on the ground.
        let card = |x, z| {
            vec![Patch {
                center: DVec3::new(x, 0.002, z),
                normal: Vec3::Y,
                color: gray(CARD),
            }]
        };
        match self {
            Self::Chart => Scene {
                // 10,000 lux from the front, 0.6 of them on the chart, and 200 nits all around, which
                // are 200 pi lux.
                lights: vec![Light::Directional(DirectionalLight {
                    direction: Vec3::new(-0.48, -0.64, -0.6),
                    illuminance: 10_000.0,
                    ..DirectionalLight::default()
                })],
                sky: even(gray(200.0)),
                lux: 6_628.0,
                patches: (0..24u8)
                    .zip(PATCHES)
                    .map(|(i, [r, g, b])| Patch {
                        center: DVec3::new(
                            (f64::from(i % 6) - 2.5) * 0.56,
                            2.4 - f64::from(i / 6) * 0.56,
                            0.0,
                        ),
                        normal: Vec3::Z,
                        color: LinearRgba::rgb(r, g, b),
                    })
                    .collect(),
                side: 0.5,
                scale: 1.0,
                glows: Vec::new(),
            },
            Self::Candle => {
                let light = LinearRgba::black_body(1_850.0);
                let flame = DVec3::new(0.0, 0.3, -0.15);
                Scene {
                    // 1 cd, 0.3 m above the table and 0.4 m from the card: 0.5 m away, at an angle with
                    // the cosine 0.6. That is 1 / 0.25 * 0.6.
                    lights: vec![Light::Point(PointLight {
                        position: flame,
                        color: light,
                        lumens: 4.0 * PI,
                        ..PointLight::default()
                    })],
                    sky: even(LinearRgba::BLACK),
                    lux: 2.4,
                    patches: card(0.0, 0.25),
                    side: 0.08,
                    scale: 0.07,
                    // 1 cd from 1 square centimetre are 10,000 nits.
                    glows: vec![
                        (
                            flame,
                            Vec3::new(0.007, 0.0143, 0.007),
                            light.scaled(10_000.0),
                        ),
                        (
                            flame - DVec3::Y * 0.155,
                            Vec3::new(0.022, 0.29, 0.022),
                            light.scaled(3.0),
                        ),
                    ],
                }
            }
            Self::Room => {
                let light = LinearRgba::black_body(3_000.0);
                Scene {
                    // 1,521 lm are 121.0 cd in all directions, 1.5 m above the card: 53.8 lux. The walls
                    // give 10 more, as much as an even light of 10 / pi nits.
                    lights: vec![Light::Point(PointLight {
                        position: DVec3::new(0.0, 1.5, 0.25),
                        color: light,
                        lumens: 1_521.0,
                        ..PointLight::default()
                    })],
                    sky: even(light.scaled(10.0 / PI)),
                    lux: 63.8,
                    patches: card(0.0, 0.25),
                    side: 0.08,
                    scale: 0.07,
                    glows: Vec::new(),
                }
            }
            Self::Street => {
                let light = LinearRgba::black_body(4_000.0);
                let mut lights = Vec::new();
                let mut glows = vec![
                    // A sign of 80 nits, and what carries it.
                    (
                        DVec3::new(-9.0, 4.2, -9.0),
                        Vec3::new(4.0, 1.2, 0.1),
                        LinearRgba::rgb(0.25, 1.0, 0.9)
                            .scaled(80.0 / LinearRgba::rgb(0.25, 1.0, 0.9).luminance()),
                    ),
                    (
                        DVec3::new(-9.0, 1.8, -9.1),
                        Vec3::new(0.15, 3.6, 0.15),
                        LinearRgba::BLACK,
                    ),
                ];
                for z in [2.6, -27.4, -57.4] {
                    let head = DVec3::new(6.0, 8.0, z);
                    // 6,960 lm, all of them downwards: 6,960 / 2 pi are 1,108 cd, as much as a light of
                    // twice the lumens has in all directions.
                    lights.push(Light::Spot(SpotLight {
                        position: head,
                        color: light,
                        lumens: 2.0 * 6_960.0,
                        inner_angle: 1.0,
                        outer_angle: 1.35,
                        ..SpotLight::default()
                    }));
                    // As bright as those candela from 0.12 square metres.
                    let nits = light.scaled(9_200.0);
                    glows.push((head + DVec3::Y * 0.1, Vec3::new(0.6, 0.06, 0.2), nits));
                    let pole = (DVec3::new(6.4, 4.0, z), Vec3::new(0.12, 8.0, 0.12));
                    glows.push((pole.0, pole.1, LinearRgba::BLACK));
                }
                // A full moon, 0.1 lux, whose color is that of the renderer's white: no source confirmed
                // another.
                lights.push(Light::Directional(DirectionalLight {
                    direction: Vec3::new(0.48, -0.8, -0.36),
                    illuminance: 0.1,
                    ..DirectionalLight::default()
                }));
                Scene {
                    // 8 m high and 6 m aside: 10 m away with the cosine 0.8 are 1,108 / 100 * 0.8. The
                    // moon adds 0.08; the other lamps are at the end of their cones.
                    lights,
                    sky: even(gray(0.001)),
                    lux: 8.9,
                    patches: card(0.0, 2.6),
                    side: 0.9,
                    scale: 1.0,
                    glows,
                }
            }
            Self::Noon => Scene {
                // 100,000 lux at a height of 53 degrees, whose sine is 0.8, and 20,000 from the blue sky:
                // 20,000 / pi nits straight up. The ground gives back about a fifth of all.
                lights: vec![Light::Directional(DirectionalLight {
                    direction: Vec3::new(-0.36, -0.8, -0.48),
                    color: LinearRgba::daylight(5_500.0),
                    illuminance: 100_000.0,
                    ..DirectionalLight::default()
                })],
                sky: Sky {
                    zenith: LinearRgba::daylight(15_000.0).scaled(20_000.0 / PI),
                    horizon: LinearRgba::daylight(8_000.0).scaled(9_000.0),
                    ground: LinearRgba::daylight(5_500.0).scaled(6_400.0),
                },
                lux: 100_000.0,
                patches: card(0.0, 2.6),
                side: 0.9,
                scale: 1.0,
                glows: Vec::new(),
            },
        }
    }
}

impl Scene {
    pub fn environment(&self) -> Environment {
        Environment {
            sky: self.sky,
            ..Environment::default()
        }
    }

    /// A camera set for the light as an incident meter would.
    pub fn camera(&self, target: RenderTarget) -> Camera {
        let (position, down) = if self.patches.len() > 1 {
            (DVec3::new(0.0, 2.1, 6.4), -0.1)
        } else {
            (DVec3::new(0.4, 3.9, 10.0) * f64::from(self.scale), -0.27)
        };
        Camera {
            position,
            rotation: Quat::from_rotation_x(down),
            exposure: Exposure::Ev100(incident_ev100(self.lux)),
            tonemapping: Tonemapping::AgX,
            ..Camera::new(target)
        }
    }

    /// The models, the patches, the light and the sky.
    pub fn spawn(&self, commands: &mut SceneCommands) -> Result<Spawned, Box<dyn Error>> {
        let mut all = Spawned::default();
        let c = commands;
        let (teapot, suzanne) = (models::teapot(12)?, models::suzanne()?);
        models::check("teapot", &teapot)?;
        models::check("suzanne", &suzanne)?;
        let teapot = all.mesh(c, teapot);
        let suzanne = all.mesh(c, suzanne);
        let square = all.mesh(c, MeshData::plane(Vec2::ONE)?);
        let cube = all.mesh(c, MeshData::cuboid(Vec3::ONE)?);

        let ground = all.material(c, [0.32, 0.27, 0.22], 0.0, 0.9);
        let floor = Vec3::new(400.0, 1.0, 400.0) * self.scale;
        all.place(c, square, ground, DVec3::ZERO, Quat::IDENTITY, floor);
        let glazed = all.material(c, [0.1, 0.25, 0.6], 0.0, 0.25);
        let clay = all.material(c, [0.55, 0.6, 0.5], 0.0, 0.8);
        let copper = all.material(c, [0.95, 0.65, 0.3], 1.0, 0.35);
        // Beside the chart, not in front of it.
        let chart = self.patches.len() > 1;
        let aside = if chart { 1.0 } else { 0.0 };
        for (mesh, material, at, turn, size) in [
            (teapot, glazed, [-3.9 - aside, 0.0, -aside], -0.5, 1.0),
            (suzanne, clay, [3.6, 1.0, 0.4 - aside], -0.35, 1.05),
            (teapot, copper, [3.4, 0.0, -5.0], 2.6, 1.2),
            (suzanne, copper, [-2.6, 1.9, -5.4], 0.4, 2.0),
        ] {
            let at = DVec3::from_array(at) * f64::from(self.scale);
            let size = Vec3::splat(size * self.scale);
            all.place(c, mesh, material, at, Quat::from_rotation_y(turn), size);
        }

        for patch in &self.patches {
            let LinearRgba { r, g, b, .. } = patch.color;
            let color = all.material(c, [r, g, b], 0.0, 1.0);
            let turn = if patch.normal == Vec3::Z {
                Quat::from_rotation_x(FRAC_PI_2)
            } else {
                Quat::IDENTITY
            };
            let size = Vec3::splat(self.side);
            all.place(c, square, color, patch.center, turn, size);
        }
        if chart {
            let back = all.material(c, [0.02; 3], 0.0, 0.9);
            let (at, size) = (DVec3::new(0.0, 1.56, -0.06), Vec3::new(3.5, 2.4, 0.1));
            all.place(c, cube, back, at, Quat::IDENTITY, size);
        }
        for &(at, size, emissive) in &self.glows {
            let glow = c.add_material(MaterialDesc {
                base_color: gray(0.03),
                emissive,
                ..MaterialDesc::default()
            });
            all.materials.push(glow);
            all.place(c, cube, glow, at, Quat::IDENTITY, size);
        }
        all.lights = self.lights.iter().map(|l| c.spawn_light(*l)).collect();
        c.set_environment(self.environment());
        Ok(all)
    }
}

/// What a scene consists of, to take it away again.
#[derive(Debug, Default)]
pub struct Spawned {
    meshes: Vec<MeshId>,
    materials: Vec<MaterialId>,
    instances: Vec<MeshInstanceId>,
    lights: Vec<LightId>,
}

impl Spawned {
    fn mesh(&mut self, c: &mut SceneCommands, data: MeshData) -> MeshId {
        let mesh = c.add_mesh(data);
        self.meshes.push(mesh);
        mesh
    }

    fn material(
        &mut self,
        c: &mut SceneCommands,
        [r, g, b]: [f32; 3],
        metallic: f32,
        roughness: f32,
    ) -> MaterialId {
        let material = c.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(r, g, b),
            metallic,
            roughness,
            ..MaterialDesc::default()
        });
        self.materials.push(material);
        material
    }

    fn place(
        &mut self,
        c: &mut SceneCommands,
        mesh: MeshId,
        material: MaterialId,
        at: DVec3,
        turn: Quat,
        size: Vec3,
    ) {
        let place = LargeTransform::new(at, turn, size);
        let instance = c.spawn_mesh(MeshInstance::new(mesh, material, place));
        self.instances.push(instance);
    }

    /// Gives shadows to the lights of `scene`, whose [`Scene::spawn`] this is, or takes them away.
    #[allow(dead_code, reason = "not every example that has this file does")]
    pub fn shadows(&self, c: &mut SceneCommands, scene: &Scene, on: bool) {
        for (id, light) in self.lights.iter().zip(&scene.lights) {
            let mut light = *light;
            match &mut light {
                Light::Directional(sun) => sun.shadows = on,
                Light::Point(lamp) => lamp.shadows = on.then_some(1.0),
                Light::Spot(lamp) => lamp.shadows = on.then_some(1.0),
                _ => {}
            }
            c.update_light(*id, light);
        }
    }

    /// The sun of the scene, if it has one, as it is above the air and so high, in radians.
    #[allow(dead_code)] // For the window.
    pub fn sun(&self, c: &mut SceneCommands, scene: &Scene, height: f32, shadows: bool) {
        for (id, light) in self.lights.iter().zip(&scene.lights) {
            if let Light::Directional(sun) = light {
                let flat = Vec3::new(sun.direction.x, 0.0, sun.direction.z).normalize_or(Vec3::Z);
                let up = Vec3::Y * f32::sin(height);
                let light = DirectionalLight {
                    direction: flat * f32::sin(FRAC_PI_2 - height) - up,
                    color: LinearRgba::WHITE,
                    illuminance: pragma_renderer::d3::Atmosphere::SUN,
                    shadows,
                };
                c.update_light(*id, Light::Directional(light));
            }
        }
    }

    /// Another light in place of the sun of the scene.
    #[allow(dead_code)] // For the window.
    pub fn sunlight(&self, c: &mut SceneCommands, scene: &Scene, light: DirectionalLight) {
        for (id, _) in self
            .lights
            .iter()
            .zip(&scene.lights)
            .filter(|(_, light)| matches!(light, Light::Directional(_)))
        {
            c.update_light(*id, Light::Directional(light));
        }
    }

    pub fn remove(self, c: &mut SceneCommands) {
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
    }
}
