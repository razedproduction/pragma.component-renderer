//! What other features may read of the scene (DECISIONS.md #102), and the layouts to read it with.

use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::Arc;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    BufferBindingType, ColorTargetState, DeviceFeatures, RenderPass, RenderPipeline,
    SamplerBindingType, ShaderStages, TextureSampleType, TextureViewDimension,
};
use pragma_renderer_core::{DrawState, InitContext, RenderError, ViewIndex};

use crate::batch::Batch;
use crate::extras::{Extra, ExtraPipelines, Fine, IMPOSTOR, IMPOSTOR_LAYOUT};
use crate::inputs::{
    ATLAS_BINDING, COMPARE_BINDING, FLAGS_BINDING, FLAGS_SIZE, InputBindings, LIGHT_BINDING,
    LIGHT_SIZE, MAP_BINDING, MAP_SAMPLER_BINDING, PATTERNS_BINDING, PROBE_LIGHT_BINDING,
    PROBE_LIGHT_SIZE, PROBE_TABLE_BINDING, PROBE_TABLE_SIZE, PROBES_BINDING, Rich, RichBindings,
    SAMPLER_BINDING, SHADOW_TABLE_BINDING, ShadowBindings, SurroundingsBindings, TABLE_BINDING,
};
use crate::material::Cut;
use crate::morphs::Morphing;
use crate::motion::LateDraws;
use crate::pipelines::{COLOR, COLOR_IDS, Family, Pipelines, ReadyPasses, TypePipelines};
use crate::quality::{BuiltPasses, MODES, Mode, ModePipelines};
use crate::shadows::ShadowDraws;
use crate::surroundings::Gathering;
use crate::visibility::Run;

/// The version of the layouts in `docs/scene-data.md`: of the scene uniform, the resident objects and
/// lights, the lists of a view and its clusters. It changes when one of them does, in any release, and when
/// a compiled shader has to write something else: `MaterialProgram::from_spirv` compares nothing else.
///
/// The functions of `pragma.draw3d` and `pragma.lights` need no version: a shader that uses them
/// is compiled again after an update, and its package is refused until then. Compare this number in
/// code that reads the bytes in another way.
///
/// ```
/// // The layouts this program knows.
/// assert_eq!(pragma_renderer_3d::SCENE_DATA_VERSION, 6);
/// ```
pub const SCENE_DATA_VERSION: u32 = 6;

/// Bytes between two views' scene uniforms (the dynamic offset alignment).
pub(crate) const SCENE_STRIDE: u64 = SCENE_SIZE.next_multiple_of(256);
/// The rows of `ShadowTable` in `shadows.slang`, and where the table of the next view begins.
pub(crate) const SHADOW_TABLE_ROWS: usize = 529;
pub(crate) const SHADOW_TABLE_SIZE: u64 = NEAR_AT + (NEAR_LAMPS * NEAR_LAMP_ROWS) as u64 * 16;
/// Where those of the experiment `lamp_near` begin.
pub(crate) const NEAR_AT: u64 = SHADOW_TABLE_ROWS as u64 * 16;
/// For the experiment `lamp_near`: the shadows of the first lamps of a view again, by the numbers of the lamps in it.
pub(crate) const NEAR_LAMPS: usize = 96;
pub(crate) const NEAR_LAMP_ROWS: usize = 5;
const SHADOW_TABLE_STRIDE: u64 = SHADOW_TABLE_SIZE.next_multiple_of(256);
/// The scene uniform's size, with the lamps at its end.
pub(crate) const SCENE_SIZE: u64 = LAMPS_AT + LAMPS_HERE as u64 * LAMP_BYTES as u64;
/// Where the lamps start in it, and how many there are: `LAMPS_HERE` in `scene3d.slang` (DECISIONS.md #217).
pub(crate) const LAMPS_AT: u64 = 240;
pub(crate) const LAMPS_HERE: usize = 256;
pub(crate) const LAMP_BYTES: usize = 48;
// What every device has: `DeviceRequirements::minimum`.
const _: () = assert!(SCENE_SIZE <= 16_384);

