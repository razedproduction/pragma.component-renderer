//! Material types that come and change while the program runs, with the sample `soft_materials`: a Suzanne
//! of skin with thin ears, a teapot of wax with a lamp behind it, and a leaf, all with the Sun behind them.
//!
//! ```text
//! cargo run --release -p gallery --example soft -- --adapter any --out pictures
//! cargo run --release -p gallery --features hot-reload --example soft -- --adapter any --slangc PATH
//! ```
//!
//! It draws them as built in, adds the two types, shows the thickness instead of one of them and goes back, and removes both. No
//! frame waits for any of it: the slowest `render()` on the way is printed. With `--slangc` it also changes
//! the type by Slang text, as an editor would, once with a mistake in it. The program fails when a step does
//! not show, or when the way back does not give the same picture. `--size WIDTHxHEIGHT` is 1920x1080.
//! `--rounds N` then replaces a type N times, each time by another program, to look at the memory of the process.
#![allow(clippy::arithmetic_side_effects)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use gallery::adapter::Choice;
use gallery::{Res, differing, models, pool};
use pragma_renderer::core::{
    FrameInput, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc, MaterialId,
    MeshData, PipelineKey, RenderTarget, Renderer, RendererDescriptor, SceneCommands, ShaderDef,
    ShaderLibrary, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Environment, Exposure, Light, MaterialProgram,
    MaterialTypeId, MaterialTypeStates, MaterialVariant, MeshInstance, PointLight,
    SCENE_DATA_VERSION, Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Backend, ResourceKind};
use soft_materials::{Soft, SoftTypes};

struct Options {
    gpu: Choice,
    size: (u32, u32),
    out: Option<PathBuf>,
    slangc: Option<PathBuf>,
    rounds: u32,
}

fn options() -> Res<Options> {
    let mut options = Options {
        gpu: Choice::new("any"),
        size: (1920, 1080),
        out: None,
        slangc: None,
        rounds: 0,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if options.gpu.accept(&arg, &mut args)? {
            continue;
        }
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--out" => options.out = Some(value.into()),
            "--slangc" => options.slangc = Some(value.into()),
            "--rounds" => options.rounds = value.parse()?,
            "--size" => {
                let (w, h) = value.split_once('x').ok_or("--size is WIDTHxHEIGHT")?;
                options.size = (w.parse()?, h.parse()?);
            }
            _ => return Err(format!("unknown argument `{arg}`").into()),
        }
    }
    Ok(options)
}

/// The renderer with what the steps need.
struct Show {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    size: (u32, u32),
    out: Option<PathBuf>,
    draws: bool,
    pictures: usize,
}

