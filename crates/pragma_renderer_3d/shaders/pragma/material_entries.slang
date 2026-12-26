// The entry points of a material type (DECISIONS.md #100). Not a module: a root defines MATERIAL, the name
// of a struct that implements `IMaterialShader`, and includes this. The built-in material does as well.
//
//     MATERIAL_TWO_SIDED 1    the normal is turned towards the camera; for `MaterialType::two_sided`
//     MATERIAL_MAPS 1         the maps of the material and `pragma.maps`; for `MaterialType::with_maps`
//
// Compile the root without definitions, with FADE, with INPUTS and with both. FADE is for objects between
// two levels of detail: `discard` costs early depth tests, and the pixel is a read more, so the others do
// not pay for them (DECISIONS.md #95). INPUTS is for views with lighting inputs (DECISIONS.md #98). For the
// quality tier `Low` compile all of them once more with TIER_LOW (DECISIONS.md #128); without those a type is
// drawn with the others there.
//
// ALPHA, alone and with INPUTS, is for materials whose alpha cuts holes or lets light through (DECISIONS.md
// #169): it has FADE in it. Without it such materials are drawn as built in.
//
// SHADOWS, alone, with FADE and with ALPHA, is for views with shadows (DECISIONS.md #170). It has the
// lighting inputs in it, so there is none with INPUTS. Without it shadows do not fall on the type.
#ifndef SHADOWS
#define SHADOWS 0
#endif
#ifndef ALPHA
#define ALPHA 0
#endif
#if ALPHA
#define FADE 1
#endif
#ifndef FADE
#define FADE 0
#endif
#ifndef INPUTS
#define INPUTS 0
#endif
#ifndef MATERIAL_TWO_SIDED
#define MATERIAL_TWO_SIDED 0
#endif
#ifndef MATERIAL_MAPS
#define MATERIAL_MAPS 0
#endif
// Whether the shader reads the pixel also in views without lights: the built-in one does not.
#ifndef MATERIAL_READS_PIXEL
#define MATERIAL_READS_PIXEL 1
#endif
import pragma.material;
#if MATERIAL_MAPS
import pragma.maps;
#endif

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
#if MATERIAL_MAPS
    MapFrame frame : MAP_FRAME;
#endif
    ObjectRef object : OBJECT;
};

// The tangent is an attribute only of shaders with maps.
#if MATERIAL_MAPS
#define MATERIAL_TANGENT_INPUT , [[vk::location(5)]] int2 tangent
#define MATERIAL_TANGENT_PARAMETER , int2 tangent
#define MATERIAL_TANGENT , tangent
#else
#define MATERIAL_TANGENT_INPUT
#define MATERIAL_TANGENT_PARAMETER
#define MATERIAL_TANGENT
#endif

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

VertexOut project_skinned(uint instance, float3 position, float3 normal, float2 uv, uint4 joints,
    float4 weights MATERIAL_TANGENT_PARAMETER)
{
    float4x4 skin = skin_matrix(instance, joints, weights);
#if MATERIAL_MAPS
    float3 moved = skin_position(skin, position);
    float3 turned = skin_normal(skin, normal);
    VertexOut o = project(instance, moved, turned, uv);
    o.v.frame = map_frame_skinned(instance, skin, moved, turned, normal, vertex_tangent(tangent));
    return o;
#else
    return project(instance, skin_position(skin, position), skin_normal(skin, normal), uv);
#endif
}

// One vertex entry per vertex layout of `GpuMesh`: compact or wide positions, with or without joints.
[shader("vertex")]
VertexOut vs(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv MATERIAL_TANGENT_INPUT)
{
    VertexOut o = project(instance, position.xyz, vertex_normal(normal), uv);
#if MATERIAL_MAPS
    o.v.frame = map_frame(instance, unpack_position(instance, position.xyz), vertex_normal(normal),
        vertex_tangent(tangent));
#endif
    return o;
}

[shader("vertex")]
VertexOut vs_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv MATERIAL_TANGENT_INPUT)
{
    VertexOut o = project(instance, position, vertex_normal(normal), uv);
#if MATERIAL_MAPS
    o.v.frame = map_frame(instance, position, vertex_normal(normal), vertex_tangent(tangent));
#endif
    return o;
}

