//! A simple indirect light as a lighting input: the light that bounces off patches of the scene.
//!
//! It shows both ways in which a real technique gets its data. The surface of each pixel comes from the
//! depth of the same frame, for which it asks; what lights it comes from a table by place in the world.
//! The shader is `shaders/bounce/gather.slang`; `python tools/shaders.py build samples/bounce_light/shaders`
//! in the repository's root compiles it.
//!
//! ```no_run
//! use bounce_light::{BounceLight, Patch};
//! use pragma_renderer::core::{LinearRgba, RenderFeature, SceneCommands};
//! use pragma_renderer::d3::Scene3d;
//! use pragma_renderer::pragma_math::{DVec3, Vec3};
//!
//! // For `Renderer::new`.
//! let features: Vec<Box<dyn RenderFeature>> = vec![
//!     Box::new(Scene3d::new().with_lighting_inputs()),
//!     Box::new(BounceLight::default()),
//! ];
//!
//! fn shine(commands: &mut SceneCommands) {
//!     commands.push(Patch {
//!         position: DVec3::ZERO,
//!         normal: Vec3::Y,
//!         radius: 2.0,
//!         radiance: LinearRgba::rgb(8_000.0, 1_000.0, 500.0),
//!     });
//! }
//! ```

use pragma_renderer::core::{
    BuildStage, ByteWriter, ColorLoad, Criticality, DrawState, ExtractContext, GraphBinding,
    InitContext, LinearRgba, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder,
    RingUse, SCENE_COLOR_FORMAT, SceneDepth, ShaderPackage, TextureDesc, ViewDesc, ViewIndex,
};
use pragma_renderer::d3::{LightingInput, SceneData, SceneLayouts};
use pragma_renderer::pragma_math::{DVec3, Vec3};
use pragma_renderer::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    ColorTargetState, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, ShaderStages, TextureSampleType,
    TextureViewDimension, VertexState,
};

/// The compiled shaders.
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The most patches: each pixel looks at all of them.
pub const MAX_PATCHES: usize = 32;

/// The command that adds a patch: a lit disk whose light falls on what is around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Patch {
    /// Its centre in the world.
    pub position: DVec3,
    /// Where it shines to.
    pub normal: Vec3,
    /// In metres.
    pub radius: f32,
    /// What it sends out, in nits: its color times the illuminance on it, over pi.
    pub radiance: LinearRgba,
}

/// Rows of the table for a patch.
const ROWS: usize = 3;
/// Bytes of a row.
const ROW: usize = 16;

/// The feature.
#[derive(Debug, Default)]
pub struct BounceLight {
    patches: Vec<Patch>,
    layout: Option<BindGroupLayout>,
    startup: Option<RenderPipeline>,
    pipeline: Option<RenderPipeline>,
    /// Where the table of each view starts, in rows.
    tables: Vec<(ViewIndex, u32)>,
    ignored: u32,
}

impl RenderFeature for BounceLight {
    fn name(&self) -> &'static str {
        "bounce light"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&pragma_renderer::d3::SHADERS)?;
        cx.shaders().add_package(&SHADERS)?;
        let module = cx.shader_module("bounce::gather")?;
        let layouts = SceneLayouts::new(cx)?;
        let (device, cache) = cx.pipeline_parts();
        let own = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bounce light"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    // How Slang declares `Texture2D<float>`, whose texels are only loaded.
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("bounce light"),
            bind_group_layouts: &[layouts.view, layouts.scene, own, layouts.objects],
        })?;
        self.layout = Some(own);
        self.startup = Some(cache.startup(
            device,
            "bounce::gather",
            &RenderPipelineDescriptor {
                label: Some("bounce light"),
                layout,
                vertex: VertexState {
                    module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(ColorTargetState::from(SCENE_COLOR_FORMAT))],
                }),
            },
        )?);
        cx.release_shader_module(module)
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        for patch in cx.commands::<Patch>() {
            if self.patches.len() < MAX_PATCHES {
                self.patches.push(patch);
            } else {
                self.ignored = self.ignored.saturating_add(1);
            }
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.tables.clear();
        self.pipeline = self.startup.map(|pipeline| cx.current_pipeline(pipeline));
        if self.ignored != 0 {
            let most = MAX_PATCHES as u64;
            let error =
                RenderError::limit_exceeded("patches", most + u64::from(self.ignored), most);
            cx.skipped("patch", self.ignored, error);
        }
        if self.patches.is_empty() {
            return Ok(());
        }
        for at in 0..cx.views().len() {
            let Some(view) = cx.views().get(at).copied() else {
                break;
            };
            let index = view.index();
            // Only the views of the scene have something to light.
            let scene = cx.table().get::<SceneData>();
            if scene.is_none_or(|scene| scene.view(index).is_none()) {
                continue;
            }
            // The surfaces are found through this frame's depth.
            cx.ask::<SceneDepth>(index);
            let size = (1 + ROWS * self.patches.len()) * ROW;
            let size = u32::try_from(size).unwrap_or(u32::MAX);
            let (table, bytes) = cx.ring().alloc(size, RingUse::Table)?;
            let mut w = ByteWriter::new(bytes);
            w.f32s(&[self.patches.len() as f32, 0.0, 0.0, 0.0]);
            for patch in &self.patches {
                let at = (patch.position - view.origin()).as_vec3();
                let normal = patch.normal.normalize_or(Vec3::Y);
                w.f32s(&[at.x, at.y, at.z, patch.radius]);
                w.f32s(&[normal.x, normal.y, normal.z, 0.0]);
                w.f32s(&patch.radiance.to_array());
            }
            self.tables.push((index, table.offset / ROW as u32));
        }
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let index = view.index();
        let (BuildStage::Lighting, Some(&(_, table)), Some(pipeline), Some(layout)) = (
            stage,
            self.tables.iter().find(|(of, _)| *of == index),
            self.pipeline,
            self.layout,
        ) else {
            return Ok(());
        };
        let Some(depth) = graph.written_slot::<SceneDepth>() else {
            return Ok(());
        };
        let Some(size) = graph.texture_desc(depth) else {
            return Ok(());
        };
        let light = graph.create_texture(
            "bounce light",
            TextureDesc::new(size.width, size.height, SCENE_COLOR_FORMAT),
        );
        let mut pass = graph.raster_pass("bounce light");
        let own = pass.bind_group(layout, &[(0, GraphBinding::Texture(depth))]);
        let light = pass.write_color(light, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            let Some(scene) = cx.data::<SceneData>()?.view(index) else {
                return Ok(());
            };
            let mut state = DrawState::new(cx);
            let (group, offset) = cx.view_bind_group();
            state.bind_group(rp, 0, group, &[offset]);
            let (group, offset) = scene.bind_group();
            state.bind_group(rp, 1, group, &[offset]);
            state.bind_group(rp, 2, cx.bind_group(own)?, &[]);
            state.bind_group(rp, 3, cx.instance_bind_group(), &[0]);
            state.pipeline(rp, pipeline);
            rp.draw(0..3, table..table.saturating_add(1));
            Ok(())
        });
        LightingInput::IndirectDiffuse.set(graph, light)
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}
