//! Material types (DECISIONS.md #100, #101): shaders of others for the meshes of the scene.

use pragma_renderer_core::pragma_rhi::RenderPipeline;
use pragma_renderer_core::{
    InitContext, PipelineKey, PrepareContext, RenderError, ShaderCode, ShaderDef, ShaderDiagnostic,
    ShaderError, ShaderLibrary, ShaderPackage, TextureId, define_id,
};
use std::sync::Arc;

use crate::pipelines::{Family, LAYOUTS, Pipelines, TypeKeys, TypePipelines, VARIANTS, resolve};

/// A material type: a shader of one's own for meshes, with parameters of its own. It works with
/// everything meshes do: batches, lights in clusters, the depth prepass, fades between levels of
/// detail, object ids, skins and debug views.
///
/// The shader is a Slang root that implements `IMaterialShader` of `pragma.material` and includes
/// `pragma/material_entries.slang`; `docs/extensions.md` shows one. Give the type to
/// [`Scene3d::add_material_type`](crate::Scene3d::add_material_type), and a material to the type with
/// [`Scene3dCommands::set_material_shading`](crate::Scene3dCommands::set_material_shading).
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct MaterialType {
    /// The package that has the shader.
    pub package: &'static ShaderPackage,
    /// The name of the root, such as `game::toon`. It has the variants `FADE`, and for a scene with
    /// lighting inputs `INPUTS` and both. All of them once more with `TIER_LOW` make it cheaper in views
    /// with [`PbrTier::Low`](crate::PbrTier::Low); without, it is drawn there as in others.
    pub root: &'static str,
    /// Draws both sides of each triangle. The shader defines `MATERIAL_TWO_SIDED` as 1, so that the
    /// normal points to the side that is seen.
    pub two_sided: bool,
    /// The shader gets the maps of its materials, and [`MaterialShading::textures`]. It defines
    /// `MATERIAL_MAPS` as 1; without that, or with it for a type that does not say so, the pipelines
    /// fail and the materials are drawn as built in.
    pub maps: bool,
}

impl MaterialType {
    /// A type with one side.
    #[must_use]
    pub const fn new(package: &'static ShaderPackage, root: &'static str) -> Self {
        Self {
            package,
            root,
            two_sided: false,
            maps: false,
        }
    }

    /// The type with [`maps`](Self::maps).
    #[must_use]
    pub const fn with_maps(mut self) -> Self {
        self.maps = true;
        self
    }

    /// The type with [`two_sided`](Self::two_sided).
    #[must_use]
    pub const fn with_two_sides(mut self) -> Self {
        self.two_sided = true;
        self
    }
}

define_id!(
    /// A material type of one [`Scene3d`](crate::Scene3d): a [`MaterialType`] from before the renderer, or
    /// one that a command added. It stays the same when the type gets another program; after its removal
    /// it is stale and never names a later type.
    MaterialTypeId,
    "material type"
);

