//! The night sky on the device (DECISIONS.md #194, #195): the light of the Moon in the air as a second table beside
//! that of the Sun, both as one image for the surroundings, the group and the pipelines of the sky behind the
//! scene, and the stars. Nothing of it is there before a scene has a [`NightSky`].

use std::num::NonZeroU64;
use std::sync::Arc;

use pragma_renderer_core::pragma_math::{DQuat, DVec3, Vec3};
use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroup, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer,
    BufferBinding, BufferBindingType, BufferUsages, ColorTargetState, CompareFunction, Device,
    FilterMode, FragmentState, MultisampleState, PipelineLayout, PipelineLayoutDescriptor,
    PrimitiveState, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModule, ShaderStages, StorageTextureAccess, TextureFormat,
    TextureSampleType, TextureUsages, TextureView, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    ByteWriter, InitContext, LinearRgba, PipelineKey, PrepareContext, RenderError,
    SCENE_COLOR_FORMAT,
};

use crate::data::SceneLayouts;
use crate::night::{Moonlight, NightSky};
use crate::pipelines::depth_state;
use crate::registry::{Registry, optional};
use crate::sky_tables::{AIR_BYTES, AirKit, AirParams, SKY_SIZE, SkyTable};
use crate::stars::StarCatalogue;
use crate::surroundings::{
    ASK_AGAIN, Gathering, Owned, Shown, backgrounds, prepare_background, register_backgrounds,
};

/// Of the sky behind the scene.
const NIGHT_ROOT: &str = "pragma::sky_night";
/// Where the Moon stands high enough that its sky changes slowly.
const HIGH: std::ops::Range<f32> = 0.05..2.0;
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// `NightParams` of `night.slang`.
const NIGHT_BYTES: usize = 128;
/// The image of the whole sky.
const WHOLE: (u32, u32) = (512, 256);
/// A star that adds less than this part of the light of the sky to its pixel is not drawn.
const FAINT: f32 = 1.0 / 200.0;

/// `NightParams` of `night.slang`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NightParams {
    rows: [[f32; 4]; 8],
}

impl NightParams {
    /// `sky` is how bright the darkest part of the sky is without all this, in nits, and `lights` whether the
    /// light of the Moon is in the air.
    pub(crate) fn new(
        night: &NightSky,
        air: bool,
        (moon, lights): (Option<&Moonlight>, bool),
        to_sun: Vec3,
        sky: f32,
    ) -> Self {
        let turn = night.turn.as_dquat().normalize_or(DQuat::IDENTITY);
        // Where the axes of the stars are: the columns of the way out, and so the rows of the way back.
        let row = |axis: DVec3, last: f32| {
            let v = (turn * axis).as_vec3();
            [v.x, v.y, v.z, last]
        };
        let rgb = |c: LinearRgba, last: f32| [c.r, c.g, c.b, last];
        let stars = night.stars.unwrap_or_default();
        let yes = |yes: bool| if yes { 1.0 } else { 0.0 };
        let nits = night.milky_way.map_or(0.0, |map| map.nits);
        let nits = if sky > nits * 1_000.0 { 0.0 } else { nits };
        let size = night.moon.map_or(-1.0, |moon| moon.size * 0.5);
        let to_moon = night.moon.map_or(Vec3::Y, |moon| moon.direction);
        let m = to_moon.normalize_or(Vec3::Y);
        let black = LinearRgba::BLACK;
        Self {
            rows: [
                row(DVec3::X, yes(air)),
                row(DVec3::Y, 0.0),
                row(DVec3::Z, 0.0),
                [m.x, m.y, m.z, if size > 0.0 { size } else { -1.0 }],
                rgb(moon.map_or(black, |moon| moon.disc), yes(lights)),
                rgb(moon.map_or(black, |moon| moon.dark), nits),
                [to_sun.x, to_sun.y, to_sun.z, stars.twinkle],
                [stars.brightness, 0.0, 0.0, 0.0],
            ],
        }
    }

    fn bytes(&self) -> [u8; NIGHT_BYTES] {
        let mut bytes = [0; NIGHT_BYTES];
        let mut w = ByteWriter::new(&mut bytes);
        for row in &self.rows {
            w.f32s(row);
        }
        bytes
    }
}

