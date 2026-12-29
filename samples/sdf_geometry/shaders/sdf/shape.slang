// Shapes without triangles: a distance function is marched inside a box. The box is drawn from its inner
// side, so that the camera may be in it, and the fragment writes the depth of the shape itself.
import pragma.draw3d;
import pragma.lights;
import pragma.scene3d;
import pragma.screen;
import pragma.shading;
import pragma.view;

// `shape_bytes` in `lib.rs` is the Rust side.
struct Shape
{
    float4 color;
    // Metallic, roughness, and which distance function.
    float4 params;
};
[[vk::binding(0, 2)]] StructuredBuffer<Shape> shapes;

struct Varyings
{
    // On the box, camera-relative.
    float3 position : POSITION;
    // The place of the shape: its centre, and its axes from there to the sides of the box.
    nointerpolation float3 centre : CENTRE;
    nointerpolation float3 x : AXIS_X;
    nointerpolation float3 y : AXIS_Y;
    nointerpolation float3 z : AXIS_Z;
    ObjectRef object : OBJECT;
};

struct VertexOut
{
    float4 clip : SV_Position;
    Varyings v;
};

[shader("vertex")]
VertexOut vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position)
{
    ObjectBox box = object_box(instance);
    VertexOut o;
    o.v.position = object_position(instance, position.xyz);
    o.clip = clip_position(o.v.position);
    o.v.centre = box.centre;
    o.v.x = box.x;
    o.v.y = box.y;
    o.v.z = box.z;
    o.v.object = object_ref(instance);
    return o;
}

float ball(float3 p, float radius)
{
    return length(p) - radius;
}

float ring(float3 p, float radius, float width)
{
    return length(float2(length(p.xz) - radius, p.y)) - width;
}

float smooth_union(float a, float b, float k)
{
    float h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

// The distance to a shape in its box from -1 to 1.
float distance_to(uint kind, float3 p)
{
    if (kind == 0u)
    {
        // A cube with rounded edges and a ball cut out.
        float3 q = abs(p) - 0.72;
        float cube = length(max(q, 0.0)) + min(max(q.x, max(q.y, q.z)), 0.0) - 0.12;
        return max(cube, -ball(p, 0.95));
    }
    // A ring that melts into a ball.
    return smooth_union(ring(p, 0.68, 0.2), ball(p - float3(0.0, 0.25, 0.0), 0.42), 0.35);
}

struct Hit
{
    bool found;
    // Camera-relative.
    float3 position;
    float3 normal;
    float depth;
};

Hit march(Varyings i, float2 pixel, uint kind)
{
    // From the near plane through the pixel, for any projection.
    float3 from = screen_position(pixel, 1.0);
    // Into the space of the shape, whose axes are at right angles.
    float3 scale = 1.0 / float3(dot(i.x, i.x), dot(i.y, i.y), dot(i.z, i.z));
    float3 a = from - i.centre;
    float3 b = i.position - i.centre;
    a = float3(dot(a, i.x), dot(a, i.y), dot(a, i.z)) * scale;
    b = float3(dot(b, i.x), dot(b, i.y), dot(b, i.z)) * scale;
    float3 dir = normalize(b - a);
    float end = length(b - a);
    // Where the ray enters the box.
    float3 inverse = 1.0 / select(abs(dir) < 1e-6, float3(1e-6), dir);
    float3 near = min((-1.0 - a) * inverse, (1.0 - a) * inverse);
    float t = max(max(near.x, max(near.y, near.z)), 0.0);
    Hit h;
    h.found = false;
    for (uint step = 0u; step < 96u; ++step)
    {
        if (!(t < end))
        {
            break;
        }
        float d = distance_to(kind, a + dir * t);
        if (d < 0.0005)
        {
            h.found = true;
            break;
        }
        t += d;
    }
    float3 p = a + dir * t;
    // The slope of the distance, from the corners of a tetrahedron.
    float2 e = float2(1.0, -1.0) * 0.001;
    float3 n = e.xyy * distance_to(kind, p + e.xyy) + e.yyx * distance_to(kind, p + e.yyx)
        + e.yxy * distance_to(kind, p + e.yxy) + e.xxx * distance_to(kind, p + e.xxx);
    h.normal = normalize(i.x * (n.x * scale.x) + i.y * (n.y * scale.y) + i.z * (n.z * scale.z));
    h.position = i.centre + i.x * p.x + i.y * p.y + i.z * p.z;
    float4 clip = clip_position(h.position);
    h.depth = clip.z / clip.w;
    return h;
}

[shader("fragment")]
void fs_depth(float4 pixel : SV_Position, Varyings i, out float depth : SV_Depth)
{
    Hit h = march(i, pixel.xy, uint(shapes[object_material(i.object)].params.z));
    if (!h.found)
    {
        discard;
    }
    // A hair farther than in the color pass, which is another pipeline and may round differently.
    depth = h.depth * 0.99999;
}

float4 color<let LIGHTS : bool>(Varyings i, float2 pixel, out float depth)
{
    Shape shape = shapes[object_material(i.object)];
    Hit h = march(i, pixel, uint(shape.params.z));
    if (!h.found)
    {
        discard;
    }
    depth = h.depth;
    Material m;
    m.base_color = shape.color;
    m.emissive = float3(0.0);
    m.metallic = shape.params.x;
    m.roughness = clamp(shape.params.y, 0.045, 1.0);
    m.unlit = false;
    Surface s = lit_surface(h.position, h.normal, m);
    float3 light = far_light(s, m, pixel);
    if (LIGHTS)
    {
        light += local_lights(s, pixel);
    }
    return fogged(float4(min(light, 65504.0), 1.0), h.position);
}

struct Out
{
    float4 color : SV_Target0;
    float depth : SV_Depth;
};

struct IdsOut
{
    float4 color : SV_Target0;
    uint object : SV_Target1;
    float depth : SV_Depth;
};

[shader("fragment")]
Out fs(float4 pixel : SV_Position, Varyings i)
{
    Out o;
    o.color = color<false>(i, pixel.xy, o.depth);
    return o;
}

[shader("fragment")]
Out fs_lights(float4 pixel : SV_Position, Varyings i)
{
    Out o;
    o.color = color<true>(i, pixel.xy, o.depth);
    return o;
}

[shader("fragment")]
IdsOut fs_ids(float4 pixel : SV_Position, Varyings i)
{
    IdsOut o;
    o.color = color<false>(i, pixel.xy, o.depth);
    o.object = object_id(i.object);
    return o;
}

[shader("fragment")]
IdsOut fs_lights_ids(float4 pixel : SV_Position, Varyings i)
{
    IdsOut o;
    o.color = color<true>(i, pixel.xy, o.depth);
    o.object = object_id(i.object);
    return o;
}
