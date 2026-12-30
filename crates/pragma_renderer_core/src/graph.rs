//! The render graph: passes over versioned virtual resources (DECISIONS.md #12).
//!
//! Declarations are refreshed every frame. Matching shapes reuse the compiler result.
//! Transients with matching descriptors and usage flags may share physical storage after
//! their last live pass. Declare every access and initialize the contents you will read.
//! Physical handles are valid only for the declaring pass. Recording can overlap. Submission follows registration order.

use std::any::TypeId;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, Ordering};

use pragma_rhi::{
    BindGroup, BindGroupLayout, Buffer, BufferBinding, BufferUsages, ComputePass, CopyPass,
    RenderPass, Sampler, TextureFormat, TextureUsages, TextureView,
};

use crate::{FrameInput, FrameTable, LinearRgba, RenderError, ViewDesc, ViewIndex};

/// Why a frame's render graph is invalid. Every error names the pass and the resource.
///
/// ```
/// use pragma_renderer_core::{ColorLoad, RenderGraphBuilder, RenderGraphError, TextureDesc};
/// use pragma_renderer_core::pragma_rhi::TextureFormat;
///
/// let mut graph = RenderGraphBuilder::new();
/// let color = graph.create_texture("color", TextureDesc::new(4, 4, TextureFormat::Rgba8Unorm));
/// let mut first = graph.raster_pass("first");
/// first.write_color(color, ColorLoad::Clear(Default::default()));
/// first.side_effects();
/// drop(first);
/// // `color` (version 0) was superseded by `first`: writing it again is a stale write.
/// let mut second = graph.raster_pass("second");
/// second.write_color(color, ColorLoad::Load);
/// drop(second);
/// assert!(matches!(graph.compile(), Err(RenderGraphError::StaleVersion { .. })));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RenderGraphError {
    /// History requires a dedicated pair of distinct matching views.
    #[error("incompatible or repeated history pair for `{resource}`")]
    #[non_exhaustive]
    InvalidHistory {
        /// History name.
        resource: &'static str,
    },
    /// A pass named a version of a resource that a later write has already superseded.
    #[error("pass `{pass}` uses a stale version of `{resource}` (another pass wrote it since)")]
    #[non_exhaustive]
    StaleVersion {
        /// The pass.
        pass: String,
        /// The resource.
        resource: String,
    },
    /// A pass reads a transient resource that no pass has written.
    #[error("pass `{pass}` reads `{resource}`, which nothing has written")]
    #[non_exhaustive]
    ReadBeforeWrite {
        /// The pass.
        pass: String,
        /// The resource.
        resource: String,
    },
    /// A pass uses one resource in two incompatible ways (sampling an attachment, two
    /// attachments of the same texture).
    #[error("pass `{pass}` uses `{resource}` in conflicting ways")]
    #[non_exhaustive]
    UsageConflict {
        /// The pass.
        pass: String,
        /// The resource.
        resource: String,
    },
    /// Two passes of one view have the same name.
    #[error("two passes are named `{pass}`")]
    #[non_exhaustive]
    DuplicatePass {
        /// The name.
        pass: String,
    },
    /// A blackboard slot that nothing has set.
    #[error("blackboard slot `{slot}` is not set")]
    #[non_exhaustive]
    MissingSlot {
        /// The slot's name.
        slot: &'static str,
    },
    /// An unknown handle or a version the recording pass did not declare.
    #[error("pass `{pass}` uses an unknown or undeclared resource version")]
    #[non_exhaustive]
    UnknownResource {
        /// The pass.
        pass: String,
    },
    /// An imported resource lacks a usage a pass needs.
    #[error("imported `{resource}` lacks a usage that pass `{pass}` needs")]
    #[non_exhaustive]
    MissingUsage {
        /// The pass.
        pass: String,
        /// The resource.
        resource: String,
    },
    /// A resource descriptor with a zero size.
    #[error("`{resource}` has an empty descriptor")]
    #[non_exhaustive]
    EmptyResource {
        /// The resource.
        resource: String,
    },
}

/// A version of a virtual texture of a [`RenderGraphBuilder`]. Every write returns the next
/// version; only the current one may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphTexture {
    pub(crate) index: u32,
    version: u32,
}

/// A version of a virtual buffer of a [`RenderGraphBuilder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphBuffer {
    pub(crate) index: u32,
    version: u32,
}

impl GraphTexture {
    /// The version: 0 for a texture nothing has written yet, 1 for an imported one.
    #[must_use]
    pub const fn version(self) -> u32 {
        self.version
    }
}

impl GraphBuffer {
    /// The version: 0 for a buffer nothing has written yet, 1 for an imported one.
    #[must_use]
    pub const fn version(self) -> u32 {
        self.version
    }
}

/// A transient texture: its physical texture comes from the renderer's pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureDesc {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Texel format.
    pub format: TextureFormat,
    /// Samples of each texel: 1, or 4 for a target that a pass resolves.
    pub samples: u32,
}

impl TextureDesc {
    /// A `width` × `height` texture of `format`.
    #[must_use]
    pub const fn new(width: u32, height: u32, format: TextureFormat) -> Self {
        Self {
            width,
            height,
            format,
            samples: 1,
        }
    }

    /// The texture with `samples` for each texel (DECISIONS.md #130).
    #[must_use]
    pub const fn with_samples(mut self, samples: u32) -> Self {
        self.samples = samples;
        self
    }

    /// A reversed-Z depth target (`Depth32Float`, DECISIONS.md #29).
    #[must_use]
    pub const fn depth(width: u32, height: u32) -> Self {
        Self::new(width, height, TextureFormat::Depth32Float)
    }
}

/// A transient buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferDesc {
    /// Size in bytes.
    pub size: u64,
}

/// A texture imported into the graph: its view, description and the usages it was created
/// with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportedTexture {
    /// The view passes see.
    pub view: TextureView,
    /// Its size and format.
    pub desc: TextureDesc,
    /// The texture's usages.
    pub usage: TextureUsages,
}

/// How a color attachment starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorLoad {
    /// Cleared to a color.
    Clear(LinearRgba),
    /// Keeps the previous version's contents.
    Load,
}

/// How a depth attachment starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DepthLoad {
    /// Cleared to a depth (0 is the far plane of reversed-Z, DECISIONS.md #29).
    Clear(f32),
    /// Keeps the previous version's contents.
    Load,
}

/// A typed blackboard slot: the current version of a scene-wide texture that features meet on
/// instead of depending on each other (DECISIONS.md #13).
pub trait Slot: 'static {
    /// The slot's name in diagnostics.
    const NAME: &'static str;
}

/// The view's HDR scene color (`Rgba16Float`, linear): 3D draws into it, the renderer's output pass
/// (or a post-processing feature) reads it.
///
/// It holds nits times the view's [pre-exposure](crate::ViewDesc::pre_exposure) (DECISIONS.md #111).
/// The alpha says how much of a texel is light of the scene, which the tone curve is for: 1 for a lit
/// surface, 0 for a color that is shown as given (DECISIONS.md #113).
#[derive(Debug)]
pub struct SceneColor;
impl Slot for SceneColor {
    const NAME: &'static str = "SceneColor";
}

/// What the output pass shows a view with, in place of its [exposure](crate::ViewDesc::exposure)
/// (DECISIONS.md #180): two texels of `Rgba32Float`, from a feature that wrote it before the output pass.
///
/// The first: the factor from [`SceneColor`] to display values, then how much of [`SceneBloom`] is mixed in, and
/// how much darker and brighter places are brought to the middle by [`SurroundingLight`], from 0 to 1. The second:
/// the logarithm to base 2 of the nits that are shown as 0.18, and that of the nits for each 1 of the scene color.
/// Colors that are shown as given keep the exposure of the view.
#[derive(Debug)]
pub struct ViewExposure;
impl Slot for ViewExposure {
    const NAME: &'static str = "ViewExposure";
}

/// The light of [`SceneColor`] as it is scattered in a lens, in a texture of any size, for [`ViewExposure`].
#[derive(Debug)]
pub struct SceneBloom;
impl Slot for SceneBloom {
    const NAME: &'static str = "SceneBloom";
}

/// How bright it is around each place of the picture, for [`ViewExposure`]: 16 pictures side by side, one for
/// each part of the range from 2^-14 to 2^18 nits, with the sum of the logarithms to base 2 of what is as bright
/// as that, and the sum of the weights.
#[derive(Debug)]
pub struct SurroundingLight;
impl Slot for SurroundingLight {
    const NAME: &'static str = "SurroundingLight";
}

