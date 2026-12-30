//! The tables of an [`Atmosphere`] on the device (DECISIONS.md #177): made in compute passes when what they
//! depend on changed, and read by the sky behind the scene and by the light of the surroundings.

use std::ops::Range;

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_math::{Vec3, scalar};
use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroup, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType, BufferUsages,
    ComputePipeline, Device, FilterMode, PipelineLayout, PipelineLayoutDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderModule, ShaderStages, StorageTextureAccess,
    TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDimension,
};
use pragma_renderer_core::{
    ByteWriter, InitContext, LinearRgba, PipelineKey, PrepareContext, RenderError,
};

use crate::atmosphere::{Atmosphere, Daylight};
use crate::data::SceneLayouts;
use crate::registry::{Registry, optional};
use crate::scene::DirectionalLight;
use crate::surroundings::{
    ASK_AGAIN, Gathering, Owned, Shown, backgrounds, prepare_background, register_backgrounds,
};

const ROOT: &str = "pragma::sky_tables";
/// Of the sky behind the scene.
const AIR_ROOT: &str = "pragma::sky_air";
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const ENTRIES: [&str; 3] = ["make_through", "make_around", "make_sky"];
/// `THROUGH`, `AROUND` and `SKY` in `air.slang`.
const SIZES: [(u32, u32); 3] = [(256, 64), (32, 32), SKY_SIZE];
/// The texels that they are and read: see the loops in `sky_tables.slang`.
const WORK: u64 = 256 * 64 * 40 + 32 * 32 * 64 * 32 * 2 + 192 * 108 * 32 * 2;
pub(crate) const SKY_SIZE: (u32, u32) = (192, 108);
/// `AirParams` in `air.slang`.
pub(crate) const AIR_BYTES: usize = 144;
/// The steps along a way to the sun, along one of the camera, and the directions around a point.
const STEPS: [f32; 3] = [40.0, 32.0, 64.0];

/// Where the Sun lights nothing that is seen: 15 degrees below the horizon.
const GONE: Range<f32> = -2.0..-0.26;

/// `AirParams` of `air.slang`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AirParams {
    /// What the first two tables are made of, and the rest.
    rows: [[f32; 4]; 9],
}

impl AirParams {
    /// `sun` is that above the air, `height` that of the camera above the sea, in metres.
    pub(crate) fn new(
        air: &Atmosphere,
        daylight: &Daylight,
        sun: Option<&DirectionalLight>,
        height: f32,
    ) -> Self {
        let km = 1.0e-3;
        let per_km = |c: LinearRgba, last: f32| [c.r * 1.0e3, c.g * 1.0e3, c.b * 1.0e3, last];
        let radius = f64::from(air.planet_radius);
        let high = f64::from(height);
        let cosine = -(high * (2.0 * radius + high)).max(0.0).sqrt() / (radius + high);
        let to_sun = sun.map_or(Vec3::Y, |sun| -sun.direction.normalize_or(Vec3::NEG_Y));
        let light = sun.map_or(LinearRgba::BLACK, |sun| sun.color.scaled(sun.illuminance));
        let color = air.ground(&daylight.environment);
        let below = air.below(daylight);
        let [light_steps, view_steps, directions] = STEPS;
        let seen = sun.is_some() && air.sun_size > 0.0;
        Self {
            rows: [
                per_km(air.rayleigh, 1.0e3 / air.rayleigh_height),
                [
                    air.mie * 1.0e3,
                    (air.mie + air.mie_absorption) * 1.0e3,
                    1.0e3 / air.mie_height,
                    air.mie_anisotropy,
                ],
                per_km(air.ozone, scalar::acos(cosine as f32)),
                [
                    air.planet_radius * km,
                    air.thickness * km,
                    height * km,
                    air.sun_size * 0.5,
                ],
                [to_sun.x, to_sun.y, to_sun.z, if seen { 1.0 } else { 0.0 }],
                [light.r, light.g, light.b, 0.0],
                [color.r, color.g, color.b, light_steps],
                [below.r, below.g, below.b, view_steps],
                [air.night.r, air.night.g, air.night.b, directions],
            ],
        }
    }

