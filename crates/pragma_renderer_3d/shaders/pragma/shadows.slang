/// The shadows of a view (DECISIONS.md #170): how much of the light of the sun and of the lamps gets to a
/// point, by the tiles of the shadow atlas. For `pragma.shading` and `pragma.lights`, which do all of it.
///
/// All shadow maps have reversed depth: 0 is nothing, and what is nearer to the light is larger.
module pragma_shadows;

import pragma.draw3d;
import pragma.numbers;
import pragma.scene3d;
import pragma.view;

#ifndef TIER_LOW
#define TIER_LOW 0
#endif

[[vk::binding(6, 1)]] Texture2D<float> shadow_atlas;
// Lit where the reference is at least as near to the light as what is stored.
[[vk::binding(7, 1)]] SamplerComparisonState shadow_sampler;
// The tables of the view. Not in the frame's storage buffer: a pixel reads them for each cascade and lamp.
struct ShadowTable
{
    float4 rows[529];
};
[[vk::binding(9, 1)]] ConstantBuffer<ShadowTable> shadow_table;

// `Shadows::write_table` writes them: a head, four rows for each of four cascades, and eight for
// each lamp: where it is, how it is turned, and its tiles; for a spot light one tile and three more rows.
static const uint LAMPS = 17u;
static const uint LAMP_ROWS = 8u;

// In the first number of the table, on top of how many cascades there are.
static const float WIDE_LAMPS = 8.0;

/// Whether anything in the view may be in shadow.
public bool has_shadows()
{
    return asuint(scene.light_illuminance.w) != 0u;
}

// The part of the light at a place of a tile, 0 to 1 in x and y. `rect` has the tile's corner and size in
// the atlas, `texel` is the size of a texel there.
float tile_light(float4 rect, float2 at, float depth, float texel)
{
    // A tile that is empty has no place.
    if (rect.z <= 0.0)
    {
        return 1.0;
    }
    return atlas_light(rect.xy, rect.xy + rect.z, rect.xy + at * rect.z, depth, texel);
}

// The same for a place in the atlas and the corners of its tile.
float atlas_light(float2 low, float2 high, float2 uv, float depth, float texel)
{
    // Never a texel of another tile.
#if TIER_LOW
    float2 inside = float2(0.5 * texel);
    uv = clamp(uv, low + inside, high - inside);
    return shadow_atlas.SampleCmpLevelZero(shadow_sampler, uv, depth);
#else
    // Four bilinear comparisons, half a texel out each: the tent over 3 by 3 texels.
    float2 inside = float2(texel);
    uv = clamp(uv, low + inside, high - inside);
    float h = 0.5 * texel;
    float sum = shadow_atlas.SampleCmpLevelZero(shadow_sampler, uv + float2(-h, -h), depth);
    sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, uv + float2(h, -h), depth);
    sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, uv + float2(-h, h), depth);
    sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, uv + float2(h, h), depth);
    return sum * 0.25;
#endif
}

#if !TIER_LOW
// The same for a lamp whose texels are larger than a pixel, where the steps of the map are seen (DECISIONS.md #235).
// Four more reads farther out, and only where the first ones do not agree: at an edge. What they add goes to
// nothing where all of those are lit or none is, so there is no line, and the middle of a thin shadow stays dark.
float wide_light(float2 low, float2 high, float2 uv, float depth, float texel)
{
    float light = atlas_light(low, high, uv, depth, texel);
    float edge = 4.0 * light * (1.0 - light);
    if (edge > 0.0)
    {
        low += 0.5 * texel;
        high -= 0.5 * texel;
        float far = 1.75 * texel;
        float sum = shadow_atlas.SampleCmpLevelZero(shadow_sampler, clamp(uv + float2(-far, 0.0), low, high), depth);
        sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, clamp(uv + float2(far, 0.0), low, high), depth);
        sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, clamp(uv + float2(0.0, -far), low, high), depth);
        sum += shadow_atlas.SampleCmpLevelZero(shadow_sampler, clamp(uv + float2(0.0, far), low, high), depth);
        light = lerp(light, sum * 0.25, 0.6 * edge);
    }
    return light;
}
#endif

// How far a point is moved for each world unit of a texel: along the normal the more the flatter the light
// comes in, and a little towards the light.
float3 shadow_offset(float4 head, float3 normal, float3 to_light)
{
    float cosine = saturate(dot(normal, to_light));
    return normal * (head.z * sqrt(1.0 - cosine * cosine)) + to_light * head.w;
}

