//! Ambient occlusion from the depth of the screen (DECISIONS.md #40, #174): a feature of its own that
//! uses nothing but what every feature may, and gives its result to [`LightingInput::AmbientOcclusion`].

use std::num::NonZeroU64;

use pragma_renderer_core::experiments;
use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState,
    FragmentState, Limits, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, ShaderStages, TextureFormat, TextureSampleType,
    TextureView, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    BuildStage, ByteWriter, ColorLoad, Criticality, GraphBinding, GraphTexture, InitContext,
    LinearRgba, PipelineKey, PrepareContext, QualityLevel, RenderError, RenderFeature,
    RenderGraphBuilder, RenderSettings, SceneDepth, SceneNormals, TextureDesc, ViewDesc,
};

use crate::inputs::{LightingInput, texel};

const ROOT: &str = "pragma::ambient_occlusion";
const PARAMS_BYTES: u64 = 16;
/// The visibility, and the depth in the rest.
const PACKED: TextureFormat = TextureFormat::Rgba8Unorm;
/// Of the experiments.
const FLOATS: TextureFormat = TextureFormat::Rg16Float;
const LINEAR: TextureFormat = TextureFormat::R16Float;
const ENTRIES: [(&str, TextureFormat); 3] = [
    ("fs_horizons", PACKED),
    ("fs_blur", PACKED),
    ("fs_spread", TextureFormat::R8Unorm),
];

/// How many places [`AmbientOcclusion`] looks at for each pixel of the half resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum AmbientOcclusionQuality {
    /// No pass is drawn.
    Off,
    /// 8 of them.
    Low,
    /// 16 of them.
    #[default]
    Medium,
    /// 36 of them.
    High,
}

/// None in [`Low`](QualityLevel::Low).
impl From<QualityLevel> for AmbientOcclusionQuality {
    fn from(level: QualityLevel) -> Self {
        match level {
            QualityLevel::Low => Self::Off,
            QualityLevel::Medium => Self::Low,
            QualityLevel::High | QualityLevel::Ultra => Self::High,
        }
    }
}

/// How [`AmbientOcclusion`] works, in the renderer's settings. Without these settings it is off.
///
/// ```
/// use pragma_renderer_3d::{AmbientOcclusionQuality, AmbientOcclusionSettings};
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(AmbientOcclusionSettings {
///     quality: AmbientOcclusionQuality::Low,
///     ..AmbientOcclusionSettings::default()
/// });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AmbientOcclusionSettings {
    /// How exact it is.
    pub quality: AmbientOcclusionQuality,
    /// How far away something may be to take light from a point, in metres: more than 0, at most 100. For
    /// what is larger, light that knows the scene is needed.
    pub radius: f32,
    /// More than 1 makes it darker than it is, less than 1 brighter: 0.25 to 4.
    pub power: f32,
}

impl Default for AmbientOcclusionSettings {
    fn default() -> Self {
        Self {
            quality: AmbientOcclusionQuality::Medium,
            radius: 0.5,
            power: 1.0,
        }
    }
}

impl AmbientOcclusionSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get().copied().unwrap_or(Self {
            quality: AmbientOcclusionQuality::Off,
            ..Self::default()
        })
    }

    pub(crate) const fn is_on(&self) -> bool {
        !matches!(self.quality, AmbientOcclusionQuality::Off)
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let reason = if !(self.radius > 0.0 && self.radius <= 100.0) {
            "radius is not in 0..=100, or 0"
        } else if !(0.25..=4.0).contains(&self.power) {
            "power is not in 0.25..=4"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("ambient occlusion settings", reason))
    }

    fn bytes(&self) -> [u8; PARAMS_BYTES as usize] {
        let (slices, steps) = match self.quality {
            AmbientOcclusionQuality::Off | AmbientOcclusionQuality::Low => (1, 4),
            AmbientOcclusionQuality::Medium => (2, 4),
            AmbientOcclusionQuality::High => (3, 6),
        };
        let mut bytes = [0; PARAMS_BYTES as usize];
        let mut w = ByteWriter::new(&mut bytes);
        w.f32s(&[self.radius, self.power]);
        w.u32(slices);
        w.u32(steps);
        bytes
    }
}

/// Takes ambient light from where near surfaces are in its way: from corners, and from under things
/// (DECISIONS.md #40, #174). It sees only what the camera sees. Light of the sun and of lamps is not
/// changed.
///
/// List it after [`Scene3d`](crate::Scene3d), and set [`AmbientOcclusionSettings`]. The scene takes it in
/// views with [`Surroundings`](crate::Surroundings), and with
/// [`with_lighting_inputs`](crate::Scene3d::with_lighting_inputs) in all. A feature after it finds the
/// result in [`LightingInput::AmbientOcclusion`]; what one before it gave there is multiplied by nothing
/// and lost.
///
/// ```
/// use pragma_renderer_3d::{AmbientOcclusion, AmbientOcclusionSettings, Scene3d};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{RenderSettings, Renderer, RendererDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let mut renderer = Renderer::new(
///     &adapter,
///     &RendererDescriptor::default(),
///     vec![
///         Box::new(Scene3d::new().with_lighting_inputs()),
///         Box::new(AmbientOcclusion::new()),
///     ],
/// )?;
/// let mut settings = RenderSettings::default();
/// settings.set(AmbientOcclusionSettings::default());
/// renderer.apply_settings(settings)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct AmbientOcclusion {
    layout: Option<BindGroupLayout>,
    keys: Option<[PipelineKey; 3]>,
    linear: Option<PipelineKey>,
    params: Option<Buffer>,
    /// What is in it.
    written: Option<[u8; PARAMS_BYTES as usize]>,
    nothing: Option<TextureView>,
    /// Those of this frame, while it is on.
    current: Option<[RenderPipeline; 3]>,
    linear_now: Option<RenderPipeline>,
}