/// How many stars a view shows whose pixels have `solid` steradians.
pub(crate) fn stars_seen(stars: &StarCatalogue, night: &NightSky, solid: f32, sky: f32) -> u32 {
    let Some(how) = night.stars.filter(|how| how.brightness > 0.0) else {
        return 0;
    };
    let least = sky * solid * FAINT / how.brightness;
    u32::try_from(stars.brighter_than(least)).unwrap_or(0)
}

/// What the pipelines are made of.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    layout: BindGroupLayout,
    background: PipelineLayout,
}

/// What stays while the device does.
#[derive(Debug)]
struct Kit {
    params: Buffer,
    /// Zeros, for a sky without air.
    no_air: Buffer,
    /// A black texel.
    nothing: TextureView,
    smooth: Sampler,
    around: Sampler,
}

/// The light of the Moon in the air.
#[derive(Debug)]
struct MoonAir {
    owned: Owned,
    /// The texture that it is made with: another one comes with other tables.
    of: TextureView,
    params: Buffer,
    table: TextureView,
    group: BindGroup,
    /// And with which hot reload.
    made_of: Option<(AirParams, u64)>,
    /// What was asked for in the last frame.
    asked: Option<AirParams>,
    whole: Option<Whole>,
}

/// The sky of both lights as one image.
#[derive(Debug)]
struct Whole {
    owned: Owned,
    view: TextureView,
    group: BindGroup,
    /// The table of the Sun that belongs in it.
    made_of: Option<u64>,
    /// Whether it was drawn since then: only when somebody reads it.
    drawn: bool,
}

/// The pipeline that makes it.
#[derive(Debug, Clone, Copy)]
struct Maker {
    layout: BindGroupLayout,
    key: PipelineKey,
    /// Hot reloads that what it made has.
    revision: Option<u64>,
}

#[derive(Debug)]
struct OnDevice {
    owned: Owned,
    buffer: Buffer,
    of: Arc<StarCatalogue>,
}

/// What a group was made with.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GroupOf {
    air: Option<(Buffer, TextureView, TextureView)>,
    moon: Option<TextureView>,
    map: Option<TextureView>,
    stars: Buffer,
}

/// The night sky of a scene.
#[derive(Debug, Default)]
pub(crate) struct NightDrawer {
    fixed: Option<Fixed>,
    kit: Option<(Kit, Owned)>,
    maker: Option<Maker>,
    moon: Option<MoonAir>,
    stars: Option<OnDevice>,
    /// The pattern of who has no catalogue.
    pattern: Option<Arc<StarCatalogue>>,
    group: Option<(GroupOf, BindGroup, Owned)>,
    made_of: Option<NightParams>,
    /// Goes up whenever the image of the whole sky is made.
    made: u64,
    pending: Option<u64>,
    background: [[Option<PipelineKey>; 2]; 2],
    points: Option<PipelineKey>,
    old: Vec<Owned>,
    refused: Option<(RenderError, u32)>,
}

/// The stars of a frame, for [`BuildStage::Transparent`](pragma_renderer_core::BuildStage::Transparent).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Points {
    pub pipeline: RenderPipeline,
    pub group: BindGroup,
}

