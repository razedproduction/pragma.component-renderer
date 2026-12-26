//! The sample extensions in every combination that the renderer has: with and without the depth prepass,
//! levels of detail, skins, several views, workers, a lost device, a small one, replay and failures.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use bounce_light::{BounceLight, MAX_PATCHES, Patch};
use gallery::{Content, Gallery, differing, features, features_of, object, pool};
use pragma_renderer::core::{
    AntiAliasing, BindingBudget, BuildStage, ColorLoad, Criticality, DeviceRequirements,
    FrameRecorder, FrameReport, InitContext, LinearRgba, PrepareContext, RenderError,
    RenderFeature, RenderGraphBuilder, RenderResolution, RenderSettings, RenderWarning, Renderer,
    RendererDescriptor, TextureDesc, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    Camera, DebugView, DepthPrepass, Environment, Exposure, Fog, FogColor, GeometryFeature,
    GeometryPass, LightingInput, LodSettings, MaterialType, PbrTier, Projection, QualityMode,
    QualityStates, Scene3d, Scene3dCommands, SceneGeometry, SceneLayouts,
};
use pragma_renderer::pragma_math::{DVec3, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi as rhi;
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{Adapter, Backend, Instance, InstanceDescriptor, RenderPass};

#[path = "../../../crates/pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

const SIZE: (u32, u32) = (480, 270);

const PLAIN: Content = Content {
    toon: false,
    cloth: false,
    soft: false,
    sdf: false,
    bounce: false,
    night: false,
    shadows: false,
    levels: false,
    skinned: false,
    inputs: false,
    idle: false,
};
const ALL: Content = Content {
    toon: true,
    sdf: true,
    bounce: true,
    ..PLAIN
};

fn adapters() -> Vec<Adapter> {
    let mut adapters = Instance::new(&InstanceDescriptor::null()).adapters();
    adapters.extend(gpu::gpu_adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

fn prepass(prepass: DepthPrepass) -> RenderSettings {
    let mut settings = RenderSettings::default();
    settings.set(prepass);
    settings
}

fn gallery(adapter: &Adapter, content: Content) -> Gallery {
    Gallery::new(adapter, RenderSettings::default(), SIZE, content).unwrap()
}

fn clean(report: &FrameReport) {
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert!(report.quarantined.is_empty(), "{:?}", report.quarantined);
}

/// Two views: from the side, and from above without perspective, over a corner of the first.
fn more_views(gallery: &mut Gallery) {
    let mut commands = gallery.renderer.commands();
    let base = gallery.view;
    let corner = |x: f32, y: f32| {
        Some(Rect::from_min_max(
            Vec2::new(x, y),
            Vec2::new(x + 0.3, y + 0.4),
        ))
    };
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(-9.0, 4.0, 9.0),
        rotation: pragma_renderer::pragma_math::Quat::from_rotation_y(-0.8)
            * pragma_renderer::pragma_math::Quat::from_rotation_x(-0.25),
        viewport: corner(0.0, 0.0),
        order: 1,
        object_ids: true,
        ..base
    });
    let _ = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 20.0, 0.5),
        rotation: pragma_renderer::pragma_math::Quat::from_rotation_x(-1.5),
        projection: Projection::Orthographic {
            height: 9.0,
            near: 1.0,
            far: 50.0,
        },
        viewport: corner(0.7, 0.0),
        order: 2,
        ..base
    });
    gallery.renderer.apply(commands).unwrap();
}

