// Moves the vertices of meshes with morph targets (DECISIONS.md #204), before any pass draws them: from the pages
// of the meshes, which have the wide layout, to a page of vertices in the same one. `morphs.rs` is the Rust side.

// Where this dispatch starts in `work`: two words for each workgroup, its job and its first vertex.
struct Step
{
    uint first;
};
[[vk::binding(0, 1)]] ConstantBuffer<Step> step;
// Then the jobs: 8 words and a weight for each target.
[[vk::binding(1, 1)]] StructuredBuffer<uint> work;

[[vk::binding(0, 0)]] StructuredBuffer<uint> source;
// `GpuMorphs` in `assets/morph.rs`.
[[vk::binding(1, 0)]] StructuredBuffer<uint> morphs;
[[vk::binding(2, 0)]] RWStructuredBuffer<uint> target;

static const uint HEADER = 8u;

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
// 64 vertices. A device has to take no more than 8 along an axis.
[numthreads(8, 8, 1)]
void morph(uint3 group : SV_GroupID, uint lane : SV_GroupIndex)
{
    uint entry = step.first + 2u * group.x;
    uint job = work[entry];
    uint vertex = work[entry + 1u] + lane;
    // Of a vertex: 7, and 3 more with joints and weights.
    uint words = work[job];
    if (vertex >= work[job + 1u])
    {
        return;
    }
    uint from = work[job + 2u] + vertex * words;
    uint to = work[job + 3u] + vertex * words;
    uint table = work[job + 4u];
    uint targets = work[job + 5u];
    // Of an entry: 7, and 3 more with something for the tangent.
    uint size = work[job + 6u];

    float3 position = asfloat(uint3(source[from], source[from + 1u], source[from + 2u]));
    uint normal = source[from + 3u];
    uint tangent = source[from + 6u];

    float3 by = float3(0.0);
    float3 turn = float3(0.0);
    float3 twist = float3(0.0);
    uint entries = table + work[job + 1u] + 1u;
    // Without weights nothing has to be looked for.
    uint first = targets == 0u ? 0u : morphs[table + vertex];
    uint end = targets == 0u ? 0u : morphs[table + vertex + 1u];
    for (uint i = first; i < end; i++)
    {
        uint at = entries + size * i;
        uint number = morphs[at + 3u];
        float weight = number < targets ? asfloat(work[job + HEADER + number]) : 0.0;
        if (weight != 0.0)
        {
            by += weight * asfloat(uint3(morphs[at], morphs[at + 1u], morphs[at + 2u]));
            turn += weight * asfloat(uint3(morphs[at + 4u], morphs[at + 5u], morphs[at + 6u]));
            if (size > 7u)
            {
                twist += weight * asfloat(uint3(morphs[at + 7u], morphs[at + 8u], morphs[at + 9u]));
            }
        }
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
    target[to + 4u] = source[from + 4u];
    target[to + 5u] = source[from + 5u];
    target[to + 6u] = tangent;
    if (words > 7u)
    {
        target[to + 7u] = source[from + 7u];
        target[to + 8u] = source[from + 8u];
        target[to + 9u] = source[from + 9u];
    }
}
