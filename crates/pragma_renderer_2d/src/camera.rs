//! 2D cameras (DECISIONS.md #149, #150).

use pragma_math::{DVec2, DVec3, Mat4, Rect, Vec2, scalar};
use pragma_renderer_core::{
    LinearRgba, RenderLayers, RenderTarget, SpatialFrameId, Tonemapping, ViewDesc, define_id,
};

define_id!(
    /// A camera spawned with [`Scene2dCommands::spawn_camera_2d`](crate::Scene2dCommands::spawn_camera_2d).
    Camera2dId,
    "2D camera"
);

/// How much of the world a [`Camera2d`] sees.
///
/// ```
/// use pragma_renderer_2d::CameraSize;
///
/// // Ten units from the lower to the upper edge, on every display.
/// let size = CameraSize::Height(10.0);
/// assert_ne!(size, CameraSize::Width(10.0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum CameraSize {
    /// So many units from the lower to the upper edge; the width follows from the shape of the view.
    Height(f32),
    /// So many units from the left to the right edge; the height follows from the shape of the view.
    Width(f32),
    /// So many pixels for a unit: a larger view sees more.
    PixelsPerUnit(f32),
}

/// What happens to a [`PixelPerfect`] picture whose size, times a whole number, is not that of the
/// view.
///
/// ```
/// use pragma_renderer_2d::{PixelFit, PixelPerfect};
///
/// let filled = PixelPerfect {
///     fit: PixelFit::Cut,
///     ..PixelPerfect::new(320, 180)
/// };
/// assert_ne!(filled, PixelPerfect::new(320, 180));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum PixelFit {
    /// The largest number at which all of it is seen, in the middle. The bars around it show the
    /// camera's background, or what is below a camera without one.
    #[default]
    Letterbox,
    /// The smallest number at which it fills the view; what is over is cut off on all sides.
    Cut,
}

/// A picture with pixels of its own, shown as squares of whole pixels (DECISIONS.md #150): the
/// camera and all sprites stand on them, every sprite is read with
/// [`SpriteFilter::Nearest`](crate::SpriteFilter::Nearest), and a turned one has the same large pixels
/// as all others.
///
/// ```
/// use pragma_renderer_2d::{Camera2d, CameraSize, PixelPerfect};
/// # let target = pragma_renderer_core::RenderTarget::Surface(pragma_renderer_core::IdSpace::new().reserve());
///
/// // 320 by 180 pixels, one for each unit: at 1920 by 1080 each is a square of 6 by 6.
/// let camera = Camera2d {
///     size: CameraSize::PixelsPerUnit(1.0),
///     pixel_perfect: Some(PixelPerfect::new(320, 180)),
///     ..Camera2d::new(target)
/// };
/// assert_eq!(camera.pixel_scale((1920, 1080)), 6);
/// assert_eq!(camera.pixel_scale((1366, 768)), 4);
/// ```
///
/// The picture is a texture: a side longer than the device's `max_texture_dimension_2d` (8192 at least)
/// is refused, and the camera is left out with a warning. One that is larger than its view is drawn all the
/// same, at a scale of 1, and only its middle is seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelPerfect {
    /// The width of the picture in its own pixels, at least 1.
    pub width: u32,
    /// The height of the picture in its own pixels, at least 1.
    pub height: u32,
    /// What to do when the view has another shape.
    pub fit: PixelFit,
}

impl PixelPerfect {
    /// A picture of this size, with bars where the view has another shape.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            fit: PixelFit::Letterbox,
        }
    }
}

