//! The material types of a scene, and how those that come while the program runs get their pipelines
//! (DECISIONS.md #122 to #125).

use std::sync::Arc;

use pragma_renderer_core::pragma_rhi::RenderPipeline;
use pragma_renderer_core::pragma_rhi::pragma_core::tasks::Executor;
use pragma_renderer_core::{
    IdTable, InitContext, ObjectId, PipelineKey, PrepareContext, RawId, RenderError,
    RuntimePipeline, ShaderCode, ShaderError,
};
#[cfg(feature = "hot-reload")]
use pragma_renderer_core::{ShaderJob, SlangCompiler};

use crate::extras::{ExtraOf, TYPES};
use crate::material::Materials;
use crate::material_type::{
    MaterialProgram, MaterialType, MaterialTypeError, MaterialTypeId, MaterialTypeState,
    MaterialTypeStates, Source,
};
use crate::pipelines::{
    Combo, DEBUG_VIEWS, DEPTH_BIT, Family, LAYOUTS, Pipelines, ReadyPasses, TypeKeys,
    TypePipelines, VARIANTS, medium_variant, pass_bit, resolve,
};
use crate::quality::{MODES, Mode};
use crate::scene::MaterialTypeCommand;

/// The most types of a scene.
const MAX_TYPES: usize = 256;
/// How many types are with the compiler at a time.
#[cfg(feature = "hot-reload")]
const MAX_JOBS: usize = 2;

/// The color passes: with lighting inputs, with object ids.
const PASSES: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

/// A set of [`Combo`]s, a bit for each.
pub(crate) type Set = u128;
/// The pipelines that are needed in each mode.
pub(crate) type Needs = [Set; MODES];

impl Combo {
    const LIT: u8 = 64;
    const DEPTH: u8 = Self::LIT + 8;
    const COUNT: u8 = Self::DEPTH + 4 * DEBUG_VIEWS as u8;

    fn all() -> impl Iterator<Item = (u8, Self)> {
        (0..Self::COUNT).filter_map(|at| Some((at, Self::of(at)?)))
    }

    fn of(at: u8) -> Option<Self> {
        let bit = |at: u8, bit: u8| at & bit != 0;
        if at < Self::LIT {
            return Some(Self::Lit {
                layout: *LAYOUTS.get(usize::from(at >> 4))?,
                inputs: bit(at, 8),
                ids: bit(at, 4),
                lights: bit(at, 2),
                fade: bit(at, 1),
            });
        }
        if let Some(at) = at.checked_sub(Self::DEPTH) {
            let at = usize::from(at);
            return Some(Self::Debug {
                layout: *LAYOUTS.get(at / DEBUG_VIEWS)?,
                view: at % DEBUG_VIEWS,
            });
        }
        let at = at.checked_sub(Self::LIT)?;
        Some(Self::Depth {
            layout: *LAYOUTS.get(usize::from(at >> 1))?,
            fade: bit(at, 1),
        })
    }

    const fn layout(self) -> (bool, bool) {
        match self {
            Self::Lit { layout, .. } | Self::Depth { layout, .. } | Self::Debug { layout, .. } => {
                layout
            }
        }
    }

    /// The variant of the type's own shader that it takes in `mode`, if any: its place in
    /// [`VARIANTS`].
    const fn variant(self, mode: Mode) -> Option<usize> {
        match self {
            Self::Lit { inputs, fade, .. } => {
                Some(fade as usize | (inputs as usize) << 1 | (mode.is_low() as usize) << 2)
            }
            _ => None,
        }
    }

    /// Without lamps and lighting inputs: what a view cannot do without.
    pub(crate) const fn is_basic(self) -> bool {
        match self {
            Self::Lit { inputs, lights, .. } => !inputs && !lights,
            Self::Depth { .. } | Self::Debug { .. } => true,
        }
    }
}

/// What of the frames is the same for all types.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Passes {
    /// The bits of [`TypePasses::ready`](crate::pipelines::TypePasses::ready).
    pub bits: u8,
    /// The debug views, by their places.
    pub debug: u8,
    /// Whether the scene has lamps.
    pub lamps: bool,
}

/// How a type is used: the vertex layouts that batches have, and which of them have levels of detail.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Used {
    layouts: Family<bool>,
    fades: Family<bool>,
}

impl Used {
    /// Every layout, with levels of detail.
    pub(crate) fn everything() -> Self {
        let mut all = Self::default();
        for (compact, skinned) in LAYOUTS {
            all.note(compact, skinned, true);
        }
        all
    }

    pub(crate) fn note(&mut self, compact: bool, skinned: bool, fades: bool) {
        *self.layouts.pick_mut(compact, skinned) = true;
        *self.fades.pick_mut(compact, skinned) |= fades;
    }

    /// The pipelines that a type needs for `passes`; `two_sided` ones have a prepass and debug views of
    /// their own.
    pub(crate) fn set(&self, passes: Passes, two_sided: bool) -> Set {
        let mut set = 0;
        for (at, of) in Combo::all() {
            let (compact, skinned) = of.layout();
            let fades = self.fades.pick(compact, skinned);
            let needed = self.layouts.pick(compact, skinned)
                && match of {
                    Combo::Lit {
                        inputs,
                        ids,
                        lights,
                        fade,
                        ..
                    } => {
                        passes.bits & pass_bit(inputs, ids) != 0
                            && (passes.lamps || !lights)
                            && (fades || !fade)
                    }
                    Combo::Depth { fade, .. } => {
                        two_sided && passes.bits & DEPTH_BIT != 0 && (fades || !fade)
                    }
                    Combo::Debug { view, .. } => two_sided && (passes.debug >> view) & 1 != 0,
                };
            if needed {
                set |= bit(at);
            }
        }
        set
    }
}

