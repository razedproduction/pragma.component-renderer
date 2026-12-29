/// The 3D scene's uniform, bind group 1 (DECISIONS.md #17): the directional light, the sky, the
/// clusters of the other lights, the fog.
///
/// All light in it is in scene units: times `view.pre_exposure` of `pragma.view` (DECISIONS.md #111).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_scene3d;

import pragma.view;

/// How many lights of a view have their place in the scene uniform: with them it is smaller than the 16 KiB that
/// every device takes.
public static const uint LAMPS_HERE = 256u;

/// `Scene3d` writes it for each view.
public struct Scene
{
    /// xyz: the direction the light travels; w: 1 when there is a light.
    public float4 light_direction;
    /// Color times illuminance (lux, in scene units).
    public float4 light_illuminance;
    /// The sky (nits, in scene units).
    public float4 sky_zenith;
    public float4 sky_horizon;
    public float4 sky_ground;
    /// w: 1 when the background is the sky; xyz: the background when it is not, shown as given.
    public float4 background;
    // The clusters, for `pragma.lights` (DECISIONS.md #87); zeros without lights.
    // Where the camera looks; w: 1 with a perspective.
    public float4 light_forward;
    // xy: tiles for each pixel; zw: the factor and the summand that give the slice of a depth.
    public float4 light_tiles;
    // xyz: columns, rows and slices; w: the list of lights, as the other places in the ring's words.
    public uint4 light_grid;
    // The table of clusters, the numbers of their lights, how many lights the view has, and the most
    // of a cluster.
    public uint4 light_lists;
    // The fog (DECISIONS.md #114). xyz: up, times the falloff for each metre; w: the logarithm of the
    // density at the camera.
    internal float4 fog_axis;
    // rgb: the light of dense fog; w: where it starts, in metres. Less than 0: there is none.
    internal float4 fog_color;
    // The air (DECISIONS.md #178). rgb: what the molecules scatter at the camera for each metre; w: one over
    // their height.
    internal float4 air_rayleigh;
    // What the dust scatters there, and what it takes in all; one over its height; its anisotropy.
    internal float4 air_mie;
    // rgb: what the air gets from all sides; w: 1 if there is some. The view has a fog then, of nothing if of
    // no more.
    internal float4 air_around;
    // How the view is shown, for the lamps that nobody sees (DECISIONS.md #234): the first texel of `ViewExposure` of
    // the frame before. The factor from scene color to display values, 0 where nobody knows it; how much bloom; and
    // how much darker and brighter places are brought to the middle.
    public float4 shown;
    // Three for each of the first `LAMPS_HERE` lights of the view (DECISIONS.md #217): where it is from the camera
    // and one over the square of its reach; its light in scene units and the numbers of its shadow and, from bit
    // 16 on, of its pattern; its axis as in `LightData`, but in the world of the camera.
    public float4 lamps[3 * LAMPS_HERE];
};

[[vk::binding(0, 1)]] public ConstantBuffer<Scene> scene;

/// The sky's radiance in a normalized direction, in nits (scene units).
public float3 sky_radiance(float3 direction)
{
    float up = direction.y;
    if (up >= 0.0)
    {
        return lerp(scene.sky_horizon.rgb, scene.sky_zenith.rgb, sqrt(up));
    }
    return lerp(scene.sky_horizon.rgb, scene.sky_ground.rgb, sqrt(-up));
}

/// Whether the view has fog, or air that is seen.
public bool has_fog()
{
    return scene.fog_color.w >= 0.0;
}

/// Whether the view's rays are parallel.
bool is_orthographic()
{
    return view.projection[3][3] == 1.0;
}

/// How much of the light of a ray is that of the fog, from 0 to 1. The ray goes from the camera-relative
/// point `from`, in the normalized `direction`, for `distance` metres. Only where `has_fog`.
public float fog_along(float3 from, float3 direction, float distance)
{
    float start = scene.fog_color.w;
    float way = distance - start;
    if (way <= 0.0)
    {
        return 0.0;
    }
    // The density changes exponentially along the ray; its logarithm by `fall` over the whole of it.
    float fall = dot(scene.fog_axis.xyz, direction) * way;
    float first = scene.fog_axis.w - dot(scene.fog_axis.xyz, from + direction * start);
    // Deep under the height of the fog the density has no end: large enough is enough.
    float a = exp(min(first, 40.0));
    float b = exp(min(first - fall, 40.0));
    float mean = abs(fall) < 0.01 ? a * (1.0 - fall * (0.5 - fall / 6.0)) : (a - b) / fall;
    return 1.0 - exp(-clamp(mean, min(a, b), max(a, b)) * way);
}

