# Contributing

## Before a PR

`pragma_math` (DECISIONS #53) and, until its 2.0, `pragma_rhi` (DECISIONS #65) are pinned by git
revision; their repositories are public, and cargo fetches them like any git dependency.

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo doc --workspace --no-deps --all-features
cargo run -p pragma_renderer --example render_sim
python tools/audit_workspace.py .
cargo deny check
```

After a change to a `.slang` file, compile it and commit the output with it
([docs/shaders.md](docs/shaders.md), DECISIONS #66, #67):

```bash
python tools/shaders.py fetch                 # once: the pinned slangc
python tools/shaders.py build
```

CI also runs, and you may want to locally when touching features or dependencies:

```bash
cargo hack clippy --workspace --each-feature --no-dev-deps -- -D warnings
cargo +1.88 test --workspace --all-features --all-targets   # MSRV
python tools/shaders.py check --spirv-val                    # the committed SPIR-V is reproducible
PRAGMA_SLANGC=target/slang/bin/slangc cargo test -p pragma_renderer_core --all-features slangc_ -- --ignored
```

With lavapipe and the validation layer (`mesa-vulkan-drivers`, `vulkan-validationlayers`), the GPU
part of CI, shortened; `.github/workflows/ci.yml` has all of it:

```bash
PRAGMA_RENDERER_GPU=required cargo test --release --workspace --all-features   # fails without a GPU
cargo build --release -p pragma_renderer --all-features --examples
python tools/validated.py --lavapipe -- target/release/examples/pass_images --adapter lavapipe --out target/passes/native
python tools/expected.py passes target/passes/native         # against tests/expected (DECISIONS #108)
```

A picture that changes on purpose: write the new one with `--bless`, and give the reason in the commit.

More golden images, fuzzing, benchmarks with the bench gate and semver checks (M8) join this
list in their milestones, with the same tools as pragma.component-rhi.

## Module contract

A new crate, module or render feature is considered done when it has:

1. **A place in a layer**: an entry in `layers.toml`, dependencies only on lower layers. A layer-1
   crate depends on `pragma_renderer_core` only, never on a sibling.
2. **A typed error**: a `#[non_exhaustive]` enum via `thiserror`, no `unwrap`/`expect`/`panic!`/indexing.
   A failure that should not stop the game is a reported degradation (DECISIONS #15), not an error.
3. **Tests** on the null backend: unit tests and property tests for invariants against a naive
   oracle; for a feature, its quarantine path and a frame-capture hash on 1 and N workers.
4. **Documentation**: `//!` in `lib.rs` and an example on every public type; `missing_docs` is clean.
5. **A benchmark** (`criterion`), if it is on the per-frame path.
6. **No allocation per steady-state frame**, if it runs every frame.

## Render features

- Talk to other features only through blackboard slots and the bind group convention
  (DECISIONS #13, #17); a slot you write needs a fallback.
- Pass closures record with the `pragma_rhi` encoder and read per-frame data from the frame
  table; they never touch the device.
- Declare the criticality honestly: `Essential` only if a frame without the feature is useless.

## `pragma_rhi`

Something missing in `pragma_rhi` is added there first (DECISIONS #18), as a minor release with
its own decision record, null-backend support and tests; then the renderer uses it. No Vulkan type
is reached around the RHI.

## `unsafe`

Forbidden everywhere (`#![forbid(unsafe_code)]`, DECISIONS #6). Allowing it anywhere needs a
decision record first; then the crate goes into `unsafe_allowed` in `layers.toml`, every file
gets a budget in `[unsafe_budget]`, every block a `// SAFETY:` comment.

## Dependencies

- Pure Rust only (`deny.toml`). Before adding one, run `cargo tree -e build -i cc` and the audit.
- The version goes only into `[workspace.dependencies]`; in the crate, `{ workspace = true }`.
- Reach `pragma_core` through `pragma_rhi::pragma_core`, never as a separate dependency (DECISIONS #2).
- A new dependency or an exception to the rules means a row in `DECISIONS.md`.

## Commits

[Conventional Commits](https://www.conventionalcommits.org/): `feat(graph): ...`, `fix(2d): ...`,
`docs: ...`, `ci: ...`, `refactor(pipeline): ...`. A breaking change is `feat(graph)!: ...` plus
an entry in `CHANGELOG.md`.

Notable changes go under `## [Unreleased]` in `CHANGELOG.md` in the same PR.
