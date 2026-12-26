//! Light on what is in the layers (DECISIONS.md #162 to #168): as bright as the formulas say, whatever the
//! tiles, the view and the kind, and nothing changed where there is none.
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

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use pragma_renderer::core::{
    FrameReport, ImageData, ImageFormat, LinearRgba, RenderFeature, RenderLayers, RenderResolution,
    RenderSettings, RenderWarning, SceneCommands, SpatialFrame, TextureId, Tonemapping,
};
use pragma_renderer::d2::{
    Borders, Camera2d, CameraSize, DirectionalLight2d, Drawable, GlobalLight2d, Glyph, GlyphAtlas,
    Layer, LayerDesc, LayerSpace, Light2d, Light2dSettings, NineSlice, PixelPerfect, PointLight2d,
    Scene2d, Scene2dCommands, Shape, ShapeForm, SpotLight2d, Sprite, SpriteBlend, SpriteFilter,
    SpriteTransform, TexelRect, Text, Tile, TileMap, TileSet, Tiles,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Environment, Exposure, Light, PointLight, QualityStates,
    Scene3d, Scene3dCommands, Sky, SpotLight,
};
use pragma_renderer::pragma_math::{DQuat, DVec2, DVec3, Rect, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi};
use stage::{Picture, SIDE, Stage, adapters, near};

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 44) as f32 / (1 << 20) as f32
    }
    fn within(&mut self, reach: f32) -> f32 {
        (self.unit() * 2.0 - 1.0) * reach
    }
    fn color(&mut self) -> LinearRgba {
        LinearRgba::rgb(self.unit(), self.unit(), self.unit())
    }
}

fn dark(camera: Camera2d) -> Camera2d {
    Camera2d {
        background: Some(LinearRgba::BLACK),
        ..camera
    }
}

fn image(width: u32, height: u32, texel: impl Fn(u32, u32) -> [u8; 4]) -> ImageData {
    let bytes = (0..width * height)
        .flat_map(|i| texel(i % width, i / width))
        .collect();
    ImageData::new(ImageFormat::Rgba8Unorm, width, height, bytes).unwrap()
}

fn global(level: f32) -> Light2d {
    Light2d::Global(GlobalLight2d {
        intensity: level,
        ..GlobalLight2d::default()
    })
}

fn skipped(report: &FrameReport) -> Vec<(&'static str, u32)> {
    let skipped = |warning: &RenderWarning| match warning {
        RenderWarning::ContentSkipped { kind, count, .. } => Some((*kind, *count)),
        _ => None,
    };
    report.warnings.iter().filter_map(skipped).collect()
}

fn vec(color: LinearRgba) -> Vec3 {
    Vec3::new(color.r, color.g, color.b)
}

const CUTOFF: f32 = 1.0 / 256.0;

/// What a light in the world gives to a place of the plane with this normal: the formulas of #163, written
/// down once more.
fn given(light: &Light2d, at: DVec2, normal: Vec3) -> Vec3 {
    let lamp = |lamp: &PointLight2d| {
        let to = (lamp.position - at).as_vec2();
        let flat = to.length();
        let brightest = vec(lamp.color).max_element() * lamp.intensity;
        let reach = (lamp.height * (brightest / CUTOFF).sqrt()).min(lamp.range);
        let window = (1.0 - (flat / reach).powi(4)).max(0.0).powi(2);
        let to = to.extend(lamp.height);
        let falls = lamp.height * lamp.height / to.length_squared();
        let facing = normal.dot(to.normalize_or(Vec3::Z)).max(0.0);
        vec(lamp.color) * lamp.intensity * window * falls * facing
    };
    match light {
        Light2d::Global(light) => vec(light.color) * light.intensity,
        Light2d::Directional(light) => {
            let facing = normal.dot(-light.direction.normalize_or(Vec3::Z)).max(0.0);
            vec(light.color) * light.intensity * facing
        }
        Light2d::Point(light) => lamp(light),
        Light2d::Spot(spot) => {
            let away = (at - spot.lamp.position).as_vec2().normalize_or(Vec2::X);
            let cos = away.dot(spot.direction.normalize_or(Vec2::X));
            let (inner, outer) = (spot.inner_angle.cos(), spot.outer_angle.cos());
            let part = ((cos - outer) / (inner - outer)).clamp(0.0, 1.0).powi(2);
            lamp(&spot.lamp) * part
        }
        _ => panic!("a new light"),
    }
}

fn some_light(dice: &mut Dice, i: u32, reach: f32) -> Light2d {
    let lamp = PointLight2d {
        position: DVec2::new(dice.within(reach).into(), dice.within(reach).into()),
        height: 0.5 + dice.unit() * 3.0,
        color: dice.color(),
        intensity: 0.2 + dice.unit() * 0.6,
        range: if i.is_multiple_of(3) {
            f32::INFINITY
        } else {
            2.0 + dice.unit() * 6.0
        },
        ..PointLight2d::default()
    };
    if i.is_multiple_of(2) {
        return Light2d::Point(lamp);
    }
    let outer = 0.2 + dice.unit() * (PI - 0.3);
    let turn = dice.unit() * TAU;
    Light2d::Spot(SpotLight2d {
        lamp,
        direction: Vec2::new(turn.cos(), turn.sin()) * 3.0,
        inner_angle: outer * 0.5,
        outer_angle: outer,
    })
}

