//! Point and spot lights (DECISIONS.md #86, #87): a slot on the device for each, and for each view
//! the lights it may see in clusters.

use pragma_math::{DVec3, Vec3};
use pragma_renderer_core::clusters::{
    Cone, Grid, Item, Lists, MAX_CLUSTERS, MAX_ITEMS, MAX_PER_CLUSTER, SeenLight, ViewLights,
};
use pragma_renderer_core::{
    ByteWriter, Cell, IdTable, PrepareContext, RenderError, RenderLayers, RenderSettings, RingUse,
    SpatialFrameId, TextureId, ViewDesc, ViewIndex,
};

use crate::data::{LAMP_BYTES, LAMPS_HERE};
use crate::inputs::MAX_PROBES;
use crate::probes::Shown;
use crate::scene::{DirectionalLight, Light, LightId, PointLight, SpotLight};
use crate::visibility::in_chunks;

/// Where a light starts in its slot. What is before has the axes of its pattern, or is free.
const AT: usize = 64;
/// The number of its shadow there.
const SHADOW_AT: usize = AT + 52;
/// The number of its pattern.
const PATTERN_AT: usize = AT + 56;
/// The widest half of a cone that a pattern is spread over, in radians: 80 degrees.
const WIDEST: f32 = 1.396;
/// The farthest that a light reaches, in metres.
const FARTHEST: f32 = 1.0e9;
/// Views are found side by side from this many lights times views on.
const VIEWS_TOGETHER: usize = 512;

/// How point and spot lights are found for a part of the picture. Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings).
///
/// Every view is cut into clusters, tiles on the screen times slices of depth; a pixel is lit by
/// the lights of its cluster only.
///
/// ```
/// use pragma_renderer_3d::LightSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // A bright day: nobody sees half a lux.
/// settings.set(LightSettings { light_cutoff: 0.5, ..LightSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightSettings {
    /// The illuminance in lux at which a light ends, if its own range does not end it before. The
    /// light fades to nothing there. The smaller, the farther lights reach and the more they cost;
    /// with 0 only their ranges end them. 0.1 by default, a third of the full Moon.
    pub light_cutoff: f32,
    /// The most lights of one cluster, 1 to 255. A full cluster keeps those that light its middle
    /// the most and leaves the others out:
    /// [`FrameCounters::lights`](pragma_renderer_core::FrameCounters::lights) and a warning tell.
    pub max_lights_per_cluster: u32,
    /// The clusters of a view: columns, rows and slices of depth, together at most 65,536.
    pub clusters: [u32; 3],
    /// The depth in metres at which the last slice starts at the latest; it has no end. Slices are
    /// spread up to where the lights in view reach, but no farther than this.
    pub cluster_far: f32,
}

impl Default for LightSettings {
    fn default() -> Self {
        Self {
            light_cutoff: 0.1,
            max_lights_per_cluster: 64,
            clusters: [16, 9, 24],
            cluster_far: 1_000.0,
        }
    }
}

impl LightSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get::<Self>().copied().unwrap_or_default()
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let clusters = self
            .clusters
            .iter()
            .try_fold(1u32, |all, &n| all.checked_mul(n))
            .is_some_and(|all| (1..=MAX_CLUSTERS).contains(&all));
        // A NaN is in no range.
        let reason = if !(0.0..f32::INFINITY).contains(&self.light_cutoff) {
            "light_cutoff is not finite and positive"
        } else if !(1..=MAX_PER_CLUSTER).contains(&self.max_lights_per_cluster) {
            "max_lights_per_cluster is not in 1 to 255"
        } else if !clusters {
            "clusters is not in 1 to 65,536 together"
        } else if !(self.cluster_far > 0.0 && self.cluster_far.is_finite()) {
            "cluster_far is not finite and over 0"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("light settings", reason))
    }
}

/// A light as it shines.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shine {
    position: DVec3,
    frame: Option<SpatialFrameId>,
    layers: RenderLayers,
    /// In candela.
    color: Vec3,
    /// Where it ends.
    reach: f32,
    /// The axis, in the frame, and the angles of a spot light.
    cone: Option<Cone>,
    /// `saturate(cos * x + y)` squared is what a spot light has at an angle from its axis.
    fade: (f32, f32),
    /// How much its shadow matters, if it wants one.
    shadows: Option<f32>,
    /// `LightPattern` of `pragma::draw3d`: to the right and up, and where it shines.
    pattern: Option<[Vec3; 3]>,
}

