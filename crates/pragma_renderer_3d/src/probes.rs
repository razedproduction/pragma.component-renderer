//! Local reflection probes (DECISIONS.md #199): what is around a place, caught at run time a little in each
//! frame, for the surfaces in a box around it.
//!
//! A probe draws the scene six times, a side of a cube in a frame. The sides become harmonics for rough
//! surfaces, and a cube map with a level for each roughness for those that mirror, in frames of their own. Only then
//! is it shown, and it fades in.

use std::num::NonZeroU64;

use pragma_math::{DVec3, Mat3, Quat, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindingResource, Buffer, BufferBinding, BufferUsages, TextureUsages, TextureView,
    TextureViewDimension,
};
use pragma_renderer_core::{
    ByteWriter, GraphBinding, IdTable, ObjectId, PrepareContext, RawId, RenderError,
    RenderGraphBuilder, RenderLayers, RenderSettings, SceneColor, SpatialFrameId, define_id,
};

use crate::inputs::{MAX_PROBES, PROBE_LIGHT_SIZE, PROBE_LIGHT_STRIDE, PROBE_TABLE_STRIDE};
use crate::rich::{FORMAT, Kit, STEP_BYTES, STEP_STRIDE, Step, TEXEL};
use crate::scene::CameraId;
use crate::surroundings::{ASK_AGAIN, CubeSteps, GATHERED, Gathering, Owned, cube_params, levels};

define_id!(
    /// A reflection probe spawned with
    /// [`Scene3dCommands::spawn_probe`](crate::Scene3dCommands::spawn_probe).
    ProbeId,
    "reflection probe"
);

/// Texels on an edge of a side in the last level of the maps, as of the surroundings.
const LAST: u32 = 4;
/// The most bytes of all maps of the probes.
const MOST_BYTES: u64 = 128 << 20;
/// Texels times samples that a frame blurs, at the most, if that is not less than eight rows of all sides.
const BLURRED: u32 = 128 * 64 * 64;
/// The frames that a capture waits in all for shadows, pipelines and meshes that are not there yet.
const PATIENCE: u32 = 120;
/// Where the sight of a probe begins, in metres.
const NEAR: f32 = 0.05;
/// A probe that is shown counts as so much nearer than others, so that two do not take turns.
const KEEPS: f64 = 0.8;

/// When a [`ReflectionProbe`] looks around itself again.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum ProbeRefresh {
    /// When it comes into use, when it is moved or changed, and when
    /// [`Scene3dCommands::capture_probe`](crate::Scene3dCommands::capture_probe) says so.
    #[default]
    Once,
    /// So many seconds after the last time as well, or as soon as it is its turn after that. With 0 always.
    Every(f32),
}

/// What is around a place, for the surfaces in a box around it: they mirror it, and get their ambient light
/// from it in place of that of the [`Surroundings`](crate::Surroundings). Make the box as large as the room.
///
/// It is caught while the program runs, a sixth in a frame and only one probe at a time: until it is ready the
/// box looks as without. Between boxes that overlap, and at their edges, the light goes over smoothly; where two
/// have the same place the smaller one comes first.
///
/// What it sees: opaque and transparent meshes of its [`layers`](Self::layers) up to its
/// [`distance`](Self::distance), in all lights with their shadows, the sky, the air and the fog. What it does not:
/// the disks of the sun and the moon, and stars, which are lights of their own; other probes, so light does not go
/// from one mirror to the next; and what is not loaded yet after some frames. Things that move are where they were
/// then. A light that changes is not followed, unless [`refresh`](Self::refresh) says so.
///
/// Views with [`PbrTier::Low`](crate::PbrTier::Low) do not show probes.
///
/// ```
/// use pragma_math::{DVec3, Vec3};
/// use pragma_renderer_3d::{ReflectionProbe, Scene3dCommands};
/// use pragma_renderer_core::{IdSpace, SceneCommands};
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// // A room of 8 by 3 by 6 metres without windows.
/// let probe = commands.spawn_probe(ReflectionProbe {
///     position: DVec3::new(0.0, 1.5, 0.0),
///     half_extents: Vec3::new(4.0, 1.5, 3.0),
///     outside: 0.0,
///     ..ReflectionProbe::default()
/// });
/// # let _ = probe;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReflectionProbe {
    /// The middle of its box, from where it looks, in [`frame`](Self::frame).
    pub position: DVec3,
    /// The spatial frame that it moves with; the world when `None`. What it has caught turns with it.
    pub frame: Option<SpatialFrameId>,
    /// The turn of its box in `frame`.
    pub rotation: Quat,
    /// Half of its box along each of its axes, in metres.
    pub half_extents: Vec3,
    /// How far from the sides of the box it begins to go over into what is around it, in metres. No surface
    /// that should mirror it whole may be nearer to them.
    pub blend: f32,
    /// Whether the box is where the reflections are, as the walls of a room: they then are at the right place
    /// for every surface in it. Otherwise they are infinitely far away.
    pub parallax: bool,
    /// How far it sees, in metres: 0.1 to 10,000.
    pub distance: f32,
    /// It sees the objects and the lights of these.
    pub layers: RenderLayers,
    /// How much of the ambient light and the reflections of the sky or of the
    /// [`Surroundings`](crate::Surroundings) is on the surfaces that it sees: 0 to 1. Use 0 for closed rooms,
    /// which they do not get into.
    pub outside: f32,
    /// When it looks again.
    pub refresh: ProbeRefresh,
}

