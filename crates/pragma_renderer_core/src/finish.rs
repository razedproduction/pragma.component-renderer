//! What the renderer does to the opaque scene of a view before the others see it: from four samples to
//! one (DECISIONS.md #130), and from the internal resolution to that of the view (#131).

use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    ColorTargetState, CompareFunction, DepthStencilState, Device, Extent3d, FragmentState,
    MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, ShaderModule, ShaderStages, TextureDescriptor, TextureFormat,
    TextureSampleType, TextureUsages, TextureViewDimension, VertexState,
};

use crate::runtime::RuntimePipelines;
use crate::{
    AntiAliasing, BindLayouts, ColorLoad, DepthLoad, FrameReport, GraphBinding, GraphTexture,
    OBJECT_ID_FORMAT, RenderError, RenderGraphBuilder, RenderWarning, RuntimePipeline,
    SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, SceneObjectIds, ShaderLibrary,
    Slot, TextureDesc, ViewDesc,
};

/// The targets that a scene has, in the order of the arrays here and of the bindings in the shaders.
const TARGETS: [TextureFormat; 3] = [SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, OBJECT_ID_FORMAT];

/// Pipelines of a kind, each with the layout of its group 1, in the order of [`TARGETS`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Passes<const N: usize> {
    layouts: [BindGroupLayout; N],
    pipelines: [RenderPipeline; N],
}

#[derive(Debug, Default)]
enum Stage<const N: usize> {
    #[default]
    None,
    Waiting([BindGroupLayout; N], [RuntimePipeline; N]),
    Ready(Passes<N>),
    Failed,
}

/// The pipelines are asked for when the first view needs them, and come as all run-time pipelines do.
#[derive(Debug, Default)]
pub(crate) struct Finish {
    resolve: Stage<1>,
    rescale: Stage<3>,
    /// Whether the device has targets with four samples.
    four: Option<bool>,
    /// The modes that were reported as missing, a bit for each.
    reported: u8,
}

/// What a view gets that asked for an [`AntiAliasing`] mode:
/// [`PrepareContext::anti_aliasing`](crate::PrepareContext::anti_aliasing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AntiAliasingState {
    /// The mode that it asked for, or the next lower one that the device has.
    pub mode: AntiAliasing,
    /// Whether what the renderer needs for that is there. Until then views have one sample.
    pub ready: bool,
}

impl AntiAliasingState {
    /// The samples in this frame, for [`ViewDesc::with_samples`].
    #[must_use]
    pub const fn samples(self) -> u32 {
        if self.ready { self.mode.samples() } else { 1 }
    }
}

/// What making pipelines takes.
pub(crate) struct Maker<'a> {
    pub device: &'a mut Device,
    pub shaders: &'a ShaderLibrary,
    pub layouts: &'a BindLayouts,
    pub runtime: &'a mut RuntimePipelines,
    /// Stands in descriptors, which ignore it.
    pub module: ShaderModule,
    pub report: &'a mut FrameReport,
}

impl<const N: usize> Stage<N> {
    const fn ready(&self) -> Option<Passes<N>> {
        match self {
            Self::Ready(passes) => Some(*passes),
            _ => None,
        }
    }

    const fn is_waiting(&self) -> bool {
        matches!(self, Self::Waiting(..))
    }

