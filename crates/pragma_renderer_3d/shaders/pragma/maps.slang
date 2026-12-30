/// The maps of a material (DECISIONS.md #115 to #121): normal, roughness and metallic, occlusion and
/// emission, and two free textures of material types. For roots that define MATERIAL_MAPS as 1 before they
/// include `pragma/material_entries.slang`: that file calls `mapped_point`, and `ShadingPoint` then has
/// everything in it. A material type itself needs only `type_texture_0` and `type_texture_1`.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_maps;

import pragma.draw3d;
import pragma.material;
import pragma.materials;

#ifndef LAYERS
#define LAYERS 0
#endif
// CAPTURE is for pictures of a mesh in its own space (DECISIONS.md #205): there is no object then.
#ifndef CAPTURE
#define CAPTURE 0
#endif

float3 turn_normal(uint instance, float3 normal)
{
#if CAPTURE
    return normal;
#else
    return object_normal(instance, normal);
#endif
}

// `material_layout_entries` in `pipelines.rs` is the Rust side. 3 and 4 are those of `pragma.vertices`.
[[vk::binding(5, 2)]] Texture2D<float4> normal_map;
[[vk::binding(6, 2)]] Texture2D<float4> metallic_roughness_map;
[[vk::binding(7, 2)]] Texture2D<float4> occlusion_map;
[[vk::binding(8, 2)]] Texture2D<float4> emissive_map;
[[vk::binding(9, 2)]] Texture2D<float4> type_map_0;
[[vk::binding(10, 2)]] Texture2D<float4> type_map_1;

/// The first of `MaterialShading::textures` at `uv`, with the material's sampler; white without one.
/// Fragment stage only: it samples with implicit derivatives, so call it outside of branches.
public float4 type_texture_0(float2 uv)
{
    return sample_map(type_map_0, uv);
}

/// The second one.
public float4 type_texture_1(float2 uv)
{
    return sample_map(type_map_1, uv);
}

/// What a fragment needs to turn the normal of a map into the world. Of a mesh with tangents these are
/// the directions of the map's axes, else the place and the normal in the mesh.
public struct MapFrame
{
    internal float3 a;
    // 1 in w with tangents, 0 without.
    internal float4 b;
    internal nointerpolation uint instance;
};

/// The frame of a vertex: `position` and `normal` in the mesh's space (not packed), as moved by a skin,
/// and `vertex_tangent`.
public MapFrame map_frame(uint instance, float3 position, float3 normal, float4 tangent)
{
    return map_frame_with(instance, position, normal, tangent.xyz,
        cross(normal, tangent.xyz) * tangent.w, tangent.w != 0.0);
}

/// The same for a vertex that `skin` moves: `bind_normal` is the normal before that.
public MapFrame map_frame_skinned(uint instance, float4x4 skin, float3 position, float3 normal,
    float3 bind_normal, float4 tangent)
{
    float3 t = tangent.xyz;
    float3 b = cross(bind_normal, t) * tangent.w;
    skin_tangents(skin, bind_normal, t, b);
    return map_frame_with(instance, position, normal, t, b, tangent.w != 0.0);
}

MapFrame map_frame_with(uint instance, float3 position, float3 normal, float3 t, float3 b, bool tangents)
{
    MapFrame f;
    f.instance = instance;
    // Through the matrix for normals, as the normal itself, and none of the three normalized: their sum
    // is the normal of the bumpy surface in the mesh, so it is right for any scale.
    f.a = tangents ? turn_normal(instance, t) : position;
    f.b = tangents ? float4(turn_normal(instance, b), 1.0) : float4(normal, 0.0);
    return f;
}

#if LAYERS
// How the first vector of a frame and the coordinates change from pixel to pixel: two may need it, so it is found
// once and before all branches.
struct Slopes
{
    float3 dx;
    float3 dy;
    float2 du;
    float2 dv;
};
#endif

