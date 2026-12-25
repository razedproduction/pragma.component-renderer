//! Views: what a feature renders, from where, into which target.

use pragma_math::{DMat4, DVec3, Mat4, Quat, Rect};

use crate::{LinearRgba, SpatialFrameId, SurfaceId, TextureId};

/// Where a view renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RenderTarget {
    /// A window surface (or an offscreen surface).
    Surface(SurfaceId),
    /// A render texture ([`SceneCommands::add_render_texture`](crate::SceneCommands::add_render_texture),
    /// DECISIONS.md #57): the editor's viewport panels. Render textures render before every
    /// surface in a frame, so a surface's UI shows this frame's pixels.
    Texture(TextureId),
}

/// How a view's scene light becomes a color of the display (DECISIONS.md #113).
///
/// Middle gray, a display value of 0.18, stays where it is with every curve, so that changing the
/// curve does not make the picture brighter or darker. What is shown as given (unlit materials,
/// lines, a [clear color](ViewDesc::with_clear)) goes around the curve, and so does the UI.
///
/// ```
/// use pragma_renderer_core::Tonemapping;
///
/// // A view that a feature adds is shown as it is; cameras of the 3D scene have AgX.
/// assert_eq!(Tonemapping::default(), Tonemapping::None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Tonemapping {
    /// The color as it is, cut off at the brightest the display has.
    #[default]
    None,
    /// `c / (1 + c)` for each channel. The cheapest: flat, and never quite white.
    Reinhard,
    /// A fit of the ACES reference rendering and sRGB output transforms: strong contrast and strong
    /// colors, as in films.
    Aces,
    /// AgX with its default contrast: colors stay close to those of the materials, and bright ones go
    /// to white without a change of hue.
    AgX,
}

/// The index of a view within its frame, in the order views were added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewIndex(pub u32);

/// One view of a frame: a camera on a target (architecture §6.1). Features add views in
/// [`RenderFeature::prepare`](crate::RenderFeature::prepare); the renderer fills in the pixel
/// extent and calls every feature's `build` once per view.
///
/// Positions are large-world (DECISIONS.md #29): the view has an `f64` origin (the camera's
/// position) and every matrix here is **camera-relative** — the view matrix holds only the
/// rotation, and objects are uploaded with the origin subtracted. Depth is reversed-Z: 1 at
/// the near plane, 0 at infinity.
///
/// ```
/// use pragma_renderer_core::{RenderTarget, SurfaceId, ViewDesc, IdSpace};
/// use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat};
///
/// let surface: SurfaceId = IdSpace::new().reserve();
/// let view = ViewDesc::new(
///     RenderTarget::Surface(surface),
///     DVec3::new(0.0, 2.0, 5.0),
///     Quat::IDENTITY,
///     Mat4::perspective_infinite_reverse_rh(1.0, 16.0 / 9.0, 0.1),
/// )
/// .with_exposure(1.0);
/// assert_eq!(view.origin(), DVec3::new(0.0, 2.0, 5.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewDesc {
    target: RenderTarget,
    origin: DVec3,
    rotation: Quat,
    projection: Mat4,
    viewport: Option<Rect>,
    exposure: f32,
    tonemapping: Tonemapping,
    clear: LinearRgba,
    order: i32,
    object_ids: bool,
    /// Where the camera is, in a spatial frame.
    place: Option<(SpatialFrameId, DVec3)>,
    // Filled by the renderer.
    index: ViewIndex,
    viewport_px: [u32; 4],
    /// Not drawn: its cell table did not fit.
    pub(crate) dropped: bool,
}

impl ViewDesc {
    /// A view of `target` from `origin` looking along `rotation * -Z`, with `projection`
    /// (reversed-Z, e.g. [`Mat4::perspective_infinite_reverse_rh`]).
    #[must_use]
    pub const fn new(
        target: RenderTarget,
        origin: DVec3,
        rotation: Quat,
        projection: Mat4,
    ) -> Self {
        Self {
            target,
            origin,
            rotation,
            projection,
            viewport: None,
            exposure: 1.0,
            tonemapping: Tonemapping::None,
            clear: LinearRgba::BLACK,
            order: 0,
            object_ids: false,
            place: None,
            index: ViewIndex(0),
            viewport_px: [0; 4],
            dropped: false,
        }
    }

