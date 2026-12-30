// The light on what is in the order of the layers (DECISIONS.md #162 to #168), for shaders compiled with
// LIT: 1 for lights of 2D in views of 2D cameras, 2 for the light of the 3D scene in those of 3D cameras.
module pragma_light2d;

import pragma.flat;
import pragma.numbers;
import pragma.view;

#ifndef LIT
#define LIT 0
#endif

// With LIT 1: some lamps have shadows (DECISIONS.md #209).
#ifndef SHADOWS
#define SHADOWS 0
#endif

// With LIT 1: what is the same for a whole layer comes from the vertices. That is cheaper than reading it for each pixel for the
// few large quads of tile maps. With it 10,000 sprites without shadows were 5 to 8 % dearer (GTX 650), so they read.
#ifndef FLAT
#define FLAT SHADOWS
#endif

#if LIT
#if SHADOWS
// How much of a lamp reaches a place of the view, a part of it for each lamp with shadows.
[[vk::binding(2, 1)]] Texture2D<float> masks;
#endif
[[vk::binding(4, 2)]] Texture2D<float4> normal_map;
[[vk::binding(5, 2)]] Texture2D<float4> emission_map;

/// What the pixel shader needs of the quad, beside the kind's own.
public struct Lit
{
#if LIT == 2
    // In the space of the view.
    float3 place : LIT_PLACE;
#endif
    // Where right and up of the picture are in the space of the view; how much it shines of itself.
    nointerpolation float4 right : LIT_RIGHT;
    // And, with FLAT, a number of three: 64 times the pixels of the view for one that is drawn to, twice how many directional
    // lights there are, and 1 if there are lamps.
    nointerpolation float4 up : LIT_UP;
#if FLAT
    // What is the same for every pixel of a layer (`Header` in `scene/lamps.rs`). A stage has 15 places for them (`pragma_rhi`), and tile maps need 8 of their own, so they are packed.
    // The upper left corner in units, and from pixel to pixel.
    nointerpolation float4 how : LIT_HOW;
    // Columns and lines of tiles less 1, 16 bits each; which lights reach the layer; where the picture of a pixel-perfect
    // camera begins in the view, as floats.
    nointerpolation uint4 grid : LIT_GRID;
    // Where the tiles, their lists, the directional lights and the lamps are.
    nointerpolation uint4 lists : LIT_LISTS;
    // Tiles for a pixel; with shadows 1 / the size of `masks`.
    nointerpolation float4 tiles : LIT_TILES;
    // The light that is the same everywhere; with shadows texels of `masks` for a pixel.
    nointerpolation float4 everywhere : LIT_EVERYWHERE;
#endif
};

/// Where the texture was read, for the maps.
public struct Spot
{
    // In texels of level 0, and the part of the texture that a filter may read; for a hard texel its corner.
    public float2 at;
    public float4 rect;
    // 1 / size of the texture.
    public float2 texel;
    // The mip level, less than 0 where it is seen from near, and the coarsest one.
    public float level;
    public float most;
    // Whether the texel is hard.
    public bool nearest;
    // As in a tile: mirrored left to right (0x2000), upside down (0x4000), along the diagonal (0x8000).
    public uint turn;
};

/// One without maps: text and shapes.
public Spot no_spot()
{
    Spot spot;
    spot.at = 0.0;
    spot.rect = 0.0;
    spot.texel = 1.0;
    spot.level = 0.0;
    spot.most = 0.0;
    spot.nearest = true;
    spot.turn = 0u;
    return spot;
}

/// The mip level for steps in texels, also less than 0.
public float level_from(float2 dx, float2 dy)
{
    float level = 0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12));
    float whole = round(level);
    return abs(level - whole) < 1.0 / 128.0 ? whole : level;
}

public uint turn_of(uint flags)
{
    return ((flags & FLAG_FLIP_X) != 0u ? 0x2000u : 0u) | ((flags & FLAG_FLIP_Y) != 0u ? 0x4000u : 0u);
}

