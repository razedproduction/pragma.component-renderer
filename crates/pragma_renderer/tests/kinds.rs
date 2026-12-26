//! Tile maps, 9-slices, text and shapes against what they have to be: the same from sprites, or the
//! coverage counted from exact geometry.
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
use std::sync::Arc;

use pragma_renderer::core::{
    DeviceRequirements, FrameReport, ImageData, ImageFormat, LinearRgba, RenderFeature,
    RenderWarning, RendererDescriptor, SceneCommands,
};
use pragma_renderer::d2::{
    Borders, Camera2d, CameraSize, Drawable, Glyph, GlyphAtlas, Layer, LayerDesc, LayerSpace,
    LineCap, NineSlice, Scene2d, Scene2dCommands, Shape, ShapeBorder, ShapeForm, SliceFill, Sprite,
    SpriteFilter, SpriteId, SpriteTransform, TexelRect, Text, TextOutline, TextShadow, Tile,
    TileAnimation, TileFrame, TileMap, TileRegion, TileSet, Tiles, UiCommands, UiFrame, UiRenderer,
    UiTexture, UiVertex,
};
use pragma_renderer::pragma_math::{DVec2, Vec2};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{self as rhi};
use stage::{Picture, SIDE, Stage, adapters, near};

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % u64::from(n)) as u32
    }
    fn unit(&mut self) -> f32 {
        self.below(1 << 20) as f32 / (1 << 20) as f32
    }
}

fn image(width: u32, height: u32, texel: impl Fn(u32, u32) -> [u8; 4]) -> ImageData {
    let bytes = (0..width * height)
        .flat_map(|i| texel(i % width, i / width))
        .collect();
    ImageData::new(ImageFormat::Rgba8Unorm, width, height, bytes).unwrap()
}

/// Every texel another color.
fn colorful(width: u32, height: u32) -> ImageData {
    image(width, height, |x, y| {
        let v = (y * width + x).wrapping_mul(2_654_435_761);
        [(v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8, 255]
    })
}

/// How many pixels differ by more than 2 in a channel.
fn differ(a: &Picture, b: &Picture) -> usize {
    let far = |(a, b): (&[u8], &[u8])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 2);
    a.0.chunks(4).zip(b.0.chunks(4)).filter(|p| far(*p)).count()
}

fn dark(camera: Camera2d) -> Camera2d {
    Camera2d {
        background: Some(LinearRgba::BLACK),
        ..camera
    }
}

const SET: (u32, u32) = (4, 3);

fn random_tiles(dice: &mut Dice, count: u32) -> Vec<Tile> {
    (0..count)
        .map(|_| match dice.below(5) {
            0 => Tile::EMPTY,
            _ => {
                let mut tile = Tile::new(dice.below(SET.0 * SET.1) as u16);
                if dice.below(2) == 0 {
                    tile = tile.flipped_x();
                }
                if dice.below(2) == 0 {
                    tile = tile.flipped_y();
                }
                tile.turned(dice.below(4) as u8)
            }
        })
        .collect()
}

/// A map shows what sprites in its place would, one for each tile: at any zoom and turned, with every way
/// a tile can lie, in a set with margin and spacing. Then with tiles changed one by one.
#[test]
fn a_map_is_like_a_sprite_for_each_tile() {
    const SIZE: (u32, u32) = (70, 40);
    for adapter in adapters() {
        let mut dice = Dice(0x51f1_5e5d);
        for round in 0..12 {
            let filter = [SpriteFilter::Nearest, SpriteFilter::Linear][round % 2];
            let turn = if round % 3 == 2 {
                dice.unit() * TAU
            } else {
                0.0
            };
            let zoom = 2.0 + dice.unit() * 9.0;
            let position = DVec2::new(
                f64::from(dice.unit() - 0.5) * 40.0,
                f64::from(dice.unit() - 0.5) * 20.0,
            );
            let mut tiles = random_tiles(&mut dice, SIZE.0 * SIZE.1);
            let set = TileSet {
                margin: 3,
                spacing: 2,
                ..TileSet::new((8, 8), SET.0 as u16)
            };
            let texture = || colorful(3 + SET.0 * 10, 3 + SET.1 * 10);
            let camera = |stage: &Stage| {
                dark(Camera2d {
                    position,
                    size: CameraSize::PixelsPerUnit(zoom),
                    ..stage.camera()
                })
            };
            let middle = SpriteTransform::at(0.0, 0.0);
            let mut stage = Stage::flat(&adapter);
            let of_map = camera(&stage);
            let map = stage.apply(|c| {
                let _ = c.spawn_camera_2d(of_map);
                let made = Tiles::new(SIZE.0, SIZE.1, tiles.clone()).unwrap();
                let mut map = TileMap::new(c.add_texture(texture()), set.clone(), made, Vec2::ONE);
                map.sprite.filter = filter;
                map.sprite.pivot = Vec2::splat(0.5);
                map.sprite.transform = middle.with_rotation(turn);
                c.spawn_sprite(map)
            });
            stage.frame();
            for _ in 0..80 {
                let (x, y) = (dice.below(SIZE.0 - 2), dice.below(SIZE.1 - 1));
                let new = random_tiles(&mut dice, 6);
                for (i, tile) in new.iter().enumerate() {
                    let i = i as u32;
                    tiles[((y + i / 3) * SIZE.0 + x + i % 3) as usize] = *tile;
                }
                let region = TileRegion {
                    x,
                    y,
                    width: 3,
                    height: 2,
                };
                stage.apply(|c| c.set_tiles(map, region, new));
                if dice.below(20) == 0 {
                    stage.frame();
                }
            }
            let report = stage.frame();
            assert_eq!(report.counters.sprites, 1);
            assert_eq!(report.counters.draws, 1);
            let Some(seen) = stage.picture() else {
                continue;
            };
            let mut other = Stage::flat(&adapter);
            let of_sprites = camera(&other);
            other.apply(|c| {
                let _ = c.spawn_camera_2d(of_sprites);
                let texture = c.add_texture(texture());
                let (sin, cos) = f64::from(turn).sin_cos();
                for (i, tile) in (0u32..).zip(&tiles) {
                    let Some(number) = tile.number() else {
                        continue;
                    };
                    let (x, y) = (i % SIZE.0, i / SIZE.0);
                    let (dx, dy) = (f64::from(x) - 34.5, f64::from(SIZE.1 - y) - 20.5);
                    // How it lies: found again among all that a sprite can do.
                    let plain = Tile::new(number);
                    let (flip, quarters) = [false, true]
                        .into_iter()
                        .flat_map(|flip| (0..4u8).map(move |quarters| (flip, quarters)))
                        .find(|(flip, quarters)| {
                            let from = if *flip { plain.flipped_x() } else { plain };
                            from.turned(*quarters) == *tile
                        })
                        .unwrap();
                    let n = u32::from(number);
                    let rect = TexelRect::new(
                        (3 + n % SET.0 * 10) as u16,
                        (3 + n / SET.0 * 10) as u16,
                        8,
                        8,
                    );
                    let place = SpriteTransform::at(dx * cos - dy * sin, dx * sin + dy * cos);
                    let _ = c.spawn_sprite(Sprite {
                        rect: Some(rect),
                        flip_x: flip,
                        filter,
                        transform: place.with_rotation(turn - f32::from(quarters) * FRAC_PI_2),
                        ..Sprite::new(Some(texture), Vec2::ONE)
                    });
                }
            });
            other.frame();
            let right = other.picture().unwrap();
            let wrong = differ(&seen, &right);
            // Where an edge goes through the middle of a pixel either side is right.
            assert!(wrong <= 60, "round {round}: {wrong} pixels");
        }
    }
}

