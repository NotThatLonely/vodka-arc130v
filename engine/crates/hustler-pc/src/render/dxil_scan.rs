//! Lightweight LLVM 3.7 DXIL bitcode scanner classifying heap-indexed (`createHandleFromHeap`)
//! `RWByteAddressBuffer` vs `RWTypedBuffer` UAV usage per shader stage.
//!
//! Runs once per shader with `bindings.system == true` when loaded from `render.pack` (or swap folder),
//! never alters root-signature bytes or PSO cache keys (`CACHE: NONE`), and lets `Recorder::word_of()`
//! apply exact-bounds `raw_twin` / tiny `wide_typed_uav_twin` on Intel Arc without widening typed UAVs
//! globally across the shared 4 GiB `Space` window.
/// How a shader stage accesses UAV descriptors fetched via `dx.op.createHandleFromHeap`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HeapRawUav {
    /// No heap-indexed `RWByteAddressBuffer` UAV accesses (fast path: zero `Recorder::words()` overhead).
    #[default]
    None,
    /// Heap-indexed `RWByteAddressBuffer` UAVs only, and zero heap-indexed `RWTypedBuffer` UAVs.
    /// Safe to rewrite typed-UAV entries in `t252` tables to exact-bounds `R32_TYPELESS + FLAG_RAW` twins.
    RawOnly,
    /// Both heap-indexed `RWByteAddressBuffer` and `RWTypedBuffer` UAVs (e.g. `5cf00dc3`/`559d9f01`/`ba8d7e91`
    /// annotating tiny `R32_UINT[13/22]` counter structs as both). Keep typed format and widen tiny twins only.
    RawAndTyped,
}

