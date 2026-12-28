// Makes what a reflection probe shows (DECISIONS.md #199) from six views of the scene: they become the sides of a
// cube, which is blurred for each roughness into a layer of octahedral maps. The steps between, the levels of the
// cube and the harmonics, are those of `environment_maps.slang`. And the patterns of spot lights (#200).

static const float PI = 3.14159265;

// `Params` in `probes.rs` is the Rust side.
struct Params
{
    // The level that is made, the last one, the texels on an edge of the first one, and the samples.
    uint4 level;
    // The layer or the side that is written, and the first row.
    uint4 into;
    // The texels on an edge of the cube.
    float4 cube;
};

[[vk::binding(0, 0)]] ConstantBuffer<Params> params;
[[vk::binding(1, 0)]] Texture2D<float4> picture;
[[vk::binding(2, 0)]] SamplerState smooth;
[[vk::binding(3, 0)]] Texture2DArray<float4> layers;
[[vk::binding(4, 0)]] TextureCube<float4> cube;
[[vk::binding(5, 0)]] [[vk::image_format("rgba16f")]] WTexture2DArray<float4> target;

// A view of the scene as a side of the cube, which is seen from outside: left is right.
[shader("compute")]
[numthreads(8, 8, 1)]
void side(uint3 id : SV_DispatchThreadID)
{
    uint size = params.level.z;
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    float3 light = picture.Load(int3(int2(id.xy), 0)).rgb;
    // No number that the maps cannot hold gets into all of them.
    light = select(light >= 0.0, min(light, 65504.0), 0.0);
    target.Store(uint3(size - 1u - id.x, id.y, params.into.x), float4(light, 1.0));
}

// The direction of a texel, `light_from` of `probes.slang` the other way: with what lies beyond the edge.
float3 octahedral_direction(uint2 texel, float size)
{
    float2 at = ((float2(texel) + 0.5) / size - 0.5) / 0.4375;
    // Over an edge the picture goes on beside it, turned by a half.
    if (abs(at.x) > 1.0)
    {
        at = float2(sign(at.x) * 2.0 - at.x, -at.y);
    }
    if (abs(at.y) > 1.0)
    {
        at = float2(-at.x, sign(at.y) * 2.0 - at.y);
    }
    float z = 1.0 - abs(at.x) - abs(at.y);
    float2 folded = (1.0 - abs(at.yx)) * select(at >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, at), z));
}

// As `prefilter` of `environment_maps.slang`.
[shader("compute")]
[numthreads(8, 8, 1)]
void blur(uint3 at : SV_DispatchThreadID)
{
    uint2 id = at.xy + uint2(0u, params.into.y);
    uint size = max(params.level.z >> params.level.x, 1u);
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    uint3 place = uint3(id, params.into.x);
    float3 n = octahedral_direction(id, float(size));
    if (params.level.x == 0u)
    {
        target.Store(place, cube.SampleLevel(smooth, n, 0.0));
        return;
    }
    float roughness = float(params.level.x) / float(max(params.level.y, 1u));
    float a2 = roughness * roughness;
    a2 *= a2;
    float3 up = abs(n.y) < 0.9 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    float3 t = normalize(cross(up, n));
    float3 b = cross(n, t);
    uint count = params.level.w;
    // Texels in the whole sphere for each sample.
    float each = 6.0 * params.cube.x * params.cube.x / (4.0 * PI * float(count));
    float3 sum = float3(0.0);
    float whole = 0.0;
    for (uint i = 0u; i < count; ++i)
    {
        float part = (float(i) + 0.5) / float(count);
        float angle = 2.0 * PI * float(reversebits(i)) * 2.3283064365386963e-10;
        float ndh2 = (1.0 - part) / (1.0 + (a2 - 1.0) * part);
        float ndl = 2.0 * ndh2 - 1.0;
        if (ndl > 0.0)
        {
            float out = sqrt(max(1.0 - ndl * ndl, 0.0));
            float3 l = t * (out * cos(angle)) + b * (out * sin(angle)) + n * ndl;
            float denom = ndh2 * (a2 - 1.0) + 1.0;
            float density = a2 / (4.0 * PI * denom * denom);
            float level = max(0.5 * log2(each / density), 0.0);
            sum += cube.SampleLevel(smooth, l, level).rgb * ndl;
            whole += ndl;
        }
    }
    target.Store(place, float4(sum / max(whole, 1e-4), 1.0));
}

// The picture of a spot light in the size of the patterns: the mean of a grid of places in each texel.
[shader("compute")]
[numthreads(8, 8, 1)]
void pattern(uint3 id : SV_DispatchThreadID)
{
    uint size = params.level.z;
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    uint2 given;
    picture.GetDimensions(given.x, given.y);
    float level = max(log2(float(max(given.x, given.y)) / float(size)) - 1.0, 0.0);
    float3 sum = float3(0.0);
    uint side = params.level.w;
    for (uint y = 0u; y < side; ++y)
    {
        for (uint x = 0u; x < side; ++x)
        {
            float2 at = (float2(id.xy) + (float2(uint2(x, y)) + 0.5) / float(side)) / float(size);
            sum += picture.SampleLevel(smooth, at, level).rgb;
        }
    }
    float3 light = sum / float(max(side * side, 1u));
    target.Store(uint3(id.xy, params.into.x), float4(clamp(light, 0.0, 65504.0), 1.0));
}

// Its smaller levels.
[shader("compute")]
[numthreads(8, 8, 1)]
void halve(uint3 id : SV_DispatchThreadID)
{
    uint size = max(params.level.z >> params.level.x, 1u);
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    int3 at = int3(int2(id.xy) * 2, int(params.into.x));
    float4 sum = layers.Load(int4(at, 0)) + layers.Load(int4(at + int3(1, 0, 0), 0))
        + layers.Load(int4(at + int3(0, 1, 0), 0)) + layers.Load(int4(at + int3(1, 1, 0), 0));
    target.Store(uint3(id.xy, params.into.x), sum * 0.25);
}
