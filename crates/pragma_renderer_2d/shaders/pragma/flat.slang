// What sprites and all other things in the order of the layers share (DECISIONS.md #144 to #151, #156):
// their record, their place and how their color gets onto the target.
module pragma_flat;

import pragma.color;
import pragma.view;

// 1: in the light of 2D, 2: in that of the 3D scene (`pragma.light2d`). What it adds is there only then.
#ifndef LIT
#define LIT 0
#endif

/// `Record` in `scene/record.rs` is the Rust side.
public struct Sprite
{
    // The pivot, relative to the cell.
    public float3 position;
    // The object index, 0: none.
    public uint object;
    // The sides of the quad: from the lower left corner to the right (xy) and up (zw).
    public float4 sides;
    // The rectangle in texels: x and y, width and height, 16 bits each. No width: the whole texture.
    public uint2 rect;
    // Linear, straight, half floats.
    public uint2 color;
    public float2 pivot;
    // Bits 0 to 3: the coarsest mip level of the rectangle; then the FLAG_ values. Bits 16 to 31: how much it
    // shines of itself, a half float.
    public uint flags;
    // Where the rest of a kind other than a sprite is in `details`.
    public uint detail;
};

public static const uint LEVELS = 0xF;
public static const uint FLAG_PREMULTIPLIED = 1u << 4;
public static const uint FLAG_NEAREST = 1u << 5;
public static const uint FLAG_FLIP_X = 1u << 6;
public static const uint FLAG_FLIP_Y = 1u << 7;
public static const uint FLAG_ADDITIVE = 1u << 8;
public static const uint FLAG_MULTIPLY = 1u << 9;
public static const uint FLAG_OPAQUE = 1u << 10;
public static const uint FLAG_UNLIT = 1u << 11;
public static const uint FLAG_NORMAL_MAP = 1u << 12;
public static const uint FLAG_EMISSION_MAP = 1u << 13;

/// What the sprites of a layer have in common in one view; `Params` in `scene/record.rs`.
public struct Layer
{
    // Pixels of the view, from its upper left corner, to pixels of the picture: scale, then offset.
    public float4 picture;
    // The picture's width and height; no width: drawn to the view itself.
    public float2 size;
    // What a color of 1 is in scene color.
    public float luminance;
    // The first row of the view's cells for this list.
    public uint first_row;
#if LIT
    // Which lights reach it.
    public uint light_layers;
    // The first row of the view's lights.
    public uint lights;
    public uint2 unused;
    // The light that is the same for every pixel.
    public float4 everywhere;
#endif
};

public struct Row
{
    public float4 row;
};

[[vk::binding(0, 1)]] public StructuredBuffer<Sprite> sprites;
/// What else than a sprite a kind needs, two of these for each number in `Sprite.detail`; the shader of a
/// kind says what is in them. `details` in `scene/kinds.rs` is the Rust side.
public struct Detail
{
    public uint4 a;
    public uint4 b;
};

[[vk::binding(1, 1)]] public StructuredBuffer<Detail> details;
[[vk::binding(0, 2)]] public Texture2D<float4> image;
[[vk::binding(1, 2)]] public SamplerState image_sampler;
[[vk::binding(0, 3)]] public StructuredBuffer<Layer> layer;
#if LIT
// Numbers and bits as well.
[[vk::binding(2, 3)]] public StructuredBuffer<uint4> rows;
#else
[[vk::binding(2, 3)]] public StructuredBuffer<Row> rows;
#endif

/// Two half floats. By hand: the screening of `pragma_rhi` lets neither `UnpackHalf2x16` nor 16-bit
/// integers through. Below 2^-14 they are 0, and
/// what was too large for one is 65536, not infinite.
public float2 halves(uint packed)
{
    uint2 bits = uint2(packed & 0xFFFFu, packed >> 16u);
    // The exponent moves to where that of a float is, and its bias from 15 to 127.
    float2 size = asfloat((bits & 0x7FFFu) << 13u) * asfloat(0x77800000u);
    return select((bits & 0x8000u) != 0u, -size, size);
}

/// Where a corner is on whole pixels: halves always go the same way.
public float2 snapped(float2 pixel)
{
    return floor(pixel + 0.5 + 1.0 / 64.0);
}

/// Whether the view draws a pixel-perfect picture: no soft edges, no filters.
public bool pixel_perfect()
{
    return layer[0].size.x > 0.0;
}