/// What each extension draws is there, and nothing else is different: no object is lost or moved.
#[test]
fn each_extension_shows_and_is_picked() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        let look = |content| {
            let mut gallery = gallery(adapter, content);
            let picture = gallery.picture(&pool, 3).unwrap();
            (picture, gallery.objects(&pool, SIZE, 5).unwrap())
        };
        let (plain, objects) = look(PLAIN);
        let of = |objects: &[u64], id| objects.iter().filter(|o| **o == id).count();
        for (content, added) in [
            (
                Content {
                    toon: true,
                    ..PLAIN
                },
                &[object::BANNER][..],
            ),
            (
                Content { sdf: true, ..PLAIN },
                &[object::FRAME, object::RING],
            ),
            (
                Content {
                    bounce: true,
                    ..PLAIN
                },
                &[],
            ),
            (ALL, &[object::BANNER, object::FRAME, object::RING]),
        ] {
            let (picture, seen) = look(content);
            assert!(differing(&plain, &picture) > 1_000, "{content:?}");
            for id in added {
                assert!(of(&seen, *id) > 20 && of(&objects, *id) == 0, "{id}");
            }
            // The added ones are in front of some, all else is where it was.
            for (before, now) in objects.iter().zip(&seen) {
                assert!(before == now || added.contains(now), "{before} {now}");
            }
        }
    }
}

/// Extensions that are there and have nothing to do cost no pixel, no draw, no byte and no bind group.
#[test]
fn an_idle_extension_costs_nothing() {
    for adapter in adapters() {
        let pool = pool(1).unwrap();
        for night in [false, true] {
            let plain = Content { night, ..PLAIN };
            let run = |content| {
                let mut gallery = gallery(&adapter, content);
                let picture = gallery.picture(&pool, 4).unwrap();
                let c = gallery.frame(&pool).unwrap().counters;
                let work = (c.draws, c.instances, c.triangles, c.upload_bytes);
                (picture, work, c.passes, c.bind_groups, c.buffers)
            };
            let idle = Content {
                idle: true,
                inputs: true,
                ..plain
            };
            let (a, b) = (run(plain), run(idle));
            assert!(a.0 == b.0, "{} pixels", differing(&a.0, &b.0));
            assert_eq!((a.1, a.2, a.3, a.4), (b.1, b.2, b.3, b.4));
        }
    }
}

/// The depth prepass changes no pixel and no pick, whatever is in the scene: also between levels of
/// detail, where the draws of a type and the built-in ones discard the same pixels.
#[test]
fn the_prepass_changes_nothing() {
    for adapter in adapters() {
        let pool = pool(2).unwrap();
        for content in [
            ALL,
            Content { night: true, ..ALL },
            Content {
                levels: true,
                ..ALL
            },
            Content {
                skinned: true,
                night: true,
                ..ALL
            },
            Content {
                levels: true,
                skinned: true,
                night: true,
                shadows: true,
                ..ALL
            },
        ] {
            let mut two = [DepthPrepass::Off, DepthPrepass::On].map(|on| {
                let mut settings = prepass(on);
                settings.set(LodSettings {
                    fade: 1.0,
                    ..LodSettings::default()
                });
                Gallery::new(&adapter, settings, SIZE, content).unwrap()
            });
            let mut fading = 0;
            for t in 0..6 {
                let pictures = two.each_mut().map(|gallery| {
                    let view = Camera {
                        position: gallery.view.position + DVec3::Z * f64::from(t) * 6.0,
                        ..gallery.view
                    };
                    let mut commands = gallery.renderer.commands();
                    commands.update_camera(gallery.camera, view);
                    gallery.renderer.apply(commands).unwrap();
                    let report = gallery.frame(&pool).unwrap();
                    clean(&report);
                    fading += report.counters.lods.fading;
                    gallery.renderer.read_surface(gallery.surface).unwrap()
                });
                let count = differing(&pictures[0], &pictures[1]);
                assert_eq!(count, 0, "{content:?} in frame {t}");
            }
            assert_eq!(fading > 4, content.levels, "{fading}");
            if draws(&adapter) {
                let [off, on] = two.each_mut().map(|g| g.objects(&pool, SIZE, 9).unwrap());
                assert_eq!(off, on);
            }
        }
    }
}

