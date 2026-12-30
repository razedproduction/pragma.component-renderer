//! The 3D scene's objects and the commands that change them (DECISIONS.md #11, #29).

use std::sync::Arc;

use crate::atmosphere::Atmosphere;
use crate::groups::{GroupCommand, GroupInstance, InstanceGroup, InstanceGroupId, check_instances};
use crate::material_type::{MaterialProgram, MaterialShading, MaterialTypeId};
use crate::morphs::MorphCommand;
use crate::night::NightSky;
use crate::patterns::LightPattern;
use crate::probes::{ProbeId, ReflectionProbe};
use crate::quality::PbrTier;
use crate::stars::StarCatalogue;
use pragma_math::{Affine3, DAabb, DVec3, Mat4, Quat, Rect, Vec3, scalar};
use pragma_renderer_core::{
    AntiAliasing, AssetError, AutoExposure, GpuMesh, LargeTransform, LinearRgba, MaterialId,
    MeshData, MeshId, RenderLayers, RenderResolution, RenderTarget, SceneCommands, SpatialFrameId,
    TextureId, Tonemapping, define_id,
};

define_id!(
    /// A mesh instance spawned with [`Scene3dCommands::spawn_mesh`].
    MeshInstanceId,
    "mesh instance"
);
define_id!(
    /// A camera spawned with [`Scene3dCommands::spawn_camera`].
    CameraId,
    "camera"
);
define_id!(
    /// A light spawned with [`Scene3dCommands::spawn_light`].
    LightId,
    "light"
);

/// A mesh drawn with a material at a large-world transform.
///
/// ```
/// use pragma_renderer_3d::MeshInstance;
/// use pragma_renderer_core::{IdSpace, LargeTransform, MaterialId, MeshId};
/// use pragma_math::DVec3;
///
/// let ids = IdSpace::new();
/// let (mesh, material): (MeshId, MaterialId) = (ids.reserve(), ids.reserve());
/// let cube = MeshInstance::new(mesh, material, LargeTransform::from_translation(DVec3::new(0.0, 1.0, 0.0)));
/// assert!(cube.visible);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshInstance {
    /// The mesh; not drawn until it is ready.
    pub mesh: MeshId,
    /// The material; not drawn while it does not exist.
    pub material: MaterialId,
    /// Where in [`frame`](Self::frame): an `f64` translation, `f32` rotation and scale. The
    /// precision is the same however far it is from the origin.
    pub transform: LargeTransform,
    /// The spatial frame that it moves with; the world when `None`. Not drawn while the frame does
    /// not exist.
    pub frame: Option<SpatialFrameId>,
    /// Whether it is drawn.
    pub visible: bool,
    /// The stable id the scene gives this object (an editor's entity, DECISIONS.md #57): written
    /// into the object-id target of views that have one, answered by
    /// [`Renderer::pick`](pragma_renderer_core::Renderer::pick) and named by
    /// [`Outline`](crate::Outline)s. 0 (the default) draws "nothing": not pickable, never
    /// outlined.
    pub object: u64,
    /// The render layers it is in; only cameras that see one of them draw it. All by default.
    pub layers: RenderLayers,
    /// Not drawn farther away than this, in metres from the camera to the nearest point of its
    /// bounding sphere (DECISIONS.md #80). `None` has no limit.
    pub draw_distance: Option<f32>,
    /// Drawn however small it is on the screen: a light in the distance, a marker. See
    /// [`CullSettings::min_screen_size`](crate::CullSettings::min_screen_size).
    pub always_draw: bool,
    /// Whether it casts shadows, where a light has some. Transparent materials do
    /// with [`MaterialDesc::pattern_shadow`](pragma_renderer_core::MaterialDesc::pattern_shadow).
    pub cast_shadows: bool,
    /// Whether shadows fall on it.
    pub receive_shadows: bool,
    /// A promise that it hardly ever changes, neither its place nor its mesh or material: shadow maps then
    /// keep what it casts while other things move, from the first frame on and with memory of its own
    /// (DECISIONS.md #171, #223). When it does change it is still right, but costs more.
    pub is_static: bool,
}

impl MeshInstance {
    /// A visible instance.
    #[must_use]
    pub const fn new(mesh: MeshId, material: MaterialId, transform: LargeTransform) -> Self {
        Self {
            mesh,
            material,
            transform,
            frame: None,
            visible: true,
            object: 0,
            layers: RenderLayers::ALL,
            draw_distance: None,
            always_draw: false,
            cast_shadows: true,
            receive_shadows: true,
            is_static: false,
        }
    }

    /// The instance placed in the spatial frame `frame`: a part of a ship, a tree on a planet.
    #[must_use]
    pub const fn in_frame(mut self, frame: SpatialFrameId) -> Self {
        self.frame = Some(frame);
        self
    }

    /// The box around the instance in the axes of its [`frame`](Self::frame), or the world's, when it
    /// is drawn with `mesh`: what a feature tests with
    /// [`PrepareContext::sees`](pragma_renderer_core::PrepareContext::sees) for objects of its own.
    /// For a skinned mesh it is the box in the pose of its data.
    #[must_use]
    pub fn bounds(&self, mesh: &GpuMesh) -> DAabb {
        let origin = self.transform.translation;
        let (centre, half, _) = crate::object::frame_box(&self.transform, origin, mesh.bounds);
        let (centre, half) = (centre.as_dvec3() + origin, half.as_dvec3());
        DAabb::from_min_max(centre - half, centre + half)
    }

    /// The instance with the stable object id `object` (see [`object`](Self::object)).
    #[must_use]
    pub const fn with_object(mut self, object: u64) -> Self {
        self.object = object;
        self
    }
}

