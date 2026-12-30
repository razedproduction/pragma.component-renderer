//! Geometry from outside (DECISIONS.md #99): what draws into the passes of the scene, and the meshes of
//! `Scene3d`, which are drawn the same way.

use pragma_renderer_core::LinearRgba;
use pragma_renderer_core::pragma_rhi::{BindGroup, RenderPass};
use pragma_renderer_core::{
    BuildStage, ColorLoad, Criticality, DepthLoad, DrawState, ExtractContext, GraphBindGroup,
    InitContext, PassContext, PrepareContext, RenderError, RenderFeature, RenderGraphBuilder,
    RenderSettings, SceneColor, SceneDepth, SceneNormals, SceneObjectIds, ViewDesc, ViewIndex,
};

use crate::data::{Draw, SceneData, SceneLayouts, SceneSlot, SceneView};
use crate::extras::{Extra, Lighting, NormalsCut};
use crate::inputs::{
    InputBindings, Rich, ShadowAtlas, ShadowBindings, SurroundingsBindings, ViewInputs,
};
use crate::material::Cut;
use crate::pipelines::ReadyPasses;
use crate::quality::Mode;

/// What a [`GeometryPass`] is for. More kinds will come, for shadow maps and motion vectors: draw
/// nothing in one you do not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GeometryPassKind {
    /// Only depth, cleared before, with [`CompareFunction::Greater`] and no color target, or that for
    /// [normals](GeometryPass::normals). In views
    /// that have a prepass; what it draws must be the same surface as in the color pass.
    ///
    /// A fragment shader that writes its own depth writes it a little farther here than in the color
    /// pass, for example times `0.99999`: two pipelines may round differently, and the color pass
    /// keeps what is as near or nearer.
    ///
    /// [`CompareFunction::Greater`]: pragma_renderer_core::pragma_rhi::CompareFunction::Greater
    Depth,
    /// The lit surface: the targets of [`SceneLayouts::color_targets`], and depth with
    /// [`CompareFunction::GreaterEqual`] that is written.
    ///
    /// [`CompareFunction::GreaterEqual`]: pragma_renderer_core::pragma_rhi::CompareFunction::GreaterEqual
    Color,
}

/// One pass of one view, as [`SceneGeometry::draw`] gets it. The groups 0 (view), 1 (scene) and 3
/// (objects and tables) of [`SceneLayouts`] are bound; the pipeline and group 2 are the provider's.
#[derive(Debug)]
pub struct GeometryPass<'a> {
    context: &'a PassContext<'a>,
    state: DrawState<'a>,
    kind: GeometryPassKind,
    view: SceneView,
    object_ids: bool,
    inputs: bool,
    /// Group 1 without shadows, and with them.
    lit: BindGroup,
    shadowed: Option<BindGroup>,
    /// In the light of the surroundings: where shadows fall, and where they do not.
    surrounded: Option<[BindGroup; 2]>,
    /// The same with patterns of lights, and with probes.
    rich: Rich<[BindGroup; 2]>,
    normals: bool,
    samples: u32,
}

impl<'a> GeometryPass<'a> {
    /// What the pass is for.
    #[must_use]
    pub const fn kind(&self) -> GeometryPassKind {
        self.kind
    }

    /// The view, with its lights.
    #[must_use]
    pub const fn view(&self) -> SceneView {
        self.view
    }

    /// Whether the pass has the target for object ids: the second color target, `R32Uint`.
    #[must_use]
    pub const fn object_ids(&self) -> bool {
        self.object_ids
    }

    /// Whether group 1 is that of [`SceneLayouts::scene_with_inputs`]: draw with the shader that was
    /// compiled with `INPUTS`. Only for a provider that says so in
    /// [`SceneGeometry::LIGHTING_INPUTS`].
    #[must_use]
    pub const fn lighting_inputs(&self) -> bool {
        self.inputs
    }

    /// Whether group 1 is that of [`SceneLayouts::scene_with_shadows`]: draw with the shader that was
    /// compiled with `SHADOWS`, which has the lighting inputs in it. Only for a provider that says so in
    /// [`SceneGeometry::SHADOWS`], in views where something has a shadow.
    #[must_use]
    pub const fn shadows(&self) -> bool {
        self.shadowed.is_some()
    }

