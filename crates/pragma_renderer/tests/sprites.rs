//! Sprites, 2D cameras and what they are with 3D, on every adapter there is: exact colors where a GPU
//! draws, counters and capture hashes everywhere.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, RenderFeature, RenderLayers, RenderTarget, RenderTextureDesc, RenderWarning,
    Renderer, RendererDescriptor, SceneCommands, SpatialFrame, SurfaceDesc, SurfaceId, Tonemapping,
    ViewDesc, ViewIndex,
};
use pragma_renderer::d2::{
    Camera2d, CameraSize, Layer, LayerDesc, LayerSpace, PixelFit, PixelPerfect, Scene2d,
    Scene2dCommands, Sprite, SpriteBlend, SpriteFilter, SpriteTransform, TexelRect, TextureAlpha,
    UiRenderer,
};
use pragma_renderer::d3::{
    Background, Camera, DebugCommands, DebugLines, Exposure, MeshInstance, Outline,
    OutlineCommands, Scene3d, Scene3dCommands, SelectionOutline,
};
use pragma_renderer::pragma_math::{DQuat, DVec2, DVec3, Mat4, Quat, Rect, Vec2};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter, Backend, Instance, InstanceDescriptor};

const SIDE: u32 = 64;

fn adapters() -> Vec<Adapter> {
    let mut all = Instance::new(&InstanceDescriptor::null()).adapters();
    all.extend(gpu::gpu_adapters());
    all
}

/// Whether pictures say anything: the null backend draws nothing.
fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    pool: ThreadPool,
    input: FrameInput,
    draws: bool,
}

impl Stage {
    fn with(adapter: &Adapter, workers: usize, features: Vec<Box<dyn RenderFeature>>) -> Self {
        let mut renderer =
            Renderer::new(adapter, &RendererDescriptor::default(), features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIDE,
                height: SIDE,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            draws: draws(adapter),
        }
    }

    /// Without anything of 3D.
    fn flat(adapter: &Adapter) -> Self {
        Self::with(adapter, 2, vec![Box::new(Scene2d::new().unwrap())])
    }

    fn solid(adapter: &Adapter) -> Self {
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene3d::new()),
            Box::new(Scene2d::new().unwrap()),
            Box::new(SelectionOutline::new()),
            Box::new(UiRenderer::new()),
        ];
        Self::with(adapter, 2, features)
    }

    fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    /// A pixel for each unit, the origin in the middle.
    fn camera(&self) -> Camera2d {
        Camera2d {
            size: CameraSize::PixelsPerUnit(1.0),
            ..Camera2d::new(self.target())
        }
    }

    fn apply<R>(&mut self, change: impl FnOnce(&mut SceneCommands) -> R) -> R {
        let mut commands = self.renderer.commands();
        let result = change(&mut commands);
        self.renderer.apply(commands).unwrap();
        result
    }

    fn any_frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        report
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.any_frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.quarantined.is_empty());
        report
    }

    /// The displayed bytes; `None` where nothing is drawn.
    fn picture(&mut self) -> Option<Picture> {
        let bytes = self.renderer.read_surface(self.surface).unwrap();
        self.draws.then_some(Picture(bytes))
    }

    /// The objects under these pixels.
    fn picks(&mut self, pixels: &[(u32, u32)]) -> Vec<u64> {
        let target = self.target();
        let wanted: Vec<_> = pixels
            .iter()
            .map(|&(x, y)| self.renderer.pick(target, x, y))
            .collect();
        let mut answers = vec![None; wanted.len()];
        for _ in 0..8 {
            for answer in self.frame().picks {
                let at = wanted.iter().position(|w| *w == answer.request).unwrap();
                assert!(answers[at].is_none(), "one answer for each");
                answers[at] = Some(answer.object.map_or(0, std::num::NonZeroU64::get));
            }
        }
        answers.into_iter().map(Option::unwrap).collect()
    }
}

struct Picture(Vec<u8>);

impl Picture {
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let at = ((y * SIDE + x) * 4) as usize;
        [self.0[at], self.0[at + 1], self.0[at + 2]]
    }
}

