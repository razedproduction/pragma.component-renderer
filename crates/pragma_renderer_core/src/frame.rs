//! A frame's inputs and its report (DECISIONS.md #15, #42).

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::SurfaceId;

/// Everything about time a frame depends on — passed in, never read from a clock inside the
/// renderer, so a frame is a function of its inputs and can be recorded and replayed
/// (DECISIONS.md #42).
///
/// ```
/// use pragma_renderer_core::FrameInput;
///
/// // The tenth frame of a fixed 60 Hz clock.
/// let input = FrameInput::fixed(10, 1.0 / 60.0);
/// assert_eq!(input.frame(), 10);
/// assert!((input.time() - 10.0 / 60.0).abs() < 1e-6);
/// let next = input.next(1.0 / 60.0);
/// assert_eq!(next.frame(), 11);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FrameInput {
    frame: u64,
    time: f64,
    delta: f32,
    ready_assets: u64,
    decisions: Option<u64>,
    scale: Option<crate::ResolutionScale>,
}

impl FrameInput {
    /// Applies a readiness snapshot from [`crate::Renderer::ready_assets`] to this
    /// frame only. The default zero leaves all producers pending.
    #[must_use]
    pub const fn with_ready_assets(mut self, mask: u64) -> Self {
        self.ready_assets = mask;
        self
    }

    /// Producer completion bits for this frame.
    #[must_use]
    pub const fn ready_assets(&self) -> u64 {
        self.ready_assets
    }

    /// Frame `frame` at `time` seconds, `delta` seconds after the previous one.
    #[must_use]
    pub const fn new(frame: u64, time: f64, delta: f32) -> Self {
        Self {
            frame,
            time,
            delta,
            ready_assets: 0,
            decisions: None,
            scale: None,
        }
    }

    /// Frame `frame` of a fixed clock of `delta` seconds per frame.
    #[must_use]
    pub fn fixed(frame: u64, delta: f32) -> Self {
        Self::new(frame, frame as f64 * f64::from(delta), delta)
    }

    /// The following frame, `delta` seconds later.
    #[must_use]
    pub fn next(self, delta: f32) -> Self {
        Self::new(
            self.frame.wrapping_add(1),
            self.time + f64::from(delta),
            delta,
        )
    }

    /// The frame's index (seeds and temporal sequences follow it).
    #[must_use]
    pub const fn frame(&self) -> u64 {
        self.frame
    }

    /// Seconds since the start.
    #[must_use]
    pub const fn time(&self) -> f64 {
        self.time
    }

    /// Seconds since the previous frame.
    #[must_use]
    pub const fn delta(&self) -> f32 {
        self.delta
    }
}

/// How a frame ended for the game. Not an error either way (DECISIONS.md #15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FrameOutcome {
    /// At least one surface was presented.
    Presented,
    /// Nothing was presented; the next frame tries again.
    Skipped(SkipReason),
}

/// Why a frame (or a surface of it) was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SkipReason {
    /// The renderer has no surface to present to.
    NoSurface,
    /// The window changed; the surface was configured again.
    Resized,
    /// The swapchain was lost; it is configured again.
    SurfaceLost,
    /// The window is occluded.
    Occluded,
    /// Acquiring the next image timed out.
    Timeout,
    /// The surface or its window has no area (a minimized window).
    Minimized,
    /// An optional feature failed while recording; it is quarantined from the next frame.
    FeatureFailed,
    /// The device had too little memory for the frame; see [`FrameReport::makes_room`].
    MakesRoom,
    /// The device lost the [uploads](RenderWarning::UploadsLost) of a feature: it starts again in the next frame.
    UploadsLost,
    /// The window no longer exists. The surface is left alone until
    /// [`Renderer::replace_surface`](crate::Renderer::replace_surface) gives it one of a living
    /// window, or [`Renderer::remove_surface`](crate::Renderer::remove_surface).
    WindowGone,
}

/// The outcome of one surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SurfaceOutcome {
    /// The surface.
    pub surface: SurfaceId,
    /// Presented or skipped.
    pub outcome: FrameOutcome,
}

