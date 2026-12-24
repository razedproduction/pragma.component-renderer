/// The 3D scene's uniform, bind group 1 (DECISIONS.md #17): the directional light, the sky, the
/// clusters of the other lights.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_scene3d;

/// `Scene3d` writes it for each view.
public struct Scene
{
    /// xyz: the direction the light travels; w: 1 when there is a light.
    public float4 light_direction;
    /// Color times illuminance (lux).
    public float4 light_illuminance;
    /// The sky in nits.
    public float4 sky_zenith;
    public float4 sky_horizon;
    public float4 sky_ground;
    /// w: 1 when the background is the sky.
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
};

[[vk::binding(0, 1)]] public ConstantBuffer<Scene> scene;

/// The sky's radiance in a normalized direction, in nits.
public float3 sky_radiance(float3 direction)
{
    float up = direction.y;
    if (up >= 0.0)
    {
        return lerp(scene.sky_horizon.rgb, scene.sky_zenith.rgb, sqrt(up));
    }
    return lerp(scene.sky_horizon.rgb, scene.sky_ground.rgb, sqrt(-up));
}
