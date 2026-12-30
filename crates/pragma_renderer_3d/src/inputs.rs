//! Lighting inputs (DECISIONS.md #98): textures of a view that the opaque pass takes light from.

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroupLayout, Buffer, BufferBinding, BufferUsages, CompareFunction, Device,
    FilterMode, Sampler, SamplerDescriptor, TextureFormat, TextureView,
};
use pragma_renderer_core::{
    Assets, GraphBindGroup, GraphBinding, GraphTexture, RasterPass, RenderError,
    RenderGraphBuilder, Slot,
};

use crate::data::{SCENE_SIZE, SCENE_STRIDE, SHADOW_TABLE_SIZE, ViewBuffer};
use crate::surroundings::Owned;

/// How many inputs there are.
const COUNT: usize = 4;
/// After the scene uniform and the inputs.
pub(crate) const SAMPLER_BINDING: u32 = 5;

/// Light that a feature computes for each pixel of a view before the opaque pass draws it
/// (DECISIONS.md #98): global illumination, reflections, occlusion, a shadow of its own kind.
///
/// The scene needs [`Scene3d::with_lighting_inputs`](crate::Scene3d::with_lighting_inputs). The
/// feature asks for the depth in `prepare` with
/// [`ask`](pragma_renderer_core::PrepareContext::ask)`::<SceneDepth>`, writes a texture in
/// [`BuildStage::Lighting`](pragma_renderer_core::BuildStage::Lighting) and gives it to
/// [`set`](Self::set). It stays for that view and frame. What nobody sets changes nothing.
///
/// A texture is read at the pixel, without filtering, in the size it has: make it as large as the
/// view, or it shows blocks.
///
/// ```
/// use pragma_renderer_3d::LightingInput;
/// use pragma_renderer_core::pragma_rhi::TextureFormat;
/// use pragma_renderer_core::{
///     ColorLoad, LinearRgba, RenderError, RenderGraphBuilder, SceneColor, TextureDesc, ViewDesc,
/// };
///
/// /// `RenderFeature::build_stage`, in `BuildStage::Lighting`: half of the ambient light is gone.
/// fn occlude(graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
///     let (width, height) = view.extent();
///     let factor = graph.create_texture(
///         "occlusion",
///         TextureDesc::new(width, height, TextureFormat::R8Unorm),
///     );
///     let mut pass = graph.raster_pass("occlusion");
///     let factor = pass.write_color(factor, ColorLoad::Clear(LinearRgba::rgb(0.5, 0.0, 0.0)));
///     pass.record(|_, _| Ok(()));
///     LightingInput::AmbientOcclusion.set(graph, factor)
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LightingInput {
    /// The mean radiance around the surface in scene units (nits times `view.pre_exposure`), weighted by the cosine to its normal: the
    /// irradiance over pi. Alpha is how much of the built-in ambient light it replaces, 0 to 1.
    IndirectDiffuse,
    /// The radiance from the mirror direction in scene units, blurred as the roughness asks. The material
    /// adds its own reflectance. Alpha is how much of the built-in sky's reflection it replaces.
    Reflections,
    /// Red is a factor on all ambient light, the two above as well.
    AmbientOcclusion,
    /// Red is a factor on the light of the directional light.
    SunShadow,
}

struct IndirectDiffuse;
impl Slot for IndirectDiffuse {
    const NAME: &'static str = "IndirectDiffuse";
}
struct Reflections;
impl Slot for Reflections {
    const NAME: &'static str = "Reflections";
}
struct AmbientOcclusion;
impl Slot for AmbientOcclusion {
    const NAME: &'static str = "AmbientOcclusion";
}
struct SunShadow;
impl Slot for SunShadow {
    const NAME: &'static str = "SunShadow";
}

impl LightingInput {
    /// In the order of the bindings after the scene uniform.
    const ALL: [Self; COUNT] = [
        Self::IndirectDiffuse,
        Self::Reflections,
        Self::AmbientOcclusion,
        Self::SunShadow,
    ];

    /// Whether its alpha says how much it replaces; otherwise it is a factor.
    const fn has_weight(self) -> bool {
        matches!(self, Self::IndirectDiffuse | Self::Reflections)
    }

