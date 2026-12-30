// Makes the light of the surroundings (DECISIONS.md #172) from the built-in sky or from an image: a cube
// map with a level for each roughness, and nine harmonics. The steps are passes of their own, so that
// other sources, as a sky from tables or what a probe sees, need nothing but a `capture` of their own.
import pragma.air;

// `Params` in `surroundings.rs` is the Rust side.
struct Params
{
    // In nits. For the table of an atmosphere it is where the sun is, and the angle of the horizon; for
    // blending, how much of the second maps.
    float4 zenith;
    float4 horizon;
    // What is straight down. With 1 in w it is what the sun gives the ground below an image.
    float4 ground;
    // The color of the ground, for the light of an image on it. w: the side that is made, with one alone.
    float4 albedo;
    // The turn of the image as cosine and sine, the nits of its 1, and 1 if there is one, or 2 for
    // the table of an atmosphere.
    float4 image;
    // The level that is made, the last one, the texels on an edge of the first one, and the samples.
    uint4 level;
};

[[vk::binding(0, 0)]] ConstantBuffer<Params> params;
[[vk::binding(1, 0)]] Texture2D<float4> image;
// Around the image, and not over its poles.
[[vk::binding(2, 0)]] SamplerState image_sampler;
[[vk::binding(3, 0)]] Texture2DArray<float4> faces;
[[vk::binding(4, 0)]] TextureCube<float4> cube;
[[vk::binding(5, 0)]] [[vk::image_format("rgba16f")]] WTexture2DArray<float4> target;
// `SurroundingsLight`, and the light on the ground of an image.
[[vk::binding(6, 0)]] RWStructuredBuffer<float4> light;
[[vk::binding(7, 0)]] [[vk::image_format("rgba16f")]] WTexture2D<float4> table;
// Maps to blend with those in `faces`, and the harmonics of both.
[[vk::binding(8, 0)]] Texture2DArray<float4> next_faces;
[[vk::binding(9, 0)]] StructuredBuffer<float4> light_before;
[[vk::binding(10, 0)]] StructuredBuffer<float4> light_after;

// The direction of a place on a face, -1 to 1 to the right and down; not normalized.
float3 face_direction(uint face, float2 at)
{
    switch (face)
    {
    case 0u: return float3(1.0, -at.y, -at.x);
    case 1u: return float3(-1.0, -at.y, at.x);
    case 2u: return float3(at.x, 1.0, at.y);
    case 3u: return float3(at.x, -1.0, -at.y);
    case 4u: return float3(at.x, -at.y, 1.0);
    default: return float3(-at.x, -at.y, -1.0);
    }
}

float3 texel_direction(uint3 texel, float size)
{
    return face_direction(texel.z, (float2(texel.xy) + 0.5) / size * 2.0 - 1.0);
}

// The middle of an image is where a camera looks that is not turned, at -z.
float3 image_radiance(float3 d, float level)
{
    float3 turned = float3(params.image.x * d.x - params.image.y * d.z, d.y,
        params.image.y * d.x + params.image.x * d.z);
    float2 uv = float2(0.5 + atan2(turned.x, -turned.z) / (2.0 * PI), acos(clamp(turned.y, -1.0, 1.0)) / PI);
    // What half floats can store, and no infinity of the image.
    return clamp(image.SampleLevel(image_sampler, uv, level).rgb * params.image.z, 0.0, 65504.0);
}

float image_width()
{
    uint2 size;
    image.GetDimensions(size.x, size.y);
    return float(size.x);
}

// Texels on an edge of the level that is made.
uint level_size()
{
    return max(params.level.z >> params.level.x, 1u);
}

// The counts of all loops come from outside: drivers unroll those with a constant, and lavapipe is at it for
// minutes.
float radical_inverse(uint i)
{
    return float(reversebits(i)) * 2.3283064365386963e-10;
}

// The mean radiance of the upper half of an image, weighted by the cosine: what lights the ground.
[shader("compute")]
[numthreads(1, 1, 1)]
void light_ground()
{
    uint count = params.level.w * 64u;
    float level = max(log2(image_width() / 128.0), 0.0);
    float3 sum = float3(0.0);
    for (uint i = 0u; i < count; ++i)
    {
        float square = (float(i) + 0.5) / float(count);
        float angle = 2.0 * PI * radical_inverse(i);
        float out = sqrt(square);
        sum += image_radiance(float3(out * cos(angle), sqrt(1.0 - square), out * sin(angle)), level);
    }
    light[10] = float4(sum / float(count), 0.0);
}