/// The byte for a linear value.
fn shown(linear: f32) -> u8 {
    let v = linear.clamp(0.0, 1.0);
    let encoded = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

#[track_caller]
fn near(seen: [u8; 3], linear: [f32; 3]) {
    let right = linear.map(shown);
    let close = seen.iter().zip(right).all(|(a, b)| a.abs_diff(b) <= 1);
    assert!(close, "{seen:?} instead of {right:?}");
}

fn block(size: f32, x: f64, y: f64, color: LinearRgba) -> Sprite {
    Sprite {
        color,
        transform: SpriteTransform::at(x, y),
        ..Sprite::new(None, Vec2::splat(size))
    }
}

const RED: LinearRgba = LinearRgba::rgb(1.0, 0.0, 0.0);
const GREEN: LinearRgba = LinearRgba::rgb(0.0, 1.0, 0.0);

/// The four formulas of DECISIONS.md #147, in the scene and over it.
#[test]
fn blend_modes_are_what_they_say() {
    for adapter in adapters() {
        for over in [false, true] {
            let mut stage = Stage::flat(&adapter);
            let camera = stage.camera();
            let layer = Layer(3);
            let below = [0.5, 0.25, 0.1];
            let color = LinearRgba::new(0.2, 0.6, 0.9, 0.5);
            stage.apply(|c| {
                if over {
                    c.set_layer(
                        layer,
                        LayerDesc {
                            space: LayerSpace::Overlay,
                            ..LayerDesc::default()
                        },
                    );
                }
                let [r, g, b] = below;
                let _ = c.spawn_camera_2d(Camera2d {
                    background: Some(LinearRgba::rgb(r, g, b)),
                    ..camera
                });
                for (i, blend) in [
                    SpriteBlend::Alpha,
                    SpriteBlend::Additive,
                    SpriteBlend::Multiply,
                    SpriteBlend::Opaque,
                ]
                .into_iter()
                .enumerate()
                {
                    let _ = c.spawn_sprite(Sprite {
                        blend,
                        layer,
                        ..block(8.0, i as f64 * 16.0 - 24.0, 0.0, color)
                    });
                }
            });
            assert_eq!(stage.frame().counters.sprites, 4);
            let Some(picture) = stage.picture() else {
                continue;
            };
            let each = |f: fn(f32, f32) -> f32| {
                [(0.2, below[0]), (0.6, below[1]), (0.9, below[2])].map(|(c, d)| f(c, d))
            };
            near(picture.at(8, 32), each(|c, d| c * 0.5 + d * 0.5));
            near(picture.at(24, 32), each(|c, d| c * 0.5 + d));
            near(picture.at(40, 32), each(|c, d| d * (c * 0.5 + 0.5)));
            near(picture.at(56, 32), each(|c, _| c));
            near(picture.at(16, 32), below);
        }
    }
}

/// Straight and premultiplied textures with the same content give the same, for each filter, and a pick
/// hits only what is at least half there.
#[test]
fn textures_come_straight_or_premultiplied() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        // 0.2 and 0.6 of what is there, as linear texels.
        let texel = |alpha: u8, straight: bool| {
            let part = if straight { 255 } else { u32::from(alpha) };
            [51, 102, 204].map(|c: u32| ((c * part + 127) / 255) as u8)
        };
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(Camera2d {
                object_ids: true,
                ..camera
            });
            for (i, alpha) in [51u8, 153].into_iter().enumerate() {
                for (j, kind) in [TextureAlpha::Straight, TextureAlpha::Premultiplied]
                    .into_iter()
                    .enumerate()
                {
                    let [r, g, b] = texel(alpha, kind == TextureAlpha::Straight);
                    let texels = [r, g, b, alpha].repeat(16);
                    let image = ImageData::new(ImageFormat::Rgba8Unorm, 4, 4, texels).unwrap();
                    let texture = c.add_texture(image);
                    for (k, filter) in [SpriteFilter::Linear, SpriteFilter::Nearest]
                        .into_iter()
                        .enumerate()
                    {
                        let at = SpriteTransform::at(
                            i as f64 * 32.0 + k as f64 * 16.0 - 24.0,
                            j as f64 * 32.0 - 16.0,
                        );
                        let _ = c.spawn_sprite(Sprite {
                            alpha: kind,
                            filter,
                            object: 1 + i as u64,
                            transform: at,
                            ..Sprite::new(Some(texture), Vec2::splat(12.0))
                        });
                    }
                }
            }
        });
        stage.frame();
        let picks = stage.picks(&[(8, 16), (24, 48), (40, 16), (56, 48)]);
        let Some(picture) = stage.picture() else {
            continue;
        };
        assert_eq!(picks, [0, 0, 2, 2]);
        for (x, alpha) in [(8, 0.2), (24, 0.2), (40, 0.6), (56, 0.6)] {
            for y in [16, 48] {
                near(picture.at(x, y), [0.2 * alpha, 0.4 * alpha, 0.8 * alpha]);
            }
        }
    }
}

