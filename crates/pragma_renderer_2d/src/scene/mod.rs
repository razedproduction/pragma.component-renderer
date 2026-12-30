//! The 2D scene as a render feature: sprites, layers and 2D cameras (DECISIONS.md #144 to #153).

use pragma_math::{DQuat, DVec2, DVec3, Quat, Vec3};
use pragma_renderer_core::clusters::SceneLights;
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{Grain, ThreadPool};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, Buffer, Device, Limits, RenderPass, RenderPipeline,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DrawState, ExtractContext, GraphBinding, GraphTexture,
    IdSpace, IdTable, InitContext, LinearRgba, OBJECT_ID_FORMAT, ObjectId, Output, PassContext,
    PrepareContext, QualityLevel, RenderError, RenderFeature, RenderGraphBuilder, RenderSettings,
    RingUse, SCENE_COLOR_FORMAT, SceneColor, SceneCommands, SceneDepth, SceneObjectIds,
    SpatialFrameId, TextureDesc, ViewDesc, ViewIndex, pragma_rhi::TextureFormat,
};

use crate::camera::Picture;
use crate::{
    Camera2d, Camera2dId, Drawable, Layer, LayerDesc, LayerSpace, Light2d, Light2dId,
    Light2dSettings, Occluder2d, Occluder2dId, Shadow2dSettings, Sprite, SpriteId, SpriteTransform,
    Tile, TileRegion,
};

mod kinds;
mod lamps;
mod maps;
mod masks;
mod pipelines;
mod record;
mod shades;
mod store;
#[cfg(test)]
mod tests;
mod visible;

use kinds::Family;
use lamps::Lamps;
use masks::{MaskDraws, MaskPlan, Masks};
use pipelines::{Depth, Lit, Pipelines};
use record::{LIT_PARAMS, PARAMS, PIXELS};
use shades::{ShadeDraws, ShadePlan, Shades};
use store::Store;
use visible::{Common, Eye, Light, Scratch, ViewList};

enum Command2d {
    Sprite(SpriteId, Sprite),
    Transform(SpriteId, SpriteTransform),
    Despawn(SpriteId),
    Draw(Sprite),
    // Boxed: commands about sprites stay small.
    Other(SpriteId, Box<Drawable>),
    DrawOther(Box<Drawable>),
    Tiles(SpriteId, TileRegion, Vec<Tile>),
    Camera(Camera2dId, Camera2d),
    DespawnCamera(Camera2dId),
    Layer(Layer, LayerDesc),
    Light(Light2dId, Light2d),
    DespawnLight(Light2dId),
    Occluder(Occluder2dId, Occluder2d),
    OccluderTransform(Occluder2dId, SpriteTransform),
    DespawnOccluder(Occluder2dId),
}

/// The commands of the 2D scene, on [`SceneCommands`].
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Camera2d, Scene2dCommands, Sprite, SpriteTransform};
/// use pragma_renderer_core::{IdSpace, RenderTarget, SceneCommands};
///
/// let ids = IdSpace::new(); // The renderer's: `renderer.ids()`.
/// let mut commands = SceneCommands::new(&ids);
/// commands.spawn_camera_2d(Camera2d::new(RenderTarget::Surface(ids.reserve())));
/// let player = commands.spawn_sprite(Sprite::new(None, Vec2::new(1.0, 2.0)));
/// commands.set_sprite_transform(player, SpriteTransform::at(3.0, 0.0));
/// // A spark, for this frame alone.
/// commands.draw_sprite(Sprite::new(None, Vec2::splat(0.1)));
/// assert_eq!(commands.len(), 4);
/// ```
pub trait Scene2dCommands {
    /// Adds a sprite, or anything else that a layer can have ([`Drawable`]), that stays until it is
    /// despawned.
    fn spawn_sprite(&mut self, sprite: impl Into<Drawable>) -> SpriteId;
    /// Replaces a sprite, also by another kind. It keeps its turn among those at the same height of its
    /// layer. Of what a tile map or a text was, only what is different goes up.
    fn update_sprite(&mut self, id: SpriteId, sprite: impl Into<Drawable>);
    /// Moves a sprite.
    fn set_sprite_transform(&mut self, id: SpriteId, transform: SpriteTransform);
    /// Removes a sprite.
    fn despawn_sprite(&mut self, id: SpriteId);
    /// Draws a sprite in the next frame only. At the same height of a layer they come after those that
    /// stay, in the order of the calls. One that is given again in every frame, unchanged and at the
    /// same place among the calls, costs little more than one that stays.
    fn draw_sprite(&mut self, sprite: impl Into<Drawable>);
    /// Puts `tiles`, row by row, into `region` of a tile map: nothing else of it goes up. Left out with a
    /// warning when they are not as many, or not all inside.
    fn set_tiles(&mut self, id: SpriteId, region: TileRegion, tiles: Vec<Tile>);
    /// Adds a 2D camera.
    fn spawn_camera_2d(&mut self, camera: Camera2d) -> Camera2dId;
    /// Replaces a 2D camera.
    fn update_camera_2d(&mut self, id: Camera2dId, camera: Camera2d);
    /// Removes a 2D camera.
    fn despawn_camera_2d(&mut self, id: Camera2dId);
    /// Says what a layer is, for all sprites that are or will be in it.
    fn set_layer(&mut self, layer: Layer, desc: LayerDesc);
    /// Adds a light for the world layers in views of 2D cameras.
    fn spawn_light_2d(&mut self, light: Light2d) -> Light2dId;
    /// Replaces a light, also by another kind.
    fn update_light_2d(&mut self, id: Light2dId, light: Light2d);
    /// Removes a light.
    fn despawn_light_2d(&mut self, id: Light2dId);
    /// Adds something that is not drawn and stops the light of lamps with shadows.
    fn spawn_occluder_2d(&mut self, occluder: Occluder2d) -> Occluder2dId;
    /// Replaces an occluder.
    fn update_occluder_2d(&mut self, id: Occluder2dId, occluder: Occluder2d);
    /// Moves an occluder.
    fn set_occluder_2d_transform(&mut self, id: Occluder2dId, transform: SpriteTransform);
    /// Removes an occluder.
    fn despawn_occluder_2d(&mut self, id: Occluder2dId);
}

