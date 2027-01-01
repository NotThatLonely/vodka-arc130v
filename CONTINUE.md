# CONTINUE.md — read this first, then work. No prompt is needed.

Hand-over for any agent (Claude, Codex, Gemini, a person) that picks up this repository. Read it top to bottom, read [AGENTS.md](AGENTS.md) (the project rules, which win where they differ), then start at **"What to do now"**. When you stop, update **State** and the **Findings log**, commit, push, so the next agent starts where you stopped.

## Prompt for a new agent (copy this whole block as the first message)

```
You are continuing work on the repository NotThatLonely/vodka-arc130v (a fork of the game-compatibility
layer "VODKA", being ported to Intel Arc 130V / Xe2). Clone it, read CONTINUE.md at the repository root
completely, then AGENTS.md, and follow them. CONTINUE.md holds the state, the ranked causes with online
research, the experiment table, the rules and the findings log.

Work without asking for direction. In order: (1) check the code builds: run the manual GitHub workflow
"Test build (full zip)" (`gh workflow run test-build.yml`) and fix compile or workflow errors, because the
tree was assembled by hand from two source archives and never compiled by the assembler; (2) prepare the
experiments of CONTINUE.md and write one short message for the PC owner with the exact steps and the
screenshot to send for each (ask once, not repeatedly); (3) in the meantime read the code paths named there
and prepare changes for the leading remaining cause, gated by device ID; (4) record every result, including
negative ones, in the Findings log, update State, commit and push to main. For each commit say whether
`PACK`, `shaders/replace`, `larp-shader` or `hustler-pack` changed, because that makes the owner's PC
prepare shaders again (11 to 15 minutes). Do not claim a fix without a screenshot from the Arc 130V PC.
You cannot compile Rust 1.98.1 or run the game in a cloud sandbox: use GitHub Actions and the owner's PC
for that, and say what you could not verify.
```

## Goal

Make this fork of VODKA render correctly and fast on the **Intel Arc 130V (Xe2, Lunar Lake, integrated)**. It came from an Arc B390 (Xe3, "Arc G3") fork. The project is called **Arc 130V** now; old card names stay in measurements, which were made on the Xe3 PC.

## State (update this when you stop)

- `main` is a single root commit that was **assembled by hand** from two community archives for Intel **Xe2**, both made on an **Arc B580** (discrete Xe2) with driver 32.0.101.9261:
  1. a **correctness** change: the white "flashbang" screen and broken ray-traced lighting/reflections on Xe2. Typed-vs-raw buffer view mismatches (`dxil_scan.rs`, `views.rs`, `bindings.rs`, `pipelines.rs`, `plan.rs`, `rootsig.rs`, `recorder.rs`), traced-ray counters that dropped atomics past element 64 (`RAY_COUNTER_PROGRAMS`, 24 programs, `pack.rs`), water/glass shaders (`Rule::WaveWide`, `FINITE_PRODUCTS`), XeSS texture sharpness and barrier fixes. Every Intel fix has an environment switch (`LARP_WIDE_TYPED_VIEWS`, `LARP_RAW_TABLES`, `LARP_F42_SRV_FLOAT`, `LARP_RAW_RAY_COUNTERS`, each `=0` or `=1`) read through `card::for_intel`, which is a **bisecting tool**.
  2. a **performance** change: BVH build dispatch overlap (`structures.rs`, `recorder.rs`), nine hand-written 16-lane RT/GI shaders (`shaders/replace/*.compute.hlsl`, built to `shader-replace/wave16/`, packed as `NARROW`), an unpaired shadow program and updated `IN_16` (`hustler-pack`, `larp-shader`), two shaders pinned to `OptProfile::Balanced`.
  Both claim "no visual regression" on the B580 and a benchmark gain of about +16 % native fps (VIrage `city_60s`, 24.1 to 27.9 fps) for the second. **None of that was measured on the 130V.**
