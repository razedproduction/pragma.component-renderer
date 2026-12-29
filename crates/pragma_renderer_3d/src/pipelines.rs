//! The pipelines of the 3D path: which there are, and how the built-in ones and those of material
//! types are made from the same recipes (DECISIONS.md #66, #88, #95, #98, #100, #116).

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::pragma_core::tasks::Executor;
use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, BlendComponent,
    BlendFactor, BlendOperation, BlendState, BufferBindingType, ColorTargetState, CompareFunction,
    DepthBiasState, DepthStencilState, Face, FragmentState, MultisampleState, PipelineLayout,
    PipelineLayoutDescriptor, PrimitiveState, RenderPipeline, RenderPipelineDescriptor,
    SamplerBindingType, ShaderModule, ShaderStages, TextureSampleType, TextureViewDimension,
    VertexAttribute, VertexBufferLayout, VertexFormat, VertexState, VertexStepMode,
};
use pragma_renderer_core::{
    GpuMesh, InitContext, OBJECT_ID_FORMAT, PipelineKey, PrepareContext, RenderError,
    RuntimePipeline, SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SCENE_MOTION_FORMAT,
    SCENE_NORMALS_FORMAT, ShaderCode, ShaderDef,
};

use crate::data::SceneLayouts;
use crate::extras::{Extra, ExtraOf, Form, Lighting, NormalsCut};
use crate::impostors::{FORMATS, textures};
use crate::material::{MATERIAL_SIZE, MaterialLayouts, TEXTURE_BINDINGS};
use crate::material_type::MaterialType;
use crate::motion::{COVER, IdCut, Late};
use crate::scene::DebugView;

/// Group 2 of the wireframe: the vertices, after the bindings of a material.
pub(crate) const WIRE_BINDING: u32 = 3;
/// And the place of the mesh in them.
pub(crate) const WIRE_PLACE: u32 = 4;

type Defs = [(&'static str, ShaderDef)];
type Def = (&'static str, ShaderDef);
const ON_FADE: Def = ("FADE", ShaderDef::Bool(true));
const ON_INPUTS: Def = ("INPUTS", ShaderDef::Bool(true));
const ON_LOW: Def = ("TIER_LOW", ShaderDef::Bool(true));
const ON_ALPHA: Def = ("ALPHA", ShaderDef::Bool(true));
const ON_IMPOSTOR: Def = ("IMPOSTOR", ShaderDef::Bool(true));
const ON_CAPTURE: Def = ("CAPTURE", ShaderDef::Bool(true));
/// Impostors of a material with light of its own, which has a target.
const ON_LIGHT: Def = ("LIGHT", ShaderDef::Bool(true));
const ON_SHADOWS: Def = ("SHADOWS", ShaderDef::Bool(true));
const ON_SURROUNDINGS: Def = ("SURROUNDINGS", ShaderDef::Bool(true));
const ON_HIGH: Def = ("TIER_HIGH", ShaderDef::Bool(true));
const ON_LAYERS: Def = ("LAYERS", ShaderDef::Bool(true));
const ON_PATTERNS: Def = ("PATTERNS", ShaderDef::Bool(true));
const ON_PROBES: Def = ("PROBES", ShaderDef::Bool(true));
const ON_NORMALS: Def = ("NORMALS", ShaderDef::Bool(true));
const NONE: &Defs = &[];
/// The variant of a shader for objects between two levels of detail (DECISIONS.md #95).
const FADE: &Defs = &[ON_FADE];
/// The variant for views with lighting inputs (DECISIONS.md #98).
const INPUTS: &Defs = &[ON_INPUTS];
const FADE_INPUTS: &Defs = &[ON_FADE, ON_INPUTS];
/// The same for the quality tier `Low` (DECISIONS.md #128).
const LOW: &Defs = &[ON_LOW];
const LOW_FADE: &Defs = &[ON_FADE, ON_LOW];
const LOW_INPUTS: &Defs = &[ON_INPUTS, ON_LOW];
const LOW_FADE_INPUTS: &Defs = &[ON_FADE, ON_INPUTS, ON_LOW];
/// The variant for materials whose alpha counts (DECISIONS.md #169).
const ALPHA: &Defs = &[ON_ALPHA];

/// How much farther from the light a surface is in a shadow map, for each unit that its depth changes over a
/// texel. The rest is up to [`ShadowSettings::normal_bias`](crate::ShadowSettings::normal_bias).
const SHADOW_SLOPE: f32 = -1.0;

/// The vertex layouts: whether compact, whether skinned.
pub(crate) const LAYOUTS: [(bool, bool); 4] =
    [(true, false), (false, false), (true, true), (false, true)];

/// One for each vertex layout of a mesh.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Family<T = RenderPipeline> {
    compact: T,
    wide: T,
    skin: T,
    skin_wide: T,
}

impl<T: Copy> Family<T> {
    pub(crate) const fn pick(&self, compact: bool, skin: bool) -> T {
        match (compact, skin) {
            (true, false) => self.compact,
            (true, true) => self.skin,
            (false, false) => self.wide,
            (false, true) => self.skin_wide,
        }
    }
}

impl<T> Family<T> {
    /// `make` gets whether the layout is skinned and whether it is compact.
    fn new(
        mut make: impl FnMut(bool, bool) -> Result<T, RenderError>,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            compact: make(false, true)?,
            wide: make(false, false)?,
            skin: make(true, true)?,
            skin_wide: make(true, false)?,
        })
    }

    pub(crate) const fn pick_ref(&self, compact: bool, skin: bool) -> &T {
        match (compact, skin) {
            (true, false) => &self.compact,
            (true, true) => &self.skin,
            (false, false) => &self.wide,
            (false, true) => &self.skin_wide,
        }
    }

    pub(crate) fn pick_mut(&mut self, compact: bool, skin: bool) -> &mut T {
        match (compact, skin) {
            (true, false) => &mut self.compact,
            (true, true) => &mut self.skin,
            (false, false) => &mut self.wide,
            (false, true) => &mut self.skin_wide,
        }
    }

    fn each(&mut self) -> [&mut T; 4] {
        [
            &mut self.compact,
            &mut self.wide,
            &mut self.skin,
            &mut self.skin_wide,
        ]
    }
}

/// The color pass: one for each kind of view.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lit<T = Family> {
    plain: T,
    ids: T,
    /// In views that point or spot lights reach.
    lights: T,
    lights_ids: T,
}

impl<T: Copy> Lit<T> {
    pub(crate) const fn pick(&self, ids: bool, lights: bool) -> T {
        match (ids, lights) {
            (true, true) => self.lights_ids,
            (true, false) => self.ids,
            (false, true) => self.lights,
            (false, false) => self.plain,
        }
    }
}

impl<T> Lit<T> {
    /// `make` gets the fragment entry and whether it writes object ids.
    fn new(
        mut make: impl FnMut(&'static str, bool) -> Result<T, RenderError>,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            plain: make("fs", false)?,
            ids: make("fs_ids", true)?,
            lights: make("fs_lights", false)?,
            lights_ids: make("fs_lights_ids", true)?,
        })
    }

    fn try_map<U>(&self, mut f: impl FnMut(&T) -> Option<U>) -> Option<Lit<U>> {
        Some(Lit {
            plain: f(&self.plain)?,
            ids: f(&self.ids)?,
            lights: f(&self.lights)?,
            lights_ids: f(&self.lights_ids)?,
        })
    }

    fn each(&mut self) -> [&mut T; 4] {
        [
            &mut self.plain,
            &mut self.ids,
            &mut self.lights,
            &mut self.lights_ids,
        ]
    }
}

