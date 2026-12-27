// Smooth edges from one finished picture (DECISIONS.md #187), after the idea of FXAA by Timothy Lottes: find
// the edge that a pixel is at, and how far it goes on in both directions until it ends; near an end the pixel
// is as much of the other side as a line through both ends says.
//
// The brightness is that of the tone curve, as an edge is one of the picture that is shown. Everything is read
// by texel, and no loop reads an array by an index (DECISIONS.md #137).
import pragma.fullscreen;
import pragma.view;

[[vk::binding(0, 1)]] Texture2D<float4> scene;
// What the frame before was shown with, where the light of the picture decides.
[[vk::binding(1, 1)]] Texture2D<float4> exposure;

struct Place
{
    float4 position : SV_Position;
    nointerpolation float exposure;
};

[shader("vertex")]
Place vs(uint vertex : SV_VulkanVertexID)
{
    Place place;
    place.position = fullscreen_position(vertex);
    float measured = exposure.Load(int3(0, 0, 0)).x;
    place.exposure = max(measured > 0.0 && measured < 1e30 ? measured : view.exposure, 1e-20);
    return place;
}

float4 compress(float4 color, float factor)
{
    float3 light = clamp(color.rgb * factor, 0.0, 1e9);
    return float4(light / (1.0 + max(light.r, max(light.g, light.b))), color.a);
}

float4 expand(float4 color, float factor)
{
    float most = max(color.r, max(color.g, color.b));
    return float4(min(color.rgb / max(1.0 - most, 1e-5) / factor, 65504.0), color.a);
}

int3 texel(int2 at)
{
    return int3(clamp(at, int2(0), int2(view.viewport.zw) - 1), 0);
}

float4 color_at(int2 at, float factor)
{
    return compress(scene.Load(texel(at)), factor);
}

/// How bright it looks: about the root of the light.
float luma(float4 color)
{
    return sqrt(dot(color.rgb, float3(0.25, 0.5, 0.25)));
}

float luma_at(int2 at, float factor)
{
    return luma(color_at(at, factor));
}

/// How much the brightness must differ to be an edge, and as a part of the brightest.
static const float LEAST = 1.0 / 24.0;
static const float PART = 1.0 / 8.0;
/// The most steps along an edge, and how long each is in the end.
static const int STEPS = 10;

[shader("fragment")]
float4 fs(Place place) : SV_Target0
{
    int2 at = int2(place.position.xy);
    float factor = place.exposure;
    float4 raw = scene.Load(texel(at));
    float4 middle = compress(raw, factor);
    float m = luma(middle);
    float n = luma_at(at + int2(0, -1), factor);
    float s = luma_at(at + int2(0, 1), factor);
    float w = luma_at(at + int2(-1, 0), factor);
    float e = luma_at(at + int2(1, 0), factor);
    float high = max(m, max(max(n, s), max(w, e)));
    float low = min(m, min(min(n, s), min(w, e)));
    float range = high - low;
    if (range < max(LEAST, high * PART))
    {
        return raw;
    }
    float nw = luma_at(at + int2(-1, -1), factor);
    float ne = luma_at(at + int2(1, -1), factor);
    float sw = luma_at(at + int2(-1, 1), factor);
    float se = luma_at(at + int2(1, 1), factor);

    // Whether the edge is rather flat than steep.
    float flat_edge = abs(nw + sw - 2.0 * w) + 2.0 * abs(n + s - 2.0 * m) + abs(ne + se - 2.0 * e);
    float steep_edge = abs(nw + ne - 2.0 * n) + 2.0 * abs(w + e - 2.0 * m) + abs(sw + se - 2.0 * s);
    bool is_flat = flat_edge >= steep_edge;
    float one = is_flat ? n : w;
    float two = is_flat ? s : e;
    bool to_one = abs(one - m) >= abs(two - m);
    float other = to_one ? one : two;
    int2 across = (is_flat ? int2(0, 1) : int2(1, 0)) * (to_one ? -1 : 1);
    int2 along = is_flat ? int2(1, 0) : int2(0, 1);

    // The brightness between both sides goes on until one of them ends.
    float mean = 0.5 * (m + other);
    float enough = 0.25 * abs(m - other);
    int left = STEPS;
    int right = STEPS;
    float left_end = 0.0;
    float right_end = 0.0;
    bool left_found = false;
    bool right_found = false;
    for (int i = 1; i <= STEPS && !(left_found && right_found); i++)
    {
        if (!left_found)
        {
            int2 p = at - along * i;
            left_end = 0.5 * (luma_at(p, factor) + luma_at(p + across, factor)) - mean;
            if (abs(left_end) >= enough)
            {
                left_found = true;
                left = i;
            }
        }
        if (!right_found)
        {
            int2 p = at + along * i;
            right_end = 0.5 * (luma_at(p, factor) + luma_at(p + across, factor)) - mean;
            if (abs(right_end) >= enough)
            {
                right_found = true;
                right = i;
            }
        }
    }
    float near = float(min(left, right));
    float end = left < right ? left_end : right_end;
    // Only where the edge turns away from this side is the pixel partly the other one.
    bool turns = (m - mean < 0.0) != (end < 0.0);
    float amount = turns && (left_found || right_found) ? max(0.5 - (near - 0.5) / float(left + right - 1), 0.0) : 0.0;

    // What is smaller than a pixel is brought nearer to what is around it.
    float around = (2.0 * (n + s + w + e) + nw + ne + sw + se) / 12.0;
    float lone = saturate(abs(around - m) / range);
    lone = lone * lone * (3.0 - 2.0 * lone);
    amount = max(amount, lone * lone * 0.5);
    return expand(lerp(middle, color_at(at + across, factor), amount), factor);
}
