//! Textures made in code and scenes of sprites, for the pictures, the budget and the window.
#![allow(dead_code, clippy::indexing_slicing)]

use std::error::Error;

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, RenderTarget, SceneCommands, SpatialFrame, TextureId,
    Tonemapping,
};
use pragma_renderer::d2::{
    Camera2d, CameraSize, Layer, LayerDesc, LayerSpace, PixelFit, PixelPerfect, Scene2dCommands,
    Sprite, SpriteAtlas, SpriteBlend, SpriteFilter, SpriteId, SpriteOrder, SpriteTransform,
    TexelRect, TextureAlpha, premultiply,
};
use pragma_renderer::pragma_math::{DQuat, DVec2, DVec3, Rect, Vec2};

type Res<T> = Result<T, Box<dyn Error>>;

/// The layer that lies over the finished picture.
pub const HUD: Layer = Layer(1000);

fn image(side: usize, texel: impl Fn(usize, usize) -> [u8; 4]) -> Res<ImageData> {
    let bytes = (0..side * side)
        .flat_map(|i| texel(i % side, i / side))
        .collect();
    let side = u32::try_from(side)?;
    Ok(ImageData::new(
        ImageFormat::Rgba8UnormSrgb,
        side,
        side,
        bytes,
    )?)
}

/// A white disc with a soft edge and a darker rim; transparent texels are `outside`.
pub fn disc(side: usize, outside: [u8; 3]) -> Res<ImageData> {
    let middle = (side as f32 - 1.0) * 0.5;
    let radius = side as f32 * 0.5 - 1.0;
    image(side, |x, y| {
        let distance = (x as f32 - middle).hypot(y as f32 - middle);
        let alpha = ((radius - distance) / 1.5).clamp(0.0, 1.0);
        let rim = if distance > radius * 0.8 { 150 } else { 255 };
        if alpha <= 0.0 {
            [outside[0], outside[1], outside[2], 0]
        } else {
            [rim, rim, rim, (alpha * 255.0) as u8]
        }
    })
}

/// A glow that fades out to the edge.
pub fn glow(side: usize) -> Res<ImageData> {
    let middle = (side as f32 - 1.0) * 0.5;
    image(side, |x, y| {
        let distance = (x as f32 - middle).hypot(y as f32 - middle) / (side as f32 * 0.5);
        let alpha = (1.0 - distance).clamp(0.0, 1.0);
        [255, 255, 255, (alpha * alpha * 255.0) as u8]
    })
}