/// A camera's projection. All are reversed-Z (depth 1 at the near plane, DECISIONS.md #29).
///
/// ```
/// use pragma_math::{Mat4, Vec4};
/// use pragma_renderer_3d::Projection;
///
/// // The left one of two screens that show one picture together, each as wide as it is high.
/// let both = Projection::default().matrix(2.0);
/// let left = Mat4::from_cols(Vec4::X * 2.0, Vec4::Y, Vec4::Z, Vec4::new(1.0, 0.0, 0.0, 1.0));
/// let projection = Projection::Matrix(left * both);
/// assert!(projection.validate().is_ok());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Projection {
    /// Perspective with an infinite far plane.
    Perspective {
        /// Vertical field of view in radians.
        fov_y: f32,
        /// Distance of the near plane in metres.
        near: f32,
    },
    /// Orthographic.
    Orthographic {
        /// The visible height in metres (the width follows the aspect).
        height: f32,
        /// Near plane distance.
        near: f32,
        /// Far plane distance.
        far: f32,
    },
    /// Any other one, from the space of the camera (x to the right, y up, looking along -z) to clip space: off centre
    /// for one screen of a wall or an eye of a headset, or with a far plane (DECISIONS.md #258). It is used as it is, so
    /// it is made for the shape of the view. [`validate`](Self::validate) says what it must be like; a camera with
    /// another one is left out with a warning.
    Matrix(Mat4),
}

impl Default for Projection {
    fn default() -> Self {
        Self::Perspective {
            fov_y: 1.0,
            near: 0.1,
        }
    }
}

/// How far ahead the near plane of a projection is, where depth is 1.
pub(crate) fn near_of(projection: &Mat4) -> f32 {
    let (scale, shift) = (projection.z_axis.z, projection.w_axis.z);
    if projection.z_axis.w != 0.0 {
        // Without a far plane the scale is 0.
        shift / (1.0 + scale)
    } else {
        (shift - 1.0) / scale
    }
}

impl Projection {
    /// The matrix for a viewport of `aspect` (width / height).
    #[must_use]
    pub fn matrix(self, aspect: f32) -> Mat4 {
        match self {
            Self::Perspective { fov_y, near } => {
                Mat4::perspective_infinite_reverse_rh(fov_y, aspect, near)
            }
            Self::Orthographic { height, near, far } => {
                let (h, w) = (height * 0.5, height * 0.5 * aspect);
                // Swapped near and far: depth 1 at the near plane, 0 at the far one.
                Mat4::orthographic_rh(-w, w, -h, h, far, near)
            }
            Self::Matrix(matrix) => matrix,
        }
    }

    /// Checks a [`Matrix`](Self::Matrix): x and y are scaled by more than 0 and moved, each by itself; w is `-z` with a
    /// perspective and 1 without; and depth, which depends on z alone, is 1 at a near plane and becomes less behind it.
    /// So a mirrored picture and a slanted near plane are not possible. The others always fit.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`](pragma_renderer_core::RenderError::Invalid) with what is wrong.
    pub fn validate(&self) -> Result<(), pragma_renderer_core::RenderError> {
        let Self::Matrix(matrix) = self else {
            return Ok(());
        };
        let rows = matrix.transpose();
        let rows = [rows.x_axis, rows.y_axis, rows.z_axis, rows.w_axis];
        let [x, y, z, w] = rows.map(|row| row.to_array());
        let near = near_of(matrix);
        let perspective = w == [0.0, 0.0, -1.0, 0.0];
        let reason = if !matrix.is_finite() {
            "not finite"
        } else if !perspective && w != [0.0, 0.0, 0.0, 1.0] {
            "w is neither -z nor 1"
        } else if !(x[0] > 0.0 && x[1] == 0.0 && y[1] > 0.0 && y[0] == 0.0) {
            "x or y is mirrored, turned or slanted"
        } else if z[0] != 0.0 || z[1] != 0.0 {
            "the near plane is slanted"
        } else if !(near.is_finite()
            && if perspective {
                near > 0.0 && z[3] > 0.0
            } else {
                z[2] > 0.0
            })
        {
            "depth is not 1 at a near plane, and less behind it"
        } else {
            return Ok(());
        };
        Err(pragma_renderer_core::RenderError::invalid(
            "projection",
            reason,
        ))
    }
}

/// The settings of a real camera, as far as they matter for the brightness: nothing gets out of focus
/// or blurred by them.
///
/// ```
/// use pragma_renderer_3d::{Exposure, PhysicalCamera};
///
/// // The rule of photographers for a sunny day: f/16 and one over the ISO number.
/// let sunny = PhysicalCamera { aperture: 16.0, shutter: 1.0 / 100.0, iso: 100.0 };
/// assert!((sunny.ev100() - 14.64).abs() < 0.01);
/// assert_eq!(Exposure::Physical(sunny).ev100(), sunny.ev100());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalCamera {
    /// The f-number: 1.4 is wide open, 16 nearly closed.
    pub aperture: f32,
    /// How long the shutter is open, in seconds.
    pub shutter: f32,
    /// The sensitivity.
    pub iso: f32,
}

impl Default for PhysicalCamera {
    /// A sunny day: f/16, 1/125 s, ISO 100. EV100 14.97.
    fn default() -> Self {
        Self {
            aperture: 16.0,
            shutter: 1.0 / 125.0,
            iso: 100.0,
        }
    }
}

impl PhysicalCamera {
    /// The exposure value at ISO 100: log2(N² / t · 100 / ISO).
    #[must_use]
    pub fn ev100(self) -> f32 {
        scalar::log2(self.aperture * self.aperture / self.shutter * 100.0 / self.iso)
    }
}

/// How bright the scene appears (DECISIONS.md #22, #112, #180).
/// [`Camera::exposure_compensation`] comes on top.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Exposure {
    /// An exposure value at ISO 100: about 15 for daylight, 7 indoors, 0 at night.
    Ev100(f32),
    /// The factor from nits to display values directly.
    Linear(f32),
    /// By aperture, shutter time and sensitivity.
    Physical(PhysicalCamera),
    /// It follows the light of the picture. The renderer needs the feature `Develop` of `pragma_renderer_post`:
    /// without it the middle of the range is shown.
    Auto(AutoExposure),
}

impl Default for Exposure {
    fn default() -> Self {
        Self::Ev100(15.0)
    }
}

