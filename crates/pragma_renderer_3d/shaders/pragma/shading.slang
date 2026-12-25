/// All light that reaches a surface, as the built-in material sees it: the directional light, the
/// ambient light with the lighting inputs of the view (DECISIONS.md #98), the point and spot lights.
/// For material types, and for geometry with shaders of its own.
///
/// Compile a shader that imports this once more with the definition INPUTS, for views that have
/// lighting inputs: group 1 then has their textures after the scene uniform.
///
/// All light is in scene units: nits or lux times `view.pre_exposure` (DECISIONS.md #111).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_shading;

import pragma.draw3d;
import pragma.lights;
import pragma.scene3d;
import pragma.view;

#ifndef INPUTS
#define INPUTS 0
#endif
// See `pragma.lights`.
#ifndef TIER_LOW
#define TIER_LOW 0
#endif

#if INPUTS
// `LightingInput` in `inputs.rs` is the Rust side. What nobody set is one texel that changes nothing.
[[vk::binding(1, 1)]] Texture2D<float4> indirect_diffuse;
[[vk::binding(2, 1)]] Texture2D<float4> reflections;
[[vk::binding(3, 1)]] Texture2D<float4> ambient_occlusion;
[[vk::binding(4, 1)]] Texture2D<float4> sun_shadow;
// Nearest, clamped: a texture of any size answers for any pixel.
[[vk::binding(5, 1)]] SamplerState input_sampler;

float4 input_at(Texture2D<float4> input, float2 pixel)
{
    return input.SampleLevel(input_sampler, pixel / view.viewport.zw * view.used, 0.0);
}
#endif

/// Whether the scene has a directional light.
public bool has_sun()
{
    return scene.light_direction.w > 0.5;
}

/// The directional light at `pixel`, the xy of `SV_Position`: with the shadow of the lighting input.
/// Only where `has_sun`.
public LocalLight sun_light(float2 pixel)
{
    LocalLight o;
    o.direction = normalize(-scene.light_direction.xyz);
    o.illuminance = scene.light_illuminance.rgb;
#if INPUTS
    o.illuminance *= input_at(sun_shadow, pixel).r;
#endif
    return o;
}

#if TIER_LOW
// The mean radiance of the built-in sky, `sky_radiance`, around a direction with the height `up`, weighted by
// the cosine: its spherical harmonics up to the second band. The sky is the same all around, so six of the
// nine are 0, and what is left is a polynomial of the height for each of its three colors
// (DECISIONS.md #133). `the_harmonics_are_those_of_the_sky` has the integrals.
float3 sky_harmonics(float up)
{
    float even = 51.0 / 168.0 + 15.0 / 168.0 * up * up;
    // Where harmonics are a little less than nothing, nothing.
    float zenith = max(even + 0.4 * up, 0.0);
    float ground = max(even - 0.4 * up, 0.0);
    return scene.sky_zenith.rgb * zenith + scene.sky_ground.rgb * ground
        + scene.sky_horizon.rgb * (1.0 - zenith - ground);
}

float3 hemisphere(float3 normal)
{
    return sky_harmonics(normal.y);
}

// How much of the light around is mirrored to the camera: a fit of the integral over the surface's model, by
// Karis after Lazarov, instead of a texture.
float3 environment_reflectance(Surface s, float ndv)
{
    float4 r = s.roughness * float4(-1.0, -0.0275, -0.572, 0.022) + float4(1.0, 0.0425, 1.04, -0.04);
    float a = min(r.x * r.x, exp2(-9.28 * ndv)) * r.x + r.y;
    return max(s.f0 * (r.z - 1.04 * a) + (r.w + 1.04 * a), 0.0);
}
#else
// The radiance of the built-in sky and ground around a normal: half and half at the horizon.
float3 hemisphere(float3 normal)
{
    return lerp(scene.sky_ground.rgb, scene.sky_zenith.rgb, normal.y * 0.5 + 0.5);
}
#endif

