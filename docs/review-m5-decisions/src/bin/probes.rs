//! What the report says breaks, one check for each argument (all of them without one). Each prints what an outside
//! program sees; nothing here is a test of the renderer's own.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    AntiAliasing, BuildStage, Criticality, ExtractContext, InitContext, LargeTransform, LinearRgba,
    MaterialDesc, MeshData, PrepareContext, QualityLevel, RenderError, RenderFeature,
    RenderGraphBuilder, RenderResolution, RenderSettings, RenderTarget, RenderTextureDesc,
    Renderer, RendererDescriptor, SurfaceDesc, SurfaceId, ViewDesc,
};
use pragma_renderer::d2::{
    Camera2d, CameraSize, Scene2d, Scene2dCommands, Sprite, SpriteTransform,
};
use pragma_renderer::d3::{
    AmbientOcclusionSettings, Atmosphere, Background, Camera, CameraId, DirectionalLight,
    Environment, Light, MeshInstance, PbrSettings, Scene3d, Scene3dCommands, ShadowSettings,
};
use pragma_renderer::post::BloomSettings;
use pragma_renderer::pragma_math::{DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use review_m5_decisions::{Loop, Res, adapter, pixel};

const SIZE: u32 = 128;

fn renderer(features: Vec<Box<dyn RenderFeature>>) -> Res<(Renderer, SurfaceId)> {
    let (_instance, adapter) = adapter()?;
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: SIZE,
        height: SIZE,
        ..SurfaceDesc::default()
    })?;
    Ok((renderer, surface))
}

/// A cube in front of a camera, and a sun with shadows.
fn scene(renderer: &mut Renderer, surface: SurfaceId) -> Res<CameraId> {
    let mut c = renderer.commands();
    let mesh = c.add_mesh(MeshData::cube(1.0)?);
    let material = c.add_material(MaterialDesc::default());
    let place = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -3.0));
    let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        direction: Vec3::new(0.3, -1.0, -0.4),
        shadows: true,
        ..DirectionalLight::default()
    }));
    let camera = c.spawn_camera(Camera::new(RenderTarget::Surface(surface)));
    renderer.apply(c)?;
    Ok(camera)
}

/// The threads of the program's executor are at work on something long, as loading a level.
fn starved() -> Res<()> {
    let (mut renderer, surface) = renderer(vec![Box::new(Scene3d::new())])?;
    let mut time = Loop::new(3)?;
    let config = AsyncConfig::default().with_blocking_threads(1);
    let executor = Executor::new(&time.pool, config)?;
    let (gate, open) = mpsc::channel::<()>();
    let _long = executor.unblock(move || open.recv());
    let keys: Vec<_> = renderer.pipeline_keys().collect();
    renderer.prewarm(&keys, &executor)?;
    scene(&mut renderer, surface)?;
    for _ in 0..3 {
        time.frame(&mut renderer)?;
    }
    println!(
        "  the loading screen waits: {:?} of {} keys",
        renderer.prewarm_progress(&keys),
        keys.len()
    );
    let begin = Instant::now();
    let mut warnings = 0;
    while begin.elapsed() < Duration::from_secs(2) {
        warnings += time.frame(&mut renderer)?.warnings.len();
    }
    println!(
        "  2 s of frames later: {:?}, {warnings} warnings",
        renderer.prewarm_progress(&keys)
    );
    // Now something that needs a compute pipeline in the frame it is asked for.
    let mut c = renderer.commands();
    let mut sky = Environment::default();
    sky.atmosphere = Some(Atmosphere::default());
    c.set_environment(sky);
    renderer.apply(c)?;
    let opener = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        drop(gate);
    });
    let begin = Instant::now();
    for _ in 0..3 {
        let one = Instant::now();
        let report = time.frame(&mut renderer)?;
        println!(
            "  a frame with an atmosphere took {:?}, stalls {}, warnings {:?}",
            one.elapsed(),
            report.counters.pipeline_stalls,
            report.warnings
        );
    }
    println!(
        "  the thread was free after 5 s; three frames took {:?}",
        begin.elapsed()
    );
    let _ = opener.join();
    Ok(())
}

/// Settings that need pipelines, with threads that are busy.
fn waiting() -> Res<()> {
    let pool = Loop::new(3)?;
    let executor = Executor::new(&pool.pool, AsyncConfig::default().with_blocking_threads(1))?;
    let (gate, open) = mpsc::channel::<()>();
    let _long = executor.unblock(move || open.recv());
    let (mut renderer, surface) =
        renderer(vec![Box::new(Scene3d::new().with_executor(&executor))])?;
    let mut time = pool;
    // The scene has the threads already; the settings want them once more.
    renderer.set_executor(Some(executor.clone()));
    scene(&mut renderer, surface)?;
    time.frames(&mut renderer, 3)?;
    let mut settings = RenderSettings::default();
    settings.set(AntiAliasing::Msaa4);
    renderer.apply_settings(settings)?;
    let begin = Instant::now();
    let (mut last, mut warnings, mut frames) = (None, 0, 0);
    while begin.elapsed() < Duration::from_secs(3) {
        let report = time.frame(&mut renderer)?;
        warnings += report.warnings.len();
        frames += 1;
        last = Some(report.settings);
    }
    println!(
        "  after 3 s, {frames} frames: {last:?}, compiling {}, {warnings} warnings",
        renderer.compiling_pipelines()
    );
    drop(gate);
    let begin = Instant::now();
    while renderer.compiling_pipelines() > 0 && begin.elapsed() < Duration::from_secs(30) {
        time.frame(&mut renderer)?;
    }
    println!(
        "  the thread is free: {:?} after {:?}",
        time.frame(&mut renderer)?.settings,
        begin.elapsed()
    );
    Ok(())
}

