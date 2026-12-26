//! Tile maps, 9-slices, text and shapes, with textures made in code, for the pictures, the budget and the
//! window.
#![allow(dead_code, clippy::indexing_slicing)]

use std::error::Error;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, RenderTarget, SceneCommands, SpatialFrame, TextureId,
};
use pragma_renderer::d2::{
    Borders, Camera2d, CameraSize, Glyph, GlyphAtlas, Layer, LayerDesc, LayerSpace, LineCap,
    NineSlice, PixelFit, PixelPerfect, Scene2dCommands, Shape, ShapeBorder, ShapeForm, SliceFill,
    Sprite, SpriteFilter, SpriteId, SpriteTransform, TexelRect, Text, TextOutline, TextShadow,
    Tile, TileAnimation, TileFrame, TileMap, TileSet, Tiles,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Vec2};

type Res<T> = Result<T, Box<dyn Error>>;

const OVER: Layer = Layer(1000);

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> LinearRgba {
    LinearRgba::new(r, g, b, a)
}

fn picture(
    format: ImageFormat,
    (width, height): (usize, usize),
    texel: impl Fn(usize, usize) -> [u8; 4],
) -> Res<ImageData> {
    let bytes = (0..width * height)
        .flat_map(|i| texel(i % width, i / width))
        .collect();
    let size = (u32::try_from(width)?, u32::try_from(height)?);
    Ok(ImageData::new(format, size.0, size.1, bytes)?)
}

// ---------------------------------------------------------------------------------------------------
// Letters: outlines of straight lines, and the distances to them.

/// Texels of a letter in its atlas, those of the field around it included.
const CELL: usize = 32;
/// Texels that the distances reach.
pub const RANGE: f32 = 8.0;
/// Units of the outlines for a letter's height, in texels of the atlas.
const EM: f32 = 22.0;
const LETTERS: &str = "PRAGMTIEXL0123 ";

/// Outlines in a square of 1, counterclockwise, holes clockwise.
fn outlines(letter: char) -> Vec<Vec<[f32; 2]>> {
    let one = |points: &[[f32; 2]]| vec![points.to_vec()];
    match letter {
        'P' => vec![
            vec![
                [0.1, 0.0],
                [0.3, 0.0],
                [0.3, 0.4],
                [0.65, 0.4],
                [0.8, 0.55],
                [0.8, 0.85],
                [0.65, 1.0],
                [0.1, 1.0],
            ],
            vec![[0.3, 0.58], [0.3, 0.82], [0.6, 0.82], [0.6, 0.58]],
        ],
        'R' => vec![
            vec![
                [0.1, 0.0],
                [0.3, 0.0],
                [0.3, 0.38],
                [0.42, 0.38],
                [0.62, 0.0],
                [0.85, 0.0],
                [0.62, 0.42],
                [0.8, 0.56],
                [0.8, 0.86],
                [0.65, 1.0],
                [0.1, 1.0],
            ],
            vec![[0.3, 0.58], [0.3, 0.82], [0.6, 0.82], [0.6, 0.58]],
        ],
        'A' => vec![
            vec![
                [0.0, 0.0],
                [0.21, 0.0],
                [0.28, 0.22],
                [0.62, 0.22],
                [0.69, 0.0],
                [0.9, 0.0],
                [0.56, 1.0],
                [0.34, 1.0],
            ],
            vec![[0.34, 0.4], [0.45, 0.74], [0.56, 0.4]],
        ],
        'G' => one(&[
            [0.25, 0.0],
            [0.8, 0.0],
            [0.8, 0.55],
            [0.45, 0.55],
            [0.45, 0.38],
            [0.6, 0.38],
            [0.6, 0.18],
            [0.3, 0.18],
            [0.3, 0.82],
            [0.8, 0.82],
            [0.8, 1.0],
            [0.25, 1.0],
            [0.1, 0.85],
            [0.1, 0.15],
        ]),
        'M' => one(&[
            [0.05, 0.0],
            [0.24, 0.0],
            [0.24, 0.62],
            [0.42, 0.25],
            [0.52, 0.25],
            [0.7, 0.62],
            [0.7, 0.0],
            [0.89, 0.0],
            [0.89, 1.0],
            [0.7, 1.0],
            [0.47, 0.54],
            [0.24, 1.0],
            [0.05, 1.0],
        ]),
        'T' => one(&[
            [0.35, 0.0],
            [0.55, 0.0],
            [0.55, 0.82],
            [0.85, 0.82],
            [0.85, 1.0],
            [0.05, 1.0],
            [0.05, 0.82],
            [0.35, 0.82],
        ]),
        'I' | '1' => one(&[[0.35, 0.0], [0.55, 0.0], [0.55, 1.0], [0.35, 1.0]]),
        'E' => one(&[
            [0.1, 0.0],
            [0.8, 0.0],
            [0.8, 0.18],
            [0.3, 0.18],
            [0.3, 0.42],
            [0.7, 0.42],
            [0.7, 0.58],
            [0.3, 0.58],
            [0.3, 0.82],
            [0.8, 0.82],
            [0.8, 1.0],
            [0.1, 1.0],
        ]),
        'X' => one(&[
            [0.05, 0.0],
            [0.28, 0.0],
            [0.45, 0.32],
            [0.62, 0.0],
            [0.85, 0.0],
            [0.57, 0.5],
            [0.85, 1.0],
            [0.62, 1.0],
            [0.45, 0.68],
            [0.28, 1.0],
            [0.05, 1.0],
            [0.33, 0.5],
        ]),
        'L' => one(&[
            [0.1, 0.0],
            [0.8, 0.0],
            [0.8, 0.18],
            [0.3, 0.18],
            [0.3, 1.0],
            [0.1, 1.0],
        ]),
        '0' => vec![
            vec![
                [0.25, 0.0],
                [0.65, 0.0],
                [0.8, 0.15],
                [0.8, 0.85],
                [0.65, 1.0],
                [0.25, 1.0],
                [0.1, 0.85],
                [0.1, 0.15],
            ],
            vec![[0.3, 0.18], [0.3, 0.82], [0.6, 0.82], [0.6, 0.18]],
        ],
        '2' => one(&[
            [0.1, 0.0],
            [0.8, 0.0],
            [0.8, 0.18],
            [0.36, 0.18],
            [0.8, 0.6],
            [0.8, 1.0],
            [0.1, 1.0],
            [0.1, 0.82],
            [0.6, 0.82],
            [0.6, 0.66],
            [0.1, 0.2],
        ]),
        '3' => one(&[
            [0.1, 0.0],
            [0.8, 0.0],
            [0.8, 1.0],
            [0.1, 1.0],
            [0.1, 0.82],
            [0.6, 0.82],
            [0.6, 0.59],
            [0.25, 0.59],
            [0.25, 0.41],
            [0.6, 0.41],
            [0.6, 0.18],
            [0.1, 0.18],
        ]),
        _ => Vec::new(),
    }
}

