# Hustler on an NVIDIA card behind a cable

How this engine came to run well on an RTX 5070 Ti (16 GB) in an enclosure, 27 and 28 December 2026: beside a handheld with an Intel Arc B390, over PCIe
4.0 x4, with a screen of 3840x2160 on the card. What is done now and why is in [PC_RENDER.md](PC_RENDER.md) ("Memory", "DLSS", "Panels"); this is how it was
found, what each step gained and cost, and what turned out to be wrong. The same for the Arc is in [INTEL_ARC.md](INTEL_ARC.md).

Driver 621.47. Nothing here was tried with another NVIDIA card, with one inside a PC, or with AMD.

## What each step gained and cost

The same start and the same settings each time (a character sits on a bench at a street; low lighting, Temporal anti-aliasing off), frames a second, two runs
where there are two numbers:

| | before | A: the slow cable | B: NVIDIA's options | C: faster and steadier |
|---|---|---|---|---|
| 3840x2160, DLSS Performance, Reflex on | 19.1 / 19.6 | 36.2 / 36.3 | 36.2 (and 29.2, see "The slow starts") | 42.8 / 43.5 |
| the same, Reflex off | 19.2 | 38.9 | 39.4 | 45.6 |
| 2560x1440, DLSS Ultra Performance, Reflex off | 19.4 | 42.1 | 42.4 | 47.8 |
| **gain in frames a second** | | **+17 to +23** | **0** with the options off (what they cost: below) | **+6 to +7** |
| lost cards | now and then, 24 of 26 at one setting | none | none | none |
| **picture gained** | | nothing | Ray Reconstruction, DLSS 5, sharpening, full and raw reflections, the presets of DLSS, Frame Warp | nothing |
| **picture lost** | | thin lines under bare legs in single frames, in some runs ("The hanging lines") | the same; the panel in stripes now and then | **nothing: both are mended** |

Compared by eye on the same views: textures, light, signs and colours are alike in all four. The table is of quick builds. The finished builds of B (with the
panel mended) and C, two runs each in turn (frames a second from 52 seconds after the start, long frames from 60):

| | B | C | |
|---|---|---|---|
| 3840x2160, DLSS Performance, Reflex on | 36.4 / 36.1 | 43.0 / 42.6 | +18 % |
| the same, Reflex off | 37.7 / 38.3 | 45.8 / 44.3 | +18 % |
| 2560x1440, DLSS Ultra Performance, Reflex off | 41.0 / 41.6 | 47.5 / 48.2 | +16 % |
| the longest frame of five seconds, in the middle | 34 to 41 ms | 30 to 35 ms | |
| the longest of all | 36 to 44 ms | 38 to 52 ms | no better |

## The cable

**What was seen.** 17 frames a second at any resolution, the card half idle and every core of the processor busy. It looked like a slow processor.

**What it is.** A processor writes this card's memory at 0.76 to 0.78 GiB a second, with one thread as with eight (its own memory: 18 to 48), and waits
meanwhile. The card itself fetches from the PC's memory at 3.1 and writes back at 3.5. A frame had 32 MiB for the card, 28 of them the same as the
frame before. (`bus_cost` among the tests measures it.)

| What was changed | 3840x2160, DLSS Performance |
|---|---|
| nothing | 17.6 |
| the card fetches what the processor wrote, and only what changed (`carried.rs`) | 33 to 34 |
| what the processor reads comes back on a queue of its own (`Ferry`) | 36.4 to 37.9, without Reflex 39.1 to 40.2 |
| the panel's texels lie on the card, and buffers both sides write go from a copy there (`Twins`) | without Reflex 40.3 to 45.3 |

**How the last one was found.** Times of passes did not show it: they were all as they should be. What did was one frame on one clock, with the marks of
the graphics queue, of the queue for copies and of the processor side by side: the graphics queue stood still for 6.5 ms of a frame of 26 while its lists
lay there. `LARP_PC_RENDER_TIMES=1` says since then how long it stands still, and in front of which lists.

## The lost card