impl Scene2dCommands for SceneCommands {
    fn spawn_sprite(&mut self, sprite: impl Into<Drawable>) -> SpriteId {
        let id = self.reserve();
        self.update_sprite(id, sprite);
        id
    }

    fn update_sprite(&mut self, id: SpriteId, sprite: impl Into<Drawable>) {
        self.push(match sprite.into() {
            Drawable::Sprite(sprite) => Command2d::Sprite(id, sprite),
            other => Command2d::Other(id, Box::new(other)),
        });
    }

    fn set_sprite_transform(&mut self, id: SpriteId, transform: SpriteTransform) {
        self.push(Command2d::Transform(id, transform));
    }

    fn despawn_sprite(&mut self, id: SpriteId) {
        self.push(Command2d::Despawn(id));
    }

    fn draw_sprite(&mut self, sprite: impl Into<Drawable>) {
        self.push(match sprite.into() {
            Drawable::Sprite(sprite) => Command2d::Draw(sprite),
            other => Command2d::DrawOther(Box::new(other)),
        });
    }

    fn set_tiles(&mut self, id: SpriteId, region: TileRegion, tiles: Vec<Tile>) {
        self.push(Command2d::Tiles(id, region, tiles));
    }

    fn spawn_camera_2d(&mut self, camera: Camera2d) -> Camera2dId {
        let id = self.reserve();
        self.push(Command2d::Camera(id, camera));
        id
    }

    fn update_camera_2d(&mut self, id: Camera2dId, camera: Camera2d) {
        self.push(Command2d::Camera(id, camera));
    }

    fn despawn_camera_2d(&mut self, id: Camera2dId) {
        self.push(Command2d::DespawnCamera(id));
    }

    fn set_layer(&mut self, layer: Layer, desc: LayerDesc) {
        self.push(Command2d::Layer(layer, desc));
    }

    fn spawn_light_2d(&mut self, light: Light2d) -> Light2dId {
        let id = self.reserve();
        self.push(Command2d::Light(id, light));
        id
    }

    fn update_light_2d(&mut self, id: Light2dId, light: Light2d) {
        self.push(Command2d::Light(id, light));
    }

    fn despawn_light_2d(&mut self, id: Light2dId) {
        self.push(Command2d::DespawnLight(id));
    }

    fn spawn_occluder_2d(&mut self, occluder: Occluder2d) -> Occluder2dId {
        let id = self.reserve();
        self.push(Command2d::Occluder(id, occluder));
        id
    }

    fn update_occluder_2d(&mut self, id: Occluder2dId, occluder: Occluder2d) {
        self.push(Command2d::Occluder(id, occluder));
    }

    fn set_occluder_2d_transform(&mut self, id: Occluder2dId, transform: SpriteTransform) {
        self.push(Command2d::OccluderTransform(id, transform));
    }

    fn despawn_occluder_2d(&mut self, id: Occluder2dId) {
        self.push(Command2d::DespawnOccluder(id));
    }
}

/// A draw of a view, ready to be recorded.
#[derive(Debug, Clone, Copy)]
struct Draw {
    pipeline: RenderPipeline,
    ids: Option<RenderPipeline>,
    /// Whether group 1 has the details too, and the mask for shadows.
    details: bool,
    shaded: bool,
    image: BindGroup,
    /// For the ids: without the maps for the light.
    ids_image: BindGroup,
    params: u32,
    first: u32,
    count: u32,
}

/// How a view's picture gets onto its target.
#[derive(Debug, Clone, Copy)]
struct PixelDraw {
    pipeline: RenderPipeline,
    params: u32,
    /// x, y, width, height on the target.
    scissor: [u32; 4],
}

/// The data of a frame for the passes of one view.
#[derive(Debug, Default)]
struct ViewDraws {
    view: Option<ViewIndex>,
    /// Set for a view that draws into its target directly.
    viewport: Option<[u32; 4]>,
    draws: Vec<Draw>,
    list: Option<Buffer>,
    records: Option<BindGroup>,
    details: Option<BindGroup>,
    empty: Option<BindGroup>,
    pixels: Option<PixelDraw>,
    pixel_ids: Option<PixelDraw>,
    /// Group 1 with the mask for shadows: over the records, and over the details too.
    shaded: [Option<BindGroup>; 2],
    shade: ShadeDraws,
    masks: MaskDraws,
}

#[derive(Debug, Default)]
struct SpriteFrame {
    views: Vec<ViewDraws>,
    used: usize,
}

impl SpriteFrame {
    fn view(&self, index: ViewIndex) -> Result<&ViewDraws, RenderError> {
        self.views
            .iter()
            .take(self.used)
            .find(|view| view.view == Some(index))
            .ok_or_else(RenderError::missing_frame_data::<Self>)
    }

    /// The next view, with the memory it had.
    fn next(&mut self) -> Result<&mut ViewDraws, RenderError> {
        if self.used == self.views.len() {
            self.views.try_reserve(1).map_err(oom)?;
            self.views.push(ViewDraws::default());
        }
        let at = self.used;
        self.used = at.saturating_add(1);
        let view = self
            .views
            .get_mut(at)
            .ok_or_else(RenderError::missing_frame_data::<Self>)?;
        view.draws.clear();
        Ok(view)
    }
}

/// The passes that a view gets.
#[derive(Debug, Clone, Copy)]
struct Plan {
    view: ViewIndex,
    /// The background of a 2D camera's scene.
    clear: Option<LinearRgba>,
    picture: Option<Picture>,
    format: TextureFormat,
    /// Whether it draws a sprite.
    any: bool,
    /// Whether one of them may be hidden by the scene.
    depth: bool,
    /// What stops light, and the mask for shadows.
    shade: Option<(ShadePlan, MaskPlan)>,
}

/// A view of a 2D camera.
#[derive(Debug, Clone, Copy)]
struct CameraView {
    view: ViewIndex,
    picture: Option<Picture>,
    /// Units that a sprite may be moved by to stand on a pixel.
    slack: f32,
    /// Where it looks, in its frame.
    place: DVec2,
    rotation: f32,
    frame: Option<SpatialFrameId>,
}

