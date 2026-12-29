// How much of the light from everywhere gets to a point past what is near it (DECISIONS.md #174): the
// horizons of Jimenez et al. 2016, "Practical Realtime Strategies for Accurate Indirect Occlusion", at half
// the resolution, then a blur over the pattern of its directions, then the full resolution.
//
// Depth is reversed. On a plane it is linear on the screen, in both projections: so the two filters tell one
// surface from another by it, however flat it is seen.
import pragma.fullscreen;
import pragma.normals;
import pragma.numbers;
import pragma.screen;
import pragma.view;

static const float PI = 3.14159265358979;

// `Params` in `ambient_occlusion.rs` is the Rust side.
struct Params
{
    // In metres.
    float radius;
    float power;
    // Directions, and steps to each side of one.
    uint slices;
    uint steps;
};

[[vk::binding(0, 1)]] ConstantBuffer<Params> params;
[[vk::binding(1, 1)]] Texture2D<float> depth_target;
[[vk::binding(2, 1)]] Texture2D<float4> normals;
// The result of the pass before: the visibility, and the depth in the rest.
[[vk::binding(3, 1)]] Texture2D<float4> occlusion;

struct VertexOut
{
    float4 clip : SV_Position;
};

[shader("vertex")]
VertexOut vs(uint vertex : SV_VulkanVertexID)
{
    VertexOut o;
    o.clip = fullscreen_position(vertex);
    return o;
}

int2 last_pixel()
{
    return view.size - 1;
}

float depth_at(int2 pixel)
{
    return depth_target.Load(int3(clamp(pixel, int2(0), last_pixel()), 0));
}

// Metres in front of the camera.
float distance_of(float depth)
{
    float4 z = view.projection[2];
    float4 w = view.projection[3];
    return (z.w - depth * w.w) / (z.z - depth * w.z);
}

// In the space of the view, z towards the camera.
float3 view_position(float2 pixel, float depth)
{
    float2 ndc = float2(2.0, -2.0) * pixel / view.viewport.zw + float2(-1.0, 1.0);
    float z = -distance_of(depth);
    float w = view.projection[3].z * z + view.projection[3].w;
    float2 shift = float2(view.projection[0].z * z + view.projection[0].w,
        view.projection[1].z * z + view.projection[1].w);
    return float3((ndc * w - shift) / float2(view.projection[0].x, view.projection[1].y), z);
}

// The visibility, and the depth in the other 24 bits.
float4 pack(float visibility, float depth)
{
    // Floats are exact in all of this: whole numbers of 24 bits, divided by powers of two.
    float bits = round(saturate(depth) * 16777215.0);
    float high = floor(bits / 65536.0);
    float middle = floor((bits - high * 65536.0) / 256.0);
    float low = bits - high * 65536.0 - middle * 256.0;
    return float4(visibility, float3(low, middle, high) / 255.0);
}

// One product for all three bytes: neither integers nor roundings, as this is done for each texel of the filters
// (DECISIONS.md #218). A float has 24 bits as well, so no more than the last one is off.
float unpack_depth(float4 texel)
{
    return dot(texel.yzw, float3(255.0, 65280.0, 16711680.0) / 16777215.0);
}

// The pixel that stands for one of the half resolution.
int2 full_pixel(int2 half)
{
    return min(half * 2 + 1, last_pixel());
}

float4 half_texel(int2 half)
{
    return occlusion.Load(int3(clamp(half, int2(0), (view.size + 1 >> 1) - 1), 0));
}

// Four by four directions, each once in every square of four by four pixels.
float direction_noise(int2 pixel)
{
    return float((((pixel.x + pixel.y) & 3) << 2) + (pixel.x & 3)) / 16.0;
}

float offset_noise(int2 pixel)
{
    return float(((pixel.y - pixel.x) & 3) + 1) * 0.25;
}

// The part of the slice up to a horizon at the angle `h`, with the normal at `n`.
float arc(float h, float n, float cosine)
{
    return 0.25 * (cosine + 2.0 * h * sin(n) - cos(2.0 * h - n));
}

float side_horizon(int2 pixel, float2 along, float3 position, float3 to_camera, float open, float noise)
{
    float horizon = open;
    for (uint i = 0u; i < params.steps; ++i)
    {
        float part = (float(i) + noise) / float(params.steps);
        // More of them near the point, and none on it.
        float2 offset = along * (part * sqrt(part)) + normalize(along);
        int2 at = pixel + to_whole(round(offset));
        float depth = depth_at(at);
        if (depth > 0.0 && all(at >= int2(0)) && all(at <= last_pixel()))
        {
            float3 to = view_position(float2(at) + 0.5, depth) - position;
            float square = dot(to, to);
            float far = saturate(square / (params.radius * params.radius));
            float cosine = dot(to, to_camera) * rsqrt(max(square, 1e-12));
            // What is farther away than the radius counts for nothing, and less and less before.
            horizon = max(horizon, lerp(cosine, open, far * far));
        }
    }
    return horizon;
}