/// The distance from `p` to the line from `a` to `b`, positive on its left: to the end where it is past
/// one, and to the endless line for the value of a channel.
fn to_edge(p: Vec2, a: Vec2, b: Vec2) -> (f32, f32, f32) {
    let (way, from) = (b - a, p - a);
    let length = way.length();
    let along = from.dot(way) / (length * length);
    let side = (way.x * from.y - way.y * from.x) / length;
    let nearest = a + way * along.clamp(0.0, 1.0);
    let distance = p.distance(nearest);
    // How much it is before the edge, to choose among two that meet in the nearest corner.
    let before = if along > 0.0 && along < 1.0 {
        0.0
    } else {
        (from - way * along.clamp(0.0, 1.0)).dot(way).abs() / length
    };
    (distance, before, side)
}

/// The distances for each channel and in all, in texels.
fn distances(contours: &[Vec<[f32; 2]>], p: Vec2) -> [f32; 4] {
    // Each edge is in two channels, and two that meet have one in common.
    const CHANNELS: [[bool; 3]; 3] = [
        [true, true, false],
        [false, true, true],
        [true, false, true],
    ];
    let mut best = [(f32::INFINITY, f32::INFINITY, -RANGE); 4];
    for contour in contours {
        let count = contour.len();
        for i in 0..count {
            let at = |i: usize| Vec2::from_array(contour[i % count]) * EM;
            let found = to_edge(p, at(i), at(i + 1));
            // The last one must not have the color of the first.
            let color = if i + 1 == count && count % 3 == 1 {
                1
            } else {
                i % 3
            };
            for (channel, best) in best.iter_mut().enumerate() {
                let has = channel == 3 || CHANNELS[color][channel];
                let nearer =
                    found.0 < best.0 - 1e-3 || (found.0 < best.0 + 1e-3 && found.1 < best.1);
                if has && nearer {
                    *best = found;
                }
            }
        }
    }
    best.map(|(.., side)| side)
}

