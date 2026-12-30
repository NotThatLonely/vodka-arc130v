//! A pipeline as the engine describes it: its programs by hash and the fixed-function state, in D3D12's own terms.
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// A program's place in the pipeline. `Quad` is a pixel program that leaves out the pixels the quad mask leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Quad,
    Vertex,
    Pixel,
    Compute,
    Mesh,
}

/// The topology types D3D12 on a PC does not have, as the engine writes them in a pipeline's topology type.
pub const TOPOLOGY_RECTANGLES: i32 = 19;
pub const TOPOLOGY_QUADS: i32 = 32;

/// One element of a vertex layout (the name owned: the title's string may be gone when the pipeline is made).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    /// The semantic's name with its closing zero.
    pub name: Vec<u8>,
    pub index: u32,
    pub format: DXGI_FORMAT,
    pub slot: u32,
    pub offset: u32,
    pub per_instance: bool,
    pub step: u32,
}

/// The fixed-function state of a graphics or mesh pipeline.
#[derive(Clone)]
pub struct Graphics {
    pub blend: D3D12_BLEND_DESC,
    pub sample_mask: u32,
    pub rasterizer: D3D12_RASTERIZER_DESC,
    /// With the depth bounds test's switch.
    pub depth: D3D12_DEPTH_STENCIL_DESC1,
    pub inputs: Vec<Input>,
    pub strip_cut: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE,
    /// As the title gives it: D3D12's values, [`TOPOLOGY_RECTANGLES`] or [`TOPOLOGY_QUADS`].
    pub topology: i32,
    pub targets: D3D12_RT_FORMAT_ARRAY,
    pub depth_format: DXGI_FORMAT,
    pub samples: DXGI_SAMPLE_DESC,
}

/// A whole pipeline.
#[derive(Clone)]
pub struct Pipeline {
    /// The programs' hashes: compute alone, or mesh or vertex with at most one pixel program.
    pub compute: Option<u64>,
    pub mesh: Option<u64>,
    pub vertex: Option<u64>,
    pub pixel: Option<u64>,
    /// `None` for a compute pipeline.
    pub graphics: Option<Graphics>,
}

impl Pipeline {
    /// Whether the game does better without what it draws for a while than standing still for it: things of the world in the picture itself or in a
    /// mirror, which the next frame draws again; and their colours alone, drawn once for each thing into 16 by 16 texels. (Not what else is drawn once
    /// and kept, as static shadows, or what a whole frame hangs on, as its lighting: that has other depth, or none, or no mesh program.)
    pub(crate) fn can_be_late(&self) -> bool {
        let of = |g: &Graphics| {
            let targets = &g.targets.RTFormats[..g.targets.NumRenderTargets.min(8) as usize];
            let picture = g.depth_format == DXGI_FORMAT_D32_FLOAT_S8X24_UINT && !targets.is_empty();
            let colour = g.depth_format == DXGI_FORMAT_D16_UNORM && targets == [DXGI_FORMAT_R8G8B8A8_UNORM_SRGB];
            g.depth.DepthEnable.as_bool() && (picture || colour)
        };
        self.mesh.is_some() && self.graphics.as_ref().is_some_and(of)
    }
}
