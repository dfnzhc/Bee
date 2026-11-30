struct Constants
{
    uint index;
    uint value;
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;
[[vk::binding(0, 0)]] RWByteAddressBuffer buffers[];

[shader("compute")]
[numthreads(1, 1, 1)]
void writeValue()
{
    buffers[NonUniformResourceIndex(constants.index)].Store(0, constants.value);
}
