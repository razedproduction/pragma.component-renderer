//! The lights of 2D, and what the shaders get of any light (DECISIONS.md #162, #166, #167).

use pragma_math::{DVec3, Mat4, Quat, Vec2, Vec3, Vec4, scalar};
use pragma_renderer_core::clusters::{Cone, Grid, Item, Lists, MAX_ITEMS, ViewLights};
use pragma_renderer_core::{
    ByteWriter, IdTable, LinearRgba, PrepareContext, RenderError, RenderLayers, RingUse,
    SpatialFrameId, ViewDesc,
};

use super::oom;
use crate::camera::Picture;
use crate::light::MAX_SHADOWS;
use crate::{Light2d, Light2dId, Light2dSettings, PointLight2d, Shadow2d, Shadow2dSettings};

/// The most directional lights of a view: every pixel looks at each.
const MAX_DIRECTIONAL: usize = 16;
/// The farthest that a lamp reaches, in units.
const FARTHEST: f32 = 1.0e9;
/// Bytes of a row of the ring as shaders read it.
const ROW: u32 = 16;
/// Rows of the header of a view, before what shadows or the light of the 3D scene add, and of a light:
/// `pragma/light2d.slang`.
const HEADER: u32 = 6;
const LAMP: u32 = 3;
/// A light with shadows keeps them until another one matters so much more.
const KEEPS: f32 = 1.25;

/// What a light is besides its color.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Global,
    /// Towards the light.
    Directional(Vec3),
    Lamp {
        position: DVec3,
        height: f32,
        reach: f32,
        cone: Option<Cone>,
        /// As in 3D: `saturate(cos * x + y)` squared is what it has at an angle.
        fade: (f32, f32),
    },
}

/// A light as it shines.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shine {
    frame: Option<SpatialFrameId>,
    layers: RenderLayers,
    light_layers: RenderLayers,
    color: Vec3,
    shape: Shape,
    /// The light, and its shadows if it wants any.
    id: Light2dId,
    shadows: Option<Shadow2d>,
}

/// The shadows of a light that make sense.
fn wanted(shadows: Option<Shadow2d>) -> Option<Shadow2d> {
    let shadows = shadows?;
    let good = shadows.matters > 0.0
        && shadows.matters < f32::INFINITY
        && shadows.radius >= 0.0
        && shadows.radius < f32::INFINITY
        && shadows.length > 0.0;
    good.then(|| Shadow2d {
        length: shadows.length.min(FARTHEST),
        ..shadows
    })
}

