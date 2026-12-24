/// Mesh data without vertex input: bindings 3 and 4 of group 2, which only the wireframe binds
/// (DECISIONS.md #105).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_vertices;

import pragma.draw3d;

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
    MeshLayout layout = mesh_layout(instance);
    bool skinned = layout.skinned;
    bool compact = layout.compact;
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
