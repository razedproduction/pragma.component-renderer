/// Access to object, material and mesh data in the 3D pass: the only module that knows how the
/// renderer lays them out (DECISIONS.md #66).
///
/// The layout may change: a shader that goes through these functions compiles again unchanged when
/// it does; the bindings and the structs without `public` are private to this file. The public
/// part is the stable interface (docs/shaders.md).
///
/// It binds group 3 and nothing else: groups 1 and 2 are free for who imports it.
module pragma_draw3d;

import pragma.numbers;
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
    // The object index, the first joint and the material; then the color and the variation of an instance
    // of a group, which are 0 for all others: `GroupInstance::look` in `groups.rs`.
    uint4 refs;
};

// The objects of the draws, by instance: the slot, and the row of the object's cell in the view's
// table (DECISIONS.md #79). A slot has 128 bytes and a row 48, and no binding reaches 4 GiB: so the
// highest bits of both words are free, and carry the level of detail (`Look` in `visibility.rs`).
[[vk::binding(0, 3)]] StructuredBuffer<uint2> object_list;
[[vk::binding(1, 3)]] StructuredBuffer<ObjectData> objects;
// The frame's ring. Per view and cell: the rows of its rotation into the world, and in the last
// lanes its place relative to the camera before that rotation. Per joint: four columns.
[[vk::binding(2, 3)]] StructuredBuffer<float4> frame_data;

ObjectData object_data(uint instance)
{
    return objects[object_list[instance].x & 0x1ffffffu];
}

// Where the rows of the instance's cell start in `frame_data`.
uint cell_row(uint instance)
{
    return view.cell_table + 3u * (object_list[instance].y & 0xfffffffu);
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
    // The object index and the material, and what `ObjectData::refs` has last.
    internal nointerpolation uint3 refs;
};

/// The object and material of an instance; `instance` is `SV_VulkanInstanceID` everywhere here.
public ObjectRef object_ref(uint instance)
{
    ObjectRef o;
    o.refs = object_data(instance).refs.xzw;
    return o;
}

/// The value for the view's object-id target; 0 is no object (DECISIONS.md #36, #57).
public uint object_id(ObjectRef o)
{
    return o.refs.x;
}

/// The material that the object was written with: an index into the storage buffer of its material
/// type. `load_material` of `pragma.materials` uses it for the renderer's own; a feature with other materials binds its
/// buffer as group 2 and gives the index to `DrawObject::update`.
public uint object_material(ObjectRef o)
{
    return o.refs.y;
}

/// The color of an instance of a group; white for every other object. `load_material` has multiplied the base
/// color by it.
public float3 object_tint(ObjectRef o)
{
    // What is missing from the square root: nothing at all for white.
    uint3 parts = uint3(o.refs.z, o.refs.z >> 8u, o.refs.z >> 16u) & 255u;
    float3 root = 1.0 - float3(parts) / 255.0;
    return root * root;
}

/// The number from 0 to 1 that an instance of a group was given for a shader; 0 for every other object.
public float object_variation(ObjectRef o)
{
    return float(o.refs.z >> 24u) / 255.0;
}

/// Which level of detail an instance is drawn with, and how far it is faded in or out: for
/// `faded_out` and `detail_level`. Pass it to the fragments as `nointerpolation`.
public uint object_detail(uint instance)
{
    uint2 item = object_list[instance];
    return (item.y >> 28u) << 7u | item.x >> 25u;
}

/// A Bayer matrix of 8 by 8: 0 to 63, each once, and as even as can be up to any number.
public uint pattern(uint2 pixel)
{
    // The bits of x ^ y and y, the lowest first.
    uint2 p = pixel & 7u;
    uint q = p.x ^ p.y;
    return (q & 1u) << 5u | (p.y & 1u) << 4u | (q & 2u) << 2u | (p.y & 2u) << 1u | (q & 4u) >> 1u
        | (p.y & 4u) >> 2u;
}