/// The 2D scene (`"2d"`, optional): sprites, layers and 2D cameras, from [`Scene2dCommands`].
///
/// Put it after `Scene3d`, whose views get the world layers too, and before features that draw over
/// both.
///
/// ```
/// use pragma_math::Vec2;
/// use pragma_renderer_2d::{Camera2d, Scene2d, Scene2dCommands, Sprite};
/// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{FrameInput, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// // Nothing else is needed for a 2D program.
/// let features: Vec<Box<dyn pragma_renderer_core::RenderFeature>> = vec![Box::new(Scene2d::new()?)];
/// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
/// let size = SurfaceDesc { width: 640, height: 360, ..SurfaceDesc::default() };
/// let surface = renderer.add_offscreen_surface(&size)?;
///
/// let mut commands = renderer.commands();
/// commands.spawn_camera_2d(Camera2d::new(RenderTarget::Surface(surface)));
/// commands.spawn_sprite(Sprite::new(None, Vec2::new(4.0, 2.0)));
/// renderer.apply(commands)?;
/// let pool = ThreadPool::new(PoolConfig::default())?;
/// let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
/// assert_eq!(report.counters.sprites, 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Scene2d {
    store: Store,
    cameras: IdTable<Camera2dId, Camera2d>,
    pipelines: Option<Pipelines>,
    /// By the index of the view.
    lists: Vec<ViewList>,
    lamps: Lamps,
    shades: Shades,
    masks: Masks,
    /// The settings of the last frame.
    shadowed: Option<Shadow2dSettings>,
    /// Whether the pipelines for lit layers are registered at the start.
    prewarmed_lights: bool,
    scratch: Scratch,
    flats: Vec<CameraView>,
    plans: Vec<Plan>,
    offsets: Vec<u32>,
}

/// Commands of a frame that could not be carried out.
#[derive(Debug, Default)]
struct Late {
    sprites: u32,
    cameras: u32,
    lights: u32,
    occluders: u32,
    /// Tiles outside of their map.
    misfits: u32,
    /// Occluders that are given a place that is not finite.
    broken: u32,
}

impl Late {
    fn break_at(&mut self, transform: &SpriteTransform) {
        let broken = u32::from(!transform.is_finite());
        self.broken = self.broken.saturating_add(broken);
    }
}

/// Gives the id of something back that was `found` and removed.
fn release<I: ObjectId>(ids: &IdSpace, id: I, found: bool) -> bool {
    if found {
        ids.release(id);
    }
    found
}

fn oom(_: std::collections::TryReserveError) -> RenderError {
    RenderError::out_of_memory(64)
}

fn in_chunks<T: Send>(
    pool: &ThreadPool,
    items: &mut [T],
    size: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) -> Result<(), RenderError> {
    if items.len() <= size {
        f(0, items);
        return Ok(());
    }
    pool.parallel_for_chunks(items, Grain::Fixed(size), f)
        .map_err(|_| RenderError::invalid("sprites", "a task of the pool failed"))
}

impl Scene2d {
    /// The feature, with nothing in it.
    ///
    /// # Errors
    ///
    /// None for now.
    pub fn new() -> Result<Self, RenderError> {
        Ok(Self {
            store: Store::new()?,
            cameras: IdTable::new(),
            pipelines: None,
            lists: Vec::new(),
            lamps: Lamps::default(),
            shades: Shades::default(),
            masks: Masks::default(),
            shadowed: None,
            prewarmed_lights: false,
            scratch: Scratch::default(),
            flats: Vec::new(),
            plans: Vec::new(),
            offsets: Vec::new(),
        })
    }

    /// Has [`Renderer::prewarm`](pragma_renderer_core::Renderer::prewarm) make the pipelines for lit layers
    /// too. Without it they are made when the first light needs them, with a wait.
    #[must_use]
    pub const fn with_prewarmed_lights(mut self) -> Self {
        self.prewarmed_lights = true;
        self
    }

    /// Takes over a command, and counts in `late` what is about something that is gone.
    fn take(
        &mut self,
        command: Command2d,
        ids: &IdSpace,
        late: &mut Late,
    ) -> Result<(), RenderError> {
        let store = &mut self.store;
        let (count, known) = match command {
            Command2d::Sprite(id, sprite) => (&mut late.sprites, store.set(id, sprite.into())?),
            Command2d::Other(id, other) => (&mut late.sprites, store.set(id, *other)?),
            Command2d::DrawOther(other) => return store.draw(*other),
            Command2d::Draw(sprite) => return store.draw(sprite.into()),
            Command2d::Tiles(id, region, tiles) => match store.set_tiles(id, region, &tiles) {
                Some(fits) => (&mut late.misfits, fits),
                None => (&mut late.sprites, false),
            },
            Command2d::Transform(id, transform) => {
                (&mut late.sprites, store.set_transform(id, transform))
            }
            Command2d::Despawn(id) => (&mut late.sprites, release(ids, id, store.remove(id))),
            Command2d::Camera(id, camera) => {
                let known = self.cameras.admits(id);
                if known {
                    self.cameras.insert(id, camera)?;
                }
                (&mut late.cameras, known)
            }
            Command2d::DespawnCamera(id) => {
                let found = self.cameras.remove(id).is_some();
                (&mut late.cameras, release(ids, id, found))
            }
            Command2d::Layer(layer, desc) => return store.set_layer(layer, desc),
            Command2d::Light(id, light) => (&mut late.lights, self.lamps.set(id, light)?),
            Command2d::DespawnLight(id) => {
                (&mut late.lights, release(ids, id, self.lamps.remove(id)))
            }
            Command2d::Occluder(id, occluder) => {
                late.break_at(&occluder.transform);
                (&mut late.occluders, self.shades.set(id, occluder)?)
            }
            Command2d::OccluderTransform(id, transform) => {
                late.break_at(&transform);
                let known = self.shades.set_transform(id, transform);
                (&mut late.occluders, known)
            }
            Command2d::DespawnOccluder(id) => (
                &mut late.occluders,
                release(ids, id, self.shades.remove(id)),
            ),
        };
        *count = count.saturating_add(u32::from(!known));
        Ok(())
    }

