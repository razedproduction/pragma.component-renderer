// Sprites (DECISIONS.md #144 to #151): instanced quads in the plane of their spatial frame.
import pragma.color;
import pragma.view;

/// `Record` in `scene/record.rs` is the Rust side.
struct Sprite
{
    // The pivot, relative to the cell.
    float3 position;
    // The object index, 0: none.
    uint object;
    // The sides of the quad: from the lower left corner to the right (xy) and up (zw).
    float4 sides;
    // The rectangle in texels: x and y, width and height, 16 bits each. No width: the whole texture.
    uint2 rect;
    // Linear, straight, half floats.
    uint2 color;
    float2 pivot;
    // Bits 0 to 3: the coarsest mip level of the rectangle; then the FLAG_ values.
    uint flags;
    uint unused;
};

static const uint LEVELS = 0xF;
static const uint FLAG_PREMULTIPLIED = 1u << 4;
static const uint FLAG_NEAREST = 1u << 5;
static const uint FLAG_FLIP_X = 1u << 6;
static const uint FLAG_FLIP_Y = 1u << 7;
static const uint FLAG_ADDITIVE = 1u << 8;
static const uint FLAG_MULTIPLY = 1u << 9;
static const uint FLAG_OPAQUE = 1u << 10;

/// What the sprites of a layer have in common in one view; `Params` in `scene/record.rs`.
struct Layer
{
    // Pixels of the view, from its upper left corner, to pixels of the picture: scale, then offset.
    float4 picture;
    // The picture's width and height; no width: drawn to the view itself.
    float2 size;
    // What a color of 1 is in scene color.
    float luminance;
    // The first row of the view's cells for this list.
    uint first_row;
};

struct Row
{
    float4 row;
};

[[vk::binding(0, 1)]] StructuredBuffer<Sprite> sprites;
[[vk::binding(0, 2)]] Texture2D<float4> image;
[[vk::binding(1, 2)]] SamplerState image_sampler;
[[vk::binding(0, 3)]] StructuredBuffer<Layer> layer;
[[vk::binding(2, 3)]] StructuredBuffer<Row> rows;

struct VertexOut
{
    float4 clip : SV_Position;
    // In texels of level 0.
    float2 texel : TEXCOORD0;
    // The rectangle: from, to.
    nointerpolation float4 rect : TEXCOORD1;
    // 1 / size of the texture; what a color of 1 is; the coarsest level.
    nointerpolation float4 shared : TEXCOORD2;
    // Straight.
    nointerpolation float4 color : COLOR;
    nointerpolation uint2 flags_object : TEXCOORD3;
};

/// Two half floats. By hand: the screening of `pragma_rhi` lets neither `UnpackHalf2x16` nor 16-bit
/// integers through. Below 2^-14 they are 0, and
/// what was too large for one is 65536, not infinite.
float2 halves(uint packed)
{
    uint2 bits = uint2(packed & 0xFFFFu, packed >> 16u);
    // The exponent moves to where that of a float is, and its bias from 15 to 127.
    float2 size = asfloat((bits & 0x7FFFu) << 13u) * asfloat(0x77800000u);
    return select((bits & 0x8000u) != 0u, -size, size);
}

/// Where a corner is on whole pixels: halves always go the same way.
float2 snapped(float2 pixel)
{
    return floor(pixel + 0.5 + 1.0 / 64.0);
}

