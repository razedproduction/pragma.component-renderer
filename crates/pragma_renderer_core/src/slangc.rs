//! A developer's `slangc` as a child process, for hot reload only (DECISIONS.md #67).

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::shader::{Compiled, Defs, SLANG_VERSION, source_hash, words};
use crate::{ShaderDef, ShaderDiagnostic, ShaderError, ShaderLibrary, ShaderSeverity};

/// As `ARGUMENTS` in `tools/shaders.py`: a reload gives the SPIR-V that the tool would.
const ARGUMENTS: [&str; 7] = [
    "-target",
    "spirv",
    "-profile",
    "spirv_1_5",
    "-fvk-use-entrypoint-name",
    "-warnings-as-errors",
    "all",
];
/// One message a line, with tabs between its parts. The SPIR-V is the same.
const READABLE: &str = "-enable-machine-readable-diagnostics";
const DIAGNOSTIC_BYTES: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);

/// A developer's Slang compiler, checked once, for
/// [`Renderer::reload_shader_module`](crate::Renderer::reload_shader_module). Only with the cargo
/// feature `hot-reload`; a shipped application has the precompiled SPIR-V and needs no compiler.
///
/// The executable is trusted: it runs with the application's rights. It gets a list of
/// arguments, never a shell command, and sources only as files in a private temporary directory.
///
/// ```
/// use pragma_renderer_core::{ShaderError, SlangCompiler};
///
/// let missing = SlangCompiler::new("no/such/slangc");
/// assert!(matches!(missing, Err(ShaderError::CompilerMissing { .. })));
/// ```
#[derive(Debug, Clone)]
pub struct SlangCompiler {
    path: Arc<Path>,
}

impl SlangCompiler {
    /// Checks that the executable at `path` is `slangc` of version [`SLANG_VERSION`]. Runs it
    /// once and waits: call it while loading. `python tools/shaders.py fetch` downloads it to
    /// `target/slang/bin`.
    ///
    /// # Errors
    ///
    /// [`ShaderError::CompilerMissing`], [`ShaderError::CompilerVersion`] or
    /// [`ShaderError::CompilerFailed`].
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, ShaderError> {
        let path = path.into();
        // The compiler runs in another directory.
        let path = fs::canonicalize(&path).map_err(|e| spawn_error(&path, &e))?;
        let directory = TempDir::new()?;
        let log = directory.path.join("version");
        let mut child = spawn(&path, &["-v".to_owned()], &directory.path, &log)?;
        wait(&mut child, Instant::now(), &AtomicBool::new(false))?;
        let found = read_log(&log);
        let found = found.trim();
        if found == SLANG_VERSION {
            Ok(Self { path: path.into() })
        } else {
            Err(ShaderError::CompilerVersion {
                found: found.chars().take(80).collect(),
            })
        }
    }

    /// The executable.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Compiles `variants` from the sources in `library`. Blocks: runs on an executor's
    /// blocking thread. Ends early when `stop` is set.
    pub(crate) fn compile(
        &self,
        library: &ShaderLibrary,
        variants: &[(String, Defs)],
        stop: &AtomicBool,
    ) -> Result<Vec<Compiled>, ShaderError> {
        let directory = TempDir::new()?;
        for (name, source) in library.sources() {
            let path = directory.path.join(file_of(name));
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| io_error("write sources", &e))?;
            }
            fs::write(&path, source).map_err(|e| io_error("write sources", &e))?;
        }
        let parallel = std::thread::available_parallelism().map_or(1, usize::from);
        let mut compiled = Vec::with_capacity(variants.len());
        for (group, chunk) in variants.chunks(parallel).enumerate() {
            let mut children = Running(Vec::with_capacity(chunk.len()));
            for (index, (root, defs)) in chunk.iter().enumerate() {
                let stem = format!("out-{group}-{index}");
                let mut arguments = vec![file_of(root), "-I".to_owned(), ".".to_owned()];
                arguments.extend(defs.iter().map(|(name, value)| format!("-D{name}={value}")));
                arguments.extend(ARGUMENTS.map(str::to_owned));
                arguments.push(READABLE.to_owned());
                arguments.extend([
                    "-o".to_owned(),
                    format!("{stem}.spv"),
                    "-depfile".to_owned(),
                    format!("{stem}.d"),
                ]);
                let log = directory.path.join(format!("{stem}.log"));
                children
                    .0
                    .push(spawn(&self.path, &arguments, &directory.path, &log)?);
            }
            let start = Instant::now();
            for (index, ((root, defs), child)) in chunk.iter().zip(&mut children.0).enumerate() {
                let status = wait(child, start, stop)?;
                let stem = directory.path.join(format!("out-{group}-{index}"));
                if !status.success() {
                    let log = directory.relative(&read_log(&stem.with_extension("log")));
                    let (diagnostics, messages) = diagnostics(&log);
                    return Err(ShaderError::Compile {
                        root: root.clone(),
                        diagnostics,
                        messages,
                    });
                }
                compiled.push(output(library, root, defs, &stem)?);
            }
        }
        Ok(compiled)
    }
}

