// The output pass: HDR scene color to the target, with the view's exposure and its tone curve
// (DECISIONS.md #113). One entry for each curve, and each once more for targets that do not encode sRGB.
import pragma.color;
import pragma.fullscreen;
import pragma.numbers;
import pragma.view;

#ifndef DEVELOPED
#define DEVELOPED 0
#endif

[[vk::binding(0, 1)]] Texture2D<float4> scene;

#if DEVELOPED
// `ViewExposure`, `SceneBloom` and `SurroundingLight` (DECISIONS.md #180, #181, #182).
[[vk::binding(1, 1)]] Texture2D<float4> exposure;
[[vk::binding(2, 1)]] Texture2D<float4> bloom;
[[vk::binding(3, 1)]] Texture2D<float4> around;
[[vk::binding(4, 1)]] SamplerState smooth;

// The parts of the range of light, the least of it as a logarithm, and the parts for each stop.
static const float PARTS = 16.0;
static const float LEAST = -14.0;
static const float EACH = 0.5;

float2 around_part(float2 uv, float part)
{
    uint2 size;
    around.GetDimensions(size.x, size.y);
    float across = float(size.x) / PARTS;
    // Not into the next part.
    float x = clamp(uv.x * across, 0.5, across - 0.5) + part * across;
    return around.SampleLevel(smooth, float2(x / float(size.x), uv.y), 0.0).rg;
}

// How many stops the light of a texel is brought to the middle: by how bright it is around it, among what is
// about as bright, so that nothing in it gets flatter and no edge has a halo.
float local_stops(float3 light, float2 uv, float4 amounts, float4 middle)
{
    float bright = log2(max(dot(light, float3(0.2126, 0.7152, 0.0722)), 1e-12)) + middle.y;
    float at = clamp((bright - LEAST) * EACH - 0.5, 0.0, PARTS - 1.0);
    float part = min(floor(at), PARTS - 2.0);
    float2 sum = lerp(around_part(uv, part), around_part(uv, part + 1.0), at - part);
    float mean = sum.y > 1e-4 ? sum.x / sum.y : bright;
    float over = mean - middle.x;
    return clamp(-over * (over > 0.0 ? amounts.w : amounts.z), -4.0, 4.0);
}
#endif

struct Place
{
    float4 position : SV_Position;
#if DEVELOPED
    // The first two texels of `ViewExposure`, which are the same for all pixels.
    nointerpolation float4 amounts : AMOUNTS;
    nointerpolation float4 middle : MIDDLE;
#endif
};

// The light of a texel as the tone curve gets it.
float3 exposed(float3 color, Place place)
{
#if DEVELOPED
    float4 position = place.position;
    float4 amounts = place.amounts;
    float4 middle = place.middle;
    float2 uv = (position.xy - view.viewport.xy) / view.viewport.zw;
    if (amounts.z + amounts.w > 0.0)
    {
        color *= exp2(local_stops(color, uv, amounts, middle));
    }
    if (amounts.y > 0.0)
    {
        color = lerp(color, bloom.SampleLevel(smooth, uv, 0.0).rgb, amounts.y);
    }
    return color * amounts.x;
#else
    return color * view.exposure;
#endif
}

[shader("vertex")]
Place vs(uint vertex : SV_VulkanVertexID)
{
    Place place;
    place.position = fullscreen_position(vertex);
#if DEVELOPED
    place.amounts = exposure.Load(int3(0, 0, 0));
    place.middle = exposure.Load(int3(1, 0, 0));
#endif
    return place;
}

// A curve takes light from 0 on, 1 being the display's white without one, and gives linear light in 0..1.
// What it takes is multiplied first, so that 0.18 comes out as 0.18.
interface ICurve
{
    static float3 apply(float3 c);
};

struct Reinhard : ICurve
{
    static float3 apply(float3 c)
    {
        c *= 1.2195122;
        return c / (1.0 + c);
    }
};

