// How much of each lamp with shadows reaches the places of a view in 2D (DECISIONS.md #209).
//
// What stops light is drawn from above (`pragma.occluder2d` and the sprites). From each lamp rays go through that picture, one
// for each texel of a row, and keep where the first thing begins and where it ends. What is behind its end is dark;
// what is before that is lit, the thing itself too. From these rows comes the part of the mask that a lamp has.
import pragma.fullscreen;
import pragma.numbers;

/// `Params` in `scene/masks.rs`.
struct Params
{
    // The first row of the lamps in `rows`.
    uint first;
    // Texels of a row.
    float rays;
    // 1 / size of the texture that is read.
    float2 inverse;
    // 1 / size of the one that is drawn to.
    float2 target;
    float2 unused;
};

struct Row
{
    float4 row;
};

[[vk::binding(0, 1)]] Texture2D<float4> source;
[[vk::binding(1, 1)]] SamplerState linear_sampler;
[[vk::binding(0, 3)]] StructuredBuffer<Params> params;
[[vk::binding(2, 3)]] StructuredBuffer<Row> rows;

/// A light: `Ray` in `scene/masks.rs`. Lengths are in texels of the picture of what stops light.
///
/// How near something is to a light is a number that grows towards it, `depth`: 1 / distance for a lamp, less that of the
/// middle of the picture when the lamp is outside of it; for a sun how far it is before the middle. The part of a lamp that a
/// thing hides, seen from a place, is as wide in the row as the difference of their depths, times `soft`.
struct Light
{
    // Where the lamp is, or the middle of the picture for a sun; the direction towards the sun.
    nointerpolation float4 at : LIGHT_AT;
    // Where a ray begins and ends; the angle of the first ray, or how far to the side it is, and from one to the next.
    nointerpolation float4 way : LIGHT_WAY;
    // The scale of depths and the depth of the middle; `soft`; how long a shadow is.
    nointerpolation float4 depth : LIGHT_DEPTH;
    // Its number; 0: the row goes around the lamp, 1: only a part of it, 2: a sun; how fast the steps to the side grow.
    nointerpolation float4 kind : LIGHT_KIND;
};

/// Rows of it, and of what a mask has besides.
static const uint ROWS = 7u;
/// The rows of a light in what `fs_soft` makes: each has the average over twice as many rays as the one before.
static const uint LEVELS = 7u;
/// No depth is so small.
static const float NONE = -60000.0;

Light light_of(uint base)
{
    Light light;
    light.at = rows[base].row;
    light.way = rows[base + 1u].row;
    light.depth = rows[base + 2u].row;
    light.kind = rows[base + 6u].row;
    return light;
}

bool is_sun(Light light)
{
    return light.kind.y > 1.5;
}

float depth_of(Light light, float far)
{
    return light.depth.x * (is_sun(light) ? light.depth.y - far : 1.0 / far - light.depth.y);
}

float far_of(Light light, float depth)
{
    float d = depth / light.depth.x;
    return is_sun(light) ? light.depth.y - d : 1.0 / max(d + light.depth.y, 1e-9);
}

/// Onto the texels of a row. One that goes around has its last texel again before the first, and the first after the last.
float onto(Light light, float ray)
{
    float whole = params[0].rays - 2.0;
    return light.kind.y < 0.5 ? 1.0 + whole * frac((ray - 1.0) / whole) : clamp(ray, 0.5, params[0].rays - 0.5);
}

