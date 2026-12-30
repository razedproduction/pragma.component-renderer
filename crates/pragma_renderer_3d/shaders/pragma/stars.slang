// The stars of a night sky (DECISIONS.md #195): for each a square of three by three pixels, whose nine parts of its light
// make one whole wherever in a pixel the star is. So it is as bright as it is, and does not flicker as it moves.
import pragma.air;
import pragma.night;
import pragma.scene3d;
import pragma.view;

// `StarCatalogue::packed`.
struct Star
{
    // Its direction on an octahedron that is laid flat.
    float2 place;
    // Above the air, in lux.
    float light;
    // Its color in 64ths, 8 bits each.
    uint color;
};

[[vk::binding(8, 2)]] StructuredBuffer<Star> stars;

struct VertexOut
{
    float4 clip : SV_Position;
    // In pixels from the star.
    float2 off : OFF;
    nointerpolation float3 light : LIGHT;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    Star star = stars[vertex / 6u];
    float3 s = float3(star.place, 1.0 - abs(star.place.x) - abs(star.place.y));
    if (s.z < 0.0)
    {
        s.xy = (1.0 - abs(s.yx)) * select(s.xy >= 0.0, float2(1.0), float2(-1.0));
    }
    s = normalize(s);
    float3 d = night.to_stars[0].xyz * s.x + night.to_stars[1].xyz * s.y + night.to_stars[2].xyz * s.z;
    VertexOut o;
    o.clip = float4(0.0, 0.0, 0.0, 1.0);
    o.off = float2(0.0);
    o.light = float3(0.0);
    float4 clip = mul(view.view_proj, float4(d, 0.0));
    bool air_there = has_air();
    float horizon = air_there ? horizon_cosine(air, air.planet.z) : 0.0;
    bool seen = d.y > horizon && clip.w > 0.01 && all(abs(clip.xy) < 1.1 * clip.w)
        && length(d - night.moon.xyz) > night.moon.w;
    // With parallel rays all pixels look at one place.
    if (!seen || view.projection[3][3] == 1.0)
    {
        return o;
    }
    float2 size = view.viewport.zw;
    // The part of the sky that a pixel has there; less at the edges than in the middle.
    float2 pixel = 2.0 / (size * abs(float2(view.projection[0][0], view.projection[1][1])));
    float solid = pixel.x * pixel.y * clip.w * clip.w * clip.w;
    float3 color = float3(star.color & 255u, star.color >> 8 & 255u, star.color >> 16 & 255u) / 64.0;
    float3 light = color * (star.light * night.stars.x / max(solid, 1e-20));
    if (air_there)
    {
        light *= left_by_air(d);
        // More air near the horizon, up to a third.
        float deep = night.sun.w * min(0.03 / max(d.y, 0.05), 0.33);
        float phase = float((vertex / 6u) * 2654435769u >> 16) * 9.5873799e-5;
        light *= max(1.0 + deep * 0.5 * (sin(view.time * 7.3 + phase) + sin(view.time * 11.9 + phase * 3.0)), 0.0);
    }
    float3 from = float3(0.0);
    if (has_fog())
    {
        light *= 1.0 - fog_along(from, d, 1e9);
    }
    uint at = vertex % 6u;
    float2 corner = float2(at == 1u || at == 2u || at == 4u ? 1.5 : -1.5, at == 2u || at == 4u || at == 5u ? 1.5 : -1.5);
    // Where nothing else is drawn: the far plane.
    o.clip = float4(clip.xy / clip.w + corner * 2.0 / size, 0.0, 1.0);
    o.off = corner;
    o.light = min(light * view.pre_exposure, 65000.0);
    return o;
}

// A quadratic B-spline: over the three pixels that it reaches it is always 1 in all.
float part(float off)
{
    float x = abs(off);
    float y = max(1.5 - x, 0.0);
    return x < 0.5 ? 0.75 - x * x : 0.5 * y * y;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return float4(i.light * (part(i.off.x) * part(i.off.y)), 0.0);
}
