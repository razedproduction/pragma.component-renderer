// The object-id target in false colors, display-referred (DECISIONS.md #36).
import pragma.fullscreen;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<uint> ids;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

// A well-mixed hash of the object index (lowbias32).
uint mix32(uint value)
{
    uint x = value;
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

float3 hue(float h)
{
    float3 k = float3(5.0, 3.0, 1.0);
    float3 p = abs(frac(h + k / 6.0) * 6.0 - 3.0);
    return clamp(p - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fs(float4 position : SV_Position) : SV_Target0
{
    int2 pixel = int2(position.xy);
    uint id = ids.Load(int3(pixel, 0));
    float3 color = float3(0.0);
    if (id != 0u)
    {
        uint h = mix32(id);
        float value = 0.55 + 0.45 * float((h >> 8u) & 0xffu) / 255.0;
        color = lerp(float3(1.0), hue(float(h & 0xffffu) / 65535.0), 0.85) * value;
        // Darken where the id changes: object borders stay visible.
        uint2 size;
        ids.GetDimensions(size.x, size.y);
        int2 last = int2(size) - 1;
        uint right = ids.Load(int3(min(pixel + int2(1, 0), last), 0));
        uint below = ids.Load(int3(min(pixel + int2(0, 1), last), 0));
        if (right != id || below != id)
        {
            color *= 0.35;
        }
    }
    return float4(display_referred(color), 1.0);
}
