//! The light of the surroundings (DECISIONS.md #172): makes a cube map with a level for each roughness and
//! nine harmonics of the built-in sky or of an image, on the device, when what they are made of changed.
//!
//! The first pass draws what is around into a cube map; all that follow know nothing of where it came from.

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, CompareFunction, ComputePass,
    ComputePipeline, ComputePipelineDescriptor, Device, Extent3d, FilterMode, FragmentState,
    MultisampleState, PipelineLayout, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderModule,
    ShaderModuleDescriptor, ShaderSource, ShaderStages, StorageTextureAccess, Texture,
    TextureDescriptor, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    AssetState, ByteWriter, LinearRgba, PipelineKey, PrepareContext, RenderError,
    RenderGraphBuilder, RenderSettings, SCENE_DEPTH_FORMAT, TextureId,
};

use crate::data::{SceneData, SceneLayouts};
use crate::inputs::{ShadowBindings, SurroundingsBindings};
use crate::pipelines::depth_state;
use crate::scene::{DirectionalLight, Environment, Surroundings};

const ROOT: &str = "pragma::environment_maps";
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Texels on an edge of the level that the harmonics are made of.
const GATHERED: u32 = 16;
/// Texels on an edge of the last level of the reflections.
const LAST: u32 = 4;
/// The table of what a surface reflects.
const TABLE: u32 = 64;
/// `light` in `environment_maps.slang`.
const LIGHT_BYTES: u64 = 176;
const PARAMS_BYTES: u64 = 96;
const PARAMS_STRIDE: u64 = 256;
/// One for the steps without a level, and ten levels of 512 texels.
const PARAMS_BLOCKS: usize = 11;
/// Frames between two attempts to make what the device refused.
const ASK_AGAIN: u32 = 30;

/// How the light of the [`Surroundings`] is made, in the renderer's settings.
///
/// ```
/// use pragma_renderer_3d::SurroundingsSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// settings.set(SurroundingsSettings {
///     size: 64,
///     ..SurroundingsSettings::default()
/// });
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurroundingsSettings {
    /// Without, every environment is drawn as with [`Surroundings::None`], and costs as little.
    pub enabled: bool,
    /// Texels on an edge of the cube map that surfaces mirror: a power of two from 32 to 512. A mirror
    /// shows them; anything rougher does not need more than 128. The memory for it is about
    /// 128 bytes times the square.
    pub size: u32,
    /// How many directions a texel of a rough reflection is made of, 8 to 256: only when the surroundings
    /// change. Too few show as rings around something bright.
    pub samples: u32,
}

impl Default for SurroundingsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 128,
            samples: 64,
        }
    }
}

impl SurroundingsSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get().copied().unwrap_or_default()
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let reason = if !self.size.is_power_of_two() || !(32..=512).contains(&self.size) {
            "size is no power of two from 32 to 512"
        } else if !(8..=256).contains(&self.samples) {
            "samples is not in 8..=256"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("surroundings settings", reason))
    }
}

/// How bright the ground is under the sun, without the sky: for a color of the ground of 1 (Lambert).
fn sun_on_ground(sun: Option<&DirectionalLight>) -> LinearRgba {
    let Some(sun) = sun else {
        return LinearRgba::BLACK;
    };
    let down = sun
        .direction
        .normalize_or(pragma_renderer_core::pragma_math::Vec3::NEG_Y);
    let cosine = (-down.y).max(0.0);
    let factor = sun.illuminance * cosine * std::f32::consts::FRAC_1_PI;
    sun.color.scaled(factor)
}

const fn times(a: LinearRgba, b: LinearRgba) -> LinearRgba {
    LinearRgba::rgb(a.r * b.r, a.g * b.g, a.b * b.b)
}