impl Default for ReflectionProbe {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            frame: None,
            rotation: Quat::IDENTITY,
            half_extents: Vec3::splat(5.0),
            blend: 0.5,
            parallax: true,
            distance: 100.0,
            layers: RenderLayers::ALL,
            outside: 1.0,
            refresh: ProbeRefresh::Once,
        }
    }
}

impl ReflectionProbe {
    fn validate(&self) -> Result<(), RenderError> {
        let positive = |n: f32| n > 0.0 && n.is_finite();
        let half = self.half_extents;
        // A NaN is in no range.
        let reason = if !self.position.is_finite() || self.rotation.try_normalize().is_none() {
            "the position or the rotation is not finite"
        } else if !(positive(half.x) && positive(half.y) && positive(half.z)) {
            "half_extents is not finite and over 0"
        } else if !(0.0..f32::INFINITY).contains(&self.blend) {
            "blend is not finite, or less than 0"
        } else if !(0.1..=10_000.0).contains(&self.distance) {
            "distance is not in 0.1 to 10,000"
        } else if !(0.0..=1.0).contains(&self.outside) {
            "outside is not in 0 to 1"
        } else if let ProbeRefresh::Every(seconds) = self.refresh
            && !(0.0..f32::INFINITY).contains(&seconds)
        {
            "the seconds are not finite, or less than 0"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("reflection probe", reason))
    }

    /// Whether `other` sees something else.
    fn sees_other(&self, other: &Self) -> bool {
        (self.position, self.frame, self.rotation, self.layers)
            != (other.position, other.frame, other.rotation, other.layers)
            || (self.distance, self.outside) != (other.distance, other.outside)
    }
}

/// How [`ReflectionProbe`]s are made, in the renderer's settings. Without probes nothing of it is made.
///
/// ```
/// use pragma_renderer_3d::ProbeSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // For little memory.
/// settings.set(ProbeSettings { size: 64, count: 4, ..ProbeSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeSettings {
    /// Without, scenes are drawn as if there were no probes.
    pub enabled: bool,
    /// Texels on an edge of each of the six sides that a probe sees: a power of two from 32 to 512. Its maps take
    /// 64 bytes times the square: 1 MB for 128, 4 MB for 256.
    pub size: u32,
    /// The most probes that are shown at a time, 1 to 32: of more, those nearest to the first camera. All
    /// maps, one more than this, may take 128 MB together.
    pub count: u32,
    /// How many directions a texel of a rough reflection is made of, 8 to 256. The more, the more frames it
    /// takes until a probe is ready.
    pub samples: u32,
    /// How long a probe takes to come, to go and to become what it has caught anew, in seconds, 0 to 60.
    pub fade: f32,
}

impl Default for ProbeSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 128,
            count: 8,
            samples: 64,
            fade: 0.5,
        }
    }
}

impl ProbeSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get().copied().unwrap_or_default()
    }

    /// The bytes of the maps, with the cube that they are made of.
    fn bytes(&self) -> u64 {
        let texels = |size: u32, last: u32| {
            levels(size, last).fold(0u64, |all, (_, edge)| {
                all.saturating_add(u64::from(edge).saturating_mul(edge.into()))
            })
        };
        let layers = u64::from(self.count).saturating_add(1);
        let maps = texels(self.size, LAST).saturating_mul(layers);
        let caught = texels(self.size, 1);
        maps.saturating_add(caught).saturating_mul(6 * TEXEL)
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let reason = if !self.size.is_power_of_two() || !(32..=512).contains(&self.size) {
            "size is no power of two from 32 to 512"
        } else if !(1..=MAX_PROBES as u32).contains(&self.count) {
            "count is not in 1 to 32"
        } else if !(8..=256).contains(&self.samples) {
            "samples is not in 8 to 256"
        } else if !(0.0..=60.0).contains(&self.fade) {
            "fade is not in 0 to 60"
        } else if self.bytes() > MOST_BYTES {
            return Err(RenderError::limit_exceeded(
                "bytes of reflection probes",
                self.bytes(),
                MOST_BYTES,
            ));
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("probe settings", reason))
    }
}

#[derive(Debug)]
struct Entry {
    probe: ReflectionProbe,
    /// Goes up when it has to look again.
    revision: u64,
    refusal: Option<RenderError>,
}

/// A probe that has a map, or waits for one.
#[derive(Debug, Clone, Copy)]
struct Held {
    id: ProbeId,
    /// The layer that it shows, the one before it, and how much of the first is seen.
    layer: Option<u32>,
    before: Option<u32>,
    mix: f32,
    strength: f32,
    /// Another one is to have its place, or it is gone.
    leaves: bool,
    /// The revision that its layer shows, and the seconds since it was made.
    made: u64,
    age: f32,
}