/// Counters of a frame: what it cost, without a profiler (DECISIONS.md #52).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct FrameCounters {
    /// Pipelines that were completed.
    pub pipeline_compiles: u32,
    /// Those of them that the thread of the frame made itself, or waited for: what nobody
    /// [prewarmed](crate::Renderer::prewarm). Such a frame takes longer.
    pub pipeline_stalls: u32,
    /// Pipeline lookups that used the supplied fallback.
    pub pipeline_fallbacks: u32,
    /// Pipeline lookups that skipped unavailable work.
    pub pipeline_skips: u32,
    /// Whether this frame reused a compiled graph and recording schedule.
    pub graph_cache_hit: bool,
    /// Views rendered.
    pub views: u32,
    /// Graph passes recorded.
    pub passes: u32,
    /// Graph passes culled because nothing consumed their outputs.
    pub culled_passes: u32,
    /// Draw calls, those of one object once: a depth prepass and debug views repeat them.
    pub draws: u32,
    /// Instances drawn.
    pub instances: u32,
    /// Triangles drawn.
    pub triangles: u64,
    /// Debug line segments drawn.
    pub debug_lines: u32,
    /// UI batches drawn (the UI path, DECISIONS.md #35).
    pub ui_batches: u32,
    /// UI batches not drawn: an empty scissor rectangle on the surface, or no indices.
    pub ui_culled_batches: u32,
    /// Sprites drawn, in all views (DECISIONS.md #151).
    pub sprites: u32,
    /// Sprites not drawn in a view that sees their layer: outside of it, or behind an opaque one that
    /// fills it.
    pub culled_sprites: u32,
    /// Bind groups set by passes that count them
    /// ([`PassContext::count_state`](crate::PassContext::count_state)): the built-in ones do.
    pub bind_groups: u32,
    /// Vertex and index buffers set by the same passes.
    pub buffers: u32,
    /// Bytes uploaded to the GPU (assets and per-frame data).
    pub upload_bytes: u64,
    /// Bytes of the per-frame ring used.
    pub ring_bytes: u64,
    /// What visibility did for the persistent 3D objects of all views (DECISIONS.md #81).
    pub culling: crate::CullCounts,
    /// The levels of detail of the objects that all views draw (DECISIONS.md #93).
    pub lods: crate::LodCounts,
    /// The triangles that `triangles` would have more if all objects had their finest level.
    pub lod_triangles_saved: u64,
    /// The point and spot lights of all views (DECISIONS.md #87).
    pub lights: crate::LightCounts,
    /// The shadows of the frame.
    pub shadows: crate::ShadowCounts,
    /// The work that is done once, and how much of it is still to come (DECISIONS.md #254).
    pub work: crate::WorkCounts,
    /// The pictures of meshes that are far away.
    pub impostors: crate::ImpostorCounts,
    /// The vertices that morph targets moved: of the instances that something draws and that have other weights than
    /// before (DECISIONS.md #204).
    pub morphed_vertices: u64,
}

