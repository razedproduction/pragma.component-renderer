// Sprites (DECISIONS.md #144 to #151): instanced quads in the plane of their spatial frame.
import pragma.flat;
import pragma.light2d;
import pragma.numbers;

#ifndef LIT
#define LIT 0
#endif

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
#if LIT
    Lit lit;
#endif
};

[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Sprite s = sprites[item.x];
    float2 corner = float2(float(vertex & 1u), float(vertex >> 1u));
    VertexOut o;
    o.clip = placed(s, item.y, corner);
    float2 texel;
    uint most;
    o.rect = rect_of(s, texel, most);
    float2 across = float2(
        (s.flags & FLAG_FLIP_X) != 0u ? 1.0 - corner.x : corner.x,
        // The first row of a texture is its upper one.
        (s.flags & FLAG_FLIP_Y) != 0u ? corner.y : 1.0 - corner.y);
    o.texel = o.rect.xy + across * (o.rect.zw - o.rect.xy);
    o.shared = float4(texel, layer[0].luminance, float(most));
    o.color = float4(halves(s.color.x), halves(s.color.y));
#if LIT
    o.lit = lit(s, item.y, corner);
#endif
    o.flags_object = uint2(s.flags | (pixel_perfect() ? FLAG_NEAREST : 0u), s.object);
    return o;
}

#if LIT
static Spot spot;
#endif

/// The texel of a sprite, nothing from outside of its rectangle.
float4 texel(VertexOut i)
{
    if ((i.flags_object.x & FLAG_NEAREST) != 0u)
    {
        // Texels of 7.5 pixels have a border in the middle of every other pixel, where rounding would
        // decide, on every driver in its own way. By this much such pixels all go to the next texel.
        float2 at = clamp(floor(i.texel + 1.0 / 256.0), i.rect.xy, i.rect.zw - 1.0);
#if LIT
        spot.at = at;
        spot.rect = i.rect;
        spot.texel = i.shared.xy;
        spot.level = 0.0;
        spot.most = i.shared.w;
        spot.nearest = true;
        spot.turn = turn_of(i.flags_object.x);
#endif
        return image.Load(int3(to_whole(at), 0));
    }
    float level = level_of(ddx(i.texel), ddy(i.texel), i.shared.w);
    float2 at = inside(i.texel, i.rect, level);
#if LIT
    spot.at = i.texel;
    spot.rect = i.rect;
    spot.texel = i.shared.xy;
    spot.level = level_from(ddx(i.texel), ddy(i.texel));
    spot.most = i.shared.w;
    spot.nearest = false;
    spot.turn = turn_of(i.flags_object.x);
#endif
    return image.SampleLevel(image_sampler, at * i.shared.xy, level);
}

float4 shade(VertexOut i)
{
    uint flags = i.flags_object.x;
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
#endif