/// A variant of the shader of a material type, by the definitions that it is compiled with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MaterialVariant {
    /// None.
    Plain,
    /// `FADE=true`, for objects between two levels of detail.
    Fade,
    /// `INPUTS=true`, for scenes with lighting inputs.
    Inputs,
    /// Both.
    FadeInputs,
    /// `TIER_LOW=true`, for views with [`PbrTier::Low`](crate::PbrTier::Low). What a program lacks of
    /// this and the next three is drawn with its variant for `Medium` there.
    Low,
    /// `FADE=true` and `TIER_LOW=true`.
    LowFade,
    /// `INPUTS=true` and `TIER_LOW=true`.
    LowInputs,
    /// All three.
    LowFadeInputs,
    /// `ALPHA=true`, for materials with [`AlphaMode::Mask`](pragma_renderer_core::AlphaMode::Mask) and
    /// [`Blend`](pragma_renderer_core::AlphaMode::Blend). A program without it leaves those to the built-in
    /// material.
    Alpha,
    /// `ALPHA=true` and `INPUTS=true`.
    AlphaInputs,
    /// `ALPHA=true` and `SHADOWS=true`.
    AlphaShadows,
    /// `SHADOWS=true`, for views with shadows. Without this and the next, shadows do not fall on objects of
    /// the type.
    Shadows,
    /// `FADE=true` and `SHADOWS=true`.
    FadeShadows,
    /// `ALPHA=true` and `TIER_LOW=true`: this and the next four as [`Low`](Self::Low).
    LowAlpha,
    /// `ALPHA=true`, `INPUTS=true` and `TIER_LOW=true`.
    LowAlphaInputs,
    /// `ALPHA=true`, `SHADOWS=true` and `TIER_LOW=true`.
    LowAlphaShadows,
    /// `SHADOWS=true` and `TIER_LOW=true`.
    LowShadows,
    /// `FADE=true`, `SHADOWS=true` and `TIER_LOW=true`.
    LowFadeShadows,
    /// `SHADOWS=true` and `SURROUNDINGS=true`, for views with [`Surroundings`](crate::Surroundings): the
    /// shadows are in it. Without this and the next, objects of the type get the light of the
    /// [`Sky`](crate::Sky) there, as in other views.
    Surroundings,
    /// `FADE=true`, `SHADOWS=true` and `SURROUNDINGS=true`.
    FadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true` and `SURROUNDINGS=true`.
    AlphaSurroundings,
    /// `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_LOW=true`: this and the next two as [`Low`](Self::Low).
    LowSurroundings,
    /// `FADE=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_LOW=true`.
    LowFadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_LOW=true`.
    LowAlphaSurroundings,
    /// `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_HIGH=true`, for views with
    /// [`PbrTier::High`](crate::PbrTier::High). What a program lacks of this and the next two is drawn with its
    /// variant for `Medium` there.
    HighSurroundings,
    /// `FADE=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_HIGH=true`.
    HighFadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `TIER_HIGH=true`.
    HighAlphaSurroundings,
    /// `SHADOWS=true`, `SURROUNDINGS=true` and `PATTERNS=true`, for scenes with a
    /// [`LightPattern`](crate::LightPattern). A program without this and the next two knows nothing of those; the ones
    /// for [`PbrTier::High`](crate::PbrTier::High) and for probes have it in them.
    PatternSurroundings,
    /// `FADE=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `PATTERNS=true`.
    PatternFadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `PATTERNS=true`.
    PatternAlphaSurroundings,
    /// `SHADOWS=true`, `SURROUNDINGS=true` and `PROBES=true`, for scenes with a
    /// [`ReflectionProbe`](crate::ReflectionProbe). A program without this and the next five knows nothing of those.
    ProbeSurroundings,
    /// `FADE=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `PROBES=true`.
    ProbeFadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true`, `SURROUNDINGS=true` and `PROBES=true`.
    ProbeAlphaSurroundings,
    /// `SHADOWS=true`, `SURROUNDINGS=true`, `PROBES=true` and `TIER_HIGH=true`, for the same with
    /// [`PbrTier::High`](crate::PbrTier::High).
    HighProbeSurroundings,
    /// `FADE=true`, `SHADOWS=true`, `SURROUNDINGS=true`, `PROBES=true` and `TIER_HIGH=true`.
    HighProbeFadeSurroundings,
    /// `ALPHA=true`, `SHADOWS=true`, `SURROUNDINGS=true`, `PROBES=true` and `TIER_HIGH=true`.
    HighProbeAlphaSurroundings,
}

#[derive(Debug, Clone)]
pub(crate) enum Source {
    /// As [`VARIANTS`](crate::pipelines::VARIANTS).
    Spirv(Box<[Option<ShaderCode>; VARIANTS.len()]>),
    #[cfg(feature = "hot-reload")]
    Slang(Arc<str>),
}

/// What a material type is made of while the program runs, for
/// [`Scene3dCommands::add_material_type`](crate::Scene3dCommands::add_material_type) and
/// [`replace_material_type`](crate::Scene3dCommands::replace_material_type). Cheap to clone.
///
/// ```
/// use pragma_renderer_3d::{MaterialProgram, MaterialVariant, SCENE_DATA_VERSION, Scene3dCommands};
/// use pragma_renderer_core::{IdSpace, SceneCommands, ShaderError};
///
/// /// The words of two files that `slangc` made.
/// fn load(commands: &mut SceneCommands, plain: &[u32], fade: &[u32]) -> Result<(), ShaderError> {
///     let program = MaterialProgram::from_spirv(
///         "game::wax",
///         SCENE_DATA_VERSION,
///         &[(MaterialVariant::Plain, plain), (MaterialVariant::Fade, fade)],
///     )?;
///     let wax = commands.add_material_type(program.with_maps());
///     # let _ = wax;
///     Ok(())
/// }
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// assert!(matches!(load(&mut commands, &[1], &[2]), Err(ShaderError::Rejected { .. })));
/// ```
#[derive(Debug, Clone)]
pub struct MaterialProgram {
    name: Arc<str>,
    pub(crate) source: Source,
    pub(crate) two_sided: bool,
    pub(crate) maps: bool,
}

