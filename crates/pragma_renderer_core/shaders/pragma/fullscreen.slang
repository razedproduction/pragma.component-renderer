/// A triangle covering the viewport: `draw(0..3, 0..1)` without vertex buffers.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_fullscreen;

/// The clip position of a corner, at z = 0: the far plane of reversed-Z.
/// `vertex` is `SV_VulkanVertexID`.
public float4 fullscreen_position(uint vertex)
{
    float2 uv = float2(float((vertex << 1u) & 2u), float(vertex & 2u));
    return float4(uv * 2.0 - 1.0, 0.0, 1.0);
}
