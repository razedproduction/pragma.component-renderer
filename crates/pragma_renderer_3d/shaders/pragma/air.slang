// The tables of an atmosphere (DECISIONS.md #177): what is in them and where. For those who make them,
// `sky_tables.slang`, and those who read them, `sky_air.slang` and `environment_maps.slang`. In `sky_tables.rs`
// and `atmosphere.rs` is the Rust side. All lengths are in kilometres.
module pragma_air;

public static const float PI = 3.14159265358979;

/// `AirParams` in `sky_tables.rs`.
public struct AirParams
{
    /// What the molecules scatter for each kilometre at the sea; one over their height.
    public float4 rayleigh;
    /// What the dust scatters, what it takes in all, one over its height, its anisotropy.
    public float4 mie;
    /// What ozone takes where it is densest. w: the angle from the zenith to the horizon at the camera.
    public float4 ozone;
    /// The radius of the planet, how high the air is, how high the camera is, and half the angle of the sun.
    public float4 planet;
    /// Towards the sun. w: 1 if it is to be seen.
    public float4 sun;
    /// What it gives above the air, in lux.
    public float4 light;
    /// The color of the planet. w: the steps along a way to the sun.
    public float4 ground;
    /// The radiance of what is below, in nits. w: the steps along a way of the camera.
    public float4 below;
    /// The radiance of the night. w: the directions for light that was scattered more than once.
    public float4 night;
};

/// The sizes of the tables.
public static const float2 THROUGH = float2(256.0, 64.0);
public static const float2 AROUND = float2(32.0, 32.0);
public static const float2 SKY = float2(192.0, 108.0);

// From 0 to 1 to the middles of the first and the last texel, and back.
public float2 to_table(float2 at, float2 size)
{
    return (saturate(at) * (size - 1.0) + 0.5) / size;
}

public float2 from_table(float2 texel, float2 size)
{
    return saturate(texel / (size - 1.0));
}

/// The angle over level ground of a direction with the cosine `up` to the zenith. The `acos` of drivers is off by
/// more than a tenth of a pixel, each in its own way, and the sky changes its color within one at the horizon.
public float elevation(float up)
{
    float y = min(abs(up), 1.0);
    bool steep = y > 0.5;
    float square = steep ? 0.5 - 0.5 * y : y * y;
    float x = steep ? sqrt(square) : y;
    float angle = x + x * square * (0.16666752 + square * (0.07495300 + square * (0.04547003 + square * (0.02418131 + square * 0.04216320))));
    angle = steep ? 0.5 * PI - 2.0 * angle : angle;
    return up < 0.0 ? -angle : angle;
}

/// Where the table of the sky has a normalized direction. Half of the sky is in it: the other is its mirror
/// image across the sun. `horizon` is the angle from the zenith to the horizon, where the texels are densest.
public float2 sky_place(float3 d, float3 to_sun, float horizon)
{
    float angle = 0.5 * PI - elevation(d.y);
    float down = angle < horizon ? 0.5 - 0.5 * sqrt(saturate(1.0 - angle / horizon))
        : 0.5 + 0.5 * sqrt(saturate((angle - horizon) / (PI - horizon)));
    float square = dot(d.xz, d.xz) * dot(to_sun.xz, to_sun.xz);
    float turn = square > 1e-12 ? clamp(dot(d.xz, to_sun.xz) * rsqrt(square), -1.0, 1.0) : 1.0;
    return to_table(float2(sqrt(0.5 - 0.5 * turn), down), SKY);
}

/// The cosines of the direction at a place of that table: up, and to the sun around the zenith.
public float2 sky_direction(float2 at, float horizon)
{
    float side = at.y < 0.5 ? 1.0 - 2.0 * at.y : 2.0 * at.y - 1.0;
    float angle = at.y < 0.5 ? horizon * (1.0 - side * side) : horizon + (PI - horizon) * side * side;
    return float2(sin(0.5 * PI - angle), 1.0 - 2.0 * at.x * at.x);
}

/// How far it is to the end of the air, from a height in a direction with the cosine `up`.
public float to_space(AirParams air, float height, float up)
{
    float half = (air.planet.x + height) * up;
    float rest = air.planet.y - height;
    float square = half * half + rest * (2.0 * air.planet.x + height + air.planet.y);
    return max(sqrt(max(square, 0.0)) - half, 0.0);
}

/// Where the table of what is left of light from above the air has it.
public float2 through_place(AirParams air, float height, float up)
{
    float whole = sqrt(air.planet.y * (2.0 * air.planet.x + air.planet.y));
    float side = sqrt(max(height * (2.0 * air.planet.x + height), 0.0));
    float least = air.planet.y - height;
    float way = to_space(air, height, up);
    return to_table(float2((way - least) / max(side + whole - least, 1e-6), side / whole), THROUGH);
}

/// The cosine of the horizon at a height.
public float horizon_cosine(AirParams air, float height)
{
    float radius = air.planet.x + height;
    return -sqrt(max(height * (2.0 * air.planet.x + height), 0.0)) / radius;
}

/// How much of the sun is over the horizon.
public float sun_over(AirParams air, float height, float up)
{
    float half = max(air.planet.w, 0.0005);
    return smoothstep(0.0, 1.0, (up - horizon_cosine(air, height)) / (2.0 * half) + 0.5);
}
