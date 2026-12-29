// Pictures with borders that keep their size (DECISIONS.md #158): one quad, the nine parts are found for
// each pixel.
import pragma.flat;
import pragma.light2d;
import pragma.numbers;

#ifndef LIT
#define LIT 0
#endif

struct VertexOut
{
    float4 clip : SV_Position;
    // From the upper left corner of the picture, in units.
    float2 at : TEXCOORD0;
    // The whole rectangle: from, to.
    nointerpolation float4 rect : TEXCOORD1;
    // 1 / size of the texture; what a color of 1 is; the coarsest level.
    nointerpolation float4 shared : TEXCOORD2;
    // Straight.
    nointerpolation float4 color : COLOR;
    nointerpolation uint3 flags_object_repeat : TEXCOORD3;
    // The borders in texels: left, top, right, bottom.
    nointerpolation float4 borders : TEXCOORD4;
    // Width and height in units; units for a texel of the borders, across and down.
    nointerpolation float4 size : TEXCOORD5;
#if LIT
    Lit lit;
#endif
};

/// `a`: width and height in units; units for a texel of the borders, across and down. `b`: the borders
/// left and top, then right and bottom, 16 bits each; whether the middle repeats, across (1) and down (2).
[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Sprite s = sprites[item.x];
    Detail d = details[2u * s.detail];
    float2 corner = float2(float(vertex & 1u), float(vertex >> 1u));
    VertexOut o;
    o.clip = placed(s, item.y, corner);
    float2 texel;
    uint most;
    o.rect = rect_of(s, texel, most);
    float2 across = float2(
        (s.flags & FLAG_FLIP_X) != 0u ? 1.0 - corner.x : corner.x,
        (s.flags & FLAG_FLIP_Y) != 0u ? corner.y : 1.0 - corner.y);
    o.size = asfloat(d.a);
    o.at = across * o.size.xy;
    o.shared = float4(texel, layer[0].luminance, float(most));
    o.color = float4(halves(s.color.x), halves(s.color.y));
#if LIT
    o.lit = lit(s, item.y, corner);
#endif
    o.flags_object_repeat = uint3(s.flags | (pixel_perfect() ? FLAG_NEAREST : 0u), s.object, d.b.z);
    o.borders = float4(
        float(d.b.x & 0xFFFFu), float(d.b.x >> 16u), float(d.b.y & 0xFFFFu), float(d.b.y >> 16u));
    return o;
}

/// Along one side: the texel at `at`, how many of them a unit has there, and the part of the texture that
/// a filter may read.
struct Along
{
    float texel;
    float step;
    float from;
    float to;
};

Along along(float at, float size, float unit, float first, float last, float from, float to, bool repeat)
{
    Along o;
    o.from = from;
    o.to = to;
    float low = first * unit;
    float high = size - last * unit;
    if (at < low)
    {
        o.texel = from + at / unit;
        o.step = 1.0 / unit;
        return o;
    }
    if (at >= high)
    {
        o.texel = to - (size - at) / unit;
        o.step = 1.0 / unit;
        return o;
    }
    // Between the borders. A whole number of repeats: a little wider or narrower than they are.
    float middle = max(to - from - first - last, 0.0);
    float times = repeat ? max(floor((high - low) / max(middle * unit, 1e-9) + 0.5), 1.0) : 1.0;
    float part = (at - low) / (high - low) * times;
    if (repeat)
    {
        part = min(part - floor(part), 1.0);
        o.from = from + first;
        o.to = to - last;
    }
    o.texel = from + first + part * middle;
    o.step = middle * times / (high - low);
    return o;
}

#if LIT
static Spot spot;
#endif

float4 texel(VertexOut i)
{
    uint repeat = i.flags_object_repeat.z;
    // Halfway between two texels: the same way on every driver.
    bool nearest = (i.flags_object_repeat.x & FLAG_NEAREST) != 0u;
    Along x = along(i.at.x, i.size.x, i.size.z, i.borders.x, i.borders.z, i.rect.x, i.rect.z, (repeat & 1u) != 0u);
    Along y = along(i.at.y, i.size.y, i.size.w, i.borders.y, i.borders.w, i.rect.y, i.rect.w, (repeat & 2u) != 0u);
    float4 rect = float4(x.from, y.from, x.to, y.to);
    float2 at = float2(x.texel, y.texel);
    if (nearest)
    {
        at = clamp(floor(at + 1.0 / 256.0), rect.xy, max(rect.zw - 1.0, rect.xy));
#if LIT
        spot.at = at;
        spot.rect = rect;
        spot.texel = i.shared.xy;
        spot.level = 0.0;
        spot.most = i.shared.w;
        spot.nearest = true;
        spot.turn = turn_of(i.flags_object_repeat.x);
#endif
        return image.Load(int3(to_whole(floor(at)), 0));
    }
    float2 step = float2(x.step, y.step);
    float level = settled_level_of(ddx(i.at) * step, ddy(i.at) * step, i.shared.w);
#if LIT
    spot.at = at;
    spot.rect = rect;
    spot.texel = i.shared.xy;
    spot.level = level_from(ddx(i.at) * step, ddy(i.at) * step);
    spot.most = i.shared.w;
    spot.nearest = false;
    spot.turn = turn_of(i.flags_object_repeat.x);
#endif
    return image.SampleLevel(image_sampler, inside(at, rect, level) * i.shared.xy, level);
}

float4 shade(VertexOut i)
{
    uint flags = i.flags_object_repeat.x;
#if LIT
    float4 color = premultiplied(flags, i.color, texel(i));
    return blended_in_light(flags, color, i.shared.z, i.lit, i.clip.xy, spot);
#else
    return blended(flags, premultiplied(flags, i.color, texel(i)), i.shared.z);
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
[shader("fragment")]
uint fs_id(VertexOut i) : SV_Target0
{
    if ((i.flags_object_repeat.x & FLAG_OPAQUE) == 0u && texel(i).a * i.color.a < 0.5)
    {
        discard;
    }
    return i.flags_object_repeat.y;
}
#endif
