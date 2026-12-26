// A height field between two states of a solver, or an analytic one while there is no solver.
// Vertices come from the index alone: two triangles for every square between four cells.
import demo.heights;
import pragma.view;

struct Surface
{
    /// Camera-relative low corner, and the side length.
    float4 place;
    /// From the previous (0) to the current state (1); negative without a solver.
    float alpha;
    /// Seconds, for the analytic surface.
    float time;
    float2 unused;
};

[[vk::binding(0, 1)]] ConstantBuffer<Surface> surface;
[[vk::binding(1, 1)]] StructuredBuffer<float2> previous;
[[vk::binding(2, 1)]] StructuredBuffer<float2> current;

float height(int2 at)
{
    uint2 p = uint2(clamp(at, int2(0), int2(int(GRID) - 1)));
    if (surface.alpha < 0.0)
    {
        return 0.06 * sin(float(p.x) * 0.35 + surface.time * 2.0);
    }
    return lerp(previous[cell(p)].x, current[cell(p)].x, surface.alpha);
}

struct VertexOut
{
    float4 clip : SV_Position;
    float3 normal : NORMAL;
};

// The corner of a square that each of the six vertices of its two triangles is at: a bit for each.
static const uint2 CORNERS = uint2(0x2cu, 0x32u);

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    uint square = vertex / 6u;
    int2 at = int2(uint2(square % (GRID - 1u), square / (GRID - 1u)) + ((CORNERS >> (vertex % 6u)) & 1u));
    float size = surface.place.w / float(GRID - 1u);
    float3 p = surface.place.xyz + float3(float(at.x) * size, height(at), float(at.y) * size);
    VertexOut o;
    o.clip = clip_position(p);
    o.normal = float3(
        height(at - int2(1, 0)) - height(at + int2(1, 0)), 2.0 * size,
        height(at - int2(0, 1)) - height(at + int2(0, 1)));
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    float light = saturate(dot(normalize(i.normal), normalize(float3(0.5, 0.7, 0.3))));
    // The analytic surface is grey, so that a picture tells which one it shows.
    float3 tint = surface.alpha < 0.0 ? float3(0.5) : float3(0.1, 0.45, 0.7);
    return float4(display_referred(tint * (0.15 + light)), 1.0);
}