    /// Adds the views of the cameras.
    fn add_views(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.flats.clear();
        let (mut lost, mut blind, mut gone) = (0u32, 0u32, 0u32);
        let (mut large, mut largest) = (0u32, 0u32);
        let most = cx.device().limits().max_texture_dimension_2d;
        for (_, camera) in self.cameras.iter().filter(|(_, camera)| camera.active) {
            let Some(size) = cx.target_size(camera.target) else {
                gone = gone.saturating_add(u32::from(!cx.has_target(camera.target)));
                continue;
            };
            let Some(pose) = cx.frame_pose(camera.frame) else {
                lost = lost.saturating_add(1);
                continue;
            };
            let base = ViewDesc::new(
                camera.target,
                DVec3::ZERO,
                Quat::IDENTITY,
                pragma_math::Mat4::IDENTITY,
            );
            let base = match camera.viewport {
                Some(viewport) => base.with_viewport(viewport),
                None => base,
            };
            let [_, _, width, height] = base.pixels_on(size);
            if width == 0 || height == 0 {
                continue;
            }
            let side = camera.pixel_perfect.map_or(0, |p| p.width.max(p.height));
            if side > most {
                large = large.saturating_add(1);
                largest = largest.max(side);
                continue;
            }
            let valid = camera.exposure >= 0.0
                && camera.exposure < f32::INFINITY
                && camera.background.is_none_or(|color| color.is_finite());
            let Some(shot) = camera.shot((width, height)).filter(|_| valid) else {
                blind = blind.saturating_add(1);
                continue;
            };
            let place = DVec3::new(shot.centre.x, shot.centre.y, 0.0);
            let turn = DQuat::from_rotation_z(f64::from(camera.rotation));
            let mut view = ViewDesc::new(
                camera.target,
                pose.transform_point3(place),
                (pose.rotation * turn).as_quat(),
                shot.projection((width, height)),
            )
            .with_order(camera.order)
            .with_layers(camera.layers)
            .with_object_ids(camera.object_ids);
            if let Some(viewport) = camera.viewport {
                view = view.with_viewport(viewport);
            }
            if let Some(frame) = camera.frame {
                view = view.with_place(frame, place);
            }
            let slack = shot
                .picture
                .map_or(0.0, |picture| (shot.unit * f64::from(picture.scale)) as f32);
            let mut add = |cx: &mut PrepareContext<'_>, view: ViewDesc| {
                self.flats.try_reserve(1).map_err(oom)?;
                if let Some(view) = cx.add_view(view) {
                    self.flats.push(CameraView {
                        view,
                        picture: shot.picture,
                        slack,
                        place: shot.centre,
                        rotation: camera.rotation,
                        frame: camera.frame,
                    });
                }
                Ok::<_, RenderError>(())
            };
            if let Some(background) = camera.background {
                let view = view
                    .with_exposure(camera.exposure)
                    .with_tonemapping(camera.tonemapping);
                // Shown as given, whatever the exposure and the tone curve (DECISIONS.md #113).
                let color = background
                    .scaled(1.0 / camera.exposure.max(f32::MIN_POSITIVE))
                    .scaled(view.pre_exposure());
                // As much as scene color holds.
                let [r, g, b, _] = color.to_array().map(|v| v.clamp(-65504.0, 65504.0));
                let clear = LinearRgba::new(r, g, b, 0.0);
                add(cx, view.with_clear(clear))?;
            }
            let over = self.store.spans.iter().any(|span| {
                let desc = self.store.layer(span.layer);
                desc.space == LayerSpace::Overlay && desc.layers.0 & camera.layers.0 != 0
            });
            if over {
                add(cx, view.with_overlay(true))?;
            }
        }
        let invalid = |what| RenderError::invalid("2D camera", what);
        cx.skipped(
            "2D cameras",
            blind,
            invalid("it sees nothing: a size, zoom, exposure or background"),
        );
        cx.skipped(
            "2D cameras",
            large,
            RenderError::limit_exceeded(
                "max_texture_dimension_2d for a pixel-perfect picture",
                u64::from(largest),
                u64::from(most),
            ),
        );
        let reason =
            RenderError::invalid("spatial frame", "removed, in a circle or nested too deep");
        cx.skipped("2D cameras", lost, reason);
        let reason = RenderError::invalid("render target", "removed");
        cx.skipped("2D cameras", gone, reason);
        Ok(())
    }

    /// The list, the draws and the passes of a view.
    fn prepare_view(
        &mut self,
        cx: &mut PrepareContext<'_>,
        frame: &mut SpriteFrame,
        view: &ViewDesc,
        lights: &SceneLights,
    ) -> Result<(), RenderError> {
        let index = view.index();
        let camera = self.flats.iter().find(|flat| flat.view == index).copied();
        let flat = camera.is_some();
        let picture = camera.and_then(|camera| camera.picture);
        let limits = *cx.device().limits();
        let Some(list) = self.lists.get_mut(index.0 as usize) else {
            return Ok(());
        };
        let eye = Eye {
            flat,
            slack: camera.map_or(0.0, |camera| camera.slack),
            scene_lights: !flat && lights.of(index).is_some(),
            casters: false,
        };
        let all = (&self.store, &self.lamps);
        list.update(cx, all, &mut self.scratch, index, eye, &limits)?;
        let any = list.count > 0;
        let clear = (flat && !view.is_overlay()).then(|| view.clear());
        let counters = cx.counters();
        counters.culled_sprites = counters.culled_sprites.saturating_add(list.culled);
        if !any && clear.is_none() {
            return Ok(());
        }
        let format = if view.is_overlay() {
            match cx.target_format(view.target()) {
                Some(format) => format,
                None => return Ok(()),
            }
        } else {
            SCENE_COLOR_FORMAT
        };
        let pipelines = self
            .pipelines
            .as_mut()
            .ok_or_else(RenderError::missing_frame_data::<Pipelines>)?;
        let depth = any && list.commons.iter().any(|common| common.depth_test);
        let ids = cx.may_have_object_ids(view);
        let out = frame.next()?;
        out.view = Some(index);
        out.viewport = (view.is_overlay() && picture.is_none()).then(|| view.viewport_px());
        out.empty = Some(pipelines.empty);
        out.pixels = None;
        out.pixel_ids = None;
        out.shaded = [None; 2];
        let mut shade = None;
        // Whether settings that wait for their pipelines give shadows to a view that has none.
        let mut shaded_later = false;
        out.list = None;
        if any {
            let first_row = cx.add_cells(index, &list.cells)?;
            self.offsets.clear();
            let mut nothing = 0u32;
            let (map, size) = picture.map_or(([0.0; 4], [0.0; 2]), of_view);
            let lit = list
                .commons
                .iter()
                .fold(None, |all, common| match (all, common.light) {
                    (all, Light::None) => all,
                    (_, Light::Scene) => Some(Light::Scene),
                    (Some(Light::Plane(a)), Light::Plane(b)) => Some(Light::Plane(a.with(b))),
                    (_, light) => Some(light),
                });
            let settings = Light2dSettings::of(cx.settings());
            let lit_from = match (lit, lights.of(index)) {
                (Some(Light::Plane(used)), _) => {
                    let wants = self.lamps.collect(cx, view, picture, used)?;
                    let shadows = Shadow2dSettings::of(cx.settings());
                    let coming = cx.coming_settings().map(Shadow2dSettings::of);
                    shaded_later = coming.is_some_and(|coming| coming.enabled)
                        && !shadows.enabled
                        && (wants && camera.is_some())
                        && self.shades.any(&self.store);
                    let masked = match camera {
                        Some(camera)
                            if wants && shadows.enabled && self.shades.any(&self.store) =>
                        {
                            let all = (&self.store, &mut self.lamps, &mut *pipelines);
                            let of = (view, &camera);
                            let scratch = &mut self.scratch;
                            let made = (&mut out.shade, &mut out.masks);
                            let of_view = (&mut self.shades, &mut self.masks);
                            match shadows_of(cx, of_view, all, scratch, &shadows, of, made) {
                                Err(error)
                                    if error.is_out_of_memory()
                                        || matches!(error, RenderError::LimitExceeded { .. }) =>
                                {
                                    cx.skipped("shadows of 2D lights in a view", 1, error);
                                    None
                                }
                                masked => masked?,
                            }
                        }
                        _ => None,
                    };
                    let row = masked.as_ref().map(|(_, masked)| masked.row);
                    let first = self.lamps.write(cx, &settings, view, row)?;
                    if let Some((ground, masked)) = masked {
                        out.shaded = masked.groups;
                        shade = Some((ground, masked.plan));
                    }
                    first
                }
                (Some(Light::Scene), Some(lights)) => {
                    lamps::write_scene(cx, self.lamps.rows(), view, lights)?
                }
                _ => 0,
            };
            let lamps = &self.lamps;
            let params = |cx: &mut PrepareContext<'_>, common: &Common, row: u32| {
                let mut bytes = [0u8; LIT_PARAMS as usize];
                let mut w = ByteWriter::new(&mut bytes);
                w.f32s(&map);
                w.f32s(&size);
                w.f32s(&[common.luminance]);
                w.u32(first_row.saturating_add(row));
                let mut size = PARAMS as usize;
                if common.light != Light::None {
                    size = LIT_PARAMS as usize;
                    let (mask, everywhere) = match common.light {
                        Light::Plane(mask) => (mask.0, lamps.everywhere(view.layers(), mask)),
                        _ => (0, Vec3::ZERO),
                    };
                    for word in [mask, lit_from, 0, 0] {
                        w.u32(word);
                    }
                    w.f32s(&[everywhere.x, everywhere.y, everywhere.z, 0.0]);
                }
                let bytes = bytes.get(..size).unwrap_or_default();
                Ok::<u32, RenderError>(cx.ring().write(bytes, RingUse::Draw)?.offset)
            };
            for common in &list.commons {
                self.offsets.try_reserve(1).map_err(oom)?;
                self.offsets.push(params(cx, common, 0)?);
            }
            let done = list.sync(cx)?;
            if let Some(old) = done.replaced {
                let _ = cx.device().destroy_buffer(old);
            }
            out.list = list.buffer();
            let buffer = self
                .store
                .records
                .buffer()
                .ok_or_else(RenderError::missing_frame_data::<Store>)?;
            out.records = Some(pipelines.records(cx.device(), buffer)?);
            // An empty one is not brought up to date, so after a lost device it is still of the old one.
            let details = &self.store.details;
            let details = details.buffer().filter(|_| !details.is_empty());
            out.details = match details {
                Some(details) => Some(pipelines.details(cx.device(), [buffer, details])?),
                None => None,
            };
            if shaded_later {
                pipelines.prepare_masks(cx, self.store.looks())?;
            }
            out.draws.try_reserve(list.runs.len()).map_err(oom)?;
            // Whether something of the picture is there that others can multiply.
            let mut below = false;
            for run in &list.runs {
                let (Some(look), Some(common), Some(&params_of_all)) = (
                    self.store.look(run.look),
                    list.commons.get(run.common as usize),
                    self.offsets.get(run.common as usize),
                ) else {
                    continue;
                };
                let test = match (depth, common.depth_test) {
                    (false, _) => Depth::None,
                    (true, false) => Depth::Always,
                    (true, true) => Depth::Test,
                };
                let lit = match common.light {
                    Light::None => Lit::No,
                    Light::Plane(_) if shade.is_some() => Lit::Shadowed,
                    Light::Plane(_) => Lit::Plane,
                    Light::Scene => Lit::Scene,
                };
                if shaded_later && lit == Lit::Plane {
                    pipelines.prepare_shaded(cx, format, look, test)?;
                }
                // One that could not be made was reported.
                let Some(pipeline) = pipelines.draws(cx, Some(format), look, test, lit)? else {
                    continue;
                };
                let ids = if ids {
                    pipelines.draws(cx, None, look, test, Lit::No)?
                } else {
                    None
                };
                let mut image = |lit| pipelines.image(cx, &self.store, look, view.target(), lit);
                let Some(image_of) = image(lit != Lit::No)? else {
                    continue;
                };
                let ids_image = if ids.is_some() && lit != Lit::No {
                    image(false)?.unwrap_or(image_of)
                } else {
                    image_of
                };
                // The entries of a tile map have the map where others have the row of their cell.
                let params = match look.family {
                    Family::Tiles => params(cx, common, run.row)?,
                    _ => params_of_all,
                };
                if look.mix != store::Mix::Multiply {
                    below = true;
                } else if !below && picture.is_some() && view.is_overlay() {
                    nothing = nothing.saturating_add(run.count);
                }
                out.draws.push(Draw {
                    pipeline,
                    ids,
                    details: look.family != Family::Sprite,
                    shaded: lit == Lit::Shadowed,
                    image: image_of,
                    ids_image,
                    params,
                    first: run.first,
                    count: run.count,
                });
                // The draw stream, without handles.
                let mut key = [0u8; 24];
                let mut w = ByteWriter::new(&mut key);
                let texture = look.texture.map_or(u64::MAX, |id| id.raw().to_bits());
                w.put(&texture.to_le_bytes());
                w.u32(look.mix as u32 | (look.family as u32) << 8 | look.map << 16);
                w.u32(run.common);
                w.u32(run.first);
                w.u32(run.count);
                cx.capture(&key);
            }
            let what = "the overlay of a pixel-perfect camera is a picture with nothing behind it";
            let error = RenderError::invalid("sprite", what);
            cx.skipped("sprites that multiply", nothing, error);
            let draws = u32::try_from(out.draws.len()).unwrap_or(u32::MAX);
            let counters = cx.counters();
            counters.sprites = counters.sprites.saturating_add(list.sprites);
            counters.instances = counters.instances.saturating_add(list.count);
            counters.draws = counters.draws.saturating_add(draws);
            let triangles = u64::from(list.count).saturating_mul(2);
            counters.triangles = counters.triangles.saturating_add(triangles);
        }
        if let Some(picture) = picture
            && (any || clear.is_some())
        {
            // The output is as large as the target, everything else as the view.
            let [x, y, ..] = view.viewport_px();
            let corner = if view.is_overlay() { (x, y) } else { (0, 0) };
            if let Some(pipeline) = pipelines.pixels(cx, (Some(format), view.is_overlay()))? {
                out.pixels = pixels(cx, pipeline, picture, corner, view.extent())?;
            }
            if ids
                && any
                && let Some(pipeline) = pipelines.pixels(cx, (None, false))?
            {
                out.pixel_ids = pixels(cx, pipeline, picture, (0, 0), view.extent())?;
            }
        }
        self.plans.try_reserve(1).map_err(oom)?;
        self.plans.push(Plan {
            view: index,
            clear,
            picture,
            format,
            any,
            depth,
            shade,
        });
        Ok(())
    }

    fn prepare_views(
        &mut self,
        cx: &mut PrepareContext<'_>,
        frame: &mut SpriteFrame,
        lights: &SceneLights,
    ) -> Result<(), RenderError> {
        self.store.update(cx)?;
        self.store.sync_maps(cx)?;
        let spans = self.store.spans.iter();
        let dark = spans.filter(|span| !self.store.layer(span.layer).has_light());
        let dark = u32::try_from(dark.count()).unwrap_or(u32::MAX);
        let error = RenderError::invalid("layer", "its luminance is negative or not finite");
        cx.skipped("2D layers", dark, error);
        self.add_views(cx)?;
        let settings = Light2dSettings::of(cx.settings());
        self.lamps.update(cx, &settings)?;
        self.plans.clear();
        let views = cx.views().len();
        while self.lists.len() < views {
            self.lists.try_reserve(1).map_err(oom)?;
            self.lists.push(ViewList::new()?);
        }
        for list in self.lists.drain(views..) {
            if let Some(buffer) = list.buffer() {
                let _ = cx.device().destroy_buffer(buffer);
            }
        }
        let settings = Shadow2dSettings::of(cx.settings());
        if self.shadowed.replace(settings) != Some(settings) {
            self.lamps.forget_shadows();
        }
        let shadows = settings.enabled;
        let before = cx.submitted_frames();
        self.shades.begin(cx.device(), before, views, shadows);
        let masks = if shadows { views } else { 0 };
        self.masks.begin(cx.device(), before, masks);
        if !self.store.records.is_empty() {
            let done = cx.sync_resident(&mut self.store.records)?;
            if let Some(old) = done.replaced {
                let _ = cx.device().destroy_buffer(old);
            }
        }
        if !self.store.details.is_empty() {
            let done = cx.sync_resident(&mut self.store.details)?;
            if let Some(old) = done.replaced {
                let _ = cx.device().destroy_buffer(old);
            }
        }
        for index in 0..views {
            let view = cx.views().get(index).filter(|view| !view.is_capture());
            let Some(&view) = view else {
                continue;
            };
            self.prepare_view(cx, frame, &view, lights)?;
        }
        if let Some(pipelines) = &mut self.pipelines {
            pipelines.end_frame(cx.device());
        }
        Ok(())
    }
}

