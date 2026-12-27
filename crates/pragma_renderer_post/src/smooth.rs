//! Smooth edges after the scene is drawn: over time, and in one picture (DECISIONS.md #184 to #187).

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    Buffer, BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState,
    Device, Extent3d, FilterMode, FragmentState, MultisampleState, PipelineLayoutDescriptor,
    PrimitiveState, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, Texture, TextureDescriptor, TextureFormat, TextureSampleType,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    AntiAliasing, BuildStage, ByteWriter, ColorLoad, Criticality, GraphBinding, ImportedTexture,
    InitContext, LastExposure, LinearRgba, PipelineKey, PrepareContext, RenderError, RenderFeature,
    RenderGraphBuilder, RenderSettings, SCENE_COLOR_FORMAT, SceneColor, SceneDepth, SceneMotion,
    TextureDesc, ViewDesc, ViewIndex,
};

/// `TemporalParams` in `temporal.slang`.
const PARAMS_BYTES: usize = 48;
const PARAMS_STRIDE: u64 = 256;
/// Frames after which a camera that was not seen is forgotten.
const FORGET: u32 = 4;
/// How much each pixel of the picture so far counts.
const KNOWN_FORMAT: TextureFormat = TextureFormat::Rg8Unorm;
/// The pictures that a pass of [`GATHER`] writes.
const TARGETS: u32 = 3;

/// How [`Smooth`] gathers the frames of views with
/// [`AntiAliasing::Temporal`](pragma_renderer_core::AntiAliasing::Temporal), in the renderer's settings.
///
/// ```
/// use pragma_renderer_core::{AntiAliasing, RenderSettings};
/// use pragma_renderer_post::TemporalSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(AntiAliasing::Temporal);
/// // Rather a little restless than any trail behind what moves.
/// settings.set(TemporalSettings { reach: 0.75, ..TemporalSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TemporalSettings {
    /// The part that a new frame has in the picture once there are enough of them, 0.02 to 1: less is smoother,
    /// more forgets sooner.
    pub new: f32,
    /// How far a color of the picture so far may be from those that are around it now, in their standard
    /// deviation: 0.5 to 4. More keeps what is finer than a pixel, and leaves longer trails.
    pub reach: f32,
    /// The least part of a new frame where something transparent hides all that is behind it, 0 to 1. Its own
    /// motion is not known.
    pub transparent: f32,
    /// How much of a color that no longer fits stays from one frame to the next where nothing moves, 0 to 0.9.
    /// It keeps what is finer than a pixel, which some frames miss; and lights and shadows that move over what
    /// stands still are followed a few frames later.
    pub hold: f32,
}

impl Default for TemporalSettings {
    fn default() -> Self {
        Self {
            new: 0.08,
            reach: 1.25,
            transparent: 0.25,
            hold: 0.5,
        }
    }
}

impl TemporalSettings {
    fn validate(&self) -> Result<(), RenderError> {
        let reason = if !(0.02..=1.0).contains(&self.new) {
            "new is not in 0.02..=1"
        } else if !(0.5..=4.0).contains(&self.reach) {
            "reach is not in 0.5..=4"
        } else if !(0.0..=1.0).contains(&self.transparent) {
            "transparent is not in 0..=1"
        } else if !(0.0..=0.9).contains(&self.hold) {
            "hold is not in 0..=0.9"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("temporal settings", reason))
    }
}

/// Smooths the edges of views with [`AntiAliasing::Fxaa`] and [`AntiAliasing::Temporal`]
/// (DECISIONS.md #184 to #187). Without this feature such views are drawn in a lower mode.
///
/// `Temporal` gathers the frames of a camera. It begins anew when there is nothing to go on with: in the first
/// frame, after a cut ([`Camera::cuts`] of `pragma_renderer_3d`), with another size and after a lost device.
/// Its picture has the size of the view, whatever the
/// [resolution](pragma_renderer_core::RenderResolution) of the scene: [`Upscale`](crate::Upscale) has nothing
/// to do there. It keeps two pictures for each camera, 40 MiB at 1920 by 1080, and needs a device with three color
/// attachments, as every one of Vulkan and WebGPU has; on others such views get `Fxaa`.
///
/// [`Camera::cuts`]: https://docs.rs/pragma_renderer_3d
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{AntiAliasing, RenderSettings, Renderer, RendererDescriptor};
/// use pragma_renderer_post::Smooth;
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// // After the features that draw the scene.
/// let mut renderer = Renderer::new(
///     &adapter,
///     &RendererDescriptor::default(),
///     vec![Box::new(Smooth::new())],
/// )?;
/// let mut settings = RenderSettings::default();
/// settings.set(AntiAliasing::Temporal);
/// renderer.apply_settings(settings)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct Smooth {
    fixed: Option<Fixed>,
    /// The device has not enough targets to gather frames.
    narrow: bool,
    params: Option<(Buffer, u64)>,
    old: Vec<Buffer>,
    memories: Vec<Memory>,
    gone: (Vec<TextureView>, Vec<Texture>),
    views: Vec<Wanted>,
    bytes: Vec<u8>,
    /// Those of this frame.
    pipelines: [Option<RenderPipeline>; 3],
}

