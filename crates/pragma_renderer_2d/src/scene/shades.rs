//! What stops light in 2D, and for each view a picture of the distance to it (DECISIONS.md #206).
//!
//! The picture lies in the plane of the camera's spatial frame, along its axes, and shows more than the view. It is
//! made again when something in it changed, or when the view comes near to its border.

use pragma_math::{DVec2, DVec3, Mat4, Quat, Vec2, Vec3, scalar};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, Buffer, Device, Extent3d, RenderPipeline, Texture, TextureDescriptor, TextureFormat,
    TextureUsages, TextureView, TextureViewDescriptor,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, DrawState, FrameVolume, GraphBinding, GraphTexture, IdTable,
    ImportedTexture, LinearRgba, OffscreenView, PassContext, PrepareContext, RenderError,
    RenderGraphBuilder, RenderLayers, RingUse, SpatialFrameId, TextureDesc, ViewDesc, ViewIndex,
};

use super::kinds::Family;
use super::lamps::Lamps;
use super::oom;
use super::pipelines::{Depth, FieldLayouts, FieldPass, Lit, Pipelines};
use super::record::PARAMS;
use super::store::Store;
use super::visible::{Scratch, ViewList, sees_casters};
use super::{CameraView, Draw, SpriteFrame};
use crate::occluder::Hash;
use crate::{Occluder2d, Occluder2dId, Shadow2dSettings, SpriteTransform};

/// Of the alpha of what stops light, of the points of its edges, and of the distances.
pub(super) const COVER: TextureFormat = TextureFormat::Rgba8Unorm;
pub(super) const EDGES: TextureFormat = TextureFormat::R32Uint;
pub(super) const FIELD: TextureFormat = TextureFormat::R16Float;
const USAGE: TextureUsages = TextureUsages::RENDER_ATTACHMENT.union(TextureUsages::TEXTURE_BINDING);
/// `COVER` has so many texels for one of the field, to each side.
const FINER: u32 = 2;
/// The most jumps: 2048 is 2^11.
const JUMPS: usize = 11;
/// Units of a texel are powers of 2^(1/4): a slow zoom does not make the field again in each frame, and where the
/// camera moves the texels stay where they were.
const ZOOMS: f64 = 4.0;
/// The sides are multiples of this.
const TILE: u32 = 32;
/// Bytes of a triangle in the ring: two rows of `pragma/occluder2d.slang`.
const TRIANGLE: u32 = 32;

/// The names of the passes: each has its own.
const FLOODS: [&str; JUMPS] = [
    "2d flood 1",
    "2d flood 2",
    "2d flood 3",
    "2d flood 4",
    "2d flood 5",
    "2d flood 6",
    "2d flood 7",
    "2d flood 8",
    "2d flood 9",
    "2d flood 10",
    "2d flood 11",
];

/// The occluders of the program, and the fields of all views.
#[derive(Debug, Default)]
pub(super) struct Shades {
    occluders: IdTable<Occluder2dId, Occluder2d>,
    /// Counts their changes.
    revision: u64,
    /// By the index of the view.
    views: Vec<Field>,
    /// The triangles of occluders in a view.
    corners: Vec<[f32; 8]>,
    /// Textures that something refers to until later.
    old: Vec<(Texture, TextureView)>,
}

#[derive(Debug, Clone, Copy)]
struct OnDevice {
    texture: Texture,
    view: TextureView,
    size: (u32, u32),
}

/// Where a field lies: in the plane of a spatial frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    frame: Option<SpatialFrameId>,
    centre: DVec2,
    /// Units of a texel.
    unit: f64,
    size: (u32, u32),
    /// The setting that it was made for.
    wanted: u32,
}

/// What a field was made of.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    area: Area,
    view_layers: RenderLayers,
    layers: u64,
    casts: u64,
    /// Which sprites are in it, and where their spatial frames are.
    sprites: u64,
    occluders: u64,
    /// Of the textures.
    looks: u64,
}

#[derive(Debug, Default)]
struct Field {
    area: Option<Area>,
    key: Option<Key>,
    /// The counts of the poses of all frames and of the occluders for which `key` was right.
    poses: u64,
    revision: u64,
    /// The frames that went to the device before it was made.
    submitted: Option<u64>,
    /// Whether nothing stops light in it.
    empty: bool,
    list: Option<ViewList>,
    on_device: Option<OnDevice>,
    groups: Option<Groups>,
}

