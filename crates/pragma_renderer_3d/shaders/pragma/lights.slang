/// The light that reaches a surface and what it reflects: the built-in material's model, the loop
/// over the point and spot lights of a pixel, and those lights one by one.
///
/// All light is in scene units: times `view.pre_exposure` (DECISIONS.md #111).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_lights;

import pragma.draw3d;
import pragma.numbers;
import pragma.scene3d;
import pragma.view;

// The quality tier `Low` (DECISIONS.md #128): a definition for the whole root. Without it, `Medium`.
#ifndef TIER_LOW
#define TIER_LOW 0
#endif

// The tier `High` (DECISIONS.md #198), which comes with SURROUNDINGS. LAYERS comes with it, for materials with
// a coat, sheen or grooves: the others do not have them in their shader.
#ifndef TIER_HIGH
#define TIER_HIGH 0
#endif
#ifndef LAYERS
#define LAYERS 0
#endif

// PROBES comes with SURROUNDINGS, for scenes with reflection probes (DECISIONS.md #199). PATTERNS as well, for those
// with patterns in front of spot lights (#200): `High` has it, and PROBES.
#ifndef PROBES
#define PROBES 0
#endif
#ifndef PATTERNS
#define PATTERNS (TIER_HIGH || PROBES)
#endif
#if PATTERNS
import pragma.probes;
#endif

// Shadows (DECISIONS.md #170): another definition for the whole root.
#ifndef SHADOWS
#define SHADOWS 0
#endif
#if SHADOWS
import pragma.shadows;
#endif

// The light of an environment (DECISIONS.md #172), which comes with SHADOWS.
#ifndef SURROUNDINGS
#define SURROUNDINGS 0
#endif
#if SURROUNDINGS
import pragma.surroundings;
#endif

static const float PI = 3.14159265;

/// A point of a surface, ready to be lit.
public struct Surface
{
    /// Camera-relative.
    public float3 position;
    /// Normalized, as all directions here.
    public float3 normal;
    /// Towards the camera.
    public float3 view;
    /// The color of the diffuse reflection.
    public float3 diffuse;
    /// The reflectance seen straight on.
    public float3 f0;
    /// Perceptual roughness.
    public float roughness;
#if SHADOWS
    /// The normal of the geometry, not of a normal map: shadows go by it. `lit_surface` takes `normal`.
    public float3 shadow_normal;
#endif
#if TIER_HIGH
    /// What it mirrors of light from everywhere (`surroundings_reflectance`), and how much more it does as the
    /// light that its bumps catch comes out again.
    public float2 share;
    public float3 energy;
#endif
#if LAYERS
    /// What lies on it.
    public SurfaceLayers layers;
#endif
};

#if LAYERS
/// What lies on a surface or changes the shape of its highlights.
public struct SurfaceLayers
{
    /// How much of the surface the coat covers, and its perceptual roughness.
    public float coat;
    public float coat_roughness;
    /// The color of the sheen, black without, and its roughness.
    public float3 sheen;
    public float sheen_roughness;
    /// How long highlights are, 0 to 1, along the normalized `tangent`; `bitangent` is across.
    public float anisotropy;
    public float3 tangent;
    public float3 bitangent;
    /// For `with_layers`: the part of the light that the coat keeps from the surface, that of the sheen from
    /// everywhere, and what is left for the surface below both.
    public float coat_share;
    public float sheen_share;
    public float below;
};

/// Puts layers on a surface.
public Surface with_layers(Surface s, SurfaceLayers layers)
{
    // The coat is smooth where the surface has the bumps of a map.
    float coat_ndv = saturate(dot(s.shadow_normal, s.view));
    float2 coat = surroundings_reflectance(coat_ndv, layers.coat_roughness);
    layers.coat_share = layers.coat * (0.04 * coat.x + coat.y);
    layers.sheen_share = sheen_reflectance(saturate(dot(s.normal, s.view)), layers.sheen_roughness);
    float covered = max(max(layers.sheen.r, layers.sheen.g), layers.sheen.b) * layers.sheen_share;
    layers.below = (1.0 - layers.coat_share) * (1.0 - covered);
    s.layers = layers;
    return s;
}
#endif

