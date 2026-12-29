//! What a view can see (DECISIONS.md #78): its volume, turned into spatial frames and moved to
//! cells. Any projection works: cameras now, shadows and occlusion culling later.

use pragma_math::{Containment, DAabb, DFrustum, DMat4, DPlane, DQuat, DVec3, Vec3};

use crate::ViewDesc;
use crate::spatial::Around;

/// The relative error allowed for between a volume here and the vertices of the shaders, which
/// compute with `f32`: a millimetre at a kilometre.
const SLACK: f64 = 1.0e-6;

/// A set of render layers: an object is in some, a camera sees some, and it draws the object when
/// they have one in common. Everything is in all layers by default.
///
/// ```
/// use pragma_renderer_core::RenderLayers;
///
/// let (world, gizmos) = (RenderLayers::layer(0), RenderLayers::layer(1));
/// let editor = world.with(gizmos);
/// assert!(editor.intersects(gizmos) && !world.intersects(gizmos));
/// assert!(RenderLayers::default().intersects(gizmos));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderLayers(pub u32);

impl RenderLayers {
    /// Every layer.
    pub const ALL: Self = Self(u32::MAX);
    /// No layer: never drawn, or an empty view.
    pub const NONE: Self = Self(0);

    /// One layer, 0 to 31; [`NONE`](Self::NONE) for a higher number.
    #[must_use]
    pub const fn layer(index: u32) -> Self {
        match 1u32.checked_shl(index) {
            Some(bit) => Self(bit),
            None => Self::NONE,
        }
    }

    /// The layers of both.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether they have a layer in common.
    #[must_use]
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl Default for RenderLayers {
    fn default() -> Self {
        Self::ALL
    }
}

/// How the objects of a view were sorted out (DECISIONS.md #81). Every object is in one of
/// `layers`, `distance`, `frustum`, `small` and `drawn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct CullCounts {
    /// Groups of objects tested in this frame: 0 when the last result was used again.
    pub groups_tested: u32,
    /// Objects tested one by one in this frame.
    pub tested: u32,
    /// Left out: in no layer of the view.
    pub layers: u32,
    /// Left out: beyond a draw distance.
    pub distance: u32,
    /// Left out: outside the view's volume.
    pub frustum: u32,
    /// Left out: too small on the screen.
    pub small: u32,
    /// Drawn.
    pub drawn: u32,
}

impl CullCounts {
    /// Adds the counts of another view.
    pub const fn add(&mut self, other: &Self) {
        self.groups_tested = self.groups_tested.saturating_add(other.groups_tested);
        self.tested = self.tested.saturating_add(other.tested);
        self.layers = self.layers.saturating_add(other.layers);
        self.distance = self.distance.saturating_add(other.distance);
        self.frustum = self.frustum.saturating_add(other.frustum);
        self.small = self.small.saturating_add(other.small);
        self.drawn = self.drawn.saturating_add(other.drawn);
    }
}

/// The levels of detail that a frame's views drew (DECISIONS.md #93).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct LodCounts {
    /// Drawn objects whose mesh has levels, by the level, the finest first. One that changes from
    /// one level to another counts for the new one.
    pub levels: [u32; crate::MeshData::MAX_LODS],
    /// Those among them that are drawn with two levels, because they change.
    pub fading: u32,
}

impl LodCounts {
    /// Adds the counts of another view.
    pub fn add(&mut self, other: &Self) {
        for (level, more) in self.levels.iter_mut().zip(other.levels) {
            *level = level.saturating_add(more);
        }
        self.fading = self.fading.saturating_add(other.fading);
    }
}

/// The point and spot lights of a frame's views (DECISIONS.md #87).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct LightCounts {
    /// Lights that a view may see, summed over the views.
    pub visible: u32,
    /// Lights in the lists of the clusters, summed over the clusters of all views.
    pub listed: u32,
    /// Lights left out of clusters that were full, summed in the same way.
    pub overflow: u32,
    /// The most lights that touch one cluster, whether it has room for them or not.
    pub most: u32,
}

