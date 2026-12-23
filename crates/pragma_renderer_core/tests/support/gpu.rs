//! The GPU adapters the tests run on. `PRAGMA_RENDERER_PROVIDER` is `native` (the default) or
//! `wgpu`; setting it makes an adapter mandatory, so a CI job cannot pass without its GPU.

use super::rhi::{Adapter, Backend, Instance, InstanceDescriptor, Provider};

pub fn gpu_adapters() -> Vec<Adapter> {
    let asked = std::env::var("PRAGMA_RENDERER_PROVIDER").ok();
    let provider = match asked.as_deref() {
        None | Some("native") => Provider::Native,
        Some("wgpu") => Provider::Wgpu,
        Some(other) => panic!("PRAGMA_RENDERER_PROVIDER is `{other}`: native or wgpu"),
    };
    let found = Instance::try_new(&InstanceDescriptor::default(), provider)
        .and_then(|instance| instance.try_adapters());
    let adapters: Vec<_> = match found {
        Ok(adapters) => adapters
            .into_iter()
            .filter(|adapter| adapter.info().backend != Backend::Null)
            .collect(),
        Err(error) if asked.is_some() => panic!("{provider:?}: {error}"),
        Err(_) => Vec::new(),
    };
    assert!(
        asked.is_none() || !adapters.is_empty(),
        "{provider:?} has no adapter"
    );
    for adapter in &adapters {
        println!("{provider:?}: {}", adapter.info().name);
    }
    adapters
}
