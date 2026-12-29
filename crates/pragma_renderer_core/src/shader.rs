//! Slang modules and their precompiled SPIR-V (DECISIONS.md #66).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use pragma_rhi::pragma_core::tasks::Executor;
use pragma_rhi::{
    Device, PendingShaderModule, RhiError, ShaderModule, ShaderModuleDescriptor, ShaderSource,
};

use crate::RenderError;

/// The version of `slangc` every committed module is compiled with, and the only one a hot
/// reload accepts (DECISIONS.md #67).
///
/// ```
/// assert_eq!(pragma_renderer_core::SLANG_VERSION.split('.').count(), 3);
/// ```
pub const SLANG_VERSION: &str = "2026.24.2";

/// The value of a definition that a shader variant is compiled with, and with its name the key
/// the variant is found by. Use definitions for structure (a vertex layout, a sample count);
/// keep view-wide effects in uniforms (DECISIONS.md #66).
///
/// ```
/// use pragma_renderer_core::{ShaderDef, ShaderError, ShaderLibrary};
///
/// // The variants are a fixed list, compiled ahead of time: others do not exist.
/// let library = ShaderLibrary::new();
/// assert!(library.has_variant("pragma::output", &[]));
/// assert!(!library.has_variant("pragma::output", &[("SAMPLES", ShaderDef::Int(4))]));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderDef {
    /// A structural switch: `NAME` is 1 or 0 in the shader.
    Bool(bool),
    /// An integer such as a sample count.
    Int(i32),
}

impl fmt::Display for ShaderDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{}", u8::from(*value)),
            Self::Int(value) => write!(f, "{value}"),
        }
    }
}

/// Why a shader is not available or a hot reload failed.
///
/// ```
/// use pragma_renderer_core::{ShaderError, ShaderLibrary};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let mut device = adapter.request_device(&Default::default())?;
/// let missing = ShaderLibrary::new().create_module(&mut device, "game::water");
/// assert_eq!(
///     missing.unwrap_err().to_string(),
///     "unknown shader module `game::water`",
/// );
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ShaderError {
    /// A name that is not `segment::segment…` of ASCII identifiers. Names become file paths, so
    /// nothing else is accepted.
    #[error("invalid shader name `{0}`")]
    InvalidName(String),
    /// No package has this module.
    #[error("unknown shader module `{0}`")]
    UnknownModule(String),
    /// The module exists, but not compiled with these definitions: add the variant to the
    /// package's `shaders.toml`.
    #[error("shader `{root}` has no compiled variant with [{defs}]")]
    #[non_exhaustive]
    UnknownVariant {
        /// The module with the entry points.
        root: String,
        /// The definitions asked for, as `NAME=value`.
        defs: String,
    },
    /// The SPIR-V was compiled from another text of a module than the library has: build the
    /// package again with `tools/shaders.py`.
    #[error("the compiled shader `{root}` does not match the source of `{module}`: build it again")]
    #[non_exhaustive]
    Stale {
        /// The module with the entry points.
        root: String,
        /// The module that changed.
        module: String,
    },
    /// The device rejected the SPIR-V.
    #[error("shader `{root}` was rejected: {message}")]
    #[non_exhaustive]
    Rejected {
        /// The module with the entry points.
        root: String,
        /// The device's message.
        message: String,
    },
    /// Hot reload: there is no executable `slangc` at this path.
    #[error("no Slang compiler at `{path}`")]
    #[non_exhaustive]
    CompilerMissing {
        /// The path that was tried.
        path: String,
    },
    /// Hot reload: the compiler is not the pinned version.
    #[error("the Slang compiler is version `{found}`, not {SLANG_VERSION}")]
    #[non_exhaustive]
    CompilerVersion {
        /// What it reported.
        found: String,
    },
    /// Hot reload: the compiler could not run to its end.
    #[error("the Slang compiler failed: {reason}")]
    #[non_exhaustive]
    CompilerFailed {
        /// Why: an I/O error, a timeout, a missing output.
        reason: String,
    },
    /// Hot reload: the source has errors.
    #[error("shader `{root}` does not compile:\n{diagnostics}")]
    #[non_exhaustive]
    Compile {
        /// The module with the entry points.
        root: String,
        /// `slangc`'s messages with file, line and column, as text; `pragma/lit.slang` is
        /// `pragma::lit`.
        diagnostics: String,
        /// The same one by one, for an editor. Empty if the compiler said something else.
        messages: Vec<ShaderDiagnostic>,
    },
}