impl Show {
    fn frame(&mut self) -> Res<Duration> {
        let start = Instant::now();
        let report = self.renderer.render(&self.pool, &self.input)?;
        let time = start.elapsed();
        self.input = self.input.next(1.0 / 60.0);
        if !report.quarantined.is_empty() {
            return Err(format!("left out: {:?}", report.warnings).into());
        }
        Ok(time)
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> Res<T>) -> Res<T> {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands)?;
        self.renderer.apply(commands)?;
        Ok(out)
    }

    /// Frames until the newest programs of `types` draw; whether the last one failed.
    fn settle(&mut self, what: &str, types: &[MaterialTypeId]) -> Res<bool> {
        let start = Instant::now();
        let (mut frames, mut slowest) = (0u32, Duration::ZERO);
        loop {
            slowest = slowest.max(self.frame()?);
            frames += 1;
            let states = self.renderer.frame_data::<MaterialTypeStates>();
            let states = states.ok_or("the scene has no types")?;
            let mut found = types.iter().filter_map(|id| states.get(*id));
            if found.all(|state| !state.compiling && !state.waiting) {
                let mut found = types.iter().filter_map(|id| states.get(*id));
                let error = found.find_map(|state| state.error.clone());
                println!(
                    "{what}: {:.0} ms, {frames} frames, the slowest render() {:.2} ms",
                    start.elapsed().as_secs_f64() * 1e3,
                    slowest.as_secs_f64() * 1e3,
                );
                if let Some(error) = &error {
                    println!("  {error}");
                    for m in error.messages() {
                        println!("  an editor marks {} at {}:{}", m.file, m.line, m.column);
                    }
                }
                return Ok(error.is_some());
            }
            if start.elapsed() > Duration::from_secs(120) {
                return Err(format!("{what}: takes too long").into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn picture(&mut self, name: &str) -> Res<Vec<u8>> {
        for _ in 0..2 {
            self.frame()?;
        }
        let picture = self.renderer.read_surface(self.surface)?;
        if let Some(out) = &self.out {
            std::fs::create_dir_all(out)?;
            let (w, h) = self.size;
            let mut file = format!("P6\n{w} {h}\n255\n").into_bytes();
            file.extend(picture.chunks(4).flat_map(|p| p.iter().take(3)));
            std::fs::write(out.join(format!("soft-{}-{name}.ppm", self.pictures)), file)?;
        }
        self.pictures += 1;
        Ok(picture)
    }

    /// Whether two pictures differ in a hundredth of the pixels, or not at all.
    fn check(&self, what: &str, a: &[u8], b: &[u8], same: bool) -> Res<()> {
        let count = differing(a, b);
        if self.draws && (same != (count == 0) || !same && count < a.len() / 4 / 100) {
            return Err(format!("{what}: {count} pixels differ").into());
        }
        Ok(())
    }
}

/// How thick a head is by how far it is from the middle: the ears are thin.
fn ears(commands: &mut SceneCommands) -> Res<pragma_renderer::core::TextureId> {
    let texels = (0..256u32 * 4)
        .flat_map(|i| {
            let t = (((i % 256) as f32 / 255.0 - 0.5) / 0.3).clamp(0.0, 1.0);
            let thick = 1.0 - 0.9 * t * t * (3.0 - 2.0 * t);
            [(thick * 255.0) as u8, 0, 0, 255]
        })
        .collect();
    let image = ImageData::new(ImageFormat::Rgba8Unorm, 256, 4, texels)?;
    Ok(commands.add_texture(image))
}

/// The thickness of a leaf: its ribs let less light through.
fn ribs(commands: &mut SceneCommands) -> Res<pragma_renderer::core::TextureId> {
    let size = 256u32;
    let texels = (0..size * size)
        .flat_map(|i| {
            let (u, v) = ((i % size) as f32 / 255.0, (i / size) as f32 / 255.0);
            let side = (u - 0.5).abs();
            // The ribs leave the middle one towards the tip.
            let along = ((v + side * 0.9) * 9.0).fract();
            let rib = (1.0 - (along - 0.5).abs() * 14.0).max(0.0) * (1.0 - side * 1.6);
            let middle = (1.0 - side * 45.0).max(0.0);
            let thick = 0.3 + 0.7 * rib.max(middle).clamp(0.0, 1.0);
            [(thick * 255.0) as u8, 0, 0, 255]
        })
        .collect();
    let image = ImageData::new(ImageFormat::Rgba8Unorm, size, size, texels)?;
    Ok(commands.add_texture(image))
}

/// A leaf of one layer, bent along and across, about 2 high.
fn leaf() -> Res<MeshData> {
    let (across, along) = (12u32, 24u32);
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for row in 0..=along {
        for column in 0..=across {
            let (v, u) = (
                row as f32 / along as f32,
                column as f32 / across as f32 * 2.0 - 1.0,
            );
            let half =
                0.62 * (v * std::f32::consts::PI).sin().max(0.0).powf(0.8) * (1.15 - 0.45 * v);
            positions.push(Vec3::new(
                u * half,
                v * 2.0,
                0.35 * v * v - 0.25 * (u * half).abs(),
            ));
            uvs.push(Vec2::new(u * half / 1.4 + 0.5, v));
            if row > 0 && column > 0 {
                let at = row * (across + 1) + column;
                let below = at - across - 1;
                indices.extend([below - 1, below, at, below - 1, at, at - 1]);
            }
        }
    }
    Ok(MeshData::new(positions, indices)?.with_uvs(uvs)?)
}

/// Skin, wax and the leaf; what is thick by the texture of the first and the last.
struct Things {
    skin: MaterialId,
    wax: MaterialId,
    leaf: MaterialId,
    ears: pragma_renderer::core::TextureId,
    ribs: pragma_renderer::core::TextureId,
}

fn scene(commands: &mut SceneCommands, surface: SurfaceId) -> Res<Things> {
    let suzanne = models::suzanne()?;
    let (min, max) = suzanne.bounds();
    let side = max.x.max(-min.x).max(1e-3);
    let uvs = suzanne.positions().iter();
    let uvs = uvs.map(|p| Vec2::new(p.x.abs() / side, 0.5)).collect();
    let suzanne = commands.add_mesh(suzanne.with_uvs(uvs)?);
    let teapot = commands.add_mesh(models::teapot(12)?);
    let sheet = commands.add_mesh(leaf()?);
    let floor = commands.add_mesh(MeshData::cube(1.0)?);
    let mut material = |[r, g, b]: [f32; 3], roughness| {
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(r, g, b),
            roughness,
            ..MaterialDesc::default()
        })
    };
    let skin = material([0.75, 0.5, 0.4], 0.45);
    let wax = material([0.85, 0.72, 0.5], 0.35);
    let green = material([0.25, 0.45, 0.08], 0.5);
    let ground = material([0.12, 0.13, 0.15], 0.9);
    let mut spawn = |mesh, material, at: [f64; 3], turn: Quat, scale| {
        let place = LargeTransform::new(DVec3::from_array(at), turn, scale);
        let _ = commands.spawn_mesh(MeshInstance::new(mesh, material, place));
    };
    let one = Vec3::ONE;
    let turn = Quat::from_rotation_y;
    spawn(suzanne, skin, [0.1, 1.15, 0.0], turn(0.0), one * 1.2);
    spawn(teapot, wax, [-3.2, 0.0, -0.6], turn(0.5), one * 0.62);
    spawn(sheet, green, [2.6, 0.05, 0.2], turn(-0.35), one * 1.25);
    spawn(
        floor,
        ground,
        [0.0, -0.5, 0.0],
        Quat::IDENTITY,
        Vec3::new(60.0, 1.0, 60.0),
    );
    let (ears, ribs) = (ears(commands)?, ribs(commands)?);
    // Low behind them, a little from the left.
    let _ = commands.spawn_light(Light::Directional(DirectionalLight {
        direction: Vec3::new(0.35, -0.35, 1.0),
        illuminance: 60_000.0,
        ..DirectionalLight::default()
    }));
    let _ = commands.spawn_light(Light::Point(PointLight {
        position: DVec3::new(-3.5, 0.8, -1.95),
        color: LinearRgba::rgb(1.0, 0.75, 0.5),
        lumens: 900_000.0,
        ..PointLight::default()
    }));
    let gray = |nits| LinearRgba::rgb(nits, nits, nits * 1.15);
    commands.set_environment(Environment {
        sky: Sky {
            zenith: gray(2_500.0),
            horizon: gray(2_000.0),
            ground: gray(700.0),
        },
        ..Environment::default()
    });
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(-0.3, 1.75, 5.6),
        rotation: Quat::from_rotation_x(-0.1),
        background: Background::Color(LinearRgba::rgb(0.012, 0.014, 0.02)),
        exposure: Exposure::Ev100(13.6),
        ..Camera::new(RenderTarget::Surface(surface))
    });
    Ok(Things {
        skin,
        wax,
        leaf: green,
        ears,
        ribs,
    })
}