/// An atlas of distances (MSDF), or of coverage as it follows from them; `scale` texels for one of it.
pub fn letters(distance: bool) -> Res<ImageData> {
    let count = LETTERS.chars().count();
    let columns = 4;
    let rows = count.div_ceil(columns);
    let all: Vec<_> = LETTERS.chars().map(outlines).collect();
    let margin = (CELL as f32 - EM) * 0.5;
    picture(
        ImageFormat::Rgba8Unorm,
        (columns * CELL, rows * CELL),
        |x, y| {
            let contours = all
                .get(x / CELL + y / CELL * columns)
                .map_or(&[][..], |c| c);
            let p = Vec2::new(
                (x % CELL) as f32 + 0.5 - margin,
                CELL as f32 - (y % CELL) as f32 - 0.5 - margin,
            );
            let [r, g, b, a] = distances(contours, p);
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            if distance {
                let [r, g, b, a] = [r, g, b, a].map(|d| byte(0.5 + d / RANGE));
                [r, g, b, a]
            } else {
                [byte(0.5 + a), 0, 0, 255]
            }
        },
    )
}

/// The glyphs of `text`, whose letters are `height` units high, from the lower left corner of the first.
/// This is what whoever has the font does.
pub fn line(text: &str, height: f32) -> Vec<Glyph> {
    let unit = height / EM;
    let margin = (CELL as f32 - EM) * 0.5 * unit;
    let mut pen = 0.0;
    let mut glyphs = Vec::new();
    for letter in text.chars() {
        let Some(index) = LETTERS.chars().position(|other| other == letter) else {
            continue;
        };
        if letter != ' ' {
            let rect = TexelRect::new(
                (index % 4 * CELL) as u16,
                (index / 4 * CELL) as u16,
                CELL as u16,
                CELL as u16,
            );
            glyphs.push(Glyph::new(
                Vec2::new(pen - margin, -margin),
                Vec2::splat(CELL as f32 * unit),
                rect,
            ));
        }
        pen += height * 0.95;
    }
    glyphs
}

const DISTANCES: GlyphAtlas = GlyphAtlas::Distances {
    range: RANGE,
    alpha: true,
};

pub fn text(atlas: TextureId, content: &str, height: f32) -> Text {
    Text::new(atlas, DISTANCES, line(content, height))
}

// ---------------------------------------------------------------------------------------------------
// Tiles and frames.

/// Tiles of 16 by 16 texels, 8 in a row, with 2 texels between them and around in a color that must never
/// show: grass, water in 4 pictures, sand, a wall and an arrow with a red corner that shows how it lies.
pub fn tiles() -> Res<ImageData> {
    let side = 8 * 18 + 2;
    picture(ImageFormat::Rgba8UnormSrgb, (side, 20), |x, y| {
        let gap = |v: usize| v % 18 < 2;
        if gap(x) || gap(y) || y > 17 {
            return [255, 0, 255, 255];
        }
        let (tile, x, y) = (x / 18, x % 18 - 2, y % 18 - 2);
        let noise = (x * 7 + y * 13 + x * y) % 11;
        match tile {
            0 => [60, 130 + noise as u8 * 3, 60, 255],
            1..=4 => {
                let wave = (x + 2 * y + (tile - 1) * 4) % 16;
                let light = if wave < 3 { 70 } else { 0 };
                [40 + light, 90 + light, 190 + light / 2, 255]
            }
            5 => [210, 190 - noise as u8 * 2, 130, 255],
            6 => match y % 8 == 7 || (x + y / 8 * 4) % 8 == 7 {
                true => [80, 70, 70, 255],
                false => [150, 110, 100, 255],
            },
            _ => {
                let shaft = (7..9).contains(&x) && y > 2;
                let head = y < 8 && x + 1 >= 8 - y.min(7) && x <= 7 + y;
                match (x > 11 && y < 4, shaft || (head && y > 2)) {
                    (true, _) => [220, 40, 40, 255],
                    (_, true) => [250, 240, 200, 255],
                    _ => [0, 0, 0, 0],
                }
            }
        }
    })
}

pub fn tile_set() -> TileSet {
    let frames = (1..=4)
        .map(|tile| TileFrame {
            tile,
            seconds: 0.25,
        })
        .collect();
    TileSet {
        margin: 2,
        spacing: 2,
        animations: Arc::from([TileAnimation { tile: 1, frames }]),
        ..TileSet::new((16, 16), 8)
    }
}