/// The shadows of a frame (DECISIONS.md #170, #171). A shadow view is a tile of the atlas: a cascade of the
/// sun, a spot light, or one of the six sides of a point light. With 2D lights it is the picture of what stops
/// light in a view (DECISIONS.md #209), and a sun counts as a light. The draws of shadows are only here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct ShadowCounts {
    /// Point and spot lights with a shadow in this frame.
    pub lights: u32,
    /// Those that a view sees and that should have one, but got no place.
    pub starved: u32,
    /// Shadow views that this frame uses.
    pub views: u32,
    /// Those that were drawn again.
    pub drawn: u32,
    /// Those that would have been drawn, but wait for a later frame: they show what they had.
    pub postponed: u32,
    /// Of those that were drawn, the ones that took what does not move from the cache.
    pub cached: u32,
    /// Shadow views whose part of the cache was drawn.
    pub cache_draws: u32,
    /// Of those, the cascades of the sun that moved on: only what is new in them was drawn (DECISIONS.md #225).
    pub moved_on: u32,
    /// Draw calls in all shadow views.
    pub draws: u32,
    /// Instances in them.
    pub instances: u32,
    /// Lamps of 2D, in each view, whose part of the mask was made again (DECISIONS.md #209).
    pub masks: u32,
}

/// The impostors of a frame (DECISIONS.md #205).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[non_exhaustive]
pub struct ImpostorCounts {
    /// Meshes, each with one of its materials, whose pictures can be drawn.
    pub ready: u32,
    /// Those that a view would draw so, but whose pictures are not there yet.
    pub waiting: u32,
    /// Pictures that the frame takes, and the triangles drawn for them, which are only here.
    pub pictures: u32,
    /// See [`pictures`](Self::pictures).
    pub triangles: u64,
    /// Bytes of all pictures on the device.
    pub bytes: u64,
}

/// The volume that a view sees, from
/// [`PrepareContext::view_volume`](crate::PrepareContext::view_volume). It is a value: it may be
/// kept and used after the camera moved on.
#[derive(Debug, Clone)]
pub struct ViewVolume {
    /// Relative to the camera, in the world's orientation; the normals point inside.
    planes: Planes,
    size: ScreenSize,
    pub(crate) around: Around,
}

type Planes = smallvec::SmallVec<[DPlane; 6]>;

/// How large things are on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScreenSize {
    /// Pixels of a length of 1 m, at a distance of 1 m with a perspective.
    pixels: f32,
    perspective: bool,
}

impl ViewVolume {
    pub(crate) fn new(view: &ViewDesc, around: Around) -> Self {
        let projection = view.projection();
        let matrix =
            projection.as_dmat4() * DMat4::from_quat(view.rotation().as_dquat().conjugate());
        let frustum = DFrustum::from_view_projection(matrix);
        let sides = [
            frustum.left,
            frustum.right,
            frustum.bottom,
            frustum.top,
            frustum.near,
        ];
        let planes = sides
            .into_iter()
            .chain(frustum.far)
            // A degenerate projection: what cannot be tested does not cull.
            .filter(|plane| {
                (plane.normal.length_squared() - 1.0).abs() < 1.0e-6 && plane.d.is_finite()
            })
            .collect();
        let (w, h) = view.extent();
        let pixels =
            (projection.x_axis.x.abs() * w as f32).max(projection.y_axis.y.abs() * h as f32) * 0.5;
        Self {
            planes,
            size: ScreenSize {
                pixels,
                perspective: projection.z_axis.w != 0.0,
            },
            around,
        }
    }
}

/// A view's volume in the axes of one spatial frame, from
/// [`PrepareContext::volume_in`](crate::PrepareContext::volume_in).
#[derive(Debug, Clone)]
pub struct FrameVolume {
    planes: Planes,
    size: ScreenSize,
    rotation: DQuat,
    camera: DVec3,
}

impl FrameVolume {
    /// `volume` in a frame with the orientation `rotation` in the world, where the camera is at
    /// `camera`.
    pub(crate) fn new(volume: &ViewVolume, rotation: DQuat, camera: DVec3) -> Self {
        let inverse = rotation.conjugate();
        let turn = |plane: &DPlane| DPlane {
            normal: inverse.mul_vec3(plane.normal),
            d: plane.d,
        };
        Self {
            planes: volume.planes.iter().map(turn).collect(),
            size: volume.size,
            rotation,
            camera,
        }
    }

    /// Where `position`, in the frame, is relative to the camera, in the world's orientation: as
    /// the shaders have it.
    #[must_use]
    pub fn relative(&self, position: DVec3) -> Vec3 {
        self.rotation.mul_vec3(position - self.camera).as_vec3()
    }

