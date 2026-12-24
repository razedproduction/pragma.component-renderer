/// The surface behind a pixel, from the depth of the frame: for passes that compute light before
/// the opaque scene is drawn (DECISIONS.md #98).
///
/// Part of the stable interface (docs/shaders.md).
module pragma_screen;

import pragma.view;

/// The camera-relative position of what the view shows at `pixel`, the xy of `SV_Position` in one of
/// the view's targets, with the value of its depth target. Where nothing was drawn the depth is 0:
/// ask first, there is no position there.
public float3 screen_position(float2 pixel, float depth)
{
    float2 at = pixel / view.viewport.zw;
    float4 p = mul(view.inverse_view_proj, float4(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, depth, 1.0));
    return p.xyz / p.w;
}

// One neighbour on an axis: `step` is the way from it to the pixel, or from the pixel to it. False when
// neither neighbour shows a surface: where nothing was drawn there is no position.
bool screen_step(
    Texture2D<float> depth, int2 pixel, int2 by, float3 centre, float here, out float3 step)
{
    step = float3(0.0);
    int2 last = int2(view.viewport.zw) - 1;
    int2 before = pixel - by;
    int2 after = pixel + by;
    float a = depth.Load(int3(clamp(before, int2(0), last), 0));
    float b = depth.Load(int3(clamp(after, int2(0), last), 0));
    bool has_before = before.x >= 0 && before.y >= 0 && a > 0.0;
    bool has_after = after.x <= last.x && after.y <= last.y && b > 0.0;
    // The one that is nearer in depth is more likely of the same surface.
    if (has_after && (!has_before || abs(b - here) < abs(a - here)))
    {
        step = screen_position(float2(after) + 0.5, b) - centre;
        return true;
    }
    if (has_before)
    {
        step = centre - screen_position(float2(before) + 0.5, a);
        return true;
    }
    return false;
}

/// The normal of the flat surface through `pixel` and its neighbours, normalized and turned towards
/// the camera. `depth` is the depth target of the view, `position` what `screen_position` gives for
/// the pixel. A surface that is one pixel wide or high has no such normal: it gets the direction to the
/// camera. Smooth normals of meshes are not in the depth: they will come as a target of their own.
public float3 screen_normal(Texture2D<float> depth, int2 pixel, float3 position)
{
    float here = depth.Load(int3(pixel, 0));
    float3 x;
    float3 y;
    bool wide = screen_step(depth, pixel, int2(1, 0), position, here, x);
    bool high = screen_step(depth, pixel, int2(0, 1), position, here, y);
    if (!wide || !high)
    {
        return -normalize(position);
    }
    // y goes down on the screen.
    float3 n = cross(y, x);
    float square = dot(n, n);
    return square > 0.0 ? n * rsqrt(square) : -normalize(position);
}