/// For objects as they are, and for those between two levels of detail, which leave out the pixels of
/// the other one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fading<T> {
    pub whole: T,
    pub fading: T,
}

impl<T: Copy> Fading<T> {
    pub(crate) const fn pick(&self, fading: bool) -> T {
        if fading { self.fading } else { self.whole }
    }
}

impl<T> Fading<T> {
    fn try_map<U>(&self, mut f: impl FnMut(&T) -> Option<U>) -> Option<Fading<U>> {
        Some(Fading {
            whole: f(&self.whole)?,
            fading: f(&self.fading)?,
        })
    }

    fn each(&mut self) -> [&mut T; 2] {
        [&mut self.whole, &mut self.fading]
    }
}

/// The views that draw meshes again, in the order of `debug` everywhere here.
const DEBUG: [(DebugView, &str); 5] = [
    (DebugView::Normals, "normals"),
    (DebugView::Overdraw, "overdraw"),
    (DebugView::Wireframe, "wire"),
    (DebugView::LightsPerCluster, "lights_per_cluster"),
    (DebugView::LodLevels, "lod_levels"),
];

/// Where `debug` has the pipelines of a view, if that draws meshes again.
pub(crate) fn debug_index(mode: DebugView) -> Option<usize> {
    DEBUG.iter().position(|(of, _)| *of == mode)
}

/// What a material type draws objects of one vertex layout with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TypePasses<T = RenderPipeline> {
    pub lit: Fading<Lit<T>>,
    /// In views with lighting inputs, if the scene has them.
    pub inputs: Option<Fading<Lit<T>>>,
    /// Without culling, for two-sided types.
    pub sided: Option<Sided<T>>,
    /// Whether the color passes bind the group with maps.
    pub maps: bool,
    /// Which of the passes of a frame it can draw, a bit for each: see [`pass_bit`].
    pub ready: u8,
}

/// The pipelines that a type draws with. For passes that it is not ready for, and for lamps, they may be
/// missing.
pub(crate) type ReadyPasses = TypePasses<Option<RenderPipeline>>;

/// The bit of a color pass in [`TypePasses::ready`].
pub(crate) const fn pass_bit(inputs: bool, ids: bool) -> u8 {
    match (inputs, ids) {
        (false, false) => 1,
        (false, true) => 2,
        (true, false) => 4,
        (true, true) => 8,
    }
}
/// The bit of the depth prepass.
pub(crate) const DEPTH_BIT: u8 = 16;
/// Every pass.
const ALL_PASSES: u8 = 31;

/// The passes that need not know the type, but whether it is two-sided.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sided<T = RenderPipeline> {
    pub depth: Fading<T>,
    pub debug: [T; DEBUG.len()],
}

impl TypePasses<PipelineKey> {
    /// The pipelines, when all of them are compiled. A part of them would let the prepass and the
    /// color pass disagree about what is seen.
    fn resolve(
        &self,
        cx: &mut PrepareContext<'_>,
        stand_in: RenderPipeline,
    ) -> Option<ReadyPasses> {
        let mut all = true;
        let mut get = |key: &PipelineKey| {
            // Ask for all of them, so that the report counts them and a replay sees them.
            let found = cx.pipeline(*key, Some(stand_in)).unwrap_or(stand_in);
            all &= found != stand_in;
            Some(Some(found))
        };
        let mut lit = |passes: &Fading<Lit<PipelineKey>>| passes.try_map(|p| p.try_map(&mut get));
        let (plain, inputs) = (lit(&self.lit)?, self.inputs.as_ref().map(&mut lit));
        let sided = match &self.sided {
            Some(sided) => Some(Sided {
                depth: sided.depth.try_map(&mut get)?,
                debug: sided.debug.map(|key| get(&key).flatten()),
            }),
            None => None,
        };
        all.then_some(TypePasses {
            lit: plain,
            inputs: inputs.flatten(),
            sided,
            maps: self.maps,
            ready: ALL_PASSES,
        })
    }

    /// Those of the color passes.
    pub(crate) fn keys(&self) -> impl Iterator<Item = PipelineKey> + use<> {
        let of = |passes: Fading<Lit<PipelineKey>>| {
            [passes.whole, passes.fading]
                .into_iter()
                .flat_map(|p| [p.plain, p.ids, p.lights, p.lights_ids])
        };
        of(self.lit).chain(self.inputs.into_iter().flat_map(of))
    }

    /// All of them.
    pub(crate) fn all_keys(&self) -> impl Iterator<Item = PipelineKey> + use<> {
        let sided = self.sided.into_iter();
        let sided = sided.flat_map(|s| [s.depth.whole, s.depth.fading].into_iter().chain(s.debug));
        self.keys().chain(sided)
    }
}

/// The pipelines of a material type by vertex layout, for those layouts that are ready.
pub(crate) type TypePipelines = Family<Option<ReadyPasses>>;
pub(crate) type TypeKeys = Family<TypePasses<PipelineKey>>;

/// Resolves the vertex layouts in `used`.
pub(crate) fn resolve(
    keys: &TypeKeys,
    used: &Family<bool>,
    cx: &mut PrepareContext<'_>,
    stand_in: RenderPipeline,
) -> TypePipelines {
    let mut all = TypePipelines::default();
    for (compact, skin) in LAYOUTS {
        if used.pick(compact, skin) {
            *all.pick_mut(compact, skin) = keys.pick(compact, skin).resolve(cx, stand_in);
        }
    }
    all
}

/// The variants of a type's shader, by their definitions. The first eight are the ways that opaque objects
/// are drawn, with `FADE`, `INPUTS` and `TIER_LOW` as the bits of the place; then those of [`Extra`].
pub(crate) const VARIANTS: [&Defs; 43] = [
    NONE,
    FADE,
    INPUTS,
    FADE_INPUTS,
    LOW,
    LOW_FADE,
    LOW_INPUTS,
    LOW_FADE_INPUTS,
    ALPHA,
    &[ON_ALPHA, ON_INPUTS],
    &[ON_ALPHA, ON_SHADOWS],
    &[ON_SHADOWS],
    &[ON_FADE, ON_SHADOWS],
    &[ON_ALPHA, ON_LOW],
    &[ON_ALPHA, ON_INPUTS, ON_LOW],
    &[ON_ALPHA, ON_SHADOWS, ON_LOW],
    &[ON_SHADOWS, ON_LOW],
    &[ON_FADE, ON_SHADOWS, ON_LOW],
    &[ON_SHADOWS, ON_SURROUNDINGS],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_LOW],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_LOW],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_LOW],
    &[("VIEWS", ShaderDef::Bool(true))],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_PROBES],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_PROBES],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_PROBES],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_LAYERS, ON_PROBES],
    &[
        ON_FADE,
        ON_SHADOWS,
        ON_SURROUNDINGS,
        ON_HIGH,
        ON_LAYERS,
        ON_PROBES,
    ],
    &[
        ON_ALPHA,
        ON_SHADOWS,
        ON_SURROUNDINGS,
        ON_HIGH,
        ON_LAYERS,
        ON_PROBES,
    ],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_PROBES],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_PROBES],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_PROBES],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_LAYERS],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_LAYERS],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_HIGH, ON_LAYERS],
    &[ON_SHADOWS, ON_SURROUNDINGS, ON_PATTERNS],
    &[ON_FADE, ON_SHADOWS, ON_SURROUNDINGS, ON_PATTERNS],
    &[ON_ALPHA, ON_SHADOWS, ON_SURROUNDINGS, ON_PATTERNS],
];