// What is around, as it is.
[shader("compute")]
[numthreads(8, 8, 1)]
void capture(uint3 id : SV_DispatchThreadID)
{
    uint size = params.level.z;
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    float3 d = normalize(texel_direction(id, float(size)));
    bool with_image = params.image.w > 0.5 && params.image.w < 1.5;
    float3 color;
    if (params.image.w > 1.5)
    {
        // With the ground, and without the sun: that is a light of its own.
        color = image.SampleLevel(image_sampler, sky_place(d, params.zenith.xyz, params.zenith.w), 0.0).rgb;
    }
    else if (with_image)
    {
        // A face is a quarter of the image wide.
        color = image_radiance(d, max(log2(image_width() / (4.0 * float(size))), 0.0));
    }
    else
    {
        // `sky_radiance` of `pragma.scene3d`: what is mirrored is what is seen.
        color = lerp(params.horizon.rgb, d.y >= 0.0 ? params.zenith.rgb : params.ground.rgb, sqrt(abs(d.y)));
    }
    if (with_image && params.ground.w > 0.5 && d.y < 0.0)
    {
        color = params.ground.rgb + params.albedo.rgb * light[10].rgb;
    }
    target.Store(id, float4(clamp(color, 0.0, 65504.0), 1.0));
}

// Each level is the mean of four texels of the one before.
[shader("compute")]
[numthreads(8, 8, 1)]
void shrink(uint3 id : SV_DispatchThreadID)
{
    uint size = level_size();
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    int3 at = int3(id.xy * 2u, id.z);
    float4 sum = faces.Load(int4(at, 0)) + faces.Load(int4(at + int3(1, 0, 0), 0))
        + faces.Load(int4(at + int3(0, 1, 0), 0)) + faces.Load(int4(at + int3(1, 1, 0), 0));
    target.Store(id, sum * 0.25);
}

// Nine harmonics of a small level, each times what is left of it in the mean around a normal.
[shader("compute")]
[numthreads(1, 1, 1)]
void gather()
{
    uint size = level_size();
    uint sides = min(params.level.w, 6u);
    float3 c0 = float3(0.0), cx = float3(0.0), cy = float3(0.0), cz = float3(0.0);
    float3 xy = float3(0.0), yz = float3(0.0), xz = float3(0.0), zz = float3(0.0), last = float3(0.0);
    float whole = 0.0;
    for (uint face = 0u; face < sides; ++face)
    {
        for (uint y = 0u; y < size; ++y)
        {
            for (uint x = 0u; x < size; ++x)
            {
                uint3 texel = uint3(x, y, face);
                float3 d = texel_direction(texel, float(size));
                float square = dot(d, d);
                float part = 1.0 / (square * sqrt(square));
                d *= rsqrt(square);
                float3 l = faces.Load(int4(int3(texel), 0)).rgb * part;
                whole += part;
                c0 += l;
                cx += l * d.x;
                cy += l * d.y;
                cz += l * d.z;
                xy += l * (d.x * d.y);
                yz += l * (d.y * d.z);
                xz += l * (d.x * d.z);
                zz += l * (3.0 * d.z * d.z - 1.0);
                last += l * (d.x * d.x - d.y * d.y);
            }
        }
    }
    // The squares of the factors of the harmonics, times 4 pi, and 1, 2/3 and 1/4 of the cosine.
    float each = 1.0 / whole;
    c0 *= each;
    cx *= 2.0 * each;
    cy *= 2.0 * each;
    cz *= 2.0 * each;
    xy *= 3.75 * each;
    yz *= 3.75 * each;
    xz *= 3.75 * each;
    zz *= 0.3125 * each;
    last *= 0.9375 * each;
    light[0] = float4(cx.r, cy.r, cz.r, c0.r - zz.r);
    light[1] = float4(cx.g, cy.g, cz.g, c0.g - zz.g);
    light[2] = float4(cx.b, cy.b, cz.b, c0.b - zz.b);
    light[3] = float4(xy.r, yz.r, 3.0 * zz.r, xz.r);
    light[4] = float4(xy.g, yz.g, 3.0 * zz.g, xz.g);
    light[5] = float4(xy.b, yz.b, 3.0 * zz.b, xz.b);
    light[6] = float4(last, 0.0);
    float3 even = c0 - zz - last;
    light[7] = float4(max(even + cy, 0.0), float(params.level.y));
    light[8] = float4(max(even - cy, 0.0), 0.0);
    light[9] = params.image;
}