impl ShaderError {
    /// [`Rejected`](Self::Rejected), for a feature that checks shaders of its own.
    #[must_use]
    pub fn rejected(root: &str, message: &str) -> Self {
        Self::Rejected {
            root: root.to_owned(),
            message: message.to_owned(),
        }
    }

    /// [`UnknownVariant`](Self::UnknownVariant), for a feature that keeps variants of its own.
    #[must_use]
    pub fn unknown_variant(root: &str, defs: &str) -> Self {
        Self::UnknownVariant {
            root: root.to_owned(),
            defs: defs.to_owned(),
        }
    }
}

/// How bad a [`ShaderDiagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ShaderSeverity {
    /// The shader does not compile.
    Error,
    /// Counts as an error too: the renderer compiles with `-warnings-as-errors all`.
    Warning,
    /// Belongs to the message before it.
    Note,
}

/// A message of the Slang compiler, in [`ShaderError::Compile`].
///
/// Whoever generates Slang can give its parts names: after `#line 1 "node:12"` the next line is line 1
/// of the file `node:12`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShaderDiagnostic {
    /// How bad it is.
    pub severity: ShaderSeverity,
    /// The compiler's code for the kind of message, such as `E30015`.
    pub code: String,
    /// What is wrong.
    pub message: String,
    /// What is wrong at this very place; often more precise, may be empty.
    pub detail: String,
    /// The file, relative to the modules, or the name that a `#line` gave it.
    pub file: String,
    /// The line, from 1; 0 if the message has no place.
    pub line: u32,
    /// The column, from 1; 0 if the message has no place.
    pub column: u32,
}

impl fmt::Display for ShaderDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            ShaderSeverity::Error => "error",
            ShaderSeverity::Warning => "warning",
            ShaderSeverity::Note => "note",
        };
        if self.line != 0 {
            write!(f, "{}:{}:{}: ", self.file, self.line, self.column)?;
        }
        write!(f, "{severity} {}: {}", self.code, self.message)?;
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

/// The module `a::b` is the file `a/b.slang`, imported as `a.b`.
pub(crate) fn check_name(name: &str) -> Result<(), ShaderError> {
    if name.split("::").all(identifier) {
        Ok(())
    } else {
        Err(ShaderError::InvalidName(name.to_owned()))
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit()))
}

/// 64-bit FNV-1a, as in `tools/shaders.py`: finds accidental mismatches, nothing more.
pub(crate) fn source_hash(source: &str) -> u64 {
    source.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A root module compiled with one set of definitions, in a [`ShaderPackage`].
#[derive(Clone, Copy)]
pub struct ShaderVariant {
    root: &'static str,
    defs: &'static [(&'static str, ShaderDef)],
    imports: &'static [(&'static str, u64)],
    spirv: &'static [u8],
}

impl fmt::Debug for ShaderVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShaderVariant")
            .field("root", &self.root)
            .field("defs", &self.defs)
            .field("bytes", &self.spirv.len())
            .finish_non_exhaustive()
    }
}

/// Slang modules with the SPIR-V compiled from them: what a crate with shaders embeds, and adds
/// to the library in [`RenderFeature::init`](crate::RenderFeature::init) with
/// [`ShaderLibrary::add_package`].
///
/// `tools/shaders.py build` writes the package as `package.rs` next to the sources; the
/// guide is `docs/shaders.md`. Include it with only this type in scope:
///
/// ```ignore
/// use pragma_renderer_core::ShaderPackage;
///
/// static SHADERS: ShaderPackage = include!("../shaders/package.rs");
/// ```
///
/// The functions below are what the generated file calls:
///
/// ```
/// use pragma_renderer_core::{ShaderError, ShaderLibrary, ShaderPackage};
///
/// static SHADERS: ShaderPackage = ShaderPackage::new(&[("game::noise", "// Slang\n")], &[]);
/// let mut library = ShaderLibrary::new();
/// library.add_package(&SHADERS)?;
/// assert_eq!(library.source("game::noise"), Some("// Slang\n"));
/// # Ok::<(), ShaderError>(())
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ShaderPackage {
    modules: &'static [(&'static str, &'static str)],
    variants: &'static [ShaderVariant],
}

