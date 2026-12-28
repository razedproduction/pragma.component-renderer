// The sky of an atmosphere behind the scene, from its tables, and the sun in it (DECISIONS.md #177).
import pragma.air;
import pragma.fullscreen;
import pragma.scene3d;
import pragma.view;

[[vk::binding(0, 2)]] ConstantBuffer<AirParams> air;
[[vk::binding(1, 2)]] Texture2D<float4> sky_table;
[[vk::binding(2, 2)]] Texture2D<float4> through;
[[vk::binding(3, 2)]] SamplerState smooth;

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
    // An angle for small ones.
    float away = length(d - air.sun.xyz);
    float edge = max(fwidth(away), 1e-6);
    float3 light = sky_table.SampleLevel(smooth, sky_place(d, air.sun.xyz, air.ozone.w), 0.0).rgb;
    float size = air.planet.w;
    if (air.sun.w > 0.5 && scene.background.w < 1.5 && away < size + edge)
    {
        float height = air.planet.z;
        float over = saturate((d.y - horizon_cosine(air, height)) / edge + 0.5);
        // Darker towards its edge, and the mean over it as bright as its light says.
        float across = saturate(away / size);
        float rim = (0.4 + 0.6 * sqrt(1.0 - across * across)) / 0.8;
        float3 left = through.SampleLevel(smooth, through_place(air, height, d.y), 0.0).rgb;
        light += air.light.rgb * left
            * (rim * over * saturate((size - away) / edge + 0.5) / (PI * size * size));
    }
    // No more than half floats have.
    float3 color = min(light * view.pre_exposure, 65000.0);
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