/// `corner` as for `placed`.
public Lit lit(Sprite s, uint row, float2 corner)
{
    uint base = view.cell_table + 3u * (layer[0].first_row + row);
    float4 r0 = asfloat(rows[base]);
    float4 r1 = asfloat(rows[base + 1u]);
    float4 r2 = asfloat(rows[base + 2u]);
    // `Header` in `scene/lamps.rs`: from the orientation of the world to that of the view.
    uint head = layer[0].lights;
    float3x3 turn = float3x3(asfloat(rows[head]).xyz, asfloat(rows[head + 1u]).xyz, asfloat(rows[head + 2u]).xyz);
    float3 a = float3(s.sides.xy, 0.0);
    float3 b = float3(s.sides.zw, 0.0);
    Lit o;
    float3 right = mul(turn, float3(dot(r0.xyz, a), dot(r1.xyz, a), dot(r2.xyz, a)));
    float3 up = mul(turn, float3(dot(r0.xyz, b), dot(r1.xyz, b), dot(r2.xyz, b)));
    o.right = float4(right / max(length(right), 1e-30), halves(s.flags >> 16u).x);
    o.up = float4(up / max(length(up), 1e-30), 1.0);
#if LIT == 2
    float2 along = corner - s.pivot;
    float3 at = s.position + float3(r0.w, r1.w, r2.w) + a * along.x + b * along.y;
    o.place = mul(turn, float3(dot(r0.xyz, at), dot(r1.xyz, at), dot(r2.xyz, at)));
#elif FLAT
    uint4 grid = rows[head + 4u];
    float2 begins = 0.0;
    float whole = 1.0;
    if (layer[0].size.x > 0.0)
    {
        whole = round(1.0 / layer[0].picture.x);
        begins = layer[0].picture.zw;
    }
    o.how = asfloat(rows[head + 3u]);
    o.grid = uint4(((grid.x - 1u) & 0xFFFFu) | ((grid.y - 1u) << 16u), layer[0].light_layers, asuint(begins));
    o.up.w = 64.0 * whole + 2.0 * float(grid.w) + (grid.x != 0u ? 1.0 : 0.0);
    o.lists = rows[head + 5u];
    o.tiles = float4(asfloat(rows[head]).w, asfloat(rows[head + 1u]).w, 0.0, 0.0);
    o.everywhere = float4(layer[0].everywhere.rgb, 0.0);
#if SHADOWS
    float4 masked = asfloat(rows[head + 6u]);
    o.tiles.zw = masked.yz;
    o.everywhere.w = masked.x;
#endif
#endif
    return o;
}

float4 of_map(Texture2D<float4> map, Spot spot)
{
    uint width;
    uint height;
    uint levels;
    map.GetDimensions(0, width, height, levels);
    float2 size = float2(float(width), float(height));
    // Texels of the map for one of the texture.
    float2 ratio = size * spot.texel;
    if (spot.nearest)
    {
        return map.Load(int3(to_whole(floor((spot.at + 0.5) * ratio)), 0));
    }
    float more = log2(max(ratio.x, ratio.y));
    float level = clamp(spot.level + more, 0.0, max(spot.most + more, 0.0));
    return map.SampleLevel(image_sampler, inside(spot.at * ratio, spot.rect * ratio.xyxy, level) / size, level);
}

/// The normal in the space of the view, on the side that is seen.
float3 normal_of(Lit i, uint flags, Spot spot)
{
    float2 slope = 0.0;
    float rise = 1.0;
    if ((flags & FLAG_NORMAL_MAP) != 0u)
    {
        // 128 of 255 is flat. The third channel may be missing.
        float2 n = (of_map(normal_map, spot).xy - 128.0 / 255.0) * (255.0 / 127.0);
        rise = sqrt(max(1.0 - dot(n, n), 0.0));
        // With y down, as tiles are turned.
        n.y = -n.y;
        n = (spot.turn & 0x8000u) != 0u ? n.yx : n;
        slope = float2((spot.turn & 0x2000u) != 0u ? -n.x : n.x, (spot.turn & 0x4000u) != 0u ? n.y : -n.y);
    }
#if LIT == 2
    float3 out_of = cross(i.right.xyz, i.up.xyz);
    out_of = dot(out_of, i.place) > 0.0 ? -out_of : out_of;
#else
    float3 out_of = float3(0.0, 0.0, 1.0);
#endif
    float3 n = i.right.xyz * slope.x + i.up.xyz * slope.y + out_of * rise;
    return n / max(length(n), 1e-6);
}

