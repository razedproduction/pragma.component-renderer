/// Access to object, material and mesh data in the 3D pass: the only module that knows how the
/// renderer lays them out (DECISIONS.md #66).
///
/// The layout may change: a shader that goes through these functions compiles again unchanged when
/// it does; the bindings and the structs without `public` are private to this file. The public
/// part is the stable interface (docs/shaders.md).
module pragma_draw3d;

import pragma.view;

// ---- Objects: group 3 (DECISIONS.md #73, #74). ----

// A slot of the resident objects. The last row of an affine matrix is implicit, so those lanes
// carry other things. `write_object` in `object.rs` is the Rust side.
struct ObjectData
{
    // The model matrix inside the object's cell; the low corner of the local bounds, and 1 for a
    // compact mesh.
    column_major float4x4 model;
    // The columns of the normal matrix; the high corner.
    float4 normal_x;
    float4 normal_y;
    float4 normal_z;
    // The object index, the first joint and the material; the last one is free.
    uint4 refs;
};

// The objects of the draws, by instance: the slot, and the row of the object's cell in the view's
// table (DECISIONS.md #79).
[[vk::binding(0, 3)]] StructuredBuffer<uint2> object_list;
[[vk::binding(1, 3)]] StructuredBuffer<ObjectData> objects;
// The frame's ring. Per view and cell: the rows of its rotation into the world, and in the last
// lanes its place relative to the camera before that rotation. Per joint: four columns.
[[vk::binding(2, 3)]] StructuredBuffer<float4> frame_data;

ObjectData object_data(uint instance)
{
    return objects[object_list[instance].x];
}

// Where the rows of the instance's cell start in `frame_data`.
uint cell_row(uint instance)
{
    return view.cell_table + 3u * object_list[instance].y;
}

// Turns a direction from the cell at `row` into the world's orientation.
float3 cell_direction(uint row, float3 v)
{
    return float3(dot(frame_data[row].xyz, v), dot(frame_data[row + 1u].xyz, v),
        dot(frame_data[row + 2u].xyz, v));
}

/// What a fragment shader needs to find its object and material. Pass it on as the **last** field
/// of the vertex output: it may grow. Read it through the functions below only.
public struct ObjectRef
{
    // The object index and the material.
    internal nointerpolation uint2 refs;
};

/// The object and material of an instance; `instance` is `SV_VulkanInstanceID` everywhere here.
public ObjectRef object_ref(uint instance)
{
    ObjectRef o;
    o.refs = object_data(instance).refs.xz;
    return o;
}

/// The value for the view's object-id target; 0 is no object (DECISIONS.md #36, #57).
public uint object_id(ObjectRef o)
{
    return o.refs.x;
}

/// The material that the object was written with: an index into the storage buffer of its material
/// type. `material_ref` uses it for the renderer's own; a feature with other materials binds its
/// buffer as group 2 and gives the index to `DrawObject::update`.
public uint object_material(ObjectRef o)
{
    return o.refs.y;
}

/// The camera-relative position of a point in the mesh's space, as the vertex input has it. Pass
/// it through `clip_position` of `pragma.view`: passes that do agree in depth to the bit.
public float3 object_position(uint instance, float3 position)
{
    ObjectData o = object_data(instance);
    uint row = cell_row(instance);
    // From the camera to the cell, in the cell's orientation. The two large terms first: near the
    // camera they cancel without an error.
    float3 cell = float3(frame_data[row].w, frame_data[row + 1u].w, frame_data[row + 2u].w);
    float4x4 m = o.model;
    m[0][3] += cell.x;
    m[1][3] += cell.y;
    m[2][3] += cell.z;
    return cell_direction(row, mul(m, float4(position, 1.0)).xyz);
}

/// The direction of a mesh-space normal. Not normalized.
public float3 object_normal(uint instance, float3 normal)
{
    ObjectData o = object_data(instance);
    return cell_direction(cell_row(instance), o.normal_x.xyz * normal.x + o.normal_y.xyz * normal.y
        + o.normal_z.xyz * normal.z);
}

