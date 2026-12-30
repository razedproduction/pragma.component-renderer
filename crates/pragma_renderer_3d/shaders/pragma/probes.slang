/// The light that reflection probes caught near a point (DECISIONS.md #199), and the patterns of spot lights
/// (#200). Only in shaders that were compiled with PATTERNS, which comes with SURROUNDINGS; the probes only in those
/// with PROBES as well, as an array of cube maps is not for every device. For `pragma.shading` and `pragma.lights`,
/// which do all of it.
///
/// Everything is in nits: multiply it by `view.pre_exposure`.
module pragma_probes;

import pragma.draw3d;
import pragma.numbers;
import pragma.scene3d;
import pragma.surroundings;
import pragma.view;

#ifndef PROBES
#define PROBES 0
#endif

struct Probe
{
    // Where it is, camera-relative, and how much it counts.
    float4 place;
    // Half of its box, and how far inside it begins to go over into what is around it.
    float4 box;
    // The turn from the world into its axes, as a quaternion.
    float4 turn;
    // The layer that it shows, the one before it, how much of the first, and 1 if its box bends reflections.
    float4 layers;
};

// `ProbeTable` in `probes.rs` is the Rust side: of the view.
struct ProbeTable
{
    // Whether the scene has surroundings, how much of them there is where no probe is, the level of the roughest
    // reflection of a probe, and the texels on an edge of a pattern.
    float4 head;
    Probe probes[32];
};

// `PROBE_LIGHT_SIZE` in `inputs.rs`: `SurroundingsLight` for each layer, 16 rows apart.
struct ProbeLight
{
    float4 rows[528];
};

#if PROBES
[[vk::binding(14, 1)]] TextureCubeArray<float4> probe_maps;
// A uniform buffer, as each pixel reads seven rows: from a storage buffer that took a third of all the time that
// probes cost on a GTX 650.
[[vk::binding(17, 1)]] ConstantBuffer<ProbeLight> probe_light;
#endif
[[vk::binding(15, 1)]] Texture2DArray<float4> light_patterns;
[[vk::binding(16, 1)]] ConstantBuffer<ProbeTable> probe_table;

/// Whether the scene has surroundings: without them their map is black.
public bool has_surroundings()
{
    return probe_table.head.x > 0.5;
}

/// How much of the light around the scene there is where no probe is.
public float outside_share()
{
    return probe_table.head.y;
}

/// The probes that may reach a pixel: those of its cluster, the smallest first.
public struct ProbesHere
{
    internal uint first;
    internal uint count;
};

#if PROBES
/// The probes at the camera-relative `position`, which is seen at `pixel`.
public ProbesHere probes_at(float3 position, float2 pixel)
{
    ProbesHere here;
    here.first = 0u;
    here.count = 0u;
    uint3 grid = scene.light_grid.xyz;
    if (grid.x != 0u)
    {
        // As `lights_at` of `pragma.lights`.
        float depth = dot(position, scene.light_forward.xyz);
        float along = scene.light_forward.w > 0.5 ? log2(max(depth, 1e-20)) : depth;
        float slice = clamp(floor(along * scene.light_tiles.z + scene.light_tiles.w), 0.0,
            float(grid.z - 1u));
        uint2 tile = min(uint2(to_whole(floor(pixel * scene.light_tiles.xy))), grid.xy - 1u);
        uint2 entry = frame_words(
            scene.light_lists.x + tile.x + grid.x * (tile.y + grid.y * uint(to_whole(slice))));
        // After the lights.
        here.first = entry.x + (entry.y & 255u);
        here.count = entry.y >> 8u & 255u;
    }
    return here;
}

Probe probe_of(ProbesHere here, uint i)
{
    uint at = here.first + i;
    uint2 four = frame_words(scene.light_lists.y + (at >> 2u));
    uint two = (at & 2u) != 0u ? four.y : four.x;
    uint number = (at & 1u) != 0u ? two >> 16u : two & 0xffffu;
    return probe_table.probes[min(number, 31u)];
}

float3 into(Probe p, float3 v)
{
    float3 t = 2.0 * cross(p.turn.xyz, v);
    return v + p.turn.w * t + cross(p.turn.xyz, t);
}

// How much of a point in its axes is the probe's.
float share_of(Probe p, float3 at)
{
    float3 inside = p.box.xyz - abs(at);
    float part = saturate(min(min(inside.x, inside.y), inside.z) / max(p.box.w, 1e-3));
    return part * part * (3.0 - 2.0 * part) * p.place.w;
}

/// The radiance that a layer has from a direction, blurred as a surface of this roughness mirrors it: the only place
/// that knows how the maps are kept. `Maps` in `probes.rs` makes them.
float3 light_from(float3 d, float roughness, float layer)
{
    return probe_maps.SampleLevel(surroundings_sampler, float4(d, layer), roughness * probe_table.head.z).rgb;
}

