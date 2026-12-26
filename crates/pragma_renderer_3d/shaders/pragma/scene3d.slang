/// The 3D scene's uniform, bind group 1 (DECISIONS.md #17): the directional light, the sky, the
/// clusters of the other lights, the fog.
///
/// All light in it is in scene units: times `view.pre_exposure` of `pragma.view` (DECISIONS.md #111).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_scene3d;

import pragma.view;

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

/// Whether the view has fog.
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

/// A texel of scene color at a camera-relative position, seen through the fog of the view. Apply it once,
/// last. Material types get it without asking.
public float4 fogged(float4 color, float3 position)
{
    if (has_fog())
    {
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