    /// The view of a camera at `position` in `frame`, for full precision however far that frame
    /// is from the world's origin. [`origin`](Self::origin) and [`rotation`](Self::rotation) stay
    /// what [`new`](Self::new) got: the same place and orientation in the world
    /// ([`PrepareContext::frame_pose`](crate::PrepareContext::frame_pose)).
    #[must_use]
    pub const fn with_place(mut self, frame: SpatialFrameId, position: DVec3) -> Self {
        self.place = Some((frame, position));
        self
    }

    /// The camera's frame and its position there.
    pub(crate) fn place(&self) -> (Option<SpatialFrameId>, DVec3) {
        match self.place {
            Some((frame, position)) => (Some(frame), position),
            None => (None, self.origin),
        }
    }

    /// Whether `other` has the same place, orientation, projection and size in pixels, so that it
    /// sees the same: whatever its target, viewport or exposure.
    #[must_use]
    pub fn sees_like(&self, other: &Self) -> bool {
        self.origin == other.origin
            && self.rotation == other.rotation
            && self.projection == other.projection
            && self.place == other.place
            && self.extent() == other.extent()
    }

    /// The view restricted to `viewport`, in fractions of the target (0..1, origin top-left):
    /// split screen, picture in picture.
    #[must_use]
    pub const fn with_viewport(mut self, viewport: Rect) -> Self {
        self.viewport = Some(viewport);
        self
    }

    /// The view with a linear exposure: the factor from scene luminance in nits to a display
    /// value (`1 / (1.2 · 2^EV100)` for an EV100, DECISIONS.md #22).
    #[must_use]
    pub const fn with_exposure(mut self, exposure: f32) -> Self {
        self.exposure = exposure;
        self
    }

    /// The view with a tone curve.
    #[must_use]
    pub const fn with_tonemapping(mut self, tonemapping: Tonemapping) -> Self {
        self.tonemapping = tonemapping;
        self
    }

    /// The view with a display-referred background color for features that clear to it.
    #[must_use]
    pub const fn with_clear(mut self, clear: LinearRgba) -> Self {
        self.clear = clear;
        self
    }

    /// The view with a draw order among the views of one target (lower first).
    #[must_use]
    pub const fn with_order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    /// The view with (or without) an **object-id target** (DECISIONS.md #36, #57): a
    /// [`SceneObjectIds`](crate::SceneObjectIds) slot that features write each drawn object's
    /// index into, read by selection outlines, the object-id debug view and
    /// [`Renderer::pick`](crate::Renderer::pick). Off by default: it costs nothing then. A view
    /// gets one for the frame anyway while a pick on its target is pending.
    #[must_use]
    pub const fn with_object_ids(mut self, object_ids: bool) -> Self {
        self.object_ids = object_ids;
        self
    }

    /// Whether the view asked for an object-id target.
    #[must_use]
    pub const fn object_ids(&self) -> bool {
        self.object_ids
    }

    /// The target.
    #[must_use]
    pub const fn target(&self) -> RenderTarget {
        self.target
    }

    /// The camera's position in the world: the origin of the camera-relative space.
    #[must_use]
    pub const fn origin(&self) -> DVec3 {
        self.origin
    }

    /// The camera's orientation.
    #[must_use]
    pub const fn rotation(&self) -> Quat {
        self.rotation
    }

    /// The projection.
    #[must_use]
    pub const fn projection(&self) -> Mat4 {
        self.projection
    }

    /// The camera-relative view matrix: the inverse of the rotation.
    #[must_use]
    pub fn view_matrix(&self) -> Mat4 {
        Mat4::from_quat(self.rotation.conjugate())
    }

    /// The camera-relative view-projection matrix, computed in `f64`.
    #[must_use]
    pub fn view_projection(&self) -> Mat4 {
        (self.projection.as_dmat4() * DMat4::from_quat(self.rotation.as_dquat().conjugate()))
            .as_mat4()
    }

    /// The linear exposure: from nits to a display value.
    #[must_use]
    pub const fn exposure(&self) -> f32 {
        self.exposure
    }

