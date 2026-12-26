//! Shapes from distance functions (DECISIONS.md #160).

use pragma_math::Vec2;
use pragma_renderer_core::LinearRgba;

use crate::Sprite;

/// How a line or an arc ends.
///
/// ```
/// use pragma_renderer_2d::LineCap;
///
/// assert_eq!(LineCap::default(), LineCap::Flat);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum LineCap {
    /// At the end point.
    #[default]
    Flat,
    /// With half a circle around it.
    Round,
}

/// The form of a [`Shape`], in units around its place. Angles are in radians, counterclockwise from the x
/// axis.
///
/// ```
/// use pragma_renderer_2d::ShapeForm;
///
/// // Three quarters of a cake.
/// let cake = ShapeForm::Pie { radius: 1.0, start: 0.0, sweep: 1.5 * std::f32::consts::PI };
/// # let _ = cake;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ShapeForm {
    /// A filled circle.
    Circle {
        /// Its radius.
        radius: f32,
    },
    /// The line of a circle.
    Ring {
        /// To the middle of the line.
        radius: f32,
        /// The width of the line.
        width: f32,
    },
    /// A rectangle around the place.
    Rectangle {
        /// Width and height.
        size: Vec2,
        /// Of the corners: upper left, upper right, lower right, lower left. At most half of the shorter
        /// side.
        radii: [f32; 4],
    },
    /// A straight line.
    Line {
        /// Where it starts.
        from: Vec2,
        /// Where it ends.
        to: Vec2,
        /// Its width.
        width: f32,
        /// Its ends.
        cap: LineCap,
    },
    /// A part of a ring.
    Arc {
        /// To the middle of the line.
        radius: f32,
        /// The width of the line.
        width: f32,
        /// Where it starts.
        start: f32,
        /// How far it goes from there; clockwise when negative. A full turn is a ring.
        sweep: f32,
        /// Its ends.
        cap: LineCap,
    },
    /// A part of a circle.
    Pie {
        /// Its radius.
        radius: f32,
        /// Where it starts.
        start: f32,
        /// How far it goes from there; clockwise when negative. A full turn is a circle.
        sweep: f32,
    },
    /// A triangle, its corners in either order.
    Triangle {
        /// Its corners.
        corners: [Vec2; 3],
    },
}

/// A line along the inside of the edge of a [`Shape`], in place of its fill.
///
/// ```
/// use pragma_renderer_2d::ShapeBorder;
/// use pragma_renderer_core::LinearRgba;
///
/// let border = ShapeBorder { width: 0.1, color: LinearRgba::BLACK };
/// # let _ = border;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeBorder {
    /// Units from the edge inward.
    pub width: f32,
    /// Its color, times that of the sprite.
    pub color: LinearRgba,
}

/// A form that is sharp at every scale and turned (DECISIONS.md #160).
///
/// Of its [`sprite`](Self::sprite) the texture, `size`, `pivot` and the flips are not used. In a
/// pixel-perfect picture its edges are hard, like all there.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Shape, ShapeBorder, ShapeForm};
/// use pragma_renderer_core::LinearRgba;
///
/// let button = Shape {
///     fill: LinearRgba::rgb(0.1, 0.2, 0.4),
///     border: Some(ShapeBorder { width: 0.05, color: LinearRgba::WHITE }),
///     ..Shape::new(ShapeForm::Rectangle { size: Vec2::new(3.0, 1.0), radii: [0.25; 4] })
/// };
/// assert_eq!(button.softness, 0.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    /// The place, the layer and all else. Its color is multiplied with fill and border.
    pub sprite: Sprite,
    /// What it is.
    pub form: ShapeForm,
    /// The color inside; alpha 0 leaves only the border.
    pub fill: LinearRgba,
    /// A line along the edge.
    pub border: Option<ShapeBorder>,
    /// Units over which the edge fades, to either side of it. 0: as sharp as pixels allow.
    pub softness: f32,
}

impl Shape {
    /// A white form.
    #[must_use]
    pub const fn new(form: ShapeForm) -> Self {
        Self {
            sprite: Sprite::new(None, Vec2::ONE),
            form,
            fill: LinearRgba::WHITE,
            border: None,
            softness: 0.0,
        }
    }
}
