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
    float4 emissive;
    // Metallic, roughness, unlit; the bits of the last one are the slot of the parameters of a material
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
    m.base_color = d.base_color * base_color_texture.Sample(base_color_sampler, uv);
    m.emissive = d.emissive.rgb * view.pre_exposure;
    m.metallic = clamp(d.params.x, 0.0, 1.0);
    m.roughness = clamp(d.params.y, 0.045, 1.0);
    m.unlit = d.params.z > 0.5;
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
