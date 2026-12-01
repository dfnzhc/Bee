#include "scene.slang"

struct Push
{
    float4 projectionX;
    float4 projectionY;
    float4 projectionZ;
    float4 projectionW;
    float4 eye;
    float4 environment;
    uint instances;
    uint materials;
    uint lights;
    uint lightCount;
    uint order;
    uint vertices;
    uint samplerIndex;
    uint instanceCount;
};

[[vk::push_constant]] ConstantBuffer<Push> push;

struct VertexOut
{
    float4 clip : SV_Position;
    float3 position : POSITION;
    float3 normal : NORMAL;
    float2 uv : TEXCOORD;
    nointerpolation uint material : COLOR;
};

[shader("vertex")]
VertexOut vertexMain(uint vertexId : BEE_VERTEX_INDEX, uint instanceId : SV_VulkanInstanceID)
{
    VertexOut output = {};
    if (instanceId >= push.instanceCount)
        return output;
    uint index = beeLoadUint(push.order, instanceId * 4u);
    uint offset = index * 112u;
    MeshVertex vertex = loadVertex(push.vertices, vertexId);
    output.position = worldPosition(push.instances, offset, vertex.position);
    output.normal = worldNormal(push.instances, offset, vertex.normal);
    output.uv = vertex.uv;
    output.material = beeLoadUint(push.instances, offset + 100u);
    float4 p = float4(output.position, 1.0);
    // 正高度视口的帧缓冲 Y 轴向下。
    output.clip = float4(dot(push.projectionX, p), -dot(push.projectionY, p),
                         dot(push.projectionZ, p), dot(push.projectionW, p));
    return output;
}

[shader("fragment")]
float4 fragmentMain(VertexOut input, bool front : SV_IsFrontFace) : SV_Target
{
    float3 n = normalize(input.normal) * (front ? 1.0 : -1.0);
    float3 view = normalize(push.eye.xyz - input.position);
    Surface surface = loadSurface(push.materials, input.material, push.samplerIndex, input.uv);
    float3 ambient = (1.0 - surface.metallic) * surface.base + reflectance(surface);
    float3 color = surface.emission + push.environment.rgb * ambient;
    for (uint i = 0; i < push.lightCount; ++i)
    {
        IncidentLight light = loadLight(push.lights, i, input.position);
        float cosine = saturate(dot(n, light.direction));
        color += light.radiance * cosine * evaluateBrdf(surface, n, view, light.direction);
    }
    return float4(min(color, 65504.0), 1.0);
}
