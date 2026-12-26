//! Everything that has a place in the order of the layers (DECISIONS.md #156).

use crate::{NineSlice, Shape, Sprite, Text, TileMap};

/// What a layer can have in it. All kinds are in one order, by layer, height and turn, and share what
/// [`Sprite`] says of place, color, blending, frame and object. The commands take each kind as it is.
///
/// ```
/// use pragma_renderer_2d::pragma_renderer_core::{IdSpace, SceneCommands};
/// use pragma_renderer_2d::{Drawable, Scene2dCommands, Shape, ShapeForm, Sprite};
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// commands.spawn_sprite(Sprite::default());
/// let ball = Shape::new(ShapeForm::Circle { radius: 0.5 });
/// commands.spawn_sprite(ball);
/// assert!(matches!(Drawable::from(ball), Drawable::Shape(_)));
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Drawable {
    /// A picture.
    Sprite(Sprite),
    /// A picture with borders that keep their size.
    NineSlice(NineSlice),
    /// Glyphs of an atlas.
    Text(Text),
    /// A form with sharp edges at every scale.
    Shape(Shape),
    /// A grid of pictures.
    TileMap(TileMap),
}

macro_rules! from {
    ($($kind:ident),*) => {$(
        impl From<$kind> for Drawable {
            fn from(value: $kind) -> Self {
                Self::$kind(value)
            }
        }
    )*};
}
from!(Sprite, NineSlice, Text, Shape, TileMap);
