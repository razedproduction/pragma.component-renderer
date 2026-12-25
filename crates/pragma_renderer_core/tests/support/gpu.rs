//! The GPU adapters the tests run on: every Vulkan adapter there is. `PRAGMA_RENDERER_GPU=required`
//! makes one mandatory, so a CI job cannot pass without its GPU.

use super::rhi::{Adapter, Backends, Instance, InstanceDescriptor};

pub fn gpu_adapters() -> Vec<Adapter> {
    let required = match std::env::var("PRAGMA_RENDERER_GPU").ok().as_deref() {
        None => false,
        Some("required") => true,
        Some(other) => panic!("PRAGMA_RENDERER_GPU is `{other}`: only `required` is known"),
    };
    let vulkan = InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::default()
    };
    let adapters = match Instance::new(&vulkan).try_adapters() {
        Ok(adapters) => adapters,
        Err(error) if required => panic!("no GPU: {error}"),
        Err(_) => Vec::new(),
    };
    assert!(!required || !adapters.is_empty(), "no GPU adapter");
    for adapter in &adapters {
        println!("GPU: {}", adapter.info().name);
    }
    adapters
}