/// The radiance of what is below the horizon of the built-in sky: as [`Sky::ground`](crate::Sky::ground)
/// says, or what the ground sends back of the light of the sun and the sky.
pub(crate) fn ground_of(environment: &Environment, sun: Option<&DirectionalLight>) -> LinearRgba {
    let sky = &environment.sky;
    let Some(color) = environment.ground else {
        return sky.ground;
    };
    // The mean of `sky_radiance` over the upper half, weighted by the cosine: the integral of
    // 2 y sqrt(y) is 4/5.
    let mean = |horizon: f32, zenith: f32| 0.2f32.mul_add(horizon, 0.8 * zenith);
    let sun = sun_on_ground(sun);
    let light = LinearRgba::rgb(
        sun.r + mean(sky.horizon.r, sky.zenith.r),
        sun.g + mean(sky.horizon.g, sky.zenith.g),
        sun.b + mean(sky.horizon.b, sky.zenith.b),
    );
    times(color, light)
}

/// `Params` of `environment_maps.slang`, but for the levels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Params {
    zenith: LinearRgba,
    horizon: LinearRgba,
    ground: LinearRgba,
    ground_below: bool,
    albedo: LinearRgba,
    /// Cosine and sine, nits.
    image: Option<[f32; 3]>,
}

impl Params {
    fn write(&self, out: &mut [u8], level: [u32; 4]) {
        let mut w = ByteWriter::new(out);
        let color =
            |w: &mut ByteWriter<'_>, c: LinearRgba, last: f32| w.f32s(&[c.r, c.g, c.b, last]);
        color(&mut w, self.zenith, 0.0);
        color(&mut w, self.horizon, 0.0);
        color(
            &mut w,
            self.ground,
            if self.ground_below { 1.0 } else { 0.0 },
        );
        color(&mut w, self.albedo, 0.0);
        match self.image {
            Some([cosine, sine, nits]) => w.f32s(&[cosine, sine, nits, 1.0]),
            None => w.f32s(&[1.0, 0.0, 0.0, 0.0]),
        }
        for word in level {
            w.u32(word);
        }
    }
}

/// What the maps were made of.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Source {
    params: Params,
    /// The image and its revision.
    image: Option<(TextureId, u64)>,
    samples: u32,
}

/// Everything that goes when it is not needed any more: groups, then views, then textures and buffers.
#[derive(Debug, Default)]
struct Owned {
    groups: Vec<BindGroup>,
    views: Vec<TextureView>,
    textures: Vec<Texture>,
    buffers: Vec<Buffer>,
}

impl Owned {
    /// Whether all of it is gone. What a group of the graph still names goes later.
    fn destroy(&mut self, device: &mut Device) -> bool {
        self.groups
            .retain(|group| device.destroy_bind_group(*group).is_err());
        self.views
            .retain(|view| device.destroy_texture_view(*view).is_err());
        self.textures
            .retain(|texture| device.destroy_texture(*texture).is_err());
        self.buffers
            .retain(|buffer| device.destroy_buffer(*buffer).is_err());
        self.groups.is_empty()
            && self.views.is_empty()
            && self.textures.is_empty()
            && self.buffers.is_empty()
    }

    fn texture(
        &mut self,
        device: &mut Device,
        label: &'static str,
        (size, layers, levels): (u32, u32, u32),
        format: TextureFormat,
        usage: TextureUsages,
    ) -> Result<Texture, RenderError> {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: levels,
            format,
            usage,
            ..TextureDescriptor::default()
        })?;
        self.textures.push(texture);
        Ok(texture)
    }

    fn view(
        &mut self,
        device: &mut Device,
        texture: Texture,
        dimension: TextureViewDimension,
        level: Option<u32>,
    ) -> Result<TextureView, RenderError> {
        let view = device.create_texture_view(
            texture,
            &TextureViewDescriptor {
                dimension: Some(dimension),
                base_mip_level: level.unwrap_or(0),
                mip_level_count: level.map(|_| 1),
                ..TextureViewDescriptor::default()
            },
        )?;
        self.views.push(view);
        Ok(view)
    }

    fn buffer(
        &mut self,
        device: &mut Device,
        label: &'static str,
        size: u64,
        usage: BufferUsages,
    ) -> Result<Buffer, RenderError> {
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some(label),
            size,
            usage,
        })?;
        self.buffers.push(buffer);
        Ok(buffer)
    }

    fn group(
        &mut self,
        device: &mut Device,
        layout: BindGroupLayout,
        entries: &[(u32, BindingResource)],
    ) -> Result<BindGroup, RenderError> {
        let entries: Vec<_> = entries
            .iter()
            .map(|(binding, resource)| BindGroupEntry {
                binding: *binding,
                resource: *resource,
            })
            .collect();
        let group = device.create_bind_group(
            layout,
            &BindGroupDescriptor {
                label: Some("3d surroundings"),
                entries: &entries,
            },
        )?;
        self.groups.push(group);
        Ok(group)
    }
}

