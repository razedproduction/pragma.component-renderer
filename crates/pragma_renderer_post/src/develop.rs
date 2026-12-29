//! Automatic exposure, local exposure and bloom (DECISIONS.md #180 to #182).

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    Buffer, BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState,
    Device, Extent3d, FilterMode, FragmentState, MultisampleState, PipelineLayoutDescriptor,
    PrimitiveState, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, TexelCopyBufferInfo, TexelCopyBufferLayout,
    TexelCopyTextureInfo, Texture, TextureDescriptor, TextureFormat, TextureSampleType,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    AutoExposure, BuildStage, ByteWriter, ColorLoad, Criticality, ExposurePlaces, GraphBinding,
    GraphTexture, ImportedTexture, InitContext, LastExposure, LinearRgba, PipelineKey,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings,
    SCENE_COLOR_FORMAT, SceneBloom, SceneColor, Slot, SurroundingLight, TextureDesc, ViewDesc,
    ViewExposure, ViewIndex,
};

const ROOT: &str = "pragma::develop";
/// `Params` in `develop.slang`.
const PARAMS_BYTES: u64 = 144;
const PARAMS_STRIDE: u64 = 256;
/// The most texels of the meter, the bins of the histogram, and the grid of the light around.
const METER: (u32, u32) = (96, 54);
const BINS: u32 = 64;
const CELLS: (u32, u32) = (16, 9);
const PARTS: u32 = 16;
const STATE: TextureDesc = TextureDesc::new(4, 1, TextureFormat::Rgba32Float);
/// Frames after which a camera that was not seen is forgotten.
const FORGET: u32 = 4;
const LEVELS: usize = 7;
const DOWN: [&str; LEVELS] = [
    "bloom 1/2",
    "bloom 1/4",
    "bloom 1/8",
    "bloom 1/16",
    "bloom 1/32",
    "bloom 1/64",
    "bloom 1/128",
];
const UP: [&str; LEVELS] = [
    "bloom up 1/2",
    "bloom up 1/4",
    "bloom up 1/8",
    "bloom up 1/16",
    "bloom up 1/32",
    "bloom up 1/64",
    "bloom up 1/128",
];

/// The light that a lens scatters around what is bright, for [`Develop`]. Off by default.
///
/// It takes nothing away and adds nothing: a part of all light is spread over the picture, so that it shows
/// around what is far brighter than the rest, and there is no threshold to set.
///
/// ```
/// use pragma_renderer_core::RenderSettings;
/// use pragma_renderer_post::BloomSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(BloomSettings { enabled: true, ..BloomSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomSettings {
    /// Without, there is no pass for it.
    pub enabled: bool,
    /// The part of the light that is scattered, from 0 to 1.
    pub intensity: f32,
    /// How far it goes, from 0 for a narrow glow to 1.
    pub width: f32,
    /// The brightest light that counts, in times the white of the display: more is taken as this much, so that a
    /// lamp at night has a glow and not a fog.
    pub limit: f32,
}

impl Default for BloomSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            intensity: 0.05,
            width: 0.7,
            limit: 64.0,
        }
    }
}

/// Brings bright and dark places of one picture nearer to its middle, for [`Develop`], as an eye that looks from
/// the room out of the window: each place by how bright it is around it, and what is in it keeps its contrast.
/// Off by default.
///
/// ```
/// use pragma_renderer_core::RenderSettings;
/// use pragma_renderer_post::LocalExposureSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(LocalExposureSettings { enabled: true, shadows: 0.5, highlights: 0.3 });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalExposureSettings {
    /// Without, there is no pass for it.
    pub enabled: bool,
    /// The part of its distance to the middle that a darker place loses, from 0 to 1.
    pub shadows: f32,
    /// The same for a brighter one.
    pub highlights: f32,
}

impl Default for LocalExposureSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            shadows: 0.35,
            highlights: 0.35,
        }
    }
}

/// Where the exposure of this frame goes, if that of the last one was needed early.
struct NextExposure;
impl Slot for NextExposure {
    const NAME: &'static str = "NextExposure";
}