/// Which tile of the ground is at a place of an endless land.
fn land(x: u32, y: u32) -> Tile {
    let (a, b) = (x as f32 * 0.13, y as f32 * 0.11);
    let height = (a + (b * 1.7).sin()).sin() + (b - (a * 0.6).cos()).cos();
    match height {
        h if h < -0.7 => Tile::new(1),
        h if h < -0.4 => Tile::new(5),
        _ => Tile::new(0).turned(((x * 31 + y * 17) % 4) as u8),
    }
}

pub fn ground(width: u32, height: u32) -> Res<Tiles> {
    let tiles = (0..height)
        .flat_map(|y| (0..width).map(move |x| land(x, y)))
        .collect();
    Ok(Tiles::new(width, height, tiles)?)
}

/// A map over another: walls here and there, and all ways an arrow can lie.
pub fn walls(width: u32, height: u32) -> Res<Tiles> {
    let arrow = Tile::new(7);
    let tiles = (0..height).flat_map(|y| {
        (0..width).map(move |x| match (x, y) {
            (1..=4, 1) => arrow.turned(x as u8 - 1),
            (1..=4, 2) => arrow.flipped_x().turned(x as u8 - 1),
            (1..=4, 3) => arrow.turned(x as u8 - 1).flipped_y(),
            _ if (x + 3) % 7 == 0 && y % 5 != 1 => Tile::new(6),
            _ => Tile::EMPTY,
        })
    });
    Ok(Tiles::new(width, height, tiles.collect())?)
}

/// A frame of 24 by 24 texels: round corners of 8, a line with dots, a field with a checker.
pub fn frame() -> Res<ImageData> {
    picture(ImageFormat::Rgba8UnormSrgb, (24, 24), |x, y| {
        let from = |v: usize| (8.0 - v as f32 - 0.5).max(v as f32 + 0.5 - 16.0).max(0.0);
        let out = from(x).hypot(from(y));
        let (edge, dot) = (x.min(23 - x).min(y.min(23 - y)), (x + y) % 4 < 2);
        if out > 8.0 {
            [0, 0, 0, 0]
        } else if edge < 2 || out > 6.0 {
            [230, 200, 120, 255]
        } else if edge < 5 && dot {
            [190, 90, 60, 255]
        } else if (x / 4 + y / 4) % 2 == 0 {
            [50, 60, 90, 255]
        } else {
            [60, 72, 108, 255]
        }
    })
}

pub fn panel(texture: TextureId, size: Vec2, unit: f32) -> NineSlice {
    NineSlice::new(texture, size, Borders::all(8), unit)
}

// ---------------------------------------------------------------------------------------------------
// Scenes.

fn view(target: RenderTarget, height: f32) -> Camera2d {
    Camera2d {
        size: CameraSize::Height(height),
        background: Some(LinearRgba::rgb(0.12, 0.16, 0.22)),
        ..Camera2d::new(target)
    }
}

fn at(x: f64, y: f64) -> SpriteTransform {
    SpriteTransform::at(x, y)
}

