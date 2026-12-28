/// From where the pictures of an impostor are taken (DECISIONS.md #205): `pragma.impostor_capture` makes them,
/// `pragma.impostors` finds them again.
module pragma_impostor_grid;

/// The pictures in a row, and in a column.
public static const uint GRID = 8u;
/// The part of a picture's width that the sphere around the mesh has: around it is nothing, for the filter.
public static const float FILLED = 0.875;

/// One picture: from where it was taken, and what is right and up in it.
public struct Side
{
    public float3 towards;
    public float3 right;
    public float3 up;
};

float2 corner_sign(float2 v)
{
    return select(v >= 0.0, float2(1.0), float2(-1.0));
}

/// The picture from a normalized direction.
public Side side_of(float3 towards)
{
    Side s;
    s.towards = towards;
    s.right = normalize(cross(abs(towards.y) < 0.999 ? float3(0.0, 1.0, 0.0) : float3(0.0, 0.0, 1.0), towards));
    s.up = cross(towards, s.right);
    return s;
}

/// The picture at `node` of the grid: an octahedron with its top in the middle.
public Side side_at(uint2 node)
{
    float2 p = float2(node) * (2.0 / float(GRID - 1u)) - 1.0;
    float up = 1.0 - abs(p.x) - abs(p.y);
    float2 q = up < 0.0 ? (1.0 - abs(p.yx)) * corner_sign(p) : p;
    return side_of(normalize(float3(q.x, up, q.y)));
}

/// Where a direction is on the grid.
public float2 grid_place(float3 towards)
{
    float3 n = towards / (abs(towards.x) + abs(towards.y) + abs(towards.z));
    float2 p = n.y < 0.0 ? (1.0 - abs(n.zx)) * corner_sign(n.xz) : n.xz;
    return (p * 0.5 + 0.5) * float(GRID - 1u);
}
