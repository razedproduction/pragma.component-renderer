//! What the window shows with sprites: a small world in pixel art, and signs and a frame with bars in and
//! over a 3D scene.

use std::error::Error;

use pragma_renderer::core::{LinearRgba, RenderTarget, SceneCommands, TextureId};
use pragma_renderer::d2::{
    Camera2d, Camera2dId, CameraSize, GlyphAtlas, Layer, LayerDesc, LayerSpace, LineCap, PixelFit,
    PixelPerfect, Scene2dCommands, Shape, ShapeBorder, ShapeForm, SliceFill, Sprite, SpriteBlend,
    SpriteFilter, SpriteId, SpriteOrder, SpriteTransform, Text, TextOutline, Tile, TileMap,
    TileRegion,
};
use pragma_renderer::pragma_math::{DVec2, Vec2};

use crate::{kinds, sprites};

/// Textures made in code, for as long as the program runs.
#[derive(Clone, Copy)]
pub struct Textures {
    sheet: TextureId,
    glow: TextureId,
    tiles: TextureId,
    frame: TextureId,
    letters: TextureId,
}

impl Textures {
    pub fn new(commands: &mut SceneCommands) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            sheet: commands.add_texture(sprites::sheet()?),
            glow: commands.add_texture(sprites::glow(64)?),
            tiles: commands.add_texture(kinds::tiles()?),
            frame: commands.add_texture(kinds::frame()?),
            letters: commands.add_texture(kinds::letters(true)?),
        })
    }
}

/// The ground lies below everything, the world stands on it, light comes last.
const GROUND: Layer = Layer(-10);
const WORLD: Layer = Layer(0);
const LIGHT: Layer = Layer(10);

/// Tiles of the large map to each side.
const SIDE: f64 = 1024.0;

/// A sprite that walks around a place.
struct Walker {
    id: SpriteId,
    place: DVec2,
    turn: f64,
}

/// The sprites that are there and their camera.
pub struct Flat {
    camera: Camera2dId,
    settings: Camera2d,
    /// In a 3D scene the camera draws only what lies over it.
    over: bool,
    still: Vec<SpriteId>,
    walkers: Vec<Walker>,
    /// A tile map that the camera moves over.
    map: Option<SpriteId>,
}

impl Flat {
    /// A field with trees, stones and people, and a bar over it. Every pixel of the art is a square of
    /// whole pixels, unless `fit` says otherwise.
    pub fn field(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        fit: Option<PixelFit>,
    ) -> Result<Self, Box<dyn Error>> {
        let sheet = sprites::atlas(textures.sheet);
        layers(c, 1.0);
        let mut flat = Self::new(c, target, false);
        flat.fit(c, fit);
        for i in 0..40 * 24 {
            let (x, y) = (i % 40 - 20, i / 40 - 12);
            flat.still.push(c.spawn_sprite(Sprite {
                layer: GROUND,
                filter: SpriteFilter::Nearest,
                blend: SpriteBlend::Opaque,
                transform: SpriteTransform::at(f64::from(x) + 0.5, f64::from(y) + 0.5),
                ..sheet.sprite(3, 16.0).ok_or("no picture")?
            }));
        }
        for i in 0..240u32 {
            // Like at random, and the same every time.
            let part = |n: u32| f64::from((i + 1) * n % 997) / 997.0;
            let place = DVec2::new(part(613) * 38.0 - 19.0, part(379) * 22.0 - 11.5);
            let kind = match i % 5 {
                0 => 1,
                2 => 2,
                _ => 0,
            };
            let id = c.spawn_sprite(Sprite {
                layer: WORLD,
                pivot: Vec2::new(0.5, 0.0),
                filter: SpriteFilter::Nearest,
                flip_x: i % 2 == 0,
                object: u64::from(i) + 1,
                transform: SpriteTransform {
                    position: place,
                    ..SpriteTransform::default()
                },
                ..sheet.sprite(kind, 16.0).ok_or("no picture")?
            });
            if kind == 0 {
                let turn = part(211) * 6.3;
                flat.walkers.push(Walker { id, place, turn });
            } else {
                flat.still.push(id);
            }
            if i % 24 == 0 {
                flat.still.push(c.spawn_sprite(Sprite {
                    layer: LIGHT,
                    blend: SpriteBlend::Additive,
                    color: LinearRgba::new(1.0, 0.6, 0.2, 0.5),
                    transform: SpriteTransform {
                        position: place,
                        ..SpriteTransform::default()
                    },
                    ..Sprite::new(Some(textures.glow), Vec2::splat(4.0))
                }));
            }
        }
        flat.bar(c, 1.0);
        Ok(flat)
    }

