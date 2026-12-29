// The last step from four samples to one (DECISIONS.md #133): the fixed function took the mean of colors
// that `sample_color` weighed; this divides by the mean of the weights.
import pragma.fullscreen;
import pragma.numbers;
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
    float4 mean = weighed.Load(int3(pixel_at(position.xy), 0));
    float weight = max(1.0 - sample_brightness(mean.rgb), 1.0 / 1024.0);
    // Nothing for light of the scene, whose alpha is its weight, to the last bit. A sample that is shown as
    // given adds 1 and its weight, which is 0.5 to 1 for all that a display can show.
    float given = weight - mean.a;
    if (given < 1.0 / 256.0 && mean.a > 0.0)
    {
        return float4(min(mean.rgb / mean.a, 65504.0), 1.0);
    }
    return float4(min(mean.rgb / weight, 65504.0), 1.0 - saturate(given / 1.5));
}
