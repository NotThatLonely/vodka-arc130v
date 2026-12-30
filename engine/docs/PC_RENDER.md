# The PC renderer

The game's own renderer decides what to draw; on the console it wrote packets for the console's graphics chip. Here the engine's functions that wrote
those packets are ours, and they make ordinary Direct3D 12 calls on Windows: `crates/hustler-pc/src/render`. The device the engine asks for everything,
its queues, lists and fences, the loading of the game's textures and the picture on the screen are ours as well. Nothing stands between the engine and
Direct3D, and nothing is translated while the game runs: its shaders were rebuilt once, as PC programs, and lie finished in a pack.

The rest of the system is in `docs/PC_SYSTEM.md`.

## The engine's functions

`hooks.rs` has the table, with `hooks_rays.rs` for ray tracing: 84 functions. A place is compared with what this build of the game has there before the first one is changed; one
difference and nothing is changed, and the start stops with an error.

* **Ours**: draws (five kinds), dispatches (graphics and compute contexts), clears, copies, queries, barriers, structures for rays and their memory.
  The engine's code does not run.
* **Passed on**: waits for other queues, writes behind the work, segment ends. The engine's code runs and puts them into its own list, which is an
  object of ours; our list ends before them (see "Submission"), but for two the engine itself does not wait for: a list closed for another one of the
  same segment, and a word that says how far the card came.
* **Listened to**: lists taken, a texture's first use in a segment, the writing of a view's record, entries of its ready tables, the arena, buffers made, unlocked and released, the end
  of a query segment, the end of the frame.

Calls are entered with every argument register and the vector registers kept. Nothing unwinds into the engine: a panic is counted, the call
returns. A hook of a context that comes from inside another of the same context is refused and counted (`busy`).

A yes or no among the engine's arguments is one byte; the rest of its register is whatever was in it (`hooks::yes`).

## The engine's state

`engine.rs` has the places in the engine's context that passes write and the flushes read: targets, viewport, scissor, topology, vertex and
index buffers, root tables and constants, the pipeline or the program, and the mask of what changed. The mask is used for the engine's tables
only; everything else is compared with what our list has.

There is one main graphics context (`+0x75DEFE8` points at it) which other code of the engine borrows, one graphics and one compute context for each
recording thread, and more for async compute: 11 in all, 9 without async compute. A recorder belongs to a context, not to a thread.

Constants with nothing bound have a record of their own at `+0x75E7540` (views at `+0x75E7570` and `+0x75E7598`): an empty slot is named by
these, never by nought.

## The card

`card.rs`. A console has one graphics chip and its game never asks what that can do. A PC has any card, or several, so this is asked first: shader model
6.6, a million views (binding tier 3), memory filled in piece by piece (tiled resources tier 2), mesh shaders, ray tracing out of ordinary programs
(DXR 1.1), enhanced barriers, and memory of the card's that the processor writes in place (resizable BAR). The first card that has all of it, in
Windows' order for games, is the one; if there is none, the game does not start and the message says what each card lacks.

The device and the queue for graphics are made here, before anything asks for one, with the debug layer (`LARP_D3D12_DEBUG=1`) or the record of
what the card is at (`LARP_D3D12_DRED=1`) in front of it if they are wanted.

## The device

`device.rs`. The engine asks one object for everything it draws with, by the places of its methods in the console's table (160 of them). It was found
to call 45 of those; it calls them through twelve copies it keeps of the device's address (`+0x75DEFF8` to `+0x75DF048`, and `+0x8759D00`), so
the object itself is ours and not a few of its methods. Everything else in the table answers "not there" and is said once in the log, with who
called it (`objects::missing`). Methods that give back a structure get the place for it first and the device second.

What it hands out is what the engine's own code goes on with. Nothing on the card is made for it:

| asked for | is |
|---|---|
| a buffer or a texture | an object that says what it was described as and where it lies in the title's memory (`resources.rs`): in memory the engine has, at a handle of our loader's (see "The files' textures"), or in memory of its own from the title's allocator |
| how large something is | the console's answer, by its way to lay out textures (`sizes.rs`): the engine checks its files against it |
| a view's record | ours, see "Records"; a sampler's is a number in 16 bytes (`samplers.rs`), a target's says object and view (`targets.rs`) |
| a pipeline | the description in the words of the list on disk (`created.rs`) |
| a queue, a list, memory for lists, a fence | see "Submission" |
| a root signature, a heap for queries, a signature for indirect commands | an object that is only there: ours do without theirs |
| what it can do, its screens | what the engine's data and programs are made for |
| the beginning of a frame | see "Pace" |

**An object's place is never memory of something else later.** The engine's code (and ours) looks at objects it may have let go of; the places are ours
for good, the first thing in one says whether an object is there, and a place rests until 1,024 others were used. So a texture of ours goes when the
engine lets go of its object (`Hears::gone`), and no thread has to look for those that went.

### Pace

`pace.rs`. The engine tells its device how long a frame is to be and waits for events: the beginning of a frame, which it only looks at, and the
turn of the picture, for which it does wait before each present. One clock stands for both. It ticks once in the length of a frame, counted from
its start, so being late once does not add up; an event happens once a tick; and what has happened since the last wait is not waited for again. The
engine's settings end at 60 a second: what is as short as that is as short as the player's frame rate (`LARP_FRAME_RATE`) says.

## Memory

`space.rs`. The engine has one address for processor and card, does arithmetic on it and stores it in views. So the card has the same space:
reserved buffers of 4 GiB, one every 2 GiB; card memory stands behind the 64 KiB granules that hold buffers, from the first buffer there until
six frames after the last one went (frames that count, see below). It is card memory the processor writes in place (`GPU_UPLOAD`, resizable BAR).