/// The place of the same variant without `TIER_LOW`.
/// The shader of impostors (DECISIONS.md #205), and the one where they are not lit.
pub(crate) const IMPOSTOR_ROOT: &str = "pragma::impostor";
const IMPOSTOR_DEPTH: &str = "pragma::impostor_depth";

/// What `root` is compiled with for the variant `at` of [`VARIANTS`]: impostors, which are always drawn as something with
/// holes, do not have that in the names of theirs.
pub(crate) fn defs_of(root: &str, at: usize) -> Vec<Def> {
    let defs = VARIANTS.get(at).copied().unwrap_or_default().iter();
    let shapes = root == IMPOSTOR_ROOT;
    defs.filter(|def| !shapes || **def != ON_ALPHA)
        .copied()
        .collect()
}

pub(crate) const fn medium_variant(at: usize) -> usize {
    match at {
        0..8 => at & 3,
        13..18 => at.saturating_sub(5),
        21..24 => at.saturating_sub(3),
        _ => at,
    }
}

/// One pipeline of a run-time type (DECISIONS.md #123). `layout` is whether compact, whether skinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Combo {
    Lit {
        layout: (bool, bool),
        inputs: bool,
        ids: bool,
        lights: bool,
        fade: bool,
    },
    /// Only for two-sided types, like the next.
    Depth { layout: (bool, bool), fade: bool },
    /// The view is its place in [`debug_index`].
    Debug { layout: (bool, bool), view: usize },
}

/// How many views [`debug_index`] knows.
pub(crate) const DEBUG_VIEWS: usize = DEBUG.len();

impl ReadyPasses {
    /// One without pipelines.
    pub(crate) const fn empty(inputs: bool, two_sided: bool, maps: bool) -> Self {
        const LIT: Fading<Lit<Option<RenderPipeline>>> = {
            let lit = Lit {
                plain: None,
                ids: None,
                lights: None,
                lights_ids: None,
            };
            Fading {
                whole: lit,
                fading: lit,
            }
        };
        const SIDED: Sided<Option<RenderPipeline>> = Sided {
            depth: Fading {
                whole: None,
                fading: None,
            },
            debug: [None; DEBUG.len()],
        };
        Self {
            lit: LIT,
            inputs: if inputs { Some(LIT) } else { None },
            sided: if two_sided { Some(SIDED) } else { None },
            maps,
            ready: 0,
        }
    }

    /// Where the pipeline of `of` belongs.
    pub(crate) fn place(&mut self, of: Combo) -> Option<&mut Option<RenderPipeline>> {
        match of {
            Combo::Lit {
                inputs,
                ids,
                lights,
                fade,
                ..
            } => {
                let passes = if inputs {
                    self.inputs.as_mut()?
                } else {
                    &mut self.lit
                };
                let lit = if fade {
                    &mut passes.fading
                } else {
                    &mut passes.whole
                };
                Some(match (ids, lights) {
                    (true, true) => &mut lit.lights_ids,
                    (true, false) => &mut lit.ids,
                    (false, true) => &mut lit.lights,
                    (false, false) => &mut lit.plain,
                })
            }
            Combo::Depth { fade, .. } => {
                let depth = &mut self.sided.as_mut()?.depth;
                Some(if fade {
                    &mut depth.fading
                } else {
                    &mut depth.whole
                })
            }
            Combo::Debug { view, .. } => self.sided.as_mut()?.debug.get_mut(view),
        }
    }
}

/// The built-in pipelines and all layouts.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pipelines {
    pub depth: Fading<Family>,
    pub lit: Fading<Lit>,
    /// For views with lighting inputs, if the scene has them.
    pub inputs: Option<Fading<Lit>>,
    pub debug: [Family; DEBUG.len()],
    pub wire_layout: BindGroupLayout,
    pub sky: RenderPipeline,
    pub sky_ids: RenderPipeline,
    pub id_view: RenderPipeline,
    pub id_view_layout: BindGroupLayout,
    pub scene: SceneLayouts,
    pub materials: MaterialLayouts,
    layouts: Layouts,
    sky_layout: PipelineLayout,
    /// For recipes, which ignore it. It is gone.
    no_module: ShaderModule,
}

#[derive(Debug, Clone, Copy)]
struct Layouts {
    lit: PipelineLayout,
    inputs: PipelineLayout,
    maps: PipelineLayout,
    maps_inputs: PipelineLayout,
    /// With shadows; on a device without room for them, the same as without.
    shadows: PipelineLayout,
    maps_shadows: PipelineLayout,
    surroundings: PipelineLayout,
    maps_surroundings: PipelineLayout,
    /// With what patterns of lights need, and with probes as well: for all of [`Extra::Fine`].
    rich: PipelineLayout,
    maps_rich: PipelineLayout,
    probes: PipelineLayout,
    maps_probes: PipelineLayout,
    wire: PipelineLayout,
}

/// How a pipeline is made or registered: with its root, its variant and the rest.
type Make<'a, T> =
    dyn FnMut(&str, &Defs, &RenderPipelineDescriptor<'_>) -> Result<T, RenderError> + 'a;

/// A shader root in one variant. The pipelines that are only registered need no module.
#[derive(Clone, Copy)]
struct Shader<'a> {
    root: &'a str,
    defs: &'a Defs,
    module: ShaderModule,
    /// Whether it reads tangents, as those with maps do.
    tangents: bool,
}

fn cull(two_sided: bool) -> PrimitiveState {
    PrimitiveState {
        cull_mode: (!two_sided).then_some(Face::Back),
        ..PrimitiveState::default()
    }
}

pub(crate) fn depth_state(write: bool, compare: CompareFunction) -> DepthStencilState {
    DepthStencilState {
        format: SCENE_DEPTH_FORMAT,
        depth_write_enabled: write,
        depth_compare: compare,
        stencil: Default::default(),
        bias: Default::default(),
    }
}

/// What a color pass does with a surface.
#[derive(Clone, Copy)]
struct Surface<'a> {
    entry: &'a str,
    targets: &'a [Option<ColorTargetState>],
    depth: DepthStencilState,
}

impl<'a> Surface<'a> {
    /// It hides what is behind it.
    fn opaque(entry: &'a str, ids: bool) -> Self {
        Self {
            entry,
            targets: SceneLayouts::color_targets(ids),
            // After a prepass the nearest surface finds its own depth. Without one, the last of
            // several surfaces in one place stays: the same one.
            depth: depth_state(true, CompareFunction::GreaterEqual),
        }
    }
}

/// The color pass with objects that are drawn by the entry `entry` of a material type.
fn lit<T>(
    shader: Shader<'_>,
    layout: PipelineLayout,
    two_sided: bool,
    (skinned, compact): (bool, bool),
    Surface {
        entry,
        targets,
        depth,
    }: Surface<'_>,
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    with_vertices(skinned, compact, |name, buffers| {
        let mut attributes = attributes_of(buffers);
        if shader.tangents {
            attributes.push(GpuMesh::tangent_attribute(compact));
        }
        let buffers = &with_attributes(buffers, &attributes);
        make(
            shader.root,
            shader.defs,
            &RenderPipelineDescriptor {
                label: Some("3d lit"),
                layout,
                vertex: VertexState {
                    module: shader.module,
                    entry_point: Some(name),
                    buffers,
                },
                primitive: cull(two_sided),
                depth_stencil: Some(depth),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: shader.module,
                    entry_point: Some(entry),
                    targets,
                }),
            },
        )
    })
}