impl MaterialProgram {
    /// The most bytes of Slang text.
    pub const MAX_SOURCE: usize = 256 * 1024;

    /// A program from SPIR-V: no compiler is needed. `name`, identifiers with `::` between them, is what
    /// errors call it. `Plain` and `Fade` are required, the others for a scene
    /// [with lighting inputs](crate::Scene3d::with_lighting_inputs). `scene_data_version` is the
    /// [`SCENE_DATA_VERSION`](crate::SCENE_DATA_VERSION) of the renderer whose modules they were compiled
    /// with: store it next to the files.
    ///
    /// The words may come from anywhere. The device validates them before it uses them, and what does
    /// not fit is an error of the type. How they read their parameters is not checked.
    ///
    /// # Errors
    ///
    /// [`ShaderError::InvalidName`]; [`ShaderError::Rejected`] for another version and for what is no
    /// SPIR-V or longer than 512 KiB; [`ShaderError::UnknownVariant`] for a missing one.
    pub fn from_spirv(
        name: &str,
        scene_data_version: u32,
        variants: &[(MaterialVariant, &[u32])],
    ) -> Result<Self, ShaderError> {
        check_name(name)?;
        if scene_data_version != crate::SCENE_DATA_VERSION {
            return Err(ShaderError::rejected(
                name,
                "compiled for another version of the scene data: compile it again",
            ));
        }
        let mut code: [Option<ShaderCode>; VARIANTS.len()] = std::array::from_fn(|_| None);
        for (variant, words) in variants {
            let at = match variant {
                MaterialVariant::Plain => 0,
                MaterialVariant::Fade => 1,
                MaterialVariant::Inputs => 2,
                MaterialVariant::FadeInputs => 3,
                MaterialVariant::Low => 4,
                MaterialVariant::LowFade => 5,
                MaterialVariant::LowInputs => 6,
                MaterialVariant::LowFadeInputs => 7,
                MaterialVariant::Alpha => 8,
                MaterialVariant::AlphaInputs => 9,
                MaterialVariant::AlphaShadows => 10,
                MaterialVariant::Shadows => 11,
                MaterialVariant::FadeShadows => 12,
                MaterialVariant::LowAlpha => 13,
                MaterialVariant::LowAlphaInputs => 14,
                MaterialVariant::LowAlphaShadows => 15,
                MaterialVariant::LowShadows => 16,
                MaterialVariant::LowFadeShadows => 17,
                MaterialVariant::Surroundings => 18,
                MaterialVariant::FadeSurroundings => 19,
                MaterialVariant::AlphaSurroundings => 20,
                MaterialVariant::LowSurroundings => 21,
                MaterialVariant::LowFadeSurroundings => 22,
                MaterialVariant::LowAlphaSurroundings => 23,
                MaterialVariant::HighProbeSurroundings => 25,
                MaterialVariant::HighProbeFadeSurroundings => 26,
                MaterialVariant::HighProbeAlphaSurroundings => 27,
                MaterialVariant::ProbeSurroundings => 31,
                MaterialVariant::ProbeFadeSurroundings => 32,
                MaterialVariant::ProbeAlphaSurroundings => 33,
                MaterialVariant::HighSurroundings => 34,
                MaterialVariant::HighFadeSurroundings => 35,
                MaterialVariant::HighAlphaSurroundings => 36,
                MaterialVariant::PatternSurroundings => 40,
                MaterialVariant::PatternFadeSurroundings => 41,
                MaterialVariant::PatternAlphaSurroundings => 42,
            };
            if let Some(code) = code.get_mut(at) {
                *code = Some(ShaderCode::new(name, words)?);
            }
        }
        for (code, defs) in code.iter().zip(["", "FADE=true"]) {
            if code.is_none() {
                return Err(ShaderError::unknown_variant(name, defs));
            }
        }
        Ok(Self::new(name, Source::Spirv(Box::new(code))))
    }