fn over(c: &mut SceneCommands) {
    c.set_layer(
        OVER,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
}

/// Three maps over each other with a sprite between them, at a zoom at which texels are no whole number
/// of pixels, and one in a frame of its own that is turned.
pub fn maps(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let mut camera = view(target, 13.3);
    camera.position = [0.37, -0.21].into();
    let _ = c.spawn_camera_2d(camera);
    let sheet = c.add_texture(tiles()?);
    let set = tile_set();
    let put = |tiles, x, y, layer, object| {
        let mut map = TileMap::new(sheet, set.clone(), tiles, Vec2::ONE);
        map.sprite.transform = at(x, y);
        map.sprite.layer = Layer(layer);
        map.sprite.object = object;
        map
    };
    let _ = c.spawn_sprite(put(ground(100, 80)?, -50.0, -40.0, 0, 601));
    let mut above = put(walls(16, 11)?, -8.0, -5.5, 2, 602);
    above.sprite.filter = SpriteFilter::Nearest;
    let _ = c.spawn_sprite(above);
    let _ = c.spawn_sprite(Sprite {
        layer: Layer(1),
        color: rgba(0.9, 0.1, 0.1, 0.8),
        object: 603,
        transform: at(2.0, 0.0),
        ..Sprite::new(None, Vec2::new(9.0, 1.5))
    });
    let frame = c.add_spatial_frame(SpatialFrame::new(
        DVec3::new(-3.0, -1.0, 0.0),
        DQuat::from_rotation_z(0.4),
    ));
    let mut turned = put(walls(6, 5)?, -3.0, -2.5, 3, 604);
    turned.sprite.frame = Some(frame);
    turned.sprite.color = rgba(0.7, 1.0, 1.0, 0.9);
    let _ = c.spawn_sprite(turned);
    Ok(())
}

/// Frames: narrow and wide, stretched and repeated, turned, mirrored, too small for their borders, and
/// one over the picture.
pub fn slices(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 12.0));
    over(c);
    let texture = c.add_texture(frame()?);
    for (i, (size, x, y, repeat)) in [
        ([3.0, 2.0], -6.0, 4.2, false),
        ([7.0, 2.0], 0.0, 4.2, false),
        ([7.0, 2.0], 0.0, 1.6, true),
        ([3.0, 5.5], -6.0, -0.4, true),
        ([0.6, 2.0], 5.0, 4.2, false),
        ([2.4, 0.5], 6.0, 1.6, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut slice = panel(texture, Vec2::from_array(size), 0.08);
        if repeat {
            (slice.across, slice.down) = (SliceFill::Repeat, SliceFill::Repeat);
        }
        slice.sprite.transform = at(x, y);
        slice.sprite.object = 620 + i as u64;
        let _ = c.spawn_sprite(slice);
    }
    let mut turned = panel(texture, Vec2::new(4.0, 2.0), 0.08);
    turned.borders = Borders {
        left: 16,
        ..Borders::all(8)
    };
    turned.sprite.flip_x = true;
    turned.sprite.transform = at(0.5, -2.0).with_rotation(0.35);
    turned.sprite.object = 630;
    let _ = c.spawn_sprite(turned);
    let mut above = panel(texture, Vec2::new(8.0, 1.8), 0.1);
    above.sprite.layer = OVER;
    above.sprite.color = rgba(1.0, 1.0, 1.0, 0.8);
    above.sprite.transform = at(2.4, -4.8);
    above.sprite.object = 631;
    let _ = c.spawn_sprite(above);
    Ok(())
}

/// Text from distances, small, large and turned, with outline, shadow and glow, from coverage, and with a
/// color for each letter; between sprites and over the picture.
pub fn texts(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 12.0));
    over(c);
    let atlas = c.add_texture(letters(true)?);
    let coverage = c.add_texture(letters(false)?);
    let mut large = text(atlas, "PRAGMA", 2.2);
    large.sprite.transform = at(-7.4, 3.2);
    large.sprite.color = rgba(0.95, 0.85, 0.5, 1.0);
    large.outline = Some(TextOutline {
        width: 0.16,
        color: rgba(0.25, 0.05, 0.02, 1.0),
    });
    large.shadow = Some(TextShadow {
        offset: Vec2::new(0.18, -0.18),
        spread: 0.1,
        softness: 0.2,
        color: rgba(0.0, 0.0, 0.0, 0.7),
    });
    large.sprite.object = 640;
    let _ = c.spawn_sprite(large);
    for (i, height) in [0.9f32, 0.5, 0.3].into_iter().enumerate() {
        for (x, texture, kind) in [
            (-7.4, atlas, DISTANCES),
            (0.4, coverage, GlyphAtlas::Coverage),
        ] {
            let mut small = Text::new(texture, kind, line("TEXT 0123", height));
            // A third of a pixel aside: else edges cover exactly half of a pixel, and rounding picks.
            small.sprite.transform = at(x + 0.016, 1.6 - 0.9 * i as f64);
            small.sprite.object = 641 + i as u64;
            let _ = c.spawn_sprite(small);
        }
    }
    let mut colors = line("MAGMA", 1.4);
    for (glyph, i) in colors.iter_mut().zip(0u8..) {
        let part = f32::from(i) * 0.25;
        glyph.color = rgba(1.0 - part, 0.3, part, 1.0);
    }
    let mut turned = Text::new(atlas, DISTANCES, colors);
    turned.sprite.transform = at(-6.4, -4.8).with_rotation(0.3);
    turned.shadow = Some(TextShadow {
        offset: Vec2::ZERO,
        spread: 0.06,
        softness: 0.18,
        color: rgba(0.3, 0.9, 1.0, 1.0),
    });
    let _ = c.spawn_sprite(turned);
    let mut above = text(atlas, "0123 EXTRA", 0.8);
    above.sprite.layer = OVER;
    above.sprite.object = 650;
    above.sprite.transform = at(0.2, -5.2);
    let _ = c.spawn_sprite(above);
    // Before the first letters and behind the others.
    let _ = c.spawn_sprite(Sprite {
        color: rgba(0.1, 0.5, 0.3, 0.9),
        layer: Layer(-1),
        transform: at(4.5, -2.6),
        ..Sprite::new(None, Vec2::new(6.0, 2.6))
    });
    let mut hidden = text(atlas, "LAMP", 1.2);
    hidden.sprite.transform = at(2.3, -3.1);
    let _ = c.spawn_sprite(hidden);
    let _ = c.spawn_sprite(Sprite {
        color: rgba(0.6, 0.1, 0.3, 0.7),
        transform: at(6.4, -2.6),
        ..Sprite::new(None, Vec2::new(1.4, 1.8))
    });
    Ok(())
}