/// A camera whose exposure goes on from frame to frame.
#[derive(Debug)]
struct Memory {
    camera: u64,
    /// Of the camera, when it was last seen.
    cuts: u32,
    textures: [Texture; 2],
    images: [ImportedTexture; 2],
    unseen: u32,
}

/// What a view of this frame needs.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    view: ViewIndex,
    /// Where its parameters are.
    offset: u64,
    meter: Option<(u32, u32)>,
    auto: bool,
    memory: Option<[ImportedTexture; 2]>,
    /// Whether the exposure of the frame before is one of this place.
    goes_on: bool,
    /// Who wants to know that one: the two textures, and where to.
    place: Option<([Texture; 2], (Buffer, u64))>,
}

#[derive(Debug, Clone, Copy)]
struct Kit<T> {
    meter: T,
    rows: T,
    histogram: T,
    expose: T,
    surrounding: T,
    first: T,
    down: T,
    up: T,
}

impl<T: Copy> Kit<T> {
    fn map<U>(&self, mut f: impl FnMut(T) -> U) -> Kit<U> {
        Kit {
            meter: f(self.meter),
            rows: f(self.rows),
            histogram: f(self.histogram),
            expose: f(self.expose),
            surrounding: f(self.surrounding),
            first: f(self.first),
            down: f(self.down),
            up: f(self.up),
        }
    }

    const fn all(&self) -> [T; 8] {
        [
            self.expose,
            self.meter,
            self.rows,
            self.histogram,
            self.surrounding,
            self.first,
            self.down,
            self.up,
        ]
    }
}

/// What stays while the device does.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    layout: BindGroupLayout,
    keys: Kit<PipelineKey>,
    sampler: Sampler,
    /// Four texels of nothing.
    nothing: TextureView,
}

/// Shows a picture as a camera or an eye would: with an exposure that follows the light
/// ([`ViewDesc::with_auto_exposure`]), with bright and dark places nearer to each other
/// ([`LocalExposureSettings`]) and with the glow of a lens ([`BloomSettings`]). It works for every view, and costs
/// nothing for one that wants none of the three.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{Renderer, RendererDescriptor};
/// use pragma_renderer_post::Develop;
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// // After the features that draw the scene.
/// let renderer = Renderer::new(
///     &adapter,
///     &RendererDescriptor::default(),
///     vec![Box::new(Develop::new())],
/// )?;
/// # drop(renderer);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct Develop {
    fixed: Option<Fixed>,
    params: Option<(Buffer, u64)>,
    old: Vec<Buffer>,
    memories: Vec<Memory>,
    gone: (Vec<TextureView>, Vec<Texture>),
    pipelines: Option<Kit<RenderPipeline>>,
    views: Vec<Wanted>,
    bytes: Vec<u8>,
    bloom: BloomSettings,
    local: LocalExposureSettings,
}

fn part(n: f32) -> bool {
    (0.0..=1.0).contains(&n)
}

