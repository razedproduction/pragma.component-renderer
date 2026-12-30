//! Shadows of 2D lights (DECISIONS.md #206): where the geometry says, as soft as the lamp is large, for whatever
//! throws them, made again only when something changed, and nothing changed where nobody asks.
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
#[path = "support/stage.rs"]
mod stage;

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, QualityLevel, RenderFeature, RenderLayers, RenderSettings,
    RenderWarning, ShadowCounts, SpatialFrame,
};
use pragma_renderer::d2::{
    Camera2d, CameraSize, DirectionalLight2d, Drawable, GlobalLight2d, Layer, LayerDesc,
    LayerSpace, Light2d, Occluder2d, PixelPerfect, PointLight2d, Polygon2d, Scene2d,
    Scene2dCommands, Shadow2d, Shadow2dSettings, Shape, ShapeForm, Sprite, SpriteBlend,
    SpriteTransform, Tile, TileAnimation, TileFrame, TileMap, TileRegion, TileSet, Tiles,
};
use pragma_renderer::pragma_math::{DQuat, DVec2, DVec3, Vec2, Vec3};
use pragma_renderer::pragma_rhi::{self as rhi, Adapter};
use stage::{Picture, SIDE, Stage, adapters};

/// A lamp so high and so bright that a plane has the same light nearly everywhere: only shadows are left.
fn lamp(x: f32, y: f32, shadows: Option<Shadow2d>) -> PointLight2d {
    PointLight2d {
        position: Vec2::new(x, y).as_dvec2(),
        height: 4000.0,
        shadows,
        ..PointLight2d::default()
    }
}

fn hard() -> Option<Shadow2d> {
    Some(Shadow2d {
        radius: 0.0,
        ..Shadow2d::default()
    })
}

fn soft(radius: f32) -> Option<Shadow2d> {
    Some(Shadow2d {
        radius,
        ..Shadow2d::default()
    })
}

/// A white plane, seen with a pixel for each unit on black.
fn plane(stage: &mut Stage) {
    let camera = Camera2d {
        background: Some(LinearRgba::BLACK),
        ..stage.camera()
    };
    stage.apply(|c| {
        c.spawn_camera_2d(camera);
        c.spawn_sprite(Sprite::new(None, Vec2::splat(1.0e4)).with_transform(below()));
    });
}

fn below() -> SpriteTransform {
    SpriteTransform {
        z: -10.0,
        ..SpriteTransform::default()
    }
}

