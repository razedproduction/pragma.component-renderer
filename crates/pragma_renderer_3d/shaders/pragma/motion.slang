// Where each pixel of the scene was in the frame before (DECISIONS.md #184): first what the camera did, for
// all of the depth, then again what moved by itself, where the depth has it.
//
// ALPHA draws what lets light through instead: how much of a pixel it is, and nothing of its way. IMPOSTOR is for
// objects that are pictures (DECISIONS.md #205).
#ifndef ALPHA
#define ALPHA 0
#endif
#ifndef IMPOSTOR
#define IMPOSTOR 0
#endif
#if IMPOSTOR
import pragma.impostors;
#endif
import pragma.draw3d;
import pragma.fullscreen;
import pragma.numbers;
import pragma.view;
#if ALPHA
import pragma.materials;
#define UV_INPUT , [[vk::location(2)]] float2 uv
#define UV , uv
#define UV_PARAMETER , float2 uv
#else
#define UV_INPUT
#define UV
#define UV_PARAMETER
#endif

// `MotionParams` in `motion.rs` is the Rust side. The matrices go from the clip space of this frame to that
// of the one before, both without the jitter: for surfaces that stand still, and for what is behind them all.
struct MotionParams
{
    column_major float4x4 surfaces;
    column_major float4x4 behind;
    // In pixels.
    float2 jitter;
    // Where the list of the moving objects starts, and their records in the ring.
    uint list;
    uint records;
};
[[vk::binding(0, 1)]] ConstantBuffer<MotionParams> params;

// The place in the picture, 0 to 1 to the right and down, that `clip` has.
float2 place_of(float4 clip)
{
    // Behind the camera there is no such place: outside of the picture is right.
    return clip.w > 0.0 ? clip.xy / clip.w * float2(0.5, -0.5) + 0.5 : float2(-1.0e3);
}

float2 place_now(float2 pixel)
{
    return (pixel - params.jitter) / view.viewport.zw;
}

// Halves have no more than this, and the picture is one wide.
float4 motion(float2 now, float2 before)
{
    return float4(clamp(now - before, -8.0, 8.0), 0.0, 0.0);
}

#if !ALPHA && !IMPOSTOR

[[vk::binding(1, 1)]] Texture2D<float> depth;

[shader("vertex")]
float4 vs_screen(uint vertex : SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

[shader("fragment")]
float4 fs_screen(float4 pixel : SV_Position) : SV_Target0
{
    float d = depth.Load(int3(pixel_at(pixel.xy), 0));
    float2 now = place_now(pixel.xy);
    float4 clip = float4(now.x * 2.0 - 1.0, 1.0 - now.y * 2.0, d, 1.0);
    float4 before = d > 0.0 ? mul(params.surfaces, clip) : mul(params.behind, clip);
    return motion(now, place_of(before));
}

#endif

uint record_of(uint instance)
{
    return params.records + 5u * (instance - params.list);
}

#if IMPOSTOR

struct Placed
{
    float4 clip : SV_Position;
    ImpostorRay ray : PICTURES;
    // The clip position in the frame before, of the point on the quad and of the way of the ray.
    float4 before : BEFORE;
    float4 change : CHANGE;
    nointerpolation uint detail : DETAIL;
};

float4 row_times(uint row, float3 v)
{
    return table_row(row) * v.x + table_row(row + 1u) * v.y + table_row(row + 2u) * v.z;
}

[shader("vertex")]
Placed vs(uint instance : SV_VulkanInstanceID, uint vertex : SV_VulkanVertexID)
{
    ObjectAxes axes = object_axes(instance);
    ImpostorCorner corner = impostor_corner(axes, vertex);
    uint row = record_of(instance);
    Placed o;
    o.clip = corner.clip;
    o.ray = corner.ray;
    o.before = row_times(row, axes.vertex(corner.point)) + table_row(row + 3u);
    o.change = row_times(row, axes.vertex_direction(corner.way));
    o.detail = object_detail(instance);
    return o;
}

struct MotionOut
{
    float4 motion : SV_Target0;
    float depth : SV_Depth;
};

[shader("fragment")]
MotionOut fs(Placed i)
{
    ImpostorHit hit = impostor_hit(i.ray, i.clip.xy);
    if (hit.coverage < 0.5 || faded_out(i.detail, i.clip.xy))
    {
        discard;
    }
    MotionOut o;
    o.motion = motion(place_now(i.clip.xy), place_of(i.before + i.change * hit.way));
    // A little nearer than what it finds there: itself.
    o.depth = impostor_depth(i.ray.at + i.ray.along * hit.way) * 1.00001;
    return o;
}

#else

struct Moved
{
    // As in `pragma.depth`: it is drawn where the depth is the same.
    [[vk::invariant]] float4 clip : SV_Position;
#if ALPHA
    float2 uv : TEXCOORD;
    ObjectRef object : OBJECT;
#else
    float4 before : BEFORE;
#endif
};

Moved move(uint instance, float3 position, float3 before UV_PARAMETER)
{
    Moved o;
    o.clip = clip_position(object_position(instance, position));
#if ALPHA
    o.uv = uv;
    o.object = object_ref(instance);
#else
    uint row = record_of(instance);
    o.before = table_row(row) * before.x + table_row(row + 1u) * before.y + table_row(row + 2u) * before.z
        + table_row(row + 3u);
#endif
    return o;
}

Moved move_skinned(uint instance, float3 position, uint4 joints, float4 weights UV_PARAMETER)
{
    float3 now = skin_position(skin_matrix(instance, joints, weights), position);
#if ALPHA
    float3 before = now;
#else
    uint first = asuint(table_row(record_of(instance) + 4u).x);
    float3 before = skin_position(skin_matrix_at(first, joints, weights), position);
#endif
    return move(instance, now, before UV);
}

[shader("vertex")]
Moved vs(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float4 position UV_INPUT)
{
    return move(instance, position.xyz, position.xyz UV);
}

[shader("vertex")]
Moved vs_wide(uint instance : SV_VulkanInstanceID, [[vk::location(0)]] float3 position UV_INPUT)
{
    return move(instance, position, position UV);
}

[shader("vertex")]
Moved vs_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float4 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    return move_skinned(instance, unpack_position(instance, position.xyz), joints, weights UV);
}

[shader("vertex")]
Moved vs_skin_wide(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights UV_INPUT)
{
    return move_skinned(instance, position, joints, weights UV);
}

#if !ALPHA

// Meshes that morph targets move: where their vertices were is in a buffer of its own (DECISIONS.md #204).
[shader("vertex")]
Moved vs_morph(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(6)]] float3 before)
{
    return move(instance, position, before);
}

[shader("vertex")]
Moved vs_morph_skin(
    uint instance : SV_VulkanInstanceID,
    [[vk::location(0)]] float3 position,
    [[vk::location(3)]] uint4 joints,
    [[vk::location(4)]] float4 weights,
    [[vk::location(6)]] float3 before)
{
    uint first = asuint(table_row(record_of(instance) + 4u).x);
    return move(instance, skin_position(skin_matrix(instance, joints, weights), position),
        skin_position(skin_matrix_at(first, joints, weights), before));
}

#endif

[shader("fragment")]
float4 fs(Moved i) : SV_Target0
{
#if ALPHA
    // Only blue is written, and the most of it stays.
    return float4(0.0, 0.0, material_alpha(i.object, i.uv), 0.0);
#else
    return motion(place_now(i.clip.xy), place_of(i.before));
#endif
}

#endif
