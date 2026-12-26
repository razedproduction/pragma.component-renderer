// For thin cloth: seen from both sides, with the maps of its material, and light that comes through.
#define MATERIAL_MAPS 1
import toon.cel;
import pragma.maps;

// How thick the cloth is, 0 to 1, is in the red channel of the first texture of the type.
public struct Cloth : IMaterialShader
{
    public static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        // Outside of the branches below: it samples with derivatives.
        float through = 1.0 - type_texture_0(p.uv).r;
        float3 front = Cel::shade<LIGHTS>(p);
        if (p.material.unlit)
        {
            return front;
        }
        float3 back = -p.normal();
        // The other side, for its shadows.
        Surface s = lit_surface(p.position, back, p.material);
        float3 light = float3(0.0);
        if (has_sun())
        {
            LocalLight sun = sun_light(s, p.pixel);
            light += sun.illuminance * saturate(dot(back, sun.direction));
        }
        if (LIGHTS)
        {
            LocalLights lights = lights_at(s, p.pixel);
            for (uint i = 0u; i < lights.count; ++i)
            {
                LocalLight lamp = local_light(lights, i);
                light += lamp.illuminance * saturate(dot(back, lamp.direction));
            }
        }
        return front + light * p.material.base_color.rgb * (through / 3.14159265);
    }
};

#define MATERIAL Cloth
#define MATERIAL_TWO_SIDED 1
#include "pragma/material_entries.slang"