/// What a pixel shows, in linear light.
fn light(picture: &Picture, x: u32, y: u32) -> f32 {
    let v = f32::from(picture.at(x, y)[0]) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// The middle of a pixel in units.
fn at(x: u32, y: u32) -> Vec2 {
    let half = SIDE as f32 / 2.0;
    Vec2::new(x as f32 + 0.5 - half, half - y as f32 - 0.5)
}

/// Whether the way from a to b goes through a box.
fn crosses(a: Vec2, b: Vec2, low: Vec2, high: Vec2) -> bool {
    let way = b - a;
    let along = |a: f32, way: f32, low: f32, high: f32| {
        if way.abs() < 1.0e-6 {
            return if (low..=high).contains(&a) {
                (0.0, 1.0)
            } else {
                (1.0, 0.0)
            };
        }
        let (p, q) = ((low - a) / way, (high - a) / way);
        (p.min(q), p.max(q))
    };
    let (x, y) = (
        along(a.x, way.x, low.x, high.x),
        along(a.y, way.y, low.y, high.y),
    );
    x.0.max(y.0).max(0.0) <= x.1.min(y.1).min(1.0)
}

fn counts(stage: &mut Stage) -> ShadowCounts {
    stage.frame().counters.shadows
}

fn wall(size: Vec2, x: f64, y: f64) -> Occluder2d {
    Occluder2d {
        transform: SpriteTransform::at(x, y),
        ..Occluder2d::new(Polygon2d::rectangle(size).unwrap())
    }
}

/// Hard shadows of a wall are where a line to the lamp goes through it, but for a pixel or two at their edges. The
/// wall is a polygon, a sprite, tiles of a map or a shape.
#[test]
fn a_shadow_is_where_the_lamp_is_hidden() {
    let (low, high) = (Vec2::new(-8.0, 4.0), Vec2::new(8.0, 8.0));
    for adapter in adapters() {
        // The mask at the size of the view, and at a half: there edges are as wide as two of its texels.
        for (kind, mask_pixels, blur) in [
            (0, 1, 0.4),
            (1, 1, 0.4),
            (2, 1, 0.4),
            (3, 1, 0.4),
            (0, 2, 1.6),
            (1, 2, 1.6),
        ] {
            let mut stage = Stage::flat(&adapter);
            let mut settings = RenderSettings::default();
            settings.set(Shadow2dSettings {
                mask_pixels,
                ..Shadow2dSettings::default()
            });
            stage.renderer.apply_settings(settings).unwrap();
            plane(&mut stage);
            let place = SpriteTransform::at(0.0, 6.0);
            let texels = ImageData::new(ImageFormat::Rgba8Unorm, 8, 8, vec![255; 256]).unwrap();
            stage.apply(|c| {
                c.spawn_light_2d(Light2d::Point(lamp(3.0, 20.0, hard())));
                let thing: Drawable = match kind {
                    0 => {
                        c.spawn_occluder_2d(wall(Vec2::new(16.0, 4.0), 0.0, 6.0));
                        return;
                    }
                    1 => Sprite::new(None, Vec2::new(16.0, 4.0)).into(),
                    2 => {
                        let texture = c.add_texture(texels);
                        // Only its middle row has any.
                        let tiles = (0..12)
                            .map(|i| {
                                if i / 4 == 1 {
                                    Tile::new(0)
                                } else {
                                    Tile::EMPTY
                                }
                            })
                            .collect();
                        let tiles = Tiles::new(4, 3, tiles).unwrap();
                        let set = TileSet::new((8, 8), 1);
                        TileMap::new(texture, set, tiles, Vec2::splat(4.0)).into()
                    }
                    _ => Shape::new(ShapeForm::Rectangle {
                        size: Vec2::new(16.0, 4.0),
                        radii: [0.0; 4],
                    })
                    .into(),
                };
                let set = |sprite: &mut Sprite| {
                    sprite.casts_shadow = true;
                    sprite.pivot = Vec2::splat(0.5);
                    sprite.transform = place;
                };
                c.spawn_sprite(match thing {
                    Drawable::Sprite(mut sprite) => {
                        set(&mut sprite);
                        sprite.into()
                    }
                    Drawable::TileMap(mut map) => {
                        set(&mut map.sprite);
                        map.into()
                    }
                    Drawable::Shape(mut shape) => {
                        set(&mut shape.sprite);
                        shape.into()
                    }
                    other => other,
                });
            });
            let shadows = counts(&mut stage);
            assert_eq!((shadows.lights, shadows.views, shadows.drawn), (1, 1, 1));
            let Some(picture) = stage.picture() else {
                continue;
            };
            let mut dark = 0;
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let from = at(x, y);
                    let to = Vec2::new(3.0, 20.0);
                    let grown = |by: f32| {
                        let by = Vec2::splat(by);
                        crosses(from, to, low - by, high + by)
                    };
                    let near = mask_pixels as f32;
                    let on_it = (low.x - near..high.x + near).contains(&from.x)
                        && (low.y - near..high.y + near).contains(&from.y);
                    if grown(blur) != grown(-blur) || on_it {
                        continue;
                    }
                    let seen = light(&picture, x, y);
                    let hidden = grown(0.0);
                    dark += u32::from(hidden);
                    let right = if hidden { seen < 0.05 } else { seen > 0.9 };
                    assert!(right, "kind {kind} at {x}, {y}: {seen}, hidden {hidden}");
                }
            }
            assert!(dark > 200, "{dark}");
            // It does not darken itself.
            assert!(light(&picture, SIDE / 2, SIDE / 2 - 6) > 0.9);
        }
    }
}

/// How much of a lamp of this radius a place sees past boxes, by a line to each of many points of it.
fn part_seen(from: Vec2, lamp: Vec2, radius: f32, boxes: &[(Vec2, Vec2)]) -> f32 {
    // In the plane a lamp is as wide as it is: a line across the way to it.
    let way = (lamp - from).normalize_or(Vec2::X);
    let across = Vec2::new(-way.y, way.x) * radius;
    let seen = (0..64).filter(|i| {
        let to = lamp + across * ((*i as f32 + 0.5) / 32.0 - 1.0);
        !boxes
            .iter()
            .any(|&(low, high)| crosses(from, to, low, high))
    });
    seen.count() as f32 / 64.0
}