- **Left out on purpose (discrete-GPU only):** "Ferry" DMA readback for discrete cards (`mapper.rs`, `LARP_PC_RENDER_FERRY`), and a command ring of 512 instead of 256 for discrete Arc (`recorder.rs`). The 130V shares system memory, so an extra DMA copy and a larger ring would cost it speed and memory; those parts are not in this tree. Everything else in both changes applies to Intel in general and is in.
- The merge touched files that both changes edited (`recorder.rs`, `card.rs`, `pack.rs`, `larp-shader/emit/mod.rs`). Hunk by hunk the two sides did not overlap, but **it was not compiled**: the Rust 1.98.1 toolchain and `dxc` were not available where it was assembled. The first run of the workflow below is also the first compile.
- **Interaction to watch:** five of the nine hand-written 16-lane programs (`3592426e`, `36f04a4e`, `6d7fe774`, `b58eb3ca`, `f22a76fc`) are also in `RAY_COUNTER_PROGRAMS`, so their ray counters are bound raw while the 16-lane version runs. The two changes were made separately and never ran together; if the picture is wrong only with the performance side, suspect this first (row 2b).
- The `if rr::on()` guard around a list split in `recorder.rs` (in the performance side) was **not** taken: the correctness side's unconditional version is kept. It would only matter with ray tracing off.
- **Open item: the original symptom on the 130V** (~15 fps native, left ~25 % of the screen correct, right ~75 % dark overlay, bright areas 100 % white, light through walls) has **not been retested with these fixes**. The fixes target exactly this family of symptoms, so the first thing to do is to test them (see "What to do now").
- **The tree compiles and packages in CI** (checked 2026-12-31: runs 52912404160 on `24ce412` and 52947951517 on `6de9c1f` both succeeded; the only difference between `24ce412` and the commit before this one is `CONTINUE.md`). The fingerprint was pinned in `24ce412`. `scripts/build-release.ps1` compares `SHADER_PACK_SHA256` in `launcher/src-tauri/src/pcsetup.rs` with the shaders the runner compiles from `shaders/replace`; the value depends on the runner's `dxc`, so a new runner image can make it stale again (the error message prints the new one).
- **Open bug now: graphics memory grows** (see the Findings log). Lead: `system::small_card` gives the engine a streaming target only for cards under 10 GiB, and on an integrated card `card.memory` is dedicated plus *shared* memory, so a 12 to 13 GB setting means no target at all. A device-gated rule is in the tree, **off by default**: launcher switch Settings → Arc 130V → Memory → "Limit texture streaming (shared memory)" (= `LARP_UMA_STREAM_CAP=1`). The launcher already has Settings → Advanced → Memory → "Texture streaming budget" (= `--stream-budget`, sets `LARP_STREAM_BUDGET_MB`) and "VRAM limit" (`--card-budget`).
- The launcher's updater still points at the upstream release repositories (`launcher/src-tauri/src/updater.rs`). **A test build can offer to "update" itself to another release.** Do not accept it on the test PC; before public use, point it here or switch it off.
- Texts, docs and the changelog still say Arc B390 / Arc G3 where they describe measurements; only the product label (launcher, overlay, README heading) became "Arc 130V".

## The bug (original report)

On the Arc 130V, before the Xe2 fixes: the **left ~25 % of the screen is perfect** (dark scene), the **right ~75 % has a dark overlay or tint**; outdoors and in lit areas it is **100 % white**; **light seems to pass through walls**; ~15 fps native.

What it says (reasoning): a hard region split means a screen-space or tiled pass; light through walls is missing occlusion (ray tracing finding nothing, or counters wrong); white is exposure far too high because of that. The Xe2 fixes above, especially the ray counters that "silently drop atomic adds past element 64", fit this closely: only the first elements are right, the rest are lost.

## Research: similar problems found online (2026-12-30; read before experimenting)

None is this exact bug; each is a **lead**, ranked by how well it fits. Sources are public pages; check the dates and driver versions yourself.

1. **Xe2 and Xe3 pick different default SIMD widths, and games that assume 32 lanes break on the narrower one.** Mesa's Intel Vulkan driver used a default subgroup size of 16 for Xe2 and raised it to **32 only for Xe3 and newer** (Phoronix, "Intel Xe3 Graphics On Linux See Up To +12.6% Performance From One Line Of Code", Mesa 27.0; Tweaktown reports the same: "Xe2 and older chips keep their old settings"). Mesa also carries a workaround (`anv: workaround apps that assume full subgroups without specifying it`, 2022) and a per-game drirc one for Resident Evil 2, whose occlusion-culling compute shader "lacks proper groupshared memory sync, and needs 32-wide subgroup to work correctly", with the visible result that geometry is removed (Mesa MR 23408). **Why it fits:** this fork translates console (32-lane) shaders; only the programs that use wave operations are pinned with `WaveSize(32)` (`larp-shader` `shader.rs` line ~679). Programs that are not pinned run at whatever the driver chooses, **32 on the B390 and likely 16 on the 130V**. A tiled pass that assumes 32 lanes per group would give a clean, position-dependent split like the one seen (the first tile right, the rest wrong).
   - Test: pin unpinned compute programs to 32 (and, separately, to 16) in the translator and compare. This changes DXIL: **new pack** (raise `PACK`). (There is no switch for waves of 16 in this tree; the 16-lane programs are chosen at pack time, see `hustler-pack` `IN_16` / `NARROW`.)
   - Also check `WaveLaneCountMin/Max` as the 130V reports it. On older Intel (Gen12LP) the driver reported a minimum of 16 but ran pixel shaders at 8 (Dawn change "Relax subgroupSizeMin to 8 for D3D12 Intel Gen12LP devices"); a reported width is not proof of the executed width.
