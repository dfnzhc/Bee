#include "bindless.slang"

struct DrawConstants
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

[[vk::push_constant]] ConstantBuffer<DrawConstants> draw;

[shader("vertex")]
VertexOutput vertexMain(uint vertex : BEE_VERTEX_INDEX)
{
    uint offset = 16 * vertex;
    VertexOutput output;
    output.position = float4(
        asfloat(beeLoadUint(draw.vertices, offset)),
        asfloat(beeLoadUint(draw.vertices, offset + 4)), 0.0, 1.0);
    output.uv = float2(
        asfloat(beeLoadUint(draw.vertices, offset + 8)),
        asfloat(beeLoadUint(draw.vertices, offset + 12)));
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOutput input) : SV_Target
{
    return beeSample2D(draw.textureIndex, draw.samplerIndex, input.uv, 0.0);
}
