//! Shader modules shared by everything that makes pipelines from them (DECISIONS.md #71).
//!
//! The native provider validates and rewrites a module when it is created, which takes milliseconds. So a
//! variant has one module, however many pipelines are made from it, and it is destroyed when its last user
//! releases it. Who can wait has it checked on another thread (DECISIONS.md #229).

use std::sync::Arc;

use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{Device, PendingShaderModule, RhiError, ShaderModule};

use crate::later::is_overloaded;
use crate::shader::{Compiled, Defs, begin_module, create_module, refused};
use crate::{RenderError, ShaderLibrary};

/// Who uses a module: a feature by name, or the renderer itself.
pub(crate) type User = Option<&'static str>;

/// A module on its way.
#[derive(Debug)]
pub(crate) enum State {
    Ready(ShaderModule),
    /// Another thread checks it.
    Checking(PendingShaderModule),
    /// The queue of the executor was full.
    Refused,
    Failed(RenderError),
}

#[derive(Debug)]
struct Shared {
    root: String,
    defs: Defs,
    /// Two versions of a variant are alive while a hot reload replaces one with the other.
    spirv: Arc<[u32]>,
    state: State,
    /// One entry for every time it was handed out.
    users: Vec<User>,
}

/// The modules of one device.
#[derive(Debug, Default)]
pub(crate) struct ShaderModules {
    all: Vec<Shared>,
    /// The executor took no more in this frame: it is not asked again before the next one.
    pub(crate) full: bool,
}

impl Shared {
    fn is(&self, variant: &Compiled) -> bool {
        self.root == variant.root && self.defs == variant.defs && self.spirv == variant.spirv
    }

    fn add(&mut self, user: User) -> Result<(), RenderError> {
        let oom = |_| RenderError::out_of_memory(1);
        self.users.try_reserve(1).map_err(oom)?;
        self.users.push(user);
        Ok(())
    }
}

impl State {
    /// The module `root`, or `None` while it is checked. With `now`, its words, there is always an answer. A check
    /// that no thread has begun is taken back and done on this one: the threads may be at work on something else for as
    /// long as they like (DECISIONS.md #247). One that has begun is waited for, as it ends sooner than a second one
    /// (DECISIONS.md #263).
    pub(crate) fn arrive(
        &mut self,
        device: &mut Device,
        root: &str,
        now: Option<&[u32]>,
    ) -> Option<Result<ShaderModule, RenderError>> {
        if let Self::Checking(job) = self {
            match device.poll_shader_module(job) {
                Some(Err(error)) if is_overloaded(&error) => *self = Self::Refused,
                Some(result) => *self = Self::of(result.map_err(|error| refused(root, error))),
                None => {}
            }
        }
        if let (Self::Checking(_) | Self::Refused, Some(words)) = (&*self, now) {
            let begun = match std::mem::replace(self, Self::Refused) {
                Self::Checking(mut job) => (!job.cancel()).then_some(job),
                _ => None,
            };
            let made = begun.map(|job| device.wait_shader_module(job));
            *self = Self::of(match made {
                // The executor did not take it, or this thread may not wait.
                None | Some(Err(RhiError::Task(_))) => create_module(device, root, words),
                Some(made) => made.map_err(|error| refused(root, error)),
            });
        }
        match self {
            Self::Ready(module) => Some(Ok(*module)),
            Self::Failed(error) => Some(Err(error.clone())),
            Self::Checking(_) | Self::Refused => None,
        }
    }

    fn of(made: Result<ShaderModule, RenderError>) -> Self {
        match made {
            Ok(module) => Self::Ready(module),
            Err(error) => Self::Failed(error),
        }
    }

    /// Has it checked on `executor`. `full` is set when that takes no more.
    pub(crate) fn begin(
        device: &mut Device,
        root: &str,
        words: &[u32],
        executor: &Executor,
        full: &mut bool,
    ) -> Result<Self, RenderError> {
        if *full {
            return Ok(Self::Refused);
        }
        let job = begin_module(device, root, words, executor)?;
        // A refusal is there at once.
        let is_ready = job.is_ready();
        let mut state = Self::Checking(job);
        if is_ready {
            let _ = state.arrive(device, root, None);
        }
        *full = matches!(state, Self::Refused);
        Ok(state)
    }

