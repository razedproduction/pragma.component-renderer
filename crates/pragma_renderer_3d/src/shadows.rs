//! Shadows (DECISIONS.md #170, #171): which lights have one, where it is in the atlas, and what of it is
//! drawn again in a frame.

use pragma_math::{DIsometry3, DVec3, Vec3};
use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, CompareFunction,
    CopyPass, Device, Extent3d, FragmentState, MultisampleState, Origin3d, PipelineLayout,
    PipelineLayoutDescriptor, PrimitiveState, RenderPass, RenderPipeline, RenderPipelineDescriptor,
    ShaderStages, TexelCopyTextureInfo, Texture, TextureDescriptor, TextureSampleType,
    TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, DepthLoad, DrawState, FrameVolume, GraphBinding, ImportedTexture,
    InitContext, OffscreenView, PassContext, PipelineKey, PrepareContext, RenderError,
    RenderGraphBuilder, RenderLayers, RenderSettings, SCENE_DEPTH_FORMAT, SceneColor,
    SpatialFrameId, TextureDesc, ViewVolume,
};

use crate::batch::Batch;
use crate::data::SHADOW_TABLE_ROWS;
use crate::data::{SceneData, SceneLayouts};
use crate::inputs::{Plain, ShadowAtlas, ShadowBindings};
use crate::lights::{Lamp, Lights};
use crate::lod::{LodSettings, slot_of};
use crate::material::Materials;
use crate::pipelines::{LAYOUTS, Pipelines, depth_state};
use crate::probes::eye;
use crate::registry::{Registry, optional};
use crate::scene::{CameraId, DirectionalLight, LightId, near_of};
use crate::shadow_fit::{Fit, MIN_TILE, Place, Squares, corner_of, sphere, splits};
use crate::visibility::{Query, Run, Shared};

/// The most point and spot lights with a shadow.
const LAMPS: usize = 64;
/// The most cascades of a camera.
const CASCADES: usize = 4;
/// The most tiles of a light.
const TILES: usize = 6;
/// The rows of a view's table before those of the lamps, and those of a lamp: `shadows.slang`.
const HEAD_ROWS: usize = 1 + 4 * CASCADES;
const LAMP_ROWS: usize = 2 + TILES;
/// A light that has a shadow keeps it until another one matters this many times as much.
const KEEPS: f32 = 1.25;
/// A tile gets another size when the one it should have is this many times as large, or as small after that
/// of half the size.
const RESIZE: f32 = 1.5;
/// Objects smaller than this many texels cast no shadow.
const MIN_TEXELS: f32 = 1.0;

/// How shadows are drawn (DECISIONS.md #170, #171). Set it with
/// [`Renderer::apply_settings`](pragma_renderer_core::Renderer::apply_settings). Which lights have
/// shadows is said by themselves: [`DirectionalLight::shadows`](crate::DirectionalLight::shadows),
/// [`PointLight::shadows`](crate::PointLight::shadows) and
/// [`SpotLight::shadows`](crate::SpotLight::shadows). While none does, shadows cost nothing.
///
/// All shadow maps are tiles of one square texture, the atlas. A tile is drawn again only when something
/// in it changed. When there are more lights than the atlas has places, those that matter the most
/// get them; when more changed than may be drawn in a frame, the rest shows what it had and comes next.
///
/// ```
/// use pragma_renderer_3d::ShadowSettings;
/// use pragma_renderer_core::RenderSettings;
///
/// let mut settings = RenderSettings::default();
/// // For weak hardware.
/// settings.set(ShadowSettings {
///     atlas_size: 2048,
///     cascades: 2,
///     sun_distance: 40.0,
///     lamp_size: 512,
///     max_views_per_frame: 6,
///     ..ShadowSettings::default()
/// });
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowSettings {
    /// Off: nothing has a shadow, and the atlas is given back.
    pub enabled: bool,
    /// The width and height of the atlas, a power of two from 1024 to 8192. 4096 takes 64 MB, and the same
    /// again once some casters rest while others move: if they are [static](crate::MeshInstance::is_static), or
    /// otherwise where the device has memory to spare (DECISIONS.md #223).
    pub atlas_size: u32,
    /// The most tiles that are drawn in a frame, at least 1. A light whose tiles alone are more is drawn
    /// all the same.
    pub max_views_per_frame: u32,
    /// The cascades of a camera with a perspective, 1 to 4.
    pub cascades: u32,
    /// The width of a cascade in texels, a power of two from 128 to a half of the atlas.
    pub cascade_size: u32,
    /// How far from a camera the sun casts shadows, in metres. They fade out before.
    pub sun_distance: f32,
    /// How far in front of a cascade, towards the sun, something may be and still cast a shadow into it,
    /// in metres.
    pub caster_distance: f32,
    /// The largest tile of a spot light, a power of two from 128 to a half of the atlas. A side of a point
    /// light gets a half of it at the most.
    pub lamp_size: u32,
    /// How long a shadow takes to come or go when lights change their places, in seconds, 0 to 60.
    pub fade: f32,
    /// How far the place where a surface looks for its shadow is moved along its normal, in texels, 0 to
    /// 16: the more, the less a surface shadows itself, and the thinner small shadows are.
    pub normal_bias: f32,
    /// The same towards the light.
    pub light_bias: f32,
    /// Whether the edges of the shadows of lamps are softened farther where a texel of their map is larger than a
    /// pixel, so that its steps are not seen (DECISIONS.md #235, #238). For four more reads at such an edge. Off by default,
    /// and in the tier `Low`, where a [`SettingIgnored`](pragma_renderer_core::RenderWarning::SettingIgnored) says so.
    pub wide_lamps: bool,
    /// Whether the shadows of the sun get softer the farther away what casts them is: a post has a sharp shadow at its
    /// foot and a soft one at its end (DECISIONS.md #240). Off by default and in every level of quality.
    ///
    /// It is noise that only smoothing over time takes away. So it is for views with
    /// [`AntiAliasing::Temporal`](pragma_renderer_core::AntiAliasing::Temporal) that are not in the tier
    /// [`Low`](crate::PbrTier::Low); all others keep the usual filter, as what is transparent does everywhere, and the report
    /// says once for each camera what is missing: [`SettingIgnored`](pragma_renderer_core::RenderWarning::SettingIgnored).
    /// The camera sees the depth and the normals of the scene first, also where nothing else asks for them, and a
    /// texture with a byte for each pixel is written: 2 MB at 1920 by 1080.
    ///
    /// On a GTX 650 at 1920 by 1080 in `High` it takes 1.9 to 3.1 ms, the more the more edges there are, and nothing in a
    /// scene without a sun.
    pub soft_sun: bool,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            atlas_size: 4096,
            max_views_per_frame: 16,
            cascades: 4,
            cascade_size: 1024,
            sun_distance: 100.0,
            caster_distance: 200.0,
            lamp_size: 1024,
            fade: 0.25,
            normal_bias: 1.5,
            light_bias: 0.5,
            wide_lamps: false,
            soft_sun: false,
        }
    }
}

impl ShadowSettings {
    pub(crate) fn of(settings: &RenderSettings) -> Self {
        settings.get::<Self>().copied().unwrap_or_default()
    }

    pub(crate) const fn softens(&self) -> bool {
        self.enabled && self.soft_sun
    }

    pub(crate) fn validate(&self) -> Result<(), RenderError> {
        let power =
            |size: u32, from: u32, to: u32| size.is_power_of_two() && (from..=to).contains(&size);
        // A NaN is in no range.
        let length = |of: f32| of > 0.0 && of.is_finite();
        let half = self.atlas_size / 2;
        let reason = if !power(self.atlas_size, 1024, 8192) {
            "atlas_size is not a power of two from 1024 to 8192"
        } else if self.max_views_per_frame == 0 {
            "max_views_per_frame is 0"
        } else if !(1..=CASCADES as u32).contains(&self.cascades) {
            "cascades is not in 1 to 4"
        } else if !power(self.cascade_size, MIN_TILE, half) {
            "cascade_size is not a power of two from 128 to a half of the atlas"
        } else if !power(self.lamp_size, MIN_TILE, half) {
            "lamp_size is not a power of two from 128 to a half of the atlas"
        } else if !length(self.sun_distance) {
            "sun_distance is not finite and over 0"
        } else if !(self.caster_distance >= 0.0 && self.caster_distance.is_finite()) {
            "caster_distance is not finite and positive"
        } else if !(0.0..=60.0).contains(&self.fade) {
            "fade is not in 0 to 60 seconds"
        } else if ![self.normal_bias, self.light_bias]
            .iter()
            .all(|bias| (0.0..=16.0).contains(bias))
        {
            "a bias is not in 0 to 16 texels"
        } else {
            return Ok(());
        };
        Err(RenderError::invalid("shadow settings", reason))
    }
}

/// Whose shadow it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Sun { camera: CameraId, cascade: usize },
    Lamp(LightId),
}

/// What a tile shows, as numbers that are others when something else is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Content {
    still: u64,
    moving: u64,
    /// How many objects.
    stills: u32,
    movers: u32,
    /// Of what stands still.
    triangles: u32,
    /// Some of them said that they never move.
    says: bool,
}

impl Content {
    const fn is_empty(&self) -> bool {
        self.stills == 0 && self.movers == 0
    }