/// Neither gaps between tiles nor what lies between them in the texture show at any zoom.
#[test]
fn maps_have_no_seams() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let view = stage.apply(|c| {
            // White tiles of 6 by 6 between red.
            let texture = c.add_texture(image(32, 32, |x, y| {
                let inside = |v: u32| !v.is_multiple_of(8) && v % 8 < 7;
                match inside(x) && inside(y) {
                    true => [255; 4],
                    false => [255, 0, 0, 255],
                }
            }));
            let set = TileSet {
                margin: 1,
                spacing: 2,
                ..TileSet::new((6, 6), 4)
            };
            let tiles = (0..200 * 200).map(|i| Tile::new((i * 7 % 16) as u16).turned(i as u8 % 4));
            let tiles = Tiles::new(200, 200, tiles.collect()).unwrap();
            let mut map = TileMap::new(texture, set, tiles, Vec2::ONE);
            map.sprite.transform = SpriteTransform::at(-100.0, -100.0);
            let _ = c.spawn_sprite(map);
            c.spawn_camera_2d(camera)
        });
        let mut dice = Dice(77);
        for i in 0..60u32 {
            let zoom = 0.6 * 1.09f32.powi(i as i32 % 50);
            stage.apply(|c| {
                c.update_camera_2d(
                    view,
                    Camera2d {
                        size: CameraSize::PixelsPerUnit(zoom),
                        position: DVec2::new(f64::from(dice.unit()), f64::from(dice.unit())),
                        rotation: if i % 3 == 0 { dice.unit() } else { 0.0 },
                        ..camera
                    },
                );
            });
            stage.frame();
            if let Some(picture) = stage.picture() {
                let odd = picture.0.chunks(4).filter(|p| **p != [255; 4]).count();
                assert_eq!(odd, 0, "zoom {zoom}");
            }
        }
    }
}

/// What goes up is what changed, in rows of 32 tiles; a map that stays costs nothing, and parts
/// that are not seen or empty are not drawn.
#[test]
fn a_map_uploads_what_changed() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(Camera2d {
            size: CameraSize::PixelsPerUnit(1.2),
            ..stage.camera()
        });
        let mut tiles = Tiles::new(1024, 512, vec![Tile::new(1); 1024 * 512]).unwrap();
        // Two parts in the middle without a tile.
        let hole = TileRegion {
            x: 512,
            y: 224,
            width: 64,
            height: 32,
        };
        assert!(tiles.set(hole, &vec![Tile::EMPTY; 64 * 32]));
        let map = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let texture = c.add_texture(colorful(16, 16));
            let mut map = TileMap::new(texture, TileSet::new((8, 8), 2), tiles, Vec2::ONE);
            map.sprite.transform = SpriteTransform::at(-512.0, -256.0);
            c.spawn_sprite(map)
        });
        let first = stage.frame().counters;
        assert!(
            first.upload_bytes >= 1024 * 512 * 2,
            "{}",
            first.upload_bytes
        );
        for _ in 0..3 {
            stage.frame();
        }
        // The view reaches into 2 parts each way, of which the upper right one is empty.
        let still = stage.frame().counters;
        assert_eq!((still.sprites, still.instances, still.draws), (1, 3, 1));
        let after = |stage: &mut Stage, region: TileRegion, tile: Tile| {
            let count = (region.width * region.height) as usize;
            stage.apply(|c| c.set_tiles(map, region, vec![tile; count]));
            let counters = stage.frame().counters;
            (
                counters.upload_bytes - still.upload_bytes,
                counters.instances,
            )
        };
        assert_eq!(
            after(&mut stage, TileRegion::one(3, 4), Tile::new(2)),
            (64, 3)
        );
        // The first tile of an empty part: it is drawn now. A chunk of the list goes up too.
        let (bytes, parts) = after(&mut stage, TileRegion::one(520, 230), Tile::new(2));
        assert_eq!(parts, 4);
        assert_eq!(bytes, 64 + 512);
        let (_, parts) = after(&mut stage, hole, Tile::EMPTY);
        assert_eq!(parts, 3);
        // The same map with another place: none of its tiles go up.
        stage.apply(|c| c.set_sprite_transform(map, SpriteTransform::at(-512.0, -255.0)));
        assert!(stage.frame().counters.upload_bytes - still.upload_bytes <= 512 + 64);
    }
}

