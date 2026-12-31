# Where a VODKA change belongs

Start at the observable failure. Distinguish the launcher's child process, the runtime, and a driver call before selecting a fix.

The engine is described in [engine/README.md](../../engine/README.md). `crates/` holds the one before it, which is not built.

| Concern | Start here | Check alongside it |
| --- | --- | --- |
| Launch and configuration | [Frontend](../../launcher/src) and [Tauri backend](../../launcher/src-tauri/src) | Child arguments and environment in process.rs, standalone CLI in apps/larp/src, persisted defaults and every translation |
| Game startup | [Application](../../apps/larp/src) and [loader](../../engine/crates/larp-loader/src) | Supported image checks, patch refusal and normal teardown |
| Controls | [Input](../../engine/crates/hustler-input/src) and its mnk module | [Prompt inversion](../../engine/crates/larp-game/src/prompts.rs), seat and layout, held input, focus changes, physical controllers |
| Settings and F10 | [Game settings](../../engine/crates/larp-game/src/settings.rs) and [F10 panel](../../engine/crates/hustler-pc/src/panels), drawn by [larp-overlay](../../crates/larp-overlay) | [Launcher labels](../../launcher/src/pages/settings/copy.ts), localization, defaults, serialization, live versus restart-only changes |
| Storage and saves | [System functions](../../engine/crates/hustler-pc/src/system) | Provider discovery, async completion, shutdown, launcher import and recovery |
| Rendering | [Renderer](../../engine/crates/hustler-pc/src/render) and its [design](../../engine/docs/PC_RENDER.md) | Queue ordering, descriptors, residency, fence completion, optional paths and device removal |
| Translation and replacements | [Translator](../../engine/crates/larp-shader/src) and [replacement sources](../../shaders/replace) | Offline and live pipelines, adapter selection, wave width, manifest and packaging |

Follow a value through the caller, conversion, consumer and fallback. A setting that appears in the launcher can still be overridden by the child environment. A displayed key can differ from a routed virtual button. A warm shader translation can still require driver work.

Read [testing](testing.md), [performance](performance.md) or [shader cache](shader-cache.md) only as needed.