    /// The program of a type in a package, for instance to go back to it.
    ///
    /// # Errors
    ///
    /// [`RenderError::Shader`]: the package lacks the root or a variant, or it was compiled with
    /// other sources of the renderer.
    pub fn from_package(kind: &MaterialType) -> Result<Self, RenderError> {
        let mut library = ShaderLibrary::new();
        library.add_package(&crate::SHADERS)?;
        library.add_package(kind.package)?;
        let code = |of: &[(&str, ShaderDef)]| library.code(kind.root, of);
        let mut program = Self::from_code(kind.root, code)?;
        (program.two_sided, program.maps) = (kind.two_sided, kind.maps);
        Ok(program)
    }

    /// A program from Slang text, which the scene compiles with its
    /// [compiler](crate::Scene3d::with_shader_compiler) (cargo feature `hot-reload`). The text is what the
    /// root of a [`MaterialType`] is, and may import every module of the renderer and of the packages that
    /// it knows. Errors call its file `material/name.slang`, unless a `#line` in it says otherwise.
    ///
    /// # Errors
    ///
    /// [`ShaderError::InvalidName`]; [`ShaderError::Rejected`] for more than
    /// [`MAX_SOURCE`](Self::MAX_SOURCE) bytes.
    ///
    /// ```
    /// use pragma_renderer_3d::MaterialProgram;
    ///
    /// let program = MaterialProgram::from_slang("flat", r#"
    /// import pragma.material;
    /// struct Flat : IMaterialShader
    /// {
    ///     static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    ///     {
    ///         return p.material.base_color.rgb * ambient_radiance(p.normal(), p.pixel);
    ///     }
    /// };
    /// #define MATERIAL Flat
    /// #include "pragma/material_entries.slang"
    /// "#)?;
    /// assert_eq!(program.name(), "flat");
    /// # Ok::<(), pragma_renderer_core::ShaderError>(())
    /// ```
    #[cfg(feature = "hot-reload")]
    pub fn from_slang(name: &str, source: &str) -> Result<Self, ShaderError> {
        check_name(name)?;
        if source.len() > Self::MAX_SOURCE {
            return Err(ShaderError::rejected(name, "more than 256 KiB of source"));
        }
        Ok(Self::new(name, Source::Slang(source.into())))
    }

    /// The program of a root of the shader library as it is now.
    pub(crate) fn from_library(
        cx: &PrepareContext<'_>,
        kind: &MaterialType,
    ) -> Result<Self, RenderError> {
        let code = |of: &[(&str, ShaderDef)]| cx.shader_code(kind.root, of);
        let mut program = Self::from_code(kind.root, code)?;
        (program.two_sided, program.maps) = (kind.two_sided, kind.maps);
        Ok(program)
    }

    fn from_code(
        root: &str,
        get: impl Fn(&[(&str, ShaderDef)]) -> Result<ShaderCode, RenderError>,
    ) -> Result<Self, RenderError> {
        let mut code: [Option<ShaderCode>; VARIANTS.len()] = std::array::from_fn(|_| None);
        for (at, (code, of)) in code.iter_mut().zip(VARIANTS).enumerate() {
            *code = match get(of) {
                Ok(code) => Some(code),
                // What only some scenes need: every one draws opaque objects, with levels of detail or not.
                Err(RenderError::Shader(ShaderError::UnknownVariant { .. })) if at > 1 => None,
                Err(error) => return Err(error),
            };
        }
        Ok(Self::new(root, Source::Spirv(Box::new(code))))
    }

