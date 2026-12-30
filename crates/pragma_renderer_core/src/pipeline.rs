//! Device-local pipeline recipes. Only the render thread installs completed jobs.

use crate::later::{Later, is_overloaded, passes};
use crate::modules::ShaderModules;
use crate::{FrameReport, RenderError, RenderWarning, ShaderDef, ShaderLibrary};
use pragma_rhi::{
    ColorTargetState, ComputePipeline, ComputePipelineDescriptor, DepthStencilState, Device,
    FragmentState, MultisampleState, PendingComputePipeline, PendingRenderPipeline, PipelineLayout,
    PrimitiveState, RenderPipeline, RenderPipelineDescriptor, RhiError, ShaderModule,
    VertexAttribute, VertexBufferLayout, VertexState, VertexStepMode, pragma_core::tasks::Executor,
};
#[cfg(feature = "hot-reload")]
use {crate::later::Task, crate::shader::Compiled, pragma_rhi::ResourceKind};

/// The most pipelines a renderer registers: what `pragma_rhi` keeps alive on one device
/// (migration L-15). The device counts those made outside of the registry too.
const MAX_PIPELINES: usize = 8192;
/// The most pipelines of one shader root: more is a permutation explosion (DECISIONS.md #16).
const MAX_VARIANTS: usize = 512;

/// A registered structural variant in the current renderer.
///
/// ```
/// # fn keys(r:&pragma_renderer_core::Renderer) {
/// for key in r.pipeline_keys() { println!("{key:?}"); }
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PipelineKey(pub(crate) usize);

/// Loading-screen progress. During a reload, pending entries still have an old pipeline.
///
/// ```
/// # fn done(p:pragma_renderer_core::PrewarmProgress)->bool {
/// p.pending == 0 && p.failed == 0
/// # }
/// ```
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PrewarmProgress {
    /// Installed entries.
    pub ready: usize,
    /// Unfinished or deferred entries.
    pub pending: usize,
    /// Of the `pending`, those that nobody has begun: they come when something asks for them, and no waiting
    /// brings them.
    pub cold: usize,
    /// Failed entries without a usable previous pipeline.
    pub failed: usize,
}

/// A pipeline that is not there yet, and what it waits for: see
/// [`Renderer::pending_pipelines`](crate::Renderer::pending_pipelines).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PendingPipeline {
    /// Its key; `None` for one that was asked for while the program runs, as those of material types.
    pub key: Option<PipelineKey>,
    /// The root of its shader, or the name of its code.
    pub shader: String,
    /// How far it is.
    pub stage: PipelineStage,
}

/// How far a pipeline is that is not there yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PipelineStage {
    /// Nobody has begun it.
    Cold,
    /// It has no place in the queue of the executor yet.
    Queued,
    /// The executor is to check its shader module.
    Module,
    /// The executor is to compile it.
    Pipeline,
    /// It is there and waits for the others of a hot reload.
    Reload,
    /// The device had no memory for it. It is tried again.
    Memory,
}

/// How a render pipeline is made, whatever module it is made from.
#[derive(Debug, PartialEq)]
pub(crate) struct RenderRecipe {
    label: String,
    layout: PipelineLayout,
    vertex: Option<String>,
    buffers: Vec<(u64, VertexStepMode, Vec<VertexAttribute>)>,
    primitive: PrimitiveState,
    depth: Option<DepthStencilState>,
    samples: MultisampleState,
    fragment: Option<(Option<String>, Vec<Option<ColorTargetState>>)>,
}

