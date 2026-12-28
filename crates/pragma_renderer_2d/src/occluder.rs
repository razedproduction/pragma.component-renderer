//! What throws shadows in 2D light besides sprites (DECISIONS.md #206).

use std::sync::Arc;

use pragma_math::Vec2;
use pragma_renderer_core::{RenderLayers, SpatialFrameId, define_id};

use crate::{SpriteError, SpriteTransform};

define_id!(
    /// An occluder spawned with
    /// [`Scene2dCommands::spawn_occluder_2d`](crate::Scene2dCommands::spawn_occluder_2d).
    Occluder2dId,
    "2D occluder"
);

/// The most corners of a [`Polygon2d`].
const MOST: usize = 1024;

/// A polygon without holes that does not cross itself, cut into triangles once. Cheap to clone.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::Polygon2d;
///
/// // An L; which way round does not matter.
/// let corners = [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (1.0, 1.0), (1.0, 2.0), (0.0, 2.0)];
/// let shape = Polygon2d::new(&corners.map(Vec2::from))?;
/// assert_eq!(shape.triangles().len(), 4);
/// assert!(Polygon2d::new(&[Vec2::ZERO, Vec2::X]).is_err());
/// # Ok::<(), pragma_renderer_2d::SpriteError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon2d {
    triangles: Arc<[[Vec2; 3]]>,
    /// How far the farthest corner is from the origin.
    pub(crate) radius: f32,
    /// Another number for another polygon.
    pub(crate) number: u64,
}

/// A hash that is the same everywhere.
pub(crate) struct Hash(pub(crate) u64);

impl Hash {
    pub(crate) const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) const fn add(&mut self, word: u64) {
        self.0 = (self.0 ^ word).wrapping_mul(0x0000_0100_0000_01b3);
        self.0 ^= self.0 >> 29;
    }
}

fn cross(a: Vec2, b: Vec2) -> f32 {
    a.x * b.y - a.y * b.x
}

/// Twice the area of a triangle, more than 0 when its corners go counterclockwise.
fn area([a, b, c]: [Vec2; 3]) -> f32 {
    cross(b - a, c - a)
}

impl Polygon2d {
    /// The polygon with these corners, in their order around it.
    ///
    /// # Errors
    ///
    /// [`SpriteError::Polygon`] for fewer than 3 or more than 1,024 corners, for one that is not finite, and for a
    /// polygon that crosses itself or has no area.
    pub fn new(corners: &[Vec2]) -> Result<Self, SpriteError> {
        if !(3..=MOST).contains(&corners.len()) {
            return Err(SpriteError::Polygon("it needs 3 to 1,024 corners"));
        }
        if !corners.iter().all(|corner| corner.is_finite()) {
            return Err(SpriteError::Polygon("a corner is not finite"));
        }
        let next = corners.iter().skip(1).chain(corners.first());
        let whole: f32 = corners.iter().zip(next).map(|(a, b)| cross(*a, *b)).sum();
        if whole == 0.0 || !whole.is_finite() {
            return Err(SpriteError::Polygon("it has no area"));
        }
        let mut left = corners.to_vec();
        if whole < 0.0 {
            left.reverse();
        }
        let mut triangles = Vec::with_capacity(left.len());
        // Cuts off one corner after the other that has nothing of the rest in it.
        while left.len() > 3 {
            let ear = (0..left.len()).find_map(|at| {
                let of = around(&left, at)?;
                let clear = area(of) >= 0.0
                    && !left.iter().any(|p| {
                        !of.contains(p)
                            && area([of[0], of[1], *p]) >= 0.0
                            && area([of[1], of[2], *p]) >= 0.0
                            && area([of[2], of[0], *p]) >= 0.0
                    });
                clear.then_some((at, of))
            });
            let Some((at, of)) = ear else {
                return Err(SpriteError::Polygon("it crosses itself"));
            };
            left.remove(at);
            if area(of) > 0.0 {
                triangles.push(of);
            }
        }
        triangles.extend(around(&left, 1).filter(|of| area(*of) > 0.0));
        if triangles.is_empty() {
            return Err(SpriteError::Polygon("it has no area"));
        }
        // What crosses itself without being caught above covers more or less than it goes around.
        let cut: f32 = triangles.iter().map(|of| area(*of)).sum();
        if (cut - whole.abs()).abs() > whole.abs() * 1.0e-3 {
            return Err(SpriteError::Polygon("it crosses itself"));
        }
        let radius = corners.iter().map(|p| p.length()).fold(0.0, f32::max);
        let mut number = Hash::new();
        for p in triangles.iter().flatten() {
            number.add(u64::from(p.x.to_bits()) << 32 | u64::from(p.y.to_bits()));
        }
        Ok(Self {
            triangles: triangles.into(),
            radius,
            number: number.0,
        })
    }

