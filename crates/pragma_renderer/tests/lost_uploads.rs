//! What waits in the upload belt of the device can be lost: the device had no memory for its submission, say. Then it
//! is made again or the report says what is missing (DECISIONS.md #262).
//!
//! No call makes the null backend lose uploads. But an upload into the frame of a surface that goes is forgotten
//! without a submission, which looks the same from outside: bytes left the belt and nothing was submitted.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use pragma_renderer::core::{
    AssetState, Criticality, DeviceRequirements, FrameInput, FrameOutcome, FrameReport, ImageData,
    ImageFormat, InitContext, LargeTransform, MaterialDesc, MeshData, PrepareContext, RenderError,
    RenderFeature, RenderGraphBuilder, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    Retention, SceneCommands, SkipReason, SurfaceDesc, SurfaceId, ViewDesc,
};
use pragma_renderer::d2::{UiCommands, UiRenderer, UiTextureDesc, UiTextureFormat};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Environment, Light, MeshInstance, NightSky, Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DVec3, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    Adapter, Buffer, BufferDescriptor, BufferUsages, Device, Extent3d, Instance,
    InstanceDescriptor, Surface, SurfaceConfiguration, TexelCopyBufferLayout, TexelCopyTextureInfo,
    TextureFormat, TextureUsages,
};

/// A row of texels in the belt.
const ROW: u64 = 256;
/// The bytes that go with the surface of `fill`.
const LOST: u64 = 4 * ROW;

/// Uploads into the frame of a surface: once that is dropped, they are lost.
fn fill(device: &mut Device) -> Surface {
    let instance = Instance::new(&InstanceDescriptor::null());
    let mut surface = instance.create_null_surface(4, 4).unwrap();
    let config = SurfaceConfiguration {
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_DST,
        format: TextureFormat::Bgra8UnormSrgb,
        width: 4,
        height: 4,
        ..SurfaceConfiguration::default()
    };
    device.configure_surface(&mut surface, &config).unwrap();
    let frame = device.acquire_frame(&mut surface).unwrap();
    let size = Extent3d {
        width: 4,
        height: 4,
        depth_or_array_layers: 1,
    };
    device
        .upload_texture(
            TexelCopyTextureInfo::new(frame.texture),
            &[1; 64],
            TexelCopyBufferLayout::default(),
            size,
        )
        .unwrap();
    surface
}

fn lose(device: &mut Device, surface: Surface) {
    drop(surface);
    device.poll().unwrap();
}

/// Loses uploads, if there is a surface for it, after all the others prepared theirs.
struct Loser(Arc<Mutex<Option<Surface>>>);

impl RenderFeature for Loser {
    fn name(&self) -> &'static str {
        "loser"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if let Some(surface) = self.0.lock().unwrap().take() {
            lose(cx.device(), surface);
        }
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// Uploads a table when it starts.
struct Table {
    criticality: Criticality,
    starts: Arc<AtomicU32>,
    table: Option<Buffer>,
}

impl RenderFeature for Table {
    fn name(&self) -> &'static str {
        "table"
    }
    fn criticality(&self) -> Criticality {
        self.criticality
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.starts.fetch_add(1, Ordering::Relaxed);
        let device = cx.device();
        if let Some(old) = self.table.take() {
            let _ = device.destroy_buffer(old);
        }
        let table = device.create_buffer(&BufferDescriptor {
            label: None,
            size: 256,
            usage: BufferUsages::COPY_DST,
        })?;
        device.upload_buffer(table, 0, &[3; 256])?;
        self.table = Some(table);
        Ok(())
    }
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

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
    loser: Arc<Mutex<Option<Surface>>>,
}

impl Stage {
    fn new(features: Vec<Box<dyn RenderFeature>>) -> Self {
        Self::on(&null(), features)
    }

