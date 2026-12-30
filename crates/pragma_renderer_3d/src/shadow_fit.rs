//! Where shadow maps look from and what they cover (DECISIONS.md #170), and the places of their tiles in
//! the atlas (#171). Nothing here knows the device.

use pragma_math::{DQuat, DVec3, Mat4, Quat, Vec2, Vec3};
use pragma_renderer_core::{RenderTarget, ViewDesc};

/// The smallest tile.
pub(crate) const MIN_TILE: u32 = 128;
/// A tile of a lamp covers this much more than what the lamp lights, so that the filter stays in it: two
/// texels on each side of the smallest one.
const GUARD: f32 = 1.0 + 4.0 / MIN_TILE as f32;
/// A cascade moves in steps of this part of its width: in between it stays as it was drawn.
const STEPS: f64 = 16.0;
/// Its depths move in steps that are this many times as long, half its width. While they stay, what it shows can
/// move with it (DECISIONS.md #225).
const DEEP: f64 = STEPS / 2.0;
/// A cone with a wider half angle than this, in radians, is drawn as a point light.
const WIDEST: f32 = 1.0;
/// Where the shadow map of a lamp begins, in metres, or at this part of its reach.
const NEAR: (f32, f32) = (0.05, 0.01);

/// How the light comes to a shadow map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    /// From a point: `tangent` is that of the half angle that a tile covers.
    Lamp { near: f32, tangent: f32 },
    /// From one direction: half the width of the tile, and how far it reaches from its origin against the
    /// light and with it.
    Sun { half: f32, before: f32, after: f32 },
}

/// Where a shadow map looks from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fit {
    pub origin: DVec3,
    /// The axes in the world: it looks along its -Z.
    pub rotation: Quat,
    pub shape: Shape,
}

/// The sides of a point light as rotations of its axes: `lamp_shadow` in `shadows.slang` knows them.
fn face(at: usize) -> Quat {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match at {
        1 => Quat::from_xyzw(0.0, 1.0, 0.0, 0.0),
        2 => Quat::from_xyzw(0.0, -HALF, 0.0, HALF),
        3 => Quat::from_xyzw(0.0, HALF, 0.0, HALF),
        4 => Quat::from_xyzw(HALF, 0.0, 0.0, HALF),
        5 => Quat::from_xyzw(-HALF, 0.0, 0.0, HALF),
        _ => Quat::IDENTITY,
    }
}

/// The axes of something that looks along `direction`: always the same for the same direction.
fn along(direction: Vec3) -> Quat {
    let up = if direction.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Quat::look_to_rh(direction, up).conjugate()
}

impl Fit {
    /// Of a lamp at `origin` whose frame has the orientation `frame`, and how many tiles it has. `cone` is
    /// the direction in the frame, and the cosine and sine of its angle.
    pub(crate) fn lamp(
        origin: DVec3,
        frame: DQuat,
        cone: Option<(Vec3, f32, f32)>,
        reach: f32,
    ) -> (Self, usize) {
        let near = NEAR.0.min(reach * NEAR.1).max(f32::MIN_POSITIVE);
        let frame = frame.as_quat();
        let narrow = cone.filter(|(_, cos, _)| *cos > pragma_math::scalar::cos(WIDEST));
        let (turn, tangent, tiles) = match narrow {
            Some((direction, cos, sin)) => (frame * along(direction), sin / cos, 1),
            None => (frame, 1.0, 6),
        };
        let fit = Self {
            origin,
            rotation: turn.normalize_or(Quat::IDENTITY),
            shape: Shape::Lamp {
                near,
                tangent: tangent.max(1.0e-3) * GUARD,
            },
        };
        (fit, tiles)
    }