    /// The same air with another light alone in it, for a table that is added to this one: without what is there
    /// at night, and what is below the horizon.
    pub(crate) fn lit_by(&self, light: &DirectionalLight) -> Self {
        let [rayleigh, mie, ozone, planet, _, _, color, below, night] = self.rows;
        let [x, y, z] = (-light.direction.normalize_or(Vec3::NEG_Y)).to_array();
        let LinearRgba { r, g, b, .. } = light.color.scaled(light.illuminance);
        let nothing = |[_, _, _, last]: [f32; 4]| [0.0, 0.0, 0.0, last];
        Self {
            rows: [
                rayleigh,
                mie,
                ozone,
                planet,
                [x, y, z, 0.0],
                [r, g, b, 0.0],
                color,
                nothing(below),
                nothing(night),
            ],
        }
    }

    /// Whether a table of the sky for `other` shows what one for this does: by night, where a light is off by no more
    /// than a quarter of the disc of the Moon and everything by a hundredth of it. Only while the light is within
    /// `heights`, as the sine of its angle over the horizon: near it the sky changes too fast.
    pub(crate) fn shows(&self, other: &Self, heights: &Range<f32>) -> bool {
        let [r, m, o, p, to, light, color, below, night] = self.rows;
        let [r2, m2, o2, p2, to2, light2, color2, below2, night2] = other.rows;
        let near = |a: [f32; 4], b: [f32; 4]| {
            let most = a.iter().chain(&b).fold(0.0f32, |most, v| most.max(v.abs()));
            a.iter().zip(&b).all(|(a, b)| (a - b).abs() <= 0.01 * most)
        };
        let [x, y, z, seen] = to;
        let [x2, y2, z2, seen2] = to2;
        let off = Vec3::new(x - x2, y - y2, z - z2).length();
        (r, m, o, p, color, night, seen) == (r2, m2, o2, p2, color2, night2, seen2)
            && off < 0.002
            && heights.contains(&y)
            && heights.contains(&y2)
            && near(light, light2)
            && near(below, below2)
    }

    /// Whether the first two tables are the same: those that know nothing of the sun and the camera.
    fn same_air(&self, other: &Self) -> bool {
        let [r, m, [ox, oy, oz, _], [p, t, _, s], _, _, g, _, _] = self.rows;
        let [r2, m2, [ox2, oy2, oz2, _], [p2, t2, _, s2], _, _, g2, _, _] = other.rows;
        (r, m, [ox, oy, oz], [p, t, s], g) == (r2, m2, [ox2, oy2, oz2], [p2, t2, s2], g2)
    }

    pub(crate) fn bytes(&self) -> [u8; AIR_BYTES] {
        let mut bytes = [0; AIR_BYTES];
        let mut w = ByteWriter::new(&mut bytes);
        for row in &self.rows {
            w.f32s(row);
        }
        bytes
    }
}

/// The table of the sky, for the light of the surroundings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SkyTable {
    pub view: TextureView,
    /// Goes up whenever it is made.
    pub revision: u64,
    pub to_sun: Vec3,
    /// The angle from the zenith to the horizon.
    pub horizon: f32,
    /// It is an image of the whole sky, as that of [`Surroundings::Image`](crate::Surroundings::Image).
    pub whole: bool,
}

/// What another light needs to make a table of its own in the same air.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AirKit {
    pub params: Buffer,
    pub sky: TextureView,
    pub through: TextureView,
    pub around: TextureView,
    pub sampler: Sampler,
    pub layout: BindGroupLayout,
    pub make_sky: ComputePipeline,
}

/// What the pipelines are made of.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    keys: [PipelineKey; 3],
    compute: BindGroupLayout,
    /// Group 2 of the sky behind the scene, and its pipeline layout.
    fragment: BindGroupLayout,
    behind_layout: PipelineLayout,
}

/// What stays while the device does.
#[derive(Debug)]
struct Kit {
    /// Those of this frame.
    pipelines: [ComputePipeline; 3],
    /// Hot reloads that what they made has.
    revision: u64,
    params: Buffer,
    groups: [BindGroup; 3],
    sky: TextureView,
    through: TextureView,
    around: TextureView,
    sampler: Sampler,
    compute: BindGroupLayout,
    /// Group 2 of the sky behind the scene.
    behind: BindGroup,
}

/// The tables of the scene's atmosphere.
#[derive(Debug, Default)]
pub(crate) struct SkyTables {
    fixed: Option<Fixed>,
    kit: Option<(Kit, Owned)>,
    made_of: Option<AirParams>,
    /// What was asked for in the last frame.
    asked: Option<AirParams>,
    made: u64,
    /// The frames that were submitted before the one that makes them.
    pending: Option<u64>,
    background: [[Option<PipelineKey>; 2]; 2],
    old: Vec<Owned>,
    refused: Option<(RenderError, u32)>,
}

