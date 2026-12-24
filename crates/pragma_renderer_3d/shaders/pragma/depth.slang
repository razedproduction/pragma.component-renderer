// The depth prepass: the place of each vertex and nothing else. Every entry takes the same steps to
// the clip position as its counterpart in `lit.slang`, and both mark it invariant: the opaque pass
// then finds its own depth to the bit. The variant FADE leaves out the same pixels as that of the lit
// shader; the other one has no fragment stage.
#ifndef FADE
#define FADE 0
#endif
import pragma.draw3d;
import pragma.view;

struct DepthOut
{
    [[vk::invariant]] float4 clip : SV_Position;
#if FADE
    nointerpolation uint detail : DETAIL;
#endif
};

DepthOut project(uint instance, float3 position)
{
    DepthOut o;
    o.clip = clip_position(object_position(instance, position));
#if FADE
    o.detail = object_detail(instance);
#endif
    return o;
}

DepthOut project_skinned(uint instance, float3 position, uint4 joints, float4 weights)
{
    return project(instance, skin_position(skin_matrix(instance, joints, weights), position));
}

[shader("vertex")]
DepthOut vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position)
{
    return project(instance, position.xyz);
}

[shader("vertex")]
DepthOut vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position)
{
    return project(instance, position);
}

[shader("vertex")]
DepthOut vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights)
{
    return project_skinned(instance, unpack_position(instance, position.xyz), joints, weights);
}

[shader("vertex")]
DepthOut vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights)
{
    return project_skinned(instance, position, joints, weights);
}

#if FADE

[shader("fragment")]
void fs(DepthOut i)
{
    if (faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
}

#endif