/// The view's depth (`Depth32Float`, reversed-Z).
#[derive(Debug)]
pub struct SceneDepth;
impl Slot for SceneDepth {
    const NAME: &'static str = "SceneDepth";
}

/// The normals of the surfaces in [`SceneDepth`] (DECISIONS.md #174), in
/// [`SCENE_NORMALS_FORMAT`](crate::SCENE_NORMALS_FORMAT): in the space of the view, with one sample, read
/// with `pragma.normals`. Only for who [asked](crate::PrepareContext::ask), and missing where something
/// was drawn that has none: `screen_normal` of `pragma.screen` finds them in the depth then.
#[derive(Debug)]
pub struct SceneNormals;
impl Slot for SceneNormals {
    const NAME: &'static str = "SceneNormals";
}

/// Where the surfaces in [`SceneDepth`] were in the frame before (DECISIONS.md #184), in
/// [`SCENE_MOTION_FORMAT`](crate::SCENE_MOTION_FORMAT): red and green have how far a point came since then, as
/// parts of the width and the height of the picture, to the right and down, and blue has how much of a texel is
/// something that the motion says nothing about, such as glass, from 0 to 1. Without the
/// [jitter](ViewDesc::jitter) of either frame.
///
/// `Scene3d` of `pragma_renderer_3d` makes it in [`BuildStage::AfterScene`](crate::BuildStage::AfterScene), in
/// [temporal](ViewDesc::is_temporal) views and for who [asks](crate::PrepareContext::ask). It is not set where
/// there is no frame before: in the first one, and after a cut. A feature with surfaces of its own that move draws
/// them over it in the same stage, where [`SceneDepth`] has them.
#[derive(Debug)]
pub struct SceneMotion;
impl Slot for SceneMotion {
    const NAME: &'static str = "SceneMotion";
}

/// The [`ViewExposure`] of the frame before, for what weighs light before this frame's is known. Set from
/// [`BuildStage::AfterScene`](crate::BuildStage::AfterScene) on, in views with an automatic exposure.
#[derive(Debug)]
pub struct LastExposure;
impl Slot for LastExposure {
    const NAME: &'static str = "LastExposure";
}

/// The view's **object-id target** (DECISIONS.md #36, #57): [`OBJECT_ID_FORMAT`](crate::OBJECT_ID_FORMAT)
/// (`R32Uint`), cleared to 0 ("nothing") by the first feature that writes it; each drawn
/// object's index from [`PrepareContext::object_index`](crate::PrepareContext::object_index).
/// Set only for views with [`ViewDesc::with_object_ids`](crate::ViewDesc::with_object_ids) or a
/// pending pick, so features check for it with `graph.slot::<SceneObjectIds>().ok()`. Single
/// sampled: ids are never averaged.
#[derive(Debug)]
pub struct SceneObjectIds;
impl Slot for SceneObjectIds {
    const NAME: &'static str = "SceneObjectIds";
}

/// The view's final target in display space (the surface's texture).
#[derive(Debug)]
pub struct Output;
impl Slot for Output {
    const NAME: &'static str = "Output";
}

/// A resource of a bind group that a pass declares over graph resources: the renderer creates
/// (and caches) the bind group once the physical resources are known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphBinding {
    /// A graph texture, sampled (a read of this version).
    Texture(GraphTexture),
    /// A graph buffer, read as storage or uniform (a read of this version).
    Buffer(GraphBuffer),
    /// A view outside the graph.
    ExternalTexture(TextureView),
    /// A buffer range outside the graph.
    ExternalBuffer(BufferBinding),
    /// A sampler.
    Sampler(Sampler),
}

/// A bind group a pass declared with [`RasterPass::bind_group`] and friends; resolved by
/// [`PassContext::bind_group`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphBindGroup(u32);

type RasterFn =
    dyn Fn(&PassContext<'_>, &mut RenderPass<'_>) -> Result<(), RenderError> + Send + Sync;
type ComputeFn =
    dyn Fn(&PassContext<'_>, &mut ComputePass<'_>) -> Result<(), RenderError> + Send + Sync;
type TransferFn =
    dyn Fn(&PassContext<'_>, &mut CopyPass<'_>) -> Result<(), RenderError> + Send + Sync;

pub(crate) enum Recorder {
    None,
    Raster(Box<RasterFn>),
    Compute(Box<ComputeFn>),
    Transfer(Box<TransferFn>),
}

/// The kind of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PassKind {
    /// Draws into attachments.
    Raster,
    /// Dispatches compute work.
    Compute,
    /// Copies and clears.
    Transfer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Res {
    Texture(u32),
    Buffer(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    /// A color attachment (index, load).
    Color,
    /// The depth attachment.
    Depth,
    /// The depth attachment, read-only.
    DepthRead,
    Sampled,
    StorageRead,
    StorageWrite,
    CopySrc,
    CopyDst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Access {
    res: Res,
    /// The version read (`reads`) or the version produced (`writes`).
    version: u32,
    usage: Use,
}

pub(crate) struct ColorTarget {
    pub(crate) texture: u32,
    pub(crate) load: ColorLoad,
    /// The texture with one sample that gets the mean of the samples. Those are not kept.
    pub(crate) resolve: Option<u32>,
}

pub(crate) struct DepthTarget {
    pub(crate) texture: u32,
    pub(crate) load: Option<DepthLoad>,
}

pub(crate) struct BindGroupDecl {
    pub(crate) layout: BindGroupLayout,
    pub(crate) entries: Vec<(u32, GraphBinding)>,
}

/// The uniforms of a view, by their place in the renderer's list of offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uniform {
    View = 0,
    /// At the internal resolution.
    Scene = 1,
    /// The same, for shaders that write several samples.
    Samples = 2,
}

/// How a pass relates to the internal resolution of its view (DECISIONS.md #131).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Part {
    /// Which uniform of the view it gets.
    pub(crate) uniform: Uniform,
    /// It is built for the view with the extent of the scene's targets.
    pub(crate) scene: bool,
    /// It covers its attachments, not only the part that the scene uses.
    pub(crate) whole: bool,
}

impl Part {
    /// Nothing special.
    pub(crate) const VIEW: Self = Self {
        uniform: Uniform::View,
        scene: false,
        whole: true,
    };
}

pub(crate) struct PassDecl {
    pub(crate) name: &'static str,
    pub(crate) view: Option<ViewIndex>,
    pub(crate) surface: Option<u32>,
    pub(crate) feature: Option<usize>,
    pub(crate) kind: PassKind,
    pub(crate) part: Part,
    /// The size of its attachments.
    pub(crate) extent: (u32, u32),
    reads: Vec<Access>,
    writes: Vec<Access>,
    pub(crate) colors: Vec<ColorTarget>,
    pub(crate) depth: Option<DepthTarget>,
    pub(crate) bind_groups: Vec<BindGroupDecl>,
    side_effects: bool,
    pub(crate) recorder: Recorder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin<T> {
    Transient,
    Imported(T),
}

impl PassDecl {
    pub(crate) fn resources(&self) -> impl Iterator<Item = Res> + '_ {
        self.reads.iter().chain(&self.writes).map(|a| a.res)
    }

    fn declares(&self, res: Res, version: u32) -> bool {
        self.reads
            .iter()
            .chain(&self.writes)
            .any(|a| a.res == res && a.version == version)
    }
}

pub(crate) struct TextureResource {
    pub(crate) name: &'static str,
    pub(crate) desc: TextureDesc,
    pub(crate) origin: Origin<ImportedTexture>,
    pub(crate) usage: TextureUsages,
    pub(crate) last_pass: usize,
    current: u32,
    producers: Vec<Option<usize>>,
}

pub(crate) struct BufferResource {
    pub(crate) name: &'static str,
    pub(crate) desc: BufferDesc,
    pub(crate) origin: Origin<(Buffer, BufferUsages)>,
    pub(crate) usage: BufferUsages,
    pub(crate) last_pass: usize,
    current: u32,
    producers: Vec<Option<usize>>,
}