/// What stops light in a view, and the mask of the lamps that have shadows in it. `None` where nothing does, or where
/// something of it could not be made.
fn shadows_of(
    cx: &mut PrepareContext<'_>,
    (shades, masks): (&mut Shades, &mut Masks),
    (store, lamps, pipelines): (&Store, &mut Lamps, &mut Pipelines),
    scratch: &mut visible::Scratch,
    settings: &Shadow2dSettings,
    of: (&ViewDesc, &CameraView),
    (shade, mask): (&mut ShadeDraws, &mut MaskDraws),
) -> Result<Option<(ShadePlan, masks::Masked)>, RenderError> {
    let all = (store, &*lamps, &mut *pipelines);
    let Some(ground) = shades.update(cx, all, scratch, settings, of, shade)? else {
        return Ok(None);
    };
    let (view, _) = of;
    if ground.made {
        masks.stale(view.index());
    }
    let masked = || {
        let Some((asks, paper)) = lamps.choose(cx, settings, view)? else {
            return Ok(None);
        };
        let of = (&ground, &paper);
        let all = (store, pipelines);
        masks.update(cx, all, (settings, view.index()), of, asks, mask)
    };
    let masked = masked();
    if ground.made && !matches!(masked, Ok(Some(_))) {
        shades.left_out(view.index());
    }
    Ok(masked?.map(|masked| (ground.plan, masked)))
}