/// The same frames with 1, 2 and 4 workers, whether the GPU is waited for or not, and after a lost
/// device: with three views, levels, skins and lamps.
#[test]
fn frames_with_extensions_repeat() {
    for adapter in adapters() {
        for shadows in [false, true] {
            let content = Content {
                night: true,
                levels: true,
                skinned: true,
                shadows,
                ..ALL
            };
            let run = |workers, wait: bool, lose: bool| {
                let pool = pool(workers).unwrap();
                let mut gallery = gallery(&adapter, content);
                more_views(&mut gallery);
                let mut frames = Vec::new();
                // The frames until everything is compiled are not the same number each time.
                gallery.picture(&pool, 4).unwrap();
                for t in 0..5 {
                    if lose && t % 3 == 1 {
                        gallery.lose_device(&adapter, &pool).unwrap();
                    }
                    let report = gallery.frame(&pool).unwrap();
                    clean(&report);
                    let c = report.counters;
                    assert_eq!(c.views, 3);
                    if wait {
                        gallery.renderer.wait_idle().unwrap();
                    }
                    let picture =
                        (wait || t == 4).then(|| gallery.renderer.read_surface(gallery.surface));
                    frames.push(((c.draws, c.lods, c.lights), picture.map(Result::unwrap)));
                }
                frames
            };
            let expected = run(1, true, false);
            let runs = [
                (2, true, true),
                (4, false, false),
                (2, true, false),
                (4, true, false),
            ];
            // Most of the time goes into pipelines, which each run compiles again.
            let runs = runs.into_iter().take(if shadows { 2 } else { 4 });
            for (workers, wait, lose) in runs {
                for (t, (a, b)) in expected.iter().zip(run(workers, wait, lose)).enumerate() {
                    assert_eq!(a.0, b.0, "{workers} {wait} {lose} {t}");
                    let (Some(a), Some(b)) = (&a.1, &b.1) else {
                        continue;
                    };
                    // On another device shadow maps have other places in the atlas, and texture
                    // coordinates are rounded differently there.
                    let most = u8::from(shadows && lose);
                    let same = a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= most);
                    assert!(same, "{workers} {wait} {lose} {t}");
                }
            }
        }
    }
}

/// Every view has the shapes, the type and the light of its own.
#[test]
fn every_view_gets_the_extensions() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        let [with, without] = [ALL, PLAIN].map(|content| {
            let mut gallery = gallery(adapter, content);
            more_views(&mut gallery);
            let picture = gallery.picture(&pool, 3).unwrap();
            (picture, gallery.objects(&pool, SIZE, 3).unwrap())
        });
        let (columns, rows) = (SIZE.0 as usize / 3, SIZE.1 as usize / 3);
        let part = |objects: &[u64], x: usize, id| {
            (0..rows * 2 / 5)
                .flat_map(|y| (x..x + columns * 3 / 10).map(move |x| y * columns + x))
                .filter(|at| objects[*at] == id)
                .count()
        };
        for x in [0, columns * 7 / 10] {
            for id in [object::FRAME, object::RING, object::SUZANNE] {
                assert!(part(&with.1, x, id) > 3, "{id} at {x}");
            }
            assert_eq!(part(&without.1, x, object::FRAME), 0);
        }
        assert!(differing(&with.0, &without.0) > 1_000);
    }
}

/// Until its pipelines are compiled, a material with a type is drawn as if it had none.
#[test]
fn a_new_type_does_not_wait_and_leaves_no_hole() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        let content = Content {
            toon: true,
            ..PLAIN
        };
        let (features, types) = features(content);
        let renderer = Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let mut new = Gallery::with(renderer, types, SIZE, content).unwrap();
        let early = new.picture(&pool, 2).unwrap();
        let mut plain = gallery(adapter, PLAIN);
        let expected = plain.picture(&pool, 2).unwrap();
        let step = 2;
        let objects = new.objects(&pool, SIZE, step).unwrap();
        let mut compared = 0;
        for (i, object) in (0u32..).zip(&objects) {
            let columns = SIZE.0 / step;
            let (x, y) = (i % columns * step + 1, i / columns * step + 1);
            let at = ((y * SIZE.0 + x) * 4) as usize;
            if [object::SUZANNE, object::PATTERN].contains(object) {
                assert_eq!(early[at..at + 4], expected[at..at + 4]);
                compared += 1;
            }
        }
        assert!(compared > 1_000, "{compared}");
        new.compile().unwrap();
        assert!(differing(&early, &new.picture(&pool, 1).unwrap()) > 1_000);
    }
}

