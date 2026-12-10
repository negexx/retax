// A red triangle in the middle of the picture, with no vertex buffer: the vertex number picks the corner.

float4 vs(uint vertex : SV_VertexID) : SV_Position
{
    static const float2 corners[3] = {
        float2(-0.5, -0.5),
        float2(0.0, 0.5),
        float2(0.5, -0.5),
    };
    return float4(corners[vertex], 0.0, 1.0);
}

float4 ps() : SV_Target
{
    return float4(1.0, 0.0, 0.0, 1.0);
}