/// Group 1 of the shaders with shadows: over the records, and over the details too.
#[derive(Debug, Clone, Copy)]
struct Groups {
    of: (Buffer, Option<Buffer>, TextureView),
    groups: [Option<BindGroup>; 2],
}

/// What the lit shaders need of a field: `Shaded` in `pragma/light2d.slang`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ground {
    pub(super) rows: [[f32; 4]; 3],
    pub(super) groups: [Option<BindGroup>; 2],
    pub(super) plan: ShadePlan,
}

/// What the passes of a view do about it.
#[derive(Debug, Clone, Copy)]
pub(super) struct ShadePlan {
    view: TextureView,
    size: (u32, u32),
    /// How many jumps make it again; 0: it is as it was.
    jumps: usize,
    layouts: FieldLayouts,
}

/// The data of the passes that make a field.
#[derive(Debug, Default)]
pub(super) struct ShadeDraws {
    view: Option<OffscreenView>,
    draws: Vec<Draw>,
    list: Option<Buffer>,
    records: Option<BindGroup>,
    details: Option<BindGroup>,
    empty: Option<BindGroup>,
    /// The parameters and how many corners.
    triangles: Option<(RenderPipeline, u32, u32)>,
    pipelines: [Option<RenderPipeline>; 3],
    /// Of each jump.
    floods: [u32; JUMPS],
}

fn rotated(v: DVec2, radians: f32) -> DVec2 {
    let (sin, cos) = scalar::sin_cos(radians);
    let (sin, cos) = (f64::from(sin), f64::from(cos));
    DVec2::new(cos * v.x - sin * v.y, sin * v.x + cos * v.y)
}

/// A length in texels of a field, in whole tiles.
fn texels(length: f64) -> u32 {
    // A number that is too large ends at the largest one there is.
    let tiles = (length / f64::from(TILE)).ceil().clamp(1.0, 4096.0) as u32;
    tiles.saturating_mul(TILE)
}

impl Area {
    /// Half of what the view sees, along the axes of its frame.
    fn seen(view: &ViewDesc, rotation: f32) -> Option<DVec2> {
        let p = view.projection();
        let half = DVec2::new(1.0 / f64::from(p.x_axis.x), 1.0 / f64::from(p.y_axis.y));
        let turned = |x: f64, y: f64| rotated(half * DVec2::new(x, y), rotation).abs();
        let all = turned(1.0, 1.0).max(turned(1.0, -1.0));
        (all.is_finite() && all.min_element() > 0.0).then_some(all)
    }

    /// The one for a view that sees `half` around `at`.
    fn of(at: DVec2, half: DVec2, camera: &CameraView, settings: &Shadow2dSettings) -> Self {
        let margin = half.max_element() * 2.0 * f64::from(settings.margin);
        let whole = (half + DVec2::splat(margin)) * 2.0;
        // Room for the tiles, and for what the snapped middle moves.
        let long = f64::from(settings.field_size.saturating_sub(TILE).max(TILE));
        let step = (whole.max_element() / long).log2() * ZOOMS;
        let unit = (step.ceil() / ZOOMS).exp2();
        Self {
            frame: camera.frame,
            centre: (at / unit).round() * unit,
            unit,
            size: (texels(whole.x / unit), texels(whole.y / unit)),
            wanted: settings.field_size,
        }
    }

    /// Whether it still does for a view: it shows it with half of the margin, and not too coarsely.
    fn does(&self, at: DVec2, half: DVec2, ideal: &Self) -> bool {
        let margin = (ideal.half() - half) * 0.5;
        let reach = (at - self.centre).abs() + half + margin.max(DVec2::ZERO);
        let zoom = self.unit / ideal.unit;
        self.frame == ideal.frame
            && self.wanted == ideal.wanted
            && reach.cmple(self.half()).all()
            && (0.7..1.3).contains(&zoom)
    }

    fn half(&self) -> DVec2 {
        let (width, height) = self.size;
        DVec2::new(f64::from(width), f64::from(height)) * self.unit * 0.5
    }