    /// Whether group 1 is that of [`SceneLayouts::scene_with_surroundings`]: draw with the shader that was
    /// compiled with `SHADOWS` and `SURROUNDINGS`, which has the lighting inputs in it. Only for a provider
    /// that says so in [`SceneGeometry::SURROUNDINGS`], in scenes that have
    /// [`Surroundings`](crate::Surroundings). [`shadows`](Self::shadows) is false then.
    #[must_use]
    pub const fn surroundings(&self) -> bool {
        self.surrounded.is_some()
    }

    /// Whether a pass for [`Depth`](GeometryPassKind::Depth) has a color target for normals
    /// ([`SCENE_NORMALS_FORMAT`](pragma_renderer_core::SCENE_NORMALS_FORMAT)): write `encode_normal` of
    /// `pragma.normals` there. Only for a provider that says so in [`SceneGeometry::NORMALS`].
    #[must_use]
    pub const fn normals(&self) -> bool {
        self.normals
    }

    /// The samples of the targets, for the pipeline: 1, or 4 for a provider that says
    /// [`SceneGeometry::MULTISAMPLED`] in a view with multisampling.
    #[must_use]
    pub const fn samples(&self) -> u32 {
        self.samples
    }

    /// The frame's data and the ring.
    #[must_use]
    pub const fn context(&self) -> &'a PassContext<'a> {
        self.context
    }

    /// Sets pipelines, groups and buffers, without repeating what is set already.
    pub const fn state(&mut self) -> &mut DrawState<'a> {
        &mut self.state
    }
}

