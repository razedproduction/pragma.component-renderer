//! The light of the surroundings (DECISIONS.md #172): makes a cube map with a level for each roughness and
//! nine harmonics of the sky or of an image, on the device, when what they are made of changed: at once, or if
//! it changed little over several frames beside those that are shown, which they are blended into (#179).
//!
//! The first pass draws what is around into a cube map; all that follow know nothing of where it came from.

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, CompareFunction, ComputePass,
    ComputePipeline, Device, Extent3d, FilterMode, FragmentState, MultisampleState, PipelineLayout,
    PipelineLayoutDescriptor, PrimitiveState, RenderPipeline, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderModule, ShaderStages, StorageTextureAccess,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureDescriptor, TextureFormat,
    TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
    VertexState,
};
use pragma_renderer_core::{
    AssetState, ByteWriter, InitContext, LinearRgba, PipelineKey, PrepareContext, RenderError,
    RenderGraphBuilder, RenderSettings, SCENE_DEPTH_FORMAT, TextureId,
};

use crate::data::{SceneData, SceneLayouts};
use crate::inputs::{ShadowBindings, SurroundingsBindings};
use crate::night_sky::Points;
use crate::pipelines::depth_state;
use crate::registry::{Registry, optional};
use crate::scene::{DirectionalLight, Environment, Surroundings};
use crate::sky_tables::SkyTable;

const ROOT: &str = "pragma::environment_maps";
/// Of an image behind the scene.
const IMAGE_ROOT: &str = "pragma::sky_image";
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Texels on an edge of the level that the harmonics are made of.
pub(crate) const GATHERED: u32 = 16;
/// Texels on an edge of the last level of the reflections.
const LAST: u32 = 4;
/// The table of what a surface reflects.
const TABLE: u32 = 64;
/// `light` in `environment_maps.slang`.
const LIGHT_BYTES: u64 = 176;
const PARAMS_BYTES: u64 = 96;
const PARAMS_STRIDE: u64 = 256;
/// One for the steps without a level, and ten levels of 512 texels.
const PARAMS_BLOCKS: usize = 11 + SIDES;
/// The sides of the second level are made one in a frame.
const SIDES: usize = 6;
/// Frames between two attempts to make what the device refused.
pub(crate) const ASK_AGAIN: u32 = 30;
/// Surroundings that change by more than this part of them from one frame to the next are made at once.
const JUMP: f32 = 0.25;
/// Those that are off by less than this part of them wait until nothing has changed for `STILL` frames.
const CLOSE: f32 = 0.01;
const STILL: u32 = 30;
/// The samples of reflections that are made at once although there is work for more than a frame. The rest follows.
const COARSE: u32 = 8;
/// The frames that the next piece of it waits at the most.
const PATIENCE: u32 = 30;
/// The frames in which new maps are made, before they are blended in.
const SLICES: u32 = 8;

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
    /// Surroundings that change slowly, as with a sun that moves, are made in 8 frames and then blended in
    /// over this many: 0 to 240. With 0 all of the work is in the frame of each change. What changes
    /// suddenly does so at once in any case.
    pub blend_frames: u32,
}

impl Default for SurroundingsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            size: 128,
            samples: 64,
            blend_frames: 16,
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
        } else if self.blend_frames > 240 {
            "blend_frames is not in 0..=240"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("surroundings settings", reason))
    }
}

/// How bright the ground is under the sun, without the sky: for a color of the ground of 1 (Lambert).
pub(crate) fn ground_light(sun: Option<&DirectionalLight>) -> LinearRgba {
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
    let mean = mean_of_sky(sky);
    let sun = ground_light(sun);
    let light = LinearRgba::rgb(sun.r + mean.r, sun.g + mean.g, sun.b + mean.b);
    times(color, light)
}

/// The mean of `sky_radiance` over the upper half, weighted by the cosine: the integral of 2 y sqrt(y) is 4/5.
pub(crate) fn mean_of_sky(sky: &crate::Sky) -> LinearRgba {
    let mean = |horizon: f32, zenith: f32| 0.2f32.mul_add(horizon, 0.8 * zenith);
    LinearRgba::rgb(
        mean(sky.horizon.r, sky.zenith.r),
        mean(sky.horizon.g, sky.zenith.g),
        mean(sky.horizon.b, sky.zenith.b),
    )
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
    /// Towards the sun and the angle of the horizon, for the table of an atmosphere in place of the image.
    air: Option<[f32; 4]>,
    /// That table is an image of the whole sky.
    whole: bool,
    /// The side that is made, with the parameters of one alone.
    side: u8,
}

impl Params {
    fn write(&self, out: &mut [u8], level: [u32; 4]) {
        let mut w = ByteWriter::new(out);
        let color =
            |w: &mut ByteWriter<'_>, c: LinearRgba, last: f32| w.f32s(&[c.r, c.g, c.b, last]);
        let table = self.air.filter(|_| !self.whole);
        match table {
            Some(air) => w.f32s(&air),
            None => color(&mut w, self.zenith, 0.0),
        }
        color(&mut w, self.horizon, 0.0);
        color(
            &mut w,
            self.ground,
            if self.ground_below { 1.0 } else { 0.0 },
        );
        color(&mut w, self.albedo, f32::from(self.side));
        match self.image {
            _ if table.is_some() => w.f32s(&[1.0, 0.0, 1.0, 2.0]),
            _ if self.whole => w.f32s(&[1.0, 0.0, 1.0, 1.0]),
            Some([cosine, sine, nits]) => w.f32s(&[cosine, sine, nits, 1.0]),
            None => w.f32s(&[1.0, 0.0, 0.0, 0.0]),
        }
        for word in level {
            w.u32(word);
        }
    }
}

/// What the light is read from, if it is a texture.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    Nothing,
    /// The image and its revision.
    Image(TextureId, u64),
    Sky(TextureView),
}