    /// As the view of a camera: the shaders of the sprites draw into it.
    fn view(&self, of: &ViewDesc, camera: &CameraView, pose: (DVec3, Quat)) -> ViewDesc {
        let half = self.half();
        let mut projection = Mat4::IDENTITY;
        projection.x_axis.x = (1.0 / half.x) as f32;
        projection.y_axis.y = (1.0 / half.y) as f32;
        // As that of a 2D camera: heights do not count.
        projection.z_axis.z = 1.0e-12;
        projection.w_axis.z = 0.5;
        let (width, height) = self.size;
        let view = ViewDesc::new(of.target(), pose.0, pose.1, projection)
            .with_layers(of.layers())
            .with_pixels(width.saturating_mul(FINER), height.saturating_mul(FINER));
        match camera.frame {
            Some(frame) => view.with_place(frame, DVec3::new(self.centre.x, self.centre.y, 0.0)),
            None => view,
        }
    }

    /// From the axes of a view to texels.
    fn rows(&self, at: DVec2, rotation: f32, settings: &Shadow2dSettings) -> [[f32; 4]; 3] {
        let right = rotated(DVec2::X, rotation) / self.unit;
        let up = rotated(DVec2::Y, rotation) / self.unit;
        let off = (at - self.centre) / self.unit;
        let (width, height) = (f64::from(self.size.0), f64::from(self.size.1));
        // Down in the texture.
        [
            [right.x as f32, up.x as f32, -right.y as f32, -up.y as f32],
            [
                (off.x + width * 0.5) as f32,
                (height * 0.5 - off.y) as f32,
                (1.0 / width) as f32,
                (1.0 / height) as f32,
            ],
            [(1.0 / self.unit) as f32, settings.steps as f32, 0.0, 0.0],
        ]
    }

    fn jumps(&self) -> usize {
        let long = self.size.0.max(self.size.1);
        (long.next_power_of_two().trailing_zeros() as usize).clamp(1, JUMPS)
    }
}

impl Shades {
    pub(super) fn set(
        &mut self,
        id: Occluder2dId,
        occluder: Occluder2d,
    ) -> Result<(), RenderError> {
        if self.occluders.get(id) != Some(&occluder) {
            self.occluders.insert(id, occluder)?;
            self.revision = self.revision.wrapping_add(1);
        }
        Ok(())
    }

    /// `false` when there is no such occluder.
    pub(super) fn set_transform(&mut self, id: Occluder2dId, transform: SpriteTransform) -> bool {
        let Some(occluder) = self.occluders.get_mut(id) else {
            return false;
        };
        if occluder.transform != transform {
            occluder.transform = transform;
            self.revision = self.revision.wrapping_add(1);
        }
        true
    }

    /// `false` when there is no such occluder.
    pub(super) fn remove(&mut self, id: Occluder2dId) -> bool {
        let found = self.occluders.remove(id).is_some();
        self.revision = self.revision.wrapping_add(u64::from(found));
        found
    }

    /// The device is another one: nothing is there any more.
    pub(super) fn forget(&mut self) {
        self.old.clear();
        for field in &mut self.views {
            field.on_device = None;
            field.groups = None;
            field.key = None;
        }
    }

    /// Before the views of a frame: gives back what is not needed any more.
    pub(super) fn begin(&mut self, device: &mut Device, views: usize, enabled: bool) {
        let keep = if enabled { views } else { 0 };
        while self.views.len() > keep {
            if let Some(mut field) = self.views.pop() {
                field.release(device, &mut self.old);
                if let Some(buffer) = field.list.as_ref().and_then(ViewList::buffer) {
                    let _ = device.destroy_buffer(buffer);
                }
            }
        }
        self.old.retain(|(texture, view)| {
            let _ = device.destroy_texture_view(*view);
            device.destroy_texture(*texture).is_err()
        });
    }

    /// Whether anything may stop light.
    pub(super) fn any(&self, store: &Store) -> bool {
        store.may_cast || !self.occluders.is_empty()
    }