fn u32_le(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn dxil_bitcode(dxbc: &[u8]) -> Option<&[u8]> {
    if dxbc.len() < 0x20 || &dxbc[0..4] != b"DXBC" {
        return None;
    }
    let total = u32_le(dxbc, 0x18)? as usize;
    let data = dxbc.get(..total)?;
    let count = (u32_le(data, 0x1c)? as usize).min(256);
    for i in 0..count {
        let off = u32_le(data, 0x20 + 4 * i)? as usize;
        if data.get(off..off + 4) == Some(b"DXIL") {
            let size = u32_le(data, off + 4)? as usize;
            let part = data.get(off + 8..off + 8 + size)?;
            let prog_bytes = (u32_le(part, 4)? as usize).checked_mul(4)?;
            let part = part.get(..prog_bytes)?;
            if part.get(8..12) != Some(b"DXIL") {
                return None;
            }
            let start = 8usize.checked_add(u32_le(part, 16)? as usize)?;
            let len = u32_le(part, 20)? as usize;
            return part.get(start..start.checked_add(len)?);
        }
    }
    None
}

/// Scans a DXBC/DXIL shader container and classifies its heap-indexed UAV accesses.
/// Returns [`HeapRawUav::None`] on any non-DXIL or truncated input without panicking.
pub fn heap_raw_uav(dxbc: &[u8]) -> HeapRawUav {
    let Some(bitcode) = dxil_bitcode(dxbc) else { return HeapRawUav::None };
    scan_bitcode(bitcode).unwrap_or(HeapRawUav::None)
}

#[derive(Clone, Copy)]
enum AbbrevOp {
    Lit(u64),
    Fixed(u32),
    Vbr(u32),
    Array,
    Char6,
    Blob,
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, end: data.len().saturating_mul(8) }
    }

    #[inline]
    fn read(&mut self, bits: u32) -> Option<u64> {
        if bits == 0 {
            return Some(0);
        }
        if bits > 64 || self.pos.checked_add(bits as usize)? > self.end {
            return None;
        }
        let mut out = 0u64;
        let mut got = 0u32;
        let mut rem = bits;
        while rem > 0 {
            let byte = *self.data.get(self.pos >> 3)?;
            let bit = (self.pos & 7) as u32;
            let take = rem.min(8 - bit);
            let mask = ((1u16 << take) - 1) as u8;
            out |= u64::from((byte >> bit) & mask) << got;
            self.pos += take as usize;
            got += take;
            rem -= take;
        }
        Some(out)
    }

    #[inline]
    fn vbr(&mut self, width: u32) -> Option<u64> {
        if !(2..=32).contains(&width) {
            return None;
        }
        let low_bits = width - 1;
        let mask = (1u64 << low_bits) - 1;
        let high = 1u64 << low_bits;
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            let piece = self.read(width)?;
            if shift < 64 {
                out |= (piece & mask).wrapping_shl(shift);
            }
            if piece & high == 0 {
                return Some(out);
            }
            shift = shift.saturating_add(low_bits);
            if shift > 70 {
                return None;
            }
        }
    }

    #[inline]
    fn align32(&mut self) -> Option<()> {
        let rem = self.pos & 31;
        if rem != 0 {
            self.pos = self.pos.checked_add(32 - rem)?;
        }
        (self.pos <= self.end).then_some(())
    }

    fn read_abbrev_def(&mut self) -> Option<Vec<AbbrevOp>> {
        let nops = self.vbr(5)? as usize;
        if nops > 256 {
            return None;
        }
        let mut ops = Vec::with_capacity(nops);
        for _ in 0..nops {
            if self.read(1)? != 0 {
                ops.push(AbbrevOp::Lit(self.vbr(8)?));
            } else {
                match self.read(3)? {
                    1 => ops.push(AbbrevOp::Fixed(self.vbr(5)? as u32)),
                    2 => ops.push(AbbrevOp::Vbr(self.vbr(5)? as u32)),
                    3 => ops.push(AbbrevOp::Array),
                    4 => ops.push(AbbrevOp::Char6),
                    5 => ops.push(AbbrevOp::Blob),
                    _ => return None,
                }
            }
        }
        Some(ops)
    }

    #[inline]
    fn decode_op(&mut self, op: AbbrevOp) -> Option<u64> {
        match op {
            AbbrevOp::Lit(v) => Some(v),
            AbbrevOp::Fixed(w) => self.read(w),
            AbbrevOp::Vbr(w) => self.vbr(w),
            AbbrevOp::Char6 => {
                let c = self.read(6)? as u8;
                Some(u64::from(match c {
                    0..=25 => b'a' + c,
                    26..=51 => b'A' + (c - 26),
                    52..=61 => b'0' + (c - 52),
                    62 => b'.',
                    _ => b'_',
                }))
            }
            AbbrevOp::Array | AbbrevOp::Blob => None,
        }
    }

    fn read_abbrev_record(&mut self, ab: &[AbbrevOp], out: &mut Vec<u64>) -> Option<u64> {
        out.clear();
        let mut i = 0;
        while i < ab.len() {
            match ab[i] {
                AbbrevOp::Array => {
                    let elem = *ab.get(i + 1)?;
                    let cnt = self.vbr(6)? as usize;
                    if cnt > 1 << 20 {
                        return None;
                    }
                    out.reserve(cnt);
                    for _ in 0..cnt {
                        out.push(self.decode_op(elem)?);
                    }
                    i += 2;
                }
                AbbrevOp::Blob => {
                    let cnt = self.vbr(6)? as usize;
                    self.align32()?;
                    let padded = cnt.checked_add(3)? & !3;
                    self.pos = self.pos.checked_add(padded.checked_mul(8)?)?;
                    if self.pos > self.end {
                        return None;
                    }
                    i += 1;
                }
                op => {
                    out.push(self.decode_op(op)?);
                    i += 1;
                }
            }
        }
        if out.is_empty() {
            return None;
        }
        let code = out.remove(0);
        Some(code)
    }

    fn read_unabbrev_record(&mut self, out: &mut Vec<u64>) -> Option<u64> {
        let code = self.vbr(6)?;
        let nops = self.vbr(6)? as usize;
        if nops > 1 << 20 {
            return None;
        }
        out.clear();
        out.reserve(nops);
        for _ in 0..nops {
            out.push(self.vbr(6)?);
        }
        Some(code)
    }

    fn enter_subblock(&mut self) -> Option<(u32, u32, usize)> {
        let sub_id = self.vbr(8)? as u32;
        let sub_al = self.vbr(4)? as u32;
        if sub_al == 0 || sub_al > 32 {
            return None;
        }
        self.align32()?;
        let words = self.read(32)? as usize;
        let sub_end = self.pos.checked_add(words.checked_mul(32)?)?;
        if sub_end > self.end {
            return None;
        }
        Some((sub_id, sub_al, sub_end))
    }
}

struct BlockInfo {
    entries: Vec<(u32, Vec<Vec<AbbrevOp>>)>,
}