    /// Gives `texture` to the opaque pass of the view being built, in place of what another feature
    /// set. Combine the two by reading [`get`](Self::get) first.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for a texture that no pass of this graph wrote, or that another pass
    /// wrote again since, and for a format without what is needed: the inputs with a weight take
    /// `Rgba8Unorm`, `Rgba16Float` and `Rgba32Float`, the factors also `R8Unorm`, `Rg8Unorm`,
    /// `R16Float`, `R32Float` and `Rg32Float`.
    pub fn set(
        self,
        graph: &mut RenderGraphBuilder,
        texture: GraphTexture,
    ) -> Result<(), RenderError> {
        use TextureFormat as F;
        if !graph.is_readable(texture) {
            return Err(RenderError::invalid(
                "lighting input",
                "not the last version that a pass wrote",
            ));
        }
        let format = graph.texture_desc(texture).map(|desc| desc.format);
        let fits = match format {
            Some(F::Rgba8Unorm | F::Rgba16Float | F::Rgba32Float) => true,
            Some(F::R8Unorm | F::Rg8Unorm | F::R16Float | F::R32Float | F::Rg32Float) => {
                !self.has_weight()
            }
            _ => false,
        };
        if !fits {
            return Err(RenderError::invalid(
                "lighting input",
                "a format without the channels it needs",
            ));
        }
        match self {
            Self::IndirectDiffuse => graph.set_slot::<IndirectDiffuse>(texture),
            Self::Reflections => graph.set_slot::<Reflections>(texture),
            Self::AmbientOcclusion => graph.set_slot::<AmbientOcclusion>(texture),
            Self::SunShadow => graph.set_slot::<SunShadow>(texture),
        }
        Ok(())
    }

    /// What is set for the view being built, if it may still be read.
    #[must_use]
    pub fn get(self, graph: &RenderGraphBuilder) -> Option<GraphTexture> {
        match self {
            Self::IndirectDiffuse => graph.written_slot::<IndirectDiffuse>(),
            Self::Reflections => graph.written_slot::<Reflections>(),
            Self::AmbientOcclusion => graph.written_slot::<AmbientOcclusion>(),
            Self::SunShadow => graph.written_slot::<SunShadow>(),
        }
    }
}

/// The inputs of a view, at least one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewInputs([Option<GraphTexture>; COUNT]);

impl ViewInputs {
    pub(crate) fn find(graph: &RenderGraphBuilder) -> Option<Self> {
        let found = LightingInput::ALL.map(|input| input.get(graph));
        found.iter().any(Option::is_some).then_some(Self(found))
    }

    /// In the places where `pragma::soft_sun` reads them: what a view shows, and what is set for the sun.
    pub(crate) const fn of_surface(
        depth: GraphTexture,
        normals: GraphTexture,
        sun: Option<GraphTexture>,
    ) -> Self {
        Self([Some(depth), Some(normals), None, sun])
    }
}

/// The shadow of the sun as `pragma::soft_sun` drew it, and where the view's table without cascades is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SoftShadow {
    pub light: GraphTexture,
    pub table: u64,
}

impl SoftShadow {
    /// What surfaces that shadows fall on get: this in place of the cascades. Without one, `scene` and `inputs`.
    pub(crate) fn receive(
        soft: Option<Self>,
        scene: ViewBuffer,
        inputs: Option<&ViewInputs>,
    ) -> (ViewBuffer, Option<ViewInputs>) {
        let Some(Self { light, table }) = soft else {
            return (scene, inputs.copied());
        };
        let [indirect, reflections, occlusion, _] = inputs.map_or([None; COUNT], |inputs| inputs.0);
        let inputs = ViewInputs([indirect, reflections, occlusion, Some(light)]);
        (ViewBuffer { table, ..scene }, Some(inputs))
    }
}

/// The textures of the renderer that stand for an input that is not there.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plain {
    nothing: TextureView,
    one: TextureView,
}

impl Plain {
    pub(crate) const fn of(assets: &Assets) -> Self {
        Self {
            nothing: assets.nothing().view,
            one: assets.one().view,
        }
    }
}

/// What group 1 has with inputs, besides them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InputBindings {
    layout: BindGroupLayout,
    sampler: Sampler,
    /// Of an input with a weight that nobody set, and of a factor.
    nothing: TextureView,
    one: TextureView,
}

impl InputBindings {
    /// They stay as long as the device.
    pub(crate) fn new(
        device: &mut Device,
        layout: BindGroupLayout,
        plain: Plain,
    ) -> Result<Self, RenderError> {
        let made = Owned::all_or_nothing(device, |device, owned| {
            Self::fill(device, layout, plain, owned)
        });
        made.map(|(made, _)| made)
    }