/// A degradation of a frame, reported instead of failing it (DECISIONS.md #15).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RenderWarning {
    /// Compilation failed. Previously installed variants remain usable.
    PipelineFailed {
        /// Shader or device diagnostic.
        error: crate::RenderError,
    },
    /// Optional settings exceeded adapter limits.
    BudgetReduced {
        /// Original preferences.
        requested: crate::BindingBudget,
        /// Available configuration.
        enabled: crate::BindingBudget,
    },
    /// What waited in the upload belt of the device is lost, as it could not be submitted: mostly there was no memory
    /// for it. The renderer uploads its own part again, assets in the same frame. A feature that had uploaded
    /// something starts again in the next one, and this one is [skipped](SkipReason::UploadsLost). Who uploads through
    /// [`Renderer::device_mut`](crate::Renderer::device_mut) between the frames has to do that again as well.
    UploadsLost {
        /// How many bytes, of everybody.
        bytes: u64,
    },
    /// The device has limits below WebGPU's defaults (reported by the first frame of the device).
    /// The renderer works; content made for the defaults may not fit: an asset over a limit is
    /// an [`AssetFailed`](Self::AssetFailed), a feature that needs more is quarantined.
    LimitsReduced {
        /// The limits.
        limits: Vec<crate::ReducedLimit>,
    },
    /// A command named an id that is not live (removed, never added, or exhausted).
    StaleId {
        /// The id's kind.
        kind: &'static str,
        /// How many commands this frame.
        count: u32,
    },
    /// An asset upload failed. The previous revision or a fallback remains visible.
    AssetFailed {
        /// The asset's kind.
        kind: &'static str,
        /// Why.
        error: crate::RenderError,
    },
    /// An optional feature failed and was quarantined; [`Renderer::retry_feature`] re-enables
    /// it.
    ///
    /// [`Renderer::retry_feature`]: crate::Renderer::retry_feature
    FeatureQuarantined {
        /// The feature.
        feature: &'static str,
        /// Why.
        error: crate::RenderError,
    },
    /// The per-frame ring grew to fit a frame (DECISIONS.md #17 / architecture §9).
    RingGrew {
        /// Its new size in bytes.
        bytes: u64,
    },
    /// A surface's error that skipped it this frame.
    Surface {
        /// The surface.
        surface: SurfaceId,
        /// What happened.
        reason: SkipReason,
    },
    /// Commands that had no effect: the program had no memory to keep them (when they were recorded or applied), or no feature of the renderer reads
    /// commands of their type.
    CommandsDropped {
        /// How many.
        count: usize,
    },
    /// Objects are not drawn, or a view, because each breaks a rule or a limit. The rest of the
    /// frame is complete.
    ContentSkipped {
        /// What they are.
        kind: &'static str,
        /// How many.
        count: u32,
        /// Why; of several reasons, the first one.
        error: crate::RenderError,
    },
    /// The device has no such [anti-aliasing](crate::AntiAliasing): views that ask for it have a lower
    /// mode. Said once for each mode and device.
    AntiAliasingReduced {
        /// What was asked for.
        requested: crate::AntiAliasing,
        /// What the views have.
        enabled: crate::AntiAliasing,
    },
    /// A setting that is on does nothing for a camera: it is drawn as without it. Said once for each camera and reason,
    /// and again after it was otherwise (DECISIONS.md #242).
    SettingIgnored {
        /// The type and its field, as in `ShadowSettings::soft_sun`.
        setting: &'static str,
        /// The camera, as [`ObjectId::raw`](crate::ObjectId::raw) of its id says it.
        camera: crate::RawId,
        /// What is missing.
        needs: SettingNeeds,
    },
    /// Settings that nothing reads: no feature of the renderer knows their type, as those for bloom without the feature
    /// that draws it. Said once, in the first frame that has them
    /// while no feature is quarantined.
    SettingsUnread {
        /// The names of their types, with their modules.
        settings: Vec<&'static str>,
    },
    /// Pipelines that were begun do not get on: none of them came in the last ten seconds and 300 frames, by the time of
    /// [`FrameInput`]. The threads of the executor are at work on something else, or one hangs. The frames go on
    /// without them, and settings that wait for them keep waiting. Said once, and again after something came.
    PipelinesStalled {
        /// All of them, as [`Renderer::pending_pipelines`](crate::Renderer::pending_pipelines) has them.
        waiting: Vec<crate::PendingPipeline>,
    },
    /// The [recording](crate::Renderer::start_recording) is full, or the program has no memory for it: it ended before
    /// this frame. [`Renderer::finish_recording`](crate::Renderer::finish_recording) still gives what it has.
    RecordingEnded {
        /// The frames in it.
        frames: usize,
        /// Why.
        error: crate::RenderError,
    },
    /// A feature's own degradation.
    Feature {
        /// The feature.
        feature: &'static str,
        /// What happened.
        message: String,
    },
}

/// What a setting needs that a camera or the device has not, in [`RenderWarning::SettingIgnored`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SettingNeeds {
    /// [`AntiAliasing::Temporal`](crate::AntiAliasing::Temporal), which the camera did not ask for or the device has not.
    Temporal,
    /// A higher tier of shading than the camera has.
    HigherTier,
    /// More bindings for a shader than the device has.
    Bindings,
    /// A value within its limits: the nearest one is used.
    Range,
    /// An [identity](crate::ViewDesc::with_identity) of the view.
    Identity,
}

/// The most warnings one report keeps; the rest are counted in
/// [`FrameReport::dropped_warnings`].
pub const MAX_WARNINGS: usize = 64;