/// The bind group layouts of the 3D path, to make pipelines against: a pipeline layout is
/// `[view, scene, …, objects]`, with a group of one's own as the third.
///
/// Groups made with a layout from here fit those of the scene. All of them may be used in vertex,
/// fragment and compute shaders.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct SceneLayouts {
    /// Group 0: the uniform of `pragma.view`, with a dynamic offset.
    pub view: BindGroupLayout,
    /// Group 1: the uniform of `pragma.scene3d`, with a dynamic offset.
    pub scene: BindGroupLayout,
    /// Group 1 with the textures of [`LightingInput`](crate::LightingInput) as well: for shaders
    /// compiled with `INPUTS`. `None` where the device has too few textures or samplers for a shader.
    pub scene_with_inputs: Option<BindGroupLayout>,
    /// Group 1 with what [`scene_with_inputs`](Self::scene_with_inputs) has and the shadow maps: for
    /// shaders compiled with `SHADOWS`. `None` where the device has too few of either for a shader.
    pub scene_with_shadows: Option<BindGroupLayout>,
    /// Group 1 with what [`scene_with_shadows`](Self::scene_with_shadows) has and the light of the
    /// [`Surroundings`](crate::Surroundings): for shaders compiled with `SHADOWS` and `SURROUNDINGS`.
    /// `None` where the device has too few bindings for a shader.
    pub scene_with_surroundings: Option<BindGroupLayout>,
    /// Group 1 with what [`scene_with_surroundings`](Self::scene_with_surroundings) has and the
    /// [`LightPattern`](crate::LightPattern)s: for shaders compiled with `PATTERNS` or `TIER_HIGH` as well. `None`
    /// where the device has too few bindings for a shader.
    pub scene_with_patterns: Option<BindGroupLayout>,
    /// Group 1 with what [`scene_with_patterns`](Self::scene_with_patterns) has and the
    /// [`ReflectionProbe`](crate::ReflectionProbe)s: for shaders compiled with `PROBES` as well. `None` also where the
    /// device was made without
    /// [`CUBE_ARRAY_TEXTURES`](pragma_renderer_core::pragma_rhi::DeviceFeatures::CUBE_ARRAY_TEXTURES).
    pub scene_with_probes: Option<BindGroupLayout>,
    /// Group 3: the lists of objects, with a dynamic offset, the objects, and the ring.
    pub objects: BindGroupLayout,
}

