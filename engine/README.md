# The Hustler engine

What runs the title on this branch. It comes from CoinTossa at tag `intel-arc-pre-v1` and nothing that came later. That tag is the last state without the black textures seen after the merge of Hustler 1.0.

| Folder | What it is |
| --- | --- |
| `apps/game` | `hustler_game.dll`, which the title's PC program loads |
| `crates/hustler-pc` | The renderer, the system functions, the settings and the panels |
| `crates/hustler-input`, `crates/hustler-sound` | Pad, keyboard and mouse. Sound and what it says to the pad |
| `crates/hustler-pack` | Makes `render.pack`: the title's shaders, translated from the player's own files |
| `crates/enginehook-*` | EngineHook's shader translator, for some compute programs on Intel Arc ([where it comes from](crates/enginehook-decompiler/NOTICE.md)) |
| `crates/larp-*` | What Hustler shares with VODKA, in the state Hustler needs. Not the crates of the same name in `../crates` |
| `docs` | Hustler's own documents. [INTEL_ARC.md](docs/INTEL_ARC.md) holds the measurements on Arc |

## How VODKA starts it

`vodka.exe` ([apps/larp](../apps/larp/src/game.rs)) keeps its command line, so the launcher works as before.

1. `prepare-shaders` makes `<cache>/hustler/render.pack` once, then compiles the pipelines. What the replacement shaders read is found out while `vodka.exe` is built. Only a changed or added replacement shader needs `dxc.exe` of the Windows SDK, or `DXC`.
2. `run` makes `<cache>/hustler/program/vodka-game.exe` from the player's files, puts `hustler_game.dll` (in a release `vodka.exe` carries it, else the one beside it) and the Agility SDK beside it and starts it.
3. `VODKA-GAME-PID` in the output tells the launcher which process is the game.

Everything in `<cache>/hustler` is made from the game's files. Never put it below this checkout or in a package.

## Changes to the imported code

- `hustler-pack` is a library. Its command line is `vodka.exe prepare-shaders`.
- `hustler-pack` needs no `dxc.exe` for the replacement shaders VODKA ships, and leaves out one replacement shader that VODKA has and Hustler does not.
- The third-party sources are those of this repository.
- The title's window carries `larp.wndproc`, by which the launcher's **Stop** finds it.
- A mod with `victory_on_title_mapped` is told where the title is. The launcher's benchmark needs it.
- The first start of XeSS frame generation no longer ends the game. Intel's library may compile for more than half a minute then, which the title took for a hang.
- The performance overlay (F9) and the settings menu (F10, or View + Menu on a controller) are VODKA's: `../crates/larp-overlay` draws them. The menu lists only what this engine has.
- Distant street lamps have their light profile (`CUBE_ARRAYS`, from VODKA #1221 by PandaChanMan).

## Measured against the engine before it

Intel Arc B390 (driver 32.0.101.9175), 32 GB, plugged in, 1920x1200, Series S, ray tracing on, XeSS Performance. VIrage track `vice-city-downtown-1`, 60 seconds, warm caches. VODKA 0.9.2 and this engine were flown in turn, both built with the release flags. Shown frames per second, each run:

| Frame generation | This engine | 99th percentile | VODKA 0.9.2 | 99th percentile | Mean |
| --- | --- | --- | --- | --- | --- |
| Off | 28.6, 27.4 | 68, 66 ms | 22.7, 24.3 | 83, 64 ms | +19 % |
| XeSS 4x | 91.0, 92.7 | 25, 24 ms | 80.0, 79.6 | 32, 36 ms | +15 % |
| XeSS 6x | 126.4, 130.3 | 11, 11 ms | 116.3, 114.4 | 17, 19 ms | +11 % |

- VIrage marks every one of these runs as contaminated: other programs used 13 to 20 % of the processor. With an earlier build the same evening the lead was 7 to 9 % without frame generation, and with it both were equal. What made the difference is not known.
- Pictures were taken in separate flights and compared at the same seconds. In daylight they match. At night the rooms behind near windows differ. VODKA 0.9.2 shows noise there that glows red and purple, and lamps without their warm colour. This engine shows the rooms. Why VODKA 0.9.2 does so was not traced.
- Ten minutes of play and the first chapter's cutscenes (five and a half minutes), both at 4x, ran without a lost device.
- Not tested: other cards, HDR, other resolutions, hours of play.

## Not adapted yet

`scripts/release-check.ps1`, `scripts/verify-release-gate.ps1` and the collector in `scripts/virage` still test and measure the engine before this one, and stop with an error. A release needs them changed first. The build and the packaging script are adapted.

## The engine before it

`../crates` and most of [docs/engineering](../docs/engineering) describe the engine before this one. Of it only `larp-overlay`, the look of the panels, is built. The launcher still includes some of its lists and file formats by path. Options which this engine does not have are not shown in the launcher (`absent` in [sections.ts](../launcher/src/pages/settings/sections.ts)). Their values stay in the player's files.