impl SkyTables {
    /// What the device refused is asked for again at once.
    pub(crate) fn ask_again(&mut self) {
        self.refused = None;
    }

    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            made: self.made,
            ..Self::default()
        };
    }

    /// At the start: registers the pipelines.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        layouts: &SceneLayouts,
        module: ShaderModule,
    ) -> Result<(), RenderError> {
        self.reset();
        self.fixed = optional(Fixed::new(cx, layouts))?;
        if let Some(fixed) = &self.fixed {
            let of = (AIR_ROOT, fixed.behind_layout, module);
            register_backgrounds(cx, of, &mut self.background)?;
        }
        Ok(())
    }

    /// Makes the tables of `params` if they changed. Without them, or if the device refuses, the scene has the
    /// two colors of its sky.
    pub(crate) fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        params: Option<AirParams>,
        night: bool,
        out: &mut Gathering,
    ) -> Result<Option<SkyTable>, RenderError> {
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        if let Some(before) = self.pending.take()
            && cx.submitted_frames() == before
        {
            // The frame that was to make them never came to the device.
            self.made_of = None;
        }
        let Some(params) = params else {
            return Ok(None);
        };
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("atmosphere", 1, error);
                return Ok(None);
            }
            self.refused = None;
        }
        match self.make(cx, layouts, (params, night), out) {
            Ok(table) => Ok(Some(table)),
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                self.old.extend(self.kit.take().map(|(_, owned)| owned));
                self.made_of = None;
                cx.skipped("atmosphere", 1, error.clone());
                self.refused = Some((error, ASK_AGAIN));
                Ok(None)
            }
        }
    }

    fn make(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        (mut params, night): (AirParams, bool),
        out: &mut Gathering,
    ) -> Result<SkyTable, RenderError> {
        let revision = cx.shader_revision();
        let fixed = match self.fixed {
            Some(fixed) => fixed,
            None => *self.fixed.insert(Fixed::new(cx, layouts)?),
        };
        let pipelines = cx.require_compute_pipelines(fixed.keys)?;
        if self.kit.is_none() {
            let mut owned = Owned::default();
            match Kit::new(cx, &fixed, pipelines, &mut owned) {
                Ok(kit) => self.kit = Some((kit, owned)),
                Err(error) => {
                    let _ = owned.destroy(cx.device());
                    return Err(error);
                }
            }
            self.made_of = None;
        }
        let Some((kit, _)) = &mut self.kit else {
            return Err(RenderError::invalid("atmosphere", "no tables"));
        };
        kit.pipelines = pipelines;
        if kit.revision != revision {
            kit.revision = revision;
            self.made_of = None;
        }
        // In a night that passes the table of some frames ago does; what stands still gets its own.
        let moves = self.asked.replace(params) != Some(params);
        if let Some(made) = self
            .made_of
            .filter(|made| night && moves && made.shows(&params, &GONE))
        {
            params = made;
        }
        if self.made_of != Some(params) {
            let bytes = params.bytes();
            cx.device().write_buffer(kit.params, 0, &bytes)?;
            cx.capture(&bytes);
            // The table of the sky alone while the air is the same.
            let same = self.made_of.is_some_and(|made| made.same_air(&params));
            let first = if same { 2 } else { 0 };
            if !same {
                // Each is made of the one before, and nothing is right without them. As much at any quality.
                cx.add_work(WORK);
            }
            for ((pipeline, group), (width, height)) in kit
                .pipelines
                .into_iter()
                .zip(kit.groups)
                .zip(SIZES)
                .skip(first)
            {
                let size = [width.div_ceil(8), height.div_ceil(8), 1];
                out.steps.push((pipeline, group, size));
            }
            self.made = self.made.wrapping_add(1);
            self.pending = Some(cx.submitted_frames());
            self.made_of = Some(params);
        }
        out.behind = Some(kit.behind);
        out.air = true;
        let [_, _, [_, _, _, horizon], _, [x, y, z, _], ..] = params.rows;
        Ok(SkyTable {
            view: kit.sky,
            revision: self.made,
            to_sun: Vec3::new(x, y, z),
            horizon,
            whole: false,
        })
    }

    /// For another light, in a frame that has the tables.
    pub(crate) fn kit(&self) -> Option<AirKit> {
        let (kit, _) = self.kit.as_ref()?;
        let [_, _, make_sky] = kit.pipelines;
        Some(AirKit {
            params: kit.params,
            sky: kit.sky,
            through: kit.through,
            around: kit.around,
            sampler: kit.sampler,
            layout: kit.compute,
            make_sky,
        })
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
        let of = (AIR_ROOT, fixed.behind_layout, module);
        prepare_background(cx, of, &mut self.background, samples, ids)
    }

    /// Gets the pipelines of the sky behind the scene, where a view shows it.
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
        let of = (AIR_ROOT, fixed.behind_layout, module);
        backgrounds(cx, of, &mut self.background, shown, out)
    }
}