/// Builds one frame's render graph. Features add passes in
/// [`RenderFeature::build`](crate::RenderFeature::build), once per view; the renderer imports
/// the targets, sets the blackboard and compiles.
///
/// Misuse never panics: a builder method that is given a stale or foreign handle records the
/// error and [`compile`](Self::compile) returns it, naming the pass and the resource.
///
/// ```
/// use pragma_renderer_core::{ColorLoad, LinearRgba, RenderGraphBuilder, TextureDesc};
/// use pragma_renderer_core::pragma_rhi::TextureFormat;
///
/// let mut graph = RenderGraphBuilder::new();
/// let color = graph.create_texture("color", TextureDesc::new(64, 64, TextureFormat::Rgba16Float));
/// let mut clear = graph.raster_pass("clear");
/// let color = clear.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
/// clear.record(|_ctx, _pass| Ok(()));
/// let mut draw = graph.raster_pass("draw");
/// draw.write_color(color, ColorLoad::Load);
/// draw.side_effects(); // e.g. a readback: keep it
/// draw.record(|_ctx, _pass| Ok(()));
/// let unused = graph.raster_pass("unused"); // writes nothing anyone reads: culled
/// drop(unused);
///
/// let compiled = graph.compile()?;
/// assert_eq!(compiled.order().collect::<Vec<_>>(), ["clear", "draw"]);
/// assert_eq!(compiled.culled().collect::<Vec<_>>(), ["unused"]);
/// assert!(compiled.to_mermaid().contains("clear --> draw"));
/// # Ok::<(), pragma_renderer_core::RenderGraphError>(())
/// ```
pub struct RenderGraphBuilder {
    spare_passes: Vec<PassDecl>,
    spare_producers: Vec<Vec<Option<usize>>>,
    pub(crate) previous: Vec<([TextureView; 2], TextureView)>,
    histories: Vec<([TextureView; 2], GraphTexture)>,
    pub(crate) textures: Vec<TextureResource>,
    pub(crate) buffers: Vec<BufferResource>,
    pub(crate) passes: Vec<PassDecl>,
    view: Option<ViewIndex>,
    surface: Option<u32>,
    feature: Option<usize>,
    /// What new passes get.
    part: Part,
    needed: Option<TypeId>,
    slots: Vec<(TypeId, &'static str, GraphTexture)>,
    /// Those that every view and surface starts with.
    frame_slots: Vec<(TypeId, &'static str, GraphTexture)>,
    /// What features asked for in this frame.
    asks: Vec<crate::feature::Ask>,
    error: Option<(RenderGraphError, Option<usize>)>,
}

impl std::fmt::Debug for RenderGraphBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderGraphBuilder")
            .field("textures", &self.textures.len())
            .field("buffers", &self.buffers.len())
            .field(
                "passes",
                &self.passes.iter().map(|p| p.name).collect::<Vec<_>>(),
            )
            .field("view", &self.view)
            .finish_non_exhaustive()
    }
}

