/// Access to object, material and mesh data in the 3D pass: the only module that knows how the
/// renderer lays them out (DECISIONS.md #66).
///
/// The layout will change (spatial frames, one storage buffer per material type). A shader that
/// goes through these functions compiles again unchanged when it does; the bindings, `Record` and
/// `MaterialData` are private to this file. The public part is the stable interface
/// (docs/shaders.md).
module pragma_draw3d;

// ---- Objects: group 3, two matrix-sized records per instance, then tightly packed joints. ----

// First record: the camera-relative model matrix. Its last row is implicit, so those lanes carry
// the low corner of the local bounds and 1 for a compact mesh. Second record: the normal matrix,
// the high corner in the same lanes, and in the last column the object index, the first joint and
// the material's id. `write_instance` in `forward.rs` is the Rust side.
struct Record
{
    column_major float4x4 m;
};

[[vk::binding(0, 3)]] StructuredBuffer<Record> records;

float4x4 model_record(uint instance)
{
    return records[2u * instance].m;
}

float4x4 normal_record(uint instance)
{
    return records[2u * instance + 1u].m;
}

/// What a fragment shader needs to find its object and material. Pass it on as the **last** field
/// of the vertex output: it may grow. Read it through the functions below only.
public struct ObjectRef
{
    internal nointerpolation uint object;
};

/// The object and material of an instance; `instance` is `SV_VulkanInstanceID` everywhere here.
public ObjectRef object_ref(uint instance)
{
    ObjectRef o;
    o.object = asuint(normal_record(instance)[0][3]);
    return o;
}

/// The value for the view's object-id target; 0 is no object (DECISIONS.md #36, #57).
public uint object_id(ObjectRef o)
{
    return o.object;
}

/// The camera-relative position of a point in the mesh's space, as the vertex input has it. Pass
/// it through `clip_position` of `pragma.view`: passes that do agree in depth to the bit.
public float3 object_position(uint instance, float3 position)
{
    return mul(model_record(instance), float4(position, 1.0)).xyz;
}

/// The direction of a mesh-space normal. Not normalized.
public float3 object_normal(uint instance, float3 normal)
{
    return mul((float3x3)normal_record(instance), normal);
}

/// Decodes the octahedral normal of a vertex.
public float3 vertex_normal(float2 encoded)
{
    float z = 1.0 - abs(encoded.x) - abs(encoded.y);
    float2 folded = (1.0 - abs(encoded.yx)) * select(encoded >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, encoded), z));
}

// The first joint of an instance in `records`; 0 without a skin.
uint first_joint(uint instance)
{
    return asuint(normal_record(instance)[1][3]);
}

/// The position of a compact skinned vertex in the mesh's space: 0..1 within the local bounds.
/// Without a skin the model matrix already contains this step.
public float3 unpack_position(uint instance, float3 packed)
{
    float3 lo = model_record(instance)[3].xyz;
    float3 hi = normal_record(instance)[3].xyz;
    return lo + packed * (hi - lo);
}

/// The blended joint matrix of a skinned vertex.
public float4x4 skin_matrix(uint instance, uint4 joints, float4 weights)
{
    uint base = first_joint(instance);
    return records[base + joints.x].m * weights.x + records[base + joints.y].m * weights.y
        + records[base + joints.z].m * weights.z + records[base + joints.w].m * weights.w;
}

/// A mesh-space position moved by its joints.
public float3 skin_position(float4x4 skin, float3 position)
{
    return mul(skin, float4(position, 1.0)).xyz;
}

/// A normal turned by its joints: the inverse transpose of the blended linear map. Keeps the sign
/// for reflections, and the direction when the map is singular.
public float3 skin_normal(float4x4 skin, float3 normal)
{
    float3x3 columns = transpose((float3x3)skin);
    float3 x = columns[0];
    float3 y = columns[1];
    float3 z = columns[2];
    float3 cx = cross(y, z);
    float3 cy = cross(z, x);
    float3 cz = cross(x, y);
    float det = dot(x, cx);
    float3 n = normal;
    if (abs(det) > 1e-12)
    {
        n = (cx * normal.x + cy * normal.y + cz * normal.z) / det;
    }
    return normalize(n);
}

// ---- Materials: group 2. ----

// `material_uniform` in `forward.rs` is the Rust side.
struct MaterialData
{
    float4 base_color;
    float4 emissive;
    // metallic, roughness, unlit, unused
    float4 params;
};

[[vk::binding(0, 2)]] ConstantBuffer<MaterialData> material_data;
[[vk::binding(1, 2)]] Texture2D<float4> base_color_texture;
[[vk::binding(2, 2)]] SamplerState base_color_sampler;

/// A material's values at a fragment.
public struct Material
{
    /// The material's color times its texture.
    public float4 base_color;
    /// In nits.
    public float3 emissive;
    public float metallic;
    /// Perceptual roughness.
    public float roughness;
    /// Shown as is, without light.
    public bool unlit;
};

/// The material of `o` at `uv`. Fragment stage only: it samples with implicit derivatives, so
/// call it outside of branches.
public Material load_material(ObjectRef o, float2 uv)
{
    Material m;
    m.base_color = material_data.base_color * base_color_texture.Sample(base_color_sampler, uv);
    m.emissive = material_data.emissive.rgb;
    m.metallic = clamp(material_data.params.x, 0.0, 1.0);
    m.roughness = clamp(material_data.params.y, 0.045, 1.0);
    m.unlit = material_data.params.z > 0.5;
    return m;
}

// ---- Mesh data without vertex input: group 2, only bound for the wireframe. ----

[[vk::binding(3, 2)]] StructuredBuffer<uint> mesh_vertices;
[[vk::binding(4, 2)]] StructuredBuffer<uint> mesh_indices;

float2 unorm2x16(uint word)
{
    return unpackUnorm2x16ToFloat(word);
}

/// The camera-relative position of a corner of a non-indexed draw, read from the mesh's buffers:
/// shared vertices get distinct corners. `corner` is `SV_VulkanVertexID`.
public float3 pull_position(uint instance, uint corner)
{
    bool skinned = first_joint(instance) != 0u;
    bool compact = model_record(instance)[3][3] == 1.0;
    // Words of a vertex: position, normal and uv, then joints and weights.
    uint words = compact ? 5u : 7u;
    uint i = mesh_indices[corner] * (words + (skinned ? 3u : 0u));
    float3 p;
    if (compact)
    {
        p = float3(unorm2x16(mesh_vertices[i]), unorm2x16(mesh_vertices[i + 1u]).x);
        if (skinned)
        {
            p = unpack_position(instance, p);
        }
    }
    else
    {
        p = asfloat(uint3(mesh_vertices[i], mesh_vertices[i + 1u], mesh_vertices[i + 2u]));
    }
    if (skinned)
    {
        uint q = mesh_vertices[i + words];
        uint4 joints = uint4(q, q >> 8u, q >> 16u, q >> 24u) & 255u;
        float4 weights = float4(
            unorm2x16(mesh_vertices[i + words + 1u]), unorm2x16(mesh_vertices[i + words + 2u]));
        p = skin_position(skin_matrix(instance, joints, weights), p);
    }
    return object_position(instance, p);
}