/// What stays while the device does.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    first: BindGroupLayout,
    temporal: BindGroupLayout,
    fxaa: BindGroupLayout,
    /// [`FIRST`], [`GATHER`] and [`FXAA`].
    keys: [PipelineKey; 3],
    sampler: Sampler,
    nothing: TextureView,
}

const FIRST: usize = 0;
const GATHER: usize = 1;
const FXAA: usize = 2;

/// The picture so far of a camera.
#[derive(Debug)]
struct Memory {
    camera: u64,
    textures: [Texture; 2],
    images: [ImportedTexture; 2],
    /// And how much each of its pixels counts.
    known: ([Texture; 2], [ImportedTexture; 2]),
    unseen: u32,
    /// Whether something is in it, and [`PrepareContext::submitted_frames`] when the last one was made.
    drawn: bool,
    submitted: u64,
    /// The pre-exposure of its light.
    pre_exposure: f32,
}

/// Where the parameters are, the pictures, and whether there is one to go on with.
#[derive(Debug, Clone, Copy)]
struct Gathered {
    offset: u64,
    images: [ImportedTexture; 2],
    known: [ImportedTexture; 2],
    goes_on: bool,
}

/// What a view of this frame needs.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    view: ViewIndex,
    /// `None` for FXAA.
    temporal: Option<Gathered>,
}

