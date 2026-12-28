//! Lights on sprites, tile maps, panels, text and shapes, for the pictures, the budget and the window.
#![allow(dead_code)]

use std::error::Error;

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, RenderLayers, RenderTarget, SceneCommands, SpatialFrame,
    TextureId,
};
use pragma_renderer::d2::{
    Camera2d, Camera2dId, CameraSize, DirectionalLight2d, GlobalLight2d, Layer, LayerDesc,
    LayerSpace, Light2d, Occluder2d, PixelFit, PixelPerfect, PointLight2d, Polygon2d,
    Scene2dCommands, Shadow2d, Shape, ShapeBorder, ShapeForm, SpotLight2d, Sprite, SpriteBlend,
    SpriteFilter, SpriteId, SpriteOrder, SpriteTransform, TileMap,
};
use pragma_renderer::pragma_math::{DQuat, DVec2, DVec3, Vec2, Vec3};

use crate::{kinds, sprites};

type Res<T> = Result<T, Box<dyn Error>>;

/// Relief for a picture: what is bright stands out, by `depth` texels between black and white, and what is
/// transparent lies lowest. Cells of `cell` texels do not see their neighbours.
pub fn relief(picture: &ImageData, cell: (u32, u32), depth: f32) -> Res<ImageData> {
    let (width, height) = picture.extent();
    let lift = |x: u32, y: u32| {
        let at = (y * width + x) as usize * 4;
        match picture.bytes().get(at..at + 4) {
            Some(&[r, g, b, a]) => {
                let sum = u32::from(r) + u32::from(g) + u32::from(b);
                sum as f32 / 765.0 * f32::from(a) / 255.0 * depth
            }
            _ => 0.0,
        }
    };
    let mut bytes = Vec::new();
    for y in 0..height {
        for x in 0..width {
            // The next texels to both sides, within the cell.
            let around = |v: u32, cell: u32| {
                let first = v / cell * cell;
                (
                    v.saturating_sub(1).max(first),
                    (v + 1).min(first + cell - 1),
                )
            };
            let ((left, right), (up, down)) = (around(x, cell.0), around(y, cell.1));
            let normal = Vec3::new(
                (lift(left, y) - lift(right.min(width - 1), y)) * 0.5,
                (lift(x, down.min(height - 1)) - lift(x, up)) * 0.5,
                1.0,
            )
            .normalize_or(Vec3::Z);
            let byte = |v: f32| (128.0 + v * 127.0).round() as u8;
            bytes.extend([byte(normal.x), byte(normal.y), byte(normal.z), 255]);
        }
    }
    let format = ImageFormat::Rgba8Unorm;
    Ok(ImageData::new(format, width, height, bytes)?)
}

/// Of the sheet of figures, of the tiles and of the frame.
pub fn sheet_relief() -> Res<ImageData> {
    relief(&sprites::sheet()?, (16, 16), 5.0)
}

pub fn tile_relief() -> Res<ImageData> {
    relief(&kinds::tiles()?, (18, 18), 6.0)
}

pub fn frame_relief() -> Res<ImageData> {
    relief(&kinds::frame()?, (24, 24), 4.0)
}

fn view(target: RenderTarget, height: f32) -> Camera2d {
    Camera2d {
        size: CameraSize::Height(height),
        background: Some(LinearRgba::rgb(0.01, 0.012, 0.02)),
        ..Camera2d::new(target)
    }
}

pub fn global(color: LinearRgba) -> Light2d {
    Light2d::Global(GlobalLight2d {
        color,
        ..GlobalLight2d::default()
    })
}

pub fn lamp(x: f64, y: f64, color: LinearRgba, intensity: f32, range: f32) -> PointLight2d {
    PointLight2d {
        position: DVec2::new(x, y),
        height: 0.75,
        color,
        intensity,
        range,
        ..PointLight2d::default()
    }
}

const FIRE: LinearRgba = LinearRgba::rgb(1.0, 0.55, 0.2);
const NIGHT: LinearRgba = LinearRgba::rgb(0.05, 0.07, 0.14);