/// Animated tiles show the picture of the frame's time, wherever they are, and only a row of a small
/// table goes up when it changes.
#[test]
fn tiles_are_animated() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let texture = image(32, 8, |x, _| {
            [
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255; 4],
            ][x as usize / 8]
        });
        let frames = vec![
            TileFrame {
                tile: 0,
                seconds: 0.1,
            },
            TileFrame {
                tile: 2,
                seconds: 0.05,
            },
        ];
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let set = TileSet {
                animations: Arc::from([TileAnimation { tile: 1, frames }]),
                ..TileSet::new((8, 8), 4)
            };
            let tiles = Tiles::new(2, 1, vec![Tile::new(1), Tile::new(3)]).unwrap();
            let map = TileMap::new(c.add_texture(texture), set, tiles, Vec2::splat(16.0));
            let _ = c.spawn_sprite(map);
        });
        // Frames of a sixtieth: 6 of the first picture, 3 of the second.
        let mut changes = 0;
        let mut before = None;
        for i in 0..40u32 {
            stage.frame();
            let Some(picture) = stage.picture() else {
                break;
            };
            assert_eq!(picture.at(56, 24), [255; 3]);
            let color = picture.at(40, 24);
            let time = f64::from(i) / 60.0;
            let part = time % 0.15;
            // Not where a rounding decides.
            if (part - 0.1).abs() > 1e-6 && part > 1e-6 && part < 0.15 - 1e-6 {
                let right = if part < 0.1 { [255, 0, 0] } else { [0, 0, 255] };
                assert_eq!(color, right, "frame {i}");
            }
            changes += u32::from(before.is_some_and(|before| before != color));
            before = Some(color);
        }
        assert!(before.is_none() || changes >= 7);
    }
}

/// A 9-slice shows what nine sprites would, or more where its middle is repeated.
#[test]
fn a_slice_is_like_its_parts() {
    for adapter in adapters() {
        for (across, down) in [
            (SliceFill::Stretch, SliceFill::Stretch),
            (SliceFill::Repeat, SliceFill::Stretch),
            (SliceFill::Repeat, SliceFill::Repeat),
        ] {
            // Room for two repeats, and for one and a half, which are two that are narrower.
            for (flip, room) in [(false, 2.0), (true, 2.0), (false, 1.5), (true, 1.5)] {
                let borders = Borders {
                    left: 3,
                    top: 2,
                    right: 5,
                    bottom: 4,
                };
                // 2 pixels for a texel of the borders; the middle has 8 by 6 texels.
                let size = Vec2::new(16.0 + 16.0 * room, 12.0 + 12.0 * room);
                let picture = |parts: bool| {
                    let mut stage = Stage::flat(&adapter);
                    let camera = dark(stage.camera());
                    stage.apply(|c| {
                        let _ = c.spawn_camera_2d(camera);
                        let texture = c.add_texture(colorful(16, 12));
                        let sprite = Sprite {
                            filter: SpriteFilter::Nearest,
                            flip_x: flip,
                            ..Sprite::new(Some(texture), size)
                        };
                        if parts {
                            nine(c, sprite, borders, across, down, room);
                        } else {
                            let _ = c.spawn_sprite(NineSlice {
                                sprite,
                                across,
                                down,
                                ..NineSlice::new(texture, size, borders, 2.0)
                            });
                        }
                    });
                    stage.frame();
                    stage.picture()
                };
                if let (Some(seen), Some(right)) = (picture(false), picture(true)) {
                    assert_eq!(
                        differ(&seen, &right),
                        0,
                        "{across:?} {down:?} {flip} {room}"
                    );
                }
            }
        }
    }
}

/// The parts of a slice of 16 by 12 texels with 2 pixels for each: the middle `room` times as
/// wide and high.
fn nine(
    c: &mut SceneCommands,
    sprite: Sprite,
    borders: Borders,
    across: SliceFill,
    down: SliceFill,
    room: f32,
) {
    // Texels, and the place in pixels from the upper left corner.
    let spans = |low: u16, high: u16, side: u16, fill: SliceFill| {
        let middle = side - low - high;
        let (a, m) = (f32::from(low) * 2.0, f32::from(middle) * 2.0);
        let mut spans = vec![(0, low, 0.0, a)];
        if fill == SliceFill::Repeat {
            let half = m * room * 0.5;
            spans.push((low, middle, a, half));
            spans.push((low, middle, a + half, half));
        } else {
            spans.push((low, middle, a, room * m));
        }
        spans.push((low + middle, high, a + room * m, f32::from(high) * 2.0));
        spans
    };
    for (x, width, left, w) in spans(borders.left, borders.right, 16, across) {
        for (y, height, top, h) in spans(borders.top, borders.bottom, 12, down) {
            let mut place = left + w * 0.5 - sprite.size.x * 0.5;
            if sprite.flip_x {
                place = -place;
            }
            let _ = c.spawn_sprite(Sprite {
                size: Vec2::new(w, h),
                rect: Some(TexelRect::new(x, y, width, height)),
                transform: SpriteTransform::at(
                    f64::from(place),
                    f64::from(sprite.size.y * 0.5 - top - h * 0.5),
                ),
                ..sprite
            });
        }
    }
}

fn linear(byte: u8) -> f32 {
    let v = f32::from(byte) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// How far the red and green of a picture are from how much of each pixel `inside` says is covered:
/// the most, and the middle over the pixels that are covered in part. `place` brings a point of the
/// picture, from its middle and up, to one of the shape.
fn against(
    picture: &Picture,
    place: impl Fn(Vec2) -> Vec2,
    inside: impl Fn(Vec2) -> [bool; 2],
) -> (f32, f32) {
    const STEPS: u32 = 12;
    let (mut most, mut sum, mut edges) = (0.0f32, 0.0, 0.0f32);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let mut covered = [0u32; 2];
            for i in 0..STEPS * STEPS {
                let part = |i: u32| (i as f32 + 0.5) / STEPS as f32;
                let p = Vec2::new(
                    x as f32 + part(i % STEPS) - 32.0,
                    32.0 - y as f32 - part(i / STEPS),
                );
                for (count, is) in covered.iter_mut().zip(inside(place(p))) {
                    *count += u32::from(is);
                }
            }
            let seen = picture.at(x, y);
            for (count, byte) in covered.into_iter().zip(seen) {
                let right = count as f32 / (STEPS * STEPS) as f32;
                let off = (linear(byte) - right).abs();
                most = most.max(off);
                if count > 0 && count < STEPS * STEPS {
                    sum += off;
                    edges += 1.0;
                }
            }
        }
    }
    (most, sum / edges.max(1.0))
}

