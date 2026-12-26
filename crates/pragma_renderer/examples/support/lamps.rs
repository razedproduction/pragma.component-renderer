//! Scenes for many lamps at night and for surfaces behind each other (DECISIONS.md #86 to #90).
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;

use crate::budget::Budget;
use crate::{Setup, models};
use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId,
    RenderTarget, SceneCommands, SpatialFrame, SpatialFrameId,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Environment, Exposure, Light, MeshInstance, PointLight,
    Scene3dCommands, Sky, SpotLight,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Quat, Rect, Vec2, Vec3};

type Res<T> = Result<T, Box<dyn Error>>;

const MESHES: u32 = 10;
const MATERIALS: u32 = 10;

#[derive(Clone, Copy)]
pub struct Night {
    pub name: &'static str,
    /// The edge of the square map in metres.
    edge: f64,
    props: u32,
    /// Point lamps at fixed places, 3 m above the ground.
    lamps: u32,
    /// Moving spatial frames with 12 objects, two headlights and a lantern each.
    vehicles: u32,
    /// Panels that fill the view one behind the other, the farthest drawn first.
    panels: u32,
    views: u32,
    /// The props are teapots and Suzannes: many small triangles that hide each other and themselves.
    statues: bool,
    /// So many of the props walk.
    walkers: u32,
}

const PLAIN: Night = Night {
    name: "lamps",
    edge: 120.0,
    props: 3_000,
    lamps: 48,
    vehicles: 0,
    panels: 0,
    views: 1,
    statues: false,
    walkers: 0,
};

pub const NIGHTS: [Night; 7] = [
    PLAIN,
    Night {
        name: "city",
        edge: 1_000.0,
        props: 8_000,
        lamps: 1_000,
        ..PLAIN
    },
    Night {
        name: "convoy",
        edge: 400.0,
        lamps: 0,
        vehicles: 80,
        ..PLAIN
    },
    Night {
        name: "panels",
        lamps: 24,
        panels: 40,
        ..PLAIN
    },
    Night {
        name: "lampviews",
        views: 4,
        ..PLAIN
    },
    Night {
        name: "statues",
        edge: 60.0,
        props: 600,
        lamps: 36,
        statues: true,
        ..PLAIN
    },
    Night {
        name: "court",
        edge: 60.0,
        props: 600,
        lamps: 36,
        statues: true,
        walkers: 40,
        ..PLAIN
    },
];

/// Numbers that look random and are the same in every run, from 0 to 1.
fn chance(i: u32, salt: u32) -> f64 {
    let mut x = i.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    f64::from(x) / f64::from(u32::MAX)
}

struct Content {
    /// The first ones are for the props.
    meshes: Vec<MeshId>,
    materials: Vec<MaterialId>,
    glow: MaterialId,
    /// Each with its height above the ground at a scale of 1. Empty without them.
    statues: Vec<(MeshId, f64)>,
}

impl Content {
    fn new(commands: &mut SceneCommands, panels: u32, statues: bool) -> Res<Self> {
        let mut meshes = Vec::new();
        for i in 0..MESHES {
            let size = 1.0 - i as f32 * 0.03;
            meshes.push(commands.add_mesh(if i % 3 == 2 {
                MeshData::sphere(size * 0.6, 24, 16)?
            } else {
                MeshData::cuboid(Vec3::new(size, 1.0, 1.0))?
            }));
        }
        for _ in 0..panels {
            // One mesh each: draws go in the order of the meshes, so the depth test alone cannot
            // save the shading of the ones behind.
            meshes.push(commands.add_mesh(MeshData::cuboid(Vec3::ONE)?));
        }
        let materials = (0..MATERIALS)
            .map(|i| {
                let part = |n: u32| 0.2 + (i * n % 17) as f32 / 25.0;
                commands.add_material(MaterialDesc {
                    base_color: LinearRgba::rgb(part(3), part(5), part(7)),
                    roughness: 0.25 + part(11) * 0.7,
                    metallic: if i % 5 == 4 { 1.0 } else { 0.0 },
                    ..MaterialDesc::default()
                })
            })
            .collect();
        let glow = commands.add_material(MaterialDesc {
            emissive: LinearRgba::rgb(400.0, 320.0, 200.0),
            ..MaterialDesc::default()
        });
        let statues = if statues {
            vec![
                (commands.add_mesh(models::teapot(12)?), 0.0),
                (commands.add_mesh(models::suzanne()?), 0.95),
            ]
        } else {
            Vec::new()
        };
        Ok(Self {
            meshes,
            materials,
            glow,
            statues,
        })
    }