/// The axes of a pattern for a light that shines along `ahead`, normalized, in a cone of `outer`.
fn pattern_axes(ahead: Vec3, outer: f32, rotation: f32) -> [Vec3; 3] {
    let up = if ahead.y.abs() > 0.999 {
        Vec3::NEG_Z
    } else {
        Vec3::Y
    };
    let right = ahead.cross(up).normalize_or(Vec3::X);
    let up = right.cross(ahead);
    let (sin, cos) = pragma_math::scalar::sin_cos(rotation);
    let (s, c) = pragma_math::scalar::sin_cos(outer.clamp(1.0e-3, WIDEST));
    let scale = c / s;
    [
        (right * cos + up * sin) * scale,
        (up * cos - right * sin) * scale,
        ahead,
    ]
}

/// What a light wants of shadows. Not one that does not matter, or that is not a number.
fn wants(shadows: Option<f32>) -> Option<f32> {
    shadows.filter(|matters| *matters > 0.0 && matters.is_finite())
}

impl Shine {
    fn point(light: &PointLight, cutoff: f32) -> Result<Self, RenderError> {
        let color = light
            .color
            .scaled(light.lumens / (4.0 * std::f32::consts::PI));
        let color = Vec3::new(color.r, color.g, color.b);
        if !(light.position.is_finite() && color.is_finite() && !light.range.is_nan()) {
            return Err(RenderError::invalid("light", "not finite"));
        }
        let color = color.max(Vec3::ZERO);
        let reach = (color.max_element() / cutoff).sqrt();
        Ok(Self {
            position: light.position,
            frame: light.frame,
            layers: light.layers,
            color,
            // Without a cutoff a dark light has no reach: 0 / 0.
            reach: if reach.is_nan() { 0.0 } else { reach }
                .min(light.range)
                .clamp(0.0, FARTHEST),
            cone: None,
            fade: (0.0, 1.0),
            shadows: wants(light.shadows),
            pattern: None,
        })
    }

    fn spot(light: &SpotLight, cutoff: f32) -> Result<Self, RenderError> {
        let turn = light.pattern.map_or(0.0, |pattern| pattern.rotation);
        let angles = [light.inner_angle, light.outer_angle, turn];
        if !(light.direction.is_finite() && angles.iter().all(|angle| angle.is_finite())) {
            return Err(RenderError::invalid("light", "not finite"));
        }
        let mut shine = Self::point(
            &PointLight {
                position: light.position,
                frame: light.frame,
                color: light.color,
                lumens: light.lumens,
                range: light.range,
                layers: light.layers,
                shadows: light.shadows,
            },
            cutoff,
        )?;
        let outer = light.outer_angle.clamp(0.0, std::f32::consts::FRAC_PI_2);
        let (sin, cos) = pragma_math::scalar::sin_cos(outer);
        let inner = pragma_math::scalar::cos(light.inner_angle.clamp(0.0, outer));
        // As glTF's KHR_lights_punctual.
        let scale = 1.0 / (inner - cos).max(1.0e-3);
        shine.cone = Some(Cone {
            direction: light.direction.normalize_or(Vec3::NEG_Y),
            sin,
            cos: cos.max(0.0),
        });
        shine.fade = (scale, -cos * scale);
        shine.pattern = light.pattern.map(|pattern| {
            let ahead = light.direction.normalize_or(Vec3::NEG_Y);
            pattern_axes(ahead, outer, pattern.rotation)
        });
        if outer == 0.0 {
            shine.reach = 0.0;
        }
        Ok(shine)
    }

    /// Writes `LightData` of `pragma::draw3d`: the second half of a slot.
    fn bytes(&self, centre: DVec3, shadow: u32, pattern: u32) -> [u8; 64] {
        let mut bytes = [0; 64];
        let at = (self.position - centre).as_vec3();
        // Towards the light, as the shader has it.
        let axis = self
            .cone
            .map_or(Vec3::ZERO, |cone| cone.direction * -self.fade.0);
        let mut w = ByteWriter::new(&mut bytes);
        w.f32s(&[at.x, at.y, at.z, 1.0 / (self.reach * self.reach)]);
        w.f32s(&[self.color.x, self.color.y, self.color.z, 0.0]);
        w.f32s(&[axis.x, axis.y, axis.z, self.fade.1]);
        w.u32(u32::from(self.cone.is_some()));
        w.u32(shadow);
        w.u32(pattern);
        bytes
    }
}

