// The built-in material, and the diagnostic views that share its vertex stage.
#define MATERIAL_READS_PIXEL 0
import pragma.material;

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
            color += local_lights(s, p.pixel);
        }
        return color;
    }
};

#define MATERIAL Lit
#include "pragma/material_entries.slang"

#if FADE && !INPUTS

// The level of detail in the colors of `DebugView::LodLevels`. For all objects, whether they fade or not.
[shader("fragment")]
float4 lod_levels(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    if (faded_out(i.detail, pixel.xy))
    {
        discard;
    }
    static const float3 COLORS[8] = {
        float3(0.1, 0.8, 0.2), float3(0.9, 0.85, 0.1), float3(1.0, 0.45, 0.05),
        float3(0.9, 0.1, 0.1), float3(0.9, 0.15, 0.7), float3(0.5, 0.2, 0.9),
        float3(0.15, 0.3, 1.0), float3(0.1, 0.8, 0.95),
    };
    int level = detail_level(i.detail);
    float3 color = level < 0 ? float3(0.35) : COLORS[level];
    // Enough of the shape to know the objects.
    return float4(display_referred(color * (0.7 + 0.3 * normalize(i.normal).y)), 1.0);
}

#elif !INPUTS

// How many lights the pixel's cluster has: blue, green, red at 32, white when it is full.
[shader("fragment")]
float4 lights_per_cluster(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    uint count = lights_at(i.position, pixel.xy).count;
    float t = saturate(log2(float(count) + 1.0) / 5.0);
    float3 color = float3(saturate(2.0 * t - 1.0), 1.0 - abs(2.0 * t - 1.0), saturate(1.0 - 2.0 * t));
    color = count == 0u ? float3(0.0) : color;
    color = count != 0u && cluster_is_full(count) ? float3(1.0) : color;
    return float4(display_referred(color), 1.0);
}

[shader("fragment")]
float4 normals(Varyings i) : SV_Target0
{
    return float4(display_referred(normalize(i.normal) * 0.5 + 0.5), 1.0);
}

[shader("fragment")]
float4 overdraw(Varyings i) : SV_Target0
{
    return float4(display_referred(float3(0.125)), 1.0);
}

#endif