/// A wood at night with a fire, a lantern that shines of itself and one that is not lit, the beam of a
/// torch, and the Moon from the side.
pub fn figures(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    wood(c, target, false)
}

/// The same with shadows: of the trunks and the feet of figures, which are polygons, and of the lanterns.
pub fn figures_shadows(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    wood(c, target, true)
}

/// Those of a lamp so large.
fn soft(shadows: bool, radius: f32) -> Option<Shadow2d> {
    shadows.then(|| Shadow2d {
        radius,
        ..Shadow2d::default()
    })
}

fn wood(c: &mut SceneCommands, target: RenderTarget, shadows: bool) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 9.0));
    c.set_layer(
        Layer(0),
        LayerDesc {
            order: SpriteOrder::Y,
            ..LayerDesc::default()
        },
    );
    let sheet = sprites::atlas(c.add_texture(sprites::sheet()?));
    let normals = Some(c.add_texture(sheet_relief()?));
    for i in 0..13 * 10 {
        let _ = c.spawn_sprite(Sprite {
            layer: Layer(-1),
            normal_map: normals,
            filter: SpriteFilter::Nearest,
            blend: SpriteBlend::Opaque,
            transform: SpriteTransform::at(f64::from(i % 13) - 6.0, f64::from(i / 13) - 4.5),
            ..sheet.sprite(3, 16.0).ok_or("no picture")?
        });
    }
    for (i, (kind, x, y)) in (0u32..).zip([
        (1, -4.6, 0.8),
        (1, -2.4, 2.2),
        (2, -1.4, -1.4),
        (0, -3.0, -1.6),
        (1, 1.0, 1.6),
        (0, 1.6, -0.8),
        (2, 3.6, -2.4),
        (1, 4.6, 0.4),
        (0, 3.4, 1.0),
        (1, -5.0, -3.8),
    ]) {
        let _ = c.spawn_sprite(Sprite {
            normal_map: normals,
            pivot: Vec2::new(0.5, 0.0),
            filter: SpriteFilter::Nearest,
            // Relief turns with what is flipped.
            flip_x: i % 2 == 1,
            object: 801 + u64::from(i),
            transform: SpriteTransform::at(x, y),
            ..sheet.sprite(kind, 10.0).ok_or("no picture")?
        });
        if shadows {
            let ring = (0u8..12).map(|i| f32::from(i) * std::f32::consts::TAU / 12.0);
            let ring: Vec<_> = ring.map(|a| Vec2::new(a.cos(), a.sin() * 0.6)).collect();
            let size = if kind == 1 { 0.22 } else { 0.28 };
            let _ = c.spawn_occluder_2d(Occluder2d {
                transform: SpriteTransform::at(x, y + 0.12).with_scale(Vec2::splat(size)),
                ..Occluder2d::new(Polygon2d::new(&ring)?)
            });
        }
    }
    let disc = c.add_texture(sprites::disc(32, [255; 3])?);
    for (x, unlit, emission) in [(-0.6, false, 3.0), (0.4, true, 0.0), (1.4, false, 0.0)] {
        let _ = c.spawn_sprite(Sprite {
            unlit,
            emission,
            casts_shadow: shadows,
            color: LinearRgba::rgb(0.3, 0.2, 0.08),
            object: 820,
            transform: SpriteTransform::at(x, -3.6),
            ..Sprite::new(Some(disc), Vec2::splat(0.7))
        });
    }
    let _ = c.spawn_light_2d(global(NIGHT));
    let _ = c.spawn_light_2d(Light2d::Directional(DirectionalLight2d {
        direction: Vec3::new(1.0, -0.6, -0.6),
        color: LinearRgba::rgb(0.5, 0.65, 1.0),
        intensity: 0.25,
        shadows: shadows.then(|| Shadow2d {
            length: 1.6,
            ..Shadow2d::default()
        }),
        ..DirectionalLight2d::default()
    }));
    let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
        shadows: soft(shadows, 0.25),
        ..lamp(-2.2, -0.6, FIRE, 1.6, 4.0)
    }));
    let _ = c.spawn_light_2d(Light2d::Spot(SpotLight2d {
        lamp: PointLight2d {
            shadows: soft(shadows, 0.05),
            ..lamp(1.9, -0.2, LinearRgba::rgb(0.9, 1.0, 0.8), 6.0, 5.0)
        },
        direction: Vec2::new(1.0, 0.15),
        inner_angle: 0.25,
        outer_angle: 0.5,
    }));
    Ok(())
}

