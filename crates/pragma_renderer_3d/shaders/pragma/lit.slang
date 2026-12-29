// The built-in material, and the diagnostic views that share its vertex stage.
#define MATERIAL_READS_PIXEL 0
import pragma.material;
#ifndef VIEWS
#define VIEWS 0
#endif
#ifndef SHADOWS
#define SHADOWS 0
#endif
#ifndef SURROUNDINGS
#define SURROUNDINGS 0
#endif
#if SHADOWS
import pragma.shadows;
#endif

struct Lit : IMaterialShader
{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        if (p.material.unlit)
        {
            return display_referred(p.material.base_color.rgb);
        }
        Surface s = p.surface();
        float3 color = far_light(s, p.material, p.pixel);
        if (LIGHTS)
        {
            color += local_lights(s, p.pixel, color);
        }
        return color;
    }
};

#define MATERIAL Lit
#include "pragma/material_entries.slang"

#if FADE && !INPUTS && !ALPHA && !SHADOWS

// The level of detail in the colors of `DebugView::LodLevels`. For all objects, whether they fade or not.
[shader("fragment")]
float4 lod_levels(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    if (faded_out(i.detail, pixel.xy))
    {
        discard;
    }
    // No table: one with an index from outside would be an array in memory.
    float3 color;
    switch (detail_level(i.detail))
    {
    case 0: color = float3(0.1, 0.8, 0.2); break;
    case 1: color = float3(0.9, 0.85, 0.1); break;
    case 2: color = float3(1.0, 0.45, 0.05); break;
    case 3: color = float3(0.9, 0.1, 0.1); break;
    case 4: color = float3(0.9, 0.15, 0.7); break;
    case 5: color = float3(0.5, 0.2, 0.9); break;
    case 6: color = float3(0.15, 0.3, 1.0); break;
    case 7: color = float3(0.1, 0.8, 0.95); break;
    default: color = float3(0.35); break;
    }
    // Enough of the shape to know the objects.
    return display_color(color * (0.7 + 0.3 * normalize(i.normal).y));
}

#elif SHADOWS && !ALPHA && !FADE && !SURROUNDINGS

// The cascade by its color and the light of the sun, or without one that of the lamps: for
// `DebugView::Shadows`.
[shader("fragment")]
float4 shadow_light(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    float3 normal = normalize(i.normal);
    float3 color = float3(0.5);
    float light = 1.0;
    if (has_sun() && has_shadows())
    {
        float3 to_sun = normalize(-scene.light_direction.xyz);
        uint cascade;
        light = sun_shadow_at(i.position, normal, to_sun, cascade) * saturate(dot(normal, to_sun) * 4.0);
        color = cascade == 0u ? float3(0.9, 0.25, 0.2)
            : cascade == 1u ? float3(0.3, 0.8, 0.25)
            : cascade == 2u ? float3(0.25, 0.45, 0.95)
            : cascade == 3u ? float3(0.9, 0.8, 0.2) : float3(0.5);
    }
    // What arrives of the lamps, 20 lux as half of the most.
    LocalLights all = lights_at(lit_surface(i.position, normal, load_material(i.object, i.uv)), pixel.xy);
    float lamps = 0.0;
    for (uint n = 0u; n < all.count; ++n)
    {
        LocalLight lamp = local_light(all, n);
        lamps += dot(lamp.illuminance, float3(1.0)) * saturate(dot(normal, lamp.direction));
    }
    float glow = lamps / (lamps + view.pre_exposure * 20.0);
    return display_color(color * (0.12 + 0.6 * light) + float3(0.35, 0.3, 0.2) * glow);
}

#elif VIEWS

#define VIEWED(i) shading_point((i).object, (i).position, (i).normal, (i).uv, float2(0.0))
#include "pragma/material_views.slang"

#elif !INPUTS && !ALPHA && !SHADOWS

// How many lights the pixel's cluster has: blue, green, red at 32, white when it is full.
[shader("fragment")]
float4 lights_per_cluster(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    uint count = lights_at(i.position, pixel.xy).count;
    float t = saturate(log2(float(count) + 1.0) / 5.0);
    float3 color = float3(saturate(2.0 * t - 1.0), 1.0 - abs(2.0 * t - 1.0), saturate(1.0 - 2.0 * t));
    color = count == 0u ? float3(0.0) : color;
    color = count != 0u && cluster_is_full(count) ? float3(1.0) : color;
    return display_color(color);
}

[shader("fragment")]
float4 normals(Varyings i) : SV_Target0
{
    return display_color(normalize(i.normal) * 0.5 + 0.5);
}

[shader("fragment")]
float4 overdraw(Varyings i) : SV_Target0
{
    return display_color(float3(0.125));
}

#endif