impl SceneLayouts {
    /// Makes the layouts. Call it in `init`.
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`].
    pub fn new(cx: &mut InitContext<'_>) -> Result<Self, RenderError> {
        let layouts = *cx.layouts();
        let device = cx.device();
        let limits = *device.limits();
        let uniform = BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: NonZeroU64::new(SCENE_SIZE),
            },
        };
        let scene = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("3d scene (group 1)"),
            entries: &[uniform],
        })?;
        // With the textures and the sampler of a material.
        let fits = limits.max_sampled_textures_per_shader_stage >= 11
            && limits.max_samplers_per_shader_stage >= 2
            && limits.max_bindings_per_bind_group >= 6;
        let fragment = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
        };
        let sampled = |binding, sample_type| {
            let ty = BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            };
            fragment(binding, ty)
        };
        let texture = |binding| sampled(binding, TextureSampleType::Float { filterable: false });
        let sampler = fragment(
            SAMPLER_BINDING,
            BindingType::Sampler(SamplerBindingType::NonFiltering),
        );
        let scene_with_inputs = if fits {
            Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d scene with inputs (group 1)"),
                entries: &[
                    uniform,
                    texture(1),
                    texture(2),
                    texture(3),
                    texture(4),
                    sampler,
                ],
            })?)
        } else {
            None
        };
        // One texture, one sampler and two buffers more: the flags and the tables.
        let fits = limits.max_sampled_textures_per_shader_stage >= 12
            && limits.max_samplers_per_shader_stage >= 3
            && limits.max_uniform_buffers_per_shader_stage >= 4
            && limits.max_uniform_buffer_binding_size >= SHADOW_TABLE_SIZE
            && limits.max_bindings_per_bind_group >= 10;
        let uniform_of = |size| BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size),
        };
        let atlas = sampled(ATLAS_BINDING, TextureSampleType::Depth);
        let compare = BindingType::Sampler(SamplerBindingType::Comparison);
        let compare = fragment(COMPARE_BINDING, compare);
        let flags = fragment(FLAGS_BINDING, uniform_of(FLAGS_SIZE));
        let table = fragment(SHADOW_TABLE_BINDING, uniform_of(SHADOW_TABLE_SIZE));
        let scene_with_shadows = if fits {
            Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d scene with shadows (group 1)"),
                entries: &[
                    uniform,
                    texture(1),
                    texture(2),
                    texture(3),
                    texture(4),
                    sampler,
                    atlas,
                    compare,
                    flags,
                    table,
                ],
            })?)
        } else {
            None
        };
        // Two textures, one sampler and a buffer more: the harmonics.
        let fits = fits
            && limits.max_sampled_textures_per_shader_stage >= 14
            && limits.max_uniform_buffers_per_shader_stage >= 5
            && limits.max_samplers_per_shader_stage >= 4
            && limits.max_bindings_per_bind_group >= 14;
        let smooth = TextureSampleType::Float { filterable: true };
        let map = |view_dimension| BindingType::Texture {
            sample_type: smooth,
            view_dimension,
            multisampled: false,
        };
        let surrounded = [
            uniform,
            texture(1),
            texture(2),
            texture(3),
            texture(4),
            sampler,
            atlas,
            compare,
            flags,
            table,
            fragment(LIGHT_BINDING, uniform_of(LIGHT_SIZE)),
            fragment(MAP_BINDING, map(TextureViewDimension::Cube)),
            sampled(TABLE_BINDING, smooth),
            fragment(
                MAP_SAMPLER_BINDING,
                BindingType::Sampler(SamplerBindingType::Filtering),
            ),
        ];
        let scene_with_surroundings = if fits {
            Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d scene with surroundings (group 1)"),
                entries: &surrounded,
            })?)
        } else {
            None
        };
        // A texture and a buffer more: the pictures, and the table of the view.
        let fits = fits
            && limits.max_sampled_textures_per_shader_stage >= 15
            && limits.max_uniform_buffers_per_shader_stage >= 6
            && limits.max_bindings_per_bind_group >= 17;
        let mut entries = surrounded.to_vec();
        entries.push(fragment(
            PATTERNS_BINDING,
            map(TextureViewDimension::D2Array),
        ));
        entries.push(fragment(PROBE_TABLE_BINDING, uniform_of(PROBE_TABLE_SIZE)));
        let scene_with_patterns = if fits {
            Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d scene with patterns (group 1)"),
                entries: &entries,
            })?)
        } else {
            None
        };
        // The same again: the maps of the probes and their harmonics.
        let fits = fits
            && limits.max_sampled_textures_per_shader_stage >= 16
            && limits.max_storage_buffers_per_shader_stage >= 7
            && limits.max_uniform_buffers_per_shader_stage >= 7
            && limits.max_uniform_buffer_binding_size >= PROBE_LIGHT_SIZE
            && limits.max_bindings_per_bind_group >= 18
            && device
                .features()
                .contains(DeviceFeatures::CUBE_ARRAY_TEXTURES);
        let scene_with_probes = if fits {
            let maps = map(TextureViewDimension::CubeArray);
            entries.push(fragment(PROBES_BINDING, maps));
            entries.push(fragment(PROBE_LIGHT_BINDING, uniform_of(PROBE_LIGHT_SIZE)));
            Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d scene with probes (group 1)"),
                entries: &entries,
            })?)
        } else {
            None
        };
        Ok(Self {
            view: layouts.view,
            scene,
            scene_with_inputs,
            scene_with_shadows,
            scene_with_surroundings,
            scene_with_patterns,
            scene_with_probes,
            objects: layouts.draw,
        })
    }

    /// The color targets of a pass over the opaque scene: the color, and the object ids if the pass
    /// has them.
    #[must_use]
    pub fn color_targets(object_ids: bool) -> &'static [Option<ColorTargetState>] {
        if object_ids { &COLOR_IDS } else { &COLOR }
    }
}

/// What one view draws.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewDraws {
    pub view: ViewIndex,
    /// What it is drawn in.
    pub mode: Mode,
    pub scene_offset: u32,
    pub sky: bool,
    /// The point and spot lights that reach it, and its clusters.
    pub lights: u32,
    pub clusters: [u32; 3],
    /// The first instance of its list of objects, and how many it has.
    pub list: u32,
    pub listed: u32,
    /// Its runs in [`SceneData::runs`].
    pub runs: (usize, usize),
    /// Those of its transparent objects in [`SceneData::blended`], and the first instance of their list.
    pub blended: (usize, usize),
    pub blended_list: u32,
    /// Whether shadows fall in it.
    pub shadows: bool,
    /// Whether the image of the surroundings is behind it.
    pub image: bool,
    /// Drawn with [`PbrTier::High`](crate::PbrTier::High).
    pub high: bool,
    /// Drawn with the patterns of the scene, and with its probes.
    pub rich: bool,
    pub probes: bool,
}

/// What is drawn at once.
pub(crate) struct Draw<'a> {
    pub batch: &'a Batch,
    pub level: u8,
    pub fading: bool,
    pub instances: Range<u32>,
}

impl Draw<'_> {
    /// Whether compact, whether skinned.
    pub(crate) fn layout(&self) -> (bool, bool) {
        if self.is_impostor() {
            return IMPOSTOR_LAYOUT;
        }
        (self.batch.gpu.compact, self.batch.skinned())
    }

    /// Whether it is a picture of the mesh (DECISIONS.md #205). That is drawn as one with holes.
    pub(crate) fn is_impostor(&self) -> bool {
        self.batch.is_impostor(self.level)
    }

    pub(crate) fn cut(&self) -> Cut {
        if self.is_impostor() {
            Cut::Mask
        } else {
            self.batch.key.cut
        }
    }

    /// The bind group for shaders without maps.
    pub(crate) fn group(&self) -> BindGroup {
        self.pictures().unwrap_or(self.batch.group)
    }

    /// The one for those with maps, if it has some.
    pub(crate) fn maps(&self) -> Option<BindGroup> {
        self.pictures().or(self.batch.maps)
    }

    fn pictures(&self) -> Option<BindGroup> {
        self.batch.impostor.filter(|_| self.is_impostor())
    }

    /// The finer shader that it wants in `view`.
    pub(crate) fn fine(&self, view: &ViewDraws) -> Option<Fine> {
        self.fine_for(view.high, view.probes, view.rich)
    }

    /// The same for a view of the tier `High`, with probes, or with the light of patterns.
    pub(crate) fn fine_for(&self, high: bool, probes: bool, rich: bool) -> Option<Fine> {
        let layers = self.batch.key.textures.layers() && !self.is_impostor();
        Some(match (high, probes) {
            (true, true) if layers => Fine::LayersProbes,
            (true, true) => Fine::HighProbes,
            (true, false) if layers => Fine::Layers,
            (true, false) => Fine::High,
            (false, true) => Fine::Probes,
            (false, false) if rich => Fine::Patterns,
            _ => return None,
        })
    }

    pub(crate) fn look(&self) -> (u32, bool) {
        if self.is_impostor() {
            return (IMPOSTOR, true);
        }
        (self.batch.key.kind, self.batch.maps.is_some())
    }

    pub(crate) const fn pipeline(&self, family: &Family) -> RenderPipeline {
        family.pick(self.batch.gpu.compact, self.batch.skinned())
    }

    pub(crate) fn draw(self, rp: &mut RenderPass<'_>, state: &mut DrawState<'_>) {
        self.batch.draw(rp, state, self.level, self.instances);
    }
}

/// The scene of this frame as it is on the device. `Scene3d` leaves it in the frame table: a feature
/// that comes after it reads it in `prepare` with
/// [`PrepareContext::table`](pragma_renderer_core::PrepareContext::table), and every pass with
/// [`PassContext::data`](pragma_renderer_core::PassContext::data).
///
/// Next to it is [`VisibleObjects`](crate::VisibleObjects), which has the instances by their ids. In
/// shaders `pragma.draw3d` and `pragma.lights` read what is bound; `docs/scene-data.md` has
/// everything in one place.
///
/// ```
/// use pragma_renderer_3d::SceneData;
/// use pragma_renderer_core::pragma_rhi::{ComputePass, ComputePipeline};
/// use pragma_renderer_core::{PassContext, RenderError, ViewIndex};
///
/// /// A compute pass over the objects that a view may show. Its layout is `[view, scene, own, objects]`
/// /// of `SceneLayouts`, and it gets the instances as it likes.
/// fn cull(
///     cx: &PassContext<'_>,
///     pass: &mut ComputePass<'_>,
///     pipeline: ComputePipeline,
///     view: ViewIndex,
/// ) -> Result<(), RenderError> {
///     let Some(scene) = cx.data::<SceneData>()?.view(view) else {
///         return Ok(()); // No camera of the scene.
///     };
///     let (group, offset) = scene.bind_group();
///     pass.set_pipeline(pipeline);
///     pass.set_bind_group(1, group, &[offset]);
///     pass.set_bind_group(3, cx.instance_bind_group(), &[0]);
///     pass.dispatch_workgroups(scene.objects().len().div_ceil(64) as u32, 1, 1);
///     Ok(())
/// }
/// ```
#[derive(Debug, Default)]
pub struct SceneData {
    pub(crate) pipelines: Option<Pipelines>,
    /// By the number of the material type, less one.
    pub(crate) types: Vec<TypePipelines>,
    /// The built-in ones for materials with maps, and those for [`DebugView::Normals`].
    ///
    /// [`DebugView::Normals`]: crate::DebugView::Normals
    pub(crate) maps: TypePipelines,
    pub(crate) map_normals: Family<Option<RenderPipeline>>,
    pub(crate) scene: Option<SceneSlot>,
    pub(crate) inputs: Option<InputBindings>,
    pub(crate) receivers: Option<ShadowBindings>,
    pub(crate) shadows: ShadowDraws,
    /// Where the views of this frame take the light of the surroundings from, and what makes it.
    pub(crate) surroundings: Option<SurroundingsBindings>,
    pub(crate) gathering: Gathering,
    /// What the views with probes, patterns of lights or [`PbrTier::High`](crate::PbrTier::High) read.
    pub(crate) rich: Option<RichBindings>,
    pub(crate) views: Vec<ViewDraws>,
    /// By the index of the batch. They stay until a mesh or a material changes them.
    pub(crate) batches: Vec<Option<Batch>>,
    /// The runs of all views.
    pub(crate) runs: Vec<Run>,
    /// Whether the ring had room for the palettes.
    pub(crate) posed: bool,
    /// The passes that were built for this frame: the bits of `TypePasses::ready`. The scene and its
    /// frames share it.
    pub(crate) passes: Arc<BuiltPasses>,
    /// For the modes of this frame's views, by the number of the mode. The first is empty: it has the
    /// pipelines above.
    pub(crate) modes: [ModePipelines; MODES],
    /// Those for alpha and shadows.
    pub(crate) extras: ExtraPipelines,
    /// The transparent objects of all views, the farthest first.
    pub(crate) blended: Vec<Run>,
    /// The vertices of shapes to write.
    pub(crate) morphing: Morphing,
    /// The motion and the ids of views that are smoothed over time.
    pub(crate) late: LateDraws,
}

/// The scene buffer of one frame slot: a uniform for each view at dynamic offsets, and after all of them
/// the table of shadows for each.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SceneSlot {
    pub buffer: pragma_renderer_core::pragma_rhi::Buffer,
    pub group: BindGroup,
    pub views: u64,
}