/// Compares every pixel with what `right` gives for its place, in linear light.
#[track_caller]
fn every_pixel(picture: &Picture, right: impl Fn(u32, u32) -> Vec3) {
    for y in 0..SIDE {
        for x in 0..SIDE {
            let light = right(x, y);
            near(picture.at(x, y), [light.x, light.y, light.z]);
        }
    }
}

/// Random lights of all kinds on a white plane, for turned cameras of any zoom, with few and many tiles:
/// each pixel has what the formulas say. With pixel-perfect, lamps are on corners of whole pixels, and
/// each big pixel has one light.
#[test]
fn light_is_what_the_formulas_say() {
    for adapter in adapters() {
        let mut dice = Dice(0x2d11_6874);
        for round in 0..12 {
            let mut stage = Stage::flat(&adapter);
            let mut settings = RenderSettings::default();
            settings.set(Light2dSettings {
                tiles: [[1, 1], [32, 18], [7, 13]][round % 3],
                ..Light2dSettings::default()
            });
            stage.renderer.apply_settings(settings).unwrap();
            let whole = round % 4 == 3;
            let zoom = if whole { 4.0 } else { 3.0 + dice.unit() * 6.0 };
            let turn = if whole { 0.0 } else { dice.within(PI) };
            // Far away, where numbers of 32 bits have no room for pixels.
            let middle = DVec2::new(4.0e7, -3.0e7) + DVec2::new(dice.within(1.0).into(), 0.0);
            let middle = if whole { middle.floor() } else { middle };
            let camera = Camera2d {
                position: middle,
                rotation: turn,
                size: CameraSize::PixelsPerUnit(if whole { 1.0 } else { zoom }),
                pixel_perfect: whole.then(|| PixelPerfect::new(SIDE / 4, SIDE / 4)),
                ..dark(stage.camera())
            };
            let mut lights: Vec<_> = (0..12).map(|i| some_light(&mut dice, i, 8.0)).collect();
            lights.push(global(0.05));
            lights.push(Light2d::Directional(DirectionalLight2d {
                direction: Vec3::new(1.0, 0.4, -0.7),
                color: dice.color(),
                intensity: 0.2,
                ..DirectionalLight2d::default()
            }));
            for light in &mut lights {
                let lamp = match light {
                    Light2d::Point(lamp) => lamp,
                    Light2d::Spot(spot) => &mut spot.lamp,
                    _ => continue,
                };
                lamp.position += middle;
            }
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let plane = Sprite::new(None, Vec2::splat(400.0));
                let _ =
                    c.spawn_sprite(plane.with_transform(SpriteTransform::at(middle.x, middle.y)));
                for light in &lights {
                    let _ = c.spawn_light_2d(*light);
                }
            });
            let report = stage.frame();
            assert!(report.counters.lights.visible > 0);
            let Some(picture) = stage.picture() else {
                continue;
            };
            let place = |x: f32, y: f32| {
                let half = SIDE as f32 / 2.0;
                let at = Vec2::new(x - half, half - y) / zoom;
                let (sin, cos) = turn.sin_cos();
                middle + Vec2::new(at.x * cos - at.y * sin, at.x * sin + at.y * cos).as_dvec2()
            };
            if whole {
                for light in &mut lights {
                    let lamp = match light {
                        Light2d::Point(lamp) => lamp,
                        Light2d::Spot(spot) => &mut spot.lamp,
                        _ => continue,
                    };
                    // To the nearest corner, a half to the right and down.
                    let at = lamp.position - middle;
                    lamp.position = middle
                        + DVec2::new((at.x + 0.515_625).floor(), -(0.515_625 - at.y).floor());
                }
            }
            every_pixel(&picture, |x, y| {
                let at = if whole {
                    place((x / 4 * 4 + 2) as f32, (y / 4 * 4 + 2) as f32)
                } else {
                    place(x as f32 + 0.5, y as f32 + 0.5)
                };
                lights
                    .iter()
                    .fold(Vec3::ZERO, |sum, light| sum + given(light, at, Vec3::Z))
            });
        }
    }
}