    /// Whether [`begin`](Self::begin) may get further.
    pub(crate) const fn is_open(&self) -> bool {
        matches!(self, Self::Refused | Self::Failed(_))
    }
}

impl ShaderModules {
    /// The module of a variant as `library` has it now, created by its first user or by the first one that cannot
    /// wait for the thread that checks it.
    pub(crate) fn acquire(
        &mut self,
        device: &mut Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        user: User,
    ) -> Result<ShaderModule, RenderError> {
        let variant = library.variant(root, defs)?;
        if let Some(shared) = self.all.iter_mut().find(|s| s.is(variant)) {
            if matches!(shared.state, State::Failed(_)) {
                shared.state = State::Ready(variant.create(device)?);
            }
            let module = shared.state.arrive(device, root, Some(&variant.spirv));
            let module =
                module.unwrap_or(Err(RenderError::invalid("shader module", "no result")))?;
            shared.add(user)?;
            return Ok(module);
        }
        self.all
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let module = variant.create(device)?;
        self.push(variant, State::Ready(module), user);
        Ok(module)
    }

    /// Has the module of a variant checked on `executor`, for the renderer itself, if it is not there and nobody is
    /// at it. Then [`get`](Self::get) has it.
    pub(crate) fn begin(
        &mut self,
        device: &mut Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        executor: &Executor,
    ) -> Result<(), RenderError> {
        let variant = library.variant(root, defs)?;
        if let Some(shared) = self.all.iter_mut().find(|s| s.is(variant)) {
            if shared.state.is_open() {
                let words = &variant.spirv;
                shared.state = State::begin(device, root, words, executor, &mut self.full)?;
            }
            // One use is enough: `needed` says when it goes.
            return if shared.users.contains(&None) {
                Ok(())
            } else {
                shared.add(None)
            };
        }
        self.all
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let state = State::begin(device, root, &variant.spirv, executor, &mut self.full)?;
        self.push(variant, state, None);
        Ok(())
    }

    /// Whether a module is still to get into the queue of the executor.
    pub(crate) fn waits(&self, root: &str, defs: &[(String, crate::ShaderDef)]) -> bool {
        let of = |s: &&Shared| s.root == root && s.defs == defs;
        self.all
            .iter()
            .filter(of)
            .any(|s| matches!(s.state, State::Refused))
    }

    fn push(&mut self, variant: &Compiled, state: State, user: User) {
        self.all.push(Shared {
            root: variant.root.clone(),
            defs: variant.defs.clone(),
            spirv: variant.spirv.clone(),
            state,
            users: vec![user],
        });
    }

    /// The module of a variant that someone uses: `None` while `executor` checks it. Without one that is done here.
    pub(crate) fn get(
        &mut self,
        device: &mut Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        executor: Option<&Executor>,
    ) -> Option<Result<ShaderModule, RenderError>> {
        let variant = match library.variant(root, defs) {
            Ok(variant) => variant,
            Err(error) => return Some(Err(error)),
        };
        match self.all.iter_mut().find(|s| s.is(variant)) {
            Some(shared) => {
                let words = &variant.spirv;
                if let (State::Refused, Some(executor)) = (&shared.state, executor) {
                    let state = State::begin(device, root, words, executor, &mut self.full);
                    match state {
                        Ok(state) => shared.state = state,
                        Err(error) => return Some(Err(error)),
                    }
                }
                let now = executor.is_none().then_some(&**words);
                shared.state.arrive(device, root, now)
            }
            None => Some(Err(RenderError::invalid("shader module", "nobody uses it"))),
        }
    }

    /// Gives back one use of `module`. After the last one the renderer keeps it if `needed` says
    /// that a pipeline will be made from it: to make a module again takes longer than a pipeline.
    pub(crate) fn release(
        &mut self,
        device: &mut Device,
        module: ShaderModule,
        user: User,
        needed: impl Fn(&str, &[(String, crate::ShaderDef)]) -> bool,
    ) -> Result<(), RenderError> {
        let mut users = self.all.iter_mut();
        let users = users.find(|s| matches!(s.state, State::Ready(it) if it == module));
        let at = users.and_then(|s| {
            let at = s.users.iter().position(|u| *u == user)?;
            s.users.swap_remove(at);
            if s.users.is_empty() && needed(&s.root, &s.defs) {
                s.users.push(None);
            }
            Some(())
        });
        at.ok_or(RenderError::invalid(
            "shader module",
            "not one the caller holds",
        ))?;
        self.sweep(device)
    }

