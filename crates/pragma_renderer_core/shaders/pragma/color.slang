/// The sRGB transfer functions.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_color;

/// Decodes sRGB-encoded values in 0..1.
public float3 srgb_to_linear(float3 c)
{
    float3 high = pow((c + 0.055) / 1.055, float3(2.4));
    return select(c <= 0.04045, c / 12.92, high);
}

/// Encodes linear values in 0..1.
public float3 linear_to_srgb(float3 c)
{
    float3 high = 1.055 * pow(c, float3(1.0 / 2.4)) - 0.055;
    return select(c <= 0.0031308, c * 12.92, high);
}