/// Every kind, 24 pixels wide and white, with these maps.
fn kinds(c: &mut SceneCommands, maps: [Option<TextureId>; 2]) -> Vec<Drawable> {
    let plain = c.add_texture(image(8, 8, |_, _| [255; 4]));
    let tiles = Tiles::new(3, 3, vec![Tile::new(0); 9]).unwrap();
    let mut map = TileMap::new(plain, TileSet::new((8, 8), 1), tiles, Vec2::splat(8.0));
    map.sprite.pivot = Vec2::splat(0.5);
    let glyph = Glyph::new(
        Vec2::splat(-12.0),
        Vec2::splat(24.0),
        TexelRect::new(0, 0, 8, 8),
    );
    let form = ShapeForm::Rectangle {
        size: Vec2::splat(24.0),
        radii: [0.0; 4],
    };
    let mut all: Vec<Drawable> = vec![
        Sprite::new(Some(plain), Vec2::splat(24.0)).into(),
        NineSlice::new(plain, Vec2::splat(24.0), Borders::all(2), 1.0).into(),
        map.into(),
        Text::new(plain, GlyphAtlas::Coverage, [glyph]).into(),
        Shape::new(form).into(),
    ];
    for one in &mut all {
        let sprite = sprite_of(one);
        [sprite.normal_map, sprite.emission_map] = maps;
    }
    all
}

fn sprite_of(drawable: &mut Drawable) -> &mut Sprite {
    match drawable {
        Drawable::Sprite(sprite) => sprite,
        Drawable::NineSlice(slice) => &mut slice.sprite,
        Drawable::Text(text) => &mut text.sprite,
        Drawable::Shape(shape) => &mut shape.sprite,
        Drawable::TileMap(map) => &mut map.sprite,
        _ => panic!("a new kind"),
    }
}

/// Relief, turned with what has it: flipped, rotated, with a negative scale, and as a tile that lies any
/// way. Text and shapes are flat.
#[test]
fn relief_turns_with_its_sprite() {
    // Leans to the right and up.
    let slope = Vec3::new(75.0, 40.0, 0.0) / 127.0;
    let leaning = slope + Vec3::Z * (1.0 - slope.length_squared()).sqrt();
    let sun = Light2d::Directional(DirectionalLight2d {
        direction: Vec3::new(-0.8, 0.3, -1.0),
        ..DirectionalLight2d::default()
    });
    for adapter in adapters() {
        for case in 0..10 {
            let mut stage = Stage::flat(&adapter);
            let camera = dark(stage.camera());
            let places = [(-16.0, 16.0), (16.0, 16.0), (-16.0, -16.0)];
            let mut right = leaning;
            let (sin, cos) = 0.7f32.sin_cos();
            let quarter = |v: Vec3| Vec3::new(-v.y, v.x, v.z);
            let turned = |v: Vec3| Vec3::new(v.x * cos - v.y * sin, v.x * sin + v.y * cos, v.z);
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let _ = c.spawn_light_2d(sun);
                // Blue is not read.
                let map = c.add_texture(image(8, 8, |_, _| [128 + 75, 128 + 40, 9, 255]));
                for (mut one, (x, y)) in kinds(c, [Some(map), None]).into_iter().zip(places) {
                    let sprite = sprite_of(&mut one);
                    sprite.transform = SpriteTransform::at(x, y);
                    sprite.filter = [SpriteFilter::Nearest, SpriteFilter::Linear][case % 2];
                    match case {
                        2 => sprite.flip_x = true,
                        3 => sprite.flip_y = true,
                        4 => sprite.transform.scale.x = -1.0,
                        5 => sprite.transform.rotation = 0.7,
                        6 => {
                            sprite.transform.rotation = 0.7;
                            sprite.transform.scale.y = -1.0;
                        }
                        _ => {}
                    }
                    // A map does not use the flips of its sprite: its tiles lie the other way.
                    if case >= 7 && !matches!(one, Drawable::TileMap(_)) {
                        let sprite = sprite_of(&mut one);
                        sprite.transform.rotation = FRAC_PI_2;
                        sprite.flip_x = case == 8;
                        sprite.flip_y = case == 9;
                    } else if let (Drawable::TileMap(map), 2 | 3 | 7..) = (&mut one, case) {
                        let mut tile = Tile::new(0);
                        if matches!(case, 2 | 8) {
                            tile = tile.flipped_x();
                        }
                        if matches!(case, 3 | 9) {
                            tile = tile.flipped_y();
                        }
                        // Quarter turns go clockwise.
                        let turns = if case >= 7 { 3 } else { 0 };
                        map.tiles = Tiles::new(3, 3, vec![tile.turned(turns); 9])
                            .unwrap()
                            .into();
                    }
                    let _ = c.spawn_sprite(one);
                }
            });
            let mirror = |v: Vec3, x: f32, y: f32| Vec3::new(v.x * x, v.y * y, v.z);
            right = match case {
                2 | 4 => mirror(right, -1.0, 1.0),
                3 => mirror(right, 1.0, -1.0),
                5 => turned(right),
                6 => turned(mirror(right, 1.0, -1.0)),
                7 => quarter(right),
                8 => quarter(mirror(right, -1.0, 1.0)),
                9 => quarter(mirror(right, 1.0, -1.0)),
                _ => right,
            };
            stage.frame();
            let Some(picture) = stage.picture() else {
                continue;
            };
            let light = given(&sun, DVec2::ZERO, right);
            for (at, (x, y)) in places.into_iter().enumerate() {
                let seen = picture.at((32.0 + x) as u32, (32.0 - y) as u32);
                println!("case {case}, kind {at}");
                near(seen, [light.x; 3]);
            }
        }
    }
}

