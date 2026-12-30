//! Sprites keep their memory: how often a frame allocates does not depend on how many there are. A test
//! of its own, because it counts for the whole process.
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

use std::sync::Arc;

use pragma_math::{DVec2, Vec2};
use pragma_renderer_2d::{
    Camera2d, CameraSize, Glyph, GlyphAtlas, Layer, LayerDesc, Light2d, Occluder2d, PointLight2d,
    Polygon2d, Scene2d, Scene2dCommands, Shadow2d, Shape, ShapeForm, Sprite, SpriteOrder,
    SpriteTransform, TexelRect, Text, Tile, TileAnimation, TileFrame, TileMap, TileRegion, TileSet,
    Tiles,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, ImageData, ImageFormat, RenderTarget, Renderer, RendererDescriptor, SceneCommands,
    SurfaceDesc,
};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

/// Allocations inside 32 frames of `render`. A tenth of the sprites moves up and down past others, some
/// are given anew for each frame, and the camera moves. Behind them is a map with animated tiles, some of
/// which change, and among them are texts and shapes, which move too.
/// With `lamps` all of it is lit; some of them move. With `shadows` they have some, of the map, of a tenth of the
/// sprites, which move, and of polygons.
fn allocations(sprites: u32, workers: usize, lamps: u32, shadows: bool) -> usize {
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut renderer = Renderer::new(
        &adapter,
        &RendererDescriptor::default(),
        vec![Box::new(Scene2d::new().unwrap())],
    )
    .unwrap();
    let surface = renderer
        .add_offscreen_surface(&SurfaceDesc {
            width: 64,
            height: 64,
            ..SurfaceDesc::default()
        })
        .unwrap();
    let mut commands = renderer.commands();
    let camera = |t: u32| Camera2d {
        position: DVec2::new(f64::from(t % 7), 0.0),
        size: CameraSize::Height(32.0),
        ..Camera2d::new(RenderTarget::Surface(surface))
    };
    let view = commands.spawn_camera_2d(camera(0));
    commands.set_layer(
        Layer(0),
        LayerDesc {
            order: SpriteOrder::Y,
            ..LayerDesc::default()
        },
    );
    let place = |i: u32, t: u32| {
        let y = f64::from(i / 100) * 0.1 - 10.0 + f64::from(t % 5);
        SpriteTransform::at(f64::from(i % 100) - 50.0, y)
    };
    let sprite = |i, t| Sprite {
        casts_shadow: shadows && i % 10 == 0,
        ..Sprite::new(None, Vec2::ONE).with_transform(place(i, t))
    };
    let ids: Vec<_> = (0..sprites)
        .map(|i| commands.spawn_sprite(sprite(i, 0)))
        .collect();
    let texels = vec![255; 16 * 16 * 4];
    let image = ImageData::new(ImageFormat::Rgba8Unorm, 16, 16, texels).unwrap();
    let texture = commands.add_texture(image);
    let frames = [0, 2].map(|tile| TileFrame {
        tile,
        seconds: 0.05,
    });
    let set = TileSet {
        animations: Arc::from([TileAnimation {
            tile: 1,
            frames: frames.to_vec(),
        }]),
        ..TileSet::new((8, 8), 2)
    };
    let side = 64 + sprites / 100;
    let tiles = vec![Tile::new(1); (side * side) as usize];
    let tiles = Tiles::new(side, side, tiles).unwrap();
    let mut map = TileMap::new(texture, set, tiles, Vec2::ONE);
    map.sprite.layer = Layer(-1);
    map.sprite.casts_shadow = shadows;
    map.sprite.transform = SpriteTransform::at(-40.0, -40.0);
    let map = commands.spawn_sprite(map);
    let others: Vec<_> = (0..sprites / 50)
        .map(|i| {
            let transform = place(i * 50, 0);
            let id = if i % 2 == 0 {
                let glyph = |x| {
                    let at = Vec2::new(f32::from(x), 0.0);
                    Glyph::new(at, Vec2::ONE, TexelRect::new(0, 0, 8, 8))
                };
                let mut text = Text::new(texture, GlyphAtlas::Coverage, (0..12u8).map(glyph));
                text.sprite.transform = transform;
                // In layers of their own: a draw allocates in the RHI, and these are few.
                text.sprite.layer = Layer(1);
                commands.spawn_sprite(text)
            } else {
                let mut shape = Shape::new(ShapeForm::Circle { radius: 1.0 });
                shape.sprite.transform = transform;
                shape.sprite.layer = Layer(2);
                commands.spawn_sprite(shape)
            };
            (id, i * 50)
        })
        .collect();
    let lamp = |i: u32, t: u32| {
        Light2d::Point(PointLight2d {
            position: place(i * 37 % 4000, t).position,
            range: 3.0,
            shadows: shadows.then(Shadow2d::default),
            ..PointLight2d::default()
        })
    };
    let lights: Vec<_> = (0..lamps)
        .map(|i| commands.spawn_light_2d(lamp(i, 0)))
        .collect();
    if shadows {
        let wall = Occluder2d::new(Polygon2d::rectangle(Vec2::ONE).unwrap());
        for i in 0..sprites / 10 {
            commands.spawn_occluder_2d(Occluder2d {
                transform: place(i * 3, 0),
                ..wall.clone()
            });
        }
    }
    renderer.apply(commands).unwrap();
    let config = PoolConfig::default().with_workers(workers);
    let pool = ThreadPool::new(config.with_watchdog(None)).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let mut report = renderer.render(&pool, &input).unwrap();
    let mut count = 0;
    for t in 0..96u32 {
        let mut commands: SceneCommands = renderer.commands();
        commands.update_camera_2d(view, camera(t));
        for (i, id) in (0u32..).zip(&ids).step_by(10) {
            commands.set_sprite_transform(*id, place(i, t));
        }
        for (id, i) in others.iter().step_by(5) {
            commands.set_sprite_transform(*id, place(*i, t));
        }
        for (i, id) in (0u32..).zip(&lights).step_by(3) {
            commands.update_light_2d(*id, lamp(i, t));
        }
        for i in 0..sprites / 100 {
            let at = TileRegion::one(i % side, t % side);
            commands.set_tiles(map, at, vec![Tile::new((t % 3) as u16)]);
        }
        for i in 0..sprites / 10 {
            commands.draw_sprite(sprite(i, t / 3));
        }
        renderer.apply(commands).unwrap();
        input = input.next(1.0 / 60.0);
        let region = stats_alloc::Region::new(ALLOCATOR);
        renderer.render_into(&pool, &input, &mut report).unwrap();
        let change = region.change();
        let (seen, culled) = (report.counters.sprites, report.counters.culled_sprites);
        assert!(
            seen > 0 && culled > 0,
            "{seen} and {culled}: {:?}",
            report.warnings
        );
        if t >= 64 {
            count += change.allocations + change.reallocations;
        }
    }
    count
}

#[test]
fn a_frame_allocates_the_same_whatever_it_shows() {
    for workers in [1, 4] {
        // Now and then another thread of the process allocates once meanwhile: the smaller of two.
        let [few, many, lit, crowded] =
            [(500, 0), (40_000, 0), (500, 8), (500, 400)].map(|(sprites, lamps)| {
                [0; 2]
                    .map(|_| allocations(sprites, workers, lamps, false))
                    .into_iter()
                    .min()
                    .unwrap()
            });
        println!("{workers} workers: {few} allocations with 500 sprites, {many} with 40,000");
        assert!(many <= few + 8, "{many} instead of {few}");
        println!("{lit} with 8 lamps, {crowded} with 400");
        assert!(crowded <= lit + 8, "{crowded} instead of {lit}");
        let [few, many] = [500, 20_000].map(|sprites| {
            let twice = [0; 2].map(|_| allocations(sprites, workers, 40, true));
            twice.into_iter().min().unwrap()
        });
        println!("{few} with shadows of 500 sprites, {many} with those of 20,000");
        assert!(many <= few + 8, "{many} instead of {few}");
    }
}
