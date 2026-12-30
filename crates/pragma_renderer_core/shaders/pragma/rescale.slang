// The scene at its internal resolution brought to the size of the view (DECISIONS.md #131): depth and object
// ids, and color where no feature does it better. Group 0 is the view as the scene had it.
import pragma.fullscreen;
import pragma.numbers;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float4> color;
[[vk::binding(1, 1)]] Texture2D<float> depth;
[[vk::binding(2, 1)]] Texture2D<uint> ids;

struct Place
{
    float4 position : SV_Position;
    /// In the scene, in its pixels.
    float2 pixel;
};

[shader("vertex")]
Place vs(uint vertex : SV_VulkanVertexID)
{
    Place place;
    place.position = fullscreen_position(vertex);
    float2 at = place.position.xy * float2(0.5, -0.5) + 0.5;
    place.pixel = at * view.viewport.zw;
    return place;
}

int3 texel(int2 pixel)
{
    return int3(clamp(pixel, int2(0), view.size - 1), 0);
}

/// Bilinear, by light as the tone curve will show it: a lamp has no halo of its own size.
[shader("fragment")]
float4 fs_color(Place place) : SV_Target0
{
    float2 at = place.pixel - 0.5;
    int2 corner = to_whole(floor(at));
    float2 part = at - floor(at);
    float4 sum = float4(0.0);
    float weights = 0.0;
    for (int i = 0; i < 4; i++)
    {
        int2 step = int2(i & 1, i >> 1);
        // Lights that add up can be infinite there, and 0 times that is no number.
        float4 c = min(color.Load(texel(corner + step)), 65504.0);
        float light = max(c.r, max(c.g, c.b)) * view.exposure * saturate(c.a);
        float weight = lerp(1.0 - part.x, part.x, float(step.x)) * lerp(1.0 - part.y, part.y, float(step.y))
            / (1.0 + max(light, 0.0));
        sum += c * weight;
        weights += weight;
    }
    return sum / weights;
}

[shader("fragment")]
float fs_depth(Place place) : SV_Depth
{
    return depth.Load(texel(to_whole(floor(place.pixel))));
}

[shader("fragment")]
uint fs_ids(Place place) : SV_Target0
{
    return ids.Load(texel(to_whole(floor(place.pixel))));
}