* **What the engine only writes lies in the card's memory. What it reads back lies in ordinary memory, with a copy on the card.** The processor
  needs 649 ns to read a word of the card's memory and 10 ns for one of its own; with the whole block of the frames' data (220 MiB: arena, frame
  heaps, the pool of materials' constants) on the card the game ran at 12 frames a second. So the first 120 MiB, which the engine only writes, are
  the card's, mapped, and the last 100 MiB behind them (three frame heaps, pools of transforms, the lasting data of what is placed in the world) are
  ordinary memory: one stretch for the processor, for the engine takes one address from another to get the card's.
* **The engine says when the card is to see the copied part** (`cached.rs`). On the console it is memory the processor keeps in its caches, which the
  card does not look into, so the engine has them written back over each stretch it is done with (`+0x4E4B670`, a loop of `clwb`, called from 33
  places: the frame heaps and the lasting data once a frame in a job (`+0x2678250`) the card waits for, single draws as they are described). That is
  where the bytes go to the card's copy: 17 MiB a frame on the street, nothing watched or guessed. Reading them over the bus instead cost the card 1.5 ms
  of a frame at 2560x1440 (lists of culled things, cables).
  The engine forgets one thing: `+0x35A3B80` says a draw's block is done and then writes the draw's record of 92 bytes behind it. The function that puts
  the draw into a batch says so again; the record of a draw that goes into none stays in the caches, from where it reaches the console's memory by itself,
  for the caches are small. We say it at the call (`draw_described`). `LARP_PC_RENDER_CACHED_CHECK=1` finds such things: it keeps what was said, and
  at each turn of the frame heaps looks whether what was written by the turn before has been said since, by whom how much, and now and then
  at all of the memory. What is left there are the links between the free pieces of the transforms' pools, which are the processor's own.
* **The frame heaps' turn does not overtake the copying** (`turns.rs`). With each frame the engine counts on (`+0x302810`), starts that job, and soon
  after turns the heaps (`+0x26784B0`: its variables name the memory of the frame after). The job reads the variables as it comes to each heap, and
  nothing keeps the turn from being first; on the console the job was over in time. Copying takes longer: 0.7 ms a frame, and 34 ms in a build with
  counters in every loop. There a job copied heaps that had just begun anew, the frame's own data never reached the card, and it drew with what two
  or three frames before had left: arms without skin for single frames, and in the strand hair's programs numbers of descriptors that are none, which
  lost the device (an MMU fault, always at the same instruction). So what is to be copied is written down at the count, a job takes the oldest frame
  that is left, the counts reach the card's queue in their order, and a turn that would use a heap again before it was copied waits for that or does
  it. `LARP_PC_RENDER_LATE_FRAMES=<ms>` has every job come so much later, to see that it does no harm.
* **The newest bytes win.** Of two that write a line back from a cache none can put old bytes over new ones; of two that copy, one can. The job copies the
  lasting data whole while threads go on with it, so it looks behind every 64 KiB whether somebody said meanwhile that a piece there is done, and
  copies those again.
* **Behind a cable the card fetches the bytes itself, and only those that changed** (`carried.rs`). A processor writes the memory of a card in an eGPU
  box at 0.8 GiB a second, however many threads do; the card reads the PC's memory at 3 GiB a second. The renderer measures the first when it starts:
  below 2 GiB a second what is written for the card (`Space::write`) goes into a ring in the PC's memory, and the copy goes on the mapper's queue, for
  which lists wait anyway. `LARP_PC_RENDER_CARRIED=1` or `0` says it instead.
  Constants (the arena's first 120 MiB) and the tables of addresses are still written in place.
  A frame of a street had 32 MiB so, 28 of them the same as the frame before, and at 848x480 the card still waited for the cable. So a page of the lasting
  data, and of a buffer that only the processor writes, goes only if a mark of its bytes is another than when it last went (and once in 61 times in any
  case). *Not so the frame heaps:* the card writes there too, over a nought the engine puts there anew each time; with the same bytes kept back the picture
  was full of green and purple. Compared with the card's memory in a game, 2,939 pages of the lasting data and 5,800 of buffers had none that was wrong.
  *The way back goes beside the frames* (`carried.rs`, `Ferry`). The rows the title's processor reads in place, 9 MiB a frame, were copied into its memory by
  the frame's last list: 3 ms in which the graphics queue only waited for the cable. That list puts them into a ring on the card now, and a queue for
  copies brings them over while the graphics queue goes on; the engine hears that its batch is through when they are there. On an RTX 5070 Ti behind
  Thunderbolt a street at 3840x2160 (DLSS performance) went from 36.4 to 37.9 frames a second, without Reflex from 39.1 to 40.2.
  `LARP_PC_RENDER_FERRY=0` has the graphics queue do it.
  *What both write goes from a copy on the card* (`Twins`). Seven buffers of a street, 10 MiB a frame, are locked and written as a whole each frame, and the
  card may write into them too, so the whole had to go though 95 to 100 of 100 pages held what they held before. What the processor wrote last stays on the
  card now (64 MiB at most); the pages that changed go there, and the card writes the whole from it. 10.9 MiB a frame through the cable became 1.7.
  *A panel's texels lie on the card too* (`screen.rs`, `Sheet`): the frame rate's panel was read from the PC's memory by its program in each frame, 2.4 ms in
  which the graphics queue stood still. Both together: the same street from 40.3 to 45.3 frames a second without Reflex, from 38.1 to 40.2 with it.
  Where the queue stands still is in the log with `LARP_PC_RENDER_TIMES=1`: "the graphics queue stood still".
  *Constants stay as they are.* Taking a page for them costs 60 us there (the engine reads three words in it), 2 us with the pages in the PC's memory; and
  recording a frame took as long either way, 15.3 ms.
* **The title's own memory is shown to the card only where somebody needs it** (`Space::show`, `Wants`). Some buffers are the processor's and the
  card's at once, without a word when one of them has written; those lie in the title's own memory, which the card reaches over the bus. So do the rows
  of a texture that the processor reads in place (`InPlace`), for as long as the engine has the texture. And so does what is named by an address of
  which nobody said what lies there, or until when: rows for one copy, results of queries and clocks. The piece of 16 MiB around it is opened as a
  whole, but only the granules asked for are shown, and it is kept who needs them and which bytes were named.
* **Streamed memory is not.** Windows opens memory for the card by its address, and then reads the first byte of every page and writes it back (`pieces.rs`):
  what another thread wrote there in between is lost, and the page never goes back to Windows. So only pieces that were opened when they were new are
  shown. In streamed memory lie the dents of cars: the engine makes a mesh's vertices anew, in memory both processors use, when something hits it. They get
  a copy when the engine has filled them, like any other vertices (`Buffers::filled`). And a view of streamed memory that no buffer was announced for yet
  shows the place on the card where that will be. (Until 12-23 each such page was opened by its address. In the log that was "did not go back".)
  What still is says so in the log ("opened by their address"), with who asked.
* **A buffer of the card's alone takes their place** (`Space::hold`) unless a buffer that both use, or something named beside its bytes, lies in the same
  64 KiB. What was named within its bytes was this buffer, before the engine said so, or is gone: no two things lie at one address. The engine writes a
  buffer's views before it says that it made it; a view nobody has said anything about for 0.2 ms shows the title's memory until then
  (`Views::settle`), and when a buffer takes the place the views written before are written again (`Views::moved`).
* Until 12-23 the whole piece stayed shown for good: after a few changes of the lighting's settings its work buffers lay behind the bus, or partly nowhere,
  and the picture was blurred, dark, and took up to five times as long. The log's `space:` line counts what is named and which buffers lie with
  others; `LARP_PC_RENDER_SPACE=1` writes down each (`vtest\named_memory.py` reads that).
* **Memory goes back.** Granules are dealt out of heaps of 4 MiB, the first heaps first; one that nothing was in for 300 frames or five seconds
  goes back to the card (all but twelve), and at once when the card's memory is short. Places in the windows still show a heap's tiles after their buffers went, so before a heap goes those are pointed at
  nothing: they read as noughts, and no stray read finds memory that is somebody else's or nobody's. The field that structures for rays lie in
  does the same with blocks of 2 MiB (`field.rs`). (Until 12-22 nothing went back: at 2560x1440 a trip from the street to the beach left 3.5 GB of
  heaps for 1.4 GB of buffers and 1.6 GB for 0.2 GB of structures, the card's 12 GB ran over, and the game went at 3 to 5 frames a second.)
* **A frame counts only when the card is through with the older ones** (`ends.rs`). What lists used goes to others six frames after nobody wants it any
  more: granules, textures, views and their places, structures for rays, memory for the processor's copies. That is long enough while the engine waits
  for the card, which it lets fall two frames behind. But a loading screen goes by at four milliseconds a frame while another thread still fills a
  list; lists there took up to 58 ms, and six such frames are over in 25. So all these counters go on together (`Renderer::frame`), and only when the
  card is through with every list that was begun before the last three frames that counted (`Submission::through`, which pipelines go by as well). Until
  then a frame of the engine's changes nothing. After ten seconds they go on all the same, and the log warns: there is a list that does not
  end. The log's line with the frames says how many did not count.
* **When there is not enough**, Windows puts some of it away into ordinary memory, and what it put away stays there for a while after there is
  room again. It begins with what counts least, and by itself Direct3D counts only textures that are drawn to for more than the rest: structures
  for rays in a heap of ours went first, and the light then read them from there, at 3 frames a second. So those come above everything, the
  engine's buffers beside the drawn textures (`card::stays`), and the textures of the files are the first to go. Every five seconds the
  log says what lies on the card and beside it.
* **The old pictures go before the new ones come.** After a change of some settings the engine gives up 2 GB of pictures and makes as much in one
  frame. A texture that is given up otherwise waits for six frames to pass; both sets were more than the card had, and who went through such
  settings quickly had one more with each, until there was no memory at all. The engine puts the new ones into the memory of the old ones: so when it
  makes their *objects*, neither the card nor anybody who records for it uses the old ones. That is the moment (`Textures::make_room`, from
  `Hears::made`): when 256 MiB are waiting, the renderer sees to it that no list of its own is begun that the card is not through with
  (`Submission::still`; none can be begun meanwhile), takes the old ones out of every view (the engine's tables have records of them for longer) and
  lets them go. It takes a millisecond to come to that. If it does not in 20, the frames pass as before. A texture somebody still holds waits too.
  The log tells of both (`pictures anew: …`). When a list first *uses* a new one it is too late for this: others are begun by then, and may have
  copies of views of the old. Doing it there lost the card after eighteen changes.
* **One change at a time.** The next change of a setting goes to the engine when less than 512 MiB of the pictures before are left to go
  (`settings::asked`).
* **Nobody waits for memory.** Memory of the card that the processor sees takes 0.35 ms for each MiB to make and 0.25 ms to give back, whatever
  the size of the heap (a heap only the card sees: 0.2 ms). So a thread keeps 32 MiB ready and gives back what is not needed (`Space::work`).
  Putting tiles behind addresses is work of a queue, done 0.1 ms later (`mapper.rs`). The processor needs none of it: it writes through the
  heap's own address. The card's queues wait for it before the next list, on the card, if it is not done yet (`Submission::run`).
* **What is to be mapped goes to that queue in one go.** One call and its signal take 40 to 60 us, for one tile or a hundred, and until 12-23 each buffer had
  its own, under the lock all others wait at: when a street came into sight, 283 of them took 12 ms of a frame of 38. Now it is only written down, and a thread
  that does nothing else takes it to the queue a moment later, or whoever submits lists before that. Of a place that was asked for twice the last counts.
* A buffer the processor fills is copied there when it is made and at each unlock (`buffers.rs`).
* Memory both read and write at any time is shown to the card where it lies (a placed cross-adapter buffer over it). That takes whole granules of
  64 KiB that Windows gave in one piece. The title commits its heap for both processors page by page, so for this mode it is laid out larger and
  committed in granules, and those the card sees are not given back (`system/memory.rs`).

**Never ask Windows about memory (`VirtualQuery`) on a path that runs in every frame.** It walks to the end of the region of the same kind: 136 us for
64 MiB, 2.1 ms for the title's gigabyte. One such question for each word a queue waits for, under a lock, brought the game from 50 to 10 frames a
second. `files::word` reads one without asking.

The programs name constants by an address below 2 GiB. Constants above get a second, short address that shows the same memory.

The stretch of them is 1 GiB, and a granule keeps its second address as long as it has memory, so in a long game all of them are given out (Darner's
logs of 36 players: after 2 minutes to 98). Constants that get none are copied (`kept.rs`), once until they are written again. The copies need low
addresses too: 64 MiB of the stretch are for memory of ours alone (`ASIDE`). Without that the constants were read back from the card for every draw.

The engine wants the memory of its frames in one piece: 120 MiB of the card's and 100 MiB of ordinary memory behind it. Windows chooses the addresses,
so smaller holes are filled for that moment and the place of the second is kept until the first is made (`Holes`). Before, it was tried until they lay
in a row (one to thirteen times), and after 3 GiB all of it was ordinary memory: 4 of 357 starts, slow until the game was closed. The log says so now
(`no 220 MiB of addresses in a row`).

The space spans 47 bits; only stretches that hold something are reserved. A view must begin at a multiple of its element, counted from its buffer's
beginning. That is given by where the buffers begin for all elements but one: **texels of 12 bytes** (three floats). For those there are more windows
over the same memory, which begin one and two granules earlier (a granule is 4 more than a multiple of 12), so that one of the three fits any
address (`Space::on_twelve`). They are made on demand; the log counts their granules.

### Constants

A PC card takes constant buffers on multiples of 256 bytes, the console's on 16. So: constant buffers get memory on 256 when they are made
(`hooks.rs::constants_memory`); the pool of materials' constants hands out blocks on 256 (`pool.rs`, and see Sizes); where the engine asks its allocators for room
for constants of a frame, the number in its code that said 16 says 256 (`on256.rs`, 18 places); constants inside the files' memory are copied once and kept until their 64 KiB are written again (`kept.rs`, which tells by
`Space::stamp`). Whatever is left is copied for the list that uses it and counted (`beside`). Copies of constants that the card itself writes would go
stale; no such constants are copied since they lie on 256 from the start.

### Sizes

The engine has fixed sizes for what it keeps constants in, measured with 16 bytes from one to the next. With 256 they fill up faster, and nothing
of the engine's says so. **Whatever has a fixed size and holds constants has to be watched.**

* **The pool of materials' constants** had 18 MiB, of which the old path used 3 to 13. With blocks on 256 it ran full within four minutes, in
  one burst of 18,000 blocks as the camera came close to the player. The engine's own way of taking a block then answers with the address 16
  bytes before the pool and marks everything up to its cursor as taken for good. Now it has 64 MiB: the engine reads how large the parts of
  the frames' data are to be at one place (`+0xA943918`) and how they are shared out from a list of numbers in KiB (the eighth of the first
  argument of `+0xCC8170`); both are raised before it reads them, and the block, the pool, its map and the views of all that come out right by
  themselves. When it is full all the same, everybody gets the same spare piece at its beginning: a wrong colour, not a wrong write.
* **Pages of the frames' memory** (216 of 128 KiB): a thread that finds none sleeps a millisecond at a time until the card is done with the oldest
  one. A street takes 65 a frame. The log says how long threads waited.
* **The frame heaps** (draw records, transforms, lists of instances) stop the game when they run over; they hold no constants. The log has the
  most a frame used of each.
* **Memory for lists**: one object for a page, see Submission.

## Textures

`textures.rs`. A target, a depth texture or one that shaders write is a texture of ours, made from the engine's description in the PC's own layout
**when something is first done with it**: it is bound as a target, copied into, or a barrier of the engine's says that shaders write it next. The
engine makes 1,190 of them while it starts, 4 GB at 2560x1440 (on the console, too, their memory is dealt out up front); a frame works in 380 to 540, about half
of that. Views written before show nothing; `Views` notes them by the object, and `Views::born` writes them anew when the texture is made. A use
that is missed shows as something missing in the picture, never as a card that stops. The log counts the textures nothing was done with yet and
those of them that have a view for shaders to write. One of the game's files that is copied into becomes ours at its first copy, and begins as the
file's: what is not copied over stays.

A depth texture cannot be written by shaders on a PC. One the engine writes so has a twin for each plane (`Tex::twins`) in a plain format; it is copied
there before and back behind. The engine's formats 118, 119 and 120 are depth formats that are read as 32-bit, 16-bit and packed ones.
(The light classes depend on it: a program writes each block's class into a depth texture, and the lighting's draws test for "equal". Without the
twin whole blocks of 128 pixels stayed dark.)

### What the processor reads

The game's code reads a few textures the card draws (the exposure, what lies under the crosshair, a map's tiles). It lays exactly those out in plain rows
(word 11 of the description is `0x100`), one level and one slice; 68 at the beach. At the end of a frame in which the card wrote one, its rows
are copied to where the title expects them, over the bus into its own memory (`Tex::in_place`, `Recorder::rows_in_place`): 9 MB and 0.38 ms a frame. Items
of the engine's that read a level of any other texture are copied into a block of the title's when the engine asks (`copy_item`). The title reads
either a frame or more later, without a fence.

## The files' textures

`files.rs` (the books), `files_card.rs` (memory, textures, the queue that copies), `files_tiles.rs` (how a texture lies in its bytes).

The engine streams a texture's levels by itself: it decides which it wants, asks its storage queue for their bytes, and writes the views. The
functions in which it took, grew and gave back their memory are replaced for good (`engine/textures.rs`), so there is no console memory for
them on the PC: where the engine kept an address it has a **handle** (`handles.rs`), which they put where the engine's own
streaming put an address.

| | |
|---|---|
| whole | all levels from one on, read as one piece; a texture that gets finer gets a new handle |
| in place | grows and shrinks under the same handle, one read for the new levels, or one for each level and slice |
| loaded | came whole with its resource; the title's memory is free as soon as the handle is there |

A handle has a row of **changes**: the levels it is to have next. The way of one:

1. Its reads land in ordinary memory of ours (`Blocks`). Requests come in any order and may overlap; bytes are counted once.
2. The thread that brings a read's last byte finds the levels that lie whole in it and lays their tiles out in rows (`Read::lay`, about 2 GB/s for
   each thread), in buffers the card can read.