/// A light that shines, for the views to look at.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placed {
    frame: Option<SpatialFrameId>,
    cell: u32,
    id: LightId,
    slot: u32,
    position: DVec3,
    layers: RenderLayers,
    reach: f32,
    color: Vec3,
    cone: Option<Cone>,
    fade: (f32, f32),
    shadows: Option<f32>,
}

/// A light that shines and wants a shadow.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lamp {
    pub id: LightId,
    pub frame: Option<SpatialFrameId>,
    pub position: DVec3,
    pub cone: Option<Cone>,
    pub reach: f32,
    /// In candela, of its brightest channel.
    pub brightness: f32,
    pub layers: RenderLayers,
    pub matters: f32,
    /// [`Lights::set_shadow`].
    pub number: u32,
}

impl Placed {
    /// Views look at the lights of a frame together and at those of a cell next to each other.
    fn order(&self) -> (Option<SpatialFrameId>, u32, LightId) {
        (self.frame, self.cell, self.id)
    }
}

#[derive(Debug)]
struct Entry {
    light: Light,
    slot: Option<u32>,
    cell: Option<Cell>,
    /// As the views see it, while it shines.
    placed: Option<Placed>,
    /// Its place in [`Lights::placed`].
    at: u32,
    dirty: bool,
    refusal: Option<RenderError>,
    /// The number of its shadow in the tables of the views, plus one.
    shadow: u32,
    /// The number of its pattern, plus one.
    pattern: u32,
    /// Whether it is in [`Lights::patterned`].
    patterned: bool,
}

impl Entry {
    fn texture(&self) -> Option<TextureId> {
        match &self.light {
            Light::Spot(light) => light.pattern.map(|pattern| pattern.texture),
            _ => None,
        }
    }
}

/// What may change whether a light can shine, and how far.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seen {
    frames: u64,
    vacancies: u64,
    cutoff: f32,
}

/// All lights.
#[derive(Debug, Default)]
pub(crate) struct Lights {
    entries: IdTable<LightId, Entry>,
    dirty: Vec<LightId>,
    gone: Vec<Entry>,
    /// Those that have a pattern, or had one, in the order they came.
    patterned: Vec<LightId>,
    placed: Vec<Placed>,
    /// `placed` has other lights now, or in another order.
    stale: bool,
    refused: u32,
    seen: Option<Seen>,
    /// Counts the changes of `placed`.
    revision: u64,
    views: Vec<LightView>,
    /// The views of this frame in `views`.
    count: usize,
}

impl Lights {
    /// Whether a point or spot light was there in the last frame.
    pub(crate) const fn has_lamps(&self) -> bool {
        !self.placed.is_empty()
    }

    pub(crate) const fn len(&self) -> usize {
        self.entries.len()
    }