impl Exposure {
    /// The linear factor: `1 / (1.2 · 2^EV100)` (the saturation-based standard). For [`Auto`](Self::Auto) that at
    /// the middle of its range.
    ///
    /// ```
    /// use pragma_renderer_3d::Exposure;
    /// assert_eq!(Exposure::Ev100(0.0).factor(), 1.0 / 1.2);
    /// ```
    #[must_use]
    pub fn factor(self) -> f32 {
        match self {
            Self::Ev100(ev) => 1.0 / (1.2 * scalar::exp2(ev)),
            Self::Linear(factor) => factor,
            Self::Physical(camera) => Self::Ev100(camera.ev100()).factor(),
            Self::Auto(auto) => Self::Ev100(auto.middle()).factor(),
        }
    }

    /// The exposure value at ISO 100 with the same [factor](Self::factor).
    #[must_use]
    pub fn ev100(self) -> f32 {
        match self {
            Self::Ev100(ev) => ev,
            Self::Linear(factor) => -scalar::log2(1.2 * factor),
            Self::Physical(camera) => camera.ev100(),
            Self::Auto(auto) => auto.middle(),
        }
    }
}

/// What a camera's view shows instead of the lit scene (DECISIONS.md #36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DebugView {
    /// The lit scene.
    #[default]
    None,
    /// The object-id target in false colors: every object id in its own color (a hash of the
    /// id), black where no pickable object was drawn. Gives the view an object-id target.
    ObjectIds,
    /// World-space normals mapped from signed components to RGB.
    Normals,
    /// Add one eighth of white per front-facing fragment, ignoring depth.
    Overdraw,
    /// Visible triangle edges from screen-space barycentrics.
    Wireframe,
    /// How many point and spot lights the cluster of a pixel has: black for none, then from blue
    /// over green to red at 32, and white where the cluster is full
    /// ([`LightSettings::max_lights_per_cluster`](crate::LightSettings::max_lights_per_cluster)).
    LightsPerCluster,
    /// The level of detail of each object in its color: green for the finest, then yellow, orange,
    /// red, magenta, violet, blue and cyan; gray for a mesh without levels.
    LodLevels,
    /// The shadows (DECISIONS.md #170): each cascade of the sun in its color, red, green, blue and
    /// yellow from near to far, dark where the sun does not reach; and in a warm tone the light that arrives
    /// from point and spot lights. As usual in a view without shadows.
    Shadows,
    /// The scene, and in the lower left corner the whole atlas of shadow maps: brighter is nearer to the
    /// light, blue is empty.
    ShadowAtlas,
    /// The color of the material, with its texture and without any light. This and the next three show
    /// material types with the values of their material, as the built-in one has them.
    Albedo,
    /// The roughness, from black for a mirror to white.
    Roughness,
    /// Black for what is no metal, white for metal.
    Metallic,
    /// The mip level of the color texture that fits each pixel, in the colors of
    /// [`LodLevels`](Self::LodLevels), green for the finest: gray without mips. Red and beyond is a texture
    /// that is much too large for its place.
    MipLevel,
}

/// What a camera shows where nothing was drawn.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum Background {
    /// The scene's sky ([`Environment::sky`]).
    #[default]
    Sky,
    /// A display-referred color, shown as given whatever the exposure.
    Color(LinearRgba),
}

/// A camera: a view of the scene on a target.
///
/// ```
/// use pragma_renderer_3d::{Camera, Projection};
/// use pragma_renderer_core::{IdSpace, RenderTarget, SurfaceId};
/// use pragma_math::{DVec3, Quat};
///
/// let window: SurfaceId = IdSpace::new().reserve();
/// let camera = Camera {
///     position: DVec3::new(0.0, 2.0, 8.0),
///     rotation: Quat::from_rotation_x(-0.2),
///     ..Camera::new(RenderTarget::Surface(window))
/// };
/// assert_eq!(camera.projection, Projection::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    /// Where it renders.
    pub target: RenderTarget,
    /// The camera's position in [`frame`](Self::frame): the origin of camera-relative rendering
    /// (DECISIONS.md #29).
    pub position: DVec3,
    /// The spatial frame that position and rotation are in; the world when `None`. The camera
    /// moves with it, and what is in the same frame is seen without the frame's own distance in
    /// the arithmetic. Nothing is rendered while the frame does not exist.
    pub frame: Option<SpatialFrameId>,
    /// The orientation; the camera looks along `rotation * -Z` with `rotation * +Y` up.
    pub rotation: Quat,
    /// The projection.
    pub projection: Projection,
    /// The part of the target, as fractions (0..1, origin top-left); the whole when `None`.
    pub viewport: Option<Rect>,
    /// The exposure.
    pub exposure: Exposure,
    /// Stops on top of [`exposure`](Self::exposure), whichever kind it is: 1 is twice as bright, -1
    /// half as bright. 0 by default.
    pub exposure_compensation: f32,
    /// Goes up when the camera jumped to another place or another scene, so that what the renderer remembers of
    /// the pictures before is forgotten: an [automatic exposure](Exposure::Auto) starts anew. Any other number
    /// than in the last frame does it.
    pub cuts: u32,
    /// The tone curve (DECISIONS.md #113). [`Tonemapping::AgX`] by default.
    pub tonemapping: Tonemapping,
    /// Whether it sees the scene's [fog](Environment::fog). It does by default.
    pub fog: bool,
    /// The background.
    pub background: Background,
    /// Draw order among the cameras of one target, lower first.
    pub order: i32,
    /// Whether it renders.
    pub active: bool,
    /// Whether its view has an object-id target every frame (DECISIONS.md #57): what selection
    /// [`Outline`](crate::Outline)s need. Picking works without it (a pick gives the view an
    /// object-id target for its frame).
    pub object_ids: bool,
    /// A debug view mode instead of the lit scene.
    pub debug_view: DebugView,
    /// The render layers it sees. All by default.
    pub layers: RenderLayers,
    /// Draws nothing farther away than this, as [`MeshInstance::draw_distance`]; the shorter one
    /// of the two counts.
    pub draw_distance: Option<f32>,
    /// The quality tier of its shading; that of [`PbrSettings`](crate::PbrSettings) when `None`.
    pub tier: Option<PbrTier>,
    /// The multisampling of its opaque scene (DECISIONS.md #130); the setting, which is
    /// [`AntiAliasing::Off`] by default, when `None`. A view with a [`debug_view`](Self::debug_view) has
    /// none.
    pub anti_aliasing: Option<AntiAliasing>,
    /// The resolution of its opaque scene, from which it is brought to the size of the view
    /// (DECISIONS.md #131); the setting, which is [`RenderResolution::Native`] by default, when `None`.
    /// Lines, outlines, picks and everything 2D have the full size.
    pub resolution: Option<RenderResolution>,
}