impl Held {
    fn layers(&self) -> u64 {
        let bit = |layer: Option<u32>| layer.map_or(0, |layer| 1u64.wrapping_shl(layer));
        bit(self.layer) | bit(self.before)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Work {
    /// A side of the cube.
    Side(u8),
    Gather,
    /// A part of a level of the map, from a row on.
    Blur {
        level: u32,
        row: u32,
    },
}

/// The one capture on its way.
#[derive(Debug, Clone, Copy)]
struct Job {
    id: ProbeId,
    revision: u64,
    layer: u32,
    work: Work,
    /// Frames that it waited for something.
    waited: u32,
}

/// What the views of captures are to those who remember cameras: no camera has this id.
pub(crate) fn eye() -> CameraId {
    CameraId::from_raw(RawId::INVALID)
}

/// Where a probe looks from in this frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shot {
    pub origin: DVec3,
    pub rotation: Quat,
    pub distance: f32,
    pub layers: RenderLayers,
    pub outside: f32,
    /// Pixels on an edge.
    pub size: u32,
    pub near: f32,
}

/// A probe as the views have it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shown {
    id: ProbeId,
    pub origin: DVec3,
    /// From the world into its axes.
    turn: Quat,
    half: Vec3,
    blend: f32,
    parallax: bool,
    layers: [u32; 2],
    mix: f32,
    strength: f32,
}

impl Shown {
    /// The radius around the box.
    pub(crate) fn reach(&self) -> f32 {
        self.half.length()
    }

    fn volume(&self) -> f32 {
        self.half.x * self.half.y * self.half.z
    }

    /// Whether the clusters are the same.
    fn stands(&self, other: &Self) -> bool {
        (self.origin, self.half) == (other.origin, other.half)
    }
}

#[derive(Debug)]
struct Maps {
    settings: ProbeSettings,
    owned: Owned,
    /// All layers and levels.
    view: TextureView,
    light: Buffer,
    /// A block for the side and one for the blur, then one for each level of the cube.
    params: Buffer,
    /// The first level of the cube, to write.
    first: TextureView,
    shrink: Vec<(BindGroup, u32)>,
    /// For each layer.
    gather: Vec<BindGroup>,
    /// For each level.
    blur: Vec<(BindGroup, u32)>,
}

/// All probes of a scene.
#[derive(Debug, Default)]
pub(crate) struct Probes {
    entries: IdTable<ProbeId, Entry>,
    /// Whether there are some, or were.
    any: bool,
    maps: Option<Maps>,
    old: Vec<Owned>,
    refused: Option<(RenderError, u32)>,
    held: Vec<Held>,
    order: Vec<(f64, ProbeId)>,
    job: Option<Job>,
    /// The frames that were submitted before the one with its last step, and whether all was there for it.
    pending: Option<(u64, bool)>,
    shown: Vec<Shown>,
    /// Those of the last frame.
    last: Vec<Shown>,
    /// Counts the changes of where they are.
    revision: u64,
    shot: Option<Shot>,
}

