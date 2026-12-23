// The output pass: HDR scene color to the surface, with the view's exposure.
import pragma.fullscreen;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float4> scene;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

[shader("fragment")]
float4 fs(float4 position : SV_Position) : SV_Target0
{
    int2 pixel = int2(position.xy - view.viewport.xy);
    float3 color = scene.Load(int3(pixel, 0)).rgb * view.exposure;
    // Tonemapping is the post-processing feature's (M3); without it, clamp.
    return float4(clamp(color, 0.0, 1.0), 1.0);
}
