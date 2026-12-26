//! Device-local pipeline recipes. Only the render thread installs completed jobs.

use crate::modules::ShaderModules;
use crate::{FrameReport, RenderError, RenderWarning, ShaderDef, ShaderLibrary};
use pragma_rhi::{
    ColorTargetState, DepthStencilState, Device, FragmentState, MultisampleState,
    PendingRenderPipeline, PipelineLayout, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, ShaderModule, VertexAttribute, VertexBufferLayout, VertexState,
    VertexStepMode, pragma_core::tasks::Executor,
};
#[cfg(feature = "hot-reload")]
use {
    crate::shader::Compiled, pragma_rhi::ResourceKind, pragma_rhi::pragma_core::tasks::AsyncHandle,
};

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
pub struct PrewarmProgress {
    /// Installed entries.
    pub ready: usize,
    /// Unfinished or deferred entries.
    pub pending: usize,
    /// Failed entries without a usable previous pipeline.
    pub failed: usize,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Recipe {
    root: String,
    defs: Vec<(String, ShaderDef)>,
    layout: PipelineLayout,
    vertex: Option<String>,
    buffers: Vec<(u64, VertexStepMode, Vec<VertexAttribute>)>,
    primitive: PrimitiveState,
    depth: Option<DepthStencilState>,
    samples: MultisampleState,
    fragment: Option<(Option<String>, Vec<Option<ColorTargetState>>)>,
}

impl Recipe {
    pub(crate) fn new(
        root: &str,
        defs: &[(&str, ShaderDef)],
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
            root: root.to_owned(),
            defs: crate::shader::sorted_defs(defs)?,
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
            label: Some(&self.root),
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

#[derive(Debug)]
struct Entry {
    recipe: Recipe,
    original: Option<RenderPipeline>,
    active: Option<RenderPipeline>,
    pending: Option<PendingRenderPipeline>,
    staged: Option<RenderPipeline>,
    failed: bool,
    /// See [`PipelineCache::retire`].
    retired: bool,
}

impl Entry {
    /// Whether [`PipelineCache::prewarm`] would compile it.
    fn cold(&self) -> bool {
        self.active.is_none() && self.pending.is_none() && !self.retired
    }
}

/// A hot reload before its SPIR-V is there.
#[cfg(feature = "hot-reload")]
#[derive(Debug)]
struct Compiling {
    /// The library with the new source; its dependents are still the old SPIR-V.
    library: ShaderLibrary,
    job: AsyncHandle<Result<Vec<Compiled>, crate::ShaderError>>,
    executor: Executor,
}

/// Render pipelines owned by a renderer. Register recipes during feature initialization.
/// Both stages must use the named module. Do not destroy returned handles.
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
    /// number of render pipelines a device keeps alive, and 128 of one shader root.
    ///
    /// # Errors
    /// Invalid stage combination, duplicate definitions or capacity exhausted.
    pub fn register(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<PipelineKey, RenderError> {
        let recipe = Recipe::new(root, defs, desc)?;
        if let Some(i) = self.entries.iter().position(|e| e.recipe == recipe) {
            if let Some(e) = self.entries.get_mut(i) {
                e.retired = false;
            }
            return Ok(PipelineKey(i));
        }
        if self.entries.len() >= MAX_PIPELINES || self.variants(root) >= MAX_VARIANTS {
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
        entry.active = Some(handle);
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
            device.destroy_render_pipeline(pipeline)?;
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
            .and_then(|e| e.active)
            .unwrap_or(handle)
    }

    pub(crate) fn ready(&self, key: PipelineKey) -> Option<RenderPipeline> {
        self.entries.get(key.0)?.active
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
                Some(e) if !e.failed => status.pending = status.pending.saturating_add(1),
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
            let started = self
                .modules
                .acquire(device, lib, root, defs, None)
                .and_then(|module| e.recipe.start(device, module, executor));
            match started {
                Ok(job) => {
                    e.pending = Some(job);
                    e.failed = false;
                }
                Err(err) => {
                    e.failed = true;
                    self.diagnostic = Some(err.clone());
                    result = Err(err);
                    break;
                }
            }
        }
        self.release_unused(device)?;
        result.map(|()| self.progress(keys))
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
                .and_then(|module| {
                    e.recipe
                        .describe(module, |desc| Ok(device.create_render_pipeline(desc)?))
                });
            match made {
                Ok(handle) => {
                    e.active = Some(handle);
                    let done = &mut report.counters.pipeline_compiles;
                    *done = done.saturating_add(1);
                }
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) => {
                    e.failed = true;
                    report.warn(RenderWarning::PipelineFailed { error });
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
        let dependents = self.entries.iter().filter(dependent).count();
        if dependents == 0 {
            return Err(RenderError::invalid(
                "shader",
                "no registered dependent pipelines",
            ));
        }
        // Old and new are alive together until all are there.
        let live = device.live(ResourceKind::RenderPipeline);
        if live.saturating_add(dependents) > MAX_PIPELINES {
            return Err(RenderError::invalid(
                "pipeline",
                "no room for a second version of the dependent pipelines",
            ));
        }
        let mut library = lib.clone();
        library.override_module(name, source);
        let job = executor.unblock({
            let (compiler, library) = (compiler.clone(), library.clone());
            move || compiler.compile(&library, &variants, &Default::default())
        });
        self.compiling = Some(Compiling {
            library,
            job,
            executor: executor.clone(),
        });
        Ok(())
    }

    /// Takes the compiler's result, when it is there or `wait` asks to block for it, and starts
    /// the dependent pipelines.
    #[cfg(feature = "hot-reload")]
    fn compiled(&mut self, device: &mut Device, wait: bool) -> Result<(), RenderError> {
        let Some(mut state) = self.compiling.take() else {
            return Ok(());
        };
        let result = if wait {
            state.job.wait()
        } else {
            match state.job.poll_ready() {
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
        let jobs = self.start_dependents(device, &candidate, &keys, &state.executor);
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
    ) -> Result<Vec<(usize, PendingRenderPipeline)>, RenderError> {
        let mut jobs = Vec::new();
        for (root, defs) in keys {
            // The device's validation, also for a variant without a registered pipeline.
            let module = self.modules.acquire(device, candidate, root, defs, None)?;
            for (i, e) in self.entries.iter().enumerate() {
                if !e.retired && e.recipe.root == *root && e.recipe.defs == *defs {
                    jobs.push((i, e.recipe.start(device, module, executor)?));
                }
            }
        }
        Ok(jobs)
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
        let mut rollback = false;
        let mut arrived = false;
        let mut recording = recording;
        for (index, e) in self.entries.iter_mut().enumerate() {
            let key = index as u32;
            let Some(job) = &mut e.pending else { continue };
            let result = if let Some(expected) = replay {
                if !expected.events.contains(&crate::ReplayEvent::Pipeline(key)) {
                    continue;
                }
                let pending = e
                    .pending
                    .take()
                    .ok_or(RenderError::invalid("pipeline", "missing job"))?;
                device.wait_render_pipeline(pending)
            } else {
                let Some(result) = device.poll_render_pipeline(job) else {
                    continue;
                };
                e.pending = None;
                result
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
                        device.destroy_render_pipeline(handle)?;
                    } else if self.candidate.is_some() {
                        e.staged = Some(handle);
                    } else {
                        e.active = Some(handle);
                        e.failed = false;
                    }
                }
                Err(pragma_rhi::RhiError::DeviceLost) => {
                    return Err(pragma_rhi::RhiError::DeviceLost.into());
                }
                Err(err) => {
                    e.failed = e.active.is_none() && !retired;
                    report.warn(RenderWarning::PipelineFailed { error: err.into() });
                    rollback = self.candidate.is_some();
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
                        device.destroy_render_pipeline(staged)?;
                    } else {
                        if let Some(old) = e.active.replace(staged) {
                            device.destroy_render_pipeline(old)?;
                        }
                        e.failed = false;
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