    /// Of the sun for the sphere around a part of what a camera sees, with what is up to `casters` metres
    /// before it.
    pub(crate) fn sun(direction: Vec3, centre: DVec3, radius: f32, casters: f32) -> Self {
        let rotation = along(direction).normalize_or(Quat::IDENTITY);
        // The sphere is inside wherever it is within a step.
        let half = f64::from(radius) * STEPS / (STEPS - 1.0);
        let step = 2.0 * half / STEPS;
        // With all its digits: the origin of the world may be far away.
        let axes = rotation.as_dquat().normalize_or(DQuat::IDENTITY);
        let own = axes.conjugate().mul_vec3(centre) / step;
        let own = DVec3::new(own.x.round(), own.y.round(), (own.z / DEEP).round() * DEEP) * step;
        let half = half as f32;
        // Half a step of the depths more.
        let deep = half * 1.5;
        Self {
            origin: axes.mul_vec3(own),
            rotation,
            shape: Shape::Sun {
                half,
                before: deep + casters,
                after: deep,
            },
        }
    }

    /// Whether it is a cascade that went a step from where `old` is, as one goes with a camera that walks: not a jump.
    pub(crate) fn follows(&self, old: &Self) -> bool {
        self.steps(old)
            .is_some_and(|steps| steps.x.abs().max(steps.y.abs()) < STEPS / 4.0 + 0.5)
    }

    /// How many steps farther than `old` it is, along its axes, if it is the same cascade but for that.
    fn steps(&self, old: &Self) -> Option<DVec3> {
        let Shape::Sun { half, .. } = self.shape else {
            return None;
        };
        if self.shape != old.shape || self.rotation != old.rotation {
            return None;
        }
        let axes = self.rotation.as_dquat().normalize_or(DQuat::IDENTITY);
        let step = 2.0 * f64::from(half) / STEPS;
        Some(axes.conjugate().mul_vec3(self.origin - old.origin) / step)
    }

    /// Where in the map of `old`, with `size` texels a side, the first texel of this one is; only if all that both
    /// have is the same.
    pub(crate) fn shifted(&self, old: &Self, size: u32) -> Option<[i32; 2]> {
        let moved = self.steps(old)?;
        let near = |n: f64| (n - n.round()).abs() < 0.01;
        if !(near(moved.x) && near(moved.y) && moved.z.abs() < 0.01)
            || moved.x.abs().max(moved.y.abs()) > STEPS / 2.0
        {
            return None;
        }
        let texels = f64::from(size) / STEPS;
        let whole = |n: f64| (n.round() * texels) as i32;
        // Up is where the texels have the lower numbers.
        Some([whole(moved.x), whole(-moved.y)])
    }

    /// The part of the tile `at` that may show something in a box and a sphere: the least and the greatest x and y. The
    /// tile is from 0 to 1. The box has the axes of `frame`; `half` is half its size.
    pub(crate) fn covers(
        &self,
        at: usize,
        (centre, frame): (DVec3, DQuat),
        half: Vec3,
        radius: f32,
    ) -> [f32; 4] {
        const ALL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
        let turn = match self.shape {
            Shape::Lamp { .. } => self.rotation * face(at),
            Shape::Sun { .. } => self.rotation,
        };
        let p = turn.conjugate().mul_vec3((centre - self.origin).as_vec3());
        // As far as the box reaches along an axis of the tile: what the planes at its sides go by.
        let reach = |axis: Vec3| {
            let axis = frame.conjugate().mul_vec3(turn.mul_vec3(axis).as_dvec3());
            axis.as_vec3().abs().dot(half)
        };
        let ([x0, x1], [y0, y1]) = match self.shape {
            Shape::Sun { half, .. } => {
                let (x, y) = (reach(Vec3::X), reach(Vec3::Y));
                (
                    [(p.x - x) / half, (p.x + x) / half],
                    [(p.y - y) / half, (p.y + y) / half],
                )
            }
            Shape::Lamp { near, tangent } => {
                let (front, back) = (-p.z - radius, -p.z + radius);
                if front <= near {
                    return ALL;
                }
                let ends = |n: f32| {
                    let (lo, hi) = (n - radius, n + radius);
                    let scale = 1.0 / tangent;
                    [
                        (lo / front).min(lo / back) * scale,
                        (hi / front).max(hi / back) * scale,
                    ]
                };
                (ends(p.x), ends(p.y))
            }
        };
        let to = |n: f32| n * 0.5 + 0.5;
        [to(x0), to(-y1), to(x1), to(-y0)]
    }