impl Camera {
    /// The factor from nits to display values, with the compensation.
    #[must_use]
    pub fn exposure_factor(&self) -> f32 {
        self.exposure.factor() * scalar::exp2(self.exposure_compensation)
    }

    /// An active camera at the origin looking down −Z, on `target`.
    #[must_use]
    pub fn new(target: RenderTarget) -> Self {
        Self {
            target,
            position: DVec3::ZERO,
            frame: None,
            rotation: Quat::IDENTITY,
            projection: Projection::default(),
            viewport: None,
            exposure: Exposure::default(),
            exposure_compensation: 0.0,
            cuts: 0,
            tonemapping: Tonemapping::AgX,
            fog: true,
            background: Background::default(),
            order: 0,
            active: true,
            object_ids: false,
            debug_view: DebugView::None,
            layers: RenderLayers::ALL,
            draw_distance: None,
            tier: None,
            anti_aliasing: None,
            resolution: None,
        }
    }
}

/// A light infinitely far away: the sun or the moon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLight {
    /// The direction the light travels (from the light towards the scene); normalized when
    /// used.
    pub direction: Vec3,
    /// The light's color (linear, white is 1).
    pub color: LinearRgba,
    /// Illuminance in lux (DECISIONS.md #22): about 100 000 for the sun at noon.
    pub illuminance: f32,
    /// Whether things cast shadows in it, in cascades around each camera:
    /// [`ShadowSettings`](crate::ShadowSettings). Off by default.
    pub shadows: bool,
}

impl DirectionalLight {
    pub(crate) fn is_finite(&self) -> bool {
        self.direction.is_finite()
            && self.illuminance.is_finite()
            && self.color.scaled(self.illuminance).is_finite()
    }
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self {
            direction: Vec3::new(-0.4, -1.0, -0.3),
            color: LinearRgba::WHITE,
            illuminance: 100_000.0,
            shadows: false,
        }
    }
}

/// A light that shines in all directions from a point: a bulb, a flame.
///
/// The illuminance falls with the square of the distance, and fades to nothing at the smaller one of
/// [`range`](Self::range) and the distance where it is down to
/// [`LightSettings::light_cutoff`](crate::LightSettings::light_cutoff) (DECISIONS.md #46).
///
/// ```
/// use pragma_renderer_3d::{Light, PointLight};
/// use pragma_renderer_core::LinearRgba;
/// use pragma_math::DVec3;
///
/// // A 60 W bulb.
/// let lamp = Light::Point(PointLight {
///     position: DVec3::new(0.0, 2.5, 0.0),
///     color: LinearRgba::rgb(1.0, 0.8, 0.5),
///     lumens: 800.0,
///     ..PointLight::default()
/// });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLight {
    /// Where it is, in [`frame`](Self::frame).
    pub position: DVec3,
    /// The spatial frame that it moves with, at no cost for the light: a lamp on a ship. The world
    /// when `None`. It does not shine while the frame does not exist.
    pub frame: Option<SpatialFrameId>,
    /// The light's color (linear, white is 1).
    pub color: LinearRgba,
    /// The luminous flux (DECISIONS.md #22): about 800 for a 60 W bulb.
    pub lumens: f32,
    /// It lights nothing farther away than this, in metres. Infinite by default.
    pub range: f32,
    /// The render layers it is in: a camera that sees none of them is not lit by it. It does not
    /// matter in which layers the lit objects are. All by default.
    pub layers: RenderLayers,
    /// Whether things cast shadows in its light, and how much it matters: `None`, the default, has none.
    /// Where not all lights can have shadows, those with the most light at the camera get them, times this
    /// number: 1 for most lights, more for one that must have it. See
    /// [`ShadowSettings`](crate::ShadowSettings).
    pub shadows: Option<f32>,
}

impl Default for PointLight {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            frame: None,
            color: LinearRgba::WHITE,
            lumens: 800.0,
            range: f32::INFINITY,
            layers: RenderLayers::ALL,
            shadows: None,
        }
    }
}

/// A light that shines in a cone from a point: a headlight, a torch. Otherwise as a
/// [`PointLight`]: the cone cuts from its light and does not make the rest brighter.
///
/// ```
/// use pragma_renderer_3d::{Light, SpotLight};
/// use pragma_renderer_core::SpatialFrameId;
/// use pragma_math::{DVec3, Vec3};
///
/// /// It moves with the car.
/// fn headlight(car: SpatialFrameId) -> Light {
///     Light::Spot(SpotLight {
///         position: DVec3::new(0.7, 0.6, 2.0),
///         direction: Vec3::Z,
///         frame: Some(car),
///         lumens: 12_000.0,
///         outer_angle: 0.4,
///         ..SpotLight::default()
///     })
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotLight {
    /// Where it is, in [`frame`](Self::frame).
    pub position: DVec3,
    /// Where it shines, in the axes of [`frame`](Self::frame); normalized when used.
    pub direction: Vec3,
    /// As [`PointLight::frame`].
    pub frame: Option<SpatialFrameId>,
    /// The light's color (linear, white is 1).
    pub color: LinearRgba,
    /// The luminous flux of a point light that is as bright in the middle of the cone
    /// (DECISIONS.md #22).
    pub lumens: f32,
    /// As [`PointLight::range`].
    pub range: f32,
    /// The angle in radians from the axis up to which it has its full brightness, at most
    /// [`outer_angle`](Self::outer_angle).
    pub inner_angle: f32,
    /// The angle in radians from the axis at which it ends, at most a quarter turn.
    pub outer_angle: f32,
    /// As [`PointLight::layers`].
    pub layers: RenderLayers,
    /// As [`PointLight::shadows`]. A narrow cone costs a sixth of a point light; one that is wider than
    /// about 115 degrees across costs the same.
    pub shadows: Option<f32>,
    /// A picture in front of it.
    pub pattern: Option<LightPattern>,
}

