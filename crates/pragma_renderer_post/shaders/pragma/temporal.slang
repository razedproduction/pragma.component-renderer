// The frames of a view gathered into one picture (DECISIONS.md #185). Each frame has its samples at another
// place within the pixels of the scene: `fs` finds where a pixel was in the picture so far, keeps of that what
// fits to the new samples around it, and adds those by how near they are. `fs_first` has no picture so far.
//
// The view is that of the scene, with its own size and its jitter. Light is weighed as the tone curve will show
// it: a lamp that one frame hits and the next one misses does not flicker.
//
// No loop here reads an array by an index that is not known while compiling (DECISIONS.md #137).
import pragma.fullscreen;
import pragma.numbers;
import pragma.view;

// `TemporalParams` in `smooth.rs` is the Rust side.
struct TemporalParams
{
    // Of the view, in pixels, and one over that.
    float4 size;
    // How far the scene is moved within its pixels, in those; the pixels of the view for each of them.
    float2 jitter;
    float ratio;
    // The most that the picture so far counts, where a sample in the middle of a pixel counts 1; and what its
    // light is multiplied by.
    float most;
    float rescale;
    // How far a color may be from those around it, in their deviation; and the part that a new frame has where
    // something transparent hides all that is behind it.
    float reach;
    float transparent;
    // How much of what does not fit stays from frame to frame where nothing moves.
    float hold;
};
[[vk::binding(0, 1)]] ConstantBuffer<TemporalParams> params;
[[vk::binding(1, 1)]] Texture2D<float4> scene;
// What the frame before was shown with, where the light of the picture decides.
[[vk::binding(2, 1)]] Texture2D<float4> exposure;
[[vk::binding(3, 1)]] Texture2D<float> depth;
[[vk::binding(4, 1)]] Texture2D<float4> motion;
[[vk::binding(5, 1)]] Texture2D<float4> history;
// How much that counts, and how far each pixel had moved.
[[vk::binding(6, 1)]] Texture2D<float4> known;
[[vk::binding(7, 1)]] SamplerState smooth;

// What 1 in `known` is: how much the past counts, and pixels of the view.
static const float2 KNOWN = float2(1.0 / 64.0, 1.0 / 16.0);

struct Place
{
    float4 position : SV_Position;
    nointerpolation float exposure;
};