/// The same picture at the origin and 10¹² units away from it, in a frame as far away as that again.
#[test]
fn far_away_is_like_near() {
    for adapter in adapters() {
        let picture = |far: DVec2, base: DVec3| {
            let mut stage = Stage::flat(&adapter);
            let camera = stage.camera();
            stage.apply(|c| {
                let frame = (base != DVec3::ZERO)
                    .then(|| c.add_spatial_frame(SpatialFrame::new(base, DQuat::IDENTITY)));
                let _ = c.spawn_camera_2d(Camera2d {
                    position: far + DVec2::new(0.25, 0.5),
                    size: CameraSize::PixelsPerUnit(4.0),
                    frame,
                    ..camera
                });
                for i in 0..12 {
                    let i = f64::from(i);
                    let color = LinearRgba::rgb(0.1 * i as f32, 0.5, 1.0 - 0.08 * i as f32);
                    let mut sprite = block(1.5, i * 1.25 - 7.0, i * 0.75 - 4.0, color);
                    sprite.transform.position += far;
                    sprite.transform.rotation = 0.2 * i as f32;
                    sprite.frame = frame;
                    let _ = c.spawn_sprite(sprite);
                }
            });
            assert_eq!(stage.frame().counters.sprites, 12);
            stage.picture()
        };
        let near = picture(DVec2::ZERO, DVec3::ZERO);
        // A step of an `f64` there is 1/8192 of a unit, and the numbers above have no part of it.
        let away = DVec2::new(1024.0 * 976_562_500.0, -1024.0 * 976_562_500.0);
        for base in [DVec3::ZERO, DVec3::new(3.0e12, 7.0e11, 0.0)] {
            let far = picture(away, base);
            assert_eq!(near.as_ref().map(|p| &p.0), far.as_ref().map(|p| &p.0));
        }
    }
}

/// Every pixel of a pixel-perfect picture is a square of whole pixels, wherever the camera and the
/// sprites stand; bars and cuts are where they should be.
#[test]
fn pixel_perfect_pictures_have_whole_pixels() {
    for adapter in adapters() {
        for (fit, over) in [
            (PixelFit::Letterbox, false),
            (PixelFit::Cut, false),
            (PixelFit::Letterbox, true),
        ] {
            let mut stage = Stage::flat(&adapter);
            let mut camera = Camera2d {
                size: CameraSize::PixelsPerUnit(4.0),
                pixel_perfect: Some(PixelPerfect {
                    fit,
                    ..PixelPerfect::new(20, 12)
                }),
                ..stage.camera()
            };
            if over {
                camera.background = None;
            }
            // 64 / 20 = 3 fits, 64 / 12 = 6 fills.
            let scale = if fit == PixelFit::Cut { 6 } else { 3 };
            assert_eq!(camera.pixel_scale((SIDE, SIDE)), scale);
            let id = stage.apply(|c| {
                if over {
                    c.set_layer(
                        Layer(0),
                        LayerDesc {
                            space: LayerSpace::Overlay,
                            ..LayerDesc::default()
                        },
                    );
                }
                let texture = c.add_texture(colorful());
                for (x, turn) in [(-1.37, 0.0), (1.21, 0.7)] {
                    let _ = c.spawn_sprite(Sprite {
                        transform: SpriteTransform::at(x, 0.13).with_rotation(turn),
                        ..Sprite::new(Some(texture), Vec2::splat(2.0))
                    });
                }
                c.spawn_camera_2d(camera)
            });
            for step in 0..6 {
                camera.position = DVec2::new(f64::from(step) * 0.081, f64::from(step) * -0.047);
                stage.apply(|c| c.update_camera_2d(id, camera));
                stage.frame();
                let Some(picture) = stage.picture() else {
                    continue;
                };
                let (width, height) = (20 * scale, 12 * scale);
                let left = (SIDE as i32 - width as i32).div_euclid(2);
                let top = (SIDE as i32 - height as i32).div_euclid(2);
                let mut colors = std::collections::HashSet::new();
                for y in 0..SIDE as i32 {
                    for x in 0..SIDE as i32 {
                        let (px, py) = (x - left, y - top);
                        let pixel = picture.at(x as u32, y as u32);
                        if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                            assert_eq!(pixel, [0; 3], "a bar at {x}, {y}");
                            continue;
                        }
                        let first = |v: i32, from: i32| {
                            (v - v.rem_euclid(scale as i32) + from).max(0) as u32
                        };
                        assert_eq!(pixel, picture.at(first(px, left), first(py, top)));
                        colors.insert(pixel);
                    }
                }
                assert!(colors.len() > 30, "{}", colors.len());
            }
        }
    }
}

/// An image of 8 by 8 texels, each with a color of its own.
fn colorful() -> ImageData {
    let texels = (0..64u32).flat_map(|i| [(i * 4) as u8, 255 - (i * 3) as u8, 90, 255]);
    ImageData::new(ImageFormat::Rgba8UnormSrgb, 8, 8, texels.collect()).unwrap()
}

