//! Shadows of the sun that get softer with the distance of what casts them (DECISIONS.md #240): a pass of its own, so
//! that no shader of a surface has any of it. Surfaces get the result in the place of a lighting input, and a table of
//! shadows without the cascades.

use pragma_renderer_core::pragma_rhi::{
    ColorTargetState, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, TextureFormat, VertexState,
};
use pragma_renderer_core::{
    ColorLoad, GraphTexture, InitContext, LinearRgba, PipelineKey, PrepareContext, RenderError,
    RenderGraphBuilder, SceneDepth, SceneNormals, TextureDesc, ViewDesc,
};

use crate::data::{SceneLayouts, ViewBuffer};
use crate::inputs::{ShadowBindings, ViewInputs};

const FORMAT: TextureFormat = TextureFormat::R8Unorm;

#[derive(Debug, Default)]
pub(crate) struct SoftSun {
    /// None on a device whose shaders cannot read the maps.
    key: Option<PipelineKey>,
    ready: Option<RenderPipeline>,
}

impl SoftSun {
    /// Registers the pipeline, which is compiled when the setting is on for the first time.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        scene: &SceneLayouts,
    ) -> Result<(), RenderError> {
        *self = Self::default();
        let Some(shadows) = scene.scene_with_shadows else {
            return Ok(());
        };
        let module = cx.any_module();
        let (device, cache) = cx.pipeline_parts();
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d soft sun"),
            bind_group_layouts: &[scene.view, shadows],
        })?;
        self.key = Some(cache.register(
            "pragma::soft_sun",
            &[],
            &RenderPipelineDescriptor {
                label: Some("3d soft sun"),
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
                    targets: &[Some(ColorTargetState::from(FORMAT))],
                }),
            },
        )?);
        Ok(())
    }

    /// Gets the pipeline for the settings of this frame, or starts it for those that wait.
    pub(crate) fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        now: bool,
        coming: bool,
    ) -> Result<(), RenderError> {
        self.ready = None;
        let Some(key) = self.key else {
            return Ok(());
        };
        if coming {
            cx.prepare_settings([key])?;
        }
        if now {
            cx.compile_now([key])?;
            self.ready = cx.pipeline(key, None);
        }
        Ok(())
    }

    /// Whether the device can have it at all.
    pub(crate) const fn is_possible(&self) -> bool {
        self.key.is_some()
    }

    pub(crate) const fn is_ready(&self) -> bool {
        self.ready.is_some()
    }

    /// The part of the sun's light that arrives at each pixel of `view`, whose scene uniform is at `offset`; with what
    /// `before` has. None while nobody has drawn the depth and the normals.
    pub(crate) fn build(
        &self,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
        bindings: &ShadowBindings,
        (scene, offset): (ViewBuffer, u32),
        atlas: GraphTexture,
        before: Option<GraphTexture>,
    ) -> Option<GraphTexture> {
        let pipeline = self.ready?;
        let depth = graph.written_slot::<SceneDepth>()?;
        let normals = graph.written_slot::<SceneNormals>()?;
        let (width, height) = view.extent();
        let to = graph.create_texture("3d soft sun", TextureDesc::new(width, height, FORMAT));
        let mut pass = graph.raster_pass("3d soft sun");
        let surface = ViewInputs::of_surface(depth, normals, before);
        let group = bindings.bind(&mut pass, scene, Some(&surface), atlas);
        let to = pass.write_color(to, ColorLoad::Clear(LinearRgba::WHITE));
        pass.record(move |cx, rp| {
            let (view, view_offset) = cx.view_bind_group();
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, view, &[view_offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[offset]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        Some(to)
    }
}
