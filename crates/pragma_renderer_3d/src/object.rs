//! One drawn object on the device (DECISIONS.md #73, #74): what `pragma::draw3d` reads for it.

use pragma_math::{DVec3, LargeTransform, Mat4, Vec3};
use pragma_renderer_core::{
    ByteWriter, Cell, GpuMesh, Listed, OBJECT_SIZE, PrepareContext, RenderError,
};

use crate::MeshInstance;

/// Where the first joint is in a slot.
const JOINTS: std::ops::Range<usize> = 116..120;

/// A mesh instance in the renderer's resident objects, for features that draw meshes with their
/// own shaders: the functions of `pragma::draw3d` read it. The built-in 3D path uses the same.
///
/// Call [`update`](Self::update) when the instance or its mesh changed, not each frame: a moving
/// camera needs nothing. In every frame and for every view, list a draw's objects as they are
/// [`listed`](Self::listed) with [`PrepareContext::list_objects`]. Give the object back with [`release`](Self::release); a dropped one keeps its slot for good.
/// `docs/shaders.md` has a complete feature.
///
/// ```
/// use pragma_renderer_3d::{DrawObject, MeshInstance};
/// use pragma_renderer_core::{GpuMesh, PrepareContext, RenderError, ViewIndex};
///
/// fn upload(
///     cx: &mut PrepareContext<'_>,
///     object: &mut DrawObject,
///     instance: &MeshInstance,
///     mesh: &GpuMesh,
///     view: ViewIndex,
/// ) -> Result<std::ops::Range<u32>, RenderError> {
///     object.update(cx, instance, mesh, 0)?;
///     cx.list_objects(view, object.listed().as_slice()) // The instances to draw there.
/// }
/// ```
#[derive(Debug, Default)]
pub struct DrawObject {
    slot: Option<u32>,
    cell: Option<Cell>,
    object: u64,
    index: u32,
}

impl DrawObject {
    /// An object that is not on the device yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: None,
            cell: None,
            object: 0,
            index: 0,
        }
    }

    /// Its slot; `None` before the first update and after a release.
    #[must_use]
    pub const fn slot(&self) -> Option<u32> {
        self.slot
    }

    /// Its entry in a list of objects; `None` before the first update and after a release.
    #[must_use]
    pub fn listed(&self) -> Option<Listed> {
        Some(Listed {
            slot: self.slot?,
            cell: self.cell.as_ref()?.index(),
        })
    }

    /// Writes `instance` with `mesh` into the object's slot, taking one if it has none. `material`
    /// is what `object_material` returns in the shader: an index into the feature's own materials,
    /// or 0. The renderer does not read [`MeshInstance::material`] here.
    ///
    /// # Errors
    ///
    /// [`RenderError::LimitExceeded`] when slots or cells run out; [`RenderError::Invalid`] for a
    /// transform that is not finite, a [`frame`](MeshInstance::frame) without a place in the world
    /// and a skinned mesh, whose joints have no public form yet. The object stays as it was.
    pub fn update(
        &mut self,
        cx: &mut PrepareContext<'_>,
        instance: &MeshInstance,
        mesh: &GpuMesh,
        material: u32,
    ) -> Result<u32, RenderError> {
        if mesh.required_joints != 0 {
            return Err(RenderError::invalid("draw object", "a skinned mesh"));
        }
        self.write(cx, instance, mesh, material)
    }

    pub(crate) fn write(
        &mut self,
        cx: &mut PrepareContext<'_>,
        instance: &MeshInstance,
        mesh: &GpuMesh,
        material: u32,
    ) -> Result<u32, RenderError> {
        let transform = &instance.transform;
        if !transform.is_finite() {
            return Err(RenderError::invalid("transform", "not finite"));
        }
        let slot = match self.slot {
            Some(slot) => slot,
            None => {
                let limits = *cx.device().limits();
                cx.objects().insert(&[], &limits)?
            }
        };
        let centre = match cx.enter_cell(&mut self.cell, instance.frame, transform.translation) {
            Ok(centre) => centre,
            Err(error) => {
                if self.slot.is_none() {
                    cx.objects().remove(slot);
                }
                return Err(error);
            }
        };
        self.slot = Some(slot);
        if self.object != instance.object {
            let index = cx.hold_object_index(instance.object);
            cx.release_object_index(self.index);
            (self.object, self.index) = (instance.object, index);
        }
        let mut bytes = [0; OBJECT_SIZE as usize];
        let shape = Shape {
            bounds: mesh.bounds,
            compact: mesh.compact,
            skinned: mesh.required_joints != 0,
        };
        write_object(
            &mut bytes,
            transform,
            centre,
            &shape,
            [self.index, 0, material, 0],
        );
        if mesh.required_joints != 0
            && let Some(old) = cx.objects().get(slot).and_then(|old| old.get(JOINTS))
            && let Some(new) = bytes.get_mut(JOINTS)
        {
            // `set_joints` changes them.
            new.copy_from_slice(old);
        }
        cx.objects().write(slot, 0, &bytes);
        Ok(slot)
    }

    /// Says where the object's palette starts in the ring, in matrices.
    pub(crate) fn set_joints(&self, cx: &mut PrepareContext<'_>, first: u32) {
        if let Some(slot) = self.slot {
            cx.objects().write(slot, JOINTS.start, &first.to_le_bytes());
        }
    }

    /// Gives back what the object holds. It can be updated again.
    pub fn release(&mut self, cx: &mut PrepareContext<'_>) {
        if let Some(slot) = self.slot.take() {
            cx.objects().remove(slot);
        }
        if let Some(cell) = self.cell.take() {
            cx.leave_cell(cell);
        }
        cx.release_object_index(self.index);
        (self.object, self.index) = (0, 0);
    }
}