    /// Whether both look the same: whatever of it stands still.
    const fn shows(&self, other: &Self) -> bool {
        self.still.wrapping_add(self.moving) == other.still.wrapping_add(other.moving)
            && self.stills.wrapping_add(self.movers) == other.stills.wrapping_add(other.movers)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Tile {
    place: Option<Place>,
    /// Where visibility has it.
    view: usize,
    /// What it should show, and what that was made of.
    now: Content,
    of: Option<Sources>,
    /// What it shows, once it was drawn.
    drawn: Content,
    /// What the cache has for it.
    cached: Option<u64>,
    /// It was drawn from the cache again after that was filled: worth filling the next time, too.
    pays: bool,
    /// When `now` was found out, for [`Shared::rests`]; `None` where nothing is looked for that rests.
    at: Option<u64>,
    /// The blocks of the atlas's tile that do not have what the cache has. `None`: nobody knows.
    touched: Option<Blocks>,
}

/// The blocks of a tile, sixteen on each side: a row in each number.
type Blocks = [u16; 16];

/// A part of a tile: where it begins and how large it is, in texels.
type Part = [u32; 4];

const BLOCKS: usize = 256;
const WHOLE: Blocks = [u16::MAX; 16];

/// What stands still in each block of a cascade: a sum over all that may be seen there.
type Shown = [u64; BLOCKS];

/// The blocks that a part of a tile is in, from 0 to 1, with `margin` around it. None for what is beside the tile: what
/// is left out of its list does not count as if it were in it.
fn blocks_of([x0, y0, x1, y1]: [f32; 4], margin: f32) -> Blocks {
    let block = |n: f32| ((n * 16.0).floor().max(0.0) as u32).min(15);
    let (first, last) = (|n| block(n - margin), |n| block(n + margin));
    if x1.min(y1) < -margin || x0.max(y0) > 1.0 + margin {
        return [0; 16];
    }
    let (from, to) = (
        u32::from(u16::MAX) << first(x0),
        15u32.saturating_sub(last(x1)),
    );
    let bits = (from & u32::from(u16::MAX).wrapping_shr(to)) as u16;
    let mut blocks = [0; 16];
    let rows = first(y0) as usize..=last(y1) as usize;
    for row in blocks.get_mut(rows).unwrap_or_default() {
        *row = bits;
    }
    blocks
}

/// Each of the blocks, row by row: whether it is one of `blocks`.
fn bits(blocks: &Blocks) -> impl Iterator<Item = bool> {
    let row = |row: &u16| {
        let row = *row;
        (0..16).map(move |x| row.wrapping_shr(x) & 1 != 0)
    };
    blocks.iter().flat_map(row)
}

fn add(blocks: &mut Blocks, more: &Blocks) {
    for (row, more) in blocks.iter_mut().zip(more) {
        *row |= more;
    }
}

/// The blocks in which `new` is not what `old` has `by` texels farther on, in a tile with `size` texels a side.
fn unlike(old: &Shown, new: &Shown, by: [i32; 2], size: u32) -> Blocks {
    let texels = i32::try_from(size / 16).unwrap_or(i32::MAX).max(1);
    let [right, down] = by.map(|n| n.div_euclid(texels));
    let mut blocks = [0u16; 16];
    for (y, (row, sums)) in (0i32..).zip(blocks.iter_mut().zip(new.as_chunks::<16>().0)) {
        for (x, sum) in (0i32..).zip(sums) {
            let (from_x, from_y) = (x.saturating_add(right), y.saturating_add(down));
            let inside = (0..16).contains(&from_x) && (0..16).contains(&from_y);
            let from = usize::try_from(from_y.saturating_mul(16).saturating_add(from_x)).ok();
            let had = from.filter(|_| inside).and_then(|from| old.get(from));
            if had != Some(sum) {
                *row |= 1u16.wrapping_shl(x.unsigned_abs());
            }
        }
    }
    blocks
}

/// The blocks in which something stands.
fn filled(shown: &Shown) -> Blocks {
    let mut blocks = [0u16; 16];
    for (row, sums) in blocks.iter_mut().zip(shown.as_chunks::<16>().0) {
        for (x, _) in (0u32..).zip(sums).filter(|(_, sum)| **sum != 0) {
            *row |= 1u16.wrapping_shl(x);
        }
    }
    blocks
}

/// The same blocks, or the rectangle around them if they are many parts: each copy costs something of its own.
fn coarse(blocks: &Blocks) -> Blocks {
    let mut left = *blocks;
    if (0..=MOST_PARTS).any(|_| next_part(&mut left).is_none()) {
        return *blocks;
    }
    let row = blocks.iter().fold(0, |all, row| all | row);
    let (low, high) = (row.trailing_zeros(), row.leading_zeros());
    let row = u16::MAX.wrapping_shl(low) & u16::MAX.wrapping_shr(high);
    let first = blocks.iter().position(|row| *row != 0).unwrap_or(0);
    let last = blocks.iter().rposition(|row| *row != 0).unwrap_or(0);
    let mut around = [0; 16];
    for out in around.get_mut(first..=last).unwrap_or_default() {
        *out = row;
    }
    around
}

/// Whether drawing them alone is worth it: at most half of the tile, in a few parts.
fn few(blocks: &Blocks) -> bool {
    let count = blocks
        .iter()
        .fold(0u32, |all, row| all.saturating_add(row.count_ones()));
    let mut left = *blocks;
    count <= 128 && (0..=MOST_PARTS).any(|_| next_part(&mut left).is_none())
}

/// Each part of a strip draws what stands in the strip once more.
const MOST_PARTS: usize = 4;

/// As many texels are copied in the time of a triangle of a shadow map: measured on a GTX 650.
const TEXELS_FOR_A_TRIANGLE: u32 = 16;

/// Takes a rectangle out of `left`: its place and its size in blocks.
fn next_part(left: &mut Blocks) -> Option<Part> {
    let (y, row) = (0u32..).zip(left.iter()).find(|(_, row)| **row != 0)?;
    let x = row.trailing_zeros();
    let wide = row.wrapping_shr(x).trailing_ones();
    let bits = u32::from(u16::MAX).wrapping_shr(16u32.saturating_sub(wide));
    let bits = bits.wrapping_shl(x) as u16;
    let mut high = 0u32;
    let rows = left.iter_mut().skip(y as usize);
    for row in rows.take_while(|row| **row & bits == bits) {
        *row &= !bits;
        high = high.saturating_add(1);
    }
    Some([x, y, wide, high])
}

/// The rectangles of a tile with `size` texels a side that `blocks` are.
fn parts(blocks: &Blocks, size: u32, out: &mut Vec<Part>) {
    let mut left = *blocks;
    while let Some(part) = next_part(&mut left) {
        out.push(part.map(|n| n.saturating_mul(size / 16)));
    }
}

/// What a [`Content`] depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sources {
    list: (u64, u64),
    poses: u64,
    /// Of all materials: which one it was is in the content.
    holes: u64,
}

/// The shadow of a lamp, or a cascade.
#[derive(Debug, Clone, Copy)]
struct Unit {
    owner: Owner,
    tiles: [Tile; TILES],
    count: usize,
    /// Of its places; 0 without.
    size: u32,
    /// Where it should look from in this frame, for the objects of these layers. `None`: nobody sees it.
    wanted: Option<(Fit, RenderLayers)>,
    /// Where it looked from when it was drawn.
    drawn: Option<Fit>,
    /// The size that it should have for what is seen of it, and with regard to the others.
    ideal: u32,
    target: u32,
    /// What is farther away casts no shadow.
    reach: f32,
    /// The last frame drew it.
    fresh: bool,
    /// How much it matters.
    score: f32,
    /// Frames that it waited to be drawn.
    waited: u32,
    strength: f32,
    /// Another one is to have its place.
    leaves: bool,
    /// It is for a probe alone: none of the others makes room for it.
    aside: bool,
}

impl Unit {
    const fn new(owner: Owner, count: usize) -> Self {
        const NEW: Tile = Tile {
            place: None,
            view: usize::MAX,
            now: Content {
                still: 0,
                moving: 0,
                stills: 0,
                movers: 0,
                triangles: 0,
                says: false,
            },
            of: None,
            drawn: Content {
                still: 0,
                moving: 0,
                stills: 0,
                movers: 0,
                triangles: 0,
                says: false,
            },
            cached: None,
            pays: false,
            at: None,
            touched: None,
        };
        Self {
            owner,
            tiles: [NEW; TILES],
            count,
            size: 0,
            wanted: None,
            drawn: None,
            ideal: MIN_TILE,
            target: MIN_TILE,
            reach: f32::INFINITY,
            fresh: false,
            score: 0.0,
            waited: 0,
            strength: 1.0,
            leaves: false,
            aside: false,
        }
    }

    fn tiles(&self) -> &[Tile] {
        self.tiles.get(..self.count).unwrap_or_default()
    }

    fn tiles_mut(&mut self) -> &mut [Tile] {
        self.tiles.get_mut(..self.count).unwrap_or_default()
    }

    /// The size that it can have now, if that is not the one it has.
    fn resized(&self, squares: &Squares) -> Option<u32> {
        if self.size == 0 || self.size > self.target {
            return (self.size != 0).then_some(self.target);
        }
        let mut size = self.target;
        while size > self.size {
            if squares.room(size) as usize >= self.count {
                return Some(size);
            }
            size /= 2;
        }
        None
    }

    /// What it shows is lost.
    fn forget(&mut self) {
        self.drawn = None;
        for tile in self.tiles_mut() {
            tile.cached = None;
        }
    }

    /// Gives its places back. What was drawn there is lost.
    fn free(&mut self, squares: &mut Squares) {
        for tile in self.tiles_mut() {
            if let Some(place) = tile.place.take() {
                squares.give(place);
            }
        }
        self.size = 0;
        self.forget();
    }
}

/// Which casters of a tile are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Casters {
    All,
    Still,
    Moving,
}

/// A tile that is drawn in this frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TileDraw {
    view: OffscreenView,
    place: Place,
    list: u32,
    /// In [`ShadowDraws::runs`]: what stands still, up to the second one, and what moves after that.
    runs: [usize; 3],
    casters: Casters,
    /// Whether it begins with what the cache has, and not empty.
    from_cache: bool,
    /// The atlas has the still part already.
    keeps: bool,
    /// In [`ShadowDraws::parts`]: what is copied or drawn of it.
    parts: [usize; 2],
    /// Where what moves on is in the cache.
    from: [i32; 2],
    /// What of it goes there, and what comes back into the cache.
    there: [usize; 2],
    back: [usize; 2],
}

/// What the passes of a frame draw into the shadow maps.
#[derive(Debug, Default)]
pub(crate) struct ShadowDraws {
    /// Into the cache, and into the atlas.
    cache: Vec<TileDraw>,
    tiles: Vec<TileDraw>,
    /// Cascades that move on in the atlas and then in the cache.
    shifts: Vec<TileDraw>,
    parts: Vec<Part>,
    runs: Vec<Run>,
    pipelines: Ready,
}

impl TileDraw {
    /// What of its runs is drawn.
    const fn drawn(&self) -> std::ops::Range<usize> {
        let [from, middle, to] = self.runs;
        match self.casters {
            Casters::All => from..to,
            Casters::Still => from..middle,
            Casters::Moving => middle..to,
        }
    }
}

impl ShadowDraws {
    pub(crate) fn clear(&mut self) {
        self.cache.clear();
        self.tiles.clear();
        self.shifts.clear();
        self.parts.clear();
        self.runs.clear();
        self.pipelines = Ready::default();
    }

    fn parts_of(&self, [from, to]: [usize; 2]) -> &[Part] {
        self.parts.get(from..to).unwrap_or_default()
    }

    /// The parts of a tile that are copied to the same place in the other map.
    fn places(&self, tile: &TileDraw, parts: [usize; 2]) -> impl Iterator<Item = Copied> {
        self.parts_of(parts).iter().map(move |[x, y, wide, high]| {
            let at = corner(tile, *x, *y);
            (at, at, [*wide, *high])
        })
    }
}

/// From where in a map, to where in the other one, and how much.
type Copied = ([u32; 2], [u32; 2], [u32; 2]);

/// Whether alpha counts, then the place in [`LAYOUTS`]; that of pictures (DECISIONS.md #205) and the other two after them.
const PIPELINES: usize = 2 * LAYOUTS.len() + 3;
const PICTURES: usize = PIPELINES - 3;
const CLEAR: usize = PIPELINES - 2;
const SHOW: usize = PIPELINES - 1;

type Ready = [Option<RenderPipeline>; PIPELINES];

fn pipeline_of(masked: bool, layout: (bool, bool)) -> usize {
    let at = LAYOUTS.iter().position(|of| *of == layout).unwrap_or(0);
    at.saturating_add(if masked { LAYOUTS.len() } else { 0 })
}

/// A texture of shadow maps.
#[derive(Debug, Clone, Copy)]
struct Map {
    texture: Texture,
    view: TextureView,
    /// Nothing was ever drawn into it.
    new: bool,
}

/// What stays on the device.
#[derive(Debug, Clone, Copy)]
struct OnDevice {
    size: u32,
    atlas: Map,
    cache: Option<Map>,
}

/// What the pipelines are made of.
#[derive(Debug, Clone, Copy)]
struct Fixed {
    clear: PipelineLayout,
    show_group: BindGroupLayout,
    show: PipelineLayout,
}

/// What [`Shadows::plan`] needs of the frame.
pub(crate) struct Views<'a> {
    pub views: &'a [(CameraId, Query)],
    pub sun: Option<&'a DirectionalLight>,
    pub lod: LodSettings,
    /// Where a probe looks from, and how far: its view is the one of [`eye`].
    pub shot: Option<(DVec3, f32)>,
}

/// What a camera sees, in the frame of the last lamp that was looked at.
#[derive(Debug)]
struct Seen {
    volume: ViewVolume,
    last: Option<(Option<SpatialFrameId>, Option<FrameVolume>)>,
}

/// A lamp that a view sees.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    lamp: Lamp,
    score: f32,
    ideal: f32,
    fit: Fit,
    tiles: usize,
    layers: RenderLayers,
    /// Only a probe sees it.
    aside: bool,
}

/// All shadows of the scene.
#[derive(Debug, Default)]
pub(crate) struct Shadows {
    settings: ShadowSettings,
    fixed: Option<Fixed>,
    on_device: Option<OnDevice>,
    receivers: Option<ShadowBindings>,
    /// As many shadows were said to be left out.
    told: u32,
    /// The device had no room for an atlas of this size.
    refused: Option<(u32, RenderError)>,
    /// It had none for a cache beside this atlas. Everything is drawn anew then, until there is another
    /// atlas.
    no_cache: Option<RenderError>,
    keys: [Option<PipelineKey>; PIPELINES],
    /// What was replaced, until the graph forgets it.
    old: Vec<(Texture, TextureView)>,
    squares: Squares,
    /// The lamps, each at its number, then the cascades of the cameras.
    units: Vec<Option<Unit>>,
    candidates: Vec<Candidate>,
    /// The lamps that a view saw in the last frame without a shadow.
    without: Vec<LightId>,
    /// What is to be drawn, by how much it matters.
    work: Vec<(f32, usize)>,
    /// Whether this frame has shadows.
    active: bool,
    /// The lamps are at most this many times half as large as they may be, so that all have room.
    halvings: u32,
    /// What the last frame that drew something was to be: see `submitted_frames`.
    pending: Option<(u64, ShadowWork)>,
    volumes: Vec<Seen>,
    rows: Vec<[f32; 4]>,
    /// Whether there is memory for a cache of what rests without having said so.
    room: Room,
    /// Some objects said that they never move, so that there is a cache without regard to that.
    says: bool,
    /// The list of a tile, and the runs of what moves in it.
    list: Vec<[u32; 2]>,
    movers: Vec<Run>,
    /// What the cache has of each cascade, in the order of the units.
    shown: Vec<Shown>,
}