/// Whether a point is in a form, by plain geometry, and how deep: at least `depth` from the edge.
fn within(form: ShapeForm, p: Vec2, depth: f32) -> bool {
    let turn = |angle: f32| Vec2::new(angle.cos(), angle.sin());
    let segment = |a: Vec2, b: Vec2| {
        let way = b - a;
        let along = ((p - a).dot(way) / way.dot(way)).clamp(0.0, 1.0);
        p.distance(a + way * along)
    };
    match form {
        ShapeForm::Circle { radius } => p.length() < radius - depth,
        ShapeForm::Ring { radius, width } => (p.length() - radius).abs() < width * 0.5 - depth,
        ShapeForm::Rectangle { size, radii } => {
            let half = size * 0.5;
            let [ul, ur, lr, ll] = radii;
            let radius = match (p.x > 0.0, p.y > 0.0) {
                (false, true) => ul,
                (true, true) => ur,
                (true, false) => lr,
                (false, false) => ll,
            };
            let q = p.abs() - half + Vec2::splat(radius);
            if q.x > 0.0 && q.y > 0.0 {
                q.length() < radius - depth
            } else {
                q.x.max(q.y) < radius - depth
            }
        }
        ShapeForm::Line {
            from,
            to,
            width,
            cap,
        } => match cap {
            LineCap::Round => segment(from, to) < width * 0.5 - depth,
            _ => {
                let length = from.distance(to);
                let way = (to - from) / length;
                let q = p - from;
                let along = q.dot(way);
                (way.x * q.y - way.y * q.x).abs() < width * 0.5 - depth
                    && along > depth
                    && along < length - depth
            }
        },
        ShapeForm::Arc {
            radius,
            width,
            start,
            sweep,
            cap,
        } => {
            let round = cap == LineCap::Round
                && [start, start + sweep]
                    .iter()
                    .any(|end| p.distance(turn(*end) * radius) < width * 0.5 - depth);
            round
                || (p.length() - radius).abs() < width * 0.5 - depth
                    && between(p, start, sweep, depth, cap == LineCap::Round)
        }
        ShapeForm::Pie {
            radius,
            start,
            sweep,
        } => p.length() < radius - depth && between(p, start, sweep, depth, false),
        ShapeForm::Triangle { corners: [a, b, c] } => {
            let side = |a: Vec2, b: Vec2| {
                let way = (b - a) / a.distance(b);
                way.x * (p.y - a.y) - way.y * (p.x - a.x)
            };
            let sides = [side(a, b), side(b, c), side(c, a)];
            sides.iter().all(|s| *s > depth) || sides.iter().all(|s| *s < -depth)
        }
        _ => false,
    }
}

/// Whether the direction of `p` is in the sweep, `depth` away from both ends of it.
fn between(p: Vec2, start: f32, sweep: f32, depth: f32, round: bool) -> bool {
    let (start, sweep) = if sweep < 0.0 {
        (start + sweep, -sweep)
    } else {
        (start, sweep)
    };
    let angle = (p.y.atan2(p.x) - start).rem_euclid(TAU);
    let far = round
        || [start, start + sweep].iter().all(|end| {
            let way = Vec2::new(end.cos(), end.sin());
            let along = p.dot(way).max(0.0);
            p.distance(way * along) > depth
        });
    angle < sweep && far
}

fn forms(dice: &mut Dice) -> Vec<ShapeForm> {
    let mut span = |low: f32, high: f32| low + (high - low) * dice.unit();
    let mut forms = vec![
        ShapeForm::Circle {
            radius: span(6.0, 28.0),
        },
        ShapeForm::Ring {
            radius: span(14.0, 22.0),
            width: span(3.0, 12.0),
        },
        ShapeForm::Rectangle {
            size: Vec2::new(span(20.0, 40.0), span(20.0, 40.0)),
            radii: [span(0.0, 10.0), 0.0, span(0.0, 10.0), span(0.0, 10.0)],
        },
        ShapeForm::Triangle {
            corners: [
                Vec2::new(span(-28.0, -10.0), span(-20.0, 0.0)),
                Vec2::new(span(10.0, 28.0), span(-20.0, 0.0)),
                Vec2::new(span(-10.0, 10.0), span(10.0, 25.0)),
            ],
        },
        ShapeForm::Pie {
            radius: span(15.0, 28.0),
            start: span(-4.0, 4.0),
            sweep: span(0.6, 2.8),
        },
        ShapeForm::Pie {
            radius: span(15.0, 28.0),
            start: span(-4.0, 4.0),
            sweep: -span(3.4, 5.6),
        },
    ];
    for cap in [LineCap::Flat, LineCap::Round] {
        forms.push(ShapeForm::Line {
            from: Vec2::new(span(-20.0, -5.0), span(-20.0, 20.0)),
            to: Vec2::new(span(5.0, 20.0), span(-20.0, 20.0)),
            width: span(3.0, 12.0),
            cap,
        });
        for sweep in [span(0.7, PI), -span(PI, 5.4)] {
            forms.push(ShapeForm::Arc {
                radius: span(14.0, 22.0),
                width: span(3.0, 9.0),
                start: span(-4.0, 4.0),
                sweep,
                cap,
            });
        }
    }
    forms
}