    /// The part of the [exposure](Self::exposure) that is in the view's light already
    /// (DECISIONS.md #111): [`SceneColor`](crate::SceneColor), the lighting inputs and everything
    /// that the shader modules give are nits times this. It is the largest power of two that is not
    /// above the exposure, at least 2⁻⁴⁰ and at most 2⁴⁰. Multiply light in nits that a pass gets from
    /// the CPU by it; shaders have the same number as `view.pre_exposure`.
    ///
    /// ```
    /// # use pragma_renderer_core::{RenderTarget, SurfaceId, ViewDesc, IdSpace};
    /// # use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat};
    /// # let target = RenderTarget::Surface(IdSpace::new().reserve());
    /// # let view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY);
    /// assert_eq!(view.with_exposure(0.3).pre_exposure(), 0.25);
    /// ```
    #[must_use]
    pub fn pre_exposure(&self) -> f32 {
        pre_exposure(self.exposure)
    }

    /// The tone curve.
    #[must_use]
    pub const fn tonemapping(&self) -> Tonemapping {
        self.tonemapping
    }

    /// The display-referred clear color.
    #[must_use]
    pub const fn clear(&self) -> LinearRgba {
        self.clear
    }

    /// The draw order.
    #[must_use]
    pub const fn order(&self) -> i32 {
        self.order
    }

    /// The viewport as fractions of the target, if restricted.
    #[must_use]
    pub const fn viewport(&self) -> Option<Rect> {
        self.viewport
    }

    /// The view's index in its frame (set by the renderer).
    #[must_use]
    pub const fn index(&self) -> ViewIndex {
        self.index
    }

    /// The viewport in pixels of the target: `[x, y, width, height]` (set by the renderer).
    #[must_use]
    pub const fn viewport_px(&self) -> [u32; 4] {
        self.viewport_px
    }

    /// The viewport's size in pixels: the extent of the view's scene targets.
    #[must_use]
    pub const fn extent(&self) -> (u32, u32) {
        (self.viewport_px[2], self.viewport_px[3])
    }

    /// Width over height of the viewport (1 for an empty one).
    #[must_use]
    pub fn aspect(&self) -> f32 {
        let (w, h) = self.extent();
        if w == 0 || h == 0 {
            1.0
        } else {
            w as f32 / h as f32
        }
    }

    /// Whether the target pixel `(x, y)` lies in the view's viewport (set by the renderer).
    #[must_use]
    pub const fn contains_pixel(&self, x: u32, y: u32) -> bool {
        let [vx, vy, w, h] = self.viewport_px;
        x >= vx && y >= vy && x.wrapping_sub(vx) < w && y.wrapping_sub(vy) < h
    }

    pub(crate) fn resolve(&mut self, index: ViewIndex, target_size: (u32, u32)) {
        self.index = index;
        self.viewport_px = viewport_pixels(self.viewport, target_size);
    }
}