    /// Gives back every use by `user` of the modules that `which` accepts.
    pub(crate) fn release_all(
        &mut self,
        device: &mut Device,
        user: User,
        which: impl Fn(&str, &[(String, crate::ShaderDef)]) -> bool,
    ) -> Result<(), RenderError> {
        for shared in &mut self.all {
            if which(&shared.root, &shared.defs) {
                shared.users.retain(|u| *u != user);
            }
        }
        self.sweep(device)
    }

    /// Destroys the modules without users.
    fn sweep(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let mut result = Ok(());
        self.all.retain(|shared| {
            // One that is still checked is thrown away when it comes.
            if shared.users.is_empty()
                && let State::Ready(module) = shared.state
                && let Err(error) = device.destroy_shader_module(module)
            {
                result = Err(error.into());
            }
            !shared.users.is_empty()
        });
        result
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use pragma_rhi::{Instance, InstanceDescriptor, ResourceKind};

    #[test]
    fn a_module_lives_from_its_first_user_to_its_last() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut device = adapter.request_device(&Default::default()).unwrap();
        let library = ShaderLibrary::new();
        let mut modules = ShaderModules::default();
        let live = |device: &Device| device.live(ResourceKind::ShaderModule);
        let get = |modules: &mut ShaderModules, device: &mut Device, root, user| {
            modules.acquire(device, &library, root, &[], user).unwrap()
        };
        let a = get(&mut modules, &mut device, "pragma::output", Some("a"));
        assert_eq!(
            get(&mut modules, &mut device, "pragma::output", Some("a")),
            a
        );
        assert_eq!(get(&mut modules, &mut device, "pragma::output", None), a);
        let b = get(&mut modules, &mut device, "pragma::mips", Some("a"));
        assert_ne!(a, b);
        assert_eq!(live(&device), 2);

        modules.release(&mut device, a, None, |_, _| false).unwrap();
        assert!(modules.release(&mut device, a, None, |_, _| false).is_err());
        modules
            .release_all(&mut device, Some("a"), |root, _| root == "pragma::output")
            .unwrap();
        assert_eq!(live(&device), 1);
        modules
            .release(&mut device, b, Some("a"), |_, _| false)
            .unwrap();
        assert_eq!(live(&device), 0);
        assert!(
            modules
                .release(&mut device, b, Some("a"), |_, _| false)
                .is_err()
        );
    }

    /// Who needs a module at once has it, and only one, however far its check is on the other thread.
    #[test]
    fn a_module_that_is_checked_is_there_when_it_is_needed() {
        use pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
        use pragma_rhi::pragma_core::tasks::AsyncConfig;
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
        let config = AsyncConfig::default().with_blocking_threads(1);
        let executor = Executor::new(&pool, config).unwrap();
        let library = ShaderLibrary::new();
        let words = library
            .variant("pragma::output", &[])
            .unwrap()
            .spirv
            .clone();
        for stage in ["waiting", "begun", "ready"] {
            let mut device = adapter.request_device(&Default::default()).unwrap();
            let (gate, open) = std::sync::mpsc::channel::<()>();
            if stage == "waiting" {
                executor.unblock(move || open.recv()).detach();
            }
            let mut state = State::begin(&mut device, "it", &words, &executor, &mut false).unwrap();
            loop {
                let State::Checking(job) = &state else {
                    panic!("{state:?}");
                };
                if match stage {
                    "waiting" => true,
                    "begun" => job.has_begun(),
                    _ => job.is_ready(),
                } {
                    break;
                }
                std::thread::yield_now();
            }
            let module = state.arrive(&mut device, "it", Some(&words)).unwrap();
            let again = state.arrive(&mut device, "it", None).unwrap();
            assert_eq!(module.unwrap(), again.unwrap(), "{stage}");
            assert_eq!(device.live(ResourceKind::ShaderModule), 1, "{stage}");
            drop(gate);
        }
    }
}