/// Every form covers of each pixel about what its geometry does, turned, scaled and stretched, and its border as
/// much of it as is that near to the edge.
#[test]
fn shapes_cover_what_they_should() {
    for adapter in adapters() {
        let mut dice = Dice(0xdead_beef);
        for round in 0..6 {
            for form in forms(&mut dice) {
                let border = if round % 2 == 0 { 0.0 } else { 1.0 };
                let angle = dice.unit() * TAU;
                // The same size in pixels from units 10 times as large.
                let scale = if round > 1 { 0.1 } else { 1.0 };
                let stretch = if round > 3 {
                    Vec2::new(1.2, 0.3)
                } else {
                    Vec2::ONE
                };
                let mut stage = Stage::flat(&adapter);
                let camera = dark(Camera2d {
                    size: CameraSize::PixelsPerUnit(1.0 / scale),
                    ..stage.camera()
                });
                let mut shape = Shape::new(form);
                shape.fill = LinearRgba::rgb(1.0, 0.0, 0.0);
                shape.border = (border > 0.0).then_some(ShapeBorder {
                    width: border,
                    color: LinearRgba::rgb(0.0, 1.0, 0.0),
                });
                shape.sprite.transform = SpriteTransform {
                    scale: stretch * scale,
                    ..SpriteTransform::at(0.0, 0.0).with_rotation(angle)
                };
                stage.apply(|c| {
                    let _ = c.spawn_camera_2d(camera);
                    let _ = c.spawn_sprite(shape);
                });
                stage.frame();
                let Some(picture) = stage.picture() else {
                    continue;
                };
                let (sin, cos) = angle.sin_cos();
                let (most, middle) = against(
                    &picture,
                    |p| Vec2::new(p.x * cos + p.y * sin, p.y * cos - p.x * sin) / stretch,
                    |p| {
                        let all = within(form, p, 0.0);
                        let deep = all && (border == 0.0 || within(form, p, border));
                        [deep, all && !deep]
                    },
                );
                // A distance gives the coverage of a straight edge, not of a sharp corner.
                assert!(
                    middle < 0.07 && most < 0.5,
                    "{form:?} border {border} at {angle}, {stretch:?}: {most} {middle}"
                );
            }
        }
    }
}

/// Text from an atlas of coverage is like sprites with alpha.
#[test]
fn coverage_is_like_sprites() {
    for adapter in adapters() {
        let picture = |text: bool| {
            let mut stage = Stage::flat(&adapter);
            let camera = dark(stage.camera());
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let alpha =
                    |x: u32, y: u32| (y * 32 + x).wrapping_mul(2_654_435_761).to_le_bytes()[3];
                let atlas = |first: bool| {
                    image(32, 16, |x, y| match first {
                        true => [alpha(x, y), 0, 0, 255],
                        false => [255, 255, 255, alpha(x, y)],
                    })
                };
                let texture = c.add_texture(atlas(text));
                let turned = SpriteTransform::at(3.0, -2.0).with_rotation(0.3);
                let color = LinearRgba::new(0.8, 0.4, 0.2, 0.9);
                let glyphs = [(-20.0, 0, 1.0), (-6.0, 16, 0.5), (4.0, 8, 1.0)];
                if text {
                    let glyphs = glyphs.map(|(x, from, tint)| Glyph {
                        color: LinearRgba::new(tint, 1.0, 1.0, 1.0),
                        ..Glyph::new(
                            Vec2::new(x, -8.0),
                            Vec2::new(20.0, 20.0),
                            TexelRect::new(from, 0, 16, 16),
                        )
                    });
                    let mut text = Text::new(texture, GlyphAtlas::Coverage, glyphs);
                    text.sprite.transform = turned;
                    text.sprite.color = color;
                    let _ = c.spawn_sprite(text);
                } else {
                    let (sin, cos) = 0.3f64.sin_cos();
                    for (x, from, tint) in glyphs {
                        let (x, y) = (f64::from(x) + 10.0, 2.0);
                        let place =
                            SpriteTransform::at(3.0 + x * cos - y * sin, -2.0 + x * sin + y * cos);
                        let _ = c.spawn_sprite(Sprite {
                            rect: Some(TexelRect::new(from, 0, 16, 16)),
                            color: LinearRgba::new(color.r * tint, color.g, color.b, color.a),
                            transform: place.with_rotation(0.3),
                            ..Sprite::new(Some(texture), Vec2::splat(20.0))
                        });
                    }
                }
            });
            stage.frame();
            stage.picture()
        };
        if let (Some(seen), Some(right)) = (picture(true), picture(false)) {
            let wrong = differ(&seen, &right);
            assert!(wrong <= 12, "{wrong}");
        }
    }
}

/// A square of 16 texels in a cell of 32, as distances of a range of 8. The middle one of the three
/// channels has them; the others are too far in and too far out.
fn square_field(middle: usize) -> ImageData {
    image(32, 32, |x, y| {
        let near = |v: u32| 8.0 - (v as f32 + 0.5 - 16.0).abs();
        let distance = near(x).min(near(y));
        let byte = |off: f32| (0.5 + (distance + off) / 8.0).clamp(0.0, 1.0) * 255.0;
        let mut texel = [0.0, 1.5, -1.5].map(|off| byte(off).round() as u8);
        texel.rotate_right(middle);
        let [r, g, b] = texel;
        [r, g, b, 255]
    })
}