/// A camera that looks straight at the plane of the sprites.
///
/// With a [`background`](Self::background) it draws a scene of its own: the background, the world
/// layers over it, then the overlay layers. Without one it lies over what its target shows already,
/// a 3D scene for example, and draws the overlay layers only (DECISIONS.md #149).
///
/// ```
/// use pragma_math::DVec2;
/// use pragma_renderer_2d::{Camera2d, CameraSize};
/// # let target = pragma_renderer_core::RenderTarget::Surface(pragma_renderer_core::IdSpace::new().reserve());
///
/// let game = Camera2d {
///     position: DVec2::new(100.0, 20.0),
///     size: CameraSize::Height(18.0),
///     ..Camera2d::new(target)
/// };
/// // The unit under the mouse.
/// let at = game.position_at((1920, 1080), Vec2::new(960.0, 540.0)).expect("inside");
/// assert!((at - DVec2::new(100.0, 20.0)).length() < 1e-9);
///
/// let hud = Camera2d { size: CameraSize::PixelsPerUnit(1.0), ..Camera2d::over(target) };
/// assert_eq!(hud.background, None);
/// # use pragma_math::Vec2;
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera2d {
    /// The surface or render texture it draws on.
    pub target: RenderTarget,
    /// What is in the middle of the view, in units of [`frame`](Self::frame).
    pub position: DVec2,
    /// The spatial frame whose plane it looks at; the world's when `None`.
    pub frame: Option<SpatialFrameId>,
    /// Radians, counterclockwise: the picture turns the other way.
    pub rotation: f32,
    /// How much it sees.
    pub size: CameraSize,
    /// Makes everything so many times larger. 1 by default.
    pub zoom: f32,
    /// The part of the target, in fractions of it (0 to 1, from the upper left corner); all of it when
    /// `None`.
    pub viewport: Option<Rect>,
    /// Cameras with a higher number draw over those with a lower one, among all with a background, 3D
    /// cameras too, and among all without one, which come later.
    pub order: i32,
    /// The render layers it sees: those of [`LayerDesc::layers`](crate::LayerDesc::layers).
    pub layers: RenderLayers,
    /// The color behind everything, as the display shows it, or `None` to draw over what is there.
    pub background: Option<LinearRgba>,
    /// From the light of the world layers to what is shown. 1 by default.
    pub exposure: f32,
    /// The tone curve for the world layers; none by default, so that a texture looks as it was painted.
    pub tonemapping: Tonemapping,
    /// Whole pixels, for pixel art.
    pub pixel_perfect: Option<PixelPerfect>,
    /// Whether its views have object ids in every frame, for outlines. Picks need no such thing.
    pub object_ids: bool,
    /// Whether it draws at all.
    pub active: bool,
}

impl Camera2d {
    /// A camera with a scene of its own on black, 10 units high, at the origin.
    #[must_use]
    pub const fn new(target: RenderTarget) -> Self {
        Self {
            target,
            position: DVec2::ZERO,
            frame: None,
            rotation: 0.0,
            size: CameraSize::Height(10.0),
            zoom: 1.0,
            viewport: None,
            order: 0,
            layers: RenderLayers::ALL,
            background: Some(LinearRgba::BLACK),
            exposure: 1.0,
            tonemapping: Tonemapping::None,
            pixel_perfect: None,
            object_ids: false,
            active: true,
        }
    }

    /// A camera for the overlay layers alone, over what the target shows.
    #[must_use]
    pub const fn over(target: RenderTarget) -> Self {
        let mut camera = Self::new(target);
        camera.background = None;
        camera
    }

    /// Pixels of the target for each pixel of a [pixel-perfect](Self::pixel_perfect) picture on a
    /// target of `size` pixels; 1 without one.
    #[must_use]
    pub fn pixel_scale(&self, size: (u32, u32)) -> u32 {
        let [_, _, width, height] = self.pixels(size);
        self.pixel_perfect
            .map_or(1, |picture| scale_of(picture, (width, height)))
    }

    /// The point of the world, in the units of [`frame`](Self::frame), under a pixel of a target of
    /// `size` pixels: for the mouse. `None` when it is outside of the camera's view, or the camera sees
    /// nothing. `(0.5, 0.5)` is the middle of the first pixel.
    #[must_use]
    pub fn position_at(&self, size: (u32, u32), pixel: Vec2) -> Option<DVec2> {
        let [x, y, width, height] = self.pixels(size);
        let within = pixel - Vec2::new(x as f32, y as f32);
        let view = Vec2::new(width as f32, height as f32);
        if !(within.x >= 0.0 && within.y >= 0.0 && within.x < view.x && within.y < view.y) {
            return None;
        }
        let shot = self.shot((width, height))?;
        let from_middle = (within - view * 0.5) * Vec2::new(1.0, -1.0);
        Some(shot.centre + shot.turned(from_middle.as_dvec2() * shot.unit))
    }

    fn pixels(&self, size: (u32, u32)) -> [u32; 4] {
        let view = ViewDesc::new(
            self.target,
            DVec3::ZERO,
            pragma_math::Quat::IDENTITY,
            Mat4::IDENTITY,
        );
        match self.viewport {
            Some(viewport) => view.with_viewport(viewport),
            None => view,
        }
        .pixels_on(size)
    }

