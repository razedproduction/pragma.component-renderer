// Empties a tile of the shadow atlas, or a part of it (DECISIONS.md #170). The viewport is the tile.

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    float2 at = float2((vertex << 1u) & 2u, vertex & 2u);
    return float4(at * 2.0 - 1.0, 0.0, 1.0);
}