float3 mirrored_in(Probe p, float3 at, float3 direction, float roughness)
{
    if (p.layers.w > 0.5)
    {
        // Where the ray leaves the box, as seen from the probe.
        float3 way = select(abs(direction) < 1e-6, 1e-6, direction);
        float3 ends = max((p.box.xyz - at) / way, (-p.box.xyz - at) / way);
        direction = at + direction * max(min(min(ends.x, ends.y), ends.z), 0.0);
        // A point at the probe itself on a side of the box.
        direction.y += 1e-6;
    }
    float3 light = light_from(direction, roughness, p.layers.x);
    if (p.layers.z < 1.0)
    {
        float3 before = light_from(direction, roughness, p.layers.y);
        light = lerp(before, light, p.layers.z);
    }
    return light;
}

// As `surroundings_around`.
float3 around_in(float layer, float3 n)
{
    uint row = uint(to_whole(layer)) * 16u;
    float4 one = float4(n, 1.0);
    float4 two = float4(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
    float3 light = float3(dot(probe_light.rows[row], one), dot(probe_light.rows[row + 1u], one),
        dot(probe_light.rows[row + 2u], one));
    light += float3(dot(probe_light.rows[row + 3u], two), dot(probe_light.rows[row + 4u], two),
        dot(probe_light.rows[row + 5u], two));
    light += probe_light.rows[row + 6u].rgb * (n.x * n.x - n.y * n.y);
    return max(light, 0.0);
}

/// What the probes have of the light at a point: the mean radiance around `normal`, weighted by the cosine, and
/// the radiance from `direction`, blurred as a surface of this roughness mirrors it. Both in the part of the point
/// that is theirs; returns what is left for the light around the scene.
public float light_of_probes(ProbesHere here, float3 position, float3 normal, float3 direction, float roughness,
    out float3 around, out float3 mirrored)
{
    around = float3(0.0);
    mirrored = float3(0.0);
    float rest = 1.0;
    for (uint i = 0u; i < here.count; ++i)
    {
        Probe p = probe_of(here, i);
        float3 at = into(p, position - p.place.xyz);
        float share = share_of(p, at) * rest;
        if (share > 0.0)
        {
            float3 n = into(p, normal);
            float3 light = around_in(p.layers.x, n);
            if (p.layers.z < 1.0)
            {
                light = lerp(around_in(p.layers.y, n), light, p.layers.z);
            }
            around += light * share;
            mirrored += mirrored_in(p, at, into(p, direction), roughness) * share;
            rest -= share;
            if (rest < 0.002)
            {
                return 0.0;
            }
        }
    }
    return rest;
}

/// The radiance alone.
public float mirrored_by_probes(ProbesHere here, float3 position, float3 direction, float roughness,
    out float3 mirrored)
{
    mirrored = float3(0.0);
    float rest = 1.0;
    for (uint i = 0u; i < here.count; ++i)
    {
        Probe p = probe_of(here, i);
        float3 at = into(p, position - p.place.xyz);
        float share = share_of(p, at) * rest;
        if (share > 0.0)
        {
            mirrored += mirrored_in(p, at, into(p, direction), roughness) * share;
            rest -= share;
            if (rest < 0.002)
            {
                return 0.0;
            }
        }
    }
    return rest;
}

#else
// Without probes all the light is that around the scene.
public ProbesHere probes_at(float3 position, float2 pixel)
{
    ProbesHere here;
    here.first = 0u;
    here.count = 0u;
    return here;
}

public float light_of_probes(ProbesHere here, float3 position, float3 normal, float3 direction, float roughness,
    out float3 around, out float3 mirrored)
{
    around = float3(0.0);
    mirrored = float3(0.0);
    return 1.0;
}

public float mirrored_by_probes(ProbesHere here, float3 position, float3 direction, float roughness,
    out float3 mirrored)
{
    mirrored = float3(0.0);
    return 1.0;
}
#endif

/// How much of its light a spot light with a pattern sends to the camera-relative `position`, which is in the
/// normalized direction `from` away from it, `distance` metres.
public float3 pattern_light(LightPattern pattern, float3 position, float3 from, float distance)
{
    float ahead = max(dot(from, pattern.ahead), 1e-4);
    float2 at = float2(dot(from, pattern.right), -dot(from, pattern.up)) / ahead;
    // A pixel at the point against a texel there: without derivatives, which end at the edges of lights.
    float across = view.projection[3][3] == 1.0 ? 1.0 : length(position);
    float pixel = 2.0 * across / (view.projection[1][1] * view.used.y * view.viewport.w);
    float texel = 2.0 * distance * ahead / (length(pattern.right) * probe_table.head.w);
    float level = log2(max(pixel / max(texel, 1e-9), 1.0));
    return light_patterns.SampleLevel(surroundings_sampler, float3(at * 0.5 + 0.5, float(pattern.layer)), level).rgb;
}
