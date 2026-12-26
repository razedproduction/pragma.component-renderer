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

// The level of the color texture that is read, in the colors of `DebugView::LodLevels`; gray without levels.
[shader("fragment")]
float4 view_mip(Varyings i) : SV_Target0
{
    float level = material_mip_level(i.uv);
    ShadingPoint p = VIEWED(i);
    float3 color;
    switch (int(round(level)))
    {
    case -1: color = float3(0.35); break;
    case 0: color = float3(0.1, 0.8, 0.2); break;
    case 1: color = float3(0.9, 0.85, 0.1); break;
    case 2: color = float3(1.0, 0.45, 0.05); break;
    case 3: color = float3(0.9, 0.1, 0.1); break;
    case 4: color = float3(0.9, 0.15, 0.7); break;
    case 5: color = float3(0.5, 0.2, 0.9); break;
    case 6: color = float3(0.15, 0.3, 1.0); break;
    default: color = float3(0.1, 0.8, 0.95); break;
    }
    // Enough of the texture to know the objects.
    return display_color(color * (0.6 + 0.4 * dot(saturate(p.material.base_color.rgb), float3(1.0 / 3.0))));
}