    /// The field of a view, and what is to be drawn for it in this frame. `None` when nothing stops light.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update(
        &mut self,
        cx: &mut PrepareContext<'_>,
        (store, lamps, pipelines): (&Store, &Lamps, &mut Pipelines),
        scratch: &mut Scratch,
        settings: &Shadow2dSettings,
        (view, camera): (&ViewDesc, &CameraView),
        out: &mut ShadeDraws,
    ) -> Result<Option<Ground>, RenderError> {
        let index = view.index().0 as usize;
        while self.views.len() <= index {
            self.views.try_reserve(1).map_err(oom)?;
            self.views.push(Field::default());
        }
        let (Some(half), Some(pose)) = (
            Area::seen(view, camera.rotation),
            cx.frame_pose(camera.frame),
        ) else {
            return Ok(None);
        };
        let Some(field) = self.views.get_mut(index) else {
            return Ok(None);
        };
        let at = camera.place;
        let ideal = Area::of(at, half, camera, settings);
        let area = match field.area {
            Some(area) if area.does(at, half, &ideal) => area,
            _ => ideal,
        };
        field.area = Some(area);
        let place = pose.transform_point3(DVec3::new(area.centre.x, area.centre.y, 0.0));
        let own = area.view(view, camera, (place, pose.rotation.as_quat()));
        if field.submitted.take() == Some(cx.submitted_frames()) {
            // The frame that should have made it did not go to the device.
            field.key = None;
        }
        let list = match &mut field.list {
            Some(list) => list,
            None => field.list.insert(ViewList::new()?),
        };
        let poses = cx.poses_revision();
        let still = std::mem::replace(&mut field.poses, poses) == poses;
        let old = field.key.filter(|key| {
            key.area == area
                && key.view_layers == view.layers()
                && key.layers == store.layers_revision
        });
        let (casts, sprites) = match old.filter(|key| !sees_casters(cx, store, &own, key.casts)) {
            // As it was, but for what is not in it.
            Some(key) if still => (key.casts, key.sprites),
            found => {
                let limits = *cx.device().limits();
                list.casters(cx, (store, lamps), scratch, own, &limits)?;
                // Of something else when what is in it changed.
                let casts = found.map_or(store.casts, |key| key.casts);
                (casts, places(cx, &own, list, area.unit))
            }
        };
        let occluders = match old {
            Some(key) if still && field.revision == self.revision => key.occluders,
            _ => occluders_in(cx, &own, &self.occluders, area.unit),
        };
        field.revision = self.revision;
        let mut now = Key {
            area,
            view_layers: view.layers(),
            layers: store.layers_revision,
            casts,
            sprites,
            occluders,
            looks: looks(cx, store, list),
        };
        let same = old == Some(now);
        now.casts = store.casts;
        // Until all of it went well.
        field.key = None;
        if !same {
            let triangles = triangles(cx, &own, &self.occluders, &mut self.corners)?;
            field.empty = list.count == 0 && triangles.is_none();
            if !field.empty {
                field.fit(cx.device(), area.size, &mut self.old)?;
                let Some(list) = &mut field.list else {
                    return Ok(None);
                };
                if !draw(cx, (store, pipelines), list, (&own, area), triangles, out)? {
                    // A pipeline is missing, which was reported.
                    return Ok(None);
                }
                field.submitted = Some(cx.submitted_frames());
                let draws = u32::try_from(out.draws.len()).unwrap_or(u32::MAX);
                let draws = draws.saturating_add(triangles.is_some().into());
                let counts = &mut cx.counters().shadows;
                counts.drawn = counts.drawn.saturating_add(1);
                counts.draws = counts.draws.saturating_add(draws);
                counts.instances = counts.instances.saturating_add(list.count);
            }
        }
        field.key = Some(now);
        let Some(on_device) = field.on_device.filter(|_| !field.empty) else {
            return Ok(None);
        };
        let counts = &mut cx.counters().shadows;
        counts.views = counts.views.saturating_add(1);
        let groups = field.groups(cx.device(), store, pipelines, on_device.view)?;
        Ok(Some(Ground {
            rows: area.rows(at, camera.rotation, settings),
            groups,
            plan: ShadePlan {
                view: on_device.view,
                size: area.size,
                jumps: if same { 0 } else { area.jumps() },
                layouts: pipelines.fields,
            },
        }))
    }
}

