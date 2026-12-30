//! What a draw costs the card that draws nothing: a third of a busy street's are mesh draws whose groups the card itself counted to none. A
//! measurement, not a check: `cargo test --release -p hustler-pc draws_cost -- --ignored --nocapture`.
use std::mem::ManuallyDrop;
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use super::pipelines::tests::compiled;
use super::testgpu::{Gpu, committed};

const MANY: u32 = 2000;
const PROGRAMS: usize = 16;

/// A part of a pipeline's description as a stream.
#[repr(C, align(8))]
struct Part<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

#[repr(C)]
struct Stream {
    roots: Part<ManuallyDrop<Option<ID3D12RootSignature>>>,
    mesh: Part<D3D12_SHADER_BYTECODE>,
    pixel: Part<D3D12_SHADER_BYTECODE>,
    raster: Part<D3D12_RASTERIZER_DESC>,
    depth: Part<D3D12_DEPTH_STENCIL_DESC>,
    targets: Part<D3D12_RT_FORMAT_ARRAY>,
}

fn code(k: usize, pixel: bool) -> Option<Vec<u8>> {
    let head = format!(
        "#define ROOTS \"RootConstants(num32BitConstants=4,b0), CBV(b1), CBV(b2), SRV(t0), SRV(t1)\"
        cbuffer A : register(b0) {{ uint4 a; }}; cbuffer B : register(b1) {{ float4 b[4]; }}; cbuffer C : register(b2) {{ float4 c[4]; }};
        ByteAddressBuffer d : register(t0); ByteAddressBuffer e : register(t1);
        struct V {{ float4 at : SV_Position; float4 v : V; }};\n"
    );
    let body = if pixel {
        format!("[RootSignature(ROOTS)] float4 main(V v) : SV_Target {{ return v.v * {k}.5 + b[1] + asfloat(d.Load(16)); }}")
    } else {
        format!(
            "[RootSignature(ROOTS)] [outputtopology(\"triangle\")] [numthreads(1, 1, 1)] void main(out vertices V v[3], out indices uint3 t[1]) {{
            SetMeshOutputCounts(3, 1); t[0] = uint3(0, 1, 2); for (uint n = 0; n < 3; ++n) {{
            v[n].at = float4(n == 2 ? 3 : -1, n == 1 ? -3 : 1, asfloat(a.y), 1); v[n].v = c[n] * {k} + asfloat(e.Load4(0)); }} }}"
        )
    };
    compiled(if pixel { "ps_6_5" } else { "ms_6_5" }, &(head + &body))
}