/// What a frame did: its outcome, counters, warnings and capture hash.
///
/// ```
/// use pragma_renderer_core::{FrameInput, FrameOutcome, Renderer, RendererDescriptor, SkipReason};
/// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
/// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
/// let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
/// // No surface yet: skipped, not an error.
/// assert_eq!(report.outcome, FrameOutcome::Skipped(SkipReason::NoSurface));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FrameReport {
    /// Hash of the asset batch extracted in this frame, for replay resolvers.
    pub asset_hash: u64,
    /// Assets with [`crate::Retention::Reload`] still awaiting replacement.
    pub reload: Vec<crate::ReloadAsset>,
    /// The frame's index, from its [`FrameInput`].
    pub frame: u64,
    /// Presented, or skipped and why.
    pub outcome: FrameOutcome,
    /// The outcome of every surface.
    pub surfaces: Vec<SurfaceOutcome>,
    /// What the frame cost.
    pub counters: FrameCounters,
    /// Degradations, at most [`MAX_WARNINGS`].
    pub warnings: Vec<RenderWarning>,
    /// Warnings beyond [`MAX_WARNINGS`].
    pub dropped_warnings: u32,
    /// Features quarantined at the end of this frame.
    pub quarantined: Vec<&'static str>,
    /// A hash of the frame's CPU-side content — applied commands, the graph, the per-frame
    /// data, the draw streams — equal on one and on N workers and between runs with the same
    /// inputs (architecture §15, DECISIONS.md #42).
    pub capture_hash: u64,
    /// Picks answered this frame ([`Renderer::pick`](crate::Renderer::pick)): results of
    /// earlier frames' requests whose readback completed, in request order per frame.
    pub picks: Vec<crate::PickResult>,
    /// What became of the last [`Renderer::apply_settings`](crate::Renderer::apply_settings).
    pub settings: SettingsState,
    /// The device had too little memory for the first time since other settings came or a surface changed its size.
    /// Perhaps what was there before had it: the next frame waits for the GPU, gives back all that can be made again and
    /// tries once more. Only what is refused then [counts](Self::is_out_of_memory).
    pub makes_room: bool,
    /// A feature is quarantined because the device had too little memory for it, in this frame or an earlier one.
    pub(crate) lacks_feature: bool,
}

/// Whether a frame has the settings that the program wants (DECISIONS.md #34, #207).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub enum SettingsState {
    /// It has them.
    #[default]
    Current,
    /// It still has those from before: what the new ones need is on its way.
    Waiting,
    /// It is the first frame with those that the frames before waited for.
    Changed,
}

impl FrameReport {
    /// Whether something is not drawn because the device or the program has no memory for it: then a lower
    /// [`QualityLevel`](crate::QualityLevel) helps. What only takes longer without its cache does not count, nor does a
    /// frame that [makes room](Self::makes_room).
    #[must_use]
    pub fn is_out_of_memory(&self) -> bool {
        let skipped = |warning: &RenderWarning| match warning {
            RenderWarning::ContentSkipped { kind, error, .. } => {
                !kind.ends_with("cache") && error.is_out_of_memory()
            }
            _ => false,
        };
        !self.makes_room && (self.lacks_feature || self.warnings.iter().any(skipped))
    }

    /// Whether the device had too little memory for anything, a cache too.
    pub(crate) fn was_refused(&self) -> bool {
        let skipped = |warning: &RenderWarning| match warning {
            RenderWarning::ContentSkipped { error, .. } => error.is_out_of_memory(),
            _ => false,
        };
        self.lacks_feature || self.warnings.iter().any(skipped)
    }

    pub(crate) fn new(frame: u64) -> Self {
        Self {
            frame,
            reload: Vec::new(),
            outcome: FrameOutcome::Skipped(SkipReason::NoSurface),
            surfaces: Vec::new(),
            counters: FrameCounters::default(),
            warnings: Vec::new(),
            dropped_warnings: 0,
            quarantined: Vec::new(),
            asset_hash: 0,
            capture_hash: 0,
            picks: Vec::new(),
            settings: SettingsState::Current,
            makes_room: false,
            lacks_feature: false,
        }
    }