/// The surface at the camera-relative `position` with the normalized `normal` and a material.
public Surface lit_surface(float3 position, float3 normal, Material m)
{
    Surface s;
    s.position = position;
    s.normal = normal;
    s.view = normalize(-position);
    s.diffuse = m.base_color.rgb * (1.0 - m.metallic);
    s.f0 = lerp(float3(0.04), m.base_color.rgb, m.metallic);
    s.roughness = m.roughness;
#if SHADOWS
    s.shadow_normal = normal;
#endif
#if TIER_HIGH
    s.share = surroundings_reflectance(saturate(dot(normal, s.view)), s.roughness);
    s.energy = 1.0 + s.f0 * (1.0 / max(s.share.x + s.share.y, 1e-3) - 1.0);
#endif
#if LAYERS
    SurfaceLayers none;
    none.coat = 0.0;
    none.coat_roughness = 1.0;
    none.sheen = float3(0.0);
    none.sheen_roughness = 1.0;
    none.anisotropy = 0.0;
    none.tangent = float3(0.0);
    none.bitangent = float3(0.0);
    none.coat_share = 0.0;
    none.sheen_share = 0.0;
    none.below = 1.0;
    s.layers = none;
#endif
    return s;
}

#if LAYERS
// The height-correlated visibility of Smith, for a highlight that is as long as it is wide.
float smith(float ndl, float ndv, float a2)
{
    return 0.5 / max(ndl * sqrt(ndv * ndv * (1.0 - a2) + a2) + ndv * sqrt(ndl * ndl * (1.0 - a2) + a2), 1e-7);
}

// Of a light of 1 lux that comes from `l`: what the coat sends to the camera, and the sheen.
float3 layer_light(Surface s, float3 l, float3 h, float vdh, float ndl, float ndv, float ndh)
{
    float3 light = float3(0.0);
    if (s.layers.coat > 0.0)
    {
        float cndl = max(dot(s.shadow_normal, l), 0.0);
        float cndv = max(dot(s.shadow_normal, s.view), 1e-4);
        float cndh = max(dot(s.shadow_normal, h), 0.0);
        float a = s.layers.coat_roughness * s.layers.coat_roughness;
        float a2 = a * a;
        float denom = cndh * cndh * (a2 - 1.0) + 1.0;
        float f = 0.04 + 0.96 * pow(max(1.0 - vdh, 0.0), 5.0);
        light = float3(s.layers.coat * f * cndl * a2 / (PI * denom * denom) * smith(cndl, cndv, a2));
    }
    if (s.layers.sheen_share > 0.0)
    {
        // Fibres (Estevez and Kulla 2017), with the visibility of Neubelt and Pettineo.
        float power = 1.0 / (s.layers.sheen_roughness * s.layers.sheen_roughness);
        float d = (2.0 + power) * pow(max(1.0 - ndh * ndh, 1e-6), 0.5 * power) / (2.0 * PI);
        float vis = 0.25 / max(ndl + ndv - ndl * ndv, 1e-4);
        light += s.layers.sheen * (d * vis * ndl * (1.0 - s.layers.coat_share));
    }
    return light;
}
#endif

