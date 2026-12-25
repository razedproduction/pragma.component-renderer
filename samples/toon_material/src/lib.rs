//! A cartoon look as a material type: light in flat bands and a bright rim.
//!
//! The shader is `shaders/toon/cel.slang`; `python tools/shaders.py build samples/toon_material/shaders`
//! in the repository's root compiles it. This file only says which type it is and what its parameters are.
//!
//! ```no_run
//! use pragma_renderer::core::{MaterialDesc, SceneCommands};
//! use pragma_renderer::d3::{Scene3d, Scene3dCommands};
//! use toon_material::{Toon, ToonTypes};
//!
//! let mut scene = Scene3d::new();
//! let types = ToonTypes::add_to(&mut scene);
//! // The scene goes to the renderer; then, in any frame:
//! fn paint(commands: &mut SceneCommands, types: ToonTypes) {
//!     let material = commands.add_material(MaterialDesc::default());
//!     commands.set_material_shading(material, Some(Toon::default().shading(types.solid)));
//! }
//! ```

use pragma_renderer::core::{LinearRgba, ShaderPackage, TextureId};
use pragma_renderer::d3::{MaterialShading, MaterialType, MaterialTypeId, Scene3d};

/// The compiled shaders.
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The types of a scene.
#[derive(Debug, Clone, Copy)]
pub struct ToonTypes {
    /// For closed meshes.
    pub solid: MaterialTypeId,
    /// For meshes that are seen from both sides, such as leaves and cloth.
    pub sheet: MaterialTypeId,
    /// For thin cloth: as [`sheet`](Self::sheet), with the maps of the material, and light comes through
    /// where the first texture of the type is dark ([`Toon::cloth`]).
    pub cloth: MaterialTypeId,
}

impl ToonTypes {
    /// Adds the types to a scene, before it goes to the renderer.
    pub fn add_to(scene: &mut Scene3d) -> Self {
        Self {
            solid: scene.add_material_type(MaterialType::new(&SHADERS, "toon::solid")),
            sheet: scene
                .add_material_type(MaterialType::new(&SHADERS, "toon::sheet").with_two_sides()),
            cloth: scene.add_material_type(
                MaterialType::new(&SHADERS, "toon::cloth")
                    .with_two_sides()
                    .with_maps(),
            ),
        }
    }
}

/// The parameters of a cartoon material. Its color, texture and emission are those of the
/// `MaterialDesc`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Toon {
    /// How many steps there are from dark to bright.
    pub bands: f32,
    /// How soft the steps are, 0 to 1.
    pub softness: f32,
    /// A factor on the ambient light, which fills the shade.
    pub shade: LinearRgba,
    /// The color of the rim.
    pub rim: LinearRgba,
    /// How far the surface turns away where the rim begins: 0 everywhere, 1 nowhere.
    pub rim_start: f32,
}

impl Default for Toon {
    fn default() -> Self {
        Self {
            bands: 3.0,
            softness: 0.06,
            shade: LinearRgba::rgb(0.55, 0.6, 0.85),
            rim: LinearRgba::rgb(0.95, 0.95, 0.9),
            rim_start: 0.72,
        }
    }
}

impl Toon {
    /// The shading for a material, with one of [`ToonTypes`].
    #[must_use]
    pub fn shading(&self, kind: MaterialTypeId) -> MaterialShading {
        let mut shading = MaterialShading::new(kind);
        let [r, g, b, _] = self.rim.to_array();
        let rows = [
            [self.bands, self.softness, 0.0, 0.0],
            self.shade.to_array(),
            [r, g, b, self.rim_start],
        ];
        for (to, from) in shading.parameters.iter_mut().zip(rows) {
            *to = from;
        }
        shading
    }

    /// The shading for [`ToonTypes::cloth`]. `thickness` has it in the red channel, 0 to 1; without a
    /// texture no light comes through.
    #[must_use]
    pub fn cloth(&self, types: ToonTypes, thickness: Option<TextureId>) -> MaterialShading {
        let mut shading = self.shading(types.cloth);
        shading.textures = [thickness, None];
        shading
    }
}
