// The whole light of a scene without `Scene3d`: one sun in three steps and a sky that is a gradient.
import pragma.color;
import pragma.draw3d;
import pragma.fullscreen;
import pragma.view;

static const float3 SUN = float3(0.48, 0.8, 0.36);

struct Solid
{
    float4 clip : SV_Position;
    float3 normal : NORMAL;
    ObjectRef object : OBJECT;
};

[shader("vertex")]
Solid vs(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal)
{
    Solid o;
    o.clip = clip_position(object_position(instance, position.xyz));
    o.normal = object_normal(instance, vertex_normal(normal));
    o.object = object_ref(instance);
    return o;
}

[shader("fragment")]
float4 fs(Solid i) : SV_Target0
{
    float sun = saturate(dot(normalize(i.normal), SUN));
    float hue = float(object_id(i.object)) * 0.37;
    float3 color = 0.55 + 0.45 * cos(6.2831853 * (hue + float3(0.0, 0.33, 0.67)));
    // 10 nits in the shade up to 100 in the sun.
    return float4(color * (10.0 + 30.0 * ceil(sun * 3.0)) * view.pre_exposure, 1.0);
}

struct Far
{
    float4 clip : SV_Position;
    float2 ndc : NDC;
};

[shader("vertex")]
Far vs_sky(uint vertex : SV_VulkanVertexID)
{
    Far o;
    o.clip = fullscreen_position(vertex);
    o.ndc = o.clip.xy;
    return o;
}

[shader("fragment")]
float4 fs_sky(Far i) : SV_Target0
{
    float up = saturate(view_ray(i.ndc).y * 0.5 + 0.5);
    return float4(lerp(float3(60.0, 30.0, 20.0), float3(10.0, 20.0, 70.0), up) * view.pre_exposure, 1.0);
}