impl Shine {
    /// `None` for one with a value that makes no sense.
    fn of(id: Light2dId, light: &Light2d, cutoff: f32) -> Option<Self> {
        let color = |color: LinearRgba, intensity: f32| {
            let color = Vec3::new(color.r, color.g, color.b) * intensity;
            // As much as a half float: enough for any picture, and sums stay finite.
            color
                .is_finite()
                .then(|| color.clamp(Vec3::ZERO, Vec3::splat(65504.0)))
        };
        let (lamp, wedge) = match light {
            Light2d::Global(light) => {
                return Some(Self {
                    frame: None,
                    layers: light.layers,
                    light_layers: light.light_layers,
                    color: color(light.color, light.intensity)?,
                    shape: Shape::Global,
                    id,
                    shadows: None,
                });
            }
            Light2d::Directional(light) => {
                let towards = (-light.direction).normalize_or(Vec3::ZERO);
                return (light.direction.is_finite() && towards != Vec3::ZERO)
                    .then_some(())
                    .and_then(|()| {
                        Some(Self {
                            frame: light.frame,
                            layers: light.layers,
                            light_layers: light.light_layers,
                            color: color(light.color, light.intensity)?,
                            shape: Shape::Directional(towards),
                            id,
                            shadows: wanted(light.shadows),
                        })
                    });
            }
            Light2d::Point(lamp) => (lamp, None),
            Light2d::Spot(spot) => (&spot.lamp, Some(spot)),
        };
        let PointLight2d {
            position,
            height,
            range,
            ..
        } = *lamp;
        if !(position.is_finite() && height > 0.0 && height < f32::INFINITY && !range.is_nan()) {
            return None;
        }
        let color = color(lamp.color, lamp.intensity)?;
        // A height so small or large that its square is no number any more lights nothing.
        let far = height * (color.max_element() / cutoff).sqrt();
        let reach = if far.is_nan() { 0.0 } else { far }
            .min(range)
            .clamp(0.0, FARTHEST);
        let (cone, fade) = match wedge {
            None => (None, (0.0, 1.0)),
            Some(spot) => {
                let angles = [spot.inner_angle, spot.outer_angle];
                let direction = spot.direction.normalize_or(Vec2::ZERO);
                if !angles.iter().all(|angle| angle.is_finite()) || direction == Vec2::ZERO {
                    return None;
                }
                let outer = spot.outer_angle.clamp(0.0, std::f32::consts::PI);
                let (sin, cos) = scalar::sin_cos(outer);
                let inner = scalar::cos(spot.inner_angle.clamp(0.0, outer));
                let scale = 1.0 / (inner - cos).max(1.0e-3);
                let cone = Cone {
                    direction: direction.extend(0.0),
                    sin,
                    cos,
                };
                (Some(cone), (scale, -cos * scale))
            }
        };
        let dark = wedge.is_some_and(|spot| spot.outer_angle <= 0.0);
        Some(Self {
            frame: lamp.frame,
            layers: lamp.layers,
            light_layers: lamp.light_layers,
            color,
            id,
            shadows: wanted(lamp.shadows),
            shape: Shape::Lamp {
                position: DVec3::new(position.x, position.y, 0.0),
                height,
                reach: if dark { 0.0 } else { reach },
                cone,
                fade,
            },
        })
    }
}

/// What a view keeps from frame to frame.
#[derive(Debug, Default)]
struct View {
    grid: Grid,
    lists: Lists,
    shadows: Vec<Shadow>,
}

/// The shadow of a light in a view.
#[derive(Debug, Clone, Copy)]
struct Shadow {
    id: Light2dId,
    /// How much of it is there. One with 0 waits for a place.
    strength: f32,
    /// Whether the last frame had the light.
    seen: bool,
}

/// A light that a view sees and that wants shadows.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ask {
    pub(super) id: Light2dId,
    /// How much it matters.
    score: f32,
    /// Whether it is one of the suns, and which.
    pub(super) sun: bool,
    at: usize,
    /// In the axes of the view: where it is, or the direction towards a sun.
    pub(super) place: Vec2,
    pub(super) reach: f32,
    /// A circle around what it lights.
    pub(super) centre: Vec2,
    pub(super) around: f32,
    /// How large it is, or how much softer its shadow gets for a unit; how long that is; how much of it is there.
    pub(super) radius: f32,
    pub(super) length: f32,
    pub(super) strength: f32,
    /// Where its part of the mask is, as the shader reads it; 0: none.
    pub(super) mask: u32,
}

/// What a view draws to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Paper {
    /// The upper left corner in units, and the steps from pixel to pixel.
    pub(super) corner: Vec2,
    pub(super) step: Vec2,
    /// In pixels.
    pub(super) size: Vec2,
    /// Whether it is the picture of a pixel-perfect camera.
    pub(super) pixels: bool,
}

/// What a view of a 2D camera sees of the lights.
#[derive(Debug, Default)]
struct Collected {
    plane: Option<Plane>,
    turn: Quat,
    beyond: u32,
    suns: u32,
}

/// A light as the shader reads it, in three rows.
type Rows = [[u32; 4]; LAMP as usize];