/// The debug views show what extensions draw, or go on without it, but never fail.
#[test]
fn debug_views_work_with_extensions() {
    for adapter in adapters() {
        let content = Content {
            night: true,
            levels: true,
            ..ALL
        };
        let mut two = [1, 4].map(|workers| (gallery(&adapter, content), pool(workers).unwrap()));
        for mode in [
            DebugView::ObjectIds,
            DebugView::Normals,
            DebugView::Overdraw,
            DebugView::Wireframe,
            DebugView::LightsPerCluster,
            DebugView::LodLevels,
        ] {
            let [first, second] = two.each_mut().map(|(gallery, pool)| {
                let mut commands = gallery.renderer.commands();
                let view = Camera {
                    debug_view: mode,
                    ..gallery.view
                };
                commands.update_camera(gallery.camera, view);
                gallery.renderer.apply(commands).unwrap();
                gallery.picture(pool, 3).unwrap()
            });
            assert!(
                !draws(&adapter) || first.chunks(4).any(|p| p != &first[..4]),
                "{mode:?}"
            );
            assert!(first == second, "{mode:?}");
        }
    }
}

/// A recording of a scene with extensions runs again, and one of another scene does not pass for it.
#[test]
fn a_recording_replays_with_extensions() {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let content = Content {
        night: true,
        levels: true,
        ..ALL
    };
    let moved = |gallery: &mut Gallery, t: u32, radius: f32| {
        let mut commands = gallery.renderer.commands();
        let mut view = gallery.view;
        view.position.x += f64::from(t);
        commands.update_camera(gallery.camera, view);
        if t == 2 {
            commands.push(Patch {
                position: DVec3::new(0.0, 0.1, 3.0),
                normal: Vec3::Y,
                radius,
                radiance: LinearRgba::rgb(10.0, 0.0, 0.0),
            });
        }
        gallery.renderer.apply(commands).unwrap();
    };
    let settled = || {
        let mut gallery = gallery(&adapter, content);
        // The number of frames until all is compiled varies.
        for _ in 0..4 {
            clean(&gallery.frame(&pool(1).unwrap()).unwrap());
        }
        gallery.input = pragma_renderer::core::FrameInput::fixed(100_000, 1.0 / 60.0);
        gallery
    };
    let mut live = settled();
    live.renderer.start_recording();
    for t in 0..5 {
        moved(&mut live, t, 1.0);
        clean(&live.frame(&pool(2).unwrap()).unwrap());
    }
    let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
    let recording = FrameRecorder::read(&bytes).unwrap();
    for (workers, radius) in [(1, 1.0), (4, 1.0), (1, 1.5)] {
        let mut other = settled();
        let Gallery {
            renderer,
            view,
            camera,
            ..
        } = &mut other;
        let mut t = 0;
        let replayed = recording.replay(renderer, &pool(workers).unwrap(), |renderer, _| {
            let mut commands = renderer.commands();
            let mut view = *view;
            view.position.x += f64::from(t);
            commands.update_camera(*camera, view);
            if t == 2 {
                commands.push(Patch {
                    position: DVec3::new(0.0, 0.1, 3.0),
                    normal: Vec3::Y,
                    radius,
                    radiance: LinearRgba::rgb(10.0, 0.0, 0.0),
                });
            }
            t += 1;
            renderer.apply(commands)
        });
        assert_eq!(replayed.is_ok(), radius == 1.0, "{workers} {replayed:?}");
    }
}

