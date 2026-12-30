// The built-in material with maps (DECISIONS.md #116): `pragma::lit` is the one without.
#define MATERIAL_MAPS 1
#ifndef VIEWS
#define VIEWS 0
#endif
import pragma.material;

struct LitMaps : IMaterialShader
{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        if (p.material.unlit)
        {
            return display_referred(p.material.base_color.rgb);
        }
        Surface s = p.surface();
        float3 color = far_light(s, p.material, p.pixel, p.occlusion);
        if (LIGHTS)
        {
            color += local_lights(s, p.pixel, color);
        }
        return color;
    }
};

#define MATERIAL LitMaps
#define MATERIAL_READS_PIXEL 0
#include "pragma/material_entries.slang"

#if VIEWS

#define VIEWED(i) \
    mapped_point((i).object, (i).position, (i).normal, (i).frame, (i).uv, float2(0.0), 1.0)
#include "pragma/material_views.slang"

#elif !FADE && !INPUTS

// `DebugView::Normals`, with the normal map.
[shader("fragment")]
float4 normals(Varyings i) : SV_Target0
{
    ShadingPoint p = mapped_point(i.object, i.position, i.normal, i.frame, i.uv, float2(0.0), 1.0);
    return display_color(p.normal() * 0.5 + 0.5);
}

#endif