// The reference rendering transform and the output transform for sRGB of ACES 1.0, as fitted by Stephen Hill.
struct Aces : ICurve
{
    static float3 apply(float3 c)
    {
        c *= 1.4619260;
        float3 v = float3(
            dot(c, float3(0.59719, 0.35458, 0.04823)),
            dot(c, float3(0.07600, 0.90834, 0.01566)),
            dot(c, float3(0.02840, 0.13383, 0.83777)));
        v = (v * (v + 0.0245786) - 0.000090537) / (v * (0.983729 * v + 0.4329510) + 0.238081);
        return saturate(float3(
            dot(v, float3(1.60475, -0.53108, -0.07367)),
            dot(v, float3(-0.10208, 1.10813, -0.00605)),
            dot(v, float3(-0.00327, -0.07276, 1.07602))));
    }
};

// AgX by Troy Sobotka, with the matrices and the polynomial for its default contrast by Benjamin Wrensch.
struct AgX : ICurve
{
    static float3 apply(float3 c)
    {
        c *= 0.8083606;
        float3 v = float3(
            dot(c, float3(0.842479062253094, 0.0784335999999992, 0.0792237451477643)),
            dot(c, float3(0.0423282422610123, 0.878468636469772, 0.0791661274605434)),
            dot(c, float3(0.0423756549057051, 0.0784336, 0.879142973793104)));
        // From 2^-12.47393 to 2^4.026069.
        float3 x = saturate((log2(max(v, 1e-10)) + 12.47393) / 16.499999);
        float3 x2 = x * x;
        float3 x4 = x2 * x2;
        v = 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x
            - 0.00232;
        // For a display with a power of 2.2.
        return pow(
            saturate(float3(
                dot(v, float3(1.19687900512017, -0.0980208811401368, -0.0990297440797205)),
                dot(v, float3(-0.0528968517574562, 1.15190312990417, -0.0989611768448433)),
                dot(v, float3(-0.0529716355144438, -0.0980434501171241, 1.15107367264116)))),
            float3(2.2));
    }
};

float4 scene_texel(float4 position)
{
    int2 pixel = pixel_at(position.xy - view.viewport.xy);
    return scene.Load(int3(pixel, 0));
}

float4 toned<Curve : ICurve>(Place place)
{
    float4 position = place.position;
    float4 texel = scene_texel(position);
    float3 color = texel.rgb * view.exposure;
    float lit = saturate(texel.a);
    // Far above what the target can hold; an infinite number would come out as none.
    float3 light = Curve.apply(clamp(exposed(texel.rgb, place), 0.0, 1e6));
    // Half a step of 8 bits either way, in linear light: the slope of the sRGB curve is about 2 sqrt(c).
    // Interleaved gradient noise, the same in every frame.
    float noise = frac(52.9829189 * frac(dot(floor(position.xy), float2(0.06711056, 0.00583715)))) - 0.5;
    light += max(2.0 * sqrt(light), 1.0 / 12.92) * (noise / 255.0);
    return float4(saturate(lerp(clamp(color, 0.0, 1.0), light, lit)), 1.0);
}

float4 encoded(float4 color)
{
    return float4(linear_to_srgb(color.rgb), color.a);
}

float4 plain(Place place)
{
    float4 texel = scene_texel(place.position);
#if DEVELOPED
    float3 light = clamp(exposed(texel.rgb, place), 0.0, 1.0);
    return float4(lerp(clamp(texel.rgb * view.exposure, 0.0, 1.0), light, saturate(texel.a)), 1.0);
#else
    return float4(clamp(texel.rgb * view.exposure, 0.0, 1.0), 1.0);
#endif
}

[shader("fragment")]
float4 fs(Place place) : SV_Target0
{
    return plain(place);
}

[shader("fragment")]
float4 fs_reinhard(Place place) : SV_Target0
{
    return toned<Reinhard>(place);
}

[shader("fragment")]
float4 fs_aces(Place place) : SV_Target0
{
    return toned<Aces>(place);
}

[shader("fragment")]
float4 fs_agx(Place place) : SV_Target0
{
    return toned<AgX>(place);
}

[shader("fragment")]
float4 fs_encode(Place place) : SV_Target0
{
    return encoded(plain(place));
}

[shader("fragment")]
float4 fs_reinhard_encode(Place place) : SV_Target0
{
    return encoded(toned<Reinhard>(place));
}

[shader("fragment")]
float4 fs_aces_encode(Place place) : SV_Target0
{
    return encoded(toned<Aces>(place));
}

[shader("fragment")]
float4 fs_agx_encode(Place place) : SV_Target0
{
    return encoded(toned<AgX>(place));
}