/// The pixel rectangle of a fractional viewport, clamped to the target.
fn viewport_pixels(viewport: Option<Rect>, (width, height): (u32, u32)) -> [u32; 4] {
    let Some(rect) = viewport else {
        return [0, 0, width, height];
    };
    let to_px = |fraction: f32, size: u32| -> u32 {
        let value = pragma_math::scalar::round(
            pragma_math::scalar::clamp(fraction, 0.0, 1.0) * size as f32,
        );
        // In 0..=size after the clamp; `as` saturates.
        (value as u32).min(size)
    };
    let x0 = to_px(rect.min.x, width);
    let y0 = to_px(rect.min.y, height);
    let x1 = to_px(rect.max.x, width).max(x0);
    let y1 = to_px(rect.max.y, height).max(y0);
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

/// [`ViewDesc::pre_exposure`]. A power of two, so that what is multiplied by it rounds as before.
fn pre_exposure(exposure: f32) -> f32 {
    const LEAST: f32 = 1.0 / (1u64 << 40) as f32;
    const MOST: f32 = (1u64 << 40) as f32;
    if exposure > 0.0 && exposure < f32::INFINITY {
        // The exponent without the mantissa.
        let power = f32::from_bits(exposure.to_bits() & f32::INFINITY.to_bits());
        pragma_math::scalar::clamp(power, LEAST, MOST)
    } else {
        1.0
    }
}

/// The size of the `pragma::view` uniform in bytes.
pub const VIEW_UNIFORM_SIZE: u64 = 4 * 64 + 16 + 16 + 16;

/// The bytes of a view's `pragma::view` uniform for this frame.
pub(crate) fn view_uniform(
    view: &ViewDesc,
    input: &crate::FrameInput,
    cell_table: u32,
) -> [u8; VIEW_UNIFORM_SIZE as usize] {
    let mut bytes = [0u8; VIEW_UNIFORM_SIZE as usize];
    let view_proj = view.view_projection();
    let inverse = (view.projection.as_dmat4()
        * DMat4::from_quat(view.rotation.as_dquat().conjugate()))
    .try_inverse()
    .map_or(Mat4::IDENTITY, DMat4::as_mat4);
    let mut cursor = crate::ByteWriter::new(&mut bytes);
    for matrix in [view_proj, inverse, view.view_matrix(), view.projection] {
        cursor.mat4(matrix);
    }
    let [x, y, w, h] = view.viewport_px;
    cursor.f32s(&[x as f32, y as f32, w as f32, h as f32]);
    let pre = view.pre_exposure();
    cursor.f32s(&[input.time() as f32, input.delta(), view.exposure / pre]);
    cursor.u32((input.frame() & 0xffff_ffff) as u32);
    cursor.u32(cell_table);
    cursor.f32s(&[pre]);
    bytes
}

#[cfg(test)]
#[path = "../tests/support/spirv.rs"]
#[allow(clippy::arithmetic_side_effects)]
mod spirv;

/// `View` of `pragma::view` reads what `view_uniform` writes, by the offsets and matrix layouts
/// in the compiled SPIR-V.
#[test]
fn the_view_struct_matches_the_upload() {
    use spirv::{members, read};
    let mut view = ViewDesc::new(
        RenderTarget::Surface(crate::IdSpace::new().reserve()),
        DVec3::ZERO,
        Quat::from_rotation_y(0.5),
        Mat4::from_cols_array(core::array::from_fn(|i| 1.0 + i as f32)),
    );
    view.viewport_px = [1, 2, 3, 4];
    view.exposure = 0.75;
    let input = crate::FrameInput::fixed(7, 0.25);
    let bytes = view_uniform(&view, &input, 48);
    let output = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::output").then_some(spirv))
        .unwrap();
    let layout = members(output, "View");
    // The last word, and what fills the uniform up to a multiple of 16.
    let end = layout.last().map(|m| m.offset + 12);
    assert_eq!(end, Some(VIEW_UNIFORM_SIZE as usize));
    let matrix = |name| core::array::from_fn(|lane| read(&bytes, &layout, name, lane));
    assert_eq!(matrix("projection"), view.projection.to_cols_array());
    assert_eq!(matrix("view_proj"), view.view_projection().to_cols_array());
    assert_eq!(matrix("view"), view.view_matrix().to_cols_array());
    let value = |name, lane| read(&bytes, &layout, name, lane);
    assert_eq!(
        [0, 1, 2, 3].map(|i| value("viewport", i)),
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(value("time", 0), input.time() as f32);
    assert_eq!(value("delta", 0), 0.25);
    assert_eq!(value("exposure", 0), 1.5);
    assert_eq!(value("pre_exposure", 0), 0.5);
    assert_eq!(value("frame", 0).to_bits(), 7);
    assert_eq!(value("cell_table", 0).to_bits(), 48);
}

#[test]
fn pre_exposure_is_the_power_of_two_below() {
    for exponent in -40..=40 {
        let power = 2f32.powi(exponent);
        for mantissa in [1.0f32, 1.25, 1.999] {
            assert_eq!(pre_exposure(power * mantissa), power);
        }
    }
    // The ends, and what is no exposure.
    assert_eq!(pre_exposure(1.0e-30), 2f32.powi(-40));
    assert_eq!(pre_exposure(f32::MIN_POSITIVE / 8.0), 2f32.powi(-40));
    assert_eq!(pre_exposure(1.0e30), 2f32.powi(40));
    for none in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(pre_exposure(none), 1.0);
    }
}