    /// Whether the maps of `old` show the same from the same place, whichever way this one is turned: a cube sees to
    /// all sides, and the tile of a cone holds it however it is turned about its axis (DECISIONS.md #226).
    pub(crate) fn turned_only(&self, old: &Self, cube: bool) -> bool {
        let Shape::Lamp { near, .. } = self.shape else {
            return false;
        };
        // What rounding does, far less than a texel; and it does not add up: `old` stays.
        let axis = |fit: &Self| fit.rotation.mul_vec3(Vec3::NEG_Z);
        self.shape == old.shape
            && (self.origin - old.origin).length() < f64::from(near) * 1.0e-4
            && (cube || (axis(self) - axis(old)).length() < 1.0e-5)
    }

    /// The view that draws the tile `at` with `size` texels a side.
    pub(crate) fn view(&self, at: usize, target: RenderTarget, size: u32) -> ViewDesc {
        let (rotation, projection) = match self.shape {
            Shape::Lamp { near, tangent } => {
                let scale = 1.0 / tangent;
                // Without a far plane, and depth 1 at the near one.
                let projection = Mat4::from_cols_array([
                    scale, 0.0, 0.0, 0.0, //
                    0.0, scale, 0.0, 0.0, //
                    0.0, 0.0, 0.0, -1.0, //
                    0.0, 0.0, near, 0.0,
                ]);
                (self.rotation * face(at), projection)
            }
            Shape::Sun {
                half,
                before,
                after,
            } => (
                self.rotation,
                Mat4::orthographic_rh(-half, half, -half, half, after, -before),
            ),
        };
        ViewDesc::new(target, self.origin, rotation, projection).with_pixels(size, size)
    }

    /// The width of a texel of a tile with `size` texels a side: in 1 m of a lamp, anywhere in the sun.
    pub(crate) fn texel(&self, size: u32) -> f32 {
        let half = match self.shape {
            Shape::Lamp { tangent, .. } => tangent,
            Shape::Sun { half, .. } => half,
        };
        2.0 * half / size.max(1) as f32
    }

    /// The rows of the sun for `sun_shadow_at`: across, up and the depth of a point relative to `camera`.
    pub(crate) fn sun_rows(&self, camera: DVec3) -> [[f32; 4]; 3] {
        let Shape::Sun {
            half,
            before,
            after,
        } = self.shape
        else {
            return [[0.0; 4]; 3];
        };
        let offset = camera - self.origin;
        let row = |axis: Vec3, scale: f32, add: f32| {
            let at = offset.dot(axis.as_dvec3()) * f64::from(scale);
            let axis = axis * scale;
            [axis.x, axis.y, axis.z, at as f32 + add]
        };
        let depth = 1.0 / (before + after);
        [
            row(self.rotation.mul_vec3(Vec3::X), 1.0 / half, 0.0),
            row(self.rotation.mul_vec3(Vec3::Y), 1.0 / half, 0.0),
            // Back towards the light is nearer to it.
            row(self.rotation.mul_vec3(Vec3::Z), depth, after * depth),
        ]
    }

    /// Where the map of a lamp begins, in metres before it.
    pub(crate) const fn near(&self) -> f32 {
        match self.shape {
            Shape::Lamp { near, .. } => near,
            Shape::Sun { .. } => 0.0,
        }
    }