impl BlockInfo {
    fn new() -> Self {
        Self { entries: Vec::new() }
    }

    fn push(&mut self, bid: u32, ab: Vec<AbbrevOp>) {
        if let Some((_, list)) = self.entries.iter_mut().find(|(id, _)| *id == bid) {
            list.push(ab);
        } else {
            self.entries.push((bid, vec![ab]));
        }
    }

    fn for_block(&self, bid: u32) -> Vec<Vec<AbbrevOp>> {
        self.entries.iter().find(|(id, _)| *id == bid).map_or_else(Vec::new, |(_, list)| list.clone())
    }
}

fn parse_blockinfo(r: &mut BitReader<'_>, al: u32, end: usize, bi: &mut BlockInfo, ops: &mut Vec<u64>) -> Option<()> {
    let mut cur_bid: Option<u32> = None;
    while r.pos < end {
        match r.read(al)? {
            0 => {
                r.align32()?;
                return Some(());
            }
            1 => {
                let (_, _, sub_end) = r.enter_subblock()?;
                r.pos = sub_end;
            }
            2 => {
                let ab = r.read_abbrev_def()?;
                if let Some(bid) = cur_bid {
                    bi.push(bid, ab);
                }
            }
            3 => {
                let code = r.read_unabbrev_record(ops)?;
                if code == 1 && !ops.is_empty() {
                    cur_bid = Some(ops[0] as u32);
                }
            }
            _ => {
                r.pos = end;
                return Some(());
            }
        }
    }
    Some(())
}