/// The clip position of a point of the quad of `s`, given from its lower left corner (0, 0) to the upper
/// right one (1, 1). In a pixel-perfect view that is a corner, and gets onto whole pixels. `row`: that of
/// its cell.
public float4 placed(Sprite s, uint row, float2 corner)
{
    uint base = view.cell_table + 3u * (layer[0].first_row + row);
#if LIT
    float4 r0 = asfloat(rows[base]);
    float4 r1 = asfloat(rows[base + 1u]);
    float4 r2 = asfloat(rows[base + 2u]);
#else
    float4 r0 = rows[base].row;
    float4 r1 = rows[base + 1u].row;
    float4 r2 = rows[base + 2u].row;
#endif
    float3 cell = float3(r0.w, r1.w, r2.w);
    float2 along = corner - s.pivot;
    float3 local = float3(s.sides.xy * along.x + s.sides.zw * along.y, 0.0);
    float3 at = s.position + cell + local;

    float4 clip = clip_position(float3(dot(r0.xyz, at), dot(r1.xyz, at), dot(r2.xyz, at)));
    if (pixel_perfect())
    {
        // Onto the pixels of the picture. A sprite along its axes has all corners on whole pixels, so
        // that neighbours stay neighbours; a turned one has its pivot there and keeps its shape.
        float2 view_size = view.viewport.zw;
        float2 to_picture = float2(0.5, -0.5) * view_size * layer[0].picture.xy;
        float2 middle = 0.5 * view_size * layer[0].picture.xy + layer[0].picture.zw;
        float2 pixel = clip.xy * to_picture + middle;
        float3 a = float3(s.sides.xy, 0.0);
        float3 b = float3(s.sides.zw, 0.0);
        float2 right = mul(view.view_proj, float4(dot(r0.xyz, a), dot(r1.xyz, a), dot(r2.xyz, a), 0.0)).xy
            * to_picture;
        float2 up = mul(view.view_proj, float4(dot(r0.xyz, b), dot(r1.xyz, b), dot(r2.xyz, b), 0.0)).xy
            * to_picture;
        bool straight = min(abs(right.x), abs(right.y)) < 1.0 / 64.0
            && min(abs(up.x), abs(up.y)) < 1.0 / 64.0;
        if (straight)
        {
            pixel = snapped(pixel);
        }
        else
        {
            float2 offset = right * along.x + up * along.y;
            pixel = snapped(pixel - offset) + offset;
        }
        clip.xy = (pixel / layer[0].size) * float2(2.0, -2.0) + float2(-1.0, 1.0);
    }
    return clip;
}

/// The rectangle of `s` (from, to), and its coarsest mip level: what a level more would mix with is not its
/// own.
public float4 rect_of(Sprite s, out float2 texel, out uint most)
{
    uint width;
    uint height;
    uint levels;
    image.GetDimensions(0, width, height, levels);
    uint2 from = uint2(s.rect.x & 0xFFFFu, s.rect.x >> 16u);
    uint2 extent = uint2(s.rect.y & 0xFFFFu, s.rect.y >> 16u);
    most = levels - 1u;
    if (extent.x == 0u)
    {
        extent = uint2(width, height);
    }
    else
    {
        // A side that cannot be halved makes texels of the next level that are not whole ones here.
        most = min(most, min(s.flags & LEVELS, firstbitlow(width | height)));
    }
    texel = 1.0 / float2(float(width), float(height));
    return float4(float2(from), float2(from + extent));
}

/// Where a filter may read around `at` at mip `level` without reaching out of `rect`.
public float2 inside(float2 at, float4 rect, float level)
{
    // Half a texel of the coarser one of the two levels.
    float inset = 0.5 * exp2(ceil(level));
    float2 middle = 0.5 * (rect.xy + rect.zw);
    return clamp(at, min(rect.xy + inset, middle), max(rect.zw - inset, middle));
}

/// The mip level for a step from pixel to pixel in texels.
public float level_of(float2 dx, float2 dy, float most)
{
    return clamp(0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12)), 0.0, most);
}

/// The same, and a whole number where it is nearly one. Rounding would decide there how far `inside` keeps
/// away from the edges, for each four pixels anew.
public float settled_level_of(float2 dx, float2 dy, float most)
{
    float level = level_of(dx, dy, most);
    float whole = round(level);
    return abs(level - whole) < 1.0 / 128.0 ? whole : level;
}

/// A texel times the color, premultiplied, and its alpha.
public float4 premultiplied(uint flags, float4 c, float4 t)
{
    if ((flags & FLAG_OPAQUE) != 0u)
    {
        return float4(t.rgb * c.rgb, 1.0);
    }
    float3 rgb = (flags & FLAG_PREMULTIPLIED) != 0u ? t.rgb : t.rgb * t.a;
    return float4(rgb * c.rgb * c.a, t.a * c.a);
}

/// What the blend state of the pipeline takes.
public float4 blended(uint flags, float4 color, float luminance)
{
    if ((flags & FLAG_MULTIPLY) != 0u)
    {
        return float4(color.rgb + (1.0 - color.a), 1.0);
    }
    // As much as scene color holds: more would be infinite there.
    float3 light = clamp(color.rgb * luminance, -65504.0, 65504.0);
    return float4(light, (flags & FLAG_ADDITIVE) != 0u ? 0.0 : color.a);
}

/// The same for targets that do not encode sRGB themselves.
public float4 encoded(float4 c)
{
    float a = c.a > 0.0 ? c.a : 1.0;
    return float4(linear_to_srgb(clamp(c.rgb / a, 0.0, 1.0)) * a, c.a);
}
