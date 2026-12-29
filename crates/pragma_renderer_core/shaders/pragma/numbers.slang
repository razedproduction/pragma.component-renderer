/// Floats that are whole numbers, as integers.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_numbers;

// `x` + 1.5 * 2^23 has the whole number `x` in its lowest bits.
static const float WHOLE = 12582912.0;

/// A float with nothing behind its point as an integer, from -4,194,304 to 4,194,303: `floor` or `round` it first.
/// `int(x)` of a number that is none, or that is too large, is undefined, so `pragma_rhi` puts a test and a clamp
/// around each. This is an addition, and always some number (DECISIONS.md #220). For what a pixel does many times.
/// Do not write `to_whole(x - 0.5)`: a driver may add the two constants to one that a float cannot hold. The `floor` of
/// a number has nothing to add.
public int to_whole(float x)
{
    return asint(x + WHOLE) - asint(WHOLE);
}

public int2 to_whole(float2 x)
{
    return asint(x + WHOLE) - asint(WHOLE);
}

public int3 to_whole(float3 x)
{
    return asint(x + WHOLE) - asint(WHOLE);
}

/// The pixel whose middle is at `position`, the xy of `SV_Position`.
public int2 pixel_at(float2 position)
{
    return to_whole(floor(position));
}