fn forms() -> [ShapeForm; 12] {
    let line = |cap| ShapeForm::Line {
        from: Vec2::new(-1.0, -0.6),
        to: Vec2::new(0.8, 0.7),
        width: 0.5,
        cap,
    };
    let arc = |cap| ShapeForm::Arc {
        radius: 0.9,
        width: 0.4,
        start: 0.3,
        sweep: PI * 1.3,
        cap,
    };
    [
        ShapeForm::Circle { radius: 1.1 },
        ShapeForm::Ring {
            radius: 0.9,
            width: 0.4,
        },
        ShapeForm::Rectangle {
            size: Vec2::new(2.2, 1.6),
            radii: [0.0, 0.2, 0.4, 0.8],
        },
        ShapeForm::Rectangle {
            size: Vec2::new(2.0, 1.4),
            radii: [0.0; 4],
        },
        line(LineCap::Flat),
        line(LineCap::Round),
        arc(LineCap::Flat),
        arc(LineCap::Round),
        ShapeForm::Pie {
            radius: 1.1,
            start: FRAC_PI_2,
            sweep: -TAU * 0.3,
        },
        ShapeForm::Pie {
            radius: 1.1,
            start: 0.5,
            sweep: TAU * 0.8,
        },
        ShapeForm::Triangle {
            corners: [
                Vec2::new(-1.1, -0.8),
                Vec2::new(1.0, -0.5),
                Vec2::new(0.0, 1.0),
            ],
        },
        // The other way around.
        ShapeForm::Triangle {
            corners: [
                Vec2::new(-0.9, 0.9),
                Vec2::new(0.9, 0.9),
                Vec2::new(-0.9, -0.9),
            ],
        },
    ]
}

/// Every form: filled with a border, only a border, soft and turned; hair lines that are thinner than a
/// pixel, and some over the picture.
pub fn shapes(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 15.0));
    over(c);
    for (i, form) in forms().into_iter().enumerate() {
        let (column, row) = ((i % 6) as f64, (i / 6) as f64);
        for (kind, dy) in [(0, 0.0), (1, -7.0)] {
            let mut shape = Shape::new(form);
            shape.sprite.transform = at(-8.0 + column * 3.1, 5.8 - row * 2.8 + dy);
            shape.sprite.object = 660 + (i + kind * 12) as u64;
            shape.fill = rgba(0.2, 0.5, 0.9, 1.0);
            if kind == 0 {
                shape.border = Some(ShapeBorder {
                    width: 0.12,
                    color: rgba(1.0, 0.8, 0.3, 1.0),
                });
            } else {
                shape.sprite.transform = shape.sprite.transform.with_rotation(0.5);
                shape.softness = if row > 0.0 { 0.3 } else { 0.0 };
                shape.fill = rgba(0.9, 0.4, 0.3, 0.8);
            }
            let _ = c.spawn_sprite(shape);
        }
    }
    for i in 0..6u8 {
        let mut hair = Shape::new(ShapeForm::Line {
            from: Vec2::ZERO,
            to: Vec2::new(18.0, 0.6),
            width: 0.01 * f32::from(1 + i),
            cap: LineCap::Flat,
        });
        hair.sprite.transform = at(-9.0, 0.5 - 0.12 * f64::from(i));
        hair.fill = LinearRgba::WHITE;
        let _ = c.spawn_sprite(hair);
    }
    let mut above = Shape::new(ShapeForm::Rectangle {
        size: Vec2::new(17.0, 0.7),
        radii: [0.35; 4],
    });
    above.sprite.layer = OVER;
    above.sprite.object = 690;
    above.sprite.transform = at(0.0, -6.9);
    above.fill = rgba(0.0, 0.0, 0.0, 0.6);
    above.border = Some(ShapeBorder {
        width: 0.06,
        color: LinearRgba::WHITE,
    });
    let _ = c.spawn_sprite(above);
    Ok(())
}

