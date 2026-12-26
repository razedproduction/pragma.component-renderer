// The depth prepass: the place of each vertex and nothing else. Every entry takes the same steps to
// the clip position as its counterpart in `lit.slang`, and both mark it invariant: the opaque pass
// then finds its own depth to the bit. The variant FADE leaves out the same pixels as that of the lit
// shader; the other one has no fragment stage.
//
// ALPHA is for materials with holes (DECISIONS.md #169): it reads the alpha of the material, and has FADE
// in it.
#ifndef ALPHA
#define ALPHA 0
#endif
#if ALPHA
#define FADE 1
#endif
#ifndef FADE
#define FADE 0
#endif
import pragma.draw3d;
import pragma.view;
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
#if FADE
    nointerpolation uint detail : DETAIL;
#endif
#if ALPHA
    float2 uv : TEXCOORD;
    ObjectRef object : OBJECT;
#endif
};

DepthOut project(uint instance, float3 position UV_PARAMETER)
{
    DepthOut o;
    o.clip = clip_position(object_position(instance, position));
#if FADE
    o.detail = object_detail(instance);
#endif
#if ALPHA
    o.uv = uv;
    o.object = object_ref(instance);
#endif
    return o;
}

DepthOut project_skinned(uint instance, float3 position, uint4 joints, float4 weights UV_PARAMETER)
{
    return project(instance, skin_position(skin_matrix(instance, joints, weights), position) UV);
}

[shader("vertex")]
DepthOut vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position UV_INPUT)
{
    return project(instance, position.xyz UV);
}

[shader("vertex")]
DepthOut vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position UV_INPUT)
{
    return project(instance, position UV);
}

[shader("vertex")]
DepthOut vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    return project_skinned(instance, unpack_position(instance, position.xyz), joints, weights UV);
}

[shader("vertex")]
DepthOut vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    return project_skinned(instance, position, joints, weights UV);
}

#if FADE

[shader("fragment")]
void fs(DepthOut i)
{
#if ALPHA
    if (material_alpha(i.object, i.uv) < alpha_cutoff(i.object))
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