    /// What the camera sees with a viewport of `width` by `height` pixels; `None` when that is nothing.
    pub(crate) fn shot(&self, (width, height): (u32, u32)) -> Option<Shot> {
        if width == 0 || height == 0 || !self.position.is_finite() || !self.rotation.is_finite() {
            return None;
        }
        let picture = self.pixel_perfect.map(|picture| {
            let scale = scale_of(picture, (width, height));
            let (w, h) = (picture.width.max(1), picture.height.max(1));
            let place = |view: u32, own: u32| {
                let own = i64::from(own).saturating_mul(i64::from(scale));
                let rest = i64::from(view).saturating_sub(own);
                i32::try_from(rest.div_euclid(2)).unwrap_or(0)
            };
            Picture {
                size: (w, h),
                scale,
                origin: (place(width, w), place(height, h)),
            }
        });
        let (across, down) = picture.map_or((width, height), |picture| picture.size);
        let unit = match self.size {
            CameraSize::Height(units) => f64::from(units) / f64::from(down),
            CameraSize::Width(units) => f64::from(units) / f64::from(across),
            CameraSize::PixelsPerUnit(pixels) => 1.0 / f64::from(pixels),
        } / f64::from(self.zoom);
        if !(unit > 0.0 && unit < f64::INFINITY) {
            return None;
        }
        let (sin, cos) = scalar::sin_cos(f64::from(self.rotation));
        let mut shot = Shot {
            centre: self.position,
            axis: DVec2::new(cos, sin),
            unit,
            picture,
        };
        if let Some(picture) = picture {
            // The lower left corner of the picture goes to a whole pixel of the world.
            let half = DVec2::new(f64::from(across), f64::from(down)) * 0.5;
            let along = DVec2::new(
                self.position.dot(shot.axis),
                self.position.dot(DVec2::new(-sin, cos)),
            );
            let corner = (along / unit - half + DVec2::splat(1.0 / 64.0)).floor();
            // From the middle of the picture to that of the view: not the same when a pixel is over.
            let scale = f64::from(picture.scale);
            let off = DVec2::new(
                (f64::from(width) * 0.5 - f64::from(picture.origin.0)) / scale - half.x,
                half.y - (f64::from(height) * 0.5 - f64::from(picture.origin.1)) / scale,
            );
            shot.centre = shot.turned((corner + half + off) * unit);
            shot.unit = unit / scale;
        }
        Some(shot)
    }
}

/// The whole number for a picture in a view.
fn scale_of(picture: PixelPerfect, (width, height): (u32, u32)) -> u32 {
    let (w, h) = (picture.width.max(1), picture.height.max(1));
    match picture.fit {
        PixelFit::Letterbox => width
            .checked_div(w)
            .unwrap_or(1)
            .min(height.checked_div(h).unwrap_or(1)),
        PixelFit::Cut => width.div_ceil(w).max(height.div_ceil(h)),
    }
    .max(1)
}

/// What a camera sees in one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shot {
    /// In the middle of the view.
    pub(crate) centre: DVec2,
    /// To the right.
    axis: DVec2,
    /// Units for a pixel of the target.
    pub(crate) unit: f64,
    pub(crate) picture: Option<Picture>,
}

/// The picture of a pixel-perfect camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Picture {
    pub(crate) size: (u32, u32),
    pub(crate) scale: u32,
    /// Its upper left corner in the view; less than 0 where it is cut.
    pub(crate) origin: (i32, i32),
}

impl Shot {
    /// From the axes of the view to those of the frame.
    fn turned(&self, v: DVec2) -> DVec2 {
        self.axis * v.x + DVec2::new(-self.axis.y, self.axis.x) * v.y
    }