/// In a pixel-perfect picture a turned sprite that moves by less than a pixel stays where it is or goes
/// on by a whole one, and never changes its shape.
#[test]
fn a_turned_sprite_keeps_its_pixels_while_it_moves() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = Camera2d {
            pixel_perfect: Some(PixelPerfect::new(SIDE, SIDE)),
            ..stage.camera()
        };
        let at = |step: u32| {
            let step = f64::from(step);
            SpriteTransform::at(step * 0.13 - 0.7, step * -0.21).with_rotation(0.7)
        };
        let id = stage.apply(|c| {
            let texture = c.add_texture(colorful());
            let _ = c.spawn_camera_2d(camera);
            c.spawn_sprite(Sprite {
                transform: at(0),
                ..Sprite::new(Some(texture), Vec2::splat(12.0))
            })
        });
        let (mut shape, mut places) = (None, std::collections::HashSet::new());
        for step in 0..16 {
            stage.apply(|c| c.set_sprite_transform(id, at(step)));
            stage.frame();
            let Some(picture) = stage.picture() else {
                continue;
            };
            let all = (0..SIDE).flat_map(|y| (0..SIDE).map(move |x| (x, y)));
            let lit: Vec<_> = all
                .map(|(x, y)| (x, y, picture.at(x, y)))
                .filter(|(.., color)| *color != [0; 3])
                .collect();
            let left = lit.iter().map(|(x, ..)| *x).min().unwrap();
            let top = lit.iter().map(|(_, y, _)| *y).min().unwrap();
            places.insert((left, top));
            let moved: Vec<_> = lit
                .into_iter()
                .map(|(x, y, color)| (x - left, y - top, color))
                .collect();
            assert_eq!(*shape.get_or_insert_with(|| moved.clone()), moved);
        }
        assert!(shape.is_none() || places.len() > 3, "{places:?}");
    }
}

/// Where the border of two texels goes through the middle of a pixel, the next one is shown, the same
/// on every driver.
#[test]
fn a_pixel_between_two_texels_has_the_next_one() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        stage.apply(|c| {
            let texture = c.add_texture(colorful());
            let _ = c.spawn_camera_2d(camera);
            // 7.5 pixels for a texel, from the upper left corner on.
            let _ = c.spawn_sprite(Sprite {
                filter: SpriteFilter::Nearest,
                transform: SpriteTransform::at(-2.0, 2.0),
                ..Sprite::new(Some(texture), Vec2::splat(60.0))
            });
        });
        stage.frame();
        let Some(picture) = stage.picture() else {
            continue;
        };
        for y in 0..60 {
            for x in 0..60 {
                // Middles are at (2n + 1) / 2, and a texel is 15 / 2.
                let texel = (2 * y + 1) / 15 * 8 + (2 * x + 1) / 15;
                let right = [texel * 4, 255 - texel * 3, 90];
                let seen = picture.at(x, y);
                let close = seen
                    .iter()
                    .zip(right)
                    .all(|(a, b)| u32::from(*a).abs_diff(b) <= 1);
                assert!(close, "{seen:?} instead of {right:?} at {x}, {y}");
            }
        }
    }
}

/// At every size, turn and filter nothing of the neighbours in an atlas is seen.
#[test]
fn neighbours_in_an_atlas_never_show() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        // Green squares of 7 by 9 at odd places, red all around.
        let rects = [(3, 5), (33, 17), (50, 50), (21, 40)].map(|(x, y)| TexelRect::new(x, y, 7, 9));
        let texels = (0..64 * 64u16).flat_map(|i| {
            let (x, y) = (i % 64, i / 64);
            let inside = rects
                .iter()
                .any(|r| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y));
            if inside {
                [0, 255, 0, 255]
            } else {
                [255, 0, 0, 255]
            }
        });
        let image = ImageData::new(ImageFormat::Rgba8UnormSrgb, 64, 64, texels.collect());
        let texture = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            c.add_texture(image.unwrap())
        });
        for step in 0..24u32 {
            stage.apply(|c| {
                for (i, rect) in (0u32..).zip(rects) {
                    let size = 0.4 + (step * 7 + i * 5) as f32 % 29.0;
                    let at = f64::from(i) * 16.0 - 24.0 + f64::from(step) * 0.037;
                    let filter = [SpriteFilter::Linear, SpriteFilter::Nearest][step as usize % 2];
                    c.draw_sprite(Sprite {
                        rect: Some(rect),
                        filter,
                        flip_x: step % 3 == 0,
                        transform: SpriteTransform::at(at, at * 0.7)
                            .with_rotation((step / 2) as f32 * 0.31),
                        ..Sprite::new(Some(texture), Vec2::splat(size))
                    });
                }
            });
            stage.frame();
            if let Some(picture) = stage.picture() {
                let green = picture.0.chunks(4).filter(|p| p[1] > 0).count();
                assert!(green > 0);
                assert!(picture.0.chunks(4).all(|p| p[0] == 0), "step {step}");
            }
        }
    }
}