impl Default for RenderGraphBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderGraphBuilder {
    /// An empty graph.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spare_passes: Vec::new(),
            spare_producers: Vec::new(),
            previous: Vec::new(),
            histories: Vec::new(),
            textures: Vec::new(),
            buffers: Vec::new(),
            passes: Vec::new(),
            view: None,
            surface: None,
            feature: None,
            part: Part::VIEW,
            needed: None,
            slots: Vec::new(),
            frame_slots: Vec::new(),
            asks: Vec::new(),
            error: None,
        }
    }

    // Called only on a previously submitted shape, after its callbacks were released.
    pub(crate) fn recycle(&mut self) {
        self.spare_passes.clear();
        std::mem::swap(&mut self.spare_passes, &mut self.passes);
        self.spare_passes.reverse();
        self.spare_producers.clear();
        self.spare_producers
            .extend(self.buffers.drain(..).rev().map(|r| r.producers));
        self.spare_producers
            .extend(self.textures.drain(..).rev().map(|r| r.producers));
        self.previous.clear();
        self.histories.clear();
        self.slots.clear();
        self.frame_slots.clear();
        self.asks.clear();
        self.view = None;
        self.surface = None;
        self.feature = None;
        self.part = Part::VIEW;
        self.needed = None;
        self.error = None;
    }

    fn producer_slots(&mut self, current: u32) -> Vec<Option<usize>> {
        let mut slots = self.spare_producers.pop().unwrap_or_default();
        slots.clear();
        slots.resize(current as usize + 1, None);
        slots
    }

    /// The slots from here on are there for every view and surface.
    pub(crate) fn end_frame_passes(&mut self) {
        std::mem::swap(&mut self.slots, &mut self.frame_slots);
        self.slots.clear();
    }

    pub(crate) fn begin_view(&mut self, view: Option<ViewIndex>) {
        self.view = view;
        self.surface = None;
        self.slots.clone_from(&self.frame_slots);
    }

    pub(crate) fn set_asks(&mut self, asks: &[crate::feature::Ask]) {
        self.asks.clear();
        self.asks.extend_from_slice(asks);
    }

    // The RHI copies picks and screenshots after all graph passes have run.
    pub(crate) fn retain_for_readback(&mut self, texture: GraphTexture) {
        if let Some(resource) = self.textures.get_mut(texture.index as usize) {
            resource.last_pass = usize::MAX;
        }
    }

    pub(crate) fn begin_surface(&mut self, surface: u32) {
        self.view = None;
        self.surface = Some(surface);
        self.slots.clone_from(&self.frame_slots);
    }

    pub(crate) const fn set_feature(&mut self, feature: Option<usize>) {
        self.feature = feature;
    }

    /// Slot `S` counts as asked for, or none does but those that are.
    pub(crate) fn set_needed(&mut self, slot: Option<TypeId>) {
        self.needed = slot;
    }

    /// Of the passes that follow.
    pub(crate) const fn set_part(&mut self, part: Part) {
        self.part = part;
    }

    /// The view whose passes are being built, if any.
    #[must_use]
    pub const fn view(&self) -> Option<ViewIndex> {
        self.view
    }

    fn fail(&mut self, error: RenderGraphError) {
        if self.error.is_none() {
            self.error = Some((error, self.feature));
        }
    }

    /// A transient texture, undefined until a pass writes it.
    pub fn create_texture(&mut self, name: &'static str, desc: TextureDesc) -> GraphTexture {
        if desc.width == 0 || desc.height == 0 {
            self.fail(RenderGraphError::EmptyResource {
                resource: name.to_owned(),
            });
        }
        self.push_texture(name, desc, Origin::Transient)
    }

    /// Imports a texture made outside the graph (a swapchain image, a render target); its
    /// contents are version 1. Writing an imported texture keeps a pass from being culled.
    pub fn import_texture(&mut self, name: &'static str, texture: ImportedTexture) -> GraphTexture {
        self.push_texture(name, texture.desc, Origin::Imported(texture))
    }

    /// Imports a feature-owned pair of persistent textures, in a stable order.
    /// Returns the last submitted image (if present) and an uninitialized output.
    /// Use dedicated, non-aliasing textures per view. Replacing the pair resets history.
    /// Skipped submissions never rotate it. Omitting the pair from a submission resets it.
    ///
    /// # Errors
    /// The two views must be distinct, have matching descriptors and usages,
    /// and belong to just one history in this graph.
    pub fn history_texture(
        &mut self,
        name: &'static str,
        [a, b]: [ImportedTexture; 2],
    ) -> Result<(Option<GraphTexture>, GraphTexture), RenderGraphError> {
        let key = [a.view, b.view];
        if a.view == b.view
            || a.desc != b.desc
            || a.usage != b.usage
            || self
                .histories
                .iter()
                .any(|(pair, _)| pair.iter().any(|v| key.contains(v)))
        {
            return Err(RenderGraphError::InvalidHistory { resource: name });
        }
        let prior = self
            .previous
            .iter()
            .find(|(pair, _)| *pair == key)
            .map(|(_, view)| *view);
        let (old, new) = if prior == Some(a.view) {
            (a, b)
        } else {
            (b, a)
        };
        let previous = prior.map(|_| self.import_texture(name, old));
        let mut output = self.import_texture(name, new);
        // Keep imported writes live but disallow reading stale contents before initialization.
        if let Some(t) = self.textures.get_mut(output.index as usize) {
            t.current = 0;
            output.version = 0;
        }
        self.histories.push((key, output));
        Ok((previous, output))
    }

    pub(crate) fn submitted_histories(
        &self,
    ) -> impl Iterator<Item = ([TextureView; 2], TextureView)> + '_ {
        self.histories.iter().filter_map(|&(key, output)| {
            let t = self.textures.get(output.index as usize)?;
            match t.origin {
                Origin::Imported(image) if t.current > 0 => Some((key, image.view)),
                _ => None,
            }
        })
    }

    fn push_texture(
        &mut self,
        name: &'static str,
        desc: TextureDesc,
        origin: Origin<ImportedTexture>,
    ) -> GraphTexture {
        let current = u32::from(matches!(origin, Origin::Imported(_)));
        let index = u32::try_from(self.textures.len()).unwrap_or(u32::MAX);
        let producers = self.producer_slots(current);
        self.textures.push(TextureResource {
            name,
            desc,
            origin,
            usage: TextureUsages::empty(),
            last_pass: 0,
            current,
            producers,
        });
        GraphTexture {
            index,
            version: current,
        }
    }

    /// A transient buffer, undefined until a pass writes it.
    pub fn create_buffer(&mut self, name: &'static str, desc: BufferDesc) -> GraphBuffer {
        if desc.size == 0 {
            self.fail(RenderGraphError::EmptyResource {
                resource: name.to_owned(),
            });
        }
        self.push_buffer(name, desc, Origin::Transient)
    }

    /// Imports a buffer made outside the graph, with the usages it was created with.
    pub fn import_buffer(
        &mut self,
        name: &'static str,
        buffer: Buffer,
        size: u64,
        usage: BufferUsages,
    ) -> GraphBuffer {
        self.push_buffer(name, BufferDesc { size }, Origin::Imported((buffer, usage)))
    }

    fn push_buffer(
        &mut self,
        name: &'static str,
        desc: BufferDesc,
        origin: Origin<(Buffer, BufferUsages)>,
    ) -> GraphBuffer {
        let current = u32::from(matches!(origin, Origin::Imported(_)));
        let index = u32::try_from(self.buffers.len()).unwrap_or(u32::MAX);
        let producers = self.producer_slots(current);
        self.buffers.push(BufferResource {
            name,
            desc,
            origin,
            usage: BufferUsages::empty(),
            last_pass: 0,
            current,
            producers,
        });
        GraphBuffer {
            index,
            version: current,
        }
    }

    /// The description of `texture`.
    #[must_use]
    pub fn texture_desc(&self, texture: GraphTexture) -> Option<TextureDesc> {
        self.textures.get(texture.index as usize).map(|t| t.desc)
    }

    /// The current version of slot `S` of the view being built.
    ///
    /// # Errors
    ///
    /// [`RenderGraphError::MissingSlot`] when nothing set it.
    pub fn slot<S: Slot>(&self) -> Result<GraphTexture, RenderGraphError> {
        self.slots
            .iter()
            .find(|(id, _, _)| *id == TypeId::of::<S>())
            .map(|(_, _, texture)| *texture)
            .ok_or(RenderGraphError::MissingSlot { slot: S::NAME })
    }

    /// Whether a feature [asked](crate::PrepareContext::ask) for slot `S` of the view being built
    /// before the opaque scene. For the feature that makes it.
    #[must_use]
    pub fn asked<S: Slot>(&self) -> bool {
        self.needed == Some(TypeId::of::<S>())
            || self.asks.iter().any(|(view, id)| {
                *id == TypeId::of::<S>() && (view.is_none() || *view == self.view)
            })
    }

    /// Takes slot `S` away from the view being built: what comes later finds nothing in it.
    pub fn remove_slot<S: Slot>(&mut self) -> Option<GraphTexture> {
        let id = TypeId::of::<S>();
        let at = self.slots.iter().position(|(of, _, _)| *of == id)?;
        Some(self.slots.remove(at).2)
    }

    /// Slot `S` of the view being built, if a pass wrote it.
    ///
    /// ```
    /// use pragma_renderer_core::pragma_rhi::TextureFormat;
    /// use pragma_renderer_core::{DepthLoad, RenderGraphBuilder, SceneDepth, TextureDesc};
    ///
    /// let mut graph = RenderGraphBuilder::new();
    /// let depth = graph.create_texture("depth", TextureDesc::new(8, 8, TextureFormat::Depth32Float));
    /// graph.set_slot::<SceneDepth>(depth);
    /// assert!(graph.written_slot::<SceneDepth>().is_none());
    /// let mut pass = graph.raster_pass("depth");
    /// let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
    /// drop(pass);
    /// graph.set_slot::<SceneDepth>(depth);
    /// assert_eq!(graph.written_slot::<SceneDepth>(), Some(depth));
    /// ```
    #[must_use]
    pub fn written_slot<S: Slot>(&self) -> Option<GraphTexture> {
        let texture = self.slot::<S>().ok()?;
        self.is_readable(texture).then_some(texture)
    }

    /// Whether a pass added now may read `texture`: it is of this graph, was written, and nothing
    /// wrote it again since.
    #[must_use]
    pub fn is_readable(&self, texture: GraphTexture) -> bool {
        texture.version > 0
            && self
                .textures
                .get(texture.index as usize)
                .is_some_and(|resource| resource.current == texture.version)
    }

    /// Resolves an optional producer's slot or lazily installs a neutral resource.
    /// The fallback is shared by subsequent consumers in the same view.
    pub fn slot_or_insert_with<S: Slot>(
        &mut self,
        fallback: impl FnOnce(&mut Self) -> GraphTexture,
    ) -> GraphTexture {
        if let Ok(value) = self.slot::<S>() {
            return value;
        }
        let value = fallback(self);
        self.set_slot::<S>(value);
        value
    }

    /// Sets slot `S` to `texture`, usually the version a pass just wrote.
    pub fn set_slot<S: Slot>(&mut self, texture: GraphTexture) {
        match self
            .slots
            .iter_mut()
            .find(|(id, _, _)| *id == TypeId::of::<S>())
        {
            Some(entry) => entry.2 = texture,
            None => self.slots.push((TypeId::of::<S>(), S::NAME, texture)),
        }
    }

    fn new_pass(&mut self, name: &'static str, kind: PassKind) -> PassDecl {
        if let Some(mut pass) = self.spare_passes.pop() {
            pass.name = name;
            pass.view = self.view;
            pass.surface = self.surface;
            pass.feature = self.feature;
            pass.kind = kind;
            pass.part = self.part;
            pass.extent = (0, 0);
            pass.reads.clear();
            pass.writes.clear();
            pass.colors.clear();
            pass.depth = None;
            pass.bind_groups.clear();
            pass.side_effects = false;
            pass.recorder = Recorder::None;
            return pass;
        }
        PassDecl {
            name,
            view: self.view,
            surface: self.surface,
            feature: self.feature,
            kind,
            part: self.part,
            extent: (0, 0),
            reads: Vec::new(),
            writes: Vec::new(),
            colors: Vec::new(),
            depth: None,
            bind_groups: Vec::new(),
            side_effects: false,
            recorder: Recorder::None,
        }
    }

    /// Starts a raster pass; it joins the graph when [`RasterPass::record`] is called or the
    /// builder is dropped (without draws: attachments are still cleared).
    pub fn raster_pass(&mut self, name: &'static str) -> RasterPass<'_> {
        let decl = self.new_pass(name, PassKind::Raster);
        RasterPass {
            pass: PassBuilder {
                graph: self,
                decl: Some(decl),
            },
        }
    }

    /// Starts a compute pass.
    pub fn compute_pass(&mut self, name: &'static str) -> ComputePassBuilder<'_> {
        let decl = self.new_pass(name, PassKind::Compute);
        ComputePassBuilder {
            pass: PassBuilder {
                graph: self,
                decl: Some(decl),
            },
        }
    }

    /// Starts a transfer (copy) pass.
    pub fn transfer_pass(&mut self, name: &'static str) -> TransferPass<'_> {
        let decl = self.new_pass(name, PassKind::Transfer);
        TransferPass {
            pass: PassBuilder {
                graph: self,
                decl: Some(decl),
            },
        }
    }

    /// Validates the graph, culls passes nothing consumes and orders the rest.
    ///
    /// # Errors
    ///
    /// The first [`RenderGraphError`] of the build, or a duplicate pass name.
    pub fn compile(self) -> Result<RenderGraph, RenderGraphError> {
        self.compile_attributed().map_err(|(error, _)| error)
    }

    /// [`compile`](Self::compile), with the index of the feature whose pass caused an error.
    pub(crate) fn compile_attributed(
        mut self,
    ) -> Result<RenderGraph, (RenderGraphError, Option<usize>)> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        for (i, pass) in self.passes.iter().enumerate() {
            let duplicate = self.passes.iter().take(i).any(|other| {
                other.name == pass.name
                    && other.view == pass.view
                    && other.surface == pass.surface
                    && other.part.uniform == pass.part.uniform
            });
            if duplicate {
                return Err((
                    RenderGraphError::DuplicatePass {
                        pass: pass_label(pass),
                    },
                    pass.feature,
                ));
            }
        }
        // Liveness: passes with side effects or writes to imported resources are roots; a
        // live pass keeps the producers of every version it reads.
        let mut live = vec![false; self.passes.len()];
        let mut stack = Vec::new();
        for (i, pass) in self.passes.iter().enumerate() {
            let imported = pass.writes.iter().any(|w| match w.res {
                Res::Texture(t) => self
                    .textures
                    .get(t as usize)
                    .is_some_and(|t| matches!(t.origin, Origin::Imported(_))),
                Res::Buffer(b) => self
                    .buffers
                    .get(b as usize)
                    .is_some_and(|b| matches!(b.origin, Origin::Imported(_))),
            });
            if pass.side_effects || imported {
                stack.push(i);
            }
        }
        while let Some(i) = stack.pop() {
            let Some(flag) = live.get_mut(i) else {
                continue;
            };
            if *flag {
                continue;
            }
            *flag = true;
            if let Some(pass) = self.passes.get(i) {
                for read in &pass.reads {
                    if let Some(producer) = self.producer(read.res, read.version) {
                        stack.push(producer);
                    }
                }
            }
        }
        // Usages of the resources live passes touch, checked against imported ones.
        for (i, pass) in self.passes.iter().enumerate() {
            if !live.get(i).copied().unwrap_or(false) {
                continue;
            }
            for access in pass.reads.iter().chain(&pass.writes) {
                match access.res {
                    Res::Texture(t) => {
                        let Some(texture) = self.textures.get_mut(t as usize) else {
                            continue;
                        };
                        let usage = texture_usage(access.usage);
                        if let Origin::Imported(imported) = texture.origin
                            && !imported.usage.contains(usage)
                        {
                            return Err((
                                RenderGraphError::MissingUsage {
                                    pass: pass_label(pass),
                                    resource: texture.name.to_owned(),
                                },
                                pass.feature,
                            ));
                        }
                        texture.usage |= usage;
                        texture.last_pass = texture.last_pass.max(i);
                    }
                    Res::Buffer(b) => {
                        let Some(buffer) = self.buffers.get_mut(b as usize) else {
                            continue;
                        };
                        let usage = buffer_usage(access.usage);
                        if let Origin::Imported((_, imported)) = buffer.origin
                            && !imported.contains(usage)
                        {
                            return Err((
                                RenderGraphError::MissingUsage {
                                    pass: pass_label(pass),
                                    resource: buffer.name.to_owned(),
                                },
                                pass.feature,
                            ));
                        }
                        buffer.usage |= usage;
                        buffer.last_pass = i;
                    }
                }
            }
        }
        // Every derived edge goes from an earlier to a later pass (a stale version is an
        // error), so registration order is a topological order: independent passes keep it.
        let order = (0..self.passes.len())
            .filter(|&i| live.get(i).copied().unwrap_or(false))
            .collect();
        Ok(RenderGraph {
            builder: self,
            order,
            live,
        })
    }

    fn producer(&self, res: Res, version: u32) -> Option<usize> {
        let producers = match res {
            Res::Texture(t) => &self.textures.get(t as usize)?.producers,
            Res::Buffer(b) => &self.buffers.get(b as usize)?.producers,
        };
        producers.get(version as usize).copied().flatten()
    }

    fn res_name(&self, res: Res) -> String {
        match res {
            Res::Texture(t) => self.textures.get(t as usize).map_or("?", |t| t.name),
            Res::Buffer(b) => self.buffers.get(b as usize).map_or("?", |b| b.name),
        }
        .to_owned()
    }
}

pub(crate) fn pass_label(pass: &PassDecl) -> String {
    match (pass.view, pass.surface) {
        // The same feature may draw the same with one sample as well (DECISIONS.md #133).
        (Some(ViewIndex(view)), _) if pass.part.uniform == Uniform::Samples => {
            format!("view{view}/{} (samples)", pass.name)
        }
        (Some(ViewIndex(view)), _) => format!("view{view}/{}", pass.name),
        (None, Some(surface)) => format!("surface{surface}/{}", pass.name),
        (None, None) => pass.name.to_owned(),
    }
}

fn texture_usage(usage: Use) -> TextureUsages {
    match usage {
        Use::Color | Use::Depth | Use::DepthRead => TextureUsages::RENDER_ATTACHMENT,
        Use::Sampled => TextureUsages::TEXTURE_BINDING,
        Use::StorageRead | Use::StorageWrite => TextureUsages::STORAGE_BINDING,
        Use::CopySrc => TextureUsages::COPY_SRC,
        Use::CopyDst => TextureUsages::COPY_DST,
    }
}

fn buffer_usage(usage: Use) -> BufferUsages {
    match usage {
        Use::CopySrc => BufferUsages::COPY_SRC,
        Use::CopyDst => BufferUsages::COPY_DST,
        _ => BufferUsages::STORAGE,
    }
}

/// The common part of the pass builders.
struct PassBuilder<'g> {
    graph: &'g mut RenderGraphBuilder,
    decl: Option<PassDecl>,
}