/// All lights of 2D.
#[derive(Debug, Default)]
pub(super) struct Lamps {
    lights: IdTable<Light2dId, Light2d>,
    /// Whether `shines` is not of these.
    stale: bool,
    cutoff: f32,
    shines: Vec<Shine>,
    /// Lights that are left out.
    refused: u32,
    /// Each pair once, of the cameras that have a light and the layers that it lights.
    masks: Vec<(u32, u32)>,
    old_masks: Vec<(u32, u32)>,
    /// Counts the changes of `masks`.
    pub(super) revision: u64,
    /// By the index of the view.
    views: Vec<View>,
    items: Vec<Item>,
    rows: Vec<Rows>,
    suns: Vec<Rows>,
    asks: Vec<Ask>,
    collected: Collected,
}

/// How a view of a 2D camera sees the plane.
#[derive(Debug, Clone, Copy)]
struct Plane {
    /// From normalized device coordinates to units, and the middle.
    half: Vec2,
    middle: Vec2,
    /// The size in pixels.
    size: Vec2,
    picture: Option<Picture>,
}

impl Plane {
    fn of(view: &ViewDesc, picture: Option<Picture>) -> Option<Self> {
        let p = view.projection();
        let (width, height) = view.extent();
        let half = Vec2::new(1.0 / p.x_axis.x, 1.0 / p.y_axis.y);
        half.is_finite().then(|| Self {
            half,
            middle: Vec2::new(-p.w_axis.x, -p.w_axis.y) * half,
            size: Vec2::new(width as f32, height as f32),
            picture,
        })
    }

    /// The upper left corner of what is drawn to, in units, and the steps from pixel to pixel.
    fn pixels(&self) -> (Vec2, Vec2) {
        let step = Vec2::new(2.0, -2.0) * self.half / self.size;
        let corner = self.middle + Vec2::new(-1.0, 1.0) * self.half;
        match self.picture {
            None => (corner, step),
            Some(picture) => {
                let (x, y) = picture.origin;
                let origin = Vec2::new(x as f32, y as f32);
                (corner + step * origin, step * picture.scale as f32)
            }
        }
    }

    /// Onto a corner of pixels of the picture, as `snapped` in the shader.
    fn snapped(&self, at: Vec2) -> Vec2 {
        if self.picture.is_none() {
            return at;
        }
        let (corner, step) = self.pixels();
        let pixel = (at - corner) / step + Vec2::splat(0.5 + 1.0 / 64.0);
        corner + Vec2::new(scalar::floor(pixel.x), scalar::floor(pixel.y)) * step
    }
}

/// How much of a view with these halves a lamp of this radius lights, 0 to 1.
fn half_of(half: &Vec2, radius: f32) -> f32 {
    let half = half.abs();
    let lit = half.min(Vec2::splat(radius));
    (lit.x * lit.y / (half.x * half.y).max(f32::MIN_POSITIVE)).clamp(0.0, 1.0)
}

fn row(v: Vec3, w: f32) -> [u32; 4] {
    [v.x, v.y, v.z, w].map(f32::to_bits)
}

/// `(u32, u32)` pairs of 8 bytes, or numbers of 16 bits, in whole rows.
fn size(count: usize, each: usize) -> u32 {
    let bytes = count.saturating_mul(each);
    let bytes = bytes.checked_next_multiple_of(ROW as usize);
    bytes
        .and_then(|b| u32::try_from(b).ok())
        .unwrap_or(u32::MAX)
}

impl Lamps {
    /// Adds or replaces a light: `false` when it is one that was removed.
    pub(super) fn set(&mut self, id: Light2dId, light: Light2d) -> Result<bool, RenderError> {
        if !self.lights.admits(id) {
            return Ok(false);
        }
        if self.lights.get(id) != Some(&light) {
            self.lights.insert(id, light)?;
            self.stale = true;
        }
        Ok(true)
    }

    /// `false` when there is no such light.
    pub(super) fn remove(&mut self, id: Light2dId) -> bool {
        let found = self.lights.remove(id).is_some();
        self.stale |= found;
        found
    }