/// A 3D scene with a wall, sprites before and behind it, a mark that does not care, and a HUD.
fn composed(stage: &mut Stage) -> SceneCommandsDone {
    let target = stage.target();
    let camera = stage.camera();
    stage.apply(|c| {
        let mesh = c.add_mesh(MeshData::cube(1.0).unwrap());
        let material = c.add_material(MaterialDesc::default());
        let mut at = LargeTransform::from_translation(DVec3::new(0.0, 0.0, -5.0));
        at.scale = pragma_renderer::pragma_math::Vec3::new(2.0, 8.0, 0.2);
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, at).with_object(7));
        let _ = c.spawn_camera(Camera {
            background: Background::Color(LinearRgba::rgb(0.0, 0.0, 0.2)),
            exposure: Exposure::Linear(0.5),
            object_ids: true,
            tonemapping: Tonemapping::None,
            ..Camera::new(target)
        });
        let marks = Layer(2);
        c.set_layer(
            Layer(0),
            LayerDesc {
                luminance: 2.0,
                ..LayerDesc::default()
            },
        );
        c.set_layer(
            marks,
            LayerDesc {
                space: LayerSpace::World { depth_test: false },
                luminance: 2.0,
                ..LayerDesc::default()
            },
        );
        let hud = Layer(9);
        c.set_layer(
            hud,
            LayerDesc {
                space: LayerSpace::Overlay,
                ..LayerDesc::default()
            },
        );
        let deep = |sprite: Sprite, z| Sprite {
            transform: sprite.transform.with_z(z),
            ..sprite
        };
        // From left to right all along the wall: behind it, before it; and the mark behind it.
        for (z, y, color, layer, object) in [
            (-6.0, 1.5, RED, Layer(0), 11),
            (-4.0, 0.0, GREEN, Layer(0), 12),
            (-6.0, -1.8, LinearRgba::rgb(0.0, 0.0, 1.0), marks, 13),
        ] {
            let mut sprite = deep(block(1.0, 0.0, y, color), z);
            sprite.size = Vec2::new(6.0, 0.8);
            let _ = c.spawn_sprite(Sprite {
                layer,
                object,
                ..sprite
            });
        }
        let _ = c.spawn_camera_2d(Camera2d {
            background: None,
            ..camera
        });
        let _ = c.spawn_sprite(Sprite {
            layer: hud,
            object: 14,
            ..block(16.0, -24.0, 24.0, LinearRgba::rgb(1.0, 1.0, 0.0))
        });
        SceneCommandsDone
    })
}

struct SceneCommandsDone;

#[test]
fn sprites_stand_in_and_over_a_3d_scene() {
    for adapter in adapters() {
        let mut stage = Stage::solid(&adapter);
        composed(&mut stage);
        let report = stage.frame();
        assert_eq!(report.counters.views, 2);
        assert_eq!(report.counters.sprites, 4);
        // Picks fall through the overlay view where it has nothing.
        let picks = stage.picks(&[(8, 8), (32, 18), (32, 32), (32, 48), (12, 18), (2, 60)]);
        let Some(picture) = stage.picture() else {
            continue;
        };
        assert_eq!(picks, [14, 7, 12, 13, 11, 0]);
        near(picture.at(8, 8), [1.0, 1.0, 0.0]);
        // Luminance 2 times exposure 0.5.
        near(picture.at(32, 32), [0.0, 1.0, 0.0]);
        near(picture.at(32, 48), [0.0, 0.0, 1.0]);
        near(picture.at(12, 18), [1.0, 0.0, 0.0]);
        near(picture.at(2, 60), [0.0, 0.0, 0.2]);
        // An outline around a sprite.
        stage.apply(|c| {
            let outline = Outline::new(vec![12], LinearRgba::rgb(1.0, 0.0, 1.0));
            c.set_outline(0, outline.with_width(3.0));
        });
        stage.frame();
        let outlined = stage.picture().unwrap();
        assert!(
            outlined
                .0
                .chunks(4)
                .any(|p| p[0] > 200 && p[1] < 60 && p[2] > 200)
        );
    }
}