impl PassBuilder<'_> {
    fn decl(&mut self) -> Option<&mut PassDecl> {
        self.decl.as_mut()
    }

    fn label(&self) -> String {
        self.decl.as_ref().map(pass_label).unwrap_or_default()
    }

    /// Checks that `(res, version)` is the current version; returns the current version.
    fn check_current(&mut self, res: Res, version: u32) -> Option<u32> {
        let current = match res {
            Res::Texture(t) => self.graph.textures.get(t as usize).map(|t| t.current),
            Res::Buffer(b) => self.graph.buffers.get(b as usize).map(|b| b.current),
        };
        match current {
            None => {
                let pass = self.label();
                self.graph.fail(RenderGraphError::UnknownResource { pass });
                None
            }
            Some(current) if current != version => {
                let (pass, resource) = (self.label(), self.graph.res_name(res));
                self.graph
                    .fail(RenderGraphError::StaleVersion { pass, resource });
                None
            }
            Some(current) => Some(current),
        }
    }

    fn read(&mut self, res: Res, version: u32, usage: Use) {
        let Some(current) = self.check_current(res, version) else {
            return;
        };
        if current == 0 {
            let (pass, resource) = (self.label(), self.graph.res_name(res));
            self.graph
                .fail(RenderGraphError::ReadBeforeWrite { pass, resource });
            return;
        }
        if self.conflict_check(res, usage, false) {
            return;
        }
        if let Some(decl) = self.decl() {
            decl.reads.push(Access {
                res,
                version,
                usage,
            });
        }
    }

    /// Records a write of `(res, version)`, optionally reading it first (`load`); returns the
    /// new version.
    fn write(&mut self, res: Res, version: u32, usage: Use, load: bool) -> u32 {
        let Some(current) = self.check_current(res, version) else {
            return version;
        };
        if self.conflict_check(res, usage, true) {
            return version;
        }
        if load {
            if current == 0 {
                let (pass, resource) = (self.label(), self.graph.res_name(res));
                self.graph
                    .fail(RenderGraphError::ReadBeforeWrite { pass, resource });
                return version;
            }
            if let Some(decl) = self.decl() {
                decl.reads.push(Access {
                    res,
                    version,
                    usage,
                });
            }
        }
        let next = current.saturating_add(1);
        let pass_index = self.graph.passes.len();
        let producers = match res {
            Res::Texture(t) => self.graph.textures.get_mut(t as usize).map(|t| {
                t.current = next;
                &mut t.producers
            }),
            Res::Buffer(b) => self.graph.buffers.get_mut(b as usize).map(|b| {
                b.current = next;
                &mut b.producers
            }),
        };
        if let Some(producers) = producers {
            producers.resize(next as usize + 1, None);
            if let Some(slot) = producers.get_mut(next as usize) {
                *slot = Some(pass_index);
            }
        }
        if let Some(decl) = self.decl() {
            decl.writes.push(Access {
                res,
                version: next,
                usage,
            });
        }
        next
    }

    /// One resource, one role per pass: a resource is either written once (with its load as
    /// part of the write) or read in one way, possibly several times. Sampling an attachment
    /// or writing a texture twice is a conflict (WebGPU forbids both), but for a depth attachment that is only read.
    fn conflict_check(&mut self, res: Res, usage: Use, writing: bool) -> bool {
        let Some(decl) = self.decl.as_ref() else {
            return false;
        };
        let depth = |usage| matches!(usage, Use::DepthRead | Use::Sampled);
        let together = |other| other == usage || (depth(other) && depth(usage));
        let conflict = decl.writes.iter().any(|a| a.res == res)
            || decl
                .reads
                .iter()
                .any(|a| a.res == res && (writing || !together(a.usage)));
        if conflict {
            let (pass, resource) = (self.label(), self.graph.res_name(res));
            self.graph
                .fail(RenderGraphError::UsageConflict { pass, resource });
        }
        conflict
    }

    fn bind_group(
        &mut self,
        layout: BindGroupLayout,
        entries: &[(u32, GraphBinding)],
    ) -> GraphBindGroup {
        for (_, binding) in entries {
            match *binding {
                GraphBinding::Texture(t) => {
                    self.read(Res::Texture(t.index), t.version, Use::Sampled)
                }
                GraphBinding::Buffer(b) => {
                    self.read(Res::Buffer(b.index), b.version, Use::StorageRead)
                }
                _ => {}
            }
        }
        let Some(decl) = self.decl() else {
            return GraphBindGroup(0);
        };
        let index = u32::try_from(decl.bind_groups.len()).unwrap_or(u32::MAX);
        decl.bind_groups.push(BindGroupDecl {
            layout,
            entries: entries.to_vec(),
        });
        GraphBindGroup(index)
    }

    fn finish(&mut self, recorder: Recorder) {
        if let Some(mut decl) = self.decl.take() {
            decl.recorder = recorder;
            self.graph.passes.push(decl);
        }
    }
}

