// A picture of a pixel-perfect camera, each pixel a square of whole pixels (DECISIONS.md #150).
import pragma.fullscreen;
import pragma.numbers;

/// `Pixels` in `scene/record.rs`.
struct Pixels
{
    // The picture's upper left corner on the target; it may be outside.
    int2 origin;
    // Its size.
    int2 size;
    // Pixels of the target for each of its pixels.
    int scale;
    int unused0;
    int unused1;
    int unused2;
};

[[vk::binding(0, 1)]] Texture2D<float4> picture;
[[vk::binding(1, 1)]] Texture2D<uint> picture_ids;
[[vk::binding(0, 3)]] StructuredBuffer<Pixels> pixels;

[shader("vertex")]
float4 vs(uint vertex: SV_VulkanVertexID) : SV_Position
{
    return fullscreen_position(vertex);
}

int3 pixel_of(float4 position)
{
    int2 at = (pixel_at(position.xy) - pixels[0].origin) / pixels[0].scale;
    return int3(clamp(at, int2(0), pixels[0].size - 1), 0);
}

// The scissor rectangle keeps what is outside of the picture.
[shader("fragment")]
float4 fs(float4 position: SV_Position) : SV_Target0
{
    return picture.Load(pixel_of(position));
}

[shader("fragment")]
uint fs_id(float4 position: SV_Position) : SV_Target0
{
    return picture_ids.Load(pixel_of(position));
}