/// All of them with pixels of their own, on a camera between two of these.
pub fn pixels(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let mut camera = view(target, 5.625);
    camera.position = [0.33, 0.21].into();
    camera.pixel_perfect = Some(PixelPerfect {
        fit: PixelFit::Letterbox,
        ..PixelPerfect::new(160, 90)
    });
    let _ = c.spawn_camera_2d(camera);
    let sheet = c.add_texture(tiles()?);
    let mut map = TileMap::new(sheet, tile_set(), ground(40, 40)?, Vec2::ONE);
    map.sprite.transform = at(-20.1, -20.3);
    let _ = c.spawn_sprite(map);
    let mut above = TileMap::new(sheet, tile_set(), walls(10, 6)?, Vec2::ONE);
    above.sprite.transform = at(-5.0, -3.0);
    above.sprite.object = 700;
    let _ = c.spawn_sprite(above);
    let frame = c.add_texture(frame()?);
    let mut slice = panel(frame, Vec2::new(5.0, 2.0), 1.0 / 16.0);
    slice.down = SliceFill::Repeat;
    slice.across = SliceFill::Repeat;
    slice.sprite.transform = at(1.7, 1.6);
    slice.sprite.object = 701;
    let _ = c.spawn_sprite(slice);
    let atlas = c.add_texture(letters(true)?);
    let mut words = text(atlas, "PIXEL", 0.75);
    words.sprite.transform = at(0.0, 1.25);
    words.sprite.object = 702;
    let _ = c.spawn_sprite(words);
    for (form, x) in forms().into_iter().zip(0u8..).step_by(3) {
        let mut shape = Shape::new(form);
        shape.fill = rgba(0.9, 0.3, 0.1, 1.0);
        shape.border = Some(ShapeBorder {
            width: 0.13,
            color: LinearRgba::WHITE,
        });
        shape.sprite.transform = at(-3.4 + f64::from(x) * 0.8, -2.4);
        shape.sprite.object = 703;
        let _ = c.spawn_sprite(shape);
    }
    Ok(())
}

/// In and over a 3D scene: a map as a carpet, signs with frame and text that models hide, a ring on the
/// ground, and a bar with text over the picture.
pub fn composition(c: &mut SceneCommands, target: RenderTarget, luminance: f32) -> Res<()> {
    let _ = c.spawn_camera_2d(Camera2d {
        size: CameraSize::Height(18.0),
        ..Camera2d::over(target)
    });
    let world = LayerDesc {
        luminance,
        ..LayerDesc::default()
    };
    c.set_layer(Layer(0), world);
    c.set_layer(
        Layer(5),
        LayerDesc {
            space: LayerSpace::World { depth_test: false },
            ..world
        },
    );
    over(c);
    let atlas = c.add_texture(letters(true)?);
    let frame = c.add_texture(frame()?);
    let sheet = c.add_texture(tiles()?);
    let mut place = |at: [f64; 3], rotation: DQuat| {
        c.add_spatial_frame(SpatialFrame::new(DVec3::from_array(at), rotation))
    };
    let flat = DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2);
    let carpet = place([-3.0, 0.02, 0.6], flat);
    let around = place([-1.6, 0.03, 0.0], flat);
    let sign = place([3.4, 2.6, -1.8], DQuat::from_rotation_y(-0.5));
    let name = place([-1.6, 4.4, -3.0], DQuat::IDENTITY);
    let mut map = TileMap::new(sheet, tile_set(), walls(8, 5)?, Vec2::ONE);
    map.sprite.frame = Some(carpet);
    map.sprite.object = 710;
    let _ = c.spawn_sprite(map);
    let mut ring = Shape::new(ShapeForm::Arc {
        radius: 3.4,
        width: 0.25,
        start: 0.0,
        sweep: 5.0,
        cap: LineCap::Round,
    });
    ring.fill = rgba(0.1, 0.8, 1.0, 0.9);
    ring.sprite.frame = Some(around);
    ring.sprite.object = 711;
    let _ = c.spawn_sprite(ring);
    let mut board = panel(frame, Vec2::new(4.4, 1.6), 0.05);
    board.sprite.frame = Some(sign);
    board.sprite.object = 712;
    let _ = c.spawn_sprite(board);
    let mut words = text(atlas, "TEAPOT", 0.7);
    words.sprite.frame = Some(sign);
    words.sprite.transform = at(-1.9, -0.35);
    words.sprite.object = 713;
    let _ = c.spawn_sprite(words);
    let mut mark = text(atlas, "TARGET", 0.5);
    mark.sprite.frame = Some(name);
    mark.sprite.layer = Layer(5);
    mark.outline = Some(TextOutline {
        width: 0.05,
        color: LinearRgba::BLACK,
    });
    mark.sprite.transform = at(-1.4, 0.0);
    let _ = c.spawn_sprite(mark);
    let mut bar = Shape::new(ShapeForm::Rectangle {
        size: Vec2::new(13.0, 2.0),
        radii: [0.6; 4],
    });
    bar.fill = rgba(0.0, 0.0, 0.0, 0.6);
    bar.border = Some(ShapeBorder {
        width: 0.12,
        color: rgba(0.9, 0.7, 0.3, 1.0),
    });
    bar.sprite.layer = OVER;
    bar.sprite.object = 714;
    bar.sprite.transform = at(-8.4, 7.2);
    let _ = c.spawn_sprite(bar);
    let mut words = text(atlas, "LEXEMA 1230", 1.0);
    words.sprite.layer = OVER;
    words.sprite.transform = at(-14.2, 6.7);
    let _ = c.spawn_sprite(words);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// For measurements.

