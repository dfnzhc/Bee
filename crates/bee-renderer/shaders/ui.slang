#include "bindless.slang"

struct Push
{
    uint textureIndex;
    uint samplerIndex;
    uint vertices;
    float scaleX;
    float scaleY;
};

[[vk::push_constant]] ConstantBuffer<Push> push;

float3 decodeSrgb(float3 color)
{
    return select(color <= 0.04045, color / 12.92, pow((color + 0.055) / 1.055, 2.4));
}

float3 encodeSrgb(float3 color)
{
    color = saturate(color);
    return select(color <= 0.0031308, color * 12.92, 1.055 * pow(color, 1.0 / 2.4) - 0.055);
}

struct VertexOut
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD;
    float4 tint : COLOR;
};

[shader("vertex")]
VertexOut vertexMain(uint vertex : BEE_VERTEX_INDEX)
{
    uint offset = vertex * 20u;
    float2 point = asfloat(uint2(beeLoadUint(push.vertices, offset),
                                 beeLoadUint(push.vertices, offset + 4u)));
    uint color = beeLoadUint(push.vertices, offset + 16u);
    float4 rgba = float4((uint4(color) >> uint4(0, 8, 16, 24)) & 255u) / 255.0;
    // 还原 egui 的伽马空间预乘，再在线性空间预乘。零 Alpha 保留加色语义。
    float weight = rgba.a > 0.0 ? rgba.a : 1.0;
    VertexOut result;
    result.position = float4(point * float2(push.scaleX, push.scaleY) - 1.0, 0.0, 1.0);
    result.uv = asfloat(uint2(beeLoadUint(push.vertices, offset + 8u),
                              beeLoadUint(push.vertices, offset + 12u)));
    result.tint = float4(decodeSrgb(rgba.rgb / weight) * weight, rgba.a);
    return result;
}

[shader("fragment")]
float4 fragmentMain(VertexOut input) : SV_Target
{
    return input.tint * beeSampledTextures[NonUniformResourceIndex(push.textureIndex)].Sample(
        beeSamplers[NonUniformResourceIndex(push.samplerIndex)], input.uv);
}

[shader("vertex")]
float4 fullscreenMain(uint vertex : BEE_VERTEX_INDEX) : SV_Position
{
    return float4(vertex == 1u ? 3.0 : -1.0, vertex == 2u ? 3.0 : -1.0, 0.0, 1.0);
}

float4 loadPixel(float4 position)
{
    return beeSampledTextures[NonUniformResourceIndex(push.textureIndex)]
        .Load(int3(int2(position.xy), 0));
}

[shader("fragment")]
float4 decodeMain(float4 position : SV_Position) : SV_Target
{
    float4 color = loadPixel(position);
    return float4(decodeSrgb(color.rgb), color.a);
}

[shader("fragment")]
float4 encodeMain(float4 position : SV_Position) : SV_Target
{
    float4 color = loadPixel(position);
    return float4(encodeSrgb(color.rgb), color.a);
}
