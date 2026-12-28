//! Shader modules shared by everything that makes pipelines from them (DECISIONS.md #71).
//!
//! The native provider validates and rewrites a module when it is created, on the calling
//! thread. So a variant has one module, however many pipelines are made from it, and it is
//! destroyed when its last user releases it.

use std::sync::Arc;

use pragma_rhi::{Device, ShaderModule};

use crate::shader::Defs;
use crate::{RenderError, ShaderLibrary};

/// Who uses a module: a feature by name, or the renderer itself.
pub(crate) type User = Option<&'static str>;

#[derive(Debug)]
struct Shared {
    root: String,
    defs: Defs,
    /// Two versions of a variant are alive while a hot reload replaces one with the other.
    spirv: Arc<[u32]>,
    module: ShaderModule,
    /// One entry for every time it was handed out.
    users: Vec<User>,
}

/// The modules of one device.
#[derive(Debug, Default)]
pub(crate) struct ShaderModules(Vec<Shared>);

impl ShaderModules {
    /// The module of a variant as `library` has it now, created by its first user.
    pub(crate) fn acquire(
        &mut self,
        device: &mut Device,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
        user: User,
    ) -> Result<ShaderModule, RenderError> {
        let variant = library.variant(root, defs)?;
        let same = |s: &&mut Shared| s.root == root && s.defs == defs && s.spirv == variant.spirv;
        if let Some(shared) = self.0.iter_mut().find(same) {
            shared
                .users
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            shared.users.push(user);
            return Ok(shared.module);
        }
        self.0
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let module = variant.create(device)?;
        self.0.push(Shared {
            root: root.to_owned(),
            defs: defs.to_vec(),
            spirv: variant.spirv.clone(),
            module,
            users: vec![user],
        });
        Ok(module)
    }

    /// Whether there is one already, so that [`acquire`](Self::acquire) takes no time.
    pub(crate) fn has(
        &self,
        library: &ShaderLibrary,
        root: &str,
        defs: &[(String, crate::ShaderDef)],
    ) -> bool {
        library.variant(root, defs).is_ok_and(|variant| {
            let same = |s: &Shared| s.root == root && s.defs == defs && s.spirv == variant.spirv;
            self.0.iter().any(same)
        })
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
        let users = self.0.iter_mut().find(|s| s.module == module);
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
            if shared.users.is_empty()
                && let Err(error) = device.destroy_shader_module(shared.module)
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