impl RenderRecipe {
    pub(crate) fn new(
        label: &str,
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<Self, RenderError> {
        if desc
            .fragment
            .as_ref()
            .is_some_and(|f| f.module != desc.vertex.module)
        {
            return Err(RenderError::invalid(
                "pipeline",
                "combine shader stages in one module",
            ));
        }
        Ok(Self {
            label: label.to_owned(),
            layout: desc.layout,
            vertex: desc.vertex.entry_point.map(str::to_owned),
            buffers: desc
                .vertex
                .buffers
                .iter()
                .map(|b| (b.array_stride, b.step_mode, b.attributes.to_vec()))
                .collect(),
            primitive: desc.primitive,
            depth: desc.depth_stencil,
            samples: desc.multisample,
            fragment: desc
                .fragment
                .as_ref()
                .map(|f| (f.entry_point.map(str::to_owned), f.targets.to_vec())),
        })
    }

    pub(crate) fn start(
        &self,
        device: &mut Device,
        module: ShaderModule,
        executor: &Executor,
    ) -> Result<PendingRenderPipeline, RenderError> {
        self.describe(module, |desc| {
            Ok(device.compile_render_pipeline(desc, executor)?)
        })
    }

    /// Compiles it on this thread.
    pub(crate) fn make(
        &self,
        device: &mut Device,
        module: ShaderModule,
    ) -> Result<RenderPipeline, RenderError> {
        self.describe(module, |desc| Ok(device.create_render_pipeline(desc)?))
    }

    /// Calls `f` with the descriptor over `module`.
    fn describe<T>(
        &self,
        module: ShaderModule,
        f: impl FnOnce(&RenderPipelineDescriptor<'_>) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let buffers: Vec<_> = self
            .buffers
            .iter()
            .map(|(stride, step, attrs)| VertexBufferLayout {
                array_stride: *stride,
                step_mode: *step,
                attributes: attrs,
            })
            .collect();
        f(&RenderPipelineDescriptor {
            label: Some(&self.label),
            layout: self.layout,
            vertex: VertexState {
                module,
                entry_point: self.vertex.as_deref(),
                buffers: &buffers,
            },
            primitive: self.primitive,
            depth_stencil: self.depth,
            multisample: self.samples,
            fragment: self
                .fragment
                .as_ref()
                .map(|(entry, targets)| FragmentState {
                    module,
                    entry_point: entry.as_deref(),
                    targets,
                }),
        })
    }
}

#[derive(Debug, PartialEq)]
enum Stages {
    Render(RenderRecipe),
    Compute {
        layout: PipelineLayout,
        entry: Option<String>,
    },
}

#[derive(Debug, PartialEq)]
struct Recipe {
    root: String,
    defs: Vec<(String, ShaderDef)>,
    stages: Stages,
}

impl Recipe {
    fn compute<'a>(
        &'a self,
        layout: PipelineLayout,
        entry: Option<&'a str>,
        module: ShaderModule,
    ) -> ComputePipelineDescriptor<'a> {
        ComputePipelineDescriptor {
            label: Some(&self.root),
            layout,
            module,
            entry_point: entry,
        }
    }

    fn start(
        &self,
        device: &mut Device,
        module: ShaderModule,
        executor: &Executor,
    ) -> Result<Pending, RenderError> {
        Ok(match &self.stages {
            Stages::Render(recipe) => {
                Pending::Render(Box::new(recipe.start(device, module, executor)?))
            }
            Stages::Compute { layout, entry } => {
                let desc = self.compute(*layout, entry.as_deref(), module);
                Pending::Compute(Box::new(device.compile_compute_pipeline(&desc, executor)?))
            }
        })
    }

    fn make(&self, device: &mut Device, module: ShaderModule) -> Result<Made, RenderError> {
        Ok(match &self.stages {
            Stages::Render(recipe) => Made::Render(recipe.make(device, module)?),
            Stages::Compute { layout, entry } => {
                let desc = self.compute(*layout, entry.as_deref(), module);
                Made::Compute(device.create_compute_pipeline(&desc)?)
            }
        })
    }
}

/// A pipeline of either kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Made {
    Render(RenderPipeline),
    Compute(ComputePipeline),
}

impl Made {
    const fn render(self) -> Option<RenderPipeline> {
        match self {
            Self::Render(pipeline) => Some(pipeline),
            Self::Compute(_) => None,
        }
    }

    const fn compute(self) -> Option<ComputePipeline> {
        match self {
            Self::Render(_) => None,
            Self::Compute(pipeline) => Some(pipeline),
        }
    }

    fn destroy(self, device: &mut Device) -> Result<(), RhiError> {
        match self {
            Self::Render(pipeline) => device.destroy_render_pipeline(pipeline),
            Self::Compute(pipeline) => device.destroy_compute_pipeline(pipeline),
        }
    }
}

/// One that compiles.
#[derive(Debug)]
enum Pending {
    /// Its module is still checked; then it goes on there.
    Module(Executor),
    Render(Box<PendingRenderPipeline>),
    Compute(Box<PendingComputePipeline>),
}

impl Pending {
    fn poll(&mut self, device: &mut Device) -> Option<Result<Made, RhiError>> {
        Some(match self {
            Self::Module(_) => return None,
            Self::Render(job) => device.poll_render_pipeline(job)?.map(Made::Render),
            Self::Compute(job) => device.poll_compute_pipeline(job)?.map(Made::Compute),
        })
    }
}

#[derive(Debug)]
struct Entry {
    recipe: Recipe,
    original: Option<RenderPipeline>,
    active: Option<Made>,
    pending: Option<Pending>,
    staged: Option<Made>,
    failed: bool,
    /// It failed as there was no memory, and is tried again then, on the executor that it was on.
    later: Option<Later>,
    executor: Option<Executor>,
    /// See [`PipelineCache::retire`].
    retired: bool,
}

impl Entry {
    /// Whether [`PipelineCache::prewarm`] would compile it.
    fn cold(&self) -> bool {
        self.active.is_none() && self.pending.is_none() && !self.retired
    }

    /// Notes that it cannot be made, for now or for good. Whether that is worth a word: not when it was tried again.
    fn fail(&mut self, error: &RenderError) -> bool {
        self.failed = self.active.is_none() && !self.retired;
        let before = self.later.take();
        if self.failed && passes(error) {
            self.later = Some(Later::after(before));
            return before.is_none();
        }
        true
    }