/// What the surface sends to the camera, in scene units, of a light in the direction `l` that would give
/// `illuminance` lux to a surface that faces it.
public float3 direct_light(Surface s, float3 l, float3 illuminance)
{
#if TIER_LOW
    // The distribution of `Medium`, and a line of the roughness instead of its visibility and Fresnel terms,
    // after Karis: close to both but at grazing angles, where this mirrors less (DECISIONS.md #136).
    float3 h = normalize(l + s.view);
    float ndl = max(dot(s.normal, l), 0.0);
    float ndh = max(dot(s.normal, h), 0.0);
    float a = s.roughness * s.roughness;
    float a2 = a * a;
    float denom = ndh * ndh * (a2 - 1.0) + 1.0;
    float mirrored = a2 * (0.25 * s.roughness + 0.25) / (PI * denom * denom);
    return (s.diffuse * (1.0 / PI) + s.f0 * mirrored) * illuminance * ndl;
#else
    float a = s.roughness * s.roughness;
    float3 h = normalize(l + s.view);
    float ndl = max(dot(s.normal, l), 0.0);
    float ndv = max(dot(s.normal, s.view), 1e-4);
    float ndh = max(dot(s.normal, h), 0.0);
    float vdh = max(dot(s.view, h), 0.0);
    float a2 = a * a;
    float denom = ndh * ndh * (a2 - 1.0) + 1.0;
    float d = a2 / (PI * denom * denom);
#if LAYERS
    float vis;
    if (s.layers.anisotropy > 0.0)
    {
        // Longer along the grooves (Burley 2012), as glTF's KHR_materials_anisotropy.
        float3 t = s.layers.tangent;
        float3 b = s.layers.bitangent;
        float along = lerp(a, 1.0, s.layers.anisotropy * s.layers.anisotropy);
        float both = along * a;
        float3 stretched = float3(a * dot(t, h), along * dot(b, h), both * ndh);
        float w = both / max(dot(stretched, stretched), 1e-12);
        d = both * w * w / PI;
        float to_view = ndl * length(float3(along * dot(t, s.view), a * dot(b, s.view), ndv));
        float to_light = ndv * length(float3(along * dot(t, l), a * dot(b, l), ndl));
        vis = 0.5 / max(to_view + to_light, 1e-7);
    }
    else
    {
        vis = smith(ndl, ndv, a2);
    }
#elif SURROUNDINGS
    // Shadowing and masking by the same bumps (Heitz 2014), as in the table for the surroundings.
    float vis = 0.5 / max(ndl * sqrt(ndv * ndv * (1.0 - a2) + a2)
        + ndv * sqrt(ndl * ndl * (1.0 - a2) + a2), 1e-7);
#if PATTERNS && !TIER_HIGH
    // Without surroundings as without this shader: a probe or a pattern changes no other light.
    if (!has_surroundings())
    {
        float k = a * 0.5;
        vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
    }
#endif
#else
    float k = a * 0.5;
    float vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
#endif
    // Rounding makes the cosine a little larger than 1 where the light comes from the camera.
    float3 f = s.f0 + (1.0 - s.f0) * pow(max(1.0 - vdh, 0.0), 5.0);
#if LAYERS
    float3 below = (s.diffuse / PI + d * vis * f * s.energy) * (ndl * s.layers.below);
    return (below + layer_light(s, l, h, vdh, ndl, ndv, ndh)) * illuminance;
#elif TIER_HIGH
    return (s.diffuse / PI + d * vis * f * s.energy) * illuminance * ndl;
#else
    return (s.diffuse / PI + d * vis * f) * illuminance * ndl;
#endif
#endif
}

/// The point and spot lights that may reach a pixel: those of its cluster (DECISIONS.md #87).
public struct LocalLights
{
    /// How many there are.
    public uint count;
    // Camera-relative.
    internal float3 position;
    // The place of their numbers, and the cell that was used last with its place in the view.
    internal uint first;
    internal uint row;
    internal CellPlace cell;
    // For lamps that nobody sees, `faint_lamps`: what a lux gives of all that may be left out, as diffuse light and
    // as a highlight; the square of the roughness less 1; and the part that is left of it.
    internal float4 faint;
    // What a highlight has more where every surface mirrors: where the light goes on nearly as it came.
    internal float flat;
    internal float3 facing;
    internal float3 view;
    internal float3 mirrored;
#if SHADOWS
    internal float3 normal;
    internal float4 shadow_head;
    // The number of the shadow of the lamp that `lamp_for` was asked for last, if its light arrives; else 0.
    internal uint shadow;
#endif
};

/// One of them, as a point sees it.
public struct LocalLight
{
    /// Towards the light.
    public float3 direction;
    /// The illuminance of a surface that faces the light, in lux; 0 out of its reach.
    public float3 illuminance;
};