    fn fill(
        device: &mut Device,
        layout: BindGroupLayout,
        plain: Plain,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        let desc = SamplerDescriptor {
            label: Some("3d lighting inputs"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Nearest,
            min_filter: FilterMode::Nearest,
            ..SamplerDescriptor::default()
        };
        Ok(Self {
            layout,
            sampler: owned.sampler(device, &desc)?,
            nothing: plain.nothing,
            one: plain.one,
        })
    }

    /// Group 1 of a pass that draws with `inputs`; bind it with the view's offset.
    pub(crate) fn bind(
        &self,
        pass: &mut RasterPass<'_>,
        scene: Buffer,
        inputs: &ViewInputs,
    ) -> GraphBindGroup {
        pass.bind_group(self.layout, &self.entries(scene, inputs))
    }

    fn entries(&self, scene: Buffer, inputs: &ViewInputs) -> [(u32, GraphBinding); COUNT + 2] {
        let scene = GraphBinding::ExternalBuffer(BufferBinding {
            buffer: scene,
            offset: 0,
            size: NonZeroU64::new(SCENE_SIZE),
        });
        let mut entries = [(0u32, scene); COUNT + 2];
        let sampler = (SAMPLER_BINDING, GraphBinding::Sampler(self.sampler));
        let textures = LightingInput::ALL.iter().zip(inputs.0).zip(1u32..);
        let textures = textures.map(|((input, texture), binding)| {
            let neutral = if input.has_weight() {
                self.nothing
            } else {
                self.one
            };
            let texture = texture.map_or(
                GraphBinding::ExternalTexture(neutral),
                GraphBinding::Texture,
            );
            (binding, texture)
        });
        for (entry, value) in entries.iter_mut().skip(1).zip(textures.chain([sampler])) {
            *entry = value;
        }
        entries
    }
}

/// The bindings of [`SceneLayouts::scene_with_shadows`](crate::SceneLayouts::scene_with_shadows) after
/// those of the inputs.
pub(crate) const ATLAS_BINDING: u32 = 6;
pub(crate) const COMPARE_BINDING: u32 = 7;
pub(crate) const FLAGS_BINDING: u32 = 8;
pub(crate) const SHADOW_TABLE_BINDING: u32 = 9;
/// Which inputs a view has: four words.
pub(crate) const FLAGS_SIZE: u64 = 16;
/// Each combination of inputs has its place in the buffer, so that nothing is written in a frame.
const FLAGS_STRIDE: u64 = 256;

/// The shadow atlas as the views see it.
pub(crate) struct ShadowAtlas;
impl Slot for ShadowAtlas {
    const NAME: &'static str = "ShadowAtlas";
}

/// What group 1 has with shadows, besides the inputs and the atlas.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShadowBindings {
    inputs: InputBindings,
    compare: Sampler,
    flags: Buffer,
}

impl ShadowBindings {
    /// They stay as long as the device.
    pub(crate) fn new(
        device: &mut Device,
        layout: BindGroupLayout,
        plain: Plain,
    ) -> Result<Self, RenderError> {
        let made = Owned::all_or_nothing(device, |device, owned| {
            Self::fill(device, layout, plain, owned)
        });
        made.map(|(made, _)| made)
    }