/// A map of normals lies as the picture does, texel for texel, whatever its own size.
#[test]
fn maps_lie_as_the_picture() {
    let sun = Light2d::Directional(DirectionalLight2d {
        direction: Vec3::new(-1.0, 0.0, -1.0),
        ..DirectionalLight2d::default()
    });
    for adapter in adapters() {
        for scale in [1, 2, 4] {
            for filter in [SpriteFilter::Nearest, SpriteFilter::Linear] {
                let mut stage = Stage::flat(&adapter);
                let camera = dark(stage.camera());
                stage.apply(|c| {
                    let _ = c.spawn_camera_2d(camera);
                    let _ = c.spawn_light_2d(sun);
                    let picture = c.add_texture(image(8, 8, |_, _| [255; 4]));
                    // Half of it leans, half shines.
                    let normals = c.add_texture(image(8 * scale, 8 * scale, |x, _| {
                        [if x < 4 * scale { 128 } else { 218 }, 128, 255, 255]
                    }));
                    let shining = c.add_texture(image(8 * scale, 8 * scale, |_, y| {
                        [if y < 4 * scale { 0 } else { 64 }, 0, 0, 255]
                    }));
                    let _ = c.spawn_sprite(Sprite {
                        normal_map: Some(normals),
                        emission_map: Some(shining),
                        emission: 0.5,
                        color: LinearRgba::rgb(0.25, 0.5, 0.5),
                        filter,
                        ..Sprite::new(Some(picture), Vec2::splat(64.0))
                    });
                });
                stage.frame();
                let Some(picture) = stage.picture() else {
                    continue;
                };
                let slope = 90.0f32 / 127.0;
                let leaning = Vec3::new(slope, 0.0, (1.0 - slope * slope).sqrt());
                for (x, y) in [(8, 8), (56, 8), (8, 56), (56, 56)] {
                    let normal = if x > 32 { leaning } else { Vec3::Z };
                    let light = given(&sun, DVec2::ZERO, normal).x;
                    let own = if y > 32 { 0.5 * 64.0 / 255.0 } else { 0.0 };
                    near(
                        picture.at(x, y),
                        [light * 0.25 + own, light * 0.5, light * 0.5],
                    );
                }
            }
        }
    }
}

/// Every kind takes the light, shines of itself, and does neither when it is unlit, added or multiplied.
#[test]
fn each_kind_is_lit() {
    for adapter in adapters() {
        for case in 0..6 {
            let mut stage = Stage::flat(&adapter);
            let camera = Camera2d {
                background: Some(LinearRgba::rgb(0.5, 0.5, 0.5)),
                ..stage.camera()
            };
            let places = [
                (-16.0, 16.0),
                (16.0, 16.0),
                (-16.0, -16.0),
                (16.0, -16.0),
                (0.0, 0.0),
            ];
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let _ = c.spawn_light_2d(global(0.25));
                for (mut one, (x, y)) in kinds(c, [None; 2]).into_iter().zip(places) {
                    let sprite = sprite_of(&mut one);
                    sprite.transform = SpriteTransform::at(x, y);
                    sprite.color = LinearRgba::rgb(0.4, 0.2, 0.0);
                    match case {
                        1 => sprite.emission = 0.5,
                        2 => {
                            sprite.emission = 0.5;
                            sprite.unlit = true;
                        }
                        3 => sprite.blend = SpriteBlend::Additive,
                        4 => sprite.blend = SpriteBlend::Multiply,
                        5 => sprite.color.a = 0.5,
                        _ => {}
                    }
                    let _ = c.spawn_sprite(one);
                }
            });
            stage.frame();
            let Some(picture) = stage.picture() else {
                continue;
            };
            let right = match case {
                0 => [0.1, 0.05, 0.0],
                1 => [0.3, 0.15, 0.0],
                2 => [0.4, 0.2, 0.0],
                3 => [0.9, 0.7, 0.5],
                4 => [0.2, 0.1, 0.0],
                _ => [0.3, 0.275, 0.25],
            };
            for (at, (x, y)) in places.into_iter().enumerate() {
                if case >= 3 && at == 4 {
                    // Over the others here.
                    continue;
                }
                println!("case {case}, kind {at}");
                // Away from the shape in the middle.
                let out = |v: f32| v + 6.0 * v.signum() * f32::from(u8::from(at < 4));
                near(
                    picture.at((32.0 + out(x as f32)) as u32, (32.0 - out(y as f32)) as u32),
                    right,
                );
            }
        }
    }
}