    /// `direction`, in the frame, in the world's orientation.
    #[must_use]
    pub fn direction(&self, direction: Vec3) -> Vec3 {
        self.rotation.as_quat().mul_vec3(direction)
    }

    /// Whether a view may see something inside of a sphere: never `false` for what is visible.
    #[must_use]
    pub fn touches(&self, centre: DVec3, radius: f64) -> bool {
        let at = centre - self.camera;
        let reach = radius + (at.length() + radius) * SLACK;
        // Not outside for a NaN.
        !self
            .planes
            .iter()
            .any(|plane| at.dot(plane.normal) + plane.d + reach < 0.0)
    }

    /// Where the camera is in the frame.
    #[must_use]
    pub const fn camera(&self) -> DVec3 {
        self.camera
    }

    /// Whether `bounds`, in the frame, is outside, inside or on the border of what the view sees.
    /// Never [`Outside`](Containment::Outside) for something that is visible.
    #[must_use]
    pub fn test(&self, bounds: &DAabb) -> Containment {
        let (centre, half) = (bounds.center(), bounds.half_extents());
        let at = centre - self.camera;
        let slack = (at.length() + half.length()) * SLACK;
        let mut inside = true;
        for plane in &self.planes {
            let reach = half.dot(plane.normal.abs()) + slack;
            let distance = at.dot(plane.normal) + plane.d;
            if distance + reach < 0.0 {
                return Containment::Outside;
            }
            // Not for a NaN: that is neither outside nor inside.
            inside &= distance - reach >= 0.0;
        }
        if inside {
            Containment::Inside
        } else {
            Containment::Intersecting
        }
    }

    /// The volume relative to `origin`, for many tests with `f32` near it.
    #[must_use]
    pub fn at(&self, origin: DVec3) -> LocalVolume {
        let offset = origin - self.camera;
        // For the object's own part, see `LocalVolume::pad`.
        let slack = (offset.length() + crate::CELL_SIZE) * SLACK;
        let mut planes = [[0.0, 0.0, 0.0, f32::INFINITY]; 6];
        for (out, plane) in planes.iter_mut().zip(&self.planes) {
            let n = plane.normal.as_vec3();
            let d = offset.dot(plane.normal) + plane.d + slack;
            *out = [n.x, n.y, n.z, d as f32];
        }
        LocalVolume {
            planes,
            count: self.planes.len().min(6),
            camera: (-offset).as_vec3(),
            pixels: self.size.pixels,
            perspective: self.size.perspective,
        }
    }
}

/// A view's volume relative to a place, in `f32`: for bounds near that place, in the axes of its
/// frame. From [`FrameVolume::at`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalVolume {
    planes: [[f32; 4]; 6],
    count: usize,
    camera: Vec3,
    pixels: f32,
    perspective: bool,
}

impl LocalVolume {
    /// The planes, `[x, y, z, d]` each: a point `p` is inside where `xyz · p + d >= 0`.
    #[must_use]
    pub fn planes(&self) -> &[[f32; 4]] {
        self.planes.get(..self.count).unwrap_or_default()
    }

    /// Where the camera is.
    #[must_use]
    pub const fn camera(&self) -> Vec3 {
        self.camera
    }

    /// The pixels of a length of 1 m: at a distance of 1 m with a [perspective](Self::perspective),
    /// everywhere without one.
    #[must_use]
    pub const fn pixels(&self) -> f32 {
        self.pixels
    }

    /// Whether what is farther away is smaller.
    #[must_use]
    pub const fn perspective(&self) -> bool {
        self.perspective
    }

    /// The half size to use for a box around `centre` with the half size `half`, so that the
    /// rounding of `f32` never puts it outside when it is not.
    #[must_use]
    pub fn pad(centre: Vec3, half: Vec3) -> Vec3 {
        half + Vec3::splat((centre.abs().element_sum() + half.element_sum()) * SLACK as f32)
    }