/// The same frames on any number of threads, and after a lost device.
#[test]
fn frames_with_sprites_repeat() {
    for adapter in adapters() {
        let run = |workers: usize, lose: bool| {
            let features: Vec<Box<dyn RenderFeature>> =
                vec![Box::new(Scene3d::new()), Box::new(Scene2d::new().unwrap())];
            let mut stage = Stage::with(&adapter, workers, features);
            composed(&mut stage);
            let texels = vec![200; 16 * 16 * 4];
            let image = ImageData::new(ImageFormat::Rgba8UnormSrgb, 16, 16, texels).unwrap();
            let ids: Vec<_> = stage.apply(|c| {
                let texture = c.add_texture(image);
                (0..3000)
                    .map(|i| {
                        let place = SpriteTransform::at(f64::from(i % 60) * 0.1 - 3.0, 0.0)
                            .with_z(-7.0 + f64::from(i / 60) * 0.05);
                        let sprite = Sprite {
                            transform: place,
                            object: 100 + i as u64,
                            ..Sprite::new((i % 3 > 0).then_some(texture), Vec2::splat(0.3))
                        };
                        (c.spawn_sprite(sprite), place)
                    })
                    .collect()
            });
            let mut frames = Vec::new();
            for t in 0..8usize {
                stage.apply(|c| {
                    for (id, place) in ids.iter().skip(t).step_by(7) {
                        let mut place = *place;
                        place.position.y = (t as f64 * 0.3).sin();
                        c.set_sprite_transform(*id, place);
                    }
                    c.draw_sprite(block(1.0, 0.0, t as f64 * 0.1, GREEN));
                });
                if lose && t % 3 == 2 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let report = stage.frame();
                let counters = (report.counters.sprites, report.counters.draws);
                frames.push((report.capture_hash, counters, stage.picture().map(|p| p.0)));
            }
            frames
        };
        let expected = run(1, false);
        assert!(expected[0].1.0 > 1500);
        assert!(run(4, false) == expected);
        // A hash also holds the uploads, which come again on a new device.
        for (a, b) in expected.iter().zip(run(3, true)) {
            assert_eq!(a.1, b.1);
            assert!(a.2 == b.2);
        }
    }
}

/// A program without `Scene3d` has nothing of it: no pipelines, no passes.
#[test]
fn two_dimensions_alone_bring_nothing_of_the_third() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let _ = c.spawn_sprite(block(8.0, 0.0, 0.0, RED));
        });
        let report = stage.frame();
        assert_eq!(report.counters.views, 1);
        // The clear of the surface, the sprites and the output.
        assert!(report.counters.passes <= 3, "{}", report.counters.passes);
        let of_3d = |stage: &Stage| -> usize {
            let modules = pragma_renderer::d3::SHADERS.modules();
            modules
                .map(|root| stage.renderer.pipeline_variants(root))
                .sum()
        };
        assert_eq!(of_3d(&stage), 0);
        let flat = stage.renderer.device().allocated_bytes();
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [1.0, 0.0, 0.0]);
        }
        // The same with the 3D features in the list takes at least as much memory.
        let mut solid = Stage::solid(&adapter);
        let target = solid.target();
        solid.apply(|c| {
            let _ = c.spawn_camera_2d(Camera2d { target, ..camera });
            let _ = c.spawn_sprite(block(8.0, 0.0, 0.0, RED));
        });
        solid.frame();
        assert!(of_3d(&solid) > 0, "what is counted is really there");
        if let (Some(flat), Some(solid)) = (flat, solid.renderer.device().allocated_bytes()) {
            assert!(flat <= solid, "{flat} and {solid}");
        }
    }
}

/// Several cameras: viewports, layers, a render texture that is shown by a sprite, and one within its
/// own picture.
#[test]
fn cameras_share_targets_and_textures() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        stage.apply(|c| {
            let screen = c.add_render_texture(RenderTextureDesc::new(16, 16));
            for (layer, layers) in [(0, 1), (1, 2)] {
                c.set_layer(
                    Layer(layer),
                    LayerDesc {
                        layers: RenderLayers(layers),
                        ..LayerDesc::default()
                    },
                );
            }
            let inner = Camera2d {
                target: RenderTarget::Texture(screen),
                layers: RenderLayers(2),
                background: Some(GREEN),
                ..camera
            };
            let _ = c.spawn_camera_2d(inner);
            let half = |x| Some(Rect::from_min_size(Vec2::new(x, 0.0), Vec2::new(0.5, 1.0)));
            for (x, layers) in [(0.0, 1), (0.5, 3)] {
                let _ = c.spawn_camera_2d(Camera2d {
                    viewport: half(x),
                    layers: RenderLayers(layers),
                    ..camera
                });
            }
            // On layer 0 the screen, on layer 1 a red point in the middle of whoever sees it.
            let _ = c.spawn_sprite(Sprite::new(Some(screen), Vec2::splat(20.0)));
            let _ = c.spawn_sprite(Sprite {
                layer: Layer(1),
                ..block(4.0, 0.0, 0.0, RED)
            });
            // The screen within itself, in a corner.
            let _ = c.spawn_sprite(Sprite {
                layer: Layer(1),
                transform: SpriteTransform::at(6.0, 6.0),
                ..Sprite::new(Some(screen), Vec2::splat(4.0))
            });
        });
        stage.frame();
        let report = stage.frame();
        assert_eq!(report.counters.views, 3);
        let Some(picture) = stage.picture() else {
            continue;
        };
        // The left half shows the screen, green with its own red point and the magenta in its corner.
        near(picture.at(16, 32), [1.0, 0.0, 0.0]);
        near(picture.at(10, 32), [0.0, 1.0, 0.0]);
        let corner = picture.at(16 + 7, 32 - 7);
        assert!(
            corner[0] > 100 && corner[1] < 100 && corner[2] > 100,
            "{corner:?}"
        );
        near(picture.at(2, 32), [0.0; 3]);
        near(picture.at(48, 32), [1.0, 0.0, 0.0]);
        near(picture.at(41, 32), [0.0, 1.0, 0.0]);
    }
}