    /// Works out what changed.
    pub(super) fn update(
        &mut self,
        cx: &mut PrepareContext<'_>,
        settings: &Light2dSettings,
    ) -> Result<(), RenderError> {
        if self.stale || self.cutoff != settings.light_cutoff {
            self.shines.clear();
            self.shines.try_reserve(self.lights.len()).map_err(oom)?;
            self.refused = 0;
            std::mem::swap(&mut self.masks, &mut self.old_masks);
            self.masks.clear();
            for (id, light) in self.lights.iter() {
                let Some(shine) = Shine::of(id, light, settings.light_cutoff) else {
                    self.refused = self.refused.saturating_add(1);
                    continue;
                };
                let mask = (shine.layers.0, shine.light_layers.0);
                if !self.masks.contains(&mask) {
                    self.masks.try_reserve(1).map_err(oom)?;
                    self.masks.push(mask);
                }
                self.shines.push(shine);
            }
            self.masks.sort_unstable();
            if self.masks != self.old_masks {
                self.revision = self.revision.wrapping_add(1);
            }
            self.cutoff = settings.light_cutoff;
            self.stale = false;
        }
        let error = RenderError::invalid(
            "2D light",
            "a value is not finite, its height is not over 0, or it has no direction",
        );
        cx.skipped("2D lights", self.refused, error);
        Ok(())
    }

    /// Whether there is a light for a layer in a view, wherever it is.
    pub(super) fn has(&self, layers: RenderLayers, light_layers: RenderLayers) -> bool {
        self.masks
            .iter()
            .any(|&(a, b)| a & layers.0 != 0 && b & light_layers.0 != 0)
    }

    /// The light that is the same for every pixel of a layer.
    pub(super) fn everywhere(&self, layers: RenderLayers, light_layers: RenderLayers) -> Vec3 {
        self.shines
            .iter()
            .filter(|shine| {
                shine.shape == Shape::Global
                    && shine.layers.intersects(layers)
                    && shine.light_layers.intersects(light_layers)
            })
            .fold(Vec3::ZERO, |sum, shine| sum + shine.color)
    }