[shader("vertex")]
float4 vs(uint vertex: SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

/// What stops light, at the size at which the rays read it: four texels of the finer one that was drawn.
[shader("fragment")]
float fs_stops(float4 pixel: SV_Position) : SV_Target0
{
    return source.SampleLevel(linear_sampler, pixel.xy * params[0].inverse, 0.0).a;
}

struct Strip
{
    float4 clip : SV_Position;
    Light light;
};

/// Of a quad: from, to, in texels of the target.
float4 corner_of(uint vertex, float4 rect)
{
    float2 at = float2((vertex & 1u) != 0u ? rect.z : rect.x, (vertex >> 1u) != 0u ? rect.w : rect.y);
    // Up in clip space, down in a texture.
    return float4(at * params[0].target * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.5, 1.0);
}

Strip strip(uint vertex, uint instance, float high)
{
    uint base = params[0].first + ROWS * instance;
    Strip o;
    o.light = light_of(base);
    float number = o.light.kind.x;
    o.clip = corner_of(vertex, float4(0.0, number * high, params[0].rays, (number + 1.0) * high));
    return o;
}

[shader("vertex")]
Strip vs_hits(uint vertex: SV_VulkanVertexID, uint instance: SV_VulkanInstanceID)
{
    return strip(vertex, instance, 1.0);
}

[shader("vertex")]
Strip vs_soft(uint vertex: SV_VulkanVertexID, uint instance: SV_VulkanInstanceID)
{
    return strip(vertex, instance, float(LEVELS));
}

/// The first thing on a ray: whether there is one, the depth of its end, times that, and the depth of its beginning.
[shader("fragment")]
float4 fs_hits(Strip i) : SV_Target0
{
    Light light = i.light;
    float beside = light.way.z + light.way.w * (i.clip.x - 1.0);
    float2 from;
    float2 way;
    if (is_sun(light))
    {
        way = -light.at.zw;
        from = light.at.xy + float2(-light.at.w, light.at.z) * beside - way * light.depth.y;
    }
    else
    {
        way = float2(cos(beside), sin(beside));
        from = light.at.xy;
    }
    // Only where it is over the picture.
    float2 size = 1.0 / params[0].inverse;
    float2 slow = select(abs(way) < 1e-6, 1e-6, way);
    float2 a = -from / slow;
    float2 b = (size - from) / slow;
    float2 first = min(a, b);
    float2 last = max(a, b);
    float t = max(max(first.x, first.y), light.way.x);
    float end = min(min(last.x, last.y), light.way.y);
    if (!(t < end))
    {
        return 0.0;
    }
    float before = source.SampleLevel(linear_sampler, (from + way * t) * params[0].inverse, 0.0).r;
    bool within = before >= 0.5;
    float begins = t;
    float ends = end;
    // A number of turns that is known needs no counter of `pragma_rhi`; no picture is as large.
    for (uint n = 0u; n < 65536u; ++n)
    {
        if (!(t < end))
        {
            break;
        }
        t += 1.0;
        float now = source.SampleLevel(linear_sampler, (from + way * t) * params[0].inverse, 0.0).r;
        if ((now >= 0.5) != within)
        {
            // Where it is a half.
            float edge = t - 1.0 + (0.5 - before) / (now - before);
            if (within)
            {
                ends = edge;
                break;
            }
            within = true;
            begins = edge;
        }
        before = now;
    }
    if (!within)
    {
        return 0.0;
    }
    return float4(1.0, depth_of(light, max(ends, 1e-3)), depth_of(light, max(begins, 1e-3)), 0.0);
}

/// Averages of the first two over 1, 2, 4 and more rays; the first row also has the depth of the nearest thing that can
/// hide a part of the lamp from any place in the direction of the ray, and where its own thing begins.
[shader("fragment")]
float4 fs_soft(Strip i) : SV_Target0
{
    Light light = i.light;
    float line = (light.kind.x + 0.5) * params[0].inverse.y;
    // The shader also runs beside the quad, for derivatives that nobody asks for.
    uint level = uint(to_whole(clamp(floor(i.clip.y) - light.kind.x * float(LEVELS), 0.0, float(LEVELS - 1u))));
    uint rays = 1u << level;
    float count = float(rays);
    float2 sum = 0.0;
    for (uint n = 0u; n < rays; ++n)
    {
        float ray = onto(light, i.clip.x + float(n) - 0.5 * (count - 1.0));
        sum += source.SampleLevel(linear_sampler, float2(ray * params[0].inverse.x, line), 0.0).xy;
    }
    float4 result = float4(sum / count, NONE, NONE);
    if (level > 0u)
    {
        return result;
    }
    int number = to_whole(light.kind.x);
    float4 own = source.Load(int3(to_whole(floor(i.clip.x)), number, 0));
    if (own.x > 0.5)
    {
        result.zw = own.yz;
    }
    float least = depth_of(light, light.way.y);
    float aside = 1.0;
    float most = 0.25 * params[0].rays;
    for (uint n = 0u; n < 64u; ++n)
    {
        if (!(aside < most))
        {
            break;
        }
        float4 left = source.Load(int3(to_whole(floor(onto(light, i.clip.x - aside))), number, 0));
        float4 right = source.Load(int3(to_whole(floor(onto(light, i.clip.x + aside))), number, 0));
        // One that is `aside` hides something only where that is less than its part.
        float need = aside / max(light.depth.z, 1e-9) + least;
        float a = left.x > 0.5 && left.y > need ? left.y : NONE;
        float b = right.x > 0.5 && right.y > need ? right.y : NONE;
        result.z = max(result.z, max(a, b));
        // A thing of one texel that is so near that it matters from there is wider than these steps.
        aside += max(1.0, floor(aside * light.kind.z));
    }
    return result;
}

struct Part
{
    float4 clip : SV_Position;
    // From the light, in texels of the picture of what stops light.
    float2 from_light : PART_PLACE;
    Light light;
    // How much of the shadow is there; how large a texel of the mask is.
    nointerpolation float2 rest : PART_REST;
};

[shader("vertex")]
Part vs_mask(uint vertex: SV_VulkanVertexID, uint instance: SV_VulkanInstanceID)
{
    uint base = params[0].first + ROWS * instance;
    float4 rect = rows[base + 3u].row;
    float4 place = rows[base + 4u].row;
    float4 rest = rows[base + 5u].row;
    Part o;
    o.light = light_of(base);
    o.clip = corner_of(vertex, rect);
    float2 along = float2((vertex & 1u) != 0u ? rect.z - rect.x : 0.0, (vertex >> 1u) != 0u ? rect.w - rect.y : 0.0);
    o.from_light = place.xy + place.zw * along.x + rest.xy * along.y;
    o.rest = rest.zw;
    return o;
}

/// How much of the light reaches a place: one read where nothing can hide it, eight elsewhere.
[shader("fragment")]
float fs_mask(Part i) : SV_Target0
{
    Light light = i.light;
    float2 v = i.from_light;
    bool sun = is_sun(light);
    float far;
    float ray;
    float narrow;
    if (sun)
    {
        far = light.depth.y - dot(v, light.at.zw);
        ray = 1.0 + (dot(v, float2(-light.at.w, light.at.z)) - light.way.z) / light.way.w;
        narrow = 1.0 / light.way.w;
    }
    else
    {
        far = max(length(v), 1e-3);
        float turn = frac((atan2(v.y, v.x) - light.way.z) * 0.15915494309) * 6.28318530718;
        ray = 1.0 + turn / light.way.w;
        narrow = 1.0 / (far * light.way.w);
    }
    float texel = i.rest.y;
    ray = onto(light, ray);
    float first = light.kind.x * float(LEVELS);
    float4 own = source.Load(int3(to_whole(floor(ray)), to_whole(first), 0));
    float depth = depth_of(light, far);
    // Nothing within a lamp is in its way.
    if (own.z <= depth || far <= light.way.x)
    {
        return 1.0;
    }
    // Half a texel of the mask or of the row: hard shadows are not harder.
    float least = max(0.5, 0.5 * texel * narrow);
    float wide = max(light.depth.z * (own.z - depth), least);
    // A thing does not darken itself: within one only what is before it counts.
    float limit = far;
    if (own.x > 0.5)
    {
        float begins = far_of(light, own.w);
        float ends = far_of(light, own.y);
        limit = far >= begins - 1.0 && far <= ends ? begins - 1.0 : far;
    }
    static const float TAPS = 7.0;
    float stride = 2.0 * wide / TAPS;
    float level = clamp(log2(stride), 0.0, float(LEVELS - 1u));
    float line = (first + 0.5 + level) * params[0].inverse.y;
    float hidden = 0.0;
    for (int n = -3; n < 4; ++n)
    {
        float aside = float(n) * stride;
        float at = onto(light, ray + aside) * params[0].inverse.x;
        float2 found = source.SampleLevel(linear_sampler, float2(at, line), 0.0).xy;
        float near = found.y / max(found.x, 1e-4);
        float behind = far_of(light, near);
        // What hides less of the lamp than the nearest one is as much of a smaller part.
        float own_wide = max(light.depth.z * (near - depth), least);
        float part = saturate((own_wide - abs(aside)) / stride + 0.5) * (wide / own_wide);
        float before = saturate((limit - behind) / max(0.5 * texel, 1.0));
        // The last quarter of its length.
        float ending = 1.0 - saturate(4.0 * (far - behind) / light.depth.w - 3.0);
        hidden += found.x * part * before * ending;
    }
    float seen = saturate(1.0 - hidden / TAPS);
    seen = seen * seen * (3.0 - 2.0 * seen);
    return 1.0 - i.rest.x * (1.0 - seen);
}