/// A view's part of it: the shadow table is bound where it is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewBuffer {
    pub buffer: pragma_renderer_core::pragma_rhi::Buffer,
    pub table: u64,
}

impl SceneSlot {
    pub(crate) const fn size(views: u64) -> u64 {
        views.saturating_mul(SCENE_STRIDE.saturating_add(SHADOW_TABLE_STRIDE))
    }

    /// Of the view whose scene uniform is at `offset`.
    pub(crate) fn of_view(&self, offset: u32) -> ViewBuffer {
        let before = u64::from(offset)
            .checked_div(SCENE_STRIDE)
            .unwrap_or(0)
            .saturating_mul(SHADOW_TABLE_STRIDE);
        ViewBuffer {
            buffer: self.buffer,
            table: self
                .views
                .saturating_mul(SCENE_STRIDE)
                .saturating_add(before),
        }
    }
}

impl SceneData {
    /// The view with this index; `None` for one that no camera of the scene has.
    #[must_use]
    pub fn view(&self, index: ViewIndex) -> Option<SceneView> {
        self.views().find(|view| view.draws.view == index)
    }

    /// The views of the scene's cameras.
    pub fn views(&self) -> impl Iterator<Item = SceneView> + '_ {
        let group = self.scene.map(|scene| scene.group);
        self.views.iter().filter_map(move |draws| {
            Some(SceneView {
                draws: *draws,
                group: group?,
            })
        })
    }

    /// The batches of a view that hide what is behind them, and the instances of each.
    pub(crate) fn draws(&self, view: &ViewDraws) -> impl Iterator<Item = Draw<'_>> + use<'_> {
        let runs = self.runs.get(view.runs.0..view.runs.1);
        self.draws_of(runs.unwrap_or_default(), view.list)
            .filter(|draw| !matches!(draw.batch.key.cut, Cut::Blend { .. }))
    }

    /// The transparent objects of a view, in the order in which they are drawn.
    pub(crate) fn blended(&self, view: &ViewDraws) -> impl Iterator<Item = Draw<'_>> + use<'_> {
        let runs = self.blended.get(view.blended.0..view.blended.1);
        self.draws_of(runs.unwrap_or_default(), view.blended_list)
    }

    pub(crate) fn draws_of<'a>(
        &'a self,
        runs: &'a [Run],
        list: u32,
    ) -> impl Iterator<Item = Draw<'a>> + use<'a> {
        runs.iter().filter_map(move |run| {
            let batch = self.batches.get(run.batch as usize)?.as_ref()?;
            let first = list.saturating_add(run.first);
            // Nothing is there for a picture that was taken away.
            let there = batch.impostor.is_some() || !batch.is_impostor(run.level);
            (there && (self.posed || !batch.skinned())).then(|| Draw {
                batch,
                level: run.level,
                fading: run.fading,
                instances: first..first.saturating_add(run.count),
            })
        })
    }

    /// How a draw gets the light of the surroundings: the pipeline of `extra`, or the finer one that it wants if
    /// that is there, whether it takes the group with maps, and what is bound for it.
    pub(crate) fn surrounded<T: Copy>(
        &self,
        draw: &Draw<'_>,
        (view, mode): (&ViewDraws, Mode),
        extra: Extra,
        (usual, rich): (Option<T>, Rich<T>),
    ) -> Option<(RenderPipeline, bool, T)> {
        let (look, layout) = (draw.look(), draw.layout());
        let own = |fine: Extra, groups: T| {
            let (pipeline, maps) = self.extras.own(look, mode, layout, fine)?;
            Some((pipeline, maps, groups))
        };
        let fine = draw.fine(view).and_then(|fine| extra.with(fine));
        let fine = fine.zip(rich).and_then(|(fine, (patterns, probes))| {
            // The one without probes until the other is there.
            match fine.without_probes() {
                Some(without) => probes
                    .and_then(|probes| own(fine, probes))
                    .or_else(|| own(without, patterns)),
                None => own(fine, patterns),
            }
        });
        fine.or_else(|| {
            let (groups, own) = (usual?, self.extras.own(look, mode, layout, extra)?);
            Some((own.0, own.1, groups))
        })
    }

    /// The view that a pass of the scene was built for.
    pub(crate) fn require(&self, index: ViewIndex) -> Result<SceneView, RenderError> {
        self.view(index)
            .ok_or_else(RenderError::missing_frame_data::<Self>)
    }

    pub(crate) fn pipelines(&self) -> Result<&Pipelines, RenderError> {
        self.pipelines
            .as_ref()
            .ok_or_else(RenderError::missing_frame_data::<Self>)
    }

    /// The pipelines of another mode than the default one.
    pub(crate) fn mode(&self, mode: Mode) -> Option<&ModePipelines> {
        self.modes
            .get(mode.index())
            .filter(|_| mode != Mode::DEFAULT)
    }

    /// The pipelines of a type for a draw, and those with maps; `None` for a built-in material without
    /// maps, and while the pipelines are not ready for all passes of the frame: it is then drawn as one,
    /// and in all passes alike.
    pub(crate) fn passes(&self, draw: &Draw<'_>, mode: Mode) -> Option<&ReadyPasses> {
        let layout = (draw.batch.gpu.compact, draw.batch.skinned());
        let (types, maps) = match self.mode(mode) {
            Some(other) => (&other.types, &other.maps),
            None => (&self.types, &self.maps),
        };
        let own = (draw.batch.key.kind as usize)
            .checked_sub(1)
            .and_then(|at| types.get(at))
            .and_then(|family| family.pick_ref(layout.0, layout.1).as_ref())
            .filter(|own| self.passes.drawn(mode) & !own.ready == 0);
        let maps = || maps.pick_ref(layout.0, layout.1).as_ref();
        own.or_else(|| draw.batch.maps.and_then(|_| maps()))
    }
}

