/// Light that goes into a surface and comes out next to where it came in, or behind: cheap, for each light
/// by itself, and without passes or textures of its own (DECISIONS.md #126).
module soft_scatter;

__exported import pragma.material;
import pragma.maps;

static const float PI = 3.14159265;

/// What the light meets at a point.
struct Inside
{
    // How far light wraps around the edge, by color: 0 not at all, 1 all around.
    float3 wrap;
    // The part of the light that comes through, by color.
    float3 through;
    // How much the normal bends light on its way through.
    float bend;
};

// The diffuse light and that from behind, before the color of the surface.
float3 scattered(Inside inside, float3 n, float3 view, LocalLight light)
{
    // As much light in all as without wrapping: the integral over all directions stays the same.
    float3 wide = 1.0 + inside.wrap;
    float3 front = saturate((dot(n, light.direction) + inside.wrap) / (wide * wide));
    // Brightest where one looks into the light through the surface.
    float ahead = saturate(-dot(view, normalize(light.direction + n * inside.bend)));
    float3 back = inside.through * (2.0 * ahead * ahead);
    // What comes through is not sent back.
    return light.illuminance * (front * (1.0 - 0.5 * inside.through) + 0.5 * back) / PI;
}

/// `Soft` in `lib.rs` writes the parameters. The red channel of the first texture scales the thickness.
public struct Scatter : IMaterialShader
{
    public static float3 shade<let LIGHTS : bool>(ShadingPoint p)
    {
        // Outside of the branches below: it samples with derivatives.
        float map = type_texture_0(p.uv).r;
        if (p.material.unlit)
        {
            return display_referred(p.material.base_color.rgb);
        }
        MaterialParameters q = material_parameters(p.object);
        float thickness = q.rows[0].w * map;
        Inside inside;
        inside.wrap = saturate(q.rows[0].rgb);
        inside.through = exp(-thickness / max(q.rows[1].rgb, float3(1e-4)));
        inside.bend = q.rows[1].w;

        Surface s = p.surface();
        float3 color = s.diffuse;
        // The mirrored part alone: it does not go in.
        s.diffuse = float3(0.0);
        float3 light = lerp(ambient_radiance(s.normal, p.pixel), ambient_radiance(-s.normal, p.pixel),
            0.5 * inside.through) * p.occlusion;
        float3 mirrored = ambient_light(s, p.pixel) * p.occlusion;
        if (has_sun())
        {
            LocalLight sun = sun_light(p.pixel);
            light += scattered(inside, s.normal, s.view, sun);
            mirrored += direct_light(s, sun.direction, sun.illuminance);
        }
        if (LIGHTS)
        {
            LocalLights lights = lights_at(p.position, p.pixel);
            for (uint i = 0u; i < lights.count; ++i)
            {
                LocalLight lamp = local_light(lights, i);
                light += scattered(inside, s.normal, s.view, lamp);
                mirrored += direct_light(s, lamp.direction, lamp.illuminance);
            }
        }
        return color * light + mirrored + p.material.emissive;
    }
};
