//! Material types (DECISIONS.md #100, #101): shaders of others for the meshes of the scene.

use pragma_renderer_core::pragma_rhi::RenderPipeline;
use pragma_renderer_core::{
    InitContext, PipelineKey, PrepareContext, RenderError, ShaderPackage, TextureId,
};

use crate::pipelines::{Family, LAYOUTS, Pipelines, TypeKeys, TypePipelines, resolve};

/// A material type: a shader of one's own for meshes, with parameters of its own. It works with
/// everything meshes do: batches, lights in clusters, the depth prepass, fades between levels of
/// detail, object ids, skins and debug views.
///
/// The shader is a Slang root that implements `IMaterialShader` of `pragma.material` and includes
/// `pragma/material_entries.slang`; `docs/extensions.md` shows one. Give the type to
/// [`Scene3d::add_material_type`](crate::Scene3d::add_material_type), and a material to the type with
/// [`Scene3dCommands::set_material_shading`](crate::Scene3dCommands::set_material_shading).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct MaterialType {
    /// The package that has the shader.
    pub package: &'static ShaderPackage,
    /// The name of the root, such as `game::toon`. It has the variants `FADE`, and for a scene with
    /// lighting inputs `INPUTS` and both.
    pub root: &'static str,
    /// Draws both sides of each triangle. The shader defines `MATERIAL_TWO_SIDED` as 1, so that the
    /// normal points to the side that is seen.
    pub two_sided: bool,
    /// The shader gets the maps of its materials, and [`MaterialShading::textures`]. It defines
    /// `MATERIAL_MAPS` as 1; without that, or with it for a type that does not say so, the pipelines
    /// fail and the materials are drawn as built in.
    pub maps: bool,
}

impl MaterialType {
    /// A type with one side.
    #[must_use]
    pub const fn new(package: &'static ShaderPackage, root: &'static str) -> Self {
        Self {
            package,
            root,
            two_sided: false,
            maps: false,
        }
    }

    /// The type with [`maps`](Self::maps).
    #[must_use]
    pub const fn with_maps(mut self) -> Self {
        self.maps = true;
        self
    }

    /// The type with [`two_sided`](Self::two_sided).
    #[must_use]
    pub const fn with_two_sides(mut self) -> Self {
        self.two_sided = true;
        self
    }
}

/// A [`MaterialType`] of one [`Scene3d`](crate::Scene3d).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialTypeId(u32);

impl MaterialTypeId {
    /// For batches and draws: 0 is the built-in type.
    pub(crate) const fn order(self) -> u32 {
        self.0
    }
}

/// How a material is drawn instead of the built-in way.
///
/// The values of its [`MaterialDesc`](pragma_renderer_core::MaterialDesc) stay: the shader may use
/// them, and until the pipelines of the type are compiled the material is drawn with them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialShading {
    /// The type.
    pub kind: MaterialTypeId,
    /// What `material_parameters` gives the shader. The type says what is what.
    pub parameters: [[f32; 4]; 8],
    /// What `type_texture_0` and `type_texture_1` of `pragma.maps` read, in any format; white where
    /// there is none. Only for a type [`with_maps`](MaterialType::with_maps), others ignore them.
    pub textures: [Option<TextureId>; 2],
}

impl MaterialShading {
    /// A shading with all parameters 0 and no textures.
    #[must_use]
    pub const fn new(kind: MaterialTypeId) -> Self {
        Self {
            kind,
            parameters: [[0.0; 4]; 8],
            textures: [None; 2],
        }
    }

    pub(crate) fn bytes(&self) -> [u8; 128] {
        let mut bytes = [0; 128];
        let mut w = pragma_renderer_core::ByteWriter::new(&mut bytes);
        for row in &self.parameters {
            w.f32s(row);
        }
        bytes
    }
}

#[derive(Debug)]
struct Entry {
    kind: MaterialType,
    /// Why it cannot be used.
    keys: Result<TypeKeys, RenderError>,
    /// The vertex layouts that batches have.
    used: Family<bool>,
}

