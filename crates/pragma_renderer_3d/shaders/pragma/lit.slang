// The lit opaque pass and the diagnostic views that share its vertex stage.
import pragma.draw3d;
import pragma.lights;
import pragma.scene3d;
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    // Camera-relative.
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
    ObjectRef object : OBJECT;
};

VertexOut project(uint instance, float3 position, float3 normal, float2 uv)
{
    VertexOut o;
    o.position = object_position(instance, position);
    o.clip = clip_position(o.position);
    o.normal = object_normal(instance, normal);
    o.uv = uv;
    o.object = object_ref(instance);
    return o;
}

VertexOut project_skinned(
    uint instance, float3 position, float3 normal, float2 uv, uint4 joints, float4 weights)
{
    float4x4 skin = skin_matrix(instance, joints, weights);
    return project(instance, skin_position(skin, position), skin_normal(skin, normal), uv);
}

// One vertex entry per vertex layout of `GpuMesh`: compact or wide positions, with or without joints.
[shader("vertex")]
VertexOut vs(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv)
{
    return project(instance, position.xyz, vertex_normal(normal), uv);
}

[shader("vertex")]
VertexOut vs_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv)
{
    return project(instance, position, vertex_normal(normal), uv);
}

[shader("vertex")]
VertexOut vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights)
{
    float3 unpacked = unpack_position(instance, position.xyz);
    return project_skinned(instance, unpacked, vertex_normal(normal), uv, joints, weights);
}

[shader("vertex")]
VertexOut vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights)
{
    return project_skinned(instance, position, vertex_normal(normal), uv, joints, weights);
}

[shader("fragment")]
float4 normals(VertexOut i) : SV_Target0
{
    return float4(display_referred(normalize(i.normal) * 0.5 + 0.5), 1.0);
}

[shader("fragment")]
float4 overdraw(VertexOut i) : SV_Target0
{
    return float4(display_referred(float3(0.125)), 1.0);
}

// The light that reaches the camera; `local`: also of point and spot lights.
float4 shade(VertexOut i, bool local)
{
    Material m = load_material(i.object, i.uv);
    float3 base = m.base_color.rgb;
    if (m.unlit)
    {
        return float4(display_referred(base), 1.0);
    }
    float3 n = normalize(i.normal);
    Surface s = lit_surface(i.position, n, m);
    float3 color = float3(0.0);
    if (scene.light_direction.w > 0.5)
    {
        color = direct_light(
            s, normalize(-scene.light_direction.xyz), scene.light_illuminance.rgb);
    }
    if (local)
    {
        color += local_lights(s, i.clip.xy);
    }
    float3 hemisphere = lerp(scene.sky_ground.rgb, scene.sky_zenith.rgb, n.y * 0.5 + 0.5);
    color += hemisphere * (s.diffuse + s.f0 * (1.0 - m.roughness) * 0.5) + m.emissive;
    if (local)
    {
        // The largest number of the target: next to a lamp there is more light.
        color = min(color, 65504.0);
    }
    return float4(color, 1.0);
}

// A view without point and spot lights does not pay for them: it has entry points of its own.
[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return shade(i, false);
}

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
};

// With the view's object-id target (DECISIONS.md #36, #57).
[shader("fragment")]
IdsOut fs_ids(VertexOut i)
{
    IdsOut o;
    o.color = shade(i, false);
    o.object = object_id(i.object);
    return o;
}

[shader("fragment")]
float4 fs_lights(VertexOut i) : SV_Target0
{
    return shade(i, true);
}

[shader("fragment")]
IdsOut fs_lights_ids(VertexOut i)
{
    IdsOut o;
    o.color = shade(i, true);
    o.object = object_id(i.object);
    return o;
}

// How many lights the pixel's cluster has: blue, green, red at 32, white when it is full.
[shader("fragment")]
float4 lights_per_cluster(VertexOut i) : SV_Target0
{
    uint count = lights_at(i.position, i.clip.xy).count;
    float t = saturate(log2(float(count) + 1.0) / 5.0);
    float3 color = float3(saturate(2.0 * t - 1.0), 1.0 - abs(2.0 * t - 1.0), saturate(1.0 - 2.0 * t));
    color = count == 0u ? float3(0.0) : color;
    color = count != 0u && cluster_is_full(count) ? float3(1.0) : color;
    return float4(display_referred(color), 1.0);
}