/// Distances are sharp at any scale and turned; the outline is as wide as it says, the shadow where it
/// says.
#[test]
fn distances_are_sharp() {
    for adapter in adapters() {
        for (i, side) in [6.0f32, 16.0, 27.0, 40.0].into_iter().enumerate() {
            let angle = 0.4 * i as f32;
            // Units for a texel.
            let unit = side / 16.0;
            let mut stage = Stage::flat(&adapter);
            let camera = dark(stage.camera());
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                let glyph = Glyph::new(
                    Vec2::splat(-16.0 * unit),
                    Vec2::splat(32.0 * unit),
                    TexelRect::new(0, 0, 32, 32),
                );
                let atlas = GlyphAtlas::Distances {
                    range: 8.0,
                    alpha: false,
                };
                let mut text = Text::new(c.add_texture(square_field(i % 3)), atlas, [glyph]);
                text.sprite.color = LinearRgba::WHITE;
                text.glyphs = Arc::from([Glyph {
                    color: LinearRgba::rgb(1.0, 0.0, 0.0),
                    ..glyph
                }]);
                text.outline = Some(TextOutline {
                    width: 2.0 * unit,
                    color: LinearRgba::rgb(0.0, 1.0, 0.0),
                });
                text.sprite.transform = SpriteTransform::at(0.0, 0.0).with_rotation(angle);
                let _ = c.spawn_sprite(text);
            });
            stage.frame();
            let Some(picture) = stage.picture() else {
                continue;
            };
            let (sin, cos) = angle.sin_cos();
            let (most, middle) = against(
                &picture,
                |p| Vec2::new(p.x * cos + p.y * sin, p.y * cos - p.x * sin),
                |p| {
                    let far = p.x.abs().max(p.y.abs());
                    let fill = far < side * 0.5;
                    [fill, !fill && far < side * 0.5 + 2.0 * unit]
                },
            );
            assert!(middle < 0.09 && most < 0.5, "{side}: {most} {middle}");
        }
        let mut stage = Stage::flat(&adapter);
        let camera = dark(Camera2d {
            object_ids: true,
            ..stage.camera()
        });
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let glyph = Glyph::new(
                Vec2::splat(-16.0),
                Vec2::splat(32.0),
                TexelRect::new(0, 0, 32, 32),
            );
            let atlas = GlyphAtlas::Distances {
                range: 8.0,
                alpha: false,
            };
            let mut text = Text::new(c.add_texture(square_field(1)), atlas, [glyph]);
            text.sprite.color = LinearRgba::rgb(1.0, 0.0, 0.0);
            text.sprite.object = 9;
            text.shadow = Some(TextShadow {
                offset: Vec2::new(12.0, -12.0),
                spread: 0.0,
                softness: 0.0,
                color: LinearRgba::new(1.0, 0.0, 0.0, 0.8),
            });
            let _ = c.spawn_sprite(text);
        });
        stage.frame();
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [1.0, 0.0, 0.0]);
            near(picture.at(48, 48), [0.8, 0.0, 0.0]);
            near(picture.at(20, 48), [0.0; 3]);
            // A shadow is not the text.
            assert_eq!(stage.picks(&[(32, 32), (48, 48), (60, 4)]), [9, 0, 0]);
        }
    }
}

/// A map that no buffer of the device can hold is left out, and everything else is drawn.
#[test]
fn a_map_that_is_too_large_is_left_out() {
    for adapter in adapters() {
        let mut limits = DeviceRequirements::minimum().limits;
        limits.max_buffer_size = 16 << 20;
        limits.max_storage_buffer_binding_size = 1 << 20;
        let desc = RendererDescriptor {
            required_limits: Some(limits),
            ..RendererDescriptor::default()
        };
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new().unwrap())];
        let mut stage = Stage::described(&adapter, &desc, 1, features);
        let camera = dark(stage.camera());
        let map = |side: u32, texture| {
            let tiles = Tiles::new(side, side, vec![Tile::new(0); (side * side) as usize]).unwrap();
            TileMap::new(texture, TileSet::new((8, 8), 1), tiles, Vec2::ONE)
        };
        let id = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            for one in one_of_each(c) {
                let _ = c.spawn_sprite(one);
            }
            let texture = c.add_texture(image(8, 8, |_, _| [255; 4]));
            c.spawn_sprite(map(1024, texture))
        });
        let report = stage.any_frame();
        assert_eq!(report.counters.sprites, 5);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| matches!(w, RenderWarning::ContentSkipped { count: 1, .. })),
            "{:?}",
            report.warnings
        );
        // It is not in the way of the frames after that, nor of one that fits in its place.
        assert_eq!(stage.any_frame().counters.sprites, 5);
        stage.apply(|c| {
            let texture = c.add_texture(image(8, 8, |_, _| [255; 4]));
            c.update_sprite(id, map(64, texture));
        });
        assert_eq!(stage.any_frame().counters.sprites, 6);
    }
}

/// One of each kind around the middle of the view, 12 units wide.
fn one_of_each(c: &mut SceneCommands) -> Vec<Drawable> {
    let plain = c.add_texture(image(8, 8, |_, _| [255; 4]));
    let field = c.add_texture(square_field(1));
    let tiles = Tiles::new(3, 3, vec![Tile::new(0); 9]).unwrap();
    let mut map = TileMap::new(plain, TileSet::new((8, 8), 1), tiles, Vec2::splat(4.0));
    map.sprite.pivot = Vec2::splat(0.5);
    let glyph = Glyph::new(
        Vec2::splat(-12.0),
        Vec2::splat(24.0),
        TexelRect::new(0, 0, 32, 32),
    );
    let atlas = GlyphAtlas::Distances {
        range: 8.0,
        alpha: false,
    };
    let rectangle = ShapeForm::Rectangle {
        size: Vec2::splat(12.0),
        radii: [0.0; 4],
    };
    vec![
        Sprite::new(Some(plain), Vec2::splat(12.0)).into(),
        NineSlice::new(plain, Vec2::splat(12.0), Borders::all(2), 1.0).into(),
        Text::new(field, atlas, [glyph]).into(),
        Shape::new(rectangle).into(),
        map.into(),
    ]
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

/// Every kind takes its place among the others, by layer, z and turn, in the scene and over it: the
/// uppermost one is seen and picked, whatever draws them.
#[test]
fn kinds_have_one_order() {
    for adapter in adapters() {
        let mut dice = Dice(4711);
        for round in 0..24 {
            let over = round % 4 == 3;
            let mut stage = Stage::flat(&adapter);
            let camera = dark(Camera2d {
                object_ids: true,
                ..stage.camera()
            });
            // Layer, z and turn of each, with its color.
            let mut order = Vec::new();
            stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                if over {
                    for layer in 0..3 {
                        let desc = LayerDesc {
                            space: LayerSpace::Overlay,
                            ..LayerDesc::default()
                        };
                        c.set_layer(Layer(layer), desc);
                    }
                }
                let kinds = one_of_each(c);
                for turn in 0..12u32 {
                    let mut one = kinds[dice.below(5) as usize].clone();
                    let sprite = sprite_of(&mut one);
                    let layer = dice.below(3) as i16;
                    let z = dice.below(3);
                    let level = 0.05 + turn as f32 * 0.08;
                    sprite.color = LinearRgba::rgb(level, 1.0 - level, 0.5);
                    sprite.object = 10 + u64::from(turn);
                    sprite.layer = Layer(layer);
                    sprite.transform = SpriteTransform::at(0.0, 0.0).with_z(f64::from(z));
                    order.push(((layer, z, turn), level));
                    let _ = c.spawn_sprite(one);
                }
            });
            order.sort_by_key(|(key, _)| *key);
            let ((.., turn), level) = *order.last().unwrap();
            let report = stage.frame();
            assert_eq!(report.counters.sprites, 12);
            if let Some(picture) = stage.picture() {
                near(picture.at(32, 32), [level, 1.0 - level, 0.5]);
                if !over {
                    let object = 10 + u64::from(turn);
                    assert_eq!(stage.picks(&[(32, 32), (4, 4)]), [object, 0]);
                }
            }
        }
    }
}