impl Default for SpotLight {
    fn default() -> Self {
        Self {
            position: DVec3::ZERO,
            direction: Vec3::NEG_Y,
            frame: None,
            color: LinearRgba::WHITE,
            lumens: 800.0,
            range: f32::INFINITY,
            inner_angle: 0.0,
            outer_angle: std::f32::consts::FRAC_PI_4,
            layers: RenderLayers::ALL,
            shadows: None,
            pattern: None,
        }
    }
}

/// A light. All lights are dynamic: spawned, changed and removed at any frame (architecture
/// §6.1). Of several directional lights the first one shines.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Light {
    /// A directional light.
    Directional(DirectionalLight),
    /// A light in all directions from a point.
    Point(PointLight),
    /// A light in a cone from a point.
    Spot(SpotLight),
}

/// A simple gradient sky, in nits; also the ambient light of the scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sky {
    /// Straight up.
    pub zenith: LinearRgba,
    /// At the horizon.
    pub horizon: LinearRgba,
    /// Below the horizon.
    pub ground: LinearRgba,
}

impl Default for Sky {
    fn default() -> Self {
        Self {
            zenith: LinearRgba::rgb(3_000.0, 6_000.0, 12_000.0),
            horizon: LinearRgba::rgb(11_000.0, 12_500.0, 14_000.0),
            ground: LinearRgba::rgb(2_500.0, 2_300.0, 2_100.0),
        }
    }
}

/// The light of dense fog.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum FogColor {
    /// The [horizon](Sky::horizon) of the sky, so that what is far away goes over into it.
    #[default]
    Horizon,
    /// In nits.
    Nits(LinearRgba),
}

/// Fog that is densest near the ground and thins out exponentially above it (DECISIONS.md #38, #114).
/// Surfaces, material types, scene geometry that asks for it, the sky and a clear color are seen through
/// it; lines, outlines, the grid and debug views are not.
///
/// ```
/// use pragma_renderer_3d::{Environment, Fog};
///
/// // Things fade away over 400 metres; 20 metres up the fog is a third as dense.
/// let fog = Fog { falloff: 0.055, ..Fog::from_visibility(400.0) };
/// let environment = Environment { fog: Some(fog), ..Environment::default() };
/// assert!((fog.density - 0.00978).abs() < 1.0e-5);
/// # let _ = environment;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fog {
    /// How much light is lost for each metre at [`height`](Self::height): after 1 / `density` metres a
    /// third is left.
    pub density: f32,
    /// How fast it thins out: after 1 / `falloff` metres up, a third of the density is left. With 0 it is
    /// the same everywhere, and the sky is not to be seen.
    pub falloff: f32,
    /// Where it has its [`density`](Self::density): the y coordinate in [`frame`](Self::frame).
    pub height: f64,
    /// The spatial frame whose y axis is up, for fog on a planet or in a ship; the world when `None`.
    /// There is no fog while the frame does not exist.
    pub frame: Option<SpatialFrameId>,
    /// Nothing nearer than this is in the fog, in metres from the camera.
    pub start: f32,
    /// The light that comes from the fog.
    pub color: FogColor,
}

impl Default for Fog {
    /// Light fog on the ground: a visibility of 400 metres, half as dense 14 metres up.
    fn default() -> Self {
        Self::from_visibility(400.0)
    }
}

impl Fog {
    /// Fog in which contrast is down to a fiftieth after so many metres on the ground.
    #[must_use]
    pub const fn from_visibility(metres: f32) -> Self {
        Self {
            // ln(50), the law of Koschmieder.
            density: 3.912 / metres,
            falloff: 0.05,
            height: 0.0,
            frame: None,
            start: 0.0,
            color: FogColor::Horizon,
        }
    }

    /// Whether all of it can be drawn.
    pub(crate) fn is_valid(&self) -> bool {
        let color = match self.color {
            FogColor::Horizon => true,
            FogColor::Nits(color) => color.to_array().iter().all(|c| c.is_finite()),
        };
        let numbers = [self.density, self.falloff, self.start];
        color && self.height.is_finite() && numbers.iter().all(|n| (0.0..f32::INFINITY).contains(n))
    }
}

/// The scene's environment.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Environment {
    /// The sky: the background of cameras that show it, and the ambient light.
    pub sky: Sky,
    /// The fog. None by default, and it costs nothing then.
    pub fog: Option<Fog>,
    /// The color of the ground, for the light that it sends back (DECISIONS.md #173): what is below the
    /// horizon is then as bright as the sun and the sky make it, in place of [`Sky::ground`], and follows
    /// them. Linear, 0 to 1: a meadow has about `(0.1, 0.12, 0.05)`, dry sand `(0.45, 0.4, 0.3)`. None by
    /// default.
    pub ground: Option<LinearRgba>,
    /// What surfaces mirror, and where the ambient light comes from. None by default.
    pub surroundings: Surroundings,
    /// The air of a planet (DECISIONS.md #177). It gives the sky its colors in place of [`sky`](Self::sky), the
    /// directional light its own, which then is that of the sun above the air, and what is far away its haze.
    /// None by default.
    pub atmosphere: Option<Atmosphere>,
    /// Stars, a Milky Way and a moon (DECISIONS.md #194), for cameras that show the sky and not an image. None by
    /// default, and it costs nothing then.
    pub night: Option<NightSky>,
}