    fn on(adapter: &Adapter, mut features: Vec<Box<dyn RenderFeature>>) -> Self {
        let loser = Arc::default();
        features.push(Box::new(Loser(Arc::clone(&loser))));
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: 16,
                height: 16,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap(),
            input: FrameInput::fixed(0, 0.1),
            loser,
        }
    }

    /// A frame that loses its uploads or does not.
    fn try_frame(&mut self, loses: bool) -> Result<FrameReport, RenderError> {
        if loses {
            let surface = fill(self.renderer.device_mut());
            *self.loser.lock().unwrap() = Some(surface);
        }
        self.input = self.input.next(0.1);
        self.renderer.render(&self.pool, &self.input)
    }

    fn frame(&mut self, loses: bool) -> FrameReport {
        self.try_frame(loses).unwrap()
    }

    fn apply<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        made
    }

    /// A frame without anything to draw to, so that what it uploads waits, and then all of that is lost.
    fn lose_between_frames(&mut self) {
        let (surface, renderer) = (self.surface, &mut self.renderer);
        renderer.resize_surface(surface, 0, 0).unwrap();
        let lost = fill(renderer.device_mut());
        assert!(!self.frame(false).presented());
        assert!(self.renderer.device().upload_stats().pending >= LOST);
        lose(self.renderer.device_mut(), lost);
        self.renderer.resize_surface(surface, 16, 16).unwrap();
    }

    fn uploaded(&self) -> u64 {
        self.renderer.device().upload_stats().uploaded
    }
}

/// How often a report says that uploads were lost, and how many bytes.
fn told(report: &FrameReport) -> (usize, u64) {
    let of = |warning: &RenderWarning| match warning {
        RenderWarning::UploadsLost { bytes, .. } => Some(*bytes),
        _ => None,
    };
    let told: Vec<u64> = report.warnings.iter().filter_map(of).collect();
    (told.len(), told.iter().sum())
}

/// Meshes and textures are there in the same frame, whether the renderer keeps a copy of them or not.
#[test]
fn assets_are_uploaded_again() {
    let load = |c: &mut SceneCommands| {
        let mesh = |retention| {
            MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])
                .unwrap()
                .with_retention(retention)
        };
        let image = |retention| {
            // Two levels of its own, so that nothing is submitted for them.
            ImageData::with_mips(ImageFormat::Rgba8Unorm, 2, 2, 2, vec![7; 20])
                .unwrap()
                .with_retention(retention)
        };
        let of = [Retention::KeepCpuCopy, Retention::Reload];
        (
            of.map(|retention| c.add_mesh(mesh(retention))),
            of.map(|retention| c.add_texture(image(retention))),
        )
    };
    let mut plain = Stage::new(Vec::new());
    plain.frame(false);
    let before = plain.uploaded();
    plain.apply(load);
    plain.frame(false);
    let once = plain.uploaded() - before;
    assert!(once > 0);

    let mut stage = Stage::new(Vec::new());
    stage.frame(false);
    let before = stage.uploaded();
    let (meshes, textures) = stage.apply(load);
    stage.lose_between_frames();
    let report = stage.frame(false);
    assert!(report.presented(), "{report:?}");
    assert_eq!(told(&report), (1, LOST));
    assert_eq!(stage.uploaded() - before, 2 * once);
    let assets = stage.renderer.assets();
    for mesh in meshes {
        assert_eq!(assets.mesh_state(mesh), Some(AssetState::Ready));
    }
    for texture in textures {
        assert_eq!(assets.texture_state(texture), Some(AssetState::Ready));
    }
    // What is with the GPU is not uploaded again, whatever is lost afterwards.
    let before = stage.uploaded();
    stage.lose_between_frames();
    let report = stage.frame(false);
    assert!(report.presented());
    assert_eq!(told(&report), (1, LOST));
    assert_eq!(stage.uploaded(), before);
    assert_eq!(stage.frame(false).warnings, []);
}