/// From the pixels of a view to those of its picture, and the size of that: `Layer` in the shader.
fn of_view(picture: Picture) -> ([f32; 4], [f32; 2]) {
    let scale = 1.0 / picture.scale as f32;
    let (x, y) = picture.origin;
    (
        [scale, scale, -(x as f32) * scale, -(y as f32) * scale],
        [picture.size.0 as f32, picture.size.1 as f32],
    )
}

/// How the picture of a pixel-perfect camera gets into a view with this upper left corner and size;
/// `None` when it is outside of it.
fn pixels(
    cx: &mut PrepareContext<'_>,
    pipeline: RenderPipeline,
    picture: Picture,
    (x, y): (u32, u32),
    (width, height): (u32, u32),
) -> Result<Option<PixelDraw>, RenderError> {
    let signed = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
    let along = |start: u32, room: u32, origin: i32, own: u32| {
        let from = signed(start).saturating_add(origin);
        let long = signed(own.saturating_mul(picture.scale));
        let first = from.max(signed(start));
        let end = from
            .saturating_add(long)
            .min(signed(start.saturating_add(room)));
        let long = u32::try_from(end.saturating_sub(first)).unwrap_or(0);
        (from, u32::try_from(first).unwrap_or(0), long)
    };
    let (left, sx, sw) = along(x, width, picture.origin.0, picture.size.0);
    let (top, sy, sh) = along(y, height, picture.origin.1, picture.size.1);
    if sw == 0 || sh == 0 {
        return Ok(None);
    }
    let mut bytes = [0u8; PIXELS as usize];
    let mut w = ByteWriter::new(&mut bytes);
    for value in [
        left,
        top,
        signed(picture.size.0),
        signed(picture.size.1),
        signed(picture.scale),
    ] {
        w.put(&value.to_le_bytes());
    }
    let params = cx.ring().write(&bytes, RingUse::Draw)?.offset;
    Ok(Some(PixelDraw {
        pipeline,
        params,
        scissor: [sx, sy, sw, sh],
    }))
}