/// What the maps were made of.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Source {
    params: Params,
    seen: Seen,
    /// Goes up when the table of the sky is made.
    revision: u64,
    samples: u32,
}

impl Source {
    /// Nothing around.
    const fn black(samples: u32) -> Self {
        let black = LinearRgba::BLACK;
        Self {
            params: Params {
                zenith: black,
                horizon: black,
                ground: black,
                ground_below: false,
                albedo: black,
                image: None,
                air: None,
                whole: false,
                side: 0,
            },
            seen: Seen::Nothing,
            revision: 0,
            samples,
        }
    }

    /// How much of it is another: a part of the larger one, and for a direction half an angle in radians or so.
    /// `None` if one does not go over into the other.
    fn far(&self, other: &Self) -> Option<f32> {
        if (self.seen, self.samples, self.params.ground_below)
            != (other.seen, other.samples, other.params.ground_below)
        {
            return None;
        }
        let (a, b) = (&self.params, &other.params);
        let mut most = 0.0f32;
        for (a, b) in [
            (a.zenith, b.zenith),
            (a.horizon, b.horizon),
            (a.ground, b.ground),
            (a.albedo, b.albedo),
        ] {
            let largest = [a.r, a.g, a.b, b.r, b.g, b.b]
                .into_iter()
                .fold(1.0e-9, f32::max);
            for (a, b) in [(a.r, b.r), (a.g, b.g), (a.b, b.b)] {
                most = most.max((a - b).abs() / largest);
            }
        }
        if let (Some([ac, az, an]), Some([bc, bz, bn])) = (a.image, b.image) {
            most = most.max((ac - bc).abs() + (az - bz).abs());
            most = most.max((an - bn).abs() / an.max(bn).max(1.0e-9));
        }
        if let (Some(a), Some(b)) = (a.air, b.air) {
            let off = a.iter().zip(b).map(|(a, b)| (a - b).abs());
            most = most.max(off.fold(0.0, f32::max));
        }
        Some(most)
    }
}

/// `Params` of the steps of [`CubeSteps`].
pub(crate) fn cube_params(level: [u32; 4]) -> [u8; PARAMS_BYTES as usize] {
    let mut bytes = [0; PARAMS_BYTES as usize];
    Source::black(0).params.write(&mut bytes, level);
    bytes
}

/// Everything that goes when it is not needed any more: groups, then views, then textures and buffers.
#[derive(Debug, Default)]
pub(crate) struct Owned {
    groups: Vec<BindGroup>,
    views: Vec<TextureView>,
    textures: Vec<Texture>,
    buffers: Vec<Buffer>,
    samplers: Vec<Sampler>,
}

impl Owned {
    /// Calls `make`, and destroys what it had made when it fails.
    pub(crate) fn all_or_nothing<T>(
        device: &mut Device,
        make: impl FnOnce(&mut Device, &mut Self) -> Result<T, RenderError>,
    ) -> Result<(T, Self), RenderError> {
        let mut owned = Self::default();
        match make(device, &mut owned) {
            Ok(made) => Ok((made, owned)),
            Err(error) => {
                let _ = owned.destroy(device);
                Err(error)
            }
        }
    }

    pub(crate) fn sampler(
        &mut self,
        device: &mut Device,
        desc: &SamplerDescriptor<'_>,
    ) -> Result<Sampler, RenderError> {
        let sampler = device.create_sampler(desc)?;
        self.samplers.push(sampler);
        Ok(sampler)
    }

    /// A texture of one texel.
    pub(crate) fn texel(
        &mut self,
        device: &mut Device,
        rgba: [u8; 4],
    ) -> Result<TextureView, RenderError> {
        let texture = self.texture(
            device,
            "3d neutral input",
            ((1, 1), 1, 1),
            TextureFormat::Rgba8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        )?;
        device.upload_texture(
            TexelCopyTextureInfo::new(texture),
            &rgba,
            TexelCopyBufferLayout::default(),
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        )?;
        self.view(device, texture, TextureViewDimension::D2, None)
    }

    pub(crate) fn take(&mut self, other: Self) {
        self.groups.extend(other.groups);
        self.views.extend(other.views);
        self.textures.extend(other.textures);
        self.buffers.extend(other.buffers);
        self.samplers.extend(other.samplers);
    }

    pub(crate) fn keep_buffer(&mut self, buffer: Buffer) {
        self.buffers.push(buffer);
    }

    /// Whether all of it is gone. What a group of the graph still names goes later.
    pub(crate) fn destroy(&mut self, device: &mut Device) -> bool {
        self.groups
            .retain(|group| device.destroy_bind_group(*group).is_err());
        self.views
            .retain(|view| device.destroy_texture_view(*view).is_err());
        self.textures
            .retain(|texture| device.destroy_texture(*texture).is_err());
        self.buffers
            .retain(|buffer| device.destroy_buffer(*buffer).is_err());
        self.samplers
            .retain(|sampler| device.destroy_sampler(*sampler).is_err());
        self.samplers.is_empty()
            && self.groups.is_empty()
            && self.views.is_empty()
            && self.textures.is_empty()
            && self.buffers.is_empty()
    }

