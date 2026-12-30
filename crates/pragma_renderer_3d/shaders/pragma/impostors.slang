/// Impostors (DECISIONS.md #205): what a mesh looks like from the nodes of a grid over the sphere of directions, and
/// how a ray meets it there.
///
/// `impostors.rs` is the Rust side.
module pragma_impostors;

import pragma.draw3d;
import pragma.impostor_grid;
import pragma.numbers;
import pragma.view;

// `ImpostorData::bytes` in `impostors.rs`.
struct ImpostorData
{
    // What the light of the material was divided by, 0 if it has none; whether it is unlit; texels across the sphere
    // in a picture; the last level.
    float4 values;
    float4 unused[2];
};

// In the places of a material with maps. All values are times the coverage.
[[vk::binding(0, 2)]] StructuredBuffer<ImpostorData> impostor;
// Height over the middle, from 0 to 1, the coverage, the roughness and the metal: what finds the surface comes with
// what most materials need.
[[vk::binding(1, 2)]] Texture2D<float4> height_map;
[[vk::binding(2, 2)]] SamplerState impostor_sampler;
// The color with the occlusion, the normal in the mesh, and the light, which is there if `values.x` is not 0.
[[vk::binding(5, 2)]] Texture2D<float4> base_map;
[[vk::binding(6, 2)]] Texture2D<float4> normal_map;
[[vk::binding(7, 2)]] Texture2D<float4> light_map;

// From how many pixels across the sphere on a second step finds the height, and from where to where on all three of
// the nearest pictures are blended. Below, a pixel is of one picture: that takes a third of the time, and there are too
// few pixels for the difference (DECISIONS.md #205).
static const float FINE = 32.0;
static const float BLEND_FROM = 40.0;
static const float BLEND_TO = 56.0;
// How near the shares of the two nearest pictures are while their pixels mix.
static const float MIX = 0.2;

/// What the fragments need to find the mesh.
public struct ImpostorRay
{
    // The point and the ray as the two nearest pictures have them: right, up, towards it. In radii.
    internal float3 point0;
    internal float3 ray0;
    internal float3 point1;
    internal float3 ray1;
    /// The point on the quad and the way of the ray, camera-relative.
    public float3 at;
    public float3 along;
    // How many of 64 pixels take the second picture, and how many blend all of them; the level and half a texel of
    // it as a part of a picture.
    internal nointerpolation float4 choice;
    // Six bits for each of the pictures, the nearest first, one each for the second step, a material with light and one
    // that is unlit; two shares in 16 bits.
    internal nointerpolation uint2 pictures;
};

public struct ImpostorCorner
{
    public float4 clip;
    public ImpostorRay ray;
    /// The point and the way in the mesh, from its middle.
    public float3 point;
    public float3 way;
};

float3 seen_from(Side s, float3 v)
{
    return float3(dot(v, s.right), dot(v, s.up), dot(v, s.towards));
}

uint2 node_of(uint picture)
{
    return uint2(picture % GRID, picture / GRID);
}

