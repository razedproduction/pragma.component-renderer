// The entry points of a material type (DECISIONS.md #100). Not a module: a root defines MATERIAL, the name
// of a struct that implements `IMaterialShader`, and includes this. The built-in material does as well.
//
//     MATERIAL_TWO_SIDED 1    the normal is turned towards the camera; for `MaterialType::two_sided`
//
// Compile the root without definitions, with FADE, with INPUTS and with both. FADE is for objects between
// two levels of detail: `discard` costs early depth tests, and the pixel is a read more, so the others do
// not pay for them (DECISIONS.md #95). INPUTS is for views with lighting inputs (DECISIONS.md #98).
#ifndef FADE
#define FADE 0
#endif
#ifndef INPUTS
#define INPUTS 0
#endif
#ifndef MATERIAL_TWO_SIDED
#define MATERIAL_TWO_SIDED 0
#endif
// Whether the shader reads the pixel also in views without lights: the built-in one does not.
#ifndef MATERIAL_READS_PIXEL
#define MATERIAL_READS_PIXEL 1
#endif
import pragma.material;

// What a fragment gets. The pixel is not in here: an entry that asks for it, as those with lights do,
// would otherwise make the compiler load it in all of them.
struct Varyings
{
    // Camera-relative.
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
#if FADE
    nointerpolation uint detail : DETAIL;
#endif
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
#if FADE
    o.v.detail = object_detail(instance);
#endif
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

#if MATERIAL_TWO_SIDED
#define MATERIAL_FACE , bool front : SV_IsFrontFace
#define MATERIAL_FACING(normal) (front ? (normal) : -(normal))
#else
#define MATERIAL_FACE
#define MATERIAL_FACING(normal) (normal)
#endif
// The pixel is a parameter only of those that read it.
#if FADE || INPUTS || MATERIAL_READS_PIXEL
#define MATERIAL_PIXEL_INPUT float4 pixel : SV_Position,
#define MATERIAL_PIXEL pixel.xy
#else
#define MATERIAL_PIXEL_INPUT
#define MATERIAL_PIXEL float2(0.0)
#endif
#if FADE
// The pixels of the other level.
#define MATERIAL_FADE(i, at) if (faded_out((i).detail, (at).xy)) { discard; }
#else
#define MATERIAL_FADE(i, at)
#endif

float4 material_color<let LIGHTS : bool>(Varyings i, float3 facing, float2 pixel)
{
    ShadingPoint p = shading_point(i.object, i.position, facing, i.uv, pixel);
    float3 color = MATERIAL::shade<LIGHTS>(p);
    // The largest number of the target: next to a lamp there is more light.
    color = LIGHTS ? min(color, 65504.0) : color;
    // An unlit material is shown as given, so the tone curve is not for it (DECISIONS.md #113).
    return fogged(float4(color, p.material.unlit ? 0.0 : 1.0), i.position);
}

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
};

// Entries of their own for views with point and spot lights, not a flag: the others do not have the loop
// in their shader, whatever a compiler makes of a branch that is never taken (DECISIONS.md #88).
[shader("fragment")]
float4 fs(MATERIAL_PIXEL_INPUT Varyings i MATERIAL_FACE) : SV_Target0
{
    MATERIAL_FADE(i, pixel)
    return material_color<false>(i, MATERIAL_FACING(i.normal), MATERIAL_PIXEL);
}

// With the view's object-id target (DECISIONS.md #36, #57).
[shader("fragment")]
IdsOut fs_ids(MATERIAL_PIXEL_INPUT Varyings i MATERIAL_FACE)
{
    MATERIAL_FADE(i, pixel)
    IdsOut o;
    o.color = material_color<false>(i, MATERIAL_FACING(i.normal), MATERIAL_PIXEL);
    o.object = object_id(i.object);
    return o;
}

[shader("fragment")]
float4 fs_lights(float4 pixel : SV_Position, Varyings i MATERIAL_FACE) : SV_Target0
{
    MATERIAL_FADE(i, pixel)
    return material_color<true>(i, MATERIAL_FACING(i.normal), pixel.xy);
}

[shader("fragment")]
IdsOut fs_lights_ids(float4 pixel : SV_Position, Varyings i MATERIAL_FACE)
{
    MATERIAL_FADE(i, pixel)
    IdsOut o;
    o.color = material_color<true>(i, MATERIAL_FACING(i.normal), pixel.xy);
    o.object = object_id(i.object);
    return o;
}