/// The box, in the axes of its frame and relative to `origin`, around a box in the space of the
/// mesh: its centre, its half size, and the radius of the sphere around both. The half size is
/// padded, so that the tests of visibility and the shaders agree (DECISIONS.md #78).
pub(crate) fn frame_box(
    transform: &LargeTransform,
    origin: DVec3,
    (lo, hi): (Vec3, Vec3),
) -> (Vec3, Vec3, f32) {
    let model = transform.relative_to(origin).to_mat4();
    let (x, y, z) = (
        model.x_axis.truncate(),
        model.y_axis.truncate(),
        model.z_axis.truncate(),
    );
    let at = model.w_axis.truncate();
    let centre = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    let around = |half: Vec3| x.abs() * half.x + y.abs() * half.y + z.abs() * half.z;
    let place = x * centre.x + y * centre.y + z * centre.z + at;
    let reach = around(half);
    // What cancels in the sum leaves its rounding behind.
    let terms = around(centre.abs() + half) + at.abs();
    let half = reach + Vec3::splat(terms.element_sum() * 1.0e-6);
    if place.is_finite() && half.is_finite() {
        (place, half, half.length())
    } else {
        // Too large for `f32`: always in view.
        (Vec3::ZERO, Vec3::splat(f32::INFINITY), f32::INFINITY)
    }
}

/// The draw distance in an instance or a camera; infinite without one.
pub(crate) const fn distance_limit(limit: Option<f32>) -> f32 {
    match limit {
        Some(limit) if limit < 0.0 => 0.0,
        Some(limit) if !limit.is_nan() => limit,
        _ => f32::INFINITY,
    }
}

/// The radius of the sphere around the corners of a box in the space of the mesh. It does not depend
/// on the rotation.
pub(crate) fn sphere(transform: &LargeTransform, (lo, hi): (Vec3, Vec3)) -> f32 {
    ((hi - lo) * 0.5 * transform.scale).length()
}

/// The box around a skinned mesh in the pose of `palette`, in the mesh's space. A vertex is the
/// weighted mean of its places by each of its joints, and `joints` has the bounds of the vertices
/// that each joint moves. `grown` is what a shape adds to those.
pub(crate) fn posed_bounds(
    joints: &[Option<(Vec3, Vec3)>],
    palette: &[pragma_math::Affine3],
    grown: (Vec3, Vec3),
) -> (Vec3, Vec3) {
    let mut bounds = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for (joint, matrix) in joints.iter().zip(palette) {
        let Some((lo, hi)) = joint else {
            continue;
        };
        let m = matrix.to_mat4();
        let (x, y, z) = (
            m.x_axis.truncate(),
            m.y_axis.truncate(),
            m.z_axis.truncate(),
        );
        let (lo, hi) = (*lo + grown.0, *hi + grown.1);
        let (centre, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
        let place = x * centre.x + y * centre.y + z * centre.z + m.w_axis.truncate();
        let reach = x.abs() * half.x + y.abs() * half.y + z.abs() * half.z;
        // Weights on the device are rounded to 16 bits, so their sum is not quite 1.
        let reach = reach + Vec3::splat((place.abs() + reach).element_sum() * 1.0e-4);
        if !(place.is_finite() && reach.is_finite()) {
            return (Vec3::splat(f32::NEG_INFINITY), Vec3::splat(f32::INFINITY));
        }
        bounds.0 = bounds.0.min(place - reach);
        bounds.1 = bounds.1.max(place + reach);
    }
    if bounds.0.x <= bounds.1.x {
        bounds
    } else {
        (Vec3::ZERO, Vec3::ZERO) // No vertex at all.
    }
}

/// What a record holds of the mesh.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shape {
    pub bounds: (Vec3, Vec3),
    pub compact: bool,
    pub skinned: bool,
}