    fn new(name: &str, source: Source) -> Self {
        Self {
            name: name.into(),
            source,
            two_sided: false,
            maps: false,
        }
    }

    /// As [`MaterialType::with_maps`]: the shader defines `MATERIAL_MAPS` as 1.
    #[must_use]
    pub const fn with_maps(mut self) -> Self {
        self.maps = true;
        self
    }

    /// As [`MaterialType::with_two_sides`]: the shader defines `MATERIAL_TWO_SIDED` as 1.
    #[must_use]
    pub const fn with_two_sides(mut self) -> Self {
        self.two_sided = true;
        self
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The module that the compiler gets.
    #[cfg(feature = "hot-reload")]
    pub(crate) fn root(&self) -> String {
        format!("material::{}", self.name)
    }

    /// Whether a change of the shader library concerns it.
    pub(crate) const fn uses_library(&self) -> bool {
        // The depth and debug passes of two-sided types have shaders from there.
        match &self.source {
            Source::Spirv(_) => self.two_sided,
            #[cfg(feature = "hot-reload")]
            Source::Slang(_) => true,
        }
    }
}

/// Why a program of a material type cannot be used.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MaterialTypeError {
    /// [`MaterialProgram::name`].
    pub name: String,
    /// The program: how many the type had before it.
    pub revision: u32,
    /// What is wrong. [`RenderError::Shader`] with [`ShaderError::Compile`] for errors in Slang text.
    pub error: RenderError,
}

impl MaterialTypeError {
    /// The compiler's messages with file, line and column; none for an error of another kind.
    #[must_use]
    pub fn messages(&self) -> &[ShaderDiagnostic] {
        match &self.error {
            RenderError::Shader(ShaderError::Compile { messages, .. }) => messages,
            _ => &[],
        }
    }
}

impl std::fmt::Display for MaterialTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { name, revision, .. } = self;
        write!(
            f,
            "material type `{name}`, program {revision}: {}",
            self.error
        )
    }
}

impl std::error::Error for MaterialTypeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// What became of a material type. Programs are counted: the one that it was added with is 0, that of
/// the first replacement 1.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MaterialTypeState {
    /// The newest program.
    pub newest: u32,
    /// The program that draws; `None` while the materials are drawn as built in. A type from before the
    /// renderer counts as drawn before its pipelines are prewarmed.
    pub drawn: Option<u32>,
    /// Whether the newest program is on its way.
    pub compiling: bool,
    /// Whether the program that draws waits for pipelines: on a new device, and for a kind of mesh or a
    /// pass that was not in use before. What needs them is drawn as built in until then.
    pub waiting: bool,
    /// The pipelines that the program that draws has or waits for; 0 for a type from before the renderer.
    pub pipelines: usize,
    /// The last error, until the next replacement.
    pub error: Option<Arc<MaterialTypeError>>,
}

/// The material types of the scene as of the last frame:
/// [`Renderer::frame_data`](pragma_renderer_core::Renderer::frame_data).
///
/// ```
/// use pragma_renderer_3d::{MaterialTypeId, MaterialTypeStates};
/// use pragma_renderer_core::Renderer;
///
/// /// What an editor shows at the lines of a shader.
/// fn show(renderer: &Renderer, id: MaterialTypeId) {
///     let states = renderer.frame_data::<MaterialTypeStates>();
///     if let Some(error) = states.and_then(|s| s.get(id)).and_then(|s| s.error.as_ref()) {
///         for message in error.messages() {
///             println!("{} line {}: {}", message.file, message.line, message.message);
///         }
///     }
/// }
/// ```
#[derive(Debug, Default)]
pub struct MaterialTypeStates(pub(crate) Vec<(MaterialTypeId, MaterialTypeState)>);

