//! Layers: what is drawn over what, and into which picture (DECISIONS.md #148, #149).

use pragma_renderer_core::RenderLayers;

/// A layer of the 2D scene, by its number: higher ones are drawn over lower ones.
///
/// ```
/// use pragma_renderer_2d::Layer;
///
/// const GROUND: Layer = Layer(-10);
/// assert!(GROUND < Layer::default());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Layer(pub i16);

/// Into which picture a layer is drawn.
///
/// ```
/// use pragma_renderer_2d::{LayerDesc, LayerSpace};
///
/// let hud = LayerDesc {
///     space: LayerSpace::Overlay,
///     ..LayerDesc::default()
/// };
/// assert_ne!(hud.space, LayerDesc::default().space);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayerSpace {
    /// Part of the scene: drawn into the scene color of every view that sees the layer, those of 3D
    /// cameras too, before exposure and tone curve. Lit as [`LayerDesc::light_layers`] and
    /// [`LayerDesc::scene_lights`] say.
    World {
        /// Whether the opaque scene of a 3D view hides what is behind it.
        depth_test: bool,
    },
    /// Over the finished picture, for 2D cameras only, never lit. Its **colors** are those of the display: 1 is its white.
    /// Its **places** are in units of the world, like those of every layer, so a HUD needs a camera of its own, which
    /// sees nothing else and never moves:
    ///
    /// ```
    /// use pragma_renderer_2d::{Camera2d, CameraSize, LayerDesc, LayerSpace};
    /// use pragma_renderer_core::RenderLayers;
    /// # let target = pragma_renderer_core::RenderTarget::Surface(pragma_renderer_core::IdSpace::new().reserve());
    ///
    /// // Seen by the camera of the HUD alone: leave this bit out in the `layers` of all others.
    /// let hud = RenderLayers(1 << 31);
    /// let layer = LayerDesc {
    ///     space: LayerSpace::Overlay,
    ///     layers: hud,
    ///     ..LayerDesc::default()
    /// };
    /// // Units are pixels, (0, 0) is the middle of the view and y goes up.
    /// let camera = Camera2d {
    ///     size: CameraSize::PixelsPerUnit(1.0),
    ///     layers: hud,
    ///     ..Camera2d::over(target)
    /// };
    /// # let _ = (layer, camera);
    /// ```
    Overlay,
}

impl Default for LayerSpace {
    /// World, with the depth test.
    fn default() -> Self {
        Self::World { depth_test: true }
    }
}

/// How the sprites of a layer are ordered among themselves. What is equal is drawn in the order in
/// which it was spawned.
///
/// ```
/// use pragma_renderer_2d::{LayerDesc, SpriteOrder};
///
/// // Seen from above at an angle: who stands lower is in front.
/// let people = LayerDesc {
///     order: SpriteOrder::Y,
///     ..LayerDesc::default()
/// };
/// # let _ = people;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum SpriteOrder {
    /// Lower [`z`](crate::SpriteTransform::z) first.
    #[default]
    Z,
    /// Higher up in the world first, so that what stands farther down is in front: by the y of each
    /// sprite's [`sort_point`](crate::Sprite::sort_point).
    Y,
}

/// What a [`Layer`] is; set with [`set_layer`](crate::Scene2dCommands::set_layer). A layer that was
/// never described has the default.
///
/// ```
/// use pragma_renderer_2d::{LayerDesc, LayerSpace, SpriteOrder};
///
/// let characters = LayerDesc { order: SpriteOrder::Y, ..LayerDesc::default() };
/// let hud = LayerDesc { space: LayerSpace::Overlay, ..LayerDesc::default() };
/// assert_eq!(characters.space, LayerSpace::World { depth_test: true });
/// # let _ = hud;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerDesc {
    /// Into which picture.
    pub space: LayerSpace,
    /// The order within the layer.
    pub order: SpriteOrder,
    /// Only cameras that see one of these render layers draw it. All by default.
    pub layers: RenderLayers,
    /// What a color of 1 is in the scene, in nits, for a world layer: 1 by default, right for 2D
    /// cameras. A 3D scene with an exposure for daylight needs thousands. A layer whose value is negative or
    /// not finite is left out with a warning.
    pub luminance: f32,
    /// Which [`Light2d`](crate::Light2d)s light a world layer in views of 2D cameras: those that share one of
    /// these with their own `light_layers`. As soon as there is one it is lit, wherever that light is, and
    /// black where none reaches; without any it is drawn as it is (DECISIONS.md #164). All by default;
    /// [`RenderLayers::NONE`] for a layer that no light changes.
    pub light_layers: RenderLayers,
    /// Whether a world layer is lit by the sun, the sky and the lamps of the 3D scene in views of 3D cameras
    /// (DECISIONS.md #166). It gets their light and **not their shadows**: a person in the shade of a house is as bright as
    /// in the sun, unless the program darkens the sprite. [`luminance`](Self::luminance) is then only for what is unlit or shines of
    /// itself. Off by default.
    pub scene_lights: bool,
}

impl LayerDesc {
    /// Whether its luminance is one.
    pub(crate) fn has_light(&self) -> bool {
        self.luminance >= 0.0 && self.luminance < f32::INFINITY
    }
}

impl Default for LayerDesc {
    fn default() -> Self {
        Self {
            space: LayerSpace::default(),
            order: SpriteOrder::default(),
            layers: RenderLayers::ALL,
            luminance: 1.0,
            light_layers: RenderLayers::ALL,
            scene_lights: false,
        }
    }
}