    /// Goes on, and says whether the pipelines are there. `recipes` are the fragment entries of the root.
    fn advance(
        &mut self,
        maker: &mut Maker<'_>,
        executor: Option<&Executor>,
        root: &'static str,
        entries: [&'static str; N],
    ) -> Result<bool, RenderError> {
        let result = match (&*self, executor) {
            (Self::None, Some(executor)) => request(maker, executor, root, entries)
                .map(|(layouts, pipelines)| *self = Self::Waiting(layouts, pipelines)),
            (Self::Waiting(layouts, waiting), _) => {
                let layouts = *layouts;
                collect(waiting.map(|id| maker.runtime.get(id))).map(|found| {
                    if let Some(pipelines) = collect_some(found) {
                        *self = Self::Ready(Passes { layouts, pipelines });
                    }
                })
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            if error.is_device_lost() {
                return Err(error);
            }
            *self = Self::Failed;
            maker.report.warn(RenderWarning::PipelineFailed { error });
        }
        Ok(matches!(self, Self::Ready(_)))
    }
}

/// All of them, or the first error.
fn collect<T: Copy, const N: usize>(
    results: [Result<T, RenderError>; N],
) -> Result<[T; N], RenderError> {
    let mut error = None;
    let values = results.map(|result| result.map_err(|e| error.get_or_insert(e).clone()).ok());
    collect_some(values).ok_or_else(|| {
        error.unwrap_or_else(|| RenderError::invalid("render pipeline", "is not there"))
    })
}

fn collect_some<T: Copy, const N: usize>(values: [Option<T>; N]) -> Option<[T; N]> {
    let first = values.first().copied().flatten()?;
    let whole = values.iter().all(Option::is_some);
    whole.then(|| values.map(|value| value.unwrap_or(first)))
}

type Requested<const N: usize> = ([BindGroupLayout; N], [RuntimePipeline; N]);

fn request<const N: usize>(
    maker: &mut Maker<'_>,
    executor: &Executor,
    root: &'static str,
    entries: [&'static str; N],
) -> Result<Requested<N>, RenderError> {
    let code = maker.shaders.code(root, &[])?;
    let mut make = |(binding, entry): (u32, &'static str)| -> Result<_, RenderError> {
        let format = TARGETS
            .get(binding as usize)
            .copied()
            .unwrap_or(SCENE_COLOR_FORMAT);
        let sample_type = match format {
            OBJECT_ID_FORMAT => TextureSampleType::Uint,
            _ => TextureSampleType::Float { filterable: false },
        };
        let group = maker
            .device
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(root),
                entries: &[BindGroupLayoutEntry {
                    binding,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                }],
            })?;
        let layout = maker
            .device
            .create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(root),
                bind_group_layouts: &[maker.layouts.view, group],
            })?;
        let is_depth = format == SCENE_DEPTH_FORMAT;
        let target = [Some(ColorTargetState::from(format))];
        let pipeline = maker.runtime.request(
            &code,
            &RenderPipelineDescriptor {
                label: Some(root),
                layout,
                vertex: VertexState {
                    module: maker.module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: is_depth.then_some(DepthStencilState {
                    format,
                    depth_write_enabled: true,
                    depth_compare: CompareFunction::Always,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: maker.module,
                    entry_point: Some(entry),
                    targets: if is_depth { &[] } else { &target },
                }),
            },
            executor,
        )?;
        Ok((group, pipeline))
    };
    let mut binding = 0u32..;
    let made = entries.map(|entry| make((binding.next().unwrap_or(0), entry)));
    let made = collect(made)?;
    Ok((made.map(|(group, _)| group), made.map(|(_, id)| id)))
}

