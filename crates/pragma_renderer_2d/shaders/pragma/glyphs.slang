// Glyphs of a text (DECISIONS.md #159): a quad for each, from an atlas of coverage, of distances (MSDF)
// or of colors.
import pragma.flat;
import pragma.light2d;
import pragma.numbers;

#ifndef LIT
#define LIT 0
#endif

struct VertexOut
{
    float4 clip : SV_Position;
    // In texels.
    float2 texel : TEXCOORD0;
    nointerpolation float4 rect : TEXCOORD1;
    // 1 / size of the atlas; what a color of 1 is; the coarsest level.
    nointerpolation float4 shared : TEXCOORD2;
    // Straight.
    nointerpolation float4 color : COLOR;
    nointerpolation uint3 flags_object_atlas : TEXCOORD3;
    // For distances, in texels: how many the whole range is, how far out the edge is, half of how far it
    // fades.
    nointerpolation float3 edge : TEXCOORD4;
#if LIT
    Lit lit;
#endif
};

static const uint ATLAS_COVERAGE = 0u;
static const uint ATLAS_DISTANCES = 1u;
/// With the plain distance in alpha.
static const uint ATLAS_DISTANCES_ALPHA = 3u;

/// `item.x`: the number of the glyph; `item.y`: the row of its cell, and in the upper two bits what is
/// drawn: 0 the glyph, 1 its outline, 2 its shadow.
///
/// The glyph is a `Detail`. `a`: the lower left corner in units (xy), the size as halves, the text's
/// sprite. `b`: the rectangle, the color as halves.
/// The text has two. `a`: the size of its box, the kind of the atlas, the range in texels. `b`: outline
/// and shadow, a color of halves each. Then `a`: the offset of the shadow, its spread and its softness;
/// `b`: the width of the outline. All in units.
[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Detail glyph = details[item.x];
    Sprite s = sprites[glyph.a.w];
    Detail text = details[2u * s.detail];
    Detail more = details[2u * s.detail + 1u];
    uint part = item.y >> 30u;
    float2 corner = float2(float(vertex & 1u), float(vertex >> 1u));
    float2 size = halves(glyph.a.z);
    float2 at = asfloat(glyph.a.xy) + corner * size;
    float4 color = float4(halves(s.color.x), halves(s.color.y));
    float grow = 0.0;
    float soft = 0.0;
    if (part == 0u)
    {
        color *= float4(halves(glyph.b.z), halves(glyph.b.w));
    }
    else if (part == 1u)
    {
        color *= float4(halves(text.b.x), halves(text.b.y));
        grow = asfloat(more.b.x);
    }
    else
    {
        color *= float4(halves(text.b.z), halves(text.b.w));
        at += asfloat(more.a.xy);
        grow = asfloat(more.a.z);
        soft = asfloat(more.a.w);
    }
    VertexOut o;
    o.clip = placed(s, item.y & 0x3FFFFFFFu, at / asfloat(text.a.xy) + s.pivot);
#if LIT
    o.lit = lit(s, item.y & 0x3FFFFFFFu, at / asfloat(text.a.xy) + s.pivot);
#endif
    Sprite own = s;
    own.rect = glyph.b.xy;
    float2 texel;
    uint most;
    o.rect = rect_of(own, texel, most);
    o.texel = o.rect.xy + float2(corner.x, 1.0 - corner.y) * (o.rect.zw - o.rect.xy);
    o.shared = float4(texel, layer[0].luminance, float(most));
    o.color = color;
    o.flags_object_atlas = uint3(s.flags | (pixel_perfect() ? FLAG_NEAREST : 0u),
        part == 2u ? 0u : s.object, text.a.z | (part << 8u));
    float range = asfloat(text.a.w);
    // Texels for a unit: an atlas has them the same in both directions.
    float texels = (o.rect.w - o.rect.y) / max(size.y, 1e-9);
    grow = min(grow * texels, 0.5 * range);
    o.edge = float3(range, grow, min(soft * texels, 0.5 * range - grow));
    return o;
}

/// The color of a pixel, premultiplied.
float4 glyph(VertexOut i)
{
    uint flags = i.flags_object_atlas.x;
    uint atlas = i.flags_object_atlas.z & 0xFFu;
    bool shadow = (i.flags_object_atlas.z >> 8u) == 2u;
    float2 dx = ddx(i.texel);
    float2 dy = ddy(i.texel);
    if (atlas == ATLAS_DISTANCES || atlas == ATLAS_DISTANCES_ALPHA)
    {
        float4 t = image.SampleLevel(image_sampler, inside(i.texel, i.rect, 0.0) * i.shared.xy, 0.0);
        // The three keep corners sharp, but far from the edge they have specks, which a soft shadow shows.
        float middle = shadow && atlas == ATLAS_DISTANCES_ALPHA
            ? t.a
            : max(min(t.r, t.g), min(max(t.r, t.g), t.b));
        float distance = (middle - 0.5) * i.edge.x + i.edge.y;
        // Texels for a pixel. When it is more than the range, the edges get softer than a pixel: they
        // would lose whole strokes otherwise.
        float pixel = clamp(sqrt(0.5 * (dot(dx, dx) + dot(dy, dy))), 1e-6, i.edge.x);
        float fade = max(i.edge.z, 0.5 * pixel);
        float alpha = clamp(0.5 + 0.5 * distance / fade, 0.0, 1.0);
        if ((flags & FLAG_NEAREST) != 0u && i.edge.z <= 0.0)
        {
            alpha = distance >= 0.0 ? 1.0 : 0.0;
        }
        return float4(i.color.rgb * i.color.a, i.color.a) * alpha;
    }
    float4 t;
    if ((flags & FLAG_NEAREST) != 0u)
    {
        float2 at = clamp(floor(i.texel + 1.0 / 256.0), i.rect.xy, i.rect.zw - 1.0);
        t = image.Load(int3(to_whole(at), 0));
    }
    else
    {
        float level = settled_level_of(dx, dy, i.shared.w);
        t = image.SampleLevel(image_sampler, inside(i.texel, i.rect, level) * i.shared.xy, level);
    }
    if (atlas == ATLAS_COVERAGE)
    {
        t = float4(1.0, 1.0, 1.0, t.r);
        flags &= ~FLAG_PREMULTIPLIED;
    }
    else if (shadow)
    {
        // The shape of a glyph of colors.
        t = float4(1.0, 1.0, 1.0, t.a);
        flags &= ~FLAG_PREMULTIPLIED;
    }
    return premultiplied(flags, i.color, t);
}

float4 shade(VertexOut i)
{
#if LIT
    float4 color = glyph(i);
    return blended_in_light(i.flags_object_atlas.x, color, i.shared.z, i.lit, i.clip.xy, no_spot());
#else
    return blended(i.flags_object_atlas.x, glyph(i), i.shared.z);
#endif
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return shade(i);
}

[shader("fragment")]
float4 fs_encode(VertexOut i) : SV_Target0
{
    return encoded(shade(i));
}

#if !LIT
/// The object index where the glyph or its outline covers at least half. A shadow is not the text.
[shader("fragment")]
uint fs_id(VertexOut i) : SV_Target0
{
    bool shadow = (i.flags_object_atlas.z >> 8u) == 2u;
    if (shadow || glyph(i).a < 0.5)
    {
        discard;
    }
    return i.flags_object_atlas.y;
}
#endif
