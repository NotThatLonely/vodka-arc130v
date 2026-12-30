// The passes around NVIDIA's model for DLSS 5 (src/render/neural.rs): what it is shown, and what of its answer goes into the picture.
//
//   dxc -T cs_6_6 -E show -Fo neural_show.dxil neural.hlsl
//   dxc -T cs_6_6 -E take -Fo neural_take.dxil neural.hlsl
//
// Ported from larp-dilih (`crates/larp-gpu/src/dlss/nr/shader.hlsl`), the work of bangforyourbuck-sudo, Git-Uzair, morphberry, Giuseppe Barchetta (HDR)
// and Jx275 (working sizes); GPL-3.0.
//
// The model is shown eight bits a colour as a screen has them, in the size it works in: the "proxy". A picture for a screen in HDR (PQ, BT.2020) is
// brought to light relative to its white, and pressed into the proxy's range by one number, which moves no hue and cuts nothing off.
//
// What it answers is laid on the picture in the picture's own size, for each colour in light:
//
//     result = (original + K) * (given + K) / (shown + K) - K
//
// Where the picture is what the model was shown that is the model's own answer. Where it is finer or brighter the model's change goes over as a ratio, so
// the picture keeps its own detail. Near black it is the change itself.
cbuffer C : register(b0) {
    uint source, proxy, model, target;
    uint2 size, work;
    uint bright;
    float white, part;
};
SamplerState stretch : register(s0);

static const float K = 0.05;
// In HDR: so much more light a pixel gets at the most.
static const float MOST = 2.0;

float3 to_light(float3 v) {
    v = saturate(v);
    return lerp(v / 12.92, pow((v + 0.055) / 1.055, 2.4), step(0.04045, v));
}

float3 to_screen(float3 v) {
    v = saturate(v);
    return lerp(v * 12.92, 1.055 * pow(max(v, 1e-8), 1.0 / 2.4) - 0.055, step(0.0031308, v));
}

float3 nits_of(float3 e) {
    float3 p = pow(saturate(e), 1.0 / 78.84375);
    return 10000.0 * pow(max(p - 0.8359375, 0.0) / max(18.8515625 - 18.6875 * p, 1e-6), 1.0 / 0.1593017578125);
}

float3 pq(float3 nits) {
    float3 y = pow(saturate(nits / 10000.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}

float3 finite(float3 v) {
    return float3(isfinite(v.x) ? v.x : 0.0, isfinite(v.y) ? v.y : 0.0, isfinite(v.z) ? v.z : 0.0);
}

float3 light(float3 c) {
    if (!bright)
        return to_light(c);
    float3 n = nits_of(c);
    float3 l = float3(dot(n, float3(1.6604910, -0.5876411, -0.0728499)), dot(n, float3(-0.1245505, 1.1328999, -0.0083494)), dot(n, float3(-0.0181508, -0.1005789, 1.1187297)));
    return finite(l / max(white, 1.0));
}

float3 stored(float3 l) {
    if (!bright)
        return to_screen(l);
    float3 n = float3(dot(l, float3(0.6274040, 0.3292820, 0.0433136)), dot(l, float3(0.0690970, 0.9195400, 0.0113612)), dot(l, float3(0.0163916, 0.0880132, 0.8955950)));
    return pq(max(n, 0.0) * max(white, 1.0));
}

float3 pressed(float3 l) {
    l = max(l, 0.0);
    if (!bright)
        return saturate(l);
    float m = max(l.r, max(l.g, l.b));
    return m > 1e-6 ? l * rsqrt(m * m + 1.0) : l;
}

[numthreads(8, 8, 1)]
void show(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= work))
        return;
    Texture2D<float4> picture = ResourceDescriptorHeap[source];
    RWTexture2D<float4> into = ResourceDescriptorHeap[target];
    // Four texels of the picture under this one. (In the same size they are all the same.)
    float2 span = float2(size) / float2(work), middle = (float2(at.xy) + 0.5) * span;
    float3 sum = 0.0;
    for (int i = 0; i < 4; ++i) {
        int2 p = int2(floor(middle + float2((i & 1) ? 0.25 : -0.25, (i & 2) ? 0.25 : -0.25) * span));
        sum += pressed(light(picture.Load(int3(clamp(p, 0, int2(size) - 1), 0)).rgb));
    }
    into[at.xy] = float4(to_screen(sum * 0.25), 1.0);
}

[numthreads(8, 8, 1)]
void take(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= size))
        return;
    Texture2D<float4> picture = ResourceDescriptorHeap[source], was = ResourceDescriptorHeap[proxy], is = ResourceDescriptorHeap[model];
    RWTexture2D<float4> into = ResourceDescriptorHeap[target];
    float4 c = picture.Load(int3(at.xy, 0));
    float3 original = light(c.rgb), before = max(original, 0.0), shown, given;
    if (all(size == work)) {
        shown = was.Load(int3(at.xy, 0)).rgb;
        given = is.Load(int3(at.xy, 0)).rgb;
    } else {
        float2 uv = (float2(at.xy) + 0.5) / float2(size);
        shown = was.SampleLevel(stretch, uv, 0.0).rgb;
        given = is.SampleLevel(stretch, uv, 0.0).rgb;
    }
    float3 result = (before + K) * (to_light(given) + K) / (to_light(shown) + K) - K;
    if (bright) {
        const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
        float now = dot(max(result, 0.0), LUMA), most = dot(before, LUMA) * MOST + 0.02;
        if (now > most)
            result *= most / now;
    }
    result = lerp(before, result, saturate(part));
    // (Colours the proxy cannot hold stay as they were.)
    into[at.xy] = float4(stored(finite(result + min(original, 0.0))), c.a);
}