impl ShaderPackage {
    /// Modules by name with their source, and the compiled variants of those with entry points.
    #[must_use]
    pub const fn new(
        modules: &'static [(&'static str, &'static str)],
        variants: &'static [ShaderVariant],
    ) -> Self {
        Self { modules, variants }
    }

    /// `root` compiled with `defs`. `imports` lists every module the SPIR-V was compiled from,
    /// `root` included, with the FNV-1a hash of its source.
    #[must_use]
    pub const fn variant(
        root: &'static str,
        defs: &'static [(&'static str, ShaderDef)],
        imports: &'static [(&'static str, u64)],
        spirv: &'static [u8],
    ) -> ShaderVariant {
        ShaderVariant {
            root,
            defs,
            imports,
            spirv,
        }
    }

    /// A [`ShaderDef::Bool`] in a variant's definitions.
    #[must_use]
    pub const fn flag(value: bool) -> ShaderDef {
        ShaderDef::Bool(value)
    }

    /// A [`ShaderDef::Int`] in a variant's definitions.
    #[must_use]
    pub const fn int(value: i32) -> ShaderDef {
        ShaderDef::Int(value)
    }

    /// The names of the modules.
    pub fn modules(&self) -> impl Iterator<Item = &'static str> {
        self.modules.iter().map(|&(name, _)| name)
    }

    /// The compiled variants: the module with the entry points, the definitions, the SPIR-V.
    pub fn variants(
        &self,
    ) -> impl Iterator<
        Item = (
            &'static str,
            &'static [(&'static str, ShaderDef)],
            &'static [u8],
        ),
    > {
        self.variants.iter().map(|v| (v.root, v.defs, v.spirv))
    }
}

/// The renderer's own modules: `pragma::view`, `pragma::fullscreen`, `pragma::color` for other
/// shaders to import, `pragma::output` and `pragma::mips` with entry points. Every
/// [`ShaderLibrary`] starts with them.
///
/// ```
/// assert!(pragma_renderer_core::SHADERS.modules().any(|name| name == "pragma::view"));
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// Definitions sorted by name: a variant's key.
pub(crate) type Defs = Vec<(String, ShaderDef)>;

/// Sorts `defs` by name.
///
/// # Errors
///
/// [`RenderError::Invalid`] for a name given twice, [`ShaderError::InvalidName`].
pub(crate) fn sorted_defs(defs: &[(&str, ShaderDef)]) -> Result<Defs, RenderError> {
    let mut sorted: Defs = defs.iter().map(|&(n, v)| (n.to_owned(), v)).collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some((name, _)) = sorted.iter().find(|(name, _)| !identifier(name)) {
        return Err(ShaderError::InvalidName(name.clone()).into());
    }
    if sorted.windows(2).any(|p| matches!(p, [a, b] if a.0 == b.0)) {
        return Err(RenderError::invalid("shader", "duplicate definition"));
    }
    Ok(sorted)
}

/// A compiled variant in the library.
#[derive(Clone)]
pub(crate) struct Compiled {
    pub(crate) root: String,
    pub(crate) defs: Defs,
    /// Every module it was compiled from, `root` included, with its source's hash.
    pub(crate) imports: Vec<(String, u64)>,
    pub(crate) spirv: Arc<[u32]>,
}

impl fmt::Debug for Compiled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compiled")
            .field("root", &self.root)
            .field("defs", &self.defs)
            .field("words", &self.spirv.len())
            .finish_non_exhaustive()
    }
}

impl Compiled {
    pub(crate) fn includes(&self, module: &str) -> bool {
        self.imports.iter().any(|(name, _)| name == module)
    }

    pub(crate) fn create(&self, device: &mut Device) -> Result<ShaderModule, RenderError> {
        create_module(device, &self.root, &self.spirv)
    }
}

/// The module `root` on the device, which validates it.
pub(crate) fn create_module(
    device: &mut Device,
    root: &str,
    spirv: &[u32],
) -> Result<ShaderModule, RenderError> {
    let made = device.create_shader_module(&description(root, spirv));
    made.map_err(|error| refused(root, error))
}

