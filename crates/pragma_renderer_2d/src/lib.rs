//! 2D rendering for the pragma renderer: sprites, tile maps, text, shapes, 2D cameras and the UI path.
//!
//! **[`Scene2d`]** draws sprites, in views of [`Camera2d`]s and of 3D cameras. [`Scene2dCommands`]
//! puts all of it into the commands of a frame: [`Sprite`]s that stay or are there for one frame,
//! cameras with an optional pixel-perfect picture, and [`Layer`]s that lie in the world, in nits before
//! the tone curve, or over the finished picture. [`SpriteAtlas`] names the parts of a texture.
//! (DECISIONS.md #144 to #153)
//!
//! What a sprite can be is a [`Drawable`]: also a [`TileMap`] of up to thousands of tiles to each side,
//! a [`NineSlice`] whose borders keep their size, a [`Text`] of glyphs from an atlas, or a [`Shape`]
//! made from its distance. All of them share layers, order, blend modes, cameras and picks.
//! (DECISIONS.md #156 to #161)
//!
//! **[`UiRenderer`]** draws indexed, textured triangle lists with a scissor rectangle for each batch
//! after everything else, at the native resolution of each surface (DECISIONS.md #35, #55). It is fed
//! by [`UiCommands`] with texture pages (glyph atlases, images; partial updates) and retained
//! [`UiFrame`]s. Libraries for immediate-mode UI emit this format, so a UI renderer
//! (pragma.component-ui) is a thin adapter.
//!
//! Each is a render feature of `pragma_renderer_core`; a program lists those that it needs. A game in
//! 2D without `Scene3d` has no pipeline, buffer or pass of the 3D scene.
//!
//! A [`Light2d`] lights the world layers of 2D views, with shadows ([`Shadow2d`]) of sprites, tile maps and
//! [`Occluder2d`]s if it asks for them. (DECISIONS.md #162 to #168, #206)
//!
//! ```
//! // Built on the renderer core, whose version it shares (lockstep, DECISIONS.md #4).
//! use pragma_renderer_2d::pragma_renderer_core::RenderError;
//! # let _ = std::marker::PhantomData::<RenderError>;
//! ```
#![forbid(unsafe_code)]

use pragma_renderer_core::ShaderPackage;

#[cfg(test)]
#[path = "../../pragma_renderer_core/tests/support/spirv.rs"]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod spirv;

mod atlas;
mod camera;
mod drawable;
mod layer;
mod light;
mod occluder;
mod scene;
mod shape;
mod slice;
mod sprite;
mod text;
mod tiles;
mod ui;

pub use atlas::SpriteAtlas;
pub use camera::{Camera2d, Camera2dId, CameraSize, PixelFit, PixelPerfect};
pub use drawable::Drawable;
pub use layer::{Layer, LayerDesc, LayerSpace, SpriteOrder};
pub use light::{
    DirectionalLight2d, GlobalLight2d, Light2d, Light2dId, Light2dSettings, PointLight2d, Shadow2d,
    Shadow2dSettings, SpotLight2d,
};
pub use occluder::{Occluder2d, Occluder2dId, Polygon2d};
pub use scene::{Scene2d, Scene2dCommands};
pub use shape::{LineCap, Shape, ShapeBorder, ShapeForm};
pub use slice::{Borders, NineSlice, SliceFill};
pub use sprite::{
    Sprite, SpriteBlend, SpriteError, SpriteFilter, SpriteId, SpriteTransform, TexelRect,
    TextureAlpha, premultiply,
};
pub use text::{Glyph, GlyphAtlas, Text, TextOutline, TextShadow};
pub use tiles::{Tile, TileAnimation, TileFrame, TileMap, TileRegion, TileSet, Tiles};

pub use ui::{
    UiBatch, UiCommand, UiCommands, UiError, UiFilter, UiFrame, UiRenderer, UiTexture,
    UiTextureDesc, UiTextureFormat, UiTextureId, UiVertex, ui_color,
};

/// The shader modules of the 2D path.
///
/// ```
/// let modules: Vec<_> = pragma_renderer_2d::SHADERS.modules().collect();
/// let kinds = ["pragma::glyphs", "pragma::shapes", "pragma::slices", "pragma::sprite", "pragma::tiles"];
/// assert!(kinds.iter().all(|kind| modules.contains(kind)));
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// The renderer core this crate is built on.
pub use pragma_renderer_core;
