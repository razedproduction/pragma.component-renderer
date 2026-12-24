// Reads the scene in a compute shader, through the public functions alone, and writes down what it finds.
import pragma.draw3d;
import pragma.lights;
import pragma.view;

struct Found
{
    // Camera-relative; the first has the object id or the reach of a light.
    float4 centre;
    float4 x;
    float4 y;
    float4 z;
};

struct Params
{
    // The first instance, how many, and the first row for the lights.
    uint first;
    uint count;
    uint lights;
    uint free;
};

[[vk::binding(0, 2)]] RWStructuredBuffer<Found> found;
[[vk::binding(1, 2)]] ConstantBuffer<Params> params;

[shader("compute")]
[numthreads(8, 1, 1)]
void read_scene(uint3 id : SV_DispatchThreadID)
{
    uint i = id.x;
    if (i < params.count)
    {
        uint instance = params.first + i;
        ObjectBox box = object_box(instance);
        Found f;
        f.centre = float4(box.centre, float(object_id(object_ref(instance))));
        f.x = float4(box.x, 0.0);
        f.y = float4(box.y, 0.0);
        f.z = float4(box.z, 0.0);
        found[i] = f;
    }
    if (i < view_light_count())
    {
        ViewLight light = view_light(i);
        Found f;
        f.centre = float4(light.position, light.reach);
        f.x = float4(light.intensity, 0.0);
        f.y = light.axis;
        f.z = float4(float(view_light_count()), 0.0, 0.0, 0.0);
        found[params.lights + i] = f;
    }
}