/// Whether the cache may be there for what rests (DECISIONS.md #223).
#[derive(Debug, Clone, Copy, Default)]
struct Room {
    is: bool,
    /// For an atlas of this size; 0 before the first one.
    size: u32,
    /// When it was asked for, what a frame draws into was not there yet.
    early: bool,
    /// The frames until the device is asked again.
    asks: u32,
    /// What would have to be free, and what is.
    least: u64,
    free: u64,
}

/// The device is asked for its memory after so many frames, and after so many where it was short of it.
const ASKS: u32 = 60;
const ASKS_AGAIN: u32 = 600;
/// After so many frames all is there that a frame draws into, and what was replaced is gone.
const SETTLES: u32 = 4;

/// The widest cascade of a probe, in texels.
const EYE_SIZE: u32 = 512;
/// How much less what only a probe sees matters.
const EYE_SCORE: f32 = 1.0e-3;

impl Shadows {
    /// Forgets what a lost device had.
    pub(crate) fn reset(&mut self) {
        self.fixed = None;
        self.on_device = None;
        self.receivers = None;
        self.refused = None;
        self.no_cache = None;
        self.keys = [None; PIPELINES];
        self.old.clear();
        self.pending = None;
        self.active = false;
        self.room = Room::default();
        self.says = false;
        self.forget_tiles();
    }

    /// The device has too little memory: the maps go, and are asked for again.
    pub(crate) fn make_room(&mut self, device: &mut Device) {
        if let Some(gone) = self.on_device.take() {
            self.give_back(&gone);
            self.forget_tiles();
            self.forget_cache();
        }
        self.old
            .retain(|(texture, view)| !destroyed(device, *texture, *view));
        (self.refused, self.no_cache) = (None, None);
        self.room = Room {
            asks: ASKS_AGAIN,
            size: self.room.size,
            ..Room::default()
        };
    }

    /// How many bytes more the map takes with `settings` than what there is now. The cache is not counted as needed: it
    /// comes where there is room.
    pub(crate) fn memory_change(&self, settings: &ShadowSettings) -> i64 {
        let map = |size: u32| {
            i64::from(size)
                .saturating_mul(i64::from(size))
                .saturating_mul(4)
        };
        let wanted = if settings.enabled {
            map(settings.atlas_size)
        } else {
            0
        };
        let held = self.on_device.as_ref().map_or(0, |held| {
            let maps = if held.cache.is_some() { 2 } else { 1 };
            map(held.size).saturating_mul(maps)
        });
        wanted.saturating_sub(held)
    }

    /// Asks now and then whether the memory for the cache can be spared, and gives it back where not. What said that it
    /// never moves keeps the one that it has.
    fn ask_for_room(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let Some(on_device) = &mut self.on_device else {
            return Ok(());
        };
        let was = self.room.is;
        if self.room.size != on_device.size {
            // Room for a cache of another size says nothing of this one.
            let first = self.room.size == 0;
            self.room = Room {
                size: on_device.size,
                early: first,
                asks: if first { 0 } else { SETTLES },
                ..Room::default()
            };
        }
        if self.room.asks > 0 {
            self.room.asks = self.room.asks.saturating_sub(1);
            if was && !self.room.is {
                self.forget_cache();
            }
            return Ok(());
        }
        let now = cx.device().memory_budget()?;
        let size = u64::from(on_device.size);
        let has = on_device.cache.is_some();
        let map = if has {
            0
        } else {
            size.saturating_mul(size).saturating_mul(4)
        };
        // For all that comes later, and for what a change of settings has twice: a quarter of what there is, half of
        // that once the cache is there (DECISIONS.md #233).
        let early = has && std::mem::take(&mut self.room.early);
        let share = if has && !early { 3 } else { 2 };
        let spare = pragma_renderer_core::spare_memory(&now);
        self.room.least = (spare.all >> share).saturating_add(map);
        self.room.free = spare.free;
        self.room.is = self.room.free >= self.room.least;
        // What was replaced will have given its memory back soon.
        let soon = !self.room.is && !self.old.is_empty();
        if soon {
            self.room.least = 0;
        }
        self.room.asks = if self.room.early || soon {
            SETTLES
        } else if self.room.is {
            ASKS
        } else {
            ASKS_AGAIN
        };
        if !self.room.is
            && (early || !self.says)
            && let Some(gone) = on_device.cache.take()
        {
            self.old.push((gone.texture, gone.view));
        }
        if was && !self.room.is {
            self.forget_cache();
        }
        Ok(())
    }

    /// After the room for the cache, or the cache itself, went: what merely rests counts as moving from now on, also
    /// in tiles whose lists stay the same. Or one of them would ask for the memory again.
    fn forget_cache(&mut self) {
        for tile in self.units.iter_mut().flatten().flat_map(Unit::tiles_mut) {
            tile.cached = None;
            tile.pays = false;
            tile.of = None;
            tile.at = None;
        }
    }

    /// Whether what the last frame was to draw is there now.
    fn check_last(&mut self, submitted: u64) {
        let Some((before, work)) = self.pending.take() else {
            return;
        };
        let lost = submitted == before;
        if !lost && let Some(on_device) = &mut self.on_device {
            on_device.atlas.new = false;
            if let Some(cache) = on_device.cache.as_mut().filter(|_| work.cache) {
                cache.new = false;
            }
        }
        for unit in self.units.iter_mut().flatten() {
            if std::mem::take(&mut unit.fresh) && lost {
                unit.forget();
            }
        }
    }

    fn forget_tiles(&mut self) {
        self.squares.reset(self.settings.atlas_size);
        let mut nowhere = Squares::default();
        for unit in self.units.iter_mut().flatten() {
            unit.free(&mut nowhere);
        }
    }

    pub(crate) fn receivers(&self) -> Option<ShadowBindings> {
        self.on_device.filter(|_| self.active).and(self.receivers)
    }

    /// Decides which lights have shadows and where they look from, and asks what is in them.
    pub(crate) fn plan(
        &mut self,
        cx: &mut PrepareContext<'_>,
        lights: &mut Lights,
        layouts: &SceneLayouts,
        visible: &mut Shared,
        frame: &Views<'_>,
    ) -> Result<(), RenderError> {
        self.old
            .retain(|(texture, view)| !destroyed(cx.device(), *texture, *view));
        self.check_last(cx.submitted_frames());
        let settings = ShadowSettings::of(cx.settings());
        let layout = layouts.scene_with_shadows;
        let before = std::mem::replace(&mut self.settings, settings);
        let target = frame.views.first().map(|(_, query)| query.view.target());
        let sun = frame.sun.filter(|sun| sun.shadows);
        let any = sun.is_some() || lights.lamps().next().is_some();
        self.active = false;
        let (Some(layout), Some(target), true) = (layout, target, any && settings.enabled) else {
            if any && layout.is_none() && settings.enabled {
                let reason = "the device has too few bindings for a shader with them";
                cx.skipped("shadow", 1, RenderError::invalid("shadows", reason));
            }
            if !settings.enabled || !any {
                self.drop_all(cx, lights);
            }
            if !settings.enabled
                && let Some(gone) = self.on_device.take()
            {
                self.give_back(&gone);
                self.no_cache = None;
            }
            return Ok(());
        };
        if before != settings {
            self.told = 0;
        }
        if before.atlas_size != settings.atlas_size || self.on_device.is_none() {
            if let Some(gone) = self.on_device.take() {
                self.give_back(&gone);
            }
            self.forget_tiles();
            self.no_cache = None;
            if self
                .refused
                .as_ref()
                .is_none_or(|(size, _)| *size != settings.atlas_size)
            {
                let plain = Plain::of(cx.assets());
                let device = cx.device();
                // They are the same for each atlas.
                let receivers = match self.receivers {
                    Some(_) => Ok(()),
                    None => ShadowBindings::new(device, layout, plain)
                        .map(|made| self.receivers = Some(made)),
                };
                match receivers.and_then(|()| OnDevice::new(device, settings.atlas_size)) {
                    Ok(made) => {
                        self.on_device = Some(made);
                        self.refused = None;
                    }
                    Err(error) if error.is_device_lost() => return Err(error),
                    Err(error) => {
                        self.refused = Some((settings.atlas_size, error));
                    }
                }
            }
        }
        if let Some((_, error)) = &self.refused {
            cx.skipped("shadow", 1, error.clone());
            self.drop_all(cx, lights);
            return Ok(());
        }
        self.active = true;
        for unit in self.units.iter_mut().flatten() {
            unit.wanted = None;
        }
        self.plan_sun(sun, frame)?;
        self.plan_lamps(cx, lights, frame)?;
        self.choose_sizes();
        for (number, unit) in (0u32..).zip(&mut self.units) {
            let Some(unit) = unit else { continue };
            let Some((fit, layers)) = unit.wanted else {
                continue;
            };
            let size = if unit.size == 0 {
                unit.target
            } else {
                unit.size
            };
            let limit = unit.reach;
            for (at, tile) in unit.tiles.iter_mut().enumerate().take(unit.count) {
                let query = Query {
                    view: fit.view(at, target, size),
                    layers,
                    limit,
                    min_size: MIN_TEXELS,
                    enabled: true,
                    lod: LodSettings {
                        fade: 0.0,
                        ..frame.lod
                    },
                    pictures: true,
                };
                let number = number
                    .saturating_mul(TILES as u32)
                    .saturating_add(at as u32);
                tile.view = visible.ask_shadow(number, tile.view, query)?;
            }
        }
        Ok(())
    }

    /// Lamps by their order: how bright they are is in no relation to a cascade.
    fn matters(&self, unit: &Unit) -> f32 {
        let base = match unit.owner {
            Owner::Sun { .. } => unit.score,
            Owner::Lamp(id) => {
                let mut all = self.candidates.iter();
                let rank = all.position(|c| c.lamp.id == id).unwrap_or(LAMPS);
                2.0 / (rank as f32 + 1.0)
            }
        };
        // What is for a probe waits for all others.
        let base = if unit.aside { base * EYE_SCORE } else { base };
        base * (unit.waited as f32 + 1.0)
    }

    /// No light has a shadow any more.
    fn drop_all(&mut self, cx: &mut PrepareContext<'_>, lights: &mut Lights) {
        for unit in &mut self.units {
            if let Some(mut unit) = unit.take() {
                unit.free(&mut self.squares);
                if let Owner::Lamp(id) = unit.owner {
                    lights.set_shadow(cx, id, 0);
                }
            }
        }
        self.without.clear();
    }

    fn give_back(&mut self, gone: &OnDevice) {
        let maps = [Some(gone.atlas), gone.cache];
        let maps = maps.into_iter().flatten();
        self.old.extend(maps.map(|map| (map.texture, map.view)));
    }