#if SHADOWS
// Where a pixel is in `masks`, but for the part of a lamp, and 1 / the size.
static float2 masked;
static float2 masks_inverse;

/// How much of a light reaches a pixel. `shadow` says where its part of `masks` is: 0 for none, else how much farther right
/// and down it is than the view, 15 bits each from -16384 on.
float reaches(uint shadow)
{
    if (shadow == 0u)
    {
        return 1.0;
    }
    float2 off = float2(float(shadow & 0x7FFFu), float((shadow >> 15u) & 0x7FFFu)) - 16384.0;
    return masks.SampleLevel(image_sampler, (masked + off) * masks_inverse, 0.0);
}
#endif

/// What a lamp gives to a surface at `place`: `Lamp` in `scene/lamps.rs`.
float3 of_lamp(uint at, uint mask, float3 place, float3 normal)
{
    float4 color = asfloat(rows[at + 1u]);
#if LIT == 1
    if ((rows[at + 1u].w & mask) == 0u)
    {
        return 0.0;
    }
#endif
    float4 position = asfloat(rows[at]);
    float4 axis = asfloat(rows[at + 2u]);
    float3 to = position.xyz - place;
    float square = dot(to, to);
    float3 l = to / sqrt(max(square, 1e-12));
#if LIT == 1
    // Reach and cone are measured in the plane.
    float flat = dot(to.xy, to.xy);
    float cone = saturate(dot(axis.xy, to.xy / sqrt(max(flat, 1e-12))) + axis.w);
#else
    float flat = square;
    float cone = saturate(dot(axis.xyz, l) + axis.w);
#endif
    float part = flat * position.w;
    float window = saturate(1.0 - part * part);
    float much = window * window * cone * cone / max(square, 1e-8) * max(dot(normal, l), 0.0);
#if SHADOWS
    if (much <= 0.0)
    {
        return 0.0;
    }
    much *= reaches(rows[at + 2u].z);
#endif
    return color.rgb * much;
}