2. **Intel's own open issue: sections "much whiter than they should be" on the Arc 140V.** Black Myth: Wukong, Intel article 000102104 (reviewed 2025-10-23). The only workaround Intel lists is **Global Illumination = Low**; Intel is still investigating. **Why it fits:** same chip family (Lunar Lake, Xe2), same symptom (white), tied to GI, which in this engine is the ray-traced lighting. It says the bug can be in the driver, not in this code. **Test:** ray tracing off / `no-lighting` (table rows 2 and 3).
3. **Crushed black shadows in DX12 only on Xe2 (Battlemage B580), The Division 2** (Intel article 000102772: absent in DX11, "Intel is investigating"), and **Cyberpunk on B580 under Linux: "sunlight leaking and fog being bright white"** (Intel community thread, December 2024). Both are the same family of symptom: light and shadow resolve wrong in DX12/Vulkan on Xe2. No fix is published. **Take-away:** a driver or compiler bug on Xe2 is plausible; try the **newest and one older driver** (row 8) before rewriting shaders.
4. **Ray-traced lighting wrong on Xe2 (Battlemage): The Witcher 3 RT GI "no reflected light" and shadows too dark close up, Halo Infinite RT sun shadows corrupt on A770** (Intel threads; the Halo one was fixed in driver 101.5379). Intel's answer in each: update, clean install with DDU, toggle RT GI. **Take-away:** acceleration-structure or ray-query bugs have been fixed by driver updates before; record the driver version in every finding.
5. **Doom: The Dark Ages, Variable Rate Shading, "intense graphical corruption, specifically on the lower half of the screen"** (Intel article 000101815, Arc A-series). A region-shaped corruption from a screen-space feature. This engine does not use VRS as far as is known; if the renderer turns on a tile-based feature (VRS, tile-based shading rate image, tiled lighting) look for the tile-grid in the broken region.
6. **Unreal's Lumen: GPU crash from divergent barriers in a compute shader, "most widely reported on Intel hardware"** (Unreal issue UE-273972). A shader whose group barrier sits inside divergent control flow is undefined; narrower waves expose it. **Take-away:** look for `GroupMemoryBarrierWithGroupSync` / LDS fences inside `if` in the translated programs (`lds_fences` is a translator policy for Intel in `vendor.rs`).
7. **Multithreaded command recording sharing one PSO with stencil testing causes intermittent corruption on Intel D3D12** (Intel article 000103054, reviewed 2026-07-17, "Intel is currently investigating"). Not a fit for a stable split, but note it if the picture flickers between runs.

What the research does **not** show: any published fix that would solve this. The honest reading is that Xe2 has several open DX12 lighting/shadow bugs at Intel's side, plus one well-documented class of game bugs (wrong lane width) where the fix belongs to the application. Treat (1) as the likeliest code-side cause and (2) to (4) as the likeliest driver-side cause. The experiment table separates them: if RT off fixes it, it is (2)/(4) and a workaround may be all that exists; if only a wave-width change fixes it, it is (1) and it is ours to fix.

Links (for the next agent to open): intel.com/content/www/us/en/support/articles/000102104.html · .../000102772/graphics.html · .../000101815.html · .../000103054.html · phoronix.com/news/Intel-Xe3-Subgroup-32 · gitlab.freedesktop.org/mesa/mesa/-/merge_requests/23408 · issues.unrealengine.com/issue/UE-273972 · dawn.googlesource.com (Relax subgroupSizeMin to 8).

## What to do now (in this order; stop at the first that fixes it, then go on to the next bug)

Each experiment is one launch on the Arc 130V PC, **same scene every time** (the benchmark "Busy Streets" or a fixed spot), one screenshot, one line in the Findings log. Settings are environment variables set before starting `vodka.exe`. Ask the PC owner **once**, with the list, and run the rest from the answers.

| # | Experiment | How | Reading |
| --- | --- | --- | --- |
| 0 | Plain test of the fixes | Run the workflow, install the zip, let it prepare shaders once (11 to 15 min, **first start only**) | Picture right: done with the bug; go to speed (below). Still wrong: go on. |
| 1 | Ray counters | `LARP_RAW_RAY_COUNTERS=0`, then default | If 0 breaks it again, this fix is what repairs the 130V. |
| 2 | Typed/raw views | `LARP_WIDE_TYPED_VIEWS=0`, `LARP_RAW_TABLES=0`, `LARP_F42_SRV_FLOAT=0` (one at a time) | The same, per fix. Keep the ones the 130V needs; if one is not needed and costs speed, gate it by device ID. |
| 2b | Perf side | `LARP_PC_RENDER_OVERLAP=0` (overlap) and a pack made without the `wave16` folder | Slower or wrong only with them: the 16-lane shaders or the overlap do not suit integrated Xe2. |
| 3 | Ray tracing off | launcher "Ray tracing: Off" (= `LARP_RT=off`) | If the picture is right with it off, the ray path is still wrong: go to 4. |
| 4 | RT by part | `LARP_RT=no-shadows`, `no-lighting`, `no-reflections` | The part that fixes it names the ray program (`render/ray_parts.rs`). |
| 5 | Estimate off | `LARP_RT_ESTIMATE=off`, `LARP_RT_PROBES=off` | The fallback shader is the culprit. |
| 6 | Policy switches | Settings → Arc 130V (short command lists, overlapping dispatches); `LARP_PC_RENDER_RAYS=0` | A wrong default for Xe2. Make it a device-ID rule. |
| 7 | Validation | `LARP_D3D12_DEBUG=1`, `LARP_D3D12_DRED=1` | Debug-layer messages name the barrier, descriptor or root-signature fault. |
| 8 | Lane width | Log `WaveLaneCountMin/Max` on the 130V; pin unpinned compute programs to 32 (then 16) in the translator, device-gated | Research item 1: Xe2 defaults to 16 lanes where Xe3 uses 32. New pack. |
| 9 | Driver | Record the version; try the newest and one older | A driver bug: note in `engine/docs/INTEL_ARC.md`, workaround by version if needed. |

