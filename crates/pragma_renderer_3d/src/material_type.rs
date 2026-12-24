//! Material types (DECISIONS.md #100, #101): shaders of others for the meshes of the scene.

use pragma_renderer_core::pragma_rhi::RenderPipeline;
use pragma_renderer_core::{InitContext, PrepareContext, RenderError, ShaderPackage};

use crate::pipelines::{Family, Pipelines, TypeKeys, TypePipelines, resolve};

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
}

impl MaterialType {
    /// A type with one side.
    #[must_use]
    pub const fn new(package: &'static ShaderPackage, root: &'static str) -> Self {
        Self {
            package,
            root,
            two_sided: false,
        }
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
}

impl MaterialShading {
    /// A shading with all parameters 0.
    #[must_use]
    pub const fn new(kind: MaterialTypeId) -> Self {
        Self {
            kind,
            parameters: [[0.0; 4]; 8],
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
                .and_then(|()| pipelines.register(cx, kind.root, kind.two_sided));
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
