# Intel Arc under Windows: findings and dead ends

Record of the bring-up on one PC, 2026-12-17, from commit `6a4f304` (v0.7.7). It states what was measured, what is only suspected, and what did not work, so that nobody repeats it. Switches and rules live beside their code. This file holds the evidence.

**Test PC.** Arc B390 (Xe3, `0x8086:0xB080`, driver 32.0.101.9261, 16 to 32 wave lanes), an integrated GPU. Arc G3 Extreme CPU: 2 fast and 12 slower cores, no SMT. 32 GB shared RAM, Windows 11. Series S mode, 1080p, XeSS Quality, hardware ray tracing.

**Before.** The release build lost the device (`DXGI_ERROR_DEVICE_HUNG`, `0x887A0006`) seconds after the world appeared, every time. Windows filed it as `IMAGE_igdkmdn64.sys__HWS_DX12COMPUTE_PAGEFAULT`.

## Causes and fixes

Several independent faults hid behind one error code. Each fix exposed the next fault.

| # | Symptom | Cause | Fix | Switch (native Intel default) |
| --- | --- | --- | --- | --- |
| 1 | GPU hang in the first ray-query compute group, no page fault | Replacement shaders read `Committed*` values of a ray query that had no committed hit. The result is undefined and Arc hangs on the read, even where a select then drops the value | Read them only inside a `[branch]` on the hit (22 programs) | none, all vendors |
| 2 | Page fault right after compute `bad01f53f53248e5`, about 4 GB past any allocation | A promoted constant buffer is a root view, which has no size. Idle lanes read it at a stale 32-bit offset | Programs that read root constants at a computed offset use the existing unpromoted translation | `LARP_SIZED_CONSTANTS=1` |
| 3 | Page fault or hang on long command lists | The driver's command memory fails once an allocator grows past its first piece (suspected, after larp-on-arc) | Cut long lists, one allocator per list | `LARP_LIST_CUT=256`, `LARP_ALLOCATOR_PER_LIST=1` |
| 4 | Page fault at a mesh `ExecuteIndirect` after about 14 minutes of movement | Not isolated: one of the next two, or the allocator above | Rest pipeline behind mesh draws, late release of heaps, settled empty top level | `LARP_MESH_REST=1`, `LARP_LATE_RELEASE=1` |
| 5 | Everything but the HUD is white | The title clears, sums and meters the exposure histograms with no barrier that orders the stores | One full barrier before `214cae4f6e1ef745` and `e622b718b6d9b057` | `LARP_EXPOSURE_WAIT=1` |
| 6 | Dark 8x8 tiles on faces and clothes | The console's lanes run group memory accesses in lockstep. In D3D12 that is a race, and Intel's compiler reorders it | A group memory fence before each such access of an unsplit wave | `LARP_LDS_FENCES=1` |
| 7 | "128 MB" of video memory. Streaming categories cut from about 1029 MB to 11 MB | `DedicatedVideoMemory` is a token carve-out on an integrated GPU. The real budget was 17,627 MB | Count shared memory where the device is UMA, in the runtime and the launcher | none |
| 8 | About 12 fps with the GPU idle much of the time | `fast` thread placement bound every title thread to the 2 fast cores | Take the next core class while the fastest has fewer than 4 cores. The shared L3 then selects 10 of 14 here | `LARP_CORES` as before |
| 9 | v0.9.0 about 19% slower than v0.8.1 | `c29e142` and `85f9322` copy unaligned constants of the frame heaps on the card, one small copy command each, about 2,100 a frame | One shader makes the copies of a batch of lists. Ours did it a submission at a time, until v0.9.1 brought upstream's own (`fedscatter.rs`), which replaced it | `LARP_SNAPSHOT_SCATTER=1` (upstream's default, all vendors) |
| 10 | The title's small compute dispatches run one after another | Intel's Windows driver serializes `Dispatch` on the direct queue even with no barrier between two of them | Each is recorded as an `ExecuteIndirect` of one, which may overlap. Barriers still order them. Found by D4ZH, seen in Battlemage Unified's port | `LARP_DISPATCH_OVERLAP=1` |
| 11 | "internal compiler error, abnormal program termination" and 0xC0000409 while shaders are prepared (driver 32.0.101.9175) | Intel's compiler fails by chance on pixel programs that only kill (shadows with alpha) and ask their quad before the kill | Such a program lets every lane go on past the kill, the form AMD cards get for all programs. The export still discards the killed ones | `LARP_SHADOW_KILLS_GO_ON=1` |

The short lists of row 3 are off on Alchemist and Xe-LPG, where larp-on-arc measured up to 80 ms a frame for them.

## Evidence