/// A device that can do no more than the renderer asks for takes all extensions at once, but for the
/// lighting inputs: these need four textures and a sampler more, and stay neutral without them.
#[test]
fn the_smallest_device_takes_all_extensions() {
    for adapter in adapters() {
        let desc = RendererDescriptor::default();
        let budget = BindingBudget::default();
        let needs = DeviceRequirements::renderer(&adapter, &desc, budget).unwrap();
        let pool = pool(2).unwrap();
        let content = Content { night: true, ..ALL };
        for bounce in [false, true] {
            let mut least = DeviceRequirements::minimum().limits;
            // The streams of the teapot are larger than the least.
            least.max_buffer_size = 16 << 20;
            least.max_storage_buffer_binding_size = 16 << 20;
            if bounce {
                least.max_sampled_textures_per_shader_stage = 11;
                least.max_samplers_per_shader_stage = 2;
            }
            let device = DeviceRequirements::new(least, needs.features)
                .request(&adapter, &desc)
                .unwrap();
            let (features, types) = features(content);
            let renderer = Renderer::from_device(device, &desc, features, budget).unwrap();
            let mut small = Gallery::with(renderer, types, SIZE, content).unwrap();
            small.compile().unwrap();
            let report = small.frame(&pool).unwrap();
            assert!(report.quarantined.is_empty(), "{:?}", report.warnings);
            // Said in the frames in which an input is set and not read.
            let warnings = &report.warnings;
            assert_eq!(warnings.len(), usize::from(!bounce), "{warnings:?}");
            let picture = small.renderer.read_surface(small.surface).unwrap();
            let expected = Content { bounce, ..content };
            let expected = gallery(&adapter, expected).picture(&pool, 1).unwrap();
            let first = picture
                .chunks(4)
                .zip(expected.chunks(4))
                .position(|(a, b)| a != b);
            let count = differing(&picture, &expected);
            assert_eq!(count, 0, "{bounce}: the first is {first:?}");
        }
    }
}

#[test]
fn too_many_patches_are_reported_and_left_out() {
    for adapter in adapters() {
        let pool = pool(1).unwrap();
        let mut gallery = gallery(
            &adapter,
            Content {
                bounce: true,
                ..PLAIN
            },
        );
        let mut commands = gallery.renderer.commands();
        for _ in 0..MAX_PATCHES {
            commands.push(Patch {
                position: DVec3::Y,
                normal: Vec3::Y,
                radius: 1.0,
                radiance: LinearRgba::rgb(1.0, 1.0, 1.0),
            });
        }
        gallery.renderer.apply(commands).unwrap();
        let report = gallery.frame(&pool).unwrap();
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report.quarantined.is_empty());
    }
}

/// Fails where it is told to.
struct Broken(&'static str);

impl SceneGeometry for Broken {
    type Draws = Option<&'static str>;
    const NAME: &'static str = "broken";
    const DEPTH_NAME: &'static str = "broken depth";

    fn init(&mut self, _: &mut InitContext<'_>, _: &SceneLayouts) -> Result<(), RenderError> {
        fail(self.0 == "init")
    }

    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
        draws: &mut Self::Draws,
    ) -> Result<(), RenderError> {
        *draws = Some(self.0);
        fail(self.0 == "prepare")
    }

    fn draw(
        draws: &Self::Draws,
        _: &mut GeometryPass<'_>,
        _: &mut RenderPass<'_>,
    ) -> Result<(), RenderError> {
        fail(*draws == Some("draw"))
    }
}

fn fail(now: bool) -> Result<(), RenderError> {
    if now {
        Err(RenderError::invalid("test", "broken"))
    } else {
        Ok(())
    }
}