impl NightDrawer {
    /// At the start: registers the pipelines.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        layouts: &SceneLayouts,
        module: ShaderModule,
    ) -> Result<(), RenderError> {
        self.reset();
        self.maker = optional(Maker::new(cx))?;
        self.fixed = optional(Fixed::new(cx, layouts))?;
        if let Some(fixed) = &self.fixed {
            let of = (NIGHT_ROOT, fixed.background, module);
            register_backgrounds(cx, of, &mut self.background)?;
            self.points = optional(stars(cx, fixed.background, module))?;
        }
        Ok(())
    }

    /// What the device refused is asked for again at once.
    pub(crate) fn ask_again(&mut self) {
        self.refused = None;
    }

    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            made: self.made,
            pattern: self.pattern.take(),
            ..Self::default()
        };
    }

    /// The stars of the scene, which are generated once if a program gave none.
    pub(crate) fn catalogue(&mut self, given: Option<&Arc<StarCatalogue>>) -> Arc<StarCatalogue> {
        if let Some(given) = given {
            return Arc::clone(given);
        }
        let make = || Arc::new(StarCatalogue::generated(0));
        Arc::clone(self.pattern.get_or_insert_with(make))
    }

    /// At the start of each frame: whether there can be a night in it.
    pub(crate) fn begin(&mut self, cx: &mut PrepareContext<'_>, wanted: bool) -> bool {
        self.old.retain_mut(|old| !old.destroy(cx.device()));
        if let Some(before) = self.pending.take()
            && cx.submitted_frames() == before
        {
            // The frame that was to make them never came to the device.
            self.forget();
        }
        if !wanted {
            // The textures of the Moon go; what is small stays for the next night.
            self.retire();
            return false;
        }
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("night sky", 1, error);
                return false;
            }
            self.refused = None;
        }
        true
    }

    fn forget(&mut self) {
        if let Some(moon) = &mut self.moon {
            moon.made_of = None;
            if let Some(whole) = &mut moon.whole {
                whole.made_of = None;
            }
        }
    }

    fn retire(&mut self) {
        self.old
            .extend(self.group.take().map(|(_, _, owned)| owned));
        if let Some(moon) = self.moon.take() {
            self.old.extend(moon.whole.map(|whole| whole.owned));
            self.old.push(moon.owned);
        }
    }

    /// Keeps a reason for the next frames, unless the device is lost.
    pub(crate) fn refuse(
        &mut self,
        cx: &mut PrepareContext<'_>,
        error: RenderError,
    ) -> Result<(), RenderError> {
        if error.is_device_lost() {
            return Err(error);
        }
        self.retire();
        cx.skipped("night sky", 1, error.clone());
        self.refused = Some((error, ASK_AGAIN));
        Ok(())
    }

    /// Makes the table of the light of the Moon, and for the surroundings an image of the whole sky. Gives the table for
    /// these: that image, or the one of the Sun.
    pub(crate) fn light_air(
        &mut self,
        cx: &mut PrepareContext<'_>,
        air: AirKit,
        params: AirParams,
        (sun, wants_whole): (SkyTable, bool),
        out: &mut Gathering,
    ) -> Result<SkyTable, RenderError> {
        if self
            .moon
            .as_ref()
            .is_some_and(|moon| moon.of != air.through)
        {
            self.retire();
        }
        if self.moon.is_none() {
            let mut owned = Owned::default();
            match MoonAir::new(cx, &air, &mut owned) {
                Ok(moon) => self.moon = Some(MoonAir { owned, ..moon }),
                Err(error) => {
                    let _ = owned.destroy(cx.device());
                    return Err(error);
                }
            }
        }
        let Some(moon) = &mut self.moon else {
            return Ok(sun);
        };
        let mut changed = false;
        let revision = cx.shader_revision();
        // While it moves the table of some frames ago does; what stands still gets its own.
        let moves = moon.asked.replace(params) != Some(params);
        let does = moon
            .made_of
            .is_some_and(|(made, with)| with == revision && moves && made.shows(&params, &HIGH));
        if !does && moon.made_of != Some((params, revision)) {
            let bytes = params.bytes();
            cx.device().write_buffer(moon.params, 0, &bytes)?;
            cx.capture(&bytes);
            let (width, height) = SKY_SIZE;
            let size = [width.div_ceil(8), height.div_ceil(8), 1];
            out.steps.push((air.make_sky, moon.group, size));
            moon.made_of = Some((params, revision));
            changed = true;
        }
        let mut table = sun;
        if wants_whole {
            let maker = match &mut self.maker {
                Some(maker) => maker,
                none => none.insert(Maker::new(cx)?),
            };
            let made_with = maker.revision.replace(revision);
            changed |= made_with.is_some_and(|made_with| made_with != revision);
            let maker = *maker;
            let [pipeline] = cx.require_compute_pipelines([maker.key])?;
            if moon.whole.is_none() {
                let mut owned = Owned::default();
                match Whole::new(cx, &air, (moon, maker.layout), &mut owned) {
                    Ok(whole) => moon.whole = Some(Whole { owned, ..whole }),
                    Err(error) => {
                        let _ = owned.destroy(cx.device());
                        return Err(error);
                    }
                }
            }
            if let Some(whole) = &mut moon.whole {
                if changed || whole.made_of != Some(sun.revision) {
                    whole.made_of = Some(sun.revision);
                    whole.drawn = false;
                    self.made = self.made.wrapping_add(1);
                    changed = true;
                }
                if !whole.drawn {
                    let (width, height) = WHOLE;
                    let size = [width.div_ceil(8), height.div_ceil(8), 1];
                    out.whole = Some(out.steps.len());
                    out.steps.push((pipeline, whole.group, size));
                }
                table = SkyTable {
                    view: whole.view,
                    revision: self.made,
                    whole: true,
                    ..sun
                };
            }
        }
        if changed {
            self.pending = Some(cx.submitted_frames());
        }
        Ok(table)
    }

    /// After the surroundings: the image of the whole sky is drawn only in frames in which they are made of it. While
    /// the sky moves that is one of many, as they change little by little (#179).
    pub(crate) fn end(&mut self, cx: &PrepareContext<'_>, out: &mut Gathering) {
        let Some(step) = out.whole.take() else {
            return;
        };
        if out.reads {
            let whole = self.moon.as_mut().and_then(|moon| moon.whole.as_mut());
            if let Some(whole) = whole {
                whole.drawn = true;
            }
            self.pending = Some(cx.submitted_frames());
        } else if step < out.steps.len() {
            out.steps.remove(step);
        }
    }

    /// The group of the sky behind the scene and of the stars.
    pub(crate) fn behind(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        (night, params): (&NightSky, NightParams),
        air: Option<AirKit>,
        stars: Arc<StarCatalogue>,
    ) -> Result<BindGroup, RenderError> {
        let fixed = match self.fixed {
            Some(fixed) => fixed,
            None => *self.fixed.insert(Fixed::new(cx, layouts)?),
        };
        if self.kit.is_none() {
            let mut owned = Owned::default();
            match Kit::new(cx, &mut owned) {
                Ok(kit) => self.kit = Some((kit, owned)),
                Err(error) => {
                    let _ = owned.destroy(cx.device());
                    return Err(error);
                }
            }
            self.made_of = None;
        }
        let Some((kit, _)) = &self.kit else {
            return Err(RenderError::invalid("night sky", "no layouts"));
        };
        if self
            .stars
            .as_ref()
            .is_none_or(|on| !Arc::ptr_eq(&on.of, &stars))
        {
            let bytes = stars.packed()?;
            let mut owned = Owned::default();
            let usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
            let size = (bytes.len() as u64).max(16);
            let made = owned.buffer(cx.device(), "3d stars", size, usage);
            let made = made.and_then(|buffer| {
                if !bytes.is_empty() {
                    cx.device().write_buffer(buffer, 0, &bytes)?;
                }
                Ok(buffer)
            });
            match made {
                Ok(buffer) => {
                    let on = OnDevice {
                        owned,
                        buffer,
                        of: stars,
                    };
                    cx.capture(&bytes);
                    self.old.extend(self.stars.replace(on).map(|on| on.owned));
                }
                Err(error) => {
                    let _ = owned.destroy(cx.device());
                    return Err(error);
                }
            }
        }
        let Some(on) = &self.stars else {
            return Err(RenderError::invalid("night sky", "no stars"));
        };
        let map = night
            .milky_way
            .and_then(|map| cx.assets().texture(map.texture));
        let of = GroupOf {
            air: air.map(|air| (air.params, air.sky, air.through)),
            moon: self
                .moon
                .as_ref()
                .filter(|_| air.is_some())
                .map(|m| m.table),
            map: map.map(|map| map.view),
            stars: on.buffer,
        };
        if self.made_of != Some(params) {
            let bytes = params.bytes();
            cx.device().write_buffer(kit.params, 0, &bytes)?;
            cx.capture(&bytes);
            self.made_of = Some(params);
        }
        if let Some((made, group, _)) = &self.group
            && *made == of
        {
            return Ok(*group);
        }
        let whole = all_of;
        let (air, sky, through) = of.air.unwrap_or((kit.no_air, kit.nothing, kit.nothing));
        let view = BindingResource::TextureView;
        let entries = [
            (0, whole(kit.params)),
            (1, whole(air)),
            (2, view(sky)),
            (3, view(of.moon.unwrap_or(kit.nothing))),
            (4, view(through)),
            (5, BindingResource::Sampler(kit.smooth)),
            (6, view(of.map.unwrap_or(kit.nothing))),
            (7, BindingResource::Sampler(kit.around)),
            (8, whole(on.buffer)),
        ];
        let mut owned = Owned::default();
        let group = owned.group(cx.device(), fixed.layout, &entries)?;
        let before = self.group.replace((of, group, owned));
        self.old.extend(before.map(|(_, _, owned)| owned));
        Ok(group)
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
        let of = (NIGHT_ROOT, fixed.background, module);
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
        let of = (NIGHT_ROOT, fixed.background, module);
        backgrounds(cx, of, &mut self.background, shown, out)
    }

    /// Gets the pipeline of the stars.
    pub(crate) fn points(
        &mut self,
        cx: &mut PrepareContext<'_>,
        module: ShaderModule,
        group: BindGroup,
    ) -> Result<Option<Points>, RenderError> {
        let Some(fixed) = &self.fixed else {
            return Ok(None);
        };
        let key = match self.points {
            Some(key) => key,
            None => *self.points.insert(stars(cx, fixed.background, module)?),
        };
        cx.compile_now([key])?;
        let pipeline = cx.pipeline(key, None);
        Ok(pipeline.map(|pipeline| Points { pipeline, group }))
    }
}

