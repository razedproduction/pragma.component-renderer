//! WGSL modules with imports and typed structural conditions (DECISIONS.md #16).

use std::collections::HashMap;
/// A structural shader setting. Keep view-wide effects in uniforms.
///
/// ```
/// use pragma_renderer_core::{ShaderDef, ShaderLibrary};
/// let mut library = ShaderLibrary::new();
/// library.add_module("main", "#if SAMPLES == 4\nconst MULTI = true;\n#endif")?;
/// let shader = library.compose_with("main", &[("SAMPLES", ShaderDef::Int(4))])?;
/// assert!(shader.source().contains("const MULTI"));
/// # Ok::<(), pragma_renderer_core::ShaderError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderDef {
    /// A structural switch.
    Bool(bool),
    /// An integer such as a sample count.
    Int(i32),
}

impl ShaderDef {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "true" => Some(Self::Bool(true)),
            "false" => Some(Self::Bool(false)),
            _ => value.parse().ok().map(Self::Int),
        }
    }

    fn enabled(self) -> bool {
        !matches!(self, Self::Bool(false) | Self::Int(0))
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i != 0 && b.is_ascii_digit()))
}

use pragma_rhi::{Device, RhiError, ShaderModule, ShaderModuleDescriptor, ShaderSource};

use crate::RenderError;

/// Why a WGSL module failed to compose or to compile.
///
/// ```
/// use pragma_renderer_core::{ShaderError, ShaderLibrary};
///
/// let mut library = ShaderLibrary::new();
/// library.add_module("game::a", "#import game::b\n")?;
/// library.add_module("game::b", "#import game::a\n")?;
/// assert!(matches!(library.compose("game::a"), Err(ShaderError::ImportCycle { .. })));
/// # Ok::<(), ShaderError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ShaderError {
    /// An `#import` names a module that is not in the library.
    #[error("{module}:{line}: unknown module `{name}`")]
    #[non_exhaustive]
    UnknownModule {
        /// The importing module.
        module: String,
        /// The line of the `#import`.
        line: u32,
        /// The missing module.
        name: String,
    },
    /// Modules import each other in a cycle.
    #[error("import cycle through `{module}`")]
    #[non_exhaustive]
    ImportCycle {
        /// A module of the cycle.
        module: String,
    },
    /// A module name that is empty or contains whitespace.
    #[error("invalid module name `{0}`")]
    InvalidName(String),
    /// Malformed or unbalanced conditional, invalid definition or incompatible comparison.
    #[error("{module}:{line}: invalid shader directive {text}")]
    #[non_exhaustive]
    InvalidDirective {
        /// Source module.
        module: String,
        /// One-based source line.
        line: u32,
        /// Directive text.
        text: String,
    },
    /// A preprocessor directive this version does not support.
    #[error("{module}:{line}: unsupported directive `{directive}`")]
    #[non_exhaustive]
    UnsupportedDirective {
        /// The module.
        module: String,
        /// The line.
        line: u32,
        /// The directive.
        directive: String,
    },
    /// naga rejected the composed source; the location is mapped back to the original module
    /// and line through the source map.
    #[error("{}: {message}", .module.as_ref().map(|m| format!("{m}:{}:{}", .line, .column)).unwrap_or_else(|| "shader".to_owned()))]
    #[non_exhaustive]
    Compile {
        /// The module the error is in, when naga gave a location.
        module: Option<String>,
        /// The line in that module (1-based; 0 without a location).
        line: u32,
        /// The column (1-based; 0 without a location).
        column: u32,
        /// naga's message.
        message: String,
    },
}

/// Where each line of a composed source came from.
///
/// ```
/// use pragma_renderer_core::ShaderLibrary;
///
/// let mut library = ShaderLibrary::new();
/// library.add_module("game::util", "fn one() -> f32 { return 1.0; }\n")?;
/// library.add_module("game::main", "#import game::util\nfn two() -> f32 { return one() + one(); }\n")?;
/// let composed = library.compose("game::main")?;
/// // Line 1 is `one`, line 2 the import's (blank) line, line 3 `two`.
/// assert_eq!(composed.map().locate(3), Some(("game::main", 2)));
/// assert_eq!(composed.map().locate(1), Some(("game::util", 1)));
/// # Ok::<(), pragma_renderer_core::ShaderError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceMap {
    /// Per composed line (0-based): the module's index into `modules` and its 1-based line.
    lines: Vec<(u32, u32)>,
    modules: Vec<String>,
}