impl Probes {
    /// What the device refused is asked for again at once.
    pub(crate) fn ask_again(&mut self) {
        self.refused = None;
    }

    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        self.maps = None;
        self.old.clear();
        self.refused = None;
        self.held.clear();
        self.job = None;
        self.pending = None;
        self.shown.clear();
        self.shot = None;
    }

    /// Adds or replaces a probe: `false` when it is one that was removed.
    pub(crate) fn set(&mut self, id: ProbeId, probe: ReflectionProbe) -> Result<bool, RenderError> {
        if !self.entries.admits(id) {
            return Ok(false);
        }
        let refusal = probe.validate().err();
        if let Some(entry) = self.entries.get_mut(id) {
            if entry.probe.sees_other(&probe) {
                entry.revision = entry.revision.wrapping_add(1);
            }
            (entry.probe, entry.refusal) = (probe, refusal);
            return Ok(true);
        }
        let entry = Entry {
            probe,
            revision: 1,
            refusal,
        };
        self.entries.insert(id, entry)?;
        Ok(true)
    }

    pub(crate) fn remove(&mut self, id: ProbeId) -> bool {
        self.entries.remove(id).is_some()
    }

    /// Whether there was one to look again.
    pub(crate) fn again(&mut self, id: ProbeId) -> bool {
        let entry = self.entries.get_mut(id);
        if let Some(entry) = entry {
            entry.revision = entry.revision.wrapping_add(1);
            return true;
        }
        false
    }

    /// The probes that the views show: the smallest first.
    pub(crate) fn shown(&self) -> (&[Shown], u64) {
        (&self.shown, self.revision)
    }

    pub(crate) const fn shot(&self) -> Option<&Shot> {
        self.shot.as_ref()
    }

    /// Whether the scene has none.
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether views need the shaders with probes: from the first one on, so that they are there with it, and after the
    /// last one, so that nothing waits for others.
    pub(crate) const fn is_wanted(&self) -> bool {
        self.any
    }

    fn drop_all(&mut self) {
        self.old.extend(self.maps.take().map(|maps| maps.owned));
        self.held.clear();
        self.job = None;
        self.pending = None;
        self.shown.clear();
        self.shot = None;
    }

    /// Goes on with what is on its way, and says which probes are shown and what is caught in this frame.
    /// `camera` is where the first one is; `refusal` says why the device cannot have probes.
    pub(crate) fn begin(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: impl FnOnce(&mut PrepareContext<'_>) -> Result<Option<(Kit, CubeSteps)>, RenderError>,
        refusal: Option<RenderError>,
        (camera, catches): (Option<DVec3>, bool),
    ) -> Result<(), RenderError> {
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        self.shot = None;
        let settings = ProbeSettings::of(cx.settings());
        if self.entries.is_empty() && self.held.is_empty() || !settings.enabled {
            if self.maps.is_some() {
                self.drop_all();
            }
            self.any &= settings.enabled;
            return Ok(());
        }
        if let Some(error) = refusal {
            let count = u32::try_from(self.entries.len()).unwrap_or(u32::MAX);
            cx.skipped("reflection probe", count, error);
            return Ok(());
        }
        self.any = true;
        self.advance(cx, &settings);
        self.report(cx);
        if !self.has_maps(cx, kit, &settings)? {
            self.held.clear();
            self.job = None;
            self.shown.clear();
            return Ok(());
        }
        self.choose(cx, camera, &settings)?;
        self.fade(cx, &settings);
        self.next_job(cx, &settings);
        self.show(cx)?;
        self.shot = match self.job {
            Some(Job {
                work: Work::Side(side),
                id,
                ..
            }) if catches => self.look(cx, id, side, &settings),
            _ => None,
        };
        Ok(())
    }

    /// Names those that cannot be.
    fn report(&self, cx: &mut PrepareContext<'_>) {
        let entries = self.entries.iter();
        let mut refused = entries.filter_map(|(_, entry)| entry.refusal.as_ref());
        if let Some(error) = refused.next() {
            let count = u32::try_from(refused.count()).unwrap_or(u32::MAX);
            cx.skipped("reflection probe", count.saturating_add(1), error.clone());
        }
    }

    /// Takes the next step after one that the device got.
    fn advance(&mut self, cx: &PrepareContext<'_>, settings: &ProbeSettings) {
        let Some((before, there)) = self.pending.take() else {
            return;
        };
        let Some(job) = &mut self.job else {
            return;
        };
        if cx.submitted_frames() == before {
            return;
        }
        if !there {
            job.waited = job.waited.saturating_add(1);
            return;
        }
        let next = match job.work {
            Work::Side(side) if side < 5 => Some(Work::Side(side.saturating_add(1))),
            Work::Side(_) => Some(Work::Gather),
            Work::Gather => Some(Work::Blur { level: 0, row: 0 }),
            Work::Blur { level, row } => {
                let edge = settings.size.checked_shr(level).unwrap_or(0);
                let row = row.saturating_add(rows(edge, level, settings.samples));
                if row < edge {
                    Some(Work::Blur { level, row })
                } else if edge > LAST {
                    let level = level.saturating_add(1);
                    Some(Work::Blur { level, row: 0 })
                } else {
                    None
                }
            }
        };
        if let Some(next) = next {
            job.work = next;
            return;
        }
        let job = *job;
        self.job = None;
        if let Some(held) = self.held.iter_mut().find(|held| held.id == job.id) {
            held.before = held.layer.replace(job.layer);
            held.mix = if held.before.is_some() { 0.0 } else { 1.0 };
            (held.made, held.age) = (job.revision, 0.0);
        }
    }

    /// Makes the maps if there are none of this size.
    fn has_maps(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: impl FnOnce(&mut PrepareContext<'_>) -> Result<Option<(Kit, CubeSteps)>, RenderError>,
        settings: &ProbeSettings,
    ) -> Result<bool, RenderError> {
        let same = |maps: &Maps| {
            let (a, b) = (&maps.settings, settings);
            (a.size, a.count) == (b.size, b.count)
        };
        if let Some(maps) = self.maps.as_mut().filter(|maps| same(maps)) {
            maps.settings = *settings;
            return Ok(true);
        }
        self.old.extend(self.maps.take().map(|maps| maps.owned));
        self.held.clear();
        self.job = None;
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("reflection probe", 1, error);
                return Ok(false);
            }
            self.refused = None;
        }
        let Some(kit) = kit(cx)? else {
            return Ok(false);
        };
        match Maps::new(cx, &kit, settings) {
            Ok(maps) => {
                self.maps = Some(maps);
                Ok(true)
            }
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                cx.skipped("reflection probe", 1, error.clone());
                self.refused = Some((error, ASK_AGAIN));
                Ok(false)
            }
        }
    }

    /// Finds the probes that have a map: the nearest ones.
    fn choose(
        &mut self,
        cx: &PrepareContext<'_>,
        camera: Option<DVec3>,
        settings: &ProbeSettings,
    ) -> Result<(), RenderError> {
        self.order.clear();
        self.order
            .try_reserve(self.entries.len())
            .map_err(|_| RenderError::out_of_memory(self.entries.len()))?;
        for (id, entry) in self.entries.iter().filter(|(_, e)| e.refusal.is_none()) {
            let probe = &entry.probe;
            let Some(pose) = cx.frame_pose(probe.frame) else {
                continue;
            };
            let far = camera.map_or(0.0, |camera| {
                let turn = pose.rotation * probe.rotation.normalize_or(Quat::IDENTITY).as_dquat();
                let at = camera - pose.transform_point3(probe.position);
                let at = turn.conjugate().mul_vec3(at).abs();
                (at - probe.half_extents.as_dvec3())
                    .max(DVec3::ZERO)
                    .length()
            });
            let held = self.held.iter().any(|held| held.id == id && !held.leaves);
            // One that is held comes before others that hold the camera as well.
            let far = if held { far * KEEPS - 1.0e-3 } else { far };
            self.order.push((far, id));
        }
        self.order
            .sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.order.truncate(settings.count as usize);
        for held in &mut self.held {
            held.leaves = !self.order.iter().any(|(_, id)| *id == held.id);
        }
        // What nobody sees any more goes, and makes room.
        self.held
            .retain(|held| !held.leaves || held.strength > 0.0 && held.layer.is_some());
        for &(_, id) in &self.order {
            if self.held.len() >= settings.count as usize {
                break;
            }
            if !self.held.iter().any(|held| held.id == id) {
                self.held.push(Held {
                    id,
                    layer: None,
                    before: None,
                    mix: 1.0,
                    strength: 0.0,
                    leaves: false,
                    made: 0,
                    age: 0.0,
                });
            }
        }
        Ok(())
    }

    fn fade(&mut self, cx: &PrepareContext<'_>, settings: &ProbeSettings) {
        let delta = cx.input().delta().max(0.0);
        let step = if settings.fade > 0.0 {
            delta / settings.fade
        } else {
            1.0
        };
        for held in self.held.iter_mut().filter(|held| held.layer.is_some()) {
            held.age += delta;
            let strength = if held.leaves {
                held.strength - step
            } else {
                held.strength + step
            };
            held.strength = strength.clamp(0.0, 1.0);
            held.mix = (held.mix + step).min(1.0);
            if held.mix >= 1.0 {
                held.before = None;
            }
        }
    }

    /// Finds the next probe to catch, if there is no other on its way that is still wanted.
    fn next_job(&mut self, cx: &mut PrepareContext<'_>, settings: &ProbeSettings) {
        let entries = &self.entries;
        if let Some(job) = &self.job {
            let held = self
                .held
                .iter()
                .any(|held| held.id == job.id && !held.leaves);
            let same = entries
                .get(job.id)
                .is_some_and(|e| e.revision == job.revision);
            if held && same {
                return;
            }
            self.job = None;
        }
        let used = self.held.iter().fold(0u64, |all, held| all | held.layers());
        let Some(layer) = (0..=settings.count).find(|layer| used >> layer & 1 == 0) else {
            return;
        };
        // Those without a map in the order of the nearest, then those with an old one, then those whose time
        // has come, the latest first.
        let due = |held: &&Held| {
            let entry = entries.get(held.id)?;
            let late = match entry.probe.refresh {
                _ if held.leaves || held.before.is_some() => return None,
                _ if held.layer.is_none() => f32::INFINITY,
                _ if held.made != entry.revision => f32::MAX,
                ProbeRefresh::Every(seconds) if held.age >= seconds => held.age - seconds,
                _ => return None,
            };
            Some((late, held.id, entry.revision))
        };
        let mut best = None::<(f32, ProbeId, u64)>;
        for (_, id) in &self.order {
            let held = self.held.iter().find(|held| held.id == *id);
            let next = held.as_ref().and_then(due);
            if let Some(next) = next
                && best.is_none_or(|best| next.0 > best.0)
            {
                best = Some(next);
            }
        }
        if let Some((_, id, revision)) = best {
            cx.capture(b"probe");
            self.job = Some(Job {
                id,
                revision,
                layer,
                work: Work::Side(0),
                waited: 0,
            });
        }
    }

    /// Where the views have the probes.
    fn show(&mut self, cx: &PrepareContext<'_>) -> Result<(), RenderError> {
        std::mem::swap(&mut self.shown, &mut self.last);
        self.shown.clear();
        self.shown
            .try_reserve(self.held.len())
            .map_err(|_| RenderError::out_of_memory(self.held.len()))?;
        for held in &self.held {
            // One that is gone fades where it was.
            let gone = || self.last.iter().find(|shown| shown.id == held.id).copied();
            let place = self.entries.get(held.id).and_then(|entry| {
                let probe = &entry.probe;
                let pose = cx.frame_pose(probe.frame)?;
                let own = probe.rotation.normalize_or(Quat::IDENTITY).as_dquat();
                Some(Shown {
                    id: held.id,
                    origin: pose.transform_point3(probe.position),
                    turn: (pose.rotation * own).conjugate().as_quat(),
                    half: probe.half_extents,
                    blend: probe.blend.min(probe.half_extents.min_element()),
                    parallax: probe.parallax,
                    layers: [0; 2],
                    mix: 1.0,
                    strength: 0.0,
                })
            });
            let place = place.filter(|_| self.is_fine(held.id)).or_else(gone);
            if let (Some(layer), Some(place)) = (held.layer, place)
                && held.strength > 0.0
            {
                self.shown.push(Shown {
                    layers: [layer, held.before.unwrap_or(layer)],
                    mix: held.mix,
                    // Slow at both ends.
                    strength: held.strength * held.strength * (3.0 - 2.0 * held.strength),
                    ..place
                });
            }
        }
        self.shown.sort_unstable_by(|a, b| {
            a.volume()
                .total_cmp(&b.volume())
                .then_with(|| a.id.cmp(&b.id))
        });
        let pairs = self.shown.iter().zip(&self.last);
        let same = self.shown.len() == self.last.len();
        if !same || pairs.into_iter().any(|(a, b)| !a.stands(b)) {
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(())
    }

    fn is_fine(&self, id: ProbeId) -> bool {
        self.entries.get(id).is_some_and(|e| e.refusal.is_none())
    }

    fn look(
        &self,
        cx: &PrepareContext<'_>,
        id: ProbeId,
        side: u8,
        settings: &ProbeSettings,
    ) -> Option<Shot> {
        let probe = self.entries.get(id)?.probe;
        let pose = cx.frame_pose(probe.frame)?;
        // Seen from outside, as the shader puts it into the cube: `face_direction` of `environment_maps.slang`.
        let (ahead, up) = match side {
            0 => (Vec3::X, Vec3::Y),
            1 => (Vec3::NEG_X, Vec3::Y),
            2 => (Vec3::Y, Vec3::NEG_Z),
            3 => (Vec3::NEG_Y, Vec3::Z),
            4 => (Vec3::Z, Vec3::Y),
            _ => (Vec3::NEG_Z, Vec3::Y),
        };
        let turn = Quat::from_mat3(Mat3::from_cols(ahead.cross(up), up, -ahead));
        let own = probe.rotation.normalize_or(Quat::IDENTITY) * turn;
        Some(Shot {
            origin: pose.transform_point3(probe.position),
            rotation: (pose.rotation * own.as_dquat()).as_quat(),
            distance: probe.distance,
            layers: probe.layers,
            outside: probe.outside,
            size: settings.size,
            near: NEAR.min(probe.half_extents.min_element() * 0.5),
        })
    }

    /// The maps and the harmonics, while there are some.
    pub(crate) fn maps(&self) -> Option<(TextureView, Buffer)> {
        self.maps.as_ref().map(|maps| (maps.view, maps.light))
    }

    /// Adds the work of this frame. `there`: what the view of the capture shows is complete, if it was drawn.
    pub(crate) fn work(
        &mut self,
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        cube: &CubeSteps,
        there: bool,
        out: &mut Gathering,
    ) -> Result<(), RenderError> {
        let (Some(job), Some(maps)) = (self.job, &self.maps) else {
            return Ok(());
        };
        let settings = maps.settings;
        let last = u32::try_from(maps.blur.len()).unwrap_or(1);
        let last = last.saturating_sub(1);
        let mut there = there || job.waited >= PATIENCE;
        match job.work {
            Work::Side(side) => {
                if self.shot.is_none() {
                    return Ok(());
                }
                let step = Step {
                    level: [0, 0, settings.size, 0],
                    into: [side.into(), 0],
                    cube: settings.size,
                };
                cx.device().write_buffer(maps.params, 0, &step.bytes())?;
            }
            Work::Gather => {
                there = true;
                let edge = settings.size;
                for level in 0..=u32::try_from(maps.shrink.len()).unwrap_or(0) {
                    let place = u64::from(level).saturating_add(2);
                    let bytes = cube_params([level, 0, edge, 6]);
                    let place = place.saturating_mul(STEP_STRIDE);
                    cx.device().write_buffer(maps.params, place, &bytes)?;
                }
                for (group, edge) in &maps.shrink {
                    let across = edge.div_ceil(8);
                    out.steps.push((cube.shrink.1, *group, [across, across, 6]));
                }
                if let Some(group) = maps.gather.get(job.layer as usize) {
                    out.steps.push((cube.gather.1, *group, [1, 1, 1]));
                }
            }
            Work::Blur { level, row } => {
                there = true;
                let Some(&(group, edge)) = maps.blur.get(level as usize) else {
                    return Ok(());
                };
                let step = Step {
                    level: [level, last, settings.size, settings.samples],
                    into: [job.layer.saturating_mul(6), row],
                    cube: settings.size,
                };
                cx.device()
                    .write_buffer(maps.params, STEP_STRIDE, &step.bytes())?;
                let rows = rows(edge, level, settings.samples);
                let size = [edge.div_ceil(8), rows.div_ceil(8), 6];
                out.steps.push((kit.blur.1, group, size));
            }
        }
        self.pending = Some((cx.submitted_frames(), there));
        Ok(())
    }

    /// Adds the pass that takes the picture of a capture into its side of the cube.
    pub(crate) fn build(
        &self,
        kit: Kit,
        graph: &mut RenderGraphBuilder,
    ) -> Result<(), RenderError> {
        let (Some(shot), Some(maps)) = (&self.shot, &self.maps) else {
            return Ok(());
        };
        let color = graph.slot::<SceneColor>()?;
        let ((layout, pipeline), across) = (kit.side, shot.size.div_ceil(8));
        let mut pass = graph.compute_pass("probe side");
        pass.side_effects();
        let params = BufferBinding {
            buffer: maps.params,
            offset: 0,
            size: NonZeroU64::new(STEP_BYTES),
        };
        let group = pass.bind_group(
            layout,
            &[
                (0, GraphBinding::ExternalBuffer(params)),
                (1, GraphBinding::Texture(color)),
                (5, GraphBinding::ExternalTexture(maps.first)),
            ],
        );
        pass.record(move |cx, pass| {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, cx.bind_group(group)?, &[]);
            pass.dispatch_workgroups(across, across, 1);
            Ok(())
        });
        Ok(())
    }

    /// Writes the table of a view, `ProbeTable` of `pragma::probes`: of a capture without probes, or
    /// relative to the `origin` of a camera; `pattern` is the size of those of lights.
    pub(crate) fn write_table(
        &self,
        bytes: &mut Vec<u8>,
        origin: DVec3,
        (real, eye): (bool, bool),
        pattern: u32,
    ) {
        let from = bytes.len();
        bytes.resize(from.saturating_add(PROBE_TABLE_STRIDE as usize), 0);
        let Some(bytes) = bytes.get_mut(from..) else {
            return;
        };
        let outside = self.shot.as_ref().filter(|_| eye);
        let outside = outside.map_or(1.0, |shot| shot.outside);
        let last = self.maps.as_ref().map_or(1, |maps| maps.blur.len());
        let last = last.saturating_sub(1) as f32;
        let mut w = ByteWriter::new(bytes);
        w.f32s(&[f32::from(u8::from(real)), outside, last, pattern as f32]);
        let shown = self.shown.iter().take(if eye { 0 } else { MAX_PROBES });
        for probe in shown {
            let at = (probe.origin - origin).as_vec3();
            let (half, turn) = (probe.half, probe.turn);
            w.f32s(&[at.x, at.y, at.z, probe.strength]);
            w.f32s(&[half.x, half.y, half.z, probe.blend]);
            w.f32s(&[turn.x, turn.y, turn.z, turn.w]);
            let [layer, before] = probe.layers;
            let parallax = f32::from(u8::from(probe.parallax));
            w.f32s(&[layer as f32, before as f32, probe.mix, parallax]);
        }
    }
}

