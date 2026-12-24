/// The frame and view uniform of bind group 0 (DECISIONS.md #17).
///
/// Every position a shader handles is camera-relative: a world position minus the view's origin,
/// in f32 (DECISIONS.md #29, #73). This module is part of the stable interface (docs/shaders.md).
module pragma_view;

/// Written by the renderer for each view; `view_uniform` in `view.rs` is the Rust side.
public struct View
{
    /// Camera-relative position to clip space.
    public column_major float4x4 view_proj;
    public column_major float4x4 inverse_view_proj;
    public column_major float4x4 view;
    public column_major float4x4 projection;
    /// x, y, width, height of the viewport in pixels.
    public float4 viewport;
    /// Seconds since the start, from FrameInput.
    public float time;
    /// Seconds since the previous frame.
    public float delta;
    /// Scene luminance (nits) to display value.
    public float exposure;
    /// FrameInput's frame index (low 32 bits).
    public uint frame;
    /// Where the view's table of cells starts in group 3 (`pragma.draw3d` reads it).
    public uint cell_table;
};

[[vk::binding(0, 0)]] public ConstantBuffer<View> view;

/// The clip position of a camera-relative position.
public float4 clip_position(float3 relative)
{
    return mul(view.view_proj, float4(relative, 1.0));
}

/// The normalized direction from the camera through a point in normalized device coordinates.
public float3 view_ray(float2 ndc)
{
    float4 near = mul(view.inverse_view_proj, float4(ndc, 1.0, 1.0));
    return normalize(near.xyz / near.w);
}

/// Scene color that is shown as `rgb` whatever the exposure: undoes what the output pass applies.
public float3 display_referred(float3 rgb)
{
    return rgb / max(view.exposure, 1e-20);
}
