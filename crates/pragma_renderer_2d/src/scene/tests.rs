//! The order and the culling of sprites against naive ones, on the null backend.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use pragma_math::{DVec2, Vec2};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::PoolConfig;
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, FrameReport, ImageData, ImageFormat, RenderLayers, RenderTarget, Renderer,
    RendererDescriptor, SpatialFrame, SpatialFrameId, SurfaceDesc, TextureId,
};

use super::*;
use crate::{
    CameraSize, Glyph, GlyphAtlas, Shape, ShapeForm, SpriteBlend, SpriteOrder, TexelRect, Text,
    TileMap, TileSet, Tiles,
};

/// The feature in the renderer, with a hand of the test's on it.
struct Shared(Arc<Mutex<Scene2d>>);

impl RenderFeature for Shared {
    fn name(&self) -> &'static str {
        "2d"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.0.lock().unwrap().init(cx)
    }
    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.0.lock().unwrap().extract(cx)
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.0.lock().unwrap().prepare(cx)
    }
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        self.0.lock().unwrap().build(graph, view)
    }
}

struct Stage {
    renderer: Renderer,
    scene: Arc<Mutex<Scene2d>>,
    pool: ThreadPool,
    target: RenderTarget,
    input: FrameInput,
}

const SIZE: (u32, u32) = (320, 200);

impl Stage {
    fn new(workers: usize) -> Self {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let scene = Arc::new(Mutex::new(Scene2d::new().unwrap()));
        let mut renderer = Renderer::new(
            &adapter,
            &RendererDescriptor::default(),
            vec![Box::new(Shared(scene.clone()))],
        )
        .unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: SIZE.0,
                height: SIZE.1,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            scene,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            target: RenderTarget::Surface(surface),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn frame(&mut self, change: impl FnOnce(&mut SceneCommands)) -> FrameReport {
        let mut commands = self.renderer.commands();
        change(&mut commands);
        self.renderer.apply(commands).unwrap();
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        report
    }
}

/// A sequence of numbers that is the same in every run.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n
    }
    fn float(&mut self, reach: f64) -> f64 {
        (self.below(1 << 20) as f64 / (1u64 << 19) as f64 - 1.0) * reach
    }
}

struct World {
    sprites: BTreeMap<SpriteId, (u64, Sprite)>,
    turns: u64,
    layers: BTreeMap<Layer, LayerDesc>,
    frames: BTreeMap<SpatialFrameId, (DVec3, f64)>,
    textures: Vec<Option<TextureId>>,
}

impl World {
    fn sprite(&self, dice: &mut Dice) -> Sprite {
        let frames: Vec<_> = self.frames.keys().copied().collect();
        let frame = match dice.below(3) {
            0 => frames.get(dice.below(4) as usize).copied(),
            _ => None,
        };
        let blends = [
            SpriteBlend::Alpha,
            SpriteBlend::Additive,
            SpriteBlend::Multiply,
            SpriteBlend::Opaque,
        ];
        Sprite {
            blend: blends[dice.below(4) as usize],
            layer: Layer(dice.below(5) as i16 - 2),
            pivot: Vec2::new(dice.float(1.0) as f32, dice.float(1.0) as f32),
            sort_point: Vec2::new(0.0, dice.float(1.0) as f32),
            transform: self.place(dice),
            visible: dice.below(12) != 0,
            frame,
            ..Sprite::new(
                self.textures[dice.below(3) as usize],
                Vec2::new(dice.float(3.0) as f32, dice.float(3.0) as f32),
            )
        }
    }

    fn place(&self, dice: &mut Dice) -> SpriteTransform {
        // Many at the same height.
        let z = dice.below(4) as f64 - 1.5;
        SpriteTransform::at(dice.float(30.0), (dice.float(20.0) * 2.0).round() / 2.0)
            .with_z(z)
            .with_rotation(if dice.below(2) == 0 {
                0.0
            } else {
                dice.float(3.0) as f32
            })
    }

    fn layer(&self, layer: Layer) -> LayerDesc {
        self.layers.get(&layer).copied().unwrap_or_default()
    }