/// Points of light that are added to what is behind them.
fn stars(
    cx: &mut impl Registry,
    layout: PipelineLayout,
    module: ShaderModule,
) -> Result<PipelineKey, RenderError> {
    let add = |src_factor, dst_factor| BlendComponent {
        src_factor,
        dst_factor,
        operation: BlendOperation::Add,
    };
    cx.register_pipeline(
        "pragma::stars",
        &[],
        &RenderPipelineDescriptor {
            label: Some("3d stars"),
            layout,
            vertex: VertexState {
                module,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(depth_state(false, CompareFunction::GreaterEqual)),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs"),
                targets: &[Some(ColorTargetState {
                    blend: Some(BlendState {
                        color: add(BlendFactor::One, BlendFactor::One),
                        alpha: add(BlendFactor::Zero, BlendFactor::One),
                    }),
                    ..ColorTargetState::from(SCENE_COLOR_FORMAT)
                })],
            }),
        },
    )
}

const fn of(binding: u32, visibility: ShaderStages, ty: BindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
    }
}

const fn uniform(size: usize) -> BindingType {
    BindingType::Buffer {
        ty: BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: NonZeroU64::new(size as u64),
    }
}

const TEXTURE: BindingType = BindingType::Texture {
    sample_type: TextureSampleType::Float { filterable: true },
    view_dimension: TextureViewDimension::D2,
    multisampled: false,
};
const SAMPLER: BindingType = BindingType::Sampler(SamplerBindingType::Filtering);