/// Writes `ObjectData` of `pragma::draw3d`: the model matrix inside the cell around `centre`, the
/// normal matrix, the local bounds, and the object index, the first joint, the material and the look of an
/// instance of a group.
pub(crate) fn write_object(
    out: &mut [u8],
    transform: &LargeTransform,
    centre: DVec3,
    shape: &Shape,
    refs: [u32; 4],
) {
    let (lo, hi) = shape.bounds;
    let mut placed = *transform;
    // Compact vertices are fractions of the bounds. A skin needs the mesh's own space first.
    if shape.compact && !shape.skinned {
        placed.translation = placed.transform_point3(lo.as_dvec3());
        placed.scale *= hi - lo;
    }
    let model = placed.relative_to(centre).to_mat4();
    let s = transform.scale;
    let inv = |v: f32| if v == 0.0 { 0.0 } else { 1.0 / v };
    // The inverse transpose of rotation · scale is rotation · scale⁻¹.
    let normal = Mat4::from_scale_rotation_translation(
        Vec3::new(inv(s.x), inv(s.y), inv(s.z)),
        transform.rotation,
        Vec3::ZERO,
    );
    let mut w = ByteWriter::new(out);
    for (column, lane) in [
        (model.x_axis, lo.x),
        (model.y_axis, lo.y),
        (model.z_axis, lo.z),
        (model.w_axis, if shape.compact { 1.0 } else { 0.0 }),
        (normal.x_axis, hi.x),
        (normal.y_axis, hi.y),
        (normal.z_axis, hi.z),
    ] {
        w.f32s(&[column.x, column.y, column.z, lane]);
    }
    for value in refs {
        w.u32(value);
    }
}

/// `ObjectData` of `pragma::draw3d` reads what `write_object` writes, by the offsets and matrix
/// layouts in the compiled SPIR-V.
#[test]
fn the_object_struct_matches_the_upload() {
    use crate::spirv::{members, read};
    use pragma_math::Quat;
    let bounds = (Vec3::new(1.0, 2.0, 3.0), Vec3::new(4.0, 5.0, 6.0));
    let shape = |compact| Shape {
        bounds,
        compact,
        skinned: false,
    };
    let centre = DVec3::new(1.0e12, -1.0e12, 1024.0);
    let transform = LargeTransform {
        translation: centre + DVec3::new(10.0, 20.0, 30.0),
        rotation: Quat::from_rotation_z(0.5),
        scale: Vec3::splat(2.0),
    };
    let mut bytes = [0; OBJECT_SIZE as usize];
    write_object(
        &mut bytes,
        &transform,
        centre,
        &shape(false),
        [7, 9, 11, 13],
    );
    let lit = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::lit").then_some(spirv))
        .unwrap();
    let layout = members(lit, "ObjectData");
    assert_eq!(
        layout.last().map(|m| m.offset + 16),
        Some(OBJECT_SIZE as usize)
    );
    let value = |name, lane| read(&bytes, &layout, name, lane);
    // Lane 4 * column + row: the shader's `model[row][column]`.
    assert_eq!(
        [12, 13, 14, 15].map(|i| value("model", i)),
        [10.0, 20.0, 30.0, 0.0]
    );
    assert_eq!([3, 7, 11].map(|i| value("model", i)), [1.0, 2.0, 3.0]);
    let (sin, cos) = 0.5f32.sin_cos();
    assert!((value("model", 1) - 2.0 * sin).abs() < 1e-6);
    assert!((value("normal_x", 1) - 0.5 * sin).abs() < 1e-6);
    assert!((value("normal_y", 1) - 0.5 * cos).abs() < 1e-6);
    assert_eq!(
        ["normal_x", "normal_y", "normal_z"].map(|name| value(name, 3)),
        [4.0, 5.0, 6.0]
    );
    assert_eq!(
        [0, 1, 2, 3].map(|i| value("refs", i).to_bits()),
        [7, 9, 11, 13]
    );

    // Compact vertices: the bounds are part of the matrix.
    write_object(&mut bytes, &transform, centre, &shape(true), [0; 4]);
    let value = |name, lane| read(&bytes, &layout, name, lane);
    let corner = transform.transform_point3(DVec3::new(1.0, 2.0, 3.0)) - centre;
    assert!((f64::from(value("model", 12)) - corner.x).abs() < 1e-4);
    assert!((value("model", 0) - 6.0 * cos).abs() < 1e-5);
    assert_eq!(value("model", 15), 1.0);
}
