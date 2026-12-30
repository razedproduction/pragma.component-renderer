// Two compute steps of one root: for the pipeline cache.
import test.color;

[[vk::binding(0, 0)]] RWStructuredBuffer<float> numbers;

[shader("compute")]
[numthreads(4, 1, 1)]
void fill(uint at : SV_DispatchThreadID)
{
    numbers[at] = value();
}

[shader("compute")]
[numthreads(4, 1, 1)]
void twice(uint at : SV_DispatchThreadID)
{
    numbers[at] *= 2.0;
}