/// A map of `side` by `side` tiles with another over it, half empty, and a camera that sees 120 tiles
/// from left to right.
pub fn large_map(
    c: &mut SceneCommands,
    target: RenderTarget,
    side: u32,
    normal_map: Option<TextureId>,
) -> Res<(Camera2d, SpriteId)> {
    let sheet = c.add_texture(tiles()?);
    let half = -f64::from(side) * 0.5;
    let mut map = TileMap::new(sheet, tile_set(), ground(side, side)?, Vec2::ONE);
    map.sprite.transform = at(half, half);
    map.sprite.normal_map = normal_map;
    let below = c.spawn_sprite(map);
    let mut above = TileMap::new(sheet, tile_set(), walls(side, side)?, Vec2::ONE);
    above.sprite.transform = at(half, half);
    above.sprite.layer = Layer(1);
    above.sprite.normal_map = normal_map;
    let _ = c.spawn_sprite(above);
    let camera = view(target, 67.5);
    Ok((camera, below))
}

/// `count` letters in texts of 40, with an outline when `outline`.
pub fn pages(c: &mut SceneCommands, target: RenderTarget, count: u32, outline: bool) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 54.0));
    let atlas = c.add_texture(letters(true)?);
    let all = "PRAGMATIC TEXT 0123 EXAMPLE LAMP TIMER 321 GEM";
    let glyphs: Vec<_> = line(all, 0.6).into_iter().take(40).collect();
    for i in 0..count.div_ceil(40) {
        let (column, row) = (i % 3, i / 3);
        let mut page = Text::new(atlas, DISTANCES, glyphs.iter().copied());
        page.sprite.transform = at(
            -47.0 + f64::from(column) * 32.0,
            26.0 - f64::from(row % 64) * 0.82,
        );
        page.outline = outline.then_some(TextOutline {
            width: 0.05,
            color: LinearRgba::BLACK,
        });
        let _ = c.spawn_sprite(page);
    }
    Ok(())
}

/// `count` shapes of every form.
pub fn many_shapes(c: &mut SceneCommands, target: RenderTarget, count: u32) -> Res<()> {
    let columns = (f64::from(count) * 16.0 / 9.0).sqrt().ceil();
    let height = columns * 9.0 / 16.0;
    let _ = c.spawn_camera_2d(view(target, height as f32 * 2.6));
    for (i, form) in (0..count).zip(forms().into_iter().cycle()) {
        let n = f64::from(i);
        let row = (n / columns).floor();
        let mut shape = Shape::new(form);
        shape.fill = rgba(0.2, 0.5, 0.9, 1.0);
        shape.border = Some(ShapeBorder {
            width: 0.12,
            color: LinearRgba::WHITE,
        });
        shape.sprite.transform = at(
            (n - row * columns - columns * 0.5 + 0.5) * 2.6,
            (row - height * 0.5 + 0.5) * 2.6,
        );
        let _ = c.spawn_sprite(shape);
    }
    Ok(())
}