    /// The textures of the patterns of all lights; one that several have as often.
    pub(crate) fn patterns(&self) -> impl Iterator<Item = TextureId> + '_ {
        let all = self.patterned.iter();
        all.filter_map(|id| self.entries.get(*id)?.texture())
    }

    /// Gives each light with a pattern the number of it plus one, or 0, and forgets those that have none.
    pub(crate) fn number_patterns(
        &mut self,
        cx: &mut PrepareContext<'_>,
        number: impl Fn(TextureId) -> u32,
    ) {
        let entries = &mut self.entries;
        self.patterned.retain(|id| {
            let Some(entry) = entries.get_mut(*id) else {
                return false;
            };
            let texture = entry.texture();
            let number = texture.map_or(0, &number);
            if std::mem::replace(&mut entry.pattern, number) != number
                && let Some(slot) = entry.slot
            {
                cx.objects().write(slot, PATTERN_AT, &number.to_le_bytes());
            }
            entry.patterned = texture.is_some();
            entry.patterned
        });
    }

    /// Creates or replaces a light.
    pub(crate) fn set(&mut self, id: LightId, light: Light) -> Result<bool, RenderError> {
        if !self.entries.admits(id) {
            return Ok(false);
        }
        self.put(id, light)?;
        if let Some(entry) = self.entries.get_mut(id)
            && !entry.patterned
            && entry.texture().is_some()
        {
            entry.patterned = true;
            self.patterned.push(id);
        }
        Ok(true)
    }

    /// Whether `id` is one that was not removed.
    pub(crate) fn admits(&self, id: LightId) -> bool {
        self.entries.admits(id)
    }

    fn put(&mut self, id: LightId, light: Light) -> Result<(), RenderError> {
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.light != light {
                entry.light = light;
                if !std::mem::replace(&mut entry.dirty, true) {
                    self.dirty.push(id);
                }
            }
            return Ok(());
        }
        let entry = Entry {
            light,
            slot: None,
            cell: None,
            placed: None,
            at: 0,
            dirty: true,
            refusal: None,
            shadow: 0,
            pattern: 0,
            patterned: false,
        };
        self.entries.insert(id, entry)?;
        self.dirty.push(id);
        Ok(())
    }

    pub(crate) fn remove(&mut self, id: LightId) -> bool {
        let entry = self.entries.remove(id);
        let found = entry.is_some();
        self.gone.extend(entry);
        found
    }

    /// While nothing is prepared: forgets the lights that came and went without ever being on the device.
    pub(crate) fn tidy(&mut self) {
        let entries = &self.entries;
        self.dirty.retain(|id| entries.contains(*id));
        self.patterned.retain(|id| entries.contains(*id));
        self.gone.retain(|entry| {
            entry.slot.is_some() || entry.placed.is_some() || entry.refusal.is_some()
        });
    }

    /// The lights that want shadows.
    pub(crate) fn lamps(&self) -> impl Iterator<Item = Lamp> + '_ {
        self.placed.iter().filter_map(|light| {
            Some(Lamp {
                id: light.id,
                frame: light.frame,
                position: light.position,
                cone: light.cone,
                reach: light.reach,
                brightness: light.color.max_element(),
                layers: light.layers,
                matters: light.shadows?,
                number: self.entries.get(light.id)?.shadow,
            })
        })
    }

    /// Gives a light the number of its shadow in the tables of the views, plus one; 0 is none.
    pub(crate) fn set_shadow(&mut self, cx: &mut PrepareContext<'_>, id: LightId, number: u32) {
        if let Some(entry) = self.entries.get_mut(id)
            && std::mem::replace(&mut entry.shadow, number) != number
            && let Some(slot) = entry.slot
        {
            cx.objects().write(slot, SHADOW_AT, &number.to_le_bytes());
        }
    }

    /// The first directional light, and how many there are.
    pub(crate) fn directional(&self) -> (Option<DirectionalLight>, usize) {
        let mut all = self
            .entries
            .iter()
            .filter_map(|(_, entry)| match entry.light {
                Light::Directional(light) => Some(light),
                _ => None,
            });
        let first = all.next();
        (
            first,
            all.count().saturating_add(usize::from(first.is_some())),
        )
    }

    /// Brings the slots up to date. A light that did not change costs nothing, one in a frame that
    /// moves neither.
    pub(crate) fn sync(&mut self, cx: &mut PrepareContext<'_>, settings: &LightSettings) {
        for mut entry in self.gone.drain(..) {
            self.stale |= entry.placed.is_some();
            self.refused = self
                .refused
                .saturating_sub(u32::from(entry.refusal.is_some()));
            release(cx, &mut entry);
        }
        let now = Seen {
            frames: cx.frames_revision(),
            vacancies: cx.vacancies(),
            cutoff: settings.light_cutoff,
        };
        if self.seen != Some(now) {
            let same = |f: fn(&Seen) -> u64| self.seen.as_ref().map(f) == Some(f(&now));
            let frames = same(|seen| seen.frames);
            let vacancies = same(|seen| seen.vacancies);
            let cutoff = self.seen.is_some_and(|seen| seen.cutoff == now.cutoff);
            for (id, entry) in self.entries.iter_mut() {
                let frame = match &entry.light {
                    Light::Directional(_) => None,
                    Light::Point(light) => light.frame,
                    Light::Spot(light) => light.frame,
                };
                let again = !cutoff
                    || (!frames && frame.is_some())
                    || (!vacancies && entry.refusal.is_some());
                if again && !std::mem::replace(&mut entry.dirty, true) {
                    self.dirty.push(id);
                }
            }
        }
        // One that shone and gave a place back made room: those that found none try again. They have
        // no place to give, so once is enough.
        if self.write_changed(cx, settings.light_cutoff) && self.refused > 0 {
            for (id, entry) in self.entries.iter_mut() {
                if entry.refusal.is_some() && !std::mem::replace(&mut entry.dirty, true) {
                    self.dirty.push(id);
                }
            }
            self.write_changed(cx, settings.light_cutoff);
        }
        // The slots given back here are no reason to look again.
        self.seen = Some(Seen {
            vacancies: cx.vacancies(),
            ..now
        });
        if std::mem::take(&mut self.stale) {
            self.revision = self.revision.wrapping_add(1);
            self.placed.clear();
            self.placed
                .extend(self.entries.iter().filter_map(|(_, entry)| entry.placed));
            self.placed.sort_unstable_by_key(Placed::order);
            for (at, light) in (0u32..).zip(&self.placed) {
                if let Some(entry) = self.entries.get_mut(light.id) {
                    entry.at = at;
                }
            }
        }
        if self.refused > 0
            && let Some(error) = self.entries.iter().find_map(|(_, e)| e.refusal.clone())
        {
            cx.skipped("light", self.refused, error);
        }
    }

    /// Writes the lights in `dirty`, or takes them out. Returns whether one that shone gave a slot
    /// or a cell back.
    fn write_changed(&mut self, cx: &mut PrepareContext<'_>, cutoff: f32) -> bool {
        let mut freed = false;
        // Slots do not depend on the order of the commands.
        self.dirty.sort_unstable();
        for id in self.dirty.drain(..) {
            let Some(entry) = self.entries.get_mut(id) else {
                continue;
            };
            entry.dirty = false;
            let before = u32::from(entry.refusal.take().is_some());
            let vacancies = cx.vacancies();
            let shine = match &entry.light {
                Light::Directional(_) => None,
                Light::Point(light) => Some(Shine::point(light, cutoff)),
                Light::Spot(light) => Some(Shine::spot(light, cutoff)),
            };
            let placed = match shine {
                Some(Ok(shine)) if shine.reach > 0.0 => put(cx, id, entry, &shine).map(Some),
                Some(Err(error)) => Err(error),
                _ => Ok(None),
            };
            let placed = placed.unwrap_or_else(|error| {
                entry.refusal = Some(error);
                None
            });
            self.refused = self
                .refused
                .saturating_sub(before)
                .saturating_add(u32::from(entry.refusal.is_some()));
            if placed.is_none() {
                release(cx, entry);
            }
            let old = std::mem::replace(&mut entry.placed, placed);
            freed |= old.is_some() && cx.vacancies() != vacancies;
            if old == placed {
                continue;
            }
            self.revision = self.revision.wrapping_add(1);
            match (old, placed, self.placed.get_mut(entry.at as usize)) {
                (Some(old), Some(new), Some(place)) if new.order() == old.order() => *place = new,
                _ => self.stale = true,
            }
        }
        freed
    }

    /// Finds the lights of each view, one of `queries` for each with the most lights for a cluster of
    /// it, and their clusters. The clusters have the `probes` as well, whose places changed so many times; not
    /// those of a view that is a capture.
    pub(crate) fn look(
        &mut self,
        cx: &PrepareContext<'_>,
        settings: &LightSettings,
        shown: bool,
        (probes, stands): (&[Shown], u64),
        queries: impl ExactSizeIterator<Item = (ViewDesc, RenderLayers, u32)>,
    ) -> Result<(), RenderError> {
        self.count = 0;
        if self.placed.is_empty() && probes.is_empty() {
            return Ok(());
        }
        self.count = queries.len();
        if self.views.len() < self.count {
            self.views.resize_with(self.count, LightView::default);
        }
        let (revision, poses) = (self.revision, cx.poses_revision());
        let mut work = 0usize;
        for (view, (desc, layers, cap)) in self.views.iter_mut().zip(queries) {
            let probed = !desc.is_capture() && !probes.is_empty();
            let key = Key {
                view: desc,
                layers,
                revision,
                probes: probed.then_some(stands),
                poses,
                shown,
                settings: LightSettings {
                    max_lights_per_cluster: settings.max_lights_per_cluster.min(cap),
                    ..*settings
                },
            };
            view.stale = view.key.as_ref().is_none_or(|old| !old.same(&key));
            view.key = Some(key);
            work = work.saturating_add(usize::from(view.stale));
        }
        let placed = &self.placed;
        let find = |_: usize, views: &mut [LightView]| {
            for view in views {
                view.find(cx, placed, probes);
            }
        };
        let views = self.views.get_mut(..self.count).unwrap_or_default();
        if work > 1 && work.saturating_mul(placed.len()) >= VIEWS_TOGETHER {
            in_chunks(cx.pool(), views, 1, find)
        } else {
            find(0, views);
            Ok(())
        }
    }

    /// Shows the lights of the view at `at` to another feature, with the lists that were written for it.
    pub(crate) fn show(&self, at: usize, clusters: Option<&Clusters>, out: &mut ViewLights) {
        let view = self.views.get(..self.count).and_then(|views| views.get(at));
        let (Some(view), Some(clusters)) = (view, clusters) else {
            return;
        };
        out.lights.extend_from_slice(&view.seen);
        out.grid = view.grid.dims();
        out.slicing = view.grid.slicing();
        let [table, numbers, ..] = clusters.lists;
        out.lists = Some([table, numbers]);
    }

    /// How many bytes [`write_near`](Self::write_near) has for the view at `at`.
    pub(crate) fn near_bytes(&self, at: usize) -> usize {
        let view = self.views.get(..self.count).and_then(|views| views.get(at));
        view.map_or(0, |view| view.near.len().saturating_mul(LAMP_BYTES))
    }

    /// Writes the lights of the view at `at` that have their place in the scene uniform.
    pub(crate) fn write_near(&self, at: usize, pre_exposure: f32, out: &mut [u8]) {
        let view = self.views.get(..self.count).and_then(|views| views.get(at));
        let near = view.map_or(&[][..], |view| &view.near);
        for (out, (id, rows)) in out.as_chunks_mut::<LAMP_BYTES>().0.iter_mut().zip(near) {
            let numbers = self
                .entries
                .get(*id)
                .map_or(0, |entry| entry.shadow | entry.pattern << 16);
            let [place, [r, g, b, _], axis] = rows;
            let mut w = ByteWriter::new(out);
            w.f32s(place);
            w.f32s(&[r * pre_exposure, g * pre_exposure, b * pre_exposure]);
            w.u32(numbers);
            w.f32s(axis);
        }
    }

    /// Writes the lists of the view that [`look`](Self::look) had at `at`. `None` when no light and no probe
    /// reaches what it sees.
    pub(crate) fn write(
        &self,
        cx: &mut PrepareContext<'_>,
        index: ViewIndex,
        at: usize,
    ) -> Result<Option<Clusters>, RenderError> {
        let Some(view) = self.views.get(..self.count).and_then(|views| views.get(at)) else {
            return Ok(None);
        };
        let cap = view
            .key
            .map_or(0, |key| key.settings.max_lights_per_cluster);
        let counts = &mut cx.counters().lights;
        let visible = u32::try_from(view.items.len()).unwrap_or(u32::MAX);
        counts.visible = counts.visible.saturating_add(visible);
        let listed = u32::try_from(view.lists.items.len()).unwrap_or(u32::MAX);
        counts.listed = counts.listed.saturating_add(listed);
        counts.overflow = counts.overflow.saturating_add(view.lists.overflow);
        counts.most = counts.most.max(view.lists.most);
        cx.skipped(
            "light",
            view.beyond,
            RenderError::limit_exceeded(
                "lights of a view",
                u64::from(visible).saturating_add(view.beyond.into()),
                MAX_ITEMS as u64,
            ),
        );
        cx.skipped(
            "light in a full cluster",
            view.lists.overflow,
            RenderError::limit_exceeded(
                "max_lights_per_cluster",
                view.lists.most.into(),
                cap.into(),
            ),
        );
        let (lit, probed) = (!view.lists.items.is_empty(), !view.probes.items.is_empty());
        if !lit && !probed {
            return Ok(None);
        }
        let mut lights = 0;
        if lit {
            let row = cx.add_cells(index, &view.cells)?;
            lights = cx.ring().write_list(&view.list, row)?.start;
        }
        let size = |count: usize, each: usize| {
            u32::try_from(count.saturating_mul(each)).unwrap_or(u32::MAX)
        };
        let (table, bytes) = cx
            .ring()
            .alloc(size(view.lists.table.len(), WORDS), RingUse::Table)?;
        let entries = bytes.as_chunks_mut::<WORDS>().0.iter_mut();
        let entries = entries.zip(&view.lists.table);
        let count = view.lists.items.len();
        if probed {
            // Those of the probes come after the lights of each cluster.
            for ((out, &[first, count]), &[own, probes]) in entries.zip(&view.probes.table) {
                let first = first.saturating_add(own);
                *out = (u64::from(probes << 8 | count) << 32 | u64::from(first)).to_le_bytes();
            }
        } else {
            for (out, &[first, count]) in entries {
                *out = (u64::from(count) << 32 | u64::from(first)).to_le_bytes();
            }
        }
        // A whole number of the shader's words.
        let len = count.saturating_add(view.probes.items.len());
        let len = len.next_multiple_of(4);
        let (numbers, bytes) = cx.ring().alloc(size(len, 2), RingUse::Table)?;
        let mut places = bytes.as_chunks_mut::<2>().0.iter_mut();
        if probed {
            let part = |lists: &Lists, &[first, count]: &[u32; 2]| {
                let first = first as usize;
                first..first.saturating_add(count as usize).min(lists.items.len())
            };
            for (lights, probes) in view.lists.table.iter().zip(&view.probes.table) {
                let lights = view.lists.items.get(part(&view.lists, lights));
                let probes = view.probes.items.get(part(&view.probes, probes));
                let numbers = lights.into_iter().chain(probes).flatten();
                // The numbers first: at their end no place is taken.
                for (number, out) in numbers.zip(places.by_ref()) {
                    *out = number.to_le_bytes();
                }
            }
        } else {
            for (out, number) in places.zip(&view.lists.items) {
                *out = number.to_le_bytes();
            }
        }
        // Of the scene, whose resolution may change from frame to frame.
        let seen = cx.views().get(index.0 as usize);
        let (width, height) = seen.map_or((1, 1), ViewDesc::scene_size);
        let dims = view.grid.dims();
        let tiles = |n: u32, pixels: u32| n as f32 / pixels.max(1) as f32;
        let forward = view
            .key
            .map_or(Vec3::NEG_Z, |key| key.view.rotation().mul_vec3(Vec3::NEG_Z));
        let slicing = view.grid.slicing();
        Ok(Some(Clusters {
            forward: [
                forward.x,
                forward.y,
                forward.z,
                f32::from(u8::from(slicing.perspective)),
            ],
            tiles: [
                tiles(dims[0], width),
                tiles(dims[1], height),
                slicing.scale,
                slicing.bias,
            ],
            grid: [dims[0], dims[1], dims[2], lights],
            lists: [
                table.offset / 8,
                numbers.offset / 8,
                if lit { visible } else { 0 },
                cap,
            ],
        }))
    }
}