If none helps, **bisect the passes** (`contact_sheet` in `render/mod.rs`, `engine/docs/history/PC_PASSES.md`): the first pass whose output differs between the left quarter and the rest is the culprit; match the split position to tile sizes in that pass's shaders.

Speed on the 130V (after the picture is right): the B580 numbers do not carry over. Measure the VIrage benchmark (`scripts/virage/compare-virage-runs.py`, see `docs/development/performance.md`) with and without the performance side (row 2b), same settings, and **keep a change only if it is not slower on the 130V and the pictures match** (AGENTS.md: speed claims need a picture check). Shared memory is the likely limit, not shader time.

Rules for fixes:

- Fix the cause for the device, never by hiding it for everyone. Gate by device ID or capability (`crates/larp-gpu/src/vendor.rs`, `render/card.rs`); add an Xe2 row to the test table in `vendor.rs` when you add a rule (there is none yet). Intel fixes are on for all Intel cards by `for_intel`; if one costs speed on Xe3 or Alchemist, narrow it.
- Keep shaders untouched when you can: a change to `shaders/replace/*.hlsl`, `larp-shader`, `hustler-pack` or `PACK` costs 11 to 15 minutes on the PC.
- Keep the project's evidence rules (AGENTS.md, `docs/development/`): a picture check next to every speed claim; say what was not tested.

## Test builds (GitHub Actions)

Workflow `.github/workflows/test-build.yml`, **manual only** (Actions, "Test build (full zip)", Run workflow). It never runs on a push. It builds with `scripts/build-release.ps1 -SkipInstaller` and **always uploads the whole release laid out like `vodka-win64.zip`** (the downloaded artifact zip has `vodka.exe`, `shader-replace/`, `scripts/` ... at its top) as artifact `vodka-win64-arc130v-<commit>` (14 days).

The prepared shaders (`<cache>/hustler/render.pack`) are made again only when the game's build, a file in `shader-replace`, or `PACK` in `apps/larp/src/game.rs` changes. The first step, "Shader impact", compares with a `base` commit (input; default: the previous commit) and writes to the run summary whether `shaders/replace/`, `larp-shader`, `hustler-pack`, `render/rootsig.rs` or `PACK` changed, so you can tell the PC owner whether the first start will be slow. If it says nothing changed, installing the new zip over the old one keeps the old pack if the owner keeps the cache folder.

How to use it: batch several fixes, run the workflow once (fat-LTO builds are slow), read the summary, hand the artifact and the experiment list to the owner, log the result. It has succeeded since `24ce412` (about 17 to 23 minutes). If it fails, fix it first (likely points: the fingerprint above, the zip path from `build-release.ps1`, pnpm on the runner, a rustup download). In a Claude Code session `gh workflow run` fails (it needs GraphQL); dispatch with `gh api -X POST repos/NotThatLonely/vodka-arc130v/actions/workflows/test-build.yml/dispatches -f ref=main`.

## Hard rules

- Never commit game files, saves, caches, dumps or private reports. No local paths in public text.
- Do not replace anything on the PC owner's installation while the game runs.
- No fix is claimed without a screenshot from the Arc 130V PC. A build that compiles proves nothing about the picture.
- Do not rewrite the Xe3 measurements; label new numbers with the card.
- Respect the owner's scope on commits and pushes (pushes to `main` of this repository are allowed).
- Commit messages end with the attribution lines the harness gives; a pull request ends with an **AI Disclosure** (AGENTS.md).

## Map of the code

- Renderer: `engine/crates/hustler-pc/src/render/` (`recorder.rs`, `rays.rs`, `estimate.rs`, `screen.rs`, `pack.rs`, `views.rs`, `dxil_scan.rs`, `card.rs`), shaders in `engine/crates/hustler-pc/shaders/` (`.hlsl` source, `.dxil` compiled; there is no `dxc` in an agent sandbox, so `.hlsl` changes need CI or a Windows PC).
- Replacement shaders for the game's programs: `shaders/replace/*.hlsl` (hand-written 16-lane versions are the `wave16` sidecars built by `apps/larp/build.rs`).
- Translator: `engine/crates/larp-shader` (`emit/by_hash*.rs` per-program rules). Pack maker: `engine/crates/hustler-pack` (`IN_16`, `UNPAIRED_NARROW`).
- Device policy: `crates/larp-gpu/src/vendor.rs`, `host.rs`. Launcher: `launcher/`. Overlay: `crates/larp-overlay`.
- Docs: `engine/docs/INTEL_ARC.md` (Xe3 notes so far; add an Xe2 section), `engine/docs/PC_RENDER.md`.

