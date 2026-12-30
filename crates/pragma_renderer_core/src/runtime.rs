//! Pipelines from shaders that come while the program runs (DECISIONS.md #124). They have a table of
//! their own next to the registry: entries come and go, and only the render thread changes it.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{
    Device, PendingRenderPipeline, RenderPipeline, RenderPipelineDescriptor, ShaderModule,
};

use crate::later::{Later, is_overloaded, passes};
use crate::modules::State as Module;
use crate::pipeline::{PendingPipeline, PipelineStage, RenderRecipe};
use crate::shader::{Compiled, SPIRV_MAGIC, create_module};
use crate::{FrameReport, RenderError, RenderWarning, ReplayEvent, ShaderError};
#[cfg(feature = "hot-reload")]
use {
    crate::later::Task,
    crate::shader::Defs,
    crate::{ShaderDef, ShaderLibrary, SlangCompiler},
    std::sync::atomic::{AtomicBool, Ordering},
};

/// The most run-time pipelines of a renderer.
const MAX_PIPELINES: usize = 2048;
/// The most words of one module.
const MAX_WORDS: usize = 128 * 1024;
/// What one frame does on the render thread.
const STARTS_PER_FRAME: usize = 4;
/// The most that compile at a time, and as many modules at the most are checked.
const MAX_COMPILING: usize = 32;

/// SPIR-V that came while the program runs, for [`PrepareContext::request_pipeline`]. Cheap to clone.
///
/// It is only looked at here: the device validates it when a pipeline is made from it.
///
/// ```
/// use pragma_renderer_core::{ShaderCode, ShaderError};
///
/// // An empty module.
/// let words = [0x0723_0203, 0x0001_0500, 0, 1, 0];
/// assert_eq!(ShaderCode::new("game::water", &words)?.words(), words);
/// assert!(matches!(ShaderCode::new("game::water", &[1, 2]), Err(ShaderError::Rejected { .. })));
/// # Ok::<(), ShaderError>(())
/// ```
///
/// [`PrepareContext::request_pipeline`]: crate::PrepareContext::request_pipeline
#[derive(Clone, PartialEq, Eq)]
pub struct ShaderCode {
    name: Arc<str>,
    words: Arc<[u32]>,
}

impl fmt::Debug for ShaderCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShaderCode")
            .field("name", &self.name)
            .field("words", &self.words.len())
            .finish()
    }
}

impl ShaderCode {
    /// The most words of a module: 512 KiB.
    pub const MAX_WORDS: usize = MAX_WORDS;

    /// The module `name`, which errors give, from its words.
    ///
    /// # Errors
    ///
    /// [`ShaderError::Rejected`] for what is no SPIR-V or too long.
    pub fn new(name: &str, words: &[u32]) -> Result<Self, ShaderError> {
        Self::of(name, Arc::from(words))
    }

    fn of(name: &str, words: Arc<[u32]>) -> Result<Self, ShaderError> {
        let message = if words.first() != Some(&SPIRV_MAGIC) {
            "not a SPIR-V module"
        } else if words.len() > MAX_WORDS {
            "more than 512 KiB of SPIR-V"
        } else {
            return Ok(Self {
                name: name.into(),
                words,
            });
        };
        Err(ShaderError::Rejected {
            root: name.to_owned(),
            message: message.to_owned(),
        })
    }

    pub(crate) fn compiled(compiled: &Compiled) -> Result<Self, ShaderError> {
        Self::of(&compiled.root, Arc::clone(&compiled.spirv))
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its words.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.words
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.words, &other.words) || self.words == other.words
    }
}

/// A pipeline of [`PrepareContext::request_pipeline`]. One that was released is stale: it never names a
/// later one.
///
/// [`PrepareContext::request_pipeline`]: crate::PrepareContext::request_pipeline
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuntimePipeline {
    index: u32,
    generation: u32,
}

/// A compilation of [`PrepareContext::compile_shader`](crate::PrepareContext::compile_shader).
#[cfg(feature = "hot-reload")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShaderJob(u32);