impl SourceMap {
    pub(crate) fn includes(&self, name: &str) -> bool {
        self.modules.iter().any(|m| m == name)
    }
    /// The module and its 1-based line of the composed source's 1-based `line`.
    #[must_use]
    pub fn locate(&self, line: u32) -> Option<(&str, u32)> {
        let &(module, original) = self.lines.get(line.checked_sub(1)? as usize)?;
        Some((self.modules.get(module as usize)?.as_str(), original))
    }
}

/// A composed WGSL source and its source map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedShader {
    source: String,
    map: SourceMap,
}

impl ComposedShader {
    /// The WGSL source: every imported module once, dependencies first.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The source map.
    #[must_use]
    pub const fn map(&self) -> &SourceMap {
        &self.map
    }
}

/// The built-in module `pragma::view`: the frame and view uniform of bind group 0
/// (DECISIONS.md #17). Every positioned value in it is camera-relative (DECISIONS.md #29).
pub const VIEW_MODULE: &str = "// The frame and view uniform, bind group 0 (DECISIONS.md #17).
struct View {
    // Camera-relative: world positions minus the view's origin, in f32.
    view_proj: mat4x4<f32>,
    inverse_view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    projection: mat4x4<f32>,
    // x, y, width, height of the viewport in pixels.
    viewport: vec4<f32>,
    // Seconds since the start, from FrameInput.
    time: f32,
    // Seconds since the previous frame.
    delta: f32,
    // Scene luminance (nits) to display value.
    exposure: f32,
    // FrameInput's frame index (low 32 bits).
    frame: u32,
}

@group(0) @binding(0) var<uniform> view: View;
";

/// The built-in module `pragma::fullscreen`: a fullscreen triangle from the vertex index.
pub const FULLSCREEN_MODULE: &str =
    "// A triangle covering the viewport: draw(0..3, 0..1) without vertex buffers.