/// The passes that make the maps.
#[derive(Debug, Clone, Copy)]
struct Steps<T> {
    ground: T,
    capture: T,
    shrink: T,
    gather: T,
    prefilter: T,
    reflectance: T,
}

/// What stays while the device does.
#[derive(Debug, Clone, Copy)]
struct Kit {
    /// For each step.
    layouts: Steps<BindGroupLayout>,
    pipelines: Steps<ComputePipeline>,
    /// Hot reloads that the pipelines have.
    revision: u64,
    sampler: Sampler,
    /// Around the image.
    wrap: Sampler,
    shadows: ShadowBindings,
    /// Group 2 of the background, and its pipeline layout.
    behind: BindGroupLayout,
    behind_layout: PipelineLayout,
}

/// The maps of one size.
#[derive(Debug)]
struct Maps {
    size: u32,
    owned: Owned,
    params: Buffer,
    bindings: SurroundingsBindings,
    /// The first level of what is around, to write.
    first: TextureView,
    /// Each a step with its group and the texels on an edge that it writes. After the capture.
    shrink: Vec<(BindGroup, u32)>,
    gather: BindGroup,
    prefilter: Vec<(BindGroup, u32)>,
    reflectance: BindGroup,
    /// Whether the table was made.
    has_table: bool,
}

/// What depends on the image.
#[derive(Debug)]
struct Captured {
    image: Option<(TextureId, u64)>,
    owned: Owned,
    /// For the steps `ground` and `capture`.
    group: BindGroup,
    /// Group 2 of the background.
    behind: Option<BindGroup>,
}

/// The compute work of a frame.
#[derive(Debug, Default)]
pub(crate) struct Gathering {
    steps: Vec<(ComputePipeline, BindGroup, [u32; 3])>,
    /// Group 2 of an image behind the scene, and its pipelines: with one sample and with four, each
    /// without object ids and with.
    pub behind: Option<BindGroup>,
    pub background: [[Option<RenderPipeline>; 2]; 2],
}

impl Gathering {
    fn record(&self, pass: &mut ComputePass<'_>) {
        for (pipeline, group, [x, y, z]) in &self.steps {
            pass.set_pipeline(*pipeline);
            pass.set_bind_group(0, *group, &[]);
            pass.dispatch_workgroups(*x, *y, *z);
        }
    }
}

/// The light of the surroundings of a scene.
#[derive(Debug, Default)]
pub(crate) struct SurroundingsMaps {
    kit: Option<Kit>,
    maps: Option<Maps>,
    captured: Option<Captured>,
    /// What is in the maps.
    made_of: Option<Source>,
    /// The frames that were submitted before the one that makes them.
    pending: Option<u64>,
    background: [[Option<PipelineKey>; 2]; 2],
    old: Vec<Owned>,
    refused: Option<(RenderError, u32)>,
    /// Whether this frame has work.
    pub works: bool,
}

/// What views show behind the scene, by [`Gathering::background`].
pub(crate) type Shown = [[bool; 2]; 2];