/// Pictures of 16 by 16 texels in a row, in a texture of 64 by 64: a figure, a tree, a stone, a tile;
/// below them letters that show which way is up, and frames of one texel in strong colors.
pub fn sheet() -> Res<ImageData> {
    const FIGURE: [&str; 16] = [
        "................",
        ".....hhhhh......",
        "....hhhhhhh.....",
        "....hsssssh.....",
        "....sesses......",
        "....ssssss......",
        ".....ssss.......",
        "...bbbbbbbb.....",
        "..bbbbbbbbbb....",
        "..sbbbbbbbbs....",
        "..sbbbbbbbbs....",
        "....bbbbbb......",
        "....pppppp......",
        "....pp..pp......",
        "....pp..pp......",
        "...kkk..kkk.....",
    ];
    const TREE: [&str; 16] = [
        ".......g........",
        "......ggg.......",
        ".....ggGgg......",
        ".....gGGgg......",
        "....ggGgggg.....",
        "...gggGGgggg....",
        "...ggGGggggg....",
        "..ggggGgggggg...",
        "..gggGGGgggGg...",
        ".ggGgggggGGggg..",
        ".gGGggggGGgggg..",
        "ggggggggggggggg.",
        "......ttt.......",
        "......ttt.......",
        "......ttt.......",
        ".....ttttt......",
    ];
    const STONE: [&str; 16] = [
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        "................",
        ".....rrrr.......",
        "...rrRRrrrr.....",
        "..rrRRrrrrrr....",
        "..rRRrrrrrrrr...",
        ".rrRrrrrrrrrrr..",
        ".rrrrrrrrrrdrr..",
        ".rrrrrrrrddddr..",
        "..dddddddddddd..",
    ];
    let color = |c: u8| match c {
        b'h' => [90, 50, 20, 255],
        b's' => [240, 190, 150, 255],
        b'e' => [30, 30, 60, 255],
        b'b' => [200, 50, 50, 255],
        b'p' => [50, 60, 140, 255],
        b'k' => [40, 30, 30, 255],
        b'g' => [40, 120, 50, 255],
        b'G' => [90, 170, 70, 255],
        b't' => [110, 75, 40, 255],
        b'r' => [130, 130, 140, 255],
        b'R' => [180, 180, 190, 255],
        b'd' => [80, 80, 95, 255],
        _ => [0, 0, 0, 0],
    };
    image(64, |x, y| {
        let (column, row) = (x / 16, y / 16);
        let (x, y) = (x % 16, y % 16);
        match (row, column) {
            (0, 0) => color(FIGURE[y].as_bytes()[x]),
            (0, 1) => color(TREE[y].as_bytes()[x]),
            (0, 2) => color(STONE[y].as_bytes()[x]),
            (0, 3) => {
                let joint = y % 8 == 7 || (x + y / 8 * 4) % 8 == 7;
                if joint {
                    [95, 80, 70, 255]
                } else {
                    [170, 140, 105 + (x * 3) as u8, 255]
                }
            }
            // An F in every color, with a frame.
            (1, _) => {
                let frame = x == 0 || y == 0 || x == 15 || y == 15;
                let letter = (4..6).contains(&x) && (3..13).contains(&y)
                    || (4..12).contains(&x) && (3..5).contains(&y)
                    || (4..10).contains(&x) && (7..9).contains(&y);
                match (frame, letter) {
                    (true, _) => [255, 255, 255, 255],
                    (_, true) => [20, 20, 30, 255],
                    _ => [
                        [230, 90, 60, 255],
                        [70, 170, 230, 255],
                        [240, 200, 60, 255],
                        [120, 200, 110, 255],
                    ][column],
                }
            }
            // Plain fields between neighbours that must never show.
            _ => match (column + row) % 2 {
                0 => [255, 0, 255, 255],
                _ => [30, 160, 80, 255],
            },
        }
    })
}