/// How much of what the camera sees at a camera-relative position is the light of the fog in between.
/// Only where `has_fog`.
public float fog_amount(float3 position)
{
    float3 from = float3(0.0);
    float3 ray = position;
    if (is_orthographic())
    {
        float3 forward = -view.view[2].xyz;
        ray = forward * dot(position, forward);
        from = position - ray;
    }
    float square = dot(ray, ray);
    return fog_along(from, ray * rsqrt(max(square, 1e-12)), sqrt(square));
}

// The metres of air on a way of `distance`, as if all were as dense as at the camera; `rise` is how much
// higher the end is, in heights of the air.
float2 air_on_way(float2 rise, float distance)
{
    float2 end = exp(-clamp(rise, -40.0, 40.0));
    float2 mean = select(abs(rise) < 0.01, 1.0 - rise * (0.5 - rise / 6.0), (1.0 - end) / rise);
    return mean * distance;
}

// A texel of scene color behind the air between it and the camera: what is left of its light, and what the
// air sends of the light of the sun and of the sky.
float4 behind_air(float4 color, float3 position)
{
    float3 ray = position;
    if (is_orthographic())
    {
        float3 forward = -view.view[2].xyz;
        ray = forward * dot(position, forward);
    }
    float distance = length(ray);
    float2 way = air_on_way(ray.y * float2(scene.air_rayleigh.w, scene.air_mie.z), distance);
    float cosine = -dot(ray, scene.light_direction.xyz) / max(distance, 1e-6);
    float g = scene.air_mie.w;
    float square = 1.0 + cosine * cosine;
    float base = max(1.0 + g * g - 2.0 * g * cosine, 1e-4);
    float molecules = 0.0596831 * square;
    float dust = 0.1193662 * (1.0 - g * g) * square / ((2.0 + g * g) * base * sqrt(base));
    float3 sun = scene.light_illuminance.rgb;
    float3 around = scene.air_around.rgb;
    float3 thin = scene.air_rayleigh.rgb * way.x;
    float3 loss = thin + scene.air_mie.y * way.y;
    float3 light = thin * (sun * molecules + around) + scene.air_mie.x * way.y * (sun * dust + around);
    float3 left = exp(-loss);
    float3 seen = light * select(loss < 0.001, 1.0 - 0.5 * loss, (1.0 - left) / max(loss, 1e-9));
    float solid = 1.0 - (left.r + left.g + left.b) / 3.0;
    return float4(color.rgb * left + seen, lerp(color.a, 1.0, solid));
}

/// A texel of scene color at a camera-relative position, seen through the air and the fog of the view. Apply it
/// once, last. Material types get it without asking.
public float4 fogged(float4 color, float3 position)
{
    if (has_fog())
    {
        if (scene.air_around.w > 0.5)
        {
            color = behind_air(color, position);
        }
        return lerp(color, float4(scene.fog_color.rgb, 1.0), fog_amount(position));
    }
    return color;
}

/// What the view shows where nothing was drawn, as a texel of scene color, at a point of the screen in
/// normalized device coordinates: the sky or the camera's color, behind fog without an end.
public float4 background_color(float2 ndc)
{
    float3 direction = view_ray(ndc);
    float4 color = scene.background.w > 0.5
        ? float4(sky_radiance(direction), 1.0)
        : float4(scene.background.rgb, 0.0);
    return behind_fog(color, ndc, direction);
}

/// `color` at a point of the screen behind all of the fog, however far that reaches: for a background.
/// `direction` is the `view_ray` of the point.
public float4 behind_fog(float4 color, float2 ndc, float3 direction)
{
    if (has_fog())
    {
        float3 from = float3(0.0);
        if (is_orthographic())
        {
            float4 near = mul(view.inverse_view_proj, float4(ndc, 1.0, 1.0));
            from = near.xyz / near.w;
            direction = -view.view[2].xyz;
        }
        // Farther than anything that is drawn.
        color = lerp(color, float4(scene.fog_color.rgb, 1.0), fog_along(from, direction, 1e9));
    }
    return color;
}
