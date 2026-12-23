/// The 3D scene's uniform, bind group 1 (DECISIONS.md #17): the light, the sky.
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