**What was seen.** The card was lost some ten seconds after the world appeared (0x887A0006, in Windows' log an MMU fault, always at the same instruction).
At 2560x1440 with DLSS Performance in 24 of 26 runs, elsewhere now and then.

**What it was.** The memory the frame rate's panel is uploaded from. In whole pieces of 2 MiB it has not come again (0 of more than 60 runs). Why the
driver minds small ones is not known.

**What it was not.** Each of these was believed for a while, and the card was lost all the same:

* small writes by the processor beside the copies (that was a mistake too, and is mended);
* copies on the graphics queue's back: a queue of their own, waiting until they had landed, looking at blocks again;
* leaving out pages that did not change;
* memory given back too early (3 of 3 lost with none given back), or used too soon after it was made;
* DLSS 5, which was on in some of the runs.

Two runs without a loss had been taken for the cure once, and seven another time. It took a setting that lost the card nearly always, and six runs for each change.

## The slow starts

About one start in ninety (4 of 357) stayed at 29 frames a second instead of 36 until the game was closed. The engine wants the card's memory and ordinary
memory for the frames at neighbouring addresses. It asked for the one and then for the other, up to 14 times, and the game's threads took the place
between; then it used ordinary memory for all, which the card reads over the cable. Stage C reserves both at once (`Holes`): 10 of 10 starts at the
first try. Windows and the driver were suspected first, and had nothing to do with it.

## The hanging lines

**What was seen.** From the hair of bare legs thin lines hung straight down to the ground, for one frame. In stage A, B and C alike.

**How often.** It depended on the run, and nothing in the logs told the two kinds of runs apart. In most there was none in 12,000 frames. In one there were
60 in 12,413, over all of its 330 seconds.

**What it was.** The driver, not the cable. It watches which root constants stay the same, makes a version of the program with them built in, and picks
that version for draws with others. The program that draws the strands gets four such words: which person's hair, and how much of it. With a stale one it
reads another person's points. (Stage A did not bring it about. It made the game fast enough to be looked at for long.)

**How it was found.**

1. The stripes of the panel had been stale constants ("Panels" in PC_RENDER.md). With `SetBackgroundProcessingMode` at `DISABLE_PROFILING_BY_SYSTEM`
   they were gone.
2. So the same call was used the other way round: `ALLOW_INTRUSIVE_MEASUREMENTS`, and every 300 frames what was learnt is thrown away. Now the lines came in
   about every second run, within 90 seconds in the middle, and then stayed for good. After two days without a way to bring them about this was it.
3. While they stayed, the programs that draw were left out in turn, 24 at a time, then one by one: of 774 two pairs were needed for the lines, the one that
   draws strands of hair and the one that lays them over the picture.
4. The words of draws in memory in place of root constants: gone.

| With the driver's full measuring | frames with lines |
|---|---|
| root constants, 8 minutes | 16,755 of 16,895 |
| all words in memory, 8 minutes | 0 of 16,430 |
| the finished build with `LARP_PC_RENDER_STALE=0` | 3,454 of 3,455 |
| the finished build | 0 of 10,436 |

**What it was not:**

* *a promise of ours the driver relied on* (that the words behind a view stay as they are). Without the promise: 0 of 2,080 in the first run, and lines in
  each of the next three. One run says nothing here;
* *the three tables of people's hair* (colours and widths) that the game fills each frame in one place, though the card has not copied the last ones yet
  (923 of 923 times). Vodka Continued mended them in the engine before this one (b6f2bd9c, 31c12b6f). Taking them as they are when the copy is recorded
  seemed to be the cure: 60 lines without it, 0 of 12,394 with it. In the next run there were none either way. Then the tables were watched by three
  threads for 30 seconds: 7 million looks, and never anything but the same bytes;
* a buffer the processor writes again while the card still reads it: 0 of 20,711 large writes came too early;
* the card being late: 30 ms, or 0 to 40 ms in turn, brought none (0 of 7,981);
* more traffic on the cable, or lasting data that is fetched late over it.

**How to look for such a thing.** Pictures of the screen, seven a second, were too few: the engine copied a piece of each finished frame back and searched
it for straight lines. Leaving out a dispatch in turn ends the game sooner or later; draws can go.

## Dead ends

| Tried | What came of it |
|---|---|
| constants stay in the PC's memory, and the card reads them there | 30.3 instead of 40.2 frames a second |
| the engine's main thread is kept on fast cores | 38.1 against 37.9: nothing |
| recording takes 0.7 to 1 ms less (22 patches of Vodka Continued) | nothing here (40.5 and 40.3), since the card and its cable decide the frame. Kept: it may help where the processor does |
| more threads that read the game's files, and a higher rank for those somebody waits for (Darner) | nothing in a walk (42.0 and 42.5, the longest frame of five seconds 33 and 34 ms). Kept, for a processor that is full |
| Reflex by its own markers, or with boost | 41.7 and 39.9 against 40.5 and 41.9: nothing. Left as it was |
| processor boost off | no cause here. On the Arc boost takes watts from the card, but behind a cable the processor is at its limit of 35 W and wants it |
| another resolution | 848x480 was hardly faster than 1920x1080 as long as the cable decided |
| structures for rays tried again as updates, rows by a compute program (read in hustler-amd's notes) | its authors gained nothing by them; not built |

## What the options cost

2560x1440 with DLSS Performance, from 37.5 frames a second, two runs each:

| Option | Frames a second |
|---|---|
| Ray Reconstruction | -1.3 |
| the same with full reflections | -2 |
| the same with raw reflections | -2 |
| DLSS 5 | -3 |
| DLSS 5 with Ray Reconstruction | -4.5 |
| sharpening after the upscaler (either kind), presets K and L | nothing |
| Frame Warp (3840x2160) | nothing |
| **Reflex on (3840x2160)** | **about -10 %** (40.2 to 41.9 against 44.7 to 46.0): a choice between delay and frame rate |

## The picture

* **Jagged edges with every upscaler** where Temporal anti-aliasing is off in the settings (`taa = 0`): they want the engine's own shake of the camera.
* **The interface at 3840x2160** is one picture with the world there. DLSS frame generation, DLSS 5 and Frame Warp want it apart, so it is taken apart when
  one of them is on at the start. Frame Warp turned on later waits for the next start.
* **DLSS 5** needs an RTX 50 and DLSS as the upscaler.

## Preparing the shaders

The engine had switched the driver's own cache off while Windows kept 4 KB for it, so every start compiled anew. Mended, 100,861 pipelines take 4.4 to 5.5
minutes. (The launcher's guess says 30.) The mending of the hanging lines makes every pipeline that draws compile once more on NVIDIA's cards: 14.7 minutes for
99,909 of them. (On the Arc 93,672 took 16.3.) The launcher counts pipelines, and the heavy ones come first, so its guess can say over an hour. Two cards in one PC had one folder for what is prepared and overwrote each other's: each has its own now.

## Not known

* How fast vodka 0.9.2 with its old engine is here at the same place: it was never measured beside this.
* Hours of play, busy places, HDR, XeSS frame generation on this card, frame generation of 5x and 6x, RTX 20 to 40.
* How much sooner a picture shows with Frame Warp.

## Against EngineHook, on the flight of its own benchmark

30 December, track "EngineHook Avenue" (1.8 km at 15:00, the second pass of 60 s), RTX 5070 Ti, Series X, no cap. EngineHook 3.2.0 and the fork of shrddr with DLSS.
Lows are the mean of the slowest 1 % of the frames in both.

| | Picture | Runs | Average fps | 1 % low |
|---|---|---|---|---|
| VODKA | 1440p from 960p, DLSS, no frame generation | 2 | 35.6, 35.2 | 22.3, 20.4 |
| EngineHook | 1440p from 960p, the game's upscaler, no frame generation | 2 | 32.7, 33.5 | 24.1, 24.2 |
| EngineHook (shrddr) | 1440p from 960p, DLSS, frame generation on (frames of the game) | 2 | 29.5, 30.3 | 17.6, 17.4 |
| VODKA | 4K from 1080p, DLSS, no frame generation | 3 | 35.1, 34.9, 35.5 | 19.5, 20.3, 20.6 |

* **VODKA has some 7 % more on average, EngineHook the steadier frames** (1 % low some 13 % higher). Different upscalers, and the traffic differs in each run.
* **Both wait for the processor:** VODKA is as fast at 4K as at 1440p; EngineHook found the card the limit in 0 to 1 % of the frames.
* **Not compared: DLSS without frame generation in the fork.** Every DLSS run of it had frame generation on.
* **Left out:** the fork's 4K run (28.4 fps: shaders compiled during 514 of 1,702 frames), one with a pause of 711 ms (31.8), one during a build on the same PC (28.5).
* The weather is "sunny" with VIrage and "am_clear" in EngineHook; the pictures were not compared.