    /// Signs that stand among the models of a 3D scene, as bright as white paper in its light, and a bar
    /// over the picture.
    pub fn signs(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        white: f32,
    ) -> Result<Self, Box<dyn Error>> {
        let sheet = sprites::atlas(textures.sheet);
        layers(c, white);
        let mut flat = Self::new(c, target, true);
        for (kind, x, y, z) in [
            (1, -5.5, 0.0, -2.0),
            (1, 5.5, 0.0, -2.5),
            (0, -2.2, 0.0, 3.0),
            (4, 2.6, 0.0, 2.6),
            (5, 0.0, 3.4, -3.0),
        ] {
            let id = c.spawn_sprite(Sprite {
                pivot: Vec2::new(0.5, 0.0),
                filter: SpriteFilter::Nearest,
                transform: SpriteTransform::at(x, y).with_z(z),
                ..sheet
                    .sprite(kind, if kind == 1 { 5.0 } else { 10.0 })
                    .ok_or("no picture")?
            });
            flat.still.push(id);
        }
        flat.bar(c, 1.0);
        Ok(flat)
    }

    /// A land of tiles that scrolls, with water that moves, and over it a panel with text, and shapes.
    pub fn level(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        fit: Option<PixelFit>,
    ) -> Result<Self, Box<dyn Error>> {
        layers(c, 1.0);
        let mut flat = Self::new(c, target, false);
        flat.fit(c, fit);
        let ground = kinds::ground(SIDE as u32, SIDE as u32)?;
        let mut map = TileMap::new(textures.tiles, kinds::tile_set(), ground, Vec2::ONE);
        map.sprite.layer = GROUND;
        flat.map = Some(c.spawn_sprite(map));
        let mut panel = kinds::panel(textures.frame, Vec2::new(9.0, 2.5), 1.0 / 16.0);
        (panel.across, panel.down) = (SliceFill::Repeat, SliceFill::Repeat);
        panel.sprite.transform = SpriteTransform::at(-4.5, 3.75);
        let atlas = GlyphAtlas::Distances {
            range: kinds::RANGE,
            alpha: true,
        };
        let mut title = Text::new(textures.letters, atlas, kinds::line("PRAGMA", 1.0));
        title.sprite.transform = SpriteTransform::at(-7.2, 3.25).with_z(1.0);
        title.sprite.color = LinearRgba::rgb(1.0, 0.8, 0.4);
        title.outline = Some(TextOutline {
            width: 0.1,
            color: LinearRgba::rgb(0.2, 0.03, 0.01),
        });
        let mut ring = Shape::new(ShapeForm::Arc {
            radius: 0.8,
            width: 0.35,
            start: std::f32::consts::FRAC_PI_2,
            sweep: -4.4,
            cap: LineCap::Round,
        });
        ring.fill = LinearRgba::rgb(0.1, 0.7, 0.9);
        ring.border = Some(ShapeBorder {
            width: 0.08,
            color: LinearRgba::WHITE,
        });
        ring.sprite.transform = SpriteTransform::at(8.2, 4.0);
        panel.sprite.layer = sprites::HUD;
        title.sprite.layer = sprites::HUD;
        ring.sprite.layer = sprites::HUD;
        flat.still.push(c.spawn_sprite(panel));
        flat.still.push(c.spawn_sprite(title));
        flat.still.push(c.spawn_sprite(ring));
        Ok(flat)
    }