impl Fixed {
    fn new(cx: &mut impl Registry, layouts: &SceneLayouts) -> Result<Self, RenderError> {
        let device = cx.device();
        let both = ShaderStages::VERTEX | ShaderStages::FRAGMENT;
        let fragment = ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d night sky"),
            entries: &[
                of(0, both, uniform(NIGHT_BYTES)),
                of(1, both, uniform(AIR_BYTES)),
                of(2, fragment, TEXTURE),
                of(3, fragment, TEXTURE),
                of(4, both, TEXTURE),
                of(5, both, SAMPLER),
                of(6, fragment, TEXTURE),
                of(7, fragment, SAMPLER),
                of(
                    8,
                    ShaderStages::VERTEX,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(16),
                    },
                ),
            ],
        })?;
        let background = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d night sky"),
            bind_group_layouts: &[layouts.view, layouts.scene, layout],
        })?;
        Ok(Self { layout, background })
    }
}

impl Kit {
    fn new(cx: &mut PrepareContext<'_>, owned: &mut Owned) -> Result<Self, RenderError> {
        let nothing = cx.assets().nothing().view;
        let device = cx.device();
        let mut sampler = |around| {
            let desc = SamplerDescriptor {
                label: Some("3d night sky"),
                address_mode_u: around,
                address_mode_v: AddressMode::ClampToEdge,
                address_mode_w: AddressMode::ClampToEdge,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..SamplerDescriptor::default()
            };
            owned.sampler(device, &desc)
        };
        let (smooth, around) = (
            sampler(AddressMode::ClampToEdge)?,
            sampler(AddressMode::Repeat)?,
        );
        let usage = BufferUsages::UNIFORM | BufferUsages::COPY_DST;
        let params = owned.buffer(device, "3d night sky", NIGHT_BYTES as u64, usage)?;
        let no_air = owned.buffer(device, "3d no atmosphere", AIR_BYTES as u64, usage)?;
        device.write_buffer(no_air, 0, &[0; AIR_BYTES])?;
        Ok(Self {
            params,
            no_air,
            nothing,
            smooth,
            around,
        })
    }
}

