struct Constants
{
    uint4 values[9];
};

[[vk::push_constant]] ConstantBuffer<Constants> constants;
[[vk::binding(0, 0)]] RWByteAddressBuffer buffers[];

[shader("compute")]
[numthreads(1, 1, 1)]
void oversized()
{
    buffers[0].Store(0, constants.values[8].x);
}