/// The quads of impostors, which have no vertices of their own and are turned to who looks.
fn impostor<T>(
    (root, defs): (&str, &Defs),
    vertex: &str,
    module: ShaderModule,
    layout: PipelineLayout,
    surface: Surface<'_>,
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    make(
        root,
        defs,
        &RenderPipelineDescriptor {
            label: Some("3d impostors"),
            layout,
            vertex: VertexState {
                module,
                entry_point: Some(vertex),
                buffers: &[],
            },
            primitive: cull(true),
            depth_stencil: Some(surface.depth),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some(surface.entry),
                targets: surface.targets,
            }),
        },
    )
}

/// Calls `f` with the vertex entry and the buffers of a vertex layout.
fn with_vertices<R>(
    skinned: bool,
    compact: bool,
    f: impl FnOnce(&'static str, &[VertexBufferLayout<'_>]) -> R,
) -> R {
    let (name, array_stride, attributes): (_, _, &[VertexAttribute]) = match (skinned, compact) {
        (false, true) => ("vs", GpuMesh::VERTEX_STRIDE, &GpuMesh::VERTEX_ATTRIBUTES),
        (false, false) => ("vs_wide", GpuMesh::WIDE_STRIDE, &GpuMesh::WIDE_ATTRIBUTES),
        (true, true) => ("vs_skin", GpuMesh::SKIN_STRIDE, &GpuMesh::SKIN_ATTRIBUTES),
        (true, false) => (
            "vs_skin_wide",
            GpuMesh::WIDE_SKIN_STRIDE,
            &GpuMesh::WIDE_SKIN_ATTRIBUTES,
        ),
    };
    let buffers = [VertexBufferLayout {
        array_stride,
        step_mode: VertexStepMode::Vertex,
        attributes,
    }];
    f(name, &buffers)
}

/// What is behind the scene.
fn sky<T>(
    module: ShaderModule,
    layout: PipelineLayout,
    ids: bool,
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    make(
        "pragma::sky",
        NONE,
        &RenderPipelineDescriptor {
            label: Some("3d sky"),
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
                entry_point: Some(if ids { "fs_ids" } else { "fs" }),
                targets: SceneLayouts::color_targets(ids),
            }),
        },
    )
}

/// Which pixels a depth pass leaves out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DepthCut {
    None,
    /// Those of the other level of detail.
    Fade,
    /// And the holes.
    Alpha,
}

impl DepthCut {
    const fn fades(fades: bool) -> Self {
        if fades { Self::Fade } else { Self::None }
    }
}

/// The depth prepass: only what the place of a vertex needs, of the same buffers.
fn depth<T>(
    module: ShaderModule,
    cut: DepthCut,
    layout: PipelineLayout,
    two_sided: bool,
    (skinned, compact): (bool, bool),
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    with_vertices(skinned, compact, |name, buffers| {
        let mut attributes = attributes_of(buffers);
        attributes.retain(|a| match a.shader_location {
            1 => false,
            2 => cut == DepthCut::Alpha,
            _ => true,
        });
        let buffers = with_attributes(buffers, &attributes);
        make(
            "pragma::depth",
            match cut {
                DepthCut::None => NONE,
                DepthCut::Fade => FADE,
                DepthCut::Alpha => ALPHA,
            },
            &RenderPipelineDescriptor {
                label: Some("3d depth"),
                layout,
                vertex: VertexState {
                    module,
                    entry_point: Some(name),
                    buffers: &buffers,
                },
                primitive: cull(two_sided),
                depth_stencil: Some(depth_state(true, CompareFunction::Greater)),
                multisample: MultisampleState::default(),
                fragment: (cut != DepthCut::None).then_some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[],
                }),
            },
        )
    })
}

/// The depth prepass with the normals of the meshes as its color.
fn normals<T>(
    module: ShaderModule,
    cut: NormalsCut,
    layout: PipelineLayout,
    two_sided: bool,
    (skinned, compact): (bool, bool),
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    with_vertices(skinned, compact, |name, buffers| {
        let mut attributes = attributes_of(buffers);
        attributes.retain(|a| a.shader_location != 2 || cut == NormalsCut::Mask);
        make(
            "pragma::depth",
            match cut {
                NormalsCut::None => &[ON_NORMALS],
                NormalsCut::Fade => &[ON_FADE, ON_NORMALS],
                NormalsCut::Mask => &[ON_ALPHA, ON_NORMALS],
            },
            &RenderPipelineDescriptor {
                label: Some("3d depth and normals"),
                layout,
                vertex: VertexState {
                    module,
                    entry_point: Some(name),
                    buffers: &with_attributes(buffers, &attributes),
                },
                primitive: cull(two_sided),
                depth_stencil: Some(depth_state(true, CompareFunction::Greater)),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(target(SCENE_NORMALS_FORMAT))],
                }),
            },
        )
    })
}

fn with_samples<'a>(
    desc: &RenderPipelineDescriptor<'a>,
    count: u32,
) -> RenderPipelineDescriptor<'a> {
    RenderPipelineDescriptor {
        multisample: MultisampleState {
            count,
            ..desc.multisample
        },
        ..*desc
    }
}

fn attributes_of(buffers: &[VertexBufferLayout<'_>]) -> Vec<VertexAttribute> {
    buffers
        .first()
        .map_or(Vec::new(), |b| b.attributes.to_vec())
}

/// The same buffer with other attributes.
fn with_attributes<'a>(
    buffers: &[VertexBufferLayout<'_>],
    attributes: &'a [VertexAttribute],
) -> [VertexBufferLayout<'a>; 1] {
    [VertexBufferLayout {
        array_stride: buffers.first().map_or(0, |b| b.array_stride),
        step_mode: VertexStepMode::Vertex,
        attributes,
    }]
}

/// The modules that the debug views draw with.
#[derive(Clone, Copy)]
struct DebugModules {
    lit: ShaderModule,
    lit_fade: ShaderModule,
    wire: ShaderModule,
}

/// A debug view that draws the meshes again over their depth.
fn debug<T>(
    (mode, entry): (DebugView, &str),
    modules: DebugModules,
    layouts: &Layouts,
    two_sided: bool,
    (skinned, compact): (bool, bool),
    make: &mut Make<'_, T>,
) -> Result<T, RenderError> {
    let wire = mode == DebugView::Wireframe;
    let additive = mode == DebugView::Overdraw;
    let (root, module, defs) = match mode {
        DebugView::Wireframe => ("pragma::wire", modules.wire, NONE),
        // The variant for fades knows the levels.
        DebugView::LodLevels => ("pragma::lit", modules.lit_fade, FADE),
        _ => ("pragma::lit", modules.lit, NONE),
    };
    let mut target = ColorTargetState::from(SCENE_COLOR_FORMAT);
    if additive {
        target.blend = Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            // Shown as given (DECISIONS.md #113).
            alpha: BlendComponent::REPLACE,
        });
    }
    let indices = [VertexBufferLayout {
        array_stride: 4,
        step_mode: VertexStepMode::Vertex,
        attributes: &[VertexAttribute {
            format: VertexFormat::Uint32,
            offset: 0,
            shader_location: 0,
        }],
    }];
    with_vertices(skinned, compact, |name, buffers| {
        make(
            root,
            defs,
            &RenderPipelineDescriptor {
                label: Some(entry),
                layout: if wire { layouts.wire } else { layouts.lit },
                vertex: VertexState {
                    module,
                    entry_point: Some(if wire { "vs" } else { name }),
                    buffers: if wire { &indices } else { buffers },
                },
                primitive: cull(two_sided),
                depth_stencil: Some(depth_state(
                    false,
                    if additive {
                        CompareFunction::Always
                    } else {
                        CompareFunction::Equal
                    },
                )),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(entry),
                    targets: &[Some(target)],
                }),
            },
        )
    })
}

