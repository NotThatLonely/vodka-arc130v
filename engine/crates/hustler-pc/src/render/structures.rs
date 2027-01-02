//! The recorder's part of [`super::super::rays`]: structures are built, brought up to date, made smaller, and bound.
use std::collections::HashMap;
use std::sync::OnceLock;

use super::super::rays::{self, ALLOW_COMPACTION, ALLOW_UPDATE, Built, Geometry, Inputs, KeptGeom, KeptIndices, NOWHERE, PACKED_HEAD, Program as Step, SMALL_HEAD, TOP};
use super::super::records;
use super::*;

/// Whether batch-local packed-index decode dedup is enabled (`LARP_RT_DEDUP_DECODE=1`, default `false` for B580 A/B).
fn dedup_decode_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_RT_DEDUP_DECODE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
    })
}

/// Full 6-field key for batch-local packed-index decode deduplication (`#6101`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DecodeKey {
    from: u64,
    triangles: u32,
    at: u32,
    end: u32,
    vertices: u32,
    turned: u32,
}

/// Shared allocation cursor for retained `ALLOW_UPDATE` decoded index buffers across one `structures()` call.
#[derive(Default)]
struct KeptAlloc {
    buf: Option<Arc<KeptIndices>>,
    used: u64,
    bytes: u64,
}

impl KeptAlloc {
    fn alloc(&mut self, bytes: u64) -> Option<(Arc<KeptIndices>, u64)> {
        let buf = self.buf.as_ref()?;
        let at = self.used;
        let next = (at + bytes).next_multiple_of(256);
        if next > self.bytes {
            return None;
        }
        self.used = next;
        Some((buf.clone(), at))
    }
}

/// Room for builds to work in, at first. A build that needs more gets it.
const BENCH: u64 = 32 << 20;
/// Threads of a group of our programs, and what one thread of the unpacking of triangles does.
const THREADS: u32 = 64;
const TRIANGLES_A_THREAD: u32 = 2;

/// Memory of the card's for what lies between the engine's data and a structure: unpacked triangles and corners, the builder's own notes, and
/// the sizes structures can be made smaller to. What one build wrote there is of no use to the next.
pub(super) struct Bench {
    buffer: ID3D12Resource,
    va: u64,
    bytes: u64,
    used: u64,
}

/// A structure the engine wants built.
struct Job {
    of: Inputs,
    to: u64,
    /// It is there already and its corners moved.
    again: bool,
    /// The engine's buffer that takes the size it can be made smaller to (0: none).
    size_to: usize,
    of_file: bool,
}

/// One of our programs, with what it reads and writes.
struct Run {
    step: Step,
    words: Vec<u32>,
    from: [u64; 2],
    to: u64,
    /// The second thing it writes, if it does.
    beside: u64,
    groups: u32,
}

/// Builds that can run beside each other, and what has to run before them.
#[derive(Default)]
struct Batch {
    unpacking: Vec<Run>,
    /// What reads the same as the builds.
    beside: Vec<Run>,
    builds: Vec<Build>,
    /// Partitioned batch-local decode dedup maps (never aliased across transient bench vs retained kept buffers).
    dedup_bench: HashMap<DecodeKey, u64>,
    dedup_kept: HashMap<DecodeKey, u64>,
}

struct Build {
    to: u64,
    of: Inputs,
    again: bool,
    /// Instances, where they are on the card.
    instances: u64,
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    notes: u64,
    /// Where on the bench its smaller size goes, and the engine's buffer for that.
    size: Option<(u64, usize)>,
}

/// An address on the card as our programs take one: on 16 bytes, and what is left of it.
fn split(va: u64) -> (u64, u32) {
    (va & !15, (va & 15) as u32)
}

impl Recorder {
    /// The engine builds structures: for each its record (its sizes, the buffer for its smaller size, what it is made of), where it goes, and
    /// whether it is there already (empty: none of them).
    ///
    /// # Safety
    /// As [`Recorder::begin`]; records of the engine's.
    pub(crate) unsafe fn build(&mut self, records: &[usize], to: &[u64], again: &[u8]) {
        let job = |(i, (&record, &to)): (usize, (&usize, &u64))| {
            let again = again.get(i).is_some_and(|&a| a != 0);
            // SAFETY: the caller's.
            let (of, size_to) = unsafe { (get::<Inputs>(record + 0x28), get::<usize>(record + 0x20)) };
            let small = !again && of.kind != TOP && of.flags & ALLOW_COMPACTION != 0;
            Job { of, to, again, size_to: if small { size_to } else { 0 }, of_file: false }
        };
        let jobs: Vec<Job> = records.iter().zip(to).enumerate().map(job).collect();
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
    }