/// Whether the pixel belongs to the other one of the two levels that an object is drawn with while
/// it changes from one to the other (DECISIONS.md #95): `discard` it. Every pixel belongs to exactly
/// one of the two, so all passes that draw an object have to ask.
public bool faded_out(uint detail, float2 pixel)
{
    uint order = pattern(uint2(to_whole(floor(pixel))));
    // The new level has the pixels below the step, the old one the rest.
    uint step = detail & 63u;
    bool old = (detail & 64u) != 0u;
    return step != 0u && (order < step) == old;
}

/// The level of detail, 0 for the finest; -1 for a mesh without levels.
public int detail_level(uint detail)
{
    return (detail & 1024u) != 0u ? int(detail >> 7u & 7u) : -1;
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

/// The box around an object, for shaders that sort objects out: compute shaders over the instances of
/// a view's list (docs/scene-data.md).
public struct ObjectBox
{
    /// Camera-relative.
    public float3 centre;
    /// From the centre to three of the sides, in the world's orientation.
    public float3 x;
    public float3 y;
    public float3 z;
    /// Whether joints move the mesh: then the box is that of the pose it was made in.
    public bool skinned;
};

/// How the vertices of a mesh are stored: for `pragma.vertices`.
public struct MeshLayout
{
    /// Positions of 16 bits within the bounds.
    public bool compact;
    /// With joints and weights.
    public bool skinned;
};

public MeshLayout mesh_layout(uint instance)
{
    ObjectData o = object_data(instance);
    MeshLayout l;
    l.compact = o.model[3][3] == 1.0;
    l.skinned = o.refs.y != 0u;
    return l;
}

/// The box of the mesh of an instance, as it is placed.
public ObjectBox object_box(uint instance)
{
    ObjectData o = object_data(instance);
    ObjectBox b;
    b.skinned = o.refs.y != 0u;
    float3 lo = o.model[3].xyz;
    float3 hi = float3(o.normal_x.w, o.normal_y.w, o.normal_z.w);
    if (o.model[3][3] == 1.0 && !b.skinned)
    {
        // The matrix has the step from 0..1 to the bounds in it.
        lo = float3(0.0);
        hi = float3(1.0);
    }
    float3 half = (hi - lo) * 0.5;
    float4x4 columns = transpose(o.model);
    uint row = cell_row(instance);
    b.centre = object_position(instance, (lo + hi) * 0.5);
    b.x = cell_direction(row, columns[0].xyz * half.x);
    b.y = cell_direction(row, columns[1].xyz * half.y);
    b.z = cell_direction(row, columns[2].xyz * half.z);
    return b;
}

/// How an object without joints is placed, for shaders that draw something else in the place of its mesh.
/// Points are given from the middle of the mesh's bounds, in its units.
public struct ObjectAxes
{
    /// The middle, camera-relative.
    public float3 centre;
    /// Where one unit along each axis of the mesh goes, in the world's orientation.
    public float3 x;
    public float3 y;
    public float3 z;
    /// From the middle to the high corner.
    public float3 half;
    // From there to what the vertex input has.
    internal float3 per_unit;
    internal float3 first;

    public float3 direction(float3 v)
    {
        return x * v.x + y * v.y + z * v.z;
    }

    /// A direction of the world in the mesh.
    public float3 inverse_direction(float3 v)
    {
        float3 cx = cross(y, z);
        return float3(dot(cx, v), dot(cross(z, x), v), dot(cross(x, y), v)) / dot(x, cx);
    }

    /// The point as the vertex input of the mesh has it, and a direction there.
    public float3 vertex(float3 p)
    {
        return (p + half) * per_unit + first;
    }

    public float3 vertex_direction(float3 v)
    {
        return v * per_unit;
    }
};

public ObjectAxes object_axes(uint instance)
{
    ObjectData o = object_data(instance);
    uint row = cell_row(instance);
    float3 lo = o.model[3].xyz;
    float3 size = float3(o.normal_x.w, o.normal_y.w, o.normal_z.w) - lo;
    bool compact = o.model[3][3] == 1.0;
    float3 per_unit = select(size > 0.0, 1.0 / max(size, 1e-30), float3(0.0));
    ObjectAxes a;
    a.half = size * 0.5;
    a.per_unit = compact ? per_unit : float3(1.0);
    a.first = compact ? float3(0.0) : lo;
    a.centre = object_position(instance, a.vertex(float3(0.0)));
    float4x4 columns = transpose(o.model);
    a.x = cell_direction(row, columns[0].xyz * a.per_unit.x);
    a.y = cell_direction(row, columns[1].xyz * a.per_unit.y);
    a.z = cell_direction(row, columns[2].xyz * a.per_unit.z);
    if (compact)
    {
        // A flat mesh says nothing of the scale across it: that of the others.
        float mean = (length(a.x) + length(a.y) + length(a.z)) * 0.5;
        a.x = size.x > 0.0 ? a.x : normalize(cell_direction(row, o.normal_x.xyz)) * mean;
        a.y = size.y > 0.0 ? a.y : normalize(cell_direction(row, o.normal_y.xyz)) * mean;
        a.z = size.z > 0.0 ? a.z : normalize(cell_direction(row, o.normal_z.xyz)) * mean;
    }
    return a;
}

/// A reference to a material without an object, for `load_material`.
public ObjectRef only_material(uint material)
{
    ObjectRef o;
    o.refs = uint3(0u, material, 0u);
    return o;
}

/// Decodes the octahedral normal of a vertex.
public float3 vertex_normal(float2 encoded)
{
    float z = 1.0 - abs(encoded.x) - abs(encoded.y);
    float2 folded = (1.0 - abs(encoded.yx)) * select(encoded >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, encoded), z));
}

