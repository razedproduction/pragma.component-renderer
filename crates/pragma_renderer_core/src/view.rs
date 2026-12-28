//! Views: what a feature renders, from where, into which target.

use pragma_math::{DMat4, DVec3, Mat4, Quat, Rect, Vec2};

use crate::AutoExposure;
use crate::{LinearRgba, RenderLayers, RenderResolution, SpatialFrameId, SurfaceId, TextureId};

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

/// How the edges of the scene of a view are smoothed (DECISIONS.md #49, #130, #184): one way for a view. As a value of [`RenderSettings`](crate::RenderSettings) it is what views of the 3D scene have
/// that do not say anything else. Views of a 2D scene and the UI never have any.
///
/// The device decides what is there, and for [`Fxaa`](Self::Fxaa) and [`Temporal`](Self::Temporal) the
/// features: `Smooth` of `pragma_renderer_post` does both. A mode that is missing becomes the next lower one, and
/// [`RenderWarning::AntiAliasingReduced`](crate::RenderWarning::AntiAliasingReduced) says so once.
///
/// ```
/// use pragma_renderer_core::{AntiAliasing, RenderSettings};
///
/// let mut settings = RenderSettings::default();
/// settings.set(AntiAliasing::Msaa4);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum AntiAliasing {
    /// None.
    #[default]
    Off,
    /// Two samples for each pixel. `pragma_rhi` 2.0.0 has no such targets: it becomes `Off` today.
    Msaa2,
    /// Four samples for each pixel. The surface is still shaded once; the depth and the borders of
    /// triangles have four times the detail.
    Msaa4,
    /// Blends along the edges that are in the finished picture of the scene: the cheapest, also for the edges
    /// inside of a surface. It knows nothing of what is smaller than a pixel, so that still crawls.
    Fxaa,
    /// Each frame samples other places within the pixels, and the picture gathers them: smooth and calm, also
    /// inside of surfaces, and at a lower [resolution](RenderResolution) sharper than any one frame
    /// (DECISIONS.md #185). What moves is followed by its motion ([`SceneMotion`](crate::SceneMotion)). Only for
    /// a view with an [identity](ViewDesc::with_identity).
    Temporal,
}

impl AntiAliasing {
    /// Samples of each pixel.
    #[must_use]
    pub const fn samples(self) -> u32 {
        match self {
            Self::Off | Self::Fxaa | Self::Temporal => 1,
            Self::Msaa2 => 2,
            Self::Msaa4 => 4,
        }
    }

    /// The next cheaper mode.
    pub(crate) const fn lower(self) -> Self {
        match self {
            Self::Msaa4 => Self::Msaa2,
            Self::Msaa2 | Self::Off | Self::Fxaa => Self::Off,
            Self::Temporal => Self::Fxaa,
        }
    }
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
    samples: u32,
    anti_aliasing: AntiAliasing,
    resolution: RenderResolution,
    layers: RenderLayers,
    overlay: bool,
    /// Where the camera is, in a spatial frame.
    place: Option<(SpatialFrameId, DVec3)>,
    auto_exposure: Option<AutoExposure>,
    /// Who it is in every frame, and the cuts that it had.
    identity: Option<(u64, u32)>,
    // Filled by the renderer.
    index: ViewIndex,
    viewport_px: [u32; 4],
    /// The size of the scene's targets, and how much of them this frame uses.
    targets: (u32, u32),
    used: (u32, u32),
    /// The width of the view itself.
    view_width: u32,
    before_upscale: bool,
    /// How far the scene is moved within its pixels, in those.
    jitter: Vec2,
    /// The view as the passes of the scene have it: moved.
    jittered: bool,
    /// Not drawn: its cell table did not fit.
    pub(crate) dropped: bool,
    /// The feature that has it for itself, if it is a [capture](Self::is_capture).
    pub(crate) owner: Option<&'static str>,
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
            samples: 1,
            anti_aliasing: AntiAliasing::Off,
            resolution: RenderResolution::Native,
            layers: RenderLayers::ALL,
            overlay: false,
            place: None,
            auto_exposure: None,
            identity: None,
            index: ViewIndex(0),
            viewport_px: [0; 4],
            targets: (0, 0),
            used: (0, 0),
            view_width: 0,
            before_upscale: false,
            jitter: Vec2::ZERO,
            jittered: false,
            dropped: false,
            owner: None,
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