fn fullscreen_position(vertex: u32) -> vec4<f32> {
    let uv = vec2<f32>(f32((vertex << 1u) & 2u), f32(vertex & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
";

/// WGSL modules by name, composed by `#import` (DECISIONS.md #16).
///
/// A module is WGSL text whose lines `#import name` pull in other modules — each at most once,
/// dependencies first — so features share structs and functions (`pragma::view`) instead of
/// copying them. Composition keeps a [`SourceMap`], so a compile error from `pragma_rhi`'s naga
/// names the original module and line. Defines, conditionals and hot reload join in M2.
///
/// ```
/// use pragma_renderer_core::ShaderLibrary;
///
/// let library = ShaderLibrary::new();
/// let composed = library.compose("pragma::view")?;
/// assert!(composed.source().contains("var<uniform> view: View"));
/// # Ok::<(), pragma_renderer_core::ShaderError>(())
/// ```
#[derive(Debug, Clone)]
pub struct ShaderLibrary {
    overrides: std::collections::HashSet<String>,
    modules: HashMap<String, String>,
}

impl Default for ShaderLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderLibrary {
    pub(crate) fn override_module(&mut self, name: &str, source: &str) -> Result<(), ShaderError> {
        self.overrides.remove(name);
        self.add_module(name, source)?;
        self.overrides.insert(name.to_owned());
        Ok(())
    }

    /// A library with the built-in modules ([`VIEW_MODULE`] as `pragma::view`,
    /// [`FULLSCREEN_MODULE`] as `pragma::fullscreen`).
    #[must_use]
    pub fn new() -> Self {
        let mut modules = HashMap::new();
        modules.insert("pragma::view".to_owned(), VIEW_MODULE.to_owned());
        modules.insert(
            "pragma::fullscreen".to_owned(),
            FULLSCREEN_MODULE.to_owned(),
        );
        Self {
            modules,
            overrides: Default::default(),
        }
    }

    /// Adds or replaces module `name`.
    ///
    /// # Errors
    ///
    /// [`ShaderError::InvalidName`] for an empty name or one with whitespace.
    pub fn add_module(&mut self, name: &str, source: &str) -> Result<(), ShaderError> {
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            return Err(ShaderError::InvalidName(name.to_owned()));
        }
        if !self.overrides.contains(name) {
            self.modules.insert(name.to_owned(), source.to_owned());
        }
        Ok(())
    }

    /// Whether module `name` exists.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.modules.contains_key(name)
    }

    /// Composes module `name` with everything it imports.
    ///
    /// # Errors
    ///
    /// [`ShaderError::UnknownModule`], [`ShaderError::ImportCycle`],
    /// [`ShaderError::UnsupportedDirective`].
    pub fn compose(&self, name: &str) -> Result<ComposedShader, ShaderError> {
        self.compose_with(name, &[])
    }

    /// Composes with initial definitions. Imports share definitions in source order.
    /// `#define NAME [true|false|integer]` defaults to true. Use `#ifdef NAME`
    /// for presence and `#if NAME` for truth (undefined is false). Comparisons
    /// support `==` and `!=` with a literal of the same type. Each module must
    /// balance its own `#if`, optional `#else` and `#endif`.
    ///
    /// # Errors
    /// Returns [`ShaderError`] for invalid names, directives, cycles or missing imports.
    pub fn compose_with(
        &self,
        name: &str,
        defs: &[(&str, ShaderDef)],
    ) -> Result<ComposedShader, ShaderError> {
        let mut definitions = HashMap::new();
        for &(key, value) in defs {
            if !identifier(key) {
                return Err(ShaderError::InvalidName(key.to_owned()));
            }
            definitions.insert(key.to_owned(), value);
        }
        let mut composer = Composer {
            definitions,
            library: self,
            done: Vec::new(),
            active: Vec::new(),
            out: ComposedShader {
                source: String::new(),
                map: SourceMap::default(),
            },
        };
        if !self.modules.contains_key(name) {
            return Err(ShaderError::UnknownModule {
                module: "<root>".to_owned(),
                line: 0,
                name: name.to_owned(),
            });
        }
        composer.visit(name)?;
        Ok(composer.out)
    }

    /// Composes module `name` and creates a `pragma_rhi` shader module from it; naga's errors
    /// are mapped to the original module and line.
    ///
    /// # Errors
    ///
    /// [`RenderError::Shader`] for composition and compile errors, [`RenderError::Rhi`] for
    /// the device's other errors.
    pub fn create_module(
        &self,
        device: &mut Device,
        name: &str,
    ) -> Result<ShaderModule, RenderError> {
        self.create_module_with(device, name, &[])
    }

    /// Compiles a variant with the definitions of [`Self::compose_with`].
    ///
    /// # Errors
    /// Like [`Self::create_module`], including original source locations.
    pub fn create_module_with(
        &self,
        device: &mut Device,
        name: &str,
        defs: &[(&str, ShaderDef)],
    ) -> Result<ShaderModule, RenderError> {
        let composed = self.compose_with(name, defs)?;
        device
            .create_shader_module(&ShaderModuleDescriptor {
                label: Some(name),
                source: ShaderSource::Wgsl(composed.source()),
            })
            .map_err(|err| match err {
                RhiError::Shader {
                    message, location, ..
                } => {
                    let located = location.and_then(|l| {
                        composed
                            .map()
                            .locate(l.line)
                            .map(|(module, line)| (module.to_owned(), line, l.column))
                    });
                    let (module, line, column) = match located {
                        Some((module, line, column)) => (Some(module), line, column),
                        None => (None, 0, 0),
                    };
                    RenderError::Shader(ShaderError::Compile {
                        module,
                        line,
                        column,
                        message,
                    })
                }
                other => RenderError::Rhi(other),
            })
    }
}

struct Composer<'a> {
    definitions: HashMap<String, ShaderDef>,
    library: &'a ShaderLibrary,
    done: Vec<&'a str>,
    active: Vec<&'a str>,
    out: ComposedShader,
}