/// The rectangles of [`sheet`]: 0 to 3 the pictures, 4 to 7 the letters, 8 to 15 the fields.
pub fn atlas(texture: TextureId) -> SpriteAtlas {
    SpriteAtlas::grid(texture, (16, 16), 4, 4)
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> LinearRgba {
    LinearRgba::new(r, g, b, a)
}

fn block(size: [f32; 2], at: [f64; 2], color: LinearRgba) -> Sprite {
    Sprite {
        color,
        ..Sprite::new(None, Vec2::from_array(size))
    }
    .with_transform(SpriteTransform::at(at[0], at[1]))
}

fn view(target: RenderTarget, height: f32) -> Camera2d {
    Camera2d {
        size: CameraSize::Height(height),
        background: Some(LinearRgba::rgb(0.12, 0.16, 0.22)),
        ..Camera2d::new(target)
    }
}

/// Layers against z, z against the order of spawning, and trees and figures that stand in front of each
/// other by where their feet are.
pub fn order(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 12.0));
    let discs = c.add_texture(disc(64, [255; 3])?);
    let sheet = atlas(c.add_texture(sheet()?));
    let colors = [
        rgba(0.9, 0.2, 0.1, 1.0),
        rgba(0.1, 0.7, 0.2, 1.0),
        rgba(0.1, 0.3, 0.9, 1.0),
        rgba(0.9, 0.8, 0.1, 1.0),
    ];
    // From the left: by turn, by z, by layer, although the numbers say otherwise.
    for (group, x) in [(0, -6.0), (1, -2.5), (2, 1.0)] {
        for (i, color) in (0..4).zip(colors) {
            let n = f64::from(i);
            let mut disc = Sprite {
                color,
                object: 100 + group * 10 + u64::try_from(i)?,
                ..Sprite::new(Some(discs), Vec2::splat(2.4))
            };
            disc.transform = SpriteTransform::at(x + n * 0.6, 3.6 - n * 0.5);
            match group {
                0 => {}
                1 => disc.transform.z = -n,
                _ => {
                    disc.layer = Layer(i16::try_from(-i)?);
                    disc.transform.z = n;
                }
            }
            let _ = c.spawn_sprite(disc);
        }
    }
    let ground = Layer(10);
    c.set_layer(
        ground,
        LayerDesc {
            order: SpriteOrder::Y,
            ..LayerDesc::default()
        },
    );
    for (i, (kind, x, y)) in [
        (1, -5.6, -4.2),
        (0, -4.7, -3.6),
        (1, -3.4, -3.0),
        (0, -2.9, -4.4),
        (2, -1.4, -3.4),
        (0, -0.6, -3.0),
        (1, 0.6, -4.6),
        (0, 1.2, -4.0),
        (1, 1.9, -3.4),
        (0, 5.5, -2.4),
    ]
    .into_iter()
    .enumerate()
    {
        let _ = c.spawn_sprite(Sprite {
            pivot: Vec2::new(0.5, 0.0),
            filter: SpriteFilter::Nearest,
            layer: ground,
            object: 200 + i as u64,
            transform: SpriteTransform::at(x, y),
            ..sheet.sprite(kind, 7.0).ok_or("no picture")?
        });
    }
    // The feet of this one are not at its pivot: it floats, and sorts by its shadow.
    let _ = c.spawn_sprite(Sprite {
        sort_point: Vec2::new(0.0, -2.0),
        layer: ground,
        filter: SpriteFilter::Nearest,
        transform: SpriteTransform::at(5.4, -1.6),
        ..sheet.sprite(0, 7.0).ok_or("no picture")?
    });
    Ok(())
}

/// Every blend mode over dark and light, in the scene and over it; and what becomes of a texture with
/// black in its transparent texels, straight and premultiplied.
pub fn blends(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 12.0));
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
    let glow = c.add_texture(glow(64)?);
    for (row, layer) in [(0, Layer(0)), (1, HUD)] {
        let y = 3.8 - f64::from(row) * 3.9;
        for (i, shade) in [0.02, 0.2, 0.9].into_iter().enumerate() {
            let y = y + 1.0 - i as f64;
            let mut strip = block(
                [15.0, 1.0],
                [0.0, y],
                rgba(shade, shade * 0.8, shade * 0.6, 1.0),
            );
            strip.blend = SpriteBlend::Opaque;
            strip.layer = layer;
            let _ = c.spawn_sprite(strip);
        }
        for (i, blend) in [
            SpriteBlend::Alpha,
            SpriteBlend::Additive,
            SpriteBlend::Multiply,
            SpriteBlend::Opaque,
        ]
        .into_iter()
        .enumerate()
        {
            for (texture, dx) in [(None, -0.8), (Some(glow), 0.8)] {
                let _ = c.spawn_sprite(Sprite {
                    color: rgba(0.2, 0.5, 0.9, 0.7),
                    blend,
                    layer,
                    transform: SpriteTransform::at(-5.6 + i as f64 * 3.7 + dx, y).with_z(1.0),
                    ..Sprite::new(texture, Vec2::new(1.4, 2.8))
                });
            }
        }
    }
    let dark = disc(16, [0; 3])?;
    let clean = c.add_texture(disc(16, [255; 3])?);
    let ready = c.add_texture(premultiply(&dark)?);
    let dark = c.add_texture(dark);
    let _ = c.spawn_sprite(block([15.0, 2.8], [0.0, -4.2], rgba(0.7, 0.75, 0.8, 1.0)));
    for (i, (texture, alpha)) in [
        (dark, TextureAlpha::Straight),
        (clean, TextureAlpha::Straight),
        (ready, TextureAlpha::Premultiplied),
    ]
    .into_iter()
    .enumerate()
    {
        let _ = c.spawn_sprite(Sprite {
            alpha,
            transform: SpriteTransform::at(-4.5 + i as f64 * 4.5, -4.2).with_z(1.0),
            ..Sprite::new(Some(texture), Vec2::splat(2.6))
        });
    }
    Ok(())
}