/// A layer changes only where there is a light for it, that its camera has; overlays never do. Ids do not
/// know of light at all.
#[test]
fn light_reaches_the_layers_it_is_for() {
    let two = RenderLayers(2);
    for adapter in adapters() {
        let mut pictures = Vec::new();
        for case in 0..8 {
            let mut stage = Stage::flat(&adapter);
            let camera = Camera2d {
                object_ids: true,
                layers: RenderLayers(1),
                ..dark(stage.camera())
            };
            let light = |layers, light_layers| {
                Light2d::Point(PointLight2d {
                    // Far from all there is.
                    position: DVec2::splat(1.0e4),
                    range: 1.0,
                    layers,
                    light_layers,
                    ..PointLight2d::default()
                })
            };
            let all = RenderLayers::ALL;
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let mut desc = LayerDesc::default();
                match case {
                    1 => drop(c.spawn_light_2d(light(two, all))),
                    2 => {
                        desc.light_layers = RenderLayers(1);
                        let _ = c.spawn_light_2d(light(all, two));
                    }
                    3 => {
                        desc.light_layers = RenderLayers::NONE;
                        let _ = c.spawn_light_2d(light(all, all));
                    }
                    4 | 5 => {
                        let id = c.spawn_light_2d(light(all, all));
                        if case == 5 {
                            c.despawn_light_2d(id);
                        }
                    }
                    6 => {
                        desc.scene_lights = true;
                    }
                    7 => {
                        desc.space = LayerSpace::Overlay;
                        let _ = c.spawn_light_2d(light(all, all));
                    }
                    _ => {}
                }
                c.set_layer(Layer(0), desc);
                for (i, mut one) in (0u32..).zip(kinds(c, [None; 2])) {
                    let sprite = sprite_of(&mut one);
                    sprite.transform = SpriteTransform::at(f64::from(i) * 9.0 - 18.0, 0.0);
                    sprite.color = LinearRgba::rgb(0.1 * i as f32, 0.5, 0.2);
                    sprite.object = 5 + u64::from(i);
                    let _ = c.spawn_sprite(one);
                }
            });
            stage.frame();
            let picks = stage.picks(&[(4, 32), (18, 32), (60, 32), (32, 2)]);
            if let Some(picture) = stage.picture() {
                assert_eq!(picks, [5, 6, 9, 0], "case {case}");
                pictures.push(picture.0);
            }
        }
        let Some((first, others)) = pictures.split_first() else {
            continue;
        };
        for (i, picture) in others.iter().enumerate() {
            let same = picture == first;
            assert_eq!(same, i != 3, "case {}", i + 1);
        }
        // In reach of nothing.
        assert!(others[3].chunks(4).all(|pixel| pixel[..3] == [0; 3]));
    }
}

/// Lights move with their frames, change while they are there, and go.
#[test]
fn lights_follow_what_they_are_on() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let far = DVec3::new(3.0e8, 0.0, 0.0);
        let (light, frame, lamp) = stage.apply(|c| {
            let _ = c.spawn_camera_2d(Camera2d {
                position: DVec2::new(far.x, far.y),
                ..camera
            });
            let white = Sprite::new(None, Vec2::splat(64.0));
            let _ = c.spawn_sprite(white.with_transform(SpriteTransform::at(far.x, far.y)));
            let frame = c.add_spatial_frame(SpatialFrame::new(far, DQuat::IDENTITY));
            let lamp = SpotLight2d {
                lamp: PointLight2d {
                    position: DVec2::new(10.0, 0.0),
                    height: 8.0,
                    frame: Some(frame),
                    ..PointLight2d::default()
                },
                direction: Vec2::X,
                ..SpotLight2d::default()
            };
            (c.spawn_light_2d(Light2d::Spot(lamp)), frame, lamp)
        });
        stage.frame();
        let lit = |stage: &mut Stage| {
            let picture = stage.picture()?;
            let places = [(50, 32), (32, 14), (32, 50), (14, 32)];
            Some(places.map(|(x, y)| picture.at(x, y)[0] > 100))
        };
        let of = |stage: &mut Stage, right: [bool; 4]| {
            if let Some(seen) = lit(stage) {
                assert_eq!(seen, right);
            }
        };
        of(&mut stage, [true, false, false, false]);
        // The frame turns: from the right to the top.
        stage.apply(|c| {
            let turned = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2);
            c.update_spatial_frame(frame, SpatialFrame::new(far, turned));
        });
        stage.frame();
        of(&mut stage, [false, true, false, false]);
        stage.apply(|c| {
            let direction = Vec2::NEG_X;
            c.update_light_2d(
                light,
                Light2d::Spot(SpotLight2d {
                    direction,
                    lamp: PointLight2d {
                        position: DVec2::new(-10.0, 0.0),
                        ..lamp.lamp
                    },
                    ..lamp
                }),
            );
        });
        stage.frame();
        of(&mut stage, [false, false, true, false]);
        stage.apply(|c| c.despawn_light_2d(light));
        stage.frame();
        of(&mut stage, [true; 4]);
        // Twice is reported.
        stage.apply(|c| c.despawn_light_2d(light));
        assert!(!stage.any_frame().warnings.is_empty());
    }
}