impl SurroundingsMaps {
    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    fn retire(&mut self) {
        self.old.extend(self.maps.take().map(|maps| maps.owned));
        self.retire_captured();
        self.made_of = None;
    }

    fn retire_captured(&mut self) {
        self.old
            .extend(self.captured.take().map(|captured| captured.owned));
    }

    /// Finds what the views of this frame get, and makes it if it changed.
    pub(crate) fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        environment: &Environment,
        sun: Option<&DirectionalLight>,
        out: &mut Gathering,
    ) -> Result<Option<SurroundingsBindings>, RenderError> {
        out.steps.clear();
        out.behind = None;
        out.background = Default::default();
        self.works = false;
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        if let Some(before) = self.pending.take()
            && cx.submitted_frames() == before
        {
            // The frame that was to make them never came to the device.
            self.made_of = None;
            if let Some(maps) = &mut self.maps {
                maps.has_table = false;
            }
        }
        let settings = SurroundingsSettings::of(cx.settings());
        let Some(source) = self.source(cx, environment, sun, &settings) else {
            self.retire();
            return Ok(None);
        };
        let Some(layout) = layouts.scene_with_surroundings else {
            let reason = "the device has too few bindings for a shader with them";
            cx.skipped(
                "surroundings",
                1,
                RenderError::invalid("surroundings", reason),
            );
            return Ok(None);
        };
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("surroundings", 1, error);
                return Ok(None);
            }
            self.refused = None;
        }
        match self.make(cx, (layouts, layout), source, settings.size, out) {
            Ok(bindings) => Ok(Some(bindings)),
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                out.steps.clear();
                self.retire();
                cx.skipped("surroundings", 1, error.clone());
                self.refused = Some((error, ASK_AGAIN));
                Ok(None)
            }
        }
    }

    /// What there is to make them of; `None` if the scene has none.
    fn source(
        &self,
        cx: &mut PrepareContext<'_>,
        environment: &Environment,
        sun: Option<&DirectionalLight>,
        settings: &SurroundingsSettings,
    ) -> Option<Source> {
        if !settings.enabled {
            return None;
        }
        let black = LinearRgba::BLACK;
        let samples = settings.samples;
        match environment.surroundings {
            Surroundings::None => None,
            Surroundings::Sky => Some(Source {
                params: Params {
                    zenith: environment.sky.zenith,
                    horizon: environment.sky.horizon,
                    ground: ground_of(environment, sun),
                    ground_below: false,
                    albedo: black,
                    image: None,
                },
                image: None,
                samples,
            }),
            Surroundings::Image(image) => {
                let numbers =
                    image.rotation.is_finite() && (0.0..f32::INFINITY).contains(&image.intensity);
                if !numbers {
                    let what = "the rotation or the intensity is not finite, or less than 0";
                    cx.skipped("surroundings", 1, RenderError::invalid("image", what));
                    return None;
                }
                let Some(gpu) = cx.assets().texture(image.texture) else {
                    if cx.assets().texture_state(image.texture) != Some(AssetState::Pending) {
                        let what = "it failed or was removed";
                        cx.skipped("surroundings", 1, RenderError::invalid("image", what));
                    }
                    return None;
                };
                let revision = gpu.revision;
                let albedo = environment.ground;
                let below = albedo.map(|albedo| times(albedo, sun_on_ground(sun)));
                let (sine, cosine) =
                    pragma_renderer_core::pragma_math::scalar::sin_cos(image.rotation);
                Some(Source {
                    params: Params {
                        zenith: black,
                        horizon: black,
                        ground: below.unwrap_or(black),
                        ground_below: below.is_some(),
                        albedo: albedo.unwrap_or(black),
                        image: Some([cosine, sine, image.intensity]),
                    },
                    image: Some((image.texture, revision)),
                    samples,
                })
            }
        }
    }

    fn make(
        &mut self,
        cx: &mut PrepareContext<'_>,
        (layouts, layout): (&SceneLayouts, BindGroupLayout),
        source: Source,
        size: u32,
        out: &mut Gathering,
    ) -> Result<SurroundingsBindings, RenderError> {
        let revision = cx.shader_revision();
        let mut kit = match self.kit {
            Some(kit) => kit,
            None => *self.kit.insert(Kit::new(cx, layouts, layout)?),
        };
        if kit.revision != revision {
            let before = std::mem::replace(&mut kit.pipelines, Kit::pipelines(cx, kit.layouts)?);
            for pipeline in before.each() {
                let _ = cx.device().destroy_compute_pipeline(pipeline);
            }
            kit.revision = revision;
            self.kit = Some(kit);
            self.made_of = None;
            if let Some(maps) = &mut self.maps {
                maps.has_table = false;
            }
        }
        if self.maps.as_ref().is_none_or(|maps| maps.size != size) {
            self.retire();
            self.maps = Some(Maps::new(cx.device(), &kit, size)?);
        }
        let Some(maps) = &mut self.maps else {
            return Err(RenderError::invalid("surroundings", "no maps"));
        };
        let bindings = maps.bindings;
        if self
            .captured
            .as_ref()
            .is_none_or(|c| c.image != source.image)
        {
            self.old
                .extend(self.captured.take().map(|captured| captured.owned));
            self.captured = Some(Captured::new(cx, &kit, maps, source.image)?);
        }
        let Some(captured) = &self.captured else {
            return Err(RenderError::invalid("surroundings", "no source"));
        };
        out.behind = captured.behind;
        if self.made_of == Some(source) {
            return Ok(bindings);
        }
        let last = u32::try_from(maps.prefilter.len())
            .unwrap_or(1)
            .saturating_sub(1);
        // One for the steps without a level, one for each level of what is around.
        let blocks = maps.shrink.len().saturating_add(2);
        let mut all = [0u8; PARAMS_BLOCKS * PARAMS_STRIDE as usize];
        let size_of = blocks.saturating_mul(PARAMS_STRIDE as usize);
        let bytes = all.get_mut(..size_of).unwrap_or_default();
        for (at, block) in (0u32..).zip(bytes.chunks_mut(PARAMS_STRIDE as usize)) {
            let level = at.saturating_sub(1);
            source
                .params
                .write(block, [level, last, size, source.samples]);
        }
        cx.device().write_buffer(maps.params, 0, bytes)?;
        cx.capture(bytes.get(..PARAMS_BYTES as usize).unwrap_or_default());
        let of = kit.pipelines;
        let groups = |edge: u32| edge.div_ceil(8);
        let faces = |edge: u32| [groups(edge), groups(edge), 6];
        if !maps.has_table {
            maps.has_table = true;
            let edge = groups(TABLE);
            out.steps
                .push((of.reflectance, maps.reflectance, [edge, edge, 1]));
        }
        if source.params.ground_below {
            out.steps.push((of.ground, captured.group, [1, 1, 1]));
        }
        out.steps.push((of.capture, captured.group, faces(size)));
        for (group, edge) in &maps.shrink {
            out.steps.push((of.shrink, *group, faces(*edge)));
        }
        out.steps.push((of.gather, maps.gather, [1, 1, 1]));
        for (group, edge) in &maps.prefilter {
            out.steps.push((of.prefilter, *group, faces(*edge)));
        }
        self.works = true;
        self.pending = Some(cx.submitted_frames());
        self.made_of = Some(source);
        Ok(bindings)
    }

    /// Adds the pass that makes them, before those of all views.
    pub(crate) fn build(&self, graph: &mut RenderGraphBuilder) {
        if !self.works {
            return;
        }
        let mut pass = graph.compute_pass("3d surroundings");
        pass.side_effects();
        pass.record(|cx, pass| {
            let scene = cx.data::<SceneData>()?;
            scene.gathering.record(pass);
            Ok(())
        });
    }

    /// Gets the pipelines of the image behind the scene, where a view shows it.
    pub(crate) fn show(
        &mut self,
        cx: &mut PrepareContext<'_>,
        module: ShaderModule,
        shown: Shown,
        out: &mut Gathering,
    ) -> Result<(), RenderError> {
        let Some(kit) = &self.kit else {
            return Ok(());
        };
        let rows = self
            .background
            .iter_mut()
            .zip(&mut out.background)
            .zip(shown);
        for (samples, ((keys, found), shown)) in [1u32, 4].into_iter().zip(rows) {
            let places = keys.iter_mut().zip(found).zip(shown);
            for (ids, ((key, found), _)) in [false, true]
                .into_iter()
                .zip(places)
                .filter(|(_, (_, shown))| *shown)
            {
                let key = match *key {
                    Some(key) => key,
                    None => *key.insert(background(cx, (kit, module), samples, ids)?),
                };
                cx.compile_now([key])?;
                *found = cx.pipeline(key, None);
            }
        }
        Ok(())
    }
}