/// One that is replaced or removed in the meantime is not brought back: another one may have its place.
#[test]
fn what_is_gone_stays_away() {
    let mesh = || MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap();
    let mut stage = Stage::new(Vec::new());
    stage.frame(false);
    let before = stage.uploaded();
    stage.apply(|c| c.add_mesh(mesh()));
    stage.frame(false);
    let one = stage.uploaded() - before;
    let before = stage.uploaded();
    stage.apply(|c| {
        let replaced = c.add_mesh(mesh());
        c.replace_mesh(replaced, mesh());
        let removed = c.add_mesh(mesh());
        c.remove_mesh(removed);
    });
    stage.lose_between_frames();
    assert!(stage.frame(false).presented());
    // Three, and one of them again.
    assert_eq!(stage.uploaded() - before, 4 * one);
}

/// Between two frames, by what a program does with the device: the small textures that stand for missing ones too.
#[test]
fn what_a_renderer_starts_with_is_uploaded_again() {
    let mut plain = Stage::new(Vec::new());
    assert!(plain.frame(false).presented());
    let started = plain.uploaded();
    assert!(started > 0);

    let (adapter, desc) = (null(), RendererDescriptor::default());
    let needs = DeviceRequirements::renderer(&adapter, &desc, Default::default()).unwrap();
    let mut device = needs.request(&adapter, &desc).unwrap();
    let surface = fill(&mut device);
    let mut renderer =
        Renderer::from_device(device, &desc, Vec::new(), Default::default()).unwrap();
    lose(renderer.device_mut(), surface);
    let mut stage = Stage::new(Vec::new());
    stage.renderer = renderer;
    let report = stage.frame(false);
    assert_eq!(told(&report), (1, LOST));
    stage.renderer.device_mut().submit([]).unwrap();
    assert_eq!(stage.uploaded(), 2 * started);
}

fn table(criticality: Criticality) -> (Box<Table>, Arc<AtomicU32>) {
    let starts = Arc::new(AtomicU32::new(0));
    let table = Table {
        criticality,
        starts: Arc::clone(&starts),
        table: None,
    };
    (Box::new(table), starts)
}

/// Only the feature knows what it uploaded: it starts again.
#[test]
fn a_feature_starts_again() {
    for criticality in [Criticality::Optional, Criticality::Essential] {
        let (table, starts) = table(criticality);
        let starts = || starts.load(Ordering::Relaxed);
        let mut stage = Stage::new(vec![table]);
        stage.lose_between_frames();
        let report = stage.frame(false);
        assert_eq!(told(&report), (1, LOST));
        assert!(report.presented() && report.quarantined.is_empty());
        assert_eq!(starts(), 2);
        // It is with the GPU now.
        stage.lose_between_frames();
        assert!(stage.frame(false).presented());
        assert_eq!(starts(), 2);
    }
}

/// In the middle of a frame it is too late for that: the picture before stays for one frame more.
#[test]
fn a_frame_without_its_uploads_is_not_shown() {
    for criticality in [Criticality::Optional, Criticality::Essential] {
        let (table, starts) = table(criticality);
        let mut stage = Stage::new(vec![table]);
        let report = stage.frame(true);
        let skipped = FrameOutcome::Skipped(SkipReason::UploadsLost);
        assert_eq!((report.outcome, told(&report)), (skipped, (1, LOST)));
        assert!(report.quarantined.is_empty());
        let report = stage.frame(false);
        assert!(report.presented() && report.quarantined.is_empty());
        assert_eq!(report.warnings, []);
        assert_eq!(starts.load(Ordering::Relaxed), 2);
    }
}

/// The pages of the UI are of that kind.
#[test]
fn pages_of_the_ui_are_there_again() {
    let mut stage = Stage::new(vec![Box::new(UiRenderer::new()), Box::new(Scene3d::new())]);
    stage.frame(false);
    stage.frame(false);
    let before = stage.uploaded();
    stage.apply(|c| {
        let image = ImageData::new(ImageFormat::Rgba8Unorm, 8, 8, vec![5; 256]).unwrap();
        let desc = UiTextureDesc::new(UiTextureFormat::Rgba8Linear, 8, 8);
        let _ = c.create_ui_texture(desc, Some(image));
    });
    assert!(!stage.frame(true).presented());
    assert!(stage.frame(false).presented());
    assert!(stage.uploaded() - before >= 2 * 8 * ROW);
}