impl Drop for PassBuilder<'_> {
    fn drop(&mut self) {
        self.finish(Recorder::None);
    }
}

/// A raster pass being declared: attachments, reads, bind groups, then the recording.
#[derive(Debug)]
pub struct RasterPass<'g> {
    pass: PassBuilder<'g>,
}

impl std::fmt::Debug for PassBuilder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassBuilder")
            .field("pass", &self.label())
            .finish_non_exhaustive()
    }
}

impl RasterPass<'_> {
    fn covers(&mut self, texture: GraphTexture) {
        let desc = self.pass.graph.texture_desc(texture);
        if let (Some(desc), Some(decl)) = (desc, self.pass.decl()) {
            decl.extent = (desc.width, desc.height);
        }
    }

    /// Writes `texture` as the next color attachment; returns its new version.
    pub fn write_color(&mut self, texture: GraphTexture, load: ColorLoad) -> GraphTexture {
        let version = self.pass.write(
            Res::Texture(texture.index),
            texture.version,
            Use::Color,
            matches!(load, ColorLoad::Load),
        );
        self.covers(texture);
        if let Some(decl) = self.pass.decl() {
            decl.colors.push(ColorTarget {
                texture: texture.index,
                load,
                resolve: None,
            });
        }
        GraphTexture {
            index: texture.index,
            version,
        }
    }

    /// Resolves the samples of `from` into `to` by the fixed function: the mean, or one sample of an
    /// integer format. Returns the new version of `to`.
    pub(crate) fn resolve_color(&mut self, from: GraphTexture, to: GraphTexture) -> GraphTexture {
        self.write_color(from, ColorLoad::Load);
        let version = self
            .pass
            .write(Res::Texture(to.index), to.version, Use::Color, false);
        if let Some(target) = self.pass.decl().and_then(|decl| decl.colors.last_mut()) {
            target.resolve = Some(to.index);
        }
        GraphTexture {
            index: to.index,
            version,
        }
    }

    /// Writes `texture` as the depth attachment; returns its new version.
    pub fn write_depth(&mut self, texture: GraphTexture, load: DepthLoad) -> GraphTexture {
        let version = self.pass.write(
            Res::Texture(texture.index),
            texture.version,
            Use::Depth,
            matches!(load, DepthLoad::Load),
        );
        self.covers(texture);
        if let Some(decl) = self.pass.decl() {
            decl.depth = Some(DepthTarget {
                texture: texture.index,
                load: Some(load),
            });
        }
        GraphTexture {
            index: texture.index,
            version,
        }
    }

    /// Uses `texture` as a read-only depth attachment (depth test without writes). The pipelines of the pass must
    /// not write depth.
    ///
    /// The pass may [bind](Self::bind_group) or [sample](Self::sample) the same texture, as soft particles do, but a
    /// fragment may read only its own texel: that of another one is guaranteed only with
    /// [`DeviceFeatures::READ_ONLY_DEPTH_ANY_TEXEL`](pragma_rhi::DeviceFeatures::READ_ONLY_DEPTH_ANY_TEXEL), which
    /// many cards do not have (DECISIONS.md #231).
    pub fn read_depth(&mut self, texture: GraphTexture) {
        self.pass
            .read(Res::Texture(texture.index), texture.version, Use::DepthRead);
        self.covers(texture);
        if let Some(decl) = self.pass.decl() {
            decl.depth = Some(DepthTarget {
                texture: texture.index,
                load: None,
            });
        }
    }

    /// Declares a sampled read of `texture` through a bind group made elsewhere.
    pub fn sample(&mut self, texture: GraphTexture) {
        self.pass
            .read(Res::Texture(texture.index), texture.version, Use::Sampled);
    }

    /// Declares a storage read of `buffer`.
    pub fn read_buffer(&mut self, buffer: GraphBuffer) {
        self.pass
            .read(Res::Buffer(buffer.index), buffer.version, Use::StorageRead);
    }

    /// Declares a bind group over graph resources (reads of their versions).
    pub fn bind_group(
        &mut self,
        layout: BindGroupLayout,
        entries: &[(u32, GraphBinding)],
    ) -> GraphBindGroup {
        self.pass.bind_group(layout, entries)
    }

    /// Keeps the pass even if nothing reads its outputs.
    pub fn side_effects(&mut self) {
        if let Some(decl) = self.pass.decl() {
            decl.side_effects = true;
        }
    }

    /// Draws to all of its attachments. In a view with a [dynamic](crate::RenderResolution::Dynamic)
    /// resolution the scene uses a part of its targets, and the renderer sets the viewport of every pass
    /// of a [`BuildStage`](crate::BuildStage) to that part of the attachments, whatever their size. A pass
    /// that makes something that is not a picture of the view, such as a table or a shadow map, says so
    /// with this.
    pub fn full_size(&mut self) {
        if let Some(decl) = self.pass.decl() {
            decl.part.whole = true;
        }
    }

    /// Finishes the declaration with the recording. The closure runs when the frame records;
    /// it reads per-frame data from the [`PassContext`], never from captured per-frame state,
    /// so the compiled graph can be reused across frames (DECISIONS.md #12).
    pub fn record<F>(mut self, record: F)
    where
        F: Fn(&PassContext<'_>, &mut RenderPass<'_>) -> Result<(), RenderError>
            + Send
            + Sync
            + 'static,
    {
        self.pass.finish(Recorder::Raster(Box::new(record)));
    }
}

/// A compute pass being declared.
#[derive(Debug)]
pub struct ComputePassBuilder<'g> {
    pass: PassBuilder<'g>,
}

impl ComputePassBuilder<'_> {
    /// Declares a storage read of `buffer`.
    pub fn read_buffer(&mut self, buffer: GraphBuffer) {
        self.pass
            .read(Res::Buffer(buffer.index), buffer.version, Use::StorageRead);
    }

    /// Declares a storage write of `buffer`; returns its new version.
    pub fn write_buffer(&mut self, buffer: GraphBuffer) -> GraphBuffer {
        let version = self.pass.write(
            Res::Buffer(buffer.index),
            buffer.version,
            Use::StorageWrite,
            buffer.version > 0,
        );
        GraphBuffer {
            index: buffer.index,
            version,
        }
    }

    /// Declares a sampled read of `texture`.
    pub fn sample(&mut self, texture: GraphTexture) {
        self.pass
            .read(Res::Texture(texture.index), texture.version, Use::Sampled);
    }

    /// Declares a bind group over graph resources.
    pub fn bind_group(
        &mut self,
        layout: BindGroupLayout,
        entries: &[(u32, GraphBinding)],
    ) -> GraphBindGroup {
        self.pass.bind_group(layout, entries)
    }

    /// Keeps the pass even if nothing reads its outputs.
    pub fn side_effects(&mut self) {
        if let Some(decl) = self.pass.decl() {
            decl.side_effects = true;
        }
    }

    /// Finishes the declaration with the recording.
    pub fn record<F>(mut self, record: F)
    where
        F: Fn(&PassContext<'_>, &mut ComputePass<'_>) -> Result<(), RenderError>
            + Send
            + Sync
            + 'static,
    {
        self.pass.finish(Recorder::Compute(Box::new(record)));
    }
}