    pub(crate) fn fill(
        device: &mut Device,
        layout: BindGroupLayout,
        plain: Plain,
        owned: &mut Owned,
    ) -> Result<Self, RenderError> {
        let desc = SamplerDescriptor {
            label: Some("3d shadows"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            // Lit where it is as near to the light as what is stored: depth is reversed.
            compare: Some(CompareFunction::GreaterEqual),
            ..SamplerDescriptor::default()
        };
        let compare = owned.sampler(device, &desc)?;
        let mut bytes = [0u8; FLAGS_STRIDE as usize * 32];
        for (flags, place) in (0u8..).zip(bytes.chunks_mut(FLAGS_STRIDE as usize)) {
            if let Some(first) = place.first_mut() {
                *first = flags;
            }
        }
        let flags = owned.buffer(
            device,
            "3d input flags",
            bytes.len() as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        )?;
        device.write_buffer(flags, 0, &bytes)?;
        Ok(Self {
            inputs: InputBindings::fill(device, layout, plain, owned)?,
            compare,
            flags,
        })
    }

    /// Group 1 of a pass whose surfaces are in shadow by `atlas`; bind it with the view's offset.
    pub(crate) fn bind(
        &self,
        pass: &mut RasterPass<'_>,
        scene: ViewBuffer,
        inputs: Option<&ViewInputs>,
        atlas: GraphTexture,
    ) -> GraphBindGroup {
        let entries = self.entries(scene, inputs, GraphBinding::Texture(atlas), 0);
        pass.bind_group(self.inputs.layout, &entries)
    }

    /// `flags` come on top of those for the inputs.
    fn entries(
        &self,
        scene: ViewBuffer,
        inputs: Option<&ViewInputs>,
        atlas: GraphBinding,
        flags: u64,
    ) -> [(u32, GraphBinding); COUNT + 6] {
        let more = flags;
        let inputs = inputs.copied().unwrap_or(ViewInputs([None; COUNT]));
        let set = (0u32..).zip(inputs.0).filter(|(_, input)| input.is_some());
        let flags = set.fold(0u64, |all, (at, _)| all | 1u64.wrapping_shl(at));
        let flags = BufferBinding {
            buffer: self.flags,
            offset: (flags | more).saturating_mul(FLAGS_STRIDE),
            size: NonZeroU64::new(FLAGS_SIZE),
        };
        let table = BufferBinding {
            buffer: scene.buffer,
            offset: scene.table,
            size: NonZeroU64::new(SHADOW_TABLE_SIZE),
        };
        let first = self.inputs.entries(scene.buffer, &inputs);
        let mut entries = [(0u32, GraphBinding::Sampler(self.compare)); COUNT + 6];
        let last = [
            (ATLAS_BINDING, atlas),
            (COMPARE_BINDING, GraphBinding::Sampler(self.compare)),
            (FLAGS_BINDING, GraphBinding::ExternalBuffer(flags)),
            (SHADOW_TABLE_BINDING, GraphBinding::ExternalBuffer(table)),
        ];
        for (entry, value) in entries.iter_mut().zip(first.into_iter().chain(last)) {
            *entry = value;
        }
        entries
    }
}

/// The bindings of [`SceneLayouts::scene_with_surroundings`](crate::SceneLayouts::scene_with_surroundings)
/// after those for shadows.
pub(crate) const LIGHT_BINDING: u32 = 10;
pub(crate) const MAP_BINDING: u32 = 11;
pub(crate) const TABLE_BINDING: u32 = 12;
pub(crate) const MAP_SAMPLER_BINDING: u32 = 13;
/// `SurroundingsLight` of `pragma::surroundings`.
pub(crate) const LIGHT_SIZE: u64 = 160;
/// `NO_SHADOWS` there.
const NO_SHADOWS: u64 = 16;

/// What group 1 has with the light of the surroundings, besides the inputs and the shadow atlas.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SurroundingsBindings {
    pub shadows: ShadowBindings,
    /// In place of the atlas, in views without shadows.
    pub no_atlas: TextureView,
    pub light: Buffer,
    pub map: TextureView,
    pub table: TextureView,
    pub sampler: Sampler,
}

impl SurroundingsBindings {
    /// Group 1 of a pass, for objects that shadows fall on and for those that take none; bind them with
    /// the view's offset.
    pub(crate) fn bind(
        &self,
        pass: &mut RasterPass<'_>,
        scene: ViewBuffer,
        inputs: Option<&ViewInputs>,
        atlas: Option<GraphTexture>,
        soft: Option<SoftShadow>,
    ) -> [GraphBindGroup; 2] {
        let texture = self.atlas(atlas);
        let mut group = |flags, (scene, inputs): (ViewBuffer, Option<ViewInputs>)| {
            let entries = self.entries(scene, inputs.as_ref(), texture, flags);
            pass.bind_group(self.shadows.inputs.layout, &entries)
        };
        let taking = group(0, SoftShadow::receive(soft, scene, inputs));
        // Without shadows there is nothing to leave out.
        [
            taking,
            if atlas.is_some() {
                group(NO_SHADOWS, (scene, inputs.copied()))
            } else {
                taking
            },
        ]
    }

    fn atlas(&self, atlas: Option<GraphTexture>) -> GraphBinding {
        atlas.map_or(
            GraphBinding::ExternalTexture(self.no_atlas),
            GraphBinding::Texture,
        )
    }

    fn entries(
        &self,
        scene: ViewBuffer,
        inputs: Option<&ViewInputs>,
        atlas: GraphBinding,
        flags: u64,
    ) -> [(u32, GraphBinding); COUNT + 10] {
        let light = BufferBinding {
            buffer: self.light,
            offset: 0,
            size: NonZeroU64::new(LIGHT_SIZE),
        };
        let last = [
            (LIGHT_BINDING, GraphBinding::ExternalBuffer(light)),
            (MAP_BINDING, GraphBinding::ExternalTexture(self.map)),
            (TABLE_BINDING, GraphBinding::ExternalTexture(self.table)),
            (MAP_SAMPLER_BINDING, GraphBinding::Sampler(self.sampler)),
        ];
        let first = self.shadows.entries(scene, inputs, atlas, flags);
        let mut entries = [(0u32, atlas); COUNT + 10];
        for (entry, value) in entries.iter_mut().zip(first.into_iter().chain(last)) {
            *entry = value;
        }
        entries
    }
}

