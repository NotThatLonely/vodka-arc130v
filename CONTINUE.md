# CONTINUE.md — read this first, then work. No prompt is needed.

This file is the hand-over for any agent (Claude, Codex, Gemini, a person) that picks up this repository. Read it top to bottom, read [AGENTS.md](AGENTS.md) (the project rules, which win over this file where they differ), then start at **"What to do now"**. When you stop, update the **Findings log** and the **State** section, commit, push, so the next agent starts where you stopped.

## Prompt for a new agent (copy this whole block as the first message)

```
You are continuing work on the repository NotThatLonely/vodka-arc130v (a fork of the game-compatibility
layer "VODKA", ported from Intel Arc B390 / Xe3 to Intel Arc 130V / Xe2). Clone it, read CONTINUE.md at the
repository root completely, then AGENTS.md, and follow them. CONTINUE.md is the plan: it holds the bug
description, ranked causes with the online research, the experiment table, the rules and the findings log.

Work without asking for direction. In order: (1) check that the repo builds: run the manual GitHub workflow
"Test build (exe only)" with `gh workflow run test-build.yml` and fix compile or workflow errors, because the
merge of two source trees was never compiled; (2) prepare the experiments of CONTINUE.md that need no
shader change, and write one short message for the PC owner with the exact steps and what screenshot to
send for each (ask once, not repeatedly); (3) in the meantime read the code paths named there and prepare
the changes for the leading cause (unpinned compute programs and lane width on Xe2) as a separate commit,
gated by device ID, without touching Xe3 behaviour; (4) record every result, including negative ones, in
the Findings log, update the State section, commit and push to main. Keep shader changes small and say
for each commit whether `PACK`, `shaders/replace`, `larp-shader` or `hustler-pack` changed, because that
makes the owner's PC prepare shaders again (11 to 15 minutes). Do not claim a fix without a screenshot
from the Arc 130V PC. You cannot compile Rust 1.98.1 or run the game in a cloud sandbox: use GitHub Actions
and the owner's PC for that, and say what you could not verify.
```

## Goal

Port this fork of VODKA from the **Intel Arc B390 (Xe3, Panther Lake, "Arc G3")** to the **Intel Arc 130V (Xe2, Lunar Lake, integrated)** and make it render correctly, with the same engine (Hustler, `engine/crates/hustler-pc`). The repository is `NotThatLonely/vodka-arc130v`. The project is called **Arc 130V** now. The old name appears in measurements and history; those stay as written because they were measured on the Xe3 PC.

## State (update this when you stop)

- Branch `main` is the only branch. It was made by merging two uploaded trees (no shared git history): the Hustler **CPU** tree (base: Handheld preset, 20 to 240 fps limit, ray tracing by part, VIrage 1.0 benchmark, waves of 16, estimate from what the camera has seen, DLSS interface texture) plus the **NPU frame generation** tree (`screen/between*`, `shaders/between*`, `scripts/npu-fg`). The merge was **never compiled**: no Rust 1.98.1 or `dxc` was available where it was made. The first CI build (below) is also the first compile of the merge. If it fails, fix the compile errors first; they are most likely in `engine/crates/hustler-pc/src/render/screen.rs` (hand-merged) or `xefg.rs`.
- **On the Arc 130V PC the game runs at about 15 fps native, with a broken picture.** Nothing was measured on this card yet beyond that.
- Not done: the launcher's updater still points at the upstream release repositories (`launcher/src-tauri/src/updater.rs`, `Soematra/vodka-arcg3`). **A test build can offer to "update" itself to the Xe3 release.** Do not accept it on the test PC. Before any public use, point it at this repository or switch it off.
- Not done: translated texts, docs and the changelog still say Arc B390 / Arc G3 where they describe measurements. Only the product label (launcher, overlay, README heading) became "Arc 130V".

## The bug

On the Arc 130V:

- The **left ~25 % of the screen is perfect** (it looks right, in the dark scene).
- The **right ~75 % has a dark overlay or tint**; outdoors and in lit areas it becomes **100 % white**, so nothing can be seen.
- **Light seems to pass through walls.**
- Native (no upscaling or frame generation), ~15 fps.

What the symptom says (reasoning, not yet proven):

1. A hard split by screen region (left quarter fine, the rest wrong) means a **screen-space or tiled pass**, not a material or texture problem. Candidates: tiled lighting / light culling, fog or volumetric tiles, the shadow/GI resolve, exposure. A split that depends on the *x* position fits **a wrong wave size or lane grouping** (a program that assumes 32 lanes, or a program that is valid in 16 lanes only for some of its tiles) very well.
2. "Light through walls" is **missing occlusion**: ray-traced shadows or lighting finding nothing (all rays miss), or shadow maps not sampled. That is the **ray tracing path** (`render/rays.rs`, `structures.rs`, `rays.hlsl`) or the **estimate** that stands in when ray tracing is off (`render/estimate.rs`, `shaders/estimate.hlsl`).
3. "White everywhere outdoors" is **exposure/lighting far too high** because the occlusion or the exposure histogram is wrong. The repository already has Arc fixes for a white screen (`exposure_wait`, `sized_constants` in `crates/larp-gpu/src/vendor.rs`).
4. The Xe3 optimisations were **tuned on one chip**: the programs in `engine/crates/hustler-pack/src/lib.rs` `IN_16` run in waves of 16 lanes (`render/card.rs` `waves_of_16`); command-list sizes, overlapping dispatches and the like (`vendor.rs`) are policy for "Intel past Alchemist". Xe2 gets the same policy by device ID (only `0x5600` Alchemist and `0x7d00` Meteor/Arrow Lake are excluded in `HostPolicy`), but none of it was ever tested on Xe2, and there is no Xe2 row in the test table in `vendor.rs` (`short_command_memory_is_for_native_intel_past_alchemist`).

## Research: similar problems found online (2026-12-30; read before experimenting)

None is this exact bug; each is a **lead**, ranked by how well it fits. Sources are public pages; check the dates and driver versions yourself.

1. **Xe2 and Xe3 pick different default SIMD widths, and games that assume 32 lanes break on the narrower one.** Mesa's Intel Vulkan driver used a default subgroup size of 16 for Xe2 and raised it to **32 only for Xe3 and newer** (Phoronix, "Intel Xe3 Graphics On Linux See Up To +12.6% Performance From One Line Of Code", Mesa 27.0; Tweaktown reports the same: "Xe2 and older chips keep their old settings"). Mesa also carries a workaround (`anv: workaround apps that assume full subgroups without specifying it`, 2022) and a per-game drirc one for Resident Evil 2, whose occlusion-culling compute shader "lacks proper groupshared memory sync, and needs 32-wide subgroup to work correctly", with the visible result that geometry is removed (Mesa MR 23408). **Why it fits:** this fork translates console (32-lane) shaders; only the programs that use wave operations are pinned with `WaveSize(32)` (`larp-shader` `shader.rs` line ~679). Programs that are not pinned run at whatever the driver chooses, **32 on the B390 and likely 16 on the 130V**. A tiled pass that assumes 32 lanes per group would give a clean, position-dependent split like the one seen (the first tile right, the rest wrong).
   - Test: pin unpinned compute programs to 32 (and, separately, to 16) in the translator and compare. This changes DXIL: **new pack** (raise `PACK`). Before that, run `LARP_PC_WAVES16=0` (no pack) to remove one variable.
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