impl Field {
    fn release(&mut self, device: &mut Device, old: &mut Vec<(Texture, TextureView)>) {
        if let Some(groups) = self.groups.take() {
            for group in groups.groups.into_iter().flatten() {
                let _ = device.destroy_bind_group(group);
            }
        }
        if let Some(on_device) = self.on_device.take() {
            old.push((on_device.texture, on_device.view));
        }
        self.key = None;
    }

    /// Has a texture of this size.
    fn fit(
        &mut self,
        device: &mut Device,
        size: (u32, u32),
        old: &mut Vec<(Texture, TextureView)>,
    ) -> Result<(), RenderError> {
        if self.on_device.is_some_and(|now| now.size == size) {
            return Ok(());
        }
        old.try_reserve(1).map_err(oom)?;
        self.release(device, old);
        let most = device.limits().max_texture_dimension_2d;
        let long = size.0.max(size.1).saturating_mul(FINER);
        if long > most {
            return Err(RenderError::limit_exceeded(
                "max_texture_dimension_2d for the shadows of 2D lights",
                u64::from(long),
                u64::from(most),
            ));
        }
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("2d distances"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            format: FIELD,
            usage: USAGE,
            ..TextureDescriptor::default()
        })?;
        match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
            Ok(view) => {
                self.on_device = Some(OnDevice {
                    texture,
                    view,
                    size,
                });
                Ok(())
            }
            Err(error) => {
                let _ = device.destroy_texture(texture);
                Err(error.into())
            }
        }
    }

    fn groups(
        &mut self,
        device: &mut Device,
        store: &Store,
        pipelines: &Pipelines,
        view: TextureView,
    ) -> Result<[Option<BindGroup>; 2], RenderError> {
        let Some(records) = store.records.buffer() else {
            return Ok([None; 2]);
        };
        let details = &store.details;
        let details = details.buffer().filter(|_| !details.is_empty());
        let of = (records, details, view);
        if let Some(groups) = &self.groups
            && groups.of == of
        {
            return Ok(groups.groups);
        }
        if let Some(old) = self.groups.take() {
            for group in old.groups.into_iter().flatten() {
                let _ = device.destroy_bind_group(group);
            }
        }
        let first = pipelines.shaded(device, (records, None, view))?;
        let second = match details {
            Some(_) => Some(pipelines.shaded(device, of)?),
            None => None,
        };
        let groups = [Some(first), second];
        self.groups = Some(Groups { of, groups });
        Ok(groups)
    }
}

/// Adds where a point of a spatial frame and its axis are in a view, to an eighth of a texel.
fn add_place(hash: &mut Hash, view: &ViewDesc, unit: f64, space: Option<&FrameVolume>, at: DVec3) {
    let Some(space) = space else {
        hash.add(1);
        return;
    };
    let back = view.rotation().conjugate();
    let at = back.mul_vec3(space.relative(at)) * (8.0 / unit) as f32;
    let right = back.mul_vec3(space.direction(Vec3::X)) * 16384.0;
    for number in [at.x, at.y, right.x, right.y] {
        // A whole number; no -0.
        hash.add(u64::from((scalar::round(number) + 0.0).to_bits()));
    }
}

/// Which sprites are in a list, and where their spatial frames are.
fn places(cx: &PrepareContext<'_>, view: &ViewDesc, list: &ViewList, unit: f64) -> u64 {
    let mut hash = Hash::new();
    list.hash(&mut hash);
    let volume = cx.view_volume(view);
    for cell in &list.cells {
        if let Some((frame, centre)) = cx.cell_place(*cell) {
            let space = cx.volume_in(&volume, frame);
            add_place(&mut hash, view, unit, space.as_ref(), centre);
        }
    }
    hash.0
}

/// Whether a view may see an occluder that is finite.
fn sees(occluder: &Occluder2d, view: &ViewDesc, space: Option<&FrameVolume>) -> bool {
    let transform = &occluder.transform;
    let radius = occluder.polygon.radius * transform.scale.abs().max_element();
    let finite = transform.position.is_finite() && transform.rotation.is_finite();
    let at = transform.position.extend(0.0);
    finite
        && radius.is_finite()
        && occluder.layers.intersects(view.layers())
        && space.is_some_and(|space| space.touches(at, f64::from(radius)))
}