/// A texture for a compute pass to write.
fn target(
    device: &mut Device,
    owned: &mut Owned,
    label: &'static str,
    size: (u32, u32),
) -> Result<TextureView, RenderError> {
    let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::STORAGE_BINDING;
    let texture = owned.texture(device, label, (size, 1, 1), FORMAT, usage)?;
    owned.view(device, texture, TextureViewDimension::D2, None)
}

const fn all_of(buffer: Buffer) -> BindingResource {
    BindingResource::Buffer(BufferBinding {
        buffer,
        offset: 0,
        size: None,
    })
}

impl MoonAir {
    /// Without what it owns, which is in `owned`.
    fn new(
        cx: &mut PrepareContext<'_>,
        air: &AirKit,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        let device = cx.device();
        let params = owned.buffer(
            device,
            "3d moonlight",
            AIR_BYTES as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        let table = target(device, owned, "3d sky by moonlight", SKY_SIZE)?;
        let group = owned.group(
            device,
            air.layout,
            &[
                (0, all_of(params)),
                (1, BindingResource::TextureView(air.through)),
                (2, BindingResource::TextureView(air.around)),
                (3, BindingResource::Sampler(air.sampler)),
                (4, BindingResource::TextureView(table)),
            ],
        )?;
        Ok(Self {
            owned: Owned::default(),
            of: air.through,
            params,
            table,
            group,
            made_of: None,
            asked: None,
            whole: None,
        })
    }
}

impl Maker {
    fn new(cx: &mut impl Registry) -> Result<Self, RenderError> {
        let device = cx.device();
        let compute = ShaderStages::COMPUTE;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d whole sky"),
            entries: &[
                of(0, compute, uniform(AIR_BYTES)),
                of(1, compute, uniform(AIR_BYTES)),
                of(2, compute, TEXTURE),
                of(3, compute, TEXTURE),
                of(4, compute, SAMPLER),
                of(
                    5,
                    compute,
                    BindingType::StorageTexture {
                        access: StorageTextureAccess::WriteOnly,
                        format: FORMAT,
                        view_dimension: TextureViewDimension::D2,
                    },
                ),
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d whole sky"),
            bind_group_layouts: &[layout],
        })?;
        let entry = Some("make_whole");
        Ok(Self {
            layout,
            key: cx.register_compute_pipeline("pragma::night_maps", &[], pipeline_layout, entry)?,
            revision: None,
        })
    }
}

impl Whole {
    /// Without what it owns, which is in `owned`.
    fn new(
        cx: &mut PrepareContext<'_>,
        air: &AirKit,
        (moon, layout): (&MoonAir, BindGroupLayout),
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        let device = cx.device();
        let view = target(device, owned, "3d whole sky", WHOLE)?;
        let group = owned.group(
            device,
            layout,
            &[
                (0, all_of(air.params)),
                (1, all_of(moon.params)),
                (2, BindingResource::TextureView(air.sky)),
                (3, BindingResource::TextureView(moon.table)),
                (4, BindingResource::Sampler(air.sampler)),
                (5, BindingResource::TextureView(view)),
            ],
        )?;
        Ok(Self {
            owned: Owned::default(),
            view,
            group,
            made_of: None,
            drawn: false,
        })
    }
}
