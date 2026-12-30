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
    /// x, y, width, height of the viewport in pixels. While the scene is drawn at another resolution
    /// than that of the view, x and y are 0 and the size is what the scene has in this frame.
    public float4 viewport;
    /// Seconds since the start, from FrameInput.
    public float time;
    /// Seconds since the previous frame.
    public float delta;
    /// Scene color to display value: what is left of the camera's exposure after `pre_exposure`,
    /// from 1 up to 2.
    public float exposure;
    /// FrameInput's frame index (low 32 bits).
    public uint frame;
    /// Where the view's table of cells starts in group 3 (`pragma.draw3d` reads it).
    public uint cell_table;
    /// Nits to scene color, a power of two (DECISIONS.md #111). All light that the renderer's modules
    /// give is multiplied by it already: that of the scene, of lamps, of materials and of the lighting
    /// inputs. Multiply a constant in nits, or light of your own from the CPU.
    public float pre_exposure;
    /// The part of a texture as large as the scene's targets that this frame uses, from the upper left
    /// corner: less than 1 only with a dynamic resolution. `pixel / viewport.zw` is the place in the
    /// picture, that times `used` where a sampler finds it.
    public float2 used;
    /// More than 0 while the scene is drawn into targets with several samples: `sample_color`.
    public float sample_weight;
    /// Added to the level of detail of textures on surfaces: less than 0 where the frames of a scene at a lower
    /// resolution become one picture (DECISIONS.md #185). `load_material` and `sample_map` do it; for a texture
    /// of your own use `SampleBias`.
    public float texture_bias;
    /// The width and the height in `viewport`, as whole numbers.
    public int2 size;
};

[[vk::binding(0, 0)]] public ConstantBuffer<View> view;

/// The clip position of a camera-relative position.
public float4 clip_position(float3 relative)
{
    return mul(view.view_proj, float4(relative, 1.0));
}

/// How bright a color is among the samples of a pixel: what the tone curve gets of it.
public float sample_brightness(float3 rgb)
{
    return dot(max(rgb, 0.0), float3(0.25, 0.5, 0.25)) * view.sample_weight;
}

/// What a shader of the opaque scene writes for `color`: the color itself, or in views with several
/// samples for each pixel one that weighs less the brighter it is, so that a single sample of a lamp does
/// not make a whole pixel white (DECISIONS.md #133). Call it last, for scene color only, in every
/// shader that draws where `RenderFeature::multisampled` or `SceneGeometry::MULTISAMPLED` is true.
public float4 sample_color(float4 color)
{
    if (view.sample_weight <= 0.0)
    {
        return color;
    }
    float weight = 1.0 / (1.0 + sample_brightness(color.rgb));
    // The weight for light of the scene, -1 for what is shown as given (DECISIONS.md #134).
    return float4(color.rgb * weight, lerp(-1.0, weight, saturate(color.a)));
}

/// The normalized direction from the camera through a point in normalized device coordinates.
public float3 view_ray(float2 ndc)
{
    float4 near = mul(view.inverse_view_proj, float4(ndc, 1.0, 1.0));
    return normalize(near.xyz / near.w);
}

/// Scene color that is shown as `rgb` whatever the exposure: undoes what the output pass applies.
/// The tone curve of the view still changes it, unless the alpha of the texel is 0: `display_color`.
public float3 display_referred(float3 rgb)
{
    return rgb / max(view.exposure, 1e-20);
}

/// A whole texel of scene color that is shown as `rgb`, whatever the exposure and the tone curve. The
/// alpha of scene color is how much of a texel is light of the scene (DECISIONS.md #113). To blend it
/// over the scene, write its color with the opacity as alpha, and draw with `DISPLAY_BLEND`.
public float4 display_color(float3 rgb)
{
    return float4(display_referred(rgb), 0.0);
}