/// The lights at the camera-relative `position`, which is seen at `pixel`: the xy of `SV_Position`
/// in the view's scene targets. Shadows are a little less exact without a surface.
public LocalLights lights_at(float3 position, float2 pixel)
{
    LocalLights lights;
#if SHADOWS
    lights.normal = float3(0.0);
    lights.shadow_head = float4(0.0);
    lights.shadow = 0u;
#endif
    lights.count = 0u;
    lights.position = position;
    lights.faint = float4(0.0);
    lights.flat = 0.0;
    lights.facing = float3(0.0);
    lights.view = float3(0.0);
    lights.mirrored = float3(0.0);
    lights.first = 0u;
    lights.row = 0xffffffffu;
    lights.cell = no_cell();
    uint3 grid = scene.light_grid.xyz;
    if (grid.x != 0u)
    {
        float depth = dot(position, scene.light_forward.xyz);
        // Slices of a perspective are spread by the logarithm of the depth.
        float along = scene.light_forward.w > 0.5 ? log2(max(depth, 1e-20)) : depth;
        float slice = clamp(floor(along * scene.light_tiles.z + scene.light_tiles.w), 0.0,
            float(grid.z - 1u));
        uint2 tile = min(uint2(to_whole(floor(pixel * scene.light_tiles.xy))), grid.xy - 1u);
        uint2 entry = frame_words(
            scene.light_lists.x + tile.x + grid.x * (tile.y + grid.y * uint(to_whole(slice))));
        lights.first = entry.x;
        // The other bytes are for the counts of other things in clusters.
        lights.count = entry.y & 255u;
#if SHADOWS
        if (lights.count != 0u)
        {
            lights.shadow_head = lamp_shadow_head();
        }
#endif
    }
    return lights;
}

/// The lights at a surface.
public LocalLights lights_at(Surface s, float2 pixel)
{
    LocalLights lights = lights_at(s.position, pixel);
#if SHADOWS
    lights.normal = s.shadow_normal;
#endif
    return lights;
}

/// Whether a cluster with `count` lights has no room for more: some may be missing.
public bool cluster_is_full(uint count)
{
    return count >= scene.light_lists.w;
}

// How much of the light of all lamps of a pixel may be left out: a step of a display with 8 bits, by what the pixel
// shows without them (DECISIONS.md #234).
static const float LAMPS_UNSEEN = 1.0 / 255.0;

// Finds how faint the lamps have to be for a surface that sends `before` already. Without a known exposure, and for
// what lies on a surface, none is.
void faint_lamps(inout LocalLights lights, Surface s, float3 before)
{
#if !LAYERS
    if (lights.count == 0u || scene.shown.x <= 0.0)
    {
        return;
    }
    float3 shown = max(before, 0.0) * scene.shown.x;
    float lifted = 1.0;
    if (scene.shown.z > 0.0)
    {
        // Local exposure makes a dark place brighter, by what is around it: that may be darker than the pixel.
        float dark = max(max(shown.r, shown.g), max(shown.b, 1e-6));
        lifted = clamp(pow(dark * (1.0 / 0.72), -scene.shown.z), 1.0, 16.0);
        shown *= lifted;
    }
    // The slope of the sRGB curve, turned over: 12.92 at the dark end. A tone curve may be twice as steep.
    // Where an edge mixes
    // two of them this holds for the mixture too, as the power is less than 1.
    float3 least = max(pow(max(shown, 1e-6), float3(0.5833)) * 2.275, float3(1.0 / 12.92)) * (0.5 * LAMPS_UNSEEN);
    float3 one = scene.shown.x * lifted / least;
    float3 diffuse = s.diffuse * one * (1.0 / PI);
    float a = s.roughness * s.roughness;
    float a2 = a * a;
    float ndv = max(dot(s.normal, s.view), 1e-4);
    float3 mirrors = s.f0 * one;
    float3 flat = one - mirrors;
#if TIER_HIGH
    mirrors *= s.energy;
    flat *= s.energy;
#endif
    // No visibility is more than this.
    float peak = 0.5 * a2 / (PI * sqrt(ndv * ndv * (1.0 - a2) + a2));
    lights.faint = float4(max(max(diffuse.r, diffuse.g), diffuse.b),
        max(max(mirrors.r, mirrors.g), mirrors.b) * peak, a2 - 1.0, 1.0);
    lights.flat = max(max(flat.r, flat.g), flat.b) * peak;
    lights.facing = s.normal;
    lights.view = s.view;
    lights.mirrored = reflect(-s.view, s.normal);
#endif
}