impl Develop {
    /// The feature.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The textures of the camera, which are made when it is first seen, and whether it goes on without a cut.
    fn remember(
        &mut self,
        device: &mut Device,
        camera: u64,
        cuts: u32,
    ) -> Result<([ImportedTexture; 2], bool), RenderError> {
        if let Some(memory) = self.memories.iter_mut().find(|m| m.camera == camera) {
            memory.unseen = 0;
            let goes_on = memory.cuts == cuts;
            memory.cuts = cuts;
            return Ok((memory.images, goes_on));
        }
        let usage = TextureUsages::TEXTURE_BINDING
            | TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::COPY_SRC;
        let mut make = || -> Result<_, RenderError> {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("exposure"),
                size: Extent3d {
                    width: STATE.width,
                    height: STATE.height,
                    depth_or_array_layers: 1,
                },
                format: STATE.format,
                usage,
                ..TextureDescriptor::default()
            })?;
            let view = device
                .create_texture_view(texture, &TextureViewDescriptor::default())
                .inspect_err(|_| self.gone.1.push(texture))?;
            let image = ImportedTexture {
                view,
                desc: STATE,
                usage,
            };
            Ok((texture, image))
        };
        let a = make()?;
        let b = make().inspect_err(|_| {
            self.gone.0.push(a.1.view);
            self.gone.1.push(a.0);
        })?;
        let images = [a.1, b.1];
        self.memories.push(Memory {
            camera,
            cuts,
            textures: [a.0, b.0],
            images,
            unseen: 0,
        });
        Ok((images, false))
    }

    /// The buffer with room for the parameters of `views` views.
    fn params(&mut self, device: &mut Device, views: u64) -> Result<Buffer, RenderError> {
        if let Some((buffer, room)) = self.params
            && room >= views
        {
            return Ok(buffer);
        }
        let room = views.next_power_of_two();
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("develop"),
            size: room.saturating_mul(PARAMS_STRIDE),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })?;
        self.old
            .extend(self.params.replace((buffer, room)).map(|(old, _)| old));
        Ok(buffer)
    }

    fn write_params(&mut self, view: &ViewDesc, meter: (u32, u32), delta: f32) {
        let auto = view.auto_exposure();
        let with = auto.unwrap_or_default();
        let pre = view.pre_exposure();
        let zero = view.exposure() / AutoExposure::factor(with.middle()) / 1.2;
        let speed = |seconds: f32| 1.0 / seconds.max(1.0e-6);
        let (width, height) = view.extent();
        let bloom = if self.bloom.enabled {
            self.bloom.intensity
        } else {
            0.0
        };
        let [shadows, highlights] = if self.local.enabled {
            [self.local.shadows, self.local.highlights]
        } else {
            [0.0; 2]
        };
        let cuts = view.identity().map_or(0, |(_, cuts)| cuts);
        let start = self.bytes.len();
        let end = start.saturating_add(PARAMS_STRIDE as usize);
        self.bytes.resize(end, 0);
        let mut w = ByteWriter::new(self.bytes.get_mut(start..).unwrap_or_default());
        w.f32s(&[meter.0 as f32, meter.1 as f32, width as f32, height as f32]);
        let has = if auto.is_some() { 1.0 } else { 0.0 };
        w.f32s(&[1.0 / pre, zero / pre, view.exposure() / pre, has]);
        // Every number that a float tells apart.
        let cuts = (cuts & 0xff_ffff) as f32;
        w.f32s(&[delta.max(0.0), cuts, with.center, 0.0]);
        w.f32s(&[with.min_ev, with.max_ev, with.low, with.high]);
        let (light, dark) = (speed(with.to_light), speed(with.to_dark));
        w.f32s(&[light, dark, speed(with.quick), with.quick_range]);
        let limit = self.bloom.limit;
        w.f32s(&[with.protect_highlights, bloom, limit, self.bloom.width]);
        w.f32s(&[shadows, highlights, CELLS.0 as f32, BINS as f32]);
        w.f32s(&with.curve.ev);
        w.f32s(&with.curve.stops);
    }

    /// A pass that fills `to`.
    #[allow(clippy::too_many_arguments)]
    fn pass(
        &self,
        graph: &mut RenderGraphBuilder,
        name: &'static str,
        pipeline: RenderPipeline,
        offset: u64,
        [scene, coarser]: [Option<GraphTexture>; 2],
        [state, before]: [Option<GraphTexture>; 2],
        to: GraphTexture,
    ) -> Result<GraphTexture, RenderError> {
        let (Some(fixed), Some((buffer, _))) = (self.fixed, self.params) else {
            return Err(RenderError::invalid("develop", "not initialized"));
        };
        let texture = |of: Option<GraphTexture>| {
            of.map_or(GraphBinding::ExternalTexture(fixed.nothing), |of| {
                GraphBinding::Texture(of)
            })
        };
        let params = GraphBinding::ExternalBuffer(BufferBinding {
            buffer,
            offset,
            size: NonZeroU64::new(PARAMS_BYTES),
        });
        let mut pass = graph.raster_pass(name);
        let group = pass.bind_group(
            fixed.layout,
            &[
                (0, params),
                (1, texture(scene)),
                (2, texture(coarser)),
                (3, GraphBinding::Sampler(fixed.sampler)),
                (4, texture(state)),
                (5, texture(before)),
            ],
        );
        let to = pass.write_color(to, ColorLoad::Clear(LinearRgba::TRANSPARENT));
        pass.record(move |cx, rp| {
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, cx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        Ok(to)
    }
}

/// The texels of the meter for a view: each a square of whole pixels, or nearly.
fn meter_size((width, height): (u32, u32)) -> (u32, u32) {
    let step = width.div_ceil(METER.0).max(height.div_ceil(METER.1)).max(1);
    (width.div_ceil(step).max(1), height.div_ceil(step).max(1))
}

impl RenderFeature for Develop {
    fn name(&self) -> &'static str {
        "develop"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        *self = Self {
            bloom: self.bloom,
            local: self.local,
            ..Self::default()
        };
        cx.shaders().add_package(&crate::SHADERS)?;
        let module = cx.any_module();
        let (device, cache) = cx.pipeline_parts();
        let entry = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
        };
        let texture = |filterable| BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("develop"),
            entries: &[
                entry(
                    0,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(PARAMS_BYTES),
                    },
                ),
                entry(1, texture(true)),
                entry(2, texture(true)),
                entry(3, BindingType::Sampler(SamplerBindingType::Filtering)),
                entry(4, texture(false)),
                entry(5, texture(false)),
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("develop"),
            bind_group_layouts: &[layout],
        })?;
        // They are compiled when one of the three is on for the first time.
        let mut make = |entry, format: TextureFormat| {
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
        let keys = Kit {
            meter: make("meter", SCENE_COLOR_FORMAT)?,
            rows: make("histogram_rows", STATE.format)?,
            histogram: make("histogram", STATE.format)?,
            expose: make("expose", STATE.format)?,
            surrounding: make("surrounding", SCENE_COLOR_FORMAT)?,
            first: make("bloom_first", SCENE_COLOR_FORMAT)?,
            down: make("bloom_down", SCENE_COLOR_FORMAT)?,
            up: make("bloom_up", SCENE_COLOR_FORMAT)?,
        };
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("develop"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        let nothing = crate::nothing(device)?;
        self.fixed = Some(Fixed {
            layout,
            keys,
            sampler,
            nothing,
        });
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        let bloom = settings.get::<BloomSettings>().copied().unwrap_or_default();
        if !(part(bloom.intensity) && part(bloom.width) && (1.0..=65_504.0).contains(&bloom.limit))
        {
            let reason = "intensity or width is not in 0..=1, or limit not in 1..=65504";
            return Err(RenderError::invalid("bloom settings", reason));
        }
        let local = settings.get::<LocalExposureSettings>();
        let local = local.copied().unwrap_or_default();
        if !(part(local.shadows) && part(local.highlights)) {
            let reason = "shadows or highlights is not in 0..=1";
            return Err(RenderError::invalid("local exposure settings", reason));
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.views.clear();
        self.bytes.clear();
        self.pipelines = None;
        for memory in &mut self.memories {
            memory.unseen = memory.unseen.saturating_add(1);
        }
        self.old
            .retain(|buffer| cx.device().destroy_buffer(*buffer).is_err());
        let settings = cx.settings();
        self.bloom = settings.get().copied().unwrap_or_default();
        self.local = settings.get().copied().unwrap_or_default();
        let (bloom, local) = (self.bloom.enabled, self.local.enabled);
        let delta = cx.input().delta();
        let coming = cx.coming_settings().is_some_and(|new| {
            new.get().is_some_and(|bloom: &BloomSettings| bloom.enabled)
                || new
                    .get()
                    .is_some_and(|local: &LocalExposureSettings| local.enabled)
        });
        if let (true, Some(fixed)) = (coming, self.fixed) {
            cx.prepare_settings(fixed.keys.all())?;
        }
        for index in 0..cx.views().len() {
            let Some(view) = cx.views().get(index).copied() else {
                continue;
            };
            let auto = match view.auto_exposure().map(|auto| auto.validate()) {
                Some(Err(error)) => {
                    cx.skipped("automatic exposure", 1, error);
                    false
                }
                auto => auto.is_some(),
            };
            if view.is_overlay() || view.is_capture() || !(auto || bloom || local) {
                continue;
            }
            let view = if auto {
                view
            } else {
                view.with_auto_exposure(None)
            };
            let meter = meter_size(view.extent());
            let (memory, goes_on) = match view.identity().filter(|_| auto) {
                Some((camera, cuts)) => {
                    let (images, goes_on) = self.remember(cx.device(), camera, cuts)?;
                    (Some(images), goes_on)
                }
                None => (None, false),
            };
            let offset = self.bytes.len() as u64;
            self.write_params(&view, meter, delta);
            let place = cx.table().get::<ExposurePlaces>();
            let mut place = place.and_then(|places| places.of(view.index()));
            if !auto && let Some((buffer, at)) = place.take() {
                // What the shader of the exposure would give.
                let [shadows, highlights] = if local {
                    [self.local.shadows, self.local.highlights]
                } else {
                    [0.0; 2]
                };
                let mut bytes = [0; 16];
                let factor = view.exposure() / view.pre_exposure();
                ByteWriter::new(&mut bytes).f32s(&[factor, 0.0, shadows, highlights]);
                cx.device().write_buffer(buffer, at, &bytes)?;
                cx.capture(&bytes);
            }
            let textures = view.identity().and_then(|(camera, _)| {
                let memory = self.memories.iter().find(|m| m.camera == camera)?;
                Some(memory.textures)
            });
            self.views.push(Wanted {
                view: view.index(),
                offset,
                meter: (auto || local).then_some(meter),
                auto,
                memory,
                goes_on,
                place: textures.zip(place),
            });
        }
        for memory in self.memories.extract_if(.., |m| m.unseen > FORGET) {
            self.gone.0.extend(memory.images.map(|image| image.view));
            self.gone.1.extend(memory.textures);
        }
        let device = cx.device();
        let (views, textures) = &mut self.gone;
        views.retain(|view| device.destroy_texture_view(*view).is_err());
        textures.retain(|texture| device.destroy_texture(*texture).is_err());
        let Some(fixed) = self.fixed.filter(|_| !self.views.is_empty()) else {
            return Ok(());
        };
        let buffer = self.params(cx.device(), self.views.len() as u64)?;
        cx.device().write_buffer(buffer, 0, &self.bytes)?;
        cx.capture(&self.bytes);
        let keys = fixed.keys;
        // A camera may want its exposure before the settings for bloom are there, which have them compiled in the
        // background: without them its pictures would have another brightness until then.
        cx.finish_now(keys.all())?;
        let found = keys.map(|key| cx.pipeline(key, None));
        self.pipelines = (|| {
            Some(Kit {
                meter: found.meter?,
                rows: found.rows?,
                histogram: found.histogram?,
                expose: found.expose?,
                surrounding: found.surrounding?,
                first: found.first?,
                down: found.down?,
                up: found.up?,
            })
        })();
        Ok(())
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        // For what smooths or enlarges the picture before the exposure of this frame is known.
        if stage == BuildStage::Depth
            && let Some(wanted) = self.views.iter().find(|w| w.view == view.index())
            && let (Some(memory), true) = (wanted.memory, self.pipelines.is_some())
        {
            let (before, to) = graph.history_texture("exposure", memory)?;
            // After a cut the light of another place says nothing about this one.
            if let Some(before) = before.filter(|_| wanted.goes_on) {
                graph.set_slot::<LastExposure>(before);
                if let Some((textures, (buffer, offset))) = wanted.place {
                    let mut pass = graph.transfer_pass("exposure for the scene");
                    pass.copy_from_texture(before);
                    pass.side_effects();
                    pass.record(move |cx, copies| {
                        let view = cx.texture(before)?;
                        let mut pair = memory.iter().zip(textures);
                        if let Some((_, texture)) = pair.find(|(image, _)| image.view == view) {
                            let layout = TexelCopyBufferLayout {
                                offset,
                                bytes_per_row: None,
                                rows_per_image: None,
                            };
                            let one = Extent3d {
                                width: 1,
                                height: 1,
                                depth_or_array_layers: 1,
                            };
                            copies.copy_texture_to_buffer(
                                TexelCopyTextureInfo::new(texture),
                                TexelCopyBufferInfo { buffer, layout },
                                one,
                            );
                        }
                        Ok(())
                    });
                }
            }
            graph.set_slot::<NextExposure>(to);
        }
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let wanted = self.views.iter().find(|wanted| wanted.view == view.index());
        let (Some(wanted), Some(kit), Some(scene)) =
            (wanted, self.pipelines, graph.written_slot::<SceneColor>())
        else {
            return Ok(());
        };
        let at = wanted.offset;
        let none = [None, None];
        let mut meter = None;
        if let Some((width, height)) = wanted.meter {
            let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
            let to = graph.create_texture("light meter", desc);
            let from = [Some(scene), None];
            meter = Some(self.pass(graph, "light meter", kit.meter, at, from, none, to)?);
        }
        let histogram = match wanted.meter.filter(|_| wanted.auto) {
            Some((_, height)) => {
                // Four bins in a texel.
                let desc = TextureDesc::new(BINS / 4, height, STATE.format);
                let to = graph.create_texture("histogram of rows", desc);
                let from = [meter, None];
                let rows = self.pass(graph, "histogram of rows", kit.rows, at, from, none, to)?;
                let desc = TextureDesc::new(BINS / 4, 1, STATE.format);
                let to = graph.create_texture("histogram", desc);
                let from = [Some(rows), None];
                Some(self.pass(graph, "histogram", kit.histogram, at, none, from, to)?)
            }
            None => None,
        };
        let (before, to) = match (wanted.memory, graph.slot::<NextExposure>()) {
            (Some(_), Ok(to)) => (graph.written_slot::<LastExposure>(), to),
            (Some(memory), Err(_)) => graph.history_texture("exposure", memory)?,
            (None, _) => (None, graph.create_texture("exposure", STATE)),
        };
        let exposure = self.pass(
            graph,
            "exposure",
            kit.expose,
            at,
            none,
            [histogram, before],
            to,
        )?;
        graph.set_slot::<ViewExposure>(exposure);
        if self.local.enabled {
            let width = CELLS.0.saturating_mul(PARTS);
            let desc = TextureDesc::new(width, CELLS.1, SCENE_COLOR_FORMAT);
            let to = graph.create_texture("light around", desc);
            let from = [meter, None];
            let around = self.pass(graph, "light around", kit.surrounding, at, from, none, to)?;
            graph.set_slot::<SurroundingLight>(around);
        }
        if self.bloom.enabled {
            let (mut width, mut height) = view.extent();
            let mut levels = [None; LEVELS];
            let mut from = scene;
            let mut pipeline = kit.first;
            for (level, name) in levels.iter_mut().zip(DOWN) {
                if width.min(height) < 8 && from != scene {
                    break;
                }
                (width, height) = (width.div_ceil(2), height.div_ceil(2));
                let desc = TextureDesc::new(width, height, SCENE_COLOR_FORMAT);
                let to = graph.create_texture(name, desc);
                let state = [Some(exposure), None];
                from = self.pass(graph, name, pipeline, at, [Some(from), None], state, to)?;
                *level = Some((from, desc));
                pipeline = kit.down;
            }
            let mut coarser: Option<GraphTexture> = None;
            for (level, name) in levels.into_iter().zip(UP).rev() {
                let Some((here, desc)) = level else {
                    continue;
                };
                coarser = Some(match coarser {
                    None => here,
                    Some(coarser) => {
                        let to = graph.create_texture(name, desc);
                        let from = [Some(here), Some(coarser)];
                        self.pass(graph, name, kit.up, at, from, none, to)?
                    }
                });
            }
            if let Some(bloom) = coarser {
                graph.set_slot::<SceneBloom>(bloom);
            }
        }
        Ok(())
    }
}
