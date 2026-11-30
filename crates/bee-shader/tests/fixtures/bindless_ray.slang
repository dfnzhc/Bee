#define BEE_RAY_TRACING
#include "bindless.slang"

struct Constants
{
    uint tlas;
    uint image;
};

struct Payload
{
    float4 color;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;

[shader("raygeneration")]
void rayMain()
{
    RayDesc ray;
    ray.Origin = float3(0.0, 0.0, -1.0);
    ray.Direction = float3(0.0, 0.0, 1.0);
    ray.TMin = 0.0;
    ray.TMax = 10.0;
    Payload payload = {float4(0.0)};
    TraceRay(beeAccelerationStructure(constants.tlas), RAY_FLAG_NONE, 0xff, 0, 0, 0, ray, payload);
    beeStoreImage(constants.image, DispatchRaysIndex().xy, payload.color);
}

[shader("miss")]
void missMain(inout Payload payload)
{
    payload.color = float4(0.0, 0.0, 1.0, 1.0);
}

[shader("closesthit")]
void hitMain(inout Payload payload, BuiltInTriangleIntersectionAttributes attributes)
{
    payload.color = float4(1.0, attributes.barycentrics, 1.0);
}