[shader("vertex")]
VertexOut vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights MATERIAL_TANGENT_INPUT)
{
    float3 unpacked = unpack_position(instance, position.xyz);
    return project_skinned(
        instance, unpacked, vertex_normal(normal), uv, joints, weights MATERIAL_TANGENT);
}

[shader("vertex")]
VertexOut vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(1)]] float2 normal,
    [[vk::location(2)]] float2 uv,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights MATERIAL_TANGENT_INPUT)
{
    return project_skinned(
        instance, position, vertex_normal(normal), uv, joints, weights MATERIAL_TANGENT);
}

#if MATERIAL_TWO_SIDED
#define MATERIAL_FACE , bool front : SV_IsFrontFace
#define MATERIAL_FACING(normal) (front ? (normal) : -(normal))
#else
#define MATERIAL_FACE
#define MATERIAL_FACING(normal) (normal)
#endif
// What `material_color` gets: the normal on the side that is seen, or with maps only the side.
#if MATERIAL_MAPS
#define MATERIAL_SEEN(i) MATERIAL_FACING(1.0)
#else
#define MATERIAL_SEEN(i) MATERIAL_FACING((i).normal)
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

#if MATERIAL_MAPS
float4 material_color<let LIGHTS : bool>(Varyings i, float side, float2 pixel)
{
    ShadingPoint p = mapped_point(i.object, i.position, i.normal, i.frame, i.uv, pixel, side);
#else
float4 material_color<let LIGHTS : bool>(Varyings i, float3 facing, float2 pixel)
{
    ShadingPoint p = shading_point(i.object, i.position, facing, i.uv, pixel);
#endif
#if ALPHA
    // Everything of the material is sampled by now: `discard` ends the derivatives.
    if (p.material.base_color.a < alpha_cutoff(i.object))
    {
        discard;
    }
#endif
    float3 color = MATERIAL::shade<LIGHTS>(p);
    // The largest number of the target: next to a lamp there is more light.
    color = LIGHTS ? min(color, 65504.0) : color;
    // An unlit material is shown as given, so the tone curve is not for it (DECISIONS.md #113).
    return sample_color(fogged(float4(color, p.material.unlit ? 0.0 : 1.0), i.position));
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
    return material_color<false>(i, MATERIAL_SEEN(i), MATERIAL_PIXEL);
}

// With the view's object-id target (DECISIONS.md #36, #57).
[shader("fragment")]
IdsOut fs_ids(MATERIAL_PIXEL_INPUT Varyings i MATERIAL_FACE)
{
    MATERIAL_FADE(i, pixel)
    IdsOut o;
    o.color = material_color<false>(i, MATERIAL_SEEN(i), MATERIAL_PIXEL);
    o.object = object_id(i.object);
    return o;
}

[shader("fragment")]
float4 fs_lights(float4 pixel : SV_Position, Varyings i MATERIAL_FACE) : SV_Target0
{
    MATERIAL_FADE(i, pixel)
    return material_color<true>(i, MATERIAL_SEEN(i), pixel.xy);
}

[shader("fragment")]
IdsOut fs_lights_ids(float4 pixel : SV_Position, Varyings i MATERIAL_FACE)
{
    MATERIAL_FADE(i, pixel)
    IdsOut o;
    o.color = material_color<true>(i, MATERIAL_SEEN(i), pixel.xy);
    o.object = object_id(i.object);
    return o;
}

#if ALPHA

// Over what is there, for a target that takes `One` of this and `OneMinusSrcAlpha` of what it has.
[shader("fragment")]
float4 fs_blend(float4 pixel : SV_Position, Varyings i MATERIAL_FACE) : SV_Target0
{
    MATERIAL_FADE(i, pixel)
    float4 color = material_color<true>(i, MATERIAL_SEEN(i), pixel.xy);
    float opacity = material_alpha(i.object, i.uv);
    return float4(color.rgb * opacity, opacity);
}

// Whether it is picked: where it is rather there than not, as with sprites.
[shader("fragment")]
uint fs_blend_ids(float4 pixel : SV_Position, Varyings i) : SV_Target0
{
    float opacity = material_alpha(i.object, i.uv);
    MATERIAL_FADE(i, pixel)
    if (opacity < 0.5)
    {
        discard;
    }
    return object_id(i.object);
}

#endif