    /// Whether a box is outside, inside or on the border of what the view sees. Give it a
    /// [padded](Self::pad) half size.
    #[must_use]
    pub fn test(&self, centre: Vec3, half: Vec3) -> Containment {
        let mut inside = true;
        for &[x, y, z, d] in self.planes() {
            let normal = Vec3::new(x, y, z);
            let distance = normal.dot(centre) + d;
            let reach = normal.abs().dot(half);
            if distance + reach < 0.0 {
                return Containment::Outside;
            }
            // Not for a NaN: that is neither outside nor inside.
            inside &= distance - reach >= 0.0;
        }
        if inside {
            Containment::Inside
        } else {
            Containment::Intersecting
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IdSpace, RenderTarget, ViewIndex};
    use pragma_math::{Mat4, Quat};

    fn volume(projection: Mat4) -> ViewVolume {
        let target = RenderTarget::Surface(IdSpace::new().reserve());
        let mut view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, projection);
        view.resolve(ViewIndex(0), (200, 100), None, 0);
        ViewVolume::new(&view, Around::new())
    }

    fn cube(at: DVec3) -> DAabb {
        DAabb::from_center_half_extents(at, DVec3::splat(1.0))
    }

    #[test]
    fn a_perspective_has_no_far_plane_and_an_orthographic_view_has() {
        let perspective = volume(Mat4::perspective_infinite_reverse_rh(1.0, 2.0, 0.1));
        assert_eq!(perspective.planes.len(), 5);
        assert!(perspective.size.perspective);
        // Reversed depth: near and far are swapped.
        let flat = volume(Mat4::orthographic_rh(-20.0, 20.0, -10.0, 10.0, 100.0, 1.0));
        assert_eq!(flat.planes.len(), 6);
        assert!(!flat.size.perspective);
        assert_eq!(flat.size.pixels, 5.0);
        let see =
            |v: &ViewVolume, at| FrameVolume::new(v, DQuat::IDENTITY, DVec3::ZERO).test(&cube(at));
        let far = DVec3::new(0.0, 0.0, -1.0e12);
        assert_eq!(see(&perspective, far), Containment::Inside);
        assert_eq!(see(&flat, far), Containment::Outside);
        assert_eq!(see(&flat, DVec3::new(0.0, 0.0, -50.0)), Containment::Inside);
        assert_eq!(
            see(&flat, DVec3::new(20.5, 0.0, -50.0)),
            Containment::Intersecting
        );
        for v in [&perspective, &flat] {
            assert_eq!(see(v, DVec3::new(0.0, 0.0, 5.0)), Containment::Outside);
        }
        // The camera is inside.
        assert_eq!(see(&perspective, DVec3::ZERO), Containment::Intersecting);
    }

    #[test]
    fn a_sphere_and_a_place_in_a_turned_frame() {
        let v = volume(Mat4::perspective_infinite_reverse_rh(1.0, 2.0, 0.1));
        // The frame's +X is the world's -Z, where the camera looks.
        let turn = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_2);
        let v = FrameVolume::new(&v, turn, DVec3::new(1.0e9, 0.0, 0.0));
        let ahead = DVec3::new(1.0e9 + 10.0, 1.0, 0.0);
        assert!((v.relative(ahead) - Vec3::new(0.0, 1.0, -10.0)).length() < 1.0e-5);
        assert!((v.direction(Vec3::X) - Vec3::NEG_Z).length() < 1.0e-6);
        assert!(v.touches(ahead, 0.0));
        let behind = DVec3::new(1.0e9 - 10.0, 0.0, 0.0);
        assert!(!v.touches(behind, 9.0) && v.touches(behind, 10.5));
        assert!(v.touches(DVec3::splat(f64::NAN), 1.0));
    }

    #[test]
    fn a_broken_projection_culls_nothing() {
        for bad in [Mat4::ZERO, Mat4::from_cols_array([f32::NAN; 16])] {
            let v = FrameVolume::new(&volume(bad), DQuat::IDENTITY, DVec3::ZERO);
            for at in [DVec3::ZERO, DVec3::splat(1.0e9), DVec3::splat(-1.0e9)] {
                assert_ne!(v.test(&cube(at)), Containment::Outside);
                let local = v.at(at).test(Vec3::ZERO, Vec3::ONE);
                assert_ne!(local, Containment::Outside);
            }
        }
    }

    #[test]
    fn layers() {
        assert_eq!(RenderLayers::layer(32), RenderLayers::NONE);
        assert!(!RenderLayers::NONE.intersects(RenderLayers::ALL));
        assert_eq!(
            RenderLayers::layer(0).with(RenderLayers::layer(31)),
            RenderLayers(0x8000_0001)
        );
    }
}