impl AmbientOcclusion {
    /// The feature.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl RenderFeature for AmbientOcclusion {
    fn name(&self) -> &'static str {
        "ambient occlusion"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        *self = Self::default();
        cx.shaders().add_package(&crate::SHADERS)?;
        let view = cx.layouts().view;
        let texture = |binding, sample_type| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
        };
        let plain = TextureSampleType::Float { filterable: false };
        let module = cx.any_module();
        let (device, cache) = cx.pipeline_parts();
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("ambient occlusion (group 1)"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(PARAMS_BYTES),
                    },
                },
                texture(1, plain),
                texture(2, plain),
                texture(3, plain),
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("ambient occlusion"),
            bind_group_layouts: &[view, layout],
        })?;
        // They are compiled when it is on for the first time.
        let mut make = |(entry, format): (&str, TextureFormat)| {
            cache.register(
                ROOT,
                &[],
                &RenderPipelineDescriptor {
                    label: Some(entry),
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
                        targets: &[Some(ColorTargetState::from(format))],
                    }),
                },
            )
        };
        let mut entries = ENTRIES;
        if experiments::on("ao_float") {
            entries[0].1 = FLOATS;
            entries[1].1 = FLOATS;
        }
        if experiments::on("ao_linear") {
            self.linear = Some(make(("fs_linear", LINEAR))?);
        }
        let [a, b, c] = entries;
        self.keys = Some([make(a)?, make(b)?, make(c)?]);
        self.layout = Some(layout);
        self.params = Some(device.create_buffer(&BufferDescriptor {
            label: Some("ambient occlusion"),
            size: PARAMS_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })?);
        self.nothing = Some(texel(device, [0; 4])?);
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        AmbientOcclusionSettings::of(settings).validate()
    }

    fn quality(&self, level: QualityLevel, _: &Limits, settings: &mut RenderSettings) {
        settings.set(AmbientOcclusionSettings {
            quality: level.into(),
            ..AmbientOcclusionSettings::default()
        });
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.current = None;
        if let (Some(keys), Some(coming)) = (self.keys, cx.coming_settings())
            && AmbientOcclusionSettings::of(coming).is_on()
        {
            cx.prepare_settings(keys)?;
        }
        let settings = AmbientOcclusionSettings::of(cx.settings());
        let (Some(keys), Some(params), true) = (self.keys, self.params, settings.is_on()) else {
            return Ok(());
        };
        cx.compile_now(keys.into_iter().chain(self.linear))?;
        self.linear_now = self.linear.and_then(|key| cx.pipeline(key, None));
        let [a, b, c] = keys.map(|key| cx.pipeline(key, None));
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            return Ok(());
        };
        let bytes = settings.bytes();
        if self.written != Some(bytes) {
            cx.device().write_buffer(params, 0, &bytes)?;
            self.written = Some(bytes);
        }
        cx.capture(&bytes);
        cx.ask_all::<SceneDepth>();
        cx.ask_all::<SceneNormals>();
        self.current = Some([a, b, c]);
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let (Some(pipelines), Some(layout), Some(params), Some(nothing), BuildStage::Lighting) =
            (self.current, self.layout, self.params, self.nothing, stage)
        else {
            return Ok(());
        };
        let Some(depth) = graph.written_slot::<SceneDepth>() else {
            return Ok(());
        };
        let none = GraphBinding::ExternalTexture(nothing);
        let normals = graph.written_slot::<SceneNormals>();
        let normals = normals.map_or(none, GraphBinding::Texture);
        let params = GraphBinding::ExternalBuffer(BufferBinding {
            buffer: params,
            offset: 0,
            size: NonZeroU64::new(PARAMS_BYTES),
        });
        let (width, height) = view.extent();
        let half = (width.div_ceil(2), height.div_ceil(2));
        let packed = if experiments::on("ao_float") {
            FLOATS
        } else {
            PACKED
        };
        let [a, b, c] = pipelines;
        let linear = self
            .linear_now
            .map(|pipeline| ("ambient occlusion distances", half, LINEAR, pipeline));
        let steps = [
            ("ambient occlusion", half, packed, a),
            ("ambient occlusion blur", half, packed, b),
            ("ambient occlusion spread", (width, height), ENTRIES[2].1, c),
        ];
        let mut before: Option<GraphTexture> = None;
        for (name, (width, height), format, pipeline) in linear.into_iter().chain(steps) {
            let to = graph.create_texture(name, TextureDesc::new(width, height, format));
            let mut pass = graph.raster_pass(name);
            let group = pass.bind_group(
                layout,
                &[
                    (0, params),
                    (1, GraphBinding::Texture(depth)),
                    (
                        2,
                        if name == "ambient occlusion" {
                            normals
                        } else {
                            none
                        },
                    ),
                    (3, before.map_or(none, GraphBinding::Texture)),
                ],
            );
            let to = pass.write_color(to, ColorLoad::Clear(LinearRgba::WHITE));
            pass.record(move |cx, rp| {
                let (view, offset) = cx.view_bind_group();
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, view, &[offset]);
                rp.set_bind_group(1, cx.bind_group(group)?, &[]);
                rp.draw(0..3, 0..1);
                Ok(())
            });
            before = Some(to);
        }
        match before {
            Some(factor) => LightingInput::AmbientOcclusion.set(graph, factor),
            None => Ok(()),
        }
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}