/// Changes of all kinds, also into each other: the frames are the same on any number of threads, after
/// a lost device, and as if the last state had been there from the start.
#[test]
fn changes_repeat_and_leave_nothing() {
    for adapter in adapters() {
        let run = |workers: usize, lose: bool| {
            let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new().unwrap())];
            let mut stage = Stage::with(&adapter, workers, features);
            let camera = dark(stage.camera());
            let mut dice = Dice(99);
            let kinds = stage.apply(|c| {
                let _ = c.spawn_camera_2d(camera);
                one_of_each(c)
            });
            let make = |dice: &mut Dice| {
                let mut one = kinds[dice.below(5) as usize].clone();
                match &mut one {
                    Drawable::Text(text) => {
                        let count = dice.below(6) as usize;
                        text.glyphs = std::iter::repeat_n(text.glyphs[0], count)
                            .enumerate()
                            .map(|(i, mut glyph)| {
                                glyph.position.x += i as f32 * 14.0;
                                glyph
                            })
                            .collect();
                    }
                    Drawable::TileMap(map) => {
                        let side = 1 + dice.below(70);
                        let count = (side * side) as usize;
                        map.tiles =
                            Arc::new(Tiles::new(side, side, vec![Tile::new(0); count]).unwrap());
                    }
                    _ => {}
                }
                let sprite = sprite_of(&mut one);
                sprite.color = LinearRgba::new(
                    dice.unit(),
                    dice.unit(),
                    dice.unit(),
                    0.3 + 0.7 * dice.unit(),
                );
                let x = f64::from(dice.unit()) * 60.0 - 30.0;
                sprite.transform = SpriteTransform::at(x, f64::from(dice.unit()) * 60.0 - 30.0)
                    .with_z(f64::from(dice.below(1000)))
                    .with_rotation(dice.unit());
                one
            };
            let mut alive: Vec<(SpriteId, Drawable)> = Vec::new();
            let mut frames = Vec::new();
            let kept = |report: &FrameReport, stage: &mut Stage| {
                let c = &report.counters;
                (
                    report.capture_hash,
                    (c.sprites, c.instances, c.draws),
                    stage.picture().map(|p| p.0),
                )
            };
            for t in 0..24 {
                stage.apply(|c| {
                    for _ in 0..12 {
                        let one = make(&mut dice);
                        match dice.below(3) {
                            0 if !alive.is_empty() => {
                                let at = dice.below(alive.len() as u32) as usize;
                                let (id, old) = &mut alive[at];
                                c.update_sprite(*id, one.clone());
                                *old = one;
                            }
                            1 if alive.len() > 30 => {
                                let at = dice.below(alive.len() as u32) as usize;
                                c.despawn_sprite(alive.remove(at).0);
                            }
                            _ => alive.push((c.spawn_sprite(one.clone()), one)),
                        }
                    }
                    for (id, one) in &mut alive {
                        if let Drawable::TileMap(map) = one {
                            let (side, _) = map.tiles.size();
                            let at = TileRegion::one(dice.below(side), dice.below(side));
                            let tile = [Tile::EMPTY, Tile::new(0)][dice.below(2) as usize];
                            Arc::make_mut(&mut map.tiles).set(at, &[tile]);
                            c.set_tiles(*id, at, vec![tile]);
                        }
                    }
                    c.draw_sprite(make(&mut dice));
                });
                if lose && t % 7 == 3 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let report = stage.frame();
                frames.push(kept(&report, &mut stage));
            }
            // Without the one that was for one frame only.
            let report = stage.frame();
            frames.push(kept(&report, &mut stage));
            (frames, alive, kinds)
        };
        let (expected, alive, _) = run(1, false);
        assert!(run(4, false).0 == expected);
        for (i, (a, b)) in expected.iter().zip(run(3, true).0).enumerate() {
            assert_eq!(a.1, b.1, "frame {i}");
            assert!(a.2 == b.2, "frame {i}");
        }
        // The same from nothing.
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            // The ids of the textures are the same, as they come in the same order.
            let _ = one_of_each(c);
            for (_, one) in alive {
                let _ = c.spawn_sprite(one);
            }
        });
        let report = stage.frame();
        let last = expected.last().unwrap();
        assert_eq!(report.counters.sprites, last.1.0);
        assert_eq!(report.counters.instances, last.1.1);
        assert!(stage.picture().map(|p| p.0) == last.2);
    }
}