/// A transfer pass being declared.
#[derive(Debug)]
pub struct TransferPass<'g> {
    pass: PassBuilder<'g>,
}

impl TransferPass<'_> {
    /// Declares `texture` as a copy source.
    pub fn copy_from_texture(&mut self, texture: GraphTexture) {
        self.pass
            .read(Res::Texture(texture.index), texture.version, Use::CopySrc);
    }

    /// Declares `texture` as a copy destination; returns its new version.
    pub fn copy_to_texture(&mut self, texture: GraphTexture) -> GraphTexture {
        let version = self.pass.write(
            Res::Texture(texture.index),
            texture.version,
            Use::CopyDst,
            texture.version > 0,
        );
        GraphTexture {
            index: texture.index,
            version,
        }
    }

    /// Declares `buffer` as a copy source.
    pub fn copy_from_buffer(&mut self, buffer: GraphBuffer) {
        self.pass
            .read(Res::Buffer(buffer.index), buffer.version, Use::CopySrc);
    }

    /// Declares `buffer` as a copy destination; returns its new version.
    pub fn copy_to_buffer(&mut self, buffer: GraphBuffer) -> GraphBuffer {
        let version = self.pass.write(
            Res::Buffer(buffer.index),
            buffer.version,
            Use::CopyDst,
            buffer.version > 0,
        );
        GraphBuffer {
            index: buffer.index,
            version,
        }
    }

    /// Keeps the pass even if nothing reads its outputs.
    pub fn side_effects(&mut self) {
        if let Some(decl) = self.pass.decl() {
            decl.side_effects = true;
        }
    }

    /// Finishes the declaration with the recording.
    pub fn record<F>(mut self, record: F)
    where
        F: Fn(&PassContext<'_>, &mut CopyPass<'_>) -> Result<(), RenderError>
            + Send
            + Sync
            + 'static,
    {
        self.pass.finish(Recorder::Transfer(Box::new(record)));
    }
}

/// A validated, ordered render graph.
pub struct RenderGraph {
    pub(crate) builder: RenderGraphBuilder,
    order: Vec<usize>,
    live: Vec<bool>,
}

impl std::fmt::Debug for RenderGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderGraph")
            .field("order", &self.order().collect::<Vec<_>>())
            .field("culled", &self.culled().collect::<Vec<_>>())
            .finish()
    }
}

impl RenderGraph {
    /// The names of the passes that run, in execution order.
    pub fn order(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.order
            .iter()
            .filter_map(|&i| self.builder.passes.get(i).map(|p| p.name))
    }

    /// The names of the culled passes, in registration order.
    pub fn culled(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.builder
            .passes
            .iter()
            .zip(&self.live)
            .filter(|(_, live)| !**live)
            .map(|(pass, _)| pass.name)
    }

    pub(crate) fn order_indices(&self) -> &[usize] {
        &self.order
    }

    /// Whether pass `a` (by registration index) must run before pass `b`: a derived edge.
    #[must_use]
    pub fn depends_on(&self, later: usize, earlier: usize) -> bool {
        self.edges()
            .any(|(from, to)| from == earlier && to == later)
    }

    /// Every derived dependency `(producer, consumer)` between live passes, by registration
    /// index: read-after-write, and write-after-read / write-after-write on each resource.
    pub fn edges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let passes = &self.builder.passes;
        self.order.iter().flat_map(move |&consumer| {
            let pass = passes.get(consumer);
            pass.into_iter().flat_map(move |pass| {
                let raw = pass
                    .reads
                    .iter()
                    .filter_map(move |r| self.builder.producer(r.res, r.version));
                // A write of version v+1 follows the writer of v and every reader of v.
                let ordering = pass.writes.iter().flat_map(move |w| {
                    let previous = w.version.saturating_sub(1);
                    let writer = self.builder.producer(w.res, previous);
                    let readers = self.order.iter().copied().filter(move |&other| {
                        other < consumer
                            && passes.get(other).is_some_and(|p| {
                                p.reads
                                    .iter()
                                    .any(|r| r.res == w.res && r.version == previous)
                            })
                    });
                    writer.into_iter().chain(readers)
                });
                raw.chain(ordering)
                    .filter(move |&producer| {
                        producer != consumer && self.live.get(producer).copied().unwrap_or(false)
                    })
                    .map(move |producer| (producer, consumer))
            })
        })
    }

    fn node_name(&self, index: usize) -> String {
        self.builder
            .passes
            .get(index)
            .map(pass_label)
            .unwrap_or_default()
    }

    /// The graph in Graphviz DOT: live passes, culled passes dashed, derived edges.
    #[must_use]
    pub fn to_dot(&self) -> String {
        let mut out = String::from("digraph render_graph {\n    rankdir=LR;\n");
        for (i, live) in self.live.iter().enumerate() {
            let style = if *live { "solid" } else { "dashed" };
            let _ = writeln!(
                out,
                "    \"{}\" [shape=box, style={style}];",
                self.node_name(i)
            );
        }
        let mut edges: Vec<_> = self.edges().collect();
        edges.sort_unstable();
        edges.dedup();
        for (from, to) in edges {
            let _ = writeln!(
                out,
                "    \"{}\" -> \"{}\";",
                self.node_name(from),
                self.node_name(to)
            );
        }
        out.push_str("}\n");
        out
    }

    /// The graph as a Mermaid flowchart.
    #[must_use]
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("flowchart LR\n");
        let id = |i: usize| self.node_name(i).replace('/', "_");
        for (i, live) in self.live.iter().enumerate() {
            let suffix = if *live { "" } else { " (culled)" };
            let _ = writeln!(out, "    {}[\"{}{suffix}\"]", id(i), self.node_name(i));
        }
        let mut edges: Vec<_> = self.edges().collect();
        edges.sort_unstable();
        edges.dedup();
        for (from, to) in edges {
            let _ = writeln!(out, "    {} --> {}", id(from), id(to));
        }
        out
    }
}

/// The ring's bindings for the frame: the per-frame bind groups of the bind group convention.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RingBindings {
    pub(crate) buffer: Buffer,
    pub(crate) view_group: BindGroup,
    pub(crate) draw_group: BindGroup,
    pub(crate) instance_group: BindGroup,
    pub(crate) data_group: BindGroup,
}

/// What a pass closure sees while recording: the physical resources of its graph handles, its
/// bind groups, the view, the frame's data and the per-frame ring's bind groups.
pub struct PassContext<'a> {
    pub(crate) pass: &'a PassDecl,
    pub(crate) view: Option<&'a ViewDesc>,
    pub(crate) view_offset: u32,
    pub(crate) input: &'a FrameInput,
    pub(crate) frame: &'a FrameTable,
    pub(crate) textures: &'a [Option<TextureView>],
    pub(crate) buffers: &'a [Option<Buffer>],
    pub(crate) bind_groups: &'a [BindGroup],
    pub(crate) ring: RingBindings,
    pub(crate) state: &'a StateCounters,
}

/// Bind groups and buffers set in a frame, counted by the passes on any thread.
#[derive(Debug, Default)]
pub(crate) struct StateCounters {
    pub(crate) bind_groups: AtomicU32,
    pub(crate) buffers: AtomicU32,
}

impl StateCounters {
    pub(crate) fn add(&self, bind_groups: u32, buffers: u32) {
        self.bind_groups.fetch_add(bind_groups, Ordering::Relaxed);
        self.buffers.fetch_add(buffers, Ordering::Relaxed);
    }
}

impl std::fmt::Debug for PassContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassContext")
            .field("pass", &self.pass.name)
            .field("view", &self.view.map(ViewDesc::index))
            .finish_non_exhaustive()
    }
}

