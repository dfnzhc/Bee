#define BEE_RAY_TRACING
#include "bindless.slang"

static const float2 triangle[3] = {
    float2(-0.8, -0.8), float2(0.8, -0.8), float2(0.0, 0.8)
};

struct Constants
{
    uint tlas;
    uint image;
    uint tile;
};
[[vk::push_constant]] ConstantBuffer<Constants> constants;

float4 faceColor(bool front)
{
    return front ? float4(1, 0, 0, 1) : float4(0, 1, 0, 1);
}

[shader("vertex")]
float4 vertexMain(uint vertex : BEE_VERTEX_INDEX) : SV_Position
{
    uint tile = constants.tile;
    bool fromBack = (tile & 1) != 0;
    bool mirrored = (tile & 4) != 0;
    float2 p = triangle[vertex];
    p.x *= fromBack != mirrored ? -1.0 : 1.0;
    return float4((p.x + 2.0 * float(tile) + 1.0) / 10.0 - 1.0, -p.y, 0.5, 1.0);
}

[shader("fragment")]
float4 fragmentMain(bool front : SV_IsFrontFace) : SV_Target
{
    return faceColor(front);
}

struct Payload { float4 color; };

[shader("raygeneration")]
void rayMain()
{
    uint2 pixel = DispatchRaysIndex().xy;
    float z = (pixel.x & 1) != 0 ? -1.0 : 1.0;
    RayDesc ray = { float3(0.0, 0.0, z), 0.0, float3(0.0, 0.0, -z), 2.0 };
    Payload payload;
    TraceRay(beeAccelerationStructure(constants.tlas), RAY_FLAG_CULL_BACK_FACING_TRIANGLES,
             1u << (pixel.x / 2), 0, 0, 0, ray, payload);
    beeStoreImage(constants.image, pixel, payload.color);
}

[shader("miss")]
void missMain(inout Payload payload)
{
    payload.color = float4(0.0);
}

[shader("closesthit")]
void hitMain(inout Payload payload, BuiltInTriangleIntersectionAttributes attributes)
{
    payload.color = faceColor(HitKind() == HIT_KIND_TRIANGLE_FRONT_FACE);
}