/// The pipelines in all modes.
fn needs(used: &Used, passes: &[Passes; MODES], two_sided: bool) -> Needs {
    passes.map(|passes| used.set(passes, two_sided))
}

/// Those of `of` that a view cannot do without.
pub(crate) fn basic_only(of: &Needs) -> Needs {
    let basic = Combo::all().filter(|(_, of)| of.is_basic());
    let basic = basic.fold(0, |set, (at, _)| set | bit(at));
    of.map(|set| set & basic)
}

/// Whether `needed` has something that `a` and `b` lack.
fn lacks(needed: &Needs, a: &Needs, b: &Needs) -> bool {
    let mut all = needed.iter().zip(a).zip(b);
    all.any(|((needed, a), b)| needed & !(a | b) != 0)
}

/// The pipelines in `needed` that neither `a` nor `b` has.
fn open<'a>(
    needed: &'a Needs,
    a: Needs,
    b: Needs,
) -> impl Iterator<Item = (Mode, u8, Combo)> + use<'a> {
    let sets = Mode::ALL.into_iter().zip(needed).zip(a).zip(b);
    sets.map(|(((mode, needed), a), b)| (mode, needed & !(a | b)))
        .filter(|(_, open)| *open != 0)
        .flat_map(|(mode, open)| {
            let combos = Combo::all().filter(move |(at, _)| open & bit(*at) != 0);
            combos.map(move |(at, of)| (mode, at, of))
        })
}

const fn bit(at: u8) -> Set {
    1u128 << (at & 127)
}

#[derive(Debug, Clone, Copy)]
struct Pipe {
    mode: Mode,
    at: u8,
    of: Combo,
    id: RuntimePipeline,
    ready: Option<RenderPipeline>,
}

/// A program with what the device has of it.
#[derive(Debug)]
pub(crate) struct Version {
    program: MaterialProgram,
    /// How many programs the type had before.
    revision: u32,
    /// Those that are compiled, or were given.
    code: [Option<ShaderCode>; VARIANTS.len()],
    /// Of the shader library that they were compiled with.
    library: u64,
    pipes: Vec<Pipe>,
    /// The pipelines in `pipes`, those of them that are ready, and those that cannot be made.
    asked: Needs,
    ready: Needs,
    failed: Needs,
    /// Whether something in use is neither ready nor failed.
    waiting: bool,
    /// The pipelines for alpha and shadows that were asked for; `Err` for one that cannot be made.
    extras: Vec<(ExtraOf, Result<RuntimePipeline, ()>)>,
    /// The variants that they need besides those of the others, a bit for each, and those that cannot be had.
    more: u64,
    without: u64,
    /// Whether one of them was asked for in this frame and is not there.
    lacks: bool,
    #[cfg(feature = "hot-reload")]
    /// With the variants that it compiles.
    job: Option<(ShaderJob, Vec<usize>)>,
}

/// What versions work with in a frame.
pub(crate) struct Work<'a> {
    pub pipelines: &'a Pipelines,
    pub executor: Option<&'a Executor>,
    #[cfg(feature = "hot-reload")]
    pub compiler: Option<&'a SlangCompiler>,
    /// How many more types may go to the compiler.
    #[cfg(feature = "hot-reload")]
    pub jobs: usize,
}

impl Version {
    pub(crate) fn new(program: MaterialProgram, revision: u32, library: u64) -> Self {
        let code = match &program.source {
            Source::Spirv(code) => (**code).clone(),
            #[cfg(feature = "hot-reload")]
            Source::Slang(_) => std::array::from_fn(|_| None),
        };
        Self {
            program,
            revision,
            code,
            library,
            pipes: Vec::new(),
            asked: Needs::default(),
            ready: Needs::default(),
            failed: Needs::default(),
            waiting: true,
            extras: Vec::new(),
            more: 0,
            without: 0,
            lacks: false,
            #[cfg(feature = "hot-reload")]
            job: None,
        }
    }

    /// Forgets a lost device. What the compiler had is started again.
    pub(crate) fn reset(&mut self) {
        self.pipes.clear();
        self.extras.clear();
        (self.asked, self.ready, self.failed) = Default::default();
        self.waiting = true;
        #[cfg(feature = "hot-reload")]
        {
            self.job = None;
        }
    }

    fn code(&self, at: usize) -> Option<&ShaderCode> {
        let own = self.code.get(at)?.as_ref();
        match &self.program.source {
            // What was given without variants for `Low` has those for `Medium` there.
            Source::Spirv(_) => own.or_else(|| self.code.get(medium_variant(at))?.as_ref()),
            #[cfg(feature = "hot-reload")]
            Source::Slang(_) => own,
        }
    }

    fn fail(&mut self, mode: Mode, at: u8) {
        if let Some(set) = self.failed.get_mut(mode.index()) {
            *set |= bit(at);
        }
    }

    /// Whether everything in `needed` is there or cannot be made.
    pub(crate) fn settled(&self, needed: &Needs) -> bool {
        !lacks(needed, &self.ready, &self.failed)
    }