/// Letters around their pivots: turned, scaled, mirrored, and with the pivot marked.
pub fn turns(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(Camera2d {
        rotation: 0.1,
        ..view(target, 12.0)
    });
    let sheet = atlas(c.add_texture(sheet()?));
    let letter = |i: u32| sheet.sprite(4 + i % 4, 8.0).ok_or("no picture");
    for i in 0..8u32 {
        let n = f64::from(i);
        let x = -6.6 + n * 1.9;
        let pivot = [
            Vec2::new(0.5, 0.5),
            Vec2::ZERO,
            Vec2::ONE,
            Vec2::new(0.5, 0.0),
        ][i as usize % 4];
        let grow = Vec2::new(1.0 + 0.1 * i as f32, 1.4 - 0.1 * i as f32);
        let mirrored = Vec2::new(if i & 1 == 0 { 1.0 } else { -1.0 }, 1.0);
        for (y, sprite, transform) in [
            (
                3.8,
                letter(i)?,
                SpriteTransform::default().with_rotation(i as f32 * 0.45),
            ),
            (
                0.6,
                letter(i)?,
                SpriteTransform::default().with_scale(grow * mirrored),
            ),
            (
                -3.4,
                Sprite {
                    flip_x: i & 1 != 0,
                    flip_y: i & 2 != 0,
                    ..letter(i)?
                },
                SpriteTransform::default().with_rotation(if i > 3 { -0.6 } else { 0.0 }),
            ),
        ] {
            let transform = SpriteTransform {
                position: DVec2::new(x, y),
                ..transform
            };
            let _ = c.spawn_sprite(Sprite {
                pivot,
                transform,
                ..sprite
            });
            let mark = block([0.18, 0.18], [x, y], rgba(1.0, 0.1, 0.6, 1.0));
            let _ = c.spawn_sprite(Sprite {
                transform: mark.transform.with_z(1.0),
                ..mark
            });
        }
    }
    Ok(())
}

/// Green fields with magenta neighbours on all sides, large and small, still and turned: no magenta may
/// show. On the right a sheet whose rectangles are nowhere on even numbers, with padding.
pub fn edges(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let _ = c.spawn_camera_2d(view(target, 12.0));
    let sheet = atlas(c.add_texture(sheet()?));
    // Rectangles of 11 by 11 at odd places, their green repeated for 4 texels around each.
    let padded = c.add_texture(image(64, |x, y| {
        let inside = |v: usize| (1..20).contains(&(v % 32));
        if inside(x) && inside(y) {
            let stripe = ((x + y) % 32) as u8;
            [30, 120 + stripe * 2, 80, 255]
        } else {
            [255, 0, 255, 255]
        }
    })?);
    let mut odd = SpriteAtlas::new(padded).with_padding(4);
    odd.add(TexelRect::new(5, 5, 11, 11));
    for (column, atlas, index) in [(0, &sheet, 9), (1, &odd, 0)] {
        let left = -7.0 + f64::from(column) * 7.6;
        let base = atlas.sprite(index, 1.0).ok_or("no picture")?;
        let mut y = 4.4;
        for (row, (size, turn)) in [(2.4, 0.0), (2.0, 0.4), (0.7, 0.0), (0.5, 0.6), (0.2, 0.0)]
            .into_iter()
            .enumerate()
        {
            for i in 0..4 {
                for (half, filter) in [(0.0, SpriteFilter::Linear), (0.5, SpriteFilter::Nearest)] {
                    if half > 0.0 && row < 2 && i > 1 {
                        continue;
                    }
                    let step = f64::from(size) * if row < 2 { 1.1 } else { 1.7 };
                    let x = left + (f64::from(i) + half * 0.0) * step + half * 0.2;
                    let below = f64::from(size) * half * 2.4;
                    let _ = c.spawn_sprite(Sprite {
                        size: Vec2::splat(size),
                        filter,
                        transform: SpriteTransform::at(x + f64::from(i) * 0.013, y - below)
                            .with_rotation(turn),
                        ..base
                    });
                    if row < 2 {
                        break;
                    }
                }
            }
            y -= f64::from(size) + 0.9;
        }
    }
    Ok(())
}

