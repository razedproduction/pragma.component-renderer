// Selection outlines over the object-id target (DECISIONS.md #57).
import pragma.fullscreen;
import pragma.view;

struct OutlineHead
{
    // Display-referred colors of the groups; alpha is the opacity.
    float4 colors[4];
    // The width of each group in pixels.
    float4 widths;
    // x: the length of `groups`; y: the search radius in pixels.
    uint4 counts;
};

[[vk::binding(0, 1)]] Texture2D<uint> ids;
// Head and table are two bindings of one buffer: a structure that ends in a runtime array is
// outside what the native provider admits.
[[vk::binding(1, 1)]] StructuredBuffer<OutlineHead> head;
// Object index -> group + 1 (0: not outlined).
[[vk::binding(2, 1)]] StructuredBuffer<uint> groups;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

uint group_at(int2 pixel, int2 last)
{
    uint id = ids.Load(int3(clamp(pixel, 0, last), 0));
    if (id == 0u || id >= head[0].counts.x)
    {
        return 0u;
    }
    return groups[id];
}

// A pixel next to (within the width of) an outlined object, and not of the same group itself,
// gets the group's color; the edge is anti-aliased by distance. Lower groups win.
[shader("fragment")]
float4 fs(float4 position : SV_Position) : SV_Target0
{
    int2 pixel = int2(position.xy);
    uint2 size;
    ids.GetDimensions(size.x, size.y);
    int2 last = int2(size) - 1;
    uint own = group_at(pixel, last);
    // Visit the row-major neighborhood in one bounded loop. Nested loops with divergent
    // continues stalled WARP at the views_pick resize.
    // The upper bound is ceil(MAX_OUTLINE_WIDTH + 0.5).
    int radius = int(min(head[0].counts.y, 9u));
    int side = 2 * radius + 1;
    uint best = 0u;
    float coverage = 0.0;
    for (int i = 0; i < side * side; i++)
    {
        int2 delta = int2(i % side, i / side) - radius;
        uint group = group_at(pixel + delta, last);
        if (group != 0u && group != own)
        {
            float distance = length(float2(delta));
            float a = clamp(head[0].widths[group - 1u] + 0.5 - distance, 0.0, 1.0);
            if (a > 0.0
                && (best == 0u || group < best || (group == best && a > coverage)))
            {
                best = group;
                coverage = a;
            }
        }
    }
    if (best == 0u)
    {
        discard;
    }
    float4 color = head[0].colors[best - 1u];
    return float4(display_referred(color.rgb), color.a * coverage);
}