/// Calls `found` with each occluder that a view may see.
fn each_in(
    cx: &PrepareContext<'_>,
    view: &ViewDesc,
    occluders: &IdTable<Occluder2dId, Occluder2d>,
    mut found: impl FnMut(&Occluder2d, &FrameVolume),
) {
    let volume = cx.view_volume(view);
    let mut last: Option<(Option<SpatialFrameId>, Option<FrameVolume>)> = None;
    for (_, occluder) in occluders.iter() {
        if last
            .as_ref()
            .is_none_or(|(frame, _)| *frame != occluder.frame)
        {
            last = Some((occluder.frame, cx.volume_in(&volume, occluder.frame)));
        }
        if let Some((_, Some(space))) = &last
            && sees(occluder, view, Some(space))
        {
            found(occluder, space);
        }
    }
}

/// What occluders a view sees, and where.
fn occluders_in(
    cx: &PrepareContext<'_>,
    view: &ViewDesc,
    occluders: &IdTable<Occluder2dId, Occluder2d>,
    unit: f64,
) -> u64 {
    let mut hash = Hash::new();
    each_in(cx, view, occluders, |occluder, space| {
        let transform = &occluder.transform;
        hash.add(occluder.polygon.number);
        for number in [transform.rotation, transform.scale.x, transform.scale.y] {
            hash.add(u64::from(number.to_bits()));
        }
        add_place(
            &mut hash,
            view,
            unit,
            Some(space),
            transform.position.extend(0.0),
        );
    });
    hash.0
}

/// What the textures of a field show.
fn looks(cx: &PrepareContext<'_>, store: &Store, list: &ViewList) -> u64 {
    let mut hash = Hash::new();
    let assets = cx.assets();
    for run in &list.runs {
        let Some(look) = store.look(run.look) else {
            continue;
        };
        hash.add(u64::from(run.look));
        if look.texture.is_some() {
            hash.add(assets.texture_or_fallback(look.texture).revision);
        }
        if let Some(map) = store.map(look.map).filter(|_| look.family == Family::Tiles) {
            hash.add(map.shows);
        }
    }
    hash.0
}

/// Brings the triangles of all occluders that a field may show to the ring: where, and how many.
fn triangles(
    cx: &mut PrepareContext<'_>,
    view: &ViewDesc,
    occluders: &IdTable<Occluder2dId, Occluder2d>,
    found: &mut Vec<[f32; 8]>,
) -> Result<Option<(u32, u32)>, RenderError> {
    found.clear();
    let mut full = false;
    let back = view.rotation().conjugate();
    each_in(cx, view, occluders, |occluder, space| {
        let triangles = occluder.polygon.triangles();
        full |= found.try_reserve(triangles.len()).is_err();
        if full {
            return;
        }
        let transform = &occluder.transform;
        let origin = space.relative(transform.position.extend(0.0));
        let turn = Quat::from_rotation_z(transform.rotation);
        let right = space.direction(turn.mul_vec3(Vec3::X * transform.scale.x));
        let up = space.direction(turn.mul_vec3(Vec3::Y * transform.scale.y));
        found.extend(triangles.iter().map(|corners| {
            let [a, b, c] = corners.map(|p: Vec2| back.mul_vec3(origin + right * p.x + up * p.y));
            [a.x, a.y, b.x, b.y, c.x, c.y, 0.0, 0.0]
        }));
    });
    if full {
        return Err(RenderError::out_of_memory(TRIANGLE as usize));
    }
    let count = u32::try_from(found.len()).unwrap_or(u32::MAX);
    if count == 0 {
        return Ok(None);
    }
    let size = count.saturating_mul(TRIANGLE);
    let (at, bytes) = cx.ring().alloc(size, RingUse::Table)?;
    let mut w = ByteWriter::new(bytes);
    for row in found {
        w.f32s(row);
    }
    Ok(Some((at.offset / 16, count)))
}

