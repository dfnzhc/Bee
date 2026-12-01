#include "bindless.slang"

struct Constants
{
    uint source;
    uint destination;
    uint value;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;

#ifdef BEE_WRITABLE_BUFFERS
[shader("compute")]
[numthreads(1, 1, 1)]
void writeValue()
{
    beeStoreUint(constants.destination, 0, constants.value);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void addValue()
{
    beeStoreUint(constants.destination, 0, beeLoadUint(constants.source, 0) + constants.value);
}

[shader("compute")]
[numthreads(1, 1, 1)]
void sampleDepth()
{
    float depth = beeSample2D(constants.source, constants.value, float2(0.5, 0.5), 0.0).r;
    beeStoreUint(constants.destination, 0, asuint(depth));
}
#else

[shader("vertex")]
float4 vertexMain(uint vertex : BEE_VERTEX_INDEX) : SV_Position
{
    float2 position = float2((vertex << 1) & 2, vertex & 2);
    return float4(position * 2.0 - 1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain() : SV_Target
{
    return float4(beeLoadUint(constants.source, 0) / 255.0, 0.0, 0.0, 1.0);
}
#endif
