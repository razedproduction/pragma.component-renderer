//! The 3D scene's object ids, the object-id debug view and selection outlines (editor slice
//! R3, DECISIONS.md #57) on the null backend. Real ids are checked on WARP and lavapipe by the
//! `views_pick` example.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use pragma_math::DVec3;
use pragma_renderer_3d::{
    Camera, DebugView, MeshInstance, OUTLINE_GROUPS, Outline, OutlineCommands, Scene3d,
    Scene3dCommands, SelectionOutline,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, FrameReport, LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderFeature,
    RenderTarget, RenderTextureDesc, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    TextureId,
};

struct World {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    viewport: TextureId,
}

impl World {
    fn new(outline: bool) -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        if outline {
            features.push(Box::new(SelectionOutline::new()));
        }
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
        let mut commands = renderer.commands();
        let viewport = commands.add_render_texture(RenderTextureDesc::new(48, 32));
        let mesh = commands.add_mesh(MeshData::cube(1.0).unwrap());
        let material = commands.add_material(MaterialDesc::default());
        for object in [0, 7, 8] {
            let _ = commands.spawn_mesh(
                MeshInstance::new(mesh, material, LargeTransform::IDENTITY).with_object(object),
            );
        }
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            viewport,
        }
    }

    fn camera(&self) -> Camera {
        Camera {
            position: DVec3::new(0.0, 0.0, 5.0),
            ..Camera::new(RenderTarget::Texture(self.viewport))
        }
    }

    fn apply(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self)) {
        let mut commands = self.renderer.commands();
        fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
        self.input = self.input.next(1.0 / 60.0);
        report
    }
}

#[test]
fn object_ids_and_the_id_view_add_their_passes() {
    let passes = |camera: fn(Camera) -> Camera| {
        let mut world = World::new(false);
        world.apply(|c, w| {
            let _ = c.spawn_camera(camera(w.camera()));
        });
        let report = world.frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.counters.views, 1);
        assert_eq!(report.counters.instances, 3);
        report.counters.passes
    };
    let plain = passes(|camera| camera);
    // The ids are a second target of the opaque pass: no pass more.
    let with_ids = passes(|camera| Camera {
        object_ids: true,
        ..camera
    });
    let id_view = passes(|camera| Camera {
        debug_view: DebugView::ObjectIds,
        ..camera
    });
    assert_eq!(with_ids, plain);
    assert_eq!(id_view, plain + 1);
}

#[test]
fn outlines_draw_only_in_views_with_object_ids() {
    let passes = |object_ids: bool, objects: Vec<u64>| {
        let mut world = World::new(true);
        world.apply(|c, w| {
            let _ = c.spawn_camera(Camera {
                object_ids,
                ..w.camera()
            });
            c.set_outline(0, Outline::new(objects, LinearRgba::rgb(1.0, 0.5, 0.0)));
        });
        let report = world.frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report.counters.passes
    };
    let without = passes(false, vec![7]);
    assert_eq!(passes(true, vec![7]), without + 1);
    // Nothing to outline: no pass, whether the object is drawn or not.
    assert_eq!(passes(true, vec![]), without);
    assert_eq!(passes(true, vec![0]), without);
    assert_eq!(passes(true, vec![12_345]), without + 1);
}

#[test]
fn outline_groups_are_kept_until_cleared_and_checked() {
    let mut world = World::new(true);
    world.apply(|c, w| {
        let _ = c.spawn_camera(Camera {
            object_ids: true,
            ..w.camera()
        });
        c.set_outline(
            1,
            Outline::new(vec![8], LinearRgba::WHITE).with_width(100.0),
        );
        c.set_outline(
            u8::try_from(OUTLINE_GROUPS).unwrap(),
            Outline::new(vec![7], LinearRgba::WHITE),
        );
    });
    let report = world.frame();
    assert!(
        report.warnings.iter().any(|w| matches!(
            w,
            RenderWarning::Feature {
                feature: "outline",
                ..
            }
        )),
        "{:?}",
        report.warnings
    );
    let with = report.counters.passes;
    // Kept across frames.
    assert_eq!(world.frame().counters.passes, with);
    world.apply(|c, _| c.clear_outline(1));
    assert_eq!(world.frame().counters.passes, with - 1);
}

#[test]
fn picking_a_scene_view_is_answered() {
    let mut world = World::new(true);
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
    });
    world.frame();
    let target = RenderTarget::Texture(world.viewport);
    let request = world.renderer.pick(target, 24, 16);
    let mut answers = Vec::new();
    for _ in 0..6 {
        answers.extend(world.frame().picks);
    }
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].request, request);
    // The null backend draws nothing: the cleared id, no object.
    assert_eq!(answers[0].object, None);
}
