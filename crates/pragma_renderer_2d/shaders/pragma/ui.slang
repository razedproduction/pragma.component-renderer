// The UI path (DECISIONS.md #35, #55): display-space triangles after post.
import pragma.color;

struct Screen
{
    // Pixels of the layout to clip space: clip = position * scale + offset.
    float2 scale;
    float2 offset;
};

[[vk::binding(0, 2)]] Texture2D<float4> page;
[[vk::binding(1, 2)]] SamplerState page_sampler;
[[vk::binding(0, 3)]] StructuredBuffer<Screen> screen;

struct VertexOut
{
    float4 clip : SV_Position;
    float2 uv : TEXCOORD;
    // Linear, premultiplied.
    float4 color : COLOR;
};

// sRGB-encoded premultiplied to linear premultiplied: the color the vertex means, decoded.
float4 decode_premultiplied(float4 c)
{
    if (c.a > 0.0)
    {
        float3 straight = clamp(c.rgb / c.a, 0.0, 1.0);
        return float4(srgb_to_linear(straight) * c.a, c.a);
    }
    // Alpha 0 with color: additive light, decoded as is.
    return float4(srgb_to_linear(c.rgb), 0.0);
}

// Linear premultiplied to sRGB-encoded premultiplied, for targets without hardware encoding.
float4 encode_premultiplied(float4 c)
{
    if (c.a > 0.0)
    {
        float3 straight = clamp(c.rgb / c.a, 0.0, 1.0);
        return float4(linear_to_srgb(straight) * c.a, c.a);
    }
    return float4(linear_to_srgb(max(c.rgb, 0.0)), 0.0);
}

[shader("vertex")]
VertexOut vs(
    [[vk::location(0)]] float2 position,
    [[vk::location(1)]] float2 uv,
    [[vk::location(2)]] float4 color)
{
    VertexOut o;
    o.clip = float4(position * screen[0].scale + screen[0].offset, 0.0, 1.0);
    o.uv = uv;
    o.color = decode_premultiplied(color);
    return o;
}

float4 texel(VertexOut i)
{
    return page.Sample(page_sampler, i.uv);
}

// How each page kind's texel becomes linear premultiplied color.
float4 shade_srgb(VertexOut i)
{
    return i.color * decode_premultiplied(texel(i));
}

float4 shade_linear(VertexOut i)
{
    return i.color * texel(i);
}

float4 shade_coverage(VertexOut i)
{
    return i.color * texel(i).r;
}

float4 shade_straight(VertexOut i)
{
    float4 t = texel(i);
    return i.color * float4(t.rgb * t.a, t.a);
}

// One fragment entry per page kind and target encoding: sRGB targets encode in hardware (and
// blend in linear light), others get sRGB-encoded values.
[shader("fragment")]
float4 fs_srgb(VertexOut i) : SV_Target0
{
    return shade_srgb(i);
}

[shader("fragment")]
float4 fs_linear(VertexOut i) : SV_Target0
{
    return shade_linear(i);
}

[shader("fragment")]
float4 fs_coverage(VertexOut i) : SV_Target0
{
    return shade_coverage(i);
}

[shader("fragment")]
float4 fs_straight(VertexOut i) : SV_Target0
{
    return shade_straight(i);
}

[shader("fragment")]
float4 fs_srgb_encode(VertexOut i) : SV_Target0
{
    return encode_premultiplied(shade_srgb(i));
}

[shader("fragment")]
float4 fs_linear_encode(VertexOut i) : SV_Target0
{
    return encode_premultiplied(shade_linear(i));
}

[shader("fragment")]
float4 fs_coverage_encode(VertexOut i) : SV_Target0
{
    return encode_premultiplied(shade_coverage(i));
}

[shader("fragment")]
float4 fs_straight_encode(VertexOut i) : SV_Target0
{
    return encode_premultiplied(shade_straight(i));
}
