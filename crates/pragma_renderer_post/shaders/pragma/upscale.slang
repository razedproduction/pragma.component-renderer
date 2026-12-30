// The scene at its internal resolution brought to the size of the view (DECISIONS.md #131). `fs` rebuilds
// each pixel from twelve texels around it, with a kernel that is longer along the edge that they show;
// `fs_sharpen` then takes back what every such filter blurs. Both work on light as the tone curve will
// show it, so that a lamp has no rings, and neither leaves the range of the nearest texels.
//
// Every loop here is unrolled: an array with an index that is known while compiling is registers, any other
// is memory, and on some GPUs slow memory (DECISIONS.md #137, docs/shaders.md).
import pragma.fullscreen;
import pragma.numbers;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float4> scene;
// What the frame before was shown with, where the light of the picture decides.
[[vk::binding(1, 1)]] Texture2D<float4> exposure;

struct Place
{
    float4 position : SV_Position;
    /// In the scene, in its pixels.
    float2 pixel;
    /// From 0 to 1: the instance is it in percent.
    nointerpolation float sharpness;
    nointerpolation float exposure;
};

[shader("vertex")]
Place vs(uint vertex : SV_VulkanVertexID, uint instance : SV_VulkanInstanceID)
{
    Place place;
    place.position = fullscreen_position(vertex);
    place.pixel = (place.position.xy * float2(0.5, -0.5) + 0.5) * view.viewport.zw;
    place.sharpness = float(instance) * 0.01;
    float measured = exposure.Load(int3(0, 0, 0)).x;
    place.exposure = measured > 0.0 && measured < 1e30 ? measured : view.exposure;
    return place;
}

/// To at most 1, and back. Alpha stays.
float4 compress(float4 color, float factor)
{
    // Lights that add up can be infinite there, and a part of that is no number.
    float3 light = max(min(color.rgb, 65504.0) * factor, 0.0);
    return float4(light / (1.0 + max(light.r, max(light.g, light.b))), color.a);
}

float4 expand(float4 color, float factor)
{
    float most = max(color.r, max(color.g, color.b));
    float3 light = color.rgb / max(1.0 - most, 1e-6);
    return float4(min(light / max(factor, 1e-20), 65504.0), color.a);
}

float luma(float4 color)
{
    return dot(color.rgb, float3(0.25, 0.5, 0.25));
}

/// 1 in the middle, 0 at a distance of 1 and from 2 on, a little less than 0 between those.
float kernel(float square)
{
    float window = max(1.0 - square * 0.25, 0.0);
    window *= window;
    return (1.0 - square) * window * window;
}

// The texels around the pixel, without the corners. The four in the middle come first.
static const int2 TAPS[12] = {
    int2(0, 0), int2(1, 0), int2(0, 1), int2(1, 1),
    int2(0, -1), int2(1, -1), int2(-1, 0), int2(2, 0),
    int2(-1, 1), int2(2, 1), int2(0, 2), int2(1, 2)
};

/// How much the four texels in the middle may differ, as a part of the brightest.
static const float FLAT = 1.0 / 64.0;

[shader("fragment")]
float4 fs(Place place) : SV_Target0
{
    float2 at = place.pixel - 0.5;
    int2 corner = to_whole(floor(at));
    float2 part = at - floor(at);
    int2 last = view.size - 1;

    float4 c[12];
    [ForceUnroll]
    for (int i = 0; i < 4; i++)
    {
        c[i] = compress(scene.Load(int3(clamp(corner + TAPS[i], int2(0), last), 0)), place.exposure);
    }
    float4 low = min(min(c[0], c[1]), min(c[2], c[3]));
    float4 high = max(max(c[0], c[1]), max(c[2], c[3]));
    // The result stays between those four. Where they are nearly alike, nobody sees what the other eight
    // would change, and most of a picture is like that.
    if (all(high - low <= high * FLAT + float4(1.0 / 8192.0)))
    {
        return expand(lerp(lerp(c[0], c[1], part.x), lerp(c[2], c[3], part.x), part.y), place.exposure);
    }

    [ForceUnroll]
    for (int i = 4; i < 12; i++)
    {
        c[i] = compress(scene.Load(int3(clamp(corner + TAPS[i], int2(0), last), 0)), place.exposure);
    }
    float l[12];
    [ForceUnroll]
    for (int i = 0; i < 12; i++)
    {
        l[i] = luma(c[i]);
    }

    // How the brightness changes at each of the four texels in the middle, and between them.
    float2 rise = lerp(
        lerp(float2(l[1] - l[6], l[2] - l[4]), float2(l[7] - l[0], l[3] - l[5]), part.x),
        lerp(float2(l[3] - l[8], l[10] - l[0]), float2(l[9] - l[2], l[11] - l[1]), part.x),
        part.y);
    float steep = length(rise);
    // An edge is where all of the range is one step in one direction; noise and corners are not.
    float darkest = min(min(min(l[4], l[5]), min(l[6], l[7])), min(min(l[8], l[9]), min(l[10], l[11])));
    float brightest = max(max(max(l[4], l[5]), max(l[6], l[7])), max(max(l[8], l[9]), max(l[10], l[11])));
    darkest = min(darkest, min(min(l[0], l[1]), min(l[2], l[3])));
    brightest = max(brightest, max(max(l[0], l[1]), max(l[2], l[3])));
    float edge = saturate(steep / max(brightest - darkest, 1.0 / 512.0));
    edge *= edge;
    float2 across = steep > 1e-5 ? rise / steep : float2(1.0, 0.0);
    float2 along = float2(-across.y, across.x);
    float longer = lerp(1.0, 0.55, edge);

    float4 sum = float4(0.0);
    float weights = 0.0;
    [ForceUnroll]
    for (int i = 0; i < 12; i++)
    {
        float2 away = float2(TAPS[i]) - part;
        float2 turned = float2(dot(away, across), dot(away, along) * longer);
        float weight = kernel(dot(turned, turned));
        sum += c[i] * weight;
        weights += weight;
    }
    return expand(clamp(sum / weights, low, high), place.exposure);
}

/// `scene` has the size of the view here.
[shader("fragment")]
float4 fs_sharpen(Place place) : SV_Target0
{
    static const int2 NEXT[4] = { int2(0, -1), int2(-1, 0), int2(1, 0), int2(0, 1) };
    int2 pixel = pixel_at(place.position.xy);
    uint width, height;
    scene.GetDimensions(width, height);
    int2 last = int2(int(width), int(height)) - 1;
    float4 middle = compress(scene.Load(int3(pixel, 0)), place.exposure);
    float4 sum = float4(0.0);
    float4 low = middle;
    float4 high = middle;
    [ForceUnroll]
    for (int i = 0; i < 4; i++)
    {
        float4 next = compress(scene.Load(int3(clamp(pixel + NEXT[i], int2(0), last), 0)), place.exposure);
        sum += next;
        low = min(low, next);
        high = max(high, next);
    }
    float3 sharp = middle.rgb + (middle.rgb - sum.rgb * 0.25) * place.sharpness;
    return expand(float4(clamp(sharp, low.rgb, high.rgb), middle.a), place.exposure);
}