    /// A point of a frame in the world.
    fn point(&self, sprite: &Sprite, x: f64, y: f64) -> Option<DVec2> {
        let (origin, turn) = match sprite.frame {
            None => (DVec3::ZERO, 0.0),
            Some(frame) => *self.frames.get(&frame)?,
        };
        let (sin, cos) = turn.sin_cos();
        Some(DVec2::new(
            origin.x + x * cos - y * sin,
            origin.y + x * sin + y * cos,
        ))
    }

    /// All that can be drawn, in their order.
    fn order(&self, now: &[Sprite]) -> Vec<Sprite> {
        let lasting = self.sprites.values().map(|&(turn, sprite)| (turn, sprite));
        let frame = (0u64..).zip(now).map(|(i, s)| ((1 << 47) + i, *s));
        let mut all: Vec<_> = lasting
            .chain(frame)
            .filter(|(_, s)| s.visible && s.size.x != 0.0 && s.size.y != 0.0)
            .filter_map(|(turn, s)| {
                let at = s.transform.position + s.sort_point.as_dvec2();
                let world = self.point(&s, at.x, at.y)?;
                let height = match self.layer(s.layer).order {
                    SpriteOrder::Z => s.transform.z,
                    SpriteOrder::Y => -world.y,
                };
                Some((s.layer, height, turn, s))
            })
            .collect();
        all.sort_by(|a, b| {
            (a.0.cmp(&b.0))
                .then(a.1.total_cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        all.into_iter().map(|(.., s)| s).collect()
    }

    /// The corners in the axes of the camera, from its middle.
    fn corners(&self, s: &Sprite, camera: &Camera2d) -> [DVec2; 4] {
        let (sin, cos) = f64::from(s.transform.rotation).sin_cos();
        let (turn_sin, turn_cos) = f64::from(-camera.rotation).sin_cos();
        [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|(u, v)| {
            let x = (u - f64::from(s.pivot.x)) * f64::from(s.size.x);
            let y = (v - f64::from(s.pivot.y)) * f64::from(s.size.y);
            let at = s.transform.position + DVec2::new(x * cos - y * sin, x * sin + y * cos);
            let p = self.point(s, at.x, at.y).unwrap() - camera.position;
            DVec2::new(
                p.x * turn_cos - p.y * turn_sin,
                p.x * turn_sin + p.y * turn_cos,
            )
        })
    }
}

/// Whether two convex shapes with four corners overlap by more than a hair.
fn overlap(a: &[DVec2; 4], b: &[DVec2; 4]) -> bool {
    let apart = |a: &[DVec2; 4], b: &[DVec2; 4]| {
        (0..4).any(|i| {
            let edge = a[(i + 1) % 4] - a[i];
            let normal = DVec2::new(-edge.y, edge.x).normalize_or(DVec2::X);
            let reach = |s: &[DVec2; 4]| {
                let along = s.map(|p| p.dot(normal));
                let least = along.iter().copied().fold(f64::INFINITY, f64::min);
                let most = along.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                (least, most)
            };
            let (a, b) = (reach(a), reach(b));
            a.1 <= b.0 + 1e-3 || b.1 <= a.0 + 1e-3
        })
    };
    !apart(a, b) && !apart(b, a)
}

/// Whether `shape` covers a point, by a hair more.
fn covers(shape: &[DVec2; 4], p: DVec2) -> bool {
    let sides = [0, 1, 2, 3].map(|i| {
        let edge = shape[(i + 1) % 4] - shape[i];
        let to = p - shape[i];
        (edge.x * to.y - edge.y * to.x) / edge.length()
    });
    sides.iter().all(|s| *s > -1e-3) || sides.iter().all(|s| *s < 1e-3)
}

/// The sprites of view `at`, as the draws have them.
fn drawn(scene: &Scene2d, at: usize) -> Vec<Sprite> {
    let list = &scene.lists[at];
    let slots = list.entries();
    let mut sprites = Vec::new();
    let mut next = 0;
    for run in &list.runs {
        assert_eq!(run.first, next, "the draws follow each other");
        next += run.count;
        let look = scene.store.look(run.look).unwrap();
        for slot in &slots[run.first as usize..next as usize] {
            let sprite = *scene.store.sprite(*slot).unwrap();
            assert_eq!(sprite.texture, look.texture);
            sprites.push(sprite);
        }
    }
    assert_eq!(next, list.count);
    sprites
}

/// Hundreds of frames of a world in which all kinds of things happen: the order is that of a plain sort,
/// nothing that a camera sees is missing, and what is missing is hidden or outside.
#[test]
fn everything_seen_is_drawn_in_its_order() {
    for seed in 1..=6u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut stage = Stage::new(1 + (seed % 3) as usize);
        let mut world = World {
            sprites: BTreeMap::new(),
            turns: 0,
            layers: BTreeMap::new(),
            frames: BTreeMap::new(),
            textures: vec![None],
        };
        let mut camera = Camera2d {
            size: CameraSize::Height(14.0),
            rotation: if seed % 2 == 0 { 0.4 } else { 0.0 },
            ..Camera2d::new(stage.target)
        };
        let mut camera_id = None;
        for step in 0..150 {
            let mut now = Vec::new();
            let report = stage.frame(|c| {
                if step == 0 {
                    for _ in 0..2 {
                        let image = pragma_renderer_core::ImageData::new(
                            pragma_renderer_core::ImageFormat::Rgba8Unorm,
                            1,
                            1,
                            vec![255; 4],
                        );
                        world.textures.push(Some(c.add_texture(image.unwrap())));
                    }
                    camera_id = Some(c.spawn_camera_2d(camera));
                }
                // Some frames change nothing, some one thing, some a lot.
                let changes = [0, 1, 1, 3, 60][dice.below(5) as usize];
                let ids: Vec<_> = world.sprites.keys().copied().collect();
                let any = |dice: &mut Dice| ids.get(dice.below(ids.len().max(1) as u64) as usize);
                for _ in 0..changes {
                    match dice.below(16) {
                        0..=4 => {
                            let sprite = world.sprite(&mut dice);
                            let id = c.spawn_sprite(sprite);
                            world.sprites.insert(id, (world.turns, sprite));
                            world.turns += 1;
                        }
                        5..=9 => {
                            if let Some(id) = any(&mut dice)
                                && let Some((_, sprite)) = world.sprites.get(id).copied()
                            {
                                let mut transform = world.place(&mut dice);
                                if dice.below(2) == 0 {
                                    // Only a little.
                                    transform = sprite.transform;
                                    transform.position.x += dice.float(0.5);
                                }
                                world.sprites.get_mut(id).unwrap().1.transform = transform;
                                c.set_sprite_transform(*id, transform);
                            }
                        }
                        10..=11 => {
                            if let Some(id) = any(&mut dice) {
                                let sprite = world.sprite(&mut dice);
                                if let Some(entry) = world.sprites.get_mut(id) {
                                    entry.1 = sprite;
                                    c.update_sprite(*id, sprite);
                                }
                            }
                        }
                        12 => {
                            if let Some(id) = any(&mut dice)
                                && world.sprites.remove(id).is_some()
                            {
                                c.despawn_sprite(*id);
                            }
                        }
                        13 => {
                            let layer = Layer(dice.below(5) as i16 - 2);
                            let desc = LayerDesc {
                                order: [SpriteOrder::Z, SpriteOrder::Y][dice.below(2) as usize],
                                layers: RenderLayers(if dice.below(5) == 0 { 2 } else { 1 }),
                                ..LayerDesc::default()
                            };
                            world.layers.insert(layer, desc);
                            c.set_layer(layer, desc);
                        }
                        14 => {
                            let place = (
                                DVec3::new(dice.float(3000.0).round() / 100.0, 1.0, 0.0),
                                dice.float(1.0),
                            );
                            let frame = SpatialFrame::new(place.0, DQuat::from_rotation_z(place.1));
                            let id = world.frames.keys().next().copied();
                            match (dice.below(3), id) {
                                (0, Some(id)) => {
                                    world.frames.remove(&id);
                                    c.remove_spatial_frame(id);
                                }
                                (1, Some(id)) => {
                                    world.frames.insert(id, place);
                                    c.update_spatial_frame(id, frame);
                                }
                                _ => {
                                    world.frames.insert(c.add_spatial_frame(frame), place);
                                }
                            }
                        }
                        _ => {
                            camera.position = DVec2::new(dice.float(10.0), dice.float(6.0));
                            camera.layers = RenderLayers(1);
                            c.update_camera_2d(camera_id.unwrap(), camera);
                        }
                    }
                }
                // They make every list anew: some worlds have none, so that lists have to last.
                let once = if seed > 3 {
                    0
                } else {
                    [0, 2, 5][dice.below(3) as usize]
                };
                for _ in 0..once {
                    let sprite = world.sprite(&mut dice);
                    c.draw_sprite(sprite);
                    now.push(sprite);
                }
                if step == 100 {
                    // Fills the view from here on, somewhere in the middle of the order.
                    let sprite = Sprite {
                        blend: SpriteBlend::Opaque,
                        ..Sprite::new(None, Vec2::splat(200.0))
                    };
                    world
                        .sprites
                        .insert(c.spawn_sprite(sprite), (world.turns, sprite));
                    world.turns += 1;
                }
            });
            let scene = stage.scene.lock().unwrap();
            let right = world.order(&now);
            let order: Vec<_> = scene
                .store
                .order
                .iter()
                .map(|item| *scene.store.sprite(item.slot).unwrap())
                .collect();
            assert_eq!(order, right, "seed {seed}, step {step}");

            let mut drawn = drawn(&scene, 0).into_iter().peekable();
            let half = DVec2::new(14.0 * 0.8, 7.0);
            let screen = [
                DVec2::new(-half.x, -half.y),
                DVec2::new(half.x, -half.y),
                DVec2::new(half.x, half.y),
                DVec2::new(-half.x, half.y),
            ];
            let shown = |s: &Sprite| world.layer(s.layer).layers.0 & camera.layers.0 != 0;
            // From here on nothing below is seen.
            let cover = right.iter().rposition(|s| {
                s.blend == SpriteBlend::Opaque
                    && shown(s)
                    && screen
                        .iter()
                        .all(|p| covers(&world.corners(s, &camera), *p))
            });
            for (at, sprite) in right.iter().enumerate() {
                if drawn.next_if_eq(sprite).is_some() {
                    assert!(shown(sprite));
                    continue;
                }
                let hidden = cover.is_some_and(|cover| at < cover);
                assert!(
                    !shown(sprite) || hidden || !overlap(&world.corners(sprite, &camera), &screen),
                    "seed {seed}, step {step}: {sprite:?} is missing"
                );
            }
            assert_eq!(drawn.next(), None, "seed {seed}, step {step}: out of order");
            if step > 100 && cover == Some(right.len() - 1) {
                assert_eq!(report.counters.sprites, 1);
            }
        }
    }
}

/// So many new sprites at once that they are sorted in parts on the pool, twice: the order is that of
/// a plain sort, for any number of workers.
#[test]
fn many_new_sprites_are_sorted_alike_by_any_number_of_workers() {
    let mut hashes = Vec::new();
    for workers in [1, 2, 4] {
        let mut stage = Stage::new(workers);
        let target = stage.target;
        let mut dice = Dice(7);
        let mut right: Vec<(i16, i64, usize)> = Vec::new();
        // 45,000 are six parts, which is no power of two; then as many again between those.
        for count in [45_000, 20_001] {
            let report = stage.frame(|c| {
                if right.is_empty() {
                    let _ = c.spawn_camera_2d(Camera2d::new(target));
                }
                for _ in 0..count {
                    // Many are equal, and have to stay in the order of spawning.
                    let (layer, z) = (dice.below(3) as i16, dice.below(5000) as i64);
                    right.push((layer, z, right.len()));
                    let _ = c.spawn_sprite(Sprite {
                        layer: Layer(layer),
                        transform: SpriteTransform::at(0.0, 0.0).with_z(z as f64),
                        ..Sprite::default()
                    });
                }
            });
            let mut sorted = right.clone();
            sorted.sort();
            let scene = stage.scene.lock().unwrap();
            // Slots are given in the order of spawning.
            let slots: Vec<_> = scene
                .store
                .order
                .iter()
                .map(|item| item.slot as usize)
                .collect();
            assert!(slots.into_iter().eq(sorted.iter().map(|&(.., at)| at)));
            hashes.push(report.capture_hash);
        }
    }
    assert_eq!(hashes[..2], hashes[2..4]);
    assert_eq!(hashes[..2], hashes[4..]);
}

/// Thousands that move at once are worked out in ranges on the pool: records, bounds and order are those
/// of a sprite that is worked out alone, whatever else happens to some of them, for any number of workers.
#[test]
fn many_that_move_are_right_on_any_number_of_workers() {
    let mut hashes = Vec::new();
    for workers in [1, 2, 4] {
        let mut stage = Stage::new(workers);
        let target = stage.target;
        let mut dice = Dice(11);
        let mut all: Vec<(SpriteId, Sprite)> = Vec::new();
        let sunk = Layer(1);
        let mut order = SpriteOrder::Y;
        stage.frame(|c| {
            let _ = c.spawn_camera_2d(Camera2d::new(target));
            c.set_layer(
                sunk,
                LayerDesc {
                    order,
                    ..LayerDesc::default()
                },
            );
            for i in 0..6000 {
                let sprite = Sprite {
                    layer: Layer(dice.below(2) as i16),
                    object: i % 7,
                    // Some are over the border of a cell.
                    transform: SpriteTransform::at(512.0 + dice.float(9.0), dice.float(9.0)),
                    ..Sprite::default()
                };
                all.push((c.spawn_sprite(sprite), sprite));
            }
        });
        for step in 0..12 {
            // Few, so many that it is worth it to go through all, and enough for the pool.
            let share = [100, 40, 2][step % 3];
            let report = stage.frame(|c| {
                if step == 6 {
                    order = SpriteOrder::Z;
                    c.set_layer(sunk, LayerDesc::default());
                }
                let mut gone = Vec::new();
                for (at, (id, sprite)) in all.iter_mut().enumerate() {
                    if dice.below(share) == 0 {
                        continue;
                    }
                    sprite.transform.position += DVec2::new(dice.float(0.1), dice.float(0.1));
                    sprite.transform.rotation = dice.float(3.0) as f32;
                    match dice.below(200) {
                        0 => sprite.visible = !sprite.visible,
                        1 => sprite.object = dice.below(9),
                        2 => sprite.blend = SpriteBlend::Multiply,
                        3 => sprite.transform.z = dice.float(4.0),
                        4 => sprite.size.x = 0.0,
                        5 => sprite.layer = Layer(dice.below(3) as i16),
                        6 => {
                            gone.push(at);
                            c.despawn_sprite(*id);
                            continue;
                        }
                        7 => sprite.size.x = 1.0,
                        _ => {
                            c.set_sprite_transform(*id, sprite.transform);
                            continue;
                        }
                    }
                    c.update_sprite(*id, *sprite);
                }
                for at in gone.into_iter().rev() {
                    all.remove(at);
                }
            });
            hashes.push((report.capture_hash, report.counters.upload_bytes));
            let scene = stage.scene.lock().unwrap();
            let store = &scene.store;
            // Those that are left are in the order of spawning.
            let seen = |sprite: &Sprite| sprite.visible && sprite.size.x > 0.0;
            let mut right: Vec<_> = all.iter().filter(|(_, sprite)| seen(sprite)).collect();
            right.sort_by(|(_, a), (_, b)| {
                let height = |s: &Sprite| match order {
                    SpriteOrder::Y if s.layer == sunk => -s.transform.position.y,
                    _ => s.transform.z,
                };
                (a.layer.cmp(&b.layer)).then(height(a).total_cmp(&(height(b))))
            });
            assert_eq!(store.order.len(), right.len(), "step {step}");
            for (item, (_, sprite)) in store.order.iter().zip(right) {
                let slot = item.slot;
                assert_eq!(store.sprite(slot), Some(sprite), "step {step}");
                let bounds = &store.bounds[slot as usize];
                let centre = DVec3::new(
                    (sprite.transform.position.x / 1024.0).round() * 1024.0,
                    0.0,
                    0.0,
                );
                let shape = record::Shape::of(sprite, centre).unwrap().unwrap();
                assert_eq!(*bounds, shape.bounds(sprite, bounds.cell), "step {step}");
                let record = store.records.get(slot).unwrap();
                let object = u32::from_le_bytes(record[12..16].try_into().unwrap());
                assert_eq!(object == 0, sprite.object == 0, "step {step}");
                assert_eq!(record, shape.record(sprite, object, 0), "step {step}");
            }
        }
    }
    assert_eq!(hashes[..12], hashes[12..24]);
    assert_eq!(hashes[..12], hashes[24..]);
}

/// A crowd that leaves the view and comes back, each at its place in the order.
#[test]
fn a_crowd_leaves_the_view_and_comes_back() {
    for order in [SpriteOrder::Z, SpriteOrder::Y] {
        for count in [100u32, 3000] {
            let mut stage = Stage::new(2);
            let target = stage.target;
            let mut ids = Vec::new();
            let place = |i: u32, x: f64| {
                // A little up as well: the key of a y-sorted one changes, its place does not.
                SpriteTransform::at(x, f64::from(i) * 1.0e-3 + x * 1.0e-6)
            };
            stage.frame(|c| {
                let _ = c.spawn_camera_2d(Camera2d::new(target));
                c.set_layer(
                    Layer(0),
                    LayerDesc {
                        order,
                        ..LayerDesc::default()
                    },
                );
                for i in 0..count {
                    ids.push(c.spawn_sprite(Sprite::default().with_transform(place(i, 0.0))));
                }
            });
            for (x, seen) in [(1.0, count), (100.0, 0), (101.0, 0), (2.0, count)] {
                let report = stage.frame(|c| {
                    for (i, id) in (0..).zip(&ids) {
                        c.set_sprite_transform(*id, place(i, x));
                    }
                });
                assert_eq!(report.counters.sprites, seen, "{order:?}, {count} at {x}");
            }
        }
    }
}

#[test]
fn still_sprites_cost_nothing() {
    let mut stage = Stage::new(2);
    let target = stage.target;
    let mut ids = Vec::new();
    stage.frame(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        for i in 0..5000 {
            let at = SpriteTransform::at(f64::from(i % 100) * 0.1 - 5.0, f64::from(i / 100) * 0.1);
            ids.push(c.spawn_sprite(Sprite::default().with_transform(at)));
        }
        c.draw_sprite(Sprite::default());
    });
    let revision = |stage: &Stage| {
        let scene = stage.scene.lock().unwrap();
        (scene.store.revision, scene.store.moves)
    };
    let before = revision(&stage);
    let still = |c: &mut SceneCommands| c.draw_sprite(Sprite::default());
    // The first frames also bring what all of them share.
    for _ in 0..3 {
        stage.frame(still);
    }
    let report = stage.frame(still);
    assert_eq!(revision(&stage), before);
    assert_eq!(report.counters.sprites, 5001);
    // What the views and the draws of a frame take, whatever is in it.
    let ring = report.counters.upload_bytes;
    assert!(ring < 1024, "{ring}");
    assert_eq!(report.counters.draws, 1);
    // One that moves within its cell and stays in view: its record goes up, the order and the list stay.
    let report = stage.frame(|c| {
        still(c);
        c.set_sprite_transform(ids[40], SpriteTransform::at(0.3, 0.2));
    });
    assert_eq!(revision(&stage), (before.0, before.1 + 1));
    assert_eq!(
        report.counters.upload_bytes,
        ring + u64::from(record::RECORD)
    );
    // Out of view: the list is made anew.
    let report = stage.frame(|c| {
        still(c);
        c.set_sprite_transform(ids[40], SpriteTransform::at(100.0, 0.2));
    });
    assert_eq!(
        (report.counters.sprites, report.counters.culled_sprites),
        (5000, 1)
    );
}

/// Whatever becomes of texts, shapes and maps, their memory comes back.
#[test]
fn kinds_give_back_what_they_had() {
    let mut stage = Stage::new(2);
    let target = stage.target;
    let glyphs = |count: u8| {
        let glyph = |i| {
            let at = Vec2::new(f32::from(i), 0.0);
            Glyph::new(at, Vec2::ONE, TexelRect::new(0, 0, 8, 8))
        };
        (0..count).map(glyph)
    };
    let mut ids = Vec::new();
    let mut texture = None;
    let circle = Shape::new(ShapeForm::Circle { radius: 1.0 });
    stage.frame(|c| {
        let _ = c.spawn_camera_2d(Camera2d::new(target));
        let image = ImageData::new(ImageFormat::Rgba8Unorm, 8, 8, vec![255; 256]).unwrap();
        let image = c.add_texture(image);
        texture = Some(image);
        for i in 0..40u8 {
            let tiles = Tiles::new(4, 4, vec![Tile::new(0); 16]).unwrap();
            ids.push(match i % 3 {
                0 => c.spawn_sprite(Text::new(image, GlyphAtlas::Coverage, glyphs(i))),
                1 => c.spawn_sprite(circle),
                _ => c.spawn_sprite(TileMap::new(
                    image,
                    TileSet::new((8, 8), 1),
                    tiles,
                    Vec2::ONE,
                )),
            });
        }
        c.draw_sprite(circle);
    });
    let used = |stage: &Stage| stage.scene.lock().unwrap().store.details.len();
    // One slot and one for two glyphs each; the first text is empty and not there.
    let texts = (3..40)
        .step_by(3)
        .map(|i: usize| 1 + i.div_ceil(2))
        .sum::<usize>();
    assert_eq!(used(&stage), texts + 27);
    // All of them another kind, one of them a longer text.
    stage.frame(|c| {
        for (i, id) in ids.iter().enumerate() {
            match i % 3 {
                0 => c.update_sprite(*id, circle),
                1 => c.update_sprite(*id, Sprite::default()),
                _ => {
                    let atlas = GlyphAtlas::Coverage;
                    c.update_sprite(*id, Text::new(texture.unwrap(), atlas, glyphs(3)));
                }
            }
        }
    });
    // What is gone gives its memory back in the frame after.
    stage.frame(|_| {});
    assert_eq!(used(&stage), 14 + 13 * 3);
    stage.frame(|c| {
        for id in &ids {
            c.despawn_sprite(*id);
        }
    });
    stage.frame(|_| {});
    assert_eq!(used(&stage), 0);
}

/// While the scene is left out nothing looks at what changed, so that what comes and goes must leave nothing behind.
#[test]
fn what_is_never_looked_at_leaves_nothing_behind() {
    let stage = Stage::new(1);
    let scene = Arc::clone(&stage.scene);
    let kept = stage.renderer.commands().reserve::<SpriteId>();
    let mut scene = scene.lock().unwrap();
    let store = &mut scene.store;
    let sprite = || Drawable::from(Sprite::new(None, Vec2::ONE));
    assert!(store.set(kept, sprite()).unwrap());
    for _ in 0..1000 {
        let commands = stage.renderer.commands();
        let ids: [SpriteId; 3] = std::array::from_fn(|_| commands.reserve());
        store.begin_frame();
        for id in ids {
            assert!(store.set(id, sprite()).unwrap());
        }
        for id in ids {
            assert!(store.remove(id));
            assert!(!store.set(id, sprite()).unwrap(), "it is gone for good");
        }
        store.end_frame();
        // Ids are used again.
        for id in ids {
            commands.ids().release(id);
        }
    }
    assert_eq!(store.waiting(), (4, 4, 0));
}