    /// Rows 3 to 5 of a spot light for `lamp_shadow`: a point relative to the lamp
    /// is right and down of the middle of its tile by the products with the first two, over that with the last
    /// one, which is how far ahead it is as a multiple of the near plane. The last numbers are that middle and
    /// half of the size of the tile, whose corner and size `rect` has.
    pub(crate) fn spot_rows(&self, rect: [f32; 4]) -> [[f32; 4]; 3] {
        let Shape::Lamp { near, tangent } = self.shape else {
            return [[0.0; 4]; 3];
        };
        let [x, y, size, _] = rect;
        let half = size * 0.5;
        let scale = half / (tangent * near);
        let row = |axis: Vec3, scale: f32, last: f32| {
            let axis = self.rotation.mul_vec3(axis) * scale;
            [axis.x, axis.y, axis.z, last]
        };
        [
            row(Vec3::X, scale, x + half),
            row(Vec3::NEG_Y, scale, y + half),
            row(Vec3::NEG_Z, 1.0 / near, half),
        ]
    }

    /// The first two rows of a lamp for `lamp_shadow`, for tiles with `size` texels a side.
    pub(crate) fn lamp_rows(&self, camera: DVec3, size: u32, strength: f32) -> [[f32; 4]; 2] {
        let at = (self.origin - camera).as_vec3();
        // From the world into its axes. Both signs are the same turn: the one whose w is not negative.
        let turn = self.rotation.conjugate();
        let sign = if turn.w < 0.0 { -1.0 } else { 1.0 };
        let [x, y, z] = [turn.x, turn.y, turn.z].map(|n| n * sign);
        [[at.x, at.y, at.z, strength], [x, y, z, self.texel(size)]]
    }
}

/// How far from the middle axis the farthest corner of the picture is: at a depth of 1 with a perspective.
pub(crate) fn corner_of(projection: &Mat4) -> f32 {
    let scale = Vec2::new(projection.x_axis.x, projection.y_axis.y);
    let [z, w] = [projection.z_axis, projection.w_axis].map(|column| column.truncate().truncate());
    // One of them is 0: how far the middle of the picture is off the axis.
    let shift = z.abs() + w.abs();
    ((Vec2::ONE + shift) / scale).length()
}

/// The depths at which the cascades of a camera end, the practical way: between equal parts and equal
/// factors.
pub(crate) fn splits(near: f32, far: f32, count: usize) -> [f32; 4] {
    let mut ends = [far; 4];
    let near = near.max(0.1).min(far * 0.5);
    for (at, end) in (1u32..).zip(ends.iter_mut()).take(count.saturating_sub(1)) {
        let part = at as f32 / count.max(1) as f32;
        let even = near + (far - near) * part;
        let steep = near * pragma_math::scalar::pow(far / near, part);
        *end = steep + (even - steep) * 0.25;
    }
    ends
}

/// The sphere around what a camera sees between two depths, as the depth of its centre and its radius.
/// `reach` is how far across the picture's corner is: for each metre of depth, or without a perspective in
/// metres.
pub(crate) fn sphere(from: f32, to: f32, reach: f32, perspective: bool) -> (f32, f32) {
    let middle = (from + to) * 0.5;
    if !perspective {
        let long = (to - from) * 0.5;
        return (middle, (long * long + reach * reach).sqrt());
    }
    // As far from the near corners as from the far ones, if that is not beyond the end.
    let k = reach * reach;
    let centre = (middle * (1.0 + k)).min(to);
    let end = to - centre;
    (centre, (end * end + to * to * k).sqrt())
}

/// A square of the atlas, in texels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub x: u32,
    pub y: u32,
    pub size: u32,
}

/// The free squares of the atlas: each is free as a whole, or cut into four.
#[derive(Debug, Default)]
pub(crate) struct Squares {
    /// By size, the smallest first.
    free: Vec<Vec<Place>>,
}

