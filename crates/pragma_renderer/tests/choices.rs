//! No choice disappears without a word (DECISIONS.md #257): what cannot be is in the report. On the null backend.
#![cfg(all(feature = "2d", feature = "3d", feature = "post"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic
)]

use pragma_renderer::core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, QualityLevel, RenderError, RenderFeature, RenderResolution, RenderSettings,
    RenderTarget, RenderTextureDesc, RenderWarning, Renderer, RendererDescriptor, SceneCommands,
    SettingNeeds, SurfaceDesc, SurfaceId,
};
use pragma_renderer::d2::{
    Camera2d, Glyph, GlyphAtlas, Layer, LayerDesc, LayerSpace, Light2d, Occluder2d, PixelPerfect,
    PointLight2d, Polygon2d, Scene2d, Scene2dCommands, Shadow2d, Sprite, SpriteBlend,
    SpriteTransform, TexelRect, Text, UiCommands, UiFrame, UiRenderer, UiTexture, UiVertex,
};
use pragma_renderer::d3::{
    Camera, DirectionalLight, Environment, Light, MeshInstance, Scene3d, Scene3dCommands, Sky,
    Surroundings,
};
use pragma_renderer::post::{BloomSettings, Develop};
use pragma_renderer::pragma_math::{DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{Instance, InstanceDescriptor};

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
}

fn renderer(features: Vec<Box<dyn RenderFeature>>) -> Result<Renderer, RenderError> {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    Renderer::new(&adapter, &RendererDescriptor::default(), features)
}

impl Stage {
    fn new(features: Vec<Box<dyn RenderFeature>>) -> Self {
        let mut renderer = renderer(features).unwrap();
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

    fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    fn apply<T>(&mut self, f: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let made = f(&mut commands);
        self.renderer.apply(commands).unwrap();
        made
    }

    fn frame(&mut self) -> FrameReport {
        self.input = self.input.next(1.0 / 60.0);
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        assert!(report.quarantined.is_empty(), "{:?}", report.warnings);
        report
    }

    /// What is left out of this kind in the next frame, and why.
    fn skipped(&mut self, of: &str) -> Option<(u32, RenderError)> {
        let warnings = self.frame().warnings;
        warnings.into_iter().find_map(|warning| match warning {
            RenderWarning::ContentSkipped { kind, count, error } if kind == of => {
                Some((count, error))
            }
            _ => None,
        })
    }
}

fn at(place: DVec3) -> LargeTransform {
    LargeTransform::from_translation(place)
}

/// Two features of a name would each take the commands of the other: the second one is refused, by its name.
#[test]
fn two_features_of_a_name_are_refused() {
    let two: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new()), Box::new(Scene3d::new())];
    let error = renderer(two).unwrap_err();
    let RenderError::Feature { feature, .. } = &error else {
        panic!("{error}");
    };
    assert_eq!(*feature, Scene3d::new().name());
    assert!(error.to_string().contains("name"), "{error}");
}

/// Settings of a feature that the renderer has not, or of no feature at all, are named once.
#[test]
fn settings_that_nobody_reads_are_named() {
    #[derive(Clone, PartialEq)]
    struct Mine;
    let unread = |report: &FrameReport| {
        report.warnings.iter().find_map(|warning| match warning {
            RenderWarning::SettingsUnread { settings } => Some(settings.clone()),
            _ => None,
        })
    };
    let mut stage = Stage::new(vec![Box::new(Scene3d::new())]);
    let mut settings = stage.renderer.quality_settings(QualityLevel::Ultra);
    stage.renderer.apply_settings(settings.clone()).unwrap();
    for _ in 0..3 {
        assert_eq!(unread(&stage.frame()), None);
    }
    settings.set(BloomSettings::default());
    settings.set(Mine);
    stage.renderer.apply_settings(settings.clone()).unwrap();
    let names = unread(&stage.frame()).unwrap();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].ends_with("Mine") || names[1].ends_with("Mine"));
    assert!(names.iter().any(|name| name.ends_with("BloomSettings")));
    assert_eq!(unread(&stage.frame()), None);
    // The same ones again are nothing new.
    stage.renderer.apply_settings(settings).unwrap();
    assert_eq!(unread(&stage.frame()), None);

    let mut stage = Stage::new(vec![Box::new(Scene3d::new()), Box::new(Develop::new())]);
    let mut settings = RenderSettings::default();
    settings.set(BloomSettings::default());
    stage.renderer.apply_settings(settings).unwrap();
    assert_eq!(unread(&stage.frame()), None);
}