## Sandbox limits seen so far

- The Rust toolchain of `rust-toolchain.toml` (1.98.1) could not be downloaded (the host is blocked), so nothing was compiled or tested in the sandbox. No Windows, no GPU, no `dxc`.

## Findings log (append; newest last)

Format: `date, agent, experiment (table row), result (screenshot or description), what it means / next`.

- 2026-12-31, Claude Sonnet 5.5: replaced the earlier hand merge of two other trees by the two Xe2 archives (correctness + performance), left out the discrete-only parts, renamed to Arc 130V, added this file and the full-zip workflow. No experiment yet. Next: run the workflow, then row 0.

- 2026-12-31, owner's test PC results (Claude Sonnet 5.5 wrote them down): Dell 14 Plus 2-in-1 (DB04250), Core Ultra 5 226V, Arc 130V, shared graphics memory raised to 74 % (12 to 13 GB), 15.6 GB usable RAM, 512 GB SSD. Settings 900p, XeSS Performance, minimum. Frame rate: FG off 15 fps; FG x2 12 native (about 24 shown); x3 9 (about 27); x4 8 (about 32). The picture is good now (the Xe2 fixes work). **Open bug: graphics memory grows** until about 10 GB, then 1 fps or a crash (about 20 min at the 12 GB setting). It crashes with frame generation off too. It is smooth up to 8 to 8.2 GB; with the limit at 8 GB the game crashes at launch. Total RAM is only 15.6 GB and the graphics share it, so a 12 GB limit leaves about 3 GB for the system and the game's own memory: suspect memory pressure and paging as well as a leak. Ideas to test: limit about 9 to 10 GB with `LARP_STREAM_BUDGET_MB` about 7000; a larger page file; `LARP_RT=off` then its parts; the three correctness switches off one by one (`LARP_RAW_RAY_COUNTERS=0`, `LARP_WIDE_TYPED_VIEWS=0`, `LARP_RAW_TABLES=0`). The game-speed menu (added then reverted) was not useful.