/// A device that loses the uploads of every frame is no reason to show nothing for ever and say it is well.
#[test]
fn it_is_an_error_if_it_goes_on() {
    let mut stage = Stage::new(Vec::new());
    let mut skipped = 0;
    let error = loop {
        match stage.try_frame(true) {
            Ok(report) => {
                assert!(!report.presented());
                skipped += 1;
            }
            Err(error) => break error,
        }
        assert!(skipped < 10);
    };
    assert!(!error.is_device_lost() && skipped > 0, "{error}");
    assert!(stage.frame(false).presented());
}

/// A scene with shadows that gets a night: what is new for that is lost with other uploads. The scene starts again and
/// leaves nothing of what it had behind.
#[test]
fn a_scene_that_starts_again_takes_no_more_memory() {
    let used = |stage: &Stage| {
        let device = stage.renderer.device();
        device.allocated_bytes().unwrap() - device.upload_stats().allocated
    };
    let build = |loses: bool| {
        let mut stage = Stage::new(vec![Box::new(Scene3d::new())]);
        let target = RenderTarget::Surface(stage.surface);
        stage.apply(|c| {
            let mesh = MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap();
            let (mesh, material) = (c.add_mesh(mesh), c.add_material(MaterialDesc::default()));
            let place = LargeTransform::from_translation(DVec3::NEG_Z * 5.0);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
            let _ = c.spawn_camera(Camera::new(target));
            let sun = DirectionalLight {
                shadows: true,
                ..DirectionalLight::default()
            };
            let _ = c.spawn_light(Light::Directional(sun));
        });
        for _ in 0..20 {
            stage.frame(false);
        }
        let night = Environment {
            night: Some(NightSky::default()),
            ..Environment::default()
        };
        stage.apply(|c| c.set_environment(night));
        if loses {
            stage.frame(true);
        }
        for _ in 0..40 {
            assert!(stage.frame(false).presented());
        }
        stage
    };
    let (plain, again) = (used(&build(false)), used(&build(true)));
    assert!(again <= plain + (64 << 10), "{plain} {again}");
}

/// The UI finds no memory for the upload of a page and is left out for a moment: afterwards the page is as the program
/// wants it, not empty.
#[test]
fn a_page_that_found_no_memory_is_uploaded_later() {
    const LIMIT: u64 = 100 << 20;
    let adapter = null().with_memory_limit(LIMIT);
    let mut stage = Stage::on(&adapter, vec![Box::new(UiRenderer::new())]);
    let (side, bytes) = (2048, 2048 * 2048 * 4);
    let desc = UiTextureDesc::new(UiTextureFormat::Rgba8Linear, side, side);
    let page = stage.apply(|c| c.create_ui_texture(desc, None));
    stage.frame(false);
    // Something else has the rest, but for 4 MiB.
    let device = stage.renderer.device_mut();
    let left = LIMIT - device.allocated_bytes().unwrap() - (4 << 20);
    let other = device
        .create_buffer(&BufferDescriptor {
            label: None,
            size: left & !3,
            usage: BufferUsages::COPY_DST,
        })
        .unwrap();
    let image = ImageData::new(ImageFormat::Rgba8Unorm, side, side, vec![5; bytes]).unwrap();
    stage.apply(|c| c.update_ui_texture(page, 0, 0, image));
    let before = stage.uploaded();
    let report = stage.frame(false);
    assert_eq!(report.quarantined, ["ui"]);
    stage.renderer.device_mut().destroy_buffer(other).unwrap();
    stage.frame(false);
    let report = stage.frame(false);
    assert!(report.presented() && report.quarantined.is_empty());
    assert!(stage.uploaded() - before >= bytes as u64);
}