impl Smooth {
    /// The feature.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn forget(&mut self, old: Memory) {
        let images = old.images.into_iter().chain(old.known.1);
        self.gone.0.extend(images.map(|image| image.view));
        self.gone
            .1
            .extend(old.textures.into_iter().chain(old.known.0));
    }

    /// The place of the pictures of `view`, new ones if there are none of its size.
    fn remember(
        &mut self,
        device: &mut Device,
        camera: u64,
        (width, height): (u32, u32),
    ) -> Result<usize, RenderError> {
        let colors = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        if let Some(at) = self.memories.iter().position(|m| m.camera == camera) {
            let same = |memory: &Memory| memory.images.iter().all(|image| image.desc == colors);
            if self.memories.get(at).is_some_and(same) {
                return Ok(at);
            }
            let old = self.memories.remove(at);
            self.forget(old);
        }
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
        let counts = TextureDesc::new(width, height, KNOWN_FORMAT);
        let mut made = Vec::with_capacity(4);
        for desc in [colors, colors, counts, counts] {
            let mut make = || -> Result<_, RenderError> {
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("picture so far"),
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    format: desc.format,
                    usage,
                    ..TextureDescriptor::default()
                })?;
                let view = device
                    .create_texture_view(texture, &TextureViewDescriptor::default())
                    .inspect_err(|_| self.gone.1.push(texture))?;
                Ok((texture, ImportedTexture { view, desc, usage }))
            };
            match make() {
                Ok(one) => made.push(one),
                Err(error) => {
                    self.gone.0.extend(made.iter().map(|(_, image)| image.view));
                    self.gone.1.extend(made.iter().map(|(texture, _)| *texture));
                    return Err(error);
                }
            }
        }
        let &[a, b, c, d] = made.as_slice() else {
            return Err(RenderError::invalid("temporal", "four textures were made"));
        };
        self.memories.push(Memory {
            camera,
            textures: [a.0, b.0],
            images: [a.1, b.1],
            known: ([c.0, d.0], [c.1, d.1]),
            unseen: 0,
            drawn: false,
            submitted: 0,
            pre_exposure: 1.0,
        });
        Ok(self.memories.len().saturating_sub(1))
    }

    /// The buffer with room for `size` bytes.
    fn params(&mut self, device: &mut Device, size: u64) -> Result<Buffer, RenderError> {
        if let Some((buffer, room)) = self.params
            && room >= size
        {
            return Ok(buffer);
        }
        let room = size.next_power_of_two();
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("smooth"),
            size: room,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })?;
        self.old
            .extend(self.params.replace((buffer, room)).map(|(old, _)| old));
        Ok(buffer)
    }

    fn temporal(
        &self,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
        Gathered {
            offset,
            images,
            known,
            goes_on,
        }: Gathered,
    ) -> Result<(), RenderError> {
        let (Some(fixed), Some((buffer, _)), Some(scene)) =
            (self.fixed, self.params, graph.written_slot::<SceneColor>())
        else {
            return Ok(());
        };
        let (before, to) = graph.history_texture("picture so far", images)?;
        let (counted, counts) = graph.history_texture("what is known", known)?;
        let exposure = graph.written_slot::<LastExposure>();
        let exposure = exposure.map_or(
            GraphBinding::ExternalTexture(fixed.nothing),
            GraphBinding::Texture,
        );
        let params = GraphBinding::ExternalBuffer(BufferBinding {
            buffer,
            offset,
            size: NonZeroU64::new(PARAMS_BYTES as u64),
        });
        let common = [
            (0, params),
            (1, GraphBinding::Texture(scene)),
            (2, exposure),
        ];
        let motion = graph.written_slot::<SceneMotion>();
        let depth = graph.written_slot::<SceneDepth>();
        let known = before.zip(counted).zip(motion).zip(depth);
        let known = known.filter(|_| goes_on);
        let at = if known.is_some() { GATHER } else { FIRST };
        let Some(pipeline) = self.pipelines.get(at).copied().flatten() else {
            return Ok(());
        };
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        let color = graph.create_texture("smooth color", desc);
        let mut pass = graph.raster_pass("temporal");
        let group = match known {
            Some((((before, counted), motion), depth)) => {
                let [a, b, c] = common;
                pass.bind_group(
                    fixed.temporal,
                    &[
                        a,
                        b,
                        c,
                        (3, GraphBinding::Texture(depth)),
                        (4, GraphBinding::Texture(motion)),
                        (5, GraphBinding::Texture(before)),
                        (6, GraphBinding::Texture(counted)),
                        (7, GraphBinding::Sampler(fixed.sampler)),
                    ],
                )
            }
            None => pass.bind_group(fixed.first, &common),
        };
        pass.write_color(to, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.write_color(counts, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            let (view, offset) = cx.view_bind_group();
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }

    fn fxaa(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) {
        let (Some(fixed), Some(pipeline), Some(scene)) = (
            self.fixed,
            self.pipelines.get(FXAA).copied().flatten(),
            graph.written_slot::<SceneColor>(),
        ) else {
            return;
        };
        let exposure = graph.written_slot::<LastExposure>();
        let exposure = exposure.map_or(
            GraphBinding::ExternalTexture(fixed.nothing),
            GraphBinding::Texture,
        );
        let (width, height) = view.extent();
        let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
        let to = graph.create_texture("smooth color", desc);
        let mut pass = graph.raster_pass("fxaa");
        let bindings = [(0, GraphBinding::Texture(scene)), (1, exposure)];
        let group = pass.bind_group(fixed.fxaa, &bindings);
        let to = pass.write_color(to, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            let (view, offset) = cx.view_bind_group();
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, view, &[offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(to);
    }
}

impl RenderFeature for Smooth {
    fn name(&self) -> &'static str {
        "smooth"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn smooths(&self, mode: AntiAliasing) -> bool {
        match mode {
            AntiAliasing::Fxaa => true,
            AntiAliasing::Temporal => !self.narrow,
            _ => false,
        }
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        *self = Self::default();
        self.narrow = cx.device().limits().max_color_attachments < TARGETS;
        cx.shaders().add_package(&crate::SHADERS)?;
        let (module, view) = (cx.any_module(), cx.layouts().view);
        let (device, cache) = cx.pipeline_parts();
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
        };
        let texture = |binding, filterable| {
            let ty = BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            };
            entry(binding, ty)
        };
        // The vertex stage reads it once for all pixels.
        let exposure = |binding| BindGroupLayoutEntry {
            visibility: ShaderStages::VERTEX,
            ..texture(binding, false)
        };
        let params = entry(
            0,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(PARAMS_BYTES as u64),
            },
        );
        let first = [params, texture(1, false), exposure(2)];
        let [a, b, c] = first;
        let temporal = [
            a,
            b,
            c,
            texture(3, false),
            texture(4, false),
            texture(5, true),
            texture(6, true),
            entry(7, BindingType::Sampler(SamplerBindingType::Filtering)),
        ];
        let fxaa = [texture(0, false), exposure(1)];
        let mut layout = |label, entries: &[_]| {
            let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })?;
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[view, group],
            })?;
            Ok::<_, RenderError>((group, layout))
        };
        let first = layout("temporal: first", &first)?;
        let temporal = layout("temporal", &temporal)?;
        let fxaa = layout("fxaa", &fxaa)?;
        // They are compiled when a view wants one for the first time.
        let color = Some(ColorTargetState::from(SCENE_COLOR_FORMAT));
        let pictures = [color, color, Some(ColorTargetState::from(KNOWN_FORMAT))];
        let mut make = |root, entry, layout, targets: &[_]| {
            cache.register(
                root,
                &[],
                &RenderPipelineDescriptor {
                    label: Some(root),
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
                        entry_point: Some(entry),
                        targets,
                    }),
                },
            )
        };
        let keys = [
            make("pragma::temporal", "fs_first", first.1, &pictures)?,
            make("pragma::temporal", "fs", temporal.1, &pictures)?,
            make("pragma::fxaa", "fs", fxaa.1, &[color])?,
        ];
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("smooth"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        self.fixed = Some(Fixed {
            first: first.0,
            temporal: temporal.0,
            fxaa: fxaa.0,
            keys,
            sampler,
            nothing: crate::nothing(device)?,
        });
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        settings
            .get::<TemporalSettings>()
            .map_or(Ok(()), TemporalSettings::validate)
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.views.clear();
        self.bytes.clear();
        self.pipelines = [None; 3];
        for memory in &mut self.memories {
            memory.unseen = memory.unseen.saturating_add(1);
        }
        self.old
            .retain(|buffer| cx.device().destroy_buffer(*buffer).is_err());
        let settings = cx.settings().get::<TemporalSettings>();
        let settings = settings.copied().unwrap_or_default();
        let submitted = cx.submitted_frames();
        let mut wanted = [false; 3];
        for index in 0..cx.views().len() {
            let Some(view) = cx.views().get(index).copied() else {
                continue;
            };
            let temporal = match (view.anti_aliasing(), view.identity()) {
                (AntiAliasing::Fxaa, _) => {
                    wanted[FXAA] = true;
                    None
                }
                (AntiAliasing::Temporal, Some((camera, _))) => {
                    let goes_on = cx.last_view(&view).is_some();
                    let at = self.remember(cx.device(), camera, view.extent())?;
                    let Some(memory) = self.memories.get_mut(at) else {
                        continue;
                    };
                    let goes_on =
                        goes_on && memory.drawn && submitted == memory.submitted.saturating_add(1);
                    wanted[GATHER] |= goes_on;
                    // Also where the motion is missing.
                    wanted[FIRST] = true;
                    let rescale = view.pre_exposure() / memory.pre_exposure;
                    memory.unseen = 0;
                    memory.drawn = true;
                    memory.submitted = submitted;
                    memory.pre_exposure = view.pre_exposure();
                    let (images, known) = (memory.images, memory.known.1);
                    let start = self.bytes.len();
                    let end = start.saturating_add(PARAMS_STRIDE as usize);
                    self.bytes.resize(end, 0);
                    let mut w = ByteWriter::new(self.bytes.get_mut(start..).unwrap_or_default());
                    let (width, height) = view.extent();
                    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
                    let ratio = width / view.scene_size().0.max(1) as f32;
                    w.f32s(&[width, height, 1.0 / width, 1.0 / height]);
                    w.f32s(&[view.jitter().x, view.jitter().y, ratio, 1.0 / settings.new]);
                    w.f32s(&[rescale, settings.reach, settings.transparent, settings.hold]);
                    Some(Gathered {
                        offset: start as u64,
                        images,
                        known,
                        goes_on,
                    })
                }
                _ => continue,
            };
            self.views.push(Wanted {
                view: view.index(),
                temporal,
            });
        }
        while let Some(at) = self.memories.iter().position(|m| m.unseen > FORGET) {
            let old = self.memories.remove(at);
            self.forget(old);
        }
        let device = cx.device();
        let (views, textures) = &mut self.gone;
        views.retain(|view| device.destroy_texture_view(*view).is_err());
        textures.retain(|texture| device.destroy_texture(*texture).is_err());
        let Some(fixed) = self.fixed.filter(|_| !self.views.is_empty()) else {
            return Ok(());
        };
        if !self.bytes.is_empty() {
            let buffer = self.params(cx.device(), self.bytes.len() as u64)?;
            cx.device().write_buffer(buffer, 0, &self.bytes)?;
            cx.capture(&self.bytes);
        }
        let keys = fixed.keys.into_iter().zip(wanted);
        cx.compile_now(keys.filter_map(|(key, wanted)| wanted.then_some(key)))?;
        for ((out, key), wanted) in self.pipelines.iter_mut().zip(fixed.keys).zip(wanted) {
            if wanted {
                *out = cx.pipeline(key, None);
            }
        }
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let wanted = self.views.iter().find(|wanted| wanted.view == view.index());
        match (stage, wanted) {
            (BuildStage::AfterScene, Some(Wanted { temporal: None, .. })) => {
                self.fxaa(graph, view);
                Ok(())
            }
            (
                BuildStage::Upscale,
                Some(Wanted {
                    temporal: Some(temporal),
                    ..
                }),
            ) => self.temporal(graph, view, *temporal),
            _ => Ok(()),
        }
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}