/// The same, validated on `executor`.
pub(crate) fn begin_module(
    device: &Device,
    root: &str,
    spirv: &[u32],
    executor: &Executor,
) -> Result<PendingShaderModule, RenderError> {
    Ok(device.compile_shader_module(&description(root, spirv), executor)?)
}

const fn description<'a>(root: &'a str, spirv: &'a [u32]) -> ShaderModuleDescriptor<'a> {
    ShaderModuleDescriptor {
        label: Some(root),
        source: ShaderSource::SpirV(spirv),
    }
}

/// What the device has against the module `root`.
pub(crate) fn refused(root: &str, error: RhiError) -> RenderError {
    match error {
        RhiError::Shader { message, .. } => ShaderError::Rejected {
            root: root.to_owned(),
            message,
        }
        .into(),
        other => other.into(),
    }
}

/// The first word of every SPIR-V module.
pub(crate) const SPIRV_MAGIC: u32 = 0x0723_0203;

/// SPIR-V words from the bytes of a file.
pub(crate) fn words(bytes: &[u8]) -> Option<Arc<[u32]>> {
    let (words, rest) = bytes.as_chunks::<4>();
    let words: Arc<[u32]> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
    (rest.is_empty() && words.first() == Some(&SPIRV_MAGIC)).then_some(words)
}

/// Shader modules by name: the Slang sources, which module depends on which, and the SPIR-V
/// compiled from them ahead of time (DECISIONS.md #66).
///
/// A module `pragma::view` is the file `pragma/view.slang`, imported as `import pragma.view;`.
/// Modules with entry points have compiled variants, one for each set of [`ShaderDef`]s in the
/// package's `shaders.toml`. The library never compiles by itself: with the cargo feature
/// `hot-reload`, `Renderer::reload_shader_module` runs a developer's `slangc`.
///
/// ```
/// use pragma_renderer_core::ShaderLibrary;
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let library = ShaderLibrary::new();
/// assert!(library.source("pragma::view").is_some_and(|s| s.contains("struct View")));
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let mut device = adapter.request_device(&Default::default())?;
/// let module = library.create_module(&mut device, "pragma::output")?;
/// device.destroy_shader_module(module)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct ShaderLibrary {
    modules: HashMap<String, Cow<'static, str>>,
    variants: Vec<Compiled>,
    /// Modules replaced by a reload: packages added again (a feature's retry, a new device) do
    /// not bring the old text and SPIR-V back.
    overrides: HashSet<String>,
    /// Counts the hot reloads.
    pub(crate) revision: u64,
}

impl Default for ShaderLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderLibrary {
    /// A library with the renderer's own modules ([`SHADERS`]).
    #[must_use]
    pub fn new() -> Self {
        let mut library = Self {
            modules: HashMap::new(),
            variants: Vec::new(),
            overrides: HashSet::new(),
            revision: 0,
        };
        // The committed package is valid: `built_in_modules_are_complete` tests it. Were it not,
        // `create_module` would report the missing module.
        let _ = library.add_package(&SHADERS);
        library
    }