/// The light on a surface: 1 shows its color as it is with LIT 1; with LIT 2 it is what a white one sends
/// back, in scene color.
float3 light_at(Lit i, float2 pixel, float3 normal)
{
#if FLAT
    uint2 grid = uint2(i.grid.x & 0xFFFFu, i.grid.x >> 16u) + 1u;
    uint three = uint(to_whole(i.up.w));
    uint suns = (three >> 1u) & 31u;
    bool any_lamp = (three & 1u) != 0u;
    uint mask = i.grid.y;
    uint4 lists = i.lists;
    float2 tiles = i.tiles.xy;
    float4 how = i.how;
#else
    uint head = layer[0].lights;
    uint mask = layer[0].light_layers;
    float2 tiles = float2(asfloat(rows[head]).w, asfloat(rows[head + 1u]).w);
    float4 how = asfloat(rows[head + 3u]);
    uint4 grid = rows[head + 4u];
    uint4 lists = rows[head + 5u];
    bool any_lamp = grid.x != 0u;
#endif
#if LIT == 1
#if !FLAT
    uint suns = grid.w;
#endif
    float3 place = float3(how.xy + how.zw * pixel, 0.0);
#if SHADOWS
    masked = pixel * i.everywhere.w;
    masks_inverse = i.tiles.zw;
#endif
#if FLAT
    float3 light = i.everywhere.rgb;
#else
    float3 light = layer[0].everywhere.rgb;
#endif
    for (uint n = 0u; n < suns; n++)
    {
        uint at = lists.z + 3u * n;
        if ((rows[at + 1u].w & mask) != 0u)
        {
            float much = max(dot(normal, asfloat(rows[at]).xyz), 0.0);
#if SHADOWS
            if (much > 0.0)
            {
                much *= reaches(rows[at + 2u].z);
            }
#endif
            light += asfloat(rows[at + 1u]).rgb * much;
        }
    }
    // The pixel of the view that a pixel of a pixel-perfect picture is in. After the loop: made before it, it is one more
    // value that the loop has to keep, and tile maps were 3 to 5 % dearer (GTX 650, DECISIONS.md #221).
#if FLAT
    float2 of_view = (pixel - asfloat(i.grid.zw)) * float(three >> 6u);
#else
    float2 of_view = layer[0].size.x > 0.0 ? (pixel - layer[0].picture.zw) / layer[0].picture.xy : pixel;
#endif
    uint across = 0u;
#else
    float3 place = i.place;
    static const float INVERSE_PI = 0.318309886;
    float up = dot(normal, asfloat(rows[head + 8u]).xyz);
    float3 light = lerp(asfloat(rows[head + 10u]).rgb, asfloat(rows[head + 9u]).rgb, up * 0.5 + 0.5);
    light += asfloat(rows[head + 7u]).rgb
        * (max(dot(normal, asfloat(rows[head + 6u]).xyz), 0.0) * INVERSE_PI);
    float2 of_view = pixel;
    float depth = -place.z;
    float along = asfloat(rows[head + 2u]).w > 0.5 ? log2(max(depth, 1e-20)) : depth;
    uint slice = uint(to_whole(clamp(floor(along * how.x + how.y), 0.0, float(max(grid.z, 1u) - 1u))));
    uint across = grid.y * slice;
#endif
    if (!any_lamp)
    {
        return light;
    }
    uint2 tile = min(uint2(to_whole(floor(max(of_view, 0.0) * tiles))), grid.xy - 1u);
    uint cluster = tile.x + grid.x * (tile.y + across);
    uint4 two = rows[lists.x + (cluster >> 1u)];
    uint2 entry = (cluster & 1u) != 0u ? two.zw : two.xy;
    uint count = min(entry.y, 255u);
    float3 lamps = 0.0;
    for (uint n = 0u; n < count; n++)
    {
        // 16 bits each.
        uint number = entry.x + n;
        uint4 eight = rows[lists.y + (number >> 3u)];
        uint2 four = (number & 4u) != 0u ? eight.zw : eight.xy;
        uint both = (number & 2u) != 0u ? four.y : four.x;
        uint lamp = (both >> (16u * (number & 1u))) & 0xFFFFu;
        lamps += of_lamp(lists.w + 3u * lamp, mask, place, normal);
    }
#if LIT == 2
    lamps *= INVERSE_PI;
#endif
    return light + lamps;
}

/// `blended` in the light: `color` is premultiplied, `pixel` the position on the screen.
public float4 blended_in_light(uint flags, float4 color, float luminance, Lit i, float2 pixel, Spot spot)
{
    if ((flags & FLAG_UNLIT) != 0u)
    {
        return blended(flags, color, luminance);
    }
#if FLAT
    // Holes: nothing is there that could be lit, and it does not shine either.
    if (all(color == 0.0))
    {
        return blended(flags, color, 1.0);
    }
#endif
    float3 light = light_at(i, pixel, normal_of(i, flags, spot));
#if LIT == 1
    light *= luminance;
#endif
    float3 rgb = color.rgb * light;
    if (i.right.w > 0.0)
    {
        float3 own = (flags & FLAG_EMISSION_MAP) != 0u ? of_map(emission_map, spot).rgb * color.a : color.rgb;
        rgb += own * (i.right.w * luminance);
    }
    return blended(flags, float4(rgb, color.a), 1.0);
}
#endif