impl PassContext<'_> {
    /// The pass's name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.pass.name
    }

    /// The view of the pass, if it belongs to one.
    #[must_use]
    pub const fn view(&self) -> Option<&ViewDesc> {
        self.view
    }

    /// The frame's inputs.
    #[must_use]
    pub const fn input(&self) -> &FrameInput {
        self.input
    }

    /// The physical view of graph texture `texture`.
    ///
    /// # Errors
    ///
    /// [`RenderGraphError::UnknownResource`] if this pass did not declare this texture version.
    pub fn texture(&self, texture: GraphTexture) -> Result<TextureView, RenderError> {
        if !self
            .pass
            .declares(Res::Texture(texture.index), texture.version)
        {
            return Err(self.unknown());
        }
        self.textures
            .get(texture.index as usize)
            .copied()
            .flatten()
            .ok_or_else(|| self.unknown())
    }

    /// The physical buffer of graph buffer `buffer`.
    ///
    /// # Errors
    ///
    /// [`RenderGraphError::UnknownResource`] if this pass did not declare this buffer version.
    pub fn buffer(&self, buffer: GraphBuffer) -> Result<Buffer, RenderError> {
        if !self
            .pass
            .declares(Res::Buffer(buffer.index), buffer.version)
        {
            return Err(self.unknown());
        }
        self.buffers
            .get(buffer.index as usize)
            .copied()
            .flatten()
            .ok_or_else(|| self.unknown())
    }

    fn unknown(&self) -> RenderError {
        RenderError::Graph(RenderGraphError::UnknownResource {
            pass: self.pass.name.to_owned(),
        })
    }

    /// A bind group the pass declared.
    ///
    /// # Errors
    ///
    /// [`RenderGraphError::UnknownResource`] for a handle of another pass.
    pub fn bind_group(&self, group: GraphBindGroup) -> Result<BindGroup, RenderError> {
        self.bind_groups
            .get(group.0 as usize)
            .copied()
            .ok_or_else(|| self.unknown())
    }

    /// Group 0 of the bind group convention — the frame and view uniform (`pragma::view`) — and
    /// its dynamic offset for this pass's view (DECISIONS.md #17).
    #[must_use]
    pub const fn view_bind_group(&self) -> (BindGroup, u32) {
        (self.ring.view_group, self.view_offset)
    }

    /// As [`view_bind_group`](Self::view_bind_group) for a view that is not one of the frame's:
    /// [`PrepareContext::write_view`](crate::PrepareContext::write_view).
    #[must_use]
    pub const fn view_bind_group_at(&self, view: crate::OffscreenView) -> (BindGroup, u32) {
        (self.ring.view_group, view.0)
    }

    /// Group 3 of the convention: read-only storage over the per-frame ring, bound with the
    /// dynamic offset of a [`RingAlloc`](crate::RingAlloc) of the draw's data.
    #[must_use]
    pub const fn draw_bind_group(&self) -> BindGroup {
        self.ring.draw_group
    }

    /// Group 3 without the resident objects, for pipelines with
    /// [`BindLayouts::draw_data`](crate::BindLayouts::draw_data); bound as
    /// [`draw_bind_group`](Self::draw_bind_group) is.
    #[must_use]
    pub const fn draw_data_bind_group(&self) -> BindGroup {
        self.ring.data_group
    }

    /// Group 3 over the whole ring, bound with the dynamic offset 0: draws find their objects by
    /// their first instance ([`PrepareContext::list_objects`](crate::PrepareContext::list_objects)), so one group
    /// serves all of them. Indirect draws, whose first instance must be 0, take
    /// [`draw_bind_group`](Self::draw_bind_group).
    #[must_use]
    pub const fn instance_bind_group(&self) -> BindGroup {
        self.ring.instance_group
    }

    /// The per-frame ring's buffer: vertex and index data written in `prepare`
    /// ([`RingUse::Vertex`](crate::RingUse::Vertex), [`RingUse::Index`](crate::RingUse::Index)).
    #[must_use]
    pub const fn ring_buffer(&self) -> Buffer {
        self.ring.buffer
    }

    /// Adds the bind groups and the vertex and index buffers this pass has set to
    /// [`FrameCounters`](crate::FrameCounters). Once at the end of a pass is enough;
    /// [`DrawState`](crate::DrawState) does it by itself.
    pub fn count_state(&self, bind_groups: u32, buffers: u32) {
        self.state.add(bind_groups, buffers);
    }

    /// The frame's data of type `T`, inserted by a feature in `prepare`.
    ///
    /// # Errors
    ///
    /// [`RenderError::MissingFrameData`] when no feature inserted it.
    pub fn data<T: Send + Sync + 'static>(&self) -> Result<&T, RenderError> {
        self.frame.get::<T>().ok_or(RenderError::MissingFrameData {
            type_name: std::any::type_name::<T>(),
        })
    }
}

#[test]
fn readback_outlives_the_graph_and_culled_reads_do_not_extend_lifetimes()
-> Result<(), RenderGraphError> {
    let mut graph = RenderGraphBuilder::new();
    let desc = TextureDesc::new(4, 4, TextureFormat::Rgba8Unorm);
    let pinned = graph.create_texture("pinned", desc);
    let scratch = graph.create_texture("scratch", desc);
    let mut write = graph.transfer_pass("write");
    let pinned = write.copy_to_texture(pinned);
    let scratch = write.copy_to_texture(scratch);
    drop(write);
    let mut read = graph.transfer_pass("read");
    read.copy_from_texture(pinned);
    read.copy_from_texture(scratch);
    read.side_effects();
    drop(read);
    graph.retain_for_readback(pinned);
    graph.transfer_pass("unused").copy_from_texture(scratch);
    let compiled = graph.compile()?;
    let mut textures = compiled.builder.textures.iter();
    assert_eq!(textures.next().map(|t| t.last_pass), Some(usize::MAX));
    assert_eq!(textures.next().map(|t| t.last_pass), Some(1));
    Ok(())
}

// Compare the complete compiler input, excluding per-frame bindings and callbacks.
// An imported handle may rotate, but its permitted usages must still match.
impl RenderGraph {
    pub(crate) fn matches(&self, next: &RenderGraphBuilder) -> bool {
        let old = &self.builder;
        next.error.is_none()
            && old.passes.len() == next.passes.len()
            && old.passes.iter().zip(&next.passes).all(|(a, b)| {
                a.name == b.name
                    && a.feature == b.feature
                    && a.view == b.view
                    && a.surface == b.surface
                    && a.kind == b.kind
                    && a.part.uniform == b.part.uniform
                    && a.side_effects == b.side_effects
                    && a.reads == b.reads
                    && a.writes == b.writes
            })
            && old.textures.len() == next.textures.len()
            && old.textures.iter().zip(&next.textures).all(|(a, b)| {
                a.desc == b.desc
                    && (a.last_pass == usize::MAX) == (b.last_pass == usize::MAX)
                    && match (a.origin, b.origin) {
                        (Origin::Imported(x), Origin::Imported(y)) => x.usage == y.usage,
                        (Origin::Transient, Origin::Transient) => true,
                        _ => false,
                    }
            })
            && old.buffers.len() == next.buffers.len()
            && old.buffers.iter().zip(&next.buffers).all(|(a, b)| {
                a.desc == b.desc
                    && match (a.origin, b.origin) {
                        (Origin::Imported((_, x)), Origin::Imported((_, y))) => x == y,
                        (Origin::Transient, Origin::Transient) => true,
                        _ => false,
                    }
            })
    }

    pub(crate) fn rebind(&mut self, mut next: RenderGraphBuilder) -> RenderGraphBuilder {
        for (src, dst) in self.builder.textures.iter().zip(&mut next.textures) {
            dst.usage = src.usage;
            dst.last_pass = src.last_pass;
        }
        for (src, dst) in self.builder.buffers.iter().zip(&mut next.buffers) {
            dst.usage = src.usage;
            dst.last_pass = src.last_pass;
        }
        std::mem::replace(&mut self.builder, next)
    }
}

#[test]
fn matching_rejects_resizes_and_rebinding_preserves_order() -> Result<(), RenderGraphError> {
    let build = |size| {
        let mut graph = RenderGraphBuilder::new();
        let data = graph.create_buffer("data", BufferDesc { size });
        let mut pass = graph.compute_pass("fill");
        let data = pass.write_buffer(data);
        drop(pass);
        let mut read = graph.transfer_pass("read");
        read.copy_from_buffer(data);
        read.side_effects();
        drop(read);
        graph
    };
    let mut plan = build(64).compile()?;
    let same = build(64);
    let resized = build(128);
    assert!(!plan.matches(&resized));
    assert!(plan.matches(&same));
    plan.rebind(same);
    assert_eq!(plan.order_indices(), [0, 1]);
    Ok(())
}