/// Gets everything ready for the passes that make a field; `false` without one of the pipelines.
fn draw(
    cx: &mut PrepareContext<'_>,
    (store, pipelines): (&Store, &mut Pipelines),
    list: &mut ViewList,
    (view, area): (&ViewDesc, Area),
    triangles: Option<(u32, u32)>,
    out: &mut ShadeDraws,
) -> Result<bool, RenderError> {
    out.draws.clear();
    out.view = Some(cx.write_view(view, &list.cells)?);
    out.empty = Some(pipelines.empty);
    out.triangles = None;
    for (to, pass) in
        out.pipelines
            .iter_mut()
            .zip([FieldPass::Edges, FieldPass::Flood, FieldPass::Distance])
    {
        *to = pipelines.field(cx, pass)?;
        if to.is_none() {
            return Ok(false);
        }
    }
    if let Some((first, count)) = triangles {
        let Some(pipeline) = pipelines.field(cx, FieldPass::Occluders)? else {
            return Ok(false);
        };
        let mut bytes = [0u8; 16];
        let projection = view.projection();
        let mut w = ByteWriter::new(&mut bytes);
        w.u32(first);
        w.u32(0);
        w.f32s(&[projection.x_axis.x, projection.y_axis.y]);
        let params = cx.ring().write(&bytes, RingUse::Draw)?.offset;
        out.triangles = Some((pipeline, params, count.saturating_mul(3)));
    }
    let (width, height) = area.size;
    let jumps = area.jumps();
    for (jump, to) in out.floods.iter_mut().take(jumps).enumerate() {
        let left = u32::try_from(jumps.saturating_sub(jump).saturating_sub(1)).unwrap_or(0);
        let mut bytes = [0u8; 16];
        let mut w = ByteWriter::new(&mut bytes);
        for word in [1u32.wrapping_shl(left), 0, width, height] {
            w.u32(word);
        }
        *to = cx.ring().write(&bytes, RingUse::Draw)?.offset;
    }
    if list.count > 0 {
        let done = list.sync(cx)?;
        if let Some(old) = done.replaced {
            let _ = cx.device().destroy_buffer(old);
        }
    }
    out.list = list.buffer();
    if let Some(records) = store.records.buffer().filter(|_| list.count > 0) {
        out.records = Some(pipelines.records(cx.device(), records)?);
        let details = &store.details;
        out.details = match details.buffer().filter(|_| !details.is_empty()) {
            Some(details) => Some(pipelines.details(cx.device(), [records, details])?),
            None => None,
        };
    }
    out.draws.try_reserve(list.runs.len()).map_err(oom)?;
    let mut of_all = None;
    for run in &list.runs {
        let Some(look) = store.look(run.look) else {
            continue;
        };
        let Some(pipeline) = pipelines.draws(cx, Some(COVER), look, Depth::None, Lit::No)? else {
            return Ok(false);
        };
        let Some(image) = pipelines.image(cx, store, look, view.target(), false)? else {
            continue;
        };
        let row = if look.family == Family::Tiles {
            run.row
        } else {
            0
        };
        let params = match of_all {
            Some((of, params)) if of == row => params,
            _ => {
                // `Layer` in the shader, for a view that is drawn into as it is.
                let mut bytes = [0u8; PARAMS as usize];
                let mut w = ByteWriter::new(&mut bytes);
                w.f32s(&[0.0; 6]);
                w.f32s(&[1.0]);
                w.u32(row);
                let params = cx.ring().write(&bytes, RingUse::Draw)?.offset;
                of_all = Some((row, params));
                params
            }
        };
        out.draws.push(Draw {
            pipeline,
            ids: None,
            details: look.family != Family::Sprite,
            shaded: false,
            image,
            ids_image: image,
            params,
            first: run.first,
            count: run.count,
        });
    }
    Ok(true)
}

