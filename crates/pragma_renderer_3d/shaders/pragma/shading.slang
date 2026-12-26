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
// SHADOWS has the lighting inputs as well, and says at run time which are there (DECISIONS.md #170).
#ifndef SHADOWS
#define SHADOWS 0
#endif
#if SHADOWS
import pragma.shadows;
#endif
// SURROUNDINGS comes with SHADOWS, and has the light of an environment in it (DECISIONS.md #172).
#ifndef SURROUNDINGS
#define SURROUNDINGS 0
#endif
#if SURROUNDINGS
import pragma.surroundings;
#endif
#ifndef TIER_LOW
#define TIER_LOW 0
#endif

#if INPUTS || SHADOWS
// `LightingInput` in `inputs.rs` is the Rust side. What nobody set is one texel that changes nothing.
[[vk::binding(1, 1)]] Texture2D<float4> indirect_diffuse;
[[vk::binding(2, 1)]] Texture2D<float4> reflections;
[[vk::binding(3, 1)]] Texture2D<float4> ambient_occlusion;
[[vk::binding(4, 1)]] Texture2D<float4> sun_shadow;
// Nearest, clamped: a texture of any size answers for any pixel.
[[vk::binding(5, 1)]] SamplerState input_sampler;

#if SHADOWS && !SURROUNDINGS
// A bit for each input, in the order of the bindings.
[[vk::binding(8, 1)]] ConstantBuffer<uint4> input_flags;
#endif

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
#elif SHADOWS
    if ((input_flags.x & 8u) != 0u)
    {
        o.illuminance *= input_at(sun_shadow, pixel).r;
    }
#endif
    return o;
}

/// The directional light as a surface at `pixel` gets it: also with the shadows of the scene, which the
/// function without a surface does not know.
public LocalLight sun_light(Surface s, float2 pixel)
{
    LocalLight o = sun_light(pixel);
#if SHADOWS
#if SURROUNDINGS
    bool shadowed = has_shadows() && takes_shadows();
#else
    bool shadowed = has_shadows();
#endif
    if (shadowed && dot(s.normal, o.direction) > 0.0)
    {
        uint cascade;
        o.illuminance *= sun_shadow_at(s.position, s.shadow_normal, o.direction, cascade);
    }
#endif
    return o;
}

// The radiance around a normal: of the surroundings, or of the built-in sky and ground, half and half at the
// horizon.
float3 hemisphere(float3 normal)
{
#if SURROUNDINGS && TIER_LOW
    return surroundings_hemisphere(normal) * view.pre_exposure;
#elif SURROUNDINGS
    return surroundings_around(normal) * view.pre_exposure;
#else
    return lerp(scene.sky_ground.rgb, scene.sky_zenith.rgb, normal.y * 0.5 + 0.5);
#endif
}

/// The radiance that comes from a normalized direction, in scene units, blurred as a surface with this
/// perceptual roughness mirrors it. In views without surroundings, and in the tier `Low`, the mean around
/// the direction. The material adds its own reflectance.
public float3 reflected_radiance(float3 direction, float roughness)
{
#if SURROUNDINGS && !TIER_LOW
    return surroundings_from(direction, roughness) * view.pre_exposure;
#else
    return hemisphere(direction);
#endif
}

/// How much of the light from the mirror direction arrives where the part `occlusion` of the ambient light
/// does: a smooth surface looks through a gap that a rough one does not (Lagarde and de Rousiers 2014).
public float reflection_occlusion(Surface s, float occlusion)
{
    float cosine = saturate(dot(s.normal, s.view));
    float smooth = exp2(-16.0 * s.roughness - 1.0);
    return saturate(pow(max(cosine + occlusion, 1e-4), smooth) - 1.0 + occlusion);
}

/// The mean radiance around a normal, in scene units, weighted by the cosine: a white diffuse surface shows
/// it as it is. From the lighting input where that knows it, else from the built-in sky.
public float3 ambient_radiance(float3 normal, float2 pixel)
{
#if INPUTS
    float4 indirect = input_at(indirect_diffuse, pixel);
    return lerp(hemisphere(normal), indirect.rgb, indirect.a) * input_at(ambient_occlusion, pixel).r;
#elif SHADOWS
    float3 radiance = hemisphere(normal);
    if ((input_flags.x & 1u) != 0u)
    {
        float4 indirect = input_at(indirect_diffuse, pixel);
        radiance = lerp(radiance, indirect.rgb, indirect.a);
    }
    if ((input_flags.x & 4u) != 0u)
    {
        radiance *= input_at(ambient_occlusion, pixel).r;
    }
    return radiance;
#else
    return hemisphere(normal);
#endif
}

#if SURROUNDINGS && !TIER_LOW
// The split sum (Karis 2013): what is mirrored of the surroundings, times the reflectance of the surface for
// light from everywhere. `occlusion` is that of the material.
float3 surrounding_light(Surface s, float2 pixel, float occlusion)
{
    float3 around = hemisphere(s.normal);
    float3 mirror = reflected_radiance(reflect(-s.view, s.normal), s.roughness);
    float2 share = surroundings_reflectance(saturate(dot(s.normal, s.view)), s.roughness);
    if ((input_flags.x & 1u) != 0u)
    {
        float4 indirect = input_at(indirect_diffuse, pixel);
        around = lerp(around, indirect.rgb, indirect.a);
    }
    if ((input_flags.x & 2u) != 0u)
    {
        float4 mirrored = input_at(reflections, pixel);
        mirror = lerp(mirror, mirrored.rgb, mirrored.a);
    }
    if ((input_flags.x & 4u) != 0u)
    {
        occlusion *= input_at(ambient_occlusion, pixel).r;
    }
    return around * s.diffuse * occlusion
        + mirror * (s.f0 * share.x + share.y) * reflection_occlusion(s, occlusion);
}
#endif

/// What the surface sends to the camera of ambient light, in scene units.
public float3 ambient_light(Surface s, float2 pixel)
{
#if SURROUNDINGS && !TIER_LOW
    return surrounding_light(s, pixel, 1.0);
#else
#if SHADOWS && !INPUTS
    if (input_flags.x == 0u)
    {
        return hemisphere(s.normal) * (s.diffuse + s.f0 * (1.0 - s.roughness) * 0.5);
    }
#endif
#if INPUTS || SHADOWS
    // With shadows, what nobody set is a texel that changes nothing.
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
#endif
}

/// What the surface sends to the camera without the point and spot lights: of the sun, of the ambient
/// light and of its own.
public float3 far_light(Surface s, Material m, float2 pixel)
{
    float3 color = float3(0.0);
    if (has_sun())
    {
        LocalLight sun = sun_light(s, pixel);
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
        LocalLight sun = sun_light(s, pixel);
        color = direct_light(s, sun.direction, sun.illuminance);
    }
#if SURROUNDINGS && !TIER_LOW
    // What a smooth surface mirrors is less in the dark than this.
    return color + (surrounding_light(s, pixel, occlusion) + m.emissive);
#else
    return color + (ambient_light(s, pixel) * occlusion + m.emissive);
#endif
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