impl Squares {
    /// Everything is free. `size` is a power of two.
    pub(crate) fn reset(&mut self, size: u32) {
        for free in &mut self.free {
            free.clear();
        }
        let levels = level(size).saturating_add(1);
        self.free.resize_with(levels, Vec::new);
        if let Some(last) = self.free.last_mut() {
            last.push(Place { x: 0, y: 0, size });
        }
    }

    /// How many squares of `size` there is room for.
    pub(crate) fn room(&self, size: u32) -> u32 {
        let least = level(size);
        let levels = self.free.iter().enumerate().skip(least);
        levels.fold(0u32, |all, (at, free)| {
            let cut = u32::try_from(at.saturating_sub(least)).unwrap_or(0);
            let each = 1u32.wrapping_shl(cut.saturating_mul(2));
            let count = u32::try_from(free.len()).unwrap_or(u32::MAX);
            all.saturating_add(count.saturating_mul(each))
        })
    }

    pub(crate) fn take(&mut self, size: u32) -> Option<Place> {
        let least = level(size);
        let from = (least..self.free.len())
            .find(|&at| self.free.get(at).is_some_and(|free| !free.is_empty()))?;
        // The first one, so that the atlas fills from one corner.
        let free = self.free.get_mut(from)?;
        let first = free.iter().enumerate().min_by_key(|(_, place)| **place)?.0;
        let mut place = free.swap_remove(first);
        for at in (least..from).rev() {
            let half = place.size / 2;
            place.size = half;
            let parts = [(half, 0), (0, half), (half, half)].map(|(x, y)| Place {
                x: place.x.saturating_add(x),
                y: place.y.saturating_add(y),
                size: half,
            });
            if let Some(free) = self.free.get_mut(at) {
                free.extend(parts);
            }
        }
        Some(place)
    }

    pub(crate) fn give(&mut self, mut place: Place) {
        for at in level(place.size)..self.free.len() {
            let last = at.saturating_add(1) == self.free.len();
            let Some(free) = self.free.get_mut(at) else {
                return;
            };
            let double = place.size.saturating_mul(2);
            let whole = Place {
                x: place.x & !double.wrapping_sub(1),
                y: place.y & !double.wrapping_sub(1),
                size: double,
            };
            let part = |other: &Place| {
                (
                    other.x & !double.wrapping_sub(1),
                    other.y & !double.wrapping_sub(1),
                ) == (whole.x, whole.y)
            };
            if last || free.iter().filter(|other| part(other)).count() < 3 {
                free.push(place);
                return;
            }
            free.retain(|other| !part(other));
            place = whole;
        }
    }
}