/// A small place in pixel art. The camera stands between pixels, and so do some of the figures.
pub fn pixels(c: &mut SceneCommands, target: RenderTarget, fit: PixelFit, over: bool) -> Res<()> {
    let layer = if over { HUD } else { Layer(0) };
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            layers: pragma_renderer::core::RenderLayers(2),
            ..LayerDesc::default()
        },
    );
    if over {
        // Something to lie over.
        let _ = c.spawn_camera_2d(Camera2d {
            layers: pragma_renderer::core::RenderLayers(1),
            ..view(target, 12.0)
        });
        for i in 0..20 {
            let shade = if i % 2 == 0 { 0.3 } else { 0.05 };
            let strip = block(
                [1.0, 12.0],
                [f64::from(i) - 9.5, 0.0],
                rgba(shade, 0.1, 0.1, 1.0),
            );
            let _ = c.spawn_sprite(strip);
        }
    }
    let _ = c.spawn_camera_2d(Camera2d {
        position: DVec2::new(3.3, 1.71),
        size: CameraSize::PixelsPerUnit(16.0),
        pixel_perfect: Some(PixelPerfect {
            fit,
            ..PixelPerfect::new(101, 76)
        }),
        background: (!over).then_some(LinearRgba::rgb(0.25, 0.45, 0.8)),
        layers: pragma_renderer::core::RenderLayers(if over { 2 } else { 1 }),
        order: 1,
        ..Camera2d::new(target)
    });
    let sheet = atlas(c.add_texture(sheet()?));
    let picture = |index| sheet.sprite(index, 16.0).ok_or("no picture");
    for x in 0..12 {
        let _ = c.spawn_sprite(Sprite {
            layer,
            transform: SpriteTransform::at(f64::from(x) - 1.5, 0.2),
            ..picture(3)?
        });
    }
    for (index, x, y, turn, object) in [
        (1, 0.9, 1.2, 0.0, 301),
        (0, 2.27, 1.2, 0.0, 302),
        (2, 3.44, 1.2, 0.0, 303),
        (0, 4.6, 1.9, 0.5, 304),
        (0, 5.7, 2.6, 2.4, 305),
    ] {
        let _ = c.spawn_sprite(Sprite {
            layer,
            object,
            transform: SpriteTransform::at(x, y).with_z(1.0).with_rotation(turn),
            ..picture(index)?
        });
    }
    // Light and shade in the same large pixels.
    let glow = c.add_texture(glow(32)?);
    for (blend, x, color) in [
        (SpriteBlend::Additive, 1.6, rgba(1.0, 0.7, 0.2, 0.8)),
        (SpriteBlend::Multiply, 5.2, rgba(0.1, 0.1, 0.4, 0.9)),
    ] {
        // An overlay has nothing behind it to multiply: it would be left out with a warning.
        if over && blend == SpriteBlend::Multiply {
            continue;
        }
        let _ = c.spawn_sprite(Sprite {
            layer,
            blend,
            color,
            transform: SpriteTransform::at(x, 1.4).with_z(2.0),
            ..Sprite::new(Some(glow), Vec2::splat(2.5))
        });
    }
    Ok(())
}

