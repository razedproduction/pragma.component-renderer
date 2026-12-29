//! Changes that `frame_budget --try` measures against the renderer as it is (docs/speed.md). All of this goes
//! away with the experiments; a program that names none has the renderer without them.

use std::sync::{Arc, OnceLock};

use crate::shader::{ShaderDef, words};

#[derive(Debug, Default)]
struct Tried {
    names: Vec<String>,
    modules: Vec<(String, Arc<[u32]>)>,
}

static TRIED: OnceLock<Tried> = OnceLock::new();

/// Turns the experiments `names` on until the process ends, with shaders in place of the renderer's own: the names
/// of their files in `shaders/compiled`, and SPIR-V. Before the first renderer is made; false if one of the
/// shaders is none, or if it was called before.
#[must_use]
pub fn start(names: &[&str], shaders: &[(String, Vec<u8>)]) -> bool {
    let modules: Option<Vec<_>> = shaders
        .iter()
        .map(|(file, bytes)| Some((file.clone(), words(bytes)?)))
        .collect();
    let names = names.iter().map(|&name| name.to_owned()).collect();
    modules.is_some_and(|modules| TRIED.set(Tried { names, modules }).is_ok())
}

/// Whether the experiment `name` is on.
#[must_use]
pub fn on(name: &str) -> bool {
    TRIED
        .get()
        .is_some_and(|tried| tried.names.iter().any(|tried| tried == name))
}

/// The shader that takes the place of the variant of `root` with `defs`.
pub(crate) fn module(root: &str, defs: &[(String, ShaderDef)]) -> Option<Arc<[u32]>> {
    let tried = TRIED.get().filter(|tried| !tried.modules.is_empty())?;
    let mut file = root.replace("::", ".");
    for (name, value) in defs {
        let value = match *value {
            ShaderDef::Bool(value) => i32::from(value),
            ShaderDef::Int(value) => value,
        };
        file.push_str(&format!("-{name}_{value}").replace("_-", "_m"));
    }
    file.push_str(".spv");
    tried
        .modules
        .iter()
        .find_map(|(name, spirv)| (*name == file).then(|| spirv.clone()))
}