/// Values that mean nothing leave a sprite or a camera out, with a warning, and nothing else.
#[test]
fn nonsense_is_left_out_with_a_warning() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        let gone = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let _ = c.spawn_camera_2d(Camera2d {
                zoom: f32::NAN,
                order: 1,
                ..camera
            });
            // Larger than any texture, and a background that is no color.
            for (pixel_perfect, background) in [
                (Some(PixelPerfect::new(100_000, 100_000)), camera.background),
                (Some(PixelPerfect::new(1, u32::MAX)), camera.background),
                (None, Some(LinearRgba::rgb(f32::NAN, 0.0, 0.0))),
            ] {
                let _ = c.spawn_camera_2d(Camera2d {
                    pixel_perfect,
                    background,
                    order: 1,
                    ..camera
                });
            }
            // One more that is right, with a layer of its own beside those with a wrong light.
            let _ = c.spawn_camera_2d(Camera2d {
                viewport: Some(Rect::from_min_max(Vec2::ZERO, Vec2::splat(0.25))),
                pixel_perfect: Some(PixelPerfect::new(8, 8)),
                background: Some(LinearRgba::rgb(0.0, 0.0, 1.0)),
                layers: RenderLayers(2),
                order: 2,
                ..camera
            });
            for (layer, luminance) in [(5, f32::NAN), (6, f32::INFINITY), (7, -1.0)] {
                let layer = Layer(layer);
                c.set_layer(
                    layer,
                    LayerDesc {
                        luminance,
                        layers: RenderLayers(1),
                        ..LayerDesc::default()
                    },
                );
                let _ = c.spawn_sprite(Sprite {
                    layer,
                    ..block(8.0, 0.0, 0.0, RED)
                });
            }
            c.set_layer(
                Layer(0),
                LayerDesc {
                    layers: RenderLayers(1),
                    ..LayerDesc::default()
                },
            );
            let _ = c.spawn_sprite(block(8.0, 0.0, 0.0, GREEN));
            let _ = c.spawn_sprite(block(8.0, f64::NAN, 0.0, RED));
            let _ = c.spawn_sprite(block(f32::INFINITY, 0.0, 0.0, RED));
            let gone = c.spawn_sprite(block(8.0, 0.0, 0.0, RED));
            c.despawn_sprite(gone);
            gone
        });
        let report = stage.any_frame();
        assert_eq!(report.counters.sprites, 1);
        let skipped = report
            .warnings
            .iter()
            .filter(|w| !matches!(w, RenderWarning::StaleId { .. }))
            .count();
        // The sprites, the layers, the cameras that see nothing and those that are too large.
        assert_eq!(skipped, 4, "{:?}", report.warnings);
        let counts = |kind: &str| -> u32 {
            let of = |w: &RenderWarning| match w {
                RenderWarning::ContentSkipped { kind: k, count, .. } if *k == kind => *count,
                _ => 0,
            };
            report.warnings.iter().map(of).sum()
        };
        assert_eq!((counts("2D cameras"), counts("2D layers")), (4, 3));
        stage.apply(|c| c.set_sprite_transform(gone, SpriteTransform::at(1.0, 1.0)));
        let report = stage.any_frame();
        let stale = |w: &RenderWarning| matches!(w, RenderWarning::StaleId { count: 1, .. });
        assert!(report.warnings.iter().any(stale), "{:?}", report.warnings);
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [0.0, 1.0, 0.0]);
            near(picture.at(4, 4), [0.0, 0.0, 1.0]);
            near(picture.at(60, 60), [0.0; 3]);
        }
    }
}

/// The linear picture of a 2D view has its world sprites, and no overlay ones.
#[test]
fn a_capture_has_the_world_sprites() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = stage.camera();
        stage.apply(|c| {
            c.set_layer(
                Layer(1),
                LayerDesc {
                    space: LayerSpace::Overlay,
                    ..LayerDesc::default()
                },
            );
            let _ = c.spawn_camera_2d(camera);
            let bright = LinearRgba::rgb(3.0, 0.5, 0.0);
            let _ = c.spawn_sprite(block(64.0, 0.0, 0.0, bright));
            let _ = c.spawn_sprite(Sprite {
                layer: Layer(1),
                ..block(64.0, 0.0, 0.0, GREEN)
            });
        });
        stage.renderer.capture(ViewIndex(0)).unwrap();
        let mut image = None;
        for _ in 0..6 {
            stage.frame();
            image = image.or_else(|| stage.renderer.poll_capture());
        }
        let image = image.unwrap().unwrap();
        if stage.draws {
            // 3 as a half float.
            assert_eq!(image.pixels[..2], 0x4200u16.to_le_bytes());
        }
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [0.0, 1.0, 0.0]);
        }
    }
}

