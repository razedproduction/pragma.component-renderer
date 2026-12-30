// The whole sky of a night as one image, for the light of the surroundings (DECISIONS.md #194): that of the Sun and that of the
// Moon in the air. As `Surroundings::Image` has it: around the y axis, with -z in its middle.
import pragma.air;

[[vk::binding(0, 0)]] ConstantBuffer<AirParams> air;
[[vk::binding(1, 0)]] ConstantBuffer<AirParams> moon;
[[vk::binding(2, 0)]] Texture2D<float4> sky_table;
[[vk::binding(3, 0)]] Texture2D<float4> moon_table;
[[vk::binding(4, 0)]] SamplerState smooth;
[[vk::binding(5, 0)]] [[vk::image_format("rgba16f")]] WTexture2D<float4> target;

[shader("compute")]
[numthreads(8, 8, 1)]
void make_whole(uint3 id : SV_DispatchThreadID)
{
    uint2 size;
    target.GetDimensions(size.x, size.y);
    float2 at = (float2(id.xy) + 0.5) / float2(size);
    float turn = (at.x - 0.5) * 2.0 * PI;
    float down = at.y * PI;
    float3 d = float3(sin(down) * sin(turn), cos(down), -sin(down) * cos(turn));
    float3 light = sky_table.SampleLevel(smooth, sky_place(d, air.sun.xyz, air.ozone.w), 0.0).rgb;
    // Its place is that of its light; without any its table is black.
    light += moon_table.SampleLevel(smooth, sky_place(d, moon.sun.xyz, moon.ozone.w), 0.0).rgb;
    target.Store(id.xy, float4(min(light, 65504.0), 1.0));
}
