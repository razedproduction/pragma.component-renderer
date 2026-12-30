// Impostors in the color pass (DECISIONS.md #205), lit as the built-in material is.
import pragma.draw3d;
import pragma.impostors;
import pragma.lights;
import pragma.scene3d;
import pragma.shading;
import pragma.view;
#ifndef SHADOWS
#define SHADOWS 0
#endif

struct Placed
{
    float4 clip : SV_Position;
    ImpostorRay ray : PICTURES;
    // The columns of the normal matrix.
    nointerpolation float3 x : NORMAL_X;
    nointerpolation float3 y : NORMAL_Y;
    nointerpolation float3 z : NORMAL_Z;
    nointerpolation uint detail : DETAIL;
    ObjectRef object : OBJECT;
};

[shader("vertex")]
Placed vs(uint instance : SV_VulkanInstanceID, uint vertex : SV_VulkanVertexID)
{
    ImpostorCorner corner = impostor_corner(object_axes(instance), vertex);
    Placed o;
    o.clip = corner.clip;
    o.ray = corner.ray;
    o.x = object_normal(instance, float3(1.0, 0.0, 0.0));
    o.y = object_normal(instance, float3(0.0, 1.0, 0.0));
    o.z = object_normal(instance, float3(0.0, 0.0, 1.0));
    o.detail = object_detail(instance);
    o.object = object_ref(instance);
    return o;
}

float4 impostor_color(Placed i, out float depth)
{
    ImpostorHit hit = impostor_hit(i.ray, i.clip.xy);
    if (hit.coverage < 0.5 || faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
    float3 position = i.ray.at + i.ray.along * hit.way;
    depth = impostor_depth(position);
    float3 normal = impostor_normal(hit);
    Material m = impostor_material(hit, object_tint(i.object));
    float3 facing = normalize(i.x * normal.x + i.y * normal.y + i.z * normal.z);
    float3 color;
    if (m.unlit)
    {
        color = display_referred(m.base_color.rgb);
    }
    else
    {
        Surface s = lit_surface(position, facing, m);
#if SHADOWS
        s.shadow_normal = facing;
        // What casts the shadow has been seen from the light: the two are not in the same place to a texel or two.
        s.position += facing * (length(i.ray.along) * impostor_step(i.ray));
#endif
        color = far_light(s, m, i.clip.xy, m.base_color.a);
        color = min(color + local_lights(s, i.clip.xy, color), 65504.0);
    }
    return sample_color(fogged(float4(color, m.unlit ? 0.0 : 1.0), position));
}

struct ColorOut
{
    float4 color : SV_Target0;
    float depth : SV_Depth;
};

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
    float depth : SV_Depth;
};

[shader("fragment")]
ColorOut fs_lights(Placed i)
{
    ColorOut o;
    o.color = impostor_color(i, o.depth);
    return o;
}

[shader("fragment")]
IdsOut fs_lights_ids(Placed i)
{
    IdsOut o;
    o.color = impostor_color(i, o.depth);
    o.object = object_id(i.object);
    return o;
}