/// The compiler's log as text and message by message. Lines in another form are text only.
fn diagnostics(log: &str) -> (String, Vec<ShaderDiagnostic>) {
    /// A line of the text: of the compiler, or a message.
    enum Line<'a> {
        Raw(&'a str),
        Message(usize),
    }
    let mut messages: Vec<ShaderDiagnostic> = Vec::new();
    let mut lines = Vec::new();
    for line in log.lines() {
        // Code, severity, file, line and column of the start and of the end, text.
        let parts: Vec<&str> = line.splitn(8, '\t').collect();
        let &[code, kind, file, row, column, _, _, text] = parts.as_slice() else {
            lines.push(Line::Raw(line));
            continue;
        };
        let (row, column) = (row.parse().unwrap_or(0), column.parse().unwrap_or(0));
        let severity = match kind {
            "error" | "fatal error" | "fatal" | "internal error" => ShaderSeverity::Error,
            "warning" => ShaderSeverity::Warning,
            "span" => {
                // The first one says more about the place of its message, the others name more places.
                if let Some(last) = messages.last_mut()
                    && last.code == code
                    && last.detail.is_empty()
                    && (last.file.as_str(), last.line, last.column) == (file, row, column)
                {
                    text.clone_into(&mut last.detail);
                    continue;
                }
                ShaderSeverity::Note
            }
            _ => ShaderSeverity::Note,
        };
        lines.push(Line::Message(messages.len()));
        messages.push(ShaderDiagnostic {
            severity,
            code: code.to_owned(),
            message: text.to_owned(),
            detail: String::new(),
            file: file.replace('\\', "/"),
            line: row,
            column,
        });
    }
    let text = lines.iter().fold(String::new(), |mut text, line| {
        match line {
            Line::Raw(line) => text.push_str(line),
            Line::Message(at) => {
                text.push_str(
                    &messages
                        .get(*at)
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                );
            }
        }
        text.push('\n');
        text
    });
    (text, messages)
}

/// `a::b` to `a/b.slang`; the library checked that names are identifiers.
fn file_of(name: &str) -> String {
    format!("{}.slang", name.replace("::", "/"))
}

fn output(
    library: &ShaderLibrary,
    root: &str,
    defs: &[(String, ShaderDef)],
    stem: &Path,
) -> Result<Compiled, ShaderError> {
    let failed = |reason: &str| ShaderError::CompilerFailed {
        reason: format!("{root}: {reason}"),
    };
    let bytes = fs::read(stem.with_extension("spv")).map_err(|e| io_error("read SPIR-V", &e))?;
    let spirv = words(&bytes).ok_or_else(|| failed("the output is not SPIR-V"))?;
    let deps =
        fs::read_to_string(stem.with_extension("d")).map_err(|e| io_error("read imports", &e))?;
    let files = dependency_files(&deps);
    let mut imports: Vec<(String, u64)> = library
        .sources()
        .filter(|(name, _)| {
            let suffix = format!("/{}", file_of(name));
            files.iter().any(|file| file.ends_with(&suffix))
        })
        .map(|(name, source)| (name.to_owned(), source_hash(source)))
        .collect();
    imports.sort();
    if !imports.iter().any(|(name, _)| name == root) {
        return Err(failed("the list of imports does not name the root"));
    }
    Ok(Compiled {
        root: root.to_owned(),
        defs: defs.to_vec(),
        imports,
        spirv,
    })
}

/// The files of a Makefile rule `target: file file…`, with `/` between directories.
fn dependency_files(rule: &str) -> Vec<String> {
    let mut files = vec![String::new()];
    let mut chars = rule.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match (c, chars.peek()) {
            ('\\', Some(&next @ (' ' | ':' | '\\'))) => {
                chars.next();
                next
            }
            (c, _) if c.is_whitespace() => {
                files.push(String::new());
                continue;
            }
            (c, _) => c,
        };
        if let Some(file) = files.last_mut() {
            file.push(if c == '\\' { '/' } else { c });
        }
    }
    files.retain(|file| !file.is_empty());
    files
}

/// Children that do not outlive an early return.
struct Running(Vec<Child>);