impl RenderFeature for Scene2d {
    fn name(&self) -> &'static str {
        "2d"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        // After a lost device everything here is new; the sprites and the lists go up again by
        // themselves.
        self.shades.forget();
        self.masks.forget();
        self.shadowed = None;
        self.pipelines = Some(Pipelines::new(cx, self.prewarmed_lights)?);
        Ok(())
    }

    fn validate_settings(&self, settings: &RenderSettings) -> Result<(), RenderError> {
        Light2dSettings::of(settings).validate()?;
        Shadow2dSettings::of(settings).validate()
    }

    fn make_room(&mut self, device: &mut Device) {
        // All of it goes, whatever came to the device.
        self.shades.begin(device, 0, 0, false);
        self.masks.begin(device, 0, 0);
        self.shadowed = None;
    }

    fn quality(&self, level: QualityLevel, _: &Limits, settings: &mut RenderSettings) {
        let medium = Shadow2dSettings::default();
        let (max_lights, field_size, rays, mask_size, mask_pixels) = match level {
            QualityLevel::Low => (4, 512, 512, 1024, 3),
            QualityLevel::Medium => (
                medium.max_lights,
                medium.field_size,
                medium.rays,
                medium.mask_size,
                medium.mask_pixels,
            ),
            QualityLevel::High => (16, 1024, 2048, 4096, 2),
            QualityLevel::Ultra => (32, 2048, 4096, 4096, 1),
        };
        settings.set(Shadow2dSettings {
            max_lights,
            field_size,
            rays,
            mask_size,
            mask_pixels,
            ..medium
        });
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let ids = cx.ids().clone();
        self.store.begin_frame();
        let (mut late, mut result) = (Late::default(), Ok(()));
        for command in cx.commands::<Command2d>() {
            // One that fails is no reason to lose the others.
            result = result.and(self.take(command, &ids, &mut late));
        }
        self.store.end_frame();
        if late.misfits > 0 {
            cx.warn(format!(
                "{} changes of tiles do not fit into their maps",
                late.misfits
            ));
        }
        let error = RenderError::invalid("2D occluder", "its place is not finite");
        cx.skipped("2D occluders", late.broken, error);
        cx.stale_ids(SpriteId::KIND, late.sprites);
        cx.stale_ids(Camera2dId::KIND, late.cameras);
        cx.stale_ids(Light2dId::KIND, late.lights);
        cx.stale_ids(Occluder2dId::KIND, late.occluders);
        if cx.is_active() && self.store.wants_scene_lights() {
            let mut lights = cx.table().take::<SceneLights>();
            lights.ask();
            cx.table().put(lights);
        }
        result
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let _scope = cx.profile("sprites");
        let mut frame = cx.table().take::<SpriteFrame>();
        frame.used = 0;
        let lights = cx.table().take::<SceneLights>();
        let result = self.prepare_views(cx, &mut frame, &lights);
        cx.table().put(lights);
        cx.table().put(frame);
        result
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let index = view.index();
        let Some(plan) = self.plans.iter().find(|plan| plan.view == index).copied() else {
            return Ok(());
        };
        let over = view.is_overlay();
        let target = if over {
            graph.slot::<Output>()?
        } else {
            graph.slot::<SceneColor>()?
        };
        let load = if !over && target.version() == 0 {
            ColorLoad::Clear(plan.clear.unwrap_or(LinearRgba::TRANSPARENT))
        } else {
            ColorLoad::Load
        };
        let layouts = self
            .pipelines
            .as_ref()
            .ok_or_else(RenderError::missing_frame_data::<Pipelines>)?
            .picture_layouts;
        let shade = plan.shade.map(|(shade, mask)| {
            let stops = shades::build(graph, index, &shade);
            masks::build(graph, index, &mask, stops)
        });
        let depth = plan.depth.then(|| graph.slot::<SceneDepth>()).transpose()?;
        let drawn = match plan.picture {
            None => {
                let mut pass = graph.raster_pass("sprites");
                let drawn = pass.write_color(target, load);
                if let Some(depth) = depth {
                    pass.read_depth(depth);
                }
                if let Some(shade) = shade {
                    pass.sample(shade);
                }
                pass.record(move |ctx, rp| record(ctx, rp, index, false));
                drawn
            }
            Some(picture) => {
                let (width, height) = picture.size;
                let desc = TextureDesc::new(width, height, plan.format);
                let own = graph.create_texture("sprite picture", desc);
                let mut pass = graph.raster_pass("sprites");
                let clear = plan.clear.unwrap_or(LinearRgba::TRANSPARENT);
                let own = pass.write_color(own, ColorLoad::Clear(clear));
                if let Some(shade) = shade {
                    pass.sample(shade);
                }
                pass.record(move |ctx, rp| record(ctx, rp, index, false));
                pixel_pass(
                    graph,
                    "sprite pixels",
                    (own, target),
                    load,
                    (index, layouts, false),
                )
            }
        };
        if over {
            graph.set_slot::<Output>(drawn);
        } else {
            graph.set_slot::<SceneColor>(drawn);
        }
        let Ok(ids) = graph.slot::<SceneObjectIds>() else {
            return Ok(());
        };
        if !plan.any {
            return Ok(());
        }
        let load = if ids.version() == 0 {
            ColorLoad::Clear(LinearRgba::TRANSPARENT)
        } else {
            ColorLoad::Load
        };
        let ids = match plan.picture {
            None => {
                let mut pass = graph.raster_pass("sprite ids");
                let ids = pass.write_color(ids, load);
                if let Some(depth) = depth {
                    pass.read_depth(depth);
                }
                pass.record(move |ctx, rp| record(ctx, rp, index, true));
                ids
            }
            Some(picture) => {
                let (width, height) = picture.size;
                let desc = TextureDesc::new(width, height, OBJECT_ID_FORMAT);
                let own = graph.create_texture("sprite picture ids", desc);
                let mut pass = graph.raster_pass("sprite ids");
                let own = pass.write_color(own, ColorLoad::Clear(LinearRgba::TRANSPARENT));
                pass.record(move |ctx, rp| record(ctx, rp, index, true));
                pixel_pass(
                    graph,
                    "sprite pixel ids",
                    (own, ids),
                    load,
                    (index, layouts, true),
                )
            }
        };
        graph.set_slot::<SceneObjectIds>(ids);
        Ok(())
    }
}