// The slot of a light by its number in the view; its cell is in `lights` then.
uint light_item(inout LocalLights lights, uint number)
{
    uint2 item = frame_words(scene.light_grid.w + number);
    if (item.y != lights.row)
    {
        lights.row = item.y;
        lights.cell = cell_place(item.y);
    }
    return item.x;
}

/// The light `i` of `lights`, less than their count. Ask in ascending order: it is faster.
public LocalLight local_light(inout LocalLights lights, uint i)
#if SHADOWS
{
    LocalLight light = lamp_for(lights, i, float3(0.0), -1.0);
    if (lights.shadow != 0u)
    {
        light.illuminance *= shadow_of(lights, light);
    }
    return light;
}

// How much of a light arrives that has a shadow.
float shadow_of(LocalLights lights, LocalLight light)
{
    return lamp_shadow(lights.shadow_head, lights.shadow, lights.position, lights.normal, light.direction);
}

// The same without the shadow, whose number is in `lights` then: 0 for a surface that takes no light from where
// the cosine to its normal is not above `least`. What is lit from behind as well takes all.
LocalLight lamp_for(inout LocalLights lights, uint i, float3 normal, float least)
#endif
{
    // Numbers of 16 bits, four in an entry.
    uint at = lights.first + i;
    uint2 four = frame_words(scene.light_lists.y + (at >> 2u));
    uint two = (at & 2u) != 0u ? four.y : four.x;
    uint number = (at & 1u) != 0u ? two >> 16u : two & 0xffffu;
    LightData light;
    float3 to;
    // Of its shadow and its pattern.
    uint numbers;
    if (number < LAMPS_HERE)
    {
        light.position = scene.lamps[3u * number];
        light.intensity = scene.lamps[3u * number + 1u];
        light.axis = scene.lamps[3u * number + 2u];
        to = light.position.xyz - lights.position;
        numbers = asuint(light.intensity.w);
    }
    else
    {
        uint slot = light_item(lights, number);
        light = light_data(slot);
        to = from_cell(lights.cell, light.position.xyz) - lights.position;
        light.intensity.rgb *= view.pre_exposure;
        light.axis.xyz = turn_from_cell(lights.cell, light.axis.xyz);
        numbers = light_shadow(slot) | light_pattern(slot) << 16u;
    }
    float square = dot(to, to);
    LocalLight o;
    o.direction = to * rsqrt(max(square, 1e-12));
    // Nothing at the end of its reach, and no infinity where the light is.
    float part = square * light.position.w;
    float window = saturate(1.0 - part * part);
    // A point light has no axis, and 1 in w.
    float cone = saturate(dot(light.axis.xyz, o.direction) + light.axis.w);
    o.illuminance = light.intensity.rgb * (window * window * cone * cone / max(square, 1e-4));
    if (lights.faint.w > 0.0)
    {
        // The highlight is where the half vector is near the normal: half as far as the light from the mirror
        // direction, or farther.
        float near = 0.5 + 0.5 * dot(lights.mirrored, o.direction);
        float spread = max(near * lights.faint.z + 1.0, 1e-6);
        float most = max(max(o.illuminance.r, o.illuminance.g), o.illuminance.b);
        float turned = saturate(dot(lights.facing, o.direction));
        // The Fresnel term, by the angle to the half vector.
        float past = 1.0 - sqrt(saturate(0.5 + 0.5 * dot(lights.view, o.direction)));
        float past2 = past * past;
        float mirrors = lights.faint.y + lights.flat * (past2 * past2 * past);
        most *= lights.faint.x * turned + (turned > 0.0 ? mirrors / (spread * spread) : 0.0);
        // All that is left out is less than what may be: so it does not matter which ones, or that they change.
        if (most <= lights.faint.w)
        {
            lights.faint.w -= most;
            o.illuminance = float3(0.0);
#if SHADOWS
            lights.shadow = 0u;
#endif
            return o;
        }
    }
#if PATTERNS
    uint pattern = numbers >> 16u;
    if (pattern != 0u && window * cone > 0.0)
    {
        uint slot = light_item(lights, number);
        o.illuminance *= pattern_light(light_pattern(slot, pattern, lights.cell), lights.position, -o.direction,
            sqrt(square));
    }
#endif
#if SHADOWS
    uint shadow = numbers & 0xffffu;
#if SURROUNDINGS
    if (!takes_shadows())
    {
        shadow = 0u;
    }
#endif
    lights.shadow = window * cone > 0.0 && dot(normal, o.direction) > least ? shadow : 0u;
#endif
    return o;
}

