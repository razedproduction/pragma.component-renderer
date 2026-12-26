//! Skin, wax and leaves as a material type: the edge of the light is soft and has a tint, and light comes
//! through thin parts.
//!
//! The shader is `shaders/soft/scatter.slang`; `python tools/shaders.py build samples/soft_materials/shaders`
//! in the repository's root compiles it. There is no pass and no texture of its own: it costs a few
//! instructions for each light. Light does not know what is between it and a surface, so what is behind
//! something thick needs a thickness that says so.
//!
//! The types can be there before the renderer ([`SoftTypes::add_to`]) or come while it runs
//! ([`SoftTypes::add_with`]):
//!
//! ```no_run
//! use pragma_renderer::core::{MaterialDesc, SceneCommands};
//! use pragma_renderer::d3::Scene3dCommands;
//! use soft_materials::{Soft, SoftTypes};
//!
//! fn paint(commands: &mut SceneCommands) -> Result<(), pragma_renderer::core::RenderError> {
//!     let types = SoftTypes::add_with(commands)?;
//!     let material = commands.add_material(MaterialDesc::default());
//!     commands.set_material_shading(material, Some(Soft::WAX.shading(types.solid)));
//!     Ok(())
//! }
//! ```

use pragma_renderer::core::{LinearRgba, RenderError, SceneCommands, ShaderPackage, TextureId};
use pragma_renderer::d3::{
    MaterialProgram, MaterialShading, MaterialType, MaterialTypeId, Scene3d, Scene3dCommands,
};

/// The compiled shaders.
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The type for closed meshes.
pub const SOLID: MaterialType = MaterialType::new(&SHADERS, "soft::solid").with_maps();
/// The type for meshes that are seen from both sides.
pub const LEAF: MaterialType = MaterialType::new(&SHADERS, "soft::leaf")
    .with_two_sides()
    .with_maps();

/// To replace [`SOLID`] with while its parameters are chosen: shows how thick it takes a thing for.
pub const THICKNESS: MaterialType = MaterialType::new(&SHADERS, "soft::thickness").with_maps();

/// The types of a scene.
#[derive(Debug, Clone, Copy)]
pub struct SoftTypes {
    /// [`SOLID`].
    pub solid: MaterialTypeId,
    /// [`LEAF`].
    pub leaf: MaterialTypeId,
}

impl SoftTypes {
    /// Adds the types to a scene, before it goes to the renderer.
    pub fn add_to(scene: &mut Scene3d) -> Self {
        Self {
            solid: scene.add_material_type(SOLID),
            leaf: scene.add_material_type(LEAF),
        }
    }

    /// Adds the types while the renderer runs. It needs no compiler, only `Scene3d::with_executor`.
    ///
    /// # Errors
    ///
    /// The shaders were compiled for another version of the renderer.
    pub fn add_with(commands: &mut SceneCommands) -> Result<Self, RenderError> {
        let (solid, leaf) = (
            MaterialProgram::from_package(&SOLID)?,
            MaterialProgram::from_package(&LEAF)?,
        );
        Ok(Self {
            solid: commands.add_material_type(solid),
            leaf: commands.add_material_type(leaf),
        })
    }
}

/// The parameters of a soft material. Its color, roughness, maps and emission are those of the
/// `MaterialDesc`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Soft {
    /// How far the light goes around its edge, for each color: 0 as on a hard surface, 1 to the other
    /// side. More red than blue gives the edge the tint of skin. Alpha is not used.
    pub edge: LinearRgba,
    /// How thick the thing is, in meters; times the red channel of the texture, if there is one.
    pub thickness: f32,
    /// How deep light goes until a third of it is left, in meters, for each color. Alpha is not used.
    pub depth: LinearRgba,
    /// How much the shape bends light on its way through: 0 to 1. More makes round things glow at the rim.
    pub bend: f32,
}

impl Soft {
    /// Skin. An ear is about 0.1 thick in a head of 1.
    pub const SKIN: Self = Self {
        edge: LinearRgba::rgb(0.45, 0.16, 0.1),
        thickness: 1.0,
        depth: LinearRgba::rgb(0.22, 0.05, 0.025),
        bend: 0.2,
    };
    /// Wax.
    pub const WAX: Self = Self {
        edge: LinearRgba::rgb(0.6, 0.45, 0.3),
        thickness: 0.5,
        depth: LinearRgba::rgb(0.5, 0.3, 0.14),
        bend: 0.5,
    };
    /// A leaf of a plant.
    pub const LEAF: Self = Self {
        edge: LinearRgba::rgb(0.2, 0.3, 0.1),
        thickness: 0.001,
        depth: LinearRgba::rgb(0.0011, 0.0022, 0.0004),
        bend: 0.1,
    };

    /// The shading for a material, with one of [`SoftTypes`].
    #[must_use]
    pub fn shading(&self, kind: MaterialTypeId) -> MaterialShading {
        let mut shading = MaterialShading::new(kind);
        let [er, eg, eb, _] = self.edge.to_array();
        let [dr, dg, db, _] = self.depth.to_array();
        let rows = [[er, eg, eb, self.thickness], [dr, dg, db, self.bend]];
        for (to, from) in shading.parameters.iter_mut().zip(rows) {
            *to = from;
        }
        shading
    }

    /// The same with a texture that scales the thickness, in its red channel.
    #[must_use]
    pub fn with_map(&self, kind: MaterialTypeId, thickness: TextureId) -> MaterialShading {
        let mut shading = self.shading(kind);
        shading.textures = [Some(thickness), None];
        shading
    }
}