/// Brings a picture onto its target.
fn pixel_pass(
    graph: &mut RenderGraphBuilder,
    name: &'static str,
    (picture, target): (GraphTexture, GraphTexture),
    load: ColorLoad,
    (index, [colors, numbers], ids): (
        ViewIndex,
        [pragma_renderer_core::pragma_rhi::BindGroupLayout; 2],
        bool,
    ),
) -> GraphTexture {
    let mut pass = graph.raster_pass(name);
    let (layout, binding) = if ids { (numbers, 1) } else { (colors, 0) };
    let group = pass.bind_group(layout, &[(binding, GraphBinding::Texture(picture))]);
    let target = pass.write_color(target, load);
    pass.record(move |ctx, rp| {
        let view = ctx.data::<SpriteFrame>()?.view(index)?;
        let pixels = if ids { view.pixel_ids } else { view.pixels };
        let (Some(pixels), Some(empty)) = (pixels, view.empty) else {
            return Ok(());
        };
        let (view_group, offset) = ctx.view_bind_group();
        let [x, y, width, height] = pixels.scissor;
        rp.set_scissor_rect(x, y, width, height);
        let mut state = DrawState::new(ctx);
        state.pipeline(rp, pixels.pipeline);
        state.bind_group(rp, 0, view_group, &[offset]);
        state.bind_group(rp, 1, ctx.bind_group(group)?, &[]);
        state.bind_group(rp, 2, empty, &[]);
        state.bind_group(rp, 3, ctx.draw_bind_group(), &[pixels.params]);
        rp.draw(0..3, 0..1);
        Ok(())
    });
    target
}

/// Draws the sprites of a view, or their object ids.
fn record(
    ctx: &PassContext<'_>,
    rp: &mut RenderPass<'_>,
    index: ViewIndex,
    ids: bool,
) -> Result<(), RenderError> {
    let view = ctx.data::<SpriteFrame>()?.view(index)?;
    let (Some(list), Some(records)) = (view.list, view.records) else {
        // A background without sprites.
        return Ok(());
    };
    if let Some([x, y, width, height]) = view.viewport.filter(|_| !ids) {
        rp.set_viewport(x as f32, y as f32, width as f32, height as f32, 0.0, 1.0);
        rp.set_scissor_rect(x, y, width, height);
    }
    let (view_group, offset) = ctx.view_bind_group();
    let mut state = DrawState::new(ctx);
    state.bind_group(rp, 0, view_group, &[offset]);
    state.vertex_buffer(rp, list, 0, None);
    for draw in &view.draws {
        let Some(pipeline) = (if ids { draw.ids } else { Some(draw.pipeline) }) else {
            continue;
        };
        // Kinds with details bind no objects of the 3D scene: a stage may have four storage buffers.
        let (group, data) = if draw.details {
            (view.details, ctx.draw_data_bind_group())
        } else {
            (Some(records), ctx.draw_bind_group())
        };
        let [plain, with_details] = view.shaded;
        let group = match (draw.shaded && !ids, draw.details) {
            (false, _) => group,
            (true, false) => plain,
            (true, true) => with_details,
        };
        let Some(group) = group else {
            continue;
        };
        state.pipeline(rp, pipeline);
        state.bind_group(rp, 1, group, &[]);
        state.bind_group(rp, 2, if ids { draw.ids_image } else { draw.image }, &[]);
        state.bind_group(rp, 3, data, &[draw.params]);
        rp.draw(0..4, draw.first..draw.first.saturating_add(draw.count));
    }
    Ok(())
}
