# Code review after M5

State: `3a06362`. Report only: no product code was changed. Work in progress; the areas done so far are
listed under "What was read".

**Status.** *Confirmed*: reproduced, or it follows from the code without a further assumption (the entry says
which). *Plausible*: the entry says what is missing. **Severity.** *High*: a common scenario ends in a broken
state. *Medium*: a broken state or lost work in a scenario that a shipped game meets. *Low*: rare, small, or a
misleading message.

## Findings so far

| # | Severity | Status | Where | Problem |
|---|---|---|---|---|
| 1 | High | confirmed, reproduced | `core/src/assets.rs:1820` | `recover` fails as a whole when one asset does not fit; the renderer stays lost |
| 2 | High | confirmed, reproduced | `core/src/renderer.rs:928` | settings applied in every frame never take effect while the calls go on |
| 3 | Medium | confirmed, reproduced | `core/src/pipeline.rs:651` | a full executor queue marks pipelines as failed for good |
| 4 | Medium | confirmed, reproduced | `core/src/mesh_pool.rs:55` | mesh memory is never given back |
| 5 | Medium | confirmed from the code | `core/src/renderer.rs:2683` | asset commands are lost when the device is lost in the middle of a frame |
| 6 | Medium | confirmed from the code | `core/src/renderer.rs:2352` | settings that wait are dropped when making room fails |
| 7 | Medium | confirmed from the code | `core/src/pipeline.rs:688`, `finish.rs:94` | one moment without memory gives a pipeline or a compute stage up for good |
| 8 | Low | confirmed from the code | `3d/src/shadows.rs:1290` | an error in the middle leaves shadow tiles marked as drawn |
| 9 | Low | confirmed from the code | `core/src/renderer.rs:2847` | the old object buffer leaks when a bind group cannot be made |
| 10 | Low | confirmed from the code | `3d/src/motion.rs:425` | previous poses that do not fit fail the whole frame |

Details follow in the next version.