    /// Finds the lights that a view of a 2D camera sees, for [`write`](Self::write). Returns whether one of them
    /// wants shadows. `used`: what the layers that it draws have of light layers together.
    pub(super) fn collect(
        &mut self,
        cx: &PrepareContext<'_>,
        view: &ViewDesc,
        picture: Option<Picture>,
        used: RenderLayers,
    ) -> Result<bool, RenderError> {
        self.asks.clear();
        self.items.clear();
        self.rows.clear();
        self.suns.clear();
        let turn = view.rotation().conjugate();
        let plane = Plane::of(view, picture);
        let volume = cx.view_volume(view);
        let (mut beyond, mut suns) = (0u32, 0u32);
        let mut last = None;
        for shine in &self.shines {
            let Some(plane) = &plane else {
                break;
            };
            if !shine.layers.intersects(view.layers()) || !shine.light_layers.intersects(used) {
                continue;
            }
            let color = |k: f32| row(shine.color * k, f32::from_bits(shine.light_layers.0));
            if shine.shape == Shape::Global {
                continue;
            }
            if last.as_ref().is_none_or(|(frame, _)| *frame != shine.frame) {
                last = Some((shine.frame, cx.volume_in(&volume, shine.frame)));
            }
            let Some((_, Some(frame))) = &last else {
                // Its frame does not exist.
                continue;
            };
            match shine.shape {
                Shape::Global => {}
                Shape::Directional(towards) => {
                    if self.suns.len() >= MAX_DIRECTIONAL {
                        suns = suns.saturating_add(1);
                        continue;
                    }
                    let l = turn.mul_vec3(frame.direction(towards));
                    self.suns.try_reserve(1).map_err(oom)?;
                    let across = Vec2::new(l.x, l.y);
                    if let Some(shadows) = shine.shadows
                        && across.length() > 1.0e-3
                    {
                        self.asks.try_reserve(1).map_err(oom)?;
                        self.asks.push(Ask {
                            id: shine.id,
                            score: shadows.matters * shine.color.max_element(),
                            sun: true,
                            at: self.suns.len(),
                            place: across,
                            reach: 0.0,
                            centre: Vec2::ZERO,
                            around: 0.0,
                            radius: shadows.radius,
                            length: shadows.length,
                            strength: 0.0,
                            mask: 0,
                        });
                    }
                    self.suns.push([row(l, 0.0), color(1.0), [0; 4]]);
                }
                Shape::Lamp {
                    position,
                    height,
                    reach,
                    cone,
                    fade,
                } => {
                    let at = turn.mul_vec3(frame.relative(position));
                    let at = plane.snapped(Vec2::new(at.x, at.y));
                    let cone = cone.map(|cone| {
                        let way = turn.mul_vec3(frame.direction(cone.direction));
                        Cone {
                            direction: Vec3::new(way.x, way.y, 0.0),
                            ..cone
                        }
                    });
                    // Around what it lights. More than half a turn: the whole circle.
                    let (centre, radius) = cone
                        .filter(|cone| cone.cos >= 0.0)
                        .map_or((at.extend(0.0), reach), |cone| {
                            cone.sphere(at.extend(0.0), reach)
                        });
                    let off = (Vec2::new(centre.x, centre.y) - plane.middle).abs();
                    let half = plane.half.abs() + Vec2::splat(radius);
                    // One that is no number is out of it as well.
                    if !(reach > 0.0 && off.x <= half.x && off.y <= half.y) {
                        continue;
                    }
                    if self.items.len() >= MAX_ITEMS {
                        beyond = beyond.saturating_add(1);
                        continue;
                    }
                    let place = at.extend(height);
                    let square = height * height;
                    self.items.try_reserve(1).map_err(oom)?;
                    self.rows.try_reserve(1).map_err(oom)?;
                    self.items.push(Item {
                        centre,
                        radius,
                        position: place,
                        reach: (reach * reach + square).sqrt(),
                        intensity: shine.color.max_element() * square,
                        cone: None,
                    });
                    if let Some(shadows) = shine.shadows {
                        // How much of the view it lights.
                        let covers = half_of(&plane.half, radius);
                        self.asks.try_reserve(1).map_err(oom)?;
                        self.asks.push(Ask {
                            id: shine.id,
                            score: shadows.matters * shine.color.max_element() * covers,
                            sun: false,
                            at: self.rows.len(),
                            place: at,
                            reach,
                            centre: Vec2::new(centre.x, centre.y),
                            around: radius,
                            radius: shadows.radius,
                            length: shadows.length,
                            strength: 0.0,
                            mask: 0,
                        });
                    }
                    // Towards the light. Its z is free: where its mask is, 0 for none (#168, #209).
                    let axis = cone.map_or(Vec3::ZERO, |cone| cone.direction * -fade.0);
                    self.rows.push([
                        row(place, 1.0 / (reach * reach)),
                        color(square),
                        [axis.x.to_bits(), axis.y.to_bits(), 0, fade.1.to_bits()],
                    ]);
                }
            }
        }
        self.collected = Collected {
            plane,
            turn,
            beyond,
            suns,
        };
        Ok(!self.asks.is_empty())
    }

    /// No lamp has a shadow yet: they come as those of new ones.
    pub(super) fn forget_shadows(&mut self) {
        for view in &mut self.views {
            view.shadows.clear();
        }
    }

