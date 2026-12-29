// Empties a tile of the shadow atlas, or fills it with what does not move (DECISIONS.md #170). The viewport
// is the tile.
import pragma.numbers;

[[vk::binding(0, 0)]] Texture2D<float> cached;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    float2 at = float2((vertex << 1u) & 2u, vertex & 2u);
    return float4(at * 2.0 - 1.0, 0.0, 1.0);
}

// From the same place of the atlas of what does not move.
[shader("fragment")]
float fs_copy(float4 pixel : SV_Position) : SV_Depth
{
    return cached.Load(int3(pixel_at(pixel.xy), 0));
}
