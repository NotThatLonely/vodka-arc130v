# Where this comes from

`crates/enginehook-decompiler` and `crates/enginehook-shader-tuning` are parts of **EngineHook 3.2** (https://git.gtahub.st/EngineHook/EngineHook, commit
`dfd0ad8` of 2026-12-29), by the EngineHook project, under the GNU General Public License, version 3 or later. With thanks to them.

EngineHook descends from Leila, larp and VIctory. By its `docs/provenance.tsv` these files are derived from VIctory's `crates/victory-shader` (GPL-3.0-or-later):
`src/read/gfx10/{fields,mod,opcodes,opcodes/memory,sp3}.rs`, `src/write/dxil/format/{bitstream,container,module,serialise,verify}.rs` and
`tests/common/validator.rs`. The names of the GFX10 instructions in `src/read/gfx10/opcodes.rs` and `opcodes/memory.rs` were made from Mesa's
`src/amd/compiler/aco_opcodes.py` (mesa 22.3.0, MIT).

The two files of EngineHook that are under version 3 only, `weather.rs` and `weather_tables.rs`, are not here and nothing of them is.

## What was changed here (December 2026)

- Left out: the command line tool (`src/bin`), and the tests that need other crates of EngineHook or its test card (`tests/*.rs`, `tests/common/{draw,scene,warp,warp_textures}.rs`).
- `src/write/dxil`: a host may keep the title's root constants in one buffer (`Host::root_word`), run a dispatch in parts (`Host::first_group`), and bind a view by its
  register (`Place::Bound`) or through a list of the heap's slots (`Place::Listed`), as the renderer of `crates/hustler-pc` does.
- `crates/enginehook-shader-tuning/build_strip.rs` is `crates/enginehook-cache/build_strip.rs` there.