fn material_layout_entries(maps: bool) -> Vec<BindGroupLayoutEntry> {
    let entry = |binding, ty| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty,
    };
    let buffer = BindingType::Buffer {
        ty: BufferBindingType::Storage { read_only: true },
        has_dynamic_offset: false,
        min_binding_size: NonZeroU64::new(MATERIAL_SIZE),
    };
    let texture = BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension: TextureViewDimension::D2,
        multisampled: false,
    };
    let textures = if maps { TEXTURE_BINDINGS.len() } else { 1 };
    let mut data = entry(0, buffer);
    if maps || pragma_renderer_core::experiments::on("material_flat") {
        // What an impostor knows of its pictures, which are in the places of maps: once for a corner of its quad.
        data.visibility |= ShaderStages::VERTEX;
    }
    [
        data,
        entry(2, BindingType::Sampler(SamplerBindingType::Filtering)),
    ]
    .into_iter()
    .chain(
        TEXTURE_BINDINGS
            .into_iter()
            .take(textures)
            .map(|binding| entry(binding, texture)),
    )
    .collect()
}

impl Pipelines {
    /// Compiles the built-in pipelines, with those for lighting inputs if `inputs`.
    pub(crate) fn new(cx: &mut InitContext<'_>, inputs: bool) -> Result<Self, RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        let lit_module = cx.shader_module("pragma::lit")?;
        let depth_module = cx.shader_module("pragma::depth")?;
        let lit_fade = cx.shader_module_with("pragma::lit", FADE)?;
        let depth_fade = cx.shader_module_with("pragma::depth", FADE)?;
        let sky_module = cx.shader_module("pragma::sky")?;
        let id_view_module = cx.shader_module("pragma::object_id_view")?;
        let wire_module = cx.shader_module("pragma::wire")?;
        let mut modules = vec![
            lit_module,
            lit_fade,
            depth_module,
            depth_fade,
            sky_module,
            id_view_module,
            wire_module,
        ];
        let scene = SceneLayouts::new(cx)?;
        // A device with few bindings has no lighting inputs.
        let inputs = inputs && scene.scene_with_inputs.is_some();
        let input_modules = if inputs {
            let made = [
                cx.shader_module_with("pragma::lit", INPUTS)?,
                cx.shader_module_with("pragma::lit", FADE_INPUTS)?,
            ];
            modules.extend(made);
            Some(made)
        } else {
            None
        };
        let (device, cache) = cx.pipeline_parts();
        let mut group = |label, maps| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &material_layout_entries(maps),
            })
        };
        let materials = MaterialLayouts {
            plain: group("3d material (group 2)", false)?,
            maps: group("3d material with maps (group 2)", true)?,
        };
        let wire_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("wire mesh"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: WIRE_BINDING,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                },
                BindGroupLayoutEntry {
                    binding: WIRE_PLACE,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(16),
                    },
                },
            ],
        })?;
        let mut layout = |label, groups: &[BindGroupLayout]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
            })
        };
        let with_inputs = scene.scene_with_inputs.filter(|_| inputs);
        let mut lit_layouts = |material| -> Result<_, RenderError> {
            let lit = layout(
                "3d lit",
                &[scene.view, scene.scene, material, scene.objects],
            )?;
            let inputs = match with_inputs {
                Some(group) => layout(
                    "3d lit with inputs",
                    &[scene.view, group, material, scene.objects],
                )?,
                None => lit,
            };
            let shadows = match scene.scene_with_shadows {
                Some(group) => layout(
                    "3d lit with shadows",
                    &[scene.view, group, material, scene.objects],
                )?,
                None => lit,
            };
            let surroundings = match scene.scene_with_surroundings {
                Some(group) => layout(
                    "3d lit with surroundings",
                    &[scene.view, group, material, scene.objects],
                )?,
                None => lit,
            };
            let rich = match scene.scene_with_patterns {
                Some(group) => layout(
                    "3d lit with patterns",
                    &[scene.view, group, material, scene.objects],
                )?,
                None => lit,
            };
            let probes = match scene.scene_with_probes {
                Some(group) => layout(
                    "3d lit with probes",
                    &[scene.view, group, material, scene.objects],
                )?,
                None => lit,
            };
            Ok((lit, inputs, shadows, surroundings, (rich, probes)))
        };
        let (plain, plain_inputs, plain_shadows, surroundings, (rich, probes)) =
            lit_layouts(materials.plain)?;
        let (maps, maps_inputs, maps_shadows, maps_surroundings, (maps_rich, maps_probes)) =
            lit_layouts(materials.maps)?;
        let layouts = Layouts {
            lit: plain,
            inputs: plain_inputs,
            maps,
            maps_inputs,
            shadows: plain_shadows,
            maps_shadows,
            surroundings,
            maps_surroundings,
            rich,
            maps_rich,
            probes,
            maps_probes,
            wire: layout(
                "wire",
                &[scene.view, scene.scene, wire_layout, scene.objects],
            )?,
        };
        let sky_layout = layout("3d sky", &[scene.view, scene.scene])?;

        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            cache.startup_with(device, root, defs, desc)
        };
        let modules_of = DebugModules {
            lit: lit_module,
            lit_fade,
            wire: wire_module,
        };
        let mut diagnostic = |view: (DebugView, &str)| {
            if view.0 == DebugView::Wireframe {
                // One for all: it reads the vertices itself.
                let wire = debug(view, modules_of, &layouts, false, (false, true), &mut make)?;
                return Family::new(|_, _| Ok(wire));
            }
            Family::new(|skinned, compact| {
                let of = (skinned, compact);
                debug(view, modules_of, &layouts, false, of, &mut make)
            })
        };
        let [a, b, c, d, e] = DEBUG;
        let debug = [
            diagnostic(a)?,
            diagnostic(b)?,
            diagnostic(c)?,
            diagnostic(d)?,
            diagnostic(e)?,
        ];
        let mut lit_passes = |defs, module, layout| {
            let shader = Shader {
                root: "pragma::lit",
                defs,
                module,
                tangents: false,
            };
            Lit::new(|entry, ids| {
                Family::new(|skinned, compact| {
                    let of = (skinned, compact);
                    lit(
                        shader,
                        layout,
                        false,
                        of,
                        Surface::opaque(entry, ids),
                        &mut make,
                    )
                })
            })
        };
        let lit = Fading {
            whole: lit_passes(NONE, lit_module, layouts.lit)?,
            fading: lit_passes(FADE, lit_fade, layouts.lit)?,
        };
        let inputs = match input_modules {
            Some([whole, fading]) => Some(Fading {
                whole: lit_passes(INPUTS, whole, layouts.inputs)?,
                fading: lit_passes(FADE_INPUTS, fading, layouts.inputs)?,
            }),
            None => None,
        };
        let sky_ids = sky(sky_module, sky_layout, true, &mut make)?;
        let sky = sky(sky_module, sky_layout, false, &mut make)?;
        let mut depth_family = |module, fades| {
            Family::new(|skinned, compact| {
                let of = (skinned, compact);
                depth(
                    module,
                    DepthCut::fades(fades),
                    layouts.lit,
                    false,
                    of,
                    &mut make,
                )
            })
        };
        let depth = Fading {
            whole: depth_family(depth_module, false)?,
            fading: depth_family(depth_fade, true)?,
        };
        let id_view_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d object id view (group 1)"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Uint,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })?;
        let id_view_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("3d object id view"),
            bind_group_layouts: &[scene.view, id_view_layout],
        })?;
        let id_view = cache.startup(
            device,
            "pragma::object_id_view",
            &RenderPipelineDescriptor {
                label: Some("3d object id view"),
                layout: id_view_pipeline_layout,
                vertex: VertexState {
                    module: id_view_module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: id_view_module,
                    entry_point: Some("fs"),
                    targets: SceneLayouts::color_targets(false),
                }),
            },
        )?;
        for module in modules {
            cx.release_shader_module(module)?;
        }
        Ok(Self {
            depth,
            lit,
            inputs,
            debug,
            wire_layout,
            sky,
            sky_ids,
            id_view,
            id_view_layout,
            scene,
            materials,
            layouts,
            sky_layout,
            no_module: depth_module,
        })
    }

    /// Registers the pipelines of a material type. Nothing is compiled.
    pub(crate) fn register(
        &self,
        cx: &mut InitContext<'_>,
        kind: &MaterialType,
    ) -> Result<TypeKeys, RenderError> {
        let (root, two_sided, maps) = (kind.root, kind.two_sided, kind.maps);
        let with_inputs = self.inputs.is_some();
        for (defs, needed) in [
            (NONE, true),
            (FADE, true),
            (INPUTS, with_inputs),
            (FADE_INPUTS, with_inputs),
        ] {
            if needed {
                cx.shaders().check_variant(root, defs)?;
            }
        }
        let module = cx.any_module();
        let (_, cache) = cx.pipeline_parts();
        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            cache.register(root, defs, desc)
        };
        let (lit_layout, inputs_layout) = if maps {
            (self.layouts.maps, self.layouts.maps_inputs)
        } else {
            (self.layouts.lit, self.layouts.inputs)
        };
        Family::new(|skinned, compact| {
            let of = (skinned, compact);
            let mut passes = |defs, layout| {
                let shader = Shader {
                    root,
                    defs,
                    module,
                    tangents: maps,
                };
                Lit::new(|entry, ids| {
                    lit(
                        shader,
                        layout,
                        two_sided,
                        of,
                        Surface::opaque(entry, ids),
                        &mut make,
                    )
                })
            };
            Ok(TypePasses {
                lit: Fading {
                    whole: passes(NONE, lit_layout)?,
                    fading: passes(FADE, lit_layout)?,
                },
                inputs: if with_inputs {
                    Some(Fading {
                        whole: passes(INPUTS, inputs_layout)?,
                        fading: passes(FADE_INPUTS, inputs_layout)?,
                    })
                } else {
                    None
                },
                sided: if two_sided {
                    let mut place = |fades| {
                        depth(
                            module,
                            DepthCut::fades(fades),
                            self.layouts.lit,
                            true,
                            of,
                            &mut make,
                        )
                    };
                    let depth = Fading {
                        whole: place(false)?,
                        fading: place(true)?,
                    };
                    let modules = DebugModules {
                        lit: module,
                        lit_fade: module,
                        wire: module,
                    };
                    let mut view = |view| debug(view, modules, &self.layouts, true, of, &mut make);
                    let [a, b, c, d, e] = DEBUG;
                    Some(Sided {
                        depth,
                        debug: [view(a)?, view(b)?, view(c)?, view(d)?, view(e)?],
                    })
                } else {
                    None
                },
                maps,
                ready: ALL_PASSES,
            })
        })
    }

    /// Asks for the pipeline of the background, with four samples.
    pub(crate) fn request_sky(
        &self,
        cx: &mut PrepareContext<'_>,
        executor: &Executor,
        ids: bool,
    ) -> Result<RuntimePipeline, RenderError> {
        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            let code = cx.shader_code(root, defs)?;
            cx.request_pipeline(&code, &with_samples(desc, 4), executor)
        };
        sky(self.no_module, self.sky_layout, ids, &mut make)
    }

    /// Asks for the pipeline `of` for targets with `samples`. `code` is that of its variant.
    pub(crate) fn request(
        &self,
        cx: &mut PrepareContext<'_>,
        executor: &Executor,
        of: Combo,
        samples: u32,
        (two_sided, maps): (bool, bool),
        code: Option<&ShaderCode>,
    ) -> Result<RuntimePipeline, RenderError> {
        let module = self.no_module;
        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            // The passes that need not know the type have shaders of the library.
            let code = match code {
                Some(code) => code.clone(),
                None => cx.shader_code(root, defs)?,
            };
            cx.request_pipeline(&code, &with_samples(desc, samples), executor)
        };
        match of {
            Combo::Lit {
                layout: (compact, skinned),
                inputs,
                ids,
                lights,
                ..
            } => {
                let layout = match (maps, inputs) {
                    (false, false) => self.layouts.lit,
                    (false, true) => self.layouts.inputs,
                    (true, false) => self.layouts.maps,
                    (true, true) => self.layouts.maps_inputs,
                };
                let shader = Shader {
                    root: code.map_or("", ShaderCode::name),
                    // The code is that of the variant already.
                    defs: NONE,
                    module,
                    tangents: maps,
                };
                let entry = match (ids, lights) {
                    (false, false) => "fs",
                    (true, false) => "fs_ids",
                    (false, true) => "fs_lights",
                    (true, true) => "fs_lights_ids",
                };
                let place = (skinned, compact);
                lit(
                    shader,
                    layout,
                    two_sided,
                    place,
                    Surface::opaque(entry, ids),
                    &mut make,
                )
            }
            Combo::Depth {
                layout: (compact, skinned),
                fade,
            } => {
                let place = (skinned, compact);
                depth(
                    module,
                    DepthCut::fades(fade),
                    self.layouts.lit,
                    two_sided,
                    place,
                    &mut make,
                )
            }
            Combo::Debug {
                layout: (compact, skinned),
                view,
            } => {
                let modules = DebugModules {
                    lit: module,
                    lit_fade: module,
                    wire: module,
                };
                let view = *DEBUG
                    .get(view)
                    .ok_or(RenderError::invalid("debug view", "unknown"))?;
                let place = (skinned, compact);
                debug(view, modules, &self.layouts, two_sided, place, &mut make)
            }
        }
    }

    /// Makes the pipeline `of` for targets with the samples of its mode. `root` is that of the type's own
    /// shader.
    pub(crate) fn extra<T>(
        &self,
        of: ExtraOf,
        root: &str,
        (two_sided, maps): (bool, bool),
        make: &mut Make<'_, T>,
    ) -> Result<T, RenderError> {
        let variant = of.extra.variant(of.mode);
        let defs = variant.map_or(Vec::new(), |at| defs_of(root, at));
        let (compact, skinned) = of.layout;
        let place = (skinned, compact);
        let samples = of.mode.samples();
        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            make(root, defs, &with_samples(desc, samples))
        };
        let module = self.no_module;
        let shapes = root == IMPOSTOR_ROOT;
        if shapes && variant.is_none() {
            let layout = self.layouts.maps;
            let targets = [Some(target(SCENE_NORMALS_FORMAT))];
            let normals = matches!(of.extra, Extra::Normals { .. });
            let surface = Surface {
                entry: if normals { "fs_normals" } else { "fs" },
                targets: if normals { &targets } else { &[] },
                depth: depth_state(true, CompareFunction::Greater),
            };
            let vertex = if normals { "vs_normals" } else { "vs" };
            return impostor(
                (IMPOSTOR_DEPTH, NONE),
                vertex,
                module,
                layout,
                surface,
                &mut make,
            );
        }
        if let Extra::Normals { cut } = of.extra {
            let layout = self.layouts.lit;
            return normals(module, cut, layout, two_sided, place, &mut make);
        }
        if variant.is_none() {
            let layout = self.layouts.lit;
            return depth(module, DepthCut::Alpha, layout, two_sided, place, &mut make);
        };
        let shader = Shader {
            root,
            defs: &defs,
            module,
            tangents: maps,
        };
        let fine = match of.extra {
            Extra::Fine { fine, .. } => Some(fine.without_probes().is_some()),
            _ => None,
        };
        let layout = match (maps, of.extra.lighting()) {
            (false, _) if fine == Some(false) => self.layouts.rich,
            (true, _) if fine == Some(false) => self.layouts.maps_rich,
            (false, _) if fine.is_some() => self.layouts.probes,
            (true, _) if fine.is_some() => self.layouts.maps_probes,
            (false, Lighting::Inputs) => self.layouts.inputs,
            (true, Lighting::Inputs) => self.layouts.maps_inputs,
            (false, Lighting::Shadows) => self.layouts.shadows,
            (true, Lighting::Shadows) => self.layouts.maps_shadows,
            (false, Lighting::Surroundings) => self.layouts.surroundings,
            (true, Lighting::Surroundings) => self.layouts.maps_surroundings,
            (false, _) => self.layouts.lit,
            (true, _) => self.layouts.maps,
        };
        let over = depth_state(false, CompareFunction::GreaterEqual);
        let surface = match of.extra {
            Extra::Blended { unlit, .. } => Surface {
                entry: "fs_blend",
                targets: if unlit { &BLEND_UNLIT } else { &BLEND },
                depth: over,
            },
            Extra::BlendedIds => Surface {
                entry: "fs_blend_ids",
                targets: &IDS,
                depth: over,
            },
            Extra::BlendedSurrounded
            | Extra::Fine {
                form: Form::Blended,
                ..
            } => Surface {
                entry: "fs_blend",
                targets: &BLEND,
                depth: over,
            },
            Extra::Masked { ids, .. }
            | Extra::Shadowed { ids, .. }
            | Extra::Surrounded { ids, .. }
            | Extra::Fine { ids, .. } => {
                Surface::opaque(if ids { "fs_lights_ids" } else { "fs_lights" }, ids)
            }
            Extra::MaskedDepth | Extra::Normals { .. } => Surface::opaque("fs", false),
            // What is there is what was seen: from whichever side.
            Extra::ShadowLight => Surface {
                entry: "shadow_light",
                targets: SceneLayouts::color_targets(false),
                depth: depth_state(false, CompareFunction::Equal),
            },
            Extra::Value(value) => Surface {
                entry: value.entry(),
                targets: SceneLayouts::color_targets(false),
                depth: depth_state(false, CompareFunction::Equal),
            },
        };
        let two_sided = two_sided || matches!(of.extra, Extra::ShadowLight | Extra::Value(_));
        if shapes {
            return impostor((root, &defs), "vs", module, layout, surface, &mut make);
        }
        lit(shader, layout, two_sided, place, surface, &mut make)
    }

    /// Makes the pipeline that draws impostors into shadow maps.
    pub(crate) fn impostor_shadow<T>(&self, make: &mut Make<'_, T>) -> Result<T, RenderError> {
        let surface = Surface {
            entry: "fs_shadow",
            targets: &[],
            depth: depth_state(true, CompareFunction::Greater),
        };
        let (module, layout) = (self.no_module, self.layouts.maps);
        impostor((IMPOSTOR_DEPTH, NONE), "vs", module, layout, surface, make)
    }

    /// Makes the pipeline that takes the pictures of an impostor, for vertices that are compact or not and a material
    /// with maps or without.
    pub(crate) fn impostor_capture<T>(
        &self,
        (compact, maps, light): (bool, bool, bool),
        layout: PipelineLayout,
        make: &mut Make<'_, T>,
    ) -> Result<T, RenderError> {
        let module = self.no_module;
        let targets = FORMATS.map(|format| Some(target(format)));
        let targets = targets.get(..textures(light)).unwrap_or(&targets);
        with_vertices(false, compact, |name, buffers| {
            let mut attributes = attributes_of(buffers);
            if maps {
                attributes.push(GpuMesh::tangent_attribute(compact));
            }
            make(
                "pragma::impostor_capture",
                match (maps, light) {
                    (false, false) => NONE,
                    (true, false) => &[ON_CAPTURE],
                    (false, true) => &[ON_LIGHT],
                    (true, true) => &[ON_CAPTURE, ON_LIGHT],
                },
                &RenderPipelineDescriptor {
                    label: Some("impostor pictures"),
                    layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some(name),
                        buffers: &with_attributes(buffers, &attributes),
                    },
                    primitive: cull(false),
                    depth_stencil: Some(depth_state(true, CompareFunction::GreaterEqual)),
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some("fs"),
                        targets,
                    }),
                },
            )
        })
    }

    /// Makes the pipeline for the smaller levels of those pictures.
    pub(crate) fn impostor_levels<T>(
        &self,
        light: bool,
        layout: PipelineLayout,
        make: &mut Make<'_, T>,
    ) -> Result<T, RenderError> {
        let module = self.no_module;
        let targets = FORMATS.map(|format| Some(target(format)));
        make(
            "pragma::impostor_levels",
            if light { &[ON_LIGHT] } else { NONE },
            &RenderPipelineDescriptor {
                label: Some("impostor levels"),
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
                    entry_point: Some("fs"),
                    targets: targets.get(..textures(light)).unwrap_or(&targets),
                }),
            },
        )
    }

    /// What recipes name as their module, which is that of their root.
    pub(crate) const fn no_module(&self) -> ShaderModule {
        self.no_module
    }

    /// Makes the pipeline that draws objects of a vertex layout into shadow maps, both of their sides.
    pub(crate) fn shadow_depth<T>(
        &self,
        masked: bool,
        (compact, skinned): (bool, bool),
        make: &mut Make<'_, T>,
    ) -> Result<T, RenderError> {
        let mut make = |root: &str, defs: &Defs, desc: &RenderPipelineDescriptor<'_>| {
            let mut depth = depth_state(true, CompareFunction::Greater);
            // Away from the light: depth is reversed.
            depth.bias = DepthBiasState {
                slope_scale: SHADOW_SLOPE,
                ..DepthBiasState::default()
            };
            let desc = RenderPipelineDescriptor {
                label: Some("3d shadow"),
                depth_stencil: Some(depth),
                ..*desc
            };
            make(root, defs, &desc)
        };
        let cut = if masked {
            DepthCut::Alpha
        } else {
            DepthCut::None
        };
        let place = (skinned, compact);
        depth(
            self.no_module,
            cut,
            self.layouts.lit,
            true,
            place,
            &mut make,
        )
    }

    /// Makes a pipeline for the motion or the ids of a view that is smoothed over time.
    pub(crate) fn late<T>(
        &self,
        of: Late,
        (compact, skinned): (bool, bool),
        motion: PipelineLayout,
        make: &mut Make<'_, T>,
    ) -> Result<T, RenderError> {
        let module = self.no_module;
        let plain = [Some(target(SCENE_MOTION_FORMAT))];
        let cover = [Some(COVER)];
        let (root, entry, alpha) = match of {
            Late::Screen => ("pragma::motion", "fs_screen", false),
            Late::Moving => ("pragma::motion", "fs", false),
            Late::Shaped => ("pragma::motion", "fs", false),
            Late::Cover => ("pragma::motion", "fs", true),
            Late::Ids(IdCut::None, _) => ("pragma::object_ids", "fs", false),
            Late::Ids(IdCut::Mask, _) => ("pragma::object_ids", "fs_mask", true),
            Late::Ids(IdCut::Blend, _) => ("pragma::object_ids", "fs_blend", true),
            Late::Pictures => ("pragma::motion", "fs", false),
            Late::PictureIds => (IMPOSTOR_DEPTH, "fs_ids", false),
        };
        let (layout, sides, depth, targets) = match of {
            Late::Screen => (motion, true, None, &plain),
            // What is there is what was seen: from whichever side.
            Late::Moving | Late::Shaped => (
                motion,
                true,
                Some(depth_state(false, CompareFunction::Equal)),
                &plain,
            ),
            // It finds its own depth, a little nearer.
            Late::Pictures => (
                motion,
                true,
                Some(depth_state(false, CompareFunction::GreaterEqual)),
                &plain,
            ),
            Late::PictureIds => (
                self.layouts.maps,
                true,
                Some(depth_state(true, CompareFunction::Greater)),
                &IDS,
            ),
            Late::Cover => (
                motion,
                true,
                Some(depth_state(false, CompareFunction::GreaterEqual)),
                &cover,
            ),
            Late::Ids(IdCut::Blend, sides) => (
                self.layouts.lit,
                sides,
                Some(depth_state(false, CompareFunction::GreaterEqual)),
                &IDS,
            ),
            Late::Ids(_, sides) => (
                self.layouts.lit,
                sides,
                Some(depth_state(true, CompareFunction::Greater)),
                &IDS,
            ),
        };
        let mut make = |vertex: &str, buffers: &[VertexBufferLayout<'_>]| {
            make(
                root,
                match of {
                    Late::Pictures => &[ON_IMPOSTOR],
                    _ if alpha => ALPHA,
                    _ => NONE,
                },
                &RenderPipelineDescriptor {
                    label: Some("3d motion and ids"),
                    layout,
                    vertex: VertexState {
                        module,
                        entry_point: Some(vertex),
                        buffers,
                    },
                    primitive: cull(sides),
                    depth_stencil: depth,
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some(entry),
                        targets,
                    }),
                },
            )
        };
        if of == Late::Screen {
            return make("vs_screen", &[]);
        }
        if matches!(of, Late::Pictures | Late::PictureIds) {
            return make("vs", &[]);
        }
        with_vertices(skinned, compact, |name, buffers| {
            let mut attributes = attributes_of(buffers);
            attributes.retain(|a| match a.shader_location {
                1 => false,
                2 => alpha,
                _ => true,
            });
            if of == Late::Shaped {
                let before = [VertexAttribute {
                    format: VertexFormat::Float32x3,
                    offset: 0,
                    shader_location: 6,
                }];
                let own = with_attributes(buffers, &attributes);
                let [own] = own;
                let before = VertexBufferLayout {
                    attributes: &before,
                    ..own
                };
                let name = if skinned { "vs_morph_skin" } else { "vs_morph" };
                return make(name, &[own, before]);
            }
            make(name, &with_attributes(buffers, &attributes))
        })
    }

    /// Registers those of [`DebugView::Normals`] for materials with maps.
    pub(crate) fn register_map_normals(
        &self,
        cx: &mut InitContext<'_>,
    ) -> Result<Family<PipelineKey>, RenderError> {
        let module = cx.any_module();
        let (_, cache) = cx.pipeline_parts();
        Family::new(|skinned, compact| {
            with_vertices(skinned, compact, |name, buffers| {
                let mut attributes = attributes_of(buffers);
                attributes.push(GpuMesh::tangent_attribute(compact));
                cache.register(
                    "pragma::lit_maps",
                    NONE,
                    &RenderPipelineDescriptor {
                        label: Some("normals with maps"),
                        layout: self.layouts.maps,
                        vertex: VertexState {
                            module,
                            entry_point: Some(name),
                            buffers: &with_attributes(buffers, &attributes),
                        },
                        primitive: cull(false),
                        depth_stencil: Some(depth_state(false, CompareFunction::Equal)),
                        multisample: MultisampleState::default(),
                        fragment: Some(FragmentState {
                            module,
                            entry_point: Some("normals"),
                            targets: SceneLayouts::color_targets(false),
                        }),
                    },
                )
            })
        })
    }

    /// The pipelines as they are after hot reloads.
    pub(crate) fn current(mut self, cx: &PrepareContext<'_>) -> Self {
        let lit = self.lit.each().into_iter();
        let inputs = self.inputs.iter_mut().flat_map(Fading::each);
        let families = lit
            .chain(inputs)
            .flat_map(Lit::each)
            .chain(self.depth.each())
            .chain(&mut self.debug);
        for handle in families.flat_map(Family::each).chain([
            &mut self.sky,
            &mut self.sky_ids,
            &mut self.id_view,
        ]) {
            *handle = cx.current_pipeline(*handle);
        }
        self
    }
}

