// How far each place is from the next edge of what stops light in 2D, by jump flooding (DECISIONS.md #206).
import pragma.fullscreen;

/// `Flood` in `scene/shades.rs`.
struct Flood
{
    // How far to look, in texels.
    int step;
    int unused;
    // The size of the field.
    int2 size;
};

// The alpha of what stops light, twice as large as the field.
[[vk::binding(0, 1)]] Texture2D<float4> cover;
// For each texel the nearest point of an edge known so far, in sixteenths of a texel, 16 bits each; or NONE.
[[vk::binding(1, 1)]] Texture2D<uint> edges;
[[vk::binding(2, 1)]] SamplerState cover_sampler;
[[vk::binding(0, 3)]] StructuredBuffer<Flood> flood;

static const uint NONE = 0xFFFFFFFFu;
static const float PARTS = 16.0;
// Farther than any field is wide.
static const float FAR = 4096.0;

[shader("vertex")]
float4 vs(uint vertex: SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

/// How much of a texel of the field stops light, from the four that it has in `cover`.
float covered(float2 at)
{
    return cover.SampleLevel(cover_sampler, at / float2(flood[0].size), 0.0).a;
}

float2 point_of(uint edge)
{
    return float2(float(edge & 0xFFFFu), float(edge >> 16u)) / PARTS;
}

/// Where the edge is between a texel and its neighbours, if there is one.
[shader("fragment")]
uint fs_edges(float4 pixel: SV_Position) : SV_Target0
{
    float own = covered(pixel.xy);
    float4 others = float4(
        covered(pixel.xy + float2(1.0, 0.0)), covered(pixel.xy - float2(1.0, 0.0)),
        covered(pixel.xy + float2(0.0, 1.0)), covered(pixel.xy - float2(0.0, 1.0)));
    bool inside = own >= 0.5;
    bool4 crossed = (others >= 0.5) != bool4(inside);
    if (!any(crossed))
    {
        return NONE;
    }
    // Where it is a half, on the way to each of them.
    float4 way = abs(own - 0.5) / max(abs(own - others), 1.0 / 256.0);
    way = select(crossed, way, 2.0);
    float4 x = way * float4(1.0, -1.0, 0.0, 0.0);
    float4 y = way * float4(0.0, 0.0, 1.0, -1.0);
    float least = min(min(way.x, way.y), min(way.z, way.w));
    float4 one = select(way == least, 1.0, 0.0);
    // The first of those that are as near.
    one.yzw *= 1.0 - one.x;
    one.zw *= 1.0 - one.y;
    one.w *= 1.0 - one.z;
    float2 at = clamp(pixel.xy + float2(dot(x, one), dot(y, one)), 0.0, float2(flood[0].size));
    uint2 parts = uint2(at * PARTS + 0.5);
    return parts.x | (parts.y << 16u);
}

/// The nearest of the points that nine texels know.
[shader("fragment")]
uint fs_flood(float4 pixel: SV_Position) : SV_Target0
{
    int2 here = int2(pixel.xy);
    uint best = NONE;
    float least = 1e30;
    for (int y = -1; y <= 1; y++)
    {
        for (int x = -1; x <= 1; x++)
        {
            int2 at = here + int2(x, y) * flood[0].step;
            if (all(at >= 0) && all(at < flood[0].size))
            {
                uint edge = edges.Load(int3(at, 0));
                float2 to = point_of(edge) - pixel.xy;
                float square = dot(to, to);
                if (edge != NONE && square < least)
                {
                    least = square;
                    best = edge;
                }
            }
        }
    }
    return best;
}

/// The distance in texels, less than 0 within what stops light.
[shader("fragment")]
float fs_distance(float4 pixel: SV_Position) : SV_Target0
{
    uint edge = edges.Load(int3(int2(pixel.xy), 0));
    float far = edge == NONE ? FAR : length(point_of(edge) - pixel.xy);
    return covered(pixel.xy) >= 0.5 ? -far : far;
}