/// Several cameras on one target: two halves of a world far from its origin, in a frame that is turned,
/// a small one over both, and an overlay with a zoom.
pub fn views(c: &mut SceneCommands, target: RenderTarget) -> Res<()> {
    let far = DVec3::new(4.0e9, -7.0e9, 0.0);
    let frame = c.add_spatial_frame(SpatialFrame::new(far, DQuat::from_rotation_z(0.35)));
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
    let part = |x, y, w, h| Some(Rect::from_min_size(Vec2::new(x, y), Vec2::new(w, h)));
    let base = Camera2d {
        frame: Some(frame),
        position: DVec2::new(1.0e6, 1.0e6),
        layers: pragma_renderer::core::RenderLayers(1),
        ..view(target, 8.0)
    };
    let _ = c.spawn_camera_2d(Camera2d {
        viewport: part(0.0, 0.0, 0.5, 1.0),
        ..base
    });
    let _ = c.spawn_camera_2d(Camera2d {
        viewport: part(0.5, 0.0, 0.5, 1.0),
        // Upright in the world: the frame leans.
        rotation: -0.35,
        zoom: 1.6,
        background: Some(LinearRgba::rgb(0.3, 0.2, 0.1)),
        ..base
    });
    let _ = c.spawn_camera_2d(Camera2d {
        viewport: part(0.35, 0.05, 0.3, 0.3),
        size: CameraSize::Width(30.0),
        order: 1,
        tonemapping: Tonemapping::Aces,
        exposure: 0.5,
        ..base
    });
    let _ = c.spawn_camera_2d(Camera2d {
        size: CameraSize::PixelsPerUnit(8.0),
        zoom: 2.0,
        layers: pragma_renderer::core::RenderLayers(2),
        ..Camera2d::over(target)
    });
    let sheet = atlas(c.add_texture(sheet()?));
    for y in -3..=3 {
        for x in -4..=4 {
            let kind = u32::try_from((x * 5 + y * 3 + 60) % 8)?;
            let _ = c.spawn_sprite(Sprite {
                frame: Some(frame),
                filter: SpriteFilter::Nearest,
                transform: SpriteTransform::at(
                    1.0e6 + f64::from(x) * 1.25,
                    1.0e6 + f64::from(y) * 1.25,
                ),
                object: 400 + u64::from(kind),
                ..sheet.sprite(kind, 16.0).ok_or("no picture")?
            });
        }
    }
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            layers: pragma_renderer::core::RenderLayers(2),
            ..LayerDesc::default()
        },
    );
    for (x, color) in [
        (-8.0, rgba(0.9, 0.1, 0.1, 0.8)),
        (8.0, rgba(0.1, 0.9, 0.3, 0.8)),
    ] {
        let _ = c.spawn_sprite(Sprite {
            layer: HUD,
            object: 450,
            ..block([3.0, 1.0], [x, -6.5], color)
        });
    }
    Ok(())
}