/// The part of the sun's light that arrives at a camera-relative point with a normalized normal, or with
/// none of (0, 0, 0). Only where `has_shadows`. `cascade` is the number of the nearest cascade that has it,
/// or 4.
public float sun_shadow_at(float3 position, float3 normal, float3 to_sun, out uint cascade)
{
    float4 head = shadow_table.rows[0];
    uint count = uint(to_whole(head.x)) & 7u;
    float3 offset = shadow_offset(head, normal, to_sun);
    float light = 0.0;
    float left = 1.0;
    cascade = 4u;
    for (uint c = 0u; c < count; ++c)
    {
        uint row = 1u + 4u * c;
        float4 rect = shadow_table.rows[row + 3u];
        float4 p = float4(position + offset * rect.w, 1.0);
        float4 x = shadow_table.rows[row];
        float4 y = shadow_table.rows[row + 1u];
        float2 at = float2(dot(x, p), dot(y, p));
        float edge = max(abs(at.x), abs(at.y));
        float4 z = shadow_table.rows[row + 2u];
        float depth = dot(z, p);
        // What is behind the volume of the cascade is not in it, however near to its middle.
        if (edge < 1.0 && depth > 0.0)
        {
            cascade = min(cascade, c);
            float part = tile_light(rect, float2(at.x, -at.y) * 0.5 + 0.5, depth, head.y);
            // How far it is to the end, as a part of half the width of the cascade.
            float rest = min(1.0 - edge, depth * sqrt(dot(x.xyz, x.xyz) / dot(z.xyz, z.xyz)));
            // The next cascade takes over in the last tenth, and nothing after the last one.
            float share = left * saturate(rest * 10.0);
            light += part * share;
            left -= share;
            if (left <= 0.001)
            {
                break;
            }
        }
    }
    return light + left;
}

/// What all lamps have in common, for `lamp_shadow`: read it once for a pixel. All 0 in a view without shadows.
public float4 lamp_shadow_head()
{
    return has_shadows() ? shadow_table.rows[0] : float4(0.0);
}

/// The part of the light of a lamp that arrives at a camera-relative point; `number` is that of
/// `LightData`, `head` is from `lamp_shadow_head`.
public float lamp_shadow(float4 head, uint number, float3 position, float3 normal, float3 to_light)
{
    if (number == 0u || !has_shadows())
    {
        return 1.0;
    }
    uint row = LAMPS + LAMP_ROWS * (number - 1u);
    // Where the lamp is, and how strong its shadow is: less than 0 for a point light.
    float4 place = shadow_table.rows[row];
    if (place.w == 0.0)
    {
        return 1.0;
    }
    // The turn into the axes of the lamp, a quaternion whose w is not negative; the size of a texel in 1 m.
    float4 turn = shadow_table.rows[row + 1u];
    float3 v = position - place.xyz;
    float across = turn.w * length(v);
    v += shadow_offset(head, normal, to_light) * across;
    float2 low;
    float2 high;
    float2 uv;
    float depth;
    if (place.w > 0.0)
    {
        // A spot light: `spot_rows` in `shadow_fit.rs`. Right and down of the middle of its tile, and how far
        // ahead as a multiple of the near plane. It has no more than one tile, and no light beside it.
        float4 x = shadow_table.rows[row + 3u];
        float4 y = shadow_table.rows[row + 4u];
        float4 z = shadow_table.rows[row + 5u];
        depth = 1.0 / max(dot(z.xyz, v), 1.0e-6);
        float2 middle = float2(x.w, y.w);
        float2 beside = float2(dot(x.xyz, v), dot(y.xyz, v)) * depth;
        if (depth >= 1.0 || max(abs(beside.x), abs(beside.y)) > z.w || z.w <= 0.0)
        {
            return 1.0;
        }
        uv = middle + beside;
        low = middle - z.w;
        high = middle + z.w;
    }
    else
    {
        float3 t = 2.0 * cross(turn.xyz, v);
        float3 q = v + sqrt(saturate(1.0 - dot(turn.xyz, turn.xyz))) * t + cross(turn.xyz, t);
        uint face = 0u;
        float ahead;
        float2 at;
        // As `face` in `shadow_fit.rs`.
        float3 a = abs(q);
        if (a.z >= a.x && a.z >= a.y)
        {
            face = q.z < 0.0 ? 0u : 1u;
            ahead = a.z;
            at = float2(q.z < 0.0 ? q.x : -q.x, q.y);
        }
        else if (a.x >= a.y)
        {
            face = q.x > 0.0 ? 2u : 3u;
            ahead = a.x;
            at = float2(q.x > 0.0 ? q.z : -q.z, q.y);
        }
        else
        {
            face = q.y > 0.0 ? 4u : 5u;
            ahead = a.y;
            at = float2(q.x, q.y > 0.0 ? q.z : -q.z);
        }
        // The last number is the near plane.
        float4 rect = shadow_table.rows[row + 2u + face];
        if (ahead <= rect.w || rect.z <= 0.0)
        {
            return 1.0;
        }
        // The scale of the projection, from the size of a texel and how many there are.
        at *= 2.0 * head.y / (turn.w * rect.z * ahead);
        uv = rect.xy + (float2(at.x, -at.y) * 0.5 + 0.5) * rect.z;
        low = rect.xy;
        high = rect.xy + rect.z;
        depth = rect.w / ahead;
    }
    float light;
#if !TIER_LOW
    // A texel of the map against a pixel, both in metres.
    float away = view.projection[3].w > 0.5 ? 1.0 : length(position);
    if (head.x >= WIDE_LAMPS && across * view.projection[1].y * view.viewport.w * 0.5 > away)
    {
        light = wide_light(low, high, uv, depth, head.y);
    }
    else
#endif
    {
        light = atlas_light(low, high, uv, depth, head.y);
    }
    return lerp(1.0, light, abs(place.w));
}