    /// The engine unpacks structures of the game's files: they are built out of the geometry that came with them.
    ///
    /// # Safety
    /// As [`Self::build`].
    pub(crate) unsafe fn unpack(&mut self, to: &[u64], records: &[usize]) {
        let known = records.iter().zip(to).filter(|(record, to)| **record != 0 && **to != 0);
        // SAFETY: the caller's.
        let jobs: Vec<Job> =
            known.map(|(&record, &to)| Job { of: unsafe { get(record + 0x28) }, to, again: false, size_to: 0, of_file: true }).collect();
        // SAFETY: the caller's.
        unsafe { self.structures(&jobs) };
    }

    /// The engine makes structures smaller: from where, to where.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn make_small(&mut self, from: &[u64], to: &[u64]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if from.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            let r = self.shared();
            let list = self.list();
            self.mark(clock::STRUCTURES, || "structures for rays".into());
            self.tracker.memory();
            self.overlap.emit(&mut self.tracker, &list);
            for (&from, &to) in from.iter().zip(to) {
                let (Some((_, Some(source))), Some((room, _))) = (r.rays.at(from), r.rays.at(to)) else {
                    r.why("a structure to be made smaller that was never built, or has no memory of ours");
                    continue;
                };
                if source.flags & ALLOW_COMPACTION == 0 || source.small {
                    r.why("a structure to be made smaller that was not built for it");
                    self.structures(&[Job { of: Inputs::of_nothing(), to, again: false, size_to: 0, of_file: false }]);
                    continue;
                }
                debug_assert!(room != 0);
                self.longer();
                self.list().CopyRaytracingAccelerationStructure(to, from, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
                self.worked = true;
                r.rays.made_small(from, to);
                r.rays.counts.made_small.fetch_add(1, Relaxed);
            }
            rays::barrier(&self.list());
            self.tracker.memory();
            self.worked = true;
        }
    }

    /// The structure an entry of a table names. One that was never built is one with nothing in it.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_of(&mut self, n: usize, i: usize, entry: u32) -> u64 {
        let r = self.shared();
        // SAFETY: the caller's.
        match unsafe { self.structure_named(n, i, entry) } {
            Some(at) if r.rays.at(at).is_some_and(|(_, built)| built.is_some()) => at,
            // (Nothing is shown there, or nobody built it.)
            other => {
                if let Some(at) = other
                    && r.rays.on()
                {
                    r.why_of("a structure for rays that was not built", || format!("{at:#x}"));
                }
                r.rays.nothing
            }
        }
    }

    /// The address in the record there, whether something is built at it or not.
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(super) unsafe fn structure_named(&mut self, n: usize, i: usize, entry: u32) -> Option<u64> {
        // SAFETY: the caller's; a record of ours has eight words.
        let at = unsafe {
            let record = self.cell(n, i, entry).record;
            if record == 0 { None } else { records::structure_of(&get::<records::Words>(record as usize)) }
        };
        at.filter(|&at| at != 0)
    }

    unsafe fn structures(&mut self, jobs: &[Job]) {
        // SAFETY: the caller's, all the way down.
        unsafe {
            if jobs.is_empty() || !self.shared().rays.on() || !self.begin() {
                return;
            }
            self.barriers();
            let r = self.shared();
            // Pre-size one shared retained decoded-index buffer for all full `ALLOW_UPDATE` BLAS jobs in this call (`#6015`).
            let mut kept_total = 0u64;
            for job in jobs {
                if job.of.kind != TOP && !job.again && job.of.flags & ALLOW_UPDATE != 0 {
                    let geometries = job.of.geometries();
                    for g in &geometries {
                        let numbers = g.unpacked()[0];
                        if numbers != 0 {
                            kept_total = kept_total.saturating_add(numbers.next_multiple_of(256));
                        }
                    }
                }
            }
            let mut kept_alloc = if kept_total != 0 {
                match rays::own_buffer(&r.device, kept_total) {
                    Ok(buffer) => {
                        let va = buffer.GetGPUVirtualAddress();
                        KeptAlloc { buf: Some(Arc::new(KeptIndices { buffer, va })), used: 0, bytes: kept_total }
                    }
                    Err(why) => {
                        r.why(&why);
                        KeptAlloc::default()
                    }
                }
            } else {
                KeptAlloc::default()
            };
            let mut batch = Batch::default();
            for job in jobs {
                if let Err(why) = self.prepare(&mut batch, &mut kept_alloc, job) {
                    r.why(&why);
                    // Rays may come to it nevertheless: then there is nothing in it.
                    if let Some((room, None)) = r.rays.at(job.to)
                        && room >= r.rays.least
                        && job.of.count != 0
                    {
                        let _ = self.prepare(&mut batch, &mut kept_alloc, &Job { of: Inputs::of_nothing(), to: job.to, again: false, size_to: 0, of_file: false });
                    }
                }
            }
            self.finish(&mut batch);
            if let Some(buf) = kept_alloc.buf.take()
                && let Ok(owned) = Arc::try_unwrap(buf)
            {
                // Unreferenced by any surviving `Taken` entry (e.g. failed prepare); defer-retire safely.
                r.rays.no_longer(owned.buffer);
            }
            if listing::rays() {
                for job in jobs.iter().filter(|j| j.of.kind == TOP) {
                    let mut instances = vec![0u8; 64 * job.of.count as usize];
                    if r.space.read(r.space.title_address(job.of.at), instances.as_mut_ptr(), instances.len() as u64) {
                        listing::lay(format!("-top-{:x}.bin", job.to), instances);
                    }
                }
            }
            if listing::on() {
                let pipe = if self.compute_queue { Pipe::Async } else { Pipe::Compute };
                let what: Vec<String> = jobs.iter().map(|j| format!("{:#x}{} of {}", j.to, if j.again { " again" } else { "" }, j.of.count)).collect();
                self.write_down(pipe, &format!("structures {}", what.join(", ")), None, None, None);
            }
        }
    }

    /// Keeps all that rays can hit for files beside the frame's list, if it is wanted ([`listing::rays`]).
    ///
    /// # Safety
    /// As [`Recorder::begin`].
    pub(crate) unsafe fn keep_rays(&mut self) {
        // SAFETY: the caller's; buffers that live as long as the renderer.
        unsafe {
            if !listing::rays() || !self.begin() {
                return;
            }
            self.barriers();
            let (list, r) = (self.list(), self.shared());
            self.tracker.memory();
            self.overlap.emit(&mut self.tracker, &list);
            for (end, buffer, bytes) in r.rays.all() {
                listing::keep(&list, &r.device, end.into(), buffer, 0, bytes);
            }
            listing::lay("-structures.txt".into(), r.rays.text().into_bytes());
            listing::lay("-past.txt".into(), r.rays.past().into_bytes());
            self.tracker.memory();
            self.worked = true;
        }
    }

    /// The card's address of bytes of the engine's (0: they are nowhere).
    fn on_card(&self, address: u64, len: u64) -> u64 {
        let space = &self.shared().space;
        let address = space.title_address(address);
        self.reach("a ray structure's input", address, len);
        space.va(address)
    }

    /// Room on the bench, which was seen to have it.
    fn bench(&mut self, bytes: u64) -> u64 {
        let b = self.bench.as_mut().expect("a bench");
        let at = b.used;
        b.used = (at + bytes).next_multiple_of(256);
        debug_assert!(b.used <= b.bytes);
        b.va + at
    }

    /// Adds a job to those that can run beside each other. What is in the way of it runs first.
    unsafe fn prepare(&mut self, batch: &mut Batch, kept_alloc: &mut KeptAlloc, job: &Job) -> Result<(), String> {
        let r = self.shared();
        let all = &r.rays;
        let (room, before) = all.at(job.to).ok_or("a structure without memory of ours")?;
        let top = job.of.kind == TOP;
        // SAFETY: the caller's: geometry the engine has described.
        let geometries = unsafe { job.of.geometries() };
        let sum = job.of.sum(&geometries);
        let again = job.again && before.is_some_and(|b| b.sum == sum && b.flags & ALLOW_UPDATE != 0);
        // (Asked now: what the engine was told once may have been for fewer instances.)
        let sizes = all.sizes(&job.of, &geometries);
        if !again && sizes[0] > room {
            return Err("a structure that takes more than its memory".into());
        }
        let notes = sizes[if again { 2 } else { 1 }].max(256).next_multiple_of(256);

        // Reuse retained decoded packed-index buffers on compatible `PERFORM_UPDATE` (`#6015`).
        let reuse_kept = if !top && again && geometries.iter().any(Geometry::packed) {
            all.kept_indices(job.to).filter(|(_, kgs)| {
                kgs.len() == geometries.len()
                    && geometries.iter().zip(kgs).all(|(g, kg)| {
                        if g.packed() {
                            kg.offset != u64::MAX && kg.triangles == g.triangles() && kg.vertices == g.counts().1 && kg.turned == g.turned()
                        } else {
                            kg.offset == u64::MAX
                        }
                    })
            })
        } else {
            None
        };
        let keep_new = !top && !again && job.of.flags & ALLOW_UPDATE != 0 && geometries.iter().any(Geometry::packed) && kept_alloc.buf.is_some();

        // Where everything is, before anything is written down of it.
        let instances = if top { self.on_card(job.of.at, 64 * u64::from(job.of.count)) } else { 0 };
        if top && job.of.count != 0 && instances == 0 {
            return Err("a structure whose instances are nowhere".into());
        }
        let mut places = Vec::with_capacity(geometries.len());
        for g in &geometries {
            let [numbers, corners] = g.bytes();
            let skip_packed = g.packed() && reuse_kept.is_some();
            let numbers_at = if !skip_packed && g.counts().0 != 0 { self.on_card(g.numbers_at(), numbers) } else { 0 };
            // (What says how to read small corners lies in front of them.)
            let head = if g.small() { SMALL_HEAD } else { 0 };
            let corners_at = match if corners != 0 { self.on_card(g.corners_at() - head, head + corners) } else { 0 } {
                0 => 0,
                at => at + head,
            };
            if !skip_packed && numbers != 0 && g.counts().0 != 0 && numbers_at == 0 || corners != 0 && corners_at == 0 {
                return Err("a structure whose triangles are nowhere".into());
            }
            places.push([numbers_at, corners_at]);
        }

        if top && crash::on() {
            // SAFETY: the caller's.
            unsafe { self.look_at(job) };
        }
        let descriptions = if top { 64 * u64::from(job.of.count) } else { 0 };
        let bench_unpacked: u64 = geometries
            .iter()
            .map(|g| {
                let [numbers, corners] = g.unpacked();
                let need_bench_numbers = if reuse_kept.is_some() || keep_new { 0 } else { numbers };
                need_bench_numbers + corners
            })
            .sum();
        let needs = notes + 512 + descriptions + bench_unpacked;
        // SAFETY: the caller's.
        unsafe { self.make_room(batch, needs, job.to) }?;
        let mut build = Build { to: job.to, of: job.of, again, instances, geometries: Vec::with_capacity(geometries.len()), notes: 0, size: None };
        let triangles: u32 = geometries.iter().map(Geometry::triangles).sum();
        let kept = if top { 4 * u64::from(job.of.count) } else { 4 * (geometries.len() as u64 + 2) + 36 * u64::from(triangles) };
        let is = Built { flags: job.of.wanted(), sum, small: again && before.is_some_and(|b| b.small) };
        let place = all.built(job.to, is, kept, top);

        let dedup = dedup_decode_on();
        let mut new_kept_buf: Option<Arc<KeptIndices>> = None;
        let mut new_kept_geoms: Vec<KeptGeom> = if keep_new { Vec::with_capacity(geometries.len()) } else { Vec::new() };
        let mut keep_ok = keep_new;

        let mut first = 0;
        for (i, (g, &[mut numbers_at, mut corners_at])) in geometries.iter().zip(&places).enumerate() {
            let [numbers, corners] = g.unpacked();
            if numbers != 0 {
                if let Some((ref kbuf, ref kgs)) = reuse_kept {
                    numbers_at = kbuf.va + kgs[i].offset;
                    all.counts.reused_indices.fetch_add(1, Relaxed);
                } else {
                    let (from, at) = split(numbers_at);
                    let end = self.end_of(g.numbers_at(), at);
                    let key = DecodeKey { from, triangles: g.triangles(), at, end, vertices: g.counts().1, turned: u32::from(g.turned()) };
                    let to = if keep_ok {
                        if dedup && let Some(&cached_va) = batch.dedup_kept.get(&key) {
                            all.counts.dedup_indices.fetch_add(1, Relaxed);
                            let buf = kept_alloc.buf.as_ref().expect("kept buf").clone();
                            let off = cached_va - buf.va;
                            new_kept_buf.get_or_insert(buf);
                            new_kept_geoms.push(KeptGeom { offset: off, triangles: g.triangles(), vertices: g.counts().1, turned: g.turned() });
                            cached_va
                        } else if let Some((buf, off)) = kept_alloc.alloc(numbers) {
                            let va = buf.va + off;
                            new_kept_buf.get_or_insert(buf);
                            new_kept_geoms.push(KeptGeom { offset: off, triangles: g.triangles(), vertices: g.counts().1, turned: g.turned() });
                            if dedup {
                                batch.dedup_kept.insert(key, va);
                            }
                            let words = vec![g.triangles(), at, end, g.counts().1, u32::from(g.turned())];
                            batch.unpacking.push(Run { step: Step::Triangles, words, from: [from; 2], to: va, beside: 0, groups: g.triangles().div_ceil(THREADS * TRIANGLES_A_THREAD) });
                            va
                        } else {
                            keep_ok = false;
                            let va = self.bench(numbers);
                            let words = vec![g.triangles(), at, end, g.counts().1, u32::from(g.turned())];
                            batch.unpacking.push(Run { step: Step::Triangles, words, from: [from; 2], to: va, beside: 0, groups: g.triangles().div_ceil(THREADS * TRIANGLES_A_THREAD) });
                            va
                        }
                    } else if dedup && let Some(&cached_va) = batch.dedup_bench.get(&key) {
                        all.counts.dedup_indices.fetch_add(1, Relaxed);
                        cached_va
                    } else {
                        let va = self.bench(numbers);
                        if dedup {
                            batch.dedup_bench.insert(key, va);
                        }
                        let words = vec![g.triangles(), at, end, g.counts().1, u32::from(g.turned())];
                        batch.unpacking.push(Run { step: Step::Triangles, words, from: [from; 2], to: va, beside: 0, groups: g.triangles().div_ceil(THREADS * TRIANGLES_A_THREAD) });
                        va
                    };
                    numbers_at = to;
                }
            } else {
                if keep_ok {
                    new_kept_geoms.push(KeptGeom { offset: u64::MAX, triangles: 0, vertices: 0, turned: false });
                }
                if g.turned() {
                    r.why("a geometry whose triangles are turned and not packed");
                }
            }
            if corners != 0 {
                let to = self.bench(corners);
                let (from, at) = split(corners_at - SMALL_HEAD);
                let end = self.end_of(g.corners_at() - SMALL_HEAD, at);
                let words = vec![g.counts().1, at, end, g.stride() as u32, 0];
                batch.unpacking.push(Run { step: Step::Corners, words, from: [from; 2], to, beside: 0, groups: g.counts().1.div_ceil(THREADS) });
                corners_at = to;
            }
            // (Rows of four floats, in the record itself.)
            let rows = match g.transform() {
                0 => [1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                // SAFETY: the caller's.
                at => unsafe { get(at as usize) },
            };
            let moved = if g.transform() == 0 {
                0
            } else {
                let (at, to) = self.room(48, 16);
                // SAFETY: room for them.
                unsafe { to.cast::<[f32; 12]>().write_unaligned(rows) };
                r.views.tables.va + at
            };
            build.geometries.push(g.for_card([moved, numbers_at, corners_at]));
            if place != NOWHERE {
                let ((from, at), (others, numbers_from)) = (split(corners_at), split(numbers_at));
                let here = if g.counts().1 == 0 { 0 } else { g.triangles() };
                let mut words: Vec<u32> = rows.iter().map(|f| f.to_bits()).collect();
                words.extend([here, first, i as u32, geometries.len() as u32]);
                words.extend([g.corners_format(), if g.small() { 12 } else { g.stride() as u32 }, at, g.counts().1]);
                words.extend([g.number_bytes(), numbers_from, place, triangles]);
                let of_nothing = r.nothing.va;
                let from = [if from == 0 { of_nothing } else { from }, if others == 0 { of_nothing } else { others }];
                batch.beside.push(Run { step: Step::Positions, words, from, to: all.pool(), beside: 0, groups: here.div_ceil(THREADS).max(1) });
            }
            first += g.triangles();
        }
        if !top && !again {
            let entry = if keep_ok { new_kept_buf.map(|b| (b, new_kept_geoms)) } else { None };
            all.set_kept_indices(job.to, entry);
        }
        if top && job.of.count != 0 {
            let (table, [low, high, entries]) = all.places();
            let (from, at) = split(instances);
            let words = vec![job.of.count, at, place, low, high, entries];
            let beside = self.bench(descriptions);
            build.instances = beside;
            batch.unpacking.push(Run { step: Step::Instances, words, from: [from, table], to: all.pool(), beside, groups: job.of.count.div_ceil(THREADS) });
        }
        build.notes = self.bench(notes);
        if job.size_to != 0 {
            build.size = Some((self.bench(8), job.size_to));
        }
        batch.builds.push(build);

        let c = &all.counts;
        if top {
            c.of_instances.fetch_add(1, Relaxed);
            c.instances.fetch_add(job.of.count.into(), Relaxed);
        } else {
            if again { &c.updated } else { &c.built }.fetch_add(1, Relaxed);
            c.anew.fetch_add(u64::from(job.again && !again), Relaxed);
            c.of_files.fetch_add(u64::from(job.of_file), Relaxed);
            c.triangles.fetch_add(triangles.into(), Relaxed);
        }
        Ok(())
    }

    /// What the instances of a structure name that the builder must not see ([`crash`]): read from the card's memory, slowly.
    unsafe fn look_at(&self, job: &Job) {
        let r = self.shared();
        for i in 0..job.of.count {
            let mut d = [0u32; 16];
            // SAFETY: our own words; memory that was seen to be there.
            if !unsafe { r.space.read(r.space.title_address(job.of.at + 64 * u64::from(i)), d.as_mut_ptr().cast(), 64) } {
                r.why("instances that cannot be read");
                return;
            }
            let at = u64::from(d[14]) | u64::from(d[15]) << 32;
            let bad = match r.rays.at(at) {
                Some((_, Some(built))) if built.flags & !0x3f == 0 => None,
                Some((_, Some(_))) => Some("an instance of a structure with odd flags"),
                Some((_, None)) => Some("an instance of a structure nobody built"),
                None if at == 0 => Some("an instance of no structure"),
                None if r.rays.holds(at) => Some("an instance of a structure that was given back or never taken"),
                None => Some("an instance of a structure that is not ours"),
            };
            if let Some(why) = bad {
                r.why_of(why, || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
            if d[..12].iter().any(|f| f & 0x7f80_0000 == 0x7f80_0000) {
                r.why_of("an instance that lies nowhere", || format!("{i} of {} for {:#x}: {d:x?}", job.of.count, job.to));
            }
        }
    }

    /// How far a program of ours may read from an address of the engine's on, counted from the 16 bytes it lies in (`at` behind them).
    fn end_of(&self, address: u64, at: u32) -> u32 {
        let space = &self.shared().space;
        (space.room(space.title_address(address)) + u64::from(at)).min(0xffff_fff0) as u32 & !3
    }

    /// Sees to it that the bench has room for a build. (`to`: what is built there twice is built one after the other.)
    unsafe fn make_room(&mut self, batch: &mut Batch, bytes: u64, to: u64) -> Result<(), String> {
        let full = self.bench.as_ref().is_none_or(|b| b.used + bytes > b.bytes);
        if full || batch.builds.iter().any(|b| b.to == to) {
            // SAFETY: the caller's.
            unsafe { self.finish(batch) };
        }
        if self.bench.as_ref().is_none_or(|b| bytes > b.bytes) {
            let r = self.shared();
            let bytes = bytes.next_power_of_two().max(BENCH);
            let buffer = rays::own_buffer(&r.device, bytes)?;
            // SAFETY: a plain query.
            let va = unsafe { buffer.GetGPUVirtualAddress() };
            if let Some(old) = self.bench.replace(Bench { buffer, va, bytes, used: 0 }) {
                r.rays.no_longer(old.buffer);
            }
        }
        Ok(())
    }

    /// Runs of our programs, beside each other. (There can be hundreds in a frame: they count for the list's length like the engine's.)
    ///
    /// # Safety
    /// As [`Recorder::begin`]; what they name lives as long as the list runs.
    unsafe fn our_runs(&mut self, runs: &[Run]) {
        let r = self.shared();
        let mut last = None;
        for step in runs {
            let anew = self.longer() || last.is_none();
            let list = self.list();
            // SAFETY: the caller's; programs of ours, whose root signature has these parameters.
            unsafe {
                if anew {
                    list.SetComputeRootSignature(&r.rays.signature);
                    (self.state, self.sets[1], last) = (0, Set::default(), None);
                }
                if last != Some(step.step) {
                    last = Some(step.step);
                    list.SetPipelineState(r.rays.program(step.step));
                }
                list.SetComputeRoot32BitConstants(0, step.words.len() as u32, step.words.as_ptr().cast(), 0);
                list.SetComputeRootShaderResourceView(1, step.from[0]);
                list.SetComputeRootShaderResourceView(2, step.from[1]);
                list.SetComputeRootUnorderedAccessView(3, step.to);
                list.SetComputeRootUnorderedAccessView(4, if step.beside != 0 { step.beside } else { step.to });
                if super::super::overlap::wanted_independent() {
                    self.overlapping([step.groups, 1, 1]);
                } else {
                    list.Dispatch(step.groups, 1, 1);
                }
                self.worked = true;
            }
        }
    }

    /// Records everything of a batch.
    unsafe fn finish(&mut self, batch: &mut Batch) {
        let batch = std::mem::take(batch);
        if let Some(b) = &mut self.bench {
            b.used = 0;
        }
        if batch.builds.is_empty() {
            return;
        }
        let r = self.shared();
        let list = self.list();
        self.mark(clock::STRUCTURES, || "structures for rays".into());
        self.tracker.memory();
        self.overlap.emit(&mut self.tracker, &list);
        // SAFETY: the caller's list; buffers that live as long as it runs; programs of ours, whose root signature has these parameters.
        unsafe {
            if !batch.unpacking.is_empty() {
                self.our_runs(&batch.unpacking);
                rays::barrier(&self.list());
                r.rays.counts.unpacked.fetch_add(batch.unpacking.iter().filter(|r| r.step != Step::Instances).count() as u64, Relaxed);
            }
            self.our_runs(&batch.beside);
            for b in &batch.builds {
                self.longer();
                self.crumb(|| format!("build {:#x} kind {} of {} flags {:#x}{}", b.to, b.of.kind, b.of.count, b.of.wanted(), if b.again { " again" } else { "" }));
                let flags = if b.again { r.rays.again(b.of.wanted()) } else { b.of.wanted() };
                let count = if b.of.kind == TOP { b.of.count } else { b.geometries.len() as u32 };
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: b.to,
                    Inputs: rays::inputs(b.of.kind, flags, count, b.instances, &b.geometries),
                    SourceAccelerationStructureData: if b.again { b.to } else { 0 },
                    ScratchAccelerationStructureData: b.notes,
                };
                let size = b.size.map(|(at, _)| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: at,
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                });
                self.list().BuildRaytracingAccelerationStructure(&desc, size.as_ref().map(std::slice::from_ref));
                self.worked = true;
            }
            let list = self.list();
            rays::barrier(&list);
            // (Ray Reconstruction follows what moves in reflections: the instances are on the bench until the next batch.)
            if let Some(store) = rr::store() {
                let took = batch.builds.iter().filter(|b| b.of.kind == TOP).filter(|b| store.take(&list, b.to, b.instances, b.of.count)).count();
                if took != 0 {
                    self.state = 0;
                    self.sets[1] = Set::default();
                }
            }
            // The engine's processor reads the sizes some frames from now. Until then they say nothing.
            let mut copied = false;
            for (at, object) in batch.builds.iter().filter_map(|b| b.size) {
                let address = r.space.title_address(self.arguments_in(object, 0));
                self.reach("a ray structure's size", address, 8);
                if let Some(p) = r.space.pointer(address) {
                    p.cast::<u64>().write_unaligned(0);
                }
                let (Some((buffer, to)), Some(bench)) = (r.space.place(address), &self.bench) else {
                    r.why("a structure's smaller size has nowhere to go");
                    continue;
                };
                r.space.the_card_writes(address, 8);
                list.CopyBufferRegion(buffer, to, &bench.buffer, at - bench.va, 8);
                copied = true;
            }
            if copied {
                rays::barrier(&list);
            }
        }
        self.tracker.memory();
        self.worked = true;
    }
}

/// (The least a packed buffer is, for a source that says nothing.)
const _: () = assert!(PACKED_HEAD == 12 && NOWHERE == u32::MAX);
