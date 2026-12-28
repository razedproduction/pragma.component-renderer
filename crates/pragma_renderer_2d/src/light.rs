//! Lights of the 2D scene (DECISIONS.md #162 to #168).

use pragma_math::{DVec2, Vec2, Vec3};
use pragma_renderer_core::clusters::{MAX_CLUSTERS, MAX_PER_CLUSTER};
use pragma_renderer_core::{
    LinearRgba, RenderError, RenderLayers, RenderSettings, SpatialFrameId, define_id,
};

define_id!(
    /// A light spawned with [`Scene2dCommands::spawn_light_2d`](crate::Scene2dCommands::spawn_light_2d).
    Light2dId,
    "2D light"
);

/// The shadows that a lamp throws in 2D (DECISIONS.md #206): of sprites, tile maps and all else with
/// [`casts_shadow`](crate::Sprite::casts_shadow), and of [`Occluder2d`](crate::Occluder2d)s.
///
/// ```
/// use pragma_renderer_2d::{PointLight2d, Shadow2d};
///
/// // A lamp as large as a head: its shadows get soft with the distance from what throws them.
/// let lamp = PointLight2d {
///     shadows: Some(Shadow2d { radius: 0.3, ..Shadow2d::default() }),
///     ..PointLight2d::default()
/// };
/// # let _ = lamp;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow2d {
    /// How much this one matters when more lights want shadows than there may be
    /// ([`Shadow2dSettings::max_lights`]): 1 by default, twice as much with 2. None with 0.
    pub matters: f32,
    /// How large the lamp is, in units: the larger, the softer its shadows. Nothing so near to its middle stops its
    /// light. For a [`DirectionalLight2d`] by how much a shadow gets softer for each unit of its length. 0 for hard
    /// ones, 0.1 by default.
    pub radius: f32,
    /// How far a shadow reaches from what throws it, in units; it ends softly. Infinite by default: to where the
    /// light ends. Low things seen from above have short ones.
    pub length: f32,
}

impl Default for Shadow2d {
    fn default() -> Self {
        Self {
            matters: 1.0,
            radius: 0.1,
            length: f32::INFINITY,
        }
    }
}

/// A light for the world layers in views of 2D cameras (DECISIONS.md #163).
///
/// Intensities have no unit: in a light of 1 a surface shows its color as it is. A layer is lit as soon as
/// there is a light for it ([`LayerDesc::light_layers`](crate::LayerDesc::light_layers)); then it is black
/// where none of them reaches, so most scenes with lamps have a dim [`Global`](Self::Global) light too.
///
/// ```
/// use pragma_math::DVec2;
/// use pragma_renderer_2d::{GlobalLight2d, Light2d, PointLight2d, Scene2dCommands};
/// use pragma_renderer_core::{IdSpace, LinearRgba, SceneCommands};
///
/// let ids = IdSpace::new(); // The renderer's: `renderer.ids()`.
/// let mut commands = SceneCommands::new(&ids);
/// // A night, and a torch.
/// commands.spawn_light_2d(Light2d::Global(GlobalLight2d {
///     color: LinearRgba::rgb(0.05, 0.07, 0.15),
///     ..GlobalLight2d::default()
/// }));
/// let torch = PointLight2d {
///     position: DVec2::new(4.0, 2.0),
///     color: LinearRgba::rgb(1.0, 0.6, 0.3),
///     range: 6.0,
///     ..PointLight2d::default()
/// };
/// let id = commands.spawn_light_2d(Light2d::Point(torch));
/// // It flickers.
/// commands.update_light_2d(id, Light2d::Point(PointLight2d { intensity: 0.9, ..torch }));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Light2d {
    /// The same everywhere.
    Global(GlobalLight2d),
    /// From far away, in one direction.
    Directional(DirectionalLight2d),
    /// From a point over the plane, to all sides.
    Point(PointLight2d),
    /// The same, but only to one side.
    Spot(SpotLight2d),
}

/// Light that is the same everywhere, whatever the normals. Several add up.
///
/// ```
/// use pragma_renderer_2d::GlobalLight2d;
///
/// // As without lights.
/// assert_eq!(GlobalLight2d::default().intensity, 1.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalLight2d {
    /// Linear; white is 1.
    pub color: LinearRgba,
    /// Multiplies the color. Less than 0 is no light.
    pub intensity: f32,
    /// Only cameras that see one of these render layers have the light. All by default.
    pub layers: RenderLayers,
    /// It lights the layers that share one of these with their
    /// [`light_layers`](crate::LayerDesc::light_layers). All by default.
    pub light_layers: RenderLayers,
}

impl Default for GlobalLight2d {
    fn default() -> Self {
        Self {
            color: LinearRgba::WHITE,
            intensity: 1.0,
            layers: RenderLayers::ALL,
            light_layers: RenderLayers::ALL,
        }
    }
}