    /// Those that are there, and those that were asked for.
    pub(crate) fn counts(&self, mode: Mode) -> (usize, usize) {
        let count = |sets: &Needs| {
            let set = sets.get(mode.index()).copied().unwrap_or(0);
            set.count_ones() as usize
        };
        (count(&self.ready), count(&self.asked))
    }

    /// Goes on with the pipelines in `needed`. An error comes once; the pipelines that it is about are
    /// in `failed` then.
    pub(crate) fn advance(
        &mut self,
        cx: &mut PrepareContext<'_>,
        work: &mut Work<'_>,
        needed: &Needs,
    ) -> Result<(), RenderError> {
        let more = self.more & !self.without != 0;
        if self.settled(needed) && !more {
            return Ok(());
        }
        let Some(executor) = work.executor else {
            for (failed, needed) in self.failed.iter_mut().zip(needed) {
                *failed |= needed;
            }
            self.without |= self.more;
            return Err(RenderError::invalid(
                "material type",
                "the scene has no executor: see `Scene3d::with_executor`",
            ));
        };
        self.compile(cx, work, executor, needed)?;
        for (mode, at, of) in open(needed, self.asked, self.failed) {
            let code = match of.variant(mode).map(|at| self.code(at)) {
                Some(Some(code)) => Some(code.clone()),
                // It is with the compiler.
                Some(None) => continue,
                None => None,
            };
            let sides = (self.program.two_sided, self.program.maps);
            let asked = self
                .pipes
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))
                .and_then(|()| {
                    let samples = mode.samples();
                    let pipelines = work.pipelines;
                    pipelines.request(cx, executor, of, samples, sides, code.as_ref())
                });
            let id = asked.inspect_err(|_| self.fail(mode, at))?;
            self.pipes.push(Pipe {
                mode,
                at,
                of,
                id,
                ready: None,
            });
            if let Some(asked) = self.asked.get_mut(mode.index()) {
                *asked |= bit(at);
            }
        }
        for pipe in self.pipes.iter_mut().filter(|pipe| pipe.ready.is_none()) {
            let at = pipe.mode.index();
            let (Some(failed), Some(ready)) = (self.failed.get_mut(at), self.ready.get_mut(at))
            else {
                continue;
            };
            if *failed & bit(pipe.at) != 0 {
                continue;
            }
            let found = cx.runtime_pipeline(pipe.id);
            pipe.ready = found.inspect_err(|_| *failed |= bit(pipe.at))?;
            if pipe.ready.is_some() {
                *ready |= bit(pipe.at);
            }
        }
        Ok(())
    }

    /// Gets the code that `needed` lacks.
    fn compile(
        &mut self,
        cx: &mut PrepareContext<'_>,
        work: &mut Work<'_>,
        executor: &Executor,
        needed: &Needs,
    ) -> Result<(), RenderError> {
        let mut missing = [false; VARIANTS.len()];
        for (mode, _, of) in open(needed, self.asked, self.failed) {
            if let Some(at) = of.variant(mode)
                && let (Some(missing), None) = (missing.get_mut(at), self.code(at))
            {
                *missing = true;
            }
        }
        self.more &= !self.without;
        for at in 0..VARIANTS.len() {
            let bit = 1u64.wrapping_shl(at as u32);
            if self.more & bit == 0 {
                continue;
            }
            if self.code(at).is_some() {
                self.more &= !bit;
            } else if let Some(missing) = missing.get_mut(at) {
                *missing = true;
            }
        }
        if !missing.contains(&true) {
            return Ok(());
        }
        let variants = || {
            let all = VARIANTS.iter().zip(missing).enumerate();
            all.filter(|(_, (_, missing))| *missing)
                .map(|(at, (of, _))| (at, *of))
        };
        let result = match &self.program.source {
            Source::Spirv(_) => Err(variants().next().map_or(
                RenderError::invalid("material type", "missing variant"),
                |(_, of)| {
                    let names: Vec<_> = of.iter().map(|(name, _)| *name).collect();
                    ShaderError::unknown_variant(self.program.name(), &names.join(", ")).into()
                },
            )),
            #[cfg(feature = "hot-reload")]
            Source::Slang(source) => match (self.job.take(), work.compiler) {
                (Some((job, asked)), _) => match cx.take_shader(job) {
                    None => {
                        self.job = Some((job, asked));
                        Ok(())
                    }
                    Some(result) => result.map_err(RenderError::from).map(|codes| {
                        // In the order in which they were asked for.
                        for (at, code) in asked.into_iter().zip(codes) {
                            if let Some(slot) = self.code.get_mut(at) {
                                *slot = Some(code);
                            }
                        }
                    }),
                },
                (None, None) => Err(RenderError::invalid(
                    "material type",
                    "the scene has no compiler: see `Scene3d::with_shader_compiler`",
                )),
                (None, Some(_)) if work.jobs == 0 => Ok(()),
                (None, Some(compiler)) => {
                    work.jobs = work.jobs.saturating_sub(1);
                    let defs: Vec<_> = variants().map(|(_, of)| of).collect();
                    let root = self.program.root();
                    cx.compile_shader(compiler, executor, &root, source, &defs)
                        .map(|job| self.job = Some((job, variants().map(|(at, _)| at).collect())))
                }
            },
        };
        let _ = (&cx, &executor, &work);
        // Everything that waits for the code.
        result.inspect_err(|_| {
            self.without |= self.more;
            self.more = 0;
            let (asked, failed) = (self.asked, self.failed);
            for (mode, at, of) in open(needed, asked, failed) {
                let without = of.variant(mode).and_then(|at| missing.get(at));
                if without == Some(&true) {
                    self.fail(mode, at);
                }
            }
        })
    }

    /// Whether everything in `needed` is there.
    pub(crate) fn has(&self, needed: &Needs) -> bool {
        !lacks(needed, &self.ready, &self.ready)
    }

    /// Gives everything back.
    pub(crate) fn release(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        #[cfg(feature = "hot-reload")]
        if let Some((job, _)) = self.job.take() {
            cx.cancel_shader(job);
        }
        for (_, id) in self.extras.drain(..) {
            if let Ok(id) = id {
                cx.release_pipeline(id)?;
            }
        }
        self.pipes
            .drain(..)
            .try_for_each(|pipe| cx.release_pipeline(pipe.id))
    }

    /// The pipeline of an extra, once it is there; it is asked for with the first call. An error comes
    /// once.
    fn extra(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        executor: &Executor,
        of: ExtraOf,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        if let Some((_, id)) = self.extras.iter().find(|(known, _)| *known == of) {
            return match id {
                Ok(id) => {
                    let found = cx.runtime_pipeline(*id)?;
                    self.lacks |= found.is_none();
                    Ok(found)
                }
                Err(()) => Ok(None),
            };
        }
        let code = match of.extra.variant(of.mode) {
            None => None,
            Some(at) => match self.code(at) {
                Some(code) => Some(code.clone()),
                None => {
                    let bit = 1u64.wrapping_shl(at as u32);
                    self.more |= bit;
                    self.lacks |= self.without & bit == 0;
                    return Ok(None);
                }
            },
        };
        self.extras
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let sides = (self.program.two_sided, self.program.maps);
        let asked = pipelines.extra(of, "", sides, &mut |root, defs, desc| {
            let code = match &code {
                Some(code) => code.clone(),
                None => cx.shader_code(root, defs)?,
            };
            cx.request_pipeline(&code, desc, executor)
        });
        match asked {
            Ok(id) => {
                self.extras.push((of, Ok(id)));
                self.lacks = true;
                Ok(None)
            }
            Err(error) => {
                self.extras.push((of, Err(())));
                Err(error)
            }
        }
    }

    /// The pipelines of `mode` for the layouts in use.
    pub(crate) fn resolve(&self, used: &Used, with_inputs: bool, mode: Mode) -> TypePipelines {
        self.resolve_with(used, with_inputs, mode, self.program.two_sided)
    }

    /// The same for a version of the built-in shading, with a prepass of its own or without.
    pub(crate) fn resolve_built_in(
        &self,
        used: &Used,
        with_inputs: bool,
        mode: Mode,
        own_depth: bool,
    ) -> TypePipelines {
        self.resolve_with(used, with_inputs, mode, own_depth)
    }

    fn resolve_with(
        &self,
        used: &Used,
        with_inputs: bool,
        mode: Mode,
        two_sided: bool,
    ) -> TypePipelines {
        let mut all = TypePipelines::default();
        let maps = self.program.maps;
        for (compact, skinned) in LAYOUTS {
            if used.layouts.pick(compact, skinned) {
                *all.pick_mut(compact, skinned) =
                    Some(ReadyPasses::empty(with_inputs, two_sided, maps));
            }
        }
        for pipe in self.pipes.iter().filter(|pipe| pipe.mode == mode) {
            let (compact, skinned) = pipe.of.layout();
            if let Some(passes) = all.pick_mut(compact, skinned)
                && let Some(place) = passes.place(pipe.of)
            {
                *place = pipe.ready;
            }
        }
        for (compact, skinned) in LAYOUTS {
            let fades = used.fades.pick(compact, skinned);
            let Some(passes) = all.pick_mut(compact, skinned) else {
                continue;
            };
            let mut has = |of| passes.place(of).is_some_and(|pipeline| pipeline.is_some());
            let layout = (compact, skinned);
            let mut ready = 0;
            for (inputs, ids) in PASSES {
                let mut lit = |fade| {
                    has(Combo::Lit {
                        layout,
                        inputs,
                        ids,
                        lights: false,
                        fade,
                    })
                };
                if lit(false) && (!fades || lit(true)) {
                    ready |= pass_bit(inputs, ids);
                }
            }
            let mut depth = |fade| has(Combo::Depth { layout, fade });
            if !two_sided || (depth(false) && (!fades || depth(true))) {
                ready |= DEPTH_BIT;
            }
            passes.ready = ready;
        }
        all
    }
}