// The level of one roughness: the light that GGX mirrors to who looks along the normal (Karis 2013), from
// as wide a part of the surroundings for each sample as it stands for.
[shader("compute")]
[numthreads(8, 8, 1)]
void prefilter(uint3 at : SV_DispatchThreadID)
{
    uint3 id = uint3(at.xy, at.z + uint(params.albedo.w));
    uint size = level_size();
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    float3 n = normalize(texel_direction(id, float(size)));
    if (params.level.x == 0u)
    {
        target.Store(id, cube.SampleLevel(image_sampler, n, 0.0));
        return;
    }
    float roughness = float(params.level.x) / float(params.level.y);
    float a = roughness * roughness;
    float a2 = a * a;
    float3 side = abs(n.y) < 0.9 ? float3(0.0, 1.0, 0.0) : float3(1.0, 0.0, 0.0);
    float3 t = normalize(cross(side, n));
    float3 b = cross(n, t);
    uint count = params.level.w;
    float edge = float(params.level.z);
    // Texels in the whole sphere for each sample.
    float each = 6.0 * edge * edge / (4.0 * PI * float(count));
    float3 sum = float3(0.0);
    float whole = 0.0;
    for (uint i = 0u; i < count; ++i)
    {
        float part = (float(i) + 0.5) / float(count);
        float angle = 2.0 * PI * radical_inverse(i);
        float ndh2 = (1.0 - part) / (1.0 + (a2 - 1.0) * part);
        // The half vector mirrored: twice the angle.
        float ndl = 2.0 * ndh2 - 1.0;
        if (ndl > 0.0)
        {
            float out = sqrt(max(1.0 - ndl * ndl, 0.0));
            float3 l = t * (out * cos(angle)) + b * (out * sin(angle)) + n * ndl;
            float denom = ndh2 * (a2 - 1.0) + 1.0;
            float density = a2 / (4.0 * PI * denom * denom);
            float level = max(0.5 * log2(each / density), 0.0);
            sum += cube.SampleLevel(image_sampler, l, level).rgb * ndl;
            whole += ndl;
        }
    }
    target.Store(id, float4(sum / max(whole, 1e-4), 1.0));
}

// The second half of the split sum: how much of light from everywhere a surface mirrors, by the cosine to
// the camera and the roughness, with the height-correlated visibility of Smith. In the third channel the same
// of a white sheen.
[shader("compute")]
[numthreads(8, 8, 1)]
void reflectance(uint3 id : SV_DispatchThreadID)
{
    uint2 size;
    table.GetDimensions(size.x, size.y);
    uint count = size.x * 4u;
    if (id.x >= size.x || id.y >= size.y)
    {
        return;
    }
    float2 at = (float2(id.xy) + 0.5) / float2(size);
    float ndv = at.x;
    float a = at.y * at.y;
    float a2 = a * a;
    float3 v = float3(sqrt(1.0 - ndv * ndv), 0.0, ndv);
    float2 sum = float2(0.0);
    // And of a sheen (`layer_light` in `lights.slang`): directions that are spread evenly over the half above.
    float sheen = 0.0;
    float sheen_power = 1.0 / max(a2, 2.4e-5);
    sheen_power = sqrt(sheen_power);
    for (uint i = 0u; i < count; ++i)
    {
        float part = (float(i) + 0.5) / float(count);
        float angle = 2.0 * PI * radical_inverse(i);
        float flat = sqrt(1.0 - part * part);
        float3 from = normalize(float3(flat * cos(angle), flat * sin(angle), part) + v);
        sheen += (2.0 + sheen_power) * pow(max(1.0 - from.z * from.z, 1e-6), 0.5 * sheen_power) * 0.25 * part
            / max(part + ndv - part * ndv, 1e-4);
        float ndh2 = (1.0 - part) / (1.0 + (a2 - 1.0) * part);
        float ndh = sqrt(ndh2);
        float out = sqrt(max(1.0 - ndh2, 0.0));
        float3 h = float3(out * cos(angle), out * sin(angle), ndh);
        float vdh = dot(v, h);
        float ndl = 2.0 * vdh * ndh - ndv;
        if (ndl > 0.0 && vdh > 0.0)
        {
            float visibility = 0.5 / (ndl * sqrt(ndv * ndv * (1.0 - a2) + a2)
                + ndv * sqrt(ndl * ndl * (1.0 - a2) + a2));
            float mirrored = visibility * ndl * 4.0 * vdh / ndh;
            float grazing = pow(1.0 - vdh, 5.0);
            sum += float2(1.0 - grazing, grazing) * mirrored;
        }
    }
    table.Store(id.xy, float4(sum / float(count), min(sheen / float(count), 1.0), 1.0));
}

// Between two maps, one level.
[shader("compute")]
[numthreads(8, 8, 1)]
void mix(uint3 id : SV_DispatchThreadID)
{
    uint size = level_size();
    if (id.x >= size || id.y >= size)
    {
        return;
    }
    int4 at = int4(int3(id), 0);
    target.Store(id, lerp(faces.Load(at), next_faces.Load(at), params.zenith.x));
}

[shader("compute")]
[numthreads(5, 1, 1)]
void mix_light(uint3 id : SV_DispatchThreadID)
{
    light[id.x] = lerp(light_before[id.x], light_after[id.x], params.zenith.x);
}