/// Each view has its own lights, in its own part of the target and of the plane.
#[test]
fn views_have_their_own_lights() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let half = SIDE as f32 / 2.0;
        let lamp = |x: f64, layers| PointLight2d {
            position: DVec2::new(x, 3.0),
            height: 6.0,
            range: 20.0,
            layers: RenderLayers(layers),
            ..PointLight2d::default()
        };
        let lamps = [lamp(100.0, 1), lamp(-100.0, 2)];
        stage.apply(|c| {
            for (i, at) in [(0u8, 95.0), (1, -103.0)] {
                let part =
                    Rect::from_min_size(Vec2::new(f32::from(i) * 0.5, 0.25), Vec2::new(0.5, 0.5));
                let _ = c.spawn_camera_2d(Camera2d {
                    position: DVec2::new(at, 0.0),
                    viewport: Some(part),
                    order: i.into(),
                    layers: RenderLayers(1 << i),
                    ..camera
                });
            }
            for lamp in lamps {
                let _ = c.spawn_light_2d(Light2d::Point(lamp));
            }
            let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(400.0)));
        });
        let report = stage.frame();
        assert_eq!(report.counters.lights.visible, 2);
        let Some(picture) = stage.picture() else {
            continue;
        };
        for y in 0..32u32 {
            for x in 0..SIDE {
                let (i, middle) = if x < 32 { (0, 95.0) } else { (1, -103.0) };
                let at = Vec2::new(
                    (x % 32) as f32 + 0.5 - half / 2.0,
                    half / 2.0 - y as f32 - 0.5,
                );
                let place = DVec2::new(middle, 0.0) + at.as_dvec2();
                let right = given(&Light2d::Point(lamps[i]), place, Vec3::Z);
                near(picture.at(x, y + 16), [right.x, right.y, right.z]);
            }
        }
    }
}

/// What makes no sense is left out, and told; limits hold.
#[test]
fn bad_lights_are_left_out() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let ids = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(64.0)));
            let point = PointLight2d::default();
            let lamp = |lamp| Light2d::Point(lamp);
            let bad = [
                lamp(PointLight2d {
                    height: 0.0,
                    ..point
                }),
                lamp(PointLight2d {
                    height: f32::NAN,
                    ..point
                }),
                lamp(PointLight2d {
                    range: f32::NAN,
                    ..point
                }),
                lamp(PointLight2d {
                    intensity: f32::INFINITY,
                    ..point
                }),
                lamp(PointLight2d {
                    position: DVec2::new(f64::NAN, 0.0),
                    ..point
                }),
                Light2d::Spot(SpotLight2d {
                    direction: Vec2::ZERO,
                    ..SpotLight2d::default()
                }),
                Light2d::Spot(SpotLight2d {
                    outer_angle: f32::NAN,
                    ..SpotLight2d::default()
                }),
                Light2d::Directional(DirectionalLight2d {
                    direction: Vec3::ZERO,
                    ..DirectionalLight2d::default()
                }),
                global(f32::NAN),
            ];
            bad.map(|light| c.spawn_light_2d(light))
        });
        // None of them is there, so nothing is lit.
        assert_eq!(skipped(&stage.any_frame()), [("2D lights", 9)]);
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [1.0; 3]);
        }
        // Odd, but they mean something: no light, or very much.
        stage.apply(|c| {
            for id in ids {
                c.despawn_light_2d(id);
            }
            let point = PointLight2d::default();
            for lamp in [
                PointLight2d {
                    height: 1.0e-30,
                    ..point
                },
                PointLight2d {
                    height: 1.0e30,
                    intensity: 1.0e-30,
                    ..point
                },
                PointLight2d {
                    intensity: -4.0,
                    ..point
                },
                PointLight2d {
                    range: -1.0,
                    ..point
                },
            ] {
                let _ = c.spawn_light_2d(Light2d::Point(lamp));
            }
        });
        stage.frame();
        if let Some(picture) = stage.picture() {
            near(picture.at(3, 3), [0.0; 3]);
        }
        // Too many: 16 suns, 64 lamps in a tile, 4096 in a view.
        stage.apply(|c| {
            for _ in 0..20 {
                let sun = DirectionalLight2d {
                    intensity: 1.0 / 32.0,
                    ..DirectionalLight2d::default()
                };
                let _ = c.spawn_light_2d(Light2d::Directional(sun));
            }
            for i in 0..5000 {
                let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
                    position: DVec2::new(f64::from(i % 10) - 5.0, 0.0),
                    range: 2.0,
                    intensity: 1.0e-2,
                    ..PointLight2d::default()
                }));
            }
        });
        let report = stage.any_frame();
        let told = skipped(&report);
        let of = |kind| told.iter().find(|(name, _)| *name == kind).map(|(_, n)| *n);
        assert_eq!(of("directional 2D light"), Some(4));
        assert!(of("2D light").is_some_and(|n| n >= 904), "{told:?}");
        assert_eq!(
            of("2D light in a full tile"),
            Some(report.counters.lights.overflow)
        );
        assert_eq!(report.counters.lights.visible, 4096);
        if let Some(picture) = stage.picture() {
            near(picture.at(3, 3), [0.5; 3]);
        }
        for bad in [
            Light2dSettings {
                light_cutoff: -1.0,
                ..Light2dSettings::default()
            },
            Light2dSettings {
                light_cutoff: f32::NAN,
                ..Light2dSettings::default()
            },
            Light2dSettings {
                tiles: [0, 4],
                ..Light2dSettings::default()
            },
            Light2dSettings {
                tiles: [u32::MAX, u32::MAX],
                ..Light2dSettings::default()
            },
            Light2dSettings {
                max_lights_per_tile: 0,
                ..Light2dSettings::default()
            },
            Light2dSettings {
                max_lights_per_tile: 256,
                ..Light2dSettings::default()
            },
        ] {
            let mut settings = RenderSettings::default();
            settings.set(bad);
            assert!(stage.renderer.apply_settings(settings).is_err(), "{bad:?}");
        }
    }
}