/// Light in one direction, as from the sun or the moon. A flat sprite gets less of it the more it comes from
/// the side; normal maps show relief. At most 16 of them in a view.
///
/// ```
/// use pragma_math::Vec3;
/// use pragma_renderer_2d::DirectionalLight2d;
///
/// // From the upper left, and from the front.
/// let sun = DirectionalLight2d {
///     direction: Vec3::new(1.0, -1.0, -1.0),
///     ..DirectionalLight2d::default()
/// };
/// # let _ = sun;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DirectionalLight2d {
    /// Where it shines, of any length: x and y in the plane, z less than 0 onto it. Straight onto the plane by
    /// default.
    pub direction: Vec3,
    /// The spatial frame that it turns with; the world when `None`. It does not shine while the frame does
    /// not exist.
    pub frame: Option<SpatialFrameId>,
    /// Linear; white is 1.
    pub color: LinearRgba,
    /// What a surface that faces it gets. Less than 0 is no light.
    pub intensity: f32,
    /// Its shadows, in the plane, away from it; none by default, and for light straight onto the plane.
    pub shadows: Option<Shadow2d>,
    /// As [`GlobalLight2d::layers`].
    pub layers: RenderLayers,
    /// As [`GlobalLight2d::light_layers`].
    pub light_layers: RenderLayers,
}

impl Default for DirectionalLight2d {
    fn default() -> Self {
        Self {
            direction: Vec3::NEG_Z,
            frame: None,
            color: LinearRgba::WHITE,
            intensity: 1.0,
            shadows: None,
            layers: RenderLayers::ALL,
            light_layers: RenderLayers::ALL,
        }
    }
}

/// A lamp over the plane.
///
/// Under it the plane gets its [`intensity`](Self::intensity); from there the light falls with the square of
/// the distance in space, so a higher one lights a wider circle. It fades to nothing at the smaller one of
/// [`range`](Self::range) and the distance where it is down to
/// [`Light2dSettings::light_cutoff`] (DECISIONS.md #46).
///
/// ```
/// use pragma_math::DVec2;
/// use pragma_renderer_2d::PointLight2d;
///
/// let lamp = PointLight2d {
///     position: DVec2::new(10.0, 4.0),
///     height: 2.0,
///     range: 12.0,
///     ..PointLight2d::default()
/// };
/// # let _ = lamp;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointLight2d {
    /// Where it is, in [`frame`](Self::frame).
    pub position: DVec2,
    /// How far it is over the plane, in units: more than 0. Of all sprites, whatever their own z. 1 by
    /// default. A low one makes the relief of normal maps stronger.
    pub height: f32,
    /// The spatial frame that it moves with; the world when `None`. It does not shine while the frame does
    /// not exist.
    pub frame: Option<SpatialFrameId>,
    /// Linear; white is 1.
    pub color: LinearRgba,
    /// What the plane gets right under it. Less than 0 is no light.
    pub intensity: f32,
    /// It lights nothing farther away than this, measured in the plane. Infinite by default.
    pub range: f32,
    /// Its shadows; none by default.
    pub shadows: Option<Shadow2d>,
    /// As [`GlobalLight2d::layers`].
    pub layers: RenderLayers,
    /// As [`GlobalLight2d::light_layers`].
    pub light_layers: RenderLayers,
}

impl Default for PointLight2d {
    fn default() -> Self {
        Self {
            position: DVec2::ZERO,
            height: 1.0,
            frame: None,
            color: LinearRgba::WHITE,
            intensity: 1.0,
            range: f32::INFINITY,
            shadows: None,
            layers: RenderLayers::ALL,
            light_layers: RenderLayers::ALL,
        }
    }
}

/// A lamp that lights a wedge of the plane: the beam of a torch.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{PointLight2d, SpotLight2d};
///
/// // To the right, a quarter turn wide, with soft edges.
/// let beam = SpotLight2d {
///     direction: Vec2::X,
///     inner_angle: 0.6,
///     outer_angle: 0.785,
///     lamp: PointLight2d { range: 8.0, ..PointLight2d::default() },
/// };
/// # let _ = beam;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotLight2d {
    /// The lamp.
    pub lamp: PointLight2d,
    /// Where the middle of the beam goes, of any length. Down by default.
    pub direction: Vec2,
    /// The angle in radians between the middle and where the light begins to fade.
    pub inner_angle: f32,
    /// The angle between the middle and the edge, up to half a turn.
    pub outer_angle: f32,
}

impl Default for SpotLight2d {
    fn default() -> Self {
        Self {
            lamp: PointLight2d::default(),
            direction: Vec2::NEG_Y,
            inner_angle: 0.4,
            outer_angle: 0.6,
        }
    }
}