    /// How far it is, while there is none.
    fn stage(&self) -> Option<PipelineStage> {
        Some(match &self.pending {
            Some(Pending::Module(_)) => PipelineStage::Module,
            Some(_) => PipelineStage::Pipeline,
            None if self.staged.is_some() => PipelineStage::Reload,
            None if self.active.is_some() || self.retired => return None,
            None if self.later.is_some() => PipelineStage::Memory,
            None if self.failed => return None,
            None => PipelineStage::Cold,
        })
    }

    fn begin(&mut self, executor: &Executor) {
        self.pending = Some(Pending::Module(executor.clone()));
        self.executor = Some(executor.clone());
    }

    fn arrived(&mut self, made: Made) {
        self.active = Some(made);
        (self.failed, self.later) = (false, None);
    }

    /// Goes on with what compiles, and has the result once: `None` while there is none. With `now` there is one if
    /// anything was pending: what the executor does not have ready is made on this thread, and its job is dropped.
    /// The executor's threads belong to the program and may be at work on something else without end
    /// (DECISIONS.md #247). One that has begun is not compiled twice: the device shares its result (DECISIONS.md #263).
    fn arrive(
        &mut self,
        device: &mut Device,
        modules: &mut ShaderModules,
        lib: &ShaderLibrary,
        now: bool,
    ) -> Option<Result<Made, RenderError>> {
        let pending = self.pending.as_mut()?;
        if let Some(result) = pending.poll(device) {
            self.pending = None;
            return Some(result.map_err(RenderError::from));
        }
        let executor = match pending {
            Pending::Module(executor) => Some(&*executor),
            _ if now => None,
            _ => return None,
        };
        let executor = executor.filter(|_| !now);
        let (root, defs) = (&self.recipe.root, &self.recipe.defs);
        let module = modules.get(device, lib, root, defs, executor)?;
        if module.is_ok() && executor.is_some() && modules.full {
            return None;
        }
        let started = module.and_then(|module| match executor {
            Some(executor) => self.recipe.start(device, module, executor).map(Err),
            None => self.recipe.make(device, module).map(Ok),
        });
        match started {
            Ok(Ok(made)) => {
                self.pending = None;
                Some(Ok(made))
            }
            // The device may have it already, or the executor did not take it.
            Ok(Err(mut job)) => match job.poll(device) {
                Some(Err(error)) if is_overloaded(&error) => {
                    modules.full = true;
                    None
                }
                Some(result) => {
                    self.pending = None;
                    Some(result.map_err(RenderError::from))
                }
                None => {
                    self.pending = Some(job);
                    None
                }
            },
            Err(error) => {
                self.pending = None;
                Some(Err(error))
            }
        }
    }
}

/// A hot reload before its SPIR-V is there.
#[cfg(feature = "hot-reload")]
#[derive(Debug)]
struct Compiling {
    /// The library with the new source; its dependents are still the old SPIR-V.
    library: ShaderLibrary,
    job: Task<Result<Vec<Compiled>, crate::ShaderError>>,
}

/// The render and compute pipelines of a renderer. Register recipes during feature initialization.
/// All stages must use the named module. Do not destroy returned handles.
///
/// ```
/// # fn count(cx:&mut pragma_renderer_core::InitContext<'_>){
/// let (_,cache)=cx.pipeline_parts();
/// assert!(cache.variants("unregistered")==0);
/// # }
/// ```
#[derive(Debug, Default)]
pub struct PipelineCache {
    entries: Vec<Entry>,
    pub(crate) modules: ShaderModules,
    pub(crate) runtime: crate::runtime::RuntimePipelines,
    /// A reload whose sources are with the compiler.
    #[cfg(feature = "hot-reload")]
    compiling: Option<Compiling>,
    /// A reload whose pipelines are being built.
    candidate: Option<ShaderLibrary>,
    diagnostic: Option<RenderError>,
    watch: Watch,
}

/// The frames and the seconds after which pipelines that do not get on are worth a word.
const STILL_FRAMES: u32 = 300;
const STILL_SECONDS: f32 = 10.0;

/// How long nothing got on.
#[derive(Debug, Default)]
struct Watch {
    /// How many wait for their module, how many for themselves, and how many run-time ones.
    last: (u32, u32, usize),
    frames: u32,
    seconds: f32,
    said: bool,
}

/// Whether a pipeline of the variant compiles or may still be asked for.
fn needed(entries: &[Entry], root: &str, defs: &[(String, ShaderDef)]) -> bool {
    entries.iter().any(|e| {
        (e.pending.is_some() || (e.cold() && !e.failed))
            && e.recipe.root == root
            && e.recipe.defs == defs
    })
}

impl PipelineCache {
    /// Number of distinct render states registered for a material shader.
    #[must_use]
    pub fn variants(&self, root: &str) -> usize {
        self.entries
            .iter()
            .filter(|e| e.recipe.root == root)
            .count()
    }

