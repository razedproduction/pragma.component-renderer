// What `soft.scatter` takes a thing for: red where light comes through, blue where it is thick. With the same
// parameters and texture, to replace `soft::solid` with while they are chosen.
#define MATERIAL_MAPS 1
import pragma.maps;
import pragma.material;

struct Thickness : IMaterialShader
{
    static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        float map = type_texture_0(p.uv).r;
        MaterialParameters q = material_parameters(p.object);
        // By the color that comes through best.
        float3 depth = q.rows[1].rgb;
        float through = exp(-q.rows[0].w * map / max(max(depth.r, max(depth.g, depth.b)), 1e-4));
        float3 color = lerp(float3(0.05, 0.12, 0.6), float3(0.9, 0.25, 0.05), saturate(through * 1.5));
        // Enough of the shape to know the thing.
        return display_referred(color * (0.6 + 0.4 * saturate(p.normal().z)));
    }
};

#define MATERIAL Thickness
#include "pragma/material_entries.slang"
