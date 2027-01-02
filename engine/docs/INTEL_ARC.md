# Hustler on an Intel Arc

How d137 came to run on an Arc B390 (Xe3, within the processor, 32 GB shared with it), 24 and 25 December 2026. What is done now and why is in
[PC_RENDER.md](PC_RENDER.md), "Intel's cards"; this is how it was found, what it measured, and what turned out to be wrong.

Driver: 32.0.101.9175. Nothing here was tried with another driver or another Arc card.

## Lost cards: the memory of lists

**What was seen.** Once in play, after some time, the card was lost (0x887A0005, 0x887A0006 at a present; Windows filed it as a page fault). With the
recorder of lost cards (`LARP_D3D12_DRED=1`) the address was each time one of the driver's own, at the end of a block of 64 KiB (`...f000`).

**How to have it in a minute.** `LARP_PC_RENDER_CUT` says how long a list gets. At 256, the value in use, a loss is rare. At 512 it came after 166 and
233 seconds, at 700 and 1024 while the world is entered, at 38 to 60 seconds.

**What it is.** The driver keeps memory for each list, and what meshes and dispatches are given goes into pieces of 4, 8, 16, 32, 64 and 128 KiB, in
steps of 64 bytes. With 1024 the card stopped at the 95th to 98th draw of a list, which is where the third piece begins (12,288 bytes). So a list whose
memory grows while the card is at work can have the card read what is not there yet. A list keeps its memory when it begins anew.

| Run | Lists | Lost? |
|---|---|---|
| seven runs | 1024, as before | all, after 46 to 54 s |
| one run | 700, as before | after 58 s |
| one run | 256, each with 460 dispatches with data of their own in front | after 60 s |
| one run | 256, each with 260 empty dispatches in front | no, 86 s |
| one run | 1024, each filled once when it was made, in play | after 38 s, as 300 were made |
| four runs | 1024, all made and filled once at the start | no: 85, 91, 240 and 600 s |

The third row and the last two say that it is the growing, not how long a list is, and that it must be over before the card has work.

**What is not proven.** The one loss in play, at 256, never came again by itself, so that it had this cause is a conclusion, not an observation.

**What it is not:**