/// Something that is drawn in the scene next to its meshes: voxels, shapes that are marched through,
/// terrain, water. Its surfaces hide meshes and are hidden by them, get the scene's light with
/// `shade_surface` of `pragma.shading`, are picked and outlined by the object ids they write, and are
/// seen by lighting inputs through their depth.
///
/// Give it to the renderer in a [`GeometryFeature`], after `Scene3d`.
///
/// Take the projection from `pragma.view` and nothing from cameras: it may be perspective or
/// orthographic, and the view of a shadow map later. All of `draw` is resolved when it is compiled,
/// and it is called once per pass: loop over your own things in there.
///
/// ```
/// use pragma_renderer_3d::{GeometryFeature, GeometryPass, GeometryPassKind, SceneGeometry, SceneLayouts};
/// use pragma_renderer_core::pragma_rhi::{RenderPass, RenderPipeline};
/// use pragma_renderer_core::{InitContext, PrepareContext, RenderError, RenderFeature};
///
/// #[derive(Default)]
/// struct Blocks {
///     pipelines: Vec<RenderPipeline>,
/// }
///
/// /// What `prepare` leaves for the passes.
/// #[derive(Default)]
/// struct BlockDraws {
///     pipelines: Vec<RenderPipeline>,
///     count: u32,
/// }
///
/// impl SceneGeometry for Blocks {
///     type Draws = BlockDraws;
///     const NAME: &'static str = "blocks";
///     const DEPTH_NAME: &'static str = "blocks depth";
///
///     fn init(&mut self, _cx: &mut InitContext<'_>, _layouts: &SceneLayouts) -> Result<(), RenderError> {
///         // Compile a pipeline for depth, one for color, and one for color with object ids.
///         self.pipelines.clear();
///         Ok(())
///     }
///
///     fn prepare(&mut self, _cx: &mut PrepareContext<'_>, draws: &mut BlockDraws) -> Result<(), RenderError> {
///         draws.pipelines.clone_from(&self.pipelines);
///         draws.count = 0;
///         Ok(())
///     }
///
///     fn draw(draws: &BlockDraws, pass: &mut GeometryPass<'_>, rp: &mut RenderPass<'_>) -> Result<(), RenderError> {
///         let at = match (pass.kind(), pass.object_ids()) {
///             (GeometryPassKind::Depth, _) => 0,
///             (GeometryPassKind::Color, false) => 1,
///             (GeometryPassKind::Color, true) => 2,
///             _ => return Ok(()),
///         };
///         if let Some(&pipeline) = draws.pipelines.get(at) {
///             pass.state().pipeline(rp, pipeline);
///             rp.draw(0..36, 0..draws.count);
///         }
///         Ok(())
///     }
/// }
///
/// let feature = GeometryFeature::new(Blocks::default());
/// assert_eq!(feature.name(), "blocks");
/// ```
pub trait SceneGeometry: Send + 'static {
    /// What the passes read. It is kept from frame to frame, with its memory.
    type Draws: Default + Send + Sync + 'static;

    /// The name of the feature and of its color pass, in warnings and profiles.
    const NAME: &'static str;

    /// The name of its pass in the depth prepass: another one, as each pass of a view has its own.
    const DEPTH_NAME: &'static str;

    /// Whether [`draw`](Self::draw) has pipelines for [`SceneLayouts::scene_with_inputs`]. Without,
    /// its surfaces get the built-in ambient light also where a view has lighting inputs.
    const LIGHTING_INPUTS: bool = false;

    /// Whether [`draw`](Self::draw) has pipelines for [`SceneLayouts::scene_with_shadows`]
    /// ([`GeometryPass::shadows`]). Without, no shadow falls on its surfaces. It casts none either way.
    const SHADOWS: bool = false;

    /// Whether [`draw`](Self::draw) has pipelines for [`SceneLayouts::scene_with_surroundings`]
    /// ([`GeometryPass::surroundings`]). Without, its surfaces get the light of the
    /// [`Sky`](crate::Sky) in scenes with [`Surroundings`](crate::Surroundings).
    const SURROUNDINGS: bool = false;

    /// Whether [`draw`](Self::draw) writes the normals of its surfaces in the depth prepass
    /// ([`GeometryPass::normals`]). Without, who asks for them finds them in the depth, in the views that
    /// show something of it.
    const NORMALS: bool = false;

    /// Whether [`draw`](Self::draw) has pipelines for targets with four samples as well
    /// ([`GeometryPass::samples`]): its edges are then smooth in views with multisampling. Without, it
    /// draws after the samples of the meshes have become one, and is missing in the depth that lighting
    /// inputs read there.
    const MULTISAMPLED: bool = false;

    /// Makes pipelines and whatever else lives on the device: again after a lost device, which took
    /// all of it along.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]: the feature is then left out.
    fn init(&mut self, cx: &mut InitContext<'_>, layouts: &SceneLayouts)
    -> Result<(), RenderError>;

    /// Takes over the commands of the frame, as [`RenderFeature::extract`].
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]: the feature is then left out.
    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let _ = cx;
        Ok(())
    }

    /// Brings the device up to date and says in `draws` what the passes draw. The views and
    /// [`SceneData`] of the frame are there.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]: the feature is then left out.
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
        draws: &mut Self::Draws,
    ) -> Result<(), RenderError>;

    /// Whether `view` shows nothing of it in this frame: it then gets no passes, which cost time also
    /// when they are empty. Asked after [`prepare`](Self::prepare).
    fn is_empty(draws: &Self::Draws, view: ViewIndex) -> bool {
        let _ = (draws, view);
        false
    }

    /// Draws everything in one pass of one view.
    ///
    /// # Errors
    ///
    /// Any [`RenderError`]: the frame is not shown, and the feature is left out of the next ones.
    fn draw(
        draws: &Self::Draws,
        pass: &mut GeometryPass<'_>,
        rp: &mut RenderPass<'_>,
    ) -> Result<(), RenderError>;
}

/// The meshes of the scene. `Scene3d` itself has the rest of the feature.
#[derive(Debug)]
pub(crate) struct Meshes;

impl SceneGeometry for Meshes {
    type Draws = SceneData;
    const NAME: &'static str = "meshes";
    const DEPTH_NAME: &'static str = "meshes depth";
    const LIGHTING_INPUTS: bool = true;
    const MULTISAMPLED: bool = true;