    pub(crate) fn texture(
        &mut self,
        device: &mut Device,
        label: &'static str,
        ((width, height), layers, levels): ((u32, u32), u32, u32),
        format: TextureFormat,
        usage: TextureUsages,
    ) -> Result<Texture, RenderError> {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(label),
            size: Extent3d {
                width,
                height,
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

    pub(crate) fn view(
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

    pub(crate) fn buffer(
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

    pub(crate) fn group(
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
    mix: T,
    mix_light: T,
}

/// What the pipelines are made of.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    /// For each step.
    layouts: Steps<BindGroupLayout>,
    keys: Steps<PipelineKey>,
    /// Group 2 of the background, and its pipeline layout.
    behind: BindGroupLayout,
    behind_layout: PipelineLayout,
}

/// What stays while the device does.
#[derive(Debug, Clone, Copy)]
struct Kit {
    layouts: Steps<BindGroupLayout>,
    /// Those of this frame.
    pipelines: Steps<ComputePipeline>,
    /// Hot reloads that what they made has.
    revision: u64,
    sampler: Sampler,
    /// Around the image.
    wrap: Sampler,
    shadows: ShadowBindings,
    /// Group 2 of the background.
    behind: BindGroupLayout,
}

/// Maps on their way: made in the first [`SLICES`] frames, and then blended in.
#[derive(Debug, Clone, Copy)]
struct Cycle {
    source: Source,
    /// Which of the two sets they are made in, and the frames that it has had.
    into: usize,
    frame: u32,
}

/// Reflections that are shown with [`COARSE`] samples, and get all of them piece by piece.
#[derive(Debug, Clone, Copy, Default)]
struct Refining {
    /// Whether the steps have the right parameters.
    ready: bool,
    /// The sides of the second level, then the levels after it.
    piece: usize,
    waited: u32,
}

/// Maps that are not shown: what is blended from and what to.
#[derive(Debug)]
struct Set {
    gather: BindGroup,
    /// For each level, and for each side of the second one.
    prefilter: Vec<(BindGroup, u32)>,
    sides: Vec<BindGroup>,
}

/// What blending needs, made when it first happens.
#[derive(Debug)]
struct Blend {
    params: Buffer,
    sets: [Set; 2],
    /// From what is shown to the first set.
    copy: (Vec<(BindGroup, u32)>, BindGroup),
    /// To what is shown, from the first set to the second one, and from that to the first.
    mix: [(Vec<(BindGroup, u32)>, BindGroup); 2],
    /// The set that has what is shown.
    kept: Option<usize>,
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
    /// For each side of the second level.
    sides: Vec<BindGroup>,
    reflectance: BindGroup,
    /// Whether the table was made.
    has_table: bool,
    /// What is around, with all its levels, the level that the harmonics are made of, and the levels of
    /// the reflections: for the groups of [`Blend`].
    cube: TextureView,
    gathered: (TextureView, u32),
    shown: Vec<TextureView>,
    blend: Option<Blend>,
}

/// What depends on the image.
#[derive(Debug)]
struct Captured {
    seen: Seen,
    owned: Owned,
    /// For the steps `ground` and `capture`.
    group: BindGroup,
    /// Group 2 of the background.
    behind: Option<BindGroup>,
}

/// The compute work of a frame.
#[derive(Debug, Default)]
pub(crate) struct Gathering {
    pub steps: Vec<(ComputePipeline, BindGroup, [u32; 3])>,
    /// The step that draws the whole sky of a night, and whether the surroundings are made of what is around in
    /// this frame.
    pub whole: Option<usize>,
    pub reads: bool,
    /// Group 2 of what is behind the scene, whether it is the sky of an atmosphere and not an image, and its
    /// pipelines: with one sample and with four, each without object ids and with.
    pub behind: Option<BindGroup>,
    pub air: bool,
    pub background: [[Option<RenderPipeline>; 2]; 2],
    /// The stars of a night.
    pub stars: Option<Points>,
}

impl Gathering {
    /// For the next frame.
    pub(crate) fn clear(&mut self) {
        self.steps.clear();
        self.whole = None;
        self.reads = false;
        self.behind = None;
        self.air = false;
        self.background = Default::default();
        self.stars = None;
    }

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
    fixed: Option<Fixed>,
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
    /// What was asked for in the last frame, and for how many frames that has been the same.
    last: Option<Source>,
    still: u32,
    /// New maps on their way.
    cycle: Option<Cycle>,
    /// What is in the maps is not as fine as it is to be.
    refining: Option<Refining>,
}

/// What views show behind the scene, by [`Gathering::background`].
pub(crate) type Shown = [[bool; 2]; 2];

/// The steps that make the levels of a cube map and the harmonics, for who has one of its own.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CubeSteps {
    pub shrink: (BindGroupLayout, ComputePipeline),
    pub gather: (BindGroupLayout, ComputePipeline),
}

impl SurroundingsMaps {
    /// At the start: registers the pipelines, if the shaders can read what they make.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        layouts: &SceneLayouts,
        module: ShaderModule,
    ) -> Result<(), RenderError> {
        self.reset();
        let Some(layout) = layouts.scene_with_surroundings else {
            return Ok(());
        };
        self.fixed = optional(Fixed::new(cx, layouts, layout))?;
        if let Some(fixed) = &self.fixed {
            let of = (IMAGE_ROOT, fixed.behind_layout, module);
            register_backgrounds(cx, of, &mut self.background)?;
        }
        Ok(())
    }

    /// The pipelines of the steps.
    pub(crate) fn keys(&self) -> impl Iterator<Item = PipelineKey> + use<> {
        self.fixed.into_iter().flat_map(|fixed| fixed.keys.each())
    }

    /// There while there are maps.
    pub(crate) fn cube_steps(&self) -> Option<CubeSteps> {
        self.kit.map(|kit| CubeSteps {
            shrink: (kit.layouts.shrink, kit.pipelines.shrink),
            gather: (kit.layouts.gather, kit.pipelines.gather),
        })
    }

    /// What the device refused is asked for again at once.
    pub(crate) fn ask_again(&mut self) {
        self.refused = None;
    }

    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether nothing better is still to come for what the scene asks now.
    pub(crate) const fn settled(&self) -> bool {
        self.refining.is_none()
    }

    fn retire(&mut self) {
        self.old.extend(self.maps.take().map(|maps| maps.owned));
        self.retire_captured();
        self.made_of = None;
        self.cycle = None;
        self.refining = None;
    }

    /// Nothing that is in the maps counts any more.
    fn forget(&mut self) {
        self.made_of = None;
        self.cycle = None;
        self.refining = None;
        if let Some(maps) = &mut self.maps {
            maps.has_table = false;
            if let Some(blend) = &mut maps.blend {
                blend.kept = None;
            }
        }
    }

    fn retire_captured(&mut self) {
        self.old
            .extend(self.captured.take().map(|captured| captured.owned));
    }

    /// Finds what the views of this frame get, and makes it if it changed. With `anyway` a scene without
    /// surroundings has black ones, which the views need to have the others beside them; whether they are real
    /// comes with them.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        environment: &Environment,
        sun: Option<&DirectionalLight>,
        table: Option<SkyTable>,
        anyway: bool,
        out: &mut Gathering,
    ) -> Result<Option<(SurroundingsBindings, bool)>, RenderError> {
        let before = out.steps.len();
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        if let Some(before) = self.pending.take()
            && cx.submitted_frames() == before
        {
            // The frame that was to make them never came to the device.
            self.forget();
        }
        let settings = SurroundingsSettings::of(cx.settings());
        let real = self.source(cx, environment, sun, table, &settings);
        let black = || Source::black(settings.samples);
        let Some(source) = real.or_else(|| anyway.then(black)) else {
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
        match self.make(cx, (layouts, layout), source, &settings, out) {
            Ok(bindings) => Ok(Some((bindings, real.is_some()))),
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                out.steps.truncate(before);
                out.reads = false;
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
        table: Option<SkyTable>,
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
                    air: table.map(|table| {
                        let [x, y, z] = table.to_sun.to_array();
                        [x, y, z, table.horizon]
                    }),
                    whole: table.is_some_and(|table| table.whole),
                    side: 0,
                },
                seen: table.map_or(Seen::Nothing, |table| Seen::Sky(table.view)),
                revision: table.map_or(0, |table| table.revision),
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
                let below = albedo.map(|albedo| times(albedo, ground_light(sun)));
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
                        air: None,
                        whole: false,
                        side: 0,
                    },
                    seen: Seen::Image(image.texture, revision),
                    revision: 0,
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
        settings: &SurroundingsSettings,
        out: &mut Gathering,
    ) -> Result<SurroundingsBindings, RenderError> {
        let size = settings.size;
        let revision = cx.shader_revision();
        let fixed = match self.fixed {
            Some(fixed) => fixed,
            None => *self.fixed.insert(Fixed::new(cx, layouts, layout)?),
        };
        let pipelines = Steps::of(cx.require_compute_pipelines(fixed.keys.each())?);
        let mut kit = match self.kit {
            Some(kit) => kit,
            None => *self.kit.insert(Kit::new(cx, layout, &fixed, pipelines)?),
        };
        kit.pipelines = pipelines;
        if kit.revision != revision {
            kit.revision = revision;
            self.forget();
        }
        self.kit = Some(kit);
        if self.maps.as_ref().is_none_or(|maps| maps.size != size) {
            self.retire();
            self.maps = Some(Maps::new(cx.device(), &kit, size)?);
        }
        let Some(maps) = &mut self.maps else {
            return Err(RenderError::invalid("surroundings", "no maps"));
        };
        let bindings = maps.bindings;
        if self.captured.as_ref().is_none_or(|c| c.seen != source.seen) {
            self.old
                .extend(self.captured.take().map(|captured| captured.owned));
            self.captured = Some(Captured::new(cx, &kit, maps, source.seen)?);
        }
        let Some(captured) = &self.captured else {
            return Err(RenderError::invalid("surroundings", "no source"));
        };
        if let Some(behind) = captured.behind {
            (out.behind, out.air) = (Some(behind), false);
        }
        let steps = out.steps.len();
        // At once, or little by little: what was there in the last frame says how fast it changes.
        let before = self.last.replace(source);
        self.still = if before == Some(source) {
            self.still.saturating_add(1)
        } else {
            0
        };
        let slow = settings.blend_frames > 0
            && self.made_of.is_some_and(|made| made.far(&source).is_some())
            && before.is_some_and(|before| before.far(&source).is_some_and(|far| far < JUMP));
        if slow {
            let made = self.made_of;
            let cycle = self.cycle.take();
            let next = maps.change(
                cx,
                (&kit, captured),
                made,
                cycle,
                (source, self.still),
                settings,
                out,
            )?;
            match next {
                Next::Shown(made) => {
                    self.made_of = made;
                    if let (Some(made), true) = (made, out.steps.len() == steps) {
                        self.refining = maps.refine(cx, &kit, &made, self.refining, out)?;
                    }
                }
                Next::Cycle(cycle) => {
                    // It has all samples.
                    self.refining = None;
                    self.cycle = Some(cycle);
                }
            }
            if out.steps.len() > steps {
                self.pending = Some(cx.submitted_frames());
            }
            return Ok(bindings);
        }
        if self.made_of == Some(source) && self.cycle.is_none() {
            self.refining = maps.refine(cx, &kit, &source, self.refining, out)?;
            if out.steps.len() > steps {
                self.pending = Some(cx.submitted_frames());
            }
            return Ok(bindings);
        }
        self.cycle = None;
        self.refining = None;
        if let Some(blend) = &mut maps.blend {
            blend.kept = None;
        }
        // Who wants it at once in each frame gets it.
        let whole = maps.work(source.samples);
        if settings.blend_frames == 0 || whole <= cx.work_left() {
            cx.add_work(whole);
            maps.write_params(cx, &source)?;
        } else {
            let samples = source.samples.min(COARSE);
            cx.add_work(maps.work(samples));
            maps.write_params(cx, &Source { samples, ..source })?;
            let work = &mut cx.counters().work;
            work.waiting = work.waiting.saturating_add(1);
            self.refining = Some(Refining::default());
        }
        let of = kit.pipelines;
        if !maps.has_table {
            maps.has_table = true;
            let edge = TABLE.div_ceil(8);
            out.steps
                .push((of.reflectance, maps.reflectance, [edge, edge, 1]));
        }
        maps.capture(&kit, captured, &source, maps.gather, out);
        for (group, edge) in &maps.prefilter {
            out.steps.push((of.prefilter, *group, faces(*edge)));
        }
        self.pending = Some(cx.submitted_frames());
        self.made_of = Some(source);
        Ok(bindings)
    }

    /// Adds the pass that makes them, before those of all views.
    pub(crate) fn build(graph: &mut RenderGraphBuilder) {
        let mut pass = graph.compute_pass("3d surroundings");
        pass.side_effects();
        pass.record(|cx, pass| {
            let scene = cx.data::<SceneData>()?;
            scene.gathering.record(pass);
            Ok(())
        });
    }

    /// Starts what is behind the scene in views with `samples`, for settings that want them.
    pub(crate) fn prepare_background(
        &mut self,
        cx: &mut PrepareContext<'_>,
        module: ShaderModule,
        samples: u32,
        ids: bool,
    ) -> Result<(), RenderError> {
        let Some(fixed) = &self.fixed else {
            return Ok(());
        };
        let of = (IMAGE_ROOT, fixed.behind_layout, module);
        prepare_background(cx, of, &mut self.background, samples, ids)
    }

    /// Gets the pipelines of the image behind the scene, where a view shows it.
    pub(crate) fn show(
        &mut self,
        cx: &mut PrepareContext<'_>,
        module: ShaderModule,
        shown: Shown,
        out: &mut Gathering,
    ) -> Result<(), RenderError> {
        let Some(fixed) = &self.fixed else {
            return Ok(());
        };
        let of = (IMAGE_ROOT, fixed.behind_layout, module);
        backgrounds(cx, of, &mut self.background, shown, out)
    }
}

/// Registers what [`backgrounds`] gets for views with one sample.
pub(crate) fn register_backgrounds(
    cx: &mut InitContext<'_>,
    of: (&'static str, PipelineLayout, ShaderModule),
    [keys, _]: &mut [[Option<PipelineKey>; 2]; 2],
) -> Result<(), RenderError> {
    for (ids, key) in [false, true].into_iter().zip(keys) {
        *key = optional(background(cx, of, 1, ids))?;
    }
    Ok(())
}

/// Starts one of those that [`backgrounds`] gets.
pub(crate) fn prepare_background(
    cx: &mut PrepareContext<'_>,
    of: (&'static str, PipelineLayout, ShaderModule),
    [one, four]: &mut [[Option<PipelineKey>; 2]; 2],
    samples: u32,
    ids: bool,
) -> Result<(), RenderError> {
    let [without, with] = if samples > 1 { four } else { one };
    let key = if ids { with } else { without };
    let key = match *key {
        Some(key) => key,
        None => *key.insert(background(cx, of, samples, ids)?),
    };
    cx.prepare_settings([key])
}

/// Gets the pipelines of what is behind the scene, where a view shows it: `root` with its layout.
pub(crate) fn backgrounds(
    cx: &mut PrepareContext<'_>,
    of: (&'static str, PipelineLayout, ShaderModule),
    keys: &mut [[Option<PipelineKey>; 2]; 2],
    shown: Shown,
    out: &mut Gathering,
) -> Result<(), RenderError> {
    let rows = keys.iter_mut().zip(&mut out.background).zip(shown);
    for (samples, ((keys, found), shown)) in [1u32, 4].into_iter().zip(rows) {
        let places = keys.iter_mut().zip(found).zip(shown);
        for (ids, ((key, found), _)) in [false, true]
            .into_iter()
            .zip(places)
            .filter(|(_, (_, shown))| *shown)
        {
            let key = match *key {
                Some(key) => key,
                None => *key.insert(background(cx, of, samples, ids)?),
            };
            cx.compile_now([key])?;
            *found = cx.pipeline(key, None);
        }
    }
    Ok(())
}

/// The image behind the scene, as the built-in sky is drawn.
fn background(
    cx: &mut impl Registry,
    (root, layout, module): (&'static str, PipelineLayout, ShaderModule),
    samples: u32,
    ids: bool,
) -> Result<PipelineKey, RenderError> {
    cx.register_pipeline(
        root,
        &[],
        &RenderPipelineDescriptor {
            label: Some("3d background"),
            layout,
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
    const fn each(&self) -> [T; 8] {
        [
            self.ground,
            self.capture,
            self.shrink,
            self.gather,
            self.prefilter,
            self.reflectance,
            self.mix,
            self.mix_light,
        ]
    }

    const fn of(all: [T; 8]) -> Self {
        let [
            ground,
            capture,
            shrink,
            gather,
            prefilter,
            reflectance,
            mix,
            mix_light,
        ] = all;
        Self {
            ground,
            capture,
            shrink,
            gather,
            prefilter,
            reflectance,
            mix,
            mix_light,
        }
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
            mix: f("mix", self.mix)?,
            mix_light: f("mix_light", self.mix_light)?,
        })
    }
}

impl Fixed {
    fn new(
        cx: &mut impl Registry,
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
        let before = BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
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
            mix: group(
                compute,
                &[(0, uniform), (3, faces), (5, target), (8, faces)],
            )?,
            mix_light: group(
                compute,
                &[(0, uniform), (6, light), (9, before), (10, before)],
            )?,
        };
        let behind = group(ShaderStages::FRAGMENT, &[(0, image), (1, sampler)])?;
        let behind_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky image"),
            bind_group_layouts: &[scene.view, layout, behind],
        })?;
        let keys = Self::register(cx, layouts)?;
        Ok(Self {
            layouts,
            keys,
            behind,
            behind_layout,
        })
    }

    fn register(
        cx: &mut impl Registry,
        layouts: Steps<BindGroupLayout>,
    ) -> Result<Steps<PipelineKey>, RenderError> {
        layouts.map(|entry, group| {
            let layout = cx
                .device()
                .create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: Some("3d surroundings"),
                    bind_group_layouts: &[group],
                })?;
            cx.register_compute_pipeline(ROOT, &[], layout, Some(entry))
        })
    }
}