/// The bindings of [`SceneLayouts::scene_with_probes`](crate::SceneLayouts::scene_with_probes) after those for
/// the surroundings.
pub(crate) const PROBES_BINDING: u32 = 14;
pub(crate) const PATTERNS_BINDING: u32 = 15;
pub(crate) const PROBE_TABLE_BINDING: u32 = 16;
pub(crate) const PROBE_LIGHT_BINDING: u32 = 17;
/// The most probes that a scene shows at once.
pub(crate) const MAX_PROBES: usize = 32;
/// `ProbeTable` of `pragma::probes`, and from one view to the next.
pub(crate) const PROBE_TABLE_SIZE: u64 = 16 + 64 * MAX_PROBES as u64;
pub(crate) const PROBE_TABLE_STRIDE: u64 = PROBE_TABLE_SIZE.next_multiple_of(256);
/// The harmonics of a layer.
pub(crate) const PROBE_LIGHT_STRIDE: u64 = 256;
/// `ProbeLight` of `pragma::probes`: of the most probes and the spare layer, whatever the settings are.
pub(crate) const PROBE_LIGHT_SIZE: u64 = PROBE_LIGHT_STRIDE * (MAX_PROBES as u64 + 1);

/// What a view binds to draw with patterns of lights, and with probes as well.
pub(crate) type Rich<T> = Option<(T, Option<T>)>;

/// What group 1 has with patterns of lights, and with reflection probes, besides the surroundings.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RichBindings {
    pub surroundings: SurroundingsBindings,
    pub layout: BindGroupLayout,
    pub patterns: TextureView,
    /// A table for each view, one after the other.
    pub tables: Buffer,
    /// The layout, the maps and the harmonics of the probes.
    pub probes: Option<(BindGroupLayout, TextureView, Buffer)>,
}

impl RichBindings {
    /// As [`SurroundingsBindings::bind`], for the view whose scene uniform is at `offset`; `shows`: with the probes as
    /// well.
    pub(crate) fn bind(
        &self,
        pass: &mut RasterPass<'_>,
        (scene, offset): (ViewBuffer, u32),
        inputs: Option<&ViewInputs>,
        (atlas, soft): (Option<GraphTexture>, Option<SoftShadow>),
        shows: bool,
    ) -> ([GraphBindGroup; 2], Option<[GraphBindGroup; 2]>) {
        let texture = self.surroundings.atlas(atlas);
        let table = BufferBinding {
            buffer: self.tables,
            offset: u64::from(offset)
                .checked_div(SCENE_STRIDE)
                .unwrap_or(0)
                .saturating_mul(PROBE_TABLE_STRIDE),
            size: NonZeroU64::new(PROBE_TABLE_SIZE),
        };
        let patterns = [
            (
                PATTERNS_BINDING,
                GraphBinding::ExternalTexture(self.patterns),
            ),
            (PROBE_TABLE_BINDING, GraphBinding::ExternalBuffer(table)),
        ];
        let mut group = |flags, probes: Option<(BindGroupLayout, TextureView, Buffer)>| {
            const ROOM: usize = COUNT + 14;
            let mut entries = [(0u32, texture); ROOM];
            let (scene, inputs) = SoftShadow::receive(soft.filter(|_| flags == 0), scene, inputs);
            let first = self
                .surroundings
                .entries(scene, inputs.as_ref(), texture, flags);
            let probes = probes.map(|(layout, maps, buffer)| {
                let light = BufferBinding {
                    buffer,
                    offset: 0,
                    size: None,
                };
                let entries = [
                    (PROBES_BINDING, GraphBinding::ExternalTexture(maps)),
                    (PROBE_LIGHT_BINDING, GraphBinding::ExternalBuffer(light)),
                ];
                (layout, entries)
            });
            let layout = probes.map_or(self.layout, |(layout, _)| layout);
            let last = probes.into_iter().flat_map(|(_, entries)| entries);
            let mut count = 0usize;
            let all = first.into_iter().chain(patterns).chain(last);
            for (entry, value) in entries.iter_mut().zip(all) {
                *entry = value;
                count = count.saturating_add(1);
            }
            pass.bind_group(layout, entries.get(..count).unwrap_or_default())
        };
        let mut both = |probes| {
            let taking = group(0, probes);
            [
                taking,
                if atlas.is_some() {
                    group(NO_SHADOWS, probes)
                } else {
                    taking
                },
            ]
        };
        let patterns = both(None);
        let probes = self.probes.filter(|_| shows);
        (patterns, probes.map(|probes| both(Some(probes))))
    }
}