/// Decodes the octahedral normal of a vertex.
public float3 vertex_normal(float2 encoded)
{
    float z = 1.0 - abs(encoded.x) - abs(encoded.y);
    float2 folded = (1.0 - abs(encoded.yx)) * select(encoded >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, encoded), z));
}

// A joint's matrix; `joint` counts from the start of the ring, 0 is none.
float4x4 joint_matrix(uint joint)
{
    uint column = 4u * joint;
    return transpose(float4x4(frame_data[column], frame_data[column + 1u],
        frame_data[column + 2u], frame_data[column + 3u]));
}

/// The position of a compact skinned vertex in the mesh's space: 0..1 within the local bounds.
/// Without a skin the model matrix already contains this step.
public float3 unpack_position(uint instance, float3 packed)
{
    ObjectData o = object_data(instance);
    float3 lo = o.model[3].xyz;
    float3 hi = float3(o.normal_x.w, o.normal_y.w, o.normal_z.w);
    return lo + packed * (hi - lo);
}

/// The blended joint matrix of a skinned vertex.
public float4x4 skin_matrix(uint instance, uint4 joints, float4 weights)
{
    uint base = object_data(instance).refs.y;
    return joint_matrix(base + joints.x) * weights.x + joint_matrix(base + joints.y) * weights.y
        + joint_matrix(base + joints.z) * weights.z + joint_matrix(base + joints.w) * weights.w;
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

// ---- Materials: group 2 (DECISIONS.md #75). ----

// `material_bytes` in `material.rs` is the Rust side.
struct MaterialData
{
    float4 base_color;
    float4 emissive;
    // metallic, roughness, unlit, unused
    float4 params;
};

// Every material of the type; the textures are those of one set.
[[vk::binding(0, 2)]] StructuredBuffer<MaterialData> materials;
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

/// The values of a material, read once for a vertex and the same for every fragment. Pass it on as a
/// field of the vertex output; `load_material` reads it.
public struct MaterialRef
{
    internal nointerpolation MaterialData data;
};

/// The material of an instance. Vertex stage only.
public MaterialRef material_ref(uint instance)
{
    MaterialRef m;
    m.data = materials[object_data(instance).refs.z];
    return m;
}

/// The material `r` at `uv`. Fragment stage only: it samples with implicit derivatives, so
/// call it outside of branches.
public Material load_material(MaterialRef r, float2 uv)
{
    MaterialData d = r.data;
    Material m;
    m.base_color = d.base_color * base_color_texture.Sample(base_color_sampler, uv);
    m.emissive = d.emissive.rgb;
    m.metallic = clamp(d.params.x, 0.0, 1.0);
    m.roughness = clamp(d.params.y, 0.045, 1.0);
    m.unlit = d.params.z > 0.5;
    return m;
}

// ---- Mesh data without vertex input: group 2, only bound for the wireframe. ----

// The page of the mesh, and in x its first vertex there.
[[vk::binding(3, 2)]] StructuredBuffer<uint> mesh_vertices;
[[vk::binding(4, 2)]] ConstantBuffer<uint4> mesh_place;

float2 unorm2x16(uint word)
{
    return unpackUnorm2x16ToFloat(word);
}

/// The camera-relative position of a vertex read from the mesh's buffer. A non-indexed draw that
/// gets the mesh's indices as a vertex attribute has distinct corners where triangles share one.
public float3 pull_position(uint instance, uint vertex)
{
    ObjectData o = object_data(instance);
    bool skinned = o.refs.y != 0u;
    bool compact = o.model[3][3] == 1.0;
    // Words of a vertex: position, normal and uv, then joints and weights.
    uint words = compact ? 5u : 7u;
    uint i = (mesh_place.x + vertex) * (words + (skinned ? 3u : 0u));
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