fn run(options: &Options) -> Res<()> {
    let (_instance, adapter) = options.gpu.open()?;
    println!("{}", options.gpu.describe(&adapter));
    let pool = pool(4)?;
    // What material types are compiled on while frames go on.
    let executor = Executor::new(&pool, AsyncConfig::default())?;
    let scene_feature = with_compiler(Scene3d::new().with_executor(&executor), options)?;
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(scene_feature)],
    )?;
    renderer.apply_settings(options.gpu.settings())?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: options.size.0,
        height: options.size.1,
        ..SurfaceDesc::default()
    })?;
    let mut show = Show {
        renderer,
        surface,
        pool,
        input: FrameInput::fixed(0, 1.0 / 60.0),
        size: options.size,
        out: options.out.clone(),
        draws: adapter.info().backend != Backend::Null,
        pictures: 0,
    };
    let things = show.apply(|commands| scene(commands, surface))?;
    let keys: Vec<PipelineKey> = show.renderer.pipeline_keys().collect();
    show.renderer.prewarm(&keys, &executor)?;
    while show.renderer.prewarm_progress(&keys).pending > 0 {
        show.frame()?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let hard = show.picture("built-in")?;
    let mut times = (0..60).map(|_| show.frame()).collect::<Res<Vec<_>>>()?;
    times.sort_unstable();
    let at = |i: usize| times.get(i).map_or(0.0, |time| time.as_secs_f64() * 1e3);
    let (half, last) = (times.len() / 2, times.len() - 1);
    println!(
        "no change: render() {:.2} ms, the slowest of 60 {:.2} ms",
        at(half),
        at(last)
    );

    let types = show.apply(|commands| {
        let types = SoftTypes::add_with(commands)?;
        let skin = Soft::SKIN.with_map(types.solid, things.ears);
        commands.set_material_shading(things.skin, Some(skin));
        commands.set_material_shading(things.wax, Some(Soft::WAX.shading(types.solid)));
        let leaf = Soft::LEAF.with_map(types.leaf, things.ribs);
        commands.set_material_shading(things.leaf, Some(leaf));
        Ok(types)
    })?;
    if show.settle("two types added", &[types.solid, types.leaf])? {
        return Err("they do not compile".into());
    }
    let soft = show.picture("added")?;
    show.check("added", &hard, &soft, false)?;

    let replace = |show: &mut Show, program: MaterialProgram| {
        show.apply(|commands| {
            commands.replace_material_type(types.solid, program);
            Ok(())
        })
    };
    replace(
        &mut show,
        MaterialProgram::from_package(&soft_materials::THICKNESS)?,
    )?;
    show.settle("replaced by its thickness", &[types.solid])?;
    let thickness = show.picture("replaced")?;
    show.check("replaced", &soft, &thickness, false)?;
    text(&mut show, options, types.solid, &thickness)?;
    replace(
        &mut show,
        MaterialProgram::from_package(&soft_materials::SOLID)?,
    )?;
    show.settle("and back", &[types.solid])?;
    let back = show.picture("back")?;
    show.check("back", &soft, &back, true)?;
    rounds(&mut show, options.rounds, types.solid)?;

    show.apply(|commands| {
        commands.remove_material_type(types.solid);
        commands.remove_material_type(types.leaf);
        Ok(())
    })?;
    let gone = show.picture("removed")?;
    show.check("removed", &hard, &gone, true)?;
    show.renderer.wait_idle()?;
    Ok(())
}