fn level(size: u32) -> usize {
    (size / MIN_TILE).max(1).ilog2() as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_math::Vec4;
    use pragma_renderer_core::IdSpace;

    fn target() -> RenderTarget {
        RenderTarget::Surface(IdSpace::new().reserve())
    }

    /// Where a view puts a point of the world: x and y from -1 to 1, and the depth.
    fn seen(view: &ViewDesc, at: DVec3) -> Vec3 {
        let own = view.rotation().conjugate() * (at - view.origin()).as_vec3();
        let clip = view.projection() * own.extend(1.0);
        Vec3::new(clip.x, clip.y, clip.z) / clip.w
    }

    /// The spheres of the cascades have all that a view sees, also one that looks past its middle.
    #[test]
    fn a_cascade_has_all_corners() {
        let centred = Mat4::perspective_infinite_reverse_rh(1.0, 1.5, 0.2);
        let far = Mat4::perspective_rh(1.0, 1.5, 300.0, 0.2);
        let flat = Mat4::orthographic_rh(-3.0, 3.0, -2.0, 2.0, 60.0, 0.5);
        for whole in [centred, far, flat] {
            for (zoom, x, y) in [(1.0, 0.0, 0.0), (3.0, 2.0, 0.0), (2.0, -1.0, 1.0)] {
                let window = Mat4::from_translation(Vec3::new(x, y, 0.0))
                    * Mat4::from_scale(Vec3::new(zoom, zoom, 1.0));
                let projection = window * whole;
                let back = projection.try_inverse().unwrap();
                let perspective = projection.z_axis.w != 0.0;
                let near = crate::scene::near_of(&projection);
                let own = back.project_point3(Vec3::new(0.0, 0.0, 1.0));
                assert!((near + own.z).abs() < near * 1.0e-3, "{near} {own:?}");
                let (from, to) = (near, near + 20.0);
                let (depth, radius) = sphere(from, to, corner_of(&projection), perspective);
                for end in [from, to] {
                    let on = projection * Vec4::new(0.0, 0.0, -end, 1.0);
                    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                        let corner = back.project_point3(Vec3::new(x, y, on.z / on.w));
                        let apart = (corner - Vec3::NEG_Z * depth).length();
                        assert!(apart <= radius * 1.001, "{corner:?} is {apart} of {radius}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_rows_of_the_sun_are_what_its_view_draws() {
        let camera = DVec3::new(1.0e7, 20.0, -3.0e6);
        for direction in [Vec3::new(-0.4, -1.0, -0.3), Vec3::NEG_Y, Vec3::X] {
            let direction = direction.normalize_or(Vec3::NEG_Y);
            let centre = camera + DVec3::new(3.0, -1.0, -8.0);
            let fit = Fit::sun(direction, centre, 7.0, 50.0);
            let view = fit.view(0, target(), 1024);
            let rows = fit.sun_rows(camera);
            for offset in [Vec3::ZERO, Vec3::X * 6.9, Vec3::NEG_Y * 6.9, Vec3::Z * 6.9] {
                let at = centre + offset.as_dvec3();
                let p = (at - camera).as_vec3();
                let own = rows.map(|[x, y, z, w]| p.dot(Vec3::new(x, y, z)) + w);
                let expected = seen(&view, at);
                assert!((Vec3::from_array(own) - expected).length() < 1.0e-4);
                // All of the sphere is in it, wherever it was rounded to.
                assert!(expected.x.abs() < 1.0 && expected.y.abs() < 1.0);
                assert!(expected.z > 0.0 && expected.z < 1.0);
            }
            // Nearer to the light is more, and what is up to 50 m before the sphere is in the map.
            let before = seen(&view, centre - direction.as_dvec3() * 56.0).z;
            assert!(before > seen(&view, centre).z && before < 1.0);
        }
    }

    #[test]
    fn a_cascade_stays_while_the_camera_makes_small_steps() {
        let fit = |x: f64| Fit::sun(Vec3::NEG_Y, DVec3::new(x, 0.0, 0.0), 15.0, 10.0);
        // 32 m wide, so 2 m a step.
        assert_eq!(fit(0.0), fit(0.9));
        assert_ne!(fit(0.0), fit(1.1));
        let moved = fit(1.1).origin - fit(0.0).origin;
        assert!((moved.length() - 2.0).abs() < 1.0e-9);
    }

    /// `lamp_shadow` in `shadows.slang`, but for the filter: the face, the place in it and the depth.
    fn found(fit: &Fit, camera: DVec3, point: DVec3, tiles: usize) -> (usize, Vec3) {
        let [place, [x, y, z, texel]] = fit.lamp_rows(camera, 256, 1.0);
        let v = (point - camera).as_vec3() - Vec3::new(place[0], place[1], place[2]);
        let w = pragma_math::scalar::sqrt((1.0 - (x * x + y * y + z * z)).max(0.0));
        let q = Quat::from_xyzw(x, y, z, w).mul_vec3(v).to_array();
        let scale = 2.0 / (texel * 256.0);
        let a = q.map(f32::abs);
        let (face, ahead, at) = if tiles == 1 {
            (0, -q[2], (q[0], q[1]))
        } else if a[2] >= a[0] && a[2] >= a[1] {
            let back = q[2] >= 0.0;
            (
                usize::from(back),
                a[2],
                (if back { -q[0] } else { q[0] }, q[1]),
            )
        } else if a[0] >= a[1] {
            let right = q[0] > 0.0;
            (
                if right { 2 } else { 3 },
                a[0],
                (if right { q[2] } else { -q[2] }, q[1]),
            )
        } else {
            let up = q[1] > 0.0;
            (
                if up { 4 } else { 5 },
                a[1],
                (q[0], if up { q[2] } else { -q[2] }),
            )
        };
        (
            face,
            Vec3::new(
                at.0 * scale / ahead,
                at.1 * scale / ahead,
                fit.near() / ahead,
            ),
        )
    }

    #[test]
    fn the_rows_of_a_lamp_are_what_its_views_draw() {
        let (camera, origin) = (
            DVec3::new(1.0e7, 0.0, 5.0),
            DVec3::new(1.0e7 + 3.0, 4.0, 5.0),
        );
        let frame = DQuat::from_rotation_y(0.4);
        let cone = |angle: f32| Some((Vec3::new(0.6, -0.8, 0.0), angle.cos(), angle.sin()));
        for (cone, tiles) in [(None, 6), (cone(0.5), 1), (cone(1.4), 6)] {
            let (fit, count) = Fit::lamp(origin, frame, cone, 20.0);
            assert_eq!(count, tiles);
            let mut faces = [false; 6];
            for i in 0..200 {
                let t = f64::from(i);
                let around = DVec3::new((t * 1.7).sin(), (t * 0.9).cos(), (t * 2.3).sin());
                let down = frame.mul_vec3(DVec3::new(0.6, -0.8, 0.0));
                let offset = if tiles == 1 {
                    down * 5.0 + around
                } else {
                    around * 7.0
                };
                let point = origin + offset;
                let (face, own) = found(&fit, camera, point, tiles);
                let expected = seen(&fit.view(face, target(), 256), point);
                assert!((own - expected).length() < 1.0e-4, "{own:?} {expected:?}");
                assert!(own.x.abs() <= 1.0 && own.y.abs() <= 1.0 && own.z > 0.0);
                faces[face] = true;
            }
            assert_eq!(faces.iter().filter(|found| **found).count(), tiles);
        }
    }

    #[test]
    fn the_spheres_hold_what_the_camera_sees() {
        let ends = splits(0.1, 100.0, 4);
        assert!(ends.is_sorted() && ends[3] == 100.0);
        let mut from = 0.1;
        for to in ends {
            for reach in [0.2f32, 0.8, 2.0] {
                let (centre, radius) = sphere(from, to, reach, true);
                for depth in [from, to] {
                    let corner = ((depth - centre).powi(2) + (depth * reach).powi(2)).sqrt();
                    assert!(corner <= radius * 1.0001, "{from} {to} {reach}");
                }
            }
            from = to;
        }
        assert_eq!(sphere(0.0, 6.0, 4.0, false), (3.0, 5.0));
    }

    #[test]
    fn squares_do_not_overlap_and_grow_together_again() {
        let mut squares = Squares::default();
        squares.reset(1024);
        assert_eq!((squares.room(1024), squares.room(128)), (1, 64));
        let mut taken = Vec::new();
        for size in [512, 128, 256, 128, 512, 256, 128] {
            let place = squares.take(size).unwrap();
            assert_eq!((place.size, place.x % size, place.y % size), (size, 0, 0));
            for other in &taken {
                let Place { x, y, size: s } = *other;
                let apart = place.x >= x + s || x >= place.x + size;
                assert!(apart || place.y >= y + s || y >= place.y + size);
            }
            taken.push(place);
        }
        assert_eq!(squares.room(128), 64 - 16 - 16 - 4 - 4 - 3);
        taken.extend(squares.take(512));
        assert_eq!((squares.take(512), squares.room(256)), (None, 1));
        for place in taken {
            squares.give(place);
        }
        assert_eq!(squares.room(1024), 1);
    }
}