/// Soft shadows against lines to every part of the lamp. One edge is close; where two hide the lamp from both sides, it
/// is darker or brighter than that, but not by much on the whole.
#[test]
fn soft_shadows_are_near_the_truth() {
    let boxes = [
        (Vec2::new(-20.0, -4.0), Vec2::new(-6.0, 0.0)),
        (Vec2::new(4.0, 2.0), Vec2::new(9.0, 6.0)),
    ];
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        stage.apply(|c| {
            c.spawn_light_2d(Light2d::Point(lamp(0.0, 24.0, soft(4.0))));
            for (low, high) in boxes {
                let middle = (low + high) * 0.5;
                c.spawn_occluder_2d(wall(high - low, middle.x.into(), middle.y.into()));
            }
        });
        counts(&mut stage);
        let Some(picture) = stage.picture() else {
            continue;
        };
        let (mut sum, mut worst, mut half) = (0.0f32, 0.0f32, 0);
        for y in 0..SIDE {
            for x in 0..SIDE {
                let from = at(x, y);
                let on_it = boxes.iter().any(|(low, high)| {
                    from.cmpge(*low - Vec2::ONE).all() && from.cmple(*high + Vec2::ONE).all()
                });
                if on_it {
                    continue;
                }
                let right = part_seen(from, Vec2::new(0.0, 24.0), 4.0, &boxes);
                half += u32::from((0.1..0.9).contains(&right));
                let off = (light(&picture, x, y) - right).abs();
                sum += off;
                worst = worst.max(off);
            }
        }
        let mean = sum / (SIDE * SIDE) as f32;
        println!("soft shadows: {mean:.4} off, at worst {worst:.3}, {half} pixels half lit");
        assert!(half > 300, "{half}");
        assert!(mean < 0.03 && worst < 0.45, "{mean} {worst}");
    }
}

/// A picture of `scene`, and what the first frame counted.
fn shot(
    adapter: &Adapter,
    workers: usize,
    settings: Shadow2dSettings,
    scene: impl FnOnce(&mut Stage),
) -> (ShadowCounts, Option<Picture>) {
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new().unwrap())];
    let mut stage = Stage::with(adapter, workers, features);
    let mut all = RenderSettings::default();
    all.set(settings);
    stage.renderer.apply_settings(all).unwrap();
    scene(&mut stage);
    let counted = counts(&mut stage);
    (counted, stage.picture())
}

fn same(a: &Option<Picture>, b: &Option<Picture>) -> bool {
    a.as_ref().map(|p| &p.0) == b.as_ref().map(|p| &p.0)
}

/// Some lamps, sprites that throw shadows and those that do not.
fn yard(stage: &mut Stage, shadows: Option<Shadow2d>, casts: bool) {
    plane(stage);
    stage.apply(|c| {
        for i in 0..5u8 {
            let turn = f32::from(i) * TAU / 5.0;
            c.spawn_light_2d(Light2d::Point(PointLight2d {
                height: 3.0,
                color: LinearRgba::rgb(0.4, 0.1 * f32::from(i), 0.3),
                ..lamp(turn.cos() * 20.0, turn.sin() * 20.0, shadows)
            }));
            let place = SpriteTransform::at(f64::from(i) * 9.0 - 18.0, f64::from(i % 2) * 8.0);
            c.spawn_sprite(Sprite {
                casts_shadow: casts,
                color: LinearRgba::rgb(0.2, 0.5, 0.1 * f32::from(i)),
                ..Sprite::new(None, Vec2::new(5.0, 3.0))
                    .with_transform(place.with_rotation(f32::from(i)))
            });
        }
    });
}

/// Neither lamps that ask without anything in their way, nor things in the way of lamps that do not ask, nor shadows
/// that are off change a byte or draw anything. The number of workers does not either.
#[test]
fn nothing_changes_where_nobody_asks() {
    for adapter in adapters() {
        let on = Shadow2dSettings::default();
        let off = Shadow2dSettings {
            enabled: false,
            ..on
        };
        let (counted, without) = shot(&adapter, 2, on, |s| yard(s, None, false));
        assert_eq!(counted, ShadowCounts::default());
        for (settings, shadows, casts) in [
            (on, soft(1.0), false),
            (on, None, true),
            (off, soft(1.0), true),
            // Those with values that make no sense have none.
            (on, soft(f32::NAN), true),
            (on, soft(-1.0), true),
        ] {
            let (counted, picture) = shot(&adapter, 2, settings, |s| yard(s, shadows, casts));
            assert_eq!(counted, ShadowCounts::default(), "{shadows:?} {casts}");
            assert!(same(&picture, &without), "{shadows:?} {casts}");
        }
        let (counted, with) = shot(&adapter, 2, on, |s| yard(s, soft(1.0), true));
        assert_eq!((counted.lights, counted.drawn), (5, 1));
        assert!(with.is_none() || !same(&with, &without));
        for workers in [1, 4] {
            let (_, again) = shot(&adapter, workers, on, |s| yard(s, soft(1.0), true));
            assert!(same(&again, &with));
        }
    }
}

