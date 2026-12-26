// The light that bounces off patches, for each pixel of a view before its surfaces are lit: the position
// comes from the depth of this frame, and what is there from a table by place in the world. A real
// technique would read probes, voxels or a distance field at this point.
import pragma.draw3d;
import pragma.fullscreen;
import pragma.screen;
import pragma.shading;
import pragma.view;

[[vk::binding(0, 2)]] Texture2D<float> depth_target;

struct VertexOut
{
    float4 clip : SV_Position;
    // Where the patches of this view are in the ring's table, and how many: the first instance is their
    // place, the number of vertices says nothing.
    nointerpolation uint table : TABLE;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID, uint instance : SV_VulkanInstanceID)
{
    VertexOut o;
    o.clip = fullscreen_position(vertex);
    o.table = instance;
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    float depth = depth_target.Load(int3(int2(i.clip.xy), 0));
    if (depth == 0.0)
    {
        // The background.
        return float4(0.0);
    }
    float3 position = screen_position(i.clip.xy, depth);
    float3 normal = screen_normal(depth_target, int2(i.clip.xy), position);
    // The built-in ambient light stays, and the patches come on top.
    float3 light = ambient_radiance(normal, i.clip.xy);
    uint count = uint(table_row(i.table).x);
    for (uint n = 0u; n < count; ++n)
    {
        // Camera-relative place and radius; the normal; the radiance in nits. `Patch::rows` in `lib.rs`.
        float4 place = table_row(i.table + 1u + 3u * n);
        float3 facing = table_row(i.table + 2u + 3u * n).xyz;
        float3 radiance = table_row(i.table + 3u + 3u * n).rgb * view.pre_exposure;
        float3 to = place.xyz - position;
        float square = dot(to, to);
        float3 dir = to * rsqrt(max(square, 1e-8));
        // A disk seen from its distance: how much of the half sphere around the normal it covers.
        float area = place.w * place.w;
        float covers = area * saturate(-dot(facing, dir)) / (square + area);
        light += radiance * (covers * saturate(dot(normal, dir)));
    }
    return float4(light, 1.0);
}
