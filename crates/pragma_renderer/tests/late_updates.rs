//! An update of something that was removed changes nothing: neither does it come back, nor does it take the place of
//! what got its slot since. The report counts it.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use pragma_renderer::core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, MaterialDesc, MeshData,
    ObjectId, RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SpatialFrame, SurfaceDesc,
};
use pragma_renderer::d2::{
    Camera2d, GlobalLight2d, Light2d, Occluder2d, Polygon2d, Scene2d, Scene2dCommands, Sprite,
    UiCommands, UiRenderer, UiTextureDesc, UiTextureFormat,
};
use pragma_renderer::d3::{
    Camera, InstanceGroup, Light, MeshInstance, PointLight, ReflectionProbe, Scene3d,
    Scene3dCommands,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

struct Stage {
    renderer: Renderer,
    target: RenderTarget,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new() -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut renderer = Renderer::new(
            &adapter,
            &RendererDescriptor::default(),
            vec![
                Box::new(Scene3d::new()),
                Box::new(Scene2d::new().unwrap()),
                Box::new(UiRenderer::new()),
            ],
        )
        .unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 32,
                height: 32,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            target: RenderTarget::Surface(surface),
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn frame<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> (T, FrameReport) {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        (made, self.renderer.render(&self.pool, &self.input).unwrap())
    }

    /// Removes the first, lets the second take its slot, and then updates the first: in a frame of its own, and in
    /// the frame of the removal. `alive` says how many the report must show, if it counts them.
    fn late<I: ObjectId>(
        &mut self,
        spawn: impl Fn(&mut SceneCommands) -> I,
        update: impl Fn(&mut SceneCommands, I),
        remove: impl Fn(&mut SceneCommands, I),
        count: Option<fn(&FrameReport) -> u32>,
    ) {
        let (first, _) = self.frame(&spawn);
        let (_, report) = self.frame(|c| remove(c, first));
        assert_eq!(stale(&report), 0, "{report:?}");
        let (second, _) = self.frame(&spawn);
        assert_eq!(first.raw().index(), second.raw().index());
        assert_ne!(first, second);
        let (_, report) = self.frame(|c| update(c, first));
        assert_eq!(stale(&report), 1, "{:?}", report.warnings);
        assert_eq!(report.quarantined, [""; 0]);
        if let Some(count) = count {
            assert_eq!(count(&report), 1);
        }
        // The second is as it was: it can be changed, and removed.
        let (_, report) = self.frame(|c| update(c, second));
        assert_eq!(stale(&report), 0, "{:?}", report.warnings);
        let (_, report) = self.frame(|c| {
            remove(c, second);
            update(c, second);
            remove(c, second);
        });
        assert_eq!(stale(&report), 2, "{:?}", report.warnings);
        assert_eq!(report.quarantined, [""; 0]);
        let (_, report) = self.frame(|_| ());
        if let Some(count) = count {
            assert_eq!(count(&report), 0);
        }
        // Its slot was given back once: two new ones are two.
        let ((a, b), _) = self.frame(|c| (spawn(c), spawn(c)));
        assert_ne!(a.raw().index(), b.raw().index());
        let (_, report) = self.frame(|c| {
            remove(c, a);
            remove(c, b);
        });
        assert_eq!(stale(&report), 0, "{:?}", report.warnings);
    }
}

/// The updates that the report counts as late; any other warning fails.
fn stale(report: &FrameReport) -> u32 {
    let of = |warning: &RenderWarning| match warning {
        RenderWarning::StaleId { count, .. } => *count,
        other => panic!("{other:?}"),
    };
    report.warnings.iter().map(of).sum()
}

#[test]
fn in_2d() {
    let mut stage = Stage::new();
    let target = stage.target;
    let _ = stage.frame(|c| c.spawn_camera_2d(Camera2d::new(target)));
    let sprite = || Sprite::new(None, Vec2::ONE);
    stage.late(
        |c| c.spawn_sprite(sprite()),
        |c, id| c.update_sprite(id, sprite()),
        |c, id| c.despawn_sprite(id),
        Some(|report| report.counters.sprites),
    );
    let light = || Light2d::Global(GlobalLight2d::default());
    stage.late(
        |c| c.spawn_light_2d(light()),
        |c, id| c.update_light_2d(id, light()),
        |c, id| c.despawn_light_2d(id),
        None,
    );
    let block = || {
        let corners = vec![Vec2::ZERO, Vec2::X, Vec2::Y];
        Occluder2d::new(Polygon2d::new(&corners).unwrap())
    };
    stage.late(
        |c| c.spawn_occluder_2d(block()),
        |c, id| c.update_occluder_2d(id, block()),
        |c, id| c.despawn_occluder_2d(id),
        None,
    );
    let mut stage = Stage::new();
    let target = stage.target;
    stage.late(
        |c| c.spawn_camera_2d(Camera2d::new(target)),
        |c, id| c.update_camera_2d(id, Camera2d::new(target)),
        |c, id| c.despawn_camera_2d(id),
        Some(|report| report.counters.views),
    );
}

#[test]
fn in_3d() {
    let mut stage = Stage::new();
    let target = stage.target;
    let ((mesh, material), _) = stage.frame(|c| {
        let camera = Camera {
            position: Vec3::new(0.0, 0.0, 5.0).as_dvec3(),
            ..Camera::new(target)
        };
        let _ = c.spawn_camera(camera);
        let mesh = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
        (mesh, c.add_material(MaterialDesc::default()))
    });
    let cube = || MeshInstance::new(mesh, material, LargeTransform::IDENTITY);
    stage.late(
        |c| c.spawn_mesh(cube()),
        |c, id| c.update_mesh(id, cube()),
        |c, id| c.despawn_mesh(id),
        Some(|report| report.counters.instances),
    );
    let light = || Light::Point(PointLight::default());
    stage.late(
        |c| c.spawn_light(light()),
        |c, id| c.update_light(id, light()),
        |c, id| c.despawn_light(id),
        None,
    );
    stage.late(
        |c| c.spawn_probe(ReflectionProbe::default()),
        |c, id| c.update_probe(id, ReflectionProbe::default()),
        |c, id| c.despawn_probe(id),
        None,
    );
    stage.late(
        |c| c.spawn_group(InstanceGroup::new(mesh, material, LargeTransform::IDENTITY)),
        |c, id| {
            c.update_group(
                id,
                InstanceGroup::new(mesh, material, LargeTransform::IDENTITY),
            )
        },
        |c, id| c.despawn_group(id),
        None,
    );
    stage.late(
        |c| c.add_spatial_frame(SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY)),
        |c, id| c.update_spatial_frame(id, SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY)),
        |c, id| c.remove_spatial_frame(id),
        None,
    );
    let mut stage = Stage::new();
    let target = stage.target;
    stage.late(
        |c| c.spawn_camera(Camera::new(target)),
        |c, id| c.update_camera(id, Camera::new(target)),
        |c, id| c.despawn_camera(id),
        Some(|report| report.counters.views),
    );
}

#[test]
fn pages_of_the_ui() {
    let mut stage = Stage::new();
    let desc = UiTextureDesc::new(UiTextureFormat::Coverage, 4, 4);
    stage.late(
        |c| c.create_ui_texture(desc, None),
        |c, id| c.recreate_ui_texture(id, desc, None),
        |c, id| c.free_ui_texture(id),
        None,
    );
    let texels = || ImageData::new(ImageFormat::R8Unorm, 4, 4, vec![255; 16]).unwrap();
    stage.late(
        |c| c.create_ui_texture(desc, None),
        |c, id| c.update_ui_texture(id, 0, 0, texels()),
        |c, id| c.free_ui_texture(id),
        None,
    );
}