/// What is around the scene, as light (DECISIONS.md #172): surfaces mirror it, by their roughness, and get
/// their ambient light from it. Without it metal is dark.
///
/// It is made on the device when it changes: at once, or over some frames if it changes slowly
/// ([`SurroundingsSettings`]). All cameras share it. In views with [`PbrTier::Low`](crate::PbrTier::Low) only its colors from above and below count.
///
/// [`SurroundingsSettings`]: crate::SurroundingsSettings
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub enum Surroundings {
    /// The colors of [`Environment::sky`] straight up and down are the ambient light, and nothing is
    /// mirrored.
    #[default]
    None,
    /// The sky and the ground of the environment, with their gradient.
    Sky,
    /// An image of everything around. Cameras with [`Background::Sky`] show it in place of the sky. While it
    /// loads, and if it failed, it is as with [`None`](Self::None).
    Image(SurroundingsImage),
}

/// An image of everything around, as [`Surroundings::Image`].
///
/// ```
/// use pragma_renderer_3d::{Environment, Scene3dCommands, Surroundings, SurroundingsImage};
/// use pragma_renderer_core::{IdSpace, ImageData, ImageFormat, SceneCommands};
///
/// // Four by two texels, all white: use a real one.
/// let one = 0x3c00u16.to_le_bytes();
/// let image = ImageData::new(ImageFormat::Rgba16Float, 4, 2, one.repeat(32))?;
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// let texture = commands.add_texture(image);
/// commands.set_environment(Environment {
///     surroundings: Surroundings::Image(SurroundingsImage {
///         intensity: 4000.0,
///         ..SurroundingsImage::new(texture)
///     }),
///     ..Environment::default()
/// });
/// # Ok::<(), pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurroundingsImage {
    /// The image, twice as wide as high: from left to right once around, from top to bottom from straight up
    /// to straight down (equirectangular). Its middle is at -z, where a camera looks that is not turned.
    /// Its values are linear light, [`ImageFormat::Rgba16Float`](pragma_renderer_core::ImageFormat::Rgba16Float)
    /// for a wide range. Take the sun out of it, and add a
    /// [`DirectionalLight`]: more than 65504 nits is cut off.
    pub texture: TextureId,
    /// How far it is turned around the y axis, in radians, counterclockwise from above.
    pub rotation: f32,
    /// What 1 in the image is in nits.
    pub intensity: f32,
}

impl SurroundingsImage {
    /// An image that is not turned and has nits in it.
    #[must_use]
    pub const fn new(texture: TextureId) -> Self {
        Self {
            texture,
            rotation: 0.0,
            intensity: 1.0,
        }
    }
}

/// A command of the 3D scene, recorded by [`Scene3dCommands`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Command3d {
    /// Creates or replaces a mesh instance.
    Mesh(MeshInstanceId, MeshInstance),
    /// Moves a mesh instance.
    MeshTransform(MeshInstanceId, LargeTransform),
    /// Removes a mesh instance.
    DespawnMesh(MeshInstanceId),
    /// Creates or replaces a camera.
    Camera(CameraId, Camera),
    /// Removes a camera.
    DespawnCamera(CameraId),
    /// Creates or replaces a light.
    Light(LightId, Light),
    /// Removes a light.
    DespawnLight(LightId),
    /// Creates or replaces a reflection probe.
    Probe(ProbeId, ReflectionProbe),
    /// Lets a reflection probe look around itself again.
    CaptureProbe(ProbeId),
    /// Removes a reflection probe.
    DespawnProbe(ProbeId),
    /// Sets the environment.
    Environment(Environment),
    /// Gives a material a type of its own, or the built-in one again.
    MaterialShading(MaterialId, Option<MaterialShading>),
}

/// A change of the material types while the program runs (DECISIONS.md #122), before all of
/// [`Command3d`] of the frame.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MaterialTypeCommand {
    /// Adds a type.
    Add(MaterialTypeId, MaterialProgram),
    /// Gives a type a new program.
    Replace(MaterialTypeId, MaterialProgram),
    /// Removes a type.
    Remove(MaterialTypeId),
}

/// Other stars for the [`NightSky`](crate::NightSky), or with `None` the generated ones again. Of several in a frame the
/// last one counts.
#[derive(Debug, Clone)]
pub struct StarsCommand(pub Option<Arc<StarCatalogue>>);

// Keep matrix data in a contiguous queue. Ordinary scene commands stay small.
pub(crate) enum PaletteCommand {
    Begin(MeshInstanceId, usize),
    Joint(Affine3),
}