    fn object(&self, i: u32, at: DVec3, size: Vec3, turn: f32) -> Res<MeshInstance> {
        let mut transform = LargeTransform::from_translation(at);
        transform.rotation = Quat::from_rotation_y(turn);
        transform.scale = size;
        let mesh = self.meshes.get((i % MESHES) as usize);
        let material = self.materials.get((i / 7 % MATERIALS) as usize);
        let (mesh, material) = mesh.zip(material).ok_or("no content")?;
        Ok(MeshInstance::new(*mesh, *material, transform).with_object(u64::from(i) + 1))
    }

    /// What shines, as an object: a lamp is a few centimetres in size.
    fn bulb(&self, at: DVec3) -> Res<MeshInstance> {
        let mut bulb = self.object(0, at, Vec3::splat(0.12), 0.0)?;
        bulb.material = self.glow;
        Ok(bulb)
    }
}

impl Night {
    fn ground(&self, i: u32, salt: u32, y: f64) -> DVec3 {
        let at = |salt| (chance(i, salt) - 0.5) * self.edge;
        DVec3::new(at(salt), y, at(salt + 1))
    }

    /// Lamps on a grid, a little off their places.
    fn lamp(&self, i: u32) -> DVec3 {
        let side = f64::from(self.lamps.max(1)).sqrt().ceil();
        let step = self.edge / side;
        let at = |n: f64, salt| (n + 0.25 + chance(i, salt) * 0.5) * step - self.edge * 0.5;
        let i = f64::from(i);
        DVec3::new(at(i % side, 31), 3.0, at((i / side).floor(), 32))
    }

    /// Vehicles drive in circles of different sizes.
    fn pose(&self, vehicle: u32, step: u64) -> SpatialFrame {
        let radius = 8.0 + chance(vehicle, 41) * self.edge * 0.45;
        let angle = chance(vehicle, 42) * std::f64::consts::TAU + step as f64 * 0.2 / radius;
        SpatialFrame::new(
            DVec3::new(angle.cos() * radius, 0.0, angle.sin() * radius),
            DQuat::from_rotation_y(-angle),
        )
    }

    fn vehicle(
        &self,
        commands: &mut SceneCommands,
        content: &Content,
        id: SpatialFrameId,
        lights: bool,
    ) -> Res<()> {
        for i in 0..10 {
            let at = DVec3::new(
                f64::from(i % 2) * 1.6 - 0.8,
                0.5 + f64::from(i / 6) * 0.9,
                f64::from(i / 2 % 5) - 2.0,
            );
            let part = content.object(i, at, Vec3::new(1.5, 0.8, 0.9), 0.0)?;
            let _ = commands.spawn_mesh(part.in_frame(id));
        }
        for side in [-0.7, 0.7] {
            let at = DVec3::new(side, 0.7, 2.9);
            let _ = commands.spawn_mesh(content.bulb(at)?.in_frame(id));
            if lights {
                let _ = commands.spawn_light(Light::Spot(SpotLight {
                    position: at + DVec3::Z * 0.1,
                    direction: Vec3::new(0.0, -0.08, 1.0),
                    frame: Some(id),
                    lumens: 9_000.0,
                    range: 40.0,
                    inner_angle: 0.15,
                    outer_angle: 0.4,
                    ..SpotLight::default()
                }));
            }
        }
        if lights {
            let _ = commands.spawn_light(Light::Point(PointLight {
                position: DVec3::new(0.0, 2.2, 0.0),
                frame: Some(id),
                color: LinearRgba::rgb(1.0, 0.5, 0.1),
                lumens: 400.0,
                range: 6.0,
                ..PointLight::default()
            }));
        }
        Ok(())
    }

