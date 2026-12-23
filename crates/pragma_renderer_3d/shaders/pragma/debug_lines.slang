// Debug lines: camera-relative vertices with display-referred colors.
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    float4 color : COLOR;
};

[shader("vertex")]
VertexOut vs([[vk::location(0)]] float3 position, [[vk::location(1)]] float4 color)
{
    VertexOut o;
    o.clip = clip_position(position);
    o.color = color;
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return float4(display_referred(i.color.rgb), i.color.a);
}