/// What is drawn into and over a 3D scene with models: signs that stand in it and are hidden by what
/// is before them, marks that are not, a glow, and a frame with a bar over the picture.
pub fn composition(c: &mut SceneCommands, target: RenderTarget, luminance: f32) -> Res<()> {
    let _ = c.spawn_camera_2d(Camera2d {
        size: CameraSize::Height(18.0),
        ..Camera2d::over(target)
    });
    let marks = Layer(5);
    c.set_layer(
        Layer(0),
        LayerDesc {
            luminance,
            ..LayerDesc::default()
        },
    );
    c.set_layer(
        marks,
        LayerDesc {
            space: LayerSpace::World { depth_test: false },
            luminance,
            ..LayerDesc::default()
        },
    );
    c.set_layer(
        HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
    let sheet = atlas(c.add_texture(sheet()?));
    let discs = c.add_texture(disc(64, [255; 3])?);
    let glow = c.add_texture(glow(64)?);
    let mut stand = |at: [f64; 3], turn: f64, sprite: Sprite| {
        let frame = SpatialFrame::new(DVec3::from_array(at), DQuat::from_rotation_y(turn));
        let frame = Some(c.add_spatial_frame(frame));
        let _ = c.spawn_sprite(Sprite { frame, ..sprite });
    };
    let feet = Vec2::new(0.5, 0.0);
    for (kind, at, turn, scale, object) in [
        (1, [-6.4, 0.0, -2.0], 0.3, 4.0, 501),
        (1, [4.6, 0.0, -2.6], -0.2, 4.0, 502),
        (0, [-1.6, 0.0, 2.4], 0.0, 9.0, 503),
        (0, [5.6, 0.0, 2.6], -0.5, 9.0, 504),
        (4, [1.8, 2.4, -1.4], 0.6, 12.0, 505),
    ] {
        stand(
            at,
            turn,
            Sprite {
                pivot: feet,
                filter: SpriteFilter::Nearest,
                object,
                ..sheet.sprite(kind, scale).ok_or("no picture")?
            },
        );
    }
    stand(
        [2.0, 1.6, -4.0],
        0.0,
        Sprite {
            blend: SpriteBlend::Additive,
            color: rgba(1.2, 0.7, 0.2, 1.0),
            ..Sprite::new(Some(glow), Vec2::splat(6.0))
        },
    );
    // Behind the large Suzanne, and seen all the same.
    stand(
        [-1.6, 2.0, -6.0],
        0.0,
        Sprite {
            layer: marks,
            object: 506,
            color: rgba(0.1, 0.9, 0.9, 0.8),
            ..Sprite::new(Some(discs), Vec2::splat(1.6))
        },
    );
    let mut hud = |size, at, color, object| {
        let _ = c.spawn_sprite(Sprite {
            layer: HUD,
            object,
            ..block(size, at, color)
        });
    };
    hud([12.0, 1.4], [-8.0, 7.6], rgba(0.02, 0.02, 0.03, 0.7), 510);
    hud([7.0, 0.8], [-10.2, 7.6], rgba(0.8, 0.15, 0.1, 1.0), 511);
    let _ = c.spawn_sprite(Sprite {
        layer: HUD,
        filter: SpriteFilter::Nearest,
        object: 512,
        transform: SpriteTransform::at(13.0, -6.0),
        ..sheet.sprite(4, 4.0).ok_or("no picture")?
    });
    Ok(())
}

/// A world of `count` sprites from one sheet, about as dense everywhere, and a camera that sees all of
/// it, for measurements: the sprites with their places.
pub fn crowd(
    c: &mut SceneCommands,
    target: RenderTarget,
    count: u32,
) -> Res<Vec<(Sprite, SpriteTransform)>> {
    let sheet = atlas(c.add_texture(sheet()?));
    let columns = (f64::from(count) * 16.0 / 9.0).sqrt().ceil();
    let height = columns * 9.0 / 16.0;
    let _ = c.spawn_camera_2d(view(target, height as f32));
    let mut sprites = Vec::new();
    for i in 0..count {
        let n = f64::from(i);
        let row = (n / columns).floor();
        let transform = SpriteTransform::at(
            n - row * columns - columns * 0.5 + 0.5,
            row - height * 0.5 + 0.5,
        );
        let sprite = Sprite {
            transform,
            ..sheet.sprite(i % 8, 16.0).ok_or("no picture")?
        };
        sprites.push((sprite, transform));
    }
    Ok(sprites)
}

/// For programs that do not use the commands themselves.
pub fn spawn(c: &mut SceneCommands, sprite: Sprite) -> SpriteId {
    c.spawn_sprite(sprite)
}

/// Sprites for one frame.
pub fn draw(c: &mut SceneCommands, sprites: &[Sprite]) {
    for sprite in sprites {
        c.draw_sprite(*sprite);
    }
}

/// Moves every sprite of a [`crowd`] a little, around its place.
pub fn stir(c: &mut SceneCommands, sprites: &[(SpriteId, SpriteTransform)], frame: u64) {
    let angle = (frame % 628) as f64 * 0.01;
    let (sin, cos) = angle.sin_cos();
    for (i, (id, transform)) in sprites.iter().enumerate() {
        let side = if i % 2 == 0 { 0.3 } else { -0.3 };
        let mut transform = *transform;
        transform.position += DVec2::new(cos * side, sin * side);
        c.set_sprite_transform(*id, transform);
    }
}