    /// Adds or replaces the modules and variants of `package`, all or none.
    ///
    /// Add the packages it imports from too (`pragma_renderer_3d::SHADERS` for its modules); the
    /// order does not matter. A module that a hot reload replaced keeps its new text and SPIR-V.
    ///
    /// # Errors
    ///
    /// [`ShaderError::InvalidName`]; [`ShaderError::Rejected`] for bytes that are not SPIR-V.
    pub fn add_package(&mut self, package: &ShaderPackage) -> Result<(), ShaderError> {
        for name in package.modules() {
            check_name(name)?;
        }
        let mut compiled = Vec::with_capacity(package.variants.len());
        for variant in package.variants {
            check_name(variant.root)?;
            let mut defs: Defs = Vec::with_capacity(variant.defs.len());
            for &(name, value) in variant.defs {
                if !identifier(name) {
                    return Err(ShaderError::InvalidName(name.to_owned()));
                }
                defs.push((name.to_owned(), value));
            }
            defs.sort_by(|a, b| a.0.cmp(&b.0));
            let tried = crate::experiments::module(variant.root, &defs);
            compiled.push(Compiled {
                root: variant.root.to_owned(),
                defs,
                imports: variant
                    .imports
                    .iter()
                    .map(|&(name, hash)| (name.to_owned(), hash))
                    .collect(),
                spirv: tried.or_else(|| words(variant.spirv)).ok_or_else(|| {
                    ShaderError::Rejected {
                        root: variant.root.to_owned(),
                        message: "not a SPIR-V module".to_owned(),
                    }
                })?,
            });
        }
        for &(name, source) in package.modules {
            if !self.overrides.contains(name) {
                self.modules.insert(name.to_owned(), Cow::Borrowed(source));
            }
        }
        for new in compiled {
            let reloaded = self.overrides.iter().any(|name| new.includes(name));
            match self.position(&new.root, &new.defs) {
                Some(_) if reloaded => {}
                Some(at) => {
                    if let Some(old) = self.variants.get_mut(at) {
                        *old = new;
                    }
                }
                None => self.variants.push(new),
            }
        }
        Ok(())
    }

    fn position(&self, root: &str, defs: &[(String, ShaderDef)]) -> Option<usize> {
        self.variants
            .iter()
            .position(|v| v.root == root && v.defs == defs)
    }

    /// Whether module `name` exists.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.modules.contains_key(name)
    }

    /// The Slang source of module `name`: the package's, or a hot reload's.
    #[must_use]
    pub fn source(&self, name: &str) -> Option<&str> {
        self.modules.get(name).map(|source| &**source)
    }

    /// Whether `root` is compiled with exactly `defs`, in any order.
    #[must_use]
    pub fn has_variant(&self, root: &str, defs: &[(&str, ShaderDef)]) -> bool {
        sorted_defs(defs).is_ok_and(|defs| self.position(root, &defs).is_some())
    }

    /// The modules that `root` (compiled without definitions) consists of, itself included.
    /// Empty for a module without entry points.
    pub fn dependencies(&self, root: &str) -> impl Iterator<Item = &str> {
        self.position(root, &[])
            .and_then(|at| self.variants.get(at))
            .into_iter()
            .flat_map(|v| v.imports.iter().map(|(name, _)| name.as_str()))
    }

    /// Creates the device's shader module of `name`, compiled without definitions.
    ///
    /// # Errors
    ///
    /// [`RenderError::Shader`] when it is unknown, does not match the sources in the library or
    /// is rejected; [`RenderError::Rhi`] for the device's other errors.
    pub fn create_module(
        &self,
        device: &mut Device,
        name: &str,
    ) -> Result<ShaderModule, RenderError> {
        self.create_module_with(device, name, &[])
    }

    /// Creates the device's shader module of the variant of `name` with `defs`.
    ///
    /// # Errors
    ///
    /// As [`Self::create_module`]; [`ShaderError::UnknownVariant`] for definitions that are not
    /// in the package's list.
    pub fn create_module_with(
        &self,
        device: &mut Device,
        name: &str,
        defs: &[(&str, ShaderDef)],
    ) -> Result<ShaderModule, RenderError> {
        self.variant(name, &sorted_defs(defs)?)?.create(device)
    }

    /// Whether the variant of `root` with `defs` is there and fits the sources of its modules, without
    /// making a shader module: for pipelines that are compiled later.
    ///
    /// # Errors
    ///
    /// As [`create_module_with`](Self::create_module_with), but for what the device finds.
    ///
    /// ```
    /// let library = pragma_renderer_core::ShaderLibrary::new();
    /// assert!(library.check_variant("pragma::output", &[]).is_ok());
    /// assert!(library.check_variant("game::water", &[]).is_err());
    /// ```
    pub fn check_variant(&self, root: &str, defs: &[(&str, ShaderDef)]) -> Result<(), RenderError> {
        self.variant(root, &sorted_defs(defs)?).map(|_| ())
    }

    /// The SPIR-V of the variant of `root` with `defs`, for pipelines that are made while the program
    /// runs ([`PrepareContext::request_pipeline`](crate::PrepareContext::request_pipeline)).
    ///
    /// # Errors
    ///
    /// As [`check_variant`](Self::check_variant), and [`ShaderError::Rejected`] if it is too long.
    ///
    /// ```
    /// let library = pragma_renderer_core::ShaderLibrary::new();
    /// assert_eq!(library.code("pragma::output", &[])?.name(), "pragma::output");
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    pub fn code(
        &self,
        root: &str,
        defs: &[(&str, ShaderDef)],
    ) -> Result<crate::ShaderCode, RenderError> {
        let variant = self.variant(root, &sorted_defs(defs)?)?;
        Ok(crate::ShaderCode::compiled(variant)?)
    }

    /// The compiled variant of `root` with `defs`, if it matches the sources.
    pub(crate) fn variant(
        &self,
        root: &str,
        defs: &[(String, ShaderDef)],
    ) -> Result<&Compiled, RenderError> {
        if !self.contains(root) {
            return Err(ShaderError::UnknownModule(root.to_owned()).into());
        }
        let Some(variant) = self
            .position(root, defs)
            .and_then(|at| self.variants.get(at))
        else {
            let defs: Vec<_> = defs.iter().map(|(n, v)| format!("{n}={v}")).collect();
            return Err(ShaderError::UnknownVariant {
                root: root.to_owned(),
                defs: defs.join(", "),
            }
            .into());
        };
        for (module, hash) in &variant.imports {
            let source = self
                .source(module)
                .ok_or_else(|| ShaderError::UnknownModule(module.clone()))?;
            if source_hash(source) != *hash {
                return Err(ShaderError::Stale {
                    root: root.to_owned(),
                    module: module.clone(),
                }
                .into());
            }
        }
        Ok(variant)
    }
}

