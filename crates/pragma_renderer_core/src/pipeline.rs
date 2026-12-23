//! Device-local pipeline recipes. Only the render thread installs completed jobs.

use crate::{FrameReport, RenderError, RenderWarning, ShaderDef, ShaderLibrary};
use pragma_rhi::{
    ColorTargetState, DepthStencilState, Device, FragmentState, MultisampleState,
    PendingRenderPipeline, PipelineLayout, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, VertexAttribute, VertexBufferLayout, VertexState, VertexStepMode,
    pragma_core::tasks::Executor,
};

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
struct Recipe {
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
    fn new(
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
                "combine shader stages in one WGSL root",
            ));
        }
        let mut definitions: Vec<_> = defs.iter().map(|&(n, v)| (n.to_owned(), v)).collect();
        definitions.sort_by(|a, b| a.0.cmp(&b.0));
        if definitions
            .windows(2)
            .any(|p| matches!(p,[a,b] if a.0==b.0))
        {
            return Err(RenderError::invalid("pipeline", "duplicate definition"));
        }
        Ok(Self {
            root: root.to_owned(),
            defs: definitions,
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

    fn defs(&self) -> Vec<(&str, ShaderDef)> {
        self.defs.iter().map(|(n, v)| (n.as_str(), *v)).collect()
    }

    fn start(
        &self,
        device: &mut Device,
        lib: &ShaderLibrary,
        executor: &Executor,
    ) -> Result<PendingRenderPipeline, RenderError> {
        let buffers: Vec<_> = self
            .buffers
            .iter()
            .map(|(stride, step, attrs)| VertexBufferLayout {
                array_stride: *stride,
                step_mode: *step,
                attributes: attrs,
            })
            .collect();
        let module = lib.create_module_with(device, &self.root, &self.defs())?;
        let result = device.compile_render_pipeline(
            &RenderPipelineDescriptor {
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
            },
            executor,
        );
        device.destroy_shader_module(module)?;
        Ok(result?)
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
    candidate: Option<ShaderLibrary>,
    diagnostic: Option<RenderError>,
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

    /// Registers a cold variant for [`crate::Renderer::prewarm`].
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
            return Ok(PipelineKey(i));
        }
        if self.entries.len() >= 4096 || self.variants(root) >= 128 {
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
        let key = self.register(root, &[], desc)?;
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
                Some(e) if e.active.is_some() => status.ready = status.ready.saturating_add(1),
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
        if self.candidate.is_some() {
            return Err(RenderError::invalid("pipeline", "reload in progress"));
        }
        for key in keys {
            let e = self
                .entries
                .get_mut(key.0)
                .ok_or(RenderError::invalid("pipeline", "unknown key"))?;
            if e.active.is_none() && e.pending.is_none() {
                match e.recipe.start(device, lib, executor) {
                    Ok(job) => {
                        e.pending = Some(job);
                        e.failed = false;
                    }
                    Err(err) => {
                        e.failed = true;
                        self.diagnostic = Some(err.clone());
                        return Err(err);
                    }
                }
            }
        }
        Ok(self.progress(keys))
    }

    pub(crate) fn reload(
        &mut self,
        device: &mut Device,
        lib: &ShaderLibrary,
        name: &str,
        source: &str,
        executor: &Executor,
    ) -> Result<(), RenderError> {
        if self.candidate.is_some() || self.entries.iter().any(|e| e.pending.is_some()) {
            return Err(RenderError::invalid("pipeline", "compilation in progress"));
        }
        if !lib.contains(name) {
            return Err(RenderError::invalid("shader", "unknown module"));
        }
        let mut candidate = lib.clone();
        candidate.override_module(name, source)?;
        let mut jobs = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            let composed = lib.compose_with(&e.recipe.root, &e.recipe.defs())?;
            if !composed.map().includes(name) {
                continue;
            }
            let job = e.recipe.start(device, &candidate, executor)?;
            jobs.push((i, job));
        }
        if jobs.is_empty() {
            return Err(RenderError::invalid(
                "shader",
                "no registered dependent pipelines",
            ));
        }
        for (i, job) in jobs {
            if let Some(e) = self.entries.get_mut(i) {
                e.pending = Some(job);
            }
        }
        self.candidate = Some(candidate);
        Ok(())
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
        let mut rollback = false;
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
            if let Some(record) = recording.as_deref_mut() {
                record.events.push(crate::ReplayEvent::Pipeline(key));
            }
            match result {
                Ok(handle) => {
                    report.counters.pipeline_compiles =
                        report.counters.pipeline_compiles.saturating_add(1);
                    if self.candidate.is_some() {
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
                    e.failed = e.active.is_none();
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
            }
            for e in &mut self.entries {
                e.pending = None;
                if let Some(staged) = e.staged.take() {
                    if rollback {
                        device.destroy_render_pipeline(staged)?;
                    } else {
                        if let Some(old) = e.active.replace(staged) {
                            device.destroy_render_pipeline(old)?;
                        }
                        e.failed = false;
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn diagnostic(&mut self, error: RenderError) {
        self.diagnostic = Some(error);
    }
}