/// The color targets of the scene, with and without object ids.
pub(crate) static COLOR: [Option<ColorTargetState>; 1] = [Some(target(SCENE_COLOR_FORMAT))];
pub(crate) static COLOR_IDS: [Option<ColorTargetState>; 2] = [
    Some(target(SCENE_COLOR_FORMAT)),
    Some(target(OBJECT_ID_FORMAT)),
];

/// Over the scene, with colors that are multiplied by their opacity already. The alpha of the target is
/// how much of it is light of the scene (DECISIONS.md #113): what is unlit adds none.
static BLEND: [Option<ColorTargetState>; 1] = [Some(over(BlendFactor::One))];
static BLEND_UNLIT: [Option<ColorTargetState>; 1] = [Some(over(BlendFactor::Zero))];
/// The object ids alone.
static IDS: [Option<ColorTargetState>; 1] = [Some(target(OBJECT_ID_FORMAT))];

const fn over(alpha: BlendFactor) -> ColorTargetState {
    ColorTargetState {
        format: SCENE_COLOR_FORMAT,
        blend: Some(BlendState {
            color: over_part(BlendFactor::One),
            alpha: over_part(alpha),
        }),
        write_mask: pragma_renderer_core::pragma_rhi::ColorWrites::ALL,
    }
}

const fn over_part(src_factor: BlendFactor) -> BlendComponent {
    BlendComponent {
        src_factor,
        dst_factor: BlendFactor::OneMinusSrcAlpha,
        operation: BlendOperation::Add,
    }
}

const fn target(format: pragma_renderer_core::pragma_rhi::TextureFormat) -> ColorTargetState {
    ColorTargetState {
        format,
        blend: None,
        write_mask: pragma_renderer_core::pragma_rhi::ColorWrites::ALL,
    }
}
