// Compute mip generation, one entry point per texel format. The packed buffer also serves sRGB
// and R8 textures, which cannot be bound as writable storage images.
import pragma.color;

[[vk::binding(0, 1)]] Texture2D<float4> src;
[[vk::binding(1, 1)]] RWStructuredBuffer<uint> dst;

uint2 source_size()
{
    uint2 size;
    src.GetDimensions(size.x, size.y);
    return size;
}

uint2 target_size()
{
    return max(source_size() / 2u, uint2(1u));
}

// The mean of the source texels a target texel covers: at most three a side, for odd extents.
//
// Unrolled, not a loop up to `b`: naga's HLSL (DX12) writes a loop's step before its body and
// evaluates a texel loaded in the body again there, at the coordinate of the next turn.
float4 average(uint2 p)
{
    uint2 s = source_size();
    uint2 d = target_size();
    uint2 a = p * s / d;
    uint2 b = (p + 1u) * s / d;
    float4 sum = float4(0.0);
    [ForceUnroll]
    for (uint y = 0u; y < 3u; y++)
    {
        [ForceUnroll]
        for (uint x = 0u; x < 3u; x++)
        {
            uint2 at = a + uint2(x, y);
            if (all(at < b))
            {
                sum += src.Load(int3(int2(at), 0));
            }
        }
    }
    return sum / float((b.x - a.x) * (b.y - a.y));
}

// Words of a row, padded to the 256 bytes a buffer-to-texture copy needs.
uint pitch(uint words)
{
    return ((words + 63u) / 64u) * 64u;
}

void store_rgba(uint2 p, bool srgb)
{
    uint2 size = target_size();
    if (any(p >= size))
    {
        return;
    }
    float4 v = average(p);
    if (srgb)
    {
        v = float4(linear_to_srgb(v.rgb), v.a);
    }
    dst[p.y * pitch(size.x) + p.x] = packUnorm4x8(v);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void rgba(uint3 p : SV_DispatchThreadID)
{
    store_rgba(p.xy, false);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void gamma(uint3 p : SV_DispatchThreadID)
{
    store_rgba(p.xy, true);
}

// Baseline RHI validation does not enable SHADER_FLOAT16_IN_FLOAT32.
// Convert the averaged components with ties to even, including subnormals.
uint binary16(float value)
{
    uint bits = asuint(value);
    uint s = (bits >> 16u) & 0x8000u;
    uint a = bits & 0x7fffffffu;
    if (a > 0x7f800000u)
    {
        return s | 0x7e00u;
    }
    if (a >= 0x477ff000u)
    {
        return s | 0x7c00u;
    }
    if (a < 0x33000000u)
    {
        return s;
    }
    if (a < 0x38800000u)
    {
        uint shift = 126u - (a >> 23u);
        uint m = (a & 0x7fffffu) | 0x800000u;
        uint bias = (1u << (shift - 1u)) - 1u + ((m >> shift) & 1u);
        return s | ((m + bias) >> shift);
    }
    return s | ((a - 0x38000000u + 0xfffu + ((a >> 13u) & 1u)) >> 13u);
}

[shader("compute")]
[numthreads(8, 8, 1)]
void hdr(uint3 p : SV_DispatchThreadID)
{
    uint2 size = target_size();
    if (any(p.xy >= size))
    {
        return;
    }
    float4 v = average(p.xy);
    uint i = p.y * pitch(size.x * 2u) + p.x * 2u;
    dst[i] = binary16(v.x) | (binary16(v.y) << 16u);
    dst[i + 1u] = binary16(v.z) | (binary16(v.w) << 16u);
}

// One word of four coverage texels.
[shader("compute")]
[numthreads(8, 8, 1)]
void mask(uint3 p : SV_DispatchThreadID)
{
    uint2 size = target_size();
    uint x = p.x * 4u;
    if (x >= size.x || p.y >= size.y)
    {
        return;
    }
    uint last = size.x - 1u;
    float4 v = float4(
        average(uint2(x, p.y)).x,
        average(uint2(min(x + 1u, last), p.y)).x,
        average(uint2(min(x + 2u, last), p.y)).x,
        average(uint2(min(x + 3u, last), p.y)).x);
    dst[p.y * pitch((size.x + 3u) / 4u) + p.x] = packUnorm4x8(v);
}

// One word of two texels with two channels.
[shader("compute")]
[numthreads(8, 8, 1)]
void pair(uint3 p : SV_DispatchThreadID)
{
    uint2 size = target_size();
    uint x = p.x * 2u;
    if (x >= size.x || p.y >= size.y)
    {
        return;
    }
    float4 v = float4(
        average(uint2(x, p.y)).xy,
        average(uint2(min(x + 1u, size.x - 1u), p.y)).xy);
    dst[p.y * pitch((size.x + 1u) / 2u) + p.x] = packUnorm4x8(v);
}