/// A type from before the renderer (DECISIONS.md #100).
#[derive(Debug)]
struct Packaged {
    kind: MaterialType,
    /// Why it cannot be used.
    keys: Result<TypeKeys, RenderError>,
    /// For the modes that the registered pipelines are not for (DECISIONS.md #129).
    other_modes: Option<Version>,
}

#[derive(Debug, Default)]
struct Slot {
    /// `None` while no type has it.
    id: Option<MaterialTypeId>,
    /// Draws until there is an active version.
    packaged: Option<Packaged>,
    active: Option<Version>,
    next: Option<Version>,
    error: Option<Arc<MaterialTypeError>>,
    /// Of the newest program.
    revision: u32,
    used: Used,
}

impl Slot {
    /// The version that draws, or `None` for the packaged one.
    fn drawn(&self) -> Option<u32> {
        match (&self.active, &self.packaged) {
            (Some(version), _) => Some(version.revision),
            (None, Some(packaged)) => packaged.keys.is_ok().then_some(0),
            (None, None) => None,
        }
    }

    /// Goes on with what a type from before the renderer needs in the modes that it has no registered
    /// pipelines for.
    fn advance_packaged(
        &mut self,
        cx: &mut PrepareContext<'_>,
        work: &mut Work<'_>,
        passes: &[Passes; MODES],
        library: u64,
    ) -> Result<(), RenderError> {
        let Some(packaged) = &mut self.packaged else {
            return Ok(());
        };
        let superseded = self.active.is_some() || self.id.is_none() || packaged.keys.is_err();
        let old = packaged.other_modes.as_mut();
        if let Some(old) = old.filter(|old| superseded || old.library != library) {
            old.release(cx)?;
            packaged.other_modes = None;
        }
        if superseded {
            return Ok(());
        }
        let kind = packaged.kind;
        let mut needed = needs(&self.used, passes, kind.two_sided);
        if let Some(registered) = needed.first_mut() {
            *registered = 0;
        }
        if needed == Needs::default() {
            return Ok(());
        }
        let result = match packaged.other_modes.take() {
            Some(version) => Ok(version),
            None => MaterialProgram::from_library(cx, &kind)
                .map(|program| Version::new(program, 0, library)),
        };
        let result = result.and_then(|mut version| {
            let result = version.advance(cx, work, &needed);
            packaged.other_modes = Some(version);
            result
        });
        match result {
            Ok(()) => Ok(()),
            Err(error) => self.fail(cx, kind.root, 0, error),
        }
    }

