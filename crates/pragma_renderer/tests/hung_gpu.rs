//! A GPU that hangs and is not reset by its driver: a wait of the device ends, and that is a lost device like any
//! other. On the null backend and on the GPUs there are: a device can be told to hang.
#![cfg(all(feature = "2d", feature = "3d", feature = "post"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::arithmetic_side_effects)]

use pragma_renderer::pragma_rhi as rhi;
#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AssetState, DeviceRequirements, FrameInput, ImageData, ImageFormat, LargeTransform,
    MaterialDesc, MeshData, RenderError, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc,
};
use pragma_renderer::d2::{UiCommands, UiFrame, UiRenderer, UiTexture, UiVertex};
use pragma_renderer::d3::{Camera, MeshInstance, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::{DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, Instance, InstanceDescriptor, NullConfig, RhiError, SimulatedFailure,
};

/// Its frames are done some submissions later, as those of a GPU, so that there is something to wait for.
fn null() -> Adapter {
    let instance = Instance::new(&InstanceDescriptor {
        null: NullConfig {
            latency: 8,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    });
    instance.adapters().remove(0)
}

fn new(adapter: &Adapter) -> Renderer {
    Renderer::new(
        adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene3d::new()), Box::new(UiRenderer::new())],
    )
    .unwrap()
}

/// The error of the next wait of `renderer`.
fn hang(renderer: &mut Renderer) -> RenderError {
    let device = renderer.device_mut();
    device.simulate_failure(SimulatedFailure::Hang);
    device.submit([]).unwrap();
    renderer.wait_idle().unwrap_err()
}

/// Every kind of loss is one question.
#[test]
fn a_hung_gpu_is_a_lost_device() {
    let adapter = null();
    let mut renderer = new(&adapter);
    let hung = hang(&mut renderer);
    assert!(
        matches!(hung, RenderError::Rhi(RhiError::GpuHung { .. })),
        "{hung}"
    );
    assert!(hung.is_device_lost());
}

/// A frame finds it at its wait for the oldest frame. All is there again on the next device, and nobody waits for the
/// old one again.
#[test]
fn a_renderer_recovers_from_a_hung_gpu() {
    recovers(&null());
    gpu::gpu_adapters().iter().for_each(recovers);
}

fn recovers(adapter: &Adapter) {
    let mut renderer = new(adapter);
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let target = RenderTarget::Surface(surface);
    let mut commands = renderer.commands();
    let corners = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
    let mesh = commands.add_mesh(MeshData::new(corners, vec![0, 1, 2]).unwrap());
    let image = ImageData::new(ImageFormat::Rgba8Unorm, 4, 4, vec![9; 64]).unwrap();
    let texture = commands.add_texture(image);
    let material = commands.add_material(MaterialDesc::default());
    let place = LargeTransform::from_translation(DVec3::NEG_Z * 5.0);
    let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place));
    let _ = commands.spawn_camera(Camera::new(target));
    let corners = [(0.0, 0.0), (9.0, 0.0), (9.0, 9.0)]
        .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, [255; 4]));
    let mut ui = UiFrame::new(target);
    ui.push_mesh(UiTexture::White, None, &corners, &[0, 1, 2])
        .unwrap();
    commands.set_ui(ui);
    renderer.apply(commands).unwrap();

    let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
    let mut input = FrameInput::fixed(0, 0.1);
    for _ in 0..3 {
        input = input.next(0.1);
        assert!(renderer.render(&pool, &input).unwrap().presented());
    }
    let hung = {
        let device = renderer.device_mut();
        device.simulate_failure(SimulatedFailure::Hang);
        let mut tries = 0;
        loop {
            input = input.next(0.1);
            match renderer.render(&pool, &input) {
                Ok(_) => tries += 1,
                Err(error) => break error,
            }
            // A GPU may be faster than the frames.
            if tries == 10 {
                assert!(renderer.device().backend() != Backend::Null);
                break hang(&mut renderer);
            }
        }
    };
    assert!(hung.is_device_lost(), "{hung}");
    let began = Instant::now();
    renderer.recover(adapter).unwrap();
    assert!(began.elapsed() < Duration::from_secs(20));
    for _ in 0..3 {
        input = input.next(0.1);
        let report = renderer.render(&pool, &input).unwrap();
        assert!(report.presented() && report.quarantined.is_empty());
        assert_eq!(report.warnings, []);
        assert_eq!(report.counters.ui_batches, 1);
    }
    let assets = renderer.assets();
    assert_eq!(assets.mesh_state(mesh), Some(AssetState::Ready));
    assert_eq!(assets.texture_state(texture), Some(AssetState::Ready));
}

/// How long a wait may last is a choice of the program, for the next device as well. One that the program brings has
/// what the program gave it.
#[test]
fn the_wait_limit_outlives_the_device() {
    let adapter = null();
    let mut renderer = new(&adapter);
    let default = renderer.device().wait_limit();
    assert!(default.is_some());
    let own = Some(Duration::from_secs(9));
    renderer.device_mut().set_wait_limit(own);
    let hung = hang(&mut renderer);
    assert!(matches!(
        hung,
        RenderError::Rhi(RhiError::GpuHung { limit, .. }) if Some(limit) == own
    ));
    renderer.recover(&adapter).unwrap();
    assert_eq!(renderer.device().wait_limit(), own);
    renderer.device_mut().set_wait_limit(None);
    renderer.simulate_device_loss();
    renderer.recover(&adapter).unwrap();
    assert_eq!(renderer.device().wait_limit(), None);

    renderer.simulate_device_loss();
    let desc = RendererDescriptor::default();
    let needs = DeviceRequirements::renderer(&adapter, &desc, Default::default()).unwrap();
    let device = needs.request(&adapter, &desc).unwrap();
    renderer.recover_with_device(device).unwrap();
    assert_eq!(renderer.device().wait_limit(), default);
}