    /// The cascades of every camera.
    fn plan_sun(
        &mut self,
        sun: Option<&DirectionalLight>,
        frame: &Views<'_>,
    ) -> Result<(), RenderError> {
        let settings = self.settings;
        let direction = sun.map(|sun| sun.direction.normalize_or(Vec3::NEG_Y));
        for (camera, query) in frame.views {
            let Some(direction) = direction else {
                break;
            };
            let first = self.cascades_of(*camera)?;
            if let Some((origin, distance)) = frame.shot.filter(|_| *camera == eye()) {
                // All six sides have the same, around the probe: one for what is near and one for the rest.
                let far = distance.min(settings.sun_distance);
                for (cascade, radius) in [far * 0.2, far].into_iter().enumerate() {
                    let at = first.saturating_add(cascade);
                    let Some(unit) = self.units.get_mut(at) else {
                        continue;
                    };
                    let owner = Owner::Sun {
                        camera: *camera,
                        cascade,
                    };
                    let unit = unit.get_or_insert(Unit::new(owner, 1));
                    let fit = Fit::sun(direction, origin, radius, settings.caster_distance);
                    unit.wanted = Some((fit, query.layers));
                    unit.ideal = settings.cascade_size.min(EYE_SIZE);
                    // After what cameras see.
                    unit.score = EYE_SCORE / (cascade as f32 + 1.0);
                    unit.aside = true;
                }
                continue;
            }
            let view = &query.view;
            let projection = view.projection();
            let perspective = projection.z_axis.w != 0.0;
            let across = corner_of(&projection);
            // The depths count from there on.
            let near = near_of(&projection);
            let count = if perspective {
                settings.cascades as usize
            } else {
                1
            };
            if !(across.is_finite() && near.is_finite()) {
                continue;
            }
            // Without one it is not finite, or less than 0.
            let far = projection.w_axis.z / projection.z_axis.z;
            let ends = if perspective {
                splits(near, settings.sun_distance.max(near * 2.0), count)
            } else {
                [(near + settings.sun_distance).min(far); CASCADES]
            };
            let forward = view.rotation().mul_vec3(Vec3::NEG_Z).as_dvec3();
            let mut from = near;
            for (cascade, to) in ends.into_iter().enumerate().take(count) {
                let (depth, radius) = sphere(from, to, across, perspective);
                from = to;
                let centre = view.origin() + forward * f64::from(depth);
                let fit = Fit::sun(direction, centre, radius, settings.caster_distance);
                let owner = Owner::Sun {
                    camera: *camera,
                    cascade,
                };
                let Some(unit) = self.units.get_mut(first.saturating_add(cascade)) else {
                    continue;
                };
                let unit = unit.get_or_insert(Unit::new(owner, 1));
                unit.wanted = Some((fit, query.layers));
                unit.ideal = settings.cascade_size;
                // What is near matters the most.
                unit.score = 4.0 / (cascade as f32 + 1.0);
            }
        }
        for unit in self.units.iter_mut().skip(LAMPS) {
            if let Some(old) = unit
                && old.wanted.is_none()
            {
                old.free(&mut self.squares);
                *unit = None;
            }
        }
        Ok(())
    }

    /// Where the cascades of a camera are among the units.
    fn cascades_of(&mut self, camera: CameraId) -> Result<usize, RenderError> {
        let of = |unit: &Option<Unit>| match unit.as_ref()?.owner {
            Owner::Sun { camera, .. } => Some(camera),
            Owner::Lamp(_) => None,
        };
        let suns = self.units.get(LAMPS..).unwrap_or_default();
        let suns = || suns.chunks(CASCADES).enumerate();
        let own = suns().find(|(_, units)| units.iter().find_map(of) == Some(camera));
        let free = || suns().find(|(_, units)| units.iter().all(|unit| of(unit).is_none()));
        let at = own.or_else(free).map(|(at, _)| at);
        if let Some(at) = at {
            return Ok(at.saturating_mul(CASCADES).saturating_add(LAMPS));
        }
        let at = self.units.len().max(LAMPS);
        let end = at.saturating_add(CASCADES);
        self.units
            .try_reserve(end.saturating_sub(self.units.len()))
            .map_err(|_| RenderError::out_of_memory(end.saturating_mul(size_of::<Unit>())))?;
        self.units.resize(end, None);
        Ok(at)
    }