/// The queue of the executor is short.
fn overloaded() -> Res<()> {
    let (mut renderer, surface) = renderer(vec![Box::new(Scene3d::new())])?;
    let mut time = Loop::new(3)?;
    let config = AsyncConfig::default()
        .with_blocking_threads(1)
        .with_blocking_capacity(4);
    let executor = Executor::new(&time.pool, config)?;
    scene(&mut renderer, surface)?;
    let keys: Vec<_> = renderer.pipeline_keys().collect();
    println!("  at once: {:?}", renderer.prewarm(&keys, &executor)?);
    let (mut warnings, mut first) = (0, None);
    let begin = Instant::now();
    while renderer.prewarm_progress(&keys).pending > 0 && begin.elapsed() < Duration::from_secs(20)
    {
        let report = time.frame(&mut renderer)?;
        warnings += report.warnings.len() + report.dropped_warnings as usize;
        first = first.or(report.warnings.into_iter().next());
    }
    println!(
        "  at the end: {:?}, {warnings} warnings, the first {first:?}",
        renderer.prewarm_progress(&keys)
    );
    let mut c = renderer.commands();
    let mut sky = Environment::default();
    sky.atmosphere = Some(Atmosphere::default());
    c.set_environment(sky);
    renderer.apply(c)?;
    let report = time.frame(&mut renderer)?;
    println!("  an atmosphere then: {:?}", report.warnings);
    let report = time.frames(&mut renderer, 30)?;
    println!(
        "  30 frames later: {:?}, quarantined {:?}",
        report.warnings, report.quarantined
    );
    let roomy = Executor::new(&time.pool, AsyncConfig::default())?;
    renderer.prewarm(&keys, &roomy)?;
    let begin = Instant::now();
    while renderer.prewarm_progress(&keys).pending > 0 && begin.elapsed() < Duration::from_secs(60)
    {
        time.frame(&mut renderer)?;
    }
    let report = time.frame(&mut renderer)?;
    println!(
        "  asked again by hand with a longer queue: {:?}, {:?}",
        renderer.prewarm_progress(&keys),
        report.warnings
    );
    Ok(())
}

/// Settings and values that nobody reads.
fn silent() -> Res<()> {
    let (mut renderer, surface) = renderer(vec![Box::new(Scene3d::new())])?;
    let mut time = Loop::new(2)?;
    let camera = scene(&mut renderer, surface)?;
    let mut settings = RenderSettings::default();
    settings.set(BloomSettings::default());
    settings.set(AmbientOcclusionSettings::default());
    settings.set("a type of nobody");
    println!(
        "  bloom and occlusion without their features: {:?}",
        renderer.apply_settings(settings)
    );
    let report = time.frames(&mut renderer, 3)?;
    println!(
        "    the report: {:?} {:?}",
        report.settings, report.warnings
    );

    let mut settings = RenderSettings::default();
    settings.set(RenderResolution::Scale(0.3));
    println!(
        "  a scale of 0.3 in the settings: {:?}",
        renderer.apply_settings(settings)
    );
    let mut c = renderer.commands();
    let mut view = Camera::new(RenderTarget::Surface(surface));
    view.resolution = Some(RenderResolution::Scale(0.3));
    c.update_camera(camera, view);
    renderer.apply(c)?;
    let report = time.frames(&mut renderer, 3)?;
    println!(
        "  the same in a camera: {:?} {:?}",
        report.outcome, report.warnings
    );

    let mut c = renderer.commands();
    let gone = c.add_render_texture(RenderTextureDesc::new(64, 64));
    c.remove_texture(gone);
    let _ = c.spawn_camera(Camera::new(RenderTarget::Texture(gone)));
    renderer.apply(c)?;
    let report = time.frames(&mut renderer, 3)?;
    println!(
        "  a camera with a target that is gone: views {}, {:?}",
        report.counters.views, report.warnings
    );

    renderer.apply_settings(renderer.quality_settings(QualityLevel::High))?;
    let high = renderer
        .coming_settings()
        .unwrap_or(renderer.settings())
        .get::<PbrSettings>()
        .cloned();
    let mut one = RenderSettings::default();
    let mut shadows = ShadowSettings::default();
    shadows.sun_distance = 300.0;
    one.set(shadows);
    renderer.apply_settings(one)?;
    let after = renderer
        .coming_settings()
        .unwrap_or(renderer.settings())
        .get::<PbrSettings>()
        .cloned();
    println!("  High has {high:?}; after one change of the shadows by another set: {after:?}");
    Ok(())
}