struct Pictures
{
    // For the next frame, and for this one: what is drawn over the scene must not get into the first.
    float4 history : SV_Target0;
    float4 color : SV_Target1;
    float4 known : SV_Target2;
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

/// To at most 1, with how bright it is apart from its color, and back. Alpha stays.
float4 compress(float4 color, float factor)
{
    float3 light = clamp(color.rgb * factor, 0.0, 1e9);
    light /= 1.0 + max(light.r, max(light.g, light.b));
    return float4(dot(light, float3(0.25, 0.5, 0.25)), 0.5 * (light.r - light.b),
        dot(light, float3(-0.25, 0.5, -0.25)), color.a);
}

float4 expand(float4 color, float factor)
{
    float rest = color.x - color.z;
    float3 light = max(float3(rest + color.y, color.x + color.z, rest - color.y), 0.0);
    float most = max(light.r, max(light.g, light.b));
    light /= max(1.0 - most, 1e-5);
    return float4(min(light / factor, 65504.0), saturate(color.a));
}

int3 texel(int2 at)
{
    return int3(clamp(at, int2(0), view.size - 1), 0);
}

struct Around
{
    // The new samples by how near they are, and how near the nearest is, from 0 to 1.
    float4 color;
    float near;
    // The mean of the nine, and their deviation.
    float4 mean;
    float4 deviation;
};

/// The samples around `at`, which is in the pixels of the scene as they are sampled. `narrow` is how many times
/// narrower than those pixels the filter is.
Around look(float2 at, float factor, float narrow)
{
    int2 middle = to_whole(floor(at));
    Around o;
    float4 sum = float4(0.0);
    float weights = 0.0;
    float4 first = float4(0.0);
    float4 second = float4(0.0);
    o.near = 0.0;
    [ForceUnroll]
    for (int y = -1; y <= 1; y++)
    {
        [ForceUnroll]
        for (int x = -1; x <= 1; x++)
        {
            int2 step = int2(x, y);
            float4 c = compress(scene.Load(texel(middle + step)), factor);
            float2 away = (float2(middle + step) + 0.5 - at) * narrow;
            // As a window of Blackman and Harris, which is what a pixel of a good picture is made of.
            float weight = exp(-2.29 * dot(away, away));
            sum += c * weight;
            weights += weight;
            o.near = max(o.near, weight);
            first += c;
            second += c * c;
        }
    }
    o.color = sum / max(weights, 1e-20);
    o.mean = first / 9.0;
    o.deviation = sqrt(max(second / 9.0 - o.mean * o.mean, 0.0));
    return o;
}

Pictures both(float4 color, float counts, float moved)
{
    Pictures o;
    // What is no number would stay: the next frame mixes with it. `clamp` need not take one away on every device
    // (DECISIONS.md #232).
    color = dot(color, float4(1.0)) < 1e9 ? color : float4(0.0, 0.0, 0.0, 1.0);
    o.history = color;
    o.color = color;
    o.known = float4(min(counts, params.most) * KNOWN.x, moved * KNOWN.y, 0.0, 1.0);
    return o;
}

/// `color` as a half float that is nearer to the new `sample`. A device may cut off what a half float has no room for,
/// and a small step is then no step: what is left of the past stays for ever, and of alpha it pulls at the color too
/// (DECISIONS.md #241).
float4 kept(float4 color, float4 sample)
{
    // The last bit of it: 2^-10 of its power of two, and 2^-24 for what is next to nothing.
    float4 bit = max(asfloat(asuint(color) & 0x7f800000u) / 1024.0, 1.0 / 16777216.0);
    float4 bits = color / bit;
    float4 step = select(sample > color, ceil(bits), floor(bits));
    // What is as near as that rests.
    return select(abs(sample - color) < bit, round(bits), step) * bit;
}

[shader("fragment")]
Pictures fs_first(Place place)
{
    float2 at = place.position.xy * params.size.zw * view.viewport.zw + params.jitter;
    Around around = look(at, place.exposure, 1.0);
    return both(expand(around.color, place.exposure), around.near, 0.0);
}

/// The picture so far at `uv`, sharper than a sampler gives it: the nine reads of a cubic filter in five.
float4 so_far(float2 uv)
{
    float2 at = uv * params.size.xy;
    float2 middle = floor(at - 0.5) + 0.5;
    float2 f = at - middle;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    float2 w3 = f * f * (-0.5 + 0.5 * f);
    float2 w12 = w1 + w2;
    float2 p0 = (middle - 1.0) * params.size.zw;
    float2 p3 = (middle + 2.0) * params.size.zw;
    float2 p12 = (middle + w2 / w12) * params.size.zw;
    float4 sum = history.SampleLevel(smooth, float2(p12.x, p12.y), 0.0) * (w12.x * w12.y);
    sum += history.SampleLevel(smooth, float2(p12.x, p0.y), 0.0) * (w12.x * w0.y);
    sum += history.SampleLevel(smooth, float2(p0.x, p12.y), 0.0) * (w0.x * w12.y);
    sum += history.SampleLevel(smooth, float2(p3.x, p12.y), 0.0) * (w3.x * w12.y);
    sum += history.SampleLevel(smooth, float2(p12.x, p3.y), 0.0) * (w12.x * w3.y);
    float weights = w12.x * w12.y + w12.x * w0.y + w0.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return sum / weights;
}

[shader("fragment")]
Pictures fs(Place place)
{
    float2 uv = place.position.xy * params.size.zw;
    float2 at = uv * view.viewport.zw + params.jitter;
    int2 middle = to_whole(floor(at));

    // The motion of what is nearest around the pixel, so that the edge of something goes with it.
    static const int2 NEXT[4] = { int2(-1, -1), int2(1, -1), int2(-1, 1), int2(1, 1) };
    int2 nearest = middle;
    float most = depth.Load(texel(middle));
    [ForceUnroll]
    for (int i = 0; i < 4; i++)
    {
        float d = depth.Load(texel(middle + NEXT[i]));
        if (d > most)
        {
            most = d;
            nearest = middle + NEXT[i];
        }
    }
    float2 way = motion.Load(texel(nearest)).xy;
    float cover = motion.Load(texel(middle)).z;
    float2 before = uv - way;

    float moved = length(way * params.size.xy);
    bool outside = any(before != saturate(before));
    float2 past = outside ? float2(0.0) : known.SampleLevel(smooth, before, 0.0).xy / KNOWN;
    // What had another way there was something else, which has gone by or was moved over this. Only where the
    // picture so far does not fit either: what gets faster is the same thing.
    float other = saturate(abs(past.y - moved) - 0.5 - 0.25 * max(past.y, moved));

    float narrow = lerp(1.0, params.ratio, saturate(past.x * 0.5));
    Around around = look(at, place.exposure, narrow);
    if (outside)
    {
        return both(expand(around.color, place.exposure), around.near, moved);
    }

    float4 old = compress(so_far(before) * float4(params.rescale.xxx, 1.0), place.exposure);
    // Towards the mean until it is among what is there now.
    // Halves are rounded, which says nothing.
    float4 rounded = float4((1.0 / 8192.0 + around.mean.x / 512.0).xxx, 1.0 / 256.0);
    float4 half_size = around.deviation * params.reach + rounded;
    float4 away = old - around.mean;
    float4 parts = abs(away) / half_size;
    float part = max(max(parts.x, parts.y), max(parts.z, parts.w));
    // Where nothing moves, a part of what does not fit stays for longer: something that is finer than a pixel is
    // missed by some frames, and would fade away.
    float stays = params.hold * saturate(1.0 - moved * 2.0) * (1.0 - other) * (1.0 - saturate(cover * 4.0));
    old = around.mean + away * lerp(1.0 / max(part, 1.0), 1.0, stays);

    // A mean of all samples at first, each by how near it is, then of the last ones.
    float counts = past.x * (1.0 - other * saturate(part - 1.0));
    float hides = params.transparent * cover;
    counts = hides > 0.0 ? min(counts, around.near * (1.0 - hides) / hides) : counts;
    float all = counts + around.near;
    Pictures o = both(expand(lerp(old, around.color, around.near / max(all, 1e-6)), place.exposure), all, moved);
    o.history = kept(o.history, expand(around.color, place.exposure));
    return o;
}