#[derive(Debug)]
enum State {
    /// For its module, for a place, or for memory.
    Queued,
    Compiling(Box<PendingRenderPipeline>),
    Ready(RenderPipeline),
    Failed(RenderError),
}

#[derive(Debug)]
struct Entry {
    recipe: RenderRecipe,
    code: ShaderCode,
    executor: Executor,
    users: u32,
    state: State,
    /// It found no memory: when it is tried again.
    later: Option<Later>,
}

impl Entry {
    /// Takes over what came of it. Whether it is done with: what found no memory, or no place in the queue of the
    /// executor, is queued again.
    fn settle(
        &mut self,
        made: Result<RenderPipeline, RenderError>,
        report: &mut FrameReport,
    ) -> bool {
        self.state = match made {
            Ok(pipeline) => {
                let done = &mut report.counters.pipeline_compiles;
                *done = done.saturating_add(1);
                self.later = None;
                State::Ready(pipeline)
            }
            Err(error) if passes(&error) => {
                if error.is_out_of_memory() {
                    let before = self.later.replace(Later::after(self.later));
                    if before.is_none() {
                        report.warn(RenderWarning::PipelineFailed { error });
                    }
                }
                State::Queued
            }
            Err(error) => State::Failed(error),
        };
        !matches!(self.state, State::Queued)
    }

    fn waits(&self) -> bool {
        self.later.is_some_and(|later| later.waits())
    }
}

#[derive(Debug, Default)]
struct Slot {
    generation: u32,
    entry: Option<Entry>,
}

#[cfg(feature = "hot-reload")]
type Output = Result<Vec<ShaderCode>, ShaderError>;

/// What `slangc` works on. Dropping it stops the compiler.
#[cfg(feature = "hot-reload")]
#[derive(Debug)]
struct Job {
    number: u32,
    stop: Arc<AtomicBool>,
    handle: Option<Task<Output>>,
    output: Option<Output>,
}

#[cfg(feature = "hot-reload")]
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// See the module.
#[derive(Debug, Default)]
pub(crate) struct RuntimePipelines {
    slots: Vec<Slot>,
    free: Vec<u32>,
    live: usize,
    /// In the order in which they were asked for. May have some that are released.
    queue: VecDeque<RuntimePipeline>,
    compiling: Vec<RuntimePipeline>,
    /// While a pipeline waits for them.
    modules: Vec<(ShaderCode, Module)>,
    /// The executor took no more in this frame.
    full: bool,
    #[cfg(feature = "hot-reload")]
    jobs: Vec<Job>,
    #[cfg(feature = "hot-reload")]
    next_job: u32,
}

fn entry(slots: &[Slot], id: RuntimePipeline) -> Option<&Entry> {
    let slot = slots.get(id.index as usize)?;
    slot.entry
        .as_ref()
        .filter(|_| slot.generation == id.generation)
}

/// The module of `code`, which `executor` begins to check if nobody asked for it before.
fn check<'a>(
    modules: &'a mut Vec<(ShaderCode, Module)>,
    device: &mut Device,
    code: &ShaderCode,
    executor: &Executor,
    full: &mut bool,
) -> Result<&'a mut Module, RenderError> {
    let known = modules.iter().position(|(other, _)| other.same(code));
    let open = known
        .and_then(|place| modules.get(place))
        .is_none_or(|(_, module)| match module {
            Module::Failed(error) => passes(error),
            module => module.is_open(),
        });
    let place = known.unwrap_or(modules.len());
    if open {
        let module = match Module::begin(device, &code.name, &code.words, executor, full) {
            Ok(module) => module,
            Err(error) if error.is_device_lost() => return Err(error),
            Err(error) => Module::Failed(error),
        };
        match modules.get_mut(place) {
            Some((_, old)) => *old = module,
            None => {
                modules
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(1))?;
                modules.push((code.clone(), module));
            }
        }
    }
    let module = modules.get_mut(place).map(|(_, module)| module);
    module.ok_or(RenderError::invalid("shader module", "missing"))
}