/// Ground and walls of tiles, a panel, text and shapes in the light of colored lamps. The text is in a layer
/// that another light is for; the lower panel lies over the picture and has none.
/// `shadows`: the walls, the panel, the letters and the shapes throw some.
fn things(c: &mut SceneCommands, shadows: bool) -> Res<()> {
    let sheet = c.add_texture(kinds::tiles()?);
    let normals = Some(c.add_texture(tile_relief()?));
    let ground = kinds::ground(40, 40)?;
    let mut map = TileMap::new(sheet, kinds::tile_set(), ground, Vec2::ONE);
    map.sprite.transform = SpriteTransform::at(-20.1, -20.3);
    map.sprite.normal_map = normals;
    map.sprite.layer = Layer(-2);
    let _ = c.spawn_sprite(map);
    let mut above = TileMap::new(sheet, kinds::tile_set(), kinds::walls(10, 6)?, Vec2::ONE);
    above.sprite.transform = SpriteTransform::at(-5.0, -3.0);
    above.sprite.normal_map = normals;
    above.sprite.object = 830;
    above.sprite.casts_shadow = shadows;
    let _ = c.spawn_sprite(above);
    let frame = c.add_texture(kinds::frame()?);
    let rim = Some(c.add_texture(frame_relief()?));
    let mut panel = kinds::panel(frame, Vec2::new(4.6, 1.5), 1.0 / 16.0);
    panel.sprite.transform = SpriteTransform::at(1.4, 1.7);
    panel.sprite.normal_map = rim;
    panel.sprite.object = 831;
    panel.sprite.casts_shadow = shadows;
    let mut below = panel;
    let _ = c.spawn_sprite(panel);
    below.sprite.transform = SpriteTransform::at(2.2, -2.2);
    below.sprite.layer = sprites::HUD;
    let _ = c.spawn_sprite(below);
    let atlas = c.add_texture(kinds::letters(true)?);
    let mut words = kinds::text(atlas, "LAMP", 0.8);
    words.sprite.transform = SpriteTransform::at(-0.2, 1.35);
    words.sprite.layer = Layer(1);
    words.sprite.object = 832;
    words.sprite.casts_shadow = shadows;
    let _ = c.spawn_sprite(words);
    for (i, x) in (0u8..4).zip([-3.6, -2.5, -1.4, -0.3]) {
        let mut shape = Shape::new(if i % 2 == 0 {
            ShapeForm::Circle { radius: 0.42 }
        } else {
            ShapeForm::Rectangle {
                size: Vec2::splat(0.8),
                radii: [0.2; 4],
            }
        });
        shape.fill = LinearRgba::rgb(0.8, 0.8, 0.75);
        shape.border = Some(ShapeBorder {
            width: 0.12,
            color: LinearRgba::rgb(0.5, 0.1, 0.05),
        });
        shape.sprite.transform = SpriteTransform::at(x, -2.2);
        shape.sprite.unlit = i == 3;
        shape.sprite.emission = if i == 2 { 0.6 } else { 0.0 };
        shape.sprite.object = 833;
        shape.sprite.casts_shadow = shadows;
        let _ = c.spawn_sprite(shape);
    }
    let (world, words) = (RenderLayers(1), RenderLayers(2));
    for (layer, light_layers) in [(-2, world), (0, world), (1, words)] {
        c.set_layer(
            Layer(layer),
            LayerDesc {
                light_layers,
                ..LayerDesc::default()
            },
        );
    }
    c.set_layer(
        sprites::HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
    let _ = c.spawn_light_2d(global(NIGHT));
    let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
        light_layers: words,
        height: 0.6,
        ..lamp(-0.2, 1.6, LinearRgba::rgb(0.3, 1.0, 0.6), 1.5, 4.0)
    }));
    for (x, y, color) in [
        (-2.6, 0.4, FIRE),
        (2.0, 0.2, LinearRgba::rgb(0.25, 0.5, 1.0)),
        (-1.3, -2.0, LinearRgba::rgb(1.0, 0.9, 0.8)),
    ] {
        let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
            light_layers: world,
            shadows: soft(shadows, 0.12),
            ..lamp(x, y, color, 1.4, 3.5)
        }));
    }
    Ok(())
}

