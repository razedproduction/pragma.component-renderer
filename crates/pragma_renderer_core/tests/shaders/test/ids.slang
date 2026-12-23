// Draws only where the vertex and instance indices include the draw's first vertex and instance.
struct VertexOut
{
    float4 clip : SV_Position;
    nointerpolation uint2 first : FIRST;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID, uint instance : SV_VulkanInstanceID)
{
    // The test draws vertices 6..9: corners 0, 1, 2 of a triangle over the whole target.
    uint corner = vertex % 3u;
    VertexOut o;
    o.clip = float4(float(corner & 1u) * 4.0 - 1.0, float(corner >> 1u) * 4.0 - 1.0, 0.0, 1.0);
    o.first = uint2(vertex - corner, instance);
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return float4(float2(i.first) / 255.0, 0.0, 1.0);
}