/// A point or spot light, not as one point sees it: for shaders that go through the lights of a view.
public struct ViewLight
{
    /// Camera-relative.
    public float3 position;
    /// Nothing is lit beyond this distance.
    public float reach;
    /// In candela (scene units), at the brightest.
    public float3 intensity;
    /// The light in a direction `d` away from it is `saturate(dot(-d, axis.xyz) + axis.w)` squared:
    /// (0, 0, 0, 1) for a point light.
    public float4 axis;
};

/// The light `i` of those that may reach what the view shows, less than `view_light_count`.
public ViewLight view_light(uint i)
{
    uint2 item = frame_words(scene.light_grid.w + i);
    LightData light = light_data(item.x);
    CellPlace cell = cell_place(item.y);
    ViewLight o;
    o.position = from_cell(cell, light.position.xyz);
    o.reach = rsqrt(light.position.w);
    o.intensity = light.intensity.rgb * view.pre_exposure;
    o.axis = float4(turn_from_cell(cell, light.axis.xyz), light.axis.w);
    return o;
}

/// How many lights the view has.
public uint view_light_count()
{
    return scene.light_lists.z;
}

// The part of a pixel's light that may be wrong because the shadows of faint lamps were not looked up, all of them
// together. An eighth of the least step that a screen with 8 bits shows, which is some 0.9 % of the light at the
// bright end of sRGB and more below it. So what is shown is the same but for its rounding (DECISIONS.md #219).
static const float SHADOWS_UNSEEN = 1.0 / 1024.0;

/// What the surface sends to the camera of all point and spot lights, in scene units.
public float3 local_lights(Surface s, float2 pixel)
{
    return local_lights(s, pixel, float3(0.0));
}

/// The same for a surface that sends `before` already, of all else that lights it: it is not in the result. Next
/// to it a lamp may be so faint that nobody sees whether its light arrives. Then its shadow is not looked up.
public float3 local_lights(Surface s, float2 pixel, float3 before)
{
    LocalLights lights = lights_at(s, pixel);
    faint_lamps(lights, s, before);
    float3 color = float3(0.0);
#if SHADOWS
    // The light of the lamps whose shadows were not looked up.
    float3 unsure = float3(0.0);
#endif
    for (uint i = 0u; i < lights.count; ++i)
    {
#if SHADOWS
        // `direct_light` has nothing for a surface that is turned away.
        LocalLight light = lamp_for(lights, i, s.normal, 0.0);
        float3 more = direct_light(s, light.direction, light.illuminance);
        if (lights.shadow != 0u)
        {
            // Of what is sure so far, which only grows.
            if (all(unsure + more <= (before + color - unsure) * SHADOWS_UNSEEN))
            {
                unsure += more;
            }
            else
            {
                more *= shadow_of(lights, light);
            }
        }
        color += more;
#else
        LocalLight light = local_light(lights, i);
        color += direct_light(s, light.direction, light.illuminance);
#endif
    }
    return color;
}
