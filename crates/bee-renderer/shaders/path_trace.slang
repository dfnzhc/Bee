#define BEE_RAY_TRACING
#include "scene.slang"

struct Push
{
    float4 inverseX;
    float4 inverseY;
    float4 inverseZ;
    float4 inverseW;
    float4 environment;
    uint tlas;
    uint image;
    uint meshes;
    uint materials;
    uint instances;
    uint instanceCount;
    uint lights;
    uint lightCount;
    uint samplerIndex;
    uint samples;
    uint maxBounces;
    uint padding;
};

[[vk::push_constant]] ConstantBuffer<Push> push;

struct HitPayload
{
    float3 normal;
    float3 geometry;
    float2 uv;
    float distance;
    uint material;
};

struct ShadowPayload
{
    uint visible;
};

uint pcg(inout uint state)
{
    state = state * 747796405u + 2891336453u;
    uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

float random(inout uint rng)
{
    return float(pcg(rng) >> 8u) * (1.0 / 16777216.0);
}

float3 unproject(float2 ndc, float depth)
{
    float4 p = float4(ndc, depth, 1.0);
    return float3(dot(push.inverseX, p), dot(push.inverseY, p), dot(push.inverseZ, p)) / dot(push.inverseW, p);
}

float rayBias(float3 position)
{
    float3 magnitude = abs(position);
    return max(1e-5, 1.5e-6 * max(magnitude.x, max(magnitude.y, magnitude.z)));
}

float lightCdf(uint index)
{
    return asfloat(beeLoadUint(push.lights, 32u * index + 28u));
}

float3 directLight(Surface surface, HitPayload hit, float3 position, float3 view, inout uint rng)
{
    if (push.lightCount == 0u)
        return float3(0.0);
    if (lightCdf(push.lightCount - 1u) <= 0.0)
        return float3(0.0);
    float choice = random(rng);
    uint lower = 0u;
    uint upper = push.lightCount - 1u;
    while (lower < upper)
    {
        uint index = lower + (upper - lower) / 2u;
        if (choice < lightCdf(index))
            upper = index;
        else
            lower = index + 1u;
    }
    float probability = lightCdf(lower);
    if (lower != 0u)
        probability -= lightCdf(lower - 1u);
    IncidentLight light = loadLight(push.lights, lower, position);
    float cosine = dot(hit.normal, light.direction);
    if (probability <= 0.0 || cosine <= 0.0 || dot(hit.geometry, light.direction) <= 0.0)
        return float3(0.0);
    float bias = rayBias(position);
    float distance = light.distance - 2.0 * bias;
    if (distance <= 0.0)
        return float3(0.0);
    RayDesc ray = { position + hit.geometry * bias, 0.0, light.direction, distance };
    ShadowPayload shadow = { 0u };
    TraceRay(beeAccelerationStructure(push.tlas),
             RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_SKIP_CLOSEST_HIT_SHADER |
                 RAY_FLAG_CULL_BACK_FACING_TRIANGLES,
             0xffu, 0u, 0u, 1u, ray, shadow);
    return light.radiance * (float(shadow.visible) * cosine / probability) *
           evaluateBrdf(surface, hit.normal, view, light.direction);
}

float3 sampleBrdf(Surface surface, float3 n, float3 view, inout uint rng, out float probability)
{
    float f = dot(reflectance(surface), float3(0.2126, 0.7152, 0.0722));
    float diffuse = (1.0 - surface.metallic) * dot(surface.base, float3(0.2126, 0.7152, 0.0722));
    float specularChance = clamp(f / max(f + diffuse, 1e-6), 0.1, 0.9);
    bool specular = random(rng) < specularChance;
    float phi = random(rng) * 2.0 * pi;
    float u = random(rng);
    float alpha = surface.roughness * surface.roughness;
    float alphaSquared = alpha * alpha;
    float z = specular ? sqrt((1.0 - u) / max(1.0 + (alphaSquared - 1.0) * u, 1e-6)) : sqrt(1.0 - u);
    float r = sqrt(max(0.0, 1.0 - z * z));
    float3 tangent = normalize(cross(abs(n.z) < 0.999 ? float3(0, 0, 1) : float3(1, 0, 0), n));
    float3 sampleVector = r * (cos(phi) * tangent + sin(phi) * cross(n, tangent)) + z * n;
    float3 direction = specular ? reflect(-view, sampleVector) : sampleVector;
    float nl = dot(n, direction);
    probability = 0.0;
    if (nl > 0.0)
    {
        float3 h = normalize(direction + view);
        float specularPdf = ggx(alphaSquared, saturate(dot(n, h))) * saturate(dot(n, h)) /
            max(4.0 * dot(view, h), 1e-6);
        probability = lerp(nl / pi, specularPdf, specularChance);
    }
    return direction;
}

[shader("raygeneration")]
void rayMain()
{
    uint2 pixel = DispatchRaysIndex().xy;
    uint2 extent = DispatchRaysDimensions().xy;
    uint sampleSeed = push.samples;
    uint rng = (pixel.y * extent.x + pixel.x) ^ pcg(sampleSeed);
    float jitterX = random(rng);
    float jitterY = random(rng);
    float2 uv = (float2(pixel) + float2(jitterX, jitterY)) / float2(extent);
    float2 ndc = float2(2.0 * uv.x - 1.0, 1.0 - 2.0 * uv.y);
    float3 nearPoint = unproject(ndc, 1.0);
    float3 farPoint = unproject(ndc, 0.0);
    RayDesc ray = { nearPoint, 0.0, normalize(farPoint - nearPoint), length(farPoint - nearPoint) };
    float3 throughput = float3(1.0);
    float3 radiance = float3(0.0);
    for (uint bounce = 0u; bounce < push.maxBounces; ++bounce)
    {
        HitPayload hit = {};
        hit.material = invalidIndex;
        if (push.instanceCount != 0u && push.tlas != invalidIndex)
            TraceRay(beeAccelerationStructure(push.tlas), RAY_FLAG_CULL_BACK_FACING_TRIANGLES,
                     0xffu, 0u, 0u, 0u, ray, hit);
        if (hit.material == invalidIndex)
        {
            radiance += throughput * push.environment.rgb;
            break;
        }
        Surface surface = loadSurface(push.materials, hit.material, push.samplerIndex, hit.uv);
        float3 position = ray.Origin + ray.Direction * hit.distance;
        float3 view = -ray.Direction;
        radiance += throughput * (surface.emission + directLight(surface, hit, position, view, rng));
        if (bounce + 1u == push.maxBounces)
            break;
        float probability;
        float3 direction = sampleBrdf(surface, hit.normal, view, rng, probability);
        if (probability <= 0.0 || dot(hit.geometry, direction) <= 0.0)
            break;
        throughput *= evaluateBrdf(surface, hit.normal, view, direction) *
                      (saturate(dot(hit.normal, direction)) / probability);
        if (bounce >= 1u)
        {
            float survival = clamp(max(throughput.r, max(throughput.g, throughput.b)), 0.05, 0.95);
            if (random(rng) >= survival)
                break;
            throughput /= survival;
        }
        ray = { position + hit.geometry * rayBias(position), 0.0, direction, 1e30 };
    }
    if (push.samples > 1u)
    {
        float3 previous = beeLoadImage(push.image, pixel).rgb;
        radiance = lerp(previous, radiance, 1.0 / float(push.samples));
    }
    beeStoreImage(push.image, pixel, float4(radiance, 1.0));
}

[shader("miss")]
void missMain(inout HitPayload hit)
{
    hit.material = invalidIndex;
}

[shader("miss")]
void shadowMiss(inout ShadowPayload shadow)
{
    shadow.visible = 1u;
}

uint meshIndex(uint buffer, uint index, bool narrow)
{
    if (!narrow)
        return beeLoadUint(buffer, index * 4u);
    uint both = beeLoadUint(buffer, (index >> 1u) * 4u);
    return (both >> ((index & 1u) * 16u)) & 0xffffu;
}

[shader("closesthit")]
void hitMain(inout HitPayload hit, BuiltInTriangleIntersectionAttributes attributes)
{
    uint offset = InstanceID() * 112u;
    uint mesh = beeLoadUint(push.instances, offset + 96u) * 16u;
    uint vertices = beeLoadUint(push.meshes, mesh);
    uint indices = beeLoadUint(push.meshes, mesh + 4u);
    bool narrow = beeLoadUint(push.meshes, mesh + 8u) != 0u;
    uint first = PrimitiveIndex() * 3u;
    MeshVertex a = loadVertex(vertices, meshIndex(indices, first, narrow));
    MeshVertex b = loadVertex(vertices, meshIndex(indices, first + 1u, narrow));
    MeshVertex c = loadVertex(vertices, meshIndex(indices, first + 2u, narrow));
    float2 uv = attributes.barycentrics;
    float w = 1.0 - uv.x - uv.y;
    float3 localGeometry = cross(b.position - a.position, c.position - a.position);
    float3 localNormal = w * a.normal + uv.x * b.normal + uv.y * c.normal;
    float flip = HitKind() == HIT_KIND_TRIANGLE_FRONT_FACE ? 1.0 : -1.0;
    hit.geometry = worldNormal(push.instances, offset, localGeometry) * flip;
    hit.normal = worldNormal(push.instances, offset, localNormal) * flip;
    if (!(dot(hit.normal, hit.geometry) > 0.0) || dot(hit.normal, WorldRayDirection()) >= 0.0)
        hit.normal = hit.geometry;
    hit.uv = w * a.uv + uv.x * b.uv + uv.y * c.uv;
    hit.material = beeLoadUint(push.instances, offset + 100u);
    hit.distance = RayTCurrent();
}