/// The corner `vertex` of the six of the quad that stands for the mesh of `instance`.
public ImpostorCorner impostor_corner(ObjectAxes axes, uint vertex)
{
    bool parallel = view.projection[3][3] == 1.0;
    float3 forward = -view.view[2].xyz;
    float radius = max(length(axes.half), 1e-12);
    float3 eye = axes.inverse_direction(parallel ? -forward : -axes.centre);
    float away = length(eye);
    Side facing = side_of(eye / away);
    // As large as the sphere looks from there, or as the box if that is less, which it nearly always is.
    float narrow = parallel ? 1.0 : sqrt(max(1.0 - radius * radius / (away * away), 0.04));
    float near = dot(abs(facing.towards), axes.half);
    float larger = parallel ? 1.0 : away / max(away - near, 0.2 * away);
    float2 box = float2(dot(abs(facing.right), axes.half), dot(abs(facing.up), axes.half)) * larger;
    // Two texels more: the pictures are soft at their edges.
    float soft = 4.0 / impostor[0].values.z;
    float2 size = min(box + soft * radius, float2(radius / narrow));
    // Two triangles: the left lower one, and the other.
    float2 corner = vertex == 0u ? float2(-1.0, -1.0) : vertex == 1u || vertex == 4u ? float2(1.0, -1.0)
        : vertex == 5u ? float2(1.0, 1.0) : float2(-1.0, 1.0);
    ImpostorCorner o;
    o.point = facing.right * (corner.x * size.x) + facing.up * (corner.y * size.y);
    o.way = parallel ? -facing.towards * radius : o.point - eye;
    o.ray.at = axes.centre + axes.direction(o.point);
    o.ray.along = parallel ? axes.direction(o.way) : o.ray.at;
    o.clip = clip_position(o.ray.at);

    // The three pictures around the direction, and how near each is.
    float2 place = grid_place(facing.towards);
    uint2 cell = uint2(min(floor(place), float(GRID - 2u)));
    float2 f = place - float2(cell);
    uint base = cell.x + cell.y * GRID;
    uint3 pictures = uint3(base, base + (f.x > f.y ? 1u : GRID), base + 1u + GRID);
    float3 shares = float3(1.0 - max(f.x, f.y), abs(f.x - f.y), min(f.x, f.y));
    // The nearest first.
    if (shares.x < shares.y)
    {
        shares = shares.yxz;
        pictures = pictures.yxz;
    }
    if (shares.y < shares.z)
    {
        shares = shares.xzy;
        pictures = pictures.xzy;
    }
    if (shares.x < shares.y)
    {
        shares = shares.yxz;
        pictures = pictures.yxz;
    }
    // Without the share that the third has too the two change over without a jump, whichever the third is.
    float2 two = shares.xy - shares.z;
    float second = two.y / max(two.x + two.y, 1e-6);
    float scale = max(max(length(axes.x), length(axes.y)), length(axes.z));
    float pixels = view.projection[1][1] * view.viewport.w * radius * scale
        / max(clip_position(axes.centre).w, 1e-12);
    float4 values = impostor[0].values;
    float level = clamp(log2(values.z / max(pixels, 1e-3)) - 0.5, 0.0, values.w);
    // Half a texel of the coarser of the two levels.
    float border = 0.5 * FILLED * exp2(ceil(level)) / values.z;
    o.ray.choice = float4(saturate((second - 0.5) / MIX + 0.5) * 64.0,
        saturate((pixels - BLEND_FROM) / (BLEND_TO - BLEND_FROM)) * 64.0, level, border);
    o.ray.pictures = uint2(pictures.x | pictures.y << 6u | pictures.z << 12u | (pixels > FINE ? 1u << 18u : 0u)
            | (values.x > 0.0 ? 1u << 19u : 0u) | (values.y > 0.5 ? 1u << 20u : 0u),
        uint(shares.x * 65535.0) | uint(shares.y * 65535.0) << 16u);
    float3 p = o.point / radius;
    float3 w = o.way / radius;
    Side s = side_at(node_of(pictures.x));
    o.ray.point0 = seen_from(s, p);
    o.ray.ray0 = seen_from(s, w);
    s = side_at(node_of(pictures.y));
    o.ray.point1 = seen_from(s, p);
    o.ray.ray1 = seen_from(s, w);
    return o;
}

/// Where a ray meets the mesh, in one picture or in three.
public struct ImpostorHit
{
    internal float2 uv0;
    internal float2 uv1;
    internal float2 uv2;
    internal float3 shares;
    internal bool blended;
    // Whether the material has light, and is unlit.
    internal bool light;
    internal bool unlit;
    internal float level;
    // Roughness and metal.
    internal float2 kind;
    /// How much of the pixel the mesh covers: less than a half is beside it.
    public float coverage;
    /// How far along the ray.
    public float way;
};

// Where a ray meets one picture.
struct Met
{
    float2 uv;
    // How far along the ray; the texel there.
    float way;
    float4 texel;
};

// From -1 to 1; the middle where there is nothing.
float height_at(float4 texel)
{
    return texel.g > 0.02 ? 2.0 * texel.r / texel.g - 1.0 : 0.0;
}

float4 sample_height(float2 corner, float2 place, float level, float border, out float2 uv)
{
    float2 inside = clamp(float2(place.x, -place.y) * (0.5 * FILLED) + 0.5, border, 1.0 - border);
    uv = (corner + inside) * (1.0 / float(GRID));
    return height_map.SampleLevel(impostor_sampler, uv, level);
}

Met meet(uint picture, float3 at, float3 ray, float level, float border, bool fine)
{
    float2 corner = float2(node_of(picture));
    float down = -1.0 / min(ray.z, -1e-3);
    // First with the plane through the middle, then as high as the picture is where that led.
    float2 start = at.xy + ray.xy * (at.z * down);
    float2 slope = ray.xy * down;
    Met m;
    m.texel = sample_height(corner, start, level, border, m.uv);
    // Where there is nothing the height is that of the plane, and all further steps stay there.
    if (m.texel.g > 0.02)
    {
        if (fine)
        {
            m.texel = sample_height(corner, start - slope * height_at(m.texel), level, border, m.uv);
        }
        float2 place = start - slope * height_at(m.texel);
        m.texel = sample_height(corner, place, level, border, m.uv);
        m.texel = max(abs(place.x), abs(place.y)) * FILLED <= 1.0 ? m.texel : float4(0.0);
    }
    m.way = (at.z - height_at(m.texel)) * down;
    return m;
}

