// Pictures between two of the engine's (src/render/screen/between.rs), of the frame `before` and the one `after` it.
//
// The engine says where each texel of `after` was before, and how deep it lies. `clear`, `mark`, `splat` and `guess` make of it how things move in the
// middle, `small` what the NPU looks at (both pictures brought to the middle that way, so that it finds what is still wrong), and `middle` the
// picture.
//
//   dxc -T cs_6_6 -E clear -Fo between_clear.dxil between.hlsl
//   dxc -T cs_6_6 -E mark -Fo between_mark.dxil between.hlsl
//   dxc -T cs_6_6 -E splat -Fo between_splat.dxil between.hlsl
//   dxc -T cs_6_6 -E guess -Fo between_guess.dxil between.hlsl
//   dxc -T cs_6_6 -E small -Fo between_small.dxil between.hlsl
//   dxc -T cs_6_6 -E middle -Fo between_middle.dxil between.hlsl
cbuffer C : register(b0) {
    // The first view of this program.
    uint views;
    // The picture's size, and that of the motion.
    uint2 size, moved;
    float2 scale;
    // Without it nothing is known of the motion: the guess is that nothing moves.
    uint known;
};
RWByteAddressBuffer planes : register(u0);
SamplerState stretch : register(s0);

// The network's pictures (scripts/npu-fg/make-model.py).
static const uint2 SMALL = uint2(384, 240);

static const int2 WAYS[8] = {{1, 0}, {-1, 0}, {0, 1}, {0, -1}, {1, 1}, {-1, -1}, {1, -1}, {-1, 1}};

// Whether something is so close to a texel that the picture shows a mix of both there, or it alone: something nearer than `deep` that goes another way
// than `by` (what goes the same way is beside it in the middle as well).
// (The picture's edges reach up to two texels farther than those of the depth.)
bool covered(Texture2D<float> depth, Texture2D<float2> motion, int2 p, float deep, float2 by, float same) {
    if (any(p < 0) || any(p >= int2(moved)))
        return true;
    for (int i = 0; i < 25; i++) {
        int2 q = clamp(p + int2(i % 5, i / 5) - 2, 0, int2(moved) - 1);
        if (depth[q] > deep * 1.05 + 1e-7 && length(motion[q] * scale - by) > same)
            return true;
    }
    return false;
}

// Who comes to a texel of the middle: FROM_AFTER or not, how deep it lies (more is nearer), and from how far away, a byte each way. Nobody: 0.
static const uint FROM_AFTER = 1u << 31;

[numthreads(8, 8, 1)]
void clear(uint3 at : SV_DispatchThreadID) {
    RWTexture2D<uint> comes = ResourceDescriptorHeap[views + 3], seen = ResourceDescriptorHeap[views + 6];
    comes[at.xy] = 0;
    seen[at.xy] = 0;
}

// For the texels of `before` that `after` still shows: how they went, two halves. (Nothing: 0.)
[numthreads(8, 8, 1)]
void mark(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= moved))
        return;
    Texture2D<float2> motion = ResourceDescriptorHeap[views];
    Texture2D<float> depth = ResourceDescriptorHeap[views + 1], depth_before = ResourceDescriptorHeap[views + 2];
    RWTexture2D<uint> seen = ResourceDescriptorHeap[views + 6];
    float2 by = motion[at.xy] * scale, was = at.xy + by;
    uint2 halves = f32tof16(by);
    for (uint i = 0; i < 4; i++) {
        int2 p = int2(floor(was)) + int2(i & 1, i >> 1);
        if (all(p >= 0) && all(p < int2(moved)) && abs(depth_before[p] - depth[at.xy]) <= 0.1 * depth[at.xy] + 1e-7)
            seen[p] = max(halves.x << 16 | halves.y, 1);
    }
}

// How a texel of `before` that `after` does not show any more went on: as what lies as deep beside it, or else as it went until then.
float2 went_on(int2 p, RWTexture2D<uint> seen, Texture2D<float> depth_before, Texture2D<float2> motion_before) {
    static const int FAR[6] = {1, 3, 7, 15, 30, 60};
    for (uint i = 0; i < 48; i++) {
        int2 q = p + WAYS[i % 8] * FAR[i / 8];
        if (any(q < 0) || any(q >= int2(moved)))
            continue;
        uint how = seen[q];
        if (how != 0 && abs(depth_before[q] - depth_before[p]) <= 0.1 * depth_before[p] + 1e-7)
            return -f16tof32(uint2(how >> 16, how & 0xffff));
    }
    return -motion_before[p] * scale;
}

void put(int2 at, float2 by, float deep, uint from) {
    RWTexture2D<uint> comes = ResourceDescriptorHeap[views + 3];
    float2 to = at + by;
    // (All four around it, so that what grows has no gaps.)
    for (uint i = 0; i < 4; i++) {
        int2 p = int2(floor(to)) + int2(i & 1, i >> 1), off = p - at;
        if (all(p >= 0) && all(p < int2(moved)) && all(abs(off) < 128))
            InterlockedMax(comes[p], from | (f32tof16(saturate(deep)) + 1) << 16 | uint(off.x + 128) << 8 | uint(off.y + 128));
    }
}