    /// Notes and reports an error; only a lost device is one for the caller.
    fn fail(
        &mut self,
        cx: &mut PrepareContext<'_>,
        name: &str,
        revision: u32,
        error: RenderError,
    ) -> Result<(), RenderError> {
        if error.is_device_lost() {
            return Err(error);
        }
        cx.skipped("material type", 1, error.clone());
        self.error = Some(Arc::new(MaterialTypeError {
            name: name.to_owned(),
            revision,
            error,
        }));
        Ok(())
    }
}

/// Where the shader of a type is, for [`Extras`](crate::extras::Extras).
#[derive(Debug, Clone, Copy)]
pub(crate) enum TypeSource {
    Package(MaterialType),
    /// It came while the program runs, and [`MaterialTypes::extra`] has the pipelines.
    Program {
        maps: bool,
    },
    None,
}

/// The types of a scene. The number of one is its place plus 1.
#[derive(Debug, Default)]
pub(crate) struct MaterialTypes {
    slots: Vec<Slot>,
    /// The places of those that came by commands.
    places: IdTable<MaterialTypeId, usize>,
    free: Vec<usize>,
    /// What nobody needs any more, until the next `prepare`.
    old: Vec<Version>,
    retired: Vec<PipelineKey>,
    /// Types that found no room in this frame.
    refused: u32,
    executor: Option<Executor>,
    #[cfg(feature = "hot-reload")]
    compiler: Option<SlangCompiler>,
}

impl MaterialTypes {
    pub(crate) fn set_executor(&mut self, executor: &Executor) {
        self.executor = Some(executor.clone());
    }

    pub(crate) const fn executor(&self) -> Option<&Executor> {
        self.executor.as_ref()
    }

    #[cfg(feature = "hot-reload")]
    pub(crate) fn set_compiler(&mut self, compiler: &SlangCompiler) {
        self.compiler = Some(compiler.clone());
    }

    /// Adds a type before there is a renderer.
    pub(crate) fn add(&mut self, kind: MaterialType) -> MaterialTypeId {
        let place = self.slots.len();
        let index = u32::try_from(place).unwrap_or(u32::MAX);
        // No id of an `IdSpace` has this generation.
        let id = MaterialTypeId::from_raw(RawId::new(index, u32::MAX));
        self.slots.push(Slot {
            id: Some(id),
            packaged: Some(Packaged {
                kind,
                keys: Err(RenderError::invalid("material type", "not initialized")),
                other_modes: None,
            }),
            ..Slot::default()
        });
        id
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    fn place(&self, id: MaterialTypeId) -> Option<usize> {
        let raw = id.raw();
        let place = if raw.generation() == u32::MAX {
            raw.index() as usize
        } else {
            *self.places.get(id)?
        };
        (self.slots.get(place)?.id == Some(id)).then_some(place)
    }

    /// The number of a type in batches: 0 is the built-in one. `None` if there is no such type.
    pub(crate) fn order(&self, id: MaterialTypeId) -> Option<u32> {
        u32::try_from(self.place(id)?.checked_add(1)?).ok()
    }

    /// By the number of a type, less one: whether both of its sides are drawn.
    pub(crate) fn sides(&self) -> impl Iterator<Item = bool> + '_ {
        self.slots
            .iter()
            .map(|slot| match (&slot.active, &slot.packaged) {
                (Some(version), _) => version.program.two_sided,
                (None, Some(packaged)) => packaged.kind.two_sided,
                (None, None) => false,
            })
    }