| Run | Setup | Result |
| --- | --- | --- |
| A, B2 | Release build, async compute on and off, `--stream-budget 4096` | Device lost at 80 s and 84 s |
| V2 to V5 | Ray queries guarded, root constants unsized | Same page fault each time |
| C2 | Fixes 1 to 4, little movement | Over 2 hours in the world, 0 errors, about 10 to 15 fps |
| C3 | Fixes 1 and 2 only | Immediate hang at a mesh `ExecuteIndirect` |
| N, 330 s each | Fixes 1 to 4, one of them off | `LARP_LIST_CUT=0` lost the device. The allocator, mesh rest or late release off survived |
| N_SOAK | List cut on, the other three off, constant movement | Page fault after about 14 minutes |
| FULL1 | Fixes 1 to 5, constant movement | No longer white, 9 minutes with 0 errors, then stopped on purpose for fix 8 |
| FINAL | All fixes, constant movement, launcher settings | 1 hour, 0 errors, still running at the end. Average 19.4 fps (5th percentile 14.9), about 39 pictures a second with XeSS frame generation. Two captured frames were clean, one indoors at night |

N and N_SOAK together are the reason all four safeguards stay. Five minutes without a crash proved nothing.

Thread placement, 60 samples of 5 s each in the world. The scenes were similar but not matched, so treat this as a direction, not a benchmark:

| Placement | fps | Draws per frame | GPU time |
| --- | --- | --- | --- |
| 2 cores (before) | 12.3 | 5,181 | 12 ms |
| `LARP_CORES=free` | 14.5 | 7,465 | 55 ms |
| 10 cores (fix 8) | 14.8 | 7,320 | 53 ms |

The limit moved from the CPU to the GPU. XeSS Performance instead of Quality then gave 17.5 fps against 15.0, with a compile running beside part of both runs.

### Where the GPU time goes

From `LARP_CARD_TIMES` in a test build that listed every program and not the heaviest 40, over two runs of 300 s in the world: about 950 compute programs (39 ms), 1,070 pairs of draw programs (35 ms) and the layer's own work (7 ms: XeSS 1.6, ray-tracing structures 1.7). The heaviest single one takes 1.6 ms. The 20 heaviest compute programs together take 10 ms. **No one shader is the problem on this GPU**, so rewriting shaders one at a time will not help. Less work for all of them would: fewer pixels or lighter effects. The marks add time of their own.

### Lighter settings

Each setting was run twice and the user's settings three times, 230 s each, with the character standing at the spawn point. The scenes still varied, from 5,000 to 12,000 draws, so the table gives ms a frame at equal draws. Without timing marks, overlay on.

| Setting | Render size | 5,000 to 7,000 draws | 10,000 to 12,000 draws |
|---|---|---|---|
| The user's (1920x1080, XeSS Quality, hardware RT) | 1280x720 | 71.0 ms | 95.0 ms |
| XeSS Performance (`LARP_UPSCALER_SCALE=0.5`) | 960x544 | 59.0 ms (+20%) | 79.1 ms (+20%) |
| 1664x936 (`LARP_RESOLUTION`) | 1104x624 | 58.0 ms | 84.0 ms |
| Ray tracing off (`LARP_RT=off`) | 1280x720 | none | 82.4 ms |
| XeSS Performance and 1664x936 | 832x464 | 53.0 ms (+34%) | 77.3 ms (+23%) |

- XeSS Performance gives the most for one setting. Its captured frames are clean. Sharpness was not compared at full size.
- `LARP_UPSCALER_SCALE` takes a number. `performance` is ignored without a warning.
- Ray tracing off gains no more than XeSS Performance and changes the lighting. One of its two runs lost the device.
- These are runs of the user's settings on one PC. FG and the overlay stay on throughout.

### After the v0.8.1 merge (19 December)

Merged at `2b72c57`. This side's ray-query guards, list cut and XeLL ticks stay, the last one on upstream's new Reflex frame tracking. Two runs (10 and 7 minutes) gave no crash and no errors. Milliseconds a frame against two runs of the old build on the same day:

| Build | 4,000 to 7,000 draws | 7,000 to 10,000 draws |
| --- | --- | --- |
| v0.8.1 | 59.8 (a second run had 1 sample, 115.1) | 77.0 and 78.7 |
| Before | 61.6 and 65.9 | 89.0 and 87.9 |

The title's average fps did not change (12.8 to 13.7 against 12.9 to 13.6). **The settings were not the same:** the v0.8.1 runs rendered at 1280x720 (XeSS Quality) and the old ones at 960x544 (Performance). The old build's Quality runs from the same day (59 and 80 ms, under Open) match v0.8.1, and its Performance runs there (55 and 73 ms) were much faster than the two above. So **no speedup is shown**, only that v0.8.1 is not slower.

**Frame generation in F10.** v0.8.1 (`47fa12a`) marked the row "after a restart" whenever XeSS presents, so a change was saved and the old count went on. `f88c68c` applies it live while Intel's swap chain runs. One run stepped 4x, 3x, 2x, off, 2x, 3x, 4x and each step followed (4x: 14 real and 56 shown fps, 2x: 16 to 26 and 37 to 53). Off at launch and on later still needs a restart, because the swap chain is made at the start.