[shader("fragment")]
float4 fs_horizons(VertexOut i) : SV_Target0
{
    int2 half = pixel_at(i.clip.xy);
    int2 pixel = full_pixel(half);
    float depth = depth_at(pixel);
    if (depth <= 0.0)
    {
        return pack(1.0, 0.0);
    }
    float3 position = view_position(float2(pixel) + 0.5, depth);
    uint2 size;
    normals.GetDimensions(size.x, size.y);
    float4 texel = normals.Load(int3(min(pixel, int2(size) - 1), 0));
    float3 normal;
    if (has_normal(texel))
    {
        normal = decode_normal(texel);
    }
    else
    {
        float3 relative = screen_position(float2(pixel) + 0.5, depth);
        normal = mul((float3x3)view.view, screen_normal(depth_target, pixel, relative));
    }
    bool parallel = view.projection[3].w > 0.5;
    float3 to_camera = parallel ? float3(0.0, 0.0, 1.0) : normalize(-position);
    // How many pixels the radius is.
    float reach = params.radius * view.projection[1].y * 0.5 * view.viewport.w;
    reach = parallel ? reach : reach / -position.z;
    // Farther than this, the steps are too far apart to find anything.
    reach = min(reach, 0.25 * view.viewport.w);
    if (reach < 2.0)
    {
        return pack(1.0, depth);
    }
    float turn = direction_noise(half);
    float start = offset_noise(half);
    float seen = 0.0;
    float all = 0.0;
    for (uint s = 0u; s < params.slices; ++s)
    {
        float angle = PI * (float(s) + turn) / float(params.slices);
        float2 direction = float2(cos(angle), sin(angle));
        float3 along = float3(direction, 0.0);
        float3 up = along - dot(along, to_camera) * to_camera;
        float3 axis = normalize(cross(along, to_camera));
        float3 projected = normal - axis * dot(normal, axis);
        float length_ = max(length(projected), 1e-4);
        float cosine = saturate(dot(projected, to_camera) / length_);
        float n = (dot(up, projected) >= 0.0 ? 1.0 : -1.0) * acos(cosine);
        // y goes down on the screen.
        float2 step = float2(direction.x, -direction.y) * reach;
        float open_after = cos(min(n + 0.5 * PI, PI));
        float open_before = cos(max(n - 0.5 * PI, -PI));
        float after = side_horizon(pixel, step, position, to_camera, open_after, start);
        float before = side_horizon(pixel, -step, position, to_camera, open_before, start);
        float h1 = min(acos(clamp(after, -1.0, 1.0)), n + 0.5 * PI);
        float h0 = max(-acos(clamp(before, -1.0, 1.0)), n - 0.5 * PI);
        seen += length_ * (arc(h0, n, cosine) + arc(h1, n, cosine));
        // Of the whole half circle: what is open is 1, whatever the few directions are.
        all += length_ * (cosine + n * sin(n));
    }
    return pack(saturate(seen / max(all, 1e-4)), depth);
}

// How far a depth may be from the plane, for the same surface.
float tolerance(float depth)
{
    float here = distance_of(depth);
    // A quarter of the radius, but not less than the depth in 24 bits is exact.
    float metres = 0.25 * params.radius;
    bool parallel = view.projection[3].w > 0.5;
    return parallel ? metres * abs(view.projection[2].z) : depth * max(metres / here, 0.005);
}

float slope(float before, float here, float after)
{
    float a = here - before;
    float b = after - here;
    // Over an edge the nearer one is of the same surface. Where nothing is there is none.
    a = before > 0.0 ? a : 1e9;
    b = after > 0.0 ? b : 1e9;
    float least = abs(a) < abs(b) ? a : b;
    return abs(least) < 1e8 ? least : 0.0;
}

[shader("fragment")]
float4 fs_blur(VertexOut i) : SV_Target0
{
    int2 half = pixel_at(i.clip.xy);
    float4 centre = half_texel(half);
    float depth = unpack_depth(centre);
    if (depth <= 0.0)
    {
        return centre;
    }
    float2 gradient = float2(
        slope(unpack_depth(half_texel(half - int2(1, 0))), depth, unpack_depth(half_texel(half + int2(1, 0)))),
        slope(unpack_depth(half_texel(half - int2(0, 1))), depth, unpack_depth(half_texel(half + int2(0, 1)))));
    float scale = 1.0 / tolerance(depth);
    float sum = 0.0;
    float whole = 0.0;
    for (int y = -2; y < 2; ++y)
    {
        for (int x = -2; x < 2; ++x)
        {
            float4 texel = half_texel(half + int2(x, y));
            float expected = depth + dot(gradient, float2(float(x), float(y)));
            float weight = saturate(1.0 - abs(unpack_depth(texel) - expected) * scale);
            sum += texel.x * weight;
            whole += weight;
        }
    }
    return float4(whole > 0.0 ? sum / whole : centre.x, centre.yzw);
}

[shader("fragment")]
float4 fs_spread(VertexOut i) : SV_Target0
{
    int2 pixel = pixel_at(i.clip.xy);
    float depth = depth_at(pixel);
    if (depth <= 0.0)
    {
        return float4(1.0);
    }
    float2 gradient = float2(
        slope(depth_at(pixel - int2(1, 0)), depth, depth_at(pixel + int2(1, 0))),
        slope(depth_at(pixel - int2(0, 1)), depth, depth_at(pixel + int2(0, 1))));
    float scale = 1.0 / tolerance(depth);
    int2 first = pixel / 2;
    // The blur has moved the values by half a texel to the lower right: that of `first` is of its upper
    // left pixel now.
    float2 part = float2(pixel & 1) * 0.5;
    float sum = 0.0;
    float whole = 0.0;
    float nearest = 1e9;
    float instead = 1.0;
    for (int y = 0; y < 2; ++y)
    {
        for (int x = 0; x < 2; ++x)
        {
            int2 half = first + int2(x, y);
            float4 texel = half_texel(half);
            float2 to = float2(full_pixel(half) - pixel);
            float apart = abs(unpack_depth(texel) - depth - dot(gradient, to)) * scale;
            float2 near = lerp(1.0 - part, part, float2(float(x), float(y)));
            float weight = near.x * near.y * saturate(1.0 - apart);
            sum += texel.x * weight;
            whole += weight;
            if (apart < nearest)
            {
                nearest = apart;
                instead = texel.x;
            }
        }
    }
    float seen = whole > 0.01 ? sum / whole : instead;
    return float4(pow(max(seen, 1e-4), params.power));
}
