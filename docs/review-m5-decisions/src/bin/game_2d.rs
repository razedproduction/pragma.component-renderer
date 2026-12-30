//! (a) A small 2D game scene: a tile map, a hero, a torch with shadows, a HUD, a minimap on a render texture that a
//! sprite shows, and what such a game does while it runs: digs a tile, changes the quality, changes the level.
use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, QualityLevel, RenderFeature, RenderLayers, RenderTarget,
    RenderTextureDesc, Renderer, RendererDescriptor, SurfaceDesc,
};
use pragma_renderer::d2::{
    Camera2d, CameraSize, GlobalLight2d, Layer, LayerDesc, LayerSpace, Light2d, PixelPerfect,
    PointLight2d, Scene2d, Scene2dCommands, Shadow2d, Shape, ShapeForm, Sprite, SpriteFilter,
    SpriteTransform, TextureAlpha, Tile, TileMap, TileRegion, TileSet, Tiles,
};
use pragma_renderer::pragma_math::{DVec2, Vec2};
use review_m5_decisions::{Loop, Res, adapter, pixel, save};

const W: u32 = 640;
const H: u32 = 360;
const FLOOR: Layer = Layer(0);
const ACTORS: Layer = Layer(1);
const HUD: Layer = Layer(10);
/// Only the camera of the HUD shows it.
const HUD_ONLY: RenderLayers = RenderLayers::layer(1);

/// Two tiles of 16 by 16 beside each other: grass and stone.
fn tiles_image() -> Res<ImageData> {
    let mut bytes = Vec::new();
    for y in 0..16u32 {
        for x in 0..32u32 {
            let edge = x % 16 == 0 || y == 0;
            let color: [u8; 4] = match (x < 16, edge) {
                (true, true) => [40, 110, 50, 255],
                (true, false) => [60, 150, 70, 255],
                (false, true) => [70, 70, 80, 255],
                (false, false) => [130, 130, 140, 255],
            };
            bytes.extend(color);
        }
    }
    Ok(ImageData::new(ImageFormat::Rgba8UnormSrgb, 32, 16, bytes)?)
}