    pub(crate) fn reset(&mut self, frame: u64) {
        self.frame = frame;
        self.outcome = FrameOutcome::Skipped(SkipReason::NoSurface);
        self.counters = FrameCounters::default();
        self.dropped_warnings = 0;
        self.asset_hash = 0;
        self.capture_hash = 0;
        self.surfaces.clear();
        self.warnings.clear();
        self.quarantined.clear();
        self.reload.clear();
        self.picks.clear();
        self.settings = SettingsState::Current;
        self.makes_room = false;
        self.lacks_feature = false;
    }

    pub(crate) fn warn(&mut self, warning: RenderWarning) {
        if self.warnings.len() < MAX_WARNINGS && self.warnings.try_reserve(1).is_ok() {
            self.warnings.push(warning);
        } else {
            self.dropped_warnings = self.dropped_warnings.saturating_add(1);
        }
    }

    /// Whether the frame was presented.
    #[must_use]
    pub fn presented(&self) -> bool {
        self.outcome == FrameOutcome::Presented
    }
}

impl FrameInput {
    /// Seed for an effect instance and this frame, independent of pool scheduling.
    #[must_use]
    pub fn seed(&self, instance: u64) -> u64 {
        let mut hash = crate::capture::Fnv::new();
        hash.u64(instance);
        hash.u64(self.frame);
        hash.finish()
    }

    /// Attaches engine-defined decision bits (for example a quantized quality step).
    /// Record the value with the frame and supply it unchanged on replay. The next
    /// frame starts without decisions.
    #[must_use]
    pub const fn with_decisions(mut self, bits: u64) -> Self {
        self.decisions = Some(bits);
        self
    }

    /// Measured choices supplied by the engine for this frame.
    #[must_use]
    pub const fn decisions(&self) -> Option<u64> {
        self.decisions
    }

    /// How large views with a [dynamic](crate::RenderResolution::Dynamic) resolution are in this frame,
    /// from [`DynamicResolution`](crate::DynamicResolution) or a rule of one's own. It is recorded, and a
    /// replay takes it from there. The next frame starts without, which is the most that they allow.
    #[must_use]
    pub const fn with_resolution_scale(mut self, scale: crate::ResolutionScale) -> Self {
        self.scale = Some(scale);
        self
    }

    /// What [`with_resolution_scale`](Self::with_resolution_scale) got.
    #[must_use]
    pub const fn resolution_scale(&self) -> Option<crate::ResolutionScale> {
        self.scale
    }
}

/// Feature-specific settings, keyed by their concrete type.
///
/// They are values: cheap to copy, and equal when they hold equal settings of the same types.
///
/// ```
/// use pragma_renderer_core::RenderSettings;
/// #[derive(Clone, PartialEq)]
/// struct Shadows(u32);
/// let mut settings = RenderSettings::default();
/// settings.set(Shadows(4));
/// assert_eq!(settings.get::<Shadows>().unwrap().0, 4);
///
/// // One thing is another, and the rest stays.
/// let before = settings.clone();
/// settings.set(Shadows(2));
/// assert!(settings != before);
/// settings.set(Shadows(4));
/// assert!(settings == before);
/// ```
///
/// [`Renderer::quality_settings`](crate::Renderer::quality_settings) makes some for a
/// [`QualityLevel`](crate::QualityLevel), and [`Renderer::change_settings`](crate::Renderer::change_settings) changes
/// what the renderer has.
#[derive(Default, Clone, PartialEq)]
pub struct RenderSettings(HashMap<TypeId, Held>);

/// The settings of one feature.
struct Held {
    value: Arc<dyn Setting>,
    /// Somebody asked for it. A copy does not know that.
    read: AtomicBool,
}

impl Clone for Held {
    fn clone(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
            read: AtomicBool::new(false),
        }
    }
}

trait Setting: Any + Send + Sync {
    fn same(&self, other: &dyn Setting) -> bool;
    fn name(&self) -> &'static str;
}

impl<T: Clone + PartialEq + Send + Sync + 'static> Setting for T {
    fn same(&self, other: &dyn Setting) -> bool {
        (other as &dyn Any).downcast_ref::<T>() == Some(self)
    }
    fn name(&self) -> &'static str {
        std::any::type_name::<T>()
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.value, &other.value) || self.value.same(&*other.value)
    }
}

