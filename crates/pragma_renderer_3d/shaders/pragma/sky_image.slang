// What is behind the scene where the surroundings are an image (DECISIONS.md #172): the image itself, not
// what is made of it for the light.
import pragma.fullscreen;
import pragma.scene3d;
import pragma.surroundings;
import pragma.view;

[[vk::binding(0, 2)]] Texture2D<float4> image;
[[vk::binding(1, 2)]] SamplerState image_sampler;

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
    float3 ray = view_ray(i.ndc);
    float3 d = ray;
    if (view.projection[3][3] == 1.0)
    {
        d = -view.view[2].xyz;
    }
    float2 uv = image_place(d);
    // Over the seam at the back the coordinate jumps: the derivative is that of its nearer way round.
    float2 dx = ddx(uv);
    float2 dy = ddy(uv);
    dx.x -= round(dx.x);
    dy.x -= round(dy.x);
    float3 radiance = clamp(image.SampleGrad(image_sampler, uv, dx, dy).rgb * image_nits(), 0.0, 65504.0);
    float3 color = min(radiance * view.pre_exposure, 65504.0);
    return sample_color(behind_fog(float4(color, 1.0), i.ndc, ray));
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
