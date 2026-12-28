// The sky behind the scene at night (DECISIONS.md #194): that of an atmosphere with the light of the Sun and of the Moon,
// or the built-in one, the Milky Way behind it, and the discs of the two.
import pragma.air;
import pragma.fullscreen;
import pragma.night;
import pragma.scene3d;
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    float2 ndc : NDC;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    VertexOut o;
    o.clip = fullscreen_position(vertex);
    o.ndc = o.clip.xy;
    return o;
}

float4 sky(VertexOut i)
{
    float3 d = view_ray(i.ndc);
    // Angles for small ones.
    float to_moon = length(d - night.moon.xyz);
    float to_sun = length(d - air.sun.xyz);
    float edge = max(fwidth(to_moon), 1e-6);
    float sun_edge = max(fwidth(to_sun), 1e-6);
    float horizon = 0.0;
    float3 left = float3(1.0);
    float3 light = float3(0.0);
    float3 color = float3(0.0);
    if (has_air())
    {
        horizon = horizon_cosine(air, air.planet.z);
        light = sky_table.SampleLevel(smooth, sky_place(d, air.sun.xyz, air.ozone.w), 0.0).rgb;
        if (night.disc.w > 0.5)
        {
            light += moon_table.SampleLevel(smooth, sky_place(d, night.moon.xyz, air.ozone.w), 0.0).rgb;
        }
        left = left_by_air(d);
        // As in `sky_air.slang`.
        float size = air.planet.w;
        if (air.sun.w > 0.5 && scene.background.w < 1.5 && to_sun < size + sun_edge)
        {
            float over = saturate((d.y - horizon) / sun_edge + 0.5);
            float across = saturate(to_sun / size);
            float rim = (0.4 + 0.6 * sqrt(1.0 - across * across)) / 0.8;
            light += air.light.rgb * left
                * (rim * over * saturate((size - to_sun) / sun_edge + 0.5) / (PI * size * size));
        }
    }
    else
    {
        color = sky_radiance(d);
    }
    if (d.y > horizon - edge)
    {
        float over = saturate((d.y - horizon) / edge + 0.5);
        // Nor in what a reflection probe sees: it is a light of its own.
        float radius = scene.background.w < 1.5 ? night.moon.w : 0.0;
        float inside = radius > 0.0 ? saturate((radius - to_moon) / edge + 0.5) : 0.0;
        float3 space = float3(0.0);
        if (night.dark.w > 0.0 && inside < 1.0)
        {
            float3 s = float3(dot(night.to_stars[0].xyz, d), dot(night.to_stars[1].xyz, d),
                dot(night.to_stars[2].xyz, d));
            float2 at = float2(0.5 - atan2(s.y, s.x) / (2.0 * PI), 0.5 - elevation(s.z) / PI);
            space = milky_way.SampleLevel(around, at, 0.0).rgb * (night.dark.w * (1.0 - inside));
        }
        if (inside > 0.0)
        {
            // Its ball: the normal towards who sees it, and how high the Sun and who sees it are there.
            float3 side = (d - night.moon.xyz) / radius;
            float up = sqrt(saturate(1.0 - dot(side, side)));
            float sun = dot(side - night.moon.xyz * up, night.sun.xyz);
            // After Lommel and Seeliger: dust as that of the Moon has no darker edge when it is full.
            float lit = sun > 0.0 ? 2.0 * sun / max(sun + up, 1e-4) : 0.0;
            space += (night.disc.rgb * min(lit, 2.0) + night.dark.rgb) * inside;
        }
        light += space * left * over;
    }
    // No more than half floats have.
    color = min(color + light * view.pre_exposure, 65000.0);
    return sample_color(behind_fog(float4(color, 1.0), i.ndc, d));
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return sky(i);
}

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
};

[shader("fragment")]
IdsOut fs_ids(VertexOut i)
{
    IdsOut o;
    o.color = sky(i);
    o.object = 0u;
    return o;
}
