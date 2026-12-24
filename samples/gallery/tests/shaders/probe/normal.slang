// Writes down what `pragma.screen` finds in a depth target, for every pixel.
import pragma.screen;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float> depth_target;
[[vk::binding(1, 1)]] RWStructuredBuffer<float4> found;

[shader("compute")]
[numthreads(4, 4, 1)]
void read_normals(uint3 id : SV_DispatchThreadID)
{
    uint2 size = uint2(view.viewport.zw);
    float depth = depth_target.Load(int3(id.xy, 0));
    if (any(id.xy >= size) || depth <= 0.0)
    {
        return;
    }
    float3 position = screen_position(float2(id.xy) + 0.5, depth);
    uint at = (id.y * size.x + id.x) * 2;
    found[at] = float4(position, 1.0);
    found[at + 1] = float4(screen_normal(depth_target, int2(id.xy), position), 1.0);
}