/// World sprites in the light of the 3D scene: the sun, the sky and lamps on the side that is seen, from any
/// direction; and as they are where their layer does not ask for it.
#[test]
fn world_sprites_take_the_light_of_the_scene() {
    let (zenith, ground) = (Vec3::new(0.1, 0.2, 0.3), Vec3::new(0.2, 0.1, 0.0));
    let color = |v: Vec3| LinearRgba::rgb(v.x, v.y, v.z);
    let sun = Vec3::new(0.3, -0.4, -1.0);
    for adapter in adapters() {
        for case in 0..8 {
            let mut stage = Stage::solid(&adapter);
            // From behind in every other one.
            let side = if case % 2 == 0 { 1.0f64 } else { -1.0 };
            let turn = if side > 0.0 {
                0.0
            } else {
                std::f64::consts::PI
            };
            let camera = Camera {
                position: DVec3::new(0.0, 0.0, 10.0 * side),
                rotation: DQuat::from_rotation_y(turn).as_quat(),
                exposure: Exposure::Linear(0.5),
                background: Background::Color(LinearRgba::BLACK),
                tonemapping: Tonemapping::None,
                ..Camera::new(stage.target())
            };
            let scene_lights = case < 6;
            let relief = matches!(case, 4 | 5);
            stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                c.set_layer(
                    Layer(0),
                    LayerDesc {
                        scene_lights,
                        ..LayerDesc::default()
                    },
                );
                c.set_environment(Environment {
                    sky: Sky {
                        zenith: color(zenith),
                        ground: color(ground),
                        ..Sky::default()
                    },
                    ..Environment::default()
                });
                if case < 2 || relief {
                    let _ = c.spawn_light(Light::Directional(DirectionalLight {
                        direction: sun,
                        illuminance: 3.0,
                        ..DirectionalLight::default()
                    }));
                }
                let lamp = PointLight {
                    position: DVec3::new(0.0, 0.0, 2.0 * side),
                    lumens: 16.0 * PI,
                    range: 5.0,
                    ..PointLight::default()
                };
                match case {
                    2 | 3 => drop(c.spawn_light(Light::Point(lamp))),
                    6 | 7 => {
                        let _ = c.spawn_light(Light::Spot(SpotLight {
                            position: lamp.position,
                            lumens: lamp.lumens,
                            ..SpotLight::default()
                        }));
                    }
                    _ => {}
                }
                let map = c.add_texture(image(4, 4, |_, _| [128 + 76, 128, 0, 255]));
                let _ = c.spawn_sprite(Sprite {
                    color: LinearRgba::rgb(0.5, 1.0, 1.0),
                    emission: 0.125,
                    normal_map: relief.then_some(map),
                    ..Sprite::new(None, Vec2::splat(40.0))
                });
            });
            stage.frame();
            let Some(picture) = stage.picture() else {
                continue;
            };
            println!("case {case}");
            let slope = 76.0f32 / 127.0;
            let normal = if relief {
                Vec3::new(slope, 0.0, (1.0 - slope * slope).sqrt() * side as f32)
            } else {
                Vec3::Z * side as f32
            };
            let mut light = ground.lerp(zenith, 0.5);
            match case {
                0 | 1 | 4 | 5 => {
                    light +=
                        Vec3::splat(3.0 / PI * normal.dot(-sun.normalize_or(Vec3::Z)).max(0.0));
                }
                _ => {
                    // 4 cd in 2 m, at half a pixel from the middle.
                    let window = (1.0 - (2.0f32 / 5.0).powi(4)).powi(2);
                    light += Vec3::splat(4.0 / 4.0 / PI * window);
                }
            }
            let right = if scene_lights {
                (light + 0.125) * Vec3::new(0.5, 1.0, 1.0) * 0.5
            } else {
                Vec3::new(0.5, 1.0, 1.0) * 0.5
            };
            near(picture.at(32, 32), [right.x, right.y, right.z]);
        }
    }
}

