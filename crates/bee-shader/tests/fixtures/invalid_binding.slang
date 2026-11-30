[[vk::binding(1, 2)]] RWByteAddressBuffer wrongSet[];

[shader("compute")]
[numthreads(1, 1, 1)]
void wrongBinding()
{
    wrongSet[0].Store(0, 42);
}