    fn init(&mut self, _: &mut InitContext<'_>, _: &SceneLayouts) -> Result<(), RenderError> {
        Ok(())
    }

    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
        _: &mut Self::Draws,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn draw(
        scene: &SceneData,
        pass: &mut GeometryPass<'_>,
        rp: &mut RenderPass<'_>,
    ) -> Result<(), RenderError> {
        let pipelines = scene.pipelines()?;
        let (view, state) = (pass.view.draws, &mut pass.state);
        // Depth with one sample in a view with several (DECISIONS.md #133).
        let of = if pass.samples == view.mode.samples() {
            view.mode
        } else {
            Mode::DEFAULT
        };
        let mode = scene.mode(of);
        // The built-in shading of another mode for a draw.
        let other = |draw: &Draw<'_>| {
            let layout = draw.layout();
            mode?.lit.pick_ref(layout.0, layout.1).as_ref()
        };
        match pass.kind {
            GeometryPassKind::Depth => {
                let mut bound = false;
                for draw in scene.draws(&view) {
                    if pass.normals {
                        let cut = match draw.cut() {
                            Cut::Mask => NormalsCut::Mask,
                            _ if draw.fading => NormalsCut::Fade,
                            _ => NormalsCut::None,
                        };
                        let (look, layout) = (draw.look(), draw.layout());
                        let extra = Extra::Normals { cut };
                        let own = scene.extras.pick(look, Mode::DEFAULT, layout, extra);
                        if let Some((pipeline, _)) = own {
                            state.pipeline(rp, pipeline);
                            state.bind_group(rp, 2, draw.group(), &[]);
                            draw.draw(rp, state);
                        }
                        continue;
                    }
                    if draw.cut() == Cut::Mask {
                        let (look, layout) = (draw.look(), draw.layout());
                        let own = scene.extras.pick(look, of, layout, Extra::MaskedDepth);
                        if let Some((pipeline, _)) = own {
                            state.pipeline(rp, pipeline);
                            state.bind_group(rp, 2, draw.group(), &[]);
                            // That of a picture has another layout.
                            bound &= !draw.is_impostor();
                            draw.draw(rp, state);
                        }
                        continue;
                    }
                    if !bound {
                        bound = true;
                        // The layout has materials, which nothing here reads: any will do.
                        state.bind_group(rp, 2, draw.group(), &[]);
                    }
                    let own = scene.passes(&draw, of).and_then(|own| own.sided.as_ref());
                    let own = own.or_else(|| other(&draw)?.sided.as_ref());
                    let pipeline = match own.and_then(|sided| sided.depth.pick(draw.fading)) {
                        Some(pipeline) => pipeline,
                        None => draw.pipeline(&pipelines.depth.pick(draw.fading)),
                    };
                    state.pipeline(rp, pipeline);
                    draw.draw(rp, state);
                }
            }
            GeometryPassKind::Color => {
                let (lit, shadowed) = (pass.lit, pass.shadowed);
                let offset = [view.scene_offset];
                let lights = view.lights != 0;
                let built_in = match pipelines.inputs {
                    Some(inputs) if pass.inputs => inputs,
                    _ => pipelines.lit,
                };
                let whole = built_in.whole.pick(pass.object_ids, lights);
                let fading = built_in.fading.pick(pass.object_ids, lights);
                for draw in scene.draws(&view) {
                    let mut group = draw.group();
                    if pass.surrounded.is_some() || pass.rich.is_some() {
                        let ids = pass.object_ids;
                        let extra = if draw.cut() == Cut::Mask {
                            let lighting = Lighting::Surroundings;
                            Extra::Masked { lighting, ids }
                        } else {
                            let fade = draw.fading;
                            Extra::Surrounded { fade, ids }
                        };
                        let groups = (pass.surrounded, pass.rich);
                        let own = scene.surrounded(&draw, (&view, of), extra, groups);
                        if let Some((pipeline, maps, [taking, other])) = own {
                            let own = draw.maps().filter(|_| maps);
                            let takes = draw.batch.key.shadows.receives;
                            state.pipeline(rp, pipeline);
                            state.bind_group(rp, 1, if takes { taking } else { other }, &offset);
                            state.bind_group(rp, 2, own.unwrap_or(group), &[]);
                            draw.draw(rp, state);
                            continue;
                        }
                    }
                    // The shader that knows shadows, where some may fall on it and it is there.
                    let receives = shadowed.filter(|_| draw.batch.key.shadows.receives);
                    if let Some(shadowed) = receives {
                        let ids = pass.object_ids;
                        let extra = if draw.cut() == Cut::Mask {
                            let lighting = Lighting::Shadows;
                            Extra::Masked { lighting, ids }
                        } else {
                            let fade = draw.fading;
                            Extra::Shadowed { fade, ids }
                        };
                        let own = scene.extras.own(draw.look(), of, draw.layout(), extra);
                        if let Some((pipeline, maps)) = own {
                            let own = draw.maps().filter(|_| maps);
                            state.pipeline(rp, pipeline);
                            state.bind_group(rp, 1, shadowed, &offset);
                            state.bind_group(rp, 2, own.unwrap_or(group), &[]);
                            draw.draw(rp, state);
                            continue;
                        }
                    }
                    state.bind_group(rp, 1, lit, &offset);
                    if draw.cut() == Cut::Mask {
                        let extra = Extra::Masked {
                            lighting: if pass.inputs {
                                Lighting::Inputs
                            } else {
                                Lighting::Plain
                            },
                            ids: pass.object_ids,
                        };
                        let own = scene.extras.pick(draw.look(), of, draw.layout(), extra);
                        if let Some((pipeline, maps)) = own {
                            let own = draw.maps().filter(|_| maps);
                            state.pipeline(rp, pipeline);
                            state.bind_group(rp, 2, own.unwrap_or(group), &[]);
                            draw.draw(rp, state);
                        }
                        continue;
                    }
                    let find = |own: &ReadyPasses| {
                        let passes = match &own.inputs {
                            Some(inputs) if pass.inputs => inputs,
                            _ => &own.lit,
                        };
                        let passes = passes.pick(draw.fading);
                        // While those with lamps are not there yet, it is drawn without.
                        let pipeline = passes.pick(pass.object_ids, lights);
                        let pipeline = pipeline.or(passes.pick(pass.object_ids, false))?;
                        Some((pipeline, own.maps))
                    };
                    let own = scene.passes(&draw, of).and_then(find);
                    let own = own.or_else(|| other(&draw).and_then(find));
                    let pipeline = match own {
                        Some((pipeline, maps)) => {
                            if maps {
                                group = draw.maps().unwrap_or(group);
                            }
                            pipeline
                        }
                        None => draw.pipeline(if draw.fading { &fading } else { &whole }),
                    };
                    state.pipeline(rp, pipeline);
                    state.bind_group(rp, 2, group, &[]);
                    draw.draw(rp, state);
                }
            }
        }
        Ok(())
    }
}

