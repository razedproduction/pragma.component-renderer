//! The 3D scene's objects and the commands that change them (DECISIONS.md #11, #29).

use pragma_math::{Affine3, DAabb, DVec3, Mat4, Quat, Rect, Vec3, scalar};
use pragma_renderer_core::{
    AssetError, GpuMesh, LargeTransform, LinearRgba, MaterialId, MeshData, MeshId, RenderLayers,
    RenderTarget, SceneCommands, SpatialFrameId, define_id,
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

/// A camera's projection. Both are reversed-Z (depth 1 at the near plane, DECISIONS.md #29).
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
}

impl Default for Projection {
    fn default() -> Self {
        Self::Perspective {
            fov_y: 1.0,
            near: 0.1,
        }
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
        }
    }
}

/// How bright the scene appears (DECISIONS.md #22: manual exposure; automatic exposure in M5).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Exposure {
    /// An exposure value at ISO 100: about 15 for daylight, 7 indoors, 0 at night.
    Ev100(f32),
    /// The factor from nits to display values directly.
    Linear(f32),
}

impl Default for Exposure {
    fn default() -> Self {
        Self::Ev100(15.0)
    }
}

impl Exposure {
    /// The linear factor: `1 / (1.2 · 2^EV100)` (the saturation-based standard).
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
}

impl Camera {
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
            background: Background::default(),
            order: 0,
            active: true,
            object_ids: false,
            debug_view: DebugView::None,
            layers: RenderLayers::ALL,
            draw_distance: None,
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
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self {
            direction: Vec3::new(-0.4, -1.0, -0.3),
            color: LinearRgba::WHITE,
            illuminance: 100_000.0,
        }
    }
}

/// A light. All lights are dynamic: spawned, changed and removed at any frame (architecture
/// §6.1). The slice draws one directional light; point and spot lights come with the clusters
/// (M3).
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Light {
    /// A directional light.
    Directional(DirectionalLight),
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

/// The scene's environment.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Environment {
    /// The sky: the background of cameras that show it, and the ambient light.
    pub sky: Sky,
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
    /// Sets the environment.
    Environment(Environment),
}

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
    /// Moves a mesh instance within its [`frame`](MeshInstance::frame).
    fn set_mesh_transform(&mut self, id: MeshInstanceId, transform: LargeTransform);
    /// Removes a mesh instance.
    fn despawn_mesh(&mut self, id: MeshInstanceId);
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
    /// Sets the scene's environment.
    fn set_environment(&mut self, environment: Environment);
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

    fn set_environment(&mut self, environment: Environment) {
        self.push(Command3d::Environment(environment));
    }
}