/// What a hot reload needs of the library.
#[cfg(feature = "hot-reload")]
impl ShaderLibrary {
    /// The variants compiled from module `name`.
    pub(crate) fn dependents(&self, name: &str) -> impl Iterator<Item = &Compiled> {
        self.variants.iter().filter(move |v| v.includes(name))
    }

    pub(crate) fn sources(&self) -> impl Iterator<Item = (&str, &str)> {
        self.modules.iter().map(|(n, s)| (n.as_str(), &**s))
    }

    /// Replaces the text of module `name`; its dependents are stale until [`Self::install`].
    pub(crate) fn override_module(&mut self, name: &str, source: &str) {
        self.modules
            .insert(name.to_owned(), Cow::Owned(source.to_owned()));
        self.overrides.insert(name.to_owned());
    }

    pub(crate) fn install(&mut self, compiled: Vec<Compiled>) {
        for new in compiled {
            if let Some(at) = self.position(&new.root, &new.defs)
                && let Some(old) = self.variants.get_mut(at)
            {
                *old = new;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_modules_are_complete() {
        let mut library = ShaderLibrary::new();
        assert_eq!(library.add_package(&SHADERS), Ok(()));
        for name in SHADERS.modules() {
            assert!(library.contains(name), "{name}");
        }
        assert_eq!(library.variants.len(), SHADERS.variants.len());
        let mut dependencies: Vec<_> = library.dependencies("pragma::output").collect();
        dependencies.sort_unstable();
        assert_eq!(
            dependencies,
            [
                "pragma::color",
                "pragma::fullscreen",
                "pragma::numbers",
                "pragma::output",
                "pragma::view"
            ]
        );
        assert_eq!(library.dependencies("pragma::view").count(), 0);
    }

    #[test]
    fn names_are_paths_of_identifiers() {
        for name in ["a", "pragma::view", "_x::y2"] {
            assert_eq!(check_name(name), Ok(()));
        }
        for name in [
            "", "::", "a::", "a b", "../a", "a/b", "a::..::b", "2a", "a:b", "ä", "a;b", "a\nb",
        ] {
            assert_eq!(
                check_name(name),
                Err(ShaderError::InvalidName(name.to_owned()))
            );
        }
    }

    #[test]
    fn spirv_bytes_are_checked() {
        let good = [3, 2, 0x23, 7, 1, 0, 0, 0];
        assert_eq!(words(&good).as_deref(), Some(&[0x0723_0203, 1][..]));
        assert!(words(&good[..7]).is_none());
        assert!(words(b"@fragment").is_none());
        assert!(words(&[]).is_none());
    }
}
