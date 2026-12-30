/// The light of the surroundings (DECISIONS.md #172): what `Environment::surroundings` says, as harmonics
/// for rough surfaces and as a cube map with a level for each roughness for those that mirror. Only in
/// shaders that were compiled with SURROUNDINGS. For `pragma.shading`, which does all of it.
///
/// Everything is in nits: multiply it by `view.pre_exposure`.
module pragma_surroundings;

import pragma.view;

/// `surroundings_light` in `surroundings.slang`, written by `gather` in `environment_maps.slang`.
public struct SurroundingsLight
{
    // The mean radiance around a normal, weighted by the cosine, as a polynomial of the normal: for each
    // color the factors of x, y, z and 1, then of xy, yz, zz and xz; the last ones are of xx - yy.
    internal float4 linear_r;
    internal float4 linear_g;
    internal float4 linear_b;
    internal float4 square_r;
    internal float4 square_g;
    internal float4 square_b;
    internal float4 last;
    // The same for a normal straight up and straight down. The level of the roughest reflection in w.
    internal float4 up;
    internal float4 down;
    // For the background: the turn of the image as cosine and sine, and the nits of its 1.
    internal float4 image;
};

[[vk::binding(10, 1)]] ConstantBuffer<SurroundingsLight> surroundings;
[[vk::binding(11, 1)]] TextureCube<float4> surroundings_map;
[[vk::binding(12, 1)]] Texture2D<float4> reflectance_table;
[[vk::binding(13, 1)]] public SamplerState surroundings_sampler;

// A bit for each lighting input that is there, in the order of their bindings, and NO_SHADOWS.
[[vk::binding(8, 1)]] public ConstantBuffer<uint4> input_flags;
static const uint NO_SHADOWS = 16u;

/// Whether shadows fall on the object that is drawn.
public bool takes_shadows()
{
    return (input_flags.x & NO_SHADOWS) == 0u;
}

/// The mean radiance around a normalized normal, weighted by the cosine: the irradiance over pi.
public float3 surroundings_around(float3 n)
{
    float4 one = float4(n, 1.0);
    float4 two = float4(n.x * n.y, n.y * n.z, n.z * n.z, n.x * n.z);
    float3 light = float3(dot(surroundings.linear_r, one), dot(surroundings.linear_g, one),
        dot(surroundings.linear_b, one));
    light += float3(dot(surroundings.square_r, two), dot(surroundings.square_g, two),
        dot(surroundings.square_b, two));
    light += surroundings.last.rgb * (n.x * n.x - n.y * n.y);
    // Nine numbers swing below zero next to something very bright.
    return max(light, 0.0);
}

/// The same with two colors, for the tier `Low`.
public float3 surroundings_hemisphere(float3 n)
{
    return lerp(surroundings.down.rgb, surroundings.up.rgb, n.y * 0.5 + 0.5);
}

/// The radiance from a direction, blurred as a surface of this roughness mirrors it.
public float3 surroundings_from(float3 direction, float roughness)
{
    return surroundings_map.SampleLevel(surroundings_sampler, direction, roughness * surroundings.up.w).rgb;
}

/// What a surface mirrors of light that comes from everywhere alike: the factor of its reflectance `f0`,
/// and what comes on top.
public float2 surroundings_reflectance(float cosine, float roughness)
{
    return reflectance_table.SampleLevel(surroundings_sampler, float2(cosine, roughness), 0.0).rg;
}

/// How much of light from everywhere a white sheen sends back.
public float sheen_reflectance(float cosine, float roughness)
{
    return reflectance_table.SampleLevel(surroundings_sampler, float2(cosine, roughness), 0.0).b;
}

/// Where the image of the surroundings has a normalized direction: its middle is at -z, where a camera looks
/// that is not turned.
public float2 image_place(float3 d)
{
    float2 turn = surroundings.image.xy;
    float2 flat = float2(turn.x * d.x - turn.y * d.z, turn.y * d.x + turn.x * d.z);
    return float2(0.5 + atan2(flat.x, -flat.y) / 6.28318530718, acos(clamp(d.y, -1.0, 1.0)) / 3.14159265359);
}

/// What 1 in the image is in nits.
public float image_nits()
{
    return surroundings.image.z;
}