    fn new(c: &mut SceneCommands, target: RenderTarget, over: bool) -> Self {
        let settings = Camera2d {
            size: CameraSize::Height(11.25),
            order: 1,
            background: (!over).then_some(LinearRgba::BLACK),
            ..Camera2d::new(target)
        };
        Self {
            camera: c.spawn_camera_2d(settings),
            settings,
            over,
            still: Vec::new(),
            walkers: Vec::new(),
            map: None,
        }
    }

    /// Whole pixels of a picture of 320 by 180, with bars or cut, or as smooth as the window has them.
    pub fn fit(&mut self, c: &mut SceneCommands, fit: Option<PixelFit>) {
        self.settings.pixel_perfect = fit.map(|fit| PixelPerfect {
            fit,
            ..PixelPerfect::new(320, 180)
        });
        c.update_camera_2d(self.camera, self.settings);
    }

    /// A bar in the upper left corner of what 320 by 180 pixels show.
    fn bar(&mut self, c: &mut SceneCommands, full: f32) {
        for (width, height, color, z) in [
            (5.0, 0.75, LinearRgba::new(0.02, 0.02, 0.03, 0.75), 0.0),
            (4.75 * full, 0.5, LinearRgba::rgb(0.7, 0.1, 0.08), 1.0),
        ] {
            self.still.push(c.spawn_sprite(Sprite {
                layer: sprites::HUD,
                pivot: Vec2::new(0.0, 0.5),
                color,
                transform: SpriteTransform::at(-9.5 + z * 0.125, 5.0).with_z(z),
                ..Sprite::new(None, Vec2::new(width, height))
            }));
        }
    }

    /// Everybody walks in circles; the camera looks around.
    pub fn step(&mut self, c: &mut SceneCommands, time: f64) {
        for walker in &self.walkers {
            let (sin, cos) = (time + walker.turn).sin_cos();
            let at = SpriteTransform {
                position: walker.place + DVec2::new(cos, sin * 0.5),
                ..SpriteTransform::default()
            };
            c.set_sprite_transform(walker.id, at);
        }
        if let Some(map) = self.map {
            // What lies over the picture is part of the same world, and moves along.
            let at = DVec2::new(
                time.sin() * 30.0 - (time * 0.1).cos() * 300.0,
                (time * 0.3).sin() * 60.0,
            );
            c.set_sprite_transform(
                map,
                SpriteTransform::at(at.x - SIDE * 0.5, at.y - SIDE * 0.5),
            );
            // Somebody builds a wall, always at the same place of the picture.
            let column = |x: f64| (x + SIDE * 0.5).clamp(0.0, SIDE - 1.0) as u32;
            let region = TileRegion::one(column(-at.x), column(at.y));
            c.set_tiles(map, region, vec![Tile::new(6)]);
            return;
        }
        // The bar stays where it is only if the camera does: it is part of the same world.
        if !self.over && self.settings.pixel_perfect.is_none() {
            self.settings.rotation = (time * 0.2).sin() as f32 * 0.05;
            c.update_camera_2d(self.camera, self.settings);
        }
    }

    /// Takes everything away.
    pub fn remove(self, c: &mut SceneCommands) {
        let walkers = self.walkers.into_iter().map(|walker| walker.id);
        for id in self.still.into_iter().chain(walkers).chain(self.map) {
            c.despawn_sprite(id);
        }
        c.despawn_camera_2d(self.camera);
    }
}

fn layers(c: &mut SceneCommands, luminance: f32) {
    c.set_layer(
        WORLD,
        LayerDesc {
            order: SpriteOrder::Y,
            luminance,
            ..LayerDesc::default()
        },
    );
    c.set_layer(
        sprites::HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            ..LayerDesc::default()
        },
    );
}
