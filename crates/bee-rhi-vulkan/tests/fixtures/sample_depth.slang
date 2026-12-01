#define BEE_WRITABLE_BUFFERS
#include "bindless.slang"

struct Constants
{
    uint textureIndex;
    uint samplerIndex;
    uint outputIndex;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;

[shader("compute")]
[numthreads(1, 1, 1)]
void sampleDepth()
{
    float depth = beeSample2D(constants.textureIndex, constants.samplerIndex, float2(0.5, 0.5), 0.0).r;
    beeStoreUint(constants.outputIndex, 0, asuint(depth));
}