* *A mesh pipeline that stays set behind its draws* (vodka's `LARP_MESH_REST`). It did not help, cost frames, and the picture was
  seen to flicker while it was on (by eye; comparing pictures did not show it).
* *Lists for ray structures that are too long.* Ten times their work was fine for 241 s. They are counted and cut now all the same, so that they stay
  within what was filled.
* *The memory for commands.* That is the row with the empty dispatches.

**Longer lists gain nothing.** 256 against 1024, in turn: 26.5 and 24.4 frames a second against 26.4 and 24.4. Shorter ones cost: 128 about 8 %, 64
about 15 %. (The PC was in use beside it.)

**How many lists.** It takes more of them the shorter they are: with 256, 834 for the graphics queue were the most seen (a cutscene), and never more than
640 for the others. The first try made 600 ahead for the graphics queue, sized with lists of 1024, and 202 more were made in 28 minutes of play. That run
was fine, but it is what must not be, so it is 1,200 now. The log says how many there are ("lists made"): 1200+640, and more means too few ahead.

## Freezes of seconds

Pipelines with the quad mask (what fades in or out) were prepared only for what had been drawn with, and the mark "all is prepared" did not notice when
more was drawn with. 1,914 were missing and each was compiled in play: 3 to 4 seconds. They are looked for again now. What the engine makes only in one
place of the world still costs a pause the first time (2.2 s for two programs, seen once); then it is on the list for the next start. Seven at once
made it 25 s, and Windows took the game for dead. They are compiled side by side now: 8 s, with a word on the screen (`PC_RENDER.md`, "Pipelines before play").

## The picture

* **Shadows in stripes.** Hand-written lighting programs of vodka since 0.8 pack a tile's column in nine bits, d137's translator read eight. The
  translator knows both now (`emit/by_hash/wide_tiles.rs`). A pack made before that has to be made anew.
* **Blocks, and sky through walls.** Depth barriers that say exactly what is done cost 4 us a pair, one for anything by anybody 0.2. Taking the cheap one
  gave some 2 frames a second and broke the picture. The numbers measured with it are void, and it was taken out.

Look at pictures while the camera moves before believing a number: both faults were there in runs that did not crash and measured well.

## The compiler

Intel's compiler ended the process by chance (`igc-default64.dll`, 0xc0000409) over pixel programs that write nothing and ask their quad before a kill:
135 of 400 tries, against 0 of 160 for programs with colour and 0 of 66 without the quad. It keeps what it made by the program's name, so a second try
under the same name says nothing. Changed programs: 748 of 748 were fine. Not the cause: Windows' own runtime, the number of threads, the size of the stack.

## How fast

VIrage's flight `vice-city-downtown-1`, 1920x1200, Series S, ray tracing, XeSS Performance, the same draws a frame (4,100), one after the other with vodka
0.9.2 on the same driver, on the charger:

| | Hustler | vodka 0.9.2 |
|---|---|---|
| no frame generation | 28.7 | 21.1 |
| frame generation 4x, shown | 90.3 | 68.7 |
| frame generation 6x, shown | 125.8 | 99.6 |

The first row is clean. In the others something else on the PC took 14 to 20 % of the processor. All were measured before the lists were made ahead.
On the ground, in play, it is about 17 to 23 frames a second.

vodka 0.9.2 itself died on this driver while it prepared its shaders, by the same fault of the compiler; it was measured with `LARP_NO_LIVE_QUADS=1`.

The first row could not be had again: later the same day the same build flew 24 to 25 there, against 21.9 to 22.7 of vodka 0.9.2. Why is not known. It
was not the clock of the card (2.2 GHz, its top, in all of them), nor memory in pieces after a day without a restart.

## In real play

From the log of the player's own play on 28 December (build aa1c7355, 1920x1200, Series S, XeSS Performance, their settings, no frame generation), lines of
2,000 draws a frame and more, one line about every five seconds. The aim is a steady 30; it is not reached:

| Draws a frame | Ray tracing On or Minimal (three starts, not told apart) | Ray tracing Off (one start) |
|---|---|---|
| 6,400 to 7,200 | 22.5 to 25.5, median 23.9 (14 lines) | 26.7 to 29.3, median 28.3 (4 lines) |
| 4,400 to 4,700 | 26.1 to 27.2, median 26.8 (13 lines) | 30.8 (1 line) |

* **The flight of the benchmark is too kind.** It has some 4,100 draws a frame; play had 4,400 in quiet places, 6,400 to 7,200 and more in busy streets.
* **Ray tracing off gives about 18 % in busy streets,** more than the 14 % of the nine places. Few lines, not the same road: an indication, no more.
* Frames are even (95 of 100 within some 4 to 6 ms of the middle one). Most of the slow ones wait for the card; the few of 100 ms and more come
  with textures being made.

The player's play on 29 December (test build 18f4ec84, 1920x1200, Series S, XeSS, lighting low, crowd and traffic 40 %, draw distance 50 %), in busy streets, a line about every
five seconds, 2,500 draws and more. All with generated frames, which cost 2 to 4 ms of each:

| Start | Drawn size | Ray tracing | Lines with 6,000 draws and more | Fitted over all lines of the start |
|---|---|---|---|---|
| 1 | 960x608 | Off | 41.5 ms (14 lines) | 21.6 ms + 2.8 ms for each 1,000 draws |
| 2 | 960x608 | Off | 39.8 ms (20 lines) | 22.4 ms + 2.5 ms for each 1,000 draws |
| 4 | 640x400 | On | 40.4 ms (8 lines) | 29.2 ms + 1.5 ms for each 1,000 draws (10 lines, a loose fit) |

* **In streets the draws decide, not the pixels.** At 7,000 draws some 18 of 40 ms go with their number. Neither ray tracing off nor a third of the size was enough for 30 there.
* **Refuted: that so many draws are empty, or that they take their arguments from the card's memory.** A recorded frame of 5,101 draws (Vice City, 29 December) has 3,452 mesh
  draws with such arguments, and 1,612 of these draw nothing: the card itself counted their groups to none. But a draw of nothing, with its program and root
  arguments changed, takes 0.06 us of the card's time (`draws_cost.rs`: 2,000 in a row, 16 small programs), some 0.1 ms for all of them. A draw with
  arguments from the card's memory costs no more than a direct one. Joining draws is no way either: of 2,710 that follow one of the same program and targets, 11 have the same arguments.
* So the milliseconds go with what the draws hold, not with their number as such. In that frame: 2,028 draws and 0.71 million triangles into the picture's
  targets, 1,307 draws and 0.89 million into one depth target alone. The card's time of both is in the next section: that depth target takes 1.5 ms.

**Refuted: that a benchmark is easier than play because its camera is high up.** 29 December, the three roads of "Busy Streets" by day, once as they were (4 m above the
camera of the play they were taken from) and once at that camera's height, about a truck's cab; one start, high, low, low, high on each road, 1920x1200, Series S, ray tracing, XeSS Performance, no frame generation:

| Road | High | Low | Draws, high | Draws, low |
|---|---|---|---|---|
| south | 29.3, 29.0 | 30.7, 30.0 | 5,290 to 6,015 on all three | 5,440 to 5,890 on all three |
| middle | 29.8, 29.7 | 30.1, 30.3 | | |
| north | 27.2, 27.4 | 29.2, 29.0 | | |

* From lower down the game is 1 to 2 fps *faster*: what is near hides what is behind it. The track has the low camera all the same, as it shows what a player sees. Flights from
  before cannot be compared with new ones.
* What is left between a benchmark and play in busy streets: play had frame generation on, which costs 2 to 4 ms of each frame, and 6,500 to 7,000 draws against some 5,700 here.
  The three roads have fewer people on them than the streets of the city's middle. (Not proven beyond that.)

## What lower settings give: the preset "Potato"

2 January 2027, north road of "Busy Streets" (some 6,700 draws), noon, world and camera standing still, 1920x1200, XeSS, no frame generation. All within one start of the game: the setting is switched
while it runs, 14 to 16 s each, and compared with Max FPS before and after it (33 to 35 ms). Two such windows differ by 0.3 to 0.7 ms without any change.

| Against Max FPS | ms a frame | fps |
|---|---|---|
| **Potato: Ultra Performance and 20% draw distance** | -6.6, -5.5; another road at night -6.0 | +7.0, +5.8; +6.6 |
| Ultra Performance alone | -3.1 | +2.4 |
| 20% draw distance alone | -3.3, -3.3 | +3.0, +3.2 |
| 30% draw distance alone | -2.7, -2.4 | +2.2, +2.2 |

* **Picture.** Near things are as before. Leaves and wires are blurred, and far signs have no writing, far trees and buildings less of everything. Signs beside the road and its markings stay readable.
* Since later that day Potato also has the 23 details of "Handheld" (below), which is no preset of its own any more: the player wants the lowest there is. The numbers here are without them.
* **Nothing beyond the noise** (-0.3 to +0.8 ms, one start each): global illumination, lighting, volumetrics and sky, all shadow options, parallax with tessellation, decals, skin, fur
  and hair, mirrors, particles and lens, ambient light, the ray tracing shadows, mesh detail of vehicles, trees, `bvh_quality`, variable rate shading, a coarser mip bias, and the other queues off.
  `small_cull_threshold` at 4 gave 0.6 ms once, then 0.1, 0.3 and -0.1. The other queues off: 0.65 once, then 0.05, 0.1 and 0.2.
* **Fewer people and cars** (25% and 10% in place of 40%, with the world running): nothing, +0.2 to +1.1 ms. It takes long until those already there are gone, so a drive through the city may differ.
* Ray tracing's lighting off gives 1.7 fps more by day ("Ray tracing by part"). It is not in the preset, as rooms look wrong without it.
* Not measured: driving, rooms, NVIDIA and AMD.

## Programs by EngineHook's translator

2 January 2027. NotThatLonely's vodka-arc130v (branch `b580-full`) makes 187 compute programs with the shader translator of EngineHook 3.2, for an Arc B580, from a list made on an AMD card. Of all the ideas of the other
Arc repositories tried here that day it is the only one that gives more than half a millisecond.

**How it was found.** All of that list, and then the 207 other compute programs of 0.01 ms and more on two roads of "Busy Streets" (but for hand-written ones), ran in the place of ours, by day and at night, with the card's own clock on. Ours
differ by 0.01 ms between two starts. Kept is what was quicker by more than that by day or at night, and slower in neither. Most were slower: the 207 together by 5.7 ms by day, `915ed81ea580a276` and `8bbcbda6008eaa37` by 1 ms each.

**Then each of the 37 left alone, by its picture:** one of them at a time for 8 s in a world that stands still, and each square of 20 pixels against all pictures without it. `5cf00dc39042edaf` (0.62 ms at night) was 0.05 ms quicker and **took the light of street lamps
away in tiles**; it is out, and it is why the whole list of arc130v must not be used here. No other showed anything, by day or night. Two that gained 0.08 ms together are out though their pictures were whole (`bad01f53f53248e5`, `2cc4c197ee29e291`): their idle lanes read group memory, which has cost cards before
(`idle_lds_reads.rs`).

Left were 34. The frame, with the engine changing between ours and these every 12 s in one start, 1920x1200, Max FPS, XeSS Performance, world standing still:

| | Ours | These | ms a frame, mean and spread of eight changes | fps |
|---|---|---|---|---|
| day, 6,600 draws | 34.3 ms | 33.0 ms | **-1.37** (-1.05 to -1.50) | +1.2 |
| night, 5,000 draws | 32.2 ms | 31.2 ms | **-1.01** (-0.85 to -1.10) | +1.0 |

* **In the pack are 31 of them.** Three more went after this, worth some 0.06 ms: `4fb416369fc50b6e` and `9f017d9011377efa` take a sampler that is not in the engine's list (`sampler_places.rs`), so their pipelines would be compiled anew in every run
  (only a real pack shows that, and the log names the first such program alone), and arc130v's tests keep `764ca63daec9c616` out as worse on a B580, without saying how.
* **Between starts this cannot be seen.** The number of draws differs by 600 from start to start (who drives by), which is worth more. The first try, eight starts in turn, gave -2.5 ms by day and nothing at night; both were wrong.
* **Picture: no loss found.** All 34 on and off in turn in six places: two highways, a street between towers by day and night, a house by day and night. In the house and the street by day no square of 20 pixels left the spread of the
  pictures without them by more than 6 of 255; on the highways and in the street at night cars and their lamps change the pictures of either kind by more, and those were compared by eye. Standing views alone, none in motion, no water and no fight.
* **Why they are quicker** was not looked into for each. Many are programs our translator writes without skips, with two lanes of the console in one of the card (`stripped_gone.rs`, and those with group memory); EngineHook's writes them for the 16 or 32 lanes the
  card has.
* **In the engine:** `render.pack`'s form `NARROW`, now with binding data of its own where it needs one (`hustler-pack`, `enginehook.rs`). Only cards with waves of 16 lanes take it; on NVIDIA and AMD nothing changes. **Shader cache:** the pack is made anew once, and on Intel
  the 31 programs are compiled anew.
* Not tried: pixel and mesh programs, the compute programs that do not run on these two roads, other Arc cards.

**The rest of what was tried that day.** The first two within one start, changing every 12 s; the others a start each on the card's clock:

| From | What | ms a frame |
|---|---|---|
| vodka-arc130v | our own dispatches for the ray structures overlap, as the title's do (`LARP_PC_RENDER_OVERLAP`) | **-0.36** (-0.12, -0.35, -0.50, -0.47): in |
| vodka-arc130v, Wave 4 | rows the processor never reads are not copied back | -0.07 (+0.27 to -0.23): nothing, there are some 6 such copies of 0.2 MB a frame |
| vodka-arc130v | nine programs for rays and light from other surfaces with 16 lanes | -0.1 on the card's clock, with 0.1 more elsewhere: nothing |
| vodka-arc130v | its general passes for narrow programs, 105 of ours | **+2.8** on the card's clock |

* `be6ce5d849d51127`, `e82463dae16a79ee` and `84eafa50504bc9ef`, which gain on a B580, take 0 to 0.16 ms here.
* Joined lists across the engine's splits, structures made to be traced fast and layouts carried from list to list were here already.
* arc-cointosser's newest (a queue of its own for uploads, marks for buffers) is for cards with memory of their own.
* PotatoDarner's options are all here; GenevaBlue's gains are the smaller picture and distances ("Potato" above).

## The preset "Handheld" is no faster than Max FPS here

PengVIn's Handheld (Panzanella, 868b0c8) lowers 24 options below Series S. The launcher had it as Max FPS with 23 of them (now they are in "Potato") (its grass distance, 0.5, would be *more* than the 0.4 that half the
draw distance gives). The north road of "Busy Streets", 29 December, 1920x1200, Series S, ray tracing, XeSS Performance, no frame generation, a start each, in turn:

| | Max FPS | Handheld |
|---|---|---|
| by day | 27.9, 29.0, 28.5 fps | 28.7, 28.3, 28.2 fps |
| at night | 28.9, 28.0, 28.1 | 27.3, 27.4 |

* **By day the same, at night 1 fps less.** All 23 were taken over (the log's "the engine's first ones"). On the card's own clock at night all that computes takes the same: 22.3 to 23.3 ms before,
  22.9 to 23.4 with them, and no program differs by more than 0.08 ms. What takes the 1 fps was not found. It is not `rt_dynamic_shadows`: 28.8 with it off alone, 27.7 with all but it.
* Not measured: water, forests, rooms and other cards. PengVIn made it for AMD handhelds and gives no numbers.
* Five of the options were new here. Their places are those of PengVIn's table moved as far as the 57 the two tables share, and the values read there are the ones it names for Series S:
  `ambient_lighting_quality`, `hair_quality`, `scattering_volume_quality`, `terrain_shadow_quality` and `volumetrics_raymarch_quality`, all "medium".

## Where the card's time goes in a busy street

29 December, the north street of "Busy Streets" by day (33 s of flight, up to 7,000 draws), 1920x1200, Series S, XeSS Performance, ray tracing on, no frame generation.

**By work** (`LARP_PC_RENDER_TIMES=1`, averages of 300 frames). The clock itself costs 6 to 8 ms a frame, so only the shares count:

| | 3,000 to 5,600 draws | 6,600 to 7,000 draws |
|---|---|---|
| programs that compute (770 to 870 kinds) | 20.3 ms | 27.0 ms |
| draws | 8.7 ms | 12.9 ms |
| of these, into the six pictures of the g-buffer | 3.4 ms | 6.5 ms |
| of these, into the one depth target with 1,307 draws | 1.0 ms | 1.5 ms |
| the whole queue | 31.8 ms | 43.2 ms |

* **Two thirds of the card's time is computing, not drawing,** and more than half of what a busy street adds is computing, too. Seven programs take 0.5 to 1.1 ms each, 5.7 ms
  together: `915ed81ea580a276`, `8bbcbda6008eaa37` (both next to nothing in the quiet part), `cfd83392ec9ae408`, `c519f7a7946e3702`, `0c028454b58543f0`, `a53a7977fe762268` (twice a
  frame), `117143a278e9a631`. Another 115 take 0.05 to 0.2 ms, 11 ms together.

**By the card's own counters** (Intel's Metrics Discovery, a sample every 0.05 ms, nothing in the game changed, 27 frames a second). "100 % busy" says only that work is queued:

| | Share of the time |
|---|---|
| shader units compute | 21 % |
| they wait, mostly for memory and textures | 51 % |
| they are empty | 28 % |
| places for threads that are taken | 47 % |

* Some 400 times a frame the card is made to wait until all before is done. The samples with such a wait are 11 of 37 ms, and have a fifth of the places taken; those without have 59 %.
* Where few places are taken it is mostly drawing in small pieces (9 of the 13 ms with less than a quarter taken), and 9 to 16 % of the reads of instructions miss their cache there, against
  2 % where programs compute: each draw brings another program.

**Tried on this, and no way:** (middle frame time of flights in turn, one to three each)

| | Before | With it |
|---|---|---|
| the wait for everything left out where a texture's change of layout waits for the same writes (4 % fewer barriers) | 36.6 to 37.0 ms | 36.7, 37.0 |
| no legacy barrier before the global one (`LARP_PC_RENDER_LEGACY_WAITS=0`) | 36.6 to 37.0 | 36.9 |
| 6 or 8 recording threads in place of 7 | 36.2 | 36.2, 36.3 / 36.3, 36.7 |
| ray tracing off and compute queues of the card's own (`LARP_SUBRENDER_WORKERS=5`, `LARP_PC_RENDER_COMPUTE=1`) | 35.2 (five threads, queues for everything) | 35.6, 36.0 |

* What costs is the waiting that is needed, not barriers that stand twice.
* Without structures for rays the compute queues did not lose the card, in two flights of half a minute. But work beside the drawing brings nothing here, and the title does it with five
  recording threads only, which alone cost 3 ms (32.2 with seven, ray tracing off).

## The heaviest programs, with 16 lanes in place of 32

29 December. The translator asks for waves of 32 lanes (`WaveSize(32)`) wherever a program looks at other lanes, because the console has 32. Some programs only put together what lights the lanes want, which is as
right with 16, and a long program has twice the registers for each lane then. Other programs ask for no size, and the driver picks one. Of the 159 compute programs of 0.04 ms and more on the busy north street
(21 of 26 ms), 100 were found to be as right with any size. Each of those was timed on the card's own clock (`LARP_PC_RENDER_TIMES`) as it is, with 16 and with 32 lanes, in flights in turn.

| Program | As it is | 16 lanes |
|---|---|---|
| `915ed81ea580a276` (light in tiles of sky, clouds and haze) | 0.70 to 0.75 ms | 0.56 to 0.60 |
| `bc6ca78d5425c179` | 0.17 to 0.18 | 0.10 to 0.13 |
| `6697dff15287e544` | 0.15 | 0.09 |
| `29be03ccaa4e353a`, `cf7a9d328289d2a8`, `982f3cccd5c04294`, `cb6adcc6da2613ff`, `b80cd30e37e3fa05`, `11eeb27c2d15980d`, `4e65e4280be47b4b`, `9938c251a313fe28` | 0.03 to 0.19 | 0.01 to 0.03 less, each |
| most of the others, `117143a278e9a631` (0.51 to 0.84) and `cfd83392ec9ae408` (0.89 to 0.96) among them | | slower, or the same |

(Means of the last three reports of a flight.) **The driver picks well:** what asks for no size takes the same time forced to 32, so it seems to run so already, but for `8bbcbda6008eaa37` and `c7feccae4e01e454`, which are a third
slower so. Nothing more to gain from sizes was found on this card in this street.

The whole frame, flights in turn without that clock (VIrage 1.0.0, north street by day), in two orders:

| | Middle frame | Average |
|---|---|---|
| as it is, seven flights | 36.5 ms (36.1 to 37.1) | 26.8 fps |
| the first three programs with 16 lanes, six flights | 36.2 ms (35.8 to 36.7) | 27.0 fps |
| those and ten more, five flights | 36.1 ms (36.0 to 36.3) | 27.2 fps |

Then the finished engine with the eleven programs of the pack in both forms, seven flights each: 36.6 ms (36.3 to 37.0) and 26.8 fps with the old ones, 36.4 ms (35.9 to 37.2) and 27.0 fps with the new ones. Where the
new ones flew second (four rounds) they won each round, 36.5 to 36.1 ms; where they flew first (three rounds) there was nothing between them, 36.7 and 36.8.

* **0.2 to 0.4 ms, 1 % at most: 0.1 to 0.4 fps.** By their own clock the programs save 0.4 ms. An earlier series gave the first three alone 0.6 ms. The eight small ones are within the spread of the frame; they are in for
  what each saves by itself. The slowest frames (1 %) did not change beyond their spread.
* **Fidelity: no loss found.** Three places with the world stood still, two by day and one by night, against two runs without the change: what differs by day is what differs between those two as well, and by night
  grain of 1 to 3 of 255 with a mean of nought. Not compared in motion.