/// Replaces `id` again and again. Equal programs would share their pipelines, so each says that another tool made it.
fn rounds(show: &mut Show, count: u32, id: MaterialTypeId) -> Res<()> {
    let mut library = ShaderLibrary::new();
    library.add_package(&pragma_renderer::d3::SHADERS)?;
    library.add_package(&soft_materials::SHADERS)?;
    let mut plain = library.code("soft::solid", &[])?.words().to_vec();
    let fading = [("FADE", ShaderDef::Bool(true))];
    let mut fade = library.code("soft::solid", &fading)?.words().to_vec();
    let mut start = Instant::now();
    for round in 1..=count {
        for words in [&mut plain, &mut fade] {
            *words.get_mut(2).ok_or("not SPIR-V")? = round;
        }
        let variants = [
            (MaterialVariant::Plain, &plain[..]),
            (MaterialVariant::Fade, &fade),
        ];
        let program =
            MaterialProgram::from_spirv("round", SCENE_DATA_VERSION, &variants)?.with_maps();
        show.apply(|commands| {
            commands.replace_material_type(id, program);
            Ok(())
        })?;
        loop {
            show.frame()?;
            let states = show.renderer.frame_data::<MaterialTypeStates>();
            let state = states.and_then(|states| states.get(id));
            let state = state.ok_or("the type is gone")?;
            if let Some(error) = &state.error {
                return Err(error.to_string().into());
            }
            if !state.compiling && !state.waiting {
                break;
            }
        }
        if round % 100 == 0 {
            let live = show.renderer.device().live(ResourceKind::RenderPipeline);
            let ms = start.elapsed().as_secs_f64() * 10.0;
            println!("{round} programs, {ms:.1} ms for each, {live} pipelines live");
            start = Instant::now();
        }
    }
    Ok(())
}

#[cfg(not(feature = "hot-reload"))]
fn with_compiler(scene: Scene3d, options: &Options) -> Res<Scene3d> {
    match options.slangc {
        Some(_) => Err("--slangc needs the feature `hot-reload`".into()),
        None => Ok(scene),
    }
}

#[cfg(not(feature = "hot-reload"))]
fn text(_: &mut Show, _: &Options, _: MaterialTypeId, _: &[u8]) -> Res<()> {
    Ok(())
}

#[cfg(feature = "hot-reload")]
fn with_compiler(scene: Scene3d, options: &Options) -> Res<Scene3d> {
    Ok(match &options.slangc {
        Some(path) => scene.with_shader_compiler(&pragma_renderer::core::SlangCompiler::new(path)?),
        None => scene,
    })
}

/// What an editor of nodes would write: every node with a `#line` of its own.
#[cfg(feature = "hot-reload")]
fn text(show: &mut Show, options: &Options, id: MaterialTypeId, before: &[u8]) -> Res<()> {
    if options.slangc.is_none() {
        return Ok(());
    }
    let graph = |node: &str| {
        format!(
            r#"import pragma.material;
struct Graph : IMaterialShader
{{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {{
        float3 light = ambient_radiance(p.normal(), p.pixel);
#line 1 "node:7"
        float stripe = {node};
#line 1 "node:9"
        return lerp(p.material.base_color.rgb, float3(0.1, 0.3, 0.9), stripe) * light * 2.0;
    }}
}};
#define MATERIAL Graph
#include "pragma/material_entries.slang"
"#
        )
    };
    let mut replace = |what: &str, node: &str| {
        let program = MaterialProgram::from_slang("graph", &graph(node))?;
        show.apply(|commands| {
            commands.replace_material_type(id, program);
            Ok(())
        })?;
        show.settle(what, &[id])
    };
    if !replace(
        "text with a mistake",
        "step(0.5, frac(p.position.y * wide))",
    )? {
        return Err("a mistake compiles".into());
    }
    if replace("text", "step(0.5, frac(p.position.y * 4.0))")? {
        return Err("the text does not compile".into());
    }
    let graph = show.picture("text")?;
    show.check("text", before, &graph, false)
}

fn main() -> ExitCode {
    match options().and_then(|options| run(&options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("soft: {error}");
            ExitCode::FAILURE
        }
    }
}