/// What a pass is, apart from what it draws.
#[derive(Clone, Copy)]
pub(crate) struct PassShape {
    pub kind: GeometryPassKind,
    pub object_ids: bool,
    pub inputs: Option<GraphBindGroup>,
    pub shadows: Option<GraphBindGroup>,
    pub surroundings: Option<[GraphBindGroup; 2]>,
    /// The same with patterns of lights, and with probes.
    pub rich: Rich<[GraphBindGroup; 2]>,
    /// Of the depth prepass.
    pub normals: bool,
    pub samples: u32,
}

impl PassShape {
    pub(crate) const fn depth(samples: u32, normals: bool) -> Self {
        Self {
            kind: GeometryPassKind::Depth,
            object_ids: false,
            inputs: None,
            shadows: None,
            surroundings: None,
            rich: None,
            normals,
            samples,
        }
    }
}

/// Binds what every pass over the scene has and lets `G` draw. Its state, to go on with.
pub(crate) fn draw_geometry<'a, G: SceneGeometry>(
    draws: &G::Draws,
    context: &'a PassContext<'a>,
    rp: &mut RenderPass<'_>,
    view: SceneView,
    shape: PassShape,
) -> Result<DrawState<'a>, RenderError> {
    let PassShape {
        kind,
        object_ids,
        inputs,
        shadows,
        surroundings,
        rich,
        normals,
        samples,
    } = shape;
    let mut state = DrawState::new(context);
    let (group, offset) = context.view_bind_group();
    state.bind_group(rp, 0, group, &[offset]);
    let (group, offset) = view.bind_group();
    let lit = match inputs {
        Some(inputs) => context.bind_group(inputs)?,
        None => group,
    };
    let shadowed = match shadows {
        Some(shadows) => Some(context.bind_group(shadows)?),
        None => None,
    };
    let both = |groups: Option<[GraphBindGroup; 2]>| match groups {
        Some([taking, other]) => Ok(Some([
            context.bind_group(taking)?,
            context.bind_group(other)?,
        ])),
        None => Ok::<_, RenderError>(None),
    };
    let surrounded = both(surroundings)?;
    let rich = match rich {
        Some((patterns, probes)) => both(Some(patterns))?.zip(Some(both(probes)?)),
        None => None,
    };
    let first = surrounded.map(|[taking, _]| taking);
    let first = first.or(shadowed).unwrap_or(lit);
    state.bind_group(rp, 1, first, &[offset]);
    state.bind_group(rp, 3, context.instance_bind_group(), &[0]);
    let mut pass = GeometryPass {
        context,
        state,
        kind,
        view,
        object_ids,
        inputs: inputs.is_some(),
        lit,
        shadowed,
        surrounded,
        rich,
        normals,
        samples,
    };
    G::draw(draws, &mut pass, rp)?;
    Ok(pass.state)
}

