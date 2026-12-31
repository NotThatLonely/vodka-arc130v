//! The rest pipeline: a plain vertex pipeline bound in a mesh pipeline's place
//! behind its dispatch, where `HostPolicy::mesh_rest` says so.
//!
//! An Arc B580 under Windows lost its device (`DXGI_ERROR_DEVICE_HUNG`, a page
//! fault at the driver's own `0x8000...` addresses) with a mesh pipeline still
//! bound while copies, clears, dispatches, barriers or the list's close were
//! recorded. Found by MaxiMaster3557 (cnf-larp-arc-b580 `dbcc799f`,
//! `ed0a635e`), by way of larp-on-arc's `mesh_rest.rs`.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::s;

/// A vertex shader alone, with an empty root signature. Nothing draws with it.
const SOURCE: &str = r#"
[RootSignature("")]
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(2, 2, 2, 1); }
"#;

struct Rest(ID3D12PipelineState);
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Rest {}
// SAFETY: as above.
unsafe impl Sync for Rest {}

/// Binds the rest pipeline on the open `list`: the caller's pipeline is no
/// longer bound. False if there is none, and the list is as it was.
pub(crate) fn record(list: &ID3D12GraphicsCommandList) -> bool {
    static REST: OnceLock<Option<Rest>> = OnceLock::new();
    let rest = REST.get_or_init(|| {
        let device = &crate::host::host()?.device;
        make(device)
            .inspect_err(|error| tracing::warn!(%error, "no rest pipeline: mesh pipelines stay bound"))
            .ok()
    });
    let Some(Rest(pso)) = rest else { return false };
    // SAFETY: an open list and a pipeline kept for the run.
    unsafe { list.SetPipelineState(pso) };
    true
}

fn make(device: &ID3D12Device) -> windows::core::Result<Rest> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the calls; the blob's bytes
    // live while it does. The description borrows `root` without owning it.
    unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("mesh_rest"),
            None,
            None,
            s!("vs"),
            s!("vs_5_1"),
            0,
            0,
            &mut code,
            None,
        )?;
        let vs = code.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(vs.GetBufferPointer().cast::<u8>(), vs.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.GetBufferPointer(), BytecodeLength: vs.GetBufferSize() },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        Ok(Rest(device.CreateGraphicsPipelineState(&desc)?))
    }
}
