#define BEE_WRITABLE_BUFFERS
#include "bindless.slang"

struct Constants
{
    uint bufferIndex;
    uint imageIndex;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;

[shader("compute")]
[numthreads(1, 1, 1)]
void computeMain(uint3 thread : SV_DispatchThreadID)
{
    beeStoreUint(constants.bufferIndex, 0, 42);
    beeStoreImage(constants.imageIndex, thread.xy, float4(0.0, 1.0, 0.0, 1.0));
}
