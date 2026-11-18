cbuffer Camera : register(b0)
{
    float4x4 ViewProj;
};

Texture2D Albedo : register(t0);
SamplerState Linear : register(s0);

[numthreads(8, 8, 1)]
void CSMain(uint3 id : SV_DispatchThreadID)
{
    float4 c = Albedo.SampleLevel(Linear, float2(0.5, 0.5), 0);
}