/// Decodes the tangent of a vertex, `GpuMesh::tangent_attribute`: its direction, and in w the sign of
/// the bitangent `cross(normal, tangent) * w`; 0 in w for a mesh without tangents.
public float4 vertex_tangent(int2 packed)
{
    if (packed.x == -32768)
    {
        return float4(0.0);
    }
    float3 direction = vertex_normal(float2(float(packed.x), float(packed.y & ~1)) / 32767.0);
    return float4(direction, (packed.y & 1) != 0 ? -1.0 : 1.0);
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

/// The same with the matrices from `first` on in the frame's ring: those of the frame before.
public float4x4 skin_matrix_at(uint first, uint4 joints, float4 weights)
{
    return joint_matrix(first + joints.x) * weights.x + joint_matrix(first + joints.y) * weights.y
        + joint_matrix(first + joints.z) * weights.z + joint_matrix(first + joints.w) * weights.w;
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

/// The tangent and the bitangent that belong to a normal which `skin_normal` turns: through the same
/// matrix with the same factor, so that a normal map's result is that of the mesh in this pose.
public void skin_tangents(float4x4 skin, float3 normal, inout float3 tangent, inout float3 bitangent)
{
    float3x3 columns = transpose((float3x3)skin);
    float3 cx = cross(columns[1], columns[2]);
    float3 cy = cross(columns[2], columns[0]);
    float3 cz = cross(columns[0], columns[1]);
    float det = dot(columns[0], cx);
    if (abs(det) > 1e-12)
    {
        float factor = sign(det) * rsqrt(max(dot2(cx * normal.x + cy * normal.y + cz * normal.z), 1e-30));
        tangent = (cx * tangent.x + cy * tangent.y + cz * tangent.z) * factor;
        bitangent = (cx * bitangent.x + cy * bitangent.y + cz * bitangent.z) * factor;
    }
}

float dot2(float3 v)
{
    return dot(v, v);
}

// ---- Lights: slots among the objects (DECISIONS.md #86). What is public here is for
// `pragma.lights`, which is the interface for others. ----

/// The second half of a slot that holds a light; `Shine::bytes` in `lights.rs` is the Rust side.
public struct LightData
{
    /// Where it is in its cell, and 1 over the square of its reach.
    public float4 position;
    /// In candela.
    public float4 intensity;
    /// Against the direction of a spot light: the light at an angle is
    /// `saturate(dot(xyz, towards the light) + w)` squared.
    public float4 axis;
};

/// The light in `slot`.
public LightData light_data(uint slot)
{
    LightData o;
    o.position = objects[slot].normal_x;
    o.intensity = objects[slot].normal_y;
    o.axis = objects[slot].normal_z;
    return o;
}

/// The number of its shadow in the views' tables, plus one; 0 for a light without one.
public uint light_shadow(uint slot)
{
    return objects[slot].refs.y;
}

/// The pattern in front of a spot light.
public struct LightPattern
{
    /// To the right and up in the picture, so long that its edges are at 1 where it is as far ahead.
    public float3 right;
    public float3 up;
    /// Where the light shines, normalized.
    public float3 ahead;
    public uint layer;
};

/// The number of the pattern of a light, plus one; 0 for a light without one.
public uint light_pattern(uint slot)
{
    return objects[slot].refs.z;
}

/// The pattern of the light in `slot`, whose number is `number`; `Shine::pattern` in `lights.rs` is the Rust side.
public LightPattern light_pattern(uint slot, uint number, CellPlace cell)
{
    float4x4 columns = transpose(objects[slot].model);
    LightPattern o;
    o.right = turn_from_cell(cell, columns[0].xyz);
    o.up = turn_from_cell(cell, columns[1].xyz);
    o.ahead = turn_from_cell(cell, columns[2].xyz);
    o.layer = number - 1u;
    return o;
}

/// Where a cell is in the view.
public struct CellPlace
{
    internal float4 x;
    internal float4 y;
    internal float4 z;
};

public CellPlace no_cell()
{
    CellPlace o;
    o.x = float4(0.0);
    o.y = float4(0.0);
    o.z = float4(0.0);
    return o;
}

/// The place of the cell in `row` of the view's table.
public CellPlace cell_place(uint row)
{
    uint at = view.cell_table + 3u * row;
    CellPlace o;
    o.x = frame_data[at];
    o.y = frame_data[at + 1u];
    o.z = frame_data[at + 2u];
    return o;
}

/// A direction in the cell in the world's orientation.
public float3 turn_from_cell(CellPlace cell, float3 v)
{
    return float3(dot(cell.x.xyz, v), dot(cell.y.xyz, v), dot(cell.z.xyz, v));
}

/// The camera-relative position of a point in the cell.
public float3 from_cell(CellPlace cell, float3 p)
{
    return turn_from_cell(cell, p + float3(cell.x.w, cell.y.w, cell.z.w));
}

/// Two words of the frame's ring.
public uint2 frame_words(uint at)
{
    return object_list[at];
}

/// The eight rows of 16 bytes of a slot among the objects that holds something else: for
/// `pragma.materials`.
public struct SlotRows
{
    public float4 rows[8];
};

public SlotRows slot_rows(uint slot)
{
    ObjectData d = objects[slot];
    float4x4 columns = transpose(d.model);
    SlotRows p;
    p.rows[0] = columns[0];
    p.rows[1] = columns[1];
    p.rows[2] = columns[2];
    p.rows[3] = columns[3];
    p.rows[4] = d.normal_x;
    p.rows[5] = d.normal_y;
    p.rows[6] = d.normal_z;
    p.rows[7] = asfloat(d.refs);
    return p;
}

/// Sixteen bytes of a table that a feature wrote into the frame's ring with `RingUse::Table`: `at` is
/// the offset of the allocation divided by 16, and the row in it.
public float4 table_row(uint at)
{
    return frame_data[at];
}

// ---- What `pragma.materials` finds out about a material. ----

/// A material's values at a fragment.
public struct Material
{
    /// The material's color times its texture.
    public float4 base_color;
    /// In scene units: `load_material` has multiplied it by the pre-exposure.
    public float3 emissive;
    public float metallic;
    /// Perceptual roughness.
    public float roughness;
    /// Shown as is, without light.
    public bool unlit;
};