/// `Scene2d` that fails in one frame. A feature around another has to pass on every method of the trait, those of later
/// versions too.
struct FailsAt(Scene2d, u64);
impl RenderFeature for FailsAt {
    fn name(&self) -> &'static str {
        "flaky 2d"
    }
    fn criticality(&self) -> Criticality {
        self.0.criticality()
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.0.init(cx)
    }
    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.0.extract(cx)
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        if cx.input().frame() == self.1 {
            return Err(RenderError::invalid("probe", "fails once"));
        }
        self.0.prepare(cx)
    }
    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        self.0.build_stage(stage, graph, view)
    }
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        self.0.build(graph, view)
    }
}

/// What a 2D game sees when its only feature fails once.
fn quarantine() -> Res<()> {
    let (mut renderer, surface) = renderer(vec![Box::new(FailsAt(Scene2d::new()?, 3))])?;
    let mut time = Loop::new(2)?;
    let sprite = |x| {
        Sprite {
            color: LinearRgba::rgb(0.0, 1.0, 0.0),
            ..Sprite::new(None, Vec2::splat(4.0))
        }
        .with_transform(SpriteTransform::at(x, 0.0))
    };
    let mut c = renderer.commands();
    let _ = c.spawn_camera_2d(Camera2d {
        size: CameraSize::Height(16.0),
        ..Camera2d::new(RenderTarget::Surface(surface))
    });
    let old = c.spawn_sprite(sprite(-4.0));
    renderer.apply(c)?;
    time.frames(&mut renderer, 3)?;
    let look = |renderer: &mut Renderer, what: &str| -> Res<()> {
        let pixels = renderer.read_surface(surface)?;
        println!(
            "  {what}: left {:?}, right {:?}",
            pixel(&pixels, SIZE, 32, 64),
            pixel(&pixels, SIZE, 96, 64)
        );
        Ok(())
    };
    look(&mut renderer, "before")?;
    let report = time.frame(&mut renderer)?;
    println!(
        "  the frame that fails: {:?}, {:?}",
        report.outcome, report.warnings
    );
    // The game goes on: one sprite goes, another comes.
    let mut c = renderer.commands();
    c.despawn_sprite(old);
    let _ = c.spawn_sprite(sprite(4.0));
    renderer.apply(c)?;
    let report = time.frame(&mut renderer)?;
    println!(
        "  the next frame: {:?}, {:?}, quarantined {:?}",
        report.outcome, report.warnings, report.quarantined
    );
    look(&mut renderer, "in quarantine")?;
    println!("  retry: {:?}", renderer.retry_feature("flaky 2d"));
    time.frames(&mut renderer, 3)?;
    look(
        &mut renderer,
        "after the retry (the left one was removed, the right one added)",
    )
}

/// Two scenes in one renderer, and six cameras with shadows of the sun.
fn worlds() -> Res<()> {
    let (mut renderer, surface) =
        renderer(vec![Box::new(Scene3d::new()), Box::new(Scene3d::new())])?;
    let mut time = Loop::new(2)?;
    scene(&mut renderer, surface)?;
    let names: Vec<_> = renderer.features().collect();
    println!("  two Scene3d in one list: accepted, {names:?}");
    println!(
        "    a frame: {:?}",
        time.frame(&mut renderer).map(|r| r.warnings)
    );

    let (mut renderer, surface) = self::renderer(vec![Box::new(Scene3d::new())])?;
    scene(&mut renderer, surface)?;
    for cameras in 1..=6 {
        let report = time.frames(&mut renderer, 2)?;
        println!(
            "  {cameras} cameras: shadow views {}, starved {}, warnings {:?}",
            report.counters.shadows.views, report.counters.shadows.starved, report.warnings
        );
        let mut c = renderer.commands();
        let target = c.add_render_texture(RenderTextureDesc::new(SIZE, SIZE));
        let mut view = Camera::new(RenderTarget::Texture(target));
        view.position = DVec3::new(f64::from(cameras) * 0.1, 0.0, 0.0);
        view.background = Background::Color(LinearRgba::BLACK);
        let _ = c.spawn_camera(view);
        renderer.apply(c)?;
    }
    Ok(())
}

fn main() -> Res<()> {
    let all: [(&str, fn() -> Res<()>); 6] = [
        ("starved", starved),
        ("waiting", waiting),
        ("overloaded", overloaded),
        ("silent", silent),
        ("quarantine", quarantine),
        ("worlds", worlds),
    ];
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    for (name, check) in all {
        if wanted.is_empty() || wanted.iter().any(|w| w == name) {
            println!("{name}");
            check()?;
        }
    }
    Ok(())
}
