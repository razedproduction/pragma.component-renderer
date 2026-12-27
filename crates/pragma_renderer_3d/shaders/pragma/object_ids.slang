// The object ids of a view alone, with a depth of their own: for views whose picture moves within its pixels,
// where ids must not (DECISIONS.md #186). ALPHA is for materials with holes and for those that let light
// through.
#ifndef ALPHA
#define ALPHA 0
#endif
import pragma.draw3d;
import pragma.view;
#if ALPHA
import pragma.materials;
#define UV_INPUT , [[vk::location(2)]] float2 uv
#define UV , uv
#define UV_PARAMETER , float2 uv
#else
#define UV_INPUT
#define UV
#define UV_PARAMETER
#endif

struct Placed
{
    float4 clip : SV_Position;
#if ALPHA
    float2 uv : TEXCOORD;
#endif
    ObjectRef object : OBJECT;
};

Placed place(uint instance, float3 position UV_PARAMETER)
{
    Placed o;
    o.clip = clip_position(object_position(instance, position));
#if ALPHA
    o.uv = uv;
#endif
    o.object = object_ref(instance);
    return o;
}

[shader("vertex")]
Placed vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position UV_INPUT)
{
    return place(instance, position.xyz UV);
}

[shader("vertex")]
Placed vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position UV_INPUT)
{
    return place(instance, position UV);
}

[shader("vertex")]
Placed vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    float4x4 skin = skin_matrix(instance, joints, weights);
    return place(instance, skin_position(skin, unpack_position(instance, position.xyz)) UV);
}

[shader("vertex")]
Placed vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    return place(instance, skin_position(skin_matrix(instance, joints, weights), position) UV);
}

#if ALPHA

[shader("fragment")]
uint fs_mask(Placed i) : SV_Target0
{
    if (material_alpha(i.object, i.uv) < alpha_cutoff(i.object))
    {
        discard;
    }
    return object_id(i.object);
}

// Whether it is picked: where it is rather there than not.
[shader("fragment")]
uint fs_blend(Placed i) : SV_Target0
{
    if (material_alpha(i.object, i.uv) < 0.5)
    {
        discard;
    }
    return object_id(i.object);
}

#else

[shader("fragment")]
uint fs(Placed i) : SV_Target0
{
    return object_id(i.object);
}

#endif