/// The image behind the scene, as the built-in sky is drawn.
fn background(
    cx: &mut PrepareContext<'_>,
    (kit, module): (&Kit, ShaderModule),
    samples: u32,
    ids: bool,
) -> Result<PipelineKey, RenderError> {
    cx.register_pipeline(
        "pragma::sky_image",
        &[],
        &RenderPipelineDescriptor {
            label: Some("3d sky image"),
            layout: kit.behind_layout,
            vertex: VertexState {
                module,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(depth_state(false, CompareFunction::GreaterEqual)),
            multisample: MultisampleState {
                count: samples,
                ..MultisampleState::default()
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some(if ids { "fs_ids" } else { "fs" }),
                targets: SceneLayouts::color_targets(ids),
            }),
        },
    )
}

impl<T: Copy> Steps<T> {
    const fn each(&self) -> [T; 6] {
        [
            self.ground,
            self.capture,
            self.shrink,
            self.gather,
            self.prefilter,
            self.reflectance,
        ]
    }

    fn map<U>(
        &self,
        mut f: impl FnMut(&'static str, T) -> Result<U, RenderError>,
    ) -> Result<Steps<U>, RenderError> {
        Ok(Steps {
            ground: f("light_ground", self.ground)?,
            capture: f("capture", self.capture)?,
            shrink: f("shrink", self.shrink)?,
            gather: f("gather", self.gather)?,
            prefilter: f("prefilter", self.prefilter)?,
            reflectance: f("reflectance", self.reflectance)?,
        })
    }
}

impl Kit {
    fn new(
        cx: &mut PrepareContext<'_>,
        scene: &SceneLayouts,
        layout: BindGroupLayout,
    ) -> Result<Self, RenderError> {
        let device = cx.device();
        let uniform = BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(PARAMS_BYTES),
        };
        let light = BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(LIGHT_BYTES),
        };
        let texture = |filterable, view_dimension| BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension,
            multisampled: false,
        };
        let storage = |view_dimension| BindingType::StorageTexture {
            access: StorageTextureAccess::WriteOnly,
            format: FORMAT,
            view_dimension,
        };
        let sampler = BindingType::Sampler(SamplerBindingType::Filtering);
        let image = texture(true, TextureViewDimension::D2);
        let faces = texture(false, TextureViewDimension::D2Array);
        let cube = texture(true, TextureViewDimension::Cube);
        let target = storage(TextureViewDimension::D2Array);
        let table = storage(TextureViewDimension::D2);
        let mut group = |stage, entries: &[(u32, BindingType)]| {
            let entries: Vec<_> = entries
                .iter()
                .map(|(binding, ty)| BindGroupLayoutEntry {
                    binding: *binding,
                    visibility: stage,
                    ty: *ty,
                })
                .collect();
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d surroundings"),
                entries: &entries,
            })
        };
        let compute = ShaderStages::COMPUTE;
        let around = group(
            compute,
            &[
                (0, uniform),
                (1, image),
                (2, sampler),
                (5, target),
                (6, light),
            ],
        )?;
        let layouts = Steps {
            ground: around,
            capture: around,
            shrink: group(compute, &[(0, uniform), (3, faces), (5, target)])?,
            gather: group(compute, &[(0, uniform), (3, faces), (6, light)])?,
            prefilter: group(
                compute,
                &[(0, uniform), (2, sampler), (4, cube), (5, target)],
            )?,
            reflectance: group(compute, &[(7, table)])?,
        };
        let behind = group(ShaderStages::FRAGMENT, &[(0, image), (1, sampler)])?;
        let behind_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky image"),
            bind_group_layouts: &[scene.view, layout, behind],
        })?;
        let mut smooth = |around| {
            device.create_sampler(&SamplerDescriptor {
                label: Some("3d surroundings"),
                address_mode_u: around,
                address_mode_v: AddressMode::ClampToEdge,
                address_mode_w: AddressMode::ClampToEdge,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                ..SamplerDescriptor::default()
            })
        };
        let (sampler, wrap) = (
            smooth(AddressMode::ClampToEdge)?,
            smooth(AddressMode::Repeat)?,
        );
        let shadows = ShadowBindings::new(device, layout)?;
        Ok(Self {
            layouts,
            pipelines: Self::pipelines(cx, layouts)?,
            revision: cx.shader_revision(),
            sampler,
            wrap,
            shadows,
            behind,
            behind_layout,
        })
    }

    fn pipelines(
        cx: &mut PrepareContext<'_>,
        layouts: Steps<BindGroupLayout>,
    ) -> Result<Steps<ComputePipeline>, RenderError> {
        let code = cx.shader_code(ROOT, &[])?;
        let device = cx.device();
        let module = device.create_shader_module(&ShaderModuleDescriptor {
            label: Some(ROOT),
            source: ShaderSource::SpirV(code.words()),
        })?;
        let made = layouts.map(|entry, group| {
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("3d surroundings"),
                bind_group_layouts: &[group],
            })?;
            Ok(device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("3d surroundings"),
                layout,
                module,
                entry_point: Some(entry),
            })?)
        });
        device.destroy_shader_module(module)?;
        made
    }
}

