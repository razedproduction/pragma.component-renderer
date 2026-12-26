// The debug views of what a material says at a pixel (DECISIONS.md #175), for the built-in material without
// and with maps. Not a module: the roots include it with the definition VIEWS, and say how a fragment
// becomes a point with VIEWED(i).

[shader("fragment")]
float4 view_albedo(Varyings i) : SV_Target0
{
    ShadingPoint p = VIEWED(i);
    return display_color(p.material.base_color.rgb);
}

// Black for a mirror, white for chalk.
[shader("fragment")]
float4 view_roughness(Varyings i) : SV_Target0
{
    ShadingPoint p = VIEWED(i);
    return display_color(float3(p.material.roughness));
}

[shader("fragment")]
float4 view_metallic(Varyings i) : SV_Target0
{
    ShadingPoint p = VIEWED(i);
    return display_color(float3(p.material.metallic));
}

// In the order of `DebugView::LodLevels`.
float3 mip_color(int level)
{
    switch (level)
    {
    case 0: return float3(0.1, 0.8, 0.2);
    case 1: return float3(0.9, 0.85, 0.1);
    case 2: return float3(1.0, 0.45, 0.05);
    case 3: return float3(0.9, 0.1, 0.1);
    case 4: return float3(0.9, 0.15, 0.7);
    case 5: return float3(0.5, 0.2, 0.9);
    case 6: return float3(0.15, 0.3, 1.0);
    default: return float3(0.1, 0.8, 0.95);
    }
}

// The level of the color texture that is read, blended as the texture is between two of them; gray without
// levels.
[shader("fragment")]
float4 view_mip(Varyings i) : SV_Target0
{
    float level = material_mip_level(i.uv);
    ShadingPoint p = VIEWED(i);
    int below = int(floor(level));
    float3 color = lerp(mip_color(below), mip_color(below + 1), level - float(below));
    if (level < 0.0)
    {
        color = float3(0.35);
    }
    // Enough of the texture to know the objects.
    return display_color(color * (0.6 + 0.4 * dot(saturate(p.material.base_color.rgb), float3(1.0 / 3.0))));
}
