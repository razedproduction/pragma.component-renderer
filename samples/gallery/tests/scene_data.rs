//! What an extension reads of the scene: the lists of the renderer and lists of its own, in a compute
//! shader, against what the scene was made of.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]

use std::sync::{Arc, Mutex};

use gallery::{Content, Gallery, features, models, pool};
use pragma_renderer::core::{
    BuildStage, Criticality, GraphBinding, InitContext, LargeTransform, Listed, MaterialDesc,
    MeshData, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, Renderer,
    RendererDescriptor, ShaderPackage, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{
    MeshInstance, MeshInstanceId, Scene3dCommands, SceneData, SceneLayouts, VisibleObjects,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Vec3};
use pragma_renderer::pragma_rhi as rhi;
use pragma_renderer::pragma_rhi::{
    Backend, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ComputePipeline,
    ComputePipelineDescriptor, PipelineLayoutDescriptor, ShaderStages,
};

#[path = "../../../crates/pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

static SHADERS: ShaderPackage = include!("shaders/package.rs");

/// Rows for objects, and as many for lights.
const ROWS: u64 = 64;
const ROW: u64 = 64;

/// What the CPU gave out, for the test.
#[derive(Default)]
struct Told {
    found: Option<Buffer>,
    resident: Vec<MeshInstanceId>,
    /// Instances of the first view, its lights and its clusters.
    seen: u32,
    lights: u32,
    clusters: [u32; 3],
}

/// Reads all resident objects and the lights of the first view.
#[derive(Default)]
struct Probe {
    layout: Option<BindGroupLayout>,
    pipeline: Option<ComputePipeline>,
    params: Option<Buffer>,
    found: Option<Buffer>,
    all: Vec<Listed>,
    told: Arc<Mutex<Told>>,
}

impl RenderFeature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&SHADERS)?;
        let layouts = SceneLayouts::new(cx)?;
        let module = cx.shader_module("probe::scene")?;
        let device = cx.device();
        let buffer = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        };
        let own = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("probe"),
            entries: &[
                buffer(0, BufferBindingType::Storage { read_only: false }),
                buffer(1, BufferBindingType::Uniform),
            ],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("probe"),
            bind_group_layouts: &[layouts.view, layouts.scene, own, layouts.objects],
        })?;
        self.layout = Some(own);
        self.pipeline = Some(device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("probe"),
            layout,
            module,
            entry_point: Some("read_scene"),
        })?);
        let mut buffer = |size, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some("probe"),
                size,
                usage: usage | BufferUsages::COPY_DST,
            })
        };
        self.params = Some(buffer(16, BufferUsages::UNIFORM)?);
        let found = buffer(
            2 * ROWS * ROW,
            BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        )?;
        self.found = Some(found);
        self.told.lock().unwrap().found = Some(found);
        cx.release_shader_module(module)
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let index = ViewIndex(0);
        self.all.clear();
        let mut told = self.told.lock().unwrap();
        told.resident.clear();
        for (id, listed) in cx.table().get::<VisibleObjects>().unwrap().resident() {
            self.all.push(listed);
            told.resident.push(id);
        }
        let view = cx.table().get::<SceneData>().unwrap().view(index).unwrap();
        told.seen = view.objects().end - view.objects().start;
        told.lights = view.lights();
        told.clusters = view.clusters();
        let range = cx.list_objects(index, &self.all)?;
        let params = [range.start, range.end - range.start, ROWS as u32, 0];
        let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
        cx.device().write_buffer(self.params.unwrap(), 0, &bytes)?;
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let index = view.index();
        if stage != BuildStage::Lighting || index != ViewIndex(0) {
            return Ok(());
        }
        let (pipeline, found) = (self.pipeline.unwrap(), self.found.unwrap());
        let whole = |buffer| {
            GraphBinding::ExternalBuffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            })
        };
        let size = 2 * ROWS * ROW;
        let target = graph.import_buffer("found", found, size, BufferUsages::STORAGE);
        let mut pass = graph.compute_pass("probe");
        let own = pass.bind_group(
            self.layout.unwrap(),
            &[(0, whole(found)), (1, whole(self.params.unwrap()))],
        );
        let _ = pass.write_buffer(target);
        pass.side_effects();
        pass.record(move |cx, cp| {
            let Some(scene) = cx.data::<SceneData>()?.view(index) else {
                return Ok(());
            };
            cp.set_pipeline(pipeline);
            let (group, offset) = cx.view_bind_group();
            cp.set_bind_group(0, group, &[offset]);
            let (group, offset) = scene.bind_group();
            cp.set_bind_group(1, group, &[offset]);
            cp.set_bind_group(2, cx.bind_group(own)?, &[]);
            cp.set_bind_group(3, cx.instance_bind_group(), &[0]);
            cp.dispatch_workgroups(ROWS as u32 / 8, 1, 1);
            Ok(())
        });
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

