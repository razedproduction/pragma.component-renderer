/// The materials of the 3D pass: group 2 (DECISIONS.md #75, #105).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_materials;

import pragma.draw3d;
import pragma.view;

// `material_bytes` in `material.rs` is the Rust side.
struct MaterialData
{
    float4 base_color;
    // The alpha has the bits of `material_maps`.
    float4 emissive;
    // Metallic, roughness, unlit with a quarter of the cutoff; the bits of the last one are the slot of the parameters of a material
    // type, 0 without (DECISIONS.md #101).
    float4 params;
};

// Every material of the type; the textures are those of one set.
[[vk::binding(0, 2)]] StructuredBuffer<MaterialData> materials;
[[vk::binding(1, 2)]] Texture2D<float4> base_color_texture;
[[vk::binding(2, 2)]] SamplerState base_color_sampler;

/// The material of `o` at `uv`. Fragment stage only: it samples with implicit derivatives, so
/// call it outside of branches.
public Material load_material(ObjectRef o, float2 uv)
{
    MaterialData d = materials[object_material(o)];
    Material m;
    m.base_color = d.base_color * sample_map(base_color_texture, uv);
    m.base_color.rgb *= object_tint(o);
    m.emissive = d.emissive.rgb * view.pre_exposure;
    m.metallic = clamp(d.params.x, 0.0, 1.0);
    m.roughness = clamp(d.params.y, 0.045, 1.0);
    m.unlit = d.params.z > 0.5;
    return m;
}

/// The opacity of the material of `o` at `uv`, from 0 to 1: the alpha of `Material::base_color`. Fragment
/// stage only, outside of branches.
public float material_alpha(ObjectRef o, float2 uv)
{
    float alpha = materials[object_material(o)].base_color.a;
    return saturate(alpha * sample_map(base_color_texture, uv).a);
}

/// The level of the color texture that fits the pixel at `uv`, or -1 for a texture with one level. A sampler
/// with anisotropy reads a finer one where a surface is seen flat. Fragment stage only, outside of branches.
public float material_mip_level(float2 uv)
{
    uint width;
    uint height;
    uint levels;
    base_color_texture.GetDimensions(0u, width, height, levels);
    float2 size = float2(float(width), float(height));
    float2 dx = ddx(uv) * size;
    float2 dy = ddy(uv) * size;
    float level = 0.5 * log2(max(max(dot(dx, dx), dot(dy, dy)), 1e-12));
    return levels > 1u ? clamp(level, 0.0, float(levels - 1u)) : -1.0;
}

/// Where the alpha is less than this the surface has a hole; 0 for a material without holes.
public float alpha_cutoff(ObjectRef o)
{
    // `material_bytes` in `material.rs` puts a quarter of it on top of whether it is unlit.
    return frac(materials[object_material(o)].params.z) * 4.0;
}

/// Whether it lets light through and has a shadow of points (DECISIONS.md #188): then it has no cutoff.
public bool pattern_shadow(ObjectRef o)
{
    float bits = materials[object_material(o)].params.z;
    return bits < 0.0 || bits > 2.0;
}

/// Which maps a material has, and their numbers: for `pragma.maps`.
public struct MaterialMaps
{
    public bool normal;
    public bool metallic_roughness;
    public bool occlusion;
    /// The occlusion is in the texture of metallic and roughness.
    public bool shared_occlusion;
    public bool emissive;
    public float normal_scale;
    public float occlusion_strength;
};

/// The maps of the material of `o`. Only with the bindings for maps: elsewhere the bits are something
/// else.
public MaterialMaps material_maps(ObjectRef o)
{
    // `map_bits` in `material.rs` is the Rust side.
    uint bits = asuint(materials[object_material(o)].emissive.w);
    MaterialMaps m;
    m.normal_scale = float(int(bits << 16u) >> 16) / 4096.0;
    m.occlusion_strength = float((bits >> 16u) & 255u) / 255.0;
    m.normal = (bits & (1u << 24u)) != 0u;
    m.metallic_roughness = (bits & (1u << 25u)) != 0u;
    m.occlusion = (bits & (1u << 26u)) != 0u;
    m.emissive = (bits & (1u << 27u)) != 0u;
    m.shared_occlusion = (bits & (1u << 28u)) != 0u;
    return m;
}

/// Samples a texture of the material with the material's sampler. Fragment stage only.
public float4 sample_map(Texture2D<float4> map, float2 uv)
{
    // The same for the whole picture. Without the branch a bias of 0 costs as much as any other.
    if (view.texture_bias == 0.0)
    {
        return map.Sample(base_color_sampler, uv);
    }
    return map.SampleBias(base_color_sampler, uv, view.texture_bias);
}

/// The layers of a material (`MaterialDesc::clearcoat` and those after it).
public struct MaterialLayers
{
    public float coat;
    public float coat_roughness;
    public float anisotropy;
    /// The cosine and the sine of the angle from the tangent to where highlights are long.
    public float2 along;
    public float3 sheen;
    public float sheen_roughness;
};

/// The layers of the material of `o`. Only in shaders with LAYERS: other materials have none, and it reads some
/// other object there.
public MaterialLayers material_layers(ObjectRef o)
{
    // `layer_bytes` in `material.rs` is the Rust side.
    SlotRows p = slot_rows(asuint(materials[object_material(o)].params.w));
    MaterialLayers m;
    m.coat = p.rows[0].x;
    m.coat_roughness = p.rows[0].y;
    m.anisotropy = p.rows[0].z;
    m.sheen = p.rows[1].rgb;
    m.sheen_roughness = p.rows[1].w;
    m.along = p.rows[2].xy;
    return m;
}

/// The parameters of a material with a type of its own (`MaterialShading::parameters`).
public struct MaterialParameters
{
    public float4 rows[8];
};

/// The parameters of the material of `o`. Only in the shader of a material type: other materials have
/// none, and it reads some other object there.
public MaterialParameters material_parameters(ObjectRef o)
{
    MaterialParameters p;
    p.rows = slot_rows(asuint(materials[object_material(o)].params.w)).rows;
    return p;
}