/// `pixel` is the place in the target.
public ImpostorHit impostor_hit(ImpostorRay i, float2 pixel)
{
    ImpostorHit h;
    h.level = i.choice.z;
    float border = i.choice.w;
    // Turned, so that it has nothing to do with that of `faded_out`.
    float order = float(pattern(uint2(pixel_at(pixel)).yx ^ uint2(5u, 2u))) + 0.5;
    bool fine = (i.pictures.x & 1u << 18u) != 0u;
    h.light = (i.pictures.x & 1u << 19u) != 0u;
    h.unlit = (i.pictures.x & 1u << 20u) != 0u;
    h.blended = order < i.choice.y;
    h.uv1 = float2(0.0);
    h.uv2 = float2(0.0);
    h.shares = float3(1.0, 0.0, 0.0);
    if (!h.blended)
    {
        bool other = order < i.choice.x;
        Met m = meet(i.pictures.x >> (other ? 6u : 0u) & 63u, other ? i.point1 : i.point0, other ? i.ray1 : i.ray0,
            h.level, border, fine);
        h.uv0 = m.uv;
        h.kind = m.texel.ba;
        h.coverage = m.texel.g;
        h.way = m.way;
    }
    else
    {
        uint3 pictures = uint3(i.pictures.x, i.pictures.x >> 6u, i.pictures.x >> 12u) & 63u;
        Side s = side_at(node_of(pictures.x));
        Side third = side_at(node_of(pictures.z));
        float3 p = s.right * i.point0.x + s.up * i.point0.y + s.towards * i.point0.z;
        float3 w = s.right * i.ray0.x + s.up * i.ray0.y + s.towards * i.ray0.z;
        Met a = meet(pictures.x, i.point0, i.ray0, h.level, border, fine);
        Met b = meet(pictures.y, i.point1, i.ray1, h.level, border, fine);
        Met c = meet(pictures.z, seen_from(third, p), seen_from(third, w), h.level, border, fine);
        h.uv0 = a.uv;
        h.uv1 = b.uv;
        h.uv2 = c.uv;
        h.shares.xy = float2(uint2(i.pictures.y & 0xffffu, i.pictures.y >> 16u)) / 65535.0;
        h.shares.z = 1.0 - h.shares.x - h.shares.y;
        h.kind = a.texel.ba * h.shares.x + b.texel.ba * h.shares.y + c.texel.ba * h.shares.z;
        // One that the ray passes by says nothing of the height.
        float3 covers = h.shares * float3(a.texel.g, b.texel.g, c.texel.g);
        h.coverage = covers.x + covers.y + covers.z;
        h.way = dot(covers, float3(a.way, b.way, c.way)) / max(h.coverage, 1e-3);
    }
    h.kind /= max(h.coverage, 1e-3);
    return h;
}

/// The same for a shadow map, always in one picture: they have many pixels for an object, and what a shadow falls on
/// smooths it.
public ImpostorHit impostor_shadow_hit(ImpostorRay i, float2 pixel)
{
    i.choice.y = 0.0;
    return impostor_hit(i, pixel);
}

float4 blend(Texture2D<float4> map, ImpostorHit h)
{
    float4 sum = map.SampleLevel(impostor_sampler, h.uv0, h.level);
    if (h.blended)
    {
        sum = sum * h.shares.x + map.SampleLevel(impostor_sampler, h.uv1, h.level) * h.shares.y
            + map.SampleLevel(impostor_sampler, h.uv2, h.level) * h.shares.z;
    }
    return sum / max(h.coverage, 1e-3);
}

/// The normal in the mesh, not normalized.
public float3 impostor_normal(ImpostorHit h)
{
    return blend(normal_map, h).xyz * 2.0 - 1.0;
}

/// What the material is there; the occlusion is in the alpha of its color.
public Material impostor_material(ImpostorHit h, float3 tint)
{
    Material m;
    m.base_color = blend(base_map, h);
    m.base_color.rgb *= tint;
    m.emissive = float3(0.0);
    if (h.light)
    {
        m.emissive = blend(light_map, h).rgb * (impostor[0].values.x * view.pre_exposure);
    }
    m.metallic = h.kind.y;
    m.roughness = clamp(h.kind.x, 0.045, 1.0);
    m.unlit = h.unlit;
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
