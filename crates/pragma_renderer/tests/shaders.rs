//! The shaders the renderer ships, as a whole.
#![cfg(all(feature = "2d", feature = "3d"))]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;
#[allow(dead_code)]
#[path = "../../pragma_renderer_core/tests/support/spirv.rs"]
mod spirv;

use pragma_renderer::core::ShaderLibrary;
use pragma_renderer::pragma_rhi::{
    self as rhi, DeviceDescriptor, DeviceFeatures, Instance, InstanceDescriptor,
    ShaderModuleDescriptor, ShaderSource,
};
use pragma_renderer::{core, d2, d3, post};

/// The permutation policy (DECISIONS.md #16, #66): variants for structure only. A larger number
/// here is a decision, not an accident.
#[test]
fn variants_are_for_structure_only_and_every_adapter_takes_them() {
    let mut library = ShaderLibrary::new();
    let mut variants = BTreeMap::new();
    for package in [&core::SHADERS, &d2::SHADERS, &d3::SHADERS, &post::SHADERS] {
        library.add_package(package).unwrap();
        for (root, _, _) in package.variants() {
            *variants.entry(root).or_insert(0) += 1;
        }
    }
    // One each for sprites, 9-slices, glyphs, shapes and tile maps (#156): what they do has little in common.
    // Shadows have two: a tile's old content or none, and the debug views of them (#170).
    // The surroundings have two, what makes them and their background (#172), and ambient occlusion one (#174).
    // The air of a planet has two, its tables and its background (#177); what follows the light of a picture has
    // one (#180), beside the upscaler's (#131).
    // Where everything was in the frame before has one (#184), as have the gathering of frames (#185), ids that do
    // not shake (#186), smooth edges in one picture (#187), and a window that is copied (#189).
    // A night has three: the sky behind the scene, all of it as one image (#194), and the stars (#195).
    // What makes the maps of reflection probes and of the patterns of lights has one (#199, #200).
    // Shapes that a mesh changes to have one (#204). Impostors have four (#205): what takes them, what makes them
    // smaller, what lights them, and what draws only where they are.
    // Shadows in 2D have two: the picture of distances, and what is in it without being drawn (#206).
    // Soft shadows of the sun have one, so that no variant of what is lit has them (#240).
    assert_eq!(variants.len(), 45, "{variants:?}");
    // What draws the scene has one with `discard`, for objects between two levels of detail (#95). The
    // lit shader has both again with lighting inputs, for scenes that ask for them (#98), and there is a
    // second one for materials with maps (#116). Both
    // have one for alpha with and without the inputs (#169), and one for shadows alone, with `discard` and
    // with alpha (#170), and the same three in the light of the surroundings (#172). All of these have a cheaper
    // form (#128), and one more shows what a material says (#175). They are 50 modules in the program, and a
    // scene makes pipelines only of those that it draws with. The prepass has each of its three once more with
    // normals (#174).
    // The three that receive shadows in the light of the surroundings, opaque, with `discard` and with alpha, are
    // there once more with patterns (#200) and once more in the highest tier (#198), so that nobody else pays for them;
    // those with maps also in the highest tier with a coat, grooves and sheen. And each of these again with probes
    // (#199), as not every device takes an array of cube maps.
    for (root, count) in &variants {
        let expected = match *root {
            "pragma::lit" => 37,
            "pragma::lit_maps" => 43,
            "pragma::depth" => 6,
            // Without light, in that of 2D without and with shadows (#206), and in that of the 3D scene (#167).
            "pragma::sprite" | "pragma::slices" | "pragma::tiles" | "pragma::glyphs"
            | "pragma::shapes" => 4,
            // As it is, and with what was found for the view (#180).
            "pragma::output" => 2,
            // For opaque surfaces, and for those with an alpha; the first also for impostors.
            "pragma::motion" => 3,
            "pragma::object_ids" => 2,
            // As `lit_maps`, always with `discard`, and without alpha, layers and views of the material (#205).
            "pragma::impostor" => 12,
            // Without maps and with.
            "pragma::impostor_capture" => 4,
            "pragma::impostor_levels" => 2,
            _ => 1,
        };
        assert_eq!(*count, expected, "{variants:?}");
    }

    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    for adapter in adapters {
        let mut device = adapter
            .request_device_with_features(
                &DeviceDescriptor::default(),
                DeviceFeatures::CUBE_ARRAY_TEXTURES,
            )
            .unwrap();
        for package in [&core::SHADERS, &d2::SHADERS, &d3::SHADERS, &post::SHADERS] {
            for (root, defs, _) in package.variants() {
                library.create_module_with(&mut device, root, defs).unwrap();
            }
        }
    }
}

/// Whether a module has an array of cube maps.
fn has_cube_arrays(bytes: &[u8]) -> bool {
    let words = bytes.as_chunks::<4>().0.iter();
    let words: Vec<_> = words.map(|word| u32::from_le_bytes(*word)).collect();
    let mut at = 5;
    while let Some(&word) = words.get(at) {
        // OpTypeImage: what it is, of what, its dimension (3 is a cube), its depth, and whether it is an array.
        if word & 0xffff == 25 && words[at + 3] == 3 && words[at + 5] == 1 {
            return true;
        }
        at += (word >> 16).max(1) as usize;
    }
    false
}