[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Sprite s = sprites[item.x];
    float2 corner = float2(float(vertex & 1u), float(vertex >> 1u));
    uint base = view.cell_table + 3u * (layer[0].first_row + item.y);
    float4 r0 = rows[base].row;
    float4 r1 = rows[base + 1u].row;
    float4 r2 = rows[base + 2u].row;
    float3 cell = float3(r0.w, r1.w, r2.w);
    float2 along = corner - s.pivot;
    float3 local = float3(s.sides.xy * along.x + s.sides.zw * along.y, 0.0);
    float3 at = s.position + cell + local;

    VertexOut o;
    o.clip = clip_position(float3(dot(r0.xyz, at), dot(r1.xyz, at), dot(r2.xyz, at)));
    if (layer[0].size.x > 0.0)
    {
        // Onto the pixels of the picture. A sprite along its axes has all corners on whole pixels, so
        // that neighbours stay neighbours; a turned one has its pivot there and keeps its shape.
        float2 view_size = view.viewport.zw;
        float2 to_picture = float2(0.5, -0.5) * view_size * layer[0].picture.xy;
        float2 middle = 0.5 * view_size * layer[0].picture.xy + layer[0].picture.zw;
        float2 pixel = o.clip.xy * to_picture + middle;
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
        o.clip.xy = (pixel / layer[0].size) * float2(2.0, -2.0) + float2(-1.0, 1.0);
    }

    uint width;
    uint height;
    uint levels;
    image.GetDimensions(0, width, height, levels);
    uint2 from = uint2(s.rect.x & 0xFFFFu, s.rect.x >> 16u);
    uint2 extent = uint2(s.rect.y & 0xFFFFu, s.rect.y >> 16u);
    uint most = levels - 1u;
    if (extent.x == 0u)
    {
        extent = uint2(width, height);
    }
    else
    {
        // A side that cannot be halved makes texels of the next level that are not whole ones here.
        most = min(most, min(s.flags & LEVELS, firstbitlow(width | height)));
    }
    float2 across = float2(
        (s.flags & FLAG_FLIP_X) != 0u ? 1.0 - corner.x : corner.x,
        // The first row of a texture is its upper one.
        (s.flags & FLAG_FLIP_Y) != 0u ? corner.y : 1.0 - corner.y);
    o.texel = float2(from) + across * float2(extent);
    o.rect = float4(float2(from), float2(from + extent));
    o.shared = float4(1.0 / float2(float(width), float(height)), layer[0].luminance, float(most));
    o.color = float4(halves(s.color.x), halves(s.color.y));
    bool nearest = layer[0].size.x > 0.0;
    o.flags_object = uint2(s.flags | (nearest ? FLAG_NEAREST : 0u), s.object);
    return o;
}

/// The texel of a sprite, nothing from outside of its rectangle.
float4 texel(VertexOut i)
{
    if ((i.flags_object.x & FLAG_NEAREST) != 0u)
    {
        // Texels of 7.5 pixels have a border in the middle of every other pixel, where rounding would
        // decide, on every driver in its own way. By this much such pixels all go to the next texel.
        float2 at = clamp(floor(i.texel + 1.0 / 256.0), i.rect.xy, i.rect.zw - 1.0);
        return image.Load(int3(int2(at), 0));
    }
    float2 dx = ddx(i.texel);
    float2 dy = ddy(i.texel);
    float level = clamp(0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12)), 0.0, i.shared.w);
    // Half a texel of the coarser one of the two levels.
    float inset = 0.5 * exp2(ceil(level));
    float2 middle = 0.5 * (i.rect.xy + i.rect.zw);
    float2 at = clamp(i.texel, min(i.rect.xy + inset, middle), max(i.rect.zw - inset, middle));
    return image.SampleLevel(image_sampler, at * i.shared.xy, level);
}

/// The sprite's color, premultiplied, and its alpha.
float4 premultiplied(VertexOut i, float4 t)
{
    uint flags = i.flags_object.x;
    float4 c = i.color;
    if ((flags & FLAG_OPAQUE) != 0u)
    {
        return float4(t.rgb * c.rgb, 1.0);
    }
    float3 rgb = (flags & FLAG_PREMULTIPLIED) != 0u ? t.rgb : t.rgb * t.a;
    return float4(rgb * c.rgb * c.a, t.a * c.a);
}

/// What the blend state of the pipeline takes.
float4 blended(VertexOut i, float4 color, float luminance)
{
    uint flags = i.flags_object.x;
    if ((flags & FLAG_MULTIPLY) != 0u)
    {
        return float4(color.rgb + (1.0 - color.a), 1.0);
    }
    // As much as scene color holds: more would be infinite there.
    float3 light = clamp(color.rgb * luminance, -65504.0, 65504.0);
    return float4(light, (flags & FLAG_ADDITIVE) != 0u ? 0.0 : color.a);
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return blended(i, premultiplied(i, texel(i)), i.shared.z);
}

/// For targets that do not encode sRGB themselves.
[shader("fragment")]
float4 fs_encode(VertexOut i) : SV_Target0
{
    float4 c = blended(i, premultiplied(i, texel(i)), i.shared.z);
    float a = c.a > 0.0 ? c.a : 1.0;
    return float4(linear_to_srgb(clamp(c.rgb / a, 0.0, 1.0)) * a, c.a);
}

/// The object index where the sprite covers at least half.
[shader("fragment")]
uint fs_id(VertexOut i) : SV_Target0
{
    uint flags = i.flags_object.x;
    if ((flags & FLAG_OPAQUE) == 0u && texel(i).a * i.color.a < 0.5)
    {
        discard;
    }
    return i.flags_object.y;
}