/// The picture of distances is made again when what stops light in it changed, and only then.
#[test]
fn only_what_changed_is_made_again() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = |stage: &Stage, x: f64| Camera2d {
            position: DVec2::new(x, 0.0),
            ..stage.camera()
        };
        let first = camera(&stage, 0.0);
        let texels = ImageData::new(ImageFormat::Rgba8Unorm, 16, 8, vec![255; 512]).unwrap();
        let caster = |x: f64| Sprite {
            casts_shadow: true,
            ..Sprite::new(None, Vec2::splat(4.0)).with_transform(SpriteTransform::at(x, 5.0))
        };
        let (view, ids, map, far, walls, frames) = stage.apply(|c| {
            let view = c.spawn_camera_2d(first);
            c.spawn_light_2d(Light2d::Point(lamp(0.0, 0.0, soft(1.0))));
            let ids: Vec<_> = [-9.0, 9.0]
                .map(|x| c.spawn_sprite(caster(x)))
                .into_iter()
                .collect();
            let plain = c.spawn_sprite(Sprite::new(None, Vec2::ONE));
            let far = c.spawn_sprite(caster(5000.0));
            let texture = c.add_texture(texels);
            let set = TileSet {
                animations: Arc::from([TileAnimation {
                    tile: 1,
                    frames: [0, 1]
                        .map(|tile| TileFrame {
                            tile,
                            seconds: 0.05,
                        })
                        .to_vec(),
                }]),
                ..TileSet::new((8, 8), 2)
            };
            let tiles = Tiles::new(4, 4, vec![Tile::EMPTY; 16]).unwrap();
            let mut map = TileMap::new(texture, set, tiles, Vec2::ONE);
            map.sprite.casts_shadow = true;
            let map = c.spawn_sprite(map);
            let walls =
                [0.0, 9000.0].map(|x| c.spawn_occluder_2d(wall(Vec2::new(4.0, 1.0), x, -9.0)));
            let frames = [0.0, 7000.0].map(|x| {
                let frame = c
                    .add_spatial_frame(SpatialFrame::new(DVec3::new(x, 0.0, 0.0), DQuat::IDENTITY));
                c.spawn_occluder_2d(Occluder2d {
                    frame: Some(frame),
                    ..wall(Vec2::ONE, 12.0, 12.0)
                });
                frame
            });
            (view, [ids[0], ids[1], plain], map, far, walls, frames)
        });
        let counted = counts(&mut stage);
        assert_eq!((counted.drawn, counted.masks), (1, 1));
        let quiet = |stage: &mut Stage, what: &str| {
            let counted = counts(stage);
            let made = (counted.drawn, counted.masks, counted.views);
            assert_eq!(made, (0, 0, 1), "{what}");
        };
        let changed = |stage: &mut Stage, what: &str| {
            assert_eq!(counts(stage).drawn, 1, "{what}");
            quiet(stage, what);
        };
        for _ in 0..3 {
            quiet(&mut stage, "nothing happens");
        }
        // The view may go a little before it needs another part of the world.
        let near = camera(&stage, 3.0);
        stage.apply(|c| c.update_camera_2d(view, near));
        // Only where the shadows are in the view is another.
        let counted = counts(&mut stage);
        assert_eq!((counted.drawn, counted.masks), (0, 1));
        quiet(&mut stage, "the camera moved");
        stage.apply(|c| c.set_sprite_transform(ids[2], SpriteTransform::at(2.0, 2.0)));
        quiet(&mut stage, "another sprite moves");
        stage.apply(|c| c.set_sprite_transform(far, SpriteTransform::at(5001.0, 2.0)));
        quiet(&mut stage, "one far away moves");
        stage.apply(|c| c.set_occluder_2d_transform(walls[1], SpriteTransform::at(9001.0, 0.0)));
        quiet(&mut stage, "a wall far away moves");
        let pose = |x: f64| SpatialFrame::new(DVec3::new(x, 0.0, 0.0), DQuat::IDENTITY);
        stage.apply(|c| c.update_spatial_frame(frames[1], pose(7001.0)));
        quiet(&mut stage, "a frame far away moves");
        stage.apply(|c| c.spawn_light_2d(Light2d::Point(lamp(5.0, 0.0, soft(1.0)))));
        let counted = counts(&mut stage);
        assert_eq!((counted.drawn, counted.masks, counted.lights), (0, 1, 2));
        quiet(&mut stage, "a lamp came");

        stage.apply(|c| c.set_sprite_transform(ids[0], SpriteTransform::at(-8.0, 5.0)));
        changed(&mut stage, "a sprite moves");
        stage.apply(|c| c.set_occluder_2d_transform(walls[0], SpriteTransform::at(1.0, -9.0)));
        changed(&mut stage, "a wall moves");
        stage.apply(|c| c.update_spatial_frame(frames[0], pose(1.0)));
        changed(&mut stage, "a frame moves");
        stage.apply(|c| c.update_spatial_frame(frames[1], pose(-7.0)));
        changed(&mut stage, "a frame comes from far away");
        stage.apply(|c| c.set_tiles(map, TileRegion::one(1, 1), vec![Tile::new(0)]));
        changed(&mut stage, "a tile changes");
        stage.apply(|c| c.set_sprite_transform(far, SpriteTransform::at(5.0, 2.0)));
        changed(&mut stage, "one comes from far away");
        stage.apply(|c| c.despawn_sprite(ids[1]));
        changed(&mut stage, "a sprite goes");
        stage.apply(|c| c.despawn_occluder_2d(walls[0]));
        changed(&mut stage, "a wall goes");
        // Its picture changes all the time, which none of the others did.
        let one = TileRegion::one(1, 1);
        stage.apply(|c| c.set_tiles(map, one, vec![Tile::new(1)]));
        let drawn: u32 = (0..24).map(|_| counts(&mut stage).drawn).sum();
        assert!((3..=12).contains(&drawn), "{drawn}");
        stage.apply(|c| c.despawn_sprite(map));
        changed(&mut stage, "a map goes");
        let away = camera(&stage, 60.0);
        stage.apply(|c| c.update_camera_2d(view, away));
        assert_eq!(counts(&mut stage).views, 0, "nothing is there");
        stage.apply(|c| c.set_sprite_transform(ids[0], SpriteTransform::at(60.0, 5.0)));
        changed(&mut stage, "a sprite follows");
        stage.renderer.simulate_device_loss();
        let lost = stage.renderer.render(&stage.pool, &stage.input);
        assert!(lost.unwrap_err().is_device_lost());
        stage.renderer.recover(&adapter).unwrap();
        let mut seen = 0;
        for _ in 0..8 {
            seen += stage.any_frame().counters.shadows.drawn;
        }
        assert_eq!(seen, 1, "once on the new device");
    }
}

