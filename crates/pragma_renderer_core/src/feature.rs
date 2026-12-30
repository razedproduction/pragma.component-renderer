//! Render features: the extension point (DECISIONS.md #13).

use pragma_math::{Containment, DAabb, DIsometry3, DVec3};
use pragma_rhi::pragma_core::jobs::ThreadPool;
use pragma_rhi::{Device, FrameInfo, ShaderModule, TextureFormat};

use crate::capture::Fnv;
use crate::commands::Queues;
use crate::pick::ObjectTable;
use crate::spatial::{Spatial, ViewCells};
use crate::{
    Assets, BindLayouts, Cell, FrameCounters, FrameInput, FrameReport, FrameTable, FrameVolume,
    IdSpace, Listed, ProfileScope, RenderError, RenderGraphBuilder, RenderTarget, RenderWarning,
    ResidentBuffer, ResidentSync, Ring, ShaderLibrary, Slot, SpatialFrameId, SurfaceId, ViewDesc,
    ViewIndex, ViewVolume,
};

/// What a feature's failure does to the frame (DECISIONS.md #15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Criticality {
    /// A frame without the feature is useless: its failure fails the frame with
    /// [`RenderError::Feature`].
    Essential,
    /// The frame is better with it: its failure quarantines it, its slots fall back, the frame
    /// renders without it and the report says why.
    Optional,
}

/// The parts of a view's passes that come before [`RenderFeature::build`], in their order
/// (DECISIONS.md #97). More may be added: a feature ignores those it does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum BuildStage {
    /// What writes [`SceneDepth`](crate::SceneDepth) before anything is lit, in views where that
    /// is worth it or [asked](PrepareContext::ask) for.
    Depth,
    /// What computes light from that depth, for the shaders of the next stage.
    Lighting,
    /// Opaque surfaces and the background, into [`SceneColor`](crate::SceneColor).
    Opaque,
    /// What lets light through, over the opaque surfaces of all features (DECISIONS.md #169): blend into
    /// [`SceneColor`](crate::SceneColor), test [`SceneDepth`](crate::SceneDepth) and leave it as it is. In
    /// a view with several samples they have become one already, so there is one sample here in any view.
    Transparent,
    /// The scene is whole, at its own size: who knows where its surfaces were writes
    /// [`SceneMotion`](crate::SceneMotion), and what smooths edges in the picture works here. In every view.
    AfterScene,
    /// Brings [`SceneColor`](crate::SceneColor) from the size of the scene to that of the view, which is
    /// the extent of the view that the feature gets: only in views whose scene has another
    /// [resolution](crate::ViewDesc::with_resolution), and in those that are
    /// [temporal](crate::ViewDesc::is_temporal), where the frames are gathered here. A feature that does it writes a new texture and sets
    /// the slot; without one the renderer filters. `pragma.view` has the viewport of the scene here:
    /// texels outside of it are not of this frame.
    Upscale,
    /// [`SceneObjectIds`](crate::SceneObjectIds) of a [temporal](crate::ViewDesc::is_temporal) view, in the view
    /// at its own size and without its jitter (DECISIONS.md #186): only there, and only while somebody wants
    /// them. The earlier stages of such a view have no slot for ids. [`SceneDepth`](crate::SceneDepth) is a
    /// target for this stage alone, and so is [`SceneColor`](crate::SceneColor), whose colors nobody sees.
    ObjectIds,
}

impl BuildStage {
    /// Those that draw the scene.
    pub(crate) const SCENE: [Self; 5] = [
        Self::Depth,
        Self::Lighting,
        Self::Opaque,
        Self::Transparent,
        Self::AfterScene,
    ];
}

