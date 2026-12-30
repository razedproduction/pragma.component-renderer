//! What a program finds after something went wrong: a feature that was left out, memory that ran out, a lost device.
//! All on the null backend, which has as much memory as a test says.
#![cfg(all(feature = "2d", feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use pragma_renderer::core::{
    AssetState, Criticality, FrameInput, FrameReport, ImageData, ImageFormat, InitContext,
    PrepareContext, QualityLevel, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings,
    RenderTarget, RenderTextureDesc, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SurfaceDesc, SurfaceId, ViewDesc,
};
use pragma_renderer::d2::{
    Camera2d, Drawable, Light2d, PointLight2d, Scene2d, Scene2dCommands, Shadow2d, Sprite,
    SpriteId, SpriteTransform, Tile, TileMap, TileSet, Tiles, UiCommands, UiFrame, UiRenderer,
    UiTexture, UiTextureDesc, UiTextureFormat, UiVertex,
};
use pragma_renderer::d3::{Camera, DirectionalLight, Light, Scene3d, Scene3dCommands};
use pragma_renderer::pragma_math::Vec2;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Adapter, Device, Instance, InstanceDescriptor, NullConfig};

const MIB: u64 = 1 << 20;

/// A device with this much memory.
fn with(memory: u64) -> Adapter {
    let instance = Instance::new(&InstanceDescriptor {
        null: NullConfig {
            memory_budget: memory,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    });
    instance.adapters().remove(0)
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(adapter: &Adapter, features: Vec<Box<dyn RenderFeature>>) -> Self {
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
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
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn try_frame(&mut self) -> Result<FrameReport, RenderError> {
        self.input = self.input.next(1.0 / 60.0);
        self.renderer.render(&self.pool, &self.input)
    }

    fn frame(&mut self) -> FrameReport {
        self.try_frame().unwrap()
    }

    fn apply<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        made
    }

    fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    fn used(&self) -> u64 {
        self.renderer.device().allocated_bytes().unwrap()
    }
}

/// A tile map of so many tiles each way: 4 bytes or more for each on the device.
fn map(c: &mut SceneCommands, side: u32) -> Drawable {
    let image = ImageData::new(ImageFormat::Rgba8Unorm, 8, 8, vec![255; 256]).unwrap();
    let texture = c.add_texture(image);
    let tiles = Tiles::new(side, side, vec![Tile::new(0); (side * side) as usize]).unwrap();
    TileMap::new(texture, TileSet::new((8, 8), 1), tiles, Vec2::ONE).into()
}

fn spawn_map(c: &mut SceneCommands, side: u32) -> SpriteId {
    let map = map(c, side);
    c.spawn_sprite(map)
}

/// Counts how often the renderer made room.
struct Rooms(Arc<AtomicU32>);

impl RenderFeature for Rooms {
    fn name(&self) -> &'static str {
        "rooms"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, _: &mut InitContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
    fn make_room(&mut self, _: &mut Device) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// The GPU is waited for once when settings are given that do not fit, not again and again.
#[test]
fn the_same_settings_make_room_once() {
    let rooms = Arc::new(AtomicU32::new(0));
    let mut stage = Stage::new(
        &with(64 * MIB),
        vec![
            Box::new(Scene2d::new().unwrap()),
            Box::new(Rooms(Arc::clone(&rooms))),
        ],
    );
    let target = stage.target();
    stage.apply(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        spawn_map(c, 6000)
    });
    for _ in 0..50 {
        stage
            .renderer
            .apply_settings(RenderSettings::default())
            .unwrap();
        stage.frame();
    }
    // By itself, and for the program's word.
    assert_eq!(rooms.load(Ordering::Relaxed), 2);
}

/// The device is lost at the moment at which new settings come: they are what the program wants on the next one.
#[test]
fn settings_outlive_a_device_that_is_lost_as_they_come() {
    for frames in 1..12 {
        let adapter = with(256 * MIB);
        let mut stage = Stage::new(&adapter, vec![Box::new(Scene3d::new())]);
        let low = stage.renderer.quality_settings(QualityLevel::Low);
        stage.renderer.apply_settings(low).unwrap();
        let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
        stage.renderer.set_executor(Some(executor));
        let target = stage.target();
        stage.apply(|c| {
            let _ = c.spawn_camera(Camera::new(target));
            c.spawn_light(Light::Directional(DirectionalLight {
                shadows: true,
                ..DirectionalLight::default()
            }))
        });
        for _ in 0..5 {
            stage.frame();
        }
        let best = stage.renderer.quality_settings(QualityLevel::Ultra);
        stage.renderer.apply_settings(best.clone()).unwrap();
        for _ in 0..frames {
            stage.frame();
            std::thread::sleep(Duration::from_millis(20));
        }
        stage.renderer.simulate_device_loss();
        assert!(stage.try_frame().unwrap_err().is_device_lost());
        stage.renderer.recover(&with(2048 * MIB)).unwrap();
        assert!(*stage.renderer.settings() == best, "after {frames}");
    }
}

/// After a lost device there is less memory: what no longer fits is missing, and all else is there again.
#[test]
fn a_new_device_goes_without_what_does_not_fit() {
    let adapter = with(1024 * MIB);
    let mut stage = Stage::new(&adapter, vec![Box::new(Scene2d::new().unwrap())]);
    let image = |side: u32| {
        let bytes = vec![255; (side * side * 4) as usize];
        ImageData::new(ImageFormat::Rgba8Unorm, side, side, bytes).unwrap()
    };
    let (large, small, view, target) = stage.apply(|c| {
        (
            c.add_texture(image(4096)),
            c.add_texture(image(64)),
            c.add_render_texture(RenderTextureDesc::new(4096, 4096)),
            c.add_render_texture(RenderTextureDesc::new(64, 64)),
        )
    });
    stage.frame();
    let states = |stage: &Stage| {
        let assets = stage.renderer.assets();
        [large, small, view, target].map(|id| assets.texture_state(id).unwrap())
    };
    use AssetState::{Failed, Ready};
    assert_eq!(states(&stage), [Ready; 4]);
    stage.renderer.simulate_device_loss();
    stage.renderer.recover(&with(32 * MIB)).unwrap();
    assert_eq!(states(&stage), [Failed, Ready, Failed, Ready]);
    let report = stage.frame();
    let failed = |report: &FrameReport| {
        let of = |w: &&RenderWarning| matches!(w, RenderWarning::AssetFailed { .. });
        report.warnings.iter().filter(of).count()
    };
    assert_eq!(failed(&report), 2, "{:?}", report.warnings);
    // It does not go on about it, and it draws.
    for _ in 0..5 {
        stage.frame();
    }
    let report = stage.frame();
    assert!(report.presented());
    assert_eq!(failed(&report), 0);
    // With the memory they come back.
    stage.renderer.simulate_device_loss();
    stage.renderer.recover(&adapter).unwrap();
    assert_eq!(states(&stage), [Ready; 4]);
    assert_eq!(stage.frame().warnings, []);
}

/// The program takes away what did not fit and adds something else while the feature is left out.
#[test]
fn a_feature_that_is_left_out_still_takes_its_commands() {
    let mut stage = Stage::new(&with(64 * MIB), vec![Box::new(Scene2d::new().unwrap())]);
    let target = stage.target();
    let first = stage.apply(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        c.spawn_sprite(Sprite::new(None, Vec2::ONE))
    });
    assert_eq!(stage.frame().counters.sprites, 1);
    let large = stage.apply(|c| spawn_map(c, 6000));
    let mut out = Vec::new();
    for _ in 0..4 {
        out = stage.frame().quarantined;
    }
    assert_eq!(out, ["2d"], "it does not fit");
    stage.apply(|c| {
        c.despawn_sprite(large);
        c.despawn_sprite(first);
        let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(0.5)));
        let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(0.25)));
    });
    let report = stage.frame();
    assert_eq!(report.warnings, []);
    assert!(stage.renderer.retry_feature("2d").unwrap());
    let report = stage.frame();
    assert_eq!(report.quarantined, [""; 0]);
    assert_eq!(report.counters.sprites, 2);
    assert_eq!(report.warnings, []);
}

