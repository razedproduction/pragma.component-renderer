// The smaller levels of the pictures of an impostor (DECISIONS.md #205). Everything is times the coverage, so the mean of
// four texels is that of what is there. LIGHT is for materials with light of their own.
#ifndef LIGHT
#define LIGHT 0
#endif

[[vk::binding(0, 0)]] Texture2D<float4> height_map;
[[vk::binding(1, 0)]] Texture2D<float4> base_map;
[[vk::binding(2, 0)]] Texture2D<float4> normal_map;
#if LIGHT
[[vk::binding(3, 0)]] Texture2D<float4> light_map;
#endif

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return float4(vertex == 1u ? 3.0 : -1.0, vertex == 2u ? 3.0 : -1.0, 0.0, 1.0);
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

float4 mean(Texture2D<float4> map, int2 at)
{
    return (map.Load(int3(at, 0)) + map.Load(int3(at + int2(1, 0), 0)) + map.Load(int3(at + int2(0, 1), 0))
        + map.Load(int3(at + int2(1, 1), 0))) * 0.25;
}

[shader("fragment")]
Pictures fs(float4 pixel : SV_Position)
{
    int2 at = int2(pixel.xy) * 2;
    Pictures o;
    o.height = mean(height_map, at);
    o.base = mean(base_map, at);
    o.normal = mean(normal_map, at);
#if LIGHT
    o.light = mean(light_map, at);
#endif
    return o;
}