// The normal of the world for the normal `m` of a map. `normal` is the interpolated one of the world.
#if LAYERS
float3 world_normal(MapFrame f, float3 normal, Slopes slopes, float3 m)
#else
float3 world_normal(MapFrame f, float3 normal, float2 uv, float3 m)
#endif
{
    if (f.b.w > 0.5)
    {
        return f.a * m.x + f.b.xyz * m.y + normal * m.z;
    }
    // How the coordinates grow along the surface, times a factor (Mikkelsen's surface gradients).
    float3 n = normalize(f.b.xyz);
#if LAYERS
    float3 dx = slopes.dx;
    float3 dy = slopes.dy;
    float2 du = slopes.du;
    float2 dv = slopes.dv;
#else
    float3 dx = ddx(f.a);
    float3 dy = ddy(f.a);
    float2 du = ddx(uv);
    float2 dv = ddy(uv);
#endif
    float3 rx = cross(dy, n);
    float3 ry = cross(n, dx);
    float side = dot(dx, rx) < 0.0 ? -1.0 : 1.0;
    float3 along_u = (rx * du.x + ry * dv.x) * side;
    float3 along_v = (rx * du.y + ry * dv.y) * side;
    float square = dot(along_v, along_v);
    // Up in the image is against v; the tangent stands on that and on the normal, towards u.
    float3 b = along_v * -rsqrt(max(square, 1e-37));
    float3 t = cross(b, n);
    float towards = dot(t, along_u);
    if (square < 1e-37 || towards == 0.0)
    {
        // No coordinates to speak of.
        return normal;
    }
    t = towards < 0.0 ? -t : t;
    return turn_normal(f.instance, t * m.x + b * m.y + n * m.z);
}

/// The point of a fragment with the maps of its material. `normal` is the interpolated one; `side` is -1
/// where a two-sided surface is seen from behind, else 1. Call it outside of branches.
public ShadingPoint mapped_point(ObjectRef object, float3 position, float3 normal, MapFrame frame,
    float2 uv, float2 pixel, float side)
{
    Material m = load_material(object, uv);
    MaterialMaps maps = material_maps(object);
#if LAYERS
    Slopes slopes = { ddx(frame.a), ddy(frame.a), ddx(uv), ddy(uv) };
#endif
    // All fragments of a triangle have one material and go the same way, so derivatives are defined
    // behind these branches.
    float occlusion = 1.0;
    if (maps.metallic_roughness)
    {
        float3 packed = sample_map(metallic_roughness_map, uv).rgb;
        m.roughness = clamp(m.roughness * packed.g, 0.045, 1.0);
        m.metallic *= packed.b;
        occlusion = maps.shared_occlusion ? packed.r : 1.0;
    }
    if (maps.occlusion)
    {
        occlusion = sample_map(occlusion_map, uv).r;
    }
    if (maps.emissive)
    {
        m.emissive *= sample_map(emissive_map, uv).rgb;
    }
    // Normals that vary within a pixel make a surface rougher (DECISIONS.md #119). First those of the
    // mesh, from pixel to pixel.
    float3 smooth = normalize(normal);
    float3 nx = ddx(smooth);
    float3 ny = ddy(smooth);
    float spread = min(0.5 * (dot(nx, nx) + dot(ny, ny)), 0.18);
    float3 mapped = normal;
    if (maps.normal)
    {
        float3 s = sample_map(normal_map, uv).xyz * 2.0 - 1.0;
        // Two channels read as 0 in the third one.
        bool whole = s.z > 0.0;
        float z = whole ? s.z : sqrt(max(1.0 - dot(s.xy, s.xy), 0.0));
        // The mean of several normals is shorter than 1; what 8 bits may be off does not count.
        float shortened = max(1.0 - length(s) - 0.007, 0.0);
        spread += whole
            ? 2.0 * shortened / (1.0 - shortened) * maps.normal_scale * maps.normal_scale
            : 0.0;
#if LAYERS
        mapped = world_normal(frame, normal, slopes, float3(s.xy * maps.normal_scale, z));
#else
        mapped = world_normal(frame, normal, uv, float3(s.xy * maps.normal_scale, z));
#endif
    }
    float square = m.roughness * m.roughness;
    m.roughness = sqrt(sqrt(min(square * square + spread, 1.0)));
#if LAYERS
    ShadingPoint p = shading_point_with(m, 1.0 + maps.occlusion_strength * (occlusion - 1.0), mapped * side,
        object, position, normal * side, uv, pixel);
    MaterialLayers layers = material_layers(object);
    if (layers.anisotropy > 0.0)
    {
        p.along = world_normal(frame, normal, slopes, float3(layers.along, 0.0));
    }
    return p;
#else
    return shading_point_with(m, 1.0 + maps.occlusion_strength * (occlusion - 1.0), mapped * side,
        object, position, normal * side, uv, pixel);
#endif
}