    /// Carries out a command. `Ok(false)` for a stale id; `removed` counts the materials that lost
    /// their type.
    pub(crate) fn command(
        &mut self,
        command: MaterialTypeCommand,
        materials: &mut Materials,
        ids: &pragma_renderer_core::IdSpace,
        removed: &mut u32,
    ) -> Result<bool, RenderError> {
        match command {
            MaterialTypeCommand::Add(id, program) => {
                if id.raw() == RawId::INVALID || self.place(id).is_some() {
                    return Ok(false);
                }
                let live = self.slots.len().saturating_sub(self.free.len());
                if live >= MAX_TYPES {
                    self.refused = self.refused.saturating_add(1);
                    ids.release(id);
                    return Ok(true);
                }
                let oom = |_| RenderError::out_of_memory(1);
                self.free.try_reserve(1).map_err(oom)?;
                let place = match self.free.pop() {
                    Some(place) => place,
                    None => {
                        self.slots.try_reserve(1).map_err(oom)?;
                        self.slots.push(Slot::default());
                        self.slots.len().saturating_sub(1)
                    }
                };
                self.places.insert(id, place)?;
                let Some(slot) = self.slots.get_mut(place) else {
                    return Ok(false);
                };
                let maps = program.maps;
                *slot = Slot {
                    id: Some(id),
                    next: Some(Version::new(program, 0, 0)),
                    ..Slot::default()
                };
                if let Some(order) = self.order(id) {
                    materials.set_kind(order, maps)?;
                }
                Ok(true)
            }
            MaterialTypeCommand::Replace(id, program) => {
                let Some(slot) = self.place(id).and_then(|place| self.slots.get_mut(place)) else {
                    return Ok(false);
                };
                slot.revision = slot.revision.saturating_add(1);
                let next = Version::new(program, slot.revision, 0);
                // The error of an older program says nothing about this one.
                slot.error = None;
                self.old.extend(slot.next.replace(next));
                Ok(true)
            }
            MaterialTypeCommand::Remove(id) => {
                let (Some(place), Some(order)) = (self.place(id), self.order(id)) else {
                    return Ok(false);
                };
                *removed = removed.saturating_add(materials.unshade(order)?);
                if id.raw().generation() != u32::MAX {
                    self.places.remove(id);
                    ids.release(id);
                    self.free.push(place);
                }
                let Some(slot) = self.slots.get_mut(place) else {
                    return Ok(false);
                };
                // A packaged one stays here for its registered pipelines.
                slot.id = None;
                let packaged = slot.packaged.as_mut();
                self.old.extend(packaged.and_then(|p| p.other_modes.take()));
                self.old.extend(slot.active.take());
                self.old.extend(slot.next.take());
                (slot.error, slot.used) = (None, Used::default());
                self.retire(place);
                Ok(true)
            }
        }
    }

    /// Gives up the registered pipelines of a packaged type, except those that others use.
    fn retire(&mut self, place: usize) {
        let keys = |slot: &Slot| {
            let packaged = slot.packaged.as_ref()?;
            let keys = packaged.keys.as_ref().ok()?;
            Some(LAYOUTS.map(|(compact, skinned)| keys.pick(compact, skinned)))
        };
        let Some(gone) = self.slots.get(place).and_then(keys) else {
            return;
        };
        let superseded = |slot: &Slot| slot.id.is_none() || slot.active.is_some();
        let others = self.slots.iter().enumerate();
        let kept: Vec<PipelineKey> = others
            .filter(|(at, slot)| *at != place && !superseded(slot))
            .filter_map(|(_, slot)| keys(slot))
            .flatten()
            .flat_map(|passes| passes.all_keys())
            .collect();
        let gone = gone.into_iter().flat_map(|passes| passes.all_keys());
        self.retired.extend(gone.filter(|key| !kept.contains(key)));
    }

    /// Registers the pipelines of the packaged types, and forgets a lost device. A type that has none
    /// is drawn as the built-in one, and the frames say why: the scene goes on without it.
    pub(crate) fn init(&mut self, cx: &mut InitContext<'_>, pipelines: &Pipelines) {
        self.old.clear();
        self.retired.clear();
        for slot in &mut self.slots {
            for version in [&mut slot.active, &mut slot.next].into_iter().flatten() {
                version.reset();
            }
            // Also one that is replaced: the keys of an application stay what they were.
            if let Some(packaged) = &mut slot.packaged {
                packaged.other_modes = None;
                let kind = packaged.kind;
                packaged.keys = cx
                    .shaders()
                    .add_package(kind.package)
                    .map_err(RenderError::from)
                    .and_then(|()| pipelines.register(cx, &kind));
            }
        }
        for place in 0..self.slots.len() {
            let slot = self.slots.get(place);
            if slot.is_some_and(|slot| slot.id.is_none() || slot.active.is_some()) {
                self.retire(place);
            }
        }
    }

    /// Takes over which vertex layouts are drawn with which type: its number, compact, skinned, and
    /// whether the mesh has levels of detail.
    pub(crate) fn use_for(&mut self, batches: impl Iterator<Item = (u32, bool, bool, bool)>) {
        for slot in &mut self.slots {
            slot.used = Used::default();
        }
        for (kind, compact, skinned, fades) in batches {
            let at = (kind as usize).checked_sub(1);
            if let Some(slot) = at.and_then(|at| self.slots.get_mut(at)) {
                slot.used.note(compact, skinned, fades);
            }
        }
    }