/// Bindings with the same stages.
fn layout(
    device: &mut Device,
    visibility: ShaderStages,
    storage: bool,
) -> Result<BindGroupLayout, RenderError> {
    let texture = BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension: TextureViewDimension::D2,
        multisampled: false,
    };
    let of = |binding, ty| BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
    };
    let entries = [
        of(
            0,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(AIR_BYTES as u64),
            },
        ),
        of(1, texture),
        of(2, texture),
        of(3, BindingType::Sampler(SamplerBindingType::Filtering)),
        of(
            4,
            BindingType::StorageTexture {
                access: StorageTextureAccess::WriteOnly,
                format: FORMAT,
                view_dimension: TextureViewDimension::D2,
            },
        ),
    ];
    let count = if storage { 5 } else { 4 };
    Ok(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("3d sky tables"),
        entries: entries.get(..count).unwrap_or_default(),
    })?)
}

impl Fixed {
    fn new(cx: &mut impl Registry, layouts: &SceneLayouts) -> Result<Self, RenderError> {
        let device = cx.device();
        let compute = layout(device, ShaderStages::COMPUTE, true)?;
        let fragment = layout(device, ShaderStages::FRAGMENT, false)?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky tables"),
            bind_group_layouts: &[compute],
        })?;
        let behind_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d sky of an atmosphere"),
            bind_group_layouts: &[layouts.view, layouts.scene, fragment],
        })?;
        let mut key = |entry| cx.register_compute_pipeline(ROOT, &[], pipeline_layout, Some(entry));
        let [a, b, c] = ENTRIES;
        Ok(Self {
            keys: [key(a)?, key(b)?, key(c)?],
            compute,
            fragment,
            behind_layout,
        })
    }
}

impl Kit {
    fn new(
        cx: &mut PrepareContext<'_>,
        fixed: &Fixed,
        pipelines: [ComputePipeline; 3],
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        let (compute, fragment) = (fixed.compute, fixed.fragment);
        let device = cx.device();
        let desc = SamplerDescriptor {
            label: Some("3d sky tables"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        };
        let sampler: Sampler = owned.sampler(device, &desc)?;
        let nothing = owned.texel(device, [0; 4])?;
        let params = owned.buffer(
            device,
            "3d atmosphere",
            AIR_BYTES as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
        let mut table = |device: &mut Device, label, size| {
            let texture = owned.texture(device, label, (size, 1, 1), FORMAT, usage)?;
            owned.view(device, texture, TextureViewDimension::D2, None)
        };
        let [a, b, c] = SIZES;
        let through = table(device, "3d light through the air", a)?;
        let around = table(device, "3d light of the air", b)?;
        let sky = table(device, "3d sky", c)?;
        let whole = BindingResource::Buffer(BufferBinding {
            buffer: params,
            offset: 0,
            size: None,
        });
        let mut group =
            |device: &mut Device, layout, first, second, target: Option<TextureView>| {
                let entries = [
                    (0, whole),
                    (1, BindingResource::TextureView(first)),
                    (2, BindingResource::TextureView(second)),
                    (3, BindingResource::Sampler(sampler)),
                    (4, BindingResource::TextureView(target.unwrap_or(nothing))),
                ];
                let count = if target.is_some() { 5 } else { 4 };
                owned.group(device, layout, entries.get(..count).unwrap_or_default())
            };
        let groups = [
            group(device, compute, nothing, nothing, Some(through))?,
            group(device, compute, through, nothing, Some(around))?,
            group(device, compute, through, around, Some(sky))?,
        ];
        let behind = group(device, fragment, sky, through, None)?;
        Ok(Self {
            pipelines,
            revision: cx.shader_revision(),
            params,
            groups,
            sky,
            through,
            around,
            sampler,
            compute,
            behind,
        })
    }
}
