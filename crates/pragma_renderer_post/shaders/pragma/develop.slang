// What a camera and an eye do with the light of a scene (DECISIONS.md #180 to #182): the exposure that follows it,
// how bright it is around each place, and the light that a lens scatters. All of it in raster passes, each into
// a texture of its own; the output pass puts it together.
import pragma.fullscreen;
import pragma.numbers;

// `Params` in `develop.rs`.
struct Params
{
    // The texels of the meter, and the pixels of the view.
    float4 sizes;
    // The nits for each 1 of the scene color; what an exposure value of 0 gives of the scene color, with the
    // compensation; the factor of the view without a meter; and 1 if there is one.
    float4 light;
    // The seconds since the last frame; the cuts so far; how much the middle counts; unused.
    float4 time;
    // The least and the most exposure value, and the two parts between which the mean is.
    float4 range;
    // How fast the slow layer goes to more light, and to less, the quick one, and how far away that goes.
    float4 speed;
    // How many stops highlights are protected by; how much bloom; its brightest light; how wide it is.
    float4 bloom;
    // How much is taken from places that are brighter than the middle, and given to darker ones. The texels of
    // a part of the grid across, and down.
    float4 around;
    // Four exposure values, and how many stops brighter than the meter says the picture is at each.
    float4 curve_ev;
    float4 curve_stops;
};

[[vk::binding(0, 0)]] ConstantBuffer<Params> params;
[[vk::binding(1, 0)]] Texture2D<float4> scene;
[[vk::binding(2, 0)]] Texture2D<float4> coarser;
[[vk::binding(3, 0)]] SamplerState smooth;
// Read by texel only: the histogram or the exposure, and that of the last frame.
[[vk::binding(4, 0)]] Texture2D<float4> state;
[[vk::binding(5, 0)]] Texture2D<float4> before;

// The histogram: the logarithm to base 2 of the nits of its first bin, and the bins for each stop.
static const float LEAST = -14.0;
static const float EACH = 2.0;
static const int BINS = 64;
// The exposure value of light that has a logarithm of 0: 12.5 cd s / m² is what a meter is calibrated for.
static const float METER = 3.0;
// How far over the mean the brightest parts may be, in stops, and the part of the picture that they are.
static const float HEADROOM = 4.0;
static const float BRIGHTEST = 0.985;

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

float luminance(float3 color)
{
    return dot(color, float3(0.2126, 0.7152, 0.0722));
}

// The logarithm of the light in a part of the picture, times how much of it is light of the scene, and that.
[shader("fragment")]
float4 meter(float4 position : SV_Position) : SV_Target0
{
    float2 step = params.sizes.zw / params.sizes.xy;
    float2 corner = floor(position.xy) * step;
    int2 last = to_whole(params.sizes.zw) - 1;
    float2 sum = float2(0.0);
    [ForceUnroll]
    for (int y = 0; y < 4; y++)
    {
        [ForceUnroll]
        for (int x = 0; x < 4; x++)
        {
            int2 at = to_whole(floor(corner + (float2(float(x), float(y)) + 0.5) * 0.25 * step));
            float4 texel = scene.Load(int3(clamp(at, int2(0), last), 0));
            float weight = saturate(texel.a);
            float light = clamp(luminance(max(texel.rgb, 0.0)) * params.light.x, 6.103515625e-5, 262144.0);
            sum += float2(log2(light), 1.0) * weight;
        }
    }
    return float4(sum / 16.0, 0.0, 1.0);
}

// How much of a row of the meter is in each bin, shared between the two nearest: four bins in a texel, a row of
// texels for each row of the meter. In two steps, as a graphics processor waits for the texels that one pixel
// reads after another, and many pixels wait together.
[shader("fragment")]
float4 histogram_rows(float4 position : SV_Position) : SV_Target0
{
    float4 bins = floor(position.x) * 4.0 + float4(0.0, 1.0, 2.0, 3.0);
    int width = to_whole(params.sizes.x);
    int y = to_whole(floor(position.y));
    float down = position.y / params.sizes.y * 2.0 - 1.0;
    float4 sum = float4(0.0);
    for (int x = 0; x < width; x++)
    {
        float2 texel = scene.Load(int3(x, y, 0)).rg;
        float place = clamp((texel.r / max(texel.g, 1e-6) - LEAST) * EACH, 0.0, float(BINS - 1));
        float2 away = float2((float(x) + 0.5) / params.sizes.x * 2.0 - 1.0, down);
        float counts = lerp(1.0, exp(-2.0 * dot(away, away)), params.time.z);
        sum += max(1.0 - abs(place - bins), 0.0) * (texel.g * counts);
    }
    return sum;
}