    /// Goes on with everything that is on its way, before the materials are looked at. `passes` are
    /// those of the last frames in each mode.
    pub(crate) fn advance(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        materials: &mut Materials,
        passes: &[Passes; MODES],
    ) -> Result<(), RenderError> {
        let refused = std::mem::take(&mut self.refused);
        let most = MAX_TYPES as u64;
        cx.skipped(
            "material type",
            refused,
            RenderError::limit_exceeded("material types", most.saturating_add(1), most),
        );
        for key in self.retired.drain(..) {
            cx.retire_pipeline(key)?;
        }
        for mut version in self.old.drain(..) {
            version.release(cx)?;
        }
        #[cfg(feature = "hot-reload")]
        let busy = {
            let versions = self
                .slots
                .iter()
                .flat_map(|slot| [&slot.active, &slot.next]);
            versions.flatten().filter(|v| v.job.is_some()).count()
        };
        let mut work = Work {
            pipelines,
            executor: self.executor.as_ref(),
            #[cfg(feature = "hot-reload")]
            compiler: self.compiler.as_ref(),
            #[cfg(feature = "hot-reload")]
            jobs: MAX_JOBS.saturating_sub(busy),
        };
        let library = cx.shader_revision();
        let mut superseded = Vec::new();
        for (place, slot) in self.slots.iter_mut().enumerate() {
            slot.advance_packaged(cx, &mut work, passes, library)?;
            if slot.active.is_none() && slot.next.is_none() {
                continue;
            }
            // Modules of the library changed: what was compiled with them is outdated.
            if let Some(next) = &mut slot.next
                && next.library != library
            {
                next.release(cx)?;
                *next = Version::new(next.program.clone(), next.revision, library);
            }
            if let Some(active) = &mut slot.active
                && active.library != library
            {
                active.library = library;
                if slot.next.is_none() && active.program.uses_library() {
                    let program = active.program.clone();
                    slot.next = Some(Version::new(program, active.revision, library));
                }
            }
            if let Some(mut active) = slot.active.take() {
                active.lacks = false;
                let needed = needs(&slot.used, passes, active.program.two_sided);
                let result = active.advance(cx, &mut work, &needed);
                active.waiting = !active.settled(&needed);
                let noted = match result {
                    Err(error) => slot.fail(cx, active.program.name(), active.revision, error),
                    Ok(()) => Ok(()),
                };
                // Also when the device is lost: what is in it has to be given back.
                slot.active = Some(active);
                noted?;
            }
            let Some(mut next) = slot.next.take() else {
                continue;
            };
            let mut needed = needs(&slot.used, passes, next.program.two_sided);
            if needed == Needs::default() {
                // One pipeline, to know that the shader is good.
                let used = Used {
                    layouts: {
                        let mut layouts = Family::default();
                        *layouts.pick_mut(true, false) = true;
                        layouts
                    },
                    ..Used::default()
                };
                let bits = passes.first().map_or(0, |passes| passes.bits);
                let first = bits & bits.wrapping_neg() & !DEPTH_BIT;
                let probe = Passes {
                    bits: if first == 0 {
                        pass_bit(false, false)
                    } else {
                        first
                    },
                    ..Passes::default()
                };
                if let Some(needed) = needed.first_mut() {
                    *needed = used.set(probe, false);
                }
            }
            match next.advance(cx, &mut work, &needed) {
                // Not its fault: the next device makes it.
                Err(error) if error.is_device_lost() => {
                    slot.next = Some(next);
                    return Err(error);
                }
                Err(error) => {
                    slot.fail(cx, next.program.name(), next.revision, error)?;
                    next.release(cx)?;
                }
                Ok(()) if next.has(&needed) => {
                    let order = u32::try_from(place.saturating_add(1)).unwrap_or(u32::MAX);
                    materials.set_kind(order, next.program.maps)?;
                    next.waiting = false;
                    match slot.active.replace(next) {
                        Some(mut old) => old.release(cx)?,
                        None if slot.packaged.is_some() => superseded.push(place),
                        None => {}
                    }
                }
                Ok(()) => slot.next = Some(next),
            }
        }
        for place in superseded {
            self.retire(place);
        }
        Ok(())
    }

    /// Whether what draws has all that `passes` of `mode` need, as far as it can be made.
    pub(crate) fn settled(&self, mode: Mode, passes: &[Passes; MODES]) -> bool {
        let only = mode.only(passes);
        self.slots.iter().all(|slot| {
            let packaged = slot.packaged.as_ref();
            let packaged = packaged.filter(|p| slot.id.is_some() && p.keys.is_ok());
            let (version, two_sided) = match (&slot.active, packaged) {
                (Some(version), _) => (Some(version), version.program.two_sided),
                (None, Some(packaged)) => (packaged.other_modes.as_ref(), packaged.kind.two_sided),
                (None, None) => return true,
            };
            let needed = needs(&slot.used, &only, two_sided);
            needed == Needs::default() || version.is_some_and(|v| v.settled(&needed))
        })
    }

    /// The pipelines of this frame in another mode than the first, by the type's number less one.
    pub(crate) fn resolve_mode(&self, mode: Mode, with_inputs: bool, out: &mut Vec<TypePipelines>) {
        out.clear();
        out.extend(self.slots.iter().map(|slot| {
            let packaged = slot.packaged.as_ref();
            let other = packaged.and_then(|packaged| packaged.other_modes.as_ref());
            let version = slot.active.as_ref().or(other);
            version
                .filter(|_| slot.id.is_some())
                .map_or_else(TypePipelines::default, |version| {
                    version.resolve(&slot.used, with_inputs, mode)
                })
        }));
    }