/// A device may be made without them: only the shaders for scenes with reflection probes have any (#199).
#[test]
fn arrays_of_cubes_are_for_probes_alone() {
    let mut found = 0;
    for package in [&core::SHADERS, &d2::SHADERS, &d3::SHADERS, &post::SHADERS] {
        for (root, defs, code) in package.variants() {
            let probes = defs.iter().any(|(name, _)| *name == "PROBES");
            assert_eq!(has_cube_arrays(code), probes, "{root} {defs:?}");
            found += usize::from(probes);
        }
    }
    assert_eq!(found, 17);
}

/// All compiled shaders of the repository: the crates, their examples, the samples and their tests.
fn compiled(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                compiled(&path, found);
            }
        } else if path.extension().is_some_and(|extension| extension == "spv") {
            found.push(path);
        }
    }
}

/// The files of all of them.
fn all_compiled() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for directory in ["crates", "samples"] {
        compiled(&root.join(directory), &mut files);
    }
    assert!(files.len() > 60, "{}", files.len());
    files
}

/// The RHI refuses none of them, on any backend: not those of the renderer, nor those of the examples, the samples and
/// their tests.
#[test]
fn every_shader_of_the_repository_is_admitted() {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    let files = all_compiled();
    for adapter in adapters {
        let mut device = adapter
            .request_device_with_features(
                &DeviceDescriptor::default(),
                DeviceFeatures::CUBE_ARRAY_TEXTURES,
            )
            .unwrap();
        let mut refused = Vec::new();
        for file in &files {
            let bytes = std::fs::read(file).unwrap();
            let words = bytes.as_chunks::<4>().0.iter();
            let words: Vec<_> = words.map(|word| u32::from_le_bytes(*word)).collect();
            let module = device.create_shader_module(&ShaderModuleDescriptor {
                label: None,
                source: ShaderSource::SpirV(&words),
            });
            match module {
                Ok(module) => device.destroy_shader_module(module).unwrap(),
                Err(error) => refused.push((file, error)),
            }
        }
        println!("{}: {} shaders", adapter.info().name, files.len());
        assert!(refused.is_empty(), "{refused:#?}");
    }
}

/// On a GTX 650 such arrays made the upscaler 13 times as expensive (DECISIONS.md #137).
#[test]
fn no_shader_indexes_an_array_in_its_own_memory_with_what_it_learns_while_running() {
    let bad: Vec<_> = all_compiled()
        .into_iter()
        .map(|file| (spirv::dynamic_arrays(&std::fs::read(&file).unwrap()), file))
        .map(|(arrays, file)| (file, arrays))
        .filter(|(_, arrays)| !arrays.is_empty())
        .collect();
    assert!(
        bad.is_empty(),
        "docs/shaders.md, rules for shaders: {bad:#?}"
    );
}

/// The value of a derivative is undefined where one of four neighbouring pixels does not take it.
#[test]
fn no_shader_takes_derivatives_where_only_some_pixels_come_by() {
    let mut bad = Vec::new();
    for file in all_compiled() {
        let mut functions = BTreeMap::new();
        for function in spirv::torn_derivatives(&std::fs::read(&file).unwrap()) {
            *functions.entry(function).or_insert(0) += 1;
        }
        // `world_normal` in `pragma/maps.slang` takes four behind a branch that is the same for a whole
        // triangle, which SPIR-V does not tell.
        let name = file.file_name().unwrap().to_str().unwrap();
        let maps = [
            "pragma.lit_maps",
            "pragma.impostor_capture",
            "soft.",
            "toon.cloth",
        ];
        if maps.iter().any(|maps| name.starts_with(maps)) {
            functions.retain(|_, count| *count > 4);
        }
        if !functions.is_empty() {
            bad.push((file, functions));
        }
    }
    assert!(
        bad.is_empty(),
        "docs/shaders.md, rules for shaders: {bad:#?}"
    );
}

/// How many instructions of a module make an integer of a float.
fn conversions(bytes: &[u8]) -> usize {
    let words = bytes.as_chunks::<4>().0.iter();
    let words: Vec<_> = words.map(|word| u32::from_le_bytes(*word)).collect();
    let (mut at, mut found) = (5, 0);
    while let Some(&word) = words.get(at) {
        // OpConvertFToU and OpConvertFToS.
        found += usize::from(matches!(word & 0xffff, 109 | 110));
        at += (word >> 16).max(1) as usize;
    }
    found
}

/// Each has a test and a clamp around it in `pragma_rhi`: 2 ms of a frame on a GTX 650 (DECISIONS.md #220).
#[test]
fn what_every_pixel_goes_through_converts_no_float_to_an_integer() {
    let hot = [
        "pragma::lit",
        "pragma::depth",
        "pragma::ambient_occlusion",
        "pragma::develop",
        "pragma::temporal",
        "pragma::upscale",
        "pragma::output",
    ];
    let mut seen = 0;
    for package in [&core::SHADERS, &d2::SHADERS, &d3::SHADERS, &post::SHADERS] {
        for (root, defs, code) in package.variants() {
            // Without the views of what a material has.
            let views = defs.iter().any(|(name, _)| *name == "VIEWS");
            let flat = std::ptr::eq(package, &raw const d2::SHADERS);
            if (hot.contains(&root) || flat) && !views {
                seen += 1;
                assert_eq!(conversions(code), 0, "{root} {defs:?}");
            }
        }
    }
    assert!(seen > hot.len());
}