    /// The projection for a view of so many pixels. The height does not count, but the matrix has an
    /// inverse, and no sprite is ever beyond the near or the far plane.
    pub(crate) fn projection(&self, (width, height): (u32, u32)) -> Mat4 {
        const FLAT: f32 = 1.0e-12;
        let scale = |pixels: u32| (2.0 / (f64::from(pixels) * self.unit)) as f32;
        let mut projection = Mat4::IDENTITY;
        projection.x_axis.x = scale(width);
        projection.y_axis.y = scale(height);
        projection.z_axis.z = FLAT;
        projection.w_axis.z = 0.5;
        projection
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use pragma_renderer_core::IdSpace;

    fn camera() -> Camera2d {
        Camera2d::new(RenderTarget::Surface(IdSpace::new().reserve()))
    }

    #[test]
    fn sizes_say_how_much_is_seen() {
        for (size, zoom, unit) in [
            (CameraSize::Height(10.0), 1.0, 0.1),
            (CameraSize::Width(10.0), 1.0, 0.05),
            (CameraSize::PixelsPerUnit(32.0), 1.0, 1.0 / 32.0),
            (CameraSize::Height(10.0), 2.0, 0.05),
        ] {
            let camera = Camera2d {
                size,
                zoom,
                ..camera()
            };
            let shot = camera.shot((200, 100)).unwrap();
            assert!((shot.unit - unit).abs() < 1e-9, "{size:?}");
        }
    }

    #[test]
    fn a_camera_that_sees_nothing_is_none() {
        for camera in [
            Camera2d {
                zoom: 0.0,
                ..camera()
            },
            Camera2d {
                size: CameraSize::Height(f32::NAN),
                ..camera()
            },
            Camera2d {
                size: CameraSize::PixelsPerUnit(0.0),
                ..camera()
            },
            Camera2d {
                position: DVec2::new(f64::NAN, 0.0),
                ..camera()
            },
        ] {
            assert_eq!(camera.shot((200, 100)), None);
        }
        assert_eq!(camera().shot((0, 100)), None);
    }

    #[test]
    fn pictures_get_a_whole_number_and_a_place() {
        let picture = |fit, view| {
            let camera = Camera2d {
                pixel_perfect: Some(PixelPerfect {
                    fit,
                    ..PixelPerfect::new(320, 180)
                }),
                ..camera()
            };
            camera.shot(view).unwrap().picture.unwrap()
        };
        let boxed = picture(PixelFit::Letterbox, (1366, 768));
        assert_eq!((boxed.scale, boxed.origin), (4, (43, 24)));
        let cut = picture(PixelFit::Cut, (1366, 768));
        assert_eq!((cut.scale, cut.origin), (5, (-117, -66)));
        // Smaller than the picture: still whole pixels, the middle of it.
        let small = picture(PixelFit::Letterbox, (100, 100));
        assert_eq!((small.scale, small.origin), (1, (-110, -40)));
    }

    #[test]
    fn a_pixel_perfect_camera_stands_on_whole_pixels() {
        for (view, size) in [((640, 360), 16.0), ((641, 363), 16.0), ((1000, 777), 3.0)] {
            for step in 0..50 {
                let position = DVec2::new(1.0e7 + f64::from(step) * 0.013, f64::from(step) * -0.37);
                let camera = Camera2d {
                    position,
                    size: CameraSize::PixelsPerUnit(size),
                    pixel_perfect: Some(PixelPerfect::new(161, 90)),
                    ..camera()
                };
                let shot = camera.shot(view).unwrap();
                let picture = shot.picture.unwrap();
                // The picture's upper left corner in the world, in its pixels.
                let own = f64::from(size);
                let corner = shot.centre
                    + DVec2::new(
                        f64::from(picture.origin.0) - f64::from(view.0) * 0.5,
                        f64::from(view.1) * 0.5 - f64::from(picture.origin.1),
                    ) * shot.unit;
                let pixels = corner * own;
                assert!((pixels - pixels.round()).length() < 1e-6, "{pixels:?}");
                // Never farther away than a pixel, and the one that a pixel is over.
                assert!((shot.centre - position).length() < 2.0 / own);
            }
        }
    }

    #[test]
    fn the_mouse_finds_the_world() {
        let camera = Camera2d {
            position: DVec2::new(5.0, 7.0),
            rotation: core::f32::consts::FRAC_PI_2,
            size: CameraSize::PixelsPerUnit(10.0),
            viewport: Some(Rect::from_min_max(Vec2::new(0.5, 0.0), Vec2::ONE)),
            ..camera()
        };
        // Ten pixels right of the middle of the right half: up, for a camera on its side.
        let at = camera
            .position_at((200, 100), Vec2::new(160.0, 50.0))
            .unwrap();
        assert!((at - DVec2::new(5.0, 8.0)).length() < 1e-6, "{at:?}");
        assert_eq!(camera.position_at((200, 100), Vec2::new(20.0, 50.0)), None);
    }
}
