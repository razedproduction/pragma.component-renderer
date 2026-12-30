// The pictures of an impostor (DECISIONS.md #205): the mesh from the side of each instance, all of them into one
// texture of the grid. CAPTURE is for materials with maps, LIGHT for those with light of their own.
#ifndef LIGHT
#define LIGHT 0
#endif
#ifndef CAPTURE
#define CAPTURE 0
#endif
import pragma.draw3d;
import pragma.impostor_grid;
import pragma.material;
#if CAPTURE
import pragma.maps;
#endif

// `Job::bytes` in `impostors.rs`.
struct Capture
{
    // The middle of the bounds; one over the radius.
    float4 middle;
    // What makes positions of those of the vertices.
    float4 first;
    float4 size;
    // What the light of the material is divided by; then its index.
    float light;
    uint material;
    float2 unused;
};

// Beside the scene, which some of the imported modules name.
[[vk::binding(15, 1)]] ConstantBuffer<Capture> capture;

struct Placed
{
    float4 clip : SV_Position;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
    float height : HEIGHT;
#if CAPTURE
    MapFrame frame : MAP_FRAME;
#endif
};

#if CAPTURE
#define TANGENT , [[vk::location(5)]] int2 tangent
#else
#define TANGENT
#endif

Placed place(uint picture, float3 raw, float3 normal, float2 uv)
{
    float3 p = (capture.first.xyz + raw * capture.size.xyz - capture.middle.xyz) * capture.middle.w;
    uint2 node = uint2(picture % GRID, picture / GRID);
    Side side = side_at(node);
    float2 inside = float2(dot(p, side.right), dot(p, side.up)) * FILLED;
    float2 at = (float2(node) * 2.0 + 1.0 + float2(inside.x, -inside.y)) / float(GRID) - 1.0;
    Placed o;
    o.height = dot(p, side.towards) * 0.5 + 0.5;
    o.clip = float4(at.x, -at.y, o.height, 1.0);
    o.normal = normal;
    o.uv = uv;
    return o;
}

[shader("vertex")]
Placed vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal, [[vk::location(2)]] float2 uv TANGENT)
{
    Placed o = place(instance, position.xyz, vertex_normal(normal), uv);
#if CAPTURE
    o.frame = map_frame(instance, capture.first.xyz + position.xyz * capture.size.xyz, vertex_normal(normal),
        vertex_tangent(tangent));
#endif
    return o;
}

[shader("vertex")]
Placed vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position,
    [[vk::location(1)]] float2 normal, [[vk::location(2)]] float2 uv TANGENT)
{
    Placed o = place(instance, position, vertex_normal(normal), uv);
#if CAPTURE
    o.frame = map_frame(instance, position, vertex_normal(normal), vertex_tangent(tangent));
#endif
    return o;
}

struct Pictures
{
    float4 height : SV_Target0;
    float4 base : SV_Target1;
    float4 normal : SV_Target2;
#if LIGHT
    float4 light : SV_Target3;
#endif
};

[shader("fragment")]
Pictures fs(Placed i)
{
    ObjectRef object = only_material(capture.material);
#if CAPTURE
    ShadingPoint p = mapped_point(object, float3(0.0), i.normal, i.frame, i.uv, i.clip.xy, 1.0);
    float occlusion = p.occlusion;
#else
    ShadingPoint p = shading_point(object, float3(0.0), i.normal, i.uv, i.clip.xy);
    float occlusion = 1.0;
#endif
    Material m = p.material;
    if (m.base_color.a < alpha_cutoff(object))
    {
        discard;
    }
    // All of them count in full here: the smaller levels have their sums.
    Pictures o;
    o.height = float4(i.height, 1.0, m.roughness, m.metallic);
    o.base = float4(m.base_color.rgb, occlusion);
    o.normal = float4(p.normal() * 0.5 + 0.5, 1.0);
#if LIGHT
    o.light = float4(m.emissive * capture.light, 1.0);
#endif
    return o;
}