    /// The view with a size in pixels, for one that is not added to the frame but drawn by passes of its
    /// own ([`PrepareContext::write_view`](crate::PrepareContext::write_view)): a tile of a shadow map.
    /// One that is added gets the size of its target instead.
    #[must_use]
    pub const fn with_pixels(mut self, width: u32, height: u32) -> Self {
        self.viewport_px = [0, 0, width, height];
        self.targets = (width, height);
        self.used = (width, height);
        self
    }

    /// The pixels `[x, y, width, height]` that the view gets on a target of `size` pixels: what
    /// [`viewport_px`](Self::viewport_px) says once the view is added.
    ///
    /// ```
    /// # use pragma_renderer_core::{IdSpace, RenderTarget, ViewDesc};
    /// # use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat, Rect, Vec2};
    /// # let target = RenderTarget::Surface(IdSpace::new().reserve());
    /// let right = Rect::from_min_max(Vec2::new(0.5, 0.0), Vec2::ONE);
    /// let view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY);
    /// assert_eq!(view.with_viewport(right).pixels_on((1920, 1080)), [960, 0, 960, 1080]);
    /// ```
    #[must_use]
    pub fn pixels_on(&self, size: (u32, u32)) -> [u32; 4] {
        viewport_pixels(self.viewport, size)
    }

    /// The view with a linear exposure: the factor from scene luminance in nits to a display
    /// value (`1 / (1.2 · 2^EV100)` for an EV100, DECISIONS.md #22).
    #[must_use]
    pub const fn with_exposure(mut self, exposure: f32) -> Self {
        self.exposure = exposure;
        self
    }

    /// The view with an exposure that follows its light, if it is `Some` (DECISIONS.md #180): a feature that
    /// measures it writes [`ViewExposure`](crate::ViewExposure). The [exposure](Self::exposure) is then
    /// that at the [middle](AutoExposure::middle) of the range, times what the picture is to be brighter.
    #[must_use]
    pub const fn with_auto_exposure(mut self, auto: Option<AutoExposure>) -> Self {
        self.auto_exposure = auto;
        self
    }

    /// How the exposure follows the light.
    #[must_use]
    pub const fn auto_exposure(&self) -> Option<AutoExposure> {
        self.auto_exposure
    }

    /// The view of the same camera in every frame, for what remembers something from one frame to the next: a
    /// number that no other view of the frame has, and one that is another when the camera jumped, so that what
    /// was before does not count. Without it nothing is remembered.
    #[must_use]
    pub const fn with_identity(mut self, camera: u64, cuts: u32) -> Self {
        self.identity = Some((camera, cuts));
        self
    }