/// The 3D scene's commands on [`SceneCommands`]: ids are reserved at once, the changes apply at
/// the next frame's extract stage.
///
/// ```
/// use pragma_renderer_3d::{Camera, DirectionalLight, Light, MeshInstance, Scene3dCommands};
/// use pragma_renderer_core::{IdSpace, LargeTransform, MaterialDesc, MeshData, RenderTarget, SceneCommands};
/// use pragma_math::{DVec3, Vec3};
///
/// let ids = IdSpace::new();
/// let mut commands = SceneCommands::new(&ids);
/// let mesh = commands.add_mesh(MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])?);
/// let material = commands.add_material(MaterialDesc::default());
/// let tri = commands.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
/// commands.set_mesh_transform(tri, LargeTransform::from_translation(DVec3::new(1.0e6, 0.0, 0.0)));
/// let sun = commands.spawn_light(Light::Directional(DirectionalLight::default()));
/// commands.despawn_light(sun);
/// assert_eq!(commands.len(), 6);
/// # let _ = Camera::new(RenderTarget::Surface(ids.reserve()));
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
pub trait Scene3dCommands {
    /// Spawns a mesh instance.
    #[must_use = "the id is the only way to change or remove the instance"]
    fn spawn_mesh(&mut self, instance: MeshInstance) -> MeshInstanceId;
    /// Replaces a mesh instance's every property.
    fn update_mesh(&mut self, id: MeshInstanceId, instance: MeshInstance);
    /// Replace the instance's retained palette after mesh commands for this frame.
    /// Each matrix maps bind vertices into model space (joint model × inverse bind).
    /// The instance transform places that model in the world. Static meshes ignore it.
    /// A missing or short palette skips the draw with a warning. Despawn releases it.
    ///
    /// ```
    /// use pragma_math::Affine3;
    /// use pragma_renderer_core::{IdSpace, SceneCommands};
    /// use pragma_renderer_3d::Scene3dCommands;
    /// let ids = IdSpace::new();
    /// let mut commands = SceneCommands::new(&ids);
    /// commands.set_joint_palette(ids.reserve(), &[Affine3::IDENTITY])?;
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Empty, oversized or non-finite palettes leave the previous command intact.
    fn set_joint_palette(
        &mut self,
        id: MeshInstanceId,
        matrices: &[Affine3],
    ) -> Result<(), AssetError>;
    /// Gives a mesh instance its shape: how much of each [morph target](pragma_renderer_core::MeshData::with_morphs) of
    /// its mesh it has, in their order. 0 is nothing of it and 1 all, and a weight can be less or more than those.
    /// Targets without a weight have 0; weights without a target count for nothing. An animation sends the weights
    /// of each frame, whatever drives them; the same ones as before cost nothing.
    ///
    /// The instance then has its own vertices on the device, 28 bytes each or 40 with a skin, as long as something
    /// draws it. An empty list gives them back, and the instance is drawn as the mesh is.
    ///
    /// ```
    /// use pragma_renderer_3d::{MeshInstance, Scene3dCommands};
    /// use pragma_renderer_core::{IdSpace, LargeTransform, MaterialDesc, MeshData, MorphTarget, SceneCommands};
    ///
    /// let ids = IdSpace::new();
    /// let mut commands = SceneCommands::new(&ids);
    /// let ball = MeshData::sphere(1.0, 16, 8)?;
    /// let grown = MorphTarget::between(&ball, &MeshData::sphere(2.0, 16, 8)?)?;
    /// let mesh = commands.add_mesh(ball.with_morphs(vec![grown])?);
    /// let material = commands.add_material(MaterialDesc::default());
    /// let ball = commands.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
    /// commands.set_morph_weights(ball, &[0.5])?;
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Weights that are not finite, and more than [`MeshData::MAX_MORPHS`](pragma_renderer_core::MeshData::MAX_MORPHS):
    /// nothing is recorded then.
    fn set_morph_weights(&mut self, id: MeshInstanceId, weights: &[f32]) -> Result<(), AssetError>;
    /// Moves a mesh instance within its [`frame`](MeshInstance::frame).
    fn set_mesh_transform(&mut self, id: MeshInstanceId, transform: LargeTransform);
    /// Removes a mesh instance.
    fn despawn_mesh(&mut self, id: MeshInstanceId);
    /// Spawns a group of instances of one mesh, without any: they come with
    /// [`set_group_instances`](Self::set_group_instances).
    #[must_use = "the id is the only way to fill, change or remove the group"]
    fn spawn_group(&mut self, group: InstanceGroup) -> InstanceGroupId;
    /// Replaces what the instances of a group have in common. All of them are written again.
    fn update_group(&mut self, id: InstanceGroupId, group: InstanceGroup);
    /// Replaces the instances of a group from the number `first` on, and adds those that go beyond its end. It costs
    /// what is in `instances`, however many others there are. A range that begins beyond the end is left out with a
    /// warning.
    ///
    /// # Errors
    ///
    /// Too many instances and transforms that are not finite: nothing is recorded then.
    fn set_group_instances(
        &mut self,
        id: InstanceGroupId,
        first: u32,
        instances: &[GroupInstance],
    ) -> Result<(), AssetError>;
    /// Removes the instances of a group from the number `len` on. To remove one in the middle, put the last one in its
    /// place first.
    fn truncate_group(&mut self, id: InstanceGroupId, len: u32);
    /// Removes a group with all of its instances.
    fn despawn_group(&mut self, id: InstanceGroupId);
    /// Spawns a camera.
    #[must_use = "the id is the only way to change or remove the camera"]
    fn spawn_camera(&mut self, camera: Camera) -> CameraId;
    /// Replaces a camera.
    fn update_camera(&mut self, id: CameraId, camera: Camera);
    /// Removes a camera.
    fn despawn_camera(&mut self, id: CameraId);
    /// Spawns a light.
    #[must_use = "the id is the only way to change or remove the light"]
    fn spawn_light(&mut self, light: Light) -> LightId;
    /// Replaces a light.
    fn update_light(&mut self, id: LightId, light: Light);
    /// Removes a light.
    fn despawn_light(&mut self, id: LightId);
    /// Spawns a reflection probe: the reflections and the ambient light of a room, caught at run time.
    #[must_use = "the id is the only way to change or remove the probe"]
    fn spawn_probe(&mut self, probe: ReflectionProbe) -> ProbeId;
    /// Replaces a reflection probe. It looks around itself again if it is somewhere else or sees something else.
    fn update_probe(&mut self, id: ProbeId, probe: ReflectionProbe);
    /// Lets a reflection probe look around itself again, as after a door was opened or a light went on. It shows
    /// what it has until that is ready.
    fn capture_probe(&mut self, id: ProbeId);
    /// Removes a reflection probe. It fades out.
    fn despawn_probe(&mut self, id: ProbeId);
    /// Sets the scene's environment.
    fn set_environment(&mut self, environment: Environment);
    /// Gives the [`NightSky`](crate::NightSky) of the environment its stars, for this frame and all later ones. With `None`, as
    /// at first, it has those of [`StarCatalogue::generated`] with the seed 0.
    fn set_stars(&mut self, stars: Option<Arc<StarCatalogue>>);
    /// Draws `material` with a [`MaterialType`](crate::MaterialType) and its parameters, or with
    /// `None` as built in again. In the same frame as `add_material` or any later one; it stays until
    /// the material is removed. For a material that is not there after the frame's commands it does
    /// nothing, and the report has a [`StaleId`](pragma_renderer_core::RenderWarning::StaleId). New
    /// parameters of the same type cost no more than their upload.
    fn set_material_shading(&mut self, material: MaterialId, shading: Option<MaterialShading>);
    /// Adds a material type while the program runs. The scene needs threads to compile on:
    /// [`Scene3d::with_executor`](crate::Scene3d::with_executor). Materials may get it at once; until its
    /// pipelines are there they are drawn as built in. What became of it is in
    /// [`MaterialTypeStates`](crate::MaterialTypeStates). There is room for 256 types in all.
    #[must_use = "the id is the only way to use, change or remove the type"]
    fn add_material_type(&mut self, program: MaterialProgram) -> MaterialTypeId;
    /// Gives a type a new program, also one that was there before the renderer. The old one draws until
    /// every pipeline of the new one is ready, and stays if one fails. Of several replacements the last
    /// one counts: those on their way are dropped. Materials keep their parameters and textures.
    fn replace_material_type(&mut self, id: MaterialTypeId, program: MaterialProgram);
    /// Removes a type, also one that was there before the renderer. Its materials are drawn as built in
    /// from this frame on, with a warning, and forget its parameters. The id is stale afterwards.
    fn remove_material_type(&mut self, id: MaterialTypeId);
}