Each experiment is one launch of the game on the Arc 130V PC. Use the **same scene every time** (the benchmark "Busy Streets" or a fixed spot, same time of day), take a screenshot, and record the result in the Findings log. Settings are environment variables (set them in a shell before starting `vodka.exe`, or in the launcher's advanced environment field if there is one). Nobody can ask the PC owner for each step: ask **once**, with the list of experiments below, and run the rest from the answers.

| # | Experiment | How | If the picture becomes right |
| --- | --- | --- | --- |
| 1 | Waves of 16 off | `LARP_PC_WAVES16=0` (added in this repo, read at load: **no shader preparation**) | The 11 programs in `IN_16` are wrong on Xe2. Remove or gate them by device (`hustler-pack/src/lib.rs`, `card.rs`). Needs `PACK` raised only if the pack format changes; gating at load time does not. |
| 2 | Ray tracing off | launcher "Ray tracing: Off" (= `LARP_RT=off`) | The bug is in the ray path or its acceleration structures. Go to 3. If it is still broken with RT off, it is not RT: go to 4. |
| 3 | RT by part | `LARP_RT=no-shadows`, then `no-lighting`, then `no-reflections` (comma list allowed) | The part that fixes it names the broken ray program (`render/ray_parts.rs` maps programs to parts). Read that program's `.hlsl` in `shaders/replace/` and `engine/crates/hustler-pc/shaders/rays.hlsl`. |
| 4 | Estimate off | `LARP_RT_ESTIMATE=off`, `LARP_RT_PROBES=off` | The "RT off" fallback (`estimate.hlsl`) is the culprit. |
| 5 | Policy off, one by one | `LARP_PC_RENDER_RAYS=0`; the launcher's Settings → Arc 130V switches (short command lists, overlapping dispatches). Overlapping dispatches and short lists are in `HostPolicy` (`vendor.rs`), each has a `LARP_*` switch there | A wrong policy default for Xe2. Make it a device-ID rule. |
| 6 | Validation | `LARP_D3D12_DEBUG=1` and `LARP_D3D12_DRED=1` (see `render/card.rs`) | Messages from the D3D12 debug layer about barriers, descriptors, root signatures or out-of-range reads. Fix what it names. |
| 7 | Lane width of the card | Log what `D3D12_FEATURE_DATA_D3D12_OPTIONS1` says (`WaveLaneCountMin/Max`) on the 130V and compare with the B390 | If the 130V reports 16–32 and the B390 16–64 (or similar), find programs that assume a width. |
| 8 | Driver | Record the driver version. Try the newest Intel driver, and one older. | A driver bug: add a note in `engine/docs/INTEL_ARC.md`, a workaround by driver version if needed. |

If none of 1–8 helps, **bisect the engine's passes**: the renderer can capture pictures of everything it draws into (`contact_sheet` in `render/mod.rs`; `PC_PASSES.md` in `engine/docs/history`). Compare the left quarter (right) with the right three quarters (wrong) in each pass's output; the first pass whose output differs is the culprit. The split position (a quarter) should be matched against tile sizes in the shaders of that pass.

Rules for the fixes:

- **Fix the cause for the device, never by hiding it for everyone.** Gate by device ID or capability (`vendor.rs`, `card.rs`), keep the Xe3 behaviour unchanged unless the evidence says it was wrong too. Add the Xe2 row to the `vendor.rs` test table when you add a rule.
- **Keep shaders untouched when you can** (see "Test builds" below). A fix in a load-time switch or in Rust code costs the player nothing; a change to `shaders/replace/*.hlsl`, `larp-shader` or `hustler-pack` costs a pack of 11 to 15 minutes.
- Keep the project's evidence rules ([AGENTS.md](AGENTS.md), `docs/development/`): a picture check next to every speed claim; say what was not tested.

## Test builds (GitHub Actions)

Workflow: `.github/workflows/test-build.yml`, **manual only** (Actions → "Test build (exe only)" → Run workflow). It never runs on a push. It builds with `scripts/build-release.ps1` and uploads an artifact `vodka-arc130v-exe-<commit>` that contains **only `vodka.exe` and `vodka-launcher.exe`** plus `SHA256SUMS.txt` and a short README. That is what the PC owner wants: copy the two files over an installed release (the example is `vodka-win64.zip`) and **leave `shader-replace` and the cache alone**.

Why that avoids the long wait: the prepared shaders (`<cache>/hustler/render.pack`) are made again only when the game's build, a file in `shader-replace`, or `PACK` in `apps/larp/src/game.rs` changes. A new exe changes none of those. The driver's own pipeline cache (`pipelines/pc`) is keyed by driver and shaders, not by the exe.

The workflow's first step, "Shader impact", compares with a `base` commit (input; default: the previous commit) and says in the run summary whether `shaders/replace/`, `larp-shader`, `hustler-pack`, `render/rootsig.rs` or `PACK` changed. If it says so, the PC will prepare shaders again: say so to the PC owner and use the `full_package` input to get the whole zip.

How to use it as an agent:

1. Batch several fixes, then run the workflow once (a fat-LTO build takes a long time, so do not run it per commit).
2. Read the "Shader impact" summary. If shaders changed, say how many files and why.
3. Ask the PC owner to run the experiments in the table that apply, and to report with a screenshot per experiment.
4. Record the result in the Findings log.

The first run of this workflow has never been seen to succeed. If it fails, fix the workflow (likely points: the artifact path of `build-release.ps1`, pnpm/Corepack on the runner, a rustup download) before touching the code.

## Hard rules

- Never commit game files, saves, caches, dumps or private reports. Do not put local paths into public text.
- Do not replace anything on the PC owner's installation while the game runs. Ask them to close it.
- Do not claim a fix without a screenshot from the Arc 130V PC. A build that compiles proves nothing about the picture.
- Do not delete or rewrite the Xe3 measurements. Label new numbers with the card.
- Respect the user's scope on commits and pushes: the owner asked for pushes to `main` of this repository.
- Commit messages end with the attribution lines the harness gives you (AGENTS.md: a pull request must end with an **AI Disclosure** naming the model and harness).

## Map of the code you will touch

- Renderer: `engine/crates/hustler-pc/src/render/` (`recorder.rs`, `rays.rs`, `estimate.rs`, `screen.rs`, `card.rs` for the card and its switches), shaders in `engine/crates/hustler-pc/shaders/` (`.hlsl` source, `.dxil` compiled: **there is no `dxc` in the agent sandbox, so a change to an `.hlsl` there needs a Windows machine or CI to be compiled**).
- Replacement shaders for the game's own programs: `shaders/replace/*.hlsl` (compiled at `prepare-shaders` time, by the Windows SDK's `dxc`).
- Device policy: `crates/larp-gpu/src/vendor.rs` (`HostPolicy`), `crates/larp-gpu/src/host.rs`.
- Pack maker: `engine/crates/hustler-pack`; its `IN_16` list is the Xe3-tuned part.
- Launcher: `launcher/` (TypeScript + Tauri). Overlay: `crates/larp-overlay`.
- Docs: `engine/docs/INTEL_ARC.md` (the Arc notes, all Xe3 so far; add a section for Xe2), `engine/docs/PC_RENDER.md`.

## Sandbox limits seen so far (an agent in a cloud sandbox)

- The Rust toolchain in `rust-toolchain.toml` (1.98.1) could not be downloaded (`static.rust-lang.org` blocked), so nothing was compiled or tested in the sandbox. `cargo` of another version may be present; do not trust it for this repository.
- No Windows, no GPU, no `dxc`. All verification of the picture happens on the owner's PC.

## Findings log (append; newest last; one entry per experiment)

Format: `date — agent — experiment (table row) — result (screenshot name or description) — what it means / what next`.

- 2026-12-30 — Claude Sonnet 5.5 — set-up only: merge of the two trees, rename to Arc 130V, `LARP_PC_WAVES16` switch, test-build workflow, this file. No experiment yet. Next: run the workflow once, then experiment 1 and 2 on the PC.