/// A camera, and a layer of UI, whose target was removed.
#[test]
fn targets_that_are_gone_are_told() {
    let mut stage = Stage::new(vec![
        Box::new(Scene3d::new()),
        Box::new(Scene2d::new().unwrap()),
        Box::new(UiRenderer::new()),
    ]);
    let other = stage
        .renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 8,
            height: 8,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let texture = stage.apply(|c| {
        let texture = c.add_render_texture(RenderTextureDesc::new(8, 8));
        let _ = c.spawn_camera(Camera::new(RenderTarget::Texture(texture)));
        let _ = c.spawn_camera_2d(Camera2d::new(RenderTarget::Texture(texture)));
        c.set_ui(quad(RenderTarget::Surface(other)));
        texture
    });
    assert_eq!(stage.frame().warnings, []);
    stage.apply(|c| c.remove_texture(texture));
    stage.renderer.remove_offscreen_surface(other).unwrap();
    let mut kinds: Vec<_> = stage
        .frame()
        .warnings
        .into_iter()
        .map(|warning| match warning {
            RenderWarning::ContentSkipped { kind, count: 1, .. } => kind,
            other => panic!("{other:?}"),
        })
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["2D cameras", "UI layers", "camera"]);
}

fn quad(target: RenderTarget) -> UiFrame {
    let corners = [(0.0, 0.0), (9.0, 0.0), (9.0, 9.0), (0.0, 9.0)]
        .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, [255; 4]));
    let mut frame = UiFrame::new(target);
    frame
        .push_mesh(UiTexture::White, None, &corners, &[0, 1, 2, 0, 2, 3])
        .unwrap();
    frame
}

/// UI is drawn on surfaces. A frame of it for a texture is refused, and does not take the place of another one.
#[test]
fn ui_on_a_texture_is_told() {
    let mut stage = Stage::new(vec![Box::new(UiRenderer::new())]);
    stage.apply(|c| {
        for _ in 0..2 {
            let texture = c.add_render_texture(RenderTextureDesc::new(8, 8));
            c.set_ui(quad(RenderTarget::Texture(texture)));
        }
    });
    let warnings = stage.frame().warnings;
    let told = |warning: &RenderWarning| {
        matches!(
            warning,
            RenderWarning::ContentSkipped {
                kind: "UI layers",
                count: 1,
                ..
            }
        )
    };
    assert!(
        warnings.len() == 2 && warnings.iter().all(told),
        "{warnings:?}"
    );
    assert_eq!(stage.skipped("UI layers"), None);
}

/// A resolution out of its limits is the nearest one within them, and the report says so once.
#[test]
fn a_resolution_out_of_range_is_told() {
    let mut stage = Stage::new(vec![Box::new(Scene3d::new())]);
    let camera = Camera {
        resolution: Some(RenderResolution::Scale(0.3)),
        ..Camera::new(stage.target())
    };
    let id = stage.apply(|c| c.spawn_camera(camera));
    let told = |stage: &mut Stage| {
        let warnings = stage.frame().warnings;
        let told = warnings.iter().find_map(|warning| match warning {
            RenderWarning::SettingIgnored { setting, needs, .. } => Some((*setting, *needs)),
            _ => None,
        });
        assert_eq!(warnings.len(), usize::from(told.is_some()), "{warnings:?}");
        told
    };
    let expected = Some(("Camera::resolution", SettingNeeds::Range));
    assert_eq!(told(&mut stage), expected);
    assert_eq!(told(&mut stage), None);
    let half = Camera {
        resolution: Some(RenderResolution::Scale(0.5)),
        ..camera
    };
    stage.apply(|c| c.update_camera(id, half));
    assert_eq!(told(&mut stage), None);
    stage.apply(|c| c.update_camera(id, camera));
    assert_eq!(told(&mut stage), expected);
}

/// The atlas has room for the sun of four cameras: that the fifth has no shadow is said, once.
#[test]
fn shadows_that_find_no_room_are_told() {
    let mut stage = Stage::new(vec![Box::new(Scene3d::new())]);
    let target = stage.target();
    let camera = |c: &mut SceneCommands| {
        let _ = c.spawn_camera(Camera::new(target));
    };
    stage.apply(|c| {
        for _ in 0..4 {
            camera(c);
        }
        let _ = c.spawn_light(Light::Directional(DirectionalLight {
            shadows: true,
            ..DirectionalLight::default()
        }));
        let cube = c.add_mesh(MeshData::cuboid(Vec3::ONE).unwrap());
        let material = c.add_material(MaterialDesc::default());
        let _ = c.spawn_mesh(MeshInstance::new(cube, material, at(DVec3::NEG_Z * 5.0)));
    });
    for _ in 0..3 {
        assert_eq!(stage.skipped("shadow"), None);
    }
    stage.apply(camera);
    let told: Vec<_> = (0..5).filter_map(|_| stage.skipped("shadow")).collect();
    let [(4, RenderError::LimitExceeded { .. })] = told[..] else {
        panic!("{told:?}");
    };
}