/// The device is lost when kinds with details were there and are gone: what stays is drawn.
#[test]
fn a_lost_device_after_the_last_kind_is_gone() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let ids = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let _ = c.spawn_sprite(Sprite::new(None, Vec2::splat(64.0)));
            let kinds = one_of_each(c).into_iter();
            kinds.map(|one| c.spawn_sprite(one)).collect::<Vec<_>>()
        });
        stage.frame();
        stage.apply(|c| {
            for id in ids {
                c.despawn_sprite(id);
            }
        });
        stage.frame();
        stage.renderer.simulate_device_loss();
        let lost = stage.renderer.render(&stage.pool, &stage.input);
        assert!(lost.unwrap_err().is_device_lost());
        stage.renderer.recover(&adapter).unwrap();
        stage.frame();
        if let Some(picture) = stage.picture() {
            near(picture.at(32, 32), [1.0; 3]);
        }
    }
}

/// What has no meaning is left out with a warning, and comes back when it is right.
#[test]
fn nonsense_is_left_out() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let camera = dark(stage.camera());
        let mut kinds = stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            one_of_each(c)
        });
        let good = kinds.clone();
        for one in &mut kinds {
            match one {
                Drawable::NineSlice(slice) => slice.units_per_texel = f32::NAN,
                Drawable::Text(text) => {
                    text.atlas = GlyphAtlas::Distances {
                        range: 0.0,
                        alpha: false,
                    }
                }
                Drawable::Shape(shape) => shape.form = ShapeForm::Circle { radius: f32::NAN },
                Drawable::TileMap(map) => map.set.columns = 0,
                Drawable::Sprite(sprite) => sprite.size.x = f32::INFINITY,
                _ => panic!("a new kind"),
            }
        }
        let ids: Vec<_> = stage.apply(|c| kinds.drain(..).map(|one| c.spawn_sprite(one)).collect());
        let report = stage.any_frame();
        assert_eq!(report.counters.sprites, 0);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        stage.apply(|c| {
            for (id, one) in ids.iter().zip(good) {
                c.update_sprite(*id, one);
            }
        });
        assert_eq!(stage.frame().counters.sprites, 5);
        // Tiles for what is no map, and tiles that do not fit.
        stage.apply(|c| {
            c.set_tiles(ids[0], TileRegion::one(0, 0), vec![Tile::EMPTY]);
            c.set_tiles(ids[4], TileRegion::one(3, 0), vec![Tile::EMPTY]);
            c.set_tiles(ids[4], TileRegion::one(0, 0), Vec::new());
        });
        assert_eq!(stage.any_frame().warnings.len(), 2);
        // Nothing to see is no mistake.
        stage.apply(|c| {
            let texture = c.add_texture(square_field(1));
            let _ = c.spawn_sprite(Text::new(texture, GlyphAtlas::Coverage, []));
            let _ = c.spawn_sprite(Shape::new(ShapeForm::Circle { radius: 0.0 }));
        });
        assert_eq!(stage.frame().counters.sprites, 5);
    }
}

/// With its pipelines made ahead of time nothing waits for one, whatever comes first.
#[test]
fn everything_can_be_made_ahead_of_time() {
    for adapter in adapters() {
        let mut stage = Stage::flat(&adapter);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap();
        let executor = Executor::new(&pool, AsyncConfig::default()).unwrap();
        let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
        assert!(keys.len() > 40);
        stage.renderer.prewarm(&keys, &executor).unwrap();
        let start = std::time::Instant::now();
        while stage.renderer.prewarm_progress(&keys).ready < keys.len() {
            assert_eq!(stage.renderer.prewarm_progress(&keys).failed, 0);
            assert!(start.elapsed().as_secs() < 60);
            stage.any_frame();
            std::thread::yield_now();
        }
        let camera = dark(Camera2d {
            object_ids: true,
            ..stage.camera()
        });
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let over = LayerDesc {
                space: LayerSpace::Overlay,
                ..LayerDesc::default()
            };
            c.set_layer(Layer(1), over);
            for mut one in one_of_each(c) {
                let _ = c.spawn_sprite(one.clone());
                sprite_of(&mut one).layer = Layer(1);
                let _ = c.spawn_sprite(one);
            }
        });
        let report = stage.frame();
        assert_eq!(report.counters.sprites, 10);
        assert_eq!(report.counters.pipeline_compiles, 0);
    }
}

/// The UI path and a text draw from the same texture.
#[test]
fn the_ui_path_shares_an_atlas() {
    for adapter in adapters() {
        let features: Vec<Box<dyn RenderFeature>> = vec![
            Box::new(Scene2d::new().unwrap()),
            Box::new(UiRenderer::new()),
        ];
        let mut stage = Stage::with(&adapter, 1, features);
        let camera = dark(stage.camera());
        let target = stage.target();
        stage.apply(|c| {
            let _ = c.spawn_camera_2d(camera);
            let bytes = (0..64u32).map(|i| (i * 4) as u8).collect();
            let atlas = ImageData::new(ImageFormat::R8Unorm, 8, 8, bytes).unwrap();
            let atlas = c.add_texture(atlas);
            let glyph = Glyph::new(
                Vec2::new(-32.0, 0.0),
                Vec2::splat(32.0),
                TexelRect::new(0, 0, 8, 8),
            );
            let _ = c.spawn_sprite(Text::new(atlas, GlyphAtlas::Coverage, [glyph]));
            let mut ui = UiFrame::new(target);
            let quad = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(x, y)| {
                let at = Vec2::new(32.0 + x * 32.0, y * 32.0);
                UiVertex::new(at, Vec2::new(x, y), [255; 4])
            });
            ui.push_mesh(
                UiTexture::AssetCoverage(atlas),
                None,
                &quad,
                &[0, 1, 2, 0, 2, 3],
            )
            .unwrap();
            c.set_ui(ui);
        });
        stage.frame();
        if let Some(picture) = stage.picture() {
            // Not at the border, where a text does not take from beyond its glyph.
            for y in 3..29 {
                for x in 3..29 {
                    let (a, b) = (picture.at(x, y), picture.at(x + 32, y));
                    assert!(a[0].abs_diff(b[0]) <= 2, "{x} {y}: {a:?} {b:?}");
                }
            }
        }
    }
}