/// Things come and go while the feature is left out: that is no reason to need more and more memory.
#[test]
fn sprites_that_come_and_go_in_the_meantime_take_no_memory() {
    let mut stage = Stage::new(&with(64 * MIB), vec![Box::new(Scene2d::new().unwrap())]);
    let target = stage.target();
    let _ = stage.apply(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        spawn_map(c, 6000)
    });
    for _ in 0..4 {
        stage.frame();
    }
    let mut last = Vec::new();
    for _ in 0..50 {
        stage.apply(|c| {
            for id in last.drain(..) {
                c.despawn_sprite(id);
            }
            last.extend((0..100).map(|_| c.spawn_sprite(Sprite::new(None, Vec2::ONE))));
        });
        assert_eq!(stage.frame().quarantined, ["2d"]);
    }
    let shown = last.iter().map(|id| {
        use pragma_renderer::core::ObjectId;
        id.raw().index()
    });
    assert!(shown.max().unwrap() < 300);
}

fn quad(target: RenderTarget, texture: UiTexture, copies: u32) -> UiFrame {
    let quad = [(0.0, 0.0), (32.0, 0.0), (32.0, 32.0), (0.0, 32.0)]
        .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, [255; 4]));
    let mut frame = UiFrame::new(target);
    let vertices: Vec<_> = (0..copies).flat_map(|_| quad).collect();
    frame
        .push_mesh(texture, None, &vertices, &[0, 1, 2, 0, 2, 3])
        .unwrap();
    frame
}

