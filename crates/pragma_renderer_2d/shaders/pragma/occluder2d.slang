// What stops light in 2D without being drawn: triangles in the axes of the view (DECISIONS.md #206).

struct Triangles
{
    // The first row in `rows`; each has two: a and b, then c.
    uint first;
    uint unused;
    // From units to normalized device coordinates.
    float2 scale;
};

struct Row
{
    float4 row;
};

[[vk::binding(0, 3)]] StructuredBuffer<Triangles> triangles;
[[vk::binding(2, 3)]] StructuredBuffer<Row> rows;

[shader("vertex")]
float4 vs(uint vertex: SV_VulkanVertexID) : SV_Position
{
    uint base = triangles[0].first + 2u * (vertex / 3u);
    float4 one = rows[base].row;
    float4 two = rows[base + 1u].row;
    uint corner = vertex % 3u;
    float2 at = corner == 0u ? one.xy : (corner == 1u ? one.zw : two.xy);
    // Without perspective, and along the axes of the view.
    return float4(at * triangles[0].scale, 0.5, 1.0);
}

[shader("fragment")]
float4 fs() : SV_Target0
{
    return 1.0;
}
