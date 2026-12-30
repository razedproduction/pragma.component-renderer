/// The normals of the scene as the depth prepass stores them (`SceneNormals`, DECISIONS.md #174): in four
/// channels of 8 bits, 12 bits for each of two octahedral coordinates.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_normals;

import pragma.numbers;

/// A texel for a normalized normal in the space of the view: x to the right, y up, z towards the camera.
public float4 encode_normal(float3 n)
{
    float2 p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    float2 folded = (1.0 - abs(p.yx)) * select(p >= 0.0, float2(1.0), float2(-1.0));
    p = n.z < 0.0 ? folded : p;
    uint2 bits = uint2(to_whole(round(saturate(p * 0.5 + 0.5) * 4094.0)));
    uint3 bytes = uint3(bits.x & 255u, bits.y & 255u, (bits.x >> 8u) | (bits.y >> 8u) << 4u);
    return float4(float3(bytes) / 255.0, 1.0);
}

/// Whether anything wrote a normal there.
public bool has_normal(float4 texel)
{
    return texel.a > 0.5;
}

/// The normal of a texel that was read without a filter. Only where `has_normal`.
public float3 decode_normal(float4 texel)
{
    uint3 bytes = uint3(to_whole(round(texel.rgb * 255.0)));
    uint2 bits = uint2(bytes.x | (bytes.z & 15u) << 8u, bytes.y | (bytes.z >> 4u) << 8u);
    float2 p = float2(bits) / 2047.0 - 1.0;
    float z = 1.0 - abs(p.x) - abs(p.y);
    float2 folded = (1.0 - abs(p.yx)) * select(p >= 0.0, float2(1.0), float2(-1.0));
    return normalize(float3(select(z < 0.0, folded, p), z));
}