pub fn mixed(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    turned(c, target, false)
}

pub fn mixed_shadows(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    turned(c, target, true)
}

fn turned(c: &mut SceneCommands, target: RenderTarget, shadows: bool) -> Res<()> {
    let _ = c.spawn_camera_2d(Camera2d {
        rotation: 0.12,
        ..view(target, 6.4)
    });
    things(c, shadows)
}

/// The same in big pixels, each with one light.
pub fn pixels(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    big_pixels(c, target, false)
}

pub fn pixels_shadows(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    big_pixels(c, target, true)
}

fn big_pixels(c: &mut SceneCommands, target: RenderTarget, shadows: bool) -> Res<()> {
    let mut camera = view(target, 5.625);
    camera.position = DVec2::new(0.33, 0.21);
    camera.pixel_perfect = Some(PixelPerfect {
        fit: PixelFit::Letterbox,
        ..PixelPerfect::new(160, 90)
    });
    let _ = c.spawn_camera_2d(camera);
    things(c, shadows)
}

/// In a 3D scene and in its light: trees, figures, a carpet of tiles and a sign with text, with relief. The
/// tree on the right turns away from the camera and shows its back.
pub fn composition(c: &mut SceneCommands) -> Res<()> {
    let world = LayerDesc {
        scene_lights: true,
        luminance: 100.0,
        ..LayerDesc::default()
    };
    c.set_layer(Layer(0), world);
    let sheet = sprites::atlas(c.add_texture(sprites::sheet()?));
    let normals = Some(c.add_texture(sheet_relief()?));
    let mut place = |at: [f64; 3], rotation: DQuat| {
        c.add_spatial_frame(SpatialFrame::new(DVec3::from_array(at), rotation))
    };
    let turned = DQuat::from_rotation_y;
    let flat = DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2);
    let mut stands = Vec::new();
    for (kind, at, turn, scale) in [
        (1, [-6.4, 0.0, -2.0], 0.3, 4.0),
        (1, [5.4, 0.0, -1.6], 2.9, 4.0),
        (0, [-1.7, 0.0, 2.6], 0.0, 9.0),
        (0, [5.6, 0.0, 2.6], -0.5, 9.0),
        (2, [1.9, 0.0, 3.0], 0.2, 14.0),
    ] {
        stands.push((kind, place(at, turned(turn)), scale));
    }
    let carpet = place([-3.0, 0.02, 1.0], flat);
    let sign = place([2.6, 2.6, -1.8], turned(-0.3));
    for ((kind, frame, scale), object) in stands.into_iter().zip(841..) {
        let _ = c.spawn_sprite(Sprite {
            pivot: Vec2::new(0.5, 0.0),
            filter: SpriteFilter::Nearest,
            normal_map: normals,
            frame: Some(frame),
            object,
            ..sheet.sprite(kind, scale).ok_or("no picture")?
        });
    }
    let tiles = c.add_texture(kinds::tiles()?);
    let mut map = TileMap::new(tiles, kinds::tile_set(), kinds::ground(7, 4)?, Vec2::ONE);
    map.sprite.normal_map = Some(c.add_texture(tile_relief()?));
    map.sprite.frame = Some(carpet);
    map.sprite.object = 850;
    let _ = c.spawn_sprite(map);
    let frame = c.add_texture(kinds::frame()?);
    let mut board = kinds::panel(frame, Vec2::new(4.4, 1.6), 0.05);
    board.sprite.normal_map = Some(c.add_texture(frame_relief()?));
    board.sprite.frame = Some(sign);
    board.sprite.object = 851;
    let _ = c.spawn_sprite(board);
    let atlas = c.add_texture(kinds::letters(true)?);
    let mut words = kinds::text(atlas, "TEAPOT", 0.7);
    words.sprite.frame = Some(sign);
    words.sprite.transform = SpriteTransform::at(-1.9, -0.35);
    words.sprite.object = 852;
    let _ = c.spawn_sprite(words);
    Ok(())
}