/// The levels below the first one until `last` texels on an edge.
fn levels(size: u32, last: u32) -> impl Iterator<Item = (u32, u32)> {
    let edges = std::iter::successors(Some(size), move |edge| (*edge > last).then_some(*edge / 2));
    (0u32..).zip(edges)
}

impl Maps {
    fn new(device: &mut Device, kit: &Kit, size: u32) -> Result<Self, RenderError> {
        let mut owned = Owned::default();
        let made = Self::fill(device, kit, size, &mut owned);
        match made {
            Ok(maps) => Ok(Self { owned, ..maps }),
            Err(error) => {
                let _ = owned.destroy(device);
                Err(error)
            }
        }
    }

    fn fill(
        device: &mut Device,
        kit: &Kit,
        size: u32,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        use TextureViewDimension as D;
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
        let count = |last| u32::try_from(levels(size, last).count()).unwrap_or(1);
        let around = owned.texture(
            device,
            "3d surroundings",
            (size, 6, count(1)),
            FORMAT,
            usage,
        )?;
        let map = owned.texture(
            device,
            "3d reflections of surroundings",
            (size, 6, count(LAST)),
            FORMAT,
            usage,
        )?;
        let table = owned.texture(device, "3d reflectance", (TABLE, 1, 1), FORMAT, usage)?;
        let no_atlas = owned.texture(
            device,
            "3d no shadow atlas",
            (1, 1, 1),
            SCENE_DEPTH_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        )?;
        let blocks = u64::from(count(1)).saturating_add(1);
        let params = owned.buffer(
            device,
            "3d surroundings",
            blocks.saturating_mul(PARAMS_STRIDE),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let light = owned.buffer(
            device,
            "3d light of surroundings",
            LIGHT_BYTES,
            BufferUsages::UNIFORM | BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        )?;
        let params_of = |block: u32| {
            BindingResource::Buffer(BufferBinding {
                buffer: params,
                offset: u64::from(block).saturating_mul(PARAMS_STRIDE),
                size: NonZeroU64::new(PARAMS_BYTES),
            })
        };
        let whole = BindingResource::Buffer(BufferBinding {
            buffer: light,
            offset: 0,
            size: None,
        });
        let first = owned.view(device, around, D::D2Array, Some(0))?;
        let mut above = first;
        let mut shrink = Vec::new();
        let mut gathered = (first, 0);
        for (level, edge) in levels(size, 1).skip(1) {
            let view = owned.view(device, around, D::D2Array, Some(level))?;
            let group = owned.group(
                device,
                kit.layouts.shrink,
                &[
                    (0, params_of(level.saturating_add(1))),
                    (3, BindingResource::TextureView(above)),
                    (5, BindingResource::TextureView(view)),
                ],
            )?;
            shrink.push((group, edge));
            above = view;
            if edge == GATHERED {
                gathered = (view, level);
            }
        }
        let gather = owned.group(
            device,
            kit.layouts.gather,
            &[
                (0, params_of(gathered.1.saturating_add(1))),
                (3, BindingResource::TextureView(gathered.0)),
                (6, whole),
            ],
        )?;
        let cube = owned.view(device, around, D::Cube, None)?;
        let mut prefilter = Vec::new();
        for (level, edge) in levels(size, LAST) {
            let view = owned.view(device, map, D::D2Array, Some(level))?;
            let group = owned.group(
                device,
                kit.layouts.prefilter,
                &[
                    (0, params_of(level.saturating_add(1))),
                    (2, BindingResource::Sampler(kit.sampler)),
                    (4, BindingResource::TextureView(cube)),
                    (5, BindingResource::TextureView(view)),
                ],
            )?;
            prefilter.push((group, edge));
        }
        let table = owned.view(device, table, D::D2, None)?;
        let reflectance = owned.group(
            device,
            kit.layouts.reflectance,
            &[(7, BindingResource::TextureView(table))],
        )?;
        let bindings = SurroundingsBindings {
            shadows: kit.shadows,
            no_atlas: owned.view(device, no_atlas, D::D2, None)?,
            light,
            map: owned.view(device, map, D::Cube, None)?,
            table,
            sampler: kit.sampler,
        };
        Ok(Self {
            size,
            owned: Owned::default(),
            params,
            bindings,
            first,
            shrink,
            gather,
            prefilter,
            reflectance,
            has_table: false,
        })
    }
}

impl Captured {
    fn new(
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        maps: &Maps,
        image: Option<(TextureId, u64)>,
    ) -> Result<Self, RenderError> {
        let assets = cx.assets();
        let texture = assets.texture_or_fallback(image.map(|(texture, _)| texture));
        let view = BindingResource::TextureView(texture.view);
        let device = cx.device();
        let buffer = |buffer, size| {
            BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size,
            })
        };
        let mut owned = Owned::default();
        let mut make = || -> Result<_, RenderError> {
            let group = owned.group(
                device,
                kit.layouts.capture,
                &[
                    (0, buffer(maps.params, NonZeroU64::new(PARAMS_BYTES))),
                    (1, view),
                    (2, BindingResource::Sampler(kit.wrap)),
                    (5, BindingResource::TextureView(maps.first)),
                    (6, buffer(maps.bindings.light, None)),
                ],
            )?;
            let behind = match image {
                Some(_) => Some(owned.group(
                    device,
                    kit.behind,
                    &[(0, view), (1, BindingResource::Sampler(kit.wrap))],
                )?),
                None => None,
            };
            Ok((group, behind))
        };
        match make() {
            Ok((group, behind)) => Ok(Self {
                image,
                owned,
                group,
                behind,
            }),
            Err(error) => {
                let _ = owned.destroy(device);
                Err(error)
            }
        }
    }
}