/// An extension that fails is left out, and the frame is the one without it.
#[test]
fn a_failing_extension_is_left_out() {
    for adapter in adapters() {
        let pool = pool(2).unwrap();
        let expected = gallery(&adapter, PLAIN).picture(&pool, 2).unwrap();
        for stage in ["init", "prepare", "draw", "type"] {
            let mut scene = Scene3d::new().with_lighting_inputs();
            let toon = if stage == "type" {
                // Its shader is not in the package.
                let broken = MaterialType::new(&toon_material::SHADERS, "toon::missing");
                let id = scene.add_material_type(broken);
                Some(toon_material::ToonTypes {
                    solid: id,
                    sheet: id,
                    cloth: id,
                })
            } else {
                None
            };
            let mut features: Vec<Box<dyn RenderFeature>> = vec![Box::new(scene)];
            if stage != "type" {
                features.push(Box::new(GeometryFeature::new(Broken(stage))));
            }
            features.push(Box::new(BounceLight::default()));
            let renderer =
                Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
            let content = Content {
                toon: toon.is_some(),
                ..PLAIN
            };
            let mut broken =
                Gallery::with(renderer, gallery::Types { toon, soft: None }, SIZE, content)
                    .unwrap();
            let (mut warnings, mut left_out) = (Vec::new(), false);
            for _ in 0..4 {
                // The frame in which recording fails is lost.
                match broken.renderer.render(&pool, &broken.input) {
                    Ok(report) => {
                        left_out |= report.quarantined == ["broken"];
                        warnings.extend(report.warnings);
                    }
                    Err(error) => assert_eq!(stage, "draw", "{error}"),
                }
                broken.input = broken.input.next(1.0 / 60.0);
            }
            assert_eq!(left_out, stage != "type", "{stage}");
            if stage == "type" {
                assert!(!warnings.is_empty());
                let skipped = |w: &RenderWarning| matches!(w, RenderWarning::ContentSkipped { .. });
                assert!(warnings.iter().all(skipped), "{warnings:?}");
                continue;
            }
            let picture = broken.renderer.read_surface(broken.surface).unwrap();
            assert!(picture == expected, "{stage}");
        }
    }
}

/// Gives every view inputs of one value each.
struct Constant(Vec<(LightingInput, LinearRgba)>);