/// What a turned sprite, a soft picture and the kinds of blending stop, and what other layers and cameras see of it.
#[test]
fn what_covers_half_throws_a_shadow() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = Camera2d {
            background: Some(LinearRgba::BLACK),
            layers: RenderLayers(1),
            ..stage.camera()
        };
        // The left half of it covers less than half of what is below, the right half more.
        let texels = (0..64u32).flat_map(|i| [255, 255, 255, if i % 8 < 4 { 100 } else { 160 }]);
        let image = ImageData::new(ImageFormat::Rgba8Unorm, 8, 8, texels.collect()).unwrap();
        stage.apply(|c| {
            c.set_layer(
                Layer(1),
                LayerDesc {
                    layers: RenderLayers(2),
                    ..LayerDesc::default()
                },
            );
            c.set_layer(
                Layer(2),
                LayerDesc {
                    space: LayerSpace::Overlay,
                    ..LayerDesc::default()
                },
            );
            c.spawn_camera_2d(camera);
            c.spawn_sprite(Sprite::new(None, Vec2::splat(1.0e4)).with_transform(below()));
            c.spawn_light_2d(Light2d::Directional(DirectionalLight2d {
                // From the left, and nearly from above.
                direction: Vec3::new(1.0, 0.0, -50.0),
                shadows: soft(0.0),
                ..DirectionalLight2d::default()
            }));
            let texture = c.add_texture(image);
            let bar = |y: f64| Sprite {
                texture: Some(texture),
                casts_shadow: true,
                ..Sprite::new(None, Vec2::new(16.0, 4.0))
                    .with_transform(SpriteTransform::at(-10.0, y))
            };
            c.spawn_sprite(bar(24.0));
            // Upright: the half that covers more is up.
            let mut turned = bar(8.0);
            turned.transform.rotation = FRAC_PI_2;
            c.spawn_sprite(turned);
            for sprite in [
                Sprite {
                    blend: SpriteBlend::Additive,
                    ..bar(-10.0)
                },
                Sprite {
                    blend: SpriteBlend::Multiply,
                    ..bar(-15.0)
                },
                Sprite {
                    layer: Layer(1),
                    ..bar(-20.0)
                },
                Sprite {
                    layer: Layer(2),
                    ..bar(-25.0)
                },
            ] {
                c.spawn_sprite(sprite);
            }
        });
        counts(&mut stage);
        let Some(picture) = stage.picture() else {
            continue;
        };
        let seen = |y: f32| light(&picture, SIDE - 6, (32.0 - y) as u32);
        assert!(seen(24.0) < 0.05, "{}", seen(24.0));
        assert!(seen(12.0) < 0.05 && seen(4.0) > 0.9);
        for y in [-10.0, -15.0, -20.0, -25.0] {
            assert!(seen(y) > 0.9, "{y}: {}", seen(y));
        }
    }
}