/// However bright a color, a layer or a background is, the scene stays finite: 17 sprites of half a black
/// make 0.5 of the most that it holds, and would leave what is infinite as it is.
#[test]
fn no_light_is_infinite() {
    for adapter in adapters() {
        for (luminance, exposure) in [(1.0, 1.0), (f32::MAX, 1.0), (f32::MAX, 1.5e6)] {
            let mut stage = Stage::flat(&adapter);
            let camera = stage.camera();
            // The power of two in the exposure is in the scene, the rest comes after it.
            let view = ViewDesc::new(stage.target(), DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY);
            let exposed = exposure / view.with_exposure(exposure).pre_exposure();
            let above = |sprite: Sprite| Sprite {
                transform: sprite.transform.with_z(1.0),
                ..sprite
            };
            stage.apply(|c| {
                c.set_layer(
                    Layer(0),
                    LayerDesc {
                        luminance,
                        ..LayerDesc::default()
                    },
                );
                let black = ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![0, 0, 0, 255]);
                let black = c.add_texture(black.unwrap());
                let _ = c.spawn_camera_2d(Camera2d {
                    background: Some(LinearRgba::rgb(f32::MAX, 0.0, 0.0)),
                    exposure,
                    ..camera
                });
                let bright = LinearRgba::rgb(1.0e9, 0.0, -1.0e9);
                let _ = c.spawn_sprite(block(16.0, -16.0, 0.0, bright));
                let _ = c.spawn_sprite(Sprite {
                    texture: Some(black),
                    ..block(16.0, 16.0, 0.0, bright)
                });
                for _ in 0..17 {
                    let dark = LinearRgba::new(0.0, 0.0, 0.0, 0.5);
                    let _ = c.spawn_sprite(above(block(64.0, 0.0, 0.0, dark)));
                }
                c.set_layer(
                    Layer(1),
                    LayerDesc {
                        luminance: 1.0 / exposure,
                        ..LayerDesc::default()
                    },
                );
                // What is no number is shown as black, and stays that with light added.
                let _ = c.spawn_sprite(Sprite {
                    layer: Layer(1),
                    blend: SpriteBlend::Additive,
                    ..block(64.0, 0.0, 0.0, LinearRgba::rgb(0.0, 0.25, 1.0))
                });
                let _ = c.spawn_sprite(Sprite {
                    layer: Layer(1),
                    blend: SpriteBlend::Additive,
                    ..block(16.0, 16.0, 0.0, LinearRgba::rgb(0.25, 0.0, 0.0))
                });
            });
            stage.frame();
            if let Some(picture) = stage.picture() {
                let half = 0.499_76 * exposed;
                near(picture.at(16, 32), [half, 0.25, 1.0 - half]);
                near(picture.at(48, 32), [0.25, 0.25, 1.0]);
                near(picture.at(2, 2), [half, 0.25, 1.0]);
            }
        }
    }
}

/// Debug lines over the scene of a 2D camera, without `Scene3d`, and an overlay view that has none.
#[test]
fn debug_lines_are_drawn_in_2d_views() {
    for adapter in adapters() {
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene2d::new().unwrap()),
            Box::new(DebugLines::new()),
        ];
        let mut stage = Stage::with(&adapter, 2, features);
        let camera = stage.camera();
        stage.apply(|c| {
            c.set_layer(
                Layer(1),
                LayerDesc {
                    space: LayerSpace::Overlay,
                    ..LayerDesc::default()
                },
            );
            let _ = c.spawn_camera_2d(camera);
            let _ = c.spawn_sprite(block(40.0, 0.0, 0.0, GREEN));
            let _ = c.spawn_sprite(Sprite {
                layer: Layer(1),
                ..block(8.0, -24.0, 24.0, GREEN)
            });
            let ends = [-30.0, 30.0].map(|x| DVec3::new(x, 0.5, 0.0));
            c.debug_line(ends[0], ends[1], RED);
        });
        let report = stage.frame();
        assert_eq!((report.counters.views, report.counters.debug_lines), (2, 1));
        if let Some(picture) = stage.picture() {
            for x in [4, 32, 60] {
                near(picture.at(x, 31), [1.0, 0.0, 0.0]);
            }
            near(picture.at(32, 40), [0.0, 1.0, 0.0]);
        }
    }
}
