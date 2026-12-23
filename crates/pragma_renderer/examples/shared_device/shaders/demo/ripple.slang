// The solver: one explicit step of a damped wave equation on a square grid. It knows nothing of
// the renderer; `demo.heights` is the layout of a state, which both sides agree on.
import demo.heights;

[[vk::binding(0, 0)]] StructuredBuffer<float2> previous;
[[vk::binding(1, 0)]] RWStructuredBuffer<float2> next;

float height(int2 at)
{
    return previous[cell(uint2(clamp(at, int2(0), int2(int(GRID) - 1))))].x;
}

[shader("compute")]
[numthreads(8, 8, 1)]
void step(uint3 id : SV_DispatchThreadID)
{
    int2 at = int2(id.xy);
    float2 state = previous[cell(id.xy)];
    float around = height(at + int2(1, 0)) + height(at - int2(1, 0)) + height(at + int2(0, 1))
        + height(at - int2(0, 1));
    float speed = (state.y + 0.4 * (around - 4.0 * state.x)) * 0.995;
    next[cell(id.xy)] = float2(state.x + speed, speed);
}