/// A shadow ends softly after its length, and one of a lamp in a spatial frame, seen by a turned camera of a pixel-perfect
/// picture, is where it is for any other.
#[test]
fn length_frames_and_cameras() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = Camera2d {
            background: Some(LinearRgba::BLACK),
            position: DVec2::new(1.0e7, 0.0),
            size: CameraSize::PixelsPerUnit(1.0),
            pixel_perfect: Some(PixelPerfect::new(SIDE / 2, SIDE / 2)),
            ..stage.camera()
        };
        stage.apply(|c| {
            // Turned by a quarter: its x is up.
            let frame = c.add_spatial_frame(SpatialFrame::new(
                DVec3::new(1.0e7, 0.0, 0.0),
                DQuat::from_rotation_z(f64::from(FRAC_PI_2)),
            ));
            c.spawn_camera_2d(camera);
            let place = SpriteTransform::at(1.0e7, 0.0);
            c.spawn_sprite(Sprite::new(None, Vec2::splat(1.0e3)).with_transform(place));
            c.spawn_light_2d(Light2d::Point(PointLight2d {
                frame: Some(frame),
                ..lamp(
                    14.0,
                    0.0,
                    Some(Shadow2d {
                        length: 8.0,
                        ..hard().unwrap()
                    }),
                )
            }));
            c.spawn_occluder_2d(Occluder2d {
                frame: Some(frame),
                ..wall(Vec2::new(2.0, 8.0), 8.0, 0.0)
            });
        });
        counts(&mut stage);
        let Some(picture) = stage.picture() else {
            continue;
        };
        // The picture has two pixels of the target for each unit. The wall is from 7 to 9 above the middle.
        let seen = |y: f32| light(&picture, SIDE / 2, (32.0 - y * 2.0) as u32);
        assert!(seen(4.0) < 0.05 && seen(2.0) < 0.05, "{}", seen(4.0));
        assert!((0.1..0.9).contains(&seen(-0.2)), "{}", seen(-0.2));
        assert!(seen(-3.0) > 0.9 && seen(11.0) > 0.9);
    }
}

/// No more lights than allowed have shadows; those that matter the most have them, places change with a fade and not
/// for a little, and a lamp that comes where there is room has its shadow at once.
#[test]
fn the_budget_is_kept() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        let settings = |stage: &mut Stage, max_lights| {
            let mut all = RenderSettings::default();
            all.set(Shadow2dSettings {
                max_lights,
                fade: 0.1,
                ..Shadow2dSettings::default()
            });
            stage.renderer.apply_settings(all)
        };
        settings(&mut stage, 2).unwrap();
        // Each has a wall of its own below it, and a color.
        let of = |i: usize, intensity: f32| {
            let mut color = [0.0; 3];
            color[i] = 1.0;
            Light2d::Point(PointLight2d {
                color: LinearRgba::rgb(color[0], color[1], color[2]),
                intensity,
                ..lamp(i as f32 * 20.0 - 20.0, 20.0, hard())
            })
        };
        let lamps = stage.apply(|c| {
            for i in 0..3 {
                c.spawn_occluder_2d(wall(Vec2::new(6.0, 2.0), f64::from(i) * 20.0 - 20.0, 10.0));
            }
            [0.5, 0.4, 0.3].map(|intensity| {
                let i = [0.5, 0.4, 0.3]
                    .iter()
                    .position(|v| *v == intensity)
                    .unwrap();
                c.spawn_light_2d(of(i, intensity))
            })
        });
        let counted = counts(&mut stage);
        assert_eq!((counted.lights, counted.starved), (2, 1));
        // How much light each lamp gives right below its wall.
        let seen = |stage: &mut Stage| {
            stage
                .picture()
                .map(|picture| [0, 1, 2].map(|i| picture.at(12 + i * 20, SIDE / 2 - 4)[i as usize]))
        };
        if let Some([a, b, c]) = seen(&mut stage) {
            assert!(a < 8 && b < 8 && c > 100, "{a} {b} {c}");
        }
        // A little brighter than the second: it stays without.
        stage.apply(|c| c.update_light_2d(lamps[2], of(2, 0.45)));
        for _ in 0..20 {
            let counted = counts(&mut stage);
            assert_eq!((counted.lights, counted.starved), (2, 1));
        }
        if let Some([_, b, c]) = seen(&mut stage) {
            assert!(b < 8 && c > 100);
        }
        // Clearly brighter: the second loses its shadow, then it gets one.
        stage.apply(|c| c.update_light_2d(lamps[2], of(2, 0.9)));
        let mut last = [0, 255];
        let mut done = false;
        for _ in 0..60 {
            assert!(counts(&mut stage).lights <= 2);
            if let Some([a, b, c]) = seen(&mut stage) {
                assert!(a < 8, "the first keeps its own");
                assert!(b >= last[0] && c <= last[1], "one way");
                assert!(b < 20 || c > 100 || b > 100);
                last = [b, c];
                done |= b > 100 && c < 8;
            }
        }
        assert!(done || !stage.draws, "{last:?}");
        // With room for all, all have one, the last after a fade.
        settings(&mut stage, 8).unwrap();
        for _ in 0..20 {
            counts(&mut stage);
        }
        assert_eq!(counts(&mut stage).lights, 3);
        stage.apply(|c| c.spawn_light_2d(of(0, 0.2)));
        assert_eq!(counts(&mut stage).lights, 4);
        for wrong in [0, 33] {
            assert!(settings(&mut stage, wrong).is_err());
        }
    }
}