    /// Chooses among the lights that [`collect`](Self::collect) found those that have shadows, and how much of them is
    /// there. Returns them, and what the view draws to, if any.
    pub(super) fn choose(
        &mut self,
        cx: &mut PrepareContext<'_>,
        settings: &Shadow2dSettings,
        view: &ViewDesc,
    ) -> Result<Option<(&mut [Ask], Paper)>, RenderError> {
        let index = self.room(view)?;
        let Some(own) = self.views.get_mut(index) else {
            return Ok(None);
        };
        let held = |shadows: &[Shadow], id| {
            let shadow = shadows.iter().find(|shadow| shadow.id == id);
            shadow.map_or(0.0, |shadow| shadow.strength)
        };
        for ask in &mut self.asks {
            if held(&own.shadows, ask.id) > 0.0 {
                // It keeps its place until another one matters clearly more.
                ask.score *= KEEPS;
            }
        }
        // The first of those that matter as much.
        self.asks
            .sort_unstable_by(|a, b| b.score.total_cmp(&a.score).then(a.at.cmp(&b.at)));
        for shadow in &mut own.shadows {
            shadow.seen = false;
        }
        for ask in &self.asks {
            let id = ask.id;
            if let Some(shadow) = own.shadows.iter_mut().find(|shadow| shadow.id == id) {
                shadow.seen = true;
            }
        }
        own.shadows.retain(|shadow| shadow.seen);
        let most = settings.max_lights.min(MAX_SHADOWS) as usize;
        let step = if settings.fade > 0.0 {
            cx.input().delta().max(0.0) / settings.fade
        } else {
            1.0
        };
        let first = |at: usize| at < most;
        // Those that lose their place go first.
        for (at, ask) in self.asks.iter().enumerate() {
            if let Some(shadow) = own.shadows.iter_mut().find(|shadow| shadow.id == ask.id) {
                let way = if first(at) { step } else { -step };
                if shadow.strength > 0.0 {
                    shadow.strength = (shadow.strength + way).clamp(0.0, 1.0);
                }
            }
        }
        let used = own.shadows.iter().filter(|shadow| shadow.strength > 0.0);
        let mut free = most.saturating_sub(used.count());
        let mut lights = 0u32;
        // Its rays, each along the whole picture of what stops light.
        let work = u64::from(settings.rays).saturating_mul(settings.field_size.into());
        for (at, ask) in self.asks.iter_mut().enumerate() {
            let known = own.shadows.iter().position(|shadow| shadow.id == ask.id);
            let takes = first(at) && free > 0;
            let strength = match known.and_then(|known| own.shadows.get_mut(known)) {
                Some(shadow) => {
                    if shadow.strength <= 0.0 && takes && cx.take_work(work) {
                        // It was seen without: not all at once.
                        shadow.strength = step.clamp(f32::MIN_POSITIVE, 1.0);
                        free = free.saturating_sub(1);
                    }
                    shadow.strength
                }
                None => {
                    let takes = takes && cx.take_work(work);
                    let strength = if takes { 1.0 } else { 0.0 };
                    if own.shadows.try_reserve(1).is_err() {
                        continue;
                    }
                    own.shadows.push(Shadow {
                        id: ask.id,
                        strength,
                        seen: true,
                    });
                    free = free.saturating_sub(usize::from(takes));
                    strength
                }
            };
            ask.strength = strength;
            lights = lights.saturating_add(u32::from(strength > 0.0));
        }
        let all = u32::try_from(self.asks.len()).unwrap_or(u32::MAX);
        let counts = &mut cx.counters().shadows;
        counts.lights = counts.lights.saturating_add(lights);
        counts.starved = counts.starved.saturating_add(all.saturating_sub(lights));
        self.asks.retain(|ask| ask.strength > 0.0);
        let Some(plane) = &self.collected.plane else {
            return Ok(None);
        };
        let (corner, step) = plane.pixels();
        let paper = Paper {
            corner,
            step,
            size: plane.picture.map_or(plane.size, |picture| {
                let (width, height) = picture.size;
                Vec2::new(width as f32, height as f32)
            }),
            pixels: plane.picture.is_some(),
        };
        Ok(Some((&mut self.asks, paper)))
    }

    /// The number of a view, with memory for it.
    fn room(&mut self, view: &ViewDesc) -> Result<usize, RenderError> {
        let index = view.index().0 as usize;
        while self.views.len() <= index {
            self.views.try_reserve(1).map_err(oom)?;
            self.views.push(View::default());
        }
        Ok(index)
    }