### v0.9.0 against v0.8.1 (22 and 23 December)

VIrage's flyovers, 1920x1200, XeSS Performance (960x608), Series S, hardware ray tracing, frame generation off. Every build has the Arc fixes. Title fps, one number a run:

| Build | Reference route (11 min) | Downtown 1 (1 min) |
| --- | --- | --- |
| v0.8.1 | 22.3, 22.4, 22.4 | 22.5, 23.0, 22.7 |
| v0.9.0-rc.1 | not run | 23.3, 22.8, 22.9, 23.3 |
| v0.9.0-rc.4 | 18.0, 18.5 | not run |
| v0.9.0 | 18.4, 17.9 | 18.2, 19.4 |
| v0.9.0 with fix 9 | 22.0, 21.9 | 22.0 to 23.6, average 22.8 (8 runs) |

- **How it was found.** A test build undid the suspects of rc.2 to rc.4 one at a time. Only the route of `fed_cbv_copy` back to the submission's CPU fill mattered (23.5 fps). That route can bring the flicker of #4932 back, so it is not the fix.
- **Merging the host lists alone did nothing** (18.3 and 19.0 fps). The number of copy commands costs, not the lists and barriers around them.
- **Texture sharpness and 16x anisotropic filtering are close to free here:** 22.6 and 22.7 fps with both on, 22.6 and 23.0 with both off. With both off v0.9.0 is blurrier than v0.8.1 (brick paving, cracks in the road). With both on they match.
- **No gain from upstream's switches for uploads:** `LARP_HEAP_DIRECT=1` 23.1 and 23.2, with `LARP_OBJECT_DIRECT=1` 22.9 and 23.1, `LARP_HEAP_SCATTER=1` 21.8 and 22.3. The first two take 1 to 2 ms off the CPU, but the card sets the pace.
- **With XeSS frame generation at 4x** (`LARP_XESS_FG=4`; a value of 1 leaves it off without a warning), Downtown 1, pictures shown a second: v0.9.0 with fix 9 75.8 and 74.4, v0.8.1 75.0 and 75.2, v0.9.0 64.3. Reference route, one run each: v0.9.0 with fix 9, sharp textures and 16x filtering 73.8, v0.8.1 72.3.
- **Chapter 1's opening cutscene** (the one that hung with #4114): 2 of 2 runs of 5 minutes at 4x, no errors, no lost device.
- **Start failures.** Of about 31 starts with fix 9, three stopped while loading with the heap corruption (0xc0000374) listed under Open. The addresses in the driver are those of three older crashes without the fix (`igd12um64xe3.dll+0x10a178c`). Every second launch worked. None of the other builds had it in about 50 starts that night, so a higher rate is not ruled out. They stopped 9 times with 0x80000003 in the title at the same stage, and fix 9 never did.
- **#4386 is in this build and shows no measurable difference.** Pixels that jump by more than 16 levels and back between consecutive title frames, slow camera, 8 bursts of 12 frames a run, two runs each: v0.8.1 0.25% and 0.33%, with #4386 0.35% and 0.23%, without it 0.22% and 0.38%, with it and XeSS Quality 0.21% and 0.44%. The spread within a setup is as large as any gap between them. The pixels are the same everywhere: edges of leaves, poles, wires and road lines. So neither version nor the render size explains the flicker on leaves. Generated frames are not in these captures.

### Overlapping dispatches and the CPU's turbo (23 December)

VIrage's Downtown 1, 35 W, sharp textures and 16x filtering, one build with the switch off and on in turn. Without frame generation: title fps. At 4x: pictures shown a second.

| Setup | Overlap off | Overlap on |
| --- | --- | --- |
| Turbo off, no frame generation | 21.8, 22.5, 23.0 | 22.9, 23.3, 23.5 |
| Turbo off, 4x | 75.0, 74.9, 74.9 | 77.3, 77.3, 78.0 |
| Turbo on, no frame generation | 20.5, 20.4 (and 17.5, the first run) | 21.4, 21.5, 21.2 |
| Turbo on, 4x | 66.9, 69.8 | 71.0, 72.9 |

