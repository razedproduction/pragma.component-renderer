//! The render graph against a naive oracle (proptest) and its typed errors.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use pragma_renderer_core::pragma_rhi::{TextureFormat, TextureUsages, TextureView};
use pragma_renderer_core::{
    ColorLoad, DepthLoad, GraphTexture, ImportedTexture, LinearRgba, RenderGraphBuilder,
    RenderGraphError, SceneColor, TextureDesc,
};
use proptest::prelude::*;

/// A texture view of a throwaway null device: graph compilation never touches the device.
fn view() -> TextureView {
    use pragma_renderer_core::pragma_rhi::{
        DeviceDescriptor, Instance, InstanceDescriptor, TextureDescriptor, TextureViewDescriptor,
    };
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut device = adapter
        .request_device(&DeviceDescriptor::default())
        .unwrap();
    let texture = device
        .create_texture(&TextureDescriptor {
            size: pragma_renderer_core::pragma_rhi::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            usage: TextureUsages::RENDER_ATTACHMENT,
            ..TextureDescriptor::default()
        })
        .unwrap();
    device
        .create_texture_view(texture, &TextureViewDescriptor::default())
        .unwrap()
}

const DESC: TextureDesc = TextureDesc::new(4, 4, TextureFormat::Rgba8Unorm);
const NAMES: [&str; 12] = [
    "p0", "p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11",
];

/// One generated pass: which resource it samples, which it writes (and whether it loads),
/// and whether it has side effects.
#[derive(Debug, Clone)]
struct GenPass {
    sample: Option<usize>,
    write: Option<(usize, bool)>,
    side_effects: bool,
}

fn gen_pass(resources: usize) -> impl Strategy<Value = GenPass> {
    (
        proptest::option::of(0..resources),
        proptest::option::of((0..resources, any::<bool>())),
        proptest::bool::weighted(0.2),
    )
        .prop_map(|(sample, write, side_effects)| GenPass {
            sample,
            write,
            side_effects,
        })
}

/// Builds the graph, skipping accesses a valid program would not make (reads of unwritten
/// resources, two uses of one resource in a pass), and returns the passes as kept.
fn build(passes: &[GenPass], resources: usize) -> (RenderGraphBuilder, Vec<GenPass>) {
    let mut graph = RenderGraphBuilder::new();
    let mut handles: Vec<GraphTexture> = (0..resources)
        .map(|_| graph.create_texture("r", DESC))
        .collect();
    let mut kept = Vec::new();
    for (i, original) in passes.iter().enumerate() {
        let mut generated = original.clone();
        if let Some(r) = generated.sample
            && handles[r].version() == 0
        {
            generated.sample = None;
        }
        if let Some((w, load)) = generated.write {
            if generated.sample == Some(w) {
                generated.write = None;
            } else if load && handles[w].version() == 0 {
                generated.write = Some((w, false));
            }
        }
        let mut pass = graph.raster_pass(NAMES[i]);
        if let Some(r) = generated.sample {
            pass.sample(handles[r]);
        }
        if let Some((w, load)) = generated.write {
            let load = if load {
                ColorLoad::Load
            } else {
                ColorLoad::Clear(LinearRgba::BLACK)
            };
            handles[w] = pass.write_color(handles[w], load);
        }
        if generated.side_effects {
            pass.side_effects();
        }
        pass.record(|_, _| Ok(()));
        kept.push(generated);
    }
    (graph, kept)
}

/// The oracle: version histories replayed naively.
fn oracle(passes: &[GenPass], resources: usize) -> (Vec<(usize, usize)>, Vec<bool>) {
    // producer[r][v] = pass that wrote version v of r
    let mut producers: Vec<Vec<Option<usize>>> = vec![vec![None]; resources];
    let mut readers: Vec<Vec<Vec<usize>>> = vec![vec![Vec::new()]; resources];
    let mut edges = Vec::new();
    let mut reads_of: Vec<Vec<(usize, usize)>> = vec![Vec::new(); passes.len()];
    for (i, pass) in passes.iter().enumerate() {
        if let Some(r) = pass.sample {
            let v = producers[r].len() - 1;
            if let Some(p) = producers[r][v] {
                edges.push((p, i));
            }
            readers[r][v].push(i);
            reads_of[i].push((r, v));
        }
        if let Some((w, load)) = pass.write {
            let v = producers[w].len() - 1;
            if let Some(p) = producers[w][v] {
                edges.push((p, i));
            }
            for &reader in &readers[w][v] {
                edges.push((reader, i));
            }
            if load {
                reads_of[i].push((w, v));
            }
            producers[w].push(Some(i));
            readers[w].push(Vec::new());
        }
    }
    let mut live = vec![false; passes.len()];
    let mut stack: Vec<usize> = (0..passes.len())
        .filter(|&i| passes[i].side_effects)
        .collect();
    while let Some(i) = stack.pop() {
        if live[i] {
            continue;
        }
        live[i] = true;
        for &(r, v) in &reads_of[i] {
            if let Some(p) = producers[r][v] {
                stack.push(p);
            }
        }
    }
    (edges, live)
}

