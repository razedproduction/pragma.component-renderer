// A state of the solver: height and its change per step for every cell, row after row.
module demo_heights;

/// Cells a side. A multiple of the kernel's group size.
public static const uint GRID = 64u;

public uint cell(uint2 at)
{
    return at.y * GRID + at.x;
}