fn scan_bitcode(bc: &[u8]) -> Option<HeapRawUav> {
    if bc.len() < 8 || &bc[..4] != b"BC\xc0\xde" {
        return None;
    }
    let mut r = BitReader::new(bc);
    r.pos = 32;
    if r.read(2)? != 1 {
        return None;
    }
    let (mod_id, mod_al, mod_end) = r.enter_subblock()?;
    if mod_id != 8 {
        return None;
    }

    let mut bi = BlockInfo::new();
    let mut mod_abbrevs: Vec<Vec<AbbrevOp>> = Vec::new();
    let mut ops: Vec<u64> = Vec::with_capacity(32);

    let mut i32_tid: Option<usize> = None;
    let mut res_props_tid: Option<usize> = None;
    let mut type_is_void: Vec<bool> = Vec::new();
    let mut ptr_elem: Vec<(usize, usize)> = Vec::new();
    let mut fn_types: Vec<(usize, usize, usize)> = Vec::new(); // (tid, ret_ty, nparams)
    let mut fn_ret_void: Vec<(usize, bool)> = Vec::new();
    let mut fn_nparams: Vec<(usize, usize)> = Vec::new();

    let mut mod_val_idx: usize = 0;
    let mut fn_val_ret_void: Vec<(usize, bool)> = Vec::new();
    let mut def_fn_nargs: Vec<usize> = Vec::new();
    let mut heap_fn: Option<usize> = None;
    let mut bind_fn: Option<usize> = None;
    let mut annot_fn: Option<usize> = None;
    let mut const_i32: Vec<(usize, u32)> = Vec::new();
    let mut const_res_props: Vec<(usize, u32)> = Vec::new();
    let mut func_blocks: Vec<(usize, u32, usize)> = Vec::new();

    while r.pos < mod_end {
        match r.read(mod_al)? {
            0 => {
                r.align32()?;
                break;
            }
            1 => {
                let (sub_id, sub_al, sub_end) = r.enter_subblock()?;
                match sub_id {
                    0 => parse_blockinfo(&mut r, sub_al, sub_end, &mut bi, &mut ops)?,
                    17 => {
                        // TYPE_BLOCK_ID_NEW
                        let mut abbrevs = bi.for_block(17);
                        let mut struct_name: Vec<u8> = Vec::new();
                        while r.pos < sub_end {
                            let code = match r.read(sub_al)? {
                                0 => {
                                    r.align32()?;
                                    break;
                                }
                                1 => {
                                    let (_, _, nested_end) = r.enter_subblock()?;
                                    r.pos = nested_end;
                                    continue;
                                }
                                2 => {
                                    abbrevs.push(r.read_abbrev_def()?);
                                    continue;
                                }
                                3 => r.read_unabbrev_record(&mut ops)?,
                                aid => {
                                    let ab = abbrevs.get((aid as usize).checked_sub(4)?)?;
                                    r.read_abbrev_record(ab, &mut ops)?
                                }
                            };
                            match code {
                                1 => {} // NUMENTRY
                                19 => {
                                    struct_name.clear();
                                    struct_name.extend(ops.iter().map(|&b| b as u8));
                                }
                                c => {
                                    let tid = type_is_void.len();
                                    type_is_void.push(c == 2);
                                    match c {
                                        7 if ops.first() == Some(&32) => i32_tid = Some(tid),
                                        11 if !ops.is_empty() => ptr_elem.push((tid, ops[0] as usize)),
                                        21 if ops.len() >= 2 => fn_types.push((tid, ops[1] as usize, ops.len() - 2)),
                                        12 if ops.len() >= 3 => fn_types.push((tid, ops[2] as usize, ops.len() - 3)),
                                        20 => {
                                            if struct_name == b"dx.types.ResourceProperties" {
                                                res_props_tid = Some(tid);
                                            }
                                            struct_name.clear();
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        for &(tid, ret_ty, nparams) in &fn_types {
                            let is_void = type_is_void.get(ret_ty).copied().unwrap_or(false);
                            fn_ret_void.push((tid, is_void));
                            fn_nparams.push((tid, nparams));
                        }
                    }
                    11 => {
                        // MODULE CONSTANTS_BLOCK
                        parse_constants_block(&mut r, sub_al, sub_end, &bi, &mut ops, i32_tid, res_props_tid, &mut mod_val_idx, &mut const_i32, &mut const_res_props)?;
                    }
                    14 => {
                        // VALUE_SYMTAB
                        let mut abbrevs = bi.for_block(14);
                        while r.pos < sub_end {
                            let code = match r.read(sub_al)? {
                                0 => {
                                    r.align32()?;
                                    break;
                                }
                                1 => {
                                    let (_, _, nested_end) = r.enter_subblock()?;
                                    r.pos = nested_end;
                                    continue;
                                }
                                2 => {
                                    abbrevs.push(r.read_abbrev_def()?);
                                    continue;
                                }
                                3 => r.read_unabbrev_record(&mut ops)?,
                                aid => {
                                    let ab = abbrevs.get((aid as usize).checked_sub(4)?)?;
                                    r.read_abbrev_record(ab, &mut ops)?
                                }
                            };
                            if code == 1 && ops.len() >= 2 {
                                let vid = ops[0] as usize;
                                let name_ops = &ops[1..];
                                if name_ops.len() == 26 && name_ops.iter().copied().zip(*b"dx.op.createHandleFromHeap").all(|(a, b)| a == u64::from(b)) {
                                    heap_fn = Some(vid);
                                } else if name_ops.len() == 29 && name_ops.iter().copied().zip(*b"dx.op.createHandleFromBinding").all(|(a, b)| a == u64::from(b)) {
                                    bind_fn = Some(vid);
                                } else if name_ops.len() == 20 && name_ops.iter().copied().zip(*b"dx.op.annotateHandle").all(|(a, b)| a == u64::from(b)) {
                                    annot_fn = Some(vid);
                                }
                            }
                        }
                    }
                    12 => {
                        func_blocks.push((r.pos, sub_al, sub_end));
                    }
                    _ => {}
                }
                r.pos = sub_end;
            }
            2 => mod_abbrevs.push(r.read_abbrev_def()?),
            3 => {
                let code = r.read_unabbrev_record(&mut ops)?;
                record_module_value(code, &ops, &ptr_elem, &fn_ret_void, &fn_nparams, &mut mod_val_idx, &mut fn_val_ret_void, &mut def_fn_nargs);
            }
            aid => {
                let ab = mod_abbrevs.get((aid as usize).checked_sub(4)?)?;
                let code = r.read_abbrev_record(ab, &mut ops)?;
                record_module_value(code, &ops, &ptr_elem, &fn_ret_void, &fn_nparams, &mut mod_val_idx, &mut fn_val_ret_void, &mut def_fn_nargs);
            }
        }
    }

    let (Some(heap_fn), Some(annot_fn)) = (heap_fn, annot_fn) else {
        return Some(HeapRawUav::None);
    };

    let mut has_heap_raw_uav = false;
    let mut has_heap_typed_uav = false;
    let mut heap_handles: Vec<usize> = Vec::new();
    let mut bind_handles: Vec<usize> = Vec::new();
    let mut f_const_i32: Vec<(usize, u32)> = Vec::new();
    let mut f_const_res_props: Vec<(usize, u32)> = Vec::new();

    for (fidx, &(fpos, fal, fend)) in func_blocks.iter().enumerate() {
        r.pos = fpos;
        let mut abbrevs = bi.for_block(12);
        let mut cur_vid = mod_val_idx + def_fn_nargs.get(fidx).copied().unwrap_or(0);
        heap_handles.clear();
        bind_handles.clear();
        f_const_i32.clear();
        f_const_i32.extend_from_slice(&const_i32);
        f_const_res_props.clear();
        f_const_res_props.extend_from_slice(&const_res_props);

        while r.pos < fend {
            match r.read(fal)? {
                0 => {
                    r.align32()?;
                    break;
                }
                1 => {
                    let (sub_id, sub_al, sub_end) = r.enter_subblock()?;
                    if sub_id == 11 {
                        parse_constants_block(&mut r, sub_al, sub_end, &bi, &mut ops, i32_tid, res_props_tid, &mut cur_vid, &mut f_const_i32, &mut f_const_res_props)?;
                    }
                    r.pos = sub_end;
                }
                2 => abbrevs.push(r.read_abbrev_def()?),
                aid => {
                    let code = if aid == 3 {
                        r.read_unabbrev_record(&mut ops)?
                    } else {
                        let ab = abbrevs.get((aid as usize).checked_sub(4)?)?;
                        r.read_abbrev_record(ab, &mut ops)?
                    };
                    // LLVM 3.7 void / metadata instructions that do not produce an SSA value.
                    if matches!(code, 1 | 10 | 11 | 12 | 15 | 24 | 31 | 32 | 35 | 36 | 39 | 44 | 45 | 50) {
                        continue;
                    }
                    if code == 34 && ops.len() >= 3 {
                        // FUNC_CODE_INST_CALL: [paramattr, ccinfo, (explicit_fnty), fn_rel, args...]
                        let cc = ops[1];
                        let (fn_id, arg_start, ret_void) = if cc & (1 << 15) != 0 {
                            if ops.len() < 4 {
                                cur_vid += 1;
                                continue;
                            }
                            let fnty = ops[2] as usize;
                            let fn_id = cur_vid.checked_sub(ops[3] as usize);
                            let rv = fn_ret_void.binary_search_by_key(&fnty, |&(id, _)| id).ok().is_some_and(|i| fn_ret_void[i].1);
                            (fn_id, 4, rv)
                        } else {
                            let fn_id = cur_vid.checked_sub(ops[2] as usize);
                            let rv = fn_id.and_then(|id| fn_val_ret_void.binary_search_by_key(&id, |&(fid, _)| fid).ok().map(|i| fn_val_ret_void[i].1)).unwrap_or(false);
                            (fn_id, 3, rv)
                        };
                        if fn_id == Some(heap_fn) {
                            heap_handles.push(cur_vid);
                        } else if bind_fn.is_some() && fn_id == bind_fn {
                            bind_handles.push(cur_vid);
                        } else if fn_id == Some(annot_fn) && ops.len() >= arg_start + 3 {
                            if let (Some(h_vid), Some(p_vid)) = (cur_vid.checked_sub(ops[arg_start + 1] as usize), cur_vid.checked_sub(ops[arg_start + 2] as usize)) {
                                let from_heap = heap_handles.binary_search(&h_vid).is_ok();
                                let from_bind = bind_handles.binary_search(&h_vid).is_ok();
                                // Fail closed on PHI/SELECT-derived handles in functions that also fetch from the heap.
                                if from_heap || (!heap_handles.is_empty() && !from_bind) {
                                    if let Ok(pi) = f_const_res_props.binary_search_by_key(&p_vid, |&(id, _)| id) {
                                        let w0 = f_const_res_props[pi].1;
                                        if w0 & 0x1000 != 0 {
                                            match w0 & 0xFF {
                                                11 => has_heap_raw_uav = true,
                                                10 => has_heap_typed_uav = true,
                                                _ => {}
                                            }
                                            if has_heap_raw_uav && has_heap_typed_uav {
                                                return Some(HeapRawUav::RawAndTyped);
                                            }
                                        }
                                    } else if from_heap {
                                        return Some(HeapRawUav::RawAndTyped);
                                    }
                                }
                            }
                        }
                        if !ret_void {
                            cur_vid += 1;
                        }
                    } else {
                        cur_vid += 1;
                    }
                }
            }
        }
    }

    Some(match (has_heap_raw_uav, has_heap_typed_uav) {
        (true, true) => HeapRawUav::RawAndTyped,
        (true, false) => HeapRawUav::RawOnly,
        (false, _) => HeapRawUav::None,
    })
}

#[expect(clippy::too_many_arguments, reason = "internal constants-block parser state")]
fn parse_constants_block(
    r: &mut BitReader<'_>,
    sub_al: u32,
    sub_end: usize,
    bi: &BlockInfo,
    ops: &mut Vec<u64>,
    i32_tid: Option<usize>,
    res_props_tid: Option<usize>,
    val_idx: &mut usize,
    const_i32: &mut Vec<(usize, u32)>,
    const_res_props: &mut Vec<(usize, u32)>,
) -> Option<()> {
    let mut abbrevs = bi.for_block(11);
    let mut cur_ty: Option<usize> = None;
    while r.pos < sub_end {
        let code = match r.read(sub_al)? {
            0 => {
                r.align32()?;
                break;
            }
            1 => {
                let (_, _, nested_end) = r.enter_subblock()?;
                r.pos = nested_end;
                continue;
            }
            2 => {
                abbrevs.push(r.read_abbrev_def()?);
                continue;
            }
            3 => r.read_unabbrev_record(ops)?,
            aid => {
                let ab = abbrevs.get((aid as usize).checked_sub(4)?)?;
                r.read_abbrev_record(ab, ops)?
            }
        };
        if code == 1 {
            cur_ty = ops.first().map(|&v| v as usize);
        } else {
            let vid = *val_idx;
            *val_idx += 1;
            if cur_ty == i32_tid {
                if code == 4 && !ops.is_empty() {
                    let v = ops[0];
                    let sval = if v & 1 != 0 { (v >> 1).wrapping_neg() } else { v >> 1 };
                    const_i32.push((vid, sval as u32));
                } else if code == 2 {
                    const_i32.push((vid, 0));
                }
            } else if cur_ty == res_props_tid {
                if code == 7 && !ops.is_empty() {
                    let w0_vid = ops[0] as usize;
                    if let Ok(idx) = const_i32.binary_search_by_key(&w0_vid, |&(id, _)| id) {
                        const_res_props.push((vid, const_i32[idx].1));
                    }
                } else if code == 2 {
                    const_res_props.push((vid, 0));
                }
            }
        }
    }
    Some(())
}

#[expect(clippy::too_many_arguments, reason = "internal module-record state")]
fn record_module_value(
    code: u64,
    ops: &[u64],
    ptr_elem: &[(usize, usize)],
    fn_ret_void: &[(usize, bool)],
    fn_nparams: &[(usize, usize)],
    mod_val_idx: &mut usize,
    fn_val_ret_void: &mut Vec<(usize, bool)>,
    def_fn_nargs: &mut Vec<usize>,
) {
    if !matches!(code, 7..=9) {
        return;
    }
    if code == 8 && ops.len() >= 3 {
        let fty = ops[0] as usize;
        let fn_tid = ptr_elem.binary_search_by_key(&fty, |&(id, _)| id).ok().map_or(fty, |i| ptr_elem[i].1);
        let ret_void = fn_ret_void.binary_search_by_key(&fn_tid, |&(id, _)| id).ok().is_some_and(|i| fn_ret_void[i].1);
        fn_val_ret_void.push((*mod_val_idx, ret_void));
        if ops[2] == 0 {
            let nargs = fn_nparams.binary_search_by_key(&fn_tid, |&(id, _)| id).ok().map_or(0, |i| fn_nparams[i].1);
            def_fn_nargs.push(nargs);
        }
    }
    *mod_val_idx += 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_input_returns_none_without_panicking() {
        assert_eq!(heap_raw_uav(&[]), HeapRawUav::None);
        assert_eq!(heap_raw_uav(b"DXBC1234"), HeapRawUav::None);
        assert_eq!(scan_bitcode(b"BC\xc0\xde\x00\x00\x00\x00"), None);
    }

}