- 2026-12-31, Claude Sonnet 5.5 (build check, code reading; nothing run on the 130V): (1) Build: the code compiles and packages in CI (see State), so no compile fix was needed; a new run is only needed for the change below. (2) Reading for the memory bug: `system/mod.rs` gave the engine a streaming target (`small_card`, a third of the card's memory) only if the card reports less than 10 GiB. `render/card.rs` reports `DedicatedVideoMemory + SharedSystemMemory` for an integrated card, so the owner's 12 to 13 GB setting gives **no target**: the engine streams until the PC pages. That fits "smooth up to 8 to 8.2 GB, then 1 fps or a crash, also with frame generation off". It is a hypothesis, not a result. The existing log already has per-kind lines (`textures: N there with X MiB`, `streamed memory: X of Y MiB in use`, `X of Y MiB on the card, Z beside it`); ray-tracing structures have no counter yet, so row 3 (RT off) is how to see whether they grow. (3) Change prepared: `LARP_UMA_STREAM_CAP=1` treats an integrated card as small (target = a third of its memory) unless `LARP_STREAM_BUDGET_MB` is set; **off by default**, no shader, `PACK`, `shaders/replace`, `larp-shader` or `hustler-pack` change (no new shader preparation on the PC). Not compiled here; not run on the 130V. A launcher setting and a rule by device ID wait for the result of M1. A controller that follows Windows' budget at run time (lower the target above about 8.5 GB, raise it below about 7 GB) is the next step only if M1 shows that textures and the streamed pool are what grow.

- 2026-12-31, Claude Sonnet 5.5 (owner: `LARP_UMA_STREAM_CAP=1` has no launcher option and `LARP_STREAM_BUDGET_MB=6500` in the environment did nothing; code reading only, not run on the 130V): (1) Added the launcher switch above (`config.rs`, `process/environment.rs`, `controls.ts`, `sections.ts`, `types.ts`, contract test); on sends `1`, off sends nothing, so a variable set by hand still reaches the game. (2) Why 6500 can do nothing: `streamed.rs` lowers the engine's budgets only when the target is **below the engine's own pool**; a target at or above it is dropped silently. 6500 MiB may simply be above the pool. The log now says so (`streamed memory: a target of X MiB is not below the pool of Y MiB`, or `no target is asked for; the pool is Y MiB`, or `the engine aims for X MiB, in a pool of Y MiB`). The pool size Y is the number we need: if Y is small (a few GB), the streamed pool is not what grows to 10 GB and the cause is elsewhere (render targets, ray-tracing structures, the 130V's `pictures given up`); then try row 3 (`LARP_RT=off`). Next run on the PC: read that line first. Shader impact: none (`PACK`, `shaders/replace`, `larp-shader`, `hustler-pack`, `render/rootsig.rs` unchanged). Not compiled; no workflow run until more fixes are batched (owner's rule).

- 2026-12-31, Claude Sonnet 5.5 (owner's report; code reading only, nothing run on the 130V): a **reference build** (the "larp-on-arc" repository on the git host `git.gtahub.st`) does **not** have the memory growth: its graphics memory stays under exactly 7.5 GB; the owner accepts up to about 8.2 GB, and says **above that it is a leak in our build**. So the target is a ceiling of about 7.5 to 8.2 GB for the whole process on the 130V. **Not read:** the host is not allowed in the agent sandbox (HTTP 403 from the proxy), so how that build keeps 7.5 GB (a cap, smaller fixed pools, or no leak) is unknown. Next: the owner allows that host or pastes the diff/settings, then compare. What our code offers meanwhile: `cardmem.rs` says Windows does not refuse past the budget but moves the excess to PC memory (frames then take seconds, then the device is removed), and the layer's own bound is `target = budget - max(budget/32, 160 MiB) - frame-generation headroom`; `--card-budget` lowers the budget but the owner saw a crash at launch with 8 GB (required pools such as ray tracing and frame generation are "never refused"). The log line "the card's budget: target X of a budget of Y ... by class: cache, placeable, the title's streaming, required" already says which class grows: read it at 5 GB, 7.5 GB and 9 GB. If `required` grows, the leak is ours (ray-tracing structures, render targets, frame generation) and a streaming cap will not fix it; if `the title's streaming` grows, `LARP_UMA_STREAM_CAP=1` is the fix to try. Shader impact: none. No code changed in this entry.

- 2026-12-31, Claude Sonnet 5.5 (read the reference build the owner uploaded; code reading only, nothing run on the 130V): the reference is "larp-on-arc", an **Arc A580 / A750 / B580 port, 8 GB discrete cards**, not an integrated one. So its "under 7.5 GB" is a **dedicated-memory ceiling of a discrete 8 GB card** (DXGI budget about 7.2 GB), kept by machinery this tree does not have: (a) `LARP_STREAM_BUDGET_MB=2200` by default (`1600` earlier; B580: `4000`), set in `START_ARC_A580.cmd`; (b) a 3-tier lossy `vram_guard` (`render/card.rs`, `update_vram_guard`; Tier 1 at 94.5 %, Tier 2 at 97 %; `LARP_PC_VRAM_GUARD=1`); (c) `render/limit.rs`: new file heaps spill to PC memory at about 90-93 %; (d) lossless trimming from about 82 % (`SHORT_SMALL` 1280 MiB headroom, `card::short`); (e) `LARP_PC_RRB=1` (moves file textures beside the card, 176 MiB seen); (f) caps on the GDDR6 "Space" pool (`space.rs`, `LARP_SPACE_DEFAULT_MB`); (g) `LARP_DSTORAGE_CACHE_GB=4` and a low-RAM profile (`LARP_LOW_RAM=1` when RAM is under 20 GB; this 15.6 GB PC would get it). Everything is gated by `small_card` (`<= 10 GiB`) or by the card's own budget, so **on the 130V (12 to 13 GB reported) it would not engage there either**; the reference has no integrated-card path. In this tree only `card::short` (fixed margin) exists; `LARP_PC_VRAM_GUARD`, `LARP_PC_RRB`, `LARP_SPACE_DEFAULT_MB`, `LARP_LOW_RAM` are absent. Cheapest next test (no build): `LARP_STREAM_BUDGET_MB=2200` (the owner's earlier 6500 was probably above the pool and ignored; the log line `streamed memory:` says so) with `LARP_DSTORAGE_CACHE_GB=4`. If memory still passes 8.2 GB, the growth is not the streamed pool: port (b) to (d) with the card's limit taken as `min(reported, about 7.5 GiB)` for integrated Xe2, gated by device ID. That is a larger change (several files, not compilable here) and waits for the result. Shader impact of this entry: none.

- 2026-12-31, Claude Sonnet 5.5 (owner: memory builds up and is not cleared; asked for a clearing mechanism instead of a lock; **not compiled locally, not run on the 130V**): `render/card.rs` `memory_used()` now counts at most **7.9 GiB** as the card's room for an **integrated Intel** card (`LARP_UMA_VRAM_CAP_MB=<mb>` sets another size, `0` turns it off; other cards unchanged). The existing lossless reclaim reads that figure: `card::short()` (kept memory goes back at once instead of after 5 s), texture placement beside the card, the log's "X of Y MiB on the card". Before, Y was Windows' 12 to 13 GB budget, so nothing reclaimed until the PC paged. This frees only what is *kept*; it refuses nothing, so if the growth is memory the game holds in use (ray-tracing structures, render targets), it will not shrink. Open question: whether DXGI's LOCAL segment on the 130V counts the shared allocations; the log line `X of Y MiB on the card, Z beside it` shows it (Y should now read 7900). Shader impact: none. Test: default build vs `LARP_UMA_VRAM_CAP_MB=0`, same spot, Task Manager shared-memory screenshot at 20 min.
## 2027-01-01: memory (VRAM) growth on the 130V: what was found, what was changed

**Symptom (owner's PC: Core Ultra 5 226V, Arc 130V, 15.6 GB RAM, graphics memory raised to 74 % = 12 to 13 GB in the Intel settings):** the graphics memory grows until about 10 GB, then 1 fps or a crash (about 20 min). Smooth up to 8 to 8.2 GB. With the limit at 8 GB it crashes at launch.

**Evidence from a third-party Arc port (`larp-on-arc`, Arc A580 lineage) that a tester ran on a Core Ultra 125H with 16 GB: graphics memory never went above 7.5 GB.** How that port limits it (read from its source and its `START_ARC_A580.cmd`):
1. Every engine check that frees memory goes by **Windows' budget for the card** (`QueryVideoMemoryInfo` LOCAL). For an iGPU the budget is about half of the RAM by default. The engine fills what it is given and frees only near the budget, so **raising the graphics memory to 74 % removes the natural ceiling and starves the processor side** (15.6 GB in total). A 16 GB PC with the default setting stops near 7.5 to 8 GB by itself.
2. Its launcher script sets a **low-RAM profile** on PCs under 20 GB RAM (`LARP_LOW_RAM`): smaller kept pipeline cap (1536), read blocks 8 MB, staged textures 48 MB, streamed reads kept 16 MB, stream budget 2200 MB, and `LARP_CONSOLE=series-s`.
3. It has a 3-tier `vram_guard` (94.5 % / 97 % of the budget) and Reverse ReBAR spill of file textures to system memory. Its engine files differ from ours by thousands of lines, so it could not be transplanted.
No code of ours differs from the Xe3 ("G3") tree in the memory code (`system/`, `files_card.rs`, streaming): the Xe2 graphics fixes are not the cause. **No real leak was found**; the growth is the engine filling a budget that is too large for the RAM.

**Changed (this commit; compiled only by CI, untested on the 130V):**
- The cap itself is the other session's `card::shared_cap()` (`LARP_UMA_VRAM_CAP_MB`, default 7.9 GiB on an integrated Intel card; `0` = none; any number given is taken on any card, at least 2048). Added here: `card::capped()`, used by `files_card::budget()` too (it queried Windows' budget on its own, so the cap did not reach the texture heaps' own `short` flag before). Soft: the engine can still pass it when it needs more; only what can be given back is given back.
- The launcher's **Advanced > Memory > VRAM limit** (`cardBudget`) is now passed as `--card-budget` to `LARP_UMA_VRAM_CAP_MB` (before it was ignored), so the launcher field sets the same cap.
- `crate::low_ram()` in `lib.rs` (`LARP_LOW_RAM=0|1`, automatic below 20 GiB): smaller kept pipeline states (1536), streamed reads kept (16 MB), staged textures (48 MB) and read blocks (8 MB).
- The log says `the card's memory is held to N MiB` at start.

**Facts found on the way:** `LARP_STREAM_BUDGET_MB` only lowers the streaming limit if it is **below** the engine's own pool size (`target < budget`; the log then says `streamed memory: the engine aims for ...`); 5500 was probably above it. The launcher clears `LARP_DSTORAGE_CACHE_GB` and every variable that is a setting's `env` before each launch; other `LARP_*` variables pass through.

**Next steps if it still grows past the cap:** add a per-category memory line to the log (texture heaps, streaming pool, ray-tracing structures, frame generation, pipelines) to see what grows; try `LARP_RT=off` and its parts; try the third-party port's `series-s` console profile and stream budget 2200; consider its Reverse ReBAR spill (`render/limit.rs` there).

## Prompt for the next AI (copy this)

You are continuing a port of the VODKA game-compatibility layer (Rust, Hustler engine, D3D12) from Intel Arc B390 (Xe3) to Intel Arc 130V (Xe2, Lunar Lake) in the repo NotThatLonely/vodka-arc130v, branch `main`. Read `CONTINUE.md` and `AGENTS.md` first. State: the graphics are correct and it runs at 10 to 15 native fps at 900p XeSS Performance, minimum. The open bug is that graphics memory grows until the game drops to 1 fps or crashes on a 15.6 GB PC when the iGPU memory is set to 74 %. The last change holds the engine to a cap (`LARP_UMA_VRAM_CAP_MB`, default 55 % of RAM on such PCs) and adds a low-RAM profile; it is untested on the 130V. You cannot compile or run the game in the sandbox; use the manual workflow `test-build.yml` (`gh workflow run test-build.yml --ref main`), which builds about 25 minutes and uploads the artifact `vodka-win64-arc130v-<sha>`. Do not change `shaders/replace`, `PACK` or `larp-shader`: that makes the owner wait 11 to 15 minutes for the shader pack. Ask the owner for the log lines `the card's memory is held to`, `streamed memory:` and `N of M MiB on the card` after a 15-minute run, and use them before changing more. Never claim a fix without the owner's measurement.

## 2027-01-01: B580 Wave 1 (kept-texture fix) ported - not compiled, not measured
- Lead: `Tex::bytes()` is 0 until the card places a texture, so textures released before placement were recorded as 0 bytes. `kept_bytes` was under-counted and `trim` never evicted them.
- Ported from B580 commit 5a22305 Wave 1 in `render/files.rs`, `files_card.rs`, `card.rs`: `Tex::placed_bytes`, `pending_bytes` + `refresh_pending`, `trim_to`, `trim_reserve`, kept cap (384-768 MiB, 8192 textures, env `LARP_PC_FILES_KEPT_MB`, 0 = unbounded), `short_margin` (room/8 clamped 768-1280 MiB).
- Difference from the PR: the kept cap also applies on UMA cards (`card.uma`), not only discrete cards over 10 GiB.
- Not ported: Wave 2 (layout carry, overlap modes, indirect args; speed/correctness, not memory), `LARP_PC_ROWS_LOOKED` readback skipping, pipeline priority changes, Wave 3 shader changes (force a pack rebuild).
- No shader impact: nothing under `shaders/replace`, `PACK` or `larp-shader` changed, so the pinned `SHADER_PACK_SHA256` stays valid.
- Next: CI compile (`gh workflow run test-build.yml --ref main`), then measure graphics memory over 30+ minutes.

## 2027-01-01: B580 Wave 4 ported on branch `wave4` (not compiled, not measured)
- Source: the B580 v0.9.4-arc-b580.3 tree, diff of Wave 4 only (Rust, no shader impact, `PACK` untouched).
- `engine/looked_at.rs` (new) + `transfer.rs` + `space.rs` + `engine/mod.rs`: `LARP_PC_ROWS_LOOKED` skips the GPU-to-CPU row copies of textures the game never asked an address for. In the source it defaults to ON (`say` logs, `0` disables). Our change: if the hooks cannot be installed the engine logs a warning and copies all rows (the source would abort startup instead).
- `pipelines.rs`: ahead PSO compiles stay at NORMAL priority (`LARP_PSO_AHEAD_PRIO=below` restores the old behaviour), `most_ahead` = threads/2 (`LARP_PSO_AHEAD_THREADS`), kept-PSO tier 28 GB+.
- `views.rs` + `recorder.rs`: stable file views and lazy numbered view staging (`LARP_FILE_DESCRIPTOR_REUSE=0` turns off the descriptor reuse).
- Not taken: Wave 3A/3B (shader translator, decompiler, `PACK=8`: forces the pack rebuild), Wave 2 overlap modes and layout carry.
- Source benchmark on a B580 (discrete): Wave 4 gave 28.6 to 30.5 fps; readback volume 28.3 to about 10 GiB. Unknown on the 130V.
- If something is wrong: set `LARP_PC_ROWS_LOOKED=0` first (launchers here cannot set env vars; use the command line), then `LARP_FILE_DESCRIPTOR_REUSE=0`. Compare against `main`.

## 2027-01-01: branch `b580-full` (B580 v0.9.4-arc-b580.3 stack on top of Wave 1 + Wave 4) - not compiled, not measured
- Built from `wave4`. Every file that differs between the G3 tree and the B580 .3 tree was copied or 3-way merged (`git merge-file`). Where a conflict was in code this fork never changed (recorder, structures, larp-shader `emit/mod.rs`, hustler-pack `lib.rs`), the B580 file was taken as is.
- New: Wave 2 (overlap modes `LARP_DISPATCH_OVERLAP=off|skinning|safe|all`, layout carry `LARP_OPT_CARRY_LAYOUTS`), Wave 3A (larp-shader passes), Wave 3B (`enginehook-decompiler`, `enginehook-shader-tuning`: GPL-3.0-or-later, see their NOTICE.md), `PACK="8"` (a one-time render.pack rebuild on the PC, 11-15 minutes), Intel wave16 sidecars in the updater/launcher.
- `SHADER_PACK_SHA256` in `pcsetup.rs` is now the B580 value (`36a83517...`). `shaders/replace` is identical to the B580 tree, but the hash covers the compiled set: if the build step "disagrees" it prints the real value, copy that.
- Launcher: `extra-env.txt` next to the launcher, one `NAME=VALUE` per line (`#` comments). Applied last, so it wins over the launcher's own values. No UI field yet (the launcher's controls are typed, a text field would touch about 8 files with contract tests).
- Main/wave4 stay the stable line. If `b580-full` misbehaves, test with `LARP_DISPATCH_OVERLAP=off` in `extra-env.txt` first.
