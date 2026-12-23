// The extension's own module, for its shaders to share.
module game_rim;

/// 0 where the surface faces the camera, 1 at its silhouette. `relative` is camera-relative.
public float rim(float3 relative, float3 normal)
{
    float facing = abs(dot(normalize(normal), normalize(relative)));
    return pow(1.0 - facing, 2.0);
}
