//! Scenes that are larger than what their cameras see: what culling is for, and its worst case.
// Measurements: small counts and placements.
#![allow(clippy::arithmetic_side_effects, clippy::cast_precision_loss)]

use std::error::Error;

use crate::Setup;
use crate::budget::Budget;
use pragma_renderer::core::{
    FrameInput, LargeTransform, LinearRgba, MaterialDesc, MaterialId, MeshData, MeshId,
    RenderTarget, SceneCommands, SpatialFrame, SpatialFrameId, SurfaceDesc,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Light, MeshInstance, MeshInstanceId, Projection, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Quat, Rect, Vec2, Vec3};

type Res<T> = Result<T, Box<dyn Error>>;

const MESHES: u32 = 10;
const MATERIALS: u32 = 10;

/// Where the cameras are and where they look.
#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// From the middle, turning and flying.
    Inside,
    /// From outside at everything, coming slowly nearer.
    Outside,
    /// Four views from the middle to four sides, turning.
    Around,
}

#[derive(Clone, Copy)]
pub struct World {
    pub name: &'static str,
    /// A cube of places with this many along an edge, some of them empty at the end.
    objects: u32,
    /// The edge of that cube in metres.
    edge: f64,
    /// The half size of an object in metres.
    size: f32,
    look: Look,
    /// Spatial frames in the same cube, with this many objects in each.
    frames: u32,
    crew: u32,
    /// Frames that move, objects that are replaced, and frames that are replaced with their
    /// objects, in every frame.
    moved_frames: u32,
    replaced: u32,
    replaced_frames: u32,
}

const PLAIN: World = World {
    name: "world",
    objects: 100_000,
    edge: 8_192.0,
    size: 10.0,
    look: Look::Inside,
    frames: 0,
    crew: 0,
    moved_frames: 0,
    replaced: 0,
    replaced_frames: 0,
};

pub const WORLDS: [World; 7] = [
    PLAIN,
    World {
        name: "overview",
        size: 60.0,
        look: Look::Outside,
        ..PLAIN
    },
    World {
        name: "around",
        look: Look::Around,
        ..PLAIN
    },
    World {
        name: "fleets",
        objects: 10_000,
        frames: 1_000,
        crew: 40,
        moved_frames: 200,
        ..PLAIN
    },
    World {
        name: "traffic",
        objects: 40_000,
        frames: 200,
        crew: 40,
        replaced: 100,
        replaced_frames: 4,
        ..PLAIN
    },
    World {
        name: "dust",
        objects: 40_000,
        // 0.2 pixels and less.
        size: 1.0,
        look: Look::Outside,
        ..PLAIN
    },
    World {
        name: "yard",
        objects: 20_000,
        // One cell.
        edge: 1_000.0,
        size: 2.0,
        ..PLAIN
    },
];

/// Place `i` of a cube with `count` places.
fn place(i: u32, count: u32, edge: f64) -> DVec3 {
    let side = f64::from(count.max(1)).cbrt().ceil() as u32;
    let at = |n: u32| (f64::from(n % side) + 0.5) / f64::from(side) - 0.5;
    DVec3::new(at(i), at(i / side), at(i / side / side)) * edge
}

struct Content {
    meshes: Vec<MeshId>,
    materials: Vec<MaterialId>,
}

impl Content {
    fn new(commands: &mut SceneCommands) -> Res<Self> {
        let mut meshes = Vec::new();
        for i in 0..MESHES {
            let size = 1.0 - i as f32 * 0.01;
            meshes.push(commands.add_mesh(MeshData::cuboid(Vec3::new(size, 1.0, 1.0))?));
        }
        let materials = (0..MATERIALS)
            .map(|i| {
                let part = |n: u32| (i * n % 17) as f32 / 17.0;
                commands.add_material(MaterialDesc {
                    base_color: LinearRgba::rgb(part(3), part(5), part(7)),
                    ..MaterialDesc::default()
                })
            })
            .collect();
        Ok(Self { meshes, materials })
    }

    fn instance(&self, i: u32, at: DVec3, size: f32) -> Res<MeshInstance> {
        let mut transform = LargeTransform::from_translation(at);
        transform.rotation = Quat::from_rotation_y(i as f32 * 0.1);
        transform.scale = Vec3::splat(size);
        let mesh = self.meshes.get((i % MESHES) as usize);
        let material = self.materials.get((i / 7 % MATERIALS) as usize);
        let (mesh, material) = mesh.zip(material).ok_or("no content")?;
        Ok(MeshInstance::new(*mesh, *material, transform).with_object(u64::from(i) + 1))
    }
}

type Fleet = (SpatialFrameId, Vec<MeshInstanceId>);

