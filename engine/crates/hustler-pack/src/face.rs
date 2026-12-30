//! What a program reads, as `hustler-pc` takes it (`render/bindings.rs`, tag `VSH5`): the old layer's cache entry (`larp-gpu`,
//! `shader_cache.rs`, `encode`) without the code.
use hustler_pc::render::bindings::Bindings;
use larp_shader::emit::sites::{SLOT_RT_COUNTS, SLOT_RTAS, USER_RTAS};
use larp_shader::emit::{HostShader, SLOT_FAULTS, SLOT_MEMORY};
use larp_shader::{HwStage, RootType};

/// The binding data of `s`, read back once as the renderer will.
pub fn of(s: &HostShader) -> Result<Vec<u8>, String> {
    let face = encode(&for_hustler(s)?)?;
    Bindings::read(&face).map_err(|e| format!("its bindings: {e}"))?;
    Ok(face)
}

/// The old layer named a structure for rays by a word of the constants; the renderer wants it in the list of raw buffers taken out of
/// tables, with 0 or 1 for whether the program looks up what it hit.
fn for_hustler(s: &HostShader) -> Result<HostShader, String> {
    let mut s = s.clone();
    if s.root_srvs.contains(&SLOT_MEMORY) {
        return Err("it reads the console's memory by address".to_owned());
    }
    s.root_uavs.retain(|&u| u != SLOT_FAULTS && u != SLOT_RT_COUNTS);
    let is_structure = |t: u8| (SLOT_RTAS..SLOT_RTAS + 4).contains(&t);
    for u in std::mem::take(&mut s.user_data) {
        match u.root {
            RootType::Other(n) if (USER_RTAS..USER_RTAS + 4).contains(&n) => {
                let t = SLOT_RTAS + (n - USER_RTAS) as u8;
                if s.root_srvs.contains(&t) {
                    let places = s.root_uavs.contains(&t);
                    s.promoted_srvs.push((t, u.slot, u.dword / 8, u32::from(places)));
                }
            }
            _ => s.user_data.push(u),
        }
    }
    let named = s.promoted_srvs.iter().filter(|p| is_structure(p.0)).count();
    if named != s.root_srvs.iter().filter(|&&t| is_structure(t)).count() {
        return Err("a structure for rays from nowhere".to_owned());
    }
    Ok(s)
}

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn rows<const N: usize>(out: &mut Vec<u8>, rows: impl ExactSizeIterator<Item = [u32; N]>) {
    out.extend((rows.len() as u32).to_le_bytes());
    out.extend(rows.flatten().flat_map(u32::to_le_bytes));
}

fn encode(s: &HostShader) -> Result<Vec<u8>, String> {
    let stage: u32 = match s.stage {
        HwStage::Vs => 4,
        HwStage::Ps => 5,
        HwStage::Ms => 6,
        HwStage::Cs => 7,
        _ => return Err(format!("a program of stage {:?}", s.stage)),
    };
    let mut out = b"VSH5".to_vec();
    out.extend([stage, 0].iter().flat_map(|w| w.to_le_bytes()));
    rows(&mut out, s.user_data.iter().map(|u| [u.index, u32::from(u.slot), root_code(u.root), u.dword]));
    rows(&mut out, s.samplers.iter().copied());
    rows(
        &mut out,
        s.static_samplers.iter().map(|t| {
            let [u, v, w] = t.address;
            [t.filter, u, v, w, t.mip_lod_bias.to_bits(), t.max_anisotropy, t.comparison, t.border, t.min_lod.to_bits(), t.max_lod.to_bits()]
        }),
    );
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        out.extend((slots.len() as u32).to_le_bytes());
        out.extend(slots);
    }
    rows(
        &mut out,
        s.root_indexed_views.iter().map(|v| [u32::from(v.table_slot), u32::from(v.constant_slot), v.constant_dword, v.byte_offset, u32::from(v.shift)]),
    );
    rows(&mut out, s.half_views.iter().map(|&(slot, dword)| [u32::from(slot), dword]));
    out.extend([s.half_accesses, s.lds_meetings[0], s.lds_meetings[1]].iter().flat_map(|w| w.to_le_bytes()));
    rows(&mut out, s.constant_reads.iter().map(|&(slot, dword, end, computed)| [u32::from(slot), dword, end, computed]));
    rows(&mut out, s.slot_views.iter().map(|&(slot, entry)| [u32::from(slot), entry]));
    rows(&mut out, s.promoted_cbvs.iter().map(|&(b, slot, entry)| [u32::from(b), u32::from(slot), entry]));
    rows(&mut out, s.promoted_srvs.iter().map(|&(t, slot, entry, most)| [u32::from(t), u32::from(slot), entry, most]));
    rows(&mut out, s.promoted_table_srvs.iter().map(|&(t, slot, entry, shape)| [u32::from(t), u32::from(slot), entry, u32::from(shape)]));
    out.extend(u32::from(s.promoted_bundle).to_le_bytes());
    rows(&mut out, s.promoted_samplers.iter().map(|&(r, slot, first, count)| [u32::from(r), u32::from(slot), first, u32::from(count)]));
    rows(&mut out, s.promoted_table_uavs.iter().map(|&(u, slot, entry, shape)| [u32::from(u), u32::from(slot), entry, u32::from(shape)]));
    let flags = u32::from(s.packed_shifts) | u32::from(s.direct_tables) << 1;
    out.extend([flags, u32::from(s.raw_uav_shift_base)].iter().flat_map(|w| w.to_le_bytes()));
    // (The renderer cannot check the digest behind it and does not.)
    out.extend(*blake3::hash(&out).as_bytes());
    Ok(out)
}