/// The rows of a level that a frame makes, of all six sides: whole workgroups.
fn rows(edge: u32, level: u32, samples: u32) -> u32 {
    let samples = if level == 0 { 1 } else { samples };
    let each = edge.saturating_mul(samples).saturating_mul(6).max(1);
    let rows = BLURRED.checked_div(each).unwrap_or(1) & !7;
    rows.clamp(8, edge.max(8)).min(edge)
}

impl Maps {
    fn new(
        cx: &mut PrepareContext<'_>,
        kit: &(Kit, CubeSteps),
        settings: &ProbeSettings,
    ) -> Result<Self, RenderError> {
        settings.validate()?;
        let limits = *cx.device().limits();
        let layers = settings.count.saturating_add(1);
        for (what, needed, most) in [
            (
                "texture layers",
                layers.saturating_mul(6),
                limits.max_texture_array_layers,
            ),
            (
                "texture size",
                settings.size,
                limits.max_texture_dimension_2d,
            ),
        ] {
            if needed > most {
                return Err(RenderError::limit_exceeded(
                    what,
                    needed.into(),
                    most.into(),
                ));
            }
        }
        let mut owned = Owned::default();
        match Self::fill(cx, kit, settings, &mut owned) {
            Ok(maps) => Ok(Self { owned, ..maps }),
            Err(error) => {
                let _ = owned.destroy(cx.device());
                Err(error)
            }
        }
    }