    /// The camera and its cuts, from [`with_identity`](Self::with_identity).
    #[must_use]
    pub const fn identity(&self) -> Option<(u64, u32)> {
        self.identity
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

    /// The view with `samples` for each pixel of its opaque scene (DECISIONS.md #130), as
    /// [`PrepareContext::anti_aliasing`](crate::PrepareContext::anti_aliasing) gives them. The renderer
    /// takes 1 for every other number.
    #[must_use]
    pub const fn with_samples(mut self, samples: u32) -> Self {
        self.samples = samples;
        self
    }

    /// The view with a way to smooth its edges, as
    /// [`PrepareContext::anti_aliasing`](crate::PrepareContext::anti_aliasing) gives it. For the modes with
    /// several samples [`with_samples`](Self::with_samples) says how many there are by now. A view without an
    /// [identity](Self::with_identity) cannot be smoothed over time and gets [`AntiAliasing::Fxaa`] instead.
    #[must_use]
    pub const fn with_anti_aliasing(mut self, mode: AntiAliasing) -> Self {
        self.anti_aliasing = mode;
        self
    }

    /// How its edges are smoothed.
    #[must_use]
    pub const fn anti_aliasing(&self) -> AntiAliasing {
        self.anti_aliasing
    }

    /// Whether the frames of the view are gathered into one picture.
    #[must_use]
    pub const fn is_temporal(&self) -> bool {
        matches!(self.anti_aliasing, AntiAliasing::Temporal)
    }

    /// How far the picture of the scene is moved within its pixels in this frame, in pixels of the scene to the
    /// right and down, less than half of one: zero but for [temporal](Self::is_temporal) views. In a
    /// [`BuildStage`](crate::BuildStage) `pragma.view` has it in all matrices, so a pass there needs not know
    /// of it. After the scene is upscaled nothing is moved any more, and object ids never are.
    #[must_use]
    pub const fn jitter(&self) -> Vec2 {
        self.jitter
    }

    /// The view with another resolution for its scene (DECISIONS.md #131). It stays native until
    /// [`PrepareContext::scaling_ready`](crate::PrepareContext::scaling_ready).
    #[must_use]
    pub const fn with_resolution(mut self, resolution: RenderResolution) -> Self {
        self.resolution = resolution;
        self
    }

    /// The view with the render layers that its camera sees, all of them by default: for features that
    /// draw into views that they did not add. The renderer itself does not look at them.
    #[must_use]
    pub const fn with_layers(mut self, layers: RenderLayers) -> Self {
        self.layers = layers;
        self
    }

    /// The view as an **overlay** (DECISIONS.md #149): it comes after all other views of its target,
    /// whatever their [order](Self::with_order), and lies over them. It has no scene: features draw into
    /// [`Output`](crate::Output) in [`build`](crate::RenderFeature::build), with a pass that sets the
    /// [viewport](Self::viewport_px) itself, and there is no output pass, so neither exposure nor tone
    /// curve. A [pick](crate::Renderer::pick) that finds nothing in it goes on to the views below.
    ///
    /// ```
    /// # use pragma_renderer_core::{IdSpace, RenderTarget, ViewDesc};
    /// # use pragma_renderer_core::pragma_math::{DVec3, Mat4, Quat};
    /// # let target = RenderTarget::Surface(IdSpace::new().reserve());
    /// # let view = ViewDesc::new(target, DVec3::ZERO, Quat::IDENTITY, Mat4::IDENTITY);
    /// assert!(view.with_overlay(true).is_overlay());
    /// ```
    #[must_use]
    pub const fn with_overlay(mut self, overlay: bool) -> Self {
        self.overlay = overlay;
        self
    }

    /// The render layers that the camera sees.
    #[must_use]
    pub const fn layers(&self) -> RenderLayers {
        self.layers
    }

    /// Whether the view is an [overlay](Self::with_overlay).
    #[must_use]
    pub const fn is_overlay(&self) -> bool {
        self.overlay
    }

    /// Whether the view is one that a feature draws for itself, on no target
    /// ([`PrepareContext::add_capture`](crate::PrepareContext::add_capture)).
    #[must_use]
    pub const fn is_capture(&self) -> bool {
        self.owner.is_some()
    }

    /// Where the view is among those of its target: the higher, the later it is drawn.
    pub(crate) const fn rank(&self) -> (bool, i32, ViewIndex) {
        (self.overlay, self.order, self.index)
    }

    /// Samples for each pixel in [`SceneColor`](crate::SceneColor), [`SceneDepth`](crate::SceneDepth) and
    /// [`SceneObjectIds`](crate::SceneObjectIds) while the opaque scene is drawn: the pipelines of a
    /// [multisampled](crate::RenderFeature::multisampled) feature need the same.
    #[must_use]
    pub const fn samples(&self) -> u32 {
        self.samples
    }

    /// The resolution that was asked for.
    #[must_use]
    pub const fn resolution(&self) -> RenderResolution {
        self.resolution
    }

    /// The pixels that the scene has in this frame, before they are brought to the view's size: the
    /// viewport of the passes of a [`BuildStage`](crate::BuildStage). The size of the view unless its
    /// [resolution](Self::with_resolution) is another one.
    #[must_use]
    pub const fn scene_size(&self) -> (u32, u32) {
        self.used
    }

    /// `View::sample_weight` of `pragma.view`.
    fn sample_weight(&self) -> f32 {
        if self.samples > 1 {
            self.exposure / self.pre_exposure()
        } else {
            0.0
        }
    }

    /// `color` as the clear color of [`SceneColor`](crate::SceneColor) in a stage of this view: itself, or
    /// with several [samples](Self::samples) what `sample_color` of `pragma.view` writes for it.
    #[must_use]
    pub fn sample_color(&self, color: LinearRgba) -> LinearRgba {
        let k = self.sample_weight();
        if k <= 0.0 {
            return color;
        }
        let [r, g, b, a] = color.to_array();
        let brightness = (r.max(0.0) * 0.25 + g.max(0.0) * 0.5 + b.max(0.0) * 0.25) * k;
        let weight = 1.0 / (1.0 + brightness);
        let a = a.clamp(0.0, 1.0);
        LinearRgba::new(r * weight, g * weight, b * weight, a * weight - (1.0 - a))
    }

    /// Whether the scene has another size than the view.
    pub(crate) fn scaled(&self) -> bool {
        self.used != (self.viewport_px[2], self.viewport_px[3])
    }

    /// The width of the scene over that of the view.
    fn scaled_from(&self) -> f32 {
        self.used.0 as f32 / self.view_width.max(1) as f32
    }

    /// Whether the scene uses only a part of its targets.
    pub(crate) fn partial(&self) -> bool {
        self.targets != self.used
    }

    /// The view as the passes before the upscale have it: its extent is that of the scene's targets.
    pub(crate) fn internal(&self) -> Self {
        let mut view = *self;
        if self.scaled() {
            view.viewport_px = [0, 0, self.targets.0, self.targets.1];
            view.before_upscale = true;
        }
        view.jittered = true;
        view
    }

    /// Whether the passes of the scene need a uniform of their own.
    pub(crate) fn apart(&self) -> bool {
        self.scaled() || self.jitter != Vec2::ZERO
    }

    /// The projection as the uniform has it.
    fn projected(&self) -> DMat4 {
        let projection = self.projection.as_dmat4();
        if !self.jittered || self.jitter == Vec2::ZERO {
            return projection;
        }
        let (w, h) = (f64::from(self.used.0.max(1)), f64::from(self.used.1.max(1)));
        let (x, y) = (f64::from(self.jitter.x), f64::from(self.jitter.y));
        // Down in the picture is up in clip space.
        DMat4::from_translation(DVec3::new(2.0 * x / w, -2.0 * y / h, 0.0)) * projection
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
        self.clip_from_relative().as_mat4()
    }

    /// [`view_projection`](Self::view_projection) as it was computed.
    #[must_use]
    pub fn clip_from_relative(&self) -> DMat4 {
        self.projection.as_dmat4() * DMat4::from_quat(self.rotation.as_dquat().conjugate())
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

    /// The viewport's size in pixels: the extent of the view's targets. In a
    /// [`BuildStage`](crate::BuildStage) that comes before the upscale this is the size of the scene's
    /// targets, which another [resolution](Self::with_resolution) makes smaller, and of which a frame may
    /// use a part: [`scene_size`](Self::scene_size).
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

    pub(crate) fn resolve(
        &mut self,
        index: ViewIndex,
        target_size: (u32, u32),
        scale: Option<f32>,
        frame: u64,
    ) {
        self.index = index;
        self.viewport_px = viewport_pixels(self.viewport, target_size);
        self.view_width = self.viewport_px[2];
        (self.targets, self.used) = self.resolution.sizes(self.extent(), scale);
        self.jitter = if self.is_temporal() {
            jitter(frame, self.viewport_px[2], self.used.0)
        } else {
            Vec2::ZERO
        };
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

/// Where the scene of a frame is sampled within its pixels: the points of Halton to the bases 2 and 3. There
/// are eight for a pixel of the view, so more of them for a scene with fewer pixels.
fn jitter(frame: u64, view: u32, scene: u32) -> Vec2 {
    let ratio = f64::from(view) / f64::from(scene.max(1));
    // From 8 to 128; `as` saturates.
    let count = ((8.0 * ratio * ratio).ceil() as u64).clamp(8, 128);
    let at = frame.checked_rem(count).unwrap_or(0).saturating_add(1) as u32;
    let halton = |base: u32| {
        let (mut left, mut part, mut sum) = (at, 1.0f64, 0.0f64);
        while left > 0 {
            part /= f64::from(base);
            sum += part * f64::from(left.checked_rem(base).unwrap_or(0));
            left = left.checked_div(base).unwrap_or(0);
        }
        (sum - 0.5) as f32
    };
    Vec2::new(halton(2), halton(3))
}

/// The size of the `pragma::view` uniform in bytes.
pub const VIEW_UNIFORM_SIZE: u64 = 4 * 64 + 16 + 16 + 16 + 16;

/// The bytes of a view's `pragma::view` uniform for this frame.
pub(crate) fn view_uniform(
    view: &ViewDesc,
    input: &crate::FrameInput,
    cell_table: u32,
) -> [u8; VIEW_UNIFORM_SIZE as usize] {
    let mut bytes = [0u8; VIEW_UNIFORM_SIZE as usize];
    let projection = view.projected();
    let view_proj = projection * DMat4::from_quat(view.rotation.as_dquat().conjugate());
    let inverse = view_proj.try_inverse();
    let inverse = inverse.map_or(Mat4::IDENTITY, DMat4::as_mat4);
    let mut cursor = crate::ByteWriter::new(&mut bytes);
    let (view_proj, projection) = (view_proj.as_mat4(), projection.as_mat4());
    for matrix in [view_proj, inverse, view.view_matrix(), projection] {
        cursor.mat4(matrix);
    }
    let [x, y, mut w, mut h] = view.viewport_px;
    let mut used = [1.0; 2];
    // Before the upscale: the part of the targets that this frame uses.
    if view.before_upscale {
        used = [
            view.used.0 as f32 / view.targets.0 as f32,
            view.used.1 as f32 / view.targets.1 as f32,
        ];
        (w, h) = view.used;
    }
    cursor.f32s(&[x as f32, y as f32, w as f32, h as f32]);
    let pre = view.pre_exposure();
    cursor.f32s(&[input.time() as f32, input.delta(), view.exposure / pre]);
    cursor.u32((input.frame() & 0xffff_ffff) as u32);
    cursor.u32(cell_table);
    cursor.f32s(&[pre, used[0], used[1], view.sample_weight()]);
    // What gathers more samples than it has pixels wants the texels of all of them.
    let bias = if view.jittered && view.is_temporal() && view.scaled_from() < 1.0 {
        pragma_math::scalar::log2(view.scaled_from())
    } else {
        0.0
    };
    cursor.f32s(&[bias]);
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
    (view.targets, view.used) = ((3, 4), (3, 4));
    view.exposure = 0.75;
    let input = crate::FrameInput::fixed(7, 0.25);
    let bytes = view_uniform(&view, &input, 48);
    let output = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::output").then_some(spirv))
        .unwrap();
    let layout = members(output, "View");
    // The last word, and two to the next multiple of 16.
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
    assert_eq!([value("used", 0), value("used", 1)], [1.0, 1.0]);
    assert_eq!(value("sample_weight", 0), 0.0);
    let several = view_uniform(&view.with_samples(4), &input, 48);
    assert_eq!(read(&several, &layout, "sample_weight", 0), 1.5);
    // A part of the targets.
    (view.targets, view.used) = ((8, 10), (4, 5));
    let bytes = view_uniform(&view.internal(), &input, 48);
    let value = |name, lane| read(&bytes, &layout, name, lane);
    assert_eq!(
        [0, 1, 2, 3].map(|i| value("viewport", i)),
        [0.0, 0.0, 4.0, 5.0]
    );
    assert_eq!([value("used", 0), value("used", 1)], [0.5, 0.5]);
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