    /// A rectangle around the middle.
    ///
    /// # Errors
    ///
    /// [`SpriteError::Polygon`] for a size that is not finite and over 0.
    pub fn rectangle(size: Vec2) -> Result<Self, SpriteError> {
        let half = size * 0.5;
        Self::new(&[
            Vec2::new(-half.x, -half.y),
            Vec2::new(half.x, -half.y),
            Vec2::new(half.x, half.y),
            Vec2::new(-half.x, half.y),
        ])
    }

    /// What it was cut into.
    #[must_use]
    pub fn triangles(&self) -> &[[Vec2; 3]] {
        &self.triangles
    }
}

/// The corner at `at` between its neighbours.
fn around(corners: &[Vec2], at: usize) -> Option<[Vec2; 3]> {
    let last = corners.len().checked_sub(1)?;
    let before = at.checked_sub(1).unwrap_or(last);
    let after = if at == last { 0 } else { at.saturating_add(1) };
    Some([
        *corners.get(before)?,
        *corners.get(at)?,
        *corners.get(after)?,
    ])
}

/// Something that is not drawn and stops the light of lamps with [`shadows`](crate::PointLight2d::shadows): a wall
/// of a painted background, or a simpler form of something that has many holes. Sprites, tile maps and all else in
/// the layers do so themselves with [`Sprite::casts_shadow`](crate::Sprite::casts_shadow).
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Occluder2d, Polygon2d, Scene2dCommands, SpriteTransform};
/// use pragma_renderer_core::{IdSpace, SceneCommands};
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// let wall = Polygon2d::rectangle(Vec2::new(8.0, 0.5))?;
/// let door = commands.spawn_occluder_2d(Occluder2d::new(wall));
/// commands.set_occluder_2d_transform(door, SpriteTransform::at(3.0, 0.0).with_rotation(1.2));
/// # Ok::<(), pragma_renderer_2d::SpriteError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Occluder2d {
    /// Its form, in units.
    pub polygon: Polygon2d,
    /// Where it is. The height does not matter: every lamp is above all of them.
    pub transform: SpriteTransform,
    /// The spatial frame that it moves with; the world when `None`. It stops nothing while the frame does not
    /// exist.
    pub frame: Option<SpatialFrameId>,
    /// Only in views of cameras that see one of these render layers. All by default.
    pub layers: RenderLayers,
}

impl Occluder2d {
    /// One at the origin of the world.
    #[must_use]
    pub const fn new(polygon: Polygon2d) -> Self {
        Self {
            polygon,
            transform: SpriteTransform::at(0.0, 0.0),
            frame: None,
            layers: RenderLayers::ALL,
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    fn polygon(corners: &[(f32, f32)]) -> Result<Polygon2d, SpriteError> {
        let corners: Vec<_> = corners.iter().copied().map(Vec2::from).collect();
        Polygon2d::new(&corners)
    }

    #[test]
    fn cuts_both_ways_round() {
        // A comb.
        let mut comb = vec![(0.0, 0.0), (9.0, 0.0)];
        for tooth in (0..5).rev() {
            let x = tooth as f32 * 2.0;
            comb.extend([(x + 1.0, 3.0), (x, 3.0)]);
            if tooth > 0 {
                comb.extend([(x, 1.0), (x - 1.0, 1.0)]);
            }
        }
        for _ in 0..2 {
            let cut = polygon(&comb).unwrap();
            let all: f32 = cut.triangles().iter().map(|t| area(*t) / 2.0).sum();
            assert!((all - 19.0).abs() < 1.0e-4, "{all}");
            comb.reverse();
        }
    }

    #[test]
    fn wrong_ones_are_errors() {
        for bad in [
            &[(0.0, 0.0), (1.0, 0.0)][..],
            &[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)],
            &[(0.0, 0.0), (1.0, f32::NAN), (2.0, 0.0)],
            &[(0.0, 0.0), (3.0, 3.0), (3.0, 0.0), (0.0, 2.0)],
        ] {
            assert!(polygon(bad).is_err(), "{bad:?}");
        }
        assert!(Polygon2d::new(&vec![Vec2::ZERO; MOST + 1]).is_err());
        assert!(Polygon2d::rectangle(Vec2::new(1.0, 0.0)).is_err());
    }
}
