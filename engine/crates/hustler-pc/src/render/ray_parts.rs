//! What the engine traces rays for, in three parts that can be left out one by one: the rays of a part's programs then go through a structure with
//! nothing in it and miss. All else of the engine stays as it is.
//!
//! Programs that only shade or smooth what other rays hit follow those and have no part. (The parts, and which program is in which, are PengVIn's, by
//! Panzanella: `host_rt/parts.rs`, GPL-3.0-or-later.)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Reflections,
    /// The light that comes from other surfaces.
    Lighting,
    Shadows,
}

/// By the sums of their programs.
const PROGRAMS: [(u64, Part); 54] = [
    (0xbe59_cd59_3738_e557, Part::Reflections), // PPR_Raytrace
    (0x41d9_4341_5588_0e8a, Part::Reflections), // RaytraceVBuffer_RayBinning_ShaderBinning_Mixed
    (0x6d7f_e774_5ab9_c6d8, Part::Reflections), // RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar
    (0x08e5_0a38_1bf0_a55d, Part::Reflections), // RaytraceVBuffer_RayBinning_ShaderBinning_Shared
    (0x8e5d_070d_8d47_93ea, Part::Reflections), // RaytraceVBuffer_RayBinning_ShaderBinning_Shared_WithFar
    (0x0fa0_a1fc_b90a_8d21, Part::Reflections), // RaytraceVBuffer_ShaderBinning
    (0x381e_f164_94cc_782d, Part::Reflections), // RaytraceVBuffer_ShaderBinning_WithFar
    (0xa74a_0746_279f_960d, Part::Lighting), // IrradianceCache_GatherVBuffer
    (0xb58e_b3ca_6ee4_6427, Part::Lighting), // IrradianceCache_GatherVBuffer_WithFar
    (0x5f13_c955_0dc4_ab39, Part::Lighting), // IrradianceCache_ShadowTrace
    (0xf607_780a_a8e5_02d0, Part::Lighting), // IrradianceCache_ShadowTrace_WithFar
    (0xaeb9_3e08_8825_0bd3, Part::Lighting), // Primary_GatherVBuffer
    (0x3592_426e_3e91_42d8, Part::Lighting), // Primary_GatherVBuffer_WithFar
    (0xf76a_be01_1ea6_78b3, Part::Lighting), // ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning
    (0xd5f6_125b_5272_3fc9, Part::Lighting), // ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning_WithFar
    (0x0f93_82de_7390_1605, Part::Lighting), // ScreenProbes_TraceRays_BVH_Shared_ShaderBinning
    (0xca91_c139_2fd0_98a4, Part::Lighting), // ScreenProbes_TraceRays_BVH_Shared_ShaderBinning_WithFar
    (0x9ac4_b1d1_24bf_5473, Part::Lighting), // ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning
    (0xf22a_76fc_b967_ee59, Part::Lighting), // ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar
    (0x3adb_6fc8_6da1_1a5b, Part::Lighting), // ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning
    (0x306e_8053_bb5c_7b83, Part::Lighting), // ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning_WithFar
    (0x32ed_072b_9f84_5048, Part::Shadows), // LaserLightShadowRaytracing
    (0xb0f7_1128_0e29_8008, Part::Shadows), // RTDistantLODLightShadow
    (0xa1b2_0bc4_7e3c_9597, Part::Shadows), // RTDistantShadowTrace32_Tiled
    (0xe8c9_6235_8d86_2e3f, Part::Shadows), // RTDistantShadowTraceLeakPlug32_Tiled
    (0xafee_a48b_bb99_13ad, Part::Shadows), // RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled
    (0x1782_9ac7_1aab_4e8d, Part::Shadows), // RTDistantShadowTraceTemporalUpsample4X32_Tiled
    (0xe9c3_9e7e_fe3c_508d, Part::Shadows), // RTShadowTrace32HQ
    (0x8816_46f6_29ed_5b13, Part::Shadows), // RTShadowTrace32HQFarOnly
    (0xfb51_5ca9_5d69_4c18, Part::Shadows), // RTShadowTrace32HQ_Tiled
    (0x534b_3645_dd34_4ab2, Part::Shadows), // RTShadowTrace32HQ_TiledFarOnly
    (0x43ce_3255_529b_200a, Part::Shadows), // RTShadowTrace32TemporalHQ
    (0xb1e1_f8b5_8b12_a8bb, Part::Shadows), // RTShadowTrace32TemporalHQFarOnly
    (0xc2d3_fdef_fa83_9418, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver2RPP
    (0xa96b_b7e1_9625_fc8d, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver2RPPFarOnly
    (0xffd9_788b_a9fe_c033, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver2RPP_Tiled
    (0xa41f_0b55_3a07_e79d, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver2RPP_TiledFarOnly
    (0x9ad3_5778_22ed_8af2, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver4RPP
    (0x9701_445d_b7a7_e2f9, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver4RPPFarOnly
    (0x693d_1d78_7d4a_22eb, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver4RPP_Tiled
    (0x22f3_f0f7_4693_bff9, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver4RPP_TiledFarOnly
    (0xd50c_03da_6d93_5d87, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver8RPP
    (0xf656_e96a_62bb_116b, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver8RPPFarOnly
    (0x7ec1_22fc_9eed_f367, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver8RPP_Tiled
    (0x2219_25bf_9ed4_e06e, Part::Shadows), // RTShadowTrace32TemporalHQ_OneOver8RPP_TiledFarOnly
    (0x1250_dc06_56b3_c091, Part::Shadows), // RTShadowTrace32TemporalHQ_Tiled
    (0x8137_8347_8ebb_80e6, Part::Shadows), // RTShadowTrace32TemporalHQ_TiledFarOnly
    (0x559d_9f01_84e1_5fe3, Part::Shadows), // TraceShadowRays_Checkerboard
    (0x96cc_b14e_f981_fd85, Part::Shadows), // TraceShadowRays_Eighth
    (0x07c9_3bfb_77fe_cebb, Part::Shadows), // TraceShadowRays_Full
    (0xdbdb_f362_9872_7135, Part::Shadows), // TraceShadowRays_FullAdaptive
    (0x4e81_6e1e_f600_ddcf, Part::Shadows), // TraceShadowRays_Fullres
    (0x002e_93a6_cc2a_a355, Part::Shadows), // TraceShadowRays_Half
    (0x0e64_f14f_ae06_0d04, Part::Shadows), // TraceShadowRays_Quarter
];

pub(crate) fn part_of(program: Option<u64>) -> Option<Part> {
    PROGRAMS.iter().find(|p| Some(p.0) == program).map(|p| p.1)
}

/// The parts `LARP_RT` leaves out by name (`no-reflections,no-lighting,no-shadows`), as bits.
pub(super) fn left_out(says: &str) -> u32 {
    let of = |name: &str| match name.trim() {
        "no-reflections" => Part::Reflections.bit(),
        "no-lighting" => Part::Lighting.bit(),
        "no-shadows" => Part::Shadows.bit(),
        _ => 0,
    };
    says.split(',').map(of).fold(0, |all, one| all | one)
}

impl Part {
    pub(super) fn bit(self) -> u32 {
        1 << self as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_left_out_by_name() {
        assert_eq!(["", "minimal", "no-reflections", "no-shadows, no-lighting"].map(left_out), [0, 0, 1, 6]);
        assert_eq!(part_of(Some(0xbe59_cd59_3738_e557)), Some(Part::Reflections));
        assert_eq!((part_of(Some(1)), part_of(None)), (None, None));
        assert!(PROGRAMS.iter().enumerate().all(|(i, p)| PROGRAMS[..i].iter().all(|q| q.0 != p.0)), "each once");
    }
}