/// Among sixty small things the number of rays and the size of the mask of the default are nearly as good as the best
/// there is, and more is never worse.
#[test]
fn the_default_is_fine_enough() {
    for adapter in adapters() {
        let of = |rays, mask_pixels| {
            let settings = Shadow2dSettings {
                rays,
                mask_pixels,
                ..Shadow2dSettings::default()
            };
            let scene = |stage: &mut Stage| {
                plane(stage);
                stage.apply(|c| {
                    c.spawn_light_2d(Light2d::Point(lamp(-26.0, 26.0, soft(1.0))));
                    // A comb: many edges along the way.
                    for i in 0..60 {
                        let (x, y) = (f64::from(i % 10) * 6.0 - 27.0, f64::from(i / 10) * 9.0);
                        c.spawn_occluder_2d(wall(Vec2::splat(1.5), x, y - 24.0));
                    }
                });
            };
            shot(&adapter, 2, settings, scene).1
        };
        let Some(all) = of(4096, 1) else { continue };
        let off = |picture: &Picture| {
            let pairs = picture.0.iter().zip(&all.0);
            let sum: u64 = pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
            sum as f64 / (SIDE * SIDE * 3) as f64
        };
        let rays = [256, 512, 1024, 2048].map(|rays| (rays, off(&of(rays, 1).unwrap())));
        let pixels = [4, 3, 2].map(|pixels| (pixels, off(&of(1024, pixels).unwrap())));
        let default = Shadow2dSettings::default();
        println!("rays, pixels of a texel, and how far off, in bytes: {rays:?} {pixels:?}");
        assert_eq!(
            (default.rays, default.mask_pixels),
            (rays[2].0, pixels[2].0)
        );
        assert!(rays[2].1 < 5.0, "{rays:?}");
        assert!(rays.is_sorted_by(|a, b| a.1 > b.1), "{rays:?}");
        assert!(pixels.is_sorted_by(|a, b| a.1 > b.1), "{pixels:?}");
    }
}

/// A lamp that comes back after what stops light moved, or that no view saw meanwhile, has the shadows of now.
#[test]
fn lamps_that_were_away_have_new_shadows() {
    for adapter in adapters() {
        let one = Light2d::Point(lamp(0.0, 24.0, soft(1.0)));
        let dark = Light2d::Point(lamp(0.0, 24.0, None));
        let place = SpriteTransform::at(9.0, 2.0);
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        let (light, thing) = stage.apply(|c| {
            let thing = c.spawn_occluder_2d(wall(Vec2::splat(6.0), -9.0, 6.0));
            (c.spawn_light_2d(one), thing)
        });
        for _ in 0..3 {
            stage.frame();
        }
        stage.apply(|c| c.update_light_2d(light, dark));
        stage.frame();
        stage.apply(|c| c.set_occluder_2d_transform(thing, place));
        stage.frame();
        stage.apply(|c| c.update_light_2d(light, one));
        for _ in 0..60 {
            stage.frame();
        }
        let again = stage.picture();
        let (_, fresh) = shot(&adapter, 2, Shadow2dSettings::default(), |stage| {
            plane(stage);
            stage.apply(|c| {
                c.spawn_occluder_2d(Occluder2d {
                    transform: place,
                    ..wall(Vec2::splat(6.0), 0.0, 0.0)
                });
                c.spawn_light_2d(one);
            });
        });
        assert!(same(&again, &fresh));
    }
}