/// What is not finite is left out of 2D by name.
#[test]
fn broken_numbers_in_2d_are_told() {
    let mut stage = Stage::new(vec![Box::new(Scene2d::new().unwrap())]);
    let target = stage.target();
    let occluder = stage.apply(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
            shadows: Some(Shadow2d::default()),
            ..PointLight2d::default()
        }));
        let shape = Polygon2d::rectangle(Vec2::ONE).unwrap();
        c.spawn_occluder_2d(Occluder2d::new(shape))
    });
    assert_eq!(stage.frame().warnings, []);
    let nowhere = SpriteTransform::at(f64::NAN, 0.0);
    stage.apply(|c| c.set_occluder_2d_transform(occluder, nowhere));
    assert!(matches!(
        stage.skipped("2D occluders"),
        Some((1, RenderError::Invalid { .. }))
    ));
    stage.apply(|c| {
        let atlas =
            c.add_texture(ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![255; 4]).unwrap());
        let rect = TexelRect::new(0, 0, 1, 1);
        let glyph = Glyph::new(Vec2::splat(f32::NAN), Vec2::ONE, rect);
        let _ = c.spawn_sprite(Text::new(atlas, GlyphAtlas::Coverage, [glyph]));
    });
    assert!(matches!(
        stage.skipped("sprites"),
        Some((1, RenderError::Invalid { .. }))
    ));
}

/// The picture of a pixel-perfect camera in an overlay has nothing behind its first sprites that they could multiply.
#[test]
fn sprites_that_multiply_nothing_are_told() {
    let mut stage = Stage::new(vec![Box::new(Scene2d::new().unwrap())]);
    let target = stage.target();
    let mut camera = Camera2d::new(target);
    let id = stage.apply(|c| {
        c.set_layer(
            Layer(1),
            LayerDesc {
                space: LayerSpace::Overlay,
                ..LayerDesc::default()
            },
        );
        let _ = c.spawn_sprite(Sprite {
            blend: SpriteBlend::Multiply,
            layer: Layer(1),
            ..Sprite::new(None, Vec2::ONE)
        });
        c.spawn_camera_2d(camera)
    });
    assert_eq!(stage.frame().warnings, []);
    camera.pixel_perfect = Some(PixelPerfect::new(32, 32));
    stage.apply(|c| c.update_camera_2d(id, camera));
    assert!(matches!(
        stage.skipped("sprites that multiply"),
        Some((1, RenderError::Invalid { .. }))
    ));
    // Over another sprite of the overlay it does what it says.
    stage.apply(|c| {
        c.spawn_sprite(Sprite {
            layer: Layer(1),
            transform: SpriteTransform::at(0.0, 0.0).with_z(-1.0),
            ..Sprite::new(None, Vec2::ONE)
        })
    });
    assert_eq!(stage.skipped("sprites that multiply"), None);
}

/// A sun, a sky or a ground that is not a number leaves the light as it was, and the surroundings come to rest.
#[test]
fn a_broken_sky_leaves_the_last_one() {
    let mut stage = Stage::new(vec![Box::new(Scene3d::new())]);
    // Nothing is ever broken here.
    let mut twin = Stage::new(vec![Box::new(Scene3d::new())]);
    let sun = DirectionalLight::default();
    let good = Environment {
        surroundings: Surroundings::Sky,
        ground: Some(LinearRgba::rgb(0.1, 0.1, 0.1)),
        ..Environment::default()
    };
    let [light, _] = [&mut stage, &mut twin].map(|stage| {
        let camera = Camera::new(stage.target());
        stage.apply(|c| {
            let _ = c.spawn_camera(camera);
            c.set_environment(good);
            c.spawn_light(Light::Directional(sun))
        })
    });
    let rest = |stage: &mut Stage| {
        for _ in 0..60 {
            stage.frame();
        }
        let report = stage.frame();
        assert_eq!(report.counters.work.waiting, 0);
        report.capture_hash
    };
    assert_eq!(rest(&mut stage), rest(&mut twin));
    let broken = [f32::NAN, f32::INFINITY].map(|value| LinearRgba::rgb(value, 0.0, 0.0));
    for color in broken {
        for environment in [
            Environment {
                sky: Sky {
                    zenith: color,
                    ..good.sky
                },
                ..good
            },
            Environment {
                ground: Some(color),
                ..good
            },
        ] {
            stage.apply(|c| c.set_environment(environment));
            assert_eq!(stage.skipped("environment").unwrap().0, 1);
            twin.frame();
            assert_eq!(rest(&mut stage), rest(&mut twin));
        }
        let broken = [
            DirectionalLight { color, ..sun },
            DirectionalLight {
                direction: Vec3::splat(color.r),
                ..sun
            },
            DirectionalLight {
                illuminance: color.r,
                ..sun
            },
        ];
        for broken in broken {
            stage.apply(|c| c.update_light(light, Light::Directional(broken)));
            assert_eq!(stage.skipped("light").unwrap().0, 1);
            twin.frame();
            assert_eq!(rest(&mut stage), rest(&mut twin));
        }
    }
}