/// The module of `code`, checked on this thread if it is not there.
fn module_now(
    modules: &mut Vec<(ShaderCode, Module)>,
    device: &mut Device,
    code: &ShaderCode,
) -> Result<ShaderModule, RenderError> {
    if let Some((_, module)) = modules.iter_mut().find(|(other, _)| other.same(code)) {
        let module = module.arrive(device, &code.name, Some(&code.words));
        return module.unwrap_or(Err(RenderError::invalid("shader module", "no result")));
    }
    modules
        .try_reserve(1)
        .map_err(|_| RenderError::out_of_memory(1))?;
    let module = create_module(device, &code.name, &code.words)?;
    modules.push((code.clone(), Module::Ready(module)));
    Ok(module)
}

impl RuntimePipelines {
    fn entry_mut(&mut self, id: RuntimePipeline) -> Option<&mut Entry> {
        let slot = self.slots.get_mut(id.index as usize)?;
        slot.entry
            .as_mut()
            .filter(|_| slot.generation == id.generation)
    }

    pub(crate) fn request(
        &mut self,
        code: &ShaderCode,
        desc: &RenderPipelineDescriptor<'_>,
        executor: &Executor,
    ) -> Result<RuntimePipeline, RenderError> {
        let oom = |_| RenderError::out_of_memory(1);
        let recipe = RenderRecipe::new(&code.name, desc)?;
        for (index, slot) in (0u32..).zip(&mut self.slots) {
            if let Some(entry) = &mut slot.entry
                && entry.recipe == recipe
                && entry.code.same(code)
            {
                entry.users = entry.users.saturating_add(1);
                return Ok(RuntimePipeline {
                    index,
                    generation: slot.generation,
                });
            }
        }
        if self.live >= MAX_PIPELINES {
            let most = MAX_PIPELINES as u64;
            return Err(RenderError::limit_exceeded(
                "run-time pipelines",
                most.saturating_add(1),
                most,
            ));
        }
        self.queue.try_reserve(1).map_err(oom)?;
        self.free.try_reserve(1).map_err(oom)?;
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                self.slots.try_reserve(1).map_err(oom)?;
                self.slots.push(Slot::default());
                u32::try_from(self.slots.len().saturating_sub(1))
                    .map_err(|_| RenderError::out_of_memory(1))?
            }
        };
        let slot = self
            .slots
            .get_mut(index as usize)
            .ok_or(RenderError::invalid("pipeline", "missing slot"))?;
        slot.entry = Some(Entry {
            recipe,
            code: code.clone(),
            executor: executor.clone(),
            users: 1,
            state: State::Queued,
            later: None,
        });
        let id = RuntimePipeline {
            index,
            generation: slot.generation,
        };
        self.live = self.live.saturating_add(1);
        self.queue.push_back(id);
        Ok(id)
    }

    /// How many are not there yet. Those that found no memory do not count while they wait for some.
    pub(crate) fn waiting(&self) -> usize {
        let queued = self.queued().filter(|entry| !entry.waits()).count();
        queued.saturating_add(self.compiling.len())
    }

    /// Whether some wait for memory.
    pub(crate) fn is_short(&self) -> bool {
        self.queued().any(Entry::waits)
    }

    fn queued(&self) -> impl Iterator<Item = &Entry> {
        self.queue.iter().filter_map(|id| entry(&self.slots, *id))
    }

    pub(crate) fn pending(&self) -> impl Iterator<Item = PendingPipeline> {
        let entries = self.slots.iter().filter_map(|slot| slot.entry.as_ref());
        entries.filter_map(|entry| {
            let checked = |(code, module): &&(ShaderCode, Module)| {
                code.same(&entry.code) && matches!(module, Module::Checking(_))
            };
            let stage = match entry.state {
                State::Queued if entry.waits() => PipelineStage::Memory,
                State::Queued if self.modules.iter().any(|m| checked(&m)) => PipelineStage::Module,
                State::Queued => PipelineStage::Queued,
                State::Compiling(_) => PipelineStage::Pipeline,
                _ => return None,
            };
            Some(PendingPipeline {
                key: None,
                shader: entry.code.name().to_owned(),
                stage,
            })
        })
    }

    /// There may be memory for what found none.
    pub(crate) fn hurry(&mut self) {
        let entries = self.slots.iter_mut().filter_map(|slot| slot.entry.as_mut());
        entries.for_each(|entry| entry.later.iter_mut().for_each(Later::hurry));
    }

    pub(crate) fn get(&self, id: RuntimePipeline) -> Result<Option<RenderPipeline>, RenderError> {
        match entry(&self.slots, id).map(|entry| &entry.state) {
            Some(State::Queued | State::Compiling(_)) => Ok(None),
            Some(State::Ready(pipeline)) => Ok(Some(*pipeline)),
            Some(State::Failed(error)) => Err(error.clone()),
            None => Err(RenderError::invalid("pipeline", "released already")),
        }
    }

    pub(crate) fn release(
        &mut self,
        device: &mut Device,
        id: RuntimePipeline,
    ) -> Result<(), RenderError> {
        let Some(entry) = self.entry_mut(id) else {
            return Err(RenderError::invalid("pipeline", "released already"));
        };
        entry.users = entry.users.saturating_sub(1);
        if entry.users != 0 {
            return Ok(());
        }
        let Some(slot) = self.slots.get_mut(id.index as usize) else {
            return Ok(());
        };
        let entry = slot.entry.take();
        self.live = self.live.saturating_sub(1);
        // A slot whose generations are used up stays empty.
        if let Some(generation) = slot.generation.checked_add(1) {
            slot.generation = generation;
            self.free.push(id.index);
        }
        self.compiling.retain(|other| *other != id);
        match entry.map(|entry| entry.state) {
            // The device keeps it until no frame uses it.
            Some(State::Ready(pipeline)) => Ok(device.destroy_render_pipeline(pipeline)?),
            // Dropping a job cancels it, or throws its result away.
            _ => Ok(()),
        }
    }

    /// Takes over what arrived and starts what waits, at the start of a frame.
    pub(crate) fn poll(
        &mut self,
        device: &mut Device,
        report: &mut FrameReport,
        mut recording: Option<&mut crate::FrameRecorder>,
        replay: Option<&crate::RecordedFrame>,
    ) -> Result<(), RenderError> {
        #[cfg(feature = "hot-reload")]
        self.poll_jobs(recording.as_deref_mut(), replay);
        if self.queue.is_empty() && self.compiling.is_empty() && self.modules.is_empty() {
            return Ok(());
        }
        self.full = false;
        for id in &self.queue {
            let slot = self.slots.get_mut(id.index as usize);
            let entry = slot.and_then(|slot| slot.entry.as_mut());
            if let Some(later) = entry.and_then(|entry| entry.later.as_mut()) {
                later.tick();
            }
        }
        if let Some(frame) = replay {
            // What came in the recorded frame has to come in this one, in the same order, and nothing else.
            for event in &frame.events {
                if let &ReplayEvent::RuntimePipeline(index) = event {
                    self.finish(device, index, report)?;
                    if let Some(record) = recording.as_deref_mut() {
                        record.events.push(event.clone());
                    }
                }
            }
        } else {
            self.arrive(device, report, recording.as_deref_mut())?;
        }
        self.start(device, recording, replay.is_some(), report)?;
        self.release_modules(device)
    }

    /// Takes over what is compiled.
    fn arrive(
        &mut self,
        device: &mut Device,
        report: &mut FrameReport,
        mut recording: Option<&mut crate::FrameRecorder>,
    ) -> Result<(), RenderError> {
        let mut compiling = std::mem::take(&mut self.compiling);
        let (mut lost, mut again) = (None, Vec::new());
        compiling.retain(|&id| {
            let Some(entry) = self.entry_mut(id) else {
                return false;
            };
            let State::Compiling(job) = &mut entry.state else {
                return false;
            };
            let Some(result) = device.poll_render_pipeline(job) else {
                return true;
            };
            let result = result.map_err(RenderError::from);
            if let Err(error) = &result
                && error.is_device_lost()
            {
                lost = Some(error.clone());
            }
            if !entry.settle(result, report) {
                again.push(id);
                return false;
            }
            if let Some(record) = recording.as_deref_mut() {
                record.events.push(ReplayEvent::RuntimePipeline(id.index));
            }
            false
        });
        self.compiling = compiling;
        // They had a place in the queue, so it has the memory for them.
        for id in again.into_iter().rev() {
            self.queue.push_front(id);
        }
        lost.map_or(Ok(()), Err)
    }

    /// Has the pipeline in a slot now, whatever is still to do for it: on this thread, where the executor does not
    /// have it ready.
    fn finish(
        &mut self,
        device: &mut Device,
        index: u32,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        self.queue.retain(|id| id.index != index);
        self.compiling.retain(|id| id.index != index);
        let slot = self.slots.get_mut(index as usize);
        let Some(entry) = slot.and_then(|slot| slot.entry.as_mut()) else {
            return Ok(());
        };
        let ready = match &mut entry.state {
            State::Compiling(job) => device.poll_render_pipeline(job),
            State::Queued => None,
            _ => return Ok(()),
        };
        let ready = ready.filter(|result| !result.as_ref().is_err_and(is_overloaded));
        let made = match ready {
            Some(result) => result.map_err(RenderError::from),
            None => module_now(&mut self.modules, device, &entry.code)
                .and_then(|module| entry.recipe.make(device, module)),
        };
        if made.as_ref().is_err_and(RenderError::is_device_lost) {
            return made.map(drop);
        }
        entry.settle(made, report);
        Ok(())
    }

    /// Has the modules of those that wait checked on their executors, and starts them once these are there.
    /// What fails in a `replay` waits for the frame in which it failed.
    fn start(
        &mut self,
        device: &mut Device,
        mut recording: Option<&mut crate::FrameRecorder>,
        replay: bool,
        report: &mut FrameReport,
    ) -> Result<(), RenderError> {
        let (mut at, mut starts) = (0usize, 0usize);
        while let Some(&id) = self.queue.get(at) {
            let entry = entry(&self.slots, id);
            let Some(entry) = entry.filter(|entry| matches!(entry.state, State::Queued)) else {
                self.queue.remove(at);
                continue;
            };
            if self.full {
                return Ok(());
            }
            if entry.waits() {
                at = at.saturating_add(1);
                continue;
            }
            let executor = &entry.executor;
            let known = |(code, _): &(ShaderCode, Module)| code.same(&entry.code);
            if self.modules.len() >= MAX_COMPILING && !self.modules.iter().any(known) {
                return Ok(());
            }
            let full = starts >= STARTS_PER_FRAME || self.compiling.len() >= MAX_COMPILING;
            let modules = &mut self.modules;
            let module = check(modules, device, &entry.code, executor, &mut self.full)?;
            let started = match module.arrive(device, &entry.code.name, None) {
                None => None,
                Some(Ok(_)) if full => None,
                Some(module) => {
                    Some(module.and_then(|module| entry.recipe.start(device, module, executor)))
                }
            };
            let state = match started {
                Some(Ok(job)) => {
                    starts = starts.saturating_add(1);
                    self.compiling
                        .try_reserve(1)
                        .map_err(|_| RenderError::out_of_memory(1))?;
                    self.compiling.push(id);
                    State::Compiling(Box::new(job))
                }
                Some(Err(error)) if error.is_device_lost() => return Err(error),
                Some(Err(error)) if passes(&error) => {
                    if let Some(entry) = self.entry_mut(id) {
                        entry.settle(Err(error), report);
                    }
                    at = at.saturating_add(1);
                    continue;
                }
                Some(Err(error)) if !replay => {
                    if let Some(record) = recording.as_deref_mut() {
                        record.events.push(ReplayEvent::RuntimePipeline(id.index));
                    }
                    State::Failed(error)
                }
                _ => {
                    at = at.saturating_add(1);
                    continue;
                }
            };
            self.queue.remove(at);
            if let Some(entry) = self.entry_mut(id) {
                entry.state = state;
            }
        }
        Ok(())
    }

    /// Destroys the modules that no pipeline waits for: the RHI's cache keeps copies of destroyed
    /// pipelines as long as their module lives.
    fn release_modules(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let mut result = Ok(());
        let slots = &self.slots;
        self.modules.retain(|(code, module)| {
            let needed = slots
                .iter()
                .filter_map(|slot| slot.entry.as_ref())
                .any(|e| {
                    matches!(e.state, State::Queued | State::Compiling(_)) && e.code.same(code)
                });
            if !needed
                && let Module::Ready(module) = module
                && let Err(error) = device.destroy_shader_module(*module)
            {
                result = Err(error.into());
            }
            needed
        });
        result
    }
}