    /// Registers a cold variant for [`crate::Renderer::prewarm`]: at most 8192 in all, the
    /// number of render pipelines a device keeps alive, and 512 of one shader root.
    ///
    /// # Errors
    /// Invalid stage combination, duplicate definitions or capacity exhausted.
    pub fn register(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<PipelineKey, RenderError> {
        self.add(Recipe {
            root: root.to_owned(),
            defs: crate::shader::sorted_defs(defs)?,
            stages: Stages::Render(RenderRecipe::new(root, desc)?),
        })
    }

    /// As [`register`](Self::register), for the compute pipeline of the entry point `entry`; `None` for the
    /// only one of `root`. Prewarm, hot reload and recordings treat it like the others, and the limits count
    /// both together.
    ///
    /// # Errors
    /// Duplicate definitions or capacity exhausted.
    pub fn register_compute(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        layout: PipelineLayout,
        entry: Option<&str>,
    ) -> Result<PipelineKey, RenderError> {
        self.add(Recipe {
            root: root.to_owned(),
            defs: crate::shader::sorted_defs(defs)?,
            stages: Stages::Compute {
                layout,
                entry: entry.map(str::to_owned),
            },
        })
    }

    fn add(&mut self, recipe: Recipe) -> Result<PipelineKey, RenderError> {
        if let Some(i) = self.entries.iter().position(|e| e.recipe == recipe) {
            if let Some(e) = self.entries.get_mut(i) {
                e.retired = false;
            }
            return Ok(PipelineKey(i));
        }
        if self.entries.len() >= MAX_PIPELINES || self.variants(&recipe.root) >= MAX_VARIANTS {
            return Err(RenderError::invalid("pipeline", "variant budget exceeded"));
        }
        self.entries
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let key = PipelineKey(self.entries.len());
        self.entries.push(Entry {
            recipe,
            original: None,
            active: None,
            pending: None,
            staged: None,
            failed: false,
            later: None,
            executor: None,
            retired: false,
        });
        Ok(key)
    }

    /// Compiles a required startup pipeline and tracks it for transactional reload.
    ///
    /// # Errors
    /// Registration or device validation failed.
    pub fn startup(
        &mut self,
        device: &mut Device,
        root: &str,
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<RenderPipeline, RenderError> {
        self.startup_with(device, root, &[], desc)
    }

    /// As [`Self::startup`], for the variant of `root` with `defs`.
    ///
    /// # Errors
    /// Registration or device validation failed.
    pub fn startup_with(
        &mut self,
        device: &mut Device,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<RenderPipeline, RenderError> {
        let key = self.register(root, defs, desc)?;
        let entry = self
            .entries
            .get_mut(key.0)
            .ok_or(RenderError::invalid("pipeline", "missing registration"))?;
        if let Some(handle) = entry.original {
            return Ok(handle);
        }
        let handle = device.create_render_pipeline(desc)?;
        entry.original = Some(handle);
        entry.active = Some(Made::Render(handle));
        Ok(handle)
    }

    /// Destroys the pipeline of `key`, which nothing asks for any more, and compiles it no more. Its
    /// place in the registry stays, so other keys and recordings keep their meaning; it counts as
    /// ready. To register the same recipe again ends that. For features that give something up while
    /// the program runs; a [`startup`](Self::startup) pipeline cannot be retired.
    ///
    /// # Errors
    /// An unknown key, a startup pipeline or a lost device.
    pub fn retire(&mut self, device: &mut Device, key: PipelineKey) -> Result<(), RenderError> {
        let entry = self
            .entries
            .get_mut(key.0)
            .filter(|e| e.original.is_none())
            .ok_or(RenderError::invalid("pipeline", "cannot be retired"))?;
        entry.retired = true;
        entry.failed = false;
        // One that compiles goes when it arrives: a recording has that frame.
        if let Some(pipeline) = entry.active.take() {
            pipeline.destroy(device)?;
        }
        Ok(())
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = PipelineKey> {
        (0..self.entries.len()).map(PipelineKey)
    }

    pub(crate) fn current(&self, handle: RenderPipeline) -> RenderPipeline {
        self.entries
            .iter()
            .find(|e| e.original == Some(handle))
            .and_then(|e| e.active?.render())
            .unwrap_or(handle)
    }

    pub(crate) fn ready(&self, key: PipelineKey) -> Option<RenderPipeline> {
        self.entries.get(key.0)?.active?.render()
    }

    pub(crate) fn ready_compute(&self, key: PipelineKey) -> Option<ComputePipeline> {
        self.entries.get(key.0)?.active?.compute()
    }

    /// Compiles those of `keys` on this thread that are not there, also when a prewarm has begun them.
    /// A frame that compiles in a recording does so in its replay as well, so there is no event for it.
    pub(crate) fn require_compute<const N: usize>(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        keys: [PipelineKey; N],
        report: &mut FrameReport,
    ) -> Result<[ComputePipeline; N], RenderError> {
        self.finish_now(device, lib, keys, report)?;
        let reloading = self.reloading();
        let mut found = keys.map(|key| self.ready_compute(key));
        let missing = || {
            RenderError::invalid(
                "compute pipeline",
                if reloading {
                    "a shader is being reloaded"
                } else {
                    "it did not compile, or was given up"
                },
            )
        };
        if found.iter().any(Option::is_none) {
            return Err(missing());
        }
        let first = found.iter().flatten().next().copied();
        // Never `None` here: `N` is 0 or all of them are there.
        Ok(match first {
            Some(first) => std::array::from_fn(|at| {
                let found = found.get_mut(at).and_then(Option::take);
                found.unwrap_or(first)
            }),
            None => return Err(missing()),
        })
    }

    /// Compiles those of `keys` on this thread that are not there, also when they are on their way in the background.
    pub(crate) fn finish_now<const N: usize>(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        keys: [PipelineKey; N],
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        self.compile_now(device, lib, keys, report)?;
        let reloading = self.reloading();
        let mut arrived = false;
        for key in keys {
            let entry = self.entries.get_mut(key.0);
            // One that has a pipeline keeps it until its reload is through.
            let entry = entry.filter(|e| e.active.is_none() && !e.retired && !reloading);
            let made =
                entry.and_then(|e| Some((e.arrive(device, &mut self.modules, lib, true)?, e)));
            let Some((made, entry)) = made else {
                continue;
            };
            arrived = true;
            match made {
                Ok(made) => {
                    entry.arrived(made);
                    let done = &mut report.counters.pipeline_compiles;
                    *done = done.saturating_add(1);
                    let stalls = &mut report.counters.pipeline_stalls;
                    *stalls = stalls.saturating_add(1);
                }
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) => {
                    if entry.fail(&error) {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
            }
        }
        if arrived {
            self.release_unused(device)?;
        }
        Ok(())
    }

    /// How many are being compiled in the background.
    pub(crate) fn compiling(&self) -> usize {
        let registered = self.entries.iter().filter(|e| e.pending.is_some()).count();
        registered.saturating_add(self.runtime.waiting())
    }

    /// Those that are not there.
    pub(crate) fn pending(&self) -> impl Iterator<Item = PendingPipeline> {
        let registered = self.entries.iter().enumerate().filter_map(|(at, entry)| {
            let recipe = &entry.recipe;
            let mut stage = entry.stage()?;
            if stage == PipelineStage::Module && self.modules.waits(&recipe.root, &recipe.defs) {
                stage = PipelineStage::Queued;
            }
            Some(PendingPipeline {
                key: Some(PipelineKey(at)),
                shader: recipe.root.clone(),
                stage,
            })
        });
        registered.chain(self.runtime.pending())
    }

    /// Says once when what was begun does not get on, though nobody waits for it: the threads of the program may be at
    /// work on something else, or one of them hangs.
    pub(crate) fn watch(&mut self, delta: f32, report: &mut FrameReport) {
        let mut now = (0u32, 0u32, self.runtime.waiting());
        for entry in &self.entries {
            match entry.pending {
                Some(Pending::Module(_)) => now.0 = now.0.saturating_add(1),
                Some(_) => now.1 = now.1.saturating_add(1),
                None => {}
            }
        }
        let watch = &mut self.watch;
        if now != watch.last || now == (0, 0, 0) {
            *watch = Watch {
                last: now,
                ..Watch::default()
            };
            return;
        }
        watch.frames = watch.frames.saturating_add(1);
        watch.seconds += delta;
        if watch.said || watch.frames < STILL_FRAMES || watch.seconds < STILL_SECONDS {
            return;
        }
        watch.said = true;
        let begun =
            |of: &PendingPipeline| !matches!(of.stage, PipelineStage::Cold | PipelineStage::Memory);
        let waiting = self.pending().filter(begun).collect();
        report.warn(RenderWarning::PipelinesStalled { waiting });
    }

    pub(crate) fn progress(&self, keys: &[PipelineKey]) -> PrewarmProgress {
        let mut status = PrewarmProgress::default();
        for key in keys {
            match self.entries.get(key.0) {
                Some(e) if e.pending.is_some() || e.staged.is_some() => {
                    status.pending = status.pending.saturating_add(1)
                }
                Some(e) if e.active.is_some() || e.retired => {
                    status.ready = status.ready.saturating_add(1)
                }
                Some(e) if !e.failed => {
                    status.pending = status.pending.saturating_add(1);
                    status.cold = status.cold.saturating_add(1);
                }
                _ => status.failed = status.failed.saturating_add(1),
            }
        }
        status
    }

    pub(crate) fn prewarm(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        keys: &[PipelineKey],
        executor: &Executor,
    ) -> Result<PrewarmProgress, RenderError> {
        if self.reloading() {
            return Err(RenderError::invalid("pipeline", "reload in progress"));
        }
        let mut result = Ok(());
        for key in keys {
            let e = match self.entries.get_mut(key.0) {
                Some(e) if e.cold() => e,
                Some(_) => continue,
                None => {
                    result = Err(RenderError::invalid("pipeline", "unknown key"));
                    break;
                }
            };
            let (root, defs) = (&e.recipe.root, &e.recipe.defs);
            match self.modules.begin(device, lib, root, defs, executor) {
                Ok(()) => {
                    e.begin(executor);
                    e.failed = false;
                }
                Err(err) => {
                    e.fail(&err);
                    self.diagnostic = Some(err.clone());
                    result = Err(err);
                    break;
                }
            }
        }
        self.release_unused(device)?;
        result.map(|()| self.progress(keys))
    }

    /// Starts the cold ones of `keys` on `executor` for a frame that can do without them, and says whether all are
    /// there; one that failed counts as there, as nothing more will come. Their modules are checked on `executor`, too
    /// (DECISIONS.md #229).
    pub(crate) fn start(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        keys: impl IntoIterator<Item = PipelineKey>,
        executor: &Executor,
        report: &mut FrameReport,
    ) -> Result<bool, RenderError> {
        if self.reloading() {
            return Ok(false);
        }
        let mut there = true;
        for key in keys {
            let Some(e) = self.entries.get_mut(key.0) else {
                continue;
            };
            if e.active.is_some() || e.failed || e.retired {
                continue;
            }
            there = false;
            if e.pending.is_some() {
                continue;
            }
            let (root, defs) = (&e.recipe.root, &e.recipe.defs);
            match self.modules.begin(device, lib, root, defs, executor) {
                Ok(()) => e.begin(executor),
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) => {
                    if e.fail(&error) {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
            }
        }
        Ok(there)
    }

    /// Compiles the cold ones of `keys` on this thread. What fails is reported once and stays cold.
    pub(crate) fn compile_now(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        keys: impl IntoIterator<Item = PipelineKey>,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        // The pipelines would be of the old shaders.
        if self.reloading() {
            return Ok(());
        }
        let mut compiled = false;
        for key in keys {
            let Some(e) = self
                .entries
                .get_mut(key.0)
                .filter(|e| e.cold() && !e.failed)
            else {
                continue;
            };
            compiled = true;
            let (root, defs) = (&e.recipe.root, &e.recipe.defs);
            let made = self
                .modules
                .acquire(device, lib, root, defs, None)
                .and_then(|module| e.recipe.make(device, module));
            match made {
                Ok(handle) => {
                    e.arrived(handle);
                    let done = &mut report.counters.pipeline_compiles;
                    *done = done.saturating_add(1);
                    let stalls = &mut report.counters.pipeline_stalls;
                    *stalls = stalls.saturating_add(1);
                }
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) => {
                    if e.fail(&error) {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
            }
        }
        if compiled {
            self.release_unused(device)?;
        }
        Ok(())
    }

    /// Gives the modules back that no compiling and no cold pipeline needs. A pipeline that
    /// arrives after its module was destroyed would stay in the RHI's cache for good. The cold
    /// ones may be started over many frames of a loading screen.
    fn release_unused(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let entries = &self.entries;
        self.modules
            .release_all(device, None, |root, defs| !needed(entries, root, defs))
    }

    /// Gives back a feature's use of a module; it stays while pipelines wait for it.
    pub(crate) fn release_module(
        &mut self,
        device: &mut Device,
        module: ShaderModule,
        user: crate::modules::User,
    ) -> Result<(), RenderError> {
        let entries = &self.entries;
        self.modules.release(device, module, user, |root, defs| {
            needed(entries, root, defs)
        })
    }

    fn reloading(&self) -> bool {
        #[cfg(feature = "hot-reload")]
        if self.compiling.is_some() {
            return true;
        }
        self.candidate.is_some()
    }

    /// Sends the new source of `name` and the variants that depend on it to the compiler.
    #[cfg(feature = "hot-reload")]
    pub(crate) fn reload(
        &mut self,
        device: &Device,
        lib: &ShaderLibrary,
        compiler: &crate::SlangCompiler,
        name: &str,
        source: &str,
        executor: &Executor,
    ) -> Result<(), RenderError> {
        if self.reloading() || self.entries.iter().any(|e| e.pending.is_some()) {
            return Err(RenderError::invalid("pipeline", "compilation in progress"));
        }
        if !lib.contains(name) {
            return Err(crate::ShaderError::UnknownModule(name.to_owned()).into());
        }
        let variants: Vec<_> = lib
            .dependents(name)
            .map(|v| (v.root.clone(), v.defs.clone()))
            .collect();
        let dependent = |e: &&Entry| {
            variants
                .iter()
                .any(|(root, defs)| e.recipe.root == *root && e.recipe.defs == *defs)
        };
        let of = |compute: bool| {
            let entries = self.entries.iter().filter(dependent);
            let is = |e: &&Entry| matches!(e.recipe.stages, Stages::Compute { .. }) == compute;
            entries.filter(is).count()
        };
        let dependents = [
            (ResourceKind::RenderPipeline, of(false)),
            (ResourceKind::ComputePipeline, of(true)),
        ];
        if dependents.iter().all(|(_, count)| *count == 0) {
            return Err(RenderError::invalid(
                "shader",
                "no registered dependent pipelines",
            ));
        }
        // Old and new are alive together until all are there.
        let full = |(kind, count): &(ResourceKind, usize)| {
            device.live(*kind).saturating_add(*count) > MAX_PIPELINES
        };
        if dependents.iter().any(full) {
            return Err(RenderError::invalid(
                "pipeline",
                "no room for a second version of the dependent pipelines",
            ));
        }
        let mut library = lib.clone();
        library.override_module(name, source);
        let job = Task::new(executor, {
            let (compiler, library) = (compiler.clone(), library.clone());
            move || compiler.compile(&library, &variants, &Default::default())
        });
        self.compiling = Some(Compiling { library, job });
        Ok(())
    }

    /// Takes the compiler's result, when it is there or is to be there `now`, and starts the dependent pipelines.
    #[cfg(feature = "hot-reload")]
    fn compiled(&mut self, device: &mut Device, now: bool) -> Result<(), RenderError> {
        let Some(mut state) = self.compiling.take() else {
            return Ok(());
        };
        let executor = state.job.executor().clone();
        let result = if now {
            state.job.now()
        } else {
            match state.job.poll() {
                Some(result) => result,
                None => {
                    self.compiling = Some(state);
                    return Ok(());
                }
            }
        };
        let compiled = result.map_err(|e| crate::ShaderError::CompilerFailed {
            reason: e.to_string(),
        })??;
        let mut candidate = state.library;
        let keys: Vec<_> = compiled
            .iter()
            .map(|c| (c.root.clone(), c.defs.clone()))
            .collect();
        candidate.install(compiled);
        let jobs = self.start_dependents(device, &candidate, &keys, &executor);
        if jobs.is_err() {
            self.modules.release_all(device, None, |_, _| true)?;
        }
        for (i, job) in jobs? {
            if let Some(e) = self.entries.get_mut(i) {
                e.pending = Some(job);
            }
        }
        self.candidate = Some(candidate);
        Ok(())
    }

    /// Starts every registered pipeline of the variants `keys` with the shaders of `candidate`.
    /// The modules stay until the reload ends.
    #[cfg(feature = "hot-reload")]
    fn start_dependents(
        &mut self,
        device: &mut Device,
        candidate: &ShaderLibrary,
        keys: &[(String, crate::shader::Defs)],
        executor: &Executor,
    ) -> Result<Vec<(usize, Pending)>, RenderError> {
        let mut jobs = Vec::new();
        for (root, defs) in keys {
            let of = |e: &Entry| !e.retired && e.recipe.root == *root && e.recipe.defs == *defs;
            let mut any = false;
            for (i, _) in self.entries.iter().enumerate().filter(|(_, e)| of(e)) {
                any = true;
                jobs.push((i, Pending::Module(executor.clone())));
            }
            if any {
                self.modules
                    .begin(device, candidate, root, defs, executor)?;
            } else {
                // The device's validation, also for a variant without a registered pipeline.
                self.modules.acquire(device, candidate, root, defs, None)?;
            }
        }
        Ok(jobs)
    }

    /// Tries again what found no memory, when its time has come.
    fn go_on(&mut self, device: &mut Device, lib: &ShaderLibrary, report: &mut FrameReport) {
        if self.reloading() {
            return;
        }
        for e in &mut self.entries {
            if !e.failed || !e.later.as_mut().is_some_and(Later::tick) {
                continue;
            }
            // Without an executor it is cold: who asks for it makes it.
            e.failed = false;
            let Some(executor) = e.executor.clone() else {
                continue;
            };
            let (root, defs) = (&e.recipe.root, &e.recipe.defs);
            match self.modules.begin(device, lib, root, defs, &executor) {
                Ok(()) => e.begin(&executor),
                Err(error) => {
                    if e.fail(&error) {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
            }
        }
    }

    /// There may be memory for what found none.
    pub(crate) fn hurry(&mut self) {
        let waiting = self.entries.iter_mut();
        waiting.for_each(|e| e.later.iter_mut().for_each(Later::hurry));
        self.runtime.hurry();
    }

    pub(crate) fn poll(
        &mut self,
        device: &mut Device,
        lib: &mut ShaderLibrary,
        report: &mut FrameReport,
        recording: Option<&mut crate::FrameRecorder>,
        replay: Option<&crate::RecordedFrame>,
    ) -> Result<(), RenderError> {
        if let Some(error) = self.diagnostic.take() {
            report.warn(RenderWarning::PipelineFailed { error });
        }
        // A replay waits: the frame of the recorded pipeline events must find the jobs started.
        #[cfg(feature = "hot-reload")]
        match self.compiled(device, replay.is_some()) {
            Ok(()) => {}
            Err(error) if error.is_device_lost() => return Err(error),
            Err(error) => report.warn(RenderWarning::PipelineFailed { error }),
        }
        self.modules.full = false;
        self.go_on(device, lib, report);
        let mut rollback = false;
        let mut arrived = false;
        let mut recording = recording;
        for (index, e) in self.entries.iter_mut().enumerate() {
            let key = index as u32;
            // A replay has what came in the recorded frame, and nothing else.
            let now = replay.is_some();
            if replay.is_some_and(|r| !r.events.contains(&crate::ReplayEvent::Pipeline(key))) {
                continue;
            }
            let shaders = self.candidate.as_ref().unwrap_or(lib);
            let Some(result) = e.arrive(device, &mut self.modules, shaders, now) else {
                continue;
            };
            arrived = true;
            let retired = e.retired;
            if let Some(record) = recording.as_deref_mut() {
                record.events.push(crate::ReplayEvent::Pipeline(key));
            }
            match result {
                Ok(handle) => {
                    report.counters.pipeline_compiles =
                        report.counters.pipeline_compiles.saturating_add(1);
                    if retired {
                        handle.destroy(device)?;
                    } else if self.candidate.is_some() {
                        e.staged = Some(handle);
                    } else {
                        e.arrived(handle);
                    }
                }
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) if self.candidate.is_some() => {
                    // Of the new shaders. What it is with the old ones stays, also where they were never compiled.
                    report.warn(RenderWarning::PipelineFailed { error });
                    rollback = true;
                }
                Err(error) => {
                    if e.fail(&error) {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
            }
        }
        if self.candidate.is_some()
            && (rollback || self.entries.iter().all(|e| e.pending.is_none()))
        {
            if let Some(candidate) = self.candidate.take()
                && !rollback
            {
                *lib = candidate;
                lib.revision = lib.revision.wrapping_add(1);
            }
            for e in &mut self.entries {
                e.pending = None;
                if let Some(staged) = e.staged.take() {
                    if rollback || e.retired {
                        staged.destroy(device)?;
                    } else {
                        let old = e.active.take();
                        e.arrived(staged);
                        if let Some(old) = old {
                            old.destroy(device)?;
                        }
                    }
                }
            }
            self.modules.release_all(device, None, |_, _| true)?;
        } else if arrived && self.candidate.is_none() {
            self.release_unused(device)?;
        }
        Ok(())
    }

    #[cfg(feature = "hot-reload")]
    pub(crate) fn diagnostic(&mut self, error: RenderError) {
        self.diagnostic = Some(error);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use pragma_rhi::{
        BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, BufferBindingType, Instance,
        InstanceDescriptor, PipelineLayoutDescriptor, ShaderStages, TextureSampleType,
        TextureViewDimension,
    };

    /// A moment without memory costs a second, not the pipeline.
    #[test]
    fn what_found_no_memory_is_tried_again() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut device = adapter.request_device(&Default::default()).unwrap();
        let mut library = ShaderLibrary::new();
        let mut cache = PipelineCache::default();
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty,
        };
        let texture = BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: false },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let buffer = BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: std::num::NonZeroU64::new(4),
        };
        let mut group = |entries: &[_]| {
            let desc = BindGroupLayoutDescriptor {
                label: None,
                entries,
            };
            device.create_bind_group_layout(&desc).unwrap()
        };
        let groups = [group(&[]), group(&[entry(0, texture), entry(1, buffer)])];
        let layout = PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &groups,
        };
        let layout = device.create_pipeline_layout(&layout).unwrap();
        let entry = Some("rgba");
        let key = cache.register_compute("pragma::mips", &[], layout, entry);
        let key = key.unwrap();
        let mut report = FrameReport::new(0);
        let entry = cache.entries.get_mut(key.0).unwrap();
        // The first time is worth a word, the next ones are not.
        assert!(entry.fail(&RenderError::out_of_memory(1)));
        assert!(!entry.fail(&RenderError::out_of_memory(1)));
        assert_eq!(cache.progress(&[key]).failed, 1);
        let mut frames = 0;
        while cache.progress(&[key]).failed == 1 && frames < 200 {
            frames += 1;
            cache
                .poll(&mut device, &mut library, &mut report, None, None)
                .unwrap();
            cache
                .finish_now(&mut device, &library, [key], &mut report)
                .unwrap();
        }
        assert_eq!(report.warnings, []);
        assert_eq!((frames, cache.progress(&[key]).ready), (120, 1));

        // With room it does not wait, and a real error is one for good.
        let entry = cache.entries.get_mut(key.0).unwrap();
        (entry.active, entry.later) = (None, None);
        entry.fail(&RenderError::out_of_memory(1));
        cache.hurry();
        cache
            .poll(&mut device, &mut library, &mut report, None, None)
            .unwrap();
        assert_eq!(cache.progress(&[key]).failed, 0);
        let entry = cache.entries.get_mut(key.0).unwrap();
        entry.fail(&RenderError::invalid("test", "wrong"));
        cache.hurry();
        for _ in 0..200 {
            cache
                .poll(&mut device, &mut library, &mut report, None, None)
                .unwrap();
        }
        assert_eq!(cache.progress(&[key]).failed, 1);
    }
}
