// The lit opaque pass and the diagnostic views that share its vertex stage.
import pragma.draw3d;
import pragma.scene3d;
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    // Camera-relative.
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
    MaterialRef material : MATERIAL;
    ObjectRef object : OBJECT;
};

VertexOut project(uint instance, float3 position, float3 normal, float2 uv)
{
    VertexOut o;
    o.position = object_position(instance, position);
    o.clip = clip_position(o.position);
    o.normal = object_normal(instance, normal);
    o.uv = uv;
    o.material = material_ref(instance);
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

static const float PI = 3.14159265;

float4 shade(VertexOut i)
{
    Material m = load_material(i.material, i.uv);
    float3 base = m.base_color.rgb;
    if (m.unlit)
    {
        return float4(display_referred(base), 1.0);
    }
    float3 n = normalize(i.normal);
    float3 v = normalize(-i.position);
    float a = m.roughness * m.roughness;
    float3 diffuse = base * (1.0 - m.metallic);
    float3 f0 = lerp(float3(0.04), base, m.metallic);
    float3 color = float3(0.0);
    if (scene.light_direction.w > 0.5)
    {
        float3 l = normalize(-scene.light_direction.xyz);
        float3 h = normalize(l + v);
        float ndl = max(dot(n, l), 0.0);
        float ndv = max(dot(n, v), 1e-4);
        float ndh = max(dot(n, h), 0.0);
        float vdh = max(dot(v, h), 0.0);
        float a2 = a * a;
        float denom = ndh * ndh * (a2 - 1.0) + 1.0;
        float d = a2 / (PI * denom * denom);
        float k = a * 0.5;
        float vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
        float3 f = f0 + (1.0 - f0) * pow(1.0 - vdh, 5.0);
        color = (diffuse / PI + d * vis * f) * scene.light_illuminance.rgb * ndl;
    }
    float3 hemisphere = lerp(scene.sky_ground.rgb, scene.sky_zenith.rgb, n.y * 0.5 + 0.5);
    color += hemisphere * (diffuse + f0 * (1.0 - m.roughness) * 0.5) + m.emissive;
    return float4(color, 1.0);
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return shade(i);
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
    o.color = shade(i);
    o.object = object_id(i.object);
    return o;
}