#[cfg(feature = "hot-reload")]
impl RuntimePipelines {
    pub(crate) fn compile(
        &mut self,
        library: &ShaderLibrary,
        compiler: &SlangCompiler,
        executor: &Executor,
        (root, source): (&str, &str),
        variants: &[&[(&str, ShaderDef)]],
    ) -> Result<ShaderJob, RenderError> {
        crate::shader::check_name(root)?;
        let mut defs: Vec<(String, Defs)> = Vec::with_capacity(variants.len());
        for variant in variants {
            defs.push((root.to_owned(), crate::shader::sorted_defs(variant)?));
        }
        let mut library = library.clone();
        library.override_module(root, source);
        let (compiler, stop) = (compiler.clone(), Arc::new(AtomicBool::new(false)));
        self.jobs
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let handle = Task::new(executor, {
            let stop = Arc::clone(&stop);
            move || {
                let compiled = compiler.compile(&library, &defs, &stop)?;
                compiled.iter().map(ShaderCode::compiled).collect()
            }
        });
        let number = self.next_job;
        self.next_job = self.next_job.wrapping_add(1);
        self.jobs.push(Job {
            number,
            stop,
            handle: Some(handle),
            output: None,
        });
        Ok(ShaderJob(number))
    }

    /// The result of a job, once; then the job is gone.
    pub(crate) fn take(&mut self, job: ShaderJob) -> Option<Output> {
        let Some(at) = self.jobs.iter().position(|j| j.number == job.0) else {
            return Some(Err(ShaderError::CompilerFailed {
                reason: "no such compilation".to_owned(),
            }));
        };
        let output = self.jobs.get_mut(at)?.output.take()?;
        self.jobs.swap_remove(at);
        Some(output)
    }

    pub(crate) fn cancel(&mut self, job: ShaderJob) {
        self.jobs.retain(|j| j.number != job.0);
    }

    fn poll_jobs(
        &mut self,
        mut recording: Option<&mut crate::FrameRecorder>,
        replay: Option<&crate::RecordedFrame>,
    ) {
        for job in &mut self.jobs {
            let event = ReplayEvent::ShaderCompiled(job.number);
            let Some(handle) = &mut job.handle else {
                continue;
            };
            let result = match replay {
                Some(frame) if !frame.events.contains(&event) => continue,
                Some(_) => match job.handle.take() {
                    Some(handle) => handle.now(),
                    None => continue,
                },
                None => match handle.poll() {
                    Some(result) => result,
                    None => continue,
                },
            };
            job.handle = None;
            job.output = Some(result.unwrap_or_else(|error| {
                Err(ShaderError::CompilerFailed {
                    reason: error.to_string(),
                })
            }));
            if let Some(record) = recording.as_deref_mut() {
                record.events.push(event);
            }
        }
    }
}