fn main() -> Res<()> {
    let (_instance, adapter) = adapter()?;
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene2d::new()?)];
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: W,
        height: H,
        ..SurfaceDesc::default()
    })?;
    let mut time = Loop::new(3)?;

    let mut c = renderer.commands();
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            layers: HUD_ONLY,
            ..LayerDesc::default()
        },
    );
    let sheet = c.add_texture(tiles_image()?);
    let (wide, high) = (40u32, 24u32);
    let wall = |x: u32, y: u32| {
        x == 0 || y == 0 || x + 1 == wide || y + 1 == high || (x == 24 && y > 5 && y < 18)
    };
    let tiles = (0..high)
        .flat_map(|y| (0..wide).map(move |x| Tile::new(u16::from(wall(x, y)))))
        .collect();
    let mut map = TileMap::new(
        sheet,
        TileSet::new((16, 16), 2),
        Tiles::new(wide, high, tiles)?,
        Vec2::ONE,
    );
    map.sprite.filter = SpriteFilter::Nearest;
    map.sprite.layer = FLOOR;
    let level = c.spawn_sprite(map);
    let hero = c.spawn_sprite(
        Sprite {
            color: LinearRgba::rgb(0.9, 0.3, 0.2),
            layer: ACTORS,
            casts_shadow: true,
            ..Sprite::new(None, Vec2::new(0.8, 1.6))
        }
        .with_transform(SpriteTransform::at(16.0, 11.0)),
    );
    let global = c.spawn_light_2d(Light2d::Global(GlobalLight2d {
        intensity: 0.15,
        ..GlobalLight2d::default()
    }));
    let torch = PointLight2d {
        position: DVec2::new(18.5, 12.0),
        color: LinearRgba::rgb(1.0, 0.75, 0.4),
        range: 12.0,
        shadows: Some(Shadow2d::default()),
        ..PointLight2d::default()
    };
    let torch_id = c.spawn_light_2d(Light2d::Point(torch));
    let camera = Camera2d {
        position: DVec2::new(18.0, 12.0),
        size: CameraSize::Height(18.0),
        pixel_perfect: Some(PixelPerfect::new(320, 180)),
        layers: RenderLayers::layer(0),
        ..Camera2d::new(RenderTarget::Surface(surface))
    };
    let main_camera = c.spawn_camera_2d(camera);
    // First I took `LayerSpace::Overlay` for a place in pixels of the screen. It is not: an overlay layer has the units
    // and the position of the camera that shows it, so a HUD that stands still needs a camera of its own.
    let _ = c.spawn_camera_2d(Camera2d {
        position: DVec2::new(f64::from(W) / 2.0, f64::from(H) / 2.0),
        size: CameraSize::PixelsPerUnit(1.0),
        layers: HUD_ONLY,
        order: 1,
        ..Camera2d::over(RenderTarget::Surface(surface))
    });
    // The minimap: the same world, all of it, on a render texture, shown by a HUD sprite.
    let minimap = c.add_render_texture(RenderTextureDesc::new(128, 72));
    let _ = c.spawn_camera_2d(Camera2d {
        position: DVec2::new(20.0, 12.0),
        size: CameraSize::Height(24.0),
        layers: RenderLayers::layer(0),
        order: -1,
        ..Camera2d::new(RenderTarget::Texture(minimap))
    });
    let _ = c.spawn_sprite(
        Sprite {
            alpha: TextureAlpha::Premultiplied,
            layer: HUD,
            ..Sprite::new(Some(minimap), Vec2::new(128.0, 72.0))
        }
        .with_transform(SpriteTransform::at(74.0, 324.0 - 6.0)),
    );
    let mut bar = Shape::new(ShapeForm::Rectangle {
        size: Vec2::new(160.0, 14.0),
        radii: [6.0; 4],
    });
    bar.sprite = Sprite {
        layer: HUD,
        color: LinearRgba::rgb(0.1, 0.6, 0.2),
        ..Sprite::new(None, Vec2::new(160.0, 14.0))
    }
    .with_transform(SpriteTransform::at(540.0, 20.0));
    let _ = c.spawn_sprite(bar);
    renderer.apply(c)?;

    println!("the scene");
    let report = time.frames(&mut renderer, 5)?;
    let first = save(&mut renderer, surface, W, H, "game_2d")?;
    println!(
        "  views {}, passes {}, draws {}, sprites {}, stalls {}",
        report.counters.views,
        report.counters.passes,
        report.counters.draws,
        report.counters.sprites,
        report.counters.pipeline_stalls
    );
    println!(
        "  floor lit {:?}, behind the wall {:?}, minimap {:?}, bar {:?}",
        pixel(&first, W, 330, 180),
        pixel(&first, W, 560, 150),
        pixel(&first, W, 60, 40),
        pixel(&first, W, 540, 340)
    );

    println!("play: walk, dig, 200 bullets, 60 frames");
    let mut draws = 0;
    for step in 0..60 {
        let mut c = renderer.commands();
        c.set_sprite_transform(hero, SpriteTransform::at(16.0 + step as f64 * 0.05, 11.0));
        if step == 30 {
            c.set_tiles(level, TileRegion::one(24, 11), vec![Tile::new(0)]);
        }
        for bullet in 0..200 {
            let x = 5.0 + bullet as f64 * 0.17;
            c.draw_sprite(
                Sprite {
                    layer: ACTORS,
                    unlit: true,
                    ..Sprite::new(None, Vec2::splat(0.1))
                }
                .with_transform(SpriteTransform::at(x, 6.0 + (step as f64 * 0.2 + x).sin())),
            );
        }
        renderer.apply(c)?;
        draws = time.frame(&mut renderer)?.counters.draws;
    }
    println!("  draws {draws}");
    save(&mut renderer, surface, W, H, "game_2d_play")?;

    println!("the quality at run time");
    for level in [QualityLevel::Low, QualityLevel::Ultra] {
        renderer.apply_settings(renderer.quality_settings(level))?;
        let report = time.frames(&mut renderer, 3)?;
        println!(
            "  {level:?}: {:?}, passes {}",
            report.settings, report.counters.passes
        );
    }

    println!("another level: what the game must remove by hand");
    let mut c = renderer.commands();
    c.despawn_sprite(level);
    c.despawn_sprite(hero);
    c.despawn_light_2d(torch_id);
    c.despawn_light_2d(global);
    c.despawn_camera_2d(main_camera);
    renderer.apply(c)?;
    let report = time.frames(&mut renderer, 2)?;
    println!(
        "  outcome {:?}, views {}, surfaces {:?}",
        report.outcome, report.counters.views, report.surfaces
    );
    let after = save(&mut renderer, surface, W, H, "game_2d_empty")?;
    println!(
        "  without a main camera the surface has {:?} (was {:?})",
        pixel(&after, W, 330, 180),
        pixel(&first, W, 330, 180)
    );
    Ok(())
}