impl std::fmt::Debug for RenderSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<_> = self.0.values().map(|held| held.value.name()).collect();
        names.sort_unstable();
        f.debug_set().entries(names).finish()
    }
}

impl RenderSettings {
    /// Replaces the settings of one feature. Use a distinct type per feature.
    pub fn set<T: Clone + PartialEq + Send + Sync + 'static>(&mut self, value: T) {
        let held = Held {
            value: Arc::new(value),
            read: AtomicBool::new(false),
        };
        self.0.insert(TypeId::of::<T>(), held);
    }
    /// Changes some of the settings of one feature, from its defaults where there are none.
    ///
    /// ```
    /// use pragma_renderer_core::RenderSettings;
    /// #[derive(Clone, PartialEq, Default)]
    /// struct Shadows { size: u32, soft: bool }
    /// let mut settings = RenderSettings::default();
    /// settings.change(|shadows: &mut Shadows| shadows.size = 2048);
    /// assert_eq!(settings.get::<Shadows>().unwrap().size, 2048);
    /// ```
    pub fn change<T: Clone + PartialEq + Send + Sync + Default + 'static>(
        &mut self,
        change: impl FnOnce(&mut T),
    ) {
        let mut value = self.get::<T>().cloned().unwrap_or_default();
        change(&mut value);
        self.set(value);
    }
    /// Returns the configured value, or None to use the feature default.
    #[must_use]
    pub fn get<T: 'static>(&self) -> Option<&T> {
        let held = self.0.get(&TypeId::of::<T>())?;
        held.read.store(true, Ordering::Relaxed);
        (&*held.value as &dyn Any).downcast_ref()
    }
    /// From now on nobody has read any of them.
    pub(crate) fn forget_reads(&mut self) {
        for held in self.0.values_mut() {
            *held.read.get_mut() = false;
        }
    }
    /// The names of those that nobody has read.
    pub(crate) fn unread(&self) -> Vec<&'static str> {
        let unread = self.0.values();
        let unread = unread.filter(|held| !held.read.load(Ordering::Relaxed));
        let mut names: Vec<_> = unread.map(|held| held.value.name()).collect();
        names.sort_unstable();
        names
    }
    /// Takes the settings of one feature away: it has its defaults then.
    pub fn remove<T: 'static>(&mut self) {
        self.0.remove(&TypeId::of::<T>());
    }
}

/// Receives synchronous scope events on the thread doing the work.
/// Passes may overlap on different workers. Implementations should never block.
///
/// Three scopes inside `frame` wait for others: `wait` for the GPU to finish an older frame, `acquire` and
/// `present` for the display. The time of `frame` without them is the work of the CPU, which is what
/// [`DynamicResolution::update`](crate::DynamicResolution::update) wants to know.
///
/// ```
/// use pragma_renderer_core::ProfileSink;
/// struct Log;
/// impl ProfileSink for Log {
///     fn begin(&self,name:&'static str){println!("enter {name}");}
///     fn end(&self,name:&'static str){println!("leave {name}");}
/// }
/// ```
pub trait ProfileSink: Send + Sync + 'static {
    /// Enters a named scope.
    fn begin(&self, name: &'static str);
    /// Leaves the matching scope, including on an error path.
    fn end(&self, name: &'static str);
}

impl std::fmt::Debug for dyn ProfileSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProfileSink")
    }
}

pub(crate) type Sink = Option<std::sync::Arc<dyn ProfileSink>>;
/// A named scope of a [`ProfileSink`], from
/// [`PrepareContext::profile`](crate::PrepareContext::profile).
pub struct ProfileScope(Sink, &'static str);
pub(crate) use ProfileScope as Scope;
impl std::fmt::Debug for ProfileScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ProfileScope").field(&self.1).finish()
    }
}
impl ProfileScope {
    pub(crate) fn new(sink: &Sink, name: &'static str) -> Self {
        if let Some(s) = sink {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.begin(name)));
        }
        Self(sink.clone(), name)
    }
}
impl Drop for ProfileScope {
    fn drop(&mut self) {
        if let Some(s) = &self.0 {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.end(self.1)));
        }
    }
}
