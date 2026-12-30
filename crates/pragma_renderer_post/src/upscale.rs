//! The edge-adaptive upscaler (DECISIONS.md #131).

use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    ColorTargetState, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, ShaderStages, TextureSampleType, TextureView,
    TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    BuildStage, ColorLoad, Criticality, GraphBinding, GraphTexture, InitContext, LastExposure,
    LinearRgba, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings,
    SCENE_COLOR_FORMAT, SceneColor, TextureDesc, ViewDesc,
};

/// How [`Upscale`] works, in the renderer's settings.
///
/// ```
/// use pragma_renderer_core::RenderSettings;
/// use pragma_renderer_post::UpscaleSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(UpscaleSettings { sharpness: 0.8 });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpscaleSettings {
    /// How much the picture is sharpened after it has its size, from 0, which leaves out that pass, to 1.
    pub sharpness: f32,
}

impl Default for UpscaleSettings {
    fn default() -> Self {
        Self { sharpness: 0.5 }
    }
}

/// Brings a scene with an internal [resolution](pragma_renderer_core::RenderResolution) to the size of the
/// view: along the edges in it, and sharpened ([`UpscaleSettings`]). Without this feature the renderer
/// filters bilinearly. In views at their native resolution it does nothing.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{Renderer, RendererDescriptor};
/// use pragma_renderer_post::Upscale;
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// // After the features that draw the scene, or before them.
/// let renderer = Renderer::new(
///     &adapter,
///     &RendererDescriptor::default(),
///     vec![Box::new(Upscale::new())],
/// )?;
/// # drop(renderer);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct Upscale {
    layout: Option<BindGroupLayout>,
    /// Upscale and sharpen, as registered.
    pipelines: Option<[RenderPipeline; 2]>,
    /// Where nothing measures the light.
    nothing: Option<TextureView>,
    /// Those of this frame.
    current: Option<[RenderPipeline; 2]>,
    /// In percent.
    sharpness: u32,
}

impl Upscale {
    /// The feature.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn pass(
        &self,
        graph: &mut RenderGraphBuilder,
        name: &'static str,
        pipeline: RenderPipeline,
        from: GraphTexture,
        to: GraphTexture,
    ) -> GraphTexture {
        let (Some(layout), Some(nothing)) = (self.layout, self.nothing) else {
            return from;
        };
        let sharpness = self.sharpness;
        let exposure = graph.written_slot::<LastExposure>();
        let exposure = exposure.map_or(
            GraphBinding::ExternalTexture(nothing),
            GraphBinding::Texture,
        );
        let mut pass = graph.raster_pass(name);
        let group = pass.bind_group(layout, &[(0, GraphBinding::Texture(from)), (1, exposure)]);
        let to = pass.write_color(to, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            let (view, offset) = cx.view_bind_group();
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[]);
            rp.draw(0..3, sharpness..sharpness.saturating_add(1));
            Ok(())
        });
        to
    }
}

impl RenderFeature for Upscale {
    fn name(&self) -> &'static str {
        "upscale"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        let module = cx.shader_module("pragma::upscale")?;
        let view = cx.layouts().view;
        let nothing = cx.assets().nothing().view;
        let (device, cache) = cx.pipeline_parts();
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("upscale (group 1)"),
            entries: &[(0, ShaderStages::FRAGMENT), (1, ShaderStages::VERTEX)].map(
                |(binding, visibility)| BindGroupLayoutEntry {
                    binding,
                    visibility,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
            ),
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("upscale"),
            bind_group_layouts: &[view, layout],
        })?;
        let mut make = |label, entry| {
            cache.startup(
                device,
                "pragma::upscale",
                &RenderPipelineDescriptor {
                    label: Some(label),
                    layout: pipeline_layout,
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
                        entry_point: Some(entry),
                        targets: &[Some(ColorTargetState::from(SCENE_COLOR_FORMAT))],
                    }),
                },
            )
        };
        self.pipelines = Some([make("upscale", "fs")?, make("sharpen", "fs_sharpen")?]);
        self.layout = Some(layout);
        self.nothing = Some(nothing);
        cx.release_shader_module(module)
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        match settings.get::<UpscaleSettings>() {
            Some(settings) if !(0.0..=1.0).contains(&settings.sharpness) => Err(
                RenderError::invalid("upscale settings", "sharpness is not in 0..=1"),
            ),
            _ => Ok(()),
        }
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let settings = cx.settings().get::<UpscaleSettings>();
        let sharpness = settings.copied().unwrap_or_default().sharpness;
        // In 0..=100 after the validation; `as` saturates.
        self.sharpness = pragma_renderer_core::pragma_math::scalar::round(sharpness * 100.0) as u32;
        cx.capture(&self.sharpness.to_le_bytes());
        self.current = self
            .pipelines
            .map(|pipelines| pipelines.map(|pipeline| cx.current_pipeline(pipeline)));
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        // The frames of a temporal view become one picture of its size, by `Smooth`.
        if stage != BuildStage::Upscale || view.is_temporal() {
            return Ok(());
        }
        let (Some([upscale, sharpen]), Some(scene)) =
            (self.current, graph.written_slot::<SceneColor>())
        else {
            return Ok(());
        };
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        let to = graph.create_texture("upscaled color", desc);
        let mut color = self.pass(graph, "upscale", upscale, scene, to);
        if self.sharpness > 0 {
            let to = graph.create_texture("sharpened color", desc);
            color = self.pass(graph, "sharpen", sharpen, color, to);
        }
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}