    /// Finds the lamps that matter the most.
    fn plan_lamps(
        &mut self,
        cx: &mut PrepareContext<'_>,
        lights: &mut Lights,
        frame: &Views<'_>,
    ) -> Result<(), RenderError> {
        self.volumes.clear();
        self.volumes
            .extend(frame.views.iter().map(|(_, query)| Seen {
                volume: cx.view_volume(&query.view),
                last: None,
            }));
        self.candidates.clear();
        let mut alive = [false; LAMPS];
        for lamp in lights.lamps() {
            if let Some(alive) = at(lamp.number).and_then(|at| alive.get_mut(at)) {
                *alive = true;
            }
            if let Some(candidate) = look(cx, &lamp, frame.views, &mut self.volumes) {
                self.candidates
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<Candidate>()))?;
                self.candidates.push(candidate);
            }
        }
        if self.units.len() < LAMPS {
            self.units
                .try_reserve(LAMPS)
                .map_err(|_| RenderError::out_of_memory(size_of::<Unit>().saturating_mul(LAMPS)))?;
            self.units.resize(LAMPS, None);
        }
        // Lights that are gone, or want no shadow any more.
        for (unit, alive) in self.units.iter_mut().zip(alive) {
            if let Some(old) = unit
                && !alive
            {
                old.free(&mut self.squares);
                if let Owner::Lamp(id) = old.owner {
                    lights.set_shadow(cx, id, 0);
                }
                *unit = None;
            }
        }
        for candidate in &mut self.candidates {
            let unit = at(candidate.lamp.number).and_then(|at| self.units.get(at)?.as_ref());
            if unit.is_some_and(|unit| unit.size != 0) {
                candidate.score *= KEEPS;
            }
        }
        self.candidates.sort_unstable_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.lamp.id.cmp(&b.lamp.id))
        });
        // Those that have one already.
        for (rank, candidate) in self.candidates.iter().enumerate() {
            let Some(Some(unit)) = at(candidate.lamp.number).and_then(|at| self.units.get_mut(at))
            else {
                continue;
            };
            unit.leaves = rank >= LAMPS;
            // One that is wider or narrower now has other tiles.
            if unit.count != candidate.tiles {
                unit.free(&mut self.squares);
                *unit = Unit {
                    strength: unit.strength,
                    ..Unit::new(unit.owner, candidate.tiles)
                };
            }
            aim(unit, candidate, &self.settings);
        }
        let mut starved = 0u32;
        for candidate in self.candidates.iter().take(LAMPS) {
            if candidate.lamp.number != 0 {
                continue;
            }
            let id = candidate.lamp.id;
            // A free number, or that of a lamp that nobody sees; the least of them.
            let lamps = || self.units.iter().take(LAMPS).enumerate();
            let free = lamps().find(|(_, unit)| unit.is_none()).map(|(at, _)| at);
            let idle = || {
                lamps()
                    .filter_map(|(at, unit)| Some((at, unit.as_ref()?)))
                    .filter(|(_, unit)| unit.wanted.is_none())
                    .min_by(|(_, a), (_, b)| a.score.total_cmp(&b.score))
                    .map(|(at, _)| at)
            };
            let Some(at) = free.or_else(idle) else {
                starved = starved.saturating_add(1);
                continue;
            };
            let Some(place) = self.units.get_mut(at) else {
                continue;
            };
            let mut unit = Unit::new(Owner::Lamp(id), candidate.tiles);
            // What was seen without a shadow gets it slowly.
            if self.without.contains(&id) {
                unit.strength = 0.0;
            }
            aim(&mut unit, candidate, &self.settings);
            if let Some(mut old) = place.replace(unit) {
                old.free(&mut self.squares);
                if let Owner::Lamp(old) = old.owner {
                    lights.set_shadow(cx, old, 0);
                }
            }
            lights.set_shadow(cx, id, number(at));
        }
        let beyond = self.candidates.len().saturating_sub(LAMPS);
        let beyond = u32::try_from(beyond).unwrap_or(u32::MAX);
        cx.counters().shadows.starved = starved.saturating_add(beyond);
        Ok(())
    }

    /// Makes the lamps smaller while not all have room, and larger again when there is some to spare.
    fn choose_sizes(&mut self) {
        let settings = self.settings;
        let most = |halvings: u32| {
            let most = settings.lamp_size.checked_shr(halvings).unwrap_or(0);
            most.max(MIN_TILE)
        };
        let target = |unit: &Unit, halvings: u32| match unit.owner {
            Owner::Lamp(_) => unit.ideal.min(most(halvings)),
            Owner::Sun { .. } => unit.ideal,
        };
        let area = u64::from(settings.atlas_size).saturating_mul(settings.atlas_size.into());
        let used = |units: &[Option<Unit>], halvings: u32| {
            let seen = units.iter().flatten();
            let seen = seen.filter(|unit| unit.wanted.is_some() && !unit.aside);
            seen.fold(0u64, |all, unit| {
                let side = u64::from(target(unit, halvings));
                all.saturating_add(side.saturating_mul(side).saturating_mul(unit.count as u64))
            })
        };
        while most(self.halvings) > MIN_TILE && used(&self.units, self.halvings) > area {
            self.halvings = self.halvings.saturating_add(1);
        }
        while let Some(fewer) = self.halvings.checked_sub(1)
            && used(&self.units, fewer) <= area.div_euclid(4).saturating_mul(3)
        {
            self.halvings = fewer;
        }
        for unit in self.units.iter_mut().flatten() {
            unit.target = target(unit, self.halvings);
        }
    }

    /// Whether what a probe sees has all of its shadows, as far as they were found room for.
    pub(crate) fn settled(&self) -> bool {
        self.units.iter().flatten().all(|unit| {
            let empty = unit.tiles().iter().all(|tile| tile.now.is_empty());
            unit.wanted.is_none()
                || unit.leaves
                || empty
                || unit.drawn.is_some() && unit.strength >= 1.0
        })
    }

    /// After the views are found: what each tile shows, and what of it is drawn in this frame. `show`: a
    /// view shows the atlas.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        cx: &mut PrepareContext<'_>,
        lights: &mut Lights,
        pipelines: &Pipelines,
        (visible, materials): (&Shared, &Materials),
        batches: &[Option<Batch>],
        show: bool,
        out: &mut ShadowDraws,
    ) -> Result<(), RenderError> {
        out.clear();
        if !self.active {
            return Ok(());
        }
        if let Some(error) = &self.no_cache {
            cx.skipped("shadow cache", 1, error.clone());
        }
        let step = if self.settings.fade > 0.0 {
            cx.input().delta().max(0.0) / self.settings.fade
        } else {
            1.0
        };
        self.ask_for_room(cx)?;
        let has = self.on_device.is_some_and(|there| there.cache.is_some());
        if self.says && !has && !self.room.is && self.room.least > 0 {
            let Room { least, free, .. } = self.room;
            let error = RenderError::limit_exceeded("free memory", least, free);
            cx.skipped("shadow cache", 1, error);
        }
        let frame = self.room.is.then(|| visible.frame());
        self.work.clear();
        let sources = Sources {
            list: (0, 0),
            poses: cx.poses_revision(),
            holes: materials.holes(),
        };
        for (at, unit) in self.units.iter_mut().enumerate() {
            let Some(unit) = unit else { continue };
            let Some((fit, _)) = unit.wanted else {
                continue;
            };
            for tile in unit.tiles_mut() {
                let sources = Sources {
                    list: visible.state_of(tile.view),
                    ..sources
                };
                if tile.of != Some(sources) {
                    tile.now = content(cx, (visible, materials), batches, tile.view, frame);
                    tile.of = Some(sources);
                    tile.at = frame;
                    self.says |= tile.now.says;
                }
            }
            let same = unit.drawn == Some(fit)
                && unit.resized(&self.squares).is_none()
                && unit.tiles().iter().all(|tile| tile.now.shows(&tile.drawn));
            if same {
                // The same picture, perhaps with more of it at rest.
                for tile in unit.tiles_mut() {
                    tile.drawn = tile.now;
                }
            }
            if same || unit.leaves {
                continue;
            }
            self.work
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            self.work.push((0.0, at));
        }
        let mut work = std::mem::take(&mut self.work);
        for (matters, at) in &mut work {
            if let Some(Some(unit)) = self.units.get(*at) {
                *matters = self.matters(unit);
            }
        }
        self.work = work;
        self.work
            .sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut budget = self.settings.max_views_per_frame;
        let work = std::mem::take(&mut self.work);
        for &(_, at) in &work {
            self.draw_unit(cx, (visible, materials), batches, out, at, &mut budget)?;
        }
        self.work = work;
        self.step_lamps(cx, lights, step);
        // Before anything can fail: then the units learn that nothing was drawn.
        self.pending = Some((cx.submitted_frames(), ShadowWork::of(out)));
        self.need(cx, pipelines, batches, out)?;
        if show {
            let found = self.pipeline(cx, pipelines, SHOW)?;
            if let Some(place) = out.pipelines.get_mut(SHOW) {
                *place = found;
            }
        }
        self.pending = Some((cx.submitted_frames(), ShadowWork::of(out)));
        self.tell_starved(cx);
        let counts = &mut cx.counters().shadows;
        for unit in self.units.iter().flatten() {
            if unit.wanted.is_some() && unit.drawn.is_some() {
                counts.lights = counts
                    .lights
                    .saturating_add(matches!(unit.owner, Owner::Lamp(_)).into());
                let used = unit.tiles().iter().filter(|tile| !tile.drawn.is_empty());
                let used = u32::try_from(used.count()).unwrap_or(u32::MAX);
                counts.views = counts.views.saturating_add(used);
            }
        }
        Ok(())
    }

    /// Says that shadows are left out, when it is more of them than it said since the settings are these.
    fn tell_starved(&mut self, cx: &mut PrepareContext<'_>) {
        let starved = cx.counters().shadows.starved;
        if starved <= self.told {
            return;
        }
        self.told = starved;
        let lamps = self.candidates.len();
        let error = if lamps > LAMPS {
            RenderError::limit_exceeded("lamps with shadows", lamps as u64, LAMPS as u64)
        } else {
            let wanted = self.units.iter().flatten();
            let wanted = wanted.filter(|unit| unit.wanted.is_some()).count() as u64;
            let has = wanted.saturating_sub(starved.into());
            RenderError::limit_exceeded("shadows in the atlas", wanted, has)
        };
        cx.skipped("shadow", starved, error);
    }

    /// Draws the shadow at `at`, if there is room for it in the frame and in the atlas.
    #[allow(clippy::too_many_arguments)]
    fn draw_unit(
        &mut self,
        cx: &mut PrepareContext<'_>,
        (visible, materials): (&Shared, &Materials),
        batches: &[Option<Batch>],
        out: &mut ShadowDraws,
        at: usize,
        budget: &mut u32,
    ) -> Result<(), RenderError> {
        let Some(Some(unit)) = self.units.get(at) else {
            return Ok(());
        };
        let Some((fit, _)) = unit.wanted else {
            return Ok(());
        };
        let resize = unit.resized(&self.squares).is_some();
        let moved = unit.drawn != Some(fit);
        let again =
            |tile: &Tile, all: bool| !tile.now.is_empty() && (all || !tile.now.shows(&tile.drawn));
        let cost = |all: bool| {
            let tiles = unit.tiles().iter().filter(|tile| again(tile, all));
            u32::try_from(tiles.count()).unwrap_or(u32::MAX)
        };
        let all = moved || resize;
        let whole = *budget == self.settings.max_views_per_frame;
        if cost(all) > *budget && !whole {
            let postponed = cost(all);
            if let Some(Some(unit)) = self.units.get_mut(at) {
                unit.waited = unit.waited.saturating_add(1);
            }
            let counts = &mut cx.counters().shadows;
            counts.postponed = counts.postponed.saturating_add(postponed);
            return Ok(());
        }
        let empty = unit.tiles().iter().all(|tile| tile.now.is_empty());
        // What this unit never had is work that is done once.
        let work = |size: u32| {
            let texels = u64::from(size).saturating_mul(size.into());
            let tiles = unit.tiles().iter().filter(|tile| again(tile, true));
            tiles.fold(0u64, |all, tile| {
                let triangles = tile.now.triangles.saturating_mul(TEXELS_FOR_A_TRIANGLE);
                all.saturating_add(texels).saturating_add(triangles.into())
            })
        };
        let (new, had) = (unit.drawn.is_none(), unit.size != 0);
        let work = work(if resize || !had {
            unit.target
        } else {
            unit.size
        });
        if resize && !empty && !cx.take_work(work) {
            // It keeps its place, and shows what is there.
            self.put_off(cx, at);
            return Ok(());
        }
        let mut all = all;
        if !empty && (!had || resize) {
            if self.find_place(at) {
                all = true;
                if new && !resize && !cx.take_work(work) {
                    if let Some(Some(unit)) = self.units.get_mut(at) {
                        unit.free(&mut self.squares);
                    }
                    self.put_off(cx, at);
                    return Ok(());
                }
            } else if self
                .units
                .get(at)
                .is_some_and(|unit| unit.as_ref().is_none_or(|unit| unit.size == 0))
            {
                let counts = &mut cx.counters().shadows;
                counts.starved = counts.starved.saturating_add(1);
                return Ok(());
            }
        }
        // Into a new atlas nothing is copied: it is cleared first.
        let there = self.on_device.filter(|on_device| !on_device.atlas.new);
        let caches = self.no_cache.is_none()
            && there.is_some_and(|there| there.cache.is_some() || self.room.is);
        let old = there.is_some_and(|there| there.cache.is_some_and(|cache| !cache.new));
        // What a cascade shows is known by its blocks, so that it can move on.
        if let Some(cascade) = at.checked_sub(LAMPS)
            && self.shown.len() <= cascade
        {
            let more = cascade.saturating_add(1).saturating_sub(self.shown.len());
            self.shown
                .try_reserve(more)
                .map_err(|_| RenderError::out_of_memory(size_of::<Shown>()))?;
            self.shown.resize(cascade.saturating_add(1), [0; BLOCKS]);
        }
        let mut shown = at
            .checked_sub(LAMPS)
            .and_then(|cascade| self.shown.get_mut(cascade));
        let Some(Some(unit)) = self.units.get_mut(at) else {
            return Ok(());
        };
        // The next step of a cascade that goes with a camera then draws only what is new, also where nothing moves.
        let follows =
            shown.is_some() && moved && !resize && unit.drawn.is_some_and(|old| fit.follows(&old));
        let moved_by = unit
            .drawn
            .filter(|_| old && moved && !resize)
            .and_then(|old| fit.shifted(&old, unit.size));
        let cascade = shown.is_some();
        for (side, tile) in unit.tiles.iter_mut().enumerate().take(unit.count) {
            let again = !tile.now.is_empty() && (all || !tile.now.shows(&tile.drawn));
            let moved_by = moved_by.filter(|_| tile.cached.is_some() && tile.now.stills != 0);
            // To go there and back a map is copied twice. A few triangles are drawn sooner than that.
            let texels = unit.size.saturating_mul(unit.size);
            let dear = tile.now.triangles > texels / (TEXELS_FOR_A_TRIANGLE / 2);
            let (moved_by, follows) = (moved_by.filter(|_| dear), follows && dear);
            if all {
                tile.cached = None;
            }
            if again && let Some(place) = tile.place {
                let still = tile.now.still == tile.drawn.still;
                // Only when the same things stand there for the second time is it worth it, or where it was the last time.
                let mut from_cache = caches
                    && tile.now.stills != 0
                    && (!all && still
                        || tile.pays && tile.now.movers != 0 && (dear || !cascade)
                        || follows);
                let state = visible.view(tile.view);
                let Some((state, view)) = state.and_then(|state| Some((state, state.desc()?)))
                else {
                    continue;
                };
                let from = out.runs.len();
                // As it was found out: what rests by now is not in the number of the cache.
                let rests = |slot| tile.at.is_some_and(|at| visible.rests(slot, at));
                // The bounds by which the list was made, so that what comes and goes at the edge is only there.
                let margin = 2.0 / unit.size.max(1) as f32;
                let covers = |batch: Option<&Batch>, [word, _]: &[u32; 2]| {
                    let (frame, centre, half, radius) = visible.bounds(slot_of(*word))?;
                    let pose = cx.frame_pose(frame)?;
                    let at = (pose.transform_point3(centre), pose.rotation);
                    // A picture is soft at its edge, and its corners reach beyond the sphere.
                    let part = match batch {
                        Some(batch) if batch.key.impostor.is_none() => {
                            fit.covers(side, at, half, radius)
                        }
                        _ => fit.covers(side, at, Vec3::splat(radius * 1.5), radius * 1.5),
                    };
                    Some(blocks_of(part, margin))
                };
                let covers =
                    |batch: Option<&Batch>, entry: &_| covers(batch, entry).unwrap_or(WHOLE);
                let batch_of = |run: &Run| batches.get(run.batch as usize).and_then(Option::as_ref);
                let mut touched = [0; 16];
                let mut shows = [0; BLOCKS];
                let fills = from_cache && tile.cached != Some(tile.now.still);
                let sums = shown.is_some() && (fills || moved_by.is_some());
                self.list.clear();
                self.movers.clear();
                self.list.extend_from_slice(&state.list);
                for run in &state.runs {
                    let Some(still) = casts(batches, run) else {
                        continue;
                    };
                    let entries = run.first as usize..run.first.saturating_add(run.count) as usize;
                    let list = self.list.get_mut(entries).unwrap_or_default();
                    let stills = if still {
                        run.count
                    } else {
                        still_first(list, |[word, _]| rests(slot_of(*word)))
                    };
                    let batch = batch_of(run);
                    let (standing, moving) =
                        list.split_at_checked(stills as usize).unwrap_or_default();
                    if from_cache || moved_by.is_some() {
                        for entry in moving {
                            add(&mut touched, &covers(batch, entry));
                        }
                    }
                    if let Some(batch) = batch.filter(|_| sums) {
                        for entry in standing {
                            let own = sign((visible, materials), batch, run.level, entry[0]);
                            // What stands still in a frame moves with it.
                            let own = mix(own ^ stand(cx, visible, slot_of(entry[0])));
                            let blocks = covers(Some(batch), entry);
                            for (sum, _) in shows.iter_mut().zip(bits(&blocks)).filter(|(_, b)| *b)
                            {
                                *sum = own.wrapping_add(*sum);
                            }
                        }
                    }
                    if stills != 0 {
                        out.runs.push(Run {
                            count: stills,
                            ..*run
                        });
                    }
                    if stills != run.count {
                        self.movers.push(Run {
                            first: run.first.saturating_add(stills),
                            count: run.count.saturating_sub(stills),
                            ..*run
                        });
                    }
                }
                // A cascade that moves on takes along what it has; only what is new in it is drawn.
                let new = moved_by.and_then(|by| {
                    let had = shown.as_deref()?;
                    let new = unlike(had, &shows, by, unit.size);
                    // Where nothing was and nothing comes, nothing is copied.
                    let mut some = filled(&shows);
                    add(&mut some, &filled(had));
                    few(&new).then_some((by, new, some))
                });
                if let Some((_, new, _)) = &new {
                    let mut kept = from;
                    for at in from..out.runs.len() {
                        let Some(mut run) = out.runs.get(at).copied() else {
                            continue;
                        };
                        let entries =
                            run.first as usize..run.first.saturating_add(run.count) as usize;
                        let list = self.list.get_mut(entries).unwrap_or_default();
                        let batch = batch_of(&run);
                        run.count = still_first(list, |entry| {
                            covers(batch, entry)
                                .iter()
                                .zip(new)
                                .any(|(a, b)| a & b != 0)
                        });
                        if run.count != 0
                            && let Some(place) = out.runs.get_mut(kept)
                        {
                            *place = run;
                            kept = kept.saturating_add(1);
                        }
                    }
                    out.runs.truncate(kept);
                    from_cache = true;
                }
                if let Some(shown) = shown.as_deref_mut().filter(|_| from_cache && sums) {
                    *shown = shows;
                }
                let middle = out.runs.len();
                out.runs.append(&mut self.movers);
                let written = cx
                    .write_view(view, &state.cells)
                    .and_then(|view| Ok((view, cx.ring().write_list(&self.list, 0)?)));
                let (view, list) = match written {
                    Ok(written) => written,
                    Err(error @ RenderError::LimitExceeded { .. }) => {
                        cx.skipped("shadow map", 1, error);
                        // The next frame tries again.
                        unit.forget();
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                let draw = TileDraw {
                    view,
                    place,
                    list: list.start,
                    runs: [from, middle, out.runs.len()],
                    casters: Casters::All,
                    from_cache,
                    keeps: new.is_some(),
                    parts: [0; 2],
                    from: new.map_or([0; 2], |(by, ..)| by),
                    there: [0; 2],
                    back: [0; 2],
                };
                let mut parts_of = |blocks: &Blocks| {
                    let from = out.parts.len();
                    parts(blocks, unit.size, &mut out.parts);
                    [from, out.parts.len()]
                };
                let mut part = parts_of(&WHOLE);
                if let Some((_, new, some)) = &new {
                    // In the atlas is also what moved there the last time; and what is new is drawn, not copied.
                    let mut there = *some;
                    add(&mut there, &tile.touched.unwrap_or(WHOLE));
                    for (row, new) in there.iter_mut().zip(new) {
                        *row &= !new;
                    }
                    tile.pays = true;
                    tile.cached = Some(tile.now.still);
                    out.shifts.push(TileDraw {
                        casters: Casters::Still,
                        from_cache: false,
                        parts: parts_of(new),
                        there: parts_of(&coarse(&there)),
                        back: parts_of(&coarse(some)),
                        ..draw
                    });
                } else if from_cache {
                    tile.pays = tile.cached == Some(tile.now.still);
                    if !tile.pays {
                        tile.cached = Some(tile.now.still);
                        out.cache.push(TileDraw {
                            casters: Casters::Still,
                            from_cache: false,
                            parts: part,
                            ..draw
                        });
                    } else if let Some(mut both) = tile.touched {
                        // The rest of the tile is what the cache has.
                        add(&mut both, &touched);
                        part = parts_of(&both);
                    }
                }
                tile.touched = from_cache.then_some(touched);
                out.tiles.push(TileDraw {
                    casters: if from_cache {
                        Casters::Moving
                    } else {
                        Casters::All
                    },
                    parts: part,
                    ..draw
                });
                *budget = budget.saturating_sub(1);
                let mut key = [0u8; 16];
                let mut w = ByteWriter::new(&mut key);
                for word in [place.x, place.y, place.size, 0] {
                    w.u32(word);
                }
                cx.capture(&key);
            }
            tile.drawn = tile.now;
        }
        unit.drawn = Some(fit);
        unit.fresh = true;
        unit.waited = 0;
        Ok(())
    }

    /// The unit at `at` waits for a later frame.
    fn put_off(&mut self, cx: &mut PrepareContext<'_>, at: usize) {
        if let Some(Some(unit)) = self.units.get_mut(at) {
            unit.waited = unit.waited.saturating_add(1);
            let tiles = unit.tiles().iter().filter(|tile| !tile.now.is_empty());
            let tiles = u32::try_from(tiles.count()).unwrap_or(u32::MAX);
            let counts = &mut cx.counters().shadows;
            counts.postponed = counts.postponed.saturating_add(tiles);
        }
    }

    /// Finds places for the unit at `at`, of the size it should have or of a smaller one. For one without
    /// any, lamps that nobody sees make room, and one that matters less begins to leave.
    fn find_place(&mut self, at: usize) -> bool {
        let Some(Some(unit)) = self.units.get_mut(at) else {
            return false;
        };
        let (count, had, score) = (unit.count, unit.size, unit.score);
        let (sun, aside) = (matches!(unit.owner, Owner::Sun { .. }), unit.aside);
        let size = if had != 0 {
            unit.resized(&self.squares)
        } else {
            let target = unit.target;
            loop {
                let mut size = target;
                while size > MIN_TILE && (self.squares.room(size) as usize) < count {
                    size /= 2;
                }
                if self.squares.room(size) as usize >= count {
                    break Some(size);
                }
                if !self.free_idle() {
                    break None;
                }
            }
        };
        let Some(size) = size else {
            if had == 0 && !aside {
                self.make_leave(sun, score);
            }
            return false;
        };
        let Some(Some(unit)) = self.units.get_mut(at) else {
            return false;
        };
        // A smaller one has room where it was.
        unit.free(&mut self.squares);
        for tile in unit.tiles.iter_mut().take(count) {
            tile.place = self.squares.take(size);
        }
        unit.size = size;
        true
    }

    /// Frees the place of the least of the lamps that nobody sees.
    fn free_idle(&mut self) -> bool {
        let lamps = self.units.iter_mut().take(LAMPS).flatten();
        let least = lamps
            .filter(|unit| unit.wanted.is_none() && unit.size != 0)
            .min_by(|a, b| a.score.total_cmp(&b.score));
        let Some(least) = least else {
            return false;
        };
        least.free(&mut self.squares);
        true
    }

    /// Lets the shadow of the least lamp fade, if it matters less than `score` or is for the `sun`. One at a
    /// time, and none while others are about to become smaller.
    fn make_leave(&mut self, sun: bool, score: f32) {
        let mut units = self.units.iter().flatten();
        if units.any(|unit| unit.size != 0 && (unit.leaves || unit.size > unit.target)) {
            return;
        }
        let lamps = self.units.iter_mut().take(LAMPS).flatten();
        let least = lamps
            .filter(|unit| unit.size != 0 && (sun || unit.score < score))
            .min_by(|a, b| a.score.total_cmp(&b.score));
        if let Some(least) = least {
            least.leaves = true;
        }
    }

    /// Lets shadows come and go, and notes who has none.
    fn step_lamps(&mut self, cx: &mut PrepareContext<'_>, lights: &mut Lights, step: f32) {
        self.without.clear();
        for unit in self.units.iter_mut().take(LAMPS) {
            let Some(lamp) = unit else { continue };
            let Owner::Lamp(id) = lamp.owner else {
                continue;
            };
            if lamp.wanted.is_none() {
                // Nobody sees how it comes back.
                (lamp.leaves, lamp.strength) = (false, 1.0);
            } else if lamp.leaves {
                lamp.strength -= step;
                if lamp.strength <= 0.0 || lamp.drawn.is_none() {
                    lamp.free(&mut self.squares);
                    lights.set_shadow(cx, id, 0);
                    self.without.push(id);
                    *unit = None;
                }
            } else if lamp.drawn.is_some() {
                lamp.strength = (lamp.strength + step).min(1.0);
            } else {
                // Seen without: its shadow must not jump into the picture.
                lamp.strength = 0.0;
            }
        }
        // Those beyond the last number, and those that found none.
        let units = &self.units;
        let owns = |id: LightId| {
            let mut lamps = units.iter().take(LAMPS).flatten();
            lamps.any(|unit| unit.owner == Owner::Lamp(id))
        };
        let none = self.candidates.iter();
        let none = none.filter(|candidate| candidate.lamp.number == 0);
        self.without
            .extend(none.map(|c| c.lamp.id).filter(|id| !owns(*id)));
    }

    /// Gets the pipelines for what is drawn, and the cache once something is to be in it.
    fn need(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        batches: &[Option<Batch>],
        out: &mut ShadowDraws,
    ) -> Result<(), RenderError> {
        let Some(on_device) = &mut self.on_device else {
            return Ok(());
        };
        if !out.cache.is_empty() && on_device.cache.is_none() {
            match make_map(cx.device(), on_device.size, "3d shadow cache") {
                Ok(map) => on_device.cache = Some(map),
                Err(error) if error.is_device_lost() => return Err(error),
                Err(error) => {
                    // Everything is drawn anew from now on. Who did not ask for it hears nothing of it.
                    if self.says {
                        cx.skipped("shadow cache", 1, error.clone());
                        self.no_cache = Some(error);
                    }
                    self.room = Room {
                        asks: ASKS_AGAIN,
                        size: on_device.size,
                        ..Room::default()
                    };
                    self.forget_cache();
                    out.cache.clear();
                    for tile in &mut out.tiles {
                        tile.from_cache = false;
                        tile.casters = Casters::All;
                        tile.keeps = false;
                    }
                }
            }
        }
        let mut wanted = [false; PIPELINES];
        let mut want = |at: usize| {
            if let Some(wanted) = wanted.get_mut(at) {
                *wanted = true;
            }
        };
        if !out.tiles.is_empty() {
            want(CLEAR);
        }
        let (mut draws, mut instances) = (0u32, 0u32);
        for tile in out.cache.iter().chain(&out.shifts).chain(&out.tiles) {
            for run in out.runs.get(tile.drawn()).unwrap_or_default() {
                if let Some(batch) = batches.get(run.batch as usize).and_then(Option::as_ref) {
                    let layout = (batch.gpu.compact, batch.skinned());
                    want(if batch.is_impostor(run.level) {
                        PICTURES
                    } else {
                        pipeline_of(batch.key.cut.holed(), layout)
                    });
                    draws = draws.saturating_add(1);
                    instances = instances.saturating_add(run.count);
                }
            }
        }
        let count = |tiles: &[TileDraw]| u32::try_from(tiles.len()).unwrap_or(u32::MAX);
        let counts = &mut cx.counters().shadows;
        counts.drawn = count(&out.tiles);
        counts.cache_draws = count(&out.cache).saturating_add(count(&out.shifts));
        counts.moved_on = count(&out.shifts);
        let cached = out.tiles.iter().filter(|tile| tile.from_cache).count();
        counts.cached = u32::try_from(cached).unwrap_or(u32::MAX);
        (counts.draws, counts.instances) = (draws, instances);
        for (at, wanted) in wanted.into_iter().enumerate() {
            if wanted {
                let found = self.pipeline(cx, pipelines, at)?;
                if let Some(place) = out.pipelines.get_mut(at) {
                    *place = found;
                }
            }
        }
        Ok(())
    }

    /// At the start: registers the pipelines of the maps, if the shaders can read them.
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        pipelines: &Pipelines,
    ) -> Result<(), RenderError> {
        self.reset();
        if pipelines.scene.scene_with_shadows.is_some() {
            for at in 0..SHOW {
                let _ = optional(self.key(cx, pipelines, at))?;
            }
        }
        Ok(())
    }

    /// Starts what shadows of `batches` will take, for settings that turn them on.
    pub(crate) fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        batches: &[Option<Batch>],
    ) -> Result<(), RenderError> {
        let mut wanted = [false; PIPELINES];
        let casts = batches.iter().flatten().filter_map(|batch| {
            batch.casts()?;
            let layout = (batch.gpu.compact, batch.skinned());
            Some(pipeline_of(batch.key.cut.holed(), layout))
        });
        for at in casts.chain([CLEAR]) {
            if let Some(wanted) = wanted.get_mut(at) {
                *wanted = true;
            }
        }
        for at in (0..PIPELINES)
            .zip(wanted)
            .filter_map(|(at, w)| w.then_some(at))
        {
            let key = self.key(cx, pipelines, at)?;
            cx.prepare_settings(key)?;
        }
        Ok(())
    }

    /// A pipeline, which is made here and now if nobody did that before.
    fn pipeline(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        at: usize,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        if self.on_device.is_none() {
            return Ok(None);
        }
        let Some(key) = self.key(cx, pipelines, at)? else {
            return Ok(None);
        };
        cx.compile_now([key])?;
        Ok(cx.pipeline(key, None))
    }

    fn key(
        &mut self,
        cx: &mut impl Registry,
        pipelines: &Pipelines,
        at: usize,
    ) -> Result<Option<PipelineKey>, RenderError> {
        let fixed = match self.fixed {
            Some(fixed) => fixed,
            None => *self
                .fixed
                .insert(Fixed::new(cx.device(), pipelines.scene.view)?),
        };
        let Some(key) = self.keys.get_mut(at) else {
            return Ok(None);
        };
        Ok(Some(match *key {
            Some(key) => key,
            None => {
                let made = match at {
                    CLEAR => {
                        let module = pipelines.no_module();
                        let depth = depth_state(true, CompareFunction::Always);
                        cx.register_pipeline(
                            "pragma::shadow_tile",
                            &[],
                            &RenderPipelineDescriptor {
                                label: Some("3d shadow tile"),
                                layout: fixed.clear,
                                vertex: VertexState {
                                    module,
                                    entry_point: Some("vs"),
                                    buffers: &[],
                                },
                                primitive: PrimitiveState::default(),
                                depth_stencil: Some(depth),
                                multisample: MultisampleState::default(),
                                fragment: None,
                            },
                        )
                    }
                    SHOW => {
                        let module = pipelines.no_module();
                        cx.register_pipeline(
                            "pragma::shadow_view",
                            &[],
                            &RenderPipelineDescriptor {
                                label: Some("3d shadow atlas view"),
                                layout: fixed.show,
                                vertex: VertexState {
                                    module,
                                    entry_point: Some("vs"),
                                    buffers: &[],
                                },
                                primitive: PrimitiveState::default(),
                                depth_stencil: None,
                                multisample: MultisampleState::default(),
                                fragment: Some(FragmentState {
                                    module,
                                    entry_point: Some("fs"),
                                    targets: SceneLayouts::color_targets(false),
                                }),
                            },
                        )
                    }
                    PICTURES => pipelines.impostor_shadow(&mut |root, defs, desc| {
                        cx.register_pipeline(root, defs, desc)
                    }),
                    _ => {
                        let masked = at >= LAYOUTS.len();
                        let layout = LAYOUTS.get(at.rem_euclid(LAYOUTS.len())).copied();
                        let layout = layout.unwrap_or((true, false));
                        pipelines.shadow_depth(masked, layout, &mut |root, defs, desc| {
                            cx.register_pipeline(root, defs, desc)
                        })
                    }
                };
                *key.insert(made?)
            }
        }))
    }

    /// Adds the table of a view to `bytes`, or nothing if nothing in it has a shadow; whether it did.
    /// It looks `step` texels beside the place.
    pub(crate) fn write_table(
        &mut self,
        bytes: &mut Vec<u8>,
        camera: CameraId,
        origin: DVec3,
        step: [f32; 2],
    ) -> bool {
        let Some(on_device) = self.on_device.filter(|_| self.active) else {
            return false;
        };
        let across = 1.0 / on_device.size.max(1) as f32;
        let rect = |tile: &Tile, last: f32| {
            let place = tile.place.filter(|_| !tile.drawn.is_empty());
            place.map_or([0.0, 0.0, 0.0, last], |place| {
                let [x, y, size] = [place.x, place.y, place.size].map(|n| n as f32 * across);
                let [right, down] = step.map(|n| n * across);
                [x + right, y + down, size, last]
            })
        };
        self.rows.clear();
        self.rows.push([0.0; 4]);
        let mut cascades = 0usize;
        let mut any = false;
        let wide = self.settings.wide_lamps;
        let suns = self.units.iter().skip(LAMPS).flatten();
        let own = suns.filter_map(|unit| match unit.owner {
            Owner::Sun {
                camera: of,
                cascade,
            } if of == camera => Some((cascade, unit)),
            _ => None,
        });
        for (cascade, unit) in own {
            cascades = cascades.max(cascade.saturating_add(1));
            let Some(fit) = unit.drawn else {
                // Nothing is in it: the next one has what is here.
                self.rows
                    .extend([[0.0, 0.0, 0.0, 2.0], [0.0; 4], [0.0; 4], [0.0; 4]]);
                continue;
            };
            any = true;
            self.rows.extend(fit.sun_rows(origin));
            let texel = fit.texel(if unit.size == 0 {
                unit.target
            } else {
                unit.size
            });
            let tile = unit.tiles().first().copied().unwrap_or_default();
            self.rows.push(rect(&tile, texel));
        }
        self.rows.resize(HEAD_ROWS, [0.0; 4]);
        let mut lamps = self.units.iter().take(LAMPS);
        let used = |unit: &Unit| unit.drawn.is_some() && unit.strength > 0.0;
        // Also of those that have no shadow yet: their lights have their numbers.
        let last = lamps.rposition(Option::is_some);
        let count = last.map_or(0, |last| last.saturating_add(1));
        for unit in self.units.iter().take(count) {
            let from = self.rows.len();
            if let Some((unit, fit)) = unit
                .as_ref()
                .filter(|unit| used(unit))
                .and_then(|unit| Some((unit, unit.drawn?)))
            {
                any = true;
                let strength = if unit.count == 1 {
                    unit.strength
                } else {
                    -unit.strength
                };
                let size = unit.size.max(MIN_TILE);
                self.rows.extend(fit.lamp_rows(origin, size, strength));
                self.rows
                    .extend(unit.tiles().iter().map(|tile| rect(tile, fit.near())));
                if let ([_], Some(rect)) = (unit.tiles(), self.rows.last()) {
                    let rows = fit.spot_rows(*rect);
                    self.rows.extend(rows);
                }
            }
            self.rows.resize(from.saturating_add(LAMP_ROWS), [0.0; 4]);
        }
        if !any {
            return false;
        }
        if let Some(head) = self.rows.first_mut() {
            *head = [
                // `WIDE_LAMPS` in `shadows.slang`.
                if wide { 8.0 } else { 0.0 } + cascades as f32,
                across,
                self.settings.normal_bias,
                self.settings.light_bias,
            ];
        }
        let rows = self.rows.iter().take(SHADOW_TABLE_ROWS);
        bytes.extend(rows.flatten().flat_map(|n| n.to_le_bytes()));
        true
    }

    /// The passes that draw the shadow maps, before all views.
    pub(crate) fn build(&self, graph: &mut RenderGraphBuilder, scene: &ShadowWork) {
        let Some(on_device) = self.on_device.filter(|_| self.active) else {
            return;
        };
        let import = |graph: &mut RenderGraphBuilder, name, map: &Map| {
            let desc = TextureDesc::new(on_device.size, on_device.size, SCENE_DEPTH_FORMAT);
            graph.import_texture(
                name,
                ImportedTexture {
                    view: map.view,
                    desc,
                    usage: MAP_USAGE,
                },
            )
        };
        let load = |map: &Map| {
            if map.new {
                DepthLoad::Clear(0.0)
            } else {
                DepthLoad::Load
            }
        };
        let mut cache = None;
        if let Some(map) = &on_device.cache {
            let mut texture = import(graph, "3d shadow cache", map);
            if scene.cache {
                let mut pass = graph.raster_pass("3d shadow cache");
                texture = pass.write_depth(texture, load(map));
                pass.record(|cx, rp| {
                    let scene = cx.data::<SceneData>()?;
                    draw_tiles(cx, rp, scene, &scene.shadows.cache, false)
                });
            }
            cache = Some(texture);
        }
        let mut atlas = import(graph, "3d shadow atlas", &on_device.atlas);
        let textures = on_device
            .cache
            .map(|cache| (cache.texture, on_device.atlas.texture));
        if let (true, Some(from), Some((stills, whole))) = (scene.shifts, cache, textures) {
            // In the atlas: what both have, from where it was, and what is new. Then all of it into the cache.
            let mut pass = graph.transfer_pass("3d shadow shift");
            pass.copy_from_texture(from);
            atlas = pass.copy_to_texture(atlas);
            pass.record(move |cx, copies| {
                let scene = cx.data::<SceneData>()?;
                let draws = &scene.shadows;
                let rects = draws.shifts.iter().flat_map(|tile| {
                    let beside = |n: u32, by: i32| n.saturating_add_signed(by);
                    draws
                        .parts_of(tile.there)
                        .iter()
                        .map(move |[x, y, wide, high]| {
                            let from =
                                corner(tile, beside(*x, tile.from[0]), beside(*y, tile.from[1]));
                            (from, corner(tile, *x, *y), [*wide, *high])
                        })
                });
                copy_parts(copies, (stills, whole), rects);
                Ok(())
            });
            let mut pass = graph.raster_pass("3d shadow strips");
            atlas = pass.write_depth(atlas, DepthLoad::Load);
            pass.record(move |cx, rp| {
                let scene = cx.data::<SceneData>()?;
                draw_tiles(cx, rp, scene, &scene.shadows.shifts, true)
            });
            let mut pass = graph.transfer_pass("3d shadow shifted");
            pass.copy_from_texture(atlas);
            cache = Some(pass.copy_to_texture(from));
            pass.record(move |cx, copies| {
                let scene = cx.data::<SceneData>()?;
                let draws = &scene.shadows;
                let rects = draws
                    .shifts
                    .iter()
                    .flat_map(|tile| draws.places(tile, tile.back));
                copy_parts(copies, (whole, stills), rects);
                Ok(())
            });
        }
        if let (true, Some(from), Some((stills, whole))) = (scene.copies, cache, textures) {
            let mut pass = graph.transfer_pass("3d shadow copies");
            pass.copy_from_texture(from);
            atlas = pass.copy_to_texture(atlas);
            pass.record(move |cx, copies| {
                let scene = cx.data::<SceneData>()?;
                let draws = &scene.shadows;
                let tiles = draws
                    .tiles
                    .iter()
                    .filter(|tile| tile.from_cache && !tile.keeps);
                let rects = tiles.flat_map(|tile| draws.places(tile, tile.parts));
                copy_parts(copies, (stills, whole), rects);
                Ok(())
            });
        }
        if scene.tiles || on_device.atlas.new {
            let mut pass = graph.raster_pass("3d shadows");
            atlas = pass.write_depth(atlas, load(&on_device.atlas));
            pass.record(move |cx, rp| {
                let scene = cx.data::<SceneData>()?;
                draw_tiles(cx, rp, scene, &scene.shadows.tiles, false)
            });
        }
        graph.set_slot::<ShadowAtlas>(atlas);
    }

    /// Shows the atlas in a corner of a view.
    pub(crate) fn show(&self, graph: &mut RenderGraphBuilder) -> Result<(), RenderError> {
        let (Some(fixed), Some(atlas)) = (
            self.fixed.filter(|_| self.active),
            graph.written_slot::<ShadowAtlas>(),
        ) else {
            return Ok(());
        };
        let color = graph.slot::<SceneColor>()?;
        let mut pass = graph.raster_pass("3d shadow atlas view");
        let group = pass.bind_group(fixed.show_group, &[(0, GraphBinding::Texture(atlas))]);
        let color = pass.write_color(color, ColorLoad::Load);
        pass.record(move |cx, rp| {
            let scene = cx.data::<SceneData>()?;
            let pipeline = scene.shadows.pipelines.get(SHOW).copied().flatten();
            let (Some(pipeline), Some(view)) = (pipeline, cx.view()) else {
                return Ok(());
            };
            let (width, height) = view.scene_size();
            let side = (width.min(height) as f32 * 0.45).floor();
            rp.set_viewport(8.0, height as f32 - side - 8.0, side, side, 0.0, 1.0);
            rp.set_pipeline(pipeline);
            let (group_0, offset) = cx.view_bind_group();
            rp.set_bind_group(0, group_0, &[offset]);
            rp.set_bind_group(1, cx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }
}

/// What the passes of a frame have to do, for [`Shadows::build`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ShadowWork {
    cache: bool,
    tiles: bool,
    copies: bool,
    shifts: bool,
}

impl ShadowWork {
    pub(crate) fn of(draws: &ShadowDraws) -> Self {
        Self {
            cache: !draws.cache.is_empty(),
            tiles: !draws.tiles.is_empty(),
            copies: draws
                .tiles
                .iter()
                .any(|tile| tile.from_cache && !tile.keeps),
            shifts: !draws.shifts.is_empty(),
        }
    }
}

const fn number(at: usize) -> u32 {
    (at as u32).saturating_add(1)
}

fn at(number: u32) -> Option<usize> {
    number.checked_sub(1).map(|at| at as usize)
}

/// What the views see of a lamp, if they do.
fn look(
    cx: &PrepareContext<'_>,
    lamp: &Lamp,
    views: &[(CameraId, Query)],
    volumes: &mut [Seen],
) -> Option<Candidate> {
    let mut found = None::<Candidate>;
    let (offset, radius) = lamp.cone.map_or((Vec3::ZERO, lamp.reach), |cone| {
        cone.sphere(Vec3::ZERO, lamp.reach)
    });
    for ((camera, query), seen) in views.iter().zip(volumes) {
        let aside = *camera == eye();
        if !lamp.layers.intersects(query.layers) {
            continue;
        }
        if seen.last.as_ref().is_none_or(|(of, _)| *of != lamp.frame) {
            seen.last = Some((lamp.frame, cx.volume_in(&seen.volume, lamp.frame)));
        }
        let Some((_, Some(space))) = &seen.last else {
            continue;
        };
        if !space.touches(lamp.position + offset.as_dvec3(), radius.into()) {
            continue;
        }
        let away = space.relative(lamp.position).length();
        let near = away.max(1.0);
        let small = (lamp.reach / away.max(1.0e-3)).min(1.0);
        let score = lamp.matters * lamp.brightness / (near * near) * small;
        let local = space.at(lamp.position);
        // The pixels of a metre, where the light comes the nearest to the camera but for its middle.
        let pixels = if local.perspective() {
            local.pixels() / (away - lamp.reach).max(lamp.reach * 0.5)
        } else {
            local.pixels()
        };
        if aside && found.is_some() {
            // It comes last. A shadow is as the cameras want it.
            continue;
        }
        let score = if aside {
            score * EYE_SCORE * EYE_SCORE
        } else {
            score
        };
        if let Some(known) = &mut found {
            known.score = known.score.max(score);
            known.ideal = known.ideal.max(pixels);
            known.layers = known.layers.with(query.layers);
            continue;
        }
        let pose = cx.frame_pose(lamp.frame)?;
        let origin = pose.transform_point3(lamp.position);
        let cone = lamp.cone.map(|cone| (cone.direction, cone.cos, cone.sin));
        let (fit, tiles) = Fit::lamp(origin, pose.rotation, cone, lamp.reach);
        found = Some(Candidate {
            lamp: *lamp,
            score,
            ideal: pixels,
            fit,
            tiles,
            layers: query.layers,
            aside,
        });
    }
    // The width of a tile half way to where the light ends.
    let mut found = found?;
    found.ideal *= found.fit.texel(1) * lamp.reach * 0.5;
    Some(found)
}

/// Says where the shadow of a lamp should look from and how large it should be.
fn aim(unit: &mut Unit, candidate: &Candidate, settings: &ShadowSettings) {
    let same = unit
        .drawn
        .filter(|drawn| candidate.fit.turned_only(drawn, candidate.tiles > 1));
    unit.wanted = Some((same.unwrap_or(candidate.fit), candidate.layers));
    unit.score = candidate.score;
    unit.aside = candidate.aside;
    unit.reach = candidate.lamp.reach;
    let most = if candidate.tiles == 1 {
        settings.lamp_size
    } else {
        settings.lamp_size / 2
    };
    let most = most.max(MIN_TILE);
    let ideal = candidate.ideal.clamp(MIN_TILE as f32, most as f32);
    let now = unit.ideal as f32;
    if unit.ideal > most || ideal > now * RESIZE || ideal * RESIZE * 2.0 < now {
        // The nearest power of two.
        let steps = pragma_math::scalar::log2(ideal / MIN_TILE as f32);
        let steps = pragma_math::scalar::round(steps) as u32;
        unit.ideal = MIN_TILE.checked_shl(steps).unwrap_or(most).min(most);
    }
}

fn casts(batches: &[Option<Batch>], run: &Run) -> Option<bool> {
    batches.get(run.batch as usize)?.as_ref()?.casts()
}

/// Mixes the bits of a number well: the end of SplitMix64.
const fn mix(n: u64) -> u64 {
    let n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    n ^ (n >> 31)
}

/// What an object looks like in a shadow map, by its entry in a list: a number that is another one after a change.
fn sign((visible, materials): (&Shared, &Materials), batch: &Batch, level: u8, word: u32) -> u64 {
    let slot = slot_of(word);
    // The holes are in the material.
    let holes = match visible.holed(slot) {
        Some(material) if batch.key.cut.holed() => materials.holes_of(material),
        _ => 0,
    };
    let own = u64::from(level) << 32 | u64::from(word);
    let own = mix(own.wrapping_add(0x9e37_79b9_7f4a_7c15));
    mix(own ^ mix(visible.changed(slot) ^ mix(holes)))
}

/// Where the frame of the object in `slot` is; 0 in the world itself.
fn stand(cx: &PrepareContext<'_>, visible: &Shared, slot: u32) -> u64 {
    let pose = visible
        .home(slot)
        .and_then(|frame| cx.frame_pose(Some(frame)));
    pose.map_or(0, |pose| pose_bits(&pose))
}

fn pose_bits(pose: &DIsometry3) -> u64 {
    let place = pose.translation.to_array().into_iter();
    let turn = pose.rotation.to_array();
    place
        .chain(turn)
        .fold(0u64, |all, n| mix(all ^ n.to_bits()))
}

/// What the view at `at` shows. The order of its list does not matter.
fn content(
    cx: &PrepareContext<'_>,
    (visible, materials): (&Shared, &Materials),
    batches: &[Option<Batch>],
    at: usize,
    frame: Option<u64>,
) -> Content {
    let mut content = Content::default();
    let Some(state) = visible.view(at) else {
        return content;
    };
    for run in &state.runs {
        let batch = batches.get(run.batch as usize).and_then(Option::as_ref);
        let Some((batch, still)) = batch.and_then(|batch| Some((batch, batch.casts()?))) else {
            continue;
        };
        let entries = run.first as usize..run.first.saturating_add(run.count) as usize;
        let (mut standing, mut moving) = ((0u64, 0u32), (0u64, 0u32));
        for [word, _] in state.list.get(entries).unwrap_or_default() {
            let slot = slot_of(*word);
            let rests = still || frame.is_some_and(|frame| visible.rests(slot, frame));
            let (sum, count) = if rests { &mut standing } else { &mut moving };
            *sum = sum.wrapping_add(sign((visible, materials), batch, run.level, *word));
            *count = count.wrapping_add(1);
        }
        let triangles = u32::try_from(batch.indices(run.level).len() / 3).unwrap_or(u32::MAX);
        let triangles = triangles.saturating_mul(standing.1);
        content.triangles = content.triangles.saturating_add(triangles);
        content.says |= still && standing.1 != 0;
        content.still = content.still.wrapping_add(standing.0);
        content.stills = content.stills.saturating_add(standing.1);
        content.moving = content.moving.wrapping_add(moving.0);
        content.movers = content.movers.saturating_add(moving.1);
    }
    // What stands still in a frame moves with it.
    let mut last: Option<SpatialFrameId> = None;
    for cell in &state.cells {
        let Some((Some(frame), _)) = cx.cell_place(*cell) else {
            continue;
        };
        if last.replace(frame) == Some(frame) {
            continue;
        }
        if let Some(pose) = cx.frame_pose(Some(frame)) {
            let bits = pose_bits(&pose);
            for (hash, count) in [
                (&mut content.still, content.stills),
                (&mut content.moving, content.movers),
            ] {
                if count != 0 {
                    *hash = hash.wrapping_add(bits);
                }
            }
        }
    }
    content
}

/// Puts what stands still to the front, and says how much that is.
fn still_first(list: &mut [[u32; 2]], still: impl Fn(&[u32; 2]) -> bool) -> u32 {
    let mut stills = 0usize;
    for at in 0..list.len() {
        if list.get(at).is_some_and(&still) {
            list.swap(stills, at);
            stills = stills.saturating_add(1);
        }
    }
    u32::try_from(stills).unwrap_or(u32::MAX)
}

/// Draws `tiles`; with `strips` only the parts of them that are new.
fn draw_tiles(
    cx: &PassContext<'_>,
    rp: &mut RenderPass<'_>,
    scene: &SceneData,
    tiles: &[TileDraw],
    strips: bool,
) -> Result<(), RenderError> {
    let draws = &scene.shadows;
    let ready = |at: usize| draws.pipelines.get(at).copied().flatten();
    // Its layout has the scene, which nothing here reads.
    let Some((group_1, offset_1)) = scene.views().next().map(|view| view.bind_group()) else {
        return Ok(());
    };
    for tile in tiles {
        let Place { x, y, size } = tile.place;
        let side = size as f32;
        rp.set_viewport(x as f32, y as f32, side, side, 0.0, 1.0);
        rp.set_scissor_rect(x, y, size, size);
        let parts = draws.parts_of(tile.parts);
        let whole = [[0, 0, size, size]];
        let parts = if strips { parts } else { &whole };
        // What comes from the cache is there already.
        if let Some(pipeline) = ready(CLEAR).filter(|_| !tile.from_cache) {
            rp.set_pipeline(pipeline);
            for [px, py, wide, high] in parts {
                let [x, y] = corner(tile, *px, *py);
                rp.set_scissor_rect(x, y, *wide, *high);
                rp.draw(0..3, 0..1);
            }
        }
        for [px, py, wide, high] in parts {
            let [x, y] = corner(tile, *px, *py);
            rp.set_scissor_rect(x, y, *wide, *high);
            let mut state = DrawState::new(cx);
            let (group, offset) = cx.view_bind_group_at(tile.view);
            state.bind_group(rp, 0, group, &[offset]);
            state.bind_group(rp, 1, group_1, &[offset_1]);
            state.bind_group(rp, 3, cx.instance_bind_group(), &[0]);
            let runs = draws.runs.get(tile.drawn());
            let mut bound = false;
            for draw in scene.draws_of(runs.unwrap_or_default(), tile.list) {
                let picture = draw.is_impostor();
                let masked = draw.cut().holed();
                let of = if picture {
                    PICTURES
                } else {
                    pipeline_of(masked, draw.layout())
                };
                let Some(pipeline) = ready(of) else {
                    continue;
                };
                state.pipeline(rp, pipeline);
                if masked || !bound {
                    // That of a picture has another layout.
                    bound = !picture;
                    state.bind_group(rp, 2, draw.group(), &[]);
                }
                draw.draw(rp, &mut state);
            }
        }
    }
    Ok(())
}

/// A place in a tile as one of the atlas.
const fn corner(tile: &TileDraw, x: u32, y: u32) -> [u32; 2] {
    [
        tile.place.x.saturating_add(x),
        tile.place.y.saturating_add(y),
    ]
}

/// Copies the rectangles of the first number from the first texture to the second one.
fn copy_parts(
    pass: &mut CopyPass<'_>,
    (from, to): (Texture, Texture),
    rects: impl Iterator<Item = Copied>,
) {
    let at = |texture, [x, y]: [u32; 2]| TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: Origin3d { x, y, z: 0 },
    };
    for (source, target, [width, height]) in rects {
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        pass.copy_texture_to_texture(at(from, source), at(to, target), size);
    }
}

