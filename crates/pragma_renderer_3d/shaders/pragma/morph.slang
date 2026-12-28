// Moves the vertices of meshes with morph targets (DECISIONS.md #204), before any pass draws them: from the pages
// of the meshes to a page of vertices in the wide layout. `morphs.rs` is the Rust side.

// Where this dispatch starts in `work`: two words for each workgroup, its job and its first vertex.
struct Step
{
    uint first;
};
[[vk::binding(0, 1)]] ConstantBuffer<Step> step;
// Then the jobs: 12 words and a weight for each target.
[[vk::binding(1, 1)]] StructuredBuffer<uint> work;

[[vk::binding(0, 0)]] StructuredBuffer<uint> source;
// `GpuMorphs` in `assets/morph.rs`.
[[vk::binding(1, 0)]] StructuredBuffer<uint> morphs;
[[vk::binding(2, 0)]] RWStructuredBuffer<uint> target;

static const uint COMPACT = 1u;
static const uint SKINNED = 2u;
static const uint HEADER = 12u;
static const uint ENTRY = 7u;

float3 direction_of(uint packed)
{
    float2 e = max(float2(float(int(packed << 16u) >> 16u), float(int(packed) >> 16u)) / 32767.0, -1.0);
    float z = 1.0 - abs(e.x) - abs(e.y);
    float2 folded = (1.0 - abs(e.yx)) * select(e >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, e), z));
}

// As `oct` in `packing.rs`.
uint2 packed_direction(float3 v)
{
    float2 e = v.xy / max(abs(v.x) + abs(v.y) + abs(v.z), 1.0e-30);
    float2 folded = (1.0 - abs(e.yx)) * select(v.xy >= 0.0, float2(1.0), float2(-1.0));
    e = select(v.z < 0.0, folded, e);
    return uint2(int2(round(e * 32767.0))) & 0xffffu;
}

// `value` where that is long enough to have a direction.
float3 direction_or(float3 value, float3 other)
{
    return dot(value, value) > 1.0e-12 ? value : other;
}

[shader("compute")]
[numthreads(64, 1, 1)]
void morph(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint entry = step.first + 2u * group.x;
    uint job = work[entry];
    uint vertex = work[entry + 1u] + lane;
    uint flags = work[job];
    if (vertex >= work[job + 1u])
    {
        return;
    }
    bool compact = (flags & COMPACT) != 0u;
    uint joints = (flags & SKINNED) != 0u ? 3u : 0u;
    uint from = work[job + 2u] + vertex * ((compact ? 5u : 7u) + joints);
    uint to = work[job + 3u] + vertex * (7u + joints);
    uint table = work[job + 4u];
    uint targets = work[job + 5u];

    float3 position;
    uint2 uv;
    uint normal_at = from + (compact ? 2u : 3u);
    if (compact)
    {
        float3 low = asfloat(uint3(work[job + 6u], work[job + 7u], work[job + 8u]));
        float3 extent = asfloat(uint3(work[job + 9u], work[job + 10u], work[job + 11u]));
        uint2 words = uint2(source[from], source[from + 1u]);
        position = low + float3(float(words.x & 0xffffu), float(words.x >> 16u), float(words.y & 0xffffu))
            / 65535.0 * extent;
        uint half = source[from + 3u];
        uv = uint2(asuint(f16tof32(half & 0xffffu)), asuint(f16tof32(half >> 16u)));
    }
    else
    {
        position = asfloat(uint3(source[from], source[from + 1u], source[from + 2u]));
        uv = uint2(source[from + 4u], source[from + 5u]);
    }
    uint normal = source[normal_at];
    uint tangent = source[from + (compact ? 4u : 6u)];

    float3 by = float3(0.0);
    float3 turn = float3(0.0);
    float3 twist = float3(0.0);
    uint entries = table + work[job + 1u] + 1u;
    uint end = morphs[table + vertex + 1u];
    for (uint i = morphs[table + vertex]; i < end; i++)
    {
        uint at = entries + ENTRY * i;
        uint number = morphs[at + 3u] & 0xffffu;
        if (number >= targets)
        {
            continue;
        }
        float weight = asfloat(work[job + HEADER + number]);
        uint3 rest = uint3(morphs[at + 4u], morphs[at + 5u], morphs[at + 6u]);
        by += weight * asfloat(uint3(morphs[at], morphs[at + 1u], morphs[at + 2u]));
        turn += weight * float3(f16tof32(rest.x & 0xffffu), f16tof32(rest.x >> 16u), f16tof32(rest.y & 0xffffu));
        twist += weight * float3(f16tof32(rest.y >> 16u), f16tof32(rest.z & 0xffffu), f16tof32(rest.z >> 16u));
    }
    position += by;
    // What nothing turns stays to the bit.
    if (any(turn != 0.0))
    {
        float3 old = direction_of(normal);
        uint2 e = packed_direction(direction_or(old + turn, old));
        normal = e.x | e.y << 16u;
    }
    // The first half of a mesh without tangents is -32768.
    if (any(twist != 0.0) && (tangent & 0xffffu) != 0x8000u)
    {
        float3 old = direction_of(tangent & 0xfffeffffu);
        uint2 e = packed_direction(direction_or(old + twist, old));
        // The sign of the bitangent is in the lowest bit of the second half.
        tangent = e.x | ((e.y & 0xfffeu) | (tangent >> 16u & 1u)) << 16u;
    }

    target[to] = asuint(position.x);
    target[to + 1u] = asuint(position.y);
    target[to + 2u] = asuint(position.z);
    target[to + 3u] = normal;
    target[to + 4u] = uv.x;
    target[to + 5u] = uv.y;
    target[to + 6u] = tangent;
    if (joints != 0u)
    {
        uint skin = from + (compact ? 5u : 7u);
        target[to + 7u] = source[skin];
        target[to + 8u] = source[skin + 1u];
        target[to + 9u] = source[skin + 2u];
    }
}
