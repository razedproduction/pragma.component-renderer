//! The shaders the renderer ships, as a whole.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use pragma_renderer::core::ShaderLibrary;
use pragma_renderer::pragma_rhi::{DeviceDescriptor, Instance, InstanceDescriptor};
use pragma_renderer::{core, d2, d3};

/// The permutation policy (DECISIONS.md #16, #66): variants for structure only. A larger number
/// here is a decision, not an accident.
#[test]
fn every_root_has_one_variant_and_every_adapter_takes_it() {
    let mut library = ShaderLibrary::new();
    let mut variants = BTreeMap::new();
    for package in [&core::SHADERS, &d2::SHADERS, &d3::SHADERS] {
        library.add_package(package).unwrap();
        for (root, _, _) in package.variants() {
            *variants.entry(root).or_insert(0) += 1;
        }
    }
    assert_eq!(variants.len(), 10, "{variants:?}");
    assert!(variants.values().all(|&count| count == 1), "{variants:?}");

    let mut adapters = Instance::new(&InstanceDescriptor::default()).adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    for adapter in adapters {
        let mut device = adapter
            .request_device(&DeviceDescriptor::default())
            .unwrap();
        for root in variants.keys() {
            library.create_module(&mut device, root).unwrap();
        }
    }
}
