//! What is not needed any more is given back: pages of meshes, the ring, and what belongs to shadow maps. On the null
//! backend, which counts each byte.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use pragma_renderer::core::{
    FrameInput, FrameReport, LargeTransform, MaterialDesc, MeshData, RenderFeature, RenderSettings,
    RenderTarget, Renderer, RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d2::{UiCommands, UiFrame, UiRenderer, UiTexture, UiVertex};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Light, MeshInstance, Scene3d, Scene3dCommands, ShadowSettings,
};
use pragma_renderer::pragma_math::{DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Adapter, Instance, InstanceDescriptor};

const MIB: u64 = 1 << 20;

fn null() -> Adapter {
    Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0)
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(feature: Box<dyn RenderFeature>) -> Self {
        let desc = RendererDescriptor::default();
        let mut renderer = Renderer::new(&null(), &desc, vec![feature]).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 64,
                height: 64,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn frame(&mut self) -> FrameReport {
        self.input = self.input.next(1.0 / 60.0);
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    /// The bytes on the device after so many frames, without the upload belt of the RHI: that keeps what it has.
    fn used_after(&mut self, frames: u32) -> u64 {
        for _ in 0..frames {
            self.frame();
        }
        let device = self.renderer.device();
        device.allocated_bytes().unwrap() - device.upload_stats().allocated
    }

    fn apply<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        made
    }
}

/// Of 40 to 80 bytes for each vertex, and some for its three indices.
fn large(triangles: u32) -> MeshData {
    let corners = (0..triangles * 3).map(|i| Vec3::new((i % 7) as f32, (i % 5) as f32, i as f32));
    MeshData::new(corners.collect(), (0..triangles * 3).collect()).unwrap()
}

/// The memory of a level that is gone is there for the next one.
#[test]
fn the_pages_of_removed_meshes_are_given_back() {
    let mut stage = Stage::new(Box::new(Scene3d::new()));
    let camera = Camera::new(RenderTarget::Surface(stage.surface));
    let _ = stage.apply(|c| c.spawn_camera(camera));
    let small = stage.used_after(20);
    let ids: Vec<_> = stage.apply(|c| {
        let material = c.add_material(MaterialDesc::default());
        let place = LargeTransform::from_translation(DVec3::NEG_Z * 20.0);
        (0..12)
            .map(|_| {
                let mesh = c.add_mesh(large(10_000));
                (mesh, c.spawn_mesh(MeshInstance::new(mesh, material, place)))
            })
            .collect()
    });
    let full = stage.used_after(20);
    assert!(full > small + 10 * MIB, "{small} {full}");
    stage.apply(|c| {
        for (mesh, instance) in ids {
            c.despawn_mesh(instance);
            c.remove_mesh(mesh);
        }
    });
    // Not at once: what goes often comes back.
    assert!(stage.used_after(20) > small + 10 * MIB);
    let after = stage.used_after(200);
    assert!(after < small + MIB, "{small} {full} {after}");
}

fn quads(target: RenderTarget, copies: u32) -> UiFrame {
    let corners = [(0.0, 0.0), (9.0, 0.0), (9.0, 9.0), (0.0, 9.0)]
        .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, [255; 4]));
    let mut frame = UiFrame::new(target);
    let vertices: Vec<_> = (0..copies).flat_map(|_| corners).collect();
    let indices = [0, 1, 2, 0, 2, 3];
    frame
        .push_mesh(UiTexture::White, None, &vertices, &indices)
        .unwrap();
    frame
}

/// One large frame does not take its memory for ever, nor on a new device.
#[test]
fn the_ring_is_as_large_as_its_frames() {
    let mut stage = Stage::new(Box::new(UiRenderer::new()));
    let target = RenderTarget::Surface(stage.surface);
    stage.apply(|c| c.set_ui(quads(target, 1)));
    let small = stage.used_after(20);
    stage.apply(|c| c.set_ui(quads(target, 400_000)));
    let large = stage.used_after(4);
    assert!(large > small + 16 * MIB, "{small} {large}");
    stage.apply(|c| c.set_ui(quads(target, 1)));
    let after = stage.used_after(600);
    assert!(after < small + MIB, "{small} {large} {after}");

    stage.apply(|c| c.set_ui(quads(target, 400_000)));
    stage.used_after(4);
    stage.apply(|c| c.set_ui(quads(target, 1)));
    stage.renderer.simulate_device_loss();
    stage.renderer.recover(&null()).unwrap();
    let new = stage.used_after(4);
    assert!(new < small + MIB, "{small} {new}");
}

/// Another size of the shadow maps, again and again, leaves nothing behind.
#[test]
fn shadow_maps_leave_nothing_behind() {
    let mut stage = Stage::new(Box::new(Scene3d::new()));
    let camera = Camera::new(RenderTarget::Surface(stage.surface));
    stage.apply(|c| {
        let _ = c.spawn_camera(camera);
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            ..DirectionalLight::default()
        }));
        let cube = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
        let material = c.add_material(MaterialDesc::default());
        let place = LargeTransform::from_translation(DVec3::NEG_Z * 5.0);
        let _ = c.spawn_mesh(MeshInstance::new(cube, material, place));
    });
    let mut used = Vec::new();
    for round in 0..8 {
        let mut settings = RenderSettings::default();
        settings.set(ShadowSettings {
            atlas_size: if round % 2 == 0 { 2048 } else { 4096 },
            ..ShadowSettings::default()
        });
        stage.renderer.apply_settings(settings).unwrap();
        used.push(stage.used_after(150));
    }
    assert_eq!(used[2..4], used[6..8], "{used:?}");
}