impl Kit {
    fn new(
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        fixed: &Fixed,
        pipelines: Steps<ComputePipeline>,
    ) -> Result<Self, RenderError> {
        // They stay as long as the device.
        let ((sampler, wrap, shadows), _) = Owned::all_or_nothing(cx.device(), |device, owned| {
            let mut smooth = |around| {
                let desc = SamplerDescriptor {
                    label: Some("3d surroundings"),
                    address_mode_u: around,
                    address_mode_v: AddressMode::ClampToEdge,
                    address_mode_w: AddressMode::ClampToEdge,
                    mag_filter: FilterMode::Linear,
                    min_filter: FilterMode::Linear,
                    mipmap_filter: FilterMode::Linear,
                    ..SamplerDescriptor::default()
                };
                owned.sampler(device, &desc)
            };
            let (sampler, wrap) = (
                smooth(AddressMode::ClampToEdge)?,
                smooth(AddressMode::Repeat)?,
            );
            let shadows = ShadowBindings::fill(device, layout, owned)?;
            Ok((sampler, wrap, shadows))
        })?;
        Ok(Self {
            layouts: fixed.layouts,
            pipelines,
            revision: cx.shader_revision(),
            sampler,
            wrap,
            shadows,
            behind: fixed.behind,
        })
    }
}

