/// Impostors (DECISIONS.md #205): what a mesh looks like from the nodes of a grid over the sphere of directions, and
/// how a ray meets it there.
///
/// `impostors.rs` is the Rust side.
module pragma_impostors;

import pragma.draw3d;
import pragma.impostor_grid;
import pragma.view;

// `ImpostorData::bytes` in `impostors.rs`.
struct ImpostorData
{
    // What the light of the material was divided by; whether it is unlit; texels across the sphere in a
    // picture; the last level.
    float4 values;
    float4 unused[2];
};

// In the places of a material with maps. All colors are times the coverage.
[[vk::binding(0, 2)]] StructuredBuffer<ImpostorData> impostor;
// Height over the middle, from 0 to 1, and the coverage.
[[vk::binding(1, 2)]] Texture2D<float4> height_map;
[[vk::binding(2, 2)]] SamplerState impostor_sampler;
// The color with the occlusion, the normal in the mesh with the roughness, the light with the metal.
[[vk::binding(5, 2)]] Texture2D<float4> base_map;
[[vk::binding(6, 2)]] Texture2D<float4> normal_map;
[[vk::binding(7, 2)]] Texture2D<float4> light_map;

/// What the fragments need to find the mesh.
public struct ImpostorRay
{
    // Points and directions as each of the three pictures has them: right, up, towards it. In radii.
    internal float3 point0;
    internal float3 ray0;
    internal float3 point1;
    internal float3 ray1;
    internal float3 point2;
    internal float3 ray2;
    /// The point on the quad and the way of the ray, camera-relative.
    public float3 at;
    public float3 along;
    // How much of each picture, and in w the pixels across the sphere.
    internal nointerpolation float4 shares;
    internal nointerpolation uint3 pictures;
};

public struct ImpostorCorner
{
    public float4 clip;
    public ImpostorRay ray;
    /// The point and the way in the mesh, from its middle.
    public float3 point;
    public float3 way;
};

/// The corner `vertex` of the six of the quad that stands for the mesh of `instance`.
public ImpostorCorner impostor_corner(ObjectAxes axes, uint vertex)
{
    bool parallel = view.projection[3][3] == 1.0;
    float3 forward = -view.view[2].xyz;
    float radius = max(length(axes.half), 1e-12);
    float3 eye = axes.inverse_direction(parallel ? -forward : -axes.centre);
    float away = length(eye);
    Side facing = side_of(eye / away);
    // As large as the sphere looks from there.
    float narrow = parallel ? 1.0 : sqrt(max(1.0 - radius * radius / (away * away), 0.04));
    // Two triangles: the left lower one, and the other.
    float2 corner = vertex == 0u ? float2(-1.0, -1.0) : vertex == 1u || vertex == 4u ? float2(1.0, -1.0)
        : vertex == 5u ? float2(1.0, 1.0) : float2(-1.0, 1.0);
    ImpostorCorner o;
    o.point = (facing.right * corner.x + facing.up * corner.y) * (radius / narrow);
    o.way = parallel ? -facing.towards * radius : o.point - eye;
    o.ray.at = axes.centre + axes.direction(o.point);
    o.ray.along = parallel ? axes.direction(o.way) : o.ray.at;
    o.clip = clip_position(o.ray.at);

    float2 place = grid_place(facing.towards);
    uint2 cell = uint2(min(floor(place), float(GRID - 2u)));
    float2 f = place - float2(cell);
    uint2 a = cell;
    uint2 b = cell + (f.x > f.y ? uint2(1u, 0u) : uint2(0u, 1u));
    uint2 c = cell + uint2(1u);
    o.ray.pictures = uint3(a.x + a.y * GRID, b.x + b.y * GRID, c.x + c.y * GRID);
    float scale = max(max(length(axes.x), length(axes.y)), length(axes.z));
    float pixels = view.projection[1][1] * view.viewport.w * radius * scale
        / max(clip_position(axes.centre).w, 1e-12);
    o.ray.shares = float4(1.0 - max(f.x, f.y), abs(f.x - f.y), min(f.x, f.y), pixels);
    float3 p = o.point / radius;
    float3 w = o.way / radius;
    Side s = side_at(a);
    o.ray.point0 = float3(dot(p, s.right), dot(p, s.up), dot(p, s.towards));
    o.ray.ray0 = float3(dot(w, s.right), dot(w, s.up), dot(w, s.towards));
    s = side_at(b);
    o.ray.point1 = float3(dot(p, s.right), dot(p, s.up), dot(p, s.towards));
    o.ray.ray1 = float3(dot(w, s.right), dot(w, s.up), dot(w, s.towards));
    s = side_at(c);
    o.ray.point2 = float3(dot(p, s.right), dot(p, s.up), dot(p, s.towards));
    o.ray.ray2 = float3(dot(w, s.right), dot(w, s.up), dot(w, s.towards));
    return o;
}