- **Overlap gives 3 to 5%.** The reference route gained 1% (21.3 and 21.6, one run each, turbo on). No lost device with it, and 123 captured frames of the Chapter 1 cutscene show no fault.
- **Windows' CPU turbo costs frames here.** The chip then sits at its 35 W limit: the CPU takes 18.6 W instead of 7.6 and the GPU gets 10.9 W instead of 12.1.
- **Five recording threads**, which turn the title's async compute on, gained nothing at either setting without frame generation.
- **`LARP_LIST_CUT=512`** lost the device in 2 of 3 runs, and in 4 of 4 with `LARP_D3D12_DRED=hw` and overlap off, 1 to 2 minutes into the run. The run that lived did 22.6 fps against 20.2 to 22.4 at 256, so there is no gain to chase. 256 stays. All four faults are of one kind: 0x8000089cf000, 0x80000a0df000, 0x800007bcf000 and 0x80000a17f000, each the last 4 KB page of a 64 KB block, in no allocation of ours, live or freed. Such addresses are the driver's own, which fits row 3. Two stopped inside a list, at a mesh `ExecuteIndirect` (command 64 of 67) and in a run of `DispatchMesh`; two between lists. This is also a quick test for another driver version: about 2 minutes a run. **Driver 32.0.101.9175 (older than 9261) has it too** (25 December, v0.9.2 with fix 11): lost in the first run at 512 with `LARP_D3D12_DRED=hw` and overlap off, at 0x80000b45f000, in a mesh `ExecuteIndirect` (command 68 of 69). At 256 with the same options the run went through, and so did one without them (22.1 fps).
- **One run without overlap lost the device** on the reference route with turbo on (0x887A0005, `HWS_DX12COMPUTE_PAGEFAULT`), 1 in more than 70 runs of v0.9.0 with the fixes. Not explained.
- **Where it is on.** By default on the cards that get the short lists, so not on Alchemist or Xe-LPG: ArcVI's seeo-branch reports a hang and 5 ms more a frame on an A580 with every dispatch overlapped, and keeps it to the skinning phase. It stays off until the startup pipelines are made. Marked experimental in the launcher.

### v0.9.1 against v0.9.0 (23 December)

VIrage's Downtown 1, 35 W, turbo off, sharp textures and 16x filtering, overlap on, both builds with the Arc fixes. v0.9.0 has our copier of fix 9, v0.9.1 upstream's. Title fps without frame generation, pictures shown a second at 4x:

| Setup | Draws a frame | No frame generation | 4x |
| --- | --- | --- | --- |
| v0.9.0, `draw_scale` 50% in the file | about 4,600 | 22.1, 20.0, 20.0 | 74.7, 72.8 |
| v0.9.1, `draw_scale` 50% | about 3,840 | 22.9, 21.6, 21.6, 22.1 | 78.9, 81.2 |
| v0.9.1, `draw_scale` 100% | about 4,700 | 20.4, 22.0, 19.6 | 71.0, 72.0 |

- **At the same number of draws the two are level.** What v0.9.1 gains at 50% is the setting itself: v0.9.0 lost it when the title set up the world's LOD (`95f17e2`), so its file said 50% and it drew 100%. Compare builds at 100%, or by draws a frame.
- **The 100% runs came after the others, not in turn with them,** and v0.9.0 was slower that evening than in the afternoon (22.9 to 23.5). A gap of 3% either way is not ruled out.
- **Upstream's copier works here.** 87% of the batches took the shader (113,855 dispatched, 17,217 copied). Preparing a frame costs the CPU about 3 ms more than in v0.9.0 (12 against 9), cause not looked for. The card sets the pace, so it does not show in the fps.
- **No lost device** in the 11 runs of v0.9.1.
- **Starts: 3 of 28 stopped in the Intel driver** (v0.9.1, all runs of the day: 11 flyovers, 12 starts of both variants in turn, 5 more in turn with v0.9.0). Two were 0xc0000374, one of them at the known `igd12um64xe3.dll+0x10a178c`; the third an access violation at `+0x134bbba` on two threads at once, which Windows filed as 0xc0000409. v0.9.0 stopped once in 11 the same evening. A planned 20 against 20 was cut short at 5 and 5, all fine, so whether v0.9.1 stops more often is open.

### Starts that stop by themselves (23 December)

The 485 logged starts of all builds hold two different stops. Neither needs the overlap.

- **0x80000003 at image +0x31f50, 21 times, fixed.** All 21 have the same stack and registers. The title's render thread draws the loading screen while its main thread has not yet made the rings that transient memory comes from (made at +0xcc8170, called from the graphics init at +0xcba630). A setter of a global table then takes room in an empty ring at +0x31e30 and the title stops itself. That function now waits for the byte the title sets when the rings are made. Before: 5 of 55 starts. After: 0 of 49. In the final build 1 of 14 starts reached that state, waited 3.5 s and went on; the others did not wait. A first version waited at every bind and froze the loading screen for 3.5 s at each start.
- **0xc0000374 in the Intel driver, 10 times, open.** Always on a pipeline worker inside `CreateComputePipelineState`, almost always freeing at `igd12um64xe3.dll+0x10a178c`, in the seconds after the startup queue is filled. That is where the damage is found, not proof of where it is done. 4 of 83 starts with overlap from the start and 6 of 388 without: perhaps chance, but it is why the overlap now begins later. None in the 14 starts since, too few to tell. A second launch works.

### Preparing shaders on driver 32.0.101.9175 (25 December)