#[test]
#[ignore = "a measurement"]
fn what_draws_of_nothing_cost() {
    let Some(gpu) = Gpu::get() else { return };
    let device: ID3D12Device2 = gpu.device.cast().unwrap();
    // SAFETY: plain creations; what a list uses lives to the end of the test, and each is waited for.
    unsafe {
        let mut roots: Option<ID3D12RootSignature> = None;
        let mut pipelines: Vec<ID3D12PipelineState> = Vec::new();
        for k in 0..PROGRAMS {
            let (Some(mesh), Some(pixel)) = (code(k, false), code(k, true)) else { return };
            let roots = roots.get_or_insert_with(|| device.CreateRootSignature(0, &mesh).unwrap());
            let bytes = |c: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: c.as_ptr().cast(), BytecodeLength: c.len() };
            let mut stream = Stream {
                roots: Part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, ManuallyDrop::new(Some(roots.clone()))),
                mesh: Part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, bytes(&mesh)),
                pixel: Part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, bytes(&pixel)),
                raster: Part(
                    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
                    D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() },
                ),
                depth: Part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_DEPTH_STENCIL_DESC::default()),
                targets: Part(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, {
                    let mut f = D3D12_RT_FORMAT_ARRAY { NumRenderTargets: 1, ..Default::default() };
                    f.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
                    f
                }),
            };
            let desc = D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: size_of::<Stream>(), pPipelineStateSubobjectStream: (&raw mut stream).cast() };
            pipelines.push(device.CreatePipelineState(&desc).unwrap());
            ManuallyDrop::drop(&mut stream.roots.1);
        }
        let roots = roots.unwrap();
        let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH, ..Default::default() };
        let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
        let mut signature: Option<ID3D12CommandSignature> = None;
        device.CreateCommandSignature(&desc, None, &mut signature).unwrap();
        let signature = signature.unwrap();
        // None of a draw first, one of each behind them; the card's own memory, as the game's arguments are.
        let bytes = u64::from(MANY) * 12;
        let args = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, bytes * 2, D3D12_RESOURCE_FLAG_NONE);
        let mut words = vec![0u32; MANY as usize * 3];
        words.extend(vec![1u32; MANY as usize * 3]);
        gpu.write_buffer(&args, 0, &words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>());
        let kept = committed(&gpu.device, D3D12_HEAP_TYPE_DEFAULT, 1 << 20, D3D12_RESOURCE_FLAG_NONE);
        let data = kept.GetGPUVirtualAddress();

        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut picture: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut picture).unwrap();
        let picture = picture.unwrap();
        let views: ID3D12DescriptorHeap =
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let view = views.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&picture, None, view);

        let mut marks: Option<ID3D12QueryHeap> = None;
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut marks).unwrap();
        let marks = marks.unwrap();
        let answers = committed(&gpu.device, D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_FLAG_NONE);
        let mut seen = std::ptr::null_mut();
        answers.Map(0, None, Some(&mut seen)).unwrap();
        let rate = gpu.queue.GetTimestampFrequency().unwrap() as f64 / 1e6;

        // Programs in turn, root arguments set for each, and what is drawn.
        #[derive(Clone, Copy, Debug)]
        enum Draw {
            Nothing,
            /// By arguments of the card's: groups, or none.
            One(bool),
            /// The same, only if the card says so.
            Asked,
            Direct,
        }
        let measure = |turns: usize, sets: bool, draw: Draw, at_once: bool| {
            let mut all: Vec<(f64, f64)> = (0..9)
                .map(|_| {
                    let mut recorded = 0.0;
                    gpu.run(|l| {
                        l.SetGraphicsRootSignature(&roots);
                        l.OMSetRenderTargets(1, Some(&view), false, None);
                        l.RSSetViewports(&[D3D12_VIEWPORT { Width: 64.0, Height: 64.0, MaxDepth: 1.0, ..Default::default() }]);
                        l.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1, bottom: 1 }]);
                        l.SetPipelineState(&pipelines[0]);
                        l.SetGraphicsRoot32BitConstants(0, 4, [0u32; 4].as_ptr().cast(), 0);
                        l.SetGraphicsRootConstantBufferView(1, data);
                        l.SetGraphicsRootConstantBufferView(2, data);
                        l.SetGraphicsRootShaderResourceView(3, data);
                        l.SetGraphicsRootShaderResourceView(4, data);
                        l.EndQuery(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                        let began = Instant::now();
                        if at_once {
                            l.ExecuteIndirect(&signature, MANY, &args, 0, None, 0);
                        }
                        for i in 0..if at_once { 0 } else { MANY } {
                            if turns > 1 {
                                l.SetPipelineState(&pipelines[i as usize % turns]);
                            }
                            if sets {
                                let to = data + u64::from(i) * 256;
                                l.SetGraphicsRoot32BitConstants(0, 4, [i; 4].as_ptr().cast(), 0);
                                l.SetGraphicsRootConstantBufferView(1, to);
                                l.SetGraphicsRootConstantBufferView(2, to + 256);
                                l.SetGraphicsRootShaderResourceView(3, to);
                                l.SetGraphicsRootShaderResourceView(4, to + 256);
                            }
                            let at = u64::from(i) * 12;
                            match draw {
                                Draw::Nothing => {}
                                Draw::One(full) => l.ExecuteIndirect(&signature, 1, &args, if full { bytes } else { 0 } + at, None, 0),
                                Draw::Asked => l.ExecuteIndirect(&signature, 1, &args, at, &args, at),
                                Draw::Direct => l.DispatchMesh(1, 1, 1),
                            }
                        }
                        recorded = began.elapsed().as_secs_f64() * 1e6;
                        l.EndQuery(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                        l.ResolveQueryData(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &answers, 0);
                    });
                    let [from, to] = seen.cast::<[u64; 2]>().read_volatile();
                    ((to - from) as f64 / rate, recorded)
                })
                .collect();
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            println!(
                "{turns:2} programs, arguments {}, {draw:?}{}: {:.3} us of the card a draw (least {:.3}), {:.3} us to record",
                if sets { "set " } else { "kept" },
                if at_once { " all in one call" } else { "" },
                all[4].0 / f64::from(MANY),
                all[0].0 / f64::from(MANY),
                all[4].1 / f64::from(MANY),
            );
        };
        for _ in 0..2 {
            measure(1, false, Draw::Nothing, false);
            measure(PROGRAMS, true, Draw::Nothing, false);
            measure(1, false, Draw::One(false), true);
            for (turns, sets) in [(1, false), (1, true), (PROGRAMS, false), (PROGRAMS, true)] {
                measure(turns, sets, Draw::One(false), false);
                measure(turns, sets, Draw::Asked, false);
                measure(turns, sets, Draw::One(true), false);
                measure(turns, sets, Draw::Direct, false);
            }
            println!();
        }
    }
}
