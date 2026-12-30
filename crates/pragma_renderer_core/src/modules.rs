//! Shader modules shared by everything that makes pipelines from them (DECISIONS.md #71).
//!
//! The native provider validates and rewrites a module when it is created, which takes milliseconds. So a
//! variant has one module, however many pipelines are made from it, and it is destroyed when its last user
//! releases it. Who can wait has it checked on another thread (DECISIONS.md #229).

use std::sync::Arc;

use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{Device, PendingShaderModule, ShaderModule};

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
pub(crate) struct ShaderModules(Vec<Shared>);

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
    /// The module `root`, or `None` while it is checked. With `now`, its words, there is always an answer: what is
    /// not there yet is checked on this thread, and the job is dropped. Nobody waits for the other thread, which
    /// may be at work on something else for as long as it likes (DECISIONS.md #247).
    pub(crate) fn arrive(
        &mut self,
        device: &mut Device,
        root: &str,
        now: Option<&[u32]>,
    ) -> Option<Result<ShaderModule, RenderError>> {
        if let Self::Checking(job) = self {
            let result = match (device.poll_shader_module(job), now) {
                (Some(result), _) => result.map_err(|error| refused(root, error)),
                (None, Some(words)) => create_module(device, root, words),
                (None, None) => return None,
            };
            *self = match result {
                Ok(module) => Self::Ready(module),
                Err(error) => Self::Failed(error),
            };
        }
        match self {
            Self::Ready(module) => Some(Ok(*module)),
            Self::Failed(error) => Some(Err(error.clone())),
            Self::Checking(_) => None,
        }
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
        if let Some(shared) = self.0.iter_mut().find(|s| s.is(variant)) {
            if matches!(shared.state, State::Failed(_)) {
                shared.state = State::Ready(variant.create(device)?);
            }
            let module = shared.state.arrive(device, root, Some(&variant.spirv));
            let module =
                module.unwrap_or(Err(RenderError::invalid("shader module", "no result")))?;
            shared.add(user)?;
            return Ok(module);
        }
        self.0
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
        device: &Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        executor: &Executor,
    ) -> Result<(), RenderError> {
        let variant = library.variant(root, defs)?;
        if let Some(shared) = self.0.iter_mut().find(|s| s.is(variant)) {
            if matches!(shared.state, State::Failed(_)) {
                shared.state =
                    State::Checking(begin_module(device, root, &variant.spirv, executor)?);
            }
            // One use is enough: `needed` says when it goes.
            return if shared.users.contains(&None) {
                Ok(())
            } else {
                shared.add(None)
            };
        }
        self.0
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let job = begin_module(device, root, &variant.spirv, executor)?;
        self.push(variant, State::Checking(job), None);
        Ok(())
    }

    fn push(&mut self, variant: &Compiled, state: State, user: User) {
        self.0.push(Shared {
            root: variant.root.clone(),
            defs: variant.defs.clone(),
            spirv: variant.spirv.clone(),
            state,
            users: vec![user],
        });
    }

    /// The module of a variant that someone uses: `None` while it is checked and `now` does not say to do that here.
    pub(crate) fn get(
        &mut self,
        device: &mut Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        now: bool,
    ) -> Option<Result<ShaderModule, RenderError>> {
        let variant = match library.variant(root, defs) {
            Ok(variant) => variant,
            Err(error) => return Some(Err(error)),
        };
        match self.0.iter_mut().find(|s| s.is(variant)) {
            Some(shared) => {
                let words = now.then_some(&*variant.spirv);
                shared.state.arrive(device, root, words)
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
        let mut users = self.0.iter_mut();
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
        for shared in &mut self.0 {
            if which(&shared.root, &shared.defs) {
                shared.users.retain(|u| *u != user);
            }
        }
        self.sweep(device)
    }

    /// Destroys the modules without users.
    fn sweep(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let mut result = Ok(());
        self.0.retain(|shared| {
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
    #![allow(clippy::unwrap_used)]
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
}
