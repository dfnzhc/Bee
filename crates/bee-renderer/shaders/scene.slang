#ifndef BEE_SCENE_SLANG
#define BEE_SCENE_SLANG

#include "bindless.slang"

static const float pi = 3.14159265359;
static const uint invalidIndex = 0xffffffffu;

float3 loadFloat3(uint buffer, uint offset)
{
    return asfloat(beeBuffers[NonUniformResourceIndex(buffer)].Load3(offset));
}

float4 loadFloat4(uint buffer, uint offset)
{
    return asfloat(beeBuffers[NonUniformResourceIndex(buffer)].Load4(offset));
}

struct MeshVertex
{
    float3 position;
    float3 normal;
    float2 uv;
};

MeshVertex loadVertex(uint buffer, uint index)
{
    uint offset = index * 48u;
    MeshVertex vertex;
    vertex.position = loadFloat3(buffer, offset);
    vertex.normal = loadFloat3(buffer, offset + 12u);
    vertex.uv = asfloat(beeBuffers[NonUniformResourceIndex(buffer)].Load2(offset + 40u));
    return vertex;
}

float3 worldPosition(uint instances, uint offset, float3 position)
{
    float4 point = float4(position, 1.0);
    return float3(dot(loadFloat4(instances, offset), point),
                  dot(loadFloat4(instances, offset + 16u), point),
                  dot(loadFloat4(instances, offset + 32u), point));
}

float3 worldNormal(uint instances, uint offset, float3 normal)
{
    return normalize(float3(dot(loadFloat3(instances, offset + 48u), normal),
                            dot(loadFloat3(instances, offset + 64u), normal),
                            dot(loadFloat3(instances, offset + 80u), normal)));
}

struct Surface
{
    float3 base;
    float3 emission;
    float metallic;
    float roughness;
};

Surface loadSurface(uint materials, uint index, uint samplerIndex, float2 uv)
{
    uint offset = index * 48u;
    Surface surface;
    surface.base = loadFloat3(materials, offset);
    surface.emission = loadFloat3(materials, offset + 16u);
    surface.metallic = asfloat(beeLoadUint(materials, offset + 28u));
    surface.roughness = clamp(asfloat(beeLoadUint(materials, offset + 32u)), 0.045, 1.0);
    uint textureIndex = beeLoadUint(materials, offset + 36u);
    if (textureIndex != invalidIndex)
        surface.base *= beeSample2D(textureIndex, samplerIndex, uv, 0.0).rgb;
    return surface;
}

struct IncidentLight
{
    float3 direction;
    float distance;
    float3 radiance;
};

IncidentLight loadLight(uint lights, uint index, float3 position)
{
    uint offset = index * 32u;
    float3 vector = loadFloat3(lights, offset);
    uint kind = beeLoadUint(lights, offset + 12u);
    IncidentLight light;
    light.radiance = loadFloat3(lights, offset + 16u);
    if (kind == 0u)
    {
        float3 delta = vector - position;
        float distanceSquared = max(1e-6, dot(delta, delta));
        light.distance = sqrt(distanceSquared);
        light.direction = delta / light.distance;
        light.radiance /= distanceSquared;
    }
    else
    {
        light.distance = 1e30;
        light.direction = -vector;
    }
    return light;
}

float3 reflectance(Surface surface)
{
    return lerp(float3(0.04), surface.base, surface.metallic);
}

float3 fresnel(float3 f0, float cosine)
{
    return f0 + (1.0 - f0) * pow(1.0 - saturate(cosine), 5.0);
}

float ggx(float alphaSquared, float nh)
{
    float d = 1.0 + nh * nh * (alphaSquared - 1.0);
    return alphaSquared / (pi * d * d);
}

float3 evaluateBrdf(Surface surface, float3 n, float3 view, float3 light)
{
    float nl = saturate(dot(n, light));
    float nv = saturate(dot(n, view));
    if (nl <= 0.0 || nv <= 0.0)
        return float3(0.0);
    float3 halfDirection = normalize(view + light);
    float nh = saturate(dot(n, halfDirection));
    float3 f = fresnel(reflectance(surface), dot(view, halfDirection));
    float alpha = surface.roughness * surface.roughness;
    float alphaSquared = alpha * alpha;
    float lambdaV = nl * sqrt(nv * nv * (1.0 - alphaSquared) + alphaSquared);
    float lambdaL = nv * sqrt(nl * nl * (1.0 - alphaSquared) + alphaSquared);
    float visibility = 0.5 / max(lambdaV + lambdaL, 1e-6);
    float3 diffuse = (1.0 - f) * (1.0 - surface.metallic) * surface.base / pi;
    return diffuse + ggx(alphaSquared, nh) * visibility * f;
}

#endif