impl World {
    fn pose(&self, fleet: u32, step: u64) -> SpatialFrame {
        // Between the places of the plain objects.
        let at = place(fleet, self.frames, self.edge) + DVec3::splat(31.0);
        let turn = step as f64 * 0.01 + f64::from(fleet);
        SpatialFrame::new(
            at + DVec3::new(step as f64 * 0.5, 0.0, 0.0),
            DQuat::from_rotation_y(turn),
        )
    }

    fn fleet(
        &self,
        commands: &mut SceneCommands,
        content: &Content,
        fleet: u32,
        step: u64,
    ) -> Res<Fleet> {
        let frame = commands.add_spatial_frame(self.pose(fleet, step));
        let mut crew = Vec::new();
        for i in 0..self.crew {
            let object = content.instance(i, place(i, self.crew, 60.0), self.size * 0.5)?;
            crew.push(commands.spawn_mesh(object.in_frame(frame)));
        }
        Ok((frame, crew))
    }

    fn camera(&self, target: RenderTarget, view: u32, frame: u64) -> Camera {
        let step = frame as f32;
        let (position, rotation) = match self.look {
            Look::Outside => (
                DVec3::new(0.0, 0.0, self.edge * 1.9 - f64::from(step)),
                Quat::IDENTITY,
            ),
            // A turn through all directions within the shortest measurement.
            Look::Inside | Look::Around => (
                DVec3::new(f64::from(step) * 0.7, 0.0, f64::from(step) * 0.4),
                Quat::from_rotation_y(step * 0.06 + view as f32 * std::f32::consts::FRAC_PI_2),
            ),
        };
        let half = |n: u32| Vec2::new((n % 2) as f32 * 0.5, (n / 2) as f32 * 0.5);
        Camera {
            position,
            rotation,
            projection: Projection::Perspective {
                fov_y: std::f32::consts::FRAC_PI_4,
                near: 0.1,
            },
            viewport: (self.look == Look::Around)
                .then(|| Rect::from_min_max(half(view), half(view) + Vec2::splat(0.5))),
            ..Camera::new(target)
        }
    }

    pub fn measure(&self, setup: &Setup) -> Res<()> {
        let objects = setup.objects.unwrap_or(self.objects);
        let (mut budget, mut renderer) = setup.start(self.name)?;
        let surface = renderer.add_offscreen_surface(&SurfaceDesc {
            width: 1280,
            height: 720,
            ..SurfaceDesc::default()
        })?;
        let target = RenderTarget::Surface(surface);
        let mut commands = renderer.commands();
        let content = Content::new(&mut commands)?;
        let object = |i: u32| {
            let at = place(i, objects, self.edge);
            content.instance(i, at, self.size)
        };
        let mut ids = Vec::new();
        for i in 0..objects {
            ids.push(commands.spawn_mesh(object(i)?));
        }
        let mut fleets = Vec::new();
        for i in 0..self.frames {
            fleets.push(self.fleet(&mut commands, &content, i, 0)?);
        }
        let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
        let views = if self.look == Look::Around { 4 } else { 1 };
        let cameras: Vec<_> = (0..views)
            .map(|view| commands.spawn_camera(self.camera(target, view, 0)))
            .collect();
        renderer.apply(commands)?;
        let pool = setup.pool()?;
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        for frame in 0..Budget::total(&setup.adapter) {
            let mut commands = renderer.commands();
            for (view, id) in (0..).zip(&cameras) {
                commands.update_camera(*id, self.camera(target, view, frame));
            }
            for (i, (id, _)) in (0..self.moved_frames).zip(&fleets) {
                commands.update_spatial_frame(*id, self.pose(i, frame));
            }
            let step = u32::try_from(frame)?;
            for n in 0..self.replaced {
                let i = (step * self.replaced + n) * 37 % objects;
                if let Some(id) = ids.get_mut(i as usize) {
                    commands.despawn_mesh(*id);
                    *id = commands.spawn_mesh(object(i)?);
                }
            }
            for n in 0..self.replaced_frames {
                let i = (step * self.replaced_frames + n) % self.frames;
                if let Some(old) = fleets.get_mut(i as usize) {
                    for id in &old.1 {
                        commands.despawn_mesh(*id);
                    }
                    commands.remove_spatial_frame(old.0);
                    *old = self.fleet(&mut commands, &content, i, frame)?;
                }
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
        if let Some(dir) = &setup.out {
            std::fs::create_dir_all(dir)?;
            let picture = renderer.read_surface(surface)?;
            std::fs::write(dir.join(format!("{}.1280x720.rgba8", self.name)), picture)?;
        }
        Ok(())
    }
}