    /// The pipelines of this frame, by the type's number less one.
    pub(crate) fn resolve(
        &self,
        cx: &mut PrepareContext<'_>,
        stand_in: RenderPipeline,
        with_inputs: bool,
        out: &mut Vec<TypePipelines>,
    ) {
        out.clear();
        for slot in &self.slots {
            out.push(match (&slot.active, &slot.packaged) {
                _ if slot.id.is_none() => TypePipelines::default(),
                (Some(version), _) => version.resolve(&slot.used, with_inputs, Mode::DEFAULT),
                (None, Some(packaged)) => match &packaged.keys {
                    Ok(keys) => resolve(keys, &slot.used.layouts, cx, stand_in),
                    Err(error) => {
                        cx.skipped("material type", 1, error.clone());
                        TypePipelines::default()
                    }
                },
                (None, None) => TypePipelines::default(),
            });
        }
    }

    /// Where the type at `source` of the extra pipelines has its shader.
    pub(crate) fn source(&self, source: usize) -> TypeSource {
        let slot = source.checked_sub(TYPES).and_then(|at| self.slots.get(at));
        match slot.map(|slot| (&slot.active, &slot.packaged, slot.id)) {
            Some((Some(version), _, Some(_))) => TypeSource::Program {
                maps: version.program.maps,
            },
            Some((None, Some(packaged), Some(_))) if packaged.keys.is_ok() => {
                TypeSource::Package(packaged.kind)
            }
            _ => TypeSource::None,
        }
    }

    /// An extra pipeline of a [`TypeSource::Program`].
    pub(crate) fn extra(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pipelines: &Pipelines,
        source: usize,
        of: ExtraOf,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        let slot = source
            .checked_sub(TYPES)
            .and_then(|at| self.slots.get_mut(at));
        let (Some(slot), Some(executor)) = (slot, &self.executor) else {
            return Ok(None);
        };
        let Some(mut version) = slot.active.take() else {
            return Ok(None);
        };
        let found = version.extra(cx, pipelines, executor, of);
        let found = found.or_else(|error| {
            let name = version.program.name();
            slot.fail(cx, name, version.revision, error).map(|()| None)
        });
        slot.active = Some(version);
        found
    }

    /// Whether a pipeline that [`extra`](Self::extra) did not have may still come.
    pub(crate) fn extra_waits(&self, source: usize, of: ExtraOf) -> bool {
        let slot = source.checked_sub(TYPES).and_then(|at| self.slots.get(at));
        let slot = slot.filter(|slot| slot.error.is_none() && self.executor.is_some());
        let version = slot.and_then(|slot| slot.active.as_ref());
        version.is_some_and(|version| {
            let mut known = version.extras.iter();
            match known.find(|(known, _)| *known == of) {
                Some((_, id)) => id.is_ok(),
                None => of
                    .extra
                    .variant(of.mode)
                    .is_some_and(|at| version.without & 1u64.wrapping_shl(at as u32) == 0),
            }
        })
    }

    /// Which program draws the type with the number `order`, for the hash of a frame. `None` for a
    /// packaged one and for none.
    pub(crate) fn drawn_version(&self, order: u32) -> Option<(u64, u32)> {
        let slot = self.slots.get((order as usize).checked_sub(1)?)?;
        let version = slot.active.as_ref()?;
        Some((slot.id?.raw().to_bits(), version.revision))
    }

    /// Writes what became of the types.
    pub(crate) fn report(&self, states: &mut MaterialTypeStates) {
        states.0.clear();
        states.0.extend(self.slots.iter().filter_map(|slot| {
            Some((
                slot.id?,
                MaterialTypeState {
                    newest: slot.revision,
                    drawn: slot.drawn(),
                    compiling: slot.next.is_some(),
                    waiting: slot.active.as_ref().is_some_and(|v| v.waiting || v.lacks),
                    pipelines: slot
                        .active
                        .as_ref()
                        .map_or(0, |v| v.pipes.len().saturating_add(v.extras.len())),
                    error: slot.error.clone(),
                },
            ))
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pipeline_has_its_own_bit() {
        let all: Vec<_> = Combo::all().collect();
        assert_eq!(all.len(), 92);
        for (i, (_, of)) in all.iter().enumerate() {
            assert!(!all[..i].iter().any(|(_, other)| other == of), "{of:?}");
        }
    }

    #[test]
    fn only_what_is_used_is_needed() {
        let mut used = Used::default();
        let plain = Passes {
            bits: pass_bit(false, false) | DEPTH_BIT,
            debug: 0,
            lamps: false,
        };
        assert_eq!(used.set(plain, true), 0);
        *used.layouts.pick_mut(true, false) = true;
        assert_eq!(used.set(plain, false).count_ones(), 1);
        // And its own prepass.
        assert_eq!(used.set(plain, true).count_ones(), 2);
        *used.fades.pick_mut(true, false) = true;
        let all = Passes {
            bits: 31,
            debug: 31,
            lamps: true,
        };
        assert_eq!(used.set(all, false).count_ones(), 16);
        assert_eq!(used.set(all, true).count_ones(), 16 + 2 + 5);
    }
}
