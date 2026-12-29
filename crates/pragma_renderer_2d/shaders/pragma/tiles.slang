// Tile maps (DECISIONS.md #157): a quad for each part of 32 by 32 tiles that is in view; the tile is found
// for each pixel, so there is nothing between two tiles that could show.
import pragma.flat;
import pragma.light2d;
import pragma.numbers;

#ifndef LIT
#define LIT 0
#endif

/// The tiles, 16 bits each: the parts one after the other, each with its rows. Bits 0 to 12: 1 + the number of the tile in the
/// texture, 0: none. Bits 13 to 15: mirrored left to right, upside down, along the diagonal.
[[vk::binding(2, 2)]] StructuredBuffer<uint> map;
/// By 1 + the number of a tile: what is shown in its place now, in the same way.
[[vk::binding(3, 2)]] StructuredBuffer<uint> shown;

struct VertexOut
{
    float4 clip : SV_Position;
    // Tiles from the upper left corner of the part.
    float2 at : TEXCOORD0;
    // How many tiles the part has.
    nointerpolation float2 part : TEXCOORD1;
    // 1 / size of the texture; what a color of 1 is; the coarsest level.
    nointerpolation float4 shared : TEXCOORD2;
    // Straight.
    nointerpolation float4 color : COLOR;
    nointerpolation uint3 flags_object_columns : TEXCOORD3;
    // The first tile of the part in the buffer.
    nointerpolation uint start : TEXCOORD6;
    // The size of a tile in texels, and from one to the next.
    nointerpolation float4 tile : TEXCOORD4;
    // The first tile in texels; whether some tiles change with the time.
    nointerpolation float3 first : TEXCOORD5;
#if LIT
    Lit lit;
#endif
};

/// `item.x`: the part, 16 bits each across and down; `item.y`: the map's sprite.
/// `a`: how many tiles the map has across and down; the columns of the texture; whether tiles change.
/// `b`: 16 bits each: the size of a tile, from one to the next, the first one, all in texels.
[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Sprite s = sprites[item.y];
    Detail d = details[2u * s.detail];
    uint2 corner = uint2(vertex & 1u, 1u - (vertex >> 1u));
    uint2 from = 32u * uint2(item.x & 0xFFFFu, item.x >> 16u);
    uint2 to = min(from + 32u, d.a.xy);
    // The same numbers for the same corner in every part that has it.
    uint2 tile = select(corner != 0u, to, from);
    float2 along = float2(tile) / float2(d.a.xy);
    VertexOut o;
    o.clip = placed(s, 0u, float2(along.x, 1.0 - along.y));
    o.at = float2(tile - from);
    o.part = float2(to - from);
    uint across = (d.a.x + 31u) / 32u;
    o.start = 1024u * ((item.x >> 16u) * across + (item.x & 0xFFFFu));
    float2 texel;
    uint most;
    rect_of(s, texel, most);
    o.shared = float4(texel, layer[0].luminance, float(most));
    o.color = float4(halves(s.color.x), halves(s.color.y));
#if LIT
    o.lit = lit(s, 0u, float2(along.x, 1.0 - along.y));
#endif
    o.flags_object_columns = uint3(s.flags | (pixel_perfect() ? FLAG_NEAREST : 0u), s.object, d.a.z);
    o.tile = float4(float(d.b.x & 0xFFFFu), float(d.b.x >> 16u), float(d.b.y & 0xFFFFu), float(d.b.y >> 16u));
    o.first = float3(float(d.b.z & 0xFFFFu), float(d.b.z >> 16u), d.a.w != 0u ? 1.0 : 0.0);
    return o;
}

#if LIT
static Spot spot;
#endif

/// The texel at a place of the map; nothing where there is no tile.
float4 texel(VertexOut i)
{
    float2 size = i.tile.xy;
    // Before the branches: which way a pixel goes is its own matter, and then these are undefined.
    float2 dx = ddx(i.at);
    float2 dy = ddy(i.at);
    // A border of tiles or texels in the middle of a pixel: the same way on every driver.
    float2 at = clamp(i.at + (1.0 / 256.0) / size, 0.0, i.part);
    float2 tile = min(floor(at), i.part - 1.0);
    uint index = i.start + 32u * uint(to_whole(tile.y)) + uint(to_whole(tile.x));
    uint t = (map[index >> 1u] >> (16u * (index & 1u))) & 0xFFFFu;
    uint number = t & 0x1FFFu;
    if (i.first.z > 0.0)
    {
        number = (shown[number >> 1u] >> (16u * (number & 1u))) & 0xFFFFu;
    }
    if (number == 0u)
    {
#if LIT
        spot = no_spot();
#endif
        return 0.0;
    }
    float2 within = at - tile;
    within.x = (t & 0x2000u) != 0u ? 1.0 - within.x : within.x;
    within.y = (t & 0x4000u) != 0u ? 1.0 - within.y : within.y;
    within = (t & 0x8000u) != 0u ? within.yx : within;
    uint row = (number - 1u) / i.flags_object_columns.z;
    uint column = (number - 1u) - row * i.flags_object_columns.z;
    float2 from = i.first.xy + float2(float(column), float(row)) * i.tile.zw;
    if ((i.flags_object_columns.x & FLAG_NEAREST) != 0u)
    {
        float2 texel = clamp(floor(within * size), 0.0, size - 1.0);
#if LIT
        spot.at = from + texel;
        spot.rect = float4(from, from + size);
        spot.texel = i.shared.xy;
        spot.level = 0.0;
        spot.most = i.shared.w;
        spot.nearest = true;
        spot.turn = t;
#endif
        return image.Load(int3(to_whole(from + texel), 0));
    }
    float level = settled_level_of(dx * size, dy * size, i.shared.w);
    float2 from_here = inside(from + within * size, float4(from, from + size), level);
#if LIT
    spot.at = from + within * size;
    spot.rect = float4(from, from + size);
    spot.texel = i.shared.xy;
    spot.level = level_from(dx * size, dy * size);
    spot.most = i.shared.w;
    spot.nearest = false;
    spot.turn = t;
#endif
    return image.SampleLevel(image_sampler, from_here * i.shared.xy, level);
}

float4 shade(VertexOut i)
{
    uint flags = i.flags_object_columns.x;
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
    if (texel(i).a * i.color.a < 0.5)
    {
        discard;
    }
    return i.flags_object_columns.y;
}
#endif