    fn fill(
        cx: &mut PrepareContext<'_>,
        (kit, steps): &(Kit, CubeSteps),
        settings: &ProbeSettings,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        use TextureViewDimension as D;
        let device = cx.device();
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
        let count = |size, last| u32::try_from(levels(size, last).count()).unwrap_or(1);
        let size = settings.size;
        let layers = settings.count.saturating_add(1);
        let cubes = layers.saturating_mul(6);
        let shape = ((size, size), cubes, count(size, LAST));
        let map = owned.texture(device, "3d reflection probes", shape, FORMAT, usage)?;
        let shape = ((size, size), 6, count(size, 1));
        let around = owned.texture(device, "3d around a probe", shape, FORMAT, usage)?;
        let light = owned.buffer(
            device,
            "3d light of probes",
            PROBE_LIGHT_SIZE,
            BufferUsages::STORAGE | BufferUsages::UNIFORM,
        )?;
        let blocks = u64::from(count(size, 1)).saturating_add(2);
        let params = owned.buffer(
            device,
            "3d probe maps",
            blocks.saturating_mul(STEP_STRIDE),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let part = |buffer, block: u32, size: u64| {
            BindingResource::Buffer(BufferBinding {
                buffer,
                offset: u64::from(block).saturating_mul(STEP_STRIDE),
                size: NonZeroU64::new(size),
            })
        };
        // As large as `cube_params` are.
        let level_params = |level: u32| part(params, level.saturating_add(2), 96);
        let first = owned.view(device, around, D::D2Array, Some(0))?;
        let (mut above, mut gathered) = (first, (first, 0));
        let mut shrink = Vec::new();
        for (level, edge) in levels(size, 1).skip(1) {
            let view = owned.view(device, around, D::D2Array, Some(level))?;
            let entries = [
                (0, level_params(level)),
                (3, BindingResource::TextureView(above)),
                (5, BindingResource::TextureView(view)),
            ];
            shrink.push((owned.group(device, steps.shrink.0, &entries)?, edge));
            above = view;
            if edge == GATHERED {
                gathered = (view, level);
            }
        }
        let mut gather = Vec::new();
        for layer in 0..layers {
            // The strides of both are the same.
            let entries = [
                (0, level_params(gathered.1)),
                (3, BindingResource::TextureView(gathered.0)),
                (6, part(light, layer, PROBE_LIGHT_STRIDE)),
            ];
            gather.push(owned.group(device, steps.gather.0, &entries)?);
        }
        let cube = owned.view(device, around, D::Cube, None)?;
        let mut blur = Vec::new();
        for (level, edge) in levels(size, LAST) {
            let view = owned.view(device, map, D::D2Array, Some(level))?;
            let entries = [
                (0, part(params, 1, STEP_BYTES)),
                (2, BindingResource::Sampler(kit.sampler)),
                (4, BindingResource::TextureView(cube)),
                (5, BindingResource::TextureView(view)),
            ];
            blur.push((owned.group(device, kit.blur.0, &entries)?, edge));
        }
        Ok(Self {
            settings: *settings,
            owned: Owned::default(),
            view: owned.view(device, map, D::CubeArray, None)?,
            light,
            params,
            first,
            shrink,
            gather,
            blur,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_blurs_whole_workgroups_and_no_more_than_its_share() {
        for size in [32u32, 64, 128, 256, 512] {
            for samples in [8, 64, 256] {
                for (level, edge) in levels(size, LAST) {
                    let rows = rows(edge, level, samples);
                    assert!(rows >= 8.min(edge) && rows <= edge);
                    assert!(rows.is_multiple_of(8) || rows == edge);
                    let work = 6 * rows * edge * if level == 0 { 1 } else { samples };
                    assert!(work <= BLURRED.max(48 * edge * samples), "{size} {level}");
                }
            }
        }
    }

    #[test]
    fn settings_are_checked_with_their_memory() {
        let fine = ProbeSettings::default();
        assert!(fine.validate().is_ok());
        assert!(fine.bytes() < 11 << 20, "{}", fine.bytes());
        let of = |change: fn(&mut ProbeSettings)| {
            let mut settings = ProbeSettings::default();
            change(&mut settings);
            settings.validate()
        };
        assert!(of(|s| (s.size, s.count) = (512, 6)).is_ok());
        let error = of(|s| (s.size, s.count) = (512, 32)).unwrap_err();
        assert!(
            matches!(error, RenderError::LimitExceeded { .. }),
            "{error}"
        );
        for change in [
            (|s| s.size = 100) as fn(&mut ProbeSettings),
            |s| s.size = 1024,
            |s| s.count = 0,
            |s| s.count = 33,
            |s| s.samples = 4,
            |s| s.fade = f32::NAN,
        ] {
            assert!(matches!(of(change), Err(RenderError::Invalid { .. })));
        }
    }

    #[test]
    fn probes_with_numbers_that_say_nothing_are_refused() {
        let wrong: [fn(&mut ReflectionProbe); 9] = [
            |p| p.position.x = f64::NAN,
            |p| p.rotation = Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
            |p| p.half_extents.y = 0.0,
            |p| p.half_extents.z = f32::INFINITY,
            |p| p.blend = -1.0,
            |p| p.distance = 0.0,
            |p| p.distance = f32::INFINITY,
            |p| p.outside = 1.5,
            |p| p.refresh = ProbeRefresh::Every(f32::NAN),
        ];
        for change in wrong {
            let mut probe = ReflectionProbe::default();
            assert!(probe.validate().is_ok());
            change(&mut probe);
            assert!(probe.validate().is_err(), "{probe:?}");
        }
    }
}
