// What a night sky is drawn with (DECISIONS.md #194): group 2 of `sky_night.slang` and `stars.slang`. The Rust side is
// in `night_sky.rs`.
module pragma_night;

import pragma.air;

/// `NightParams` in `night_sky.rs`.
public struct NightParams
{
    /// From the world to the axes of the stars, row by row. w of the first: 1 with an atmosphere.
    public float4 to_stars[3];
    /// Towards the Moon. w: half its size in radians, less than 0 if there is none.
    public float4 moon;
    /// The radiance of its lit part. w: 1 if it lights the air.
    public float4 disc;
    /// That of its dark part. w: what 1 in the map of the Milky Way is in nits.
    public float4 dark;
    /// Towards the Sun. w: how much stars twinkle.
    public float4 sun;
    /// The light of a star, as a factor.
    public float4 stars;
};

[[vk::binding(0, 2)]] public ConstantBuffer<NightParams> night;
// Zeros, and textures with one black texel, without an atmosphere.
[[vk::binding(1, 2)]] public ConstantBuffer<AirParams> air;
[[vk::binding(2, 2)]] public Texture2D<float4> sky_table;
// The same for the light of the Moon.
[[vk::binding(3, 2)]] public Texture2D<float4> moon_table;
[[vk::binding(4, 2)]] public Texture2D<float4> through;
[[vk::binding(5, 2)]] public SamplerState smooth;
[[vk::binding(6, 2)]] public Texture2D<float4> milky_way;
[[vk::binding(7, 2)]] public SamplerState around;

public bool has_air()
{
    return night.to_stars[0].w > 0.5;
}

/// What the air leaves of light from space in a direction.
public float3 left_by_air(float3 d)
{
    return through.SampleLevel(smooth, through_place(air, air.planet.z, d.y), 0.0).rgb;
}
