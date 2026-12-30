// Impostors where they are not lit (DECISIONS.md #205): the depth prepass, with and without normals, the shadow maps
// and the object ids.
import pragma.draw3d;
import pragma.impostors;
import pragma.normals;
import pragma.view;

struct Placed
{
    float4 clip : SV_Position;
    ImpostorRay ray : PICTURES;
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
    o.detail = object_detail(instance);
    o.object = object_ref(instance);
    return o;
}

struct TurnedOut
{
    Placed placed;
    nointerpolation float3 x : NORMAL_X;
    nointerpolation float3 y : NORMAL_Y;
    nointerpolation float3 z : NORMAL_Z;
};

[shader("vertex")]
TurnedOut vs_normals(uint instance : SV_VulkanInstanceID, uint vertex : SV_VulkanVertexID)
{
    TurnedOut o;
    o.placed = vs(instance, vertex);
    o.x = object_normal(instance, float3(1.0, 0.0, 0.0));
    o.y = object_normal(instance, float3(0.0, 1.0, 0.0));
    o.z = object_normal(instance, float3(0.0, 0.0, 1.0));
    return o;
}

ImpostorHit seen(Placed i, bool shadow = false)
{
    ImpostorHit hit;
    if (shadow)
    {
        hit = impostor_shadow_hit(i.ray, i.clip.xy);
    }
    else
    {
        hit = impostor_hit(i.ray, i.clip.xy);
    }
    if (hit.coverage < 0.5 || faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
    return hit;
}

// A little farther than in the color pass, which keeps what is as near: the two may round differently.
float behind(Placed i, ImpostorHit hit)
{
    return impostor_depth(i.ray.at + i.ray.along * hit.way) * 0.99999;
}

[shader("fragment")]
float fs(Placed i) : SV_Depth
{
    return behind(i, seen(i));
}

// The pictures have few texels, so what is lit is not quite where its shadow is cast from: farther from the light
// by the width of a texel or two.
[shader("fragment")]
float fs_shadow(Placed i) : SV_Depth
{
    ImpostorHit hit = seen(i, true);
    float3 position = i.ray.at + i.ray.along * (hit.way + impostor_step(i.ray));
    return impostor_depth(position);
}

struct NormalsOut
{
    float4 normal : SV_Target0;
    float depth : SV_Depth;
};

[shader("fragment")]
NormalsOut fs_normals(TurnedOut i)
{
    ImpostorHit hit = seen(i.placed);
    float3 n = impostor_normal(hit);
    NormalsOut o;
    o.normal = encode_normal(normalize(mul((float3x3)view.view, i.x * n.x + i.y * n.y + i.z * n.z)));
    o.depth = behind(i.placed, hit);
    return o;
}

struct IdOut
{
    uint object : SV_Target0;
    float depth : SV_Depth;
};

[shader("fragment")]
IdOut fs_ids(Placed i)
{
    IdOut o;
    o.depth = behind(i, seen(i));
    o.object = object_id(i.object);
    return o;
}