proptest! {
    #[test]
    fn compiles_orders_and_culls_like_the_oracle(
        passes in proptest::collection::vec(gen_pass(4), 1..12),
    ) {
        let (graph, kept) = build(&passes, 4);
        let compiled = graph.compile().expect("a valid graph compiles");
        let (edges, live) = oracle(&kept, 4);
        let order: Vec<&str> = compiled.order().collect();
        let expected: Vec<&str> = (0..kept.len()).filter(|&i| live[i]).map(|i| NAMES[i]).collect();
        prop_assert_eq!(&order, &expected);
        let culled: Vec<&str> = compiled.culled().collect();
        let expected_culled: Vec<&str> = (0..kept.len()).filter(|&i| !live[i]).map(|i| NAMES[i]).collect();
        prop_assert_eq!(culled, expected_culled);
        // Every derived edge between live passes is reported and respected by the order.
        let position = |name: &str| order.iter().position(|n| *n == name);
        let mut reported: Vec<(usize, usize)> = compiled.edges().collect();
        reported.sort_unstable();
        reported.dedup();
        let mut wanted: Vec<(usize, usize)> = edges
            .into_iter()
            .filter(|&(a, b)| live[a] && live[b] && a != b)
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        prop_assert_eq!(&reported, &wanted);
        for (a, b) in reported {
            prop_assert!(position(NAMES[a]) < position(NAMES[b]));
        }
    }
}

#[test]
fn reading_an_unwritten_texture_is_an_error() {
    let mut graph = RenderGraphBuilder::new();
    let t = graph.create_texture("never written", DESC);
    let mut pass = graph.raster_pass("reader");
    pass.sample(t);
    pass.side_effects();
    drop(pass);
    assert!(matches!(
        graph.compile(),
        Err(RenderGraphError::ReadBeforeWrite { resource, .. }) if resource == "never written"
    ));
}

#[test]
fn sampling_an_attachment_is_a_conflict() {
    let mut graph = RenderGraphBuilder::new();
    let t = graph.create_texture("t", DESC);
    let mut first = graph.raster_pass("first");
    let t = first.write_color(t, ColorLoad::Clear(LinearRgba::BLACK));
    drop(first);
    let mut second = graph.raster_pass("second");
    second.sample(t);
    second.write_color(t, ColorLoad::Load);
    drop(second);
    assert!(matches!(
        graph.compile(),
        Err(RenderGraphError::UsageConflict { .. })
    ));
}

/// Soft particles: tested against the depth that their shader reads.
#[test]
fn a_depth_that_is_only_read_may_be_sampled() {
    for (sampled_first, written) in [(false, false), (true, false), (false, true)] {
        let mut graph = RenderGraphBuilder::new();
        let depth = TextureDesc::new(64, 64, TextureFormat::Depth32Float);
        let depth = graph.create_texture("depth", depth);
        let mut first = graph.raster_pass("first");
        let depth = first.write_depth(depth, DepthLoad::Clear(0.0));
        drop(first);
        let mut second = graph.raster_pass("second");
        if sampled_first {
            second.sample(depth);
            second.read_depth(depth);
        } else {
            second.read_depth(depth);
            second.sample(depth);
        }
        second.side_effects();
        drop(second);
        if !written {
            graph.compile().unwrap();
            continue;
        }
        // What writes it may still not sample it.
        let mut third = graph.raster_pass("third");
        third.sample(depth);
        third.write_depth(depth, DepthLoad::Load);
        drop(third);
        assert!(matches!(
            graph.compile(),
            Err(RenderGraphError::UsageConflict { .. })
        ));
    }
}

#[test]
fn duplicate_names_and_missing_slots_are_errors() {
    let mut graph = RenderGraphBuilder::new();
    assert!(matches!(
        graph.slot::<SceneColor>(),
        Err(RenderGraphError::MissingSlot {
            slot: "SceneColor",
            ..
        })
    ));
    drop(graph.raster_pass("same"));
    drop(graph.raster_pass("same"));
    assert!(matches!(
        graph.compile(),
        Err(RenderGraphError::DuplicatePass { .. })
    ));
}

#[test]
fn imported_textures_need_the_usages_passes_use() {
    let mut graph = RenderGraphBuilder::new();
    let imported = graph.import_texture(
        "swapchain",
        ImportedTexture {
            view: view(),
            desc: DESC,
            usage: TextureUsages::COPY_DST,
        },
    );
    let mut pass = graph.raster_pass("draw");
    pass.write_color(imported, ColorLoad::Load);
    drop(pass);
    assert!(matches!(
        graph.compile(),
        Err(RenderGraphError::MissingUsage { .. })
    ));
}

#[test]
fn writes_to_imported_textures_keep_their_producers() {
    let mut graph = RenderGraphBuilder::new();
    let scene = graph.create_texture("scene", DESC);
    let output = graph.import_texture(
        "output",
        ImportedTexture {
            view: view(),
            desc: DESC,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        },
    );
    let mut draw = graph.raster_pass("draw");
    let scene = draw.write_color(scene, ColorLoad::Clear(LinearRgba::BLACK));
    drop(draw);
    drop(graph.raster_pass("unused"));
    let mut resolve = graph.raster_pass("resolve");
    resolve.sample(scene);
    resolve.write_color(output, ColorLoad::Load);
    drop(resolve);
    let compiled = graph.compile().unwrap();
    assert_eq!(compiled.order().collect::<Vec<_>>(), ["draw", "resolve"]);
    assert_eq!(compiled.culled().collect::<Vec<_>>(), ["unused"]);
    let dot = compiled.to_dot();
    assert!(dot.contains("\"draw\" -> \"resolve\""), "{dot}");
    assert!(
        dot.contains("\"unused\" [shape=box, style=dashed]"),
        "{dot}"
    );
}