/// Sprites have all pixels of the view also where the 3D scene has fewer, and find the same lamps.
#[test]
fn lamps_of_the_scene_are_found_at_any_scale() {
    for adapter in adapters() {
        let pictures = [1.0, 0.5].map(|scale| {
            let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
            let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
            let features: Vec<Box<dyn RenderFeature>> = vec![
                Box::new(Scene3d::new().with_executor(&executor)),
                Box::new(Scene2d::new().unwrap()),
            ];
            let mut stage = Stage::with(&adapter, 2, features);
            let mut settings = RenderSettings::default();
            settings.set(if scale < 1.0 {
                RenderResolution::Scale(scale)
            } else {
                RenderResolution::Native
            });
            stage.renderer.apply_settings(settings).unwrap();
            let camera = Camera {
                position: DVec3::new(0.0, 0.0, 10.0),
                exposure: Exposure::Linear(1.0),
                background: Background::Color(LinearRgba::BLACK),
                tonemapping: Tonemapping::None,
                ..Camera::new(stage.target())
            };
            stage.apply(|c| {
                let _ = c.spawn_camera(camera);
                let desc = LayerDesc {
                    scene_lights: true,
                    ..LayerDesc::default()
                };
                c.set_layer(Layer(0), desc);
                let dark = LinearRgba::BLACK;
                c.set_environment(Environment {
                    sky: Sky {
                        zenith: dark,
                        horizon: dark,
                        ground: dark,
                    },
                    ..Environment::default()
                });
                for i in 0..36 {
                    let color = [(1.0, 0.2, 0.2), (0.2, 1.0, 0.2), (0.2, 0.2, 1.0)][i % 3];
                    let _ = c.spawn_light(Light::Point(PointLight {
                        position: DVec3::new(
                            (i % 6) as f64 * 2.0 - 5.0,
                            (i / 6) as f64 * 2.0 - 5.0,
                            1.0,
                        ),
                        color: LinearRgba::rgb(color.0, color.1, color.2),
                        lumens: 24.0,
                        range: 2.5,
                        ..PointLight::default()
                    }));
                }
                let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(40.0)));
            });
            // Until the pipelines for the other size are there.
            let size = if scale < 1.0 { SIDE / 2 } else { SIDE };
            let start = std::time::Instant::now();
            loop {
                stage.frame();
                let states = stage.renderer.frame_data::<QualityStates>().unwrap();
                if states
                    .cameras()
                    .all(|(_, drawn)| drawn.scene_size == (size, size))
                {
                    break;
                }
                assert!(start.elapsed().as_secs() < 60, "{states:?}");
            }
            stage.picture()
        });
        let [Some(full), Some(half)] = pictures else {
            continue;
        };
        for y in 3..SIDE - 3 {
            for x in 3..SIDE - 3 {
                let (a, b) = (full.at(x, y), half.at(x, y));
                let close = a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 14);
                assert!(close, "{x}, {y}: {a:?} and {b:?}");
            }
        }
        let bright = (0..SIDE)
            .filter(|x| full.at(*x, 32).iter().any(|v| *v > 90))
            .count();
        assert!(bright > 40, "{bright} pixels are lit");
    }
}

/// With the pipelines for light made ahead of time none is made when the first lamp is lit.
#[test]
fn light_can_be_made_ahead_of_time() {
    for adapter in adapters() {
        for ahead in [false, true] {
            let scene = Scene2d::new().unwrap();
            let scene = if ahead {
                scene.with_prewarmed_lights()
            } else {
                scene
            };
            let mut stage = Stage::with(&adapter, 2, vec![Box::new(scene)]);
            let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
            let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
            let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
            stage.renderer.prewarm(&keys, &executor).unwrap();
            let start = std::time::Instant::now();
            while stage.renderer.prewarm_progress(&keys).ready < keys.len() {
                assert_eq!(stage.renderer.prewarm_progress(&keys).failed, 0);
                assert!(start.elapsed().as_secs() < 90);
                stage.any_frame();
                std::thread::yield_now();
            }
            let camera = Camera2d {
                object_ids: true,
                ..dark(stage.camera())
            };
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let _ = c.spawn_light_2d(global(0.5));
                for one in kinds(c, [None; 2]) {
                    let _ = c.spawn_sprite(one);
                }
            });
            let report = stage.frame();
            assert_eq!(report.counters.pipeline_compiles == 0, ahead);
        }
    }
}