/// A rendering technique: the built-in 3D and debug paths and any third-party technique alike
/// (DECISIONS.md #13). Features are trait objects in an ordered list given to the
/// [`Renderer`](crate::Renderer); they meet only on blackboard slots and the bind group
/// convention, and are called a few times per frame — never per draw.
///
/// The stages (architecture §3): `extract` drains the feature's commands into its persistent
/// state, `prepare` turns that state into this frame's GPU data and views, `build` declares the
/// passes of one view. A panic in any of them, or in a pass closure, is caught and treated as
/// the feature's failure.
///
/// ```
/// use pragma_renderer_core::{
///     ColorLoad, Criticality, InitContext, LinearRgba, PrepareContext, RenderError,
///     RenderFeature, RenderGraphBuilder, SceneColor, ViewDesc,
/// };
///
/// /// Clears the scene to a color — the smallest useful feature.
/// struct Clear(LinearRgba);
///
/// impl RenderFeature for Clear {
///     fn name(&self) -> &'static str {
///         "clear"
///     }
///     fn criticality(&self) -> Criticality {
///         Criticality::Optional
///     }
///     fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
///         Ok(())
///     }
///     fn prepare(&mut self, _cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
///         Ok(())
///     }
///     fn build(&self, graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
///         let color = graph.slot::<SceneColor>()?;
///         let mut pass = graph.raster_pass("clear");
///         let color = pass.write_color(color, ColorLoad::Clear(self.0));
///         pass.record(|_ctx, _pass| Ok(()));
///         graph.set_slot::<SceneColor>(color);
///         Ok(())
///     }
/// }
/// ```
///
/// # A feature around another
///
/// Most methods have a default that does nothing, and later versions add more of them. A type that wraps a feature has to
/// pass on **every** method: the compiler says nothing about one that is left out, and the feature within quietly does
/// without it. After an update of the renderer compare the wrapper with this list. Where it is possible, put a feature of
/// your own before or after the other in place of a wrapper: features meet in slots, frame data and settings.
pub trait RenderFeature: Send + 'static {
    /// The feature's stable name (diagnostics, quarantine, [`Renderer::retry_feature`]).
    ///
    /// [`Renderer::retry_feature`]: crate::Renderer::retry_feature
    fn name(&self) -> &'static str;

    /// Checks a proposed settings snapshot before the renderer installs it.
    ///
    /// # Errors
    /// Reject unsupported values with a feature-specific diagnostic.
    fn validate_settings(&self, _settings: &crate::RenderSettings) -> Result<(), RenderError> {
        Ok(())
    }

    /// Sets what `level` means for this feature, for
    /// [`Renderer::quality_settings`](crate::Renderer::quality_settings): all of its settings that cost
    /// something, within the `limits` of the device. Nothing by default (DECISIONS.md #34, #207).
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::Limits;
    /// use pragma_renderer_core::{QualityLevel, RenderSettings};
    ///
    /// #[derive(Clone, PartialEq)]
    /// struct Steps(u32);
    ///
    /// // In `impl RenderFeature for ...`:
    /// fn quality(level: QualityLevel, _limits: &Limits, settings: &mut RenderSettings) {
    ///     settings.set(Steps(match level {
    ///         QualityLevel::Low => 8,
    ///         QualityLevel::Medium => 16,
    ///         QualityLevel::High | QualityLevel::Ultra => 32,
    ///     }));
    /// }
    /// # let mut settings = RenderSettings::default();
    /// # quality(QualityLevel::Low, &Limits::default(), &mut settings);
    /// # assert_eq!(settings.get::<Steps>().unwrap().0, 8);
    /// ```
    fn quality(
        &self,
        level: crate::QualityLevel,
        limits: &pragma_rhi::Limits,
        settings: &mut crate::RenderSettings,
    ) {
        let _ = (level, limits, settings);
    }

    /// How many bytes more of the device's memory the large textures of this feature take with `settings` than what
    /// it holds now; less than 0 where it would give some back. For
    /// [`Renderer::fitting_quality`](crate::Renderer::fitting_quality), so only what weighs in a choice between levels:
    /// tens of megabytes. 0 by default (DECISIONS.md #230).
    fn memory_change(&self, settings: &crate::RenderSettings) -> i64 {
        let _ = settings;
        0
    }

    /// Whether a failure fails the frame or quarantines the feature.
    fn criticality(&self) -> Criticality;

    /// Gives back the textures and buffers that cost much and can be made again, and forgets what the device refused.
    /// Called before a frame when the device had too little memory and the program then asked for other settings
    /// (DECISIONS.md #213): the GPU is done with all of it and the graph holds none of it, so what is destroyed here is
    /// free at once. Nothing by default.
    fn make_room(&mut self, device: &mut pragma_rhi::Device) {
        let _ = device;
    }

    /// Shaders, layouts, pipelines, persistent GPU data. Called once with the device, and again when the device is
    /// recovered: then nothing that was made before is there. After it failed, or the feature panicked, it is called
    /// again on the same device when the program or the renderer retries the feature: then give back first what is
    /// large. A handle of a lost device only gives an error when it is destroyed.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]: an optional feature is quarantined, an essential one fails
    /// [`Renderer::new`](crate::Renderer::new).
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError>;

    /// Applies this feature's commands to its persistent state (stage 1).
    ///
    /// While the feature is quarantined it is called in each frame too, and nothing else is (DECISIONS.md #245):
    /// so its state is what the program wants when it comes back, and the program can take away what
    /// was too much for it. [`ExtractContext::is_active`] tells. An error is then said once and changes nothing.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`].
    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let _ = cx;
        Ok(())
    }

    /// This frame's GPU data and views (stage 2): ring allocations, frame-table entries,
    /// `add_view`.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`].
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError>;

    /// Declares the passes of `view` that belong to an earlier [`BuildStage`] (DECISIONS.md #97).
    /// Every feature is called with one stage before any is called with the next, and with all of
    /// them before [`build`](Self::build). The default adds nothing.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    ///
    /// ```
    /// use pragma_renderer_core::{
    ///     BuildStage, Criticality, InitContext, PrepareContext, RenderError, RenderFeature,
    ///     RenderGraphBuilder, SceneDepth, ViewDesc,
    /// };
    ///
    /// /// Computes something from the depth of the frame before the scene is lit.
    /// struct Contact;
    ///
    /// impl RenderFeature for Contact {
    ///     fn name(&self) -> &'static str {
    ///         "contact"
    ///     }
    ///     fn criticality(&self) -> Criticality {
    ///         Criticality::Optional
    ///     }
    ///     fn init(&mut self, _cx: &mut InitContext<'_>) -> Result<(), RenderError> {
    ///         Ok(())
    ///     }
    ///     fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
    ///         cx.ask_all::<SceneDepth>();
    ///         Ok(())
    ///     }
    ///     fn build_stage(
    ///         &self,
    ///         stage: BuildStage,
    ///         graph: &mut RenderGraphBuilder,
    ///         _view: &ViewDesc,
    ///     ) -> Result<(), RenderError> {
    ///         if stage == BuildStage::Lighting
    ///             && let Some(_depth) = graph.written_slot::<SceneDepth>()
    ///         {
    ///             // A pass that samples the depth goes here.
    ///         }
    ///         Ok(())
    ///     }
    ///     fn build(&self, _graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
    ///         Ok(())
    ///     }
    /// }
    /// ```
    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let _ = (stage, graph, view);
        Ok(())
    }

    /// Whether [`BuildStage::Depth`] and [`BuildStage::Opaque`] of this feature draw into targets with
    /// [`ViewDesc::samples`] samples, with pipelines for them (DECISIONS.md #130). Those of a feature
    /// that does not are called later in views with more than one: when the scene of the others has one
    /// sample again, so that it works with the pipelines that it has, without smooth edges.
    fn multisampled(&self) -> bool {
        false
    }

    /// Whether its stages are also called for the [captures](PrepareContext::add_capture) of other features:
    /// for one that draws things of the scene, which a mirror shows as well. Look at
    /// [`ViewDesc::is_capture`] in there if something is not for them.
    fn in_captures(&self) -> bool {
        false
    }

    /// Whether the feature smooths the edges of views with `mode`, which is
    /// [`Temporal`](crate::AntiAliasing::Temporal). While no feature
    /// does, [`PrepareContext::anti_aliasing`] gives views a lower mode.
    fn smooths(&self, mode: crate::AntiAliasing) -> bool {
        let _ = mode;
        false
    }

    /// Declares the passes of `view` (stage 4). Called for every view of the frame; a
    /// feature that has nothing to draw in a view adds nothing. The opaque scene is there: see
    /// [`build_stage`](Self::build_stage) for what comes before it.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]; graph misuse is reported by the graph's compilation instead.
    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError>;

    /// Declares passes that belong to no view and come before those of all of them: shadow maps and
    /// whatever else several views read (DECISIONS.md #170). Called once per frame. Slots that are set
    /// here are there in every view and surface; [`PassContext::view`](crate::PassContext::view) is
    /// `None` in the passes, and [`PrepareContext::write_view`] makes views for them.
    ///
    /// The default adds nothing.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    fn build_frame(&self, graph: &mut RenderGraphBuilder) -> Result<(), RenderError> {
        let _ = graph;
        Ok(())
    }

    /// Declares the passes of the **overlay stage** of `target` (stage 4): called once per
    /// presented surface after all of its views, with the [`Output`](crate::Output) slot set to
    /// the surface's texture as the views left it. Overlays draw in display space at the
    /// surface's native resolution, after post-processing and any upscaler — the UI path
    /// (DECISIONS.md #35, #55). The [`SceneColor`](crate::SceneColor) and
    /// [`SceneDepth`](crate::SceneDepth) slots are not set here.
    ///
    /// The default adds nothing.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]; graph misuse is reported by the graph's compilation instead.
    fn build_overlay(
        &self,
        graph: &mut RenderGraphBuilder,
        target: &OverlayTarget,
    ) -> Result<(), RenderError> {
        let _ = (graph, target);
        Ok(())
    }
}

/// A surface in the overlay stage ([`RenderFeature::build_overlay`]): its id, size and format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayTarget {
    pub(crate) surface: SurfaceId,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: TextureFormat,
}

impl OverlayTarget {
    /// The surface.
    #[must_use]
    pub const fn surface(&self) -> SurfaceId {
        self.surface
    }

    /// The render target the surface is.
    #[must_use]
    pub const fn target(&self) -> RenderTarget {
        RenderTarget::Surface(self.surface)
    }

    /// The surface's size in physical pixels: the native resolution overlays draw at.
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The surface's texel format (an sRGB format when the surface supports one).
    #[must_use]
    pub const fn format(&self) -> TextureFormat {
        self.format
    }
}

/// A target of the frame as [`PrepareContext`] sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TargetInfo {
    pub(crate) target: RenderTarget,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) format: TextureFormat,
}

