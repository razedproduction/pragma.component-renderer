// The wireframe view: triangle edges from barycentrics, without line primitives.
import pragma.draw3d;
import pragma.vertices;
import pragma.view;

struct VertexOut
{
    [[vk::invariant]] float4 clip : SV_Position;
    float3 bary : BARYCENTRIC;
};

[shader("vertex")]
VertexOut vs(
    uint corner : SV_VulkanVertexID,
    uint instance : SV_VulkanInstanceID,
    // The mesh's index buffer.
    [[vk::location(0)]] uint vertex)
{
    VertexOut o;
    o.clip = clip_position(pull_position(instance, vertex));
    // A selection, not a store to o.bary[lane]: FXC (DX12) rejects a dynamically indexed store
    // into a vector output.
    uint lane = corner % 3u;
    o.bary = select(uint3(lane) == uint3(0u, 1u, 2u), float3(1.0), float3(0.0));
    return o;
}

[shader("fragment")]
float4 wire(VertexOut i) : SV_Target0
{
    float3 d = i.bary / max(fwidth(i.bary), 1e-6);
    float edge = 1.0 - smoothstep(0.25, 1.25, min(d.x, min(d.y, d.z)));
    return float4(display_referred(float3(edge)), 1.0);
}