impl<'a> Composer<'a> {
    fn visit(&mut self, name: &str) -> Result<(), ShaderError> {
        let Some((key, source)) = self.library.modules.get_key_value(name) else {
            return Err(ShaderError::UnknownModule {
                module: self.active.last().copied().unwrap_or("<root>").to_owned(),
                line: 0,
                name: name.to_owned(),
            });
        };
        if self.done.contains(&key.as_str()) {
            return Ok(());
        }
        if self.active.contains(&key.as_str()) {
            return Err(ShaderError::ImportCycle {
                module: key.clone(),
            });
        }
        self.active.push(key);
        let mut branches = Vec::new();
        let mut enabled = true;
        let mut lines = Vec::new();
        for (number, line) in (1u32..).zip(source.lines()) {
            let text = line.trim();
            if !text.starts_with('#') {
                lines.push(if enabled { line } else { "" });
                continue;
            }
            lines.push("");
            let invalid = || ShaderError::InvalidDirective {
                module: key.clone(),
                line: number,
                text: text.to_owned(),
            };
            let mut words = text.split_whitespace();
            let directive = words.next().unwrap_or("#");
            let args = words.collect::<Vec<_>>();
            match (directive, args.as_slice()) {
                ("#if" | "#ifdef", [symbol, ..]) if identifier(symbol) => {
                    let value = self.definitions.get(*symbol).copied();
                    let take = match (directive, args.as_slice()) {
                        ("#ifdef", [_]) => value.is_some(),
                        ("#if", [_]) => value.is_some_and(ShaderDef::enabled),
                        ("#if", [_, op @ ("==" | "!="), literal]) => {
                            let expected = ShaderDef::parse(literal).ok_or_else(invalid)?;
                            if enabled
                                && value.is_some_and(|v| {
                                    std::mem::discriminant(&v) != std::mem::discriminant(&expected)
                                })
                            {
                                return Err(invalid());
                            }
                            value.is_some_and(|v| (v == expected) == (*op == "=="))
                        }
                        _ => return Err(invalid()),
                    };
                    branches.push((enabled, false, number));
                    enabled &= take;
                }
                ("#else", []) => {
                    let (parent, seen, _) = branches.last_mut().ok_or_else(invalid)?;
                    if *seen {
                        return Err(invalid());
                    }
                    *seen = true;
                    enabled = *parent && !enabled;
                }
                ("#endif", []) => enabled = branches.pop().ok_or_else(invalid)?.0,
                ("#if" | "#ifdef" | "#else" | "#endif", _) => return Err(invalid()),
                _ if !enabled => (),
                ("#define", [symbol, ..]) if identifier(symbol) => {
                    let value = match args.as_slice() {
                        [_] => ShaderDef::Bool(true),
                        [_, literal] => ShaderDef::parse(literal).ok_or_else(invalid)?,
                        _ => return Err(invalid()),
                    };
                    self.definitions.insert((*symbol).to_owned(), value);
                }
                ("#import", [target]) => {
                    if !self.library.modules.contains_key(*target) {
                        return Err(ShaderError::UnknownModule {
                            module: key.clone(),
                            line: number,
                            name: (*target).to_owned(),
                        });
                    }
                    self.visit(target)?;
                }
                ("#define" | "#import", _) => return Err(invalid()),
                _ => {
                    return Err(ShaderError::UnsupportedDirective {
                        module: key.clone(),
                        line: number,
                        directive: directive.to_owned(),
                    });
                }
            }
        }
        if let Some((_, _, line)) = branches.pop() {
            return Err(ShaderError::InvalidDirective {
                module: key.clone(),
                line,
                text: "missing #endif".to_owned(),
            });
        }
        let module_index = u32::try_from(self.out.map.modules.len()).unwrap_or(u32::MAX);
        self.out.map.modules.push(key.clone());
        for (number, line) in (1u32..).zip(lines) {
            self.out.source.push_str(line);
            self.out.source.push('\n');
            self.out.map.lines.push((module_index, number));
        }
        self.active.pop();
        self.done.push(key);
        Ok(())
    }
}