/// What [`RenderFeature::init`] gets: the device, the shader library and the renderer's layouts.
#[derive(Debug)]
pub struct InitContext<'a> {
    pub(crate) pipelines: &'a mut crate::PipelineCache,
    pub(crate) device: &'a mut Device,
    pub(crate) shaders: &'a mut ShaderLibrary,
    pub(crate) layouts: &'a BindLayouts,
    pub(crate) assets: &'a Assets,
    pub(crate) any_module: ShaderModule,
    pub(crate) feature: &'static str,
}

impl InitContext<'_> {
    /// Device and pipeline registry for startup variants and deferred recipes.
    pub fn pipeline_parts(&mut self) -> (&mut Device, &mut crate::PipelineCache) {
        (self.device, self.pipelines)
    }

    /// The device.
    pub fn device(&mut self) -> &mut Device {
        self.device
    }

    /// The shader library, to add the feature's [`ShaderPackage`](crate::ShaderPackage).
    pub fn shaders(&mut self) -> &mut ShaderLibrary {
        self.shaders
    }

    /// The shader module of `name` from its precompiled SPIR-V. The module is shared: every
    /// feature and pipeline of this variant uses the same one, and none destroys it. Give it
    /// back with [`Self::release_shader_module`] when the pipelines are made; a feature that
    /// makes more of them later keeps it.
    ///
    /// # Errors
    ///
    /// See [`ShaderLibrary::create_module`].
    pub fn shader_module(&mut self, name: &str) -> Result<ShaderModule, RenderError> {
        self.shader_module_with(name, &[])
    }

    /// The shared shader module of a structural variant of `name`: as [`Self::shader_module`].
    ///
    /// # Errors
    /// See [`ShaderLibrary::create_module_with`].
    pub fn shader_module_with(
        &mut self,
        name: &str,
        defs: &[(&str, crate::ShaderDef)],
    ) -> Result<ShaderModule, RenderError> {
        self.pipelines.modules.acquire(
            self.device,
            self.shaders,
            name,
            &crate::shader::sorted_defs(defs)?,
            Some(self.feature),
        )
    }

    /// Gives back a module of [`Self::shader_module`], once for each time it was handed out.
    /// The last user's release destroys it, unless a [registered](crate::PipelineCache::register)
    /// pipeline still waits for its prewarm; pipelines made from it stay valid. What a feature
    /// does not give back is released when its `init` runs again.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for a module this feature does not hold.
    pub fn release_shader_module(&mut self, module: ShaderModule) -> Result<(), RenderError> {
        self.pipelines
            .release_module(self.device, module, Some(self.feature))
    }

    /// A module that stands for any other in what [`PipelineCache::register`](crate::PipelineCache::register)
    /// gets: that of the root is made when the pipeline compiles. A feature that is off then costs no time at the
    /// start. There is nothing to give back.
    #[must_use]
    pub const fn any_module(&self) -> ShaderModule {
        self.any_module
    }

    /// The layouts of the renderer-owned groups 0 and 3.
    #[must_use]
    pub const fn layouts(&self) -> &BindLayouts {
        self.layouts
    }

    /// The assets (fallback textures, shared samplers).
    #[must_use]
    pub const fn assets(&self) -> &Assets {
        self.assets
    }
}

/// What [`RenderFeature::extract`] gets: the frame's commands.
#[derive(Debug)]
pub struct ExtractContext<'a> {
    pub(crate) queues: &'a mut Queues,
    pub(crate) ids: &'a IdSpace,
    pub(crate) assets: &'a Assets,
    pub(crate) report: &'a mut FrameReport,
    pub(crate) capture: &'a mut Fnv,
    pub(crate) table: &'a mut FrameTable,
    pub(crate) feature: &'static str,
    pub(crate) active: bool,
}

impl ExtractContext<'_> {
    /// Whether the feature is part of this frame. If not, it is quarantined: it takes its commands, and `init` comes
    /// before the next [`prepare`](RenderFeature::prepare). What it keeps for `prepare` alone, it need not keep.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Drains the applied commands of type `C`, in recording order.
    pub fn commands<C: Send + Sync + 'static>(&mut self) -> impl Iterator<Item = C> + '_ {
        self.queues.drain::<C>()
    }

    /// The renderer's id space, to release the ids of removed objects.
    #[must_use]
    pub const fn ids(&self) -> &IdSpace {
        self.ids
    }

    /// The assets, as of this frame's asset commands.
    #[must_use]
    pub const fn assets(&self) -> &Assets {
        self.assets
    }

    /// The frame table, as features have it in `prepare`: what is asked for here is known to all of them
    /// there, whatever their order ([`SceneLights`](crate::clusters::SceneLights)).
    pub const fn table(&mut self) -> &mut FrameTable {
        self.table
    }

    /// Reports a degradation.
    pub fn warn(&mut self, message: impl Into<String>) {
        let feature = self.feature;
        self.report.warn(RenderWarning::Feature {
            feature,
            message: message.into(),
        });
    }

    /// Reports `count` things of a `kind` that are left out because of `error`:
    /// [`RenderWarning::ContentSkipped`].
    pub fn skipped(&mut self, kind: &'static str, count: u32, error: RenderError) {
        if count > 0 {
            self.report
                .warn(RenderWarning::ContentSkipped { kind, count, error });
        }
    }

    /// Reports `count` commands that named an id that is not live.
    pub fn stale_ids(&mut self, kind: &'static str, count: u32) {
        if count > 0 {
            self.report.warn(RenderWarning::StaleId { kind, count });
        }
    }

    /// Feeds bytes that define the frame into its capture hash (architecture §15).
    pub fn capture(&mut self, bytes: &[u8]) {
        self.capture.bytes(bytes);
    }
}

/// What [`RenderFeature::prepare`] gets: the device, the frame, the ring, the frame table and
/// the views.
#[derive(Debug)]
pub struct PrepareContext<'a> {
    pub(crate) pool: &'a ThreadPool,
    /// Whether picks wait for this frame.
    pub(crate) picking: bool,
    pub(crate) sink: &'a crate::frame::Sink,
    pub(crate) recording: Option<&'a mut crate::FrameRecorder>,
    pub(crate) pipelines: &'a mut crate::PipelineCache,
    pub(crate) shaders: &'a crate::ShaderLibrary,
    pub(crate) device: &'a mut Device,
    pub(crate) epoch: u64,
    pub(crate) submitted: u64,
    pub(crate) frame: FrameInfo,
    pub(crate) settings: &'a crate::RenderSettings,
    pub(crate) input: &'a FrameInput,
    pub(crate) assets: &'a Assets,
    pub(crate) layouts: &'a BindLayouts,
    pub(crate) ring: &'a mut Ring,
    pub(crate) table: &'a mut FrameTable,
    pub(crate) views: &'a mut Vec<ViewDesc>,
    pub(crate) targets: &'a [TargetInfo],
    pub(crate) objects: &'a mut ObjectTable,
    pub(crate) residents: &'a mut ResidentBuffer,
    pub(crate) spatial: &'a mut Spatial,
    pub(crate) view_cells: &'a mut ViewCells,
    pub(crate) report: &'a mut FrameReport,
    pub(crate) capture: &'a mut Fnv,
    pub(crate) feature: &'static str,
    pub(crate) asks: &'a mut Vec<Ask>,
    pub(crate) finish: &'a mut crate::finish::Finish,
    /// Whether a feature gathers frames.
    pub(crate) smooths: bool,
    /// What was said of the views of a feature.
    pub(crate) told: &'a mut Vec<(&'static str, &'static str)>,
    /// The views of the frame before.
    pub(crate) last_views: &'a [ViewDesc],
    /// For descriptors that ignore it.
    pub(crate) any_module: ShaderModule,
    pub(crate) executor: Option<&'a pragma_rhi::pragma_core::tasks::Executor>,
    /// Settings that wait for their pipelines, and whether a feature is not ready for them.
    pub(crate) coming: Option<&'a crate::RenderSettings>,
    pub(crate) hold: &'a mut bool,
}