/// A view of [`SceneData`].
#[derive(Debug, Clone, Copy)]
pub struct SceneView {
    pub(crate) draws: ViewDraws,
    group: BindGroup,
}

impl SceneView {
    /// The view.
    #[must_use]
    pub const fn index(&self) -> ViewIndex {
        self.draws.view
    }

    /// Group 1 with its dynamic offset: the uniform of `pragma.scene3d`, for a pipeline with
    /// [`SceneLayouts::scene`]. For this frame only.
    #[must_use]
    pub const fn bind_group(&self) -> (BindGroup, u32) {
        (self.group, self.draws.scene_offset)
    }

    /// The instances of the view's list, for `object_ref` and the other functions of `pragma.draw3d`
    /// with [`PassContext::instance_bind_group`](pragma_renderer_core::PassContext::instance_bind_group)
    /// as group 3.
    ///
    /// The list has every object that the view shows and may have more: what the renderer could not
    /// rule out on the CPU. An object between two levels of detail is in it twice.
    #[must_use]
    pub const fn objects(&self) -> Range<u32> {
        self.draws.list..self.draws.list.saturating_add(self.draws.listed)
    }

    /// The point and spot lights that may reach what the view shows: `view_light` has them in the
    /// shader.
    #[must_use]
    pub const fn lights(&self) -> u32 {
        self.draws.lights
    }