/// Whether the device makes the targets of a scene with four samples. `pragma_rhi` has no other way to
/// ask (DECISIONS.md #130).
fn has_four_samples(device: &mut Device) -> Result<bool, RenderError> {
    for format in TARGETS {
        let made = device.create_texture(&TextureDescriptor {
            label: Some("multisampling probe"),
            size: Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            sample_count: 4,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            ..TextureDescriptor::default()
        });
        match made.map_err(RenderError::from) {
            Ok(texture) => device.destroy_texture(texture)?,
            Err(error) if error.is_device_lost() => return Err(error),
            Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

impl Finish {
    /// What views get that ask for `wanted`.
    pub(crate) fn samples(
        &mut self,
        maker: &mut Maker<'_>,
        executor: Option<&Executor>,
        wanted: AntiAliasing,
        temporal: bool,
    ) -> Result<AntiAliasingState, RenderError> {
        if wanted == AntiAliasing::Off {
            return Ok(AntiAliasingState {
                mode: wanted,
                ready: true,
            });
        }
        let four = match (wanted, self.four) {
            (AntiAliasing::Temporal, _) => false,
            (_, Some(four)) => four,
            (_, None) => *self.four.insert(has_four_samples(maker.device)?),
        };
        let mut enabled = wanted;
        let has = |mode, failed: bool| match mode {
            AntiAliasing::Off => true,
            AntiAliasing::Msaa2 => false,
            AntiAliasing::Msaa4 => four && !failed,
            AntiAliasing::Temporal => temporal,
        };
        let mut ready = true;
        while !has(enabled, matches!(self.resolve, Stage::Failed)) {
            enabled = enabled.lower();
        }
        if enabled == AntiAliasing::Msaa4 {
            ready = self
                .resolve
                .advance(maker, executor, "pragma::resolve", ["fs"])?;
        }
        let bit = 1u8 << (wanted as u8 & 7);
        if enabled != wanted && self.reported & bit == 0 {
            self.reported |= bit;
            maker.report.warn(RenderWarning::AntiAliasingReduced {
                requested: wanted,
                enabled,
            });
        }
        Ok(AntiAliasingState {
            mode: enabled,
            ready,
        })
    }

    /// Whether a view can have another resolution for its scene.
    pub(crate) fn scaling(
        &mut self,
        maker: &mut Maker<'_>,
        executor: Option<&Executor>,
    ) -> Result<bool, RenderError> {
        let entries = ["fs_color", "fs_depth", "fs_ids"];
        self.rescale
            .advance(maker, executor, "pragma::rescale", entries)
    }

    /// Whether something that was asked for is still on its way: for settings that wait for it.
    pub(crate) fn waits(&mut self, maker: &mut Maker<'_>) -> Result<bool, RenderError> {
        if self.resolve.is_waiting() {
            self.resolve
                .advance(maker, None, "pragma::resolve", ["fs"])?;
        }
        if self.rescale.is_waiting() {
            self.scaling(maker, None)?;
        }
        Ok(self.resolve.is_waiting() || self.rescale.is_waiting())
    }

    pub(crate) const fn can_resolve(&self) -> bool {
        matches!(self.resolve, Stage::Ready(_))
    }

    pub(crate) const fn can_rescale(&self) -> bool {
        matches!(self.rescale, Stage::Ready(_))
    }

    pub(crate) const fn resolve_passes(&self) -> Option<Passes<1>> {
        self.resolve.ready()
    }

    pub(crate) const fn rescale_passes(&self) -> Option<Passes<3>> {
        self.rescale.ready()
    }
}

/// Makes the targets of a scene and sets the slots to them. What a view has no ids for has no slot.
pub(crate) fn create_targets(
    graph: &mut RenderGraphBuilder,
    names: [&'static str; 3],
    (width, height): (u32, u32),
    samples: u32,
    ids: bool,
) {
    let desc = |format| TextureDesc::new(width, height, format).with_samples(samples);
    let [color, depth, object_ids] = names;
    let color = graph.create_texture(color, desc(SCENE_COLOR_FORMAT));
    let depth = graph.create_texture(depth, desc(SCENE_DEPTH_FORMAT));
    graph.set_slot::<SceneColor>(color);
    graph.set_slot::<SceneDepth>(depth);
    if ids {
        let ids = graph.create_texture(object_ids, desc(OBJECT_ID_FORMAT));
        graph.set_slot::<SceneObjectIds>(ids);
    }
}

/// The textures in the slots of a scene.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Targets {
    pub color: Option<GraphTexture>,
    pub depth: Option<GraphTexture>,
    pub ids: Option<GraphTexture>,
}

impl Targets {
    /// Puts them into the slots again.
    pub(crate) fn set(&self, graph: &mut RenderGraphBuilder) {
        if let Some(color) = self.color {
            graph.set_slot::<SceneColor>(color);
        }
        if let Some(depth) = self.depth {
            graph.set_slot::<SceneDepth>(depth);
        }
        if let Some(ids) = self.ids {
            graph.set_slot::<SceneObjectIds>(ids);
        }
    }

    pub(crate) fn of(graph: &RenderGraphBuilder) -> Self {
        Self {
            color: graph.slot::<SceneColor>().ok(),
            depth: graph.slot::<SceneDepth>().ok(),
            ids: graph.slot::<SceneObjectIds>().ok(),
        }
    }
}

impl Passes<1> {
    /// From the samples to the targets in the slots.
    pub(crate) fn samples(
        &self,
        graph: &mut RenderGraphBuilder,
        (width, height): (u32, u32),
        from: &Targets,
    ) {
        let Some(color) = from.color.filter(|color| graph.is_readable(*color)) else {
            return;
        };
        let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        let mean = graph.create_texture("weighed color", desc);
        let ids = from.ids.filter(|ids| graph.is_readable(*ids));
        let ids = ids.zip(graph.slot::<SceneObjectIds>().ok());
        let mut pass = graph.raster_pass("resolve samples");
        let mean = pass.resolve_color(color, mean);
        let ids = ids.map(|(from, to)| pass.resolve_color(from, to));
        drop(pass);
        if let Some(ids) = ids {
            graph.set_slot::<SceneObjectIds>(ids);
        }
        self.add::<SceneColor>(graph, "resolve color", 0, Some(mean));
    }
}

impl<const N: usize> Passes<N> {
    /// Adds the pass that makes slot `S` of `to` from `from`, if something was drawn into that. Nobody
    /// may read the result: then the pass is culled.
    fn add<S: Slot>(
        &self,
        graph: &mut RenderGraphBuilder,
        name: &'static str,
        at: usize,
        from: Option<GraphTexture>,
    ) {
        let (Some(from), Ok(to)) = (from, graph.slot::<S>()) else {
            return;
        };
        let (Some(&layout), Some(&pipeline)) = (self.layouts.get(at), self.pipelines.get(at))
        else {
            return;
        };
        if !graph.is_readable(from) {
            return;
        }
        let mut pass = graph.raster_pass(name);
        let binding = u32::try_from(at).unwrap_or(0);
        let group = pass.bind_group(layout, &[(binding, GraphBinding::Texture(from))]);
        // Every texel is written.
        let written = if at == 1 {
            pass.write_depth(to, DepthLoad::Clear(0.0))
        } else {
            pass.write_color(
                to,
                ColorLoad::Clear(crate::LinearRgba::new(0.0, 0.0, 0.0, 0.0)),
            )
        };
        pass.record(move |cx, rp| {
            let (view, offset) = cx.view_bind_group();
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<S>(written);
    }
}

impl Passes<3> {
    pub(crate) fn color(&self, graph: &mut RenderGraphBuilder, name: &'static str, from: &Targets) {
        self.add::<SceneColor>(graph, name, 0, from.color);
    }

    pub(crate) fn depth(&self, graph: &mut RenderGraphBuilder, name: &'static str, from: &Targets) {
        self.add::<SceneDepth>(graph, name, 1, from.depth);
    }

    pub(crate) fn ids(&self, graph: &mut RenderGraphBuilder, name: &'static str, from: &Targets) {
        self.add::<SceneObjectIds>(graph, name, 2, from.ids);
    }
}

/// Whether a feature put another texture than that of `scene`, with the size of the view, into slot
/// `SceneColor`. The size alone says nothing: the scene may use a part of targets that large.
pub(crate) fn is_upscaled(
    graph: &RenderGraphBuilder,
    view: &ViewDesc,
    scene: Option<GraphTexture>,
) -> bool {
    let (width, height) = view.extent();
    graph
        .written_slot::<SceneColor>()
        .filter(|color| scene.is_none_or(|scene| color.index != scene.index))
        .and_then(|color| graph.texture_desc(color))
        .is_some_and(|desc| (desc.width, desc.height, desc.samples) == (width, height, 1))
}