impl RenderFeature for Constant {
    fn name(&self) -> &'static str {
        "constant"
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
    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        const NAMES: [&str; 2] = ["constant 0", "constant 1"];
        if stage != BuildStage::Lighting {
            return Ok(());
        }
        let (width, height) = view.extent();
        for ((input, value), name) in self.0.iter().zip(NAMES) {
            let desc = TextureDesc::new(width, height, rhi::TextureFormat::Rgba16Float);
            let texture = graph.create_texture(name, desc);
            let mut pass = graph.raster_pass(name);
            let texture = pass.write_color(texture, ColorLoad::Clear(*value));
            pass.record(|_, _| Ok(()));
            input.set(graph, texture)?;
        }
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// Each input does what its documentation says, and its neutral value nothing.
#[test]
fn each_lighting_input_does_what_it_says() {
    use LightingInput::{AmbientOcclusion, IndirectDiffuse, Reflections, SunShadow};
    let black = LinearRgba::rgb(0.0, 0.0, 0.0);
    let clear = LinearRgba::new(9_000.0, 9_000.0, 9_000.0, 0.0);
    let white = LinearRgba::rgb(1.0, 1.0, 1.0);
    // More than the brightest part of the built-in sky, 12,000 nits.
    let bright = LinearRgba::rgb(20_000.0, 20_000.0, 20_000.0);
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        let plain = gallery(adapter, PLAIN).picture(&pool, 2).unwrap();
        let with = |inputs: &[(LightingInput, LinearRgba)]| {
            let features: Vec<Box<dyn RenderFeature>> = vec![
                Box::new(Scene3d::new().with_lighting_inputs()),
                Box::new(Constant(inputs.to_vec())),
            ];
            let renderer =
                Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
            let mut gallery =
                Gallery::with(renderer, gallery::Types::default(), SIZE, PLAIN).unwrap();
            gallery.compile().unwrap();
            let picture = gallery.picture(&pool, 2).unwrap();
            clean(&gallery.frame(&pool).unwrap());
            picture
        };
        // How many channels are darker and brighter by more than the last step of rounding.
        let against = |picture: &[u8], other: &[u8]| {
            let count = |f: fn(&(&u8, &u8)) -> bool| picture.iter().zip(other).filter(f).count();
            (
                count(|(a, b)| a.saturating_add(1) < **b),
                count(|(a, b)| b.saturating_add(1) < **a),
            )
        };
        for (input, value) in [
            (IndirectDiffuse, clear),
            (Reflections, clear),
            (AmbientOcclusion, white),
            (SunShadow, white),
        ] {
            let found = against(&with(&[(input, value)]), &plain);
            assert_eq!(found, (0, 0), "{input:?} is not neutral");
        }
        let darker = |picture: &[u8], what: &str| {
            let (dark, bright) = against(picture, &plain);
            assert!(dark > 5_000 && bright == 0, "{what}: {dark}, {bright}");
        };
        let brighter = |picture: &[u8], what: &str| {
            let (dark, bright) = against(picture, &plain);
            assert!(bright > 5_000 && dark == 0, "{what}: {dark}, {bright}");
        };
        let occluded = with(&[(AmbientOcclusion, black)]);
        darker(&occluded, "occlusion");
        darker(&with(&[(SunShadow, black)]), "shadow");
        brighter(&with(&[(IndirectDiffuse, bright)]), "diffuse");
        brighter(&with(&[(Reflections, bright)]), "reflections");
        // Both kinds of ambient light replaced by none is what full occlusion leaves.
        let none = with(&[(IndirectDiffuse, black), (Reflections, black)]);
        assert_eq!(against(&none, &occluded), (0, 0));
    }
}

fn half(bits: [u8; 2]) -> f32 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let mantissa = f32::from((bits & 1023) as u16) / 1024.0;
    match bits >> 10 & 31 {
        0 => mantissa / 16384.0,
        exponent => (1.0 + mantissa) * 2f32.powi(exponent as i32 - 15),
    }
}

/// The light that extensions give is in scene units as all other: a view has the same nits, whatever its
/// camera is set to (DECISIONS.md #111).
#[test]
fn light_of_extensions_goes_with_the_exposure() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        let nits = |ev| -> Vec<f32> {
            let mut gallery = gallery(adapter, ALL);
            let mut commands = gallery.renderer.commands();
            let exposure = Exposure::Ev100(ev);
            commands.update_camera(
                gallery.camera,
                Camera {
                    exposure,
                    ..gallery.view
                },
            );
            gallery.renderer.apply(commands).unwrap();
            for _ in 0..3 {
                clean(&gallery.frame(&pool).unwrap());
            }
            let image = gallery.capture(&pool, ViewIndex(0)).unwrap();
            image.as_chunks::<2>().0.iter().map(|b| half(*b)).collect()
        };
        let (bright, dark) = (nits(15.0), nits(9.0));
        assert_eq!(bright.len(), dark.len());
        for (i, (a, b)) in bright.iter().zip(&dark).enumerate() {
            let near = (a - b).abs() <= 0.004 * a.max(*b) + 0.01;
            assert!(near, "texel {}: {a} and {b}", i / 4);
        }
    }
}

/// Dense fog hides what extensions draw as it hides the rest: nothing else is left.
#[test]
fn extensions_are_in_the_fog() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let pool = pool(2).unwrap();
        for night in [false, true] {
            let mut gallery = gallery(adapter, Content { night, ..ALL });
            more_views(&mut gallery);
            let mut commands = gallery.renderer.commands();
            let nits = LinearRgba::rgb(9_000.0, 5_000.0, 2_000.0);
            commands.set_environment(Environment {
                fog: Some(Fog {
                    falloff: 0.0,
                    color: FogColor::Nits(nits),
                    ..Fog::from_visibility(0.05)
                }),
                ..Environment::default()
            });
            gallery.renderer.apply(commands).unwrap();
            let picture = gallery.picture(&pool, 3).unwrap();
            assert_eq!(
                differing(&picture, &picture[..4].repeat(picture.len() / 4)),
                0
            );
        }
    }
}