    /// Writes the lights that [`collect`](Self::collect) found. Returns where, for `Layer::lights` in the shader.
    /// `masked`: the row that says how the mask of the view is read; without one none of them has shadows.
    pub(super) fn write(
        &mut self,
        cx: &mut PrepareContext<'_>,
        settings: &Light2dSettings,
        view: &ViewDesc,
        masked: Option<[f32; 4]>,
    ) -> Result<u32, RenderError> {
        let index = self.room(view)?;
        if masked.is_none() {
            self.asks.clear();
            if let Some(own) = self.views.get_mut(index) {
                own.shadows.clear();
            }
        }
        for ask in &self.asks {
            let rows = if ask.sun {
                self.suns.get_mut(ask.at)
            } else {
                self.rows.get_mut(ask.at)
            };
            if let Some([.., [_, _, mask, _]]) = rows {
                *mask = ask.mask;
            }
        }
        let Collected {
            ref plane,
            turn,
            beyond,
            suns,
        } = self.collected;
        let Some(own) = self.views.get_mut(index) else {
            return Err(RenderError::missing_frame_data::<Self>());
        };
        // As the view, but for the depth: the plane is at 0, and one slice has all of it.
        let p = view.projection();
        let flat = Mat4::from_cols(
            Vec4::new(p.x_axis.x, 0.0, 0.0, 0.0),
            Vec4::new(0.0, p.y_axis.y, 0.0, 0.0),
            Vec4::Z,
            Vec4::new(p.w_axis.x, p.w_axis.y, 1.0, 1.0),
        );
        let [columns, lines] = settings.tiles;
        own.grid.fit(flat, [columns, lines, 1], 0.0, 1.0);
        let cap = settings.max_lights_per_tile;
        own.lists.assign(&mut own.grid, &self.items, cap);
        let visible = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        let listed = u32::try_from(own.lists.items.len()).unwrap_or(u32::MAX);
        let (overflow, most) = (own.lists.overflow, own.lists.most);
        let counts = &mut cx.counters().lights;
        counts.visible = counts.visible.saturating_add(visible);
        counts.listed = counts.listed.saturating_add(listed);
        counts.overflow = counts.overflow.saturating_add(overflow);
        counts.most = counts.most.max(most);
        let limit = |name, wanted: u32, most: u64| {
            RenderError::limit_exceeded(name, u64::from(wanted), most)
        };
        let all = visible.saturating_add(beyond);
        cx.skipped(
            "2D light",
            beyond,
            limit("lights of a view", all, MAX_ITEMS as u64),
        );
        cx.skipped(
            "2D light in a full tile",
            overflow,
            limit("max_lights_per_tile", most, cap.into()),
        );
        let all = suns.saturating_add(MAX_DIRECTIONAL as u32);
        cx.skipped(
            "directional 2D light",
            suns,
            limit("directional lights of a view", all, MAX_DIRECTIONAL as u64),
        );
        let lists = if own.lists.items.is_empty() {
            None
        } else {
            let table = &own.lists.table;
            let (at, bytes) = cx.ring().alloc(size(table.len(), 8), RingUse::Table)?;
            for (out, [first, count]) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(table) {
                *out = (u64::from(*count) << 32 | u64::from(*first)).to_le_bytes();
            }
            let numbers = &own.lists.items;
            let (list, bytes) = cx.ring().alloc(size(numbers.len(), 2), RingUse::Table)?;
            for (out, number) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(numbers) {
                *out = number.to_le_bytes();
            }
            Some([at.offset / ROW, list.offset / ROW])
        };
        let (corner, step) = plane.map_or((Vec2::ZERO, Vec2::ZERO), |plane| plane.pixels());
        let (width, height) = view.extent();
        let tiles = |n: u32, pixels: u32| n as f32 / pixels.max(1) as f32;
        let head = Head {
            turn,
            tiles: [tiles(columns, width), tiles(lines, height)],
            perspective: false,
            how: [corner.x, corner.y, step.x, step.y],
            grid: [columns, lines, 1],
            lists,
            more: masked.as_slice(),
        };
        head.write(cx, &self.suns, &self.rows)
    }
}

