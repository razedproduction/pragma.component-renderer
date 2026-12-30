// Shadows of the sun that get softer with the distance of what casts them, `ShadowSettings::soft_sun`: a pass over the
// depth and the normals of the scene, before what is lit (DECISIONS.md #240).
import pragma.fullscreen;
import pragma.normals;
import pragma.numbers;
import pragma.scene3d;
import pragma.screen;
import pragma.shadows;
import pragma.view;

// `SoftSun` in `soft_sun.rs` binds them in the places of the lighting inputs.
[[vk::binding(1, 1)]] Texture2D<float> depth_target;
[[vk::binding(2, 1)]] Texture2D<float4> normals;
// What a feature of the program set, or one texel that changes nothing.
[[vk::binding(4, 1)]] Texture2D<float4> sun_shadow;
[[vk::binding(5, 1)]] SamplerState input_sampler;

struct VertexOut
{
    float4 clip : SV_Position;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    VertexOut o;
    o.clip = fullscreen_position(vertex);
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    int2 pixel = pixel_at(i.clip.xy);
    float depth = depth_target.Load(int3(pixel, 0));
    float3 to_sun = normalize(-scene.light_direction.xyz);
    if (depth <= 0.0)
    {
        return float4(1.0);
    }
    float3 position = screen_position(i.clip.xy, depth);
    float4 texel = normals.Load(int3(pixel, 0));
    // They are in the space of the view.
    float3 normal = has_normal(texel) ? mul(decode_normal(texel), (float3x3)view.view)
        : screen_normal(depth_target, pixel, position);
    // Not where a surface is turned away. One with a normal map may still be turned a little back.
    if (dot(normal, to_sun) < -0.5)
    {
        return float4(1.0);
    }
    float light = sun_shadow_soft(position, normal, to_sun, i.clip.xy);
    return float4(light * sun_shadow.SampleLevel(input_sampler, i.clip.xy / view.viewport.zw * view.used, 0.0).r);
}
