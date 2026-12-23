// A root with an import and a structural variant.
import test.color;

#ifndef SAMPLES
#define SAMPLES 1
#endif
#ifndef SKIN
#define SKIN 0
#endif

[shader("vertex")]
float4 vs(uint vertex : SV_VulkanVertexID) : SV_Position
{
    float2 uv = float2(float((vertex << 1u) & 2u), float(vertex & 2u));
    return float4(uv * 2.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fs() : SV_Target0
{
#if SKIN
    return float4(value(), 1.0, 1.0, float(SAMPLES));
#else
    return float4(value(), 0.0, 0.0, 1.0);
#endif
}
