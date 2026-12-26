// What is behind the scene: the sky, or in fog the camera's color.
import pragma.fullscreen;
import pragma.scene3d;
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    float2 ndc : NDC;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    VertexOut o;
    // z = 0 is the far plane of reversed-Z: drawn only where nothing else was.
    o.clip = fullscreen_position(vertex);
    o.ndc = o.clip.xy;
    return o;
}

float4 sky(VertexOut i)
{
    return sample_color(background_color(i.ndc));
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return sky(i);
}

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
};

[shader("fragment")]
IdsOut fs_ids(VertexOut i)
{
    IdsOut o;
    o.color = sky(i);
    o.object = 0u;
    return o;
}
