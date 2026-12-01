#include "bindless.slang"

struct Push
{
    uint hdr;
    float exposure;
    uint encodeSrgb;
};

[[vk::push_constant]] ConstantBuffer<Push> push;

[shader("vertex")]
float4 vertexMain(uint vertex : BEE_VERTEX_INDEX) : SV_Position
{
    return float4(vertex == 1u ? 3.0 : -1.0, vertex == 2u ? 3.0 : -1.0, 0.0, 1.0);
}

[shader("fragment")]
float4 fragmentMain(float4 position : SV_Position) : SV_Target
{
    float3 hdr = max(0.0, beeSampledTextures[NonUniformResourceIndex(push.hdr)]
        .Load(int3(int2(position.xy), 0)).rgb);
    float3 color = 1.0 - 1.0 / (1.0 + hdr * exp2(push.exposure));
    if (push.encodeSrgb != 0u)
        color = select(color <= 0.0031308, color * 12.92, 1.055 * pow(color, 1.0 / 2.4) - 0.055);
    return float4(color, 1.0);
}
