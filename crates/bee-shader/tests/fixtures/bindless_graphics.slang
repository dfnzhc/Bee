#include "bindless.slang"

struct Constants
{
    uint vertices;
    uint textureIndex;
    uint samplerIndex;
};

struct VertexOutput
{
    float4 position : SV_Position;
    float2 uv : TEXCOORD;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;

[shader("vertex")]
VertexOutput vertexMain(uint vertex : BEE_VERTEX_INDEX)
{
    uint offset = vertex * 16;
    VertexOutput output;
    output.position = float4(
        asfloat(beeLoadUint(constants.vertices, offset)),
        asfloat(beeLoadUint(constants.vertices, offset + 4)), 0.0, 1.0);
    output.uv = float2(
        asfloat(beeLoadUint(constants.vertices, offset + 8)),
        asfloat(beeLoadUint(constants.vertices, offset + 12)));
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    return beeSample2D(constants.textureIndex, constants.samplerIndex, input.uv, 0.0);
}
