// The lit opaque pass and the diagnostic views that share its vertex stage.
import pragma.draw3d;
import pragma.lights;
import pragma.scene3d;
import pragma.view;

// What a fragment gets. The pixel is not in here: an entry that asks for it, as those with lights do,
// would otherwise make the compiler load it in all of them.
struct Varyings
{
    // Camera-relative.
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
    ObjectRef object : OBJECT;
};

struct VertexOut
{
    // `depth.slang` takes the same steps to it.
    [[vk::invariant]] float4 clip : SV_Position;
    Varyings v;
};

VertexOut project(uint instance, float3 position, float3 normal, float2 uv)
{
    VertexOut o;
    o.v.position = object_position(instance, position);
    o.clip = clip_position(o.v.position);
    o.v.normal = object_normal(instance, normal);
    o.v.uv = uv;
    o.v.object = object_ref(instance);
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
float4 normals(Varyings i) : SV_Target0
{
    return float4(display_referred(normalize(i.normal) * 0.5 + 0.5), 1.0);
}

[shader("fragment")]
float4 overdraw(Varyings i) : SV_Target0
{
    return float4(display_referred(float3(0.125)), 1.0);
}

// What the camera gets without the point and spot lights: of the sun, the sky and the material.
float3 far_light(Surface s, Material m)
{
    float3 color = float3(0.0);
    if (scene.light_direction.w > 0.5)
    {
        color = direct_light(
            s, normalize(-scene.light_direction.xyz), scene.light_illuminance.rgb);
    }
    float3 hemisphere =
        lerp(scene.sky_ground.rgb, scene.sky_zenith.rgb, s.normal.y * 0.5 + 0.5);
    return color + (hemisphere * (s.diffuse + s.f0 * (1.0 - m.roughness) * 0.5) + m.emissive);
}

// Two functions, not one with a flag: a view without point and spot lights does not have their loop
// in its shader, whatever a compiler makes of a branch that is never taken.
float4 shade(Varyings i)
{
    Material m = load_material(i.object, i.uv);
    if (m.unlit)
    {
        return float4(display_referred(m.base_color.rgb), 1.0);
    }
    return float4(far_light(lit_surface(i.position, normalize(i.normal), m), m), 1.0);
}

float4 shade_with_lights(Varyings i, float4 pixel)
{
    Material m = load_material(i.object, i.uv);
    if (m.unlit)
    {
        return float4(display_referred(m.base_color.rgb), 1.0);
    }
    Surface s = lit_surface(i.position, normalize(i.normal), m);
    float3 color = far_light(s, m) + local_lights(s, pixel.xy);
    // The largest number of the target: next to a lamp there is more light.
    return float4(min(color, 65504.0), 1.0);
}

[shader("fragment")]
float4 fs(Varyings i) : SV_Target0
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
IdsOut fs_ids(Varyings i)
{
    IdsOut o;
    o.color = shade(i);
    o.object = object_id(i.object);
    return o;
}

[shader("fragment")]
float4 fs_lights(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    return shade_with_lights(i, pixel);
}

[shader("fragment")]
IdsOut fs_lights_ids(float4 pixel : SV_Position, Varyings i)
{
    IdsOut o;
    o.color = shade_with_lights(i, pixel);
    o.object = object_id(i.object);
    return o;
}

// How many lights the pixel's cluster has: blue, green, red at 32, white when it is full.
[shader("fragment")]
float4 lights_per_cluster(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    uint count = lights_at(i.position, pixel.xy).count;
    float t = saturate(log2(float(count) + 1.0) / 5.0);
    float3 color = float3(saturate(2.0 * t - 1.0), 1.0 - abs(2.0 * t - 1.0), saturate(1.0 - 2.0 * t));
    color = count == 0u ? float3(0.0) : color;
    color = count != 0u && cluster_is_full(count) ? float3(1.0) : color;
    return float4(display_referred(color), 1.0);
}