impl Drop for Running {
    fn drop(&mut self) {
        for child in &mut self.0 {
            // Fails for one that ended, which is the normal case.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn(
    path: &Path,
    arguments: &[String],
    directory: &Path,
    log: &Path,
) -> Result<Child, ShaderError> {
    // Files instead of pipes: a full pipe would block the child until somebody reads it.
    let out = File::create(log).map_err(|e| io_error("write the log", &e))?;
    let err = out.try_clone().map_err(|e| io_error("write the log", &e))?;
    Command::new(path)
        .args(arguments)
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
        .map_err(|e| spawn_error(path, &e))
}

fn wait(child: &mut Child, start: Instant, stop: &AtomicBool) -> Result<ExitStatus, ShaderError> {
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| io_error("wait for the compiler", &e))?
        {
            return Ok(status);
        }
        let stopped = stop.load(Ordering::Relaxed);
        if stopped || start.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ShaderError::CompilerFailed {
                reason: if stopped {
                    "stopped".to_owned()
                } else {
                    format!("no result after {} s", TIMEOUT.as_secs())
                },
            });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn read_log(path: &Path) -> String {
    let mut bytes = Vec::new();
    if let Ok(file) = File::open(path) {
        // What could be read is worth showing.
        let _ = file.take(DIAGNOSTIC_BYTES).read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn spawn_error(path: &Path, error: &std::io::Error) -> ShaderError {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::PermissionDenied => ShaderError::CompilerMissing {
            path: path.display().to_string(),
        },
        _ => io_error("start the compiler", error),
    }
}

fn io_error(what: &str, error: &std::io::Error) -> ShaderError {
    ShaderError::CompilerFailed {
        reason: format!("cannot {what}: {error}"),
    }
}

/// A new directory for one run, readable by its user only, removed when dropped.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Result<Self, ShaderError> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir();
        let mut last = None;
        for _ in 0..64 {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("pragma-shaders-{}-{number}", std::process::id()));
            #[cfg(not(unix))]
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                let mut builder = fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
                builder
            };
            // Fails when it exists, so nobody else's directory or link is ever used.
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path }),
                Err(error) => last = Some(error),
            }
        }
        Err(last.map_or_else(
            || ShaderError::CompilerFailed {
                reason: "no temporary directory".to_owned(),
            },
            |error| io_error("create a temporary directory", &error),
        ))
    }

    /// `text` without this directory's path: `pragma/lit.slang` instead of `/tmp/…`.
    fn relative(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for path in [Some(self.path.clone()), fs::canonicalize(&self.path).ok()]
            .into_iter()
            .flatten()
        {
            for separator in ['/', '\\'] {
                text = text.replace(&format!("{}{separator}", path.display()), "");
            }
        }
        text
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // A leftover directory in the system's temporary directory is harmless.
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_lists_are_unescaped() {
        assert_eq!(
            dependency_files("out.spv: /tmp/a\\ b/pragma/view.slang C\\:\\\\t\\\\x.slang\n"),
            ["out.spv:", "/tmp/a b/pragma/view.slang", "C:/t/x.slang"]
        );
    }

    #[test]
    fn messages_are_read_one_by_one() {
        let log = "E30015\terror\tnode:12\t2\t8\t2\t11\tundefined identifier\n\
                   E30015\tspan\tnode:12\t2\t8\t2\t11\tundefined identifier 'foo'.\n\
                   E1\terror\ta\\b.slang\t3\t1\t3\t1\twrong\n\
                   E1\tspan\tc.slang\t9\t9\t9\t9\tdeclared here\n\
                   something else\n";
        let (text, messages) = diagnostics(log);
        assert_eq!(
            text,
            "node:12:2:8: error E30015: undefined identifier: undefined identifier 'foo'.\n\
             a/b.slang:3:1: error E1: wrong\n\
             c.slang:9:9: note E1: declared here\n\
             something else\n"
        );
        let places: Vec<_> = messages
            .iter()
            .map(|m| (&*m.file, m.line, m.severity))
            .collect();
        assert_eq!(
            places,
            [
                ("node:12", 2, ShaderSeverity::Error),
                ("a/b.slang", 3, ShaderSeverity::Error),
                ("c.slang", 9, ShaderSeverity::Note),
            ]
        );
        assert_eq!(messages[0].detail, "undefined identifier 'foo'.");
    }

    #[test]
    fn a_missing_compiler_is_reported() {
        assert_eq!(
            SlangCompiler::new("no/such/slangc").map(|c| c.path().to_owned()),
            Err(ShaderError::CompilerMissing {
                path: "no/such/slangc".to_owned()
            })
        );
        // A directory exists but does not run.
        assert!(SlangCompiler::new(std::env::temp_dir()).is_err());
    }

    /// Needs `slangc`: `PRAGMA_SLANGC=… cargo test --features hot-reload slangc_ -- --ignored`.
    #[test]
    #[ignore = "needs the pinned slangc in PRAGMA_SLANGC"]
    fn slangc_gives_the_committed_bytes() {
        let compiler = SlangCompiler::new(std::env::var_os("PRAGMA_SLANGC").unwrap()).unwrap();
        let library = ShaderLibrary::new();
        let committed: Vec<_> = library.dependents("pragma::view").cloned().collect();
        let keys: Vec<_> = committed
            .iter()
            .map(|c| (c.root.clone(), c.defs.clone()))
            .collect();
        let compiled = compiler
            .compile(&library, &keys, &AtomicBool::new(false))
            .unwrap();
        assert!(!compiled.is_empty());
        for (new, old) in compiled.iter().zip(&committed) {
            assert_eq!(new.spirv, old.spirv, "{}", new.root);
            assert_eq!(new.imports, old.imports);
        }
    }
}