3. When all reads of a change are there, and it is the handle's oldest, it is completed: a texture for exactly these levels, filled with the rows
   and with the levels the older texture has. If a read failed, or levels in between never came, the older one stays. What is whole is never given
   up for something that is not.
4. The thread `pc-files` makes the texture and sends the copies to a **copy queue** of its own. When that has passed its fence, the slots that show
   the handle are written anew (`Shows::arrived`). No list of the frame waits for it, and no slot shows a texture that is not finished.

Such a texture is written by nobody once it can be seen. It lies in the layout COMMON for good: no barriers.

**Work that is done only once** must not find a texture that is still on its way. The engine copies tiles of a map out of a texture it has just
loaded, once, and lets go of it; on the console the bytes are there by then. A tile copied from nothing stays empty (a patch of the sea was
missing at the beach, in two visits of ten). So a slot says that something is coming (`Views::is_coming`), and a draw or dispatch that is about to
read it waits (`Views::bring`), up to 50 ms, for one that is on its way; never for one that is not there at all.
`LARP_PC_RENDER_LATE_FILES=<ms>` makes all of them late, to see what depends on it.

Those who bring a texture stand under the engine's threads (`render/lend.rs`): with every processor busy such a thread may not run for a while. So whoever
stands still for one lends them a rank above the engine's as long as he waits.

Whole textures nobody shows any more are kept by their name in the files and their first level, for as long as Windows says the card has room (1 GB is left
to everybody else), the oldest go first. When the engine wants one again nothing is read.