/// The still part goes from one map into the other.
const MAP_USAGE: TextureUsages = TextureUsages::RENDER_ATTACHMENT
    .union(TextureUsages::TEXTURE_BINDING)
    .union(TextureUsages::COPY_SRC)
    .union(TextureUsages::COPY_DST);

fn make_map(device: &mut Device, size: u32, label: &str) -> Result<Map, RenderError> {
    let most = device.limits().max_texture_dimension_2d;
    if size > most {
        return Err(RenderError::limit_exceeded(
            "atlas_size",
            size.into(),
            most.into(),
        ));
    }
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        format: SCENE_DEPTH_FORMAT,
        usage: MAP_USAGE,
        ..TextureDescriptor::default()
    })?;
    match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
        Ok(view) => Ok(Map {
            texture,
            view,
            new: true,
        }),
        Err(error) => {
            let _ = device.destroy_texture(texture);
            Err(error.into())
        }
    }
}

/// Whether nothing refers to them any more, so that they are gone now.
fn destroyed(device: &mut Device, texture: Texture, view: TextureView) -> bool {
    let _ = device.destroy_texture_view(view);
    device.destroy_texture(texture).is_ok()
}

impl OnDevice {
    fn new(device: &mut Device, size: u32) -> Result<Self, RenderError> {
        Ok(Self {
            size,
            atlas: make_map(device, size, "3d shadow atlas")?,
            cache: None,
        })
    }
}

impl Fixed {
    fn new(device: &mut Device, view: BindGroupLayout) -> Result<Self, RenderError> {
        let mut group = |label| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &[BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        // Read as it is, not compared.
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                }],
            })
        };
        let show_group = group("3d shadow atlas view (group 1)")?;
        let mut layout = |label, groups: &[BindGroupLayout]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
            })
        };
        let clear = layout("3d empty shadow tile", &[])?;
        let show = layout("3d shadow atlas view", &[view, show_group])?;
        Ok(Self {
            clear,
            show_group,
            show,
        })
    }
}