[numthreads(8, 8, 1)]
void splat(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= moved))
        return;
    Texture2D<float2> motion = ResourceDescriptorHeap[views], motion_before = ResourceDescriptorHeap[views + 5];
    Texture2D<float> depth = ResourceDescriptorHeap[views + 1], depth_before = ResourceDescriptorHeap[views + 2];
    RWTexture2D<uint> seen = ResourceDescriptorHeap[views + 6];
    put(at.xy, motion[at.xy] * scale * 0.5, depth[at.xy], FROM_AFTER);
    // What `after` does not show any more only counts where nothing of `after` comes.
    if (seen[at.xy] == 0)
        put(at.xy, went_on(at.xy, seen, depth_before, motion_before) * 0.5, depth_before[at.xy], 0);
}

// From where who comes to a texel came, as `put` wrote it.
int2 from(uint who) {
    return int2(who >> 8 & 255, who & 255) - 128;
}

// What neither picture shows where it would have to be (what lies behind an arm and the body, seen between the two): what `after` shows behind them
// closest to there. Never a piece of them, which would be there twice. (The gap goes as what is around it does.)
float4 behind(int2 p, RWTexture2D<uint> comes, Texture2D<float> depth, Texture2D<float2> motion) {
    static const int FAR[7] = {1, 2, 4, 6, 9, 13, 18};
    int2 last = int2(moved) - 1;
    uint i, who = 0;
    for (i = 0; i < 40; i++) {
        uint one = comes[clamp(p + WAYS[i % 8] * FAR[i / 8], 0, last)];
        if ((one & ~FROM_AFTER) > (who & ~FROM_AFTER))
            who = one;
    }
    int2 here = clamp(p - (who == 0 ? 0 : who < FROM_AFTER ? -from(who) : from(who)), 0, last), q = here;
    float near = depth[here], far = near;
    for (i = 0; i < 56; i++) {
        float one = depth[clamp(here + WAYS[i % 8] * FAR[i / 8], 0, last)];
        near = max(near, one);
        far = min(far, one);
    }
    float most = sqrt(near * max(far, 0.3 * near));
    for (i = 0; i < 56 && (depth[q] > most || covered(depth, motion, q, depth[q], motion[q] * scale, 1.0)); i++)
        q = clamp(here + WAYS[i % 8] * FAR[i / 8], 0, last);
    return float4(float2(p - (i < 56 ? q : here)) / moved, 0.0, 0.0);
}

// For a texel of the middle: how far it is to its place in `before`, in parts of the picture (it is as far to the one in `after`, the other way);
// and who shows it: 1 only `before`, 0 only `after`, a half both.
[numthreads(8, 8, 1)]
void guess(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= moved))
        return;
    Texture2D<float2> motion = ResourceDescriptorHeap[views], motion_before = ResourceDescriptorHeap[views + 5];
    Texture2D<float> depth = ResourceDescriptorHeap[views + 1], depth_before = ResourceDescriptorHeap[views + 2];
    RWTexture2D<uint> comes = ResourceDescriptorHeap[views + 3], seen = ResourceDescriptorHeap[views + 6];
    RWTexture2D<float4> guessed = ResourceDescriptorHeap[views + 4];
    if (!known) {
        guessed[at.xy] = float4(0.0, 0.0, 0.5, 0.0);
        return;
    }
    int2 p = at.xy, last = int2(moved) - 1;
    uint who = comes[p];
    // (A crack in something: it goes on across it.)
    static const int2 ACROSS[4] = {{1, 0}, {0, 1}, {1, 1}, {1, -1}};
    for (uint i = 0; i < 4 && who == 0; i++) {
        uint one = comes[clamp(p + ACROSS[i], 0, last)], other = comes[clamp(p - ACROSS[i], 0, last)];
        if (one != 0 && other != 0)
            who = (one & ~FROM_AFTER) < (other & ~FROM_AFTER) ? one : other;
    }
    if (who == 0) {
        guessed[at.xy] = behind(p, comes, depth, motion);
        return;
    }
    int2 source = clamp(p - from(who), 0, last);
    if (who < FROM_AFTER) {
        float2 went = -went_on(source, seen, depth_before, motion_before);
        guessed[at.xy] = covered(depth_before, motion_before, source, depth_before[source], motion_before[source] * scale, 1.0) ? behind(p, comes, depth, motion)
                                                                                                       : float4(went * 0.5 / moved, 1.0, 0.0);
        return;
    }
    float2 by = motion[source] * scale;
    float deep = depth[source];
    // Whether it was there before, or came out from behind something nearer; and whether it is clear of what is nearer now.
    // (Depth is one part of the distance. From here, not from the source: that may be the one beside it, as four are written to.)
    // (How it went before is only about how it goes now.)
    bool hidden = covered(depth_before, motion_before, int2(round(p + by * 0.5)), deep, by, 1.0 + 0.3 * length(by));
    bool edge = covered(depth, motion, int2(round(p - by * 0.5)), deep, by, 1.0);
    guessed[at.xy] = hidden && edge ? behind(p, comes, depth, motion) : float4(by * 0.5 / moved, hidden ? 0.0 : edge ? 1.0 : 0.5, 0.0);
}