// The rows together.
[shader("fragment")]
float4 histogram(float4 position : SV_Position) : SV_Target0
{
    int x = to_whole(floor(position.x));
    int height = to_whole(params.sizes.y);
    float4 sum = float4(0.0);
    for (int y = 0; y < height; y++)
    {
        sum += state.Load(int3(x, y, 0));
    }
    return sum;
}

// The exposure value for the light in the histogram; none if there is no light in it.
float2 measured()
{
    float4 four = float4(0.0);
    int texels = to_whole(params.around.w) / 4;
    for (int i = 0; i < texels; i++)
    {
        four += state.Load(int3(i, 0, 0));
    }
    float whole = dot(four, float4(1.0));
    if (whole <= 0.0)
    {
        return float2(0.0);
    }
    float low = params.range.z * whole;
    float high = params.range.w * whole;
    float top = BRIGHTEST * whole;
    float passed = 0.0;
    float sum = 0.0;
    float brightest = LEAST;
    for (int i = 0; i < texels; i++)
    {
        float4 bins = state.Load(int3(i, 0, 0));
        [ForceUnroll]
        for (int j = 0; j < 4; j++)
        {
            float here = bins[j];
            float light = LEAST + float(i * 4 + j) / EACH;
            sum += max(min(passed + here, high) - max(passed, low), 0.0) * light;
            if (passed < top)
            {
                // Not from bin to bin: that would be a step.
                brightest = light - (1.0 - saturate((top - passed) / max(here, 1e-6))) / EACH;
            }
            passed += here;
        }
    }
    float ev = sum / (high - low) + METER;
    // Less light looks like less: `ExposureCurve::at`.
    float3 passed_points = saturate((ev - params.curve_ev.xyz) / (params.curve_ev.yzw - params.curve_ev.xyz));
    ev -= params.curve_stops.x + dot(passed_points, params.curve_stops.yzw - params.curve_stops.xyz);
    // Not darker than so many stops, whatever is lost.
    ev = max(ev, min(brightest + METER - HEADROOM, ev + params.bloom.x));
    // A number that is none, from a broken pixel, does not stay.
    return abs(ev) < 1000.0 ? float2(clamp(ev, params.range.x, params.range.y), 1.0) : float2(0.0);
}

// Four texels: two for the output pass (`ViewExposure`), and two for the next frame.
[shader("fragment")]
float4 expose(float4 position : SV_Position) : SV_Target0
{
    int texel = to_whole(floor(position.x));
    bool has_meter = params.light.w > 0.5;
    float2 found = float2(0.0);
    if (has_meter)
    {
        found = measured();
    }
    float4 last = before.Load(int3(2, 0, 0));
    // The first frame, and one after a cut. And a number that is none, or far from every exposure value, however it got
    // there: whatever is mixed with it would be as broken, in every frame from then on (DECISIONS.md #232).
    bool sound = abs(last.x) < 1000.0 && abs(last.y) < 1000.0;
    bool starts = !(last.w > 0.5) || last.z != params.time.y || !sound;
    float middle = 0.5 * (params.range.x + params.range.y);
    float aim = found.y > 0.5 ? found.x : (starts ? middle : last.x);
    float slow = aim;
    float quick = aim;
    if (!starts)
    {
        float speed = aim > last.x ? params.speed.x : params.speed.y;
        slow = lerp(last.x, aim, 1.0 - exp(-params.time.x * speed));
        float near = clamp(aim, slow - params.speed.w, slow + params.speed.w);
        quick = lerp(last.y, near, 1.0 - exp(-params.time.x * params.speed.z));
        quick = clamp(quick, slow - params.speed.w, slow + params.speed.w);
    }
    float factor = has_meter ? params.light.y * exp2(-quick) : params.light.z;
    switch (texel)
    {
    case 0: return float4(factor, params.bloom.y, params.around.x, params.around.y);
    case 1: return float4(log2(0.18 / max(factor, 1e-30)) + log2(params.light.x), log2(params.light.x), 0.0, 0.0);
    case 2: return float4(slow, quick, params.time.y, has_meter ? 1.0 : 0.0);
    default: return float4(aim, found.y, 0.0, 0.0);
    }
}