/// The passes that make the field of a view, if it is to be made: returns it, to be read.
pub(super) fn build(
    graph: &mut RenderGraphBuilder,
    index: ViewIndex,
    plan: &ShadePlan,
) -> GraphTexture {
    let (width, height) = plan.size;
    let field = graph.import_texture(
        "2d distances",
        ImportedTexture {
            view: plan.view,
            desc: TextureDesc::new(width, height, FIELD),
            usage: USAGE,
        },
    );
    if plan.jumps == 0 {
        return field;
    }
    let clear = ColorLoad::Clear(LinearRgba::TRANSPARENT);
    let FieldLayouts {
        cover: cover_layout,
        edges: edges_layout,
        both,
        sampler,
    } = plan.layouts;
    let cover = TextureDesc::new(
        width.saturating_mul(FINER),
        height.saturating_mul(FINER),
        COVER,
    );
    let cover = graph.create_texture("2d cover", cover);
    let mut pass = graph.raster_pass("2d cover");
    let cover = pass.write_color(cover, clear);
    pass.record(move |ctx, rp| {
        let shade = &ctx.data::<SpriteFrame>()?.view(index)?.shade;
        let Some(view) = shade.view else {
            return Ok(());
        };
        let (view_group, offset) = ctx.view_bind_group_at(view);
        let mut state = DrawState::new(ctx);
        state.bind_group(rp, 0, view_group, &[offset]);
        if let Some(list) = shade.list {
            state.vertex_buffer(rp, list, 0, None);
            for draw in &shade.draws {
                let (group, data) = if draw.details {
                    (shade.details, ctx.draw_data_bind_group())
                } else {
                    (shade.records, ctx.draw_bind_group())
                };
                let Some(group) = group else { continue };
                state.pipeline(rp, draw.pipeline);
                state.bind_group(rp, 1, group, &[]);
                state.bind_group(rp, 2, draw.image, &[]);
                state.bind_group(rp, 3, data, &[draw.params]);
                rp.draw(0..4, draw.first..draw.first.saturating_add(draw.count));
            }
        }
        if let (Some((pipeline, params, corners)), Some(empty)) = (shade.triangles, shade.empty) {
            state.pipeline(rp, pipeline);
            state.bind_group(rp, 1, empty, &[]);
            state.bind_group(rp, 2, empty, &[]);
            state.bind_group(rp, 3, ctx.draw_bind_group(), &[params]);
            rp.draw(0..corners, 0..1);
        }
        Ok(())
    });
    let desc = TextureDesc::new(width, height, EDGES);
    let mut edges = graph.create_texture("2d edges", desc);
    let mut pass = graph.raster_pass("2d edges");
    let group = pass.bind_group(
        cover_layout,
        &[
            (0, GraphBinding::Texture(cover)),
            (2, GraphBinding::Sampler(sampler)),
        ],
    );
    edges = pass.write_color(edges, clear);
    pass.record(move |ctx, rp| fill(ctx, rp, (index, 0, 0), ctx.bind_group(group)?));
    for (jump, name) in FLOODS.into_iter().enumerate().take(plan.jumps) {
        let next = graph.create_texture(name, desc);
        let mut pass = graph.raster_pass(name);
        let group = pass.bind_group(edges_layout, &[(1, GraphBinding::Texture(edges))]);
        edges = pass.write_color(next, clear);
        pass.record(move |ctx, rp| fill(ctx, rp, (index, 1, jump), ctx.bind_group(group)?));
    }
    let mut pass = graph.raster_pass("2d distances");
    let group = pass.bind_group(
        both,
        &[
            (0, GraphBinding::Texture(cover)),
            (1, GraphBinding::Texture(edges)),
            (2, GraphBinding::Sampler(sampler)),
        ],
    );
    let field = pass.write_color(field, clear);
    pass.record(move |ctx, rp| fill(ctx, rp, (index, 2, 0), ctx.bind_group(group)?));
    field
}

/// Fills a target with one of the three steps.
fn fill(
    ctx: &PassContext<'_>,
    rp: &mut pragma_renderer_core::pragma_rhi::RenderPass<'_>,
    (index, step, jump): (ViewIndex, usize, usize),
    group: BindGroup,
) -> Result<(), RenderError> {
    let shade = &ctx.data::<SpriteFrame>()?.view(index)?.shade;
    let (Some(pipeline), Some(empty), Some(params)) = (
        shade.pipelines.get(step).copied().flatten(),
        shade.empty,
        shade.floods.get(jump),
    ) else {
        return Ok(());
    };
    let (view_group, offset) = ctx.view_bind_group();
    let mut state = DrawState::new(ctx);
    state.pipeline(rp, pipeline);
    state.bind_group(rp, 0, view_group, &[offset]);
    state.bind_group(rp, 1, group, &[]);
    state.bind_group(rp, 2, empty, &[]);
    state.bind_group(rp, 3, ctx.draw_bind_group(), &[*params]);
    rp.draw(0..3, 0..1);
    Ok(())
}
