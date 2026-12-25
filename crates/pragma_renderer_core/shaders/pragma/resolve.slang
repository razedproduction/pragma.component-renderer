// The last step from four samples to one (DECISIONS.md #133): the fixed function took the mean of colors
// that `sample_color` weighed; this divides by the mean of the weights.
import pragma.fullscreen;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float4> weighed;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

[shader("fragment")]
float4 fs(float4 position : SV_Position) : SV_Target0
{
    float4 mean = weighed.Load(int3(int2(position.xy), 0));
    // Light of the scene has its weight as alpha, to the last bit. Where some of the pixel is shown as
    // given, alpha is less; the mean of the weights then comes from the brightness.
    float whole = 1.0 - sample_brightness(mean.rgb);
    float weight = whole - mean.a > 1.0 / 256.0 ? whole : mean.a;
    weight = weight > 0.0 ? weight : 1.0 / 256.0;
    return float4(min(mean.rgb / weight, 65504.0), saturate(mean.a / weight));
}