/// Draws a [`SceneGeometry`] into the scene, as an optional feature: when it fails, the scene goes on
/// without it. List it after `Scene3d`.
#[derive(Debug)]
pub struct GeometryFeature<G> {
    geometry: G,
    /// Of this frame, for the lighting inputs and the shadows.
    scene: Option<SceneBindings>,
    /// The views that show it, whether they have shadows, and where their scene uniform is.
    views: Vec<(ViewIndex, bool, u32)>,
}

/// What group 1 of the frame is made of.
#[derive(Debug, Clone, Copy)]
struct SceneBindings {
    slot: SceneSlot,
    inputs: Option<InputBindings>,
    receivers: Option<ShadowBindings>,
    surroundings: Option<SurroundingsBindings>,
}

/// The draws of `G` in the frame table: a type of its own for each provider.
struct Kept<G: SceneGeometry>(G::Draws);

impl<G: SceneGeometry> Default for Kept<G> {
    fn default() -> Self {
        Self(G::Draws::default())
    }
}

impl<G: SceneGeometry> GeometryFeature<G> {
    /// The feature that draws `geometry`.
    #[must_use]
    pub const fn new(geometry: G) -> Self {
        Self {
            geometry,
            scene: None,
            views: Vec::new(),
        }
    }

    /// What it draws, as it was given.
    #[must_use]
    pub const fn geometry(&self) -> &G {
        &self.geometry
    }
}

impl<G: SceneGeometry> RenderFeature for GeometryFeature<G> {
    fn name(&self) -> &'static str {
        G::NAME
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn multisampled(&self) -> bool {
        G::MULTISAMPLED
    }

    fn in_captures(&self) -> bool {
        true
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.scene = None;
        // What imports the modules of the scene needs them.
        cx.shaders().add_package(&crate::SHADERS)?;
        let layouts = SceneLayouts::new(cx)?;
        self.geometry.init(cx, &layouts)
    }

    fn validate_settings(&self, _: &RenderSettings) -> Result<(), RenderError> {
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.geometry.extract(cx)
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.views.clear();
        let Some(scene) = cx.table().get::<SceneData>() else {
            return Err(RenderError::invalid(
                "scene geometry",
                "its feature must come after `Scene3d`",
            ));
        };
        self.scene = scene.scene.map(|slot| SceneBindings {
            slot,
            inputs: scene.inputs,
            receivers: scene.receivers,
            surroundings: scene.surroundings.filter(|_| G::SURROUNDINGS),
        });
        self.views.extend(
            scene
                .views()
                .map(|view| (view.index(), view.shadows(), view.bind_group().1)),
        );
        let mut draws = cx.table().take::<Kept<G>>();
        let prepared = self.geometry.prepare(cx, &mut draws.0);
        self.views
            .retain(|(view, ..)| !G::is_empty(&draws.0, *view));
        cx.table().put(draws);
        prepared
    }