// Where a ray meets one picture.
struct Met
{
    float2 uv;
    // How far along the ray, times the coverage.
    float way;
    float coverage;
};

/// Where it meets the mesh.
public struct ImpostorHit
{
    internal float2 uv0;
    internal float2 uv1;
    internal float2 uv2;
    internal float3 shares;
    internal float level;
    /// How much of the pixel the mesh covers: less than a half is beside it.
    public float coverage;
    /// How far along the ray.
    public float way;
};

float2 picture_uv(uint picture, float2 place, float border)
{
    float2 inside = clamp(float2(place.x, -place.y) * (0.5 * FILLED) + 0.5, border, 1.0 - border);
    return (float2(uint2(picture % GRID, picture / GRID)) + inside) / float(GRID);
}

float2 sample_height(uint picture, float2 place, float level, float border)
{
    return height_map.SampleLevel(impostor_sampler, picture_uv(picture, place, border), level).rg;
}

// From -1 to 1; the middle where there is nothing.
float height_at(float2 texel)
{
    return texel.g > 0.02 ? 2.0 * texel.r / texel.g - 1.0 : 0.0;
}

Met meet(uint picture, float3 at, float3 ray, float level, float border)
{
    float down = -1.0 / min(ray.z, -1e-3);
    // First with the plane through the middle, then as high as the picture is where that led.
    float2 place = at.xy + ray.xy * (at.z * down);
    [unroll]
    for (uint step = 0u; step < 2u; step++)
    {
        float height = height_at(sample_height(picture, place, level, border));
        place = at.xy + ray.xy * ((at.z - height) * down);
    }
    Met m;
    m.uv = picture_uv(picture, place, border);
    float2 texel = height_map.SampleLevel(impostor_sampler, m.uv, level).rg;
    bool inside = max(abs(place.x), abs(place.y)) * FILLED <= 1.0;
    m.coverage = inside ? texel.g : 0.0;
    m.way = (at.z - height_at(texel)) * down * m.coverage;
    return m;
}

public ImpostorHit impostor_hit(ImpostorRay i)
{
    float4 values = impostor[0].values;
    ImpostorHit h;
    h.level = clamp(log2(values.z / max(i.shares.w, 1e-3)) - 0.5, 0.0, values.w);
    // Half a texel of the coarser of the two levels.
    float border = 0.5 * FILLED * exp2(ceil(h.level)) / values.z;
    Met a = meet(i.pictures.x, i.point0, i.ray0, h.level, border);
    Met b = meet(i.pictures.y, i.point1, i.ray1, h.level, border);
    Met c = meet(i.pictures.z, i.point2, i.ray2, h.level, border);
    h.uv0 = a.uv;
    h.uv1 = b.uv;
    h.uv2 = c.uv;
    h.shares = i.shares.xyz;
    h.coverage = dot(h.shares, float3(a.coverage, b.coverage, c.coverage));
    h.way = dot(h.shares, float3(a.way, b.way, c.way)) / max(h.coverage, 1e-3);
    return h;
}

float4 blend(Texture2D<float4> map, ImpostorHit h)
{
    return (map.SampleLevel(impostor_sampler, h.uv0, h.level) * h.shares.x
        + map.SampleLevel(impostor_sampler, h.uv1, h.level) * h.shares.y
        + map.SampleLevel(impostor_sampler, h.uv2, h.level) * h.shares.z) / max(h.coverage, 1e-3);
}

/// The normal in the mesh, not normalized, and the roughness.
public float4 impostor_normal(ImpostorHit h)
{
    float4 texel = blend(normal_map, h);
    return float4(texel.xyz * 2.0 - 1.0, texel.w);
}

/// What the material is there; the occlusion is in the alpha of its color.
public Material impostor_material(ImpostorHit h, float roughness, float3 tint)
{
    float4 values = impostor[0].values;
    float4 light = blend(light_map, h);
    Material m;
    m.base_color = blend(base_map, h);
    m.base_color.rgb *= tint;
    m.emissive = light.rgb * (values.x * view.pre_exposure);
    m.metallic = light.w;
    m.roughness = clamp(roughness, 0.045, 1.0);
    m.unlit = values.y > 0.5;
    return m;
}

/// The way along the ray that is as long as two texels of the picture are wide.
public float impostor_step(ImpostorRay i)
{
    return 4.0 / (impostor[0].values.z * max(length(i.ray0), 1e-6));
}

/// The depth of a camera-relative position, for `SV_Depth`.
public float impostor_depth(float3 position)
{
    float4 clip = clip_position(position);
    return clip.z / clip.w;
}
