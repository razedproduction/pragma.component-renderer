// A mesh drawn as a hologram over the scene: object data through the accessors of
// `pragma.draw3d`, the view through `pragma.view`. Nothing here knows how either is laid out.
import game.rim;
import pragma.draw3d;
import pragma.view;

#ifndef SCANLINES
#define SCANLINES 0
#endif

struct VertexOut
{
    float4 clip : SV_Position;
    float3 relative : POSITION;
    float3 normal : NORMAL;
    // Last: it may grow.
    ObjectRef object : OBJECT;
};

[shader("vertex")]
VertexOut vs(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(1)]] float2 normal)
{
    VertexOut o;
    o.relative = object_position(instance, position.xyz);
    o.clip = clip_position(o.relative);
    o.normal = object_normal(instance, vertex_normal(normal));
    o.object = object_ref(instance);
    return o;
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    // A color of its own for every object.
    float hue = float(object_id(i.object)) * 0.4;
    float3 tint = 0.6 + 0.4 * cos(6.2831853 * (hue + float3(0.5, 0.2, 0.0)));
    float glow = 0.15 + rim(i.relative, i.normal);
#if SCANLINES
    glow *= 0.75 + 0.25 * sin(i.clip.y * 0.8 + view.time * 6.0);
#endif
    // Added to the picture, and shown as given.
    return display_color(tint * glow);
}