/// The same with a sprite: that something else changes after it hides none of its moves.
#[test]
fn a_sprite_that_moved_in_the_dark_leaves_no_ghost() {
    for adapter in adapters() {
        let one = Light2d::Point(lamp(0.0, 24.0, soft(1.0)));
        let dark = Light2d::Point(lamp(0.0, 24.0, None));
        let place = SpriteTransform::at(9.0, 2.0);
        let sprite = |casts_shadow| Sprite {
            casts_shadow,
            ..Sprite::new(None, Vec2::splat(6.0))
        };
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        let (light, thing, other) = stage.apply(|c| {
            let thing = c.spawn_sprite(sprite(true).with_transform(SpriteTransform::at(-9.0, 6.0)));
            let other =
                c.spawn_sprite(sprite(false).with_transform(SpriteTransform::at(0.0, -9.0)));
            (c.spawn_light_2d(one), thing, other)
        });
        for _ in 0..3 {
            stage.frame();
        }
        stage.apply(|c| c.update_light_2d(light, dark));
        stage.frame();
        stage.apply(|c| c.set_sprite_transform(thing, place));
        stage.frame();
        stage.apply(|c| c.set_sprite_transform(other, SpriteTransform::at(3.0, -9.0)));
        stage.frame();
        stage.apply(|c| c.update_light_2d(light, one));
        assert_eq!(counts(&mut stage).drawn, 1);
        for _ in 0..60 {
            stage.frame();
        }
        let again = stage.picture();
        let (_, fresh) = shot(&adapter, 2, Shadow2dSettings::default(), |stage| {
            plane(stage);
            stage.apply(|c| {
                c.spawn_sprite(sprite(true).with_transform(place));
                c.spawn_sprite(sprite(false).with_transform(SpriteTransform::at(3.0, -9.0)));
                c.spawn_light_2d(one);
            });
        });
        assert!(same(&again, &fresh));
    }
}

/// Each level of quality is another one for 2D: how many lamps have shadows, and how fine they are.
#[test]
fn levels_of_quality_change_the_shadows() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        stage.apply(|c| {
            for i in 0..40 {
                let at = f32::from(i as u8) - 20.0;
                c.spawn_light_2d(Light2d::Point(PointLight2d {
                    intensity: 0.025,
                    ..lamp(at, 24.0, soft(1.0))
                }));
            }
            c.spawn_occluder_2d(wall(Vec2::new(8.0, 4.0), 0.0, 6.0));
        });
        let mut pictures = Vec::new();
        // What stops light is as fine with `High` as with `Medium`.
        let expected = [(4, 1), (8, 1), (16, 0), (32, 1)];
        for (level, (lights, drawn)) in QualityLevel::ALL.into_iter().zip(expected) {
            let settings = stage.renderer.quality_settings(level);
            stage.renderer.apply_settings(settings).unwrap();
            // The fields come in pieces (DECISIONS.md #254).
            let (mut masks, mut all) = (0, 0);
            let counted = loop {
                let counters = stage.frame().counters;
                masks += counters.shadows.masks;
                all += counters.shadows.drawn;
                if counters.work.waiting == 0 {
                    break counters.shadows;
                }
            };
            assert_eq!((counted.lights, all), (lights, drawn), "{level:?}");
            // One that comes moves the parts of others.
            assert!(masks >= lights, "{level:?}: {masks}");
            pictures.extend(stage.picture().map(|picture| picture.0));
        }
        for (i, picture) in pictures.iter().enumerate() {
            assert!(!pictures[..i].contains(picture), "{i}");
        }
    }
}

/// A global light has no shadow, nor have occluders on other layers. One whose place is not finite is named.
#[test]
fn global_light_has_no_shadow_and_layers_count() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        plane(&mut stage);
        stage.apply(|c| {
            c.spawn_light_2d(Light2d::Global(GlobalLight2d::default()));
            c.spawn_occluder_2d(Occluder2d {
                layers: RenderLayers(4),
                ..wall(Vec2::ONE, 0.0, 0.0)
            });
            c.spawn_occluder_2d(Occluder2d {
                transform: SpriteTransform::at(f64::NAN, 0.0),
                ..wall(Vec2::ONE, 0.0, 0.0)
            });
            let lamp = c.spawn_light_2d(Light2d::Point(lamp(0.0, 0.0, None)));
            c.despawn_light_2d(lamp);
        });
        let report = stage.any_frame();
        assert_eq!(report.counters.shadows, ShadowCounts::default());
        let skipped = report.warnings.iter().filter_map(|warning| match warning {
            RenderWarning::ContentSkipped { kind, count, .. } => Some((*kind, *count)),
            _ => None,
        });
        assert_eq!(skipped.collect::<Vec<_>>(), [("2D occluders", 1)]);
    }
}
