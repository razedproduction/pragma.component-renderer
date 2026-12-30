/// A cartoon look: light in a few flat bands, and a bright rim.
module toon_cel;

__exported import pragma.material;

static const float PI = 3.14159265;

// How much of a band a cosine gets, in steps with an edge about a pixel wide on most surfaces.
float bands(float cosine, float count, float softness)
{
    float t = saturate(cosine) * count;
    float low = floor(t);
    return saturate((low + smoothstep(1.0 - softness, 1.0, t - low)) / count);
}

/// `Toon` in `lib.rs` writes the parameters.
public struct Cel : IMaterialShader
{
    public static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        MaterialParameters q = material_parameters(p.object);
        float count = max(q.rows[0].x, 1.0);
        float softness = clamp(q.rows[0].y, 0.001, 1.0);
        float3 color = p.material.base_color.rgb;
        if (p.material.unlit)
        {
            return display_referred(color);
        }
        float3 n = p.normal();
        // With it the lights know what shadow falls on them.
        Surface s = p.surface();
        // In scene units of a white surface: the ambient light with its lighting inputs, tinted.
        float3 light = ambient_radiance(n, p.pixel) * q.rows[1].rgb * p.occlusion;
        if (has_sun())
        {
            LocalLight sun = sun_light(s, p.pixel);
            light += sun.illuminance / PI * bands(dot(n, sun.direction), count, softness);
        }
        if (LIGHTS)
        {
            LocalLights lights = lights_at(s, p.pixel);
            for (uint i = 0u; i < lights.count; ++i)
            {
                LocalLight lamp = local_light(lights, i);
                light += lamp.illuminance / PI * bands(dot(n, lamp.direction), count, softness);
            }
        }
        // The rim is as bright as what lights the surface.
        float edge = 1.0 - saturate(dot(n, normalize(-p.position)));
        float rim = smoothstep(q.rows[2].w, q.rows[2].w + 0.05, edge);
        return light * lerp(color, q.rows[2].rgb, rim) + p.material.emissive;
    }
};