    /// Whether shadows fall in it: draw with [`SceneLayouts::scene_with_shadows`] and a shader that was
    /// compiled with `SHADOWS` where [`GeometryPass::shadows`](crate::GeometryPass::shadows) says so.
    #[must_use]
    pub const fn shadows(&self) -> bool {
        self.draws.shadows
    }

    /// Its clusters: columns, rows and slices; zeros without lights.
    #[must_use]
    pub const fn clusters(&self) -> [u32; 3] {
        self.draws.clusters
    }
}

/// `docs/scene-data.md` says what the shaders have, and its tables belong to the version.
#[test]
fn the_documented_layouts_are_those_of_the_version() {
    use crate::spirv::members;
    let page = include_str!("../../../docs/scene-data.md");
    let version = format!("`pragma_renderer_3d::SCENE_DATA_VERSION` **{SCENE_DATA_VERSION}**");
    assert!(page.contains(&version));
    let lit = crate::SHADERS
        .variants()
        .find_map(|(root, _, spirv)| (root == "pragma::lit").then_some(spirv))
        .unwrap();
    let mut words = String::new();
    for name in ["ObjectData", "Scene"] {
        let (_, text) = page.split_once(&format!("\n`{name}`, ")).unwrap();
        let documented: Vec<(usize, &str)> = text
            .lines()
            .skip_while(|line| !line.starts_with("|---"))
            .skip(1)
            .take_while(|line| line.starts_with('|'))
            .map(|line| {
                let mut cells = line.split('|').skip(1).map(str::trim);
                let offset = cells.next().unwrap().parse().unwrap();
                (offset, cells.next().unwrap().trim_matches('`'))
            })
            .collect();
        let compiled = members(lit, name);
        let compiled: Vec<_> = compiled.iter().map(|m| (m.offset, &*m.name)).collect();
        assert_eq!(documented, compiled, "{name}");
        words.push_str(&format!("{name} {compiled:?} "));
    }
    // A new layout needs a new version: change both here, and the page.
    let hash = words.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    assert_eq!(
        (SCENE_DATA_VERSION, hash),
        (6, 0xeb3d_f507_642a_4fe0),
        "{hash:#x}"
    );
}