// `SurroundingLight`: for each part of the picture and of the range of light the sum of what the meter has there.
[shader("fragment")]
float4 surrounding(float4 position : SV_Position) : SV_Target0
{
    float across = params.around.z;
    float part = floor(position.x / across);
    float2 cell = float2(floor(position.x) - part * across, floor(position.y)) + 0.5;
    float2 cells = float2(across, 9.0);
    float2 each = params.sizes.xy / cells;
    int2 from = to_whole(max(floor((cell - 1.0) * each), 0.0));
    int2 to = to_whole(min(ceil((cell + 1.0) * each), params.sizes.xy));
    float2 sum = float2(0.0);
    for (int y = from.y; y < to.y; y++)
    {
        for (int x = from.x; x < to.x; x++)
        {
            float2 texel = scene.Load(int3(x, y, 0)).rg;
            float light = texel.r / max(texel.g, 1e-6);
            float place = clamp((light - LEAST) * 0.5 - 0.5, 0.0, 15.0);
            float2 away = abs((float2(float(x), float(y)) + 0.5) / each - cell);
            float weight = max(1.0 - away.x, 0.0) * max(1.0 - away.y, 0.0) * max(1.0 - abs(place - part), 0.0)
                * texel.g;
            sum += float2(light, 1.0) * weight;
        }
    }
    return float4(sum / (each.x * each.y), 0.0, 1.0);
}

// Where a pixel of the target is in the picture, and a texel of `scene`.
void places(float4 position, out float2 uv, out float2 texel)
{
    uint2 size;
    scene.GetDimensions(size.x, size.y);
    texel = 1.0 / float2(size);
    uv = position.xy * texel * 2.0;
}

// The first level of the bloom, half as large as the view. Four times four pixels, the brighter the less they
// count, so that a single one that sparkles does not make a flickering spot.
[shader("fragment")]
float4 bloom_first(float4 position : SV_Position) : SV_Target0
{
    float2 uv, texel;
    places(position, uv, texel);
    float factor = state.Load(int3(0, 0, 0)).r;
    float3 sum = float3(0.0);
    float whole = 0.0;
    [ForceUnroll]
    for (int i = 0; i < 4; i++)
    {
        float2 at = float2(float(i & 1), float(i >> 1)) * 2.0 - 1.0;
        float4 color = scene.SampleLevel(smooth, uv + at * texel, 0.0);
        float3 light = clamp(color.rgb, 0.0, 65000.0) * saturate(color.a);
        float shown = luminance(light) * factor;
        // Very bright light, as that of a lamp at night, does not fill the picture.
        light *= min(1.0, params.bloom.z / max(shown, 1e-9));
        float weight = 1.0 / (1.0 + min(shown, params.bloom.z));
        sum += light * weight;
        whole += weight;
    }
    return float4(sum / whole, 1.0);
}

[shader("fragment")]
float4 bloom_down(float4 position : SV_Position) : SV_Target0
{
    float2 uv, texel;
    places(position, uv, texel);
    float3 sum = scene.SampleLevel(smooth, uv + float2(-1.0, -1.0) * texel, 0.0).rgb
        + scene.SampleLevel(smooth, uv + float2(1.0, -1.0) * texel, 0.0).rgb
        + scene.SampleLevel(smooth, uv + float2(-1.0, 1.0) * texel, 0.0).rgb
        + scene.SampleLevel(smooth, uv + float2(1.0, 1.0) * texel, 0.0).rgb;
    return float4(sum * 0.25, 1.0);
}

// A level with the coarser ones in it: a part of each, so that nothing gets brighter.
[shader("fragment")]
float4 bloom_up(float4 position : SV_Position) : SV_Target0
{
    float3 here = scene.Load(int3(pixel_at(position.xy), 0)).rgb;
    uint2 own;
    scene.GetDimensions(own.x, own.y);
    uint2 size;
    coarser.GetDimensions(size.x, size.y);
    float2 uv = position.xy / float2(own);
    float2 texel = 0.5 / float2(size);
    float3 sum = coarser.SampleLevel(smooth, uv + float2(-1.0, -1.0) * texel, 0.0).rgb
        + coarser.SampleLevel(smooth, uv + float2(1.0, -1.0) * texel, 0.0).rgb
        + coarser.SampleLevel(smooth, uv + float2(-1.0, 1.0) * texel, 0.0).rgb
        + coarser.SampleLevel(smooth, uv + float2(1.0, 1.0) * texel, 0.0).rgb;
    return float4(lerp(here, sum * 0.25, params.bloom.w), 1.0);
}