/// Pages that are made, changed and freed while the UI is left out are as the program wants them afterwards.
#[test]
fn the_ui_takes_its_pages_while_it_is_left_out() {
    let mut stage = Stage::new(&with(256 * MIB), vec![Box::new(UiRenderer::new())]);
    let target = stage.target();
    // More vertices than the ring can have.
    let page = UiTextureDesc::new(UiTextureFormat::Rgba8Linear, 256, 256);
    let old = stage.apply(|c| {
        c.set_ui(quad(target, UiTexture::White, 3_400_000));
        c.create_ui_texture(page, None)
    });
    let mut out = Vec::new();
    for _ in 0..4 {
        out = stage.frame().quarantined;
    }
    assert_eq!(out, ["ui"]);
    let new = stage.apply(|c| {
        c.free_ui_texture(old);
        let new = c.create_ui_texture(page, None);
        c.set_ui(quad(target, UiTexture::Page(new), 1));
        new
    });
    assert_eq!(stage.frame().warnings, []);
    assert!(stage.renderer.retry_feature("ui").unwrap());
    let report = stage.frame();
    assert_eq!(
        (report.quarantined.len(), &report.warnings[..]),
        (0, &[][..])
    );
    assert_eq!(report.counters.ui_batches, 1);
    let _ = new;
}

/// Commands that no feature knows are said to be lost, as before.
#[test]
fn commands_for_nobody_are_reported() {
    let mut stage = Stage::new(&with(64 * MIB), vec![Box::new(UiRenderer::new())]);
    stage.apply(|c| {
        let _ = c.spawn_sprite(Sprite::new(None, Vec2::ONE));
    });
    let report = stage.frame();
    assert_eq!(
        report.warnings,
        [RenderWarning::CommandsDropped { count: 1 }]
    );
}

/// Eight pages of 4 MiB.
fn pages(c: &mut SceneCommands) {
    let desc = UiTextureDesc::new(UiTextureFormat::Rgba8Linear, 1024, 1024);
    for _ in 0..8 {
        let _ = c.create_ui_texture(desc, None);
    }
}