/// The workgroups for all six faces.
const fn faces(edge: u32) -> [u32; 3] {
    [edge.div_ceil(8), edge.div_ceil(8), 6]
}

/// What a frame of slow changes leaves.
#[derive(Debug)]
enum Next {
    /// Nothing is on its way: what is in the maps.
    Shown(Option<Source>),
    Cycle(Cycle),
}

/// The levels below the first one until `last` texels on an edge.
pub(crate) fn levels(size: u32, last: u32) -> impl Iterator<Item = (u32, u32)> {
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
            ((size, size), 6, count(1)),
            FORMAT,
            usage,
        )?;
        let map = owned.texture(
            device,
            "3d reflections of surroundings",
            ((size, size), 6, count(LAST)),
            FORMAT,
            usage,
        )?;
        let table = owned.texture(
            device,
            "3d reflectance",
            ((TABLE, TABLE), 1, 1),
            FORMAT,
            usage,
        )?;
        let no_atlas = owned.texture(
            device,
            "3d no shadow atlas",
            ((1, 1), 1, 1),
            SCENE_DEPTH_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        )?;
        // One for the steps without a level, one for each level, and one for each side.
        let blocks = u64::from(count(1))
            .saturating_add(SIDES as u64)
            .saturating_add(1);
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
        let (mut prefilter, mut shown) = (Vec::new(), Vec::new());
        for (level, edge) in levels(size, LAST) {
            let view = owned.view(device, map, D::D2Array, Some(level))?;
            shown.push(view);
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
        let first_side = count(1).saturating_add(1);
        let mut sides = Vec::new();
        if let Some(view) = shown.get(1) {
            for side in 0..SIDES as u32 {
                sides.push(owned.group(
                    device,
                    kit.layouts.prefilter,
                    &[
                        (0, params_of(first_side.saturating_add(side))),
                        (2, BindingResource::Sampler(kit.sampler)),
                        (4, BindingResource::TextureView(cube)),
                        (5, BindingResource::TextureView(*view)),
                    ],
                )?);
            }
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
            sides,
            reflectance,
            has_table: false,
            cube,
            gathered,
            shown,
            blend: None,
        })
    }

    /// The texels that a level of the reflections reads and writes.
    fn work_of(level: usize, edge: u32, samples: u32) -> u64 {
        let samples = if level == 0 { 1 } else { samples };
        let texels = u64::from(edge).saturating_mul(edge.into());
        texels.saturating_mul(6).saturating_mul(samples.into())
    }

    /// Those of all steps: the light around with its levels, and the reflections.
    fn work(&self, samples: u32) -> u64 {
        let levels = self.prefilter.iter().enumerate();
        levels.fold(
            Self::work_of(0, self.size, 1).saturating_mul(2),
            |all, (level, (_, edge))| all.saturating_add(Self::work_of(level, *edge, samples)),
        )
    }

    /// Makes as much of the reflections with all samples as the frame has room for. Returns what is left.
    fn refine(
        &self,
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        source: &Source,
        refining: Option<Refining>,
        out: &mut Gathering,
    ) -> Result<Option<Refining>, RenderError> {
        let Some(mut refining) = refining else {
            return Ok(None);
        };
        loop {
            let level = refining.piece.saturating_add(2);
            let level = level.saturating_sub(self.sides.len()).max(1);
            let Some((group, edge)) = self.prefilter.get(level) else {
                return Ok(None);
            };
            let whole = Self::work_of(level, *edge, source.samples);
            let [x, y, all] = faces(*edge);
            let (group, sides, work) = match self.sides.get(refining.piece) {
                Some(side) => (side, 1, whole.div_ceil(SIDES as u64)),
                None => (group, all, whole),
            };
            if refining.waited >= PATIENCE {
                cx.add_work(work);
            } else if !cx.take_work(work) {
                refining.waited = refining.waited.saturating_add(1);
                return Ok(Some(refining));
            }
            if !refining.ready {
                self.write_params(cx, source)?;
                refining.ready = true;
            }
            let of = kit.pipelines;
            out.steps.push((of.prefilter, *group, [x, y, sides]));
            refining.piece = refining.piece.saturating_add(1);
            refining.waited = 0;
        }
    }

    /// Writes what the steps that make them read.
    fn write_params(
        &self,
        cx: &mut PrepareContext<'_>,
        source: &Source,
    ) -> Result<(), RenderError> {
        let last = u32::try_from(self.prefilter.len()).unwrap_or(1);
        let last = last.saturating_sub(1);
        let levels = self.shrink.len().saturating_add(2);
        let blocks = levels.saturating_add(SIDES);
        let mut all = [0u8; PARAMS_BLOCKS * PARAMS_STRIDE as usize];
        let size_of = blocks.saturating_mul(PARAMS_STRIDE as usize);
        let bytes = all.get_mut(..size_of).unwrap_or_default();
        for (at, block) in bytes.chunks_mut(PARAMS_STRIDE as usize).enumerate() {
            let (level, side) = match at.checked_sub(levels) {
                Some(side) => (1, side as u8),
                None => (at.saturating_sub(1) as u32, 0),
            };
            let params = Params {
                side,
                ..source.params
            };
            params.write(block, [level, last, self.size, source.samples]);
        }
        cx.device().write_buffer(self.params, 0, bytes)?;
        cx.capture(bytes.get(..PARAMS_BYTES as usize).unwrap_or_default());
        Ok(())
    }

    /// The steps that find what is around, and the nine harmonics of it.
    fn capture(
        &self,
        kit: &Kit,
        captured: &Captured,
        source: &Source,
        gather: BindGroup,
        out: &mut Gathering,
    ) {
        let of = kit.pipelines;
        out.reads = true;
        if source.params.ground_below {
            out.steps.push((of.ground, captured.group, [1, 1, 1]));
        }
        out.steps
            .push((of.capture, captured.group, faces(self.size)));
        for (group, edge) in &self.shrink {
            out.steps.push((of.shrink, *group, faces(*edge)));
        }
        out.steps.push((of.gather, gather, [1, 1, 1]));
    }

    /// A frame of maps that change little by little.
    #[allow(clippy::too_many_arguments)]
    fn change(
        &mut self,
        cx: &mut PrepareContext<'_>,
        (kit, captured): (&Kit, &Captured),
        made: Option<Source>,
        cycle: Option<Cycle>,
        (source, still): (Source, u32),
        settings: &SurroundingsSettings,
        out: &mut Gathering,
    ) -> Result<Next, RenderError> {
        let of = kit.pipelines;
        let mut cycle = if let Some(cycle) = cycle {
            cycle
        } else {
            let far = made.and_then(|made| made.far(&source)).unwrap_or(1.0);
            if made == Some(source) || (far < CLOSE && still < STILL) {
                return Ok(Next::Shown(made));
            }
            if self.blend.is_none() {
                self.blend = Some(self.make_blend(cx.device(), kit)?);
            }
            Cycle {
                source,
                into: 0,
                frame: 0,
            }
        };
        let Some(mut blend) = self.blend.take() else {
            return Ok(Next::Shown(None));
        };
        if cycle.frame == 0 {
            // Of the source as it is now: the light around is caught in this frame.
            self.write_params(cx, &cycle.source)?;
            let kept = if let Some(kept) = blend.kept {
                kept
            } else {
                self.write_mix(cx, blend.params, 0.0)?;
                blend.copy(&of, out);
                0
            };
            blend.kept = Some(kept);
            cycle.into = 1usize.saturating_sub(kept);
        }
        if let Some(set) = blend.sets.get(cycle.into) {
            match cycle.frame {
                0 => self.capture(kit, captured, &cycle.source, set.gather, out),
                1 => {
                    let others = set.prefilter.iter().enumerate();
                    for (_, (group, edge)) in others.filter(|(level, _)| *level != 1) {
                        out.steps.push((of.prefilter, *group, faces(*edge)));
                    }
                }
                frame if frame < SLICES => {
                    let side = frame.saturating_sub(SLICES.saturating_sub(SIDES as u32)) as usize;
                    if let (Some(group), Some((_, edge))) =
                        (set.sides.get(side), set.prefilter.get(1))
                    {
                        let [x, y, _] = faces(*edge);
                        out.steps.push((of.prefilter, *group, [x, y, 1]));
                    }
                }
                frame => {
                    let step = frame.saturating_sub(SLICES).saturating_add(1);
                    let part = step as f32 / settings.blend_frames.max(1) as f32;
                    self.write_mix(cx, blend.params, part.min(1.0))?;
                    let from = 1usize.saturating_sub(cycle.into);
                    if let Some((levels, light)) = blend.mix.get(from) {
                        for (group, edge) in levels {
                            out.steps.push((of.mix, *group, faces(*edge)));
                        }
                        out.steps.push((of.mix_light, *light, [2, 1, 1]));
                    }
                    if part >= 1.0 {
                        blend.kept = Some(cycle.into);
                        self.blend = Some(blend);
                        return Ok(Next::Shown(Some(cycle.source)));
                    }
                }
            }
        }
        cycle.frame = cycle.frame.saturating_add(1);
        self.blend = Some(blend);
        Ok(Next::Cycle(cycle))
    }

    /// Writes how much of the second maps is blended in, for each level.
    fn write_mix(
        &self,
        cx: &mut PrepareContext<'_>,
        params: Buffer,
        part: f32,
    ) -> Result<(), RenderError> {
        let mut all = [0u8; PARAMS_BLOCKS * PARAMS_STRIDE as usize];
        let size_of = self.shown.len().saturating_mul(PARAMS_STRIDE as usize);
        let bytes = all.get_mut(..size_of).unwrap_or_default();
        for (level, block) in (0u32..).zip(bytes.chunks_mut(PARAMS_STRIDE as usize)) {
            let mut w = ByteWriter::new(block);
            w.f32s(&[part, 0.0, 0.0, 0.0]);
            w.f32s(&[0.0; 16]);
            for word in [level, 0, self.size, 0] {
                w.u32(word);
            }
        }
        cx.device().write_buffer(params, 0, bytes)?;
        cx.capture(&part.to_le_bytes());
        Ok(())
    }

    fn make_blend(&mut self, device: &mut Device, kit: &Kit) -> Result<Blend, RenderError> {
        let mut owned = Owned::default();
        match self.fill_blend(device, kit, &mut owned) {
            Ok(blend) => {
                self.owned.take(owned);
                Ok(blend)
            }
            Err(error) => {
                let _ = owned.destroy(device);
                Err(error)
            }
        }
    }

    fn fill_blend(
        &self,
        device: &mut Device,
        kit: &Kit,
        owned: &mut Owned,
    ) -> Result<Blend, RenderError> {
        use TextureViewDimension as D;
        let block = |buffer, block: usize| {
            BindingResource::Buffer(BufferBinding {
                buffer,
                offset: (block as u64).saturating_mul(PARAMS_STRIDE),
                size: NonZeroU64::new(PARAMS_BYTES),
            })
        };
        let whole = |buffer| {
            BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            })
        };
        let count = self.shown.len();
        let params = owned.buffer(
            device,
            "3d surroundings to blend",
            (count.max(1) as u64).saturating_mul(PARAMS_STRIDE),
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let first_side = self.shrink.len().saturating_add(2);
        let mut set = |device: &mut Device| -> Result<_, RenderError> {
            let map = owned.texture(
                device,
                "3d reflections to blend",
                ((self.size, self.size), 6, count as u32),
                FORMAT,
                TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING,
            )?;
            let light = owned.buffer(
                device,
                "3d light to blend",
                LIGHT_BYTES,
                BufferUsages::STORAGE,
            )?;
            let (view, level) = self.gathered;
            let gather = owned.group(
                device,
                kit.layouts.gather,
                &[
                    (0, block(self.params, (level as usize).saturating_add(1))),
                    (3, BindingResource::TextureView(view)),
                    (6, whole(light)),
                ],
            )?;
            let prefilter = |device: &mut Device, owned: &mut Owned, view, at| {
                owned.group(
                    device,
                    kit.layouts.prefilter,
                    &[
                        (0, block(self.params, at)),
                        (2, BindingResource::Sampler(kit.sampler)),
                        (4, BindingResource::TextureView(self.cube)),
                        (5, BindingResource::TextureView(view)),
                    ],
                )
            };
            let mut made = Set {
                gather,
                prefilter: Vec::new(),
                sides: Vec::new(),
            };
            let mut views = Vec::new();
            for (level, edge) in levels(self.size, LAST) {
                let view = owned.view(device, map, D::D2Array, Some(level))?;
                let at = (level as usize).saturating_add(1);
                made.prefilter
                    .push((prefilter(device, owned, view, at)?, edge));
                if level == 1 {
                    for side in 0..SIDES {
                        let at = first_side.saturating_add(side);
                        made.sides.push(prefilter(device, owned, view, at)?);
                    }
                }
                views.push(view);
            }
            Ok((made, views, light))
        };
        let (a, a_views, a_light) = set(device)?;
        let (b, b_views, b_light) = set(device)?;
        let shown = (&self.shown, self.bindings.light);
        let (a_maps, b_maps) = ((&a_views, a_light), (&b_views, b_light));
        type Of<'a> = (&'a Vec<TextureView>, Buffer);
        let mut mix = |from: Of<'_>, to: Of<'_>, into: Of<'_>| -> Result<_, RenderError> {
            let mut groups = Vec::new();
            let views = from.0.iter().zip(to.0).zip(into.0);
            for ((level, edge), ((from, to), into)) in levels(self.size, LAST).zip(views) {
                let group = owned.group(
                    device,
                    kit.layouts.mix,
                    &[
                        (0, block(params, level as usize)),
                        (3, BindingResource::TextureView(*from)),
                        (5, BindingResource::TextureView(*into)),
                        (8, BindingResource::TextureView(*to)),
                    ],
                )?;
                groups.push((group, edge));
            }
            let light = owned.group(
                device,
                kit.layouts.mix_light,
                &[
                    (0, block(params, 0)),
                    (6, whole(into.1)),
                    (9, whole(from.1)),
                    (10, whole(to.1)),
                ],
            )?;
            Ok((groups, light))
        };
        Ok(Blend {
            params,
            copy: mix(shown, shown, a_maps)?,
            mix: [mix(a_maps, b_maps, shown)?, mix(b_maps, a_maps, shown)?],
            sets: [a, b],
            kept: None,
        })
    }
}

impl Blend {
    /// The steps that put what is shown in the first set.
    fn copy(&self, of: &Steps<ComputePipeline>, out: &mut Gathering) {
        let (levels, light) = &self.copy;
        for (group, edge) in levels {
            out.steps.push((of.mix, *group, faces(*edge)));
        }
        out.steps.push((of.mix_light, *light, [2, 1, 1]));
    }
}

impl Captured {
    fn new(
        cx: &mut PrepareContext<'_>,
        kit: &Kit,
        maps: &Maps,
        seen: Seen,
    ) -> Result<Self, RenderError> {
        let image = match seen {
            Seen::Image(image, _) => Some(image),
            Seen::Nothing | Seen::Sky(_) => None,
        };
        let view = match seen {
            Seen::Sky(table) => table,
            Seen::Nothing | Seen::Image(..) => cx.assets().texture_or_fallback(image).view,
        };
        let view = BindingResource::TextureView(view);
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
                seen,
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
