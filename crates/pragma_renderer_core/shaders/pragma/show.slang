// The finished picture into its window, in a frame of which somebody wants a screenshot (DECISIONS.md #189): texel
// for texel, and both have the same format, so that nothing changes.
import pragma.fullscreen;

[[vk::binding(0, 0)]] Texture2D<float4> picture;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

[shader("fragment")]
float4 fs(float4 position : SV_Position) : SV_Target0
{
    return picture.Load(int3(int2(position.xy), 0));
}