/// Bytes of an entry of the ring as shaders read it: two words.
const WORDS: usize = 8;

/// What `Scene` of `pragma::scene3d` says of the clusters. Zeros are a view without lights.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Clusters {
    pub forward: [f32; 4],
    pub tiles: [f32; 4],
    pub grid: [u32; 4],
    pub lists: [u32; 4],
}

/// Gives back what a light has on the device.
fn release(cx: &mut PrepareContext<'_>, entry: &mut Entry) {
    if let Some(slot) = entry.slot.take() {
        cx.objects().remove(slot);
    }
    if let Some(cell) = entry.cell.take() {
        cx.leave_cell(cell);
    }
}

/// Writes a light into its slot, taking one if it has none.
fn put(
    cx: &mut PrepareContext<'_>,
    id: LightId,
    entry: &mut Entry,
    shine: &Shine,
) -> Result<Placed, RenderError> {
    let centre = cx.enter_cell(&mut entry.cell, shine.frame, shine.position)?;
    let slot = match entry.slot {
        Some(slot) => slot,
        None => {
            let limits = *cx.device().limits();
            cx.objects().insert(&[], &limits)?
        }
    };
    entry.slot = Some(slot);
    let bytes = shine.bytes(centre, entry.shadow, entry.pattern);
    cx.objects().write(slot, AT, &bytes);
    if let Some(axes) = shine.pattern {
        let mut bytes = [0; 48];
        let mut w = ByteWriter::new(&mut bytes);
        for axis in axes {
            w.f32s(&[axis.x, axis.y, axis.z, 0.0]);
        }
        cx.objects().write(slot, 0, &bytes);
    }
    Ok(Placed {
        frame: shine.frame,
        cell: entry.cell.as_ref().map_or(0, Cell::index),
        id,
        slot,
        position: shine.position,
        layers: shine.layers,
        reach: shine.reach,
        color: shine.color,
        cone: shine.cone,
        fade: shine.fade,
        shadows: shine.shadows,
    })
}

