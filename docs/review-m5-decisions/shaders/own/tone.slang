// An output of its own in place of the built-in tone curves: four levels for each channel.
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
    float4 texel = scene.Load(int3(int2(position.xy - view.viewport.xy), 0));
    float3 light = max(texel.rgb * view.exposure, 0.0);
    float3 toned = pow(light / (1.0 + light), 1.0 / 2.2);
    toned = pow(floor(toned * 6.0 + 0.5) / 6.0, 2.2);
    return float4(texel.a > 0.0 ? toned : saturate(light), 1.0);
}
