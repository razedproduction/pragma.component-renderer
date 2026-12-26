// Shapes from distances (DECISIONS.md #160): sharp at every scale, a quad each.
import pragma.flat;
import pragma.light2d;

#ifndef LIT
#define LIT 0
#endif
import pragma.view;

struct VertexOut
{
    float4 clip : SV_Position;
    // In the units of the shape, from its origin.
    float2 at : TEXCOORD0;
    // The kind, and whether edges are hard.
    nointerpolation uint3 kind_flags_object : TEXCOORD1;
    // How far the edge fades to either side, the width of the border, half of how thin the shape is; what a
    // color of 1 is.
    nointerpolation float4 edge : TEXCOORD2;
    nointerpolation float4 p : TEXCOORD3;
    nointerpolation float2 q : TEXCOORD4;
    // Straight.
    nointerpolation float4 fill : COLOR0;
    nointerpolation float4 border : COLOR1;
#if LIT
    Lit lit;
#endif
};

static const uint CIRCLE = 0u;
static const uint RING = 1u;
static const uint RECTANGLE = 2u;
static const uint LINE = 3u;
static const uint LINE_ROUND = 4u;
static const uint ARC = 5u;
static const uint ARC_ROUND = 6u;
static const uint TRIANGLE = 7u;

/// `a`: the kind, how far the edge fades, the width of the border, half of how thin the shape is; `b`: `p`.
/// Then `a`: `q`, the fill as halves; `b`: the border as halves, the size of the box.
[shader("vertex")]
VertexOut vs(uint vertex: SV_VulkanVertexID, [[vk::location(0)]] uint2 item)
{
    Sprite s = sprites[item.x];
    Detail first = details[2u * s.detail];
    Detail second = details[2u * s.detail + 1u];
    float2 corner = float2(float(vertex & 1u), float(vertex >> 1u));
    float2 size = asfloat(second.b.zw);
    VertexOut o;
    o.clip = placed(s, item.y, corner);
    if (!pixel_perfect())
    {
        // A pixel more on every side, for the edge that fades across the outermost ones.
        float4 across = placed(s, item.y, float2(1.0 - corner.x, corner.y));
        float4 along = placed(s, item.y, float2(corner.x, 1.0 - corner.y));
        if (min(o.clip.w, min(across.w, along.w)) > 1e-6)
        {
            float2 half_view = 0.5 * view.viewport.zw;
            float2 a = (across.xy / across.w - o.clip.xy / o.clip.w) * half_view;
            float2 b = (along.xy / along.w - o.clip.xy / o.clip.w) * half_view;
            float area = max(abs(a.x * b.y - a.y * b.x), 1e-9);
            float2 more = min(float2(length(b), length(a)) / area, 1e4);
            corner += (corner * 2.0 - 1.0) * more;
            o.clip = placed(s, item.y, corner);
        }
    }
#if LIT
    o.lit = lit(s, item.y, corner);
#endif
    o.at = (corner - s.pivot) * size;
    o.kind_flags_object = uint3(first.a.x | (pixel_perfect() ? 0x100u : 0u), s.flags, s.object);
    o.edge = float4(asfloat(first.a.yzw), layer[0].luminance);
    o.p = asfloat(first.b);
    o.q = asfloat(second.a.xy);
    float4 color = float4(halves(s.color.x), halves(s.color.y));
    o.fill = color * float4(halves(second.a.z), halves(second.a.w));
    o.border = color * float4(halves(second.b.x), halves(second.b.y));
    return o;
}

/// How far a point is outside, less than 0 inside, and the direction in which that grows.
float3 with_direction(float2 v, float inner)
{
    float l = length(v);
    return float3(l - inner, l > 1e-9 ? v / l : float2(0.70710678, 0.70710678));
}

/// A rectangle around the origin with corners of radius `r`.
float3 rectangle(float2 p, float2 half_size, float r)
{
    float2 way = select(p < 0.0, float2(-1.0, -1.0), float2(1.0, 1.0));
    float2 q = abs(p) - half_size + r;
    if (min(q.x, q.y) > 0.0)
    {
        float3 d = with_direction(q, r);
        return float3(d.x, d.yz * way);
    }
    return q.x > q.y ? float3(q.x - r, way.x, 0.0) : float3(q.y - r, 0.0, way.y);
}

/// From a point to the edge from `a` to `b`, and on which side of it.
void edge_of(float2 at, float2 a, float2 b, inout float2 nearest, inout float least, inout float side)
{
    float2 e = b - a;
    float2 v = at - a;
    float2 w = v - e * clamp(dot(v, e) / max(dot(e, e), 1e-12), 0.0, 1.0);
    if (dot(w, w) < least)
    {
        least = dot(w, w);
        nearest = w;
    }
    side = min(side, e.x * v.y - e.y * v.x);
}