The owner of the PC installed 32.0.101.9175 in place of 9261 on 24 December, 22:20. On it, preparing all shaders with v0.9.2 stopped 4 times of 4 with "internal compiler error, abnormal program termination" and 0xC0000409, the last at 15744 of 25985. With fix 11 one full run from an empty cache went through: 25758 prepared, 227 skipped (containers without a program for this), no compiler error, 10.9 minutes with other work on the PC. That is one run. The cause was measured in the CoinTossa port: programs that write nothing but ask their quad before a kill failed in 135 of 400 fresh tries, colour programs in 0 of 160, and the fixed form in 0 of 748. The driver keeps results per program name, so a second try under the same name proves nothing. Not checked: the picture of the shadows in the game against the old form.

### v0.9.2 against v0.9.1 (24 December)

Same flyover, builds in turn, on charger power. No difference beyond the noise.

| Setup | v0.9.2, fps | v0.9.1, fps |
| --- | --- | --- |
| Frame generation off | 25.2, 25.3, 24.9 | 25.2, 25.6, 25.1 |
| 4x, shown | 82.7, 82.1 | 82.7, 82.0 |
| 6x, shown | 120.1, 121.0 | 116.9, 120.6 |

- **Starts:** 1 of 27 stopped with v0.9.2 and 0 of 21 with v0.9.1 (0xc0000409 at the known `igd12um64xe3.dll+0x1083d28`). Too few to tell the versions apart.
- **Chapter 1 cutscene:** 2 of 2 runs played on without a GPU hang.
- Not tested: v0.9.2's controller features and the benchmark download in the launcher.

### XeSS frame generation at 5x and 6x (23 December)

An experiment, in the release v0.9.1-arc.1 (tag `v0.9.1-arc.1`). Intel's licence forbids modifying the library, also while it runs. No Intel file is changed or shipped. The idea and the first reverse engineering are FakeMichau's (dlssg-to-xefg). The addresses are of `libxess_fg.dll` 1.3.1 and the driver's `igxess_fg.dll` 1.3.3.93.

- **Where 4x comes from.** On Arc, `libxess_fg.dll` hands the work to `igxess_fg.dll` from the driver. In both, one function gives the most generated frames, `max(3, override)`, and the library's settings hold that override with a flag (flag at +0x188 and count at +0x18C in the driver's, +0x168 and +0x16C in ours). No registry value or variable was found that sets them. `MaxInterpolatedFrames` in its strings is only a telemetry field.
- **What the experiment does.** It makes a context once, which loads the driver's library, sets flag and count in both libraries' memory, and makes the context again, because resources are sized by the limit when it is made. No file and no code changes. It finds the functions by their bytes, and an unknown build stays at 4x.
- **F10 switches live** between 2x and 6x (6, 5, 6, 4, 3, 2 and back up to 6, all accepted), if the game started above 4x. A game started at 4x or less needs a restart for 5x and 6x.

VIrage's Downtown 1 as above, sharp textures and 16x filtering, one build, order 2-4-6-6-4-2:

| Rate | Pictures shown a second | Title fps | ms a title frame | Time between presents, 95th and 99th percentile |
| --- | --- | --- | --- | --- |
| 2x | 40.7, 41.8 | 20.3, 20.9 | 49.2, 47.9 | 55 and 63 ms |
| 4x | 74.9, 75.7 | 18.7, 18.9 | 53.4, 52.8 | 28 and 31 ms |
| 6x | 107.3, 106.7 | 17.9, 17.8 | 55.9, 56.2 | 11 and 16 ms |

- **Cost.** 6x takes about 5% of the title's fps against 4x and about 13% against 2x.
- **Input delay was not measured.** The title frame, which it follows, is about 3 ms longer than at 4x and 7 ms longer than at 2x. Artifacts were not judged.
- **Chapter 1's opening cutscene:** 2 of 2 runs of 200 s at 6x, no errors, no lost device.
- **Start failures.** One 2x run, where the limit is not touched, stopped while loading in the driver (0xc0000409, `igd12um64xe3.dll+0x1083d28`). One 6x run stopped 2 s after its start with 0x80000003 in the title (image +0x31f50). Three logs from before this experiment have the same address. So builds with fix 9 have that stop too, unlike the runs above.

## Dead ends

