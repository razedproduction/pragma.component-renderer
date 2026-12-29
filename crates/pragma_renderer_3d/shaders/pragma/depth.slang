// The depth prepass: the place of each vertex and nothing else. Every entry takes the same steps to
// the clip position as its counterpart in `lit.slang`, and both mark it invariant: the opaque pass
// then finds its own depth to the bit. The variant FADE leaves out the same pixels as that of the lit
// shader; the other one has no fragment stage.
//
// ALPHA is for materials with holes (DECISIONS.md #169): it reads the alpha of the material, and has FADE
// in it.
//
// NORMALS writes the normals of the meshes as well, for who asked for them (DECISIONS.md #174).
#ifndef ALPHA
#define ALPHA 0
#endif
#ifndef NORMALS
#define NORMALS 0
#endif
#if ALPHA
#define FADE 1
#endif
#ifndef FADE
#define FADE 0
#endif
import pragma.draw3d;
import pragma.numbers;
import pragma.view;
#if NORMALS
import pragma.normals;
#define NORMAL_INPUT , [[vk::location(1)]] float2 normal
#define NORMAL_PARAMETER , float3 normal
#define TURNED , vertex_normal(normal)
#define SKINNED_TURNED , skin_normal(skin, normal)
#else
#define NORMAL_INPUT
#define NORMAL_PARAMETER
#define TURNED
#define SKINNED_TURNED
#endif
#if ALPHA
import pragma.materials;
#define UV_INPUT , [[vk::location(2)]] float2 uv
#define UV_PARAMETER , float2 uv
#define UV , uv
#else
#define UV_INPUT
#define UV_PARAMETER
#define UV
#endif

struct DepthOut
{
    [[vk::invariant]] float4 clip : SV_Position;
#if NORMALS
    float3 normal : NORMAL;
#endif
#if FADE
    nointerpolation uint detail : DETAIL;
#endif
#if ALPHA
    float2 uv : TEXCOORD;
    ObjectRef object : OBJECT;
#endif
};

DepthOut project(uint instance, float3 position NORMAL_PARAMETER UV_PARAMETER)
{
    DepthOut o;
    o.clip = clip_position(object_position(instance, position));
#if NORMALS
    o.normal = object_normal(instance, normal);
#endif
#if FADE
    o.detail = object_detail(instance);
#endif
#if ALPHA
    o.uv = uv;
    o.object = object_ref(instance);
#endif
    return o;
}

DepthOut project_skinned(
    uint instance, float3 position, uint4 joints, float4 weights NORMAL_PARAMETER UV_PARAMETER)
{
    float4x4 skin = skin_matrix(instance, joints, weights);
    return project(instance, skin_position(skin, position) SKINNED_TURNED UV);
}

[shader("vertex")]
DepthOut vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position NORMAL_INPUT UV_INPUT)
{
    return project(instance, position.xyz TURNED UV);
}

[shader("vertex")]
DepthOut vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position NORMAL_INPUT UV_INPUT)
{
    return project(instance, position TURNED UV);
}

[shader("vertex")]
DepthOut vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights NORMAL_INPUT UV_INPUT)
{
    return project_skinned(
        instance, unpack_position(instance, position.xyz), joints, weights TURNED UV);
}

[shader("vertex")]
DepthOut vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights NORMAL_INPUT UV_INPUT)
{
    return project_skinned(instance, position, joints, weights TURNED UV);
}

#if NORMALS

// Of a surface with two sides the one that is seen.
[shader("fragment")]
float4 fs(DepthOut i, bool front : SV_IsFrontFace) : SV_Target0
{
#if ALPHA
    if (material_alpha(i.object, i.uv) < alpha_cutoff(i.object))
    {
        discard;
    }
#endif
#if FADE
    if (faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
#endif
    float3 normal = mul((float3x3)view.view, i.normal);
    return encode_normal(normalize(front ? normal : -normal));
}

#elif FADE

[shader("fragment")]
void fs(DepthOut i)
{
#if ALPHA
    // As dense as the surface is opaque (DECISIONS.md #188), and for others in other places.
    uint shift = object_id(i.object) * 3u + object_material(i.object);
    float order = float(pattern(uint2(pixel_at(i.clip.xy)) + uint2(shift, shift >> 3u))) + 0.5;
    float cutoff = pattern_shadow(i.object) ? order / 64.0 : alpha_cutoff(i.object);
    if (material_alpha(i.object, i.uv) < cutoff)
    {
        discard;
    }
#endif
    if (faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
}

#endif