// For measurements.

/// `count` lamps spread over what a camera sees that is `height` high, each with about the same share of it,
/// and a dim light everywhere. `lamps` large ones reach across their neighbours.
pub fn spread(c: &mut SceneCommands, count: u32, height: f64) {
    let _ = c.spawn_light_2d(global(NIGHT));
    let columns = (f64::from(count) * 16.0 / 9.0).sqrt().ceil().max(1.0);
    let step = height * 16.0 / 9.0 / columns;
    let rows = (f64::from(count) / columns).ceil();
    for i in 0..count {
        let n = f64::from(i);
        let row = (n / columns).floor();
        let part = |k: u32| (i * k % 7) as f32 / 7.0;
        let color = LinearRgba::rgb(0.4 + part(3), 0.4 + part(5), 0.3 + part(2));
        let x = (n - row * columns - (columns - 1.0) * 0.5) * step;
        let y = (row - (rows - 1.0) * 0.5) * step;
        let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
            height: (step * 0.3) as f32,
            ..lamp(x, y, color, 1.0, (step * 1.2) as f32)
        }));
    }
}

/// Sprites, and where they are.
pub type Figures = Vec<(SpriteId, SpriteTransform)>;

/// A place for figures: ground and walls of tiles, 54 units high, `figures` that walk about, and `count` lamps that
/// each reach a third of the picture. With `shadows` the walls and the figures throw some.
pub fn yard(
    c: &mut SceneCommands,
    target: RenderTarget,
    (count, figures): (u32, u32),
    shadows: bool,
) -> Res<(Camera2dId, Camera2d, Figures)> {
    let camera = view(target, 54.0);
    let id = c.spawn_camera_2d(camera);
    let sheet = c.add_texture(kinds::tiles()?);
    let normals = Some(c.add_texture(tile_relief()?));
    let maps = [(-1, kinds::ground(128, 80)?), (0, kinds::walls(128, 80)?)];
    for (layer, tiles) in maps {
        let mut map = TileMap::new(sheet, kinds::tile_set(), tiles, Vec2::ONE);
        map.sprite.transform = SpriteTransform::at(-64.0, -40.0);
        map.sprite.normal_map = normals;
        map.sprite.layer = Layer(layer);
        map.sprite.casts_shadow = shadows && layer == 0;
        let _ = c.spawn_sprite(map);
    }
    let sheet = sprites::atlas(c.add_texture(sprites::sheet()?));
    let normals = Some(c.add_texture(sheet_relief()?));
    let mut all = Vec::new();
    for i in 0..figures {
        let place = |k: u32| f64::from(i * k % 101) / 101.0 - 0.5;
        let transform = SpriteTransform::at(place(37) * 92.0, place(23) * 50.0);
        let id = c.spawn_sprite(Sprite {
            normal_map: normals,
            layer: Layer(1),
            casts_shadow: shadows,
            transform,
            ..sheet.sprite(i % 3, 8.0).ok_or("no picture")?
        });
        all.push((id, transform));
    }
    let _ = c.spawn_light_2d(global(NIGHT));
    for i in 0..count {
        let place = |k: u32| f64::from((i * k + 11) % 97) / 97.0 - 0.5;
        let part = |k: u32| (i * k % 7) as f32 / 7.0;
        let color = LinearRgba::rgb(0.4 + part(3), 0.4 + part(5), 0.3 + part(2));
        let _ = c.spawn_light_2d(Light2d::Point(PointLight2d {
            height: 6.0,
            shadows: soft(shadows, 0.5),
            ..lamp(place(41) * 90.0, place(29) * 48.0, color, 1.0, 18.0)
        }));
    }
    Ok((id, camera, all))
}

/// Relief for all sprites of [`sprites::crowd`].
pub fn crowd_relief(c: &mut SceneCommands) -> Res<TextureId> {
    Ok(c.add_texture(sheet_relief()?))
}