float3 distance_to(VertexOut i)
{
    uint kind = i.kind_flags_object.x & 0xFFu;
    float2 at = i.at;
    if (kind == CIRCLE)
    {
        return with_direction(at, i.p.x);
    }
    if (kind == RING)
    {
        float3 d = with_direction(at, i.p.x);
        return float3(abs(d.x) - i.p.y, d.yz);
    }
    if (kind == RECTANGLE)
    {
        // The radii: upper left, upper right, lower right, lower left.
        float2 left_right = at.y > 0.0 ? i.p.zw : i.q.yx;
        return rectangle(at, i.p.xy, at.x > 0.0 ? left_right.y : left_right.x);
    }
    if (kind == LINE)
    {
        // `p`: the middle and half of the way to its end.
        float2 v = at - i.p.xy;
        float l = max(length(i.p.zw), 1e-9);
        float2 way = i.p.zw / l;
        float2 own = float2(dot(v, way), way.x * v.y - way.y * v.x);
        float3 d = rectangle(own, float2(l + i.q.x, i.edge.z), 0.0);
        return float3(d.x, d.y * way + d.z * float2(-way.y, way.x));
    }
    if (kind == LINE_ROUND)
    {
        float2 v = at - i.p.xy;
        float2 e = i.p.zw;
        return with_direction(v - e * clamp(dot(v, e) / max(dot(e, e), 1e-12), -1.0, 1.0), i.edge.z);
    }
    if (kind == ARC || kind == ARC_ROUND)
    {
        // `p`: the radius in the middle, half of the width, sine and cosine of half of the angle; `q`: the
        // direction of the middle. That is turned upward, and the left half onto the right one.
        float2 own = float2(at.x * i.q.y - at.y * i.q.x, dot(at, i.q));
        float mirror = own.x < 0.0 ? -1.0 : 1.0;
        own.x = abs(own.x);
        float2 end = i.p.zw;
        float beyond = own.x * end.y - own.y * end.x;
        float3 d = with_direction(own, i.p.x);
        d = float3(abs(d.x) - i.p.y, d.yz);
        if (kind == ARC_ROUND)
        {
            if (beyond > 0.0)
            {
                d = with_direction(own - end * i.p.x, i.p.y);
            }
        }
        else
        {
            // The straight end, from the inner to the outer edge.
            float out_there = max(abs(dot(own, end) - i.p.x) - i.p.y, 0.0);
            float2 v = float2(beyond, out_there);
            float to_end = length(v) * (beyond < 0.0 ? -1.0 : 1.0);
            if (to_end > d.x)
            {
                float2 n = to_end > 0.0 ? v / max(to_end, 1e-9) : float2(1.0, 0.0);
                float outward = dot(own, end) < i.p.x ? -1.0 : 1.0;
                d = float3(to_end, n.x * float2(end.y, -end.x) + n.y * outward * end);
            }
        }
        d.y *= mirror;
        return float3(d.x, d.y * i.q.y + d.z * i.q.x, d.z * i.q.y - d.y * i.q.x);
    }
    // Counterclockwise.
    float2 nearest = 0.0;
    float least = 1e30;
    float side = 1e30;
    edge_of(at, i.p.xy, i.p.zw, nearest, least, side);
    edge_of(at, i.p.zw, i.q, nearest, least, side);
    edge_of(at, i.q, i.p.xy, nearest, least, side);
    float3 d = with_direction(nearest, 0.0);
    return side > 0.0 ? -d : d;
}

/// How much of a pixel is inside of an edge at distance `d` that fades by `soft` to either side.
float covered(float d, float pixel, float soft)
{
    float fade = max(soft, 0.5 * pixel);
    float t = clamp(0.5 - 0.5 * d / fade, 0.0, 1.0);
    // Straight across a pixel, smooth when it is wider.
    return lerp(t, t * t * (3.0 - 2.0 * t), clamp(soft / pixel - 0.5, 0.0, 1.0));
}

/// The color of a pixel, premultiplied.
float4 shape(VertexOut i)
{
    float2 dx = ddx(i.at);
    float2 dy = ddy(i.at);
    float3 d = distance_to(i);
    float4 fill = float4(i.fill.rgb * i.fill.a, i.fill.a);
    float4 border = float4(i.border.rgb * i.border.a, i.border.a);
    bool hard = (i.kind_flags_object.x & 0x100u) != 0u;
    // Units for a pixel, across the edge.
    float pixel = max(length(float2(dot(dx, d.yz), dot(dy, d.yz))), 1e-9);
    if (hard)
    {
        float inner = i.edge.y > 0.0 && d.x + i.edge.y > 0.0 ? 0.0 : 1.0;
        float outer = i.edge.x > 0.0 ? covered(d.x, pixel, i.edge.x) : (d.x <= 0.0 ? 1.0 : 0.0);
        return lerp(border, fill, inner) * outer;
    }
    // What is thinner than a pixel is drawn a pixel wide, and as much paler.
    float missing = max(0.5 * pixel - i.edge.z, 0.0);
    float outer = covered(d.x - missing, pixel, i.edge.x) * (1.0 - 2.0 * missing / pixel);
    float inner = i.edge.y > 0.0 ? covered(d.x + i.edge.y, pixel, 0.0) : 1.0;
    return lerp(border, fill, inner) * outer;
}

float4 shade(VertexOut i)
{
#if LIT
    float4 color = shape(i);
    return blended_in_light(i.kind_flags_object.y, color, i.edge.w, i.lit, i.clip.xy, no_spot());
#else
    return blended(i.kind_flags_object.y, shape(i), i.edge.w);
#endif
}

[shader("fragment")]
float4 fs(VertexOut i) : SV_Target0
{
    return shade(i);
}

[shader("fragment")]
float4 fs_encode(VertexOut i) : SV_Target0
{
    return encoded(shade(i));
}

#if !LIT
[shader("fragment")]
uint fs_id(VertexOut i) : SV_Target0
{
    if (shape(i).a < 0.5)
    {
        discard;
    }
    return i.kind_flags_object.z;
}
#endif