* **In the engine:** `render.pack` has a third form, `NARROW`, of the eleven programs (`IN_16` in `hustler-pack`; the translator's `with_waves_of_16`). A card whose smallest and largest wave have 16 between them gets it
  (`Pack::in_waves_of_16`), which is Intel's; NVIDIA's have 32 alone and AMD's 32 and 64, and theirs stay as they were. The other 38,027 programs of the pack are the same byte for byte. **Shader cache:** the pack is
  made anew once (12 minutes here, other tests beside it), and on Intel the eleven programs are compiled anew.
* Two hand-written ones (`2dc364df5d3278b8`, `940c2635dc1312f4`) gain 0.01 ms each with `[WaveSize(16)]` and were left: they would need files of their own.
* **A trap:** a wave size set after the translator worked out the threads' places turns an 8x8 group into a row (`Shader::flat_group`) and the program works on the wrong pixels. It looked like a great gain. What gave it away
  was a program that took no time at all and one nobody had touched that took five times as long; compare the untouched ones first.
* Not for 16 lanes, whatever they would gain: programs that read a certain lane, count lanes or share group memory between the lanes of a wave. arc-cointosser names twelve more that broke (`CS_BatchCull*` and
  those with a slot per wave); none of them is among the eleven.

With `915ed81ea580a276` and `8bbcbda6008eaa37` empty the middle frame is 35.7 ms: the most there is to gain from these two. The sky is left in squares then.

**Read in others' repositories the same day, nothing of it measured here.** arc-cointosser takes the 32 lanes off programs by a rule of its own, which picks the first three above as well, and turns that off for the B series;
its narrower barriers (55 % fewer) gave no frames by its own logs, and its compute queue's gain was on a run without the structures for rays. Its native 16-bit sums gave black dots. Its five
hand-written programs said to save 0.18 to 0.51 ms each on a B580 have next to nothing to save here: on the busy north street the five take some 0.02 ms together. PengVIn's preset for handhelds is 24 of the
game's own settings turned down, no change to its engine and no numbers. SneakyArc is the old engine's program unchanged with scripts for an 8 GB card.

**Intel's extensions (d3dext-sdk): nothing to gain from "stage 2".** The driver compiles a program a second time after its first use (from 0.04 to more than 16 s later), often to much less:
`915ed81ea580a276` from 107 to 75 KB, `a53a7977fe762268` from 712 to 414 KB. `INTC_D3D12_GetCachedBlob` hands that out. But the driver keeps it by itself and takes it even where it is given the first one, and in
the game seven of the heaviest had their second form from the first look on. The other functions were read about only: what overlaps writes and joins draws is for D3D11 alone, and the card's
share of the power is no limit here with the processor's boost off.

## What the options cost

The same flight at 1920x1200, XeSS Performance, no frame generation, 26 December, from 29.2 frames a second. One option changed at a time:

| Option | Frames a second |
|---|---|
| 1280x800 | 34.7 |
| Series X | 25.7, and 1.1 GB more |
| draw distance 100 % | 27.5 |
| crowd and traffic 100 % | 28.0 |
| textures at a quarter | the same, 0.4 GB less |
| Texture sharpness, 16x anisotropic filtering | the same |
| lighting, fog, water and shadows at low, six threads for recording | the same |
| global illumination at low | 4 to 10 % more; walls in rooms change colour |
| ray tracing off (nine places) | 9 to 24 % more, 14 on average; rooms went black, or their floors glared (not any more, see below) |

| Upscaler, mean of four places | Frames a second |
|---|---|
| XeSS Ultra Performance | 33.4. In that build everything in shadow outdoors was black; since 0.9.4 it is not (see below) |
| Performance, Balanced, Quality, Ultra Quality | 29.1, 27.5, 25.2, 22.9 |

Frame generation with Performance, shown (made by the engine): 2x 53 to 58 (26 to 29), 3x 75 to 81 (25 to 27), 4x 93 to 101 (23 to 25), 6x 136 to 144
(22 to 24).

## Boost and fewer cores

Somebody with another handheld of the same processor wrote that the game does best with its affinity set to the first six cores and boost on. Measured on
28 December (build 0d8cec17, driver 32.0.101.9175, on the charger, 1920x1200, Series S, XeSS Performance, the player's settings). Processors 0 and 1 are the
fast cores, 2 to 9 the middle ones, 10 to 13 the slow ones without the shared cache, so the first six are two fast and four middle ones. Boost is Windows'
own setting (0 or 2). Both were changed while the game ran, in turns there and back, so that every row had the same start of the game.

**Standing in a street**, a camera that does not move, 4,450 to 4,790 draws a frame, turns of 45 or 60 seconds:

| | Frames a second, each turn | Mean | Whole chip | Processor | Card's clock | Card busy |
|---|---|---|---|---|---|---|
| boost off, all 14 cores | 29.2, 28.9, 29.0, 28.9 | 29.0 | 27.5 W | 6.9 W | 2300 MHz | 100 % |
| boost on, all 14 | 28.1, 28.2, 26.8, 24.2 | 26.8 | 36.6 W | 17.6 W | 2088 MHz | 100 % |
| boost on, first six | 29.2, 26.8, 27.1, 26.3 | 27.4 | 36.9 W | 18.3 W | 2139 MHz | 99 % |
| boost off, first six | 20.1, 20.7 | 20.4 | 22.0 W | 5.5 W | 2288 MHz | 72 % |

**From place to place** (four places far apart, two rounds each after one to warm up), and **frame generation 4x** (standing, two turns each):

| | Going: frames a second | Card's clock | Until a place is loaded | 4x: made by the engine | 4x: shown |
|---|---|---|---|---|---|
| boost off, all 14 cores | 35.8 | 2300 MHz | 5.6 s | 23.3 | 93 |
| boost on, all 14 | 28.2 | 1807 MHz | 5.0 s | 21.3 | 85 |
| boost on, first six | 28.8 | 1908 MHz | 5.2 s | 20.4 | 83 |
| boost off, first six | 27.0 | 2300 MHz | 9.8 s | not measured | |

The numbers of the second table are higher than a player sees: after a jump the place is still loading, and most lines of the log have 1,000 to 2,000 draws a frame.
With only the lines of 2,000 draws and more it is 32.2 with boost off, 25.0 with boost and 26.4 with boost on six cores (3 to 5 lines each: the same order, less certain).
The player's settings: objects drawn to 50 %, crowds and traffic 40 %, low lighting, textures one level down, ray tracing on.

What follows:

* **Boost off with all cores is the best here.** With boost the chip runs into its limit of some 37 W, the processor takes 10 to 13 W more of them, and the
  card's clock falls. The more the processor has to do the more it falls: 7 % fewer frames standing, 21 % going from place to place. Boost only makes
  loading half a second shorter.
* **The processor is not the limit** as long as the game has all cores: twice its clock gives no frame more.
* **Six cores do not give the card its watts back.** They take as much with boost as all fourteen do. The difference between the two rows with boost is
  within what the turns differ by.
* **Six cores make it stand still.** A frame of 0.2 to 1.1 s came in 7 of 8 standing turns on six cores, and in none of 12 on all. The engine does not notice
  the affinity: it still counts 14 processors (`available_parallelism`) and starts as many threads. Six cores without boost are too few in any case.

Not measured: other devices, whose limit may be higher or lower, on battery, the engine before this one, cores 0 to 9 without the slow ones. In one run
somebody touched the controls for 22 seconds; that part is left out.

## Dead ends

* **Fast simulation and `insertq` without an exception** gain nothing where the card is the limit, which it is at this flight. Where the processor is
  (1280x720, full streets) they gave 1.5 and 4 %.
* **Longer lists, fewer barriers, casts of formats, layouts for reading alone, kept blobs, what a root signature promises, flags of structures for rays:**
  none of them is where the card's time goes. Times of single programs cannot be compared between this engine and vodka's.
* **The brighter windows and neon of vodka at night** were its broken textures; this engine's are right.
* **Processor boost, and the game on six cores only,** cost frames here ("Boost and fewer cores" above). With an NVIDIA card behind a cable boost is the
  other way round ([NVIDIA_EGPU.md](NVIDIA_EGPU.md)).

## How long it was run

With frame generation at 6x and a character walked by a script. No card was lost, no pipeline was made in play:

| Run | Lists made ahead | Time |
|---|---|---|
| on the ground, evening to night | 1,240, and 202 later | 28 minutes |
| the first cutscene of chapter 1 | 1,240, and 234 later | 5 minutes |
| the same cutscene | 1,840, none later | 3 minutes |
| on the ground | 1,840, none later | 2.5 minutes |
| on the ground, lists of 1024 | 1,840, none later | 2 minutes |

After the world had opened no frame of the long run took more than 0.3 s. The game's memory went from 14.8 to 17.9 GB in it: up where the character came
to a new place, level for eight minutes between, and never seen to go down.

## A picture that gets smaller where the game is slow

`upscaler_mode = dynamic` (`render/hold.rs`), 29 December, 1920x1200, Series S, ray tracing, the player's settings, no frame generation.

What the drawn size costs, on a bridge downtown with some 4,000 draws a frame (24.5 ms that have nothing to do with it, and 16 to 17 ms for each million
pixels):

| | Quality 1280x800 | Balanced 1120x704 | Performance 960x608 | 0.42: 800x496 | Ultra Performance 640x400 |
|---|---|---|---|---|---|
| frames a second | 24.2 | 27.2 | 28.5 to 29.9 | not measured | 33.3 to 34 |

* **In a busy place** (where the save begins, 5,100 draws): 28.7 at Performance. After eight seconds the game drew 0.42 of the width and height and stayed
  at 31.4 for the 40 seconds that were left. Ultra Performance gives 31.5 to 32 there: no more to be had, something else is the limit.
* **Each change is a pause.** The title's pictures are as large as what it draws, so all are made anew. That took 1.3 to 1.5 s, now 0.76 to 0.87 s, and the
  frame after it another 0.1 to 0.5 s. Gone are 0.28 and 0.19 s in which the old pictures were released one by one (a thread does it now, if the card
  has room for both), and 0.37 s in which the title compared every page of every picture with every page of every other (`engine/shared_pages.rs`). What
  is left is mostly the driver that makes some 470 pictures. Not tried: `D3D12_HEAP_FLAG_CREATE_NOT_ZEROED`, and using old pictures again. Both could show
  leftovers of another picture.
* **So it goes down only when the game has been slow for eight seconds, and up only in a menu or while it loads.** Whoever drives out of town keeps the small
  picture until then. The rules are tested (`hold.rs`). Seen in the game with ray tracing off and four effects at Ultra: 23.2 frames at Performance, 26.9 at
  0.42, 30 at a third (the changes 11 seconds apart); then downtown at night with the effects at Low, 44 to 45 frames, and up to 0.42 when the pause menu
  opened. Only one size is gained each time a menu opens.
* **On foot downtown at noon** (100 s of walking and turning the camera by a script, `dynamic`, 2,200 to 5,100 draws, one run each, averages of five seconds):
  with ray tracing off all 20 were at 30.8 or more, and the size stayed at Performance. With ray tracing on it went down twice in the first 50 seconds (22
  to 30 frames until then), and the 10 after that were at 30.3 to 34.4. Single long frames are not in these averages. Not measured: driving, and streets with
  6,400 draws and more.
* **Verdict of the player, 29 December: not as hoped, put aside.** Standing still for long the size did not change although the frames were below 30; each change
  froze the game for one to two seconds; above 30 it did not go back up. Their log agrees: the two steps down came 10 to 25 s after the frames had become slow, with frames of
  0.7 and 1.0 s; at a third, the last step, a street of 7,000 draws stayed at 24 to 27 frames for 50 s; and at 32 to 36 frames for 16 s nothing went up, as going up waits for a menu.
  What would have to change before it is worth another try: steps without a pause, which needs the title to draw into a part of its pictures (next line), or pictures of all
  three sizes kept in the card's memory (not tried).
* A drawn size that changes from frame to frame is a dead end here: some 66 places of the title read it, and none tells a picture's size from the part of
  it that is drawn.

## Dead end: buffer addresses without their clamp

Every address a translated program reads or writes a buffer at is held below 2 GiB (`op_inner` in `larp-shader/src/emit/shader.rs`), so that a wild one cannot wrap around into other memory.
arc-cointosser (ArcVI, 15903c12) can leave that out on Intel. Of the busy street's 150 heaviest programs that are not written by hand, 142 have such clamps. They were translated once more without them
(`LARP_PC_RENDER_SWAP`) and flown along the north road of "Busy Streets" on 30 December:

* **Slower by far:** 21.2 fps against 24.8, both with the card's clock on. The 126 changed programs that ran took 21.2 ms a frame in place of 14.5, those not changed 7.5 in place of 7.2. One alone,
  `a53a7977fe762268`, went from 0.6 to 2.9 ms; the best gain of any was 0.02.
* Why was not looked into. Taken out again; the clamps stay.

## Ray tracing by part

Reflections, lighting and shadows can each be left out while the others stay (`LARP_RT=no-lighting` and so on, PC_RENDER.md; the idea is PengVIn's). North road of "Busy Streets", camera as high as a
truck's cab, Max FPS, XeSS Performance, no frame generation, 30 December, average fps of each flight (starts in turn):

| | Day | Night |
|---|---|---|
| all on | 29.1, 28.6, 28.7 | 28.4, 28.6 |
| no lighting | 31.0, 30.5, 29.9 | 29.2, 29.0 |
| no reflections | 28.7 | 28.1 |
| no shadows | 28.8 | 27.9 |
| all off | 31.7, 30.6 | 29.0 |

* **Lighting is what costs:** 1.7 fps by day and 0.6 at night, most of what all three give (2.4 and 0.5). The other two gave nothing that shows between two flights. Off, light in rooms is estimated as
  in the next section, with its faults.
* **Picture.** No reflections: a house loses the glare on its floor. No shadows: no difference was seen in five places. No lighting: that house by day is greener, its bathroom darker and the mirror in it black; the floor
  still reflects.
* The release build with its own pack, no lighting, by day: 30.8 fps, the same pictures.
* Not tried: other cards, driving, and each part in other towns.

## One ray query for all places of a program

Eleven of the programs written by hand trace rays from several places, each with a query object of its own. With one object for all of them (Ritchietos' idea, larc-linux 92f8bdd) the eight
that ran in the busy street took 0.89 ms a frame in place of 1.10, `f22a76fcb967ee59` alone 0.12 in place of 0.23. Pictures of five places were the same.

* **It does not show in fps:** 28.5, 28.9 and 29.2 against 29.1, 28.6 and 28.7, a start each in turn. Kept, as it takes nothing away.
* **Shader cache:** the pack is made anew once, which the programs in 16 lanes ask for anyway, and those pipelines are compiled anew.
* 38 more programs could be changed so; the title used none of them in our flights, and they were left alone.

## Rooms with ray tracing off

Light in the place of what rays would find (Darner's, PC_RENDER.md, "Light without rays"), 29 December, Performance, the same places one after the other,
milliseconds a frame (lower is better):

| | Ray tracing on | Off, before | Off, with the estimate |
|---|---|---|---|
| a house by day, 4,850 draws | 33.5 | 28.4 | 29.8 to 30.1 |
| downtown at night, 3,400 draws | 33.4 to 33.9 | 28.3 | 29.0 |

* **Picture.** The room by day was black with a glaring floor; now it is lit nearly as with rays, a little cooler, without the light from the window on the
  floor. At night the back of the room is brighter than with rays. Outdoors no difference was seen. Only standing views were compared, not turning ones.
* **What it costs the card:** 1.1 ms of 30: 0.6 for putting the light into the picture, 0.5 for gathering it. The frames got 0.7 to 1.6 ms longer.
* **Since 30 December it remembers** what was seen in every direction, and answers the engine's own probes with it (Darner's 2ecab05). Standing in the living room of the first house and turning
  round in six steps by day, mean brightness of the picture (0 to 255) with rays, before and now: 61, 68, 58; 59, 35, 40; 60, 41, 53; 93, 108, 109; 88, 48, 69; 92, 82, 76. The kitchen and the
  wardrobe, dark before while the windows were behind the player, are lit; a blanket no longer glitters white, and handles of metal are no longer black. Colours stay a little greener than with rays.
  Not everywhere better: a hall by day is 12 darker than before, a bathroom seen through its door 5 lighter, and they are 15 and 29 darker than with rays.
* **It costs nothing more:** the north road of "Busy Streets" by day 31.7 and 30.6 fps, before 32.0 and 30.9, a start each in turn (rays on: 28.5).
* **When the world's clock jumps, all is forgotten.** From noon to 22:00 at the same place, the town stayed lit as by day for more than ten seconds, the sky black and the lamps gone, before 30 December
  too. Forgetting only what was seen, for one frame, did not help. Now the slow mean begins anew as well, for 30 frames: the picture is the one of a start at night, and close to the one with rays.
  A jump is more than 30 minutes of the world's time between two frames; the log says each one.
* **Dead end:** counting four far cells as one made the gathering no quicker (30.0 ms a frame as before), and was taken out.

## XeSS Ultra Performance has no black shadows any more

On 26 December everything in shadow outdoors was black with it. On 29 December the same place in the old build is still black, and right in today's (after
0.9.4, whose engine differs only in ray tracing "Minimal"): the city at noon, at 15:00 and at night, a house, Gellhorn, and with ray tracing off. Which
of the thirty changes between them it was is not known, nobody looked for it on purpose.

## VIrage 1.0.0, and what was wrong with our benchmarks

29 December, Arc B390, 1920x1200, Series S, XeSS Performance.

* **It counted the game as another program.** Its runner leaves out the program it starts, `vodka.exe`; since this engine the game is a second one,
  `vodka-game.exe`. In the six runs with 0.9.3 that got as far as the game, "other programs" had 71 to 95 % of the processor in the middle, in
  seven of the eight before 6 to 20 %. All six were "Disturbed" and none could be compared. The document each pass has since 1.0 is written from within the game and counts right (9.8 %
  where the runner saw 55 to 76 %). The launcher now goes by that, with the runner's limits, 15 % of the processor and 20 % of the card, on average
  over a pass.
* **The button to start was locked** in a launcher opened anew: it looked for the shaders of the engine before this one. It now looks for `render.pack`.
* **The picture was blurred.** VIrage turns depth of field off, and `src/engine/effects.rs` turned it on again at each frame. Now it only turns on what
  the player's own option turned off. The same 20 seconds downtown, one run each: 27.8 fps blurred, 29.0 with the option off, 28.6 with the fix.
  Runs of before have that blur in them.
* **Its figures are not those of 0.7:** 1.0 times the frames the engine makes, 0.7 those handed to Windows. Its makers say not to compare the two, and
  the launcher does not let you.
* **The camera that got stuck in the first scene** ("VIrage reference", with 0.7.3) flies all the way with 1.0: seven passes, 12 minutes, never still
  for more than 0.15 s. The likely cause, not proven: after some 80 s without input the game shows its idle camera. 0.7.3 kept it away with taps written
  to a file that this program does not read, so only scenes longer than that were hit. 1.0 sets the view at the end of every frame. The bars of
  that idle camera, about 50 pixels at the top, still seem to be there in long scenes.
* **Its scenes are light.** The whole of "VIrage reference" from the launcher, one run, 28.1 fps, 44.1 ms at the 95th percentile, not disturbed. The
  player's streets have 6,000 to 8,000 draws; only the fast drive comes near, and only here and there:

  | | fps | p95, ms | draws a frame, mean and most |
  |---|---|---|---|
  | abismo-key-road | 35.1 | 31.5 | 1,910, 2,370 |
  | vice-city-downtown-1 | 28.8 | 38.7 | 3,840, 5,320 |
  | atlantic-coast | 30.4 | 36.0 | 3,840, 4,560 |
  | port-gellhorn-road | 30.7 | 34.4 | 4,210, 4,860 |
  | jason-house | 28.2 | 40.4 | 4,060, 5,200 |
  | fast-drive, 150 km/h | 26.5 | 47.3 | 5,060, 6,760 |
  | fast-drive, 220 km/h | 25.2 | 47.1 | 5,120, 6,930 |

  Where it was heaviest, for a scene of our own: (-865, 1078, 22) to (-781, 1272, 15) by night, (-1482, -2151, 24) to (-1477, -1943, 22) and
  (-2408, -3360, 32) to (-2358, -3158, 30) by day.
* **Our own track, "Busy Streets"** (`launcher/src-tauri/tracks`): those three places, 200 to 260 m each at 8 m/s, by day and by night, six passes. One run, same
  settings, XeSS Performance, quick build:

  | | day: fps, p95 | draws, mean and most | night: fps, p95 | draws, mean and most |
  |---|---|---|---|---|
  | busy-south | 29.0, 37.0 | 5,990, 6,490 | 28.4, 38.0 | 5,150, 5,830 |
  | busy-middle | 29.1, 37.4 | 5,380, 6,230 | 27.7, 38.6 | 5,200, 5,410 |
  | busy-north | 27.0, 39.7 | 6,080, 7,020 | 27.5, 39.0 | 5,460, 6,370 |

  Still a little lighter than the player's streets (6,000 to 8,000). With 6,500 to 7,000 draws a frame takes 35 to 38 ms here; the fit of the player's own play gives
  some 40, of which 2 to 4 are for generated frames. Changing the hour inside a pass made the picture white for a moment, so day and night are passes of their own.
* **Own scenes work:** a text file with a start, an end and the seconds, or with other scenes in a row, is flown as it is. The number of people and
  cars cannot be set in one (1.0 refuses it, says its guide), and only the camera moves, not the player.

## Dead end: ray tracing "Minimal"

Tried by the player on 2026-12-28 on the Arc B390 (commit aa1c7355, `LARP_RT=minimal`):

* **Speed:** 1 to 2 fps more, read off the overlay, not measured in matched runs. Off altogether gave 9 to 24 % before (14 % on average).
* **Picture:** textures flash a lot. Why was not looked into. Suspects, not checked: things that cross the 64 m, and boxes guessed from 32 triangles.
* **Verdict of the player:** not worth it as it is. On 30 December the switches by part ("Ray tracing by part") took its place in the launcher, and its code was taken out (it is in aa1c7355).
* **Not tried:** leaving out the building of far structures too, as PengVIn does.

## Against EngineHook on the B390

31 December, track "EngineHook Avenue" (second pass of 60 s), on battery (38 to 11 %), a start each. EngineHook 3.2.0 with its Intel changes (0976db4dae59), with its own
benchmark. Both: Series S, 1920x1080, XeSS, no frame generation, no cap, draw distance 100 %, people and traffic as the game has them, Fast simulation off.
Lows are the mean of the slowest 1 %. In the order flown: E, V, V, E, then V and E with fewer pixels.

| | Drawn at | Average fps | 1 % low | Card |
|---|---|---|---|---|
| VODKA, XeSS Balanced | 1120x624 | 22.8, 23.2 | 15.0, 15.4 | busy 88 to 91 % |
| EngineHook, 59 % | 1129x635 | 20.7, 21.9 | 12.3, 12.2 | the limit in 100 % of the frames |
| VODKA, XeSS Performance | 960x544 | 24.1 | 16.2 | busy 86 % |
| EngineHook, 50 % | 960x540 | 23.4 | 14.7 | the limit in 100 % of the frames |

* **VODKA is some 8 % faster at the like setting, its 1 % low some 25 % higher.** Two runs each; EngineHook's two are 1.2 fps apart.
* **Both are held mostly by the card.** With 27 % fewer pixels EngineHook gains some 10 %, VODKA some 5 % (one run each): much of a frame does not depend on the pixels.
* **EngineHook's `console_profile = series-s` alone changes nothing in a settings file:** the game stays at Series X until each `title.` line is written too.
  A first pair (20.9 and 21.1 fps) was left out for that, and as VODKA's cap was not lifted.
* EngineHook's F10 rows for people and traffic have no effect by its own source, so the density cannot be lowered alike in both.
* The pictures were not compared.

## Where the card's time goes on "EngineHook Avenue"

31 December, Arc B390, 1920x1080, Series S, XeSS Balanced (1120x624), no frame generation, no cap, draw distance and density 100 %, Fast simulation off, 5,100 to 7,500 draws. On the charger with the
battery at 80 % and no longer charging; the card's clock at 2300 MHz. One flight each, the unchanged game first and fourth:

| | Average fps | Middle frame | 1 % low |
|---|---|---|---|
| unchanged | 24.1, 23.9 | 41.3, 41.4 ms | 16.2, 15.5 |
| `global_illumination_quality = low` | 26.0 | 38.0 | 16.1 |
| `LARP_RT=no-lighting` | 26.3 | 37.8 | 18.0 |
| `LARP_RT=off` | 27.7 | 35.6 | 18.3 |
| `ambient_lighting_quality = low` | 24.1 | 41.1 | 16.5 |
| `lighting_quality = low` | 24.0 | 41.5 | 16.3 |

With the card's clock (`LARP_PC_RENDER_TIMES=1`, which itself slows the game: only the shares count) the queue worked 43.6 ms: 64 % computing in some 900 programs, of which the ten longest have 6.6 ms together;
15 % draws into the six targets of the g-buffer, 10 % other draws, 4 % depth alone. In that state, against 19.7 fps:

* Six shadow options at low 19.8, four of fog and haze at low 19.7: **nothing.** Draw distance 50 %: 21.3.
* **Light from other surfaces is the largest single thing:** some 60 programs (about 7 ms by the clock of an earlier flight) take less than a third of their time without its rays, and all of them run every frame. The tracing itself is
  a small part; most is shading and smoothing what was hit (`a53a7977fe762268`, `c519f7a7946e3702`, `2fe078146e7045ff`).
* **Global illumination at low gives nearly as much as leaving its rays out.** What it does to rooms is in "What the options cost". Which of the things it turns down gives the time is not known.
* No picture was compared here.
* **A trap: a battery that is charging takes the card's watts.** At 9 to 22 % and some 42 W into it the card's clock went between 1250 and 2300 MHz (reason: power) and the same flight gave 18.9 fps, less than on
  battery (22.8 and 23.2). Measure with the battery full or at its limit, and write the clock down.

## Open

* Hours of play in one go, for the losses that are rare and for the memory.
* Tests that fail on this card, before these changes too: `what_shaders_write_of_a_depth_texture_goes_there_and_comes_back`,
  `a_dispatch_reads_everything_the_engine_bound`, `rays_hit_what_the_engine_described`. Others fail only when all run in one process ("no low addresses
  are to be had") and pass alone.
* The same on 2026-12-28 (v0.9.4, driver 32.0.101.9175): of 379 tests with pictures two fail. The first above, and `a_typed_clear_stays_inside_the_view`: a
  typed clear of a buffer from element 3 on already changes byte 0. Both use `ClearUnorderedAccessViewUint`, which only the tests call; the engine itself
  never does. The other two above pass now. In four processes of one thread each the tests take 40 seconds and none runs out of addresses.
* `the_catalogue_has_every_option_once` fails on a PC without an NVIDIA card: the menu leaves out what the card cannot do, and the test only excuses Reflex.
* In the first seconds of the world some hundred structures for rays are "not built" yet; an empty one is taken. It ends by itself.
