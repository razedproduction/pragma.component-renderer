// Makes the tables of an atmosphere (DECISIONS.md #177), after Hillaire 2020: what is left of light from above
// the air at each height, what a point gets of light that was scattered more than once, and the sky around the
// camera. The first two change with the air, the last one with the sun and the height of the camera.
import pragma.air;

[[vk::binding(0, 0)]] ConstantBuffer<AirParams> air;
[[vk::binding(1, 0)]] Texture2D<float4> through;
[[vk::binding(2, 0)]] Texture2D<float4> around;
[[vk::binding(3, 0)]] SamplerState smooth;
[[vk::binding(4, 0)]] [[vk::image_format("rgba16f")]] WTexture2D<float4> target;

struct Air
{
    float3 rayleigh;
    float mie;
    // All that is lost.
    float3 lost;
};

Air air_at(float height)
{
    height = max(height, 0.0);
    Air o;
    o.rayleigh = air.rayleigh.rgb * exp(-height * air.rayleigh.w);
    float dust = exp(-height * air.mie.z);
    o.mie = air.mie.x * dust;
    o.lost = o.rayleigh + air.mie.y * dust + air.ozone.rgb * max(1.0 - abs(height - 25.0) / 15.0, 0.0);
    return o;
}

// What a point `distance` along a way from `height` has: its height, and the cosine to its own up of a
// direction with the cosine `other` at the start; `between` is the cosine of that and the way.
float2 along(float height, float up, float distance, float other, float between)
{
    float radius = air.planet.x + height;
    float square = distance * distance + 2.0 * radius * up * distance;
    float rise = square / (sqrt(max(radius * radius + square, 0.0)) + radius);
    float there = radius + rise;
    return float2(height + rise, clamp((radius * other + distance * between) / there, -1.0, 1.0));
}

// How far it is to the ground, or less than 0 where it is not in the way.
float to_ground(float height, float up)
{
    float half = (air.planet.x + height) * up;
    float square = half * half - height * (2.0 * air.planet.x + height);
    return up < 0.0 && square >= 0.0 ? -half - sqrt(square) : -1.0;
}

// The light of the sun at a point as a part of what it gives above the air.
float3 arrives(float height, float up)
{
    float2 at = through_place(air, height, max(up, horizon_cosine(air, height)));
    return through.SampleLevel(smooth, at, 0.0).rgb * sun_over(air, height, up);
}

float2 phases(float cosine)
{
    float g = air.mie.w;
    float g2 = g * g;
    float square = 1.0 + cosine * cosine;
    float base = max(1.0 + g2 - 2.0 * g * cosine, 1e-4);
    return float2(3.0 / (16.0 * PI) * square,
        3.0 / (8.0 * PI) * (1.0 - g2) * square / ((2.0 + g2) * base * sqrt(base)));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void make_through(uint3 id : SV_DispatchThreadID)
{
    float2 at = from_table(float2(id.xy), THROUGH);
    float whole = sqrt(air.planet.y * (2.0 * air.planet.x + air.planet.y));
    float side = whole * at.y;
    float height = side * side / (sqrt(side * side + air.planet.x * air.planet.x) + air.planet.x);
    float radius = air.planet.x + height;
    float least = air.planet.y - height;
    float way = least + at.x * (side + whole - least);
    float up = way <= 0.0 ? 1.0
        : clamp((least * (2.0 * air.planet.x + height + air.planet.y) - way * way) / (2.0 * radius * way),
            -1.0, 1.0);
    uint steps = uint(air.ground.w);
    float3 depth = float3(0.0);
    float from = 0.0;
    for (uint i = 0u; i < steps; ++i)
    {
        float part = float(i + 1u) / float(steps);
        float to = way * part * part;
        depth += air_at(along(height, up, 0.5 * (from + to), up, 1.0).x).lost * (to - from);
        from = to;
    }
    target.Store(id.xy, float4(exp(-depth), 1.0));
}

[shader("compute")]
[numthreads(8, 8, 1)]
void make_around(uint3 id : SV_DispatchThreadID)
{
    float2 at = from_table(float2(id.xy), AROUND);
    float sun = at.x * 2.0 - 1.0;
    float height = clamp(at.y * air.planet.y, 0.001, air.planet.y - 0.001);
    uint directions = uint(air.night.w);
    uint steps = uint(air.below.w);
    float3 second = float3(0.0);
    float3 again = float3(0.0);
    for (uint n = 0u; n < directions; ++n)
    {
        // Around the sphere on a spiral.
        float up = (float(n) + 0.5) / float(directions) * 2.0 - 1.0;
        float turn = cos(2.39996323 * float(n));
        float between = up * sun + turn * sqrt(max((1.0 - up * up) * (1.0 - sun * sun), 0.0));
        float ground = to_ground(height, up);
        float way = ground >= 0.0 ? ground : to_space(air, height, up);
        float3 left = float3(1.0);
        float from = 0.0;
        for (uint i = 0u; i < steps; ++i)
        {
            float part = float(i + 1u) / float(steps);
            float to = way * part * part;
            float2 there = along(height, up, 0.5 * (from + to), sun, between);
            Air a = air_at(there.x);
            float3 loss = exp(-a.lost * (to - from));
            float3 share = left * (1.0 - loss) / max(a.lost, 1e-9) * (a.rayleigh + a.mie);
            again += share;
            second += share * arrives(there.x, there.y) / (4.0 * PI);
            left *= loss;
            from = to;
        }
        if (ground >= 0.0)
        {
            float cosine = along(height, up, way, sun, between).y;
            second += left * air.ground.rgb * arrives(0.001, cosine) * (max(cosine, 0.0) / PI);
        }
    }
    float each = 1.0 / float(directions);
    target.Store(id.xy, float4(second * each / max(1.0 - again * each, 0.05), 1.0));
}

// The radiance of the sky around the camera, in nits.
[shader("compute")]
[numthreads(8, 8, 1)]
void make_sky(uint3 id : SV_DispatchThreadID)
{
    if (id.x >= uint(SKY.x) || id.y >= uint(SKY.y))
    {
        return;
    }
    float2 d = sky_direction(from_table(float2(id.xy), SKY), air.ozone.w);
    float height = air.planet.z;
    float sun = air.sun.y;
    float between = d.x * sun + d.y * sqrt(max((1.0 - d.x * d.x) * (1.0 - sun * sun), 0.0));
    float ground = to_ground(height, d.x);
    float way = ground >= 0.0 ? ground : to_space(air, height, d.x);
    float2 phase = phases(between);
    uint steps = uint(air.below.w);
    float3 left = float3(1.0);
    float3 light = float3(0.0);
    float from = 0.0;
    for (uint i = 0u; i < steps; ++i)
    {
        float part = float(i + 1u) / float(steps);
        float to = way * part * part;
        float2 there = along(height, d.x, 0.5 * (from + to), sun, between);
        Air a = air_at(there.x);
        float3 loss = exp(-a.lost * (to - from));
        float3 source = arrives(there.x, there.y) * (a.rayleigh * phase.x + a.mie * phase.y);
        float2 place = to_table(float2(there.y * 0.5 + 0.5, there.x / air.planet.y), AROUND);
        source += around.SampleLevel(smooth, place, 0.0).rgb * (a.rayleigh + a.mie);
        light += left * source * (1.0 - loss) / max(a.lost, 1e-9);
        left *= loss;
        from = to;
    }
    light *= air.light.rgb;
    light += ground >= 0.0 ? left * air.below.rgb : air.night.rgb;
    target.Store(id.xy, float4(clamp(light, 0.0, 65504.0), 1.0));
}