impl MaterialTypeStates {
    /// The state of a type; `None` if the scene does not have it.
    #[must_use]
    pub fn get(&self, id: MaterialTypeId) -> Option<&MaterialTypeState> {
        self.iter()
            .find(|(of, _)| *of == id)
            .map(|(_, state)| state)
    }

    /// All types.
    pub fn iter(&self) -> impl Iterator<Item = (MaterialTypeId, &MaterialTypeState)> {
        self.0.iter().map(|(id, state)| (*id, state))
    }
}

/// Whether errors and files can have `name`.
fn check_name(name: &str) -> Result<(), ShaderError> {
    let identifier = |part: &str| {
        part.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
            && part.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
    };
    if name.len() <= 64 && name.split("::").all(identifier) {
        Ok(())
    } else {
        Err(ShaderError::InvalidName(name.to_owned()))
    }
}

/// How a material is drawn instead of the built-in way.
///
/// The values of its [`MaterialDesc`](pragma_renderer_core::MaterialDesc) stay: the shader may use
/// them, and until the pipelines of the type are compiled the material is drawn with them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialShading {
    /// The type.
    pub kind: MaterialTypeId,
    /// What `material_parameters` gives the shader. The type says what is what.
    pub parameters: [[f32; 4]; 8],
    /// What `type_texture_0` and `type_texture_1` of `pragma.maps` read, in any format; white where
    /// there is none. Only for a type [`with_maps`](MaterialType::with_maps), others ignore them.
    pub textures: [Option<TextureId>; 2],
}

impl MaterialShading {
    /// A shading with all parameters 0 and no textures.
    #[must_use]
    pub const fn new(kind: MaterialTypeId) -> Self {
        Self {
            kind,
            parameters: [[0.0; 4]; 8],
            textures: [None; 2],
        }
    }

    pub(crate) fn bytes(&self) -> [u8; 128] {
        let mut bytes = [0; 128];
        let mut w = pragma_renderer_core::ByteWriter::new(&mut bytes);
        for row in &self.parameters {
            w.f32s(row);
        }
        bytes
    }
}

/// The built-in pipelines for materials with maps (DECISIONS.md #116): made when they are needed.
#[derive(Debug, Default)]
pub(crate) struct MapPipelines {
    keys: Option<(TypeKeys, Family<PipelineKey>)>,
    used: Family<bool>,
}

impl MapPipelines {
    pub(crate) fn init(
        &mut self,
        cx: &mut InitContext<'_>,
        pipelines: &Pipelines,
    ) -> Result<(), RenderError> {
        let kind = MaterialType::new(&crate::SHADERS, "pragma::lit_maps").with_maps();
        let keys = pipelines.register(cx, &kind)?;
        self.keys = Some((keys, pipelines.register_map_normals(cx)?));
        Ok(())
    }

    /// Takes over which vertex layouts are drawn with maps: compact, skinned.
    pub(crate) fn use_for(&mut self, batches: impl Iterator<Item = (bool, bool)>) {
        self.used = Family::default();
        for (compact, skinned) in batches {
            *self.used.pick_mut(compact, skinned) = true;
        }
    }

    /// The pipelines of this frame. Those of a vertex layout that is new are compiled now; with
    /// `normals` also those of that debug view.
    pub(crate) fn resolve(
        &self,
        cx: &mut PrepareContext<'_>,
        stand_in: RenderPipeline,
        normals: bool,
        passes: &mut TypePipelines,
        shown: &mut Family<Option<RenderPipeline>>,
    ) -> Result<(), RenderError> {
        (*passes, *shown) = Default::default();
        let Some((keys, normal_keys)) = &self.keys else {
            return Ok(());
        };
        for (compact, skinned) in LAYOUTS {
            if !self.used.pick(compact, skinned) {
                continue;
            }
            cx.compile_now(keys.pick_ref(compact, skinned).keys())?;
            if normals {
                let key = normal_keys.pick(compact, skinned);
                cx.compile_now([key])?;
                *shown.pick_mut(compact, skinned) = cx.pipeline(key, None);
            }
        }
        *passes = resolve(keys, &self.used, cx, stand_in);
        Ok(())
    }
}