/// What the lights of a view depend on.
#[derive(Debug, Clone, Copy)]
struct Key {
    view: ViewDesc,
    layers: RenderLayers,
    revision: u64,
    poses: u64,
    /// How often the places of the probes changed, in a view that shows some.
    probes: Option<u64>,
    /// Whether another feature wants to see the lights.
    shown: bool,
    settings: LightSettings,
}

impl Key {
    fn same(&self, other: &Self) -> bool {
        self.view.sees_like(&other.view)
            && (self.layers, self.revision, self.poses, self.settings)
                == (other.layers, other.revision, other.poses, other.settings)
            && self.probes == other.probes
            && (self.shown || !other.shown)
    }
}

/// The lights that a view may see.
#[derive(Debug, Default)]
struct LightView {
    key: Option<Key>,
    stale: bool,
    grid: Grid,
    items: Vec<Item>,
    /// The same lights for another feature, if one asked.
    seen: Vec<SeenLight>,
    /// The slot of each, and the place of its cell in `cells`.
    list: Vec<[u32; 2]>,
    cells: Vec<u32>,
    lists: Lists,
    /// The first [`LAMPS_HERE`] of them as the scene uniform has them, but for the exposure and the numbers of the
    /// shadow and the pattern, which change without this view.
    near: Vec<(LightId, [[f32; 4]; 3])>,
    /// The probes, for the lists of those, and by their places in the table.
    spheres: Vec<Item>,
    probes: Lists,
    /// Lights that no longer fit in the list.
    beyond: u32,
}