/// To try a feature again leaves nothing behind on the device.
#[test]
fn a_feature_that_is_tried_again_keeps_what_it_has() {
    let mut stage = Stage::new(&with(256 * MIB), vec![Box::new(UiRenderer::new())]);
    let target = stage.target();
    stage.apply(pages);
    stage.frame();
    let (mut before, mut keys) = (0, 0);
    for round in 0..4 {
        stage.apply(|c| c.set_ui(quad(target, UiTexture::White, 3_400_000)));
        let mut out = Vec::new();
        for _ in 0..4 {
            out = stage.frame().quarantined;
        }
        assert_eq!(out, ["ui"]);
        stage.apply(|c| c.set_ui(quad(target, UiTexture::White, 1)));
        assert!(stage.renderer.retry_feature("ui").unwrap());
        let report = stage.frame();
        assert!(report.quarantined.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.counters.ui_batches, 1);
        let (used, now) = (stage.used(), stage.renderer.pipeline_keys().count());
        if round == 0 {
            (before, keys) = (used, now);
        }
        assert_eq!((used, now), (before, keys), "round {round}");
    }
}

/// Also one whose `init` finds no memory on a new device.
#[test]
fn a_feature_that_does_not_fit_leaves_nothing_behind() {
    let mut stage = Stage::new(&with(512 * MIB), vec![Box::new(UiRenderer::new())]);
    stage.apply(pages);
    stage.frame();
    stage.renderer.simulate_device_loss();
    let empty = Renderer::new(&with(512 * MIB), &RendererDescriptor::default(), vec![]).unwrap();
    let least = empty.device().allocated_bytes().unwrap();
    stage.renderer.recover(&with(least + 20 * MIB)).unwrap();
    assert_eq!(stage.frame().quarantined, ["ui"]);
    assert!(stage.renderer.retry_feature("ui").is_err());
    let before = stage.used();
    for _ in 0..3 {
        assert!(stage.renderer.retry_feature("ui").is_err());
        assert_eq!(stage.used(), before);
    }
}

/// A thing that stops light, and then a lamp when there are only `left` KiB more. Returns whether something of its
/// shadows found no memory: then it gets some.
fn lamp_with(left: u64) -> bool {
    let mut stage = Stage::new(&with(24 * MIB), vec![Box::new(Scene2d::new().unwrap())]);
    let target = stage.target();
    stage.apply(|c| {
        c.spawn_camera_2d(Camera2d::new(target));
        let at = SpriteTransform::at(4.0, 0.0);
        c.spawn_sprite(Sprite {
            casts_shadow: true,
            ..Sprite::new(None, Vec2::ONE).with_transform(at)
        });
    });
    for _ in 0..4 {
        assert_eq!(stage.frame().warnings, []);
    }
    let rows = (24 * MIB - stage.used() - left * 1024) / 4096;
    let ballast = stage.apply(|c| {
        c.add_render_texture(RenderTextureDesc::new(1024, u32::try_from(rows).unwrap()))
    });
    assert_eq!(stage.frame().warnings, []);
    stage.apply(|c| {
        c.spawn_light_2d(Light2d::Point(PointLight2d {
            range: 30.0,
            shadows: Some(Shadow2d::default()),
            ..PointLight2d::default()
        }));
    });
    let skipped = |report: &FrameReport| {
        let of = |w: &RenderWarning| matches!(w, RenderWarning::ContentSkipped { .. });
        report.warnings.iter().any(of)
    };
    if !skipped(&stage.frame()) {
        return false;
    }
    stage.apply(|c| c.remove_texture(ballast));
    for _ in 0..10 {
        let report = stage.frame();
        if !skipped(&report) {
            assert_eq!(report.counters.shadows.drawn, 1, "{left} KiB");
            return true;
        }
    }
    panic!("still without memory");
}

/// The picture of what stops light was planned, and the mask for it found no memory: nothing was drawn, so it is not
/// taken for done when there is memory.
#[test]
fn shadows_that_found_no_memory_are_drawn_later() {
    // One or the other of its textures does not fit.
    let short = (0..40).filter(|left| lamp_with(left * 64)).count();
    assert!((4..40).contains(&short), "{short}");
}
