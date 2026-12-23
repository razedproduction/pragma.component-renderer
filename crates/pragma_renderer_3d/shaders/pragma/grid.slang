// The infinite grid on a horizontal plane.
import pragma.fullscreen;
import pragma.view;

struct Grid
{
    // The minor and major colors.
    float4 color;
    float4 major_color;
    // x: plane height relative to the camera; y: cell; z: major cell; w: fade distance.
    float4 params;
    // xy: the camera's x and z modulo the major cell, so lines stay exact far from the origin.
    float4 offset;
};

[[vk::binding(0, 3)]] StructuredBuffer<Grid> grid_data;

struct VertexOut
{
    float4 clip : SV_Position;
    float2 ndc : NDC;
};

struct FragmentOut
{
    float4 color : SV_Target0;
    float depth : SV_Depth;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    VertexOut o;
    o.clip = fullscreen_position(vertex);
    o.ndc = o.clip.xy;
    return o;
}

float grid_lines(float2 coord)
{
    float2 width = max(fwidth(coord), 1e-6);
    float2 distance = abs(frac(coord - 0.5) - 0.5) / width;
    return 1.0 - min(min(distance.x, distance.y), 1.0);
}

[shader("fragment")]
FragmentOut fs(VertexOut i)
{
    Grid grid = grid_data[0];
    float3 direction = view_ray(i.ndc);
    float t = grid.params.x / direction.y;
    if (!(t > 0.0) || abs(direction.y) < 1e-6)
    {
        discard;
    }
    float3 hit = direction * t;
    float2 world = hit.xz + grid.offset.xy;
    float minor = grid_lines(world / grid.params.y);
    float major = grid_lines(world / grid.params.z);
    float fade = 1.0 - smoothstep(grid.params.w * 0.5, grid.params.w, length(hit.xz));
    float4 color = lerp(grid.color, grid.major_color, major);
    color.a *= max(minor, major) * fade;
    if (color.a <= 0.001)
    {
        discard;
    }
    float4 clip = clip_position(hit);
    FragmentOut o;
    o.depth = clip.z / clip.w;
    o.color = float4(display_referred(color.rgb), color.a);
    return o;
}