/// `head` and what follows it in `pragma/light2d.slang`.
struct Head<'a> {
    turn: Quat,
    tiles: [f32; 2],
    perspective: bool,
    how: [f32; 4],
    grid: [u32; 3],
    lists: Option<[u32; 2]>,
    more: &'a [[f32; 4]],
}

impl Head<'_> {
    fn write(
        &self,
        cx: &mut PrepareContext<'_>,
        suns: &[Rows],
        lamps: &[Rows],
    ) -> Result<u32, RenderError> {
        let count = |list: &[Rows]| u32::try_from(list.len()).unwrap_or(u32::MAX);
        let more = u32::try_from(self.more.len()).unwrap_or(u32::MAX);
        let suns_at = HEADER.saturating_add(more);
        let lamps_at = suns_at.saturating_add(count(suns).saturating_mul(LAMP));
        let rows = lamps_at.saturating_add(count(lamps).saturating_mul(LAMP));
        let (at, bytes) = cx.ring().alloc(rows.saturating_mul(ROW), RingUse::Table)?;
        let first = at.offset / ROW;
        let mut w = ByteWriter::new(bytes);
        // The rows of the matrix: what x, y and z of the view are in the world.
        let back = self.turn.conjugate();
        let last = [
            self.tiles[0],
            self.tiles[1],
            f32::from(u8::from(self.perspective)),
        ];
        for (axis, last) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().zip(last) {
            let axis = back.mul_vec3(axis);
            w.f32s(&[axis.x, axis.y, axis.z, last]);
        }
        w.f32s(&self.how);
        let [columns, lines, slices] = self.grid;
        let [table, numbers] = self.lists.unwrap_or_default();
        for word in [
            if self.lists.is_some() { columns } else { 0 },
            lines,
            slices,
            count(suns),
            table,
            numbers,
            first.saturating_add(suns_at),
            first.saturating_add(lamps_at),
        ] {
            w.u32(word);
        }
        for row in self.more {
            w.f32s(row);
        }
        for word in suns.iter().chain(lamps.iter()).flatten().flatten() {
            w.u32(*word);
        }
        Ok(first)
    }
}

/// Writes the light of the 3D scene in a view: as [`Lamps::write`].
pub(super) fn write_scene(
    cx: &mut PrepareContext<'_>,
    rows: &mut Vec<Rows>,
    view: &ViewDesc,
    lights: &ViewLights,
) -> Result<u32, RenderError> {
    let pre = view.pre_exposure();
    rows.clear();
    rows.try_reserve(lights.lights.len()).map_err(oom)?;
    for light in &lights.lights {
        rows.push([
            row(light.position, 1.0 / (light.reach * light.reach)),
            row(light.color * pre, 0.0),
            [
                light.axis.x.to_bits(),
                light.axis.y.to_bits(),
                light.axis.z.to_bits(),
                light.fade.to_bits(),
            ],
        ]);
    }
    let [towards, sun] = lights.sun;
    let [zenith, ground] = lights.sky;
    // Not of the scene, which may have fewer: sprites come after it is at full size.
    let (width, height) = view.extent();
    let tiles = |n: u32, pixels: u32| n as f32 / pixels.max(1) as f32;
    let [columns, lines, _] = lights.grid;
    let slicing = lights.slicing;
    let head = Head {
        turn: view.rotation().conjugate(),
        tiles: [tiles(columns, width), tiles(lines, height)],
        perspective: slicing.perspective,
        how: [slicing.scale, slicing.bias, 0.0, 0.0],
        grid: lights.grid,
        // Entries of 8 bytes; both lists start at a multiple of 128.
        lists: lights.lists.map(|lists| lists.map(|at| at / 2)),
        more: &[towards, sun * pre, lights.up, zenith * pre, ground * pre]
            .map(|v| [v.x, v.y, v.z, 0.0]),
    };
    head.write(cx, &[], rows)
}

impl Lamps {
    /// The memory for [`write_scene`].
    pub(super) const fn rows(&mut self) -> &mut Vec<Rows> {
        &mut self.rows
    }
}
