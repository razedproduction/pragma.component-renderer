//! WGSL modules with imports (DECISIONS.md #16; defines, conditionals and hot reload later).

use std::collections::HashMap;
use std::fmt::Write as _;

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
    modules: HashMap<String, String>,
}

impl Default for ShaderLibrary {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderLibrary {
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
        Self { modules }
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
        self.modules.insert(name.to_owned(), source.to_owned());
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
        let mut composer = Composer {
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
        let composed = self.compose(name)?;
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
        // Imports first, in the order they appear.
        for (number, line) in (1u32..).zip(source.lines()) {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("#import") {
                let target = rest.trim();
                if target.is_empty() || !self.library.modules.contains_key(target) {
                    return Err(ShaderError::UnknownModule {
                        module: key.clone(),
                        line: number,
                        name: target.to_owned(),
                    });
                }
                self.visit(target)?;
            } else if trimmed.starts_with('#') {
                return Err(ShaderError::UnsupportedDirective {
                    module: key.clone(),
                    line: number,
                    directive: trimmed.split_whitespace().next().unwrap_or("#").to_owned(),
                });
            }
        }
        let module_index = u32::try_from(self.out.map.modules.len()).unwrap_or(u32::MAX);
        self.out.map.modules.push(key.clone());
        for (number, line) in (1u32..).zip(source.lines()) {
            // An import's line stays as an empty line, so line numbers inside a module hold.
            if !line.trim().starts_with("#import") {
                let _ = write!(self.out.source, "{line}");
            }
            self.out.source.push('\n');
            self.out.map.lines.push((module_index, number));
        }
        self.active.pop();
        self.done.push(key);
        Ok(())
    }
}