/// Types with and without variants for `Low`, geometry that cannot draw into several samples, and lighting
/// inputs, in every quality mode and at half the resolution: all is there and is picked, and the picture is
/// like that of the default mode.
#[test]
fn extensions_work_in_every_quality_mode() {
    for adapter in adapters() {
        let (workers, size) = (pool(2).unwrap(), (240, 136));
        let executor = Executor::new(&workers, AsyncConfig::default()).unwrap();
        let content = Content { soft: true, ..ALL };
        let (features, types) = features_of(Scene3d::new().with_executor(&executor), content);
        let desc = RendererDescriptor::default();
        let renderer = Renderer::new(&adapter, &desc, features).unwrap();
        let mut gallery = Gallery::with(renderer, types, size, content).unwrap();
        gallery.compile().unwrap();
        gallery.view.object_ids = true;
        let mut look = |tier, samples, resolution| {
            let mut view = gallery.view;
            view.tier = Some(tier);
            view.anti_aliasing = Some(samples);
            view.resolution = Some(resolution);
            let mut commands = gallery.renderer.commands();
            commands.update_camera(gallery.camera, view);
            gallery.renderer.apply(commands).unwrap();
            let wanted = QualityMode::new(tier, samples);
            let full = resolution == RenderResolution::Native;
            let start = std::time::Instant::now();
            loop {
                clean(&gallery.frame(&workers).unwrap());
                let states = gallery.renderer.frame_data::<QualityStates>().unwrap();
                let drawn = states.drawn(gallery.camera).unwrap();
                // The variants with lighting inputs come a little later.
                let settled = states.modes().iter().all(|state| state.waiting == 0);
                if drawn.mode == wanted && settled && (drawn.scene_size == size) == full {
                    break;
                }
                assert!(start.elapsed().as_secs() < 60, "{states:?}");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let picture = gallery.picture(&workers, 2).unwrap();
            (picture, gallery.objects(&workers, size, 5).unwrap())
        };
        let (native, half) = (RenderResolution::Native, RenderResolution::Scale(0.5));
        let (first, objects) = look(PbrTier::Medium, AntiAliasing::Off, native);
        for resolution in [native, half] {
            for tier in [PbrTier::Medium, PbrTier::Low] {
                for samples in [AntiAliasing::Off, AntiAliasing::Msaa4] {
                    let (picture, seen) = look(tier, samples, resolution);
                    if !draws(&adapter) {
                        continue;
                    }
                    let what = format!("{tier:?} {samples:?} {resolution:?}");
                    let sum: u64 = picture
                        .iter()
                        .zip(&first)
                        .map(|(a, b)| u64::from(a.abs_diff(*b)))
                        .sum();
                    let mean = sum as f64 / first.len() as f64;
                    // Half of so few pixels loses more than any mode does.
                    let most = if resolution == native { 5.0 } else { 12.0 };
                    assert!(mean < most, "{what}: {mean}");
                    // Picks differ at edges only.
                    let other = seen.iter().zip(&objects).filter(|(a, b)| a != b).count();
                    assert!(
                        other * 20 < objects.len(),
                        "{what}: {other} of {}",
                        objects.len()
                    );
                    for id in objects
                        .iter()
                        .filter(|id| objects.iter().filter(|o| o == id).count() > 8)
                    {
                        assert!(seen.contains(id), "{what}: {id}");
                    }
                    println!("{what}: mean {mean:.2}, {other} of {} picks", objects.len());
                }
            }
        }
    }
}
