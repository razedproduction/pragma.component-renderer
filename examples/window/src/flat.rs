//! What the window shows with sprites: a small world in pixel art, and signs and a frame with bars in and
//! over a 3D scene.

use std::error::Error;

use pragma_renderer::core::{LinearRgba, RenderLayers, RenderTarget, SceneCommands, TextureId};
use pragma_renderer::d2::{
    Camera2d, Camera2dId, CameraSize, DirectionalLight2d, GlyphAtlas, Layer, LayerDesc, LayerSpace,
    Light2d, Light2dId, LineCap, PixelFit, PixelPerfect, Scene2dCommands, Shape, ShapeBorder,
    ShapeForm, SliceFill, SpotLight2d, Sprite, SpriteBlend, SpriteFilter, SpriteId, SpriteOrder,
    SpriteTransform, Text, TextOutline, Tile, TileMap, TileRegion,
};
use pragma_renderer::pragma_math::{DVec2, Vec2, Vec3};

use crate::{kinds, lit, sprites};

/// Textures made in code, for as long as the program runs.
#[derive(Clone, Copy)]
pub struct Textures {
    sheet: TextureId,
    glow: TextureId,
    tiles: TextureId,
    frame: TextureId,
    letters: TextureId,
    /// Normal map of the sheet.
    relief: TextureId,
}

impl Textures {
    pub fn new(commands: &mut SceneCommands) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            sheet: commands.add_texture(sprites::sheet()?),
            glow: commands.add_texture(sprites::glow(64)?),
            tiles: commands.add_texture(kinds::tiles()?),
            frame: commands.add_texture(kinds::frame()?),
            letters: commands.add_texture(kinds::letters(true)?),
            relief: commands.add_texture(lit::sheet_relief()?),
        })
    }
}

/// The ground lies below everything, the world stands on it, light comes last.
const GROUND: Layer = Layer(-10);
const WORLD: Layer = Layer(0);
const LIGHT: Layer = Layer(10);

/// What this camera sees: not the line about the memory.
const OWN: RenderLayers = RenderLayers::layer(0);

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
    lights: Vec<Light2dId>,
    /// A lamp that somebody carries.
    torch: Option<(Light2dId, SpotLight2d)>,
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
        Self::world(c, target, textures, fit, false)
    }

    /// The same at night: a fire where there was a glow, the Moon, and somebody with a torch. The picture has
    /// relief, and the bar over it no light.
    pub fn night(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        fit: Option<PixelFit>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::world(c, target, textures, fit, true)
    }

    fn world(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        fit: Option<PixelFit>,
        night: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let sheet = sprites::atlas(textures.sheet);
        let normal_map = night.then_some(textures.relief);
        layers(c, 1.0, false);
        let mut flat = Self::new(c, target, false);
        flat.fit(c, fit);
        for i in 0..40 * 24 {
            let (x, y) = (i % 40 - 20, i / 40 - 12);
            flat.still.push(c.spawn_sprite(Sprite {
                layer: GROUND,
                filter: SpriteFilter::Nearest,
                blend: SpriteBlend::Opaque,
                normal_map,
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
                normal_map,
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
            if i % 24 == 0 && night {
                let fire = lit::lamp(
                    place.x,
                    place.y + 0.5,
                    LinearRgba::rgb(1.0, 0.55, 0.2),
                    1.2,
                    3.5,
                );
                flat.lights.push(c.spawn_light_2d(Light2d::Point(fire)));
            } else if i % 24 == 0 {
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
        if night {
            let dim = LinearRgba::rgb(0.05, 0.07, 0.14);
            flat.lights.push(c.spawn_light_2d(lit::global(dim)));
            let moon = DirectionalLight2d {
                direction: Vec3::new(1.0, -0.6, -0.6),
                color: LinearRgba::rgb(0.5, 0.65, 1.0),
                intensity: 0.2,
                ..DirectionalLight2d::default()
            };
            flat.lights
                .push(c.spawn_light_2d(Light2d::Directional(moon)));
            let torch = SpotLight2d {
                lamp: lit::lamp(0.0, 0.0, LinearRgba::rgb(0.9, 1.0, 0.8), 4.0, 7.0),
                direction: Vec2::X,
                inner_angle: 0.25,
                outer_angle: 0.45,
            };
            let id = c.spawn_light_2d(Light2d::Spot(torch));
            flat.torch = Some((id, torch));
        }
        flat.bar(c, 1.0);
        Ok(flat)
    }

    /// Signs that stand among the models of a 3D scene, as bright as white paper in its light or, with `lit`, in
    /// that light with relief, and a bar over the picture.
    pub fn signs(
        c: &mut SceneCommands,
        target: RenderTarget,
        textures: Textures,
        white: f32,
        lit: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let sheet = sprites::atlas(textures.sheet);
        layers(c, white, lit);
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
                normal_map: lit.then_some(textures.relief),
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
        layers(c, 1.0, false);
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
            layers: OWN,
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
            lights: Vec::new(),
            torch: None,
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
        if let Some((id, torch)) = &mut self.torch {
            let (sin, cos) = (time * 0.4).sin_cos();
            torch.lamp.position = DVec2::new(cos * 4.0, sin * 2.0);
            torch.direction = DVec2::new(-sin, cos).as_vec2();
            c.update_light_2d(*id, Light2d::Spot(*torch));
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
        let torch = self.torch.map(|(id, _)| id);
        for id in self.lights.into_iter().chain(torch) {
            c.despawn_light_2d(id);
        }
        c.despawn_camera_2d(self.camera);
    }
}

fn layers(c: &mut SceneCommands, luminance: f32, scene_lights: bool) {
    c.set_layer(
        WORLD,
        LayerDesc {
            order: SpriteOrder::Y,
            layers: OWN,
            luminance,
            scene_lights,
            ..LayerDesc::default()
        },
    );
    c.set_layer(
        sprites::HUD,
        LayerDesc {
            space: LayerSpace::Overlay,
            layers: OWN,
            ..LayerDesc::default()
        },
    );
}