#[test]
fn a_compute_shader_reads_objects_and_lights() {
    let mut adapters = rhi::Instance::new(&rhi::InstanceDescriptor::null()).adapters();
    adapters.extend(gpu::gpu_adapters());
    let (lo, hi) = models::teapot(12).unwrap().bounds();
    for adapter in adapters {
        for skinned in [false, true] {
            let content = Content {
                night: true,
                skinned,
                ..Content::default()
            };
            let told = Arc::new(Mutex::new(Told::default()));
            let (mut list, types) = features(content);
            list.push(Box::new(Probe {
                told: Arc::clone(&told),
                ..Probe::default()
            }));
            let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), list).unwrap();
            let mut gallery = Gallery::with(renderer, types, (320, 180), content).unwrap();
            let pool = pool(2).unwrap();
            // Behind the scene: nothing is seen, and all of it is still resident.
            let mut view = gallery.view;
            view.rotation = Quat::from_rotation_y(3.0);
            let mut commands = gallery.renderer.commands();
            commands.update_camera(gallery.camera, view);
            // And one that is hidden.
            let cube = commands.add_mesh(MeshData::cube(1.0).unwrap());
            let gray = commands.add_material(MaterialDesc::default());
            let mut hidden = MeshInstance::new(cube, gray, LargeTransform::IDENTITY);
            hidden.visible = false;
            let _ = commands.spawn_mesh(hidden);
            gallery.renderer.apply(commands).unwrap();
            gallery.picture(&pool, 3).unwrap();
            {
                let told = told.lock().unwrap();
                // The floor, seven models and two walls.
                assert_eq!((told.resident.len(), told.seen), (10, 1));
                assert!(gallery.front.iter().all(|id| told.resident.contains(id)));
            }
            let mut commands = gallery.renderer.commands();
            commands.update_camera(gallery.camera, gallery.view);
            commands.despawn_mesh(gallery.front[1]);
            gallery.renderer.apply(commands).unwrap();
            gallery.picture(&pool, 3).unwrap();
            let told = told.lock().unwrap();
            assert_eq!(told.resident.len(), 9, "one is gone");
            assert_eq!((told.seen, told.lights), (9, 5));
            assert!(told.clusters.iter().all(|n| *n > 1));
            if adapter.info().backend == Backend::Null {
                continue;
            }
            let found = told.found.unwrap();
            let device = gallery.renderer.device_mut();
            let bytes = device.read_buffer(found, 0, 2 * ROWS * ROW).unwrap();
            let values: Vec<f32> = bytes
                .chunks(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            let row = |i: usize, lane: usize| {
                let at = i * 16 + lane * 4;
                Vec3::new(values[at], values[at + 1], values[at + 2])
            };
            // The teapot on the left.
            let at = told.resident.iter().position(|id| *id == gallery.front[0]);
            let at = at.unwrap();
            let turn = Quat::from_rotation_y(-0.5);
            let camera = gallery.view.position;
            let place = (DVec3::new(-3.6, 0.0, 0.6) - camera).as_vec3();
            assert!((row(at, 0) - place - turn * ((lo + hi) * 0.5)).length() < 1e-3);
            let half = (hi - lo) * 0.5;
            for (lane, axis) in [(1, Vec3::X), (2, Vec3::Y), (3, Vec3::Z)] {
                let expected = turn * (axis * half.dot(axis));
                assert!((row(at, lane) - expected).length() < 1e-3, "{lane}");
            }
            // The orange lamp is one of the lights.
            let lights = ROWS as usize..ROWS as usize + 5;
            let lamp = (DVec3::new(-1.7, 1.3, 2.9) - camera).as_vec3();
            let lamps: Vec<_> = lights
                .filter(|i| (row(*i, 0) - lamp).length() < 1e-3)
                .collect();
            assert_eq!(lamps.len(), 1);
            let (color, reach) = (row(lamps[0], 1), values[lamps[0] * 16 + 3]);
            assert!(color.x > 0.0 && (color.y / color.x - 0.6).abs() < 1e-3);
            assert!(reach > 1.0 && values[lamps[0] * 16 + 11] == 1.0, "{reach}");
        }
    }
}