    fn camera(&self, setup: &Setup, target: RenderTarget, view: u32, frame: u64) -> Camera {
        let step = frame as f32;
        let half = |n: u32| Vec2::new((n % 2) as f32 * 0.5, (n / 2) as f32 * 0.5);
        let (position, turn) = if self.panels > 0 {
            (DVec3::new(f64::from(step) * 0.01, 1.7, 0.0), 0.0)
        } else {
            let way = f64::from(step) * 0.03;
            (DVec3::new(way, 1.7, way * 0.5), step * 0.02)
        };
        Camera {
            position,
            rotation: Quat::from_rotation_y(turn + view as f32 * std::f32::consts::FRAC_PI_2),
            exposure: Exposure::Ev100(4.0),
            viewport: (self.views > 1)
                .then(|| Rect::from_min_max(half(view), half(view) + Vec2::splat(0.5))),
            ..setup.camera(target)
        }
    }

    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let (mut budget, mut renderer) = setup.start(self.name)?;
        let surface = renderer.add_offscreen_surface(&setup.surface())?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let content = Content::new(&mut commands, self.panels, self.statues)?;
        let floor = Vec3::new(self.edge as f32, 0.2, self.edge as f32);
        let _ = commands.spawn_mesh(setup.still(content.object(
            0,
            DVec3::new(0.0, -0.1, 0.0),
            floor,
            0.0,
        )?));
        let mut walkers = Vec::new();
        for i in 0..setup.objects.unwrap_or(self.props) {
            let size = Vec3::splat(0.3 + chance(i, 3) as f32 * 1.2);
            let statue = content
                .statues
                .get(i as usize % content.statues.len().max(1));
            let above = statue.map_or(0.5, |(_, above)| *above);
            let at = self.ground(i, 1, f64::from(size.y) * above);
            let mut prop = content.object(i, at, size, i as f32)?;
            if let Some((mesh, _)) = statue {
                prop.mesh = *mesh;
            }
            if i < self.walkers {
                let id = commands.spawn_mesh(prop);
                walkers.push((id, prop.transform));
            } else {
                let _ = commands.spawn_mesh(setup.still(prop));
            }
        }
        // Walls with gaps, 12 m apart.
        for i in 0..(self.edge / 12.0) as u32 * 4 {
            let row = f64::from(i / 4) * 12.0 - self.edge * 0.5;
            let at = DVec3::new(self.ground(i, 5, 0.0).x, 1.5, row);
            let _ = commands.spawn_mesh(setup.still(content.object(
                i * 3,
                at,
                Vec3::new(9.0, 3.0, 0.2),
                0.0,
            )?));
        }
        for i in 0..self.panels {
            let depth = f64::from(self.panels - i) * 0.5 + 2.0;
            let mut panel = content.object(
                i * 7,
                DVec3::new(0.0, 1.7, -depth),
                Vec3::new(depth as f32 * 3.0, depth as f32 * 1.6, 0.1),
                0.0,
            )?;
            // They get smaller towards the camera less than they grow on the screen.
            panel.transform.translation.y += f64::from(i) * 0.02;
            panel.mesh = *content
                .meshes
                .get((MESHES + i) as usize)
                .ok_or("no panel")?;
            let _ = commands.spawn_mesh(setup.still(panel));
        }
        for i in 0..self.lamps {
            let _ = commands.spawn_mesh(MeshInstance {
                cast_shadows: false,
                ..setup.still(content.bulb(self.lamp(i))?)
            });
            if setup.lights {
                let warm = 0.35 + chance(i, 51) as f32 * 0.5;
                let _ = commands.spawn_light(Light::Point(PointLight {
                    position: self.lamp(i) - DVec3::Y * 0.1,
                    color: LinearRgba::rgb(1.0, 0.55 + warm * 0.4, warm),
                    lumens: 2_000.0,
                    range: 15.0,
                    shadows: setup.lamp_shadows(),
                    ..PointLight::default()
                }));
            }
        }
        let mut vehicles = Vec::new();
        for i in 0..self.vehicles {
            let id = commands.add_spatial_frame(self.pose(i, 0));
            self.vehicle(&mut commands, &content, id, setup.lights)?;
            vehicles.push(id);
        }
        // The Moon and a dark sky.
        let _ = commands.spawn_light(Light::Directional(DirectionalLight {
            illuminance: 0.3,
            ..setup.sun()
        }));
        let gray = |nits| LinearRgba::rgb(nits, nits, nits * 1.5);
        commands.set_environment(Environment {
            sky: Sky {
                zenith: gray(0.1),
                horizon: gray(0.2),
                ground: gray(0.05),
            },
            fog: setup.fog,
            surroundings: setup.surroundings(),
            ..Environment::default()
        });
        let cameras: Vec<_> = (0..self.views)
            .map(|view| commands.spawn_camera(self.camera(setup, target, view, 0)))
            .collect();
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands = renderer.commands();
            for (view, id) in (0..).zip(&cameras) {
                commands.update_camera(*id, self.camera(setup, target, view, frame));
            }
            for (i, (id, start)) in (0u32..).zip(&walkers) {
                let angle = frame as f64 * 0.02 + f64::from(i);
                let mut at = *start;
                at.translation += DVec3::new(angle.cos(), 0.0, angle.sin()) * 2.0;
                commands.set_mesh_transform(*id, at);
            }
            for (i, id) in (0..).zip(&vehicles) {
                commands.update_spatial_frame(*id, self.pose(i, frame));
            }
            renderer.apply(commands)?;
            let report = budget.render(&mut renderer, &pool, &input)?;
            // The ring may grow in the first frames.
            if !report.presented() || (frame > 8 && !report.warnings.is_empty()) {
                return Err(format!("{:?} {:?}", report.outcome, report.warnings).into());
            }
            input = input.next(1.0 / 60.0);
        }
        renderer.wait_idle()?;
        budget.print();
        setup.save(self.name, &mut renderer, surface)
    }
}