float3 guess_at(Texture2D<float4> guessed, float2 uv) {
    return guessed[uint2(clamp(uv * moved, 0.0, moved - 1.0))].xyz;
}

// Both pictures as the guess brings them to the middle, as floats: all of the red of `before`, then green, then blue, then `after`.
// (Nine looks at four texels each: at five to one, every texel of the picture counts.)
[numthreads(8, 8, 1)]
void small(uint3 at : SV_DispatchThreadID) {
    Texture2D<float4> a = ResourceDescriptorHeap[views], b = ResourceDescriptorHeap[views + 1], guessed = ResourceDescriptorHeap[views + 2];
    float3 sum[2] = {(float3)0.0, (float3)0.0};
    for (int y = -1; y <= 1; y++)
        for (int x = -1; x <= 1; x++) {
            float2 uv = (at.xy + 0.5 + float2(x, y) / 3.0) / SMALL;
            float3 g = guess_at(guessed, uv);
            float3 from_a = a.SampleLevel(stretch, uv + g.xy, 0.0).rgb, from_b = b.SampleLevel(stretch, uv - g.xy, 0.0).rgb;
            // (What only one of them shows is the same in both, so that nobody looks for it.)
            sum[0] += g.z == 0.0 ? from_b : from_a;
            sum[1] += g.z == 1.0 ? from_a : from_b;
        }
    for (uint c = 0; c < 6; c++)
        planes.Store(4 * ((c * SMALL.y + at.y) * SMALL.x + at.x), sum[c / 3][c % 3] / 9.0);
}

[numthreads(8, 8, 1)]
void middle(uint3 at : SV_DispatchThreadID) {
    if (any(at.xy >= size))
        return;
    Texture2D<float4> a = ResourceDescriptorHeap[views], b = ResourceDescriptorHeap[views + 1], guessed = ResourceDescriptorHeap[views + 2];
    Texture2D<float4> moves = ResourceDescriptorHeap[views + 3];
    Texture2D<float> share = ResourceDescriptorHeap[views + 4];
    RWTexture2D<unorm float4> made = ResourceDescriptorHeap[views + 5];
    float2 uv = (at.xy + 0.5) / size;
    // The guess has fewer texels than the picture. Where the four around do not say the same, there is an edge, and each has its part of it.
    float2 place = uv * moved - 0.5, part = frac(place);
    float3 first = guess_at(guessed, (floor(place) + 0.5) / moved);
    bool edge = false;
    uint i;
    for (i = 1; i < 4; i++) {
        float3 other = guess_at(guessed, (floor(place) + 0.5 + float2(i & 1, i >> 1)) / moved);
        edge = edge || other.z != first.z || any(abs(other.xy - first.xy) * size > 1.0);
    }
    float3 sum = 0.0;
    for (i = 0; i < (edge ? 4 : 1); i++) {
        float2 corner = float2(i & 1, i >> 1), beside = edge ? (corner - part) / moved : 0.0;
        float weight = edge ? (corner.x ? part.x : 1.0 - part.x) * (corner.y ? part.y : 1.0 - part.y) : 1.0;
        float3 guess = guess_at(guessed, uv + beside);
        float2 in_a = uv + guess.xy, in_b = uv - guess.xy;
        float of_a = guess.z;
        // The network is only heard where the engine knew nothing. (Elsewhere it found nothing, or tore faces and walls apart: docs/PC_RENDER.md.)
        if (moved.x == 1) {
            float4 by = moves.SampleLevel(stretch, uv, 0.0) / float4(SMALL, SMALL);
            in_a += by.xy;
            in_b += by.zw;
            of_a = 1.0 / (1.0 + exp(-share.SampleLevel(stretch, uv, 0.0)));
        }
        float3 from_a = a.SampleLevel(stretch, in_a, 0.0).rgb, from_b = b.SampleLevel(stretch, in_b, 0.0).rgb;
        // Where they do not show the same (the shadow of what moves, a mirror's picture), a mix of both would show it twice: only one of them then,
        // the later one, unless the network is sure of the other.
        if (guess.z == 0.5) {
            float3 off = abs(from_a - from_b);
            of_a = lerp(of_a, smoothstep(0.6, 0.8, of_a), smoothstep(0.05, 0.15, max(off.r, max(off.g, off.b))));
        }
        sum += weight * lerp(from_b, from_a, of_a);
    }
    made[at.xy] = float4(sum, 1.0);
}