impl LightView {
    fn find(&mut self, cx: &PrepareContext<'_>, placed: &[Placed], probes: &[Shown]) {
        let Some(key) = self.key.filter(|_| self.stale) else {
            return;
        };
        self.stale = false;
        self.items.clear();
        self.seen.clear();
        self.near.clear();
        self.list.clear();
        self.cells.clear();
        self.beyond = 0;
        let volume = cx.view_volume(&key.view);
        let to_view = key.view.rotation().conjugate();
        for lights in placed.chunk_by(|a, b| a.frame == b.frame) {
            let Some(frame) = lights
                .first()
                .and_then(|light| cx.volume_in(&volume, light.frame))
            else {
                continue;
            };
            for light in lights {
                let (offset, radius) = light.cone.map_or((Vec3::ZERO, light.reach), |cone| {
                    cone.sphere(Vec3::ZERO, light.reach)
                });
                if !light.layers.intersects(key.layers)
                    || !frame.touches(light.position + offset.as_dvec3(), radius.into())
                {
                    continue;
                }
                if self.items.len() >= MAX_ITEMS {
                    self.beyond = self.beyond.saturating_add(1);
                    continue;
                }
                let cone = light.cone.map(|cone| Cone {
                    direction: to_view.mul_vec3(frame.direction(cone.direction)),
                    ..cone
                });
                let at = to_view.mul_vec3(frame.relative(light.position));
                self.items
                    .push(Item::new(at, light.reach, light.color.max_element(), cone));
                if self.near.len() < LAMPS_HERE {
                    let at = frame.relative(light.position);
                    let axis = light.cone.map_or(Vec3::ZERO, |cone| {
                        frame.direction(cone.direction) * -light.fade.0
                    });
                    let color = light.color;
                    let near = 1.0 / (light.reach * light.reach);
                    self.near.push((
                        light.id,
                        [
                            [at.x, at.y, at.z, near],
                            [color.x, color.y, color.z, 0.0],
                            [axis.x, axis.y, axis.z, light.fade.1],
                        ],
                    ));
                }
                if key.shown {
                    self.seen.push(SeenLight {
                        position: at,
                        reach: light.reach,
                        color: light.color,
                        axis: cone.map_or(Vec3::ZERO, |cone| cone.direction * -light.fade.0),
                        fade: light.fade.1,
                    });
                }
                if self.cells.last() != Some(&light.cell) {
                    self.cells.push(light.cell);
                }
                let row = u32::try_from(self.cells.len()).unwrap_or(u32::MAX);
                self.list.push([light.slot, row.saturating_sub(1)]);
            }
        }
        self.spheres.clear();
        if key.probes.is_some() {
            // All of them, so that a number is the place in the table; the clusters leave out what is not seen.
            self.spheres.extend(probes.iter().map(|probe| {
                let at = (probe.origin - key.view.origin()).as_vec3();
                Item::new(to_view.mul_vec3(at), probe.reach(), 1.0, None)
            }));
        }
        let reach = self
            .items
            .iter()
            .chain(&self.spheres)
            .fold(0.0f32, |far, item| far.max(item.radius - item.centre.z));
        let settings = &key.settings;
        self.grid.fit(
            key.view.projection(),
            settings.clusters,
            reach,
            settings.cluster_far,
        );
        self.lists
            .assign(&mut self.grid, &self.items, settings.max_lights_per_cluster);
        if self.spheres.is_empty() {
            self.probes.table.clear();
            self.probes.items.clear();
        } else {
            self.probes
                .assign(&mut self.grid, &self.spheres, MAX_PROBES as u32);
        }
    }
}