/// A view for passes without one ([`PrepareContext::write_view`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OffscreenView(pub(crate) u32);

/// A slot that a feature reads before the opaque scene, in one view or in all.
pub(crate) type Ask = (Option<ViewIndex>, std::any::TypeId);

impl<'a> PrepareContext<'a> {
    /// The threads that the program gave for work in the background:
    /// [`Renderer::set_executor`](crate::Renderer::set_executor).
    #[must_use]
    pub const fn executor(&self) -> Option<&'a pragma_rhi::pragma_core::tasks::Executor> {
        self.executor
    }
}

impl PrepareContext<'_> {
    /// Says that the slot `S` of `view` is read in [`BuildStage::Lighting`], in this frame: who
    /// makes it then does so before (DECISIONS.md #97). `Scene3d` of `pragma_renderer_3d` answers
    /// for [`SceneDepth`](crate::SceneDepth). Ask in every frame that needs it. Nobody may answer,
    /// so look with [`written_slot`](RenderGraphBuilder::written_slot).
    pub fn ask<S: Slot>(&mut self, view: ViewIndex) {
        self.add_ask((Some(view), std::any::TypeId::of::<S>()));
    }

    /// As [`ask`](Self::ask) for every view of the frame, also those that are added later.
    pub fn ask_all<S: Slot>(&mut self) {
        self.add_ask((None, std::any::TypeId::of::<S>()));
    }

    fn add_ask(&mut self, ask: Ask) {
        if !self.asks.contains(&ask) {
            self.asks.push(ask);
        }
    }

    /// Typed configuration active for the whole frame.
    #[must_use]
    pub const fn settings(&self) -> &crate::RenderSettings {
        self.settings
    }

    /// Settings that the program wants and that this frame does not have yet (DECISIONS.md #207): only where the
    /// renderer has an [`executor`](Self::executor). They come with the next frame, unless a feature says
    /// [`hold_settings`](Self::hold_settings) in this one: look at them in each `prepare`, start what they need
    /// that is not there, and hold them until it is.
    #[must_use]
    pub const fn coming_settings(&self) -> Option<&crate::RenderSettings> {
        self.coming
    }

    /// Keeps the settings of this frame for the next one too.
    pub fn hold_settings(&mut self) {
        *self.hold = true;
    }

    /// Asks for a part of what the GPU may do in this frame of work that is done once, as `texels` that are written or
    /// read ([`WorkSettings`](crate::WorkSettings)). When it says no, show something simpler or what was there, and ask
    /// again in the next frame: the report then says that something is still to come. One that does more in a frame than
    /// is allowed gets a yes if it is the first, so make the pieces small, and ask for what matters most first.
    ///
    /// ```
    /// # use pragma_renderer_core::PrepareContext;
    /// /// Makes a table of 256 x 256 texels with 64 samples when there is room for it.
    /// fn table(cx: &mut PrepareContext<'_>, made: &mut bool) {
    ///     if !*made && cx.take_work(256 * 256 * 64) {
    ///         *made = true;
    ///     }
    /// }
    /// ```
    pub fn take_work(&mut self, texels: u64) -> bool {
        let takes = self.report.counters.work.texels == 0 || texels <= self.work_left();
        let work = &mut self.report.counters.work;
        if takes {
            work.texels = work.texels.saturating_add(texels);
        } else {
            work.waiting = work.waiting.saturating_add(1);
        }
        takes
    }

    /// Counts work that is done once and cannot wait, so that the others get less.
    pub fn add_work(&mut self, texels: u64) {
        let work = &mut self.report.counters.work;
        work.texels = work.texels.saturating_add(texels);
    }

    /// What [`take_work`](Self::take_work) has left in this frame.
    #[must_use]
    pub fn work_left(&self) -> u64 {
        let all = crate::WorkSettings::of(self.settings).texels_per_frame;
        all.saturating_sub(self.report.counters.work.texels)
    }

    /// Compiles those of `keys` that are not there on `executor`, and says whether they all are. Call it in each
    /// frame until it does: at most one new shader module is checked in a frame, which takes milliseconds
    /// on the thread of the frame (DECISIONS.md #127). One that failed was reported and counts as there.
    ///
    /// # Errors
    ///
    /// Only a lost device.
    pub fn start_pipelines(
        &mut self,
        keys: impl IntoIterator<Item = crate::PipelineKey>,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
    ) -> Result<bool, RenderError> {
        self.pipelines
            .start(self.device, self.shaders, keys, executor, self.report)
    }

    /// For [`coming_settings`](Self::coming_settings): [starts](Self::start_pipelines) `keys` on the
    /// renderer's [`executor`](Self::executor), and [holds](Self::hold_settings) the settings until they are
    /// there.
    ///
    /// ```
    /// use pragma_renderer_core::{PipelineKey, PrepareContext, RenderError};
    ///
    /// #[derive(Clone, PartialEq)]
    /// struct Glow(bool);
    ///
    /// fn prepare(cx: &mut PrepareContext<'_>, key: PipelineKey) -> Result<(), RenderError> {
    ///     if cx.coming_settings().and_then(|new| new.get()).is_some_and(|Glow(on)| *on) {
    ///         cx.prepare_settings([key])?;
    ///     }
    ///     Ok(())
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Only a lost device.
    pub fn prepare_settings(
        &mut self,
        keys: impl IntoIterator<Item = crate::PipelineKey>,
    ) -> Result<(), RenderError> {
        if let Some(executor) = self.executor
            && !self
                .pipelines
                .start(self.device, self.shaders, keys, executor, self.report)?
        {
            *self.hold = true;
        }
        Ok(())
    }

    /// The engine's pool, for work on many things. Split it into chunks of a fixed size and give
    /// each result its own place, so that a frame is the same on any number of workers.
    #[must_use]
    pub const fn pool(&self) -> &ThreadPool {
        self.pool
    }

    /// A scope for the renderer's [`ProfileSink`](crate::ProfileSink), within the feature's own;
    /// it ends when the value is dropped.
    #[must_use = "the scope ends when this is dropped"]
    pub fn profile(&self, name: &'static str) -> ProfileScope {
        ProfileScope::new(self.sink, name)
    }

    /// Resolves a registered startup handle to the latest successful reload.
    #[must_use]
    pub fn current_pipeline(
        &self,
        handle: pragma_rhi::RenderPipeline,
    ) -> pragma_rhi::RenderPipeline {
        self.pipelines.current(handle)
    }

    fn note_request(&mut self, key: crate::PipelineKey) {
        if let Some(r) = self.recording.as_mut() {
            let event = crate::ReplayEvent::Requested(key.0 as u32);
            if !r.events.contains(&event) {
                r.events.push(event);
            }
        }
    }

    /// Selects a prewarmed pipeline, a supplied fallback, or a skipped draw.
    pub fn pipeline(
        &mut self,
        key: crate::PipelineKey,
        fallback: Option<pragma_rhi::RenderPipeline>,
    ) -> Option<pragma_rhi::RenderPipeline> {
        self.note_request(key);
        if let Some(handle) = self.pipelines.ready(key) {
            return Some(handle);
        }
        let counters = &mut self.report.counters;
        if fallback.is_some() {
            counters.pipeline_fallbacks = counters.pipeline_fallbacks.saturating_add(1);
        } else {
            counters.pipeline_skips = counters.pipeline_skips.saturating_add(1);
        }
        fallback.map(|p| self.current_pipeline(p))
    }

    /// Registers a pipeline as [`PipelineCache::register`](crate::PipelineCache::register) does in `init`,
    /// for what is known only now, such as the format of a target. `desc` gives both stages the same module,
    /// any that lives: the one of `root` is taken when it compiles.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn register_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, crate::ShaderDef)],
        desc: &pragma_rhi::RenderPipelineDescriptor<'_>,
    ) -> Result<crate::PipelineKey, RenderError> {
        self.pipelines.register(root, defs, desc)
    }

    /// Registers a compute pipeline as [`PipelineCache::register_compute`](crate::PipelineCache::register_compute)
    /// does in `init`.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn register_compute_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, crate::ShaderDef)],
        layout: pragma_rhi::PipelineLayout,
        entry: Option<&str>,
    ) -> Result<crate::PipelineKey, RenderError> {
        self.pipelines.register_compute(root, defs, layout, entry)
    }

    /// The compute pipeline of `key` as the latest successful reload has it, if it is compiled. Take it anew
    /// in every frame: a reload destroys the one before.
    pub fn compute_pipeline(
        &mut self,
        key: crate::PipelineKey,
    ) -> Option<pragma_rhi::ComputePipeline> {
        self.note_request(key);
        let found = self.pipelines.ready_compute(key);
        if found.is_none() {
            let skips = &mut self.report.counters.pipeline_skips;
            *skips = skips.saturating_add(1);
        }
        found
    }

    /// The compute pipelines of `keys`, for work that this frame cannot do without: those that nobody
    /// prewarmed compile here and now, and the frame waits for those that a prewarm is at work on.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::ComputePipeline;
    /// use pragma_renderer_core::{PipelineKey, PrepareContext, RenderError};
    ///
    /// fn blur(
    ///     cx: &mut PrepareContext<'_>,
    ///     keys: [PipelineKey; 2],
    /// ) -> Result<[ComputePipeline; 2], RenderError> {
    ///     cx.require_compute_pipelines(keys)
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// A lost device. [`RenderError::Invalid`] when one does not compile, which the report says once as
    /// [`RenderWarning::PipelineFailed`](crate::RenderWarning::PipelineFailed), and while a hot reload is at
    /// work before the first use.
    pub fn require_compute_pipelines<const N: usize>(
        &mut self,
        keys: [crate::PipelineKey; N],
    ) -> Result<[pragma_rhi::ComputePipeline; N], RenderError> {
        for key in keys {
            self.note_request(key);
        }
        self.pipelines
            .require_compute(self.device, self.shaders, keys, self.report)
    }

    /// Compiles those of `keys` that nobody prewarmed, here and now: the frame waits for it. For what
    /// must be right in the first frame that shows it; [`Renderer::prewarm`](crate::Renderer::prewarm)
    /// avoids the wait. Afterwards [`pipeline`](Self::pipeline) finds them, except those that failed,
    /// which are not tried again, and those that a prewarm or a hot reload is at work on.
    ///
    /// # Errors
    ///
    /// Only a lost device; the report has the others as
    /// [`RenderWarning::PipelineFailed`](crate::RenderWarning::PipelineFailed).
    pub fn compile_now(
        &mut self,
        keys: impl IntoIterator<Item = crate::PipelineKey>,
    ) -> Result<(), RenderError> {
        self.pipelines
            .compile_now(self.device, self.shaders, keys, self.report)
    }

    /// As [`compile_now`](Self::compile_now), and waits for those that are being compiled in the background too, by
    /// [`prepare_settings`](Self::prepare_settings) or a prewarm: for what is needed from this frame on, whether the new
    /// settings are there yet or not.
    ///
    /// # Errors
    ///
    /// Only a lost device; the report has the others.
    pub fn finish_now<const N: usize>(
        &mut self,
        keys: [crate::PipelineKey; N],
    ) -> Result<(), RenderError> {
        self.pipelines
            .finish_now(self.device, self.shaders, keys, self.report)
    }

    /// Asks for a pipeline from shader code that came while the program runs: nothing here waits. It
    /// compiles on `executor` from one of the next frames on; a frame starts a few and validates one
    /// new module. The modules in `desc` are ignored, both stages take `code`. Equal requests share a
    /// pipeline; end each with [`release_pipeline`](Self::release_pipeline). A lost device takes all
    /// of them along.
    ///
    /// # Errors
    ///
    /// Two different modules in `desc`, or more than 2048 such pipelines.
    pub fn request_pipeline(
        &mut self,
        code: &crate::ShaderCode,
        desc: &pragma_rhi::RenderPipelineDescriptor<'_>,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
    ) -> Result<crate::RuntimePipeline, RenderError> {
        self.pipelines.runtime.request(code, desc, executor)
    }

    /// A pipeline of [`request_pipeline`](Self::request_pipeline), `None` until it is there.
    ///
    /// # Errors
    ///
    /// Why it cannot be made: shader code that the device rejects, or an interface that does not fit.
    pub fn runtime_pipeline(
        &self,
        id: crate::RuntimePipeline,
    ) -> Result<Option<pragma_rhi::RenderPipeline>, RenderError> {
        self.pipelines.runtime.get(id)
    }

    /// Ends one [`request_pipeline`](Self::request_pipeline). After the last one the pipeline goes as
    /// soon as no frame on the device uses it.
    ///
    /// # Errors
    ///
    /// One that is released already, or a lost device.
    pub fn release_pipeline(&mut self, id: crate::RuntimePipeline) -> Result<(), RenderError> {
        self.pipelines.runtime.release(self.device, id)
    }

    /// Gives up a registered pipeline: [`PipelineCache::retire`](crate::PipelineCache::retire).
    ///
    /// # Errors
    ///
    /// As there.
    pub fn retire_pipeline(&mut self, key: crate::PipelineKey) -> Result<(), RenderError> {
        self.pipelines.retire(self.device, key)
    }

    /// A compiled variant of the shader library, for [`request_pipeline`](Self::request_pipeline).
    ///
    /// # Errors
    ///
    /// One that is missing or does not fit its sources.
    pub fn shader_code(
        &self,
        root: &str,
        defs: &[(&str, crate::ShaderDef)],
    ) -> Result<crate::ShaderCode, RenderError> {
        self.shaders.code(root, defs)
    }

    /// Counts the hot reloads of the shader library: what was compiled from its modules is outdated
    /// when it changes.
    #[must_use]
    pub const fn shader_revision(&self) -> u64 {
        self.shaders.revision
    }

    /// Compiles `source` as the module `root` for each of `variants`, on a blocking thread of
    /// `executor`. It may import the modules of the library, and stays outside of it.
    ///
    /// # Errors
    ///
    /// An invalid name or definition. What the compiler says is in
    /// [`take_shader`](Self::take_shader).
    #[cfg(feature = "hot-reload")]
    pub fn compile_shader(
        &mut self,
        compiler: &crate::SlangCompiler,
        executor: &pragma_rhi::pragma_core::tasks::Executor,
        root: &str,
        source: &str,
        variants: &[&[(&str, crate::ShaderDef)]],
    ) -> Result<crate::ShaderJob, RenderError> {
        let library = self.shaders;
        let runtime = &mut self.pipelines.runtime;
        runtime.compile(library, compiler, executor, (root, source), variants)
    }

    /// The code of each variant when `job` is finished, once.
    #[cfg(feature = "hot-reload")]
    pub fn take_shader(
        &mut self,
        job: crate::ShaderJob,
    ) -> Option<Result<Vec<crate::ShaderCode>, crate::ShaderError>> {
        self.pipelines.runtime.take(job)
    }

    /// Stops a job whose result nobody needs.
    #[cfg(feature = "hot-reload")]
    pub fn cancel_shader(&mut self, job: crate::ShaderJob) {
        self.pipelines.runtime.cancel(job);
    }

    /// Counts the devices of this renderer: as [`Renderer::device_epoch`].
    ///
    /// [`Renderer::device_epoch`]: crate::Renderer::device_epoch
    #[must_use]
    pub const fn device_epoch(&self) -> u64 {
        self.epoch
    }

    /// Counts the frames that went to the device. A frame that failed or was left out before is not among
    /// them: the same number again says that nothing of what the passes of the last one should have
    /// drawn into textures that stay is there.
    #[must_use]
    pub const fn submitted_frames(&self) -> u64 {
        self.submitted
    }

    /// The device: persistent GPU data (feature-owned uniform buffers, bind groups).
    pub fn device(&mut self) -> &mut Device {
        self.device
    }

    /// The device's frame: its slot picks [`PerFrame`](pragma_rhi::PerFrame) resources.
    #[must_use]
    pub const fn frame(&self) -> FrameInfo {
        self.frame
    }

    /// The frame's inputs.
    #[must_use]
    pub const fn input(&self) -> &FrameInput {
        self.input
    }

    /// The assets.
    #[must_use]
    pub const fn assets(&self) -> &Assets {
        self.assets
    }

    /// The layouts of the renderer-owned groups 0 and 3.
    #[must_use]
    pub const fn layouts(&self) -> &BindLayouts {
        self.layouts
    }

    /// The per-frame ring: per-draw data, dynamic uniforms, vertex data.
    pub fn ring(&mut self) -> &mut Ring {
        self.ring
    }

    /// The frame table, read by pass closures.
    pub fn table(&mut self) -> &mut FrameTable {
        self.table
    }

    /// The size in pixels of `target`, or `None` when it does not exist or is minimized.
    #[must_use]
    pub fn target_size(&self, target: RenderTarget) -> Option<(u32, u32)> {
        self.target(target).map(|t| (t.width, t.height))
    }

    /// Whether `target` was added and not removed. One that has no size, or that could not be made, is there and still
    /// cannot be drawn on: then [`target_size`](Self::target_size) is `None`, and the report says why.
    #[must_use]
    pub fn has_target(&self, target: RenderTarget) -> bool {
        match target {
            RenderTarget::Texture(id) => self.assets.texture_state(id).is_some(),
            RenderTarget::Surface(_) => self.targets.iter().any(|t| t.target == target),
        }
    }

    /// The texel format of `target` (what overlays and resolves draw into), or `None` when it
    /// does not exist or is minimized.
    #[must_use]
    pub fn target_format(&self, target: RenderTarget) -> Option<TextureFormat> {
        self.target(target).map(|t| t.format)
    }

    /// The frame's targets that can be rendered: every render texture with a size, in id
    /// order, then every surface that exists and is not minimized, in id order.
    pub fn targets(&self) -> impl Iterator<Item = RenderTarget> + '_ {
        self.targets
            .iter()
            .filter(|t| t.width > 0 && t.height > 0)
            .map(|t| t.target)
    }

    fn target(&self, target: RenderTarget) -> Option<&TargetInfo> {
        self.targets
            .iter()
            .find(|t| t.target == target && t.width > 0 && t.height > 0)
    }

    /// The index of the stable object id `object` for this frame: what a feature writes into the
    /// [`SceneObjectIds`](crate::SceneObjectIds) target for an object it draws (DECISIONS.md #57).
    /// Indices start at 1, are shared by every feature and used again when objects are gone; 0
    /// (also for `object == 0`) means "nothing". Data that stays on the device needs
    /// [`hold_object_index`](Self::hold_object_index). [`Renderer::pick`](crate::Renderer::pick)
    /// maps an index back to `object`; outlines register the objects they select to find the
    /// index drawn for them.
    pub fn object_index(&mut self, object: u64) -> u32 {
        self.objects.index(object)
    }

    /// As [`object_index`](Self::object_index), and the index stays the object's until
    /// [`release_object_index`](Self::release_object_index).
    pub fn hold_object_index(&mut self, object: u64) -> u32 {
        self.objects.hold(object)
    }

    /// Ends one [`hold_object_index`](Self::hold_object_index).
    pub fn release_object_index(&mut self, index: u32) {
        self.objects.release(index);
    }

    /// The resident objects (DECISIONS.md #74), [`OBJECT_SIZE`](crate::OBJECT_SIZE) bytes each:
    /// binding 1 of group 3. Every feature takes slots here and gives them back;
    /// `d3::DrawObject` of `pragma_renderer` does it for one mesh instance. The renderer uploads
    /// the changes after every feature prepared.
    pub fn objects(&mut self) -> &mut ResidentBuffer {
        self.residents
    }

    /// Uploads the changes of a resident buffer of the feature's own, counts them and feeds them
    /// into the capture hash. Call it once a frame, after the changes.
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`]; the changes stay for the next call.
    pub fn sync_resident(
        &mut self,
        table: &mut ResidentBuffer,
    ) -> Result<ResidentSync, RenderError> {
        let capture = &mut *self.capture;
        let done = table.sync(self.device, self.epoch, |at, bytes| {
            capture.u64(at);
            capture.bytes(bytes);
        })?;
        let counters = &mut self.report.counters;
        counters.upload_bytes = counters.upload_bytes.saturating_add(done.uploaded);
        Ok(done)
    }

    /// Puts an object at `position` in `frame` (the world when `None`) into a cell, and returns
    /// the cell's centre there: the object is uploaded relative to it and names the cell by its
    /// [`index`](Cell::index). `cell` is what the object holds; it changes only when the object
    /// crossed into another one.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for a position that is not finite or a frame without a place in
    /// the world, [`RenderError::LimitExceeded`] for too many cells. `cell` stays as it was.
    pub fn enter_cell(
        &mut self,
        cell: &mut Option<Cell>,
        frame: Option<SpatialFrameId>,
        position: DVec3,
    ) -> Result<DVec3, RenderError> {
        self.spatial.enter(cell, frame, position)
    }

    /// Gives up a cell from [`enter_cell`](Self::enter_cell).
    pub fn leave_cell(&mut self, cell: Cell) {
        self.spatial.leave(Some(cell));
    }

    /// The cells and the frames for tasks on the [pool](Self::pool).
    #[must_use]
    pub const fn places(&self) -> crate::Places<'_> {
        crate::Places(self.spatial)
    }

    /// The pose of `frame` in the world; `None` when it was removed, is in a circle or nested
    /// deeper than [`MAX_FRAME_DEPTH`](crate::MAX_FRAME_DEPTH).
    #[must_use]
    pub fn frame_pose(&self, frame: Option<SpatialFrameId>) -> Option<DIsometry3> {
        self.spatial.world_pose(frame)
    }

    /// Asks for the poses of this frame in the next one, for [`last_frame_pose`](Self::last_frame_pose). Ask in
    /// every frame: otherwise they are not kept.
    pub const fn keep_frame_poses(&mut self) {
        self.spatial.keep_poses();
    }

    /// The pose of a spatial frame in the world as it was in the frame before, to find how far something in it
    /// has moved: that of the world itself for `None`. `None` when it had no place there. Without
    /// [`keep_frame_poses`](Self::keep_frame_poses) in the frame before it is what it is now.
    #[must_use]
    pub fn last_frame_pose(&self, frame: Option<SpatialFrameId>) -> Option<DIsometry3> {
        self.spatial.last_world_pose(frame)
    }

    /// Whether the poses of the frame before were kept, and whether this frame's commands changed one.
    #[must_use]
    pub fn frame_poses_moved(&self) -> (bool, bool) {
        self.spatial.moved()
    }

    /// The frame and the centre of the cell with this [index](Cell::index), while an object is in
    /// it.
    #[must_use]
    pub fn cell_place(&self, index: u32) -> Option<(Option<SpatialFrameId>, DVec3)> {
        self.spatial.cell(index)
    }

    /// Counts the frames that gained or lost their place in the world, because they or one around
    /// them came or went. Give an earlier value to [`frames_changed`](Self::frames_changed).
    #[must_use]
    pub const fn frames_revision(&self) -> u64 {
        self.spatial.revision()
    }

    /// The frames that gained or lost their place in the world since `revision` (DECISIONS.md
    /// #82): objects in them, and in no others, may be drawable that were not, or the other way
    /// round. A frame may be there twice. `None` when that was too long ago: look at every object
    /// in a frame.
    #[must_use]
    pub fn frames_changed(&self, revision: u64) -> Option<&[SpatialFrameId]> {
        self.spatial.changes_since(revision)
    }

    /// Changes when the pose of any frame does.
    #[must_use]
    pub const fn poses_revision(&self) -> u64 {
        self.spatial.moves()
    }

    /// What `view` sees, to test bounds against (DECISIONS.md #78). It may be any view with a
    /// size: one of [`views`](Self::views), or a copy of one from an earlier frame.
    #[must_use]
    pub fn view_volume(&self, view: &ViewDesc) -> ViewVolume {
        ViewVolume::new(view, self.spatial.around(view))
    }

    /// `volume` in the axes of `frame` (the world when `None`): for many bounds in one frame.
    /// `None` when the frame, or that of the camera, has no place in the world: nothing in it is
    /// visible.
    #[must_use]
    pub fn volume_in(
        &self,
        volume: &ViewVolume,
        frame: Option<SpatialFrameId>,
    ) -> Option<FrameVolume> {
        let seen = self.spatial.see(frame, &volume.around)?;
        Some(FrameVolume::new(volume, seen.rotation, seen.camera))
    }

    /// Whether a view may see `bounds` in `frame` (the world when `None`): the test that the
    /// built-in objects get. Use [`view_volume`](Self::view_volume) for more than a few.
    #[must_use]
    pub fn sees(&self, view: ViewIndex, frame: Option<SpatialFrameId>, bounds: &DAabb) -> bool {
        self.views
            .get(view.0 as usize)
            .and_then(|view| self.volume_in(&self.view_volume(view), frame))
            .is_some_and(|volume| volume.test(bounds) != Containment::Outside)
    }

    /// Lists the objects of draws in `view` and returns their range of instances: a draw of a part
    /// of it with [`PassContext::instance_bind_group`](crate::PassContext::instance_bind_group), in
    /// that view, draws those objects. The view's table gets the cells that its lists name, so a
    /// list works in no other view (DECISIONS.md #79).
    ///
    /// # Errors
    ///
    /// As [`Ring::alloc`] for a [`Table`](crate::RingUse::Table).
    pub fn list_objects(
        &mut self,
        view: ViewIndex,
        objects: &[Listed],
    ) -> Result<std::ops::Range<u32>, RenderError> {
        let mut list = smallvec::SmallVec::<[[u32; 2]; 16]>::new();
        for object in objects {
            list.push([object.slot, self.view_cells.row(view, object.cell)?]);
        }
        self.ring.write_list(&list, 0)
    }

    /// Adds rows for `cells` to the table of `view`, in their order, and returns the first row:
    /// for lists written with [`Ring::write_list`].
    ///
    /// # Errors
    ///
    /// [`RenderError::OutOfMemory`].
    pub fn add_cells(&mut self, view: ViewIndex, cells: &[u32]) -> Result<u32, RenderError> {
        self.view_cells.add(view, cells)
    }

    /// Writes what shaders need of a view that is not one of the frame's, for the passes of
    /// [`build_frame`](RenderFeature::build_frame): its uniform, and a table with a row for each of
    /// `cells`, which lists written with [`Ring::write_list`] count from 0. Bind it with
    /// [`PassContext::view_bind_group_at`](crate::PassContext::view_bind_group_at), in this frame.
    ///
    /// # Errors
    ///
    /// [`RenderError::LimitExceeded`] and [`RenderError::OutOfMemory`] when the ring has no room.
    pub fn write_view(
        &mut self,
        view: &ViewDesc,
        cells: &[u32],
    ) -> Result<OffscreenView, RenderError> {
        let size = cells.len().saturating_mul(crate::spatial::CELL_BYTES);
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        let (table, bytes) = self.ring.alloc(size, crate::RingUse::Table)?;
        self.spatial.write_table(view, cells, bytes);
        let uniform = crate::view::view_uniform(view, self.input, table.offset / 16);
        let uniform = self.ring.write(&uniform, crate::RingUse::Uniform)?;
        Ok(OffscreenView(uniform.offset))
    }

    /// Grows when an object slot or a cell is given back: content that a limit kept out may fit
    /// now.
    #[must_use]
    pub const fn vacancies(&self) -> u64 {
        self.spatial
            .removals()
            .wrapping_add(self.residents.removals())
    }

    /// Reports that `setting` does nothing for `camera`, for want of what it `needs`:
    /// [`RenderWarning::SettingIgnored`]. Say it once, not in every frame.
    pub fn setting_ignored(
        &mut self,
        setting: &'static str,
        camera: crate::RawId,
        needs: crate::SettingNeeds,
    ) {
        self.report.warn(RenderWarning::SettingIgnored {
            setting,
            camera,
            needs,
        });
    }

    /// Reports `count` things of a `kind` that are left out because of `error`.
    pub fn skipped(&mut self, kind: &'static str, count: u32, error: RenderError) {
        if count > 0 {
            self.report
                .warn(RenderWarning::ContentSkipped { kind, count, error });
        }
    }

    /// The highest object index so far.
    #[must_use]
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Adds a view to the frame; every feature's `build` is called for it. Views of targets
    /// that do not exist or are minimized are dropped (`None`). It has 1 sample or 4, a resolution within its limits, and
    /// smooths over time only with an [identity](ViewDesc::with_identity): what asks for anything else gets the nearest,
    /// and a [`SettingIgnored`](RenderWarning::SettingIgnored) says so once for the feature.
    pub fn add_view(&mut self, mut view: ViewDesc) -> Option<ViewIndex> {
        let size = self.target_size(view.target())?;
        let index = ViewIndex(u32::try_from(self.views.len()).ok()?);
        self.tell_view(&view);
        if view.samples() != 4 || !self.finish.can_resolve() {
            view = view.with_samples(1);
        }
        if view.is_overlay() || view.is_temporal() {
            view = view.with_samples(1);
        }
        if !self.finish.can_rescale() || view.is_overlay() {
            view = view.with_resolution(crate::RenderResolution::Native);
        }
        view = view.with_anti_aliasing(match view.anti_aliasing() {
            _ if view.is_overlay() => crate::AntiAliasing::Off,
            crate::AntiAliasing::Temporal if view.identity().is_none() => crate::AntiAliasing::Off,
            mode => mode,
        });
        let scale = self.input.resolution_scale();
        let scale = scale.map(crate::ResolutionScale::get);
        view.resolve(index, size, scale, self.input.frame());
        if view.extent().0 == 0 || view.extent().1 == 0 || self.views.try_reserve(1).is_err() {
            return None;
        }
        self.views.push(view);
        Some(index)
    }

    /// Says once for the feature what a view of it cannot have, whatever the device.
    fn tell_view(&mut self, view: &ViewDesc) {
        let temporal = view.anti_aliasing() == crate::AntiAliasing::Temporal;
        let wrong = [
            (
                !matches!(view.samples(), 1 | 4),
                "ViewDesc::samples",
                crate::SettingNeeds::Range,
            ),
            (
                view.resolution().validate().is_err(),
                "ViewDesc::resolution",
                crate::SettingNeeds::Range,
            ),
            (
                temporal && view.identity().is_none(),
                "ViewDesc::anti_aliasing",
                crate::SettingNeeds::Identity,
            ),
        ];
        for (_, setting, needs) in wrong.into_iter().filter(|(wrong, ..)| *wrong) {
            let of = (self.feature, setting);
            if self.told.contains(&of) || self.told.try_reserve(1).is_err() {
                continue;
            }
            self.told.push(of);
            let camera = view
                .identity()
                .map_or(crate::RawId::INVALID, |(id, _)| crate::RawId::from_bits(id));
            self.setting_ignored(setting, camera, needs);
        }
    }

    /// Adds a view that the feature draws for itself, with `size` pixels: what a mirror or a probe sees. It is
    /// on no target, so the one of `view` says nothing, and it has one sample, no object ids and nothing that
    /// comes after the scene. It is drawn before all other views and after
    /// [`build_frame`](RenderFeature::build_frame). Only the feature itself builds it, and those that are part
    /// of the scene ([`RenderFeature::in_captures`]), all stages of the scene and not
    /// [`build`](RenderFeature::build). In [`BuildStage::AfterScene`](crate::BuildStage::AfterScene) the
    /// feature takes the picture from [`SceneColor`](crate::SceneColor), or nothing of it is drawn.
    ///
    /// `None` without pixels or memory. Add it after the views of cameras, whose numbers then stay.
    pub fn add_capture(&mut self, view: ViewDesc, size: (u32, u32)) -> Option<ViewIndex> {
        let index = ViewIndex(u32::try_from(self.views.len()).ok()?);
        let mut view = view
            .with_samples(1)
            .with_object_ids(false)
            .with_overlay(false)
            .with_auto_exposure(None)
            .with_anti_aliasing(crate::AntiAliasing::Off)
            .with_resolution(crate::RenderResolution::Native);
        view.owner = Some(self.feature);
        view.resolve(index, size, None, self.input.frame());
        if view.extent().0 == 0 || view.extent().1 == 0 || self.views.try_reserve(1).is_err() {
            return None;
        }
        self.views.push(view);
        Some(index)
    }

    /// The same view in the frame before, for what goes on from there: `None` without an
    /// [identity](ViewDesc::with_identity), when the camera was not there or was cut, and when the view has
    /// another size. Its [origin](ViewDesc::origin) is that in the world of the frame before. The device may still have lost what was drawn then.
    #[must_use]
    pub fn last_view(&self, view: &ViewDesc) -> Option<&ViewDesc> {
        let identity = view.identity()?;
        self.last_views
            .iter()
            .find(|last| last.identity() == Some(identity) && last.extent() == view.extent())
    }

    /// What a view with `wanted` can have in this frame (DECISIONS.md #130). The first call starts to
    /// compile what it takes, on `executor`: until that is there, and without an executor, it is not
    /// ready. Call it in every frame. A mode that the device lacks is reported once and becomes a lower
    /// one.
    ///
    /// # Errors
    ///
    /// Only a lost device.
    pub fn anti_aliasing(
        &mut self,
        wanted: crate::AntiAliasing,
        executor: Option<&pragma_rhi::pragma_core::tasks::Executor>,
    ) -> Result<crate::AntiAliasingState, RenderError> {
        let smooths = self.smooths;
        let (finish, mut maker) = self.maker();
        finish.samples(&mut maker, executor, wanted, smooths)
    }

    /// Takes the several samples of a view that was added away again: for a feature that finds out later
    /// that it has no pipelines for them.
    pub fn use_one_sample(&mut self, view: ViewIndex) {
        if let Some(view) = self.views.get_mut(view.0 as usize) {
            *view = view.with_samples(1);
        }
    }

    /// Whether views can have another resolution for their scene in this frame (DECISIONS.md #131). As
    /// [`anti_aliasing`](Self::anti_aliasing) it compiles what it takes when it is first called.
    ///
    /// # Errors
    ///
    /// Only a lost device.
    pub fn scaling_ready(
        &mut self,
        executor: Option<&pragma_rhi::pragma_core::tasks::Executor>,
    ) -> Result<bool, RenderError> {
        let (finish, mut maker) = self.maker();
        finish.scaling(&mut maker, executor)
    }

    fn maker(&mut self) -> (&mut crate::finish::Finish, crate::finish::Maker<'_>) {
        let maker = crate::finish::Maker {
            device: self.device,
            shaders: self.shaders,
            layouts: self.layouts,
            runtime: &mut self.pipelines.runtime,
            module: self.any_module,
            report: self.report,
        };
        (self.finish, maker)
    }

    /// Whether `view` may have an object-id target in this frame: it [asks](ViewDesc::with_object_ids)
    /// for one, or a [pick](crate::Renderer::pick) waits. For pipelines that nothing else needs.
    #[must_use]
    pub const fn may_have_object_ids(&self, view: &ViewDesc) -> bool {
        self.picking && !view.is_capture() || view.object_ids()
    }

    /// The frame's views so far.
    #[must_use]
    pub fn views(&self) -> &[ViewDesc] {
        self.views
    }

    /// The frame's counters, to add this feature's draws and instances.
    pub fn counters(&mut self) -> &mut FrameCounters {
        &mut self.report.counters
    }

    /// Reports a degradation.
    pub fn warn(&mut self, message: impl Into<String>) {
        let feature = self.feature;
        self.report.warn(RenderWarning::Feature {
            feature,
            message: message.into(),
        });
    }

    /// Feeds bytes that define the frame (the feature's draw stream) into its capture hash.
    pub fn capture(&mut self, bytes: &[u8]) {
        self.capture.bytes(bytes);
    }
}