- **Video memory as the crash cause.** The 128 MB figure was wrong and worth fixing, but `--stream-budget 4096` crashed at the same place.
- **Async compute off** (`LARP_ASYNC_COMPUTE=0`): same crash.
- **Ray tracing off** (`LARP_RT=off`): same hang. In vodka this still dispatches the ray queries, against an empty top level. It is not the same as `LARP_RT=0` in larp-on-arc, whose working preset for this GPU misled us here.
- **16-lane ray queries.** Intel's ray units take 8 or 16 lanes, and larp-on-arc ships 16-lane replacements, so all 64 shaders were converted. It still hung. The missing guard was the cause, and 32 lanes work. This avoided an `intel/` shader folder in the build, the loader, the packager and the updater.
- **Skipping single programs** (`LARP_SKIP_PIPELINES`). Useful to tell the hang from the page fault, misleading about blame: skipping `741447eb077ae6d3` moved the hang to its neighbour, because the programs run in parallel. One suspect alone (`3592426e3e9142d8`) settled it.
- **`LARP_GUARD_RT_DISPATCH=1`** and **`LARP_ALIAS_TILED=0`**: no change.
- **A GPU timeout (TDR).** No event in the Windows log, so not supported.
- **16-bit depth as 32-bit** (larp-on-arc's fix for a similar B580 fault). Was next in line until the disassembly of `bad01f53f53248e5` showed the unsized constants. Not ported, not needed here.
- **`LARP_PROMOTE_BINDINGS=0` looked like a full fix and was not one.** It sat at a steady 30 fps for 240 s with 1 draw a frame: a loading screen, rebuilding 88,000 pipelines. A live process is not a running game. Check draws per frame.
- **The constants rule in `shader_cache.rs`.** That file is hashed into every translation key, so it would have made every user translate again. It moved to `pipeline.rs`.
- **Dropping three of the four safeguards** for a smaller change: see N_SOAK.
- **Shared command allocators** (`LARP_ALLOCATOR_PER_LIST=0`, +16% on larp-on-arc's A750, which has had them in vodka from the start). Two runs of 300 s each, alternating: no gain at equal draws (63 and 69 ms shared, 64 to 65 and 69 ms per list), and one of the two shared runs lost the device. One loss in two runs is a warning and not proof that sharing caused it. One allocator per list stays.
- **The 23 compute replacements that larp-on-arc has and vodka does not** (hair and light shadow masks, `CS_Gather_Classified`, ray bin offsets, light clustering and others). On larp-on-arc's A580 they were worth a lot, with `0a5ecfee6b79e13b` alone at 14.8 ms a frame. All 23 compile and 22 are used here. Not ported, for two reasons:
  - **Nothing to gain.** With vodka's own translations the 23 take 1.8 to 1.9 of about 80 ms of GPU time a frame, and `0a5ecfee6b79e13b` takes 0.1 to 0.2 ms. With the replacements they took 1.5 ms in the one full-length run.
  - **A hang.** One of three runs of 300 s lost the device 2 minutes after its start (0x887A0006, no crash recording, so the shader is not known). Runs without them, before and between these, lost none in more than 3 hours.
  - Its 4 mesh replacements were not tried: `retired_shaders.rs` already lists them for exploding plants.
- **XeLL at the start of the game's tick, for less input delay.** XeLL's wait and simulation markers were moved from the present to the tick, with Reflex's frame numbers. It works, and XeLL still waits 0.1 ms a frame. Its own frame reports show why: XeLL only empties the card's queue, and that is already empty, since each present follows its submission at once. The delay is in the title's pipeline. Tick, render thread and submission take about a frame each. From the start of a tick to its present took 2.56 and 2.63 frames with the new place (172 ms and 235 ms) and 2.59 with the old (205 ms). The differences in ms follow the scenes' frame rates. Runs of 270 s, unmatched scenes, one old run left out because its meter lost count. It stays on because it costs nothing: 40 minutes of movement gave 0 errors and the FINAL run's frame times at equal draws (44 against 44 ms, 52 and 51, 58 and 57, 65 and 63). `LARP_XELL_TICKS=0` puts the wait back at the present. larp-on-arc measured no gain from XeLL on an A750 either. XeLL also wants ids without gaps and refuses the few the loading screen leaves.
- **The 2-hour run as final proof.** It barely moved, its picture was never looked at, and the picture was white.
- **Sharing the alias pool's copies** (`LARP_ALIAS_SHARE=1`): 330 MB less memory, no fps.
- **One copy of uploads on shared memory** (a port of a single-copy path from another fork). It never became active here and was taken out. Copies cost only 0.4 ms and 1.6 MB a frame, so there is little to win.
- **All of the title's quality settings on low**: 2 to 5%.
- **XeLL boost.** Intel's header says of `bLowLatencyBoost` that boost is not supported as of now. Not tried.

## Traps in testing

- The title fails a startup assert at about 8 s in some runs, before any GPU work. It is unrelated. Run again.
- The relay path reported a removal without naming programs. `log_removal_context` now does. Intel reports the fault address in 48 bits, so it is sign-extended before it is compared.
- A first run after fix 2 compiles about 40,000 pipelines (13 minutes here). It looks like a hang.
- Crash recording (`LARP_D3D12_DRED=1`) costs time. Measure without it.
- Compiling on the same PC during a run takes its memory and cores. Do not score such a run.
- The portable package holds no D3D12, SDL3, XeSS or FSR files. Run it over a copy of an installation, or device creation fails with `0x887E0003`.
- `shipped_replacements` fails on a checkout with `core.autocrlf=true`, because `.views` and the other text files get CRLF. With LF all five pins pass.
- `LARP_INPUT_SCRIPT` drives the game without its window in front, and `LARP_CAPTURE` saves frames at powers of two. Together they work with nobody at the PC.
- An empty profile stops at the first-run screens (brightness, terms), so a scripted run never reaches the world. Use a copy of a data folder with saves.
- Standing still at the spawn point proves little. #4114 passed 5 such runs and then hung every time in the Chapter 1 cutscene, which has slow and fast cuts. Run a save that starts with it too.
- On v0.8.1 a plain `LARP_CAPTURE` saved black pictures while the screen was normal. The cause is not known. `LARP_CAPTURE_WORLD=1` works.
- `LARP_CARD_TIMES` about doubles the frame time here. Use it to compare passes, never for fps.
- This branch changes the translator and shaders, so the release script stops at the embedded manifest and the shader pack hash. Package with `-SkipManifestCheck` (the build script had this switch until the engine was replaced), and pin the branch's own `SHADER_PACK_SHA256` in `pcsetup.rs`.
- A local release build carries the builder's Cargo folder, and with it the Windows user name, in both programs. Build with `CARGO_HOME` set to a junction outside the user folder, and search both programs for the name before publishing.
- `XeLL sleep failed (said once) code=-4` came once in each of two runs, with no visible effect.

## Cache impact

- Fix 1 changes 22 replacement shaders on every vendor. Their pipelines are built again.
- Fix 2 changes no key. Affected Intel programs use another translation and new pipelines.
- Fix 6 edits translator sources. Intel translates again once. The output for other vendors does not change, but the embedded digest tables name the old sources and are ignored until they are measured again, so **a release without new tables makes every user translate again once**.
- Fix 11 names its switch in every Intel translation, so Intel translates everything once again, also when the switch is changed. No other vendor's key names it. The translator's source pin moved.
- `v072_cache_compat` pins: three source pins and the 22 `.dxil` digests moved on purpose. No other shipped shader changed.

## Open

- **A rare hang.** Three different changes each lost the device once, the same way: shared allocators (1 of 2 runs), the 23 compute replacements (1 of 3) and `LARP_RT=off` (1 of 2). A queue that stops for about 9 s, 0x887A0006, about 2 minutes into the world, no crash recording. Runs of the unchanged build lost none in about 4 hours, but one of the v0.9.0 runs above did. Windows files that one and both at `LARP_LIST_CUT=512` under the same name, `HWS_DX12COMPUTE_PAGEFAULT` (0x141), so 512 probably makes the same fault more likely. Either each change causes it, or a rare hang that they make more likely. At 512 the fault is in the driver's own memory (see `LARP_LIST_CUT=512` above). No hang at 256 has been caught with `LARP_D3D12_DRED=hw` yet, so that it is the same fault is not proven.
- **A crash in the driver at start.** The unchanged build stopped 2 times in about 33 starts (18 and 19 December): heap corruption (0xc0000374) inside the Intel driver about 7 s after launch, with 8 pipeline workers busy on a full cache and about 20 GB of RAM free. Symbolized: `ID3D12Device::CreateComputePipelineState` from `compiler_guard::create_inner`, the fresh create in `blobs.rs` with no stored blob. Perhaps a driver race between threads. Fewer workers do not stop it: with `LARP_PRELOAD_THREADS=4` (4 workers, as the log confirms) it came once in 31 starts at the same place, with the same time to the world. A second launch works. It came once more on v0.8.1 (19 December), with the normal number of workers.
- **Other Intel forks on this PC (18 and 19 December).** All with the same settings and spot (Series S, 1080p, ray tracing on, XeSS Quality, frame generation 2x):

  | Build | Title fps | ms a frame at 7–10k draws |
  | --- | --- | --- |
  | This branch | 14.3–16.6 | 75–89 |
  | larp-on-arc `testing` (46ec2e8) with local B390 changes, warmed cache | 7.6–8.0 | 127–132 |
  | battlemage-unified v0.5.0-test | 7.5–7.7 | about 130, darker, 128 MB read as the card's memory |

  cnf-larp-arc-b580 v4.1 stopped the title at start (a breakpoint in system init) in all 6 runs. larp-on-arc `upstream-chase` (03671dc) and a fresh `testing` never reached the world: each pipeline takes seconds here, and without `LARP_SKIP_MENU_HOLD=1` it waits at the menu for all of about 82,000 known pipelines. All built from source. Nothing was taken.
- **Upscaler mode on this PC (19 December).** Frame generation 2x, two runs each, ms a frame at 4–7k and 7–10k draws: Quality 59 and 80, Balanced 59 and 77, Performance 55 and 73, Performance with draw scale 70% 51 and 73, and crowd and traffic at 65% gave nothing. Performance is a little softer on trees in matched world-entry frames. The user's settings moved to Performance. Draw scale 40% against 100% on Performance, two runs each: 18.1 and 18.5 title fps against 18.0 and 18.9, with only 5–10% fewer draws. The card's work per pixel sets the pace here, not the draws, so draw distance stays at 100%. One of the 100% runs lost the device (0x887A0006) a minute into the world: the rare hang above, with default settings.
- **Memory on this PC (shared memory, 32 GB).** Over 39 samples in the world: the process's working set 18.7 GB on average (20.0 GB at most), the card's use 8.5 GB (9.5 GB), PC memory free 1–2 GB. The card's use is not in the working set: together they are about 27 GB, which with Windows and other programs fills the 32 GB. The budget Windows gives the card is 17.6 GB of the same memory, so the card is far from its own limit. The PC's memory runs out first.
- **Flicker on shadows and leaves while the camera moves.** Not explained. The ray-traced shadow tracers run at 32 lanes and live quads are on for Intel, so the two known Intel causes do not apply. Scoring captures failed: the orbit camera's parallax defeats alignment, and captures hold only title frames, never generated ones. The strongest guess is frame generation at a base of about 15 fps. Turning it off in F10 would tell.
- Fix 6 was judged on different camera angles, not on a matched pair of frames. Motion was not inspected.
- Tested on one GPU and one driver. Arc A and B cards, Meteor Lake, NVIDIA and AMD were not run with these changes.
- Which of the safeguards in row 4 is needed is unknown. One allocator per list looks needed: see the shared allocators above.
- The driver fault behind row 3 is worked around, not understood.
- **Upstream pull requests worth a test here (read on 20 December).** Upstream's `main` was still v0.8.1.

  | PR | Why here | Catch |
  | --- | --- | --- |
  | #4114 by JonasGMorsch | XeSS frame generation on its own compute queue. +4.3% on an RX 6800 | Tested, see below: hangs the GPU on Arc, not taken |
  | #4386 by justlacia | Sun shadow tiles are read through a float view of a uint list. A candidate for the shadow flicker | Not tested in a game by its author. Two shaders change |
  | #4585 by VGLALALA | Softer texture bias with an upscaler, against shimmer on fine patterns. A candidate for the leaves | A little less sharp |
  | #4580 by VGLALALA | Divides motion blur by the frame generation count, against doubled trails | Conflicts in 1 file |
  | #4596 by VGLALALA | XeSS gets the title's reactive mask (less ghosting) and sharpening | Taken. Only the sharpening does anything here |
- **#4114 and #4596 on this PC (20 December).** One test build, XeSS Performance, frame generation 2x, standing at the spawn point, 185 s a run, three runs each in mixed order. Milliseconds a frame at 4,000 to 7,000 draws:

  | Setup | Runs | Average |
  | --- | --- | --- |
  | Both off | 54.9, 54.9, 54.6 | 54.8 |
  | #4114, changed for Arc | 53.6, 52.7, 52.4 | 52.9 (3.5% less) |
  | #4596 | 54.6, 54.6, 52.6 | 53.9 (within the noise) |

  - **#4114 as it is loses the device** (0x887A0005, invalid call) at the first generated frame, in 4 of 4 runs that got there. On Arc `libxess_fg.dll` hands the work to the driver's own copy, `igxess_fg.dll` (1.3.3.93 here, time stamp `0x6a82bcea`, image size `0x1184000`). Its lists are made at other places, so they stay direct lists and go to a compute queue.
  - Making the list of `0x1b39f8` and the allocators of `0x1b38f2` in the driver's copy compute ones gets past that: 5 runs at the spawn point with no errors, and one pair in daylight at 7,000 to 10,000 draws with 65.9 ms against 69.3.
  - **It still hangs the GPU, so it was not taken.** In the opening cutscene of Chapter 1 the device was lost (0x887A0006) in 5 of 5 runs, each about 2 minutes after the world appeared, 4 with a queue of its own and 1 with the shared one (`LARP_XEFG_QUEUE=host`). Without it, 4 of 4 runs of the same save played on to the end of the test. Crash recording shows a page fault outside every allocation, in the middle of a title list (245 of 1,315 commands done). The same hang came with 4x in a hand-played session, 45 s after the world appeared. A queue of normal priority instead of high still hung (1 of 1). Making the graphics queue wait right after each present, so that the two never overlap, did not hang (1 run), but the frame time was then the same as without #4114. So the hang needs the overlap that the gain comes from. Why the overlap hangs is not known.
  - **#4596's mask never runs here.** The title gave XeSS no reactive mask in any of 28,400 dispatches with movement, nor in about 5,000 in each cutscene run. What is left is the sharpening, at no measurable cost: both cutscene runs and 25 minutes of movement gave no errors. It looked sharper, but at another time of day than the control, so that is not a matched comparison.

## Credit

Rows 1, 3, 4, 5 and 6 were found by others and ported by way of larp-on-arc: MaxiMaster3557 (cnf-larp-arc-b580), emil-011 (larp #1156), Lima Stanier, lezmox, DanteP (#2246) and Darner. Rows 2, 7 and 8 were found here. The override behind 5x and 6x frame generation was found by FakeMichau (dlssg-to-xefg, GPL-3.0).