/// How lights of 2D are found for a part of the picture. Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings).
///
/// ```
/// use pragma_renderer_2d::Light2dSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // Many small lamps.
/// settings.set(Light2dSettings { tiles: [64, 36], ..Light2dSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light2dSettings {
    /// The light at which a lamp ends, if its own range does not end it before; it fades to nothing there. The
    /// smaller, the farther lamps reach and the more they cost; with 0 only their ranges end them. 1/256 by
    /// default.
    pub light_cutoff: f32,
    /// The tiles of a view, columns and rows, together at most 65,536. A pixel is lit by the lamps of its
    /// tile only.
    pub tiles: [u32; 2],
    /// The most lamps of one tile, 1 to 255. A full tile keeps those that light its middle the most and
    /// leaves the others out:
    /// [`FrameCounters::lights`](pragma_renderer_core::FrameCounters::lights) and a warning tell.
    pub max_lights_per_tile: u32,
}

impl Default for Light2dSettings {
    fn default() -> Self {
        Self {
            light_cutoff: 1.0 / 256.0,
            tiles: [32, 18],
            max_lights_per_tile: 64,
        }
    }
}

impl Light2dSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get::<Self>().copied().unwrap_or_default()
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let [columns, rows] = self.tiles;
        let tiles = columns.checked_mul(rows);
        // A NaN is in no range.
        let reason = if !(0.0..f32::INFINITY).contains(&self.light_cutoff) {
            "light_cutoff is not finite and positive"
        } else if !tiles.is_some_and(|all| (1..=MAX_CLUSTERS).contains(&all)) {
            "tiles is not in 1 to 65,536 together"
        } else if !(1..=MAX_PER_CLUSTER).contains(&self.max_lights_per_tile) {
            "max_lights_per_tile is not in 1 to 255"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("2D light settings", reason))
    }
}

/// How the shadows of 2D lights are drawn (DECISIONS.md #206, #209). Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings). While no light has
/// [`shadows`](PointLight2d::shadows), or nothing stops it, they cost nothing.
///
/// A view has one picture of what stops light. Rays go through it from each lamp with shadows, and what they meet makes the
/// part that the lamp has of a mask. All of this is made again only when it changed: the picture when something that stops
/// light did, the rays of a lamp when it moved, and the mask when the view did. A pixel in the light of a lamp reads the
/// mask once.
///
/// ```
/// use pragma_renderer_2d::Shadow2dSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // For weak hardware.
/// settings.set(Shadow2dSettings { max_lights: 2, rays: 512, mask_pixels: 4, ..Shadow2dSettings::default() });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow2dSettings {
    /// Off: no light has shadows, and the pictures are given back.
    pub enabled: bool,
    /// The most lights with shadows in a view, 1 to 32. Those that matter the most have them; the others shine
    /// through everything. They change places with a fade.
    pub max_lights: u32,
    /// The longer side of the picture of what stops light in texels, 128 to 2048: the more, the finer the edges of
    /// shadows, and the more a change costs. 1024 takes some 0.6 MB in a view of 16 by 9.
    pub field_size: u32,
    /// How many rays a lamp has, 256 to 4096: the more, the finer the edges of shadows that are far from it. A sun has
    /// them side by side over the whole picture. 1024 for each of 8 lights take 0.5 MB.
    pub rays: u32,
    /// The most texels of the mask to each side, 256 to 8192, a byte each. All lamps share it; it is only as high as
    /// they need. Where they need more than there is, all of their parts are coarser.
    pub mask_size: u32,
    /// Pixels of the view for a texel of the mask, 1 to 8. The more, the softer the edges of hard shadows, and the
    /// less it costs when something moves. The picture of a pixel-perfect camera always has a texel for each of its
    /// pixels.
    pub mask_pixels: u32,
    /// How much more than the view the picture shows, on each side, as a part of the longer side of the view: 0 to 1.
    /// Things outside of the view throw shadows into it from there, from at least half of it. The more, the coarser
    /// the picture and the less often it is made while the camera moves.
    pub margin: f32,
    /// How long a shadow takes to come or go when lights change their places, in seconds, 0 to 60.
    pub fade: f32,
}

impl Default for Shadow2dSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_lights: 8,
            field_size: 1024,
            rays: 1024,
            mask_size: 2048,
            mask_pixels: 2,
            margin: 0.25,
            fade: 0.25,
        }
    }
}

/// The most of [`Shadow2dSettings::max_lights`].
pub(crate) const MAX_SHADOWS: u32 = 32;

impl Shadow2dSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get::<Self>().copied().unwrap_or_default()
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        // A NaN is in no range.
        let reason = if !(1..=MAX_SHADOWS).contains(&self.max_lights) {
            "max_lights is not in 1 to 32"
        } else if !(128..=2048).contains(&self.field_size) {
            "field_size is not in 128 to 2048"
        } else if !(256..=4096).contains(&self.rays) {
            "rays is not in 256 to 4096"
        } else if !(256..=8192).contains(&self.mask_size) {
            "mask_size is not in 256 to 8192"
        } else if !(1..=8).contains(&self.mask_pixels) {
            "mask_pixels is not in 1 to 8"
        } else if !(0.0..=1.0).contains(&self.margin) {
            "margin is not in 0 to 1"
        } else if !(0.0..=60.0).contains(&self.fade) {
            "fade is not in 0 to 60 seconds"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("2D shadow settings", reason))
    }
}
