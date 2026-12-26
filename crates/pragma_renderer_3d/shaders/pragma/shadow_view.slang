// The shadow atlas in the lower left corner of a view, for `DebugView::ShadowAtlas`.
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float> atlas;

struct Corner
{
    float4 clip : SV_Position;
    float2 uv : TEXCOORD;
};

// The viewport is the square.
[shader("vertex")]
Corner vs(uint vertex : SV_VulkanVertexID)
{
    float2 at = float2((vertex << 1u) & 2u, vertex & 2u);
    Corner o;
    o.uv = float2(at.x, 1.0 - at.y);
    o.clip = float4(at * 2.0 - 1.0, 0.0, 1.0);
    return o;
}

[shader("fragment")]
float4 fs(Corner i) : SV_Target0
{
    uint2 size;
    atlas.GetDimensions(size.x, size.y);
    // A little off, so that no pixel is right between two texels.
    float depth = atlas.Load(int3(int2(i.uv * float2(size) + 0.25), 0));
    // The depth of a lamp is one over the distance: the root shows more of it.
    float3 color = depth == 0.0 ? float3(0.02, 0.05, 0.12) : float3(sqrt(depth));
    return display_color(color);
}