/// The mean radiance around a normal, in scene units, weighted by the cosine: a white diffuse surface shows
/// it as it is. From the lighting input where that knows it, else from the built-in sky.
public float3 ambient_radiance(float3 normal, float2 pixel)
{
#if INPUTS
    float4 indirect = input_at(indirect_diffuse, pixel);
    return lerp(hemisphere(normal), indirect.rgb, indirect.a) * input_at(ambient_occlusion, pixel).r;
#else
    return hemisphere(normal);
#endif
}

/// What the surface sends to the camera of ambient light, in scene units.
public float3 ambient_light(Surface s, float2 pixel)
{
#if TIER_LOW
    float3 around = hemisphere(s.normal);
    float ndv = max(dot(s.normal, s.view), 0.0);
    // The height of the mirrored direction is all that the sky needs.
    float3 mirror = sky_harmonics(2.0 * ndv * s.normal.y - s.view.y);
    float part = 1.0;
#if INPUTS
    float4 indirect = input_at(indirect_diffuse, pixel);
    float4 mirrored = input_at(reflections, pixel);
    around = lerp(around, indirect.rgb, indirect.a);
    mirror = lerp(mirror, mirrored.rgb, mirrored.a);
    part = input_at(ambient_occlusion, pixel).r;
#endif
    return (around * s.diffuse + mirror * environment_reflectance(s, ndv)) * part;
#elif INPUTS
    float3 around = hemisphere(s.normal);
    float4 indirect = input_at(indirect_diffuse, pixel);
    float4 mirrored = input_at(reflections, pixel);
    // The built-in sky has no direction to reflect; an input has, so it gets the Fresnel term.
    float grazing = pow(1.0 - saturate(dot(s.normal, s.view)), 5.0);
    float3 fresnel = s.f0 + (max(float3(1.0 - s.roughness), s.f0) - s.f0) * grazing;
    float3 diffuse = lerp(around, indirect.rgb, indirect.a) * s.diffuse;
    float3 specular =
        lerp(around * (s.f0 * (1.0 - s.roughness) * 0.5), mirrored.rgb * fresnel, mirrored.a);
    return (diffuse + specular) * input_at(ambient_occlusion, pixel).r;
#else
    return hemisphere(s.normal) * (s.diffuse + s.f0 * (1.0 - s.roughness) * 0.5);
#endif
}

/// What the surface sends to the camera without the point and spot lights: of the sun, of the ambient
/// light and of its own.
public float3 far_light(Surface s, Material m, float2 pixel)
{
    float3 color = float3(0.0);
    if (has_sun())
    {
        LocalLight sun = sun_light(pixel);
        color = direct_light(s, sun.direction, sun.illuminance);
    }
    return color + (ambient_light(s, pixel) + m.emissive);
}

/// The same for a surface that only the part `occlusion` of the ambient light reaches.
public float3 far_light(Surface s, Material m, float2 pixel, float occlusion)
{
    float3 color = float3(0.0);
    if (has_sun())
    {
        LocalLight sun = sun_light(pixel);
        color = direct_light(s, sun.direction, sun.illuminance);
    }
    return color + (ambient_light(s, pixel) * occlusion + m.emissive);
}

/// The color of a surface with the built-in material model, in scene units, with everything that lights it.
/// Without the fog: `surface_color` has it.
public float3 shade_surface(Surface s, Material m, float2 pixel)
{
    if (m.unlit)
    {
        return display_referred(m.base_color.rgb);
    }
    // The largest number of the target: next to a lamp there is more light.
    return min(far_light(s, m, pixel) + local_lights(s, pixel), 65504.0);
}

/// A whole texel of scene color for a surface with the built-in material model: what `shade_surface`
/// gives, in the fog of the view, and whether the tone curve is for it (DECISIONS.md #113, #114). What
/// draws surfaces that are no meshes writes this.
public float4 surface_color(Surface s, Material m, float2 pixel)
{
    return fogged(float4(shade_surface(s, m, pixel), m.unlit ? 0.0 : 1.0), s.position);
}
