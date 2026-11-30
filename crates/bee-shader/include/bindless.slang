#ifndef BEE_BINDLESS_SLANG
#define BEE_BINDLESS_SLANG

// 使用实际索引值，SPIR-V 不需要读取 BaseVertex。
#define BEE_VERTEX_INDEX SV_VulkanVertexID

#ifdef BEE_WRITABLE_BUFFERS
[[vk::binding(0, 0)]] RWByteAddressBuffer beeBuffers[];
#else
[[vk::binding(0, 0)]] ByteAddressBuffer beeBuffers[];
#endif
[[vk::binding(1, 0)]] Texture2D<float4> beeSampledTextures[];
#ifndef BEE_STORAGE_IMAGE_FORMAT
#define BEE_STORAGE_IMAGE_FORMAT "rgba32f"
#endif
[[vk::binding(2, 0)]]
[[vk::image_format(BEE_STORAGE_IMAGE_FORMAT)]] RWTexture2D<float4> beeStorageTextures[];
[[vk::binding(3, 0)]] SamplerState beeSamplers[];

uint beeLoadUint(uint index, uint byteOffset)
{
    return beeBuffers[NonUniformResourceIndex(index)].Load(byteOffset);
}

#ifdef BEE_WRITABLE_BUFFERS
void beeStoreUint(uint index, uint byteOffset, uint value)
{
    beeBuffers[NonUniformResourceIndex(index)].Store(byteOffset, value);
}
#endif

float4 beeSample2D(uint textureIndex, uint samplerIndex, float2 uv, float lod)
{
    return beeSampledTextures[NonUniformResourceIndex(textureIndex)].SampleLevel(
        beeSamplers[NonUniformResourceIndex(samplerIndex)], uv, lod);
}

float4 beeLoadImage(uint index, uint2 pixel)
{
    return beeStorageTextures[NonUniformResourceIndex(index)][pixel];
}

void beeStoreImage(uint index, uint2 pixel, float4 value)
{
    beeStorageTextures[NonUniformResourceIndex(index)][pixel] = value;
}

#ifdef BEE_RAY_TRACING
[[vk::binding(4, 0)]] RaytracingAccelerationStructure beeAccelerationStructures[];

RaytracingAccelerationStructure beeAccelerationStructure(uint index)
{
    return beeAccelerationStructures[NonUniformResourceIndex(index)];
}
#endif

#endif