impl Scene3dCommands for SceneCommands {
    fn set_joint_palette(
        &mut self,
        id: MeshInstanceId,
        matrices: &[Affine3],
    ) -> Result<(), AssetError> {
        if !(1..=MeshData::MAX_JOINTS).contains(&matrices.len()) {
            return Err(AssetError::InvalidPalette(matrices.len()));
        }
        if !matrices.iter().all(|m| m.is_finite()) {
            return Err(AssetError::NotFinite("joint palette"));
        }
        self.push(PaletteCommand::Begin(id, matrices.len()));
        for &matrix in matrices {
            self.push(PaletteCommand::Joint(matrix));
        }
        Ok(())
    }

    fn set_morph_weights(&mut self, id: MeshInstanceId, weights: &[f32]) -> Result<(), AssetError> {
        if weights.len() > pragma_renderer_core::MeshData::MAX_MORPHS {
            return Err(AssetError::TooManyMorphs(weights.len()));
        }
        if !weights.iter().all(|weight| weight.is_finite()) {
            return Err(AssetError::NotFinite("morph weights"));
        }
        self.extend(
            std::iter::once(MorphCommand::Begin(id, weights.len()))
                .chain(weights.iter().copied().map(MorphCommand::Weight)),
        );
        Ok(())
    }

    fn spawn_mesh(&mut self, instance: MeshInstance) -> MeshInstanceId {
        let id = self.reserve();
        self.push(Command3d::Mesh(id, instance));
        id
    }

    fn update_mesh(&mut self, id: MeshInstanceId, instance: MeshInstance) {
        self.push(Command3d::Mesh(id, instance));
    }

    fn set_mesh_transform(&mut self, id: MeshInstanceId, transform: LargeTransform) {
        self.push(Command3d::MeshTransform(id, transform));
    }

    fn despawn_mesh(&mut self, id: MeshInstanceId) {
        self.push(Command3d::DespawnMesh(id));
    }

    fn spawn_group(&mut self, group: InstanceGroup) -> InstanceGroupId {
        let id = self.reserve();
        self.push(GroupCommand::Set(id, group));
        id
    }

    fn update_group(&mut self, id: InstanceGroupId, group: InstanceGroup) {
        self.push(GroupCommand::Set(id, group));
    }

    fn set_group_instances(
        &mut self,
        id: InstanceGroupId,
        first: u32,
        instances: &[GroupInstance],
    ) -> Result<(), AssetError> {
        check_instances(first, instances)?;
        let count = instances.len();
        // Without memory the batch says that something was dropped.
        self.extend(
            std::iter::once(GroupCommand::Range { id, first, count })
                .chain(instances.iter().copied().map(GroupCommand::Instance)),
        );
        Ok(())
    }

    fn truncate_group(&mut self, id: InstanceGroupId, len: u32) {
        self.push(GroupCommand::Truncate(id, len));
    }

    fn despawn_group(&mut self, id: InstanceGroupId) {
        self.push(GroupCommand::Despawn(id));
    }

    fn spawn_camera(&mut self, camera: Camera) -> CameraId {
        let id = self.reserve();
        self.push(Command3d::Camera(id, camera));
        id
    }

    fn update_camera(&mut self, id: CameraId, camera: Camera) {
        self.push(Command3d::Camera(id, camera));
    }

    fn despawn_camera(&mut self, id: CameraId) {
        self.push(Command3d::DespawnCamera(id));
    }

    fn spawn_light(&mut self, light: Light) -> LightId {
        let id = self.reserve();
        self.push(Command3d::Light(id, light));
        id
    }

    fn update_light(&mut self, id: LightId, light: Light) {
        self.push(Command3d::Light(id, light));
    }

    fn despawn_light(&mut self, id: LightId) {
        self.push(Command3d::DespawnLight(id));
    }

    fn spawn_probe(&mut self, probe: ReflectionProbe) -> ProbeId {
        let id = self.reserve();
        self.push(Command3d::Probe(id, probe));
        id
    }

    fn update_probe(&mut self, id: ProbeId, probe: ReflectionProbe) {
        self.push(Command3d::Probe(id, probe));
    }

    fn capture_probe(&mut self, id: ProbeId) {
        self.push(Command3d::CaptureProbe(id));
    }

    fn despawn_probe(&mut self, id: ProbeId) {
        self.push(Command3d::DespawnProbe(id));
    }

    fn set_environment(&mut self, environment: Environment) {
        self.push(Command3d::Environment(environment));
    }

    fn set_stars(&mut self, stars: Option<Arc<StarCatalogue>>) {
        self.push(StarsCommand(stars));
    }

    fn set_material_shading(&mut self, material: MaterialId, shading: Option<MaterialShading>) {
        self.push(Command3d::MaterialShading(material, shading));
    }

    fn add_material_type(&mut self, program: MaterialProgram) -> MaterialTypeId {
        let id = self.reserve();
        self.push(MaterialTypeCommand::Add(id, program));
        id
    }

    fn replace_material_type(&mut self, id: MaterialTypeId, program: MaterialProgram) {
        self.push(MaterialTypeCommand::Replace(id, program));
    }

    fn remove_material_type(&mut self, id: MaterialTypeId) {
        self.push(MaterialTypeCommand::Remove(id));
    }
}