Memory comes in heaps of 64 MiB, dealt out in steps of 64 KiB; textures whose finest level has at most 64 KiB come from heaps of 4 MiB in steps of 4 KiB. The
first heap with room is taken, so that the last ones run empty and go. When the card is short of memory, and when many heaps have holes, the textures that are
left in the emptiest move together: each is copied into a new place, its slots change over, and the old one goes when the last list that read it
is done. (A trip into the rain went 824 MB over the card's memory before, 52 MB with it.)

**Nobody hands a slot what it is to show.** A slot hears "look again" and looks itself, under its own lock (`Shows::arrived`, `awaited`: they get a
function to ask, not an answer). Two threads that each carry an answer of their own time to a slot may arrive in the wrong order: the older one stood
there for good, and draws waited 50 ms for something that had come.

Textures of the game's that lie in its own memory at a plain address (about ten in a frame) are read from there by the same books: when the engine makes
an object there, when it closes a lock it wrote through, when its film player has a picture ready, and now and then, for what nobody says.

## Views

`views.rs`. The engine names a view by its number in one heap of its own; slot `n` of the card's heap is view `n`, written when the engine writes
the view's record. Programs read a table of words, one for each entry: the slot, or the short address of constants. The words of all persistent
views lie in the engine's order, so its ready tables need no copy at all. A table the engine puts together for a draw is a run of words of ours.

| slots | what |
|---|---|
| 0 .. 606,781 | the engine's persistent views |
| 606,782 | nothing (null) |
| 606,783 | the arena, raw |
| 606,784 .. +3 | tables, shifts, null, strides: the table every root signature has |
| behind | a ring for the views made for one draw |

A raw view on the PC begins at a multiple of 16 bytes; the rest is a shift, which stands in the word of a table and in `t253`.

### Records

The engine keeps a record of 32 bytes for each view and has its device write it (`Writer`). Ours (`records.rs`) are a tag, the kind of view, and all
that a view needs, with nothing to look up elsewhere. Copies of a record are as good as the record. The functions in place of the title's
streaming write views of handles without a device; they come to the same `Writer` (`pc_interop::own_views`).

**A record outlives what it is of.** The engine keeps copies in its ready tables and never says that one is old. On the console such a record shows whatever
is in the memory by then, which does no harm. Ours name the object, whose address is used again, so a record says which of the objects at that address it
means (`resources::Name`: 16 bits that count them). One that is gone shows nothing. (When a setting makes the engine set up its pictures anew, some
2,300 records of that kind are read in a second. Before they had the count, one of a stencil came upon a buffer, and the card's device was gone.)

**No view reaches the card that it could not make**, for it answers with the loss of the device: a texture is asked for its dimensions, levels, slices and
formats first (`Tex::view`, `Tex::target_view`, for the files' textures `files_card.rs`), and the card for the formats it reads buffers in.

**Places of single views go back late** (`given_back.rs`). The engine takes them from a list of free places and gives one back while lists that read it are
still on their way; on the console a counter of the queue holds it. Ours keeps what was given back for as many frames as the card may be behind and
then puts it on the engine's list: 1.3 million in five and a half minutes of driving between two places, at most 38,330 held at a time.

### Copies of records

**A persistent view is always in the slot with its place's number.** Many programs index the heap by such numbers out of the game's data, so nothing may
stand elsewhere, and nothing else may stand there.

The engine fills its ready tables with copies of persistent records. A place of a table need not have a view of its own then: it may **borrow** the slot of
the place it was copied from (`places.rs`). But the engine also makes views in one scratch place, copies them and uses the scratch place again. So a
borrower keeps to the slot only for as long as the view in it is made from the very words the borrower holds; it gets a view of its own before the
lender's slot is written with other words. Nobody borrows from a place that changed within the last 120 frames. (Without this rule a table named
whatever the scratch place held last: the sky's light came out orange.)

## Barriers

`layouts.rs`. Every texture is in the layout `COMMON` at both ends of every list of ours. In a list, three things leave it: what shaders write
(the engine says so by its barriers and by first uses), targets while they are bound, and depth. A barrier of memory waits for everything before it.
A texture's change of layout names exactly what is done in the layout it is written in (`Layout::uses`): with "anything by anybody" on both
sides such a change costs the card 2.6 us, with the use named 0.5 us, whatever else is in the call (`barriers_cost.rs` measures it). With 2,000 to
3,000 changes a frame that was 1 to 1.6 ms.

**One draw waits though the engine does not ask for it**: that of the lit windows of far houses (`Program::waits`, pixel program a09dcf112c9345a7). A
dispatch chooses which are seen and writes the draw's numbers too. Found and mended in vodka's engine before this one by BUZZARDGTA (vodka #4360, issue
#3340; the barrier is Obuk0's), and lost when the engine was exchanged. Without the wait windows flashed at night. In one shot of the first cutscene (RTX 5070 Ti, 3840x2160, DLSS performance
and frame generation 4x, pictures of the desktop) a lamp and two white windows went out 11 to 18 times in each of five runs, and in none of three with it. They are not
there at all then, and neither are they with a wait before every draw and dispatch (11 to 15 fps): what was wrong was that they were lit. The wait comes some two
times a frame; no change of the rate was seen (28 to 36 fps in both). Not tried on an Arc.

Not explained: in the same cutscene a neon tube and the foot of a sign at a hotel go out together for a picture or two, with the light they
throw on the wall. That was so in 2 of 11 runs, 11 times in each, once with the engine as it was and once with both changes above. It may be how the title wants it.

## The recorder

`recorder.rs`: one for each context of the engine. It opens a list at the first command, compares the context with what the list has, and sets
what differs. A draw waits for a pipeline that is not made yet, up to ten seconds: the engine draws many things once and keeps the result, and a draw
that is left out is missing for good. Two kinds can be late (`Pipeline::can_be_late`), as in VODKA's old renderer. Things of the world in the picture itself
are drawn again with the next frame. And of each vehicle or person that comes the colours are drawn once into 16 by 16 texels, probably for the light it
throws back: one that is missed costs a tint at most. Both are waited for once, for 50 ms, which is enough for what comes from disk; if the driver has to
compile it, the game goes on, and the thing appears when that is done. Before, a frame stood still for as long as the driver took, 6.5 s for one skin on
an Arc B390. `LARP_PC_RENDER_WAIT=all` waits for those too, `=0` for nothing. What cannot be drawn is counted by reason, and the first of each reason is logged.

The recorders of the engine's threads share no counts: each has its own and hands them in when a list ends. Adding to a shared one from eight threads
at each draw cost a third of the frame.

Corner cases that are the console's: rectangles are three corners (`Rectangles`), fans and quads use the engine's own index buffers, a part of
each quad of pixels is drawn by the program's own form for it (stage `Quad`).

**The words of a draw are no root constants on NVIDIA's cards** (`card::stale_constants`): they lie in memory of the list's own, behind a constant view.
The driver makes versions of a program with root constants built in that stayed the same for a while, and picks such a version for draws that have others.
On an RTX 5070 Ti (driver 621.47) thin lines hung from the hair of bare legs, and a panel was drawn in stripes ("Panels"); how it was found is in
[NVIDIA_EGPU.md](NVIDIA_EGPU.md). LarpCity had met it with mesh programs (black cars and faces, its #2811, by way of VODKA Continued d45aa95b) and adds a
nought the driver cannot foresee to each such word instead. Dispatches keep theirs: nothing wrong was ever seen there. It costs no frames (38.1 to 38.8
against 37.7 to 38.5), up to 144 pieces of 64 KiB a frame instead of 20, and every pipeline that draws is compiled once more after the change.

## Pipelines before play

The engine creates every pipeline it has while it starts, some 84,000, and never says which it will draw with; it draws with a few thousand. The first
compile of a pipeline takes the driver 100 to 400 ms, and with `LARP_PC_RENDER_WAIT` a draw stands still that long: the first visit to a place
stuttered for half a minute. So, as other games of the PC do it, everything is compiled before play and kept:

* **`compiled.rs`: what the driver made** (its "cached blob") is kept in `pipelines/pc/` of the cache folder: `pipelines.bin` with the blobs one
  behind the other, `pipelines.list` with a line of 48 bytes for each. Both only grow, a blob first and its line behind it, so breaking off costs one
  pipeline at the most. They begin with the card, the driver's version and the build of Direct3D (the program's own, `D3D12\D3D12Core.dll`; what
  one build kept another refuses, Windows' own too): with another one both begin anew. The name of a blob is made of the
  pipeline's description, its root signature and the digests of both programs, so a changed program makes only its own pipelines compile again.
  A blob the driver refuses is counted and made anew. From disk a pipeline takes about a millisecond, but only if its other half is there, too:
* **The other half is with Windows.** The blob has the first half of the compiler's work, five sixths of it. The code the card runs is the second. The driver
  gives that to Windows, which keeps it in a folder that belongs to the path of the program (`D3DSCache\<number>` in the user's `AppData\Local`), and
  no call says whether it has one. Where it is missing, a pipeline with a blob takes 14 ms in the middle and up to 660, and for each the driver's own threads
  ("D3D Background Thread") go on for 0.28 s behind the game's back. So `finished.rs` writes down the names of those that were made in a program at this
  path (`finished-<number>.bin`, beside the blobs). It begins with the time Windows' file was made: if somebody empties the folder, as Windows
  offers when it tidies up, there is another file afterwards, and nothing counts as finished.
* **And Windows' file is not always at hand.** It is a database that every lookup of the driver's goes through. While the game runs the driver compiles some
  programs again by what it saw of them, and puts them in there; once a minute or so Windows works 4 MB of its journal into the file, which takes 60 to 90 ms on
  this PC's disk, and whoever looks for a program meanwhile waits that long (`D3DSCache.dll` holds a lock; seen in the stacks of the long frames of 12-23). In
  22 minutes of driving this made nearly all of the longest frames. Seven of ten programs made in that time had been drawn with before and were only not
  there. So all of those are made at the start, and stay (below). For one a draw waited 20 ms and more for, the log says how much of that its thread was at
  work: next to nothing means that it stood at that lock.

  What was tried with 568 pipelines that had been drawn with, on one thread, each time in a program at a path the driver had never seen
  (`trial.rs`, 12-23, driver 621.47):

  | | made in | the driver's own threads |
  |---|---|---|
  | with our blobs | 27.5 s | 160 s |
  | the same program started again | 0.9 s | 1.4 s |
  | with blobs taken anew when the driver was through | 26.9 s | 157 s |
  | from a library of Direct3D's (`ID3D12PipelineLibrary`) | 26.9 s | 157 s |
  | started again without the driver's own file (`NVIDIA\DXCache`) | 0.9 s | 1.4 s |
  | started again without Windows' folder | 27.3 s | 158 s |
  | started again without blobs | 118.5 s | 1.3 s |
* **`ahead.rs`: what was drawn with** is written down in `drawn.bin` when a draw first wants it, and every two minutes which of them were drawn with
  since. The next start makes them, three quarters of what may stay (below), behind what draws wait for: what was drawn with last first, because that is
  where the player goes on.
  (The lists of the last minutes begin so that a version that does not know them passes over them. When there is too much of them, a start writes the
  file anew in the order they say.)
* **Not all stay.** The driver has 0.3 to 0.5 MB of ordinary memory for a state, none of the card's. The engine's 84,000 are out of the question, and all
  that was ever drawn with grows with every hour of play. So 4,096 stay at the most, 8,192 on a PC with 32 GB and 16,384 on one with more
  (`LARP_PC_RENDER_PIPELINES=<n>`): once a second
  (`Pipelines::turn`, the thread `pc-pipelines`) those nobody wanted for longest go, but none that a draw wanted within the last minute. When a
  draw wants one again it is made from disk, in two thousandths of a second. The driver does not give the memory back to Windows, but takes it for the
  next ones: 4,454 pipelines made one after the other took 1.1 GB when 1,000 could stay, and all of them together 2.0 (`ahead.rs` has the test that
  measures it).
  * A draw first notes the turn in the pipeline and then looks for its state; who takes the state away takes it first and looks at the note then. So one
    of the two always sees the other. A draw that finds none asks for it behind the same lock the state is taken away under.
  * A list does not hold on to the states set in it. One that was taken away goes when the card is through with all lists begun before that
    (`Submission::through`).
* **`prepare.rs`: the step before play.** What is kept is of use to one driver only, so a first start and every new driver leave nothing. The start then has
  everything compiled that the engine is known to create, and shows a window (`panels/waiting.rs`): how far it is, how long that takes, and "Play now" for
  whoever does not want to wait. What is done by then stays, and the next start goes on there.
  * Whether something is missing takes two seconds to find out (the lists have 111,000 pipelines, and each asks for its programs in the pack). From a hard
    disk it was 36, so the pack is read ahead there, in order: 6. Once nothing is missing, `ready-<number>.bin` says so (a number for each path the program
    was started from), with a name made of the card, its driver, the build of Direct3D, the pack and the lists, how long the list of what is kept was, and
    which file Windows had its half in. With that a start looks at six files.
  * Another process compiles: this program once more, from the same place, because of Windows' half. So what the compiler takes of memory goes with it. It
    runs below normal priority, on all of the processor's threads but two. The two share a page of memory: how many are done of how many, whether the game
    wants to begin, and at the end which files the driver and Windows have something of it in. If the game goes, the other one does, too, and one that
    gives no sign of life for two minutes before it has said how much there is to do is ended.
  * How far it is goes by what is left to do and not by how many: a pipeline whose two programs the driver has just had takes it 3 ms, the first of a pair
    220 on average and one of the large programs of compute 15 seconds. The driver's time goes with the length of a program's code
    (`Pipelines::work`: so many milliseconds for each KiB, by kind), and what is expected this way was within 5 % of what it took.
  * With less than a minute of one thread's work missing there is no window, unless it takes longer than six seconds. What this PC's own list has (below)
    is compiled beside the game, a few after each run.
  * The window stays until the game's own is in front: otherwise Windows gives the foreground to another program, and the game begins behind that one.
  * `LARP_PC_RENDER_COMPILE=<threads>` (1: all of the processor's but two) starts a process that only does this and ends, by hand as well.
    `LARP_PC_RENDER_PREPARE=0`: the start does not look.

  Known is what this PC saw (`created-pipelines.bin`, which grows with every run) and what any run saw (`<name of the pack>.pipelines` beside
  the pack, in the same format). It takes both: the engine makes nearly all of its pipelines while it starts, but some only where it needs
  them. A trip over the whole map met seven that a list of 83,600 did not have; the lists of four caches together have 99,168. In order of how much
  they are wanted: what was drawn with, what shares its programs, the rest, and at last the forms with the quad mask (what fades in or out is drawn with
  those) of every kind that was ever drawn with it. Among those that are wanted alike, first one of each pair of programs, the largest first, and then all
  the others, which cost next to nothing by then; so no long one is left for the end, when only a few threads would have something to do. All 99,162 took
  8.5 minutes with 14 threads (on a Ryzen 7800X3D, 12-23), 3.2 GB of memory at the most and 2.2 GB on disk; breaking off and beginning again is fine.
  Six cannot be made: a pixel program without a plain form. Where the blobs are there and only Windows' half is missing (the program lies somewhere else
  now, or the folder was emptied), 111,426 took 2.9 minutes and 1.0 GB in Windows' folder.

* **What the engine makes only now** (`met.rs`) and no list has goes to the threads for pipelines as soon as it is created, so that they compile side by
  side. Before, each was compiled when a draw came to it, and a frame that drew with seven new ones waited for one after the other: on an Arc B390, with
  the seven of a real case, 26.9 s with three draws left out against 8.2 s with none.
  * Nobody asks for the window's messages meanwhile. Windows took the game for dead then, and it was closed; so Windows is told not to look
    (`DisableProcessWindowsGhosting`), and the game's own watchdog hears that all is well for as long as something is being compiled.
  * After 0.4 s of that the player sees how many are done (`panels/compiling.rs`), in a window of its own at the top of the picture: that one stands still.
  * Intel's frame generation compiles programs of its own as the window's buffers are made, before anything is shown. Most starts wait 1 to 2 s
    for it; one waited 16 s (the first with 2x after 6x; a first one with 3x did not), and 35 s were measured the first time on a driver. The same window
    says so. How far it is the library does not tell.
  * Until the world is drawn, VODKA's mark, with a small "G3" at its corner, stands in the middle for as long as there is nothing to see: no picture yet, or one of a single colour
    (`screen.rs` looks at every eighth, without waiting for the card).

  Making only what is likely to be drawn with is no way out: of 368 pipelines that a drive through the city met for the first time, 120 stood among the
  first 16,000 of that order and 139 among the first 64,000.

The driver keeps something of its own besides, in files that belong to the path of the program, too (`NVIDIA\DXCache`). It can be told not to
(`ShaderCacheControl`) only where Windows is set up for developers; the start's line says which (`driver.rs`). It opens its file at the first pipeline it has
to compile itself, and reads it whole. With one of 4 GB, which is what compiling everything once left, the game stood still for 2.3 seconds in the
middle of play and had 3.6 GB less memory from then on; and it is of no use to us, as the table says. Hence:

* the process that compiles says at its end which files these are, and the game deletes them before the driver has opened them there;
* at every start the driver gets a small program to compile that it cannot know (`driver::wake`), so what it loads and opens, it does then.

`LARP_PC_RENDER_KEEP=0` does without all of this.

**What a start costs can be tried** (`trial.rs`): with `LARP_PC_RENDER_TRY=<folder>` the process of `LARP_PC_RENDER_COMPILE` makes pipelines as a run does
instead, and writes how long each took into `trial.csv` there, and what it could keep of them into `trial.kept`. `_MOST=<n>`: so many of those drawn with
(1,000); `_PART=<from>-<to>`: of the step's whole order, on all threads; `_FROM=<trial.kept>`: with the blobs of another trial (an empty file: with none);
`_LIBRARY=write` or a file: with a library of Direct3D's; `_WAITS=0`: ends without waiting for the driver's own threads. It says nothing true about a first
time in a program at a path that was there before.

### Samplers in programs

Most of the game's programs have samplers of their own ("static" ones, in the root signature). NVIDIA's driver has a table of all different ones, in the
order it hears of them, and what it compiles has their places in that table in it. So has what we keep, and the driver takes it in the next run
whatever the places are then: the pipeline reads through other samplers, and neither an error nor the log says so. (Seen as few colours and
blotches on faces: the table the last pass looks colours up in was read without mixing. The driver's own files do not have this mistake.)

Hence `sampler_places.rs`: the 27 samplers of the game's 27,649 programs are named to the driver before anything else is made with the device, always in
one order, and stay. **The list may only grow at its end.** A pipeline with a sampler that is not in it is not kept. And because somebody else may
have been first, an overlay or a mod, one program is kept with the others (`places.bin`) that reads through all 27 and has to read what it should;
if it does not, the kept pipelines are left alone in this run, and the log says why. That takes 5 ms.

## Structures for rays

On the console the engine builds these with programs of its own, in the console's format. Ours are the card's: `rays.rs` (memory and what is in it),
`structures.rs` (the builds), `hooks_rays.rs` (the engine's fifteen places: memory, sizes, release, files' structures, and the build, copy and unpack
functions of both kinds of contexts), `shaders/rays.hlsl`.

* **Memory.** The engine asks for memory for a structure and gets an address of a reserved buffer of ours (2 GiB, filled as it is dealt out). It is
  the card's own address, so the engine's instance descriptions and views name the right structure without any translation. Sizes come from the
  driver.
* **The engine's arena.** Structures that change each frame lie in one stretch the engine deals out itself; it gets a stretch of the same buffer.
* **Structures of the game's files** are in the console's format. What we build comes from the geometry the file's record names, at the time the
  engine asks for the copy.
* **Packed geometry.** Triangles packed by the console's tool and positions of 8 bytes are unpacked on the card before the build
  (`triangles`, `corners` of `rays.hlsl`).
* **Corners.** One program (reflections) also looks up where the corners of the triangle lie that a ray hit. Each structure of triangles has them
  in a pool (`u254`), and a top level has a list, one word for each instance, of where (`u248`, `u249`). The word is `all ones` where there is
  none: the program has a path for it.
* **Smaller copies.** A finished size is written into the engine's own buffer for it; nought there means "not yet, ask again". On NVIDIA cards an update
  neither carries the flag for this nor asks for a size: the driver may hang.
* **What cannot be built** becomes an empty structure and is counted, so that rays come through.
* **An entry's address says nothing about which structure it is.** The engine keeps its entries (one a structure) in two pairs of hash tables and
  carries those in use over from one half to the other each frame, so the place an entry stood in belongs to somebody else soon after. What was not
  carried over goes on a list, and the function that works that list off is the only one that gives a structure of a file back. Ours are given back
  there and nowhere else (`hooks_rays.rs`). (Until 12-22 a structure was also given back when a new one came to the same entry: other builds
  got its memory while instances still named it, and in some runs a piece of far scenery stood over the street and kept the sky's light out.)
* **What rays are traced for can be left out by part** (`ray_parts.rs`): reflections, light from other surfaces, shadows. The 54 programs that trace are sorted into these; one of a part
  that is off gets the empty structure in place of the engine's, so its rays miss. Structures are built all the same. With the light off, the estimate below takes its place; with
  reflections off, it answers their rays. The parts, and which program is in which, are PengVIn's (Panzanella, `host_rt/parts.rs`, GPL-3.0-or-later).
* **Lists of instances are cleaned** all the same, as a guard: a card's builder may never come back from an instance whose address is no structure.
  The build takes a copy of the list, in which `instances` of `rays.hlsl` has struck out (address 0) every instance whose structure is not a
  built one of ours or that lies nowhere. The list of places tells: `all ones` is "no structure here", one less is "a structure without
  corners". It is marked when a structure is given back. With the crash record on (`LARP_D3D12_DRED=1`) each such instance is counted with its reason:
  there should be none.
* **Addresses as numbers.** The 13 programs that trace also read their structure's address (they compare it to tell what a hit is in). The word
  comes out of the same view (`Source::Address`).

A program names a structure by a view in a table; it is bound as a root view (`t248` and on). `rt_pack.py` of the notes puts these rows into the
binding data. `LARP_PC_RENDER_RAYS=0` builds nothing: every structure is an empty one.

**Programs written by hand take a table's word as a view's number** wherever they do not read constants with it. The binding data has to
name those entries (`slot_views`), or the recorder hands out the short address the other programs understand as well, the program looks up
an empty view and reads zeros. Six of the 13 are such programs. (Until render-3.pack those rows were missing: every ray of the reflections and of the shadows that go with
them began at "not a number", which looks like glass that reflects nothing but sky.)
Which entries those are is read out of the compiled program (`table_reads.py` beside the pack's tool): every load from t252 is followed back to the word of `b0` and the entry it belongs to, and
an entry counts as "a number only" when nothing asks for its top bit. All 64 programs of the game that trace rays are written by hand or converted and in the pack since render-4.pack, with them
the six that do not convert at all (their data comes from their `.interface` files), so no program of the game is missing.

What to look at when rays go wrong: `LARP_PC_RENDER_LOOK=rays` with a `shot` keeps all structures of the frame, each one's life (`-past.txt`), the lists of
instances and the corners.

### Light without rays

With no structures the engine's programs find nothing and leave the sky's light everywhere or none. `estimate.rs` puts an estimate there. It is Darner's (by
TrustNo1, git.gtahub.st/TrustNo1/Darner, GPL-3.0-or-later), with its defaults in the place of its options:

* Behind the program that keeps the light of the visible surfaces, that light goes into 64x36 cells with where they are (`keep`, `mean`).
* **What was seen in every direction of the world is remembered** (`remember`, `surround`: 32x32 directions, how bright and how far off), also when the player looks elsewhere. The
  engine's own probes send their rays all the same and find nothing; behind the program that gives those the sky's light, each gets what was seen where it goes (`answer`). The
  engine then makes the light of surfaces as it does with rays, and the next step's picture is left as it is (`raise` is skipped). The camera is read from the engine's constants for that.
* Before the next picture is lit, 160x90 points gather it, by how much of what is around each the cells cover (`place`, `gather`, `gather_more`). It goes
  into the picture behind the program that resolves the light of surfaces (`raise`), and into the air of rooms (`clear_air`).
* Rays of reflections that found nothing reflect nothing, or floors seen at a slant would be white with the sky. Water keeps its sky.
* The light the engine measures for a phone's screen, and what mirrors show, is no less than the light around (`measured`, `mirror`).
* One pass is left out: what the frames before had of the layer one sees through. Without rays glasses glow indoors with it.

A program is known by the sum of its bytes (`ROLES`); one with another sum is not followed, which the counts say.

**It only knows what was on the screen:** where nobody has looked yet it guesses from what is beside that, at half the light.

## Copies

`transfer.rs`: clears with the values the engine keeps for them, copies between textures, buffers and rows of texels in memory, and queries with
heaps of ours whose answers go where the engine reads them.

## Submission

`objects.rs` (what the engine takes for the console's queues, lists and fences) and `submit.rs` (what goes to the card).

The engine's lists are the order. A list of the engine's is an object of ours with a row of orders in it: run this list of ours, wait until a word is at
least so much, write a word, tell when the card is here. Our recorder's lists are filed there as they end; the waits and writes come from the
engine's own code, which calls the list's methods for them. When the engine gives a list to its queue the row is taken out at once: it uses the list
again right after the call.

The queues: one for graphics and four for computing, each a queue of the card's. `Submission::go` works the rows off: what follows one another without a
wait goes to the card in one call (110 calls a frame before, about 5 now).

* **Words.** The engine's waits compare for "at least", and its values only rise; each word is a place in the title's memory. A write behind work of ours
  becomes a signal of the queue's fence, and a wait for that word a wait for the signal, on the card. A wait for a word the processor writes
  (one a frame) holds that queue's row back until the word is there.
* **Whoever sleeps on a word has to be woken.** On the console the engine's threads watch the memory of a word; here they sleep on it (`Word::wait`, in
  place of the engine's `+0x4FB0A90`), so `Word::reached` stores and wakes. Without the call they woke by their time-out: 40 frames a second
  instead of 47. The log says how many waits ended which way; "not woken" has to stay at nought.
* **Allocators.** The engine has an object "memory for lists" for each page of its arena (216 for each kind) and nobody there checks for an empty
  pool. Two noted on one page are one too many when many threads record, so `tokens.rs` gives the older one back. Ours are only there to be asked for: the
  allocators of our lists are the recorders'.

What this brought: the frames of a still camera follow each other within 0.1 ms (2.3 to 2.8 ms before), and computing beside the graphics works
(50 frames a second at the beach against 47 without, with five recording threads instead of eight).

## Intel's cards

Found on an Arc B390 (Xe3, within the processor; drivers 32.0.101.9175 and, for vodka, 9261). `card.rs` knows the vendor, and what is said here is on by
itself with Intel's cards alone. Much of it is vodka's, larp-on-arc's or D4ZH's, as the commits say. How it was found, the numbers and what turned out to be wrong:
[INTEL_ARC.md](INTEL_ARC.md).

| What went wrong | Why | What we do |
|---|---|---|
| The compiler ends the process or gives the card up, by chance | programs that write nothing and ask their quad before a kill (shadows with alpha) | the pack's shadows let every lane go on past the kill; compiling before play is started again as long as it gets further |
| The card is lost at the first structures for rays | the global barrier around their builds, on a queue for dispatches also the builds themselves | a legacy barrier for writes of anything, and the four compute queues are queues for everything (`LARP_PC_RENDER_COMPUTE`) |
| The card is lost over addresses of the driver's own | the memory a list has with the driver grows while the card is at work. What meshes and dispatches are given goes into pieces of 4, 8, 16, 32 KiB and so on, and the card stops where the next one begins | the lists are made at the start and filled once (`LARP_PC_RENDER_LISTS_AHEAD`), and they are cut (`LARP_PC_RENDER_CUT`), so that none outgrows that; what builds structures for rays counts, too |
| The card reads far behind a buffer of constants | lanes that sit idle read at a place they work out, and a buffer bound by its address has no size | such buffers come through the tables (`hustler-pack`, `sized`) |
| The engine crashes in a minute, each time elsewhere | the card writes whole lines of 64 bytes back into shared memory, over what the processor wrote beside them | such memory has its lines for itself ([PC_SYSTEM.md](PC_SYSTEM.md), "Memory") |
| Textures stay coarse | the card names 128 MiB of its own | the PC's memory counts as its |
| Dispatches run one after another | the driver, on its graphics queue | each is an indirect call of one (`LARP_PC_RENDER_OVERLAP`) |
| What a copy wrote is not there for what comes next | the driver waits for nothing at a global barrier for "anything by anybody" | a legacy barrier for writes goes before it (`LARP_PC_RENDER_LEGACY_WAITS`) |
| Shadows lie in stripes | vodka's hand-written lighting programs have nine bits for a tile's column, the translator read eight | it knows both (`emit/by_hash/wide_tiles.rs`) |
| Barriers for depth take 4 us a pair | those that say exactly what is done; the work in them is needed | nothing: one for anything by anybody takes 0.2 and leaves it out, and the picture falls to blocks |

## XeSS

`upscaler = xess` (`LARP_UPSCALER`) has Intel's XeSS make the picture as large as the screen, on any maker's card; `upscaler_scale` is the part of the width and height
the engine draws. It answers for the console's upscaler, by that one's own functions (`xess.rs`), and the engine is told to choose it on either console
(`engine/small.rs`). `frame_generation` (`LARP_XESS_FG=<pictures for one>`) shows generated ones between the engine's: the window's buffers are Intel's then
(`xefg.rs`), and a present of ours is several of its. Both need a start anew. The libraries (`libxess.dll`, `libxess_fg.dll`, `libxell.dll`) are Intel's and not in
the repository: `LARP_XESS_PATH`, or `xess` beside the program.

`upscaler_mode = dynamic` lets `hold.rs` choose the part: it starts at half of the width and height, goes down to 0.42 and a third after eight seconds in
which the frames took longer than a thirtieth of a second, and up again in a menu or while the game loads, if there was time to spare before. A step that
won nothing is not repeated for two minutes. The title makes all pictures of its frame anew for another size, by its own function (the byte that asks for
it is known to `engine/small.rs`); that is a pause of nearly a second. So is any change of `upscaler_mode` during play. The title compared every page of
every such picture with every page of every other to find the shared ones; `engine/shared_pages.rs` marks them in a table instead. No prepared pipeline
depends on the size.

Intel's own limit on an Arc is 4x. Started with 5x or 6x, `xefg/limit.rs` raises it in the memory of the loaded library; a build of it that it does not know
stays at 4x, and with 4x or less nothing is touched. **Intel's licence does not allow changing its library**, so whether to use these two is up to whoever
runs the program. That the library has such a limit to raise was found by FakeMichau (dlssg-to-xefg, GPL-3.0).

## DLSS

`upscaler = dlss` on a GeForce RTX (`dlss.rs`): the same calls of the engine as with XeSS, answered by NVIDIA's Super Resolution. Its frame generation and
Reflex go through Streamline (`streamline.rs`, `reflex.rs`). NVIDIA's libraries are not in the repository: `LARP_DLSS_PATH` and `LARP_STREAMLINE_DIR`, or `dlss`
and `streamline` beside the program. `LARP_DLSS_PRESET` names another model (`J`, `K`, `L`, `M`, or `default` for the driver's choice); the usual one is M
in Performance and below, K above.

**Ray Reconstruction** (`ray_reconstruction = on`, `LARP_RR=1`, `nvngx_dlssd.dll`; `rr/`) takes the noise out of the traced light and makes the picture large in
one go. A pass of ours (`shaders/rr_guides.hlsl`) gives NVIDIA's model the surfaces as it wants them, from the engine's own textures: which these are is seen
at the engine's programs that write them (`rr/behind.rs`). It can be switched during play. Where something it needs is missing, a frame is made by Super
Resolution, and the log's line about DLSS counts both. `LARP_RR_PRESET` names its model (F). For tests, each is one thing it is told: `LARP_RR_HIT`,
`LARP_RR_SPECULAR`, `LARP_RR_TOKSVIG`, `LARP_RR_RESPONSIVITY`, `LARP_RR_GUIDE_JITTER`, `LARP_RR_PREV_DEPTH`, `LARP_RR_SKIN` (`rr/mod.rs`, `Tries`).

**DLSS 5** (`neural_rendering = on`, `nvngx_dlssnr.dll`; `neural.rs`) goes over the finished picture before the interface is laid on it and before pictures are
generated. NVIDIA's core offers it on GeForce RTX 50 only, and says itself whether card and driver can. It needs the depth and motion of the
upscaler's call, so DLSS has to be the upscaler. The unsigned way for RTX 20 to 40 that the engine before this one had is not here.

**Reflections** (`engine/reflections.rs`). `full_reflections = on` (`LARP_FULL_REFLECTIONS=1`) has them traced for every point of the picture at every
quality, on any card. `raw_reflections = on` (`LARP_RR_RAW=1`) does that too, and hands them to Ray Reconstruction as they were traced: the engine's own
filters are left out while that makes the pictures, and come back when it does not. Both are asked for at the start. They change the engine's program in
memory only, and no shaders: nothing is compiled anew for them.

**Sharpening** (`sharpen.rs`): neither DLSS nor XeSS has one of its own. `upscaler_sharpening` is how strong, `upscaler_sharpener` with what: AMD's RCAS or
CAS, or NVIDIA's NIS. Where nothing is chosen it is 0.2 on a GeForce RTX and off elsewhere.

**Frame Warp** (`frame_warp = on`, `LARP_FRAME_WARP=1`, `nvngx_latewarp.dll`; `warp.rs`): right before a frame is shown it is turned to where the camera looks by
then. What the mouse and the stick did since the engine took them comes from `hustler-input` (`aim.rs`), how far that turns the camera from the turns
before (`warp/foretell.rs`). It works alone and with DLSS frame generation, which is told of the turn by a field (`shaders/warp_field.hlsl`), not with XeSS's.
`frame_warp_reach` is how far it may turn. The rest of its variables and its limits are in `docs/frame-warp.md`. The library is given a picture and a turn of 1
degree in `the_library_turns_a_picture`, and turns it by the 11 pixels that is. How much sooner a hand's movement is seen was not measured.

At 3840x2160 the engine draws its interface into the picture itself. If DLSS frame generation, DLSS 5 or Frame Warp is on at the start, on NVIDIA, it is told to
use a plane of its own there too, as at every other size (`settings::apart`): generated pictures, DLSS 5 and turns then leave the interface alone. That takes
64 MiB more. Without it Frame Warp stands aside.

**For RTX 20 to 40** (`unlock.rs`): MFG Unlocker's library (`LARP_MFG_UNLOCKER`) or the DLSS INT8 package (`LARP_DLSS_INT8`, `LARP_DLSS_INT8_DIR`) is loaded
before NVIDIA's own if the launcher says where it is. They were tried on none of these cards with this engine. `vodka.exe nvprofile` has NVIDIA's driver
keep more room for the game's programs (`driver_profile.rs`), which only an administrator may.

An RTX 5070 Ti behind a cable, 2560x1440 with DLSS Performance, the same street: 37 to 39 fps, with Ray Reconstruction 36 to 37, with full reflections or raw
ones besides 35 to 36, with DLSS 5 34, with DLSS 5 and Ray Reconstruction 33. Sharpening costs nothing that can be measured, nor does Frame Warp (39 fps at
3840x2160, as without it).

## Pictures in between by the engine's motion, and by the NPU

An experiment, off unless `LARP_NPU_FG=<file of the network>` or `LARP_NPU_FG=none` is set; there is no setting for it. One picture comes between two of the engine's.
It goes before XeSS frame generation, which is off then. The card makes the picture from what the engine says of its motion. Where the engine says nothing (its menus), the PC's
NPU is asked how things move; with `none` nobody is, and what differs is shown as the later picture has it. The network is RIFE 4.25 lite by hzwer
([Practical-RIFE](https://github.com/hzwer/Practical-RIFE), MIT), its two coarsest steps on pictures of 384x240. `scripts/npu-fg/make-model.py` makes the file
from the author's; neither is in the repository. The idea to have an NPU do it is that of [ally-fg](https://github.com/sdil87/ally-fg); nothing of its program is here.

`screen/between.rs`: the engine's thread leaves copies of the picture and of the interface. With them it has the card find out how things lie in the middle
(`shaders/between.hlsl`) from the motion and depth the engine gives its upscaler (`xefg.rs` keeps them, for this as for XeSS):

* Each texel is written to where it is half way, the nearest one stays.
* Where nobody comes, the earlier picture may show what is there: only what the later one does not show any more, and it goes the way of what lies as deep beside it.
* At the edge of something that goes another way, the picture shows a mix of both, up to two texels farther than the depth has the edge. Such a place is not taken from a
  picture if the other one shows it clean.
* What neither shows clean (the background between an arm and the body) is filled with the closest background of the later picture, never with a piece of what is in front.
* Where both pictures show a place but not the same (shadows, reflections), only the later one counts.

A thread waits for the card, has the network look at both pictures (`screen/between/npu.rs`), and hands them on. Another has the card draw the middle in full size,
with the interface of the later frame over it, and presents it and then the engine's picture, half a frame apart, on a queue of its own
that goes before the engine's. The network is compiled for about ten seconds at the start; until then, and after an error, the pictures are shown as they come. The log has a line every five seconds.

### What it costs

Arc B390, 1920x1200, XeSS at Performance, where the save begins (5,000 to 5,200 draws), noon, 29 December 2026, twice each in opposite order, about 15 to 20 s each:

| | The engine's frames a second | A frame | More than without | Shown | Seen after the card is through |
|---|---|---|---|---|---|
| no pictures in between | 28.3 and 29.2 | 34.7 ms | | the same | |
| XeSS at 2x | 26.0 and 26.1 | 38.4 ms | 3.7 ms | 52 | not measured |
| this, with the NPU | 26.5 and 26.8 | 37.5 ms | 2.8 ms | 53 | 40 ms |
| this, without the NPU | 27.3 and 26.8 | 37.0 ms | 2.2 ms | 54 | 21 to 23 ms |

The two rounds are up to 0.9 frames a second apart for the same thing, so XeSS is behind both by more than chance, but whether the NPU costs frames is not certain. That it makes
the picture 17 to 19 ms later is: it takes 14 to 15 ms a frame. What the card saves against XeSS it saves because it does less, not because the NPU does it.
XeSS is given the engine's motion and depth as well (`xefg.rs`). By [Intel's description](https://intel.com/content/www/us/en/developer/articles/technical/xess2-whitepaper.html)
it also runs a network that looks for motion in the pictures, for shadows, reflections and particles, and one that blends the two; this has neither. Which looks better was not compared.

With `upscaler_mode = dynamic` and `none` (one run of the release build, the camera turned left and right as fast as it goes, then running) the drawn size went down to a third there.
It was 28.6 to 29.9 of the engine's frames a second while the camera turned, 30.5 and 31.4 while running, and twice as many pictures. Up to 22 pictures in five seconds were not ready in time.
The overlay says "NPU 2x" with `none` as well.

### How good it is

Measured on frames of the title: 16 frames in a row with their motion and depth, the middle made of a frame and the next but one, and compared with the real one between. That is twice the way of play.

29 December 2026, 8 recordings of the hardest case: the camera level and in front of the character's face, turned left and right as fast as the stick goes, standing, walking and running towards the camera.
The middle half of the picture, five frames each, mean of all:

| | That part of the picture | The worst twentieth of it |
|---|---|---|
| as it was (the engine's motion and the network) | 26.9 dB | 16.1 dB |
| the engine's motion and the network, after the changes above | 27.6 dB | 16.8 dB |
| the engine's motion alone, after them | 29.2 dB | 18.3 dB |

What was seen before, and why:

* A second piece of the head beside it, when the camera turned back: what the earlier picture shows went on the way it had come. The same at the end of an arm's swing.
* Pieces of the shirt between the arm and the body, a thin line in the air where an edge had been, a rim of old background around the cap: edges and gaps, as above.
* Faces washed out, the print on the shirt torn, walls smeared: that was the network. Even when it was only heard where the two pictures differ and then agree better, it changed nothing in 52 of 80 frames
  of 16 recordings, and 1 to 16 percent of the picture in 13, which were up to 8.5 dB worse for it. None was better by more than 0.2 dB. So it is not heard any more where the engine
  has its motion. **Dead end**, as long as the engine's motion is there; a network that sees more than 384x240 was not tried.

Before that, on 27 December 2026, eight recordings of walking and turning, two frames each, the whole picture (sharpness of the real one: 2.72):

| | Whole picture | The worst twentieth of it | Sharpness |
|---|---|---|---|
| both pictures mixed | 28.5 dB | 20.0 dB | |
| the network alone (the first version) | 35.0 dB | 25.2 dB | 1.83 |
| the engine's motion alone, as it was then | 36.4 dB | 26.2 dB | 2.02 |
| both, as it was then | 37.6 dB | 27.9 dB | 1.99 |

(So the network did help then: with the edges that the card's part got wrong.)

Shadows of what moves are there once, with their edge, but half a frame ahead: the engine has no motion for them. A mix would show them twice, and be nearer by numbers.

**Put aside by the player on 29 December** after trying it: no change that matters over XeSS frame generation for now (about one frame a second).

What is not good yet:

* In the fastest turns single texels at the edges of thin things (palm leaves, railings) are wrong.
* At the picture's edge, what comes into view in a fast turn is only in one of the two pictures; there is a faint line where that begins.
* All of this was judged on stills. How it looks in motion is for a player to say.
* ONNX Runtime and OpenVINO are taken from packages that Windows 11 brings for its own features. Their names have versions in them, so another PC may not have
  these; to be for others it needs libraries of its own. Only Intel's NPU was tried. `none` needs none of it, nor an NPU; it was only tried on the Arc.

## Present

`present.rs` knows when a frame ends, `screen.rs` shows it. When the engine calls its queue's present, on the thread that feeds the queues, one small list
draws a triangle into the next buffer of the window: the engine's picture, its interface over it, the panels, and for a test scene a copy to read back.
Then the window's present (`screen.rs`; the window itself is `system/window.rs`). The picture's
buffers are ours, three of them. HDR is the player's setting and changes the buffers' format and the last step of the shader (`shaders/screen.hlsl`).

**DLSS frame generation is given the interface by itself**, our panels with it, besides the picture without it (`Laid::alone`, Streamline's
`kBufferTypeUIColorAndAlpha`). With the picture without it alone, DLSS takes for the interface what differs between that and the one shown, and thin
letters on a bright ground were lost in the pictures it made: subtitles went out and came back dozens of times in six seconds (3840x2160, 4x, RTX 5070 Ti,
30 fps of the game's own, pictures of the desktop). Every subtitle of the same half minute stays now, at the same rate. Two more pictures of the window's
size, 32 MiB each at 3840x2160. Not tried in HDR. **XeSS frame generation is still told to look for the difference** (`UI_MODE_BACKBUFFER_HUDLESS`); whether it loses letters was not looked at.

### Panels

`src/panels/`: how the game runs, at one of six places at the edge of the picture (F9: one number, how fast, all of it, off), and the player's settings (F10, or View and Menu together
on a pad). They look as VODKA's always have: `larp-overlay`, the crate that draws them, is that of the engine before this one, and so are the words
(`catalog.rs`, `controls.rs`) and the places on the picture. Nothing of a panel is drawn by the card but the panel itself: a thread of ours works out
what it says, makes a picture of it in ordinary memory, and the present lays that over the frame, texel for texel, from memory the card reads directly.
A panel is painted anew when something on it changes, the figures four times a second. While none is open, that is a look at one number a frame, and the
thread sleeps. (What is seen while pipelines are compiled before play, `waiting.rs`, is drawn by Windows' own functions, `page.rs` and `paint.rs`; what is seen while
some are during play, `compiling.rs`, is a card of `larp-overlay`'s in a window of its own, and so is the mark on a dark screen at the start.)

Keys and mouse come from the window (`panels::message`, before the input side sees them), pads are read by the thread while the menu is open, and the
game hears of none of them then. F9 and F10 are the exception: a thread asks Windows a hundred times a second whether they are down. A handheld's
panel in the Game Bar sends them while the bar still takes every key, and the window gets no message of that. How busy the card is comes from NVIDIA's
driver, and for other cards from what Windows counts for each of their engines (`card::worked`).

Pixels are drawn four at a time, and at a panel's edge some of the four lie outside of it. Nobody sees what comes of those, but they read too, and
memory given by its address alone has no length the card could hold them to: the first version lost the device. The shader keeps them inside.

A panel's memory is whole pieces of 2 MiB (`Sheet`). In smaller ones the device was lost some ten seconds after the title's world was there, on a GeForce
RTX 5070 Ti behind a cable (driver 621.47) at 2560x1440 with DLSS Performance: an MMU fault, always at the same instruction, in 24 of 26 runs. Every list
of the frame was through by then but the present's. With the panel painted but not drawn, or none, 5 of 5 runs went well; with its texels copied into the
card's memory first, or in a buffer of 2 or 32 MiB, also at the very end of that, 10 of 10. So the program did not read too far. Why the card does not find
a small buffer that is there, was never given back and had been read for seconds is not known: the driver's own tables for such a 2 MiB are the
guess. Nothing else a shader reads in play lies in a small buffer of the PC's memory.

Where a panel lies, its size and how bright white is stand in front of its texels, and are no root constants any more. With those, the same driver
drew single pictures of a panel in stripes: 22 of 468 looks in a minute and a half, 29 of 662 with the smallest one. The rows were cut at the wrong width. That width, and the place,
were not what we had handed over (a log of every set said so), but those of a panel of another size that only an earlier run had shown. The driver had
built them into a version of the program and kept it on disk ("The recorder"). With its measuring switched off, which Windows allows where the PC is set
up for developers, the old way had no stripes either: 0 of 661, against 52 of 658 with it. The last draw of a frame has its numbers in memory too. With the numbers
in front of the texels it was 0 of 468 and 0 of 661, at the same rate.

The menu's last page is about the game itself. **Quit Game** ends it as closing its window does (`system::end`), after a second press.

## Long frames

`render/slow.rs`. A player feels the few long frames. Whatever of ours can hold one up adds how long it did to a sum of its kind: a draw that waits for its
graphics program or for a texture, a texture that is made, memory that is mapped or comes from Windows, lists and pictures handed over, a thread that
sleeps until the card is so far. When the window shows a frame that took half as long again as they did before (and 6 ms more), the sums' growth since the
last frame is kept; with the rate, every five seconds, the log has the four longest: their number, how long they took, when they were over, and what there
was of each kind. All threads count together, so it can be more than the frame took. What is usual is the middle one of the last ninety.

If next to nothing is there, the engine itself was slow. `LARP_PC_RENDER_LOOKS=1` shows with what (`render/looks.rs`): a thread waits for the next picture,
and when that is late it looks at the stacks of all threads, every eight milliseconds until the picture is there. Each is stopped for some microseconds
then; in usual frames nobody is, but for one look every three seconds to compare with. The log has the stacks by numbers.

With the same switch the calls into the driver are timed (`slow::begins`): one that takes a millisecond or more has a line of its own, with the programs,
how long ago their state was made and how often a list had it set. (The first dispatch or draw with a program costs no more than the others, a microsecond,
measured with 300 of the game's programs that came from disk. What takes long now and then is the driver putting another version of a program in place, one it
compiled behind our back while the game ran.)

Nothing slow happens under a lock that every draw needs: textures of the engine's are made outside the book's lock and only entered under it (two threads
may make the same one at once; the first in stays), and each of the engine's shared tables has a lock of its own while it is written (`engine/tables.rs`).

## Looking at it

* Every `LARP_PC_RENDER_EVERY` frames (300) each part writes a line of counts. What was refused, and why, is in the first and the last line.
* `LARP_PC_RENDER_TIMES=1`: the card's own time for each program, target and kind of work (`clock.rs`); `=2` names more.
* `shot` also writes `<shot>-list.txt`: each draw and dispatch with its programs and what was bound, the order the lists ran in (`RAN`) and what was
  left out (`LEFT OUT`). `t2.5=` is entry 5 of the table in slot 2; `n2.5=` one a program takes by its number alone.
* `LARP_PC_RENDER_LOOK=<hash>+<hash>` with a `shot`: `<shot>-look.txt` says from where in the engine such a program was called (`called from`), and has
  the buffers it read, word by word; `<shot>-tex<n>.bin` is each
  of our textures it named, whole: `HTEX`, then width, height, depth, format, bytes of a row and rows as words, then the rows.
  Its buffers are there as they were right behind the call, in `<shot>-<program>-<entry>.buf`.
  The word `rays` among the hashes keeps all that rays can hit: each list of instances (`-top-<address>.bin`, 64 bytes an instance), every
  structure's line (`-structures.txt`), what became of each since the start (`-past.txt`), the corners of every triangle (`-corners.bin`) and
  where each structure's are (`-places.bin`).
* `LARP_D3D12_DRED=1`: when the card is lost, the host's failure line says which command of which of our lists it was at, by name (`crash.rs`:
  a marker in front of every draw, dispatch and build), and the address it could not read, if it kept one, with what lies there and what went
  lately. (Windows' system log has the driver's own record beside it, source `nvlddmkm`: the same `ESR` address in two losses is the same
  instruction.) With it the lists of instances are also gone through on the processor, slowly, and the first bad instance of each kind is
  written down.
* The scene runner's `shot` also asks for a contact sheet (`sheet.rs`): `<shot>-targets1.bmp` and on, every texture we draw into in a tile of 320 x
  180 with its number, and `<shot>-targets.txt` with size, format, least, greatest and mean value and texels that are no numbers. The first
  tile that is wrong names the pass to look at.

* Scenes (`docs/scenes/test-spot.txt`): `camera X Y Z PITCH HEADING` takes the picture from a camera of the scene's own, so that two builds or
  this renderer and the old path can be compared texel by texel; `ready S` waits until every pipeline asked for is made. The title's idle camera is
  sent away while a scene runs, and time is not stopped while the title saves.
* **Pads, keys and mouse always reach the title, in a test too.** Whoever sits there can take over: from the first touch to ten seconds after the
  last the scene lets go of its camera, of time and of the player, and the title does not end before a minute without a touch. The log has `the
  player takes the controls` and `has left the controls`; what is measured or pictured in between is not compared.
  Ten seconds after the last touch the scene goes back to its place, its time of day and the title's camera (`scene: back to`), and goes on from there;
  a wait begins again.

## Switches

| switch | |
|---|---|
| `LARP_PC_RENDER_PACK=<file>` | the finished programs, with the list of the engine's pipelines beside them (`.pipelines`); without it `render.pack` beside the program |
| `LARP_PC_RENDER_COMPILE=<threads>` | compiles every pipeline that is not kept yet, and ends; the title does not run |
| `LARP_PC_RENDER_PREPARE=0` | the start does not look whether pipelines are missing, and compiles none before play |
| `LARP_PC_RENDER_KEEP=0` | compiled pipelines are neither kept nor used from disk |
| `LARP_PC_RENDER_PIPELINES=<n>` | so many pipeline states stay at the most, whatever memory the PC has (few of them: a test of taking away and making again) |
| `LARP_PC_RENDER_LEARN=0` | tells the driver every second that what it learnt about the programs is of no use any more, so that it compiles none again beside the game (`driver.rs`) |
| `LARP_PC_SCALE=<0.2 to 1>` | how much of the output's width and height the title draws itself under its own upscaler (`scale.rs`). Its own is two thirds: 1706x960 for 2560x1440. 1 draws every pixel |
| `LARP_VSYNC=1` | every present waits for the screen's refresh |
| `LARP_NO_TEARING=1` | presents are left to the desktop, which shows them with the refresh |
| `LARP_PERF_OVERLAY=off`, `=minimal`, `=simple`, `=full` | the figures (F9) at the start, whatever `settings.ini` says |
| `LARP_PANEL_SCALE`, `LARP_PANEL_POSITION`, `LARP_MENU_SCALE`, `LARP_OVERLAY_OPACITY` | the size and the corner of the figures, the size of the menu, and how much of the picture both cover, as the options of the same names |
| `LARP_ANISO=<0 to 16>`, `LARP_ANISO_ALL=1` | samples for surfaces seen at a slant (16, or what the setting `anisotropic_filtering` says: `LARP_ANISO_16`); also for samplers that only mix two levels |
| `LARP_PC_RENDER_WAIT=0`, `=all` | a draw whose pipeline is not made yet is always left out; or always waited for, up to 10 s, also what can be late |
| `LARP_HIDE_PIPELINE_BANNER=1` | nothing is said while the driver or Intel's frame generation compiles (`panels/compiling.rs`) |
| `LARP_PC_RENDER_RAYS=0`, `LARP_RT=off` | no structures for rays are built: all are empty. The second is the launcher's "Ray tracing: Off". On an Arc B390 9 to 24 % more frames; outdoors looks nearly the same, light in rooms is estimated ("Light without rays") |
| `LARP_RT_PROBES=off` | with rays off: the rays of the engine's probes are not answered, and the estimate goes over the picture as before 29 December |
| `LARP_RT_ESTIMATE=off` | with rays off: no estimate, the engine's own light stays: rooms turn black by day and their floors glare |
| `LARP_RT=no-reflections`, `=no-lighting`, `=no-shadows` | rays of that part find nothing; several with commas between them. The launcher's three switches below "Ray tracing". What each gives: INTEL_ARC.md, "Ray tracing by part" |
| `LARP_PC_RENDER_CUT=<n>` | how long a list of ours gets, a draw or dispatch counting 5 and one of a mesh 9 (0: any length; 256 on Intel's cards) |
| `LARP_PC_RENDER_LISTS_AHEAD=0`, `=1` | 1,240 lists are made at the start, each with the memory for what it will hold (1 on Intel's cards) |
| `LARP_PC_RENDER_COMPUTE=0`, `=1` | the engine's compute queues are queues for everything, or for dispatches alone (0 on Intel's cards) |
| `LARP_PC_RENDER_OVERLAP=0`, `=1` | dispatches are indirect calls of one (1 on Intel's cards) |
| `LARP_PC_RENDER_LEGACY_WAITS=0`, `=1` | the barrier for everything has a legacy one before it (1 on Intel's cards) |
| `LARP_PC_RENDER_SAYS=1` | logs each pipeline the driver is asked for, and its answer (for one that ends the process) |
| `LARP_PC_RENDER_DRIVERS_OWN=0` | the driver uses none of its own copies of pipelines, on cards other than NVIDIA's too (for a test) |
| `LARP_PC_RENDER_TIMES=1`, `=2` | the card's clock |
| `LARP_PC_RENDER_TIMES_NAMED=<n>` | how many kinds of work it names (36, and 14 kinds of draws) |
| `LARP_PC_RENDER_CACHED_CHECK=1` | looks for what the engine wrote into memory it shares with the card and never said it is done with (slow) |
| `LARP_PC_RENDER_LOOK=<hash>+<hash>+rays` | with a `shot`: what these programs were given, word by word, what they wrote, and all that rays can hit |
| `LARP_D3D12_DEBUG=1` | the debug layer of Direct3D (very slow) |
| `LARP_D3D12_DRED=1` | when the card is lost: which command of which list it was at, by name; every instance of a ray list is looked at (slow) |
| `LARP_PC_RENDER_STALE=0` | the words of draws are root constants with NVIDIA's cards too; `1`: they lie in memory with any card (`card.rs`) |
| `LARP_PC_RENDER_SWAP=<folder>` | `<hash>.<stage>.dxil` in it run in the place of the pack's |
| `LARP_PC_RENDER_EVERY=<frames>` | how often the counts are logged |
| `LARP_PC_RENDER_LATE_FILES=<ms>` | every texture of the files comes so much later (to find work that does not wait for one) |
| `LARP_PC_RENDER_LATE_FRAMES=<ms>` | the data of every frame is copied so much later (to find work that does not wait for it) |
| `LARP_PC_RENDER_LOOKS=1` | while a long frame goes on, the log gets the stacks of all threads ("Long frames") |
| `LARP_PC_RENDER_WATCH=<width>x<height>x<format>` | logs every call, in every frame, that writes a texture of this size and format of the card's |

## Its neighbours

| | |
|---|---|
| `system/window.rs` | the window; it hears how large the pictures are |
| `system/memory.rs`, `streamed.rs` | the game's memory; the renderer hears of memory before it goes back (`memory_goes`), and lends the engine's own allocator for the device's few structures |
| `system/files.rs`, `reads.rs` | reads into textures (`landing`, `landed`) |
| `system/ending.rs` | the end when the card is lost, with what is known of it (`crash.rs`) |
| `engine/textures.rs` | the engine's streaming of textures, which names them by handles (`handles.rs`) |
| `frames.rs` | which frame it is, how long one takes at least, what the log says about them |
| `pictures.rs` | pictures of the window for whoever asks |
| `libraries.rs` | what the game asks of the console's graphics libraries: the device, sizes of structures, the few that have a meaning here |
| `driver_profile.rs` | NVIDIA's profile for the program: room for all of its shaders; how busy the card is |
| `src/panels/` | what of ours lies over a picture |

## Not done yet

* FSR, on any card.
* HDR on a screen that has it: only the shader is tested, and the engine is told that there is none.