    fn build_stage(
        &self,
        stage: BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let (index, samples) = (view.index(), view.samples());
        let Some((_, shadows, offset)) =
            self.views.iter().find(|(view, ..)| *view == index).copied()
        else {
            return Ok(());
        };
        match stage {
            BuildStage::Depth => {
                let Some(depth) = graph.written_slot::<SceneDepth>() else {
                    return Ok(());
                };
                let normals = if G::NORMALS {
                    graph.written_slot::<SceneNormals>()
                } else {
                    // Those of what it hides would stay.
                    graph.remove_slot::<SceneNormals>();
                    None
                };
                let mut pass = graph.raster_pass(G::DEPTH_NAME);
                let depth = pass.write_depth(depth, DepthLoad::Load);
                let normals = normals.map(|n| pass.write_color(n, ColorLoad::Load));
                let shape = PassShape::depth(samples, normals.is_some());
                pass.record(move |cx, rp| record::<G>(cx, rp, index, shape));
                if let Some(normals) = normals {
                    graph.set_slot::<SceneNormals>(normals);
                }
                graph.set_slot::<SceneDepth>(depth);
            }
            // For the ids it is drawn again, into colors that nobody sees.
            BuildStage::Opaque | BuildStage::ObjectIds => {
                let seen = stage == BuildStage::Opaque;
                let color = if seen {
                    graph.written_slot::<SceneColor>()
                } else {
                    graph.slot::<SceneColor>().ok()
                };
                let (Some(color), Some(depth)) = (color, graph.written_slot::<SceneDepth>()) else {
                    return Ok(());
                };
                let ids = graph.written_slot::<SceneObjectIds>();
                let inputs = if G::LIGHTING_INPUTS && seen {
                    ViewInputs::find(graph)
                } else {
                    None
                };
                let atlas = graph
                    .written_slot::<ShadowAtlas>()
                    .filter(|_| shadows && (G::SHADOWS || G::SURROUNDINGS));
                let mut pass = graph.raster_pass(G::NAME);
                let mut group = None;
                let mut shadowed = None;
                let mut surrounded = None;
                if let Some(scene) = self.scene {
                    let buffer = scene.slot.of_view(offset);
                    let receivers = scene.receivers.filter(|_| G::SHADOWS);
                    if let Some(surroundings) = scene.surroundings {
                        let bound =
                            surroundings.bind(&mut pass, buffer, inputs.as_ref(), atlas, None);
                        surrounded = Some(bound);
                    } else if let (Some(atlas), Some(receivers)) = (atlas, receivers) {
                        let bound = receivers.bind(&mut pass, buffer, inputs.as_ref(), atlas);
                        shadowed = Some(bound);
                    } else if let (Some(inputs), Some(bindings)) = (inputs, scene.inputs) {
                        group = Some(bindings.bind(&mut pass, scene.slot.buffer, &inputs));
                    }
                }
                let load = if seen {
                    ColorLoad::Load
                } else {
                    ColorLoad::Clear(LinearRgba::TRANSPARENT)
                };
                let color = pass.write_color(color, load);
                let ids = ids.map(|ids| pass.write_color(ids, ColorLoad::Load));
                let depth = pass.write_depth(depth, DepthLoad::Load);
                let with_ids = ids.is_some();
                pass.record(move |cx, rp| {
                    record::<G>(
                        cx,
                        rp,
                        index,
                        PassShape {
                            kind: GeometryPassKind::Color,
                            object_ids: with_ids,
                            inputs: group,
                            shadows: shadowed,
                            surroundings: surrounded,
                            rich: None,
                            normals: false,
                            samples,
                        },
                    )
                });
                graph.set_slot::<SceneColor>(color);
                graph.set_slot::<SceneDepth>(depth);
                if let Some(ids) = ids {
                    graph.set_slot::<SceneObjectIds>(ids);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

fn record<G: SceneGeometry>(
    cx: &PassContext<'_>,
    rp: &mut RenderPass<'_>,
    index: ViewIndex,
    shape: PassShape,
) -> Result<(), RenderError> {
    let view = cx.data::<SceneData>()?.require(index)?;
    let draws = &cx.data::<Kept<G>>()?.0;
    draw_geometry::<G>(draws, cx, rp, view, shape).map(drop)
}