/// The built-in pipelines for materials with maps (DECISIONS.md #116): made when they are needed.
#[derive(Debug, Default)]
pub(crate) struct MapPipelines {
    keys: Option<(TypeKeys, Family<PipelineKey>)>,
    used: Family<bool>,
}

impl MapPipelines {
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        pipelines: &Pipelines,
    ) -> Result<(), RenderError> {
        let kind = MaterialType::new(&crate::SHADERS, "pragma::lit_maps").with_maps();
        let keys = pipelines.register(cx, &kind)?;
        self.keys = Some((keys, pipelines.register_map_normals(cx)?));
        Ok(())
    }

    /// Takes over which vertex layouts are drawn with maps: compact, skinned.
    pub(crate) fn use_for(&mut self, batches: impl Iterator<Item = (bool, bool)>) {
        self.used = Family::default();
        for (compact, skinned) in batches {
            *self.used.pick_mut(compact, skinned) = true;
        }
    }

    /// The pipelines of this frame. Those of a vertex layout that is new are compiled now; with
    /// `normals` also those of that debug view.
    pub(crate) fn resolve(
        &self,
        cx: &mut PrepareContext<'_>,
        stand_in: RenderPipeline,
        normals: bool,
        passes: &mut TypePipelines,
        shown: &mut Family<Option<RenderPipeline>>,
    ) -> Result<(), RenderError> {
        (*passes, *shown) = Default::default();
        let Some((keys, normal_keys)) = &self.keys else {
            return Ok(());
        };
        for (compact, skinned) in LAYOUTS {
            if !self.used.pick(compact, skinned) {
                continue;
            }
            cx.compile_now(keys.pick_ref(compact, skinned).keys())?;
            if normals {
                let key = normal_keys.pick(compact, skinned);
                cx.compile_now([key])?;
                *shown.pick_mut(compact, skinned) = cx.pipeline(key, None);
            }
        }
        *passes = resolve(keys, &self.used, cx, stand_in);
        Ok(())
    }
}

/// The types of a scene.
#[derive(Debug, Default)]
pub(crate) struct MaterialTypes(Vec<Entry>);

impl MaterialTypes {
    pub(crate) fn add(&mut self, kind: MaterialType) -> MaterialTypeId {
        self.0.push(Entry {
            kind,
            keys: Err(RenderError::invalid("material type", "not initialized")),
            used: Family::default(),
        });
        MaterialTypeId(u32::try_from(self.0.len()).unwrap_or(u32::MAX))
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the scene has `id`.
    pub(crate) fn contains(&self, id: MaterialTypeId) -> bool {
        id.0 != 0 && (id.0 as usize) <= self.0.len()
    }

    /// Registers the pipelines. A type that has none is drawn as the built-in one, and the frames say
    /// why: the scene goes on without it.
    pub(crate) fn init(&mut self, cx: &mut InitContext<'_>, pipelines: &Pipelines) {
        for entry in &mut self.0 {
            let kind = entry.kind;
            entry.keys = cx
                .shaders()
                .add_package(kind.package)
                .map_err(RenderError::from)
                .and_then(|()| pipelines.register(cx, &kind));
        }
    }

    /// Takes over which vertex layouts are drawn with which type: the type's number, compact, skinned.
    pub(crate) fn use_for(&mut self, batches: impl Iterator<Item = (u32, bool, bool)>) {
        for entry in &mut self.0 {
            entry.used = Family::default();
        }
        for (kind, compact, skinned) in batches {
            let at = (kind as usize).checked_sub(1);
            if let Some(entry) = at.and_then(|at| self.0.get_mut(at)) {
                *entry.used.pick_mut(compact, skinned) = true;
            }
        }
    }

    /// The pipelines of this frame, by the type's number less one.
    pub(crate) fn resolve(
        &self,
        cx: &mut PrepareContext<'_>,
        stand_in: RenderPipeline,
        out: &mut Vec<TypePipelines>,
    ) {
        out.clear();
        for entry in &self.0 {
            out.push(match &entry.keys {
                Ok(keys) => resolve(keys, &entry.used, cx, stand_in),
                Err(error) => {
                    cx.skipped("material type", 1, error.clone());
                    TypePipelines::default()
                }
            });
        }
    }
}
