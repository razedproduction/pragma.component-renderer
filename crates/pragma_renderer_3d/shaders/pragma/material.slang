/// What a material type is made of (DECISIONS.md #100): one function that gives the color of a point.
///
///     import pragma.material;
///
///     struct Flat : IMaterialShader
///     {
///         static float3 shade<let LIGHTS : bool>(ShadingPoint p)
///         {
///             return p.material.base_color.rgb * ambient_radiance(p.normal(), p.pixel);
///         }
///     };
///     #define MATERIAL Flat
///     #include "pragma/material_entries.slang"
///
/// The included file has the entry points. It brings the other modules of the 3D path along.
///
/// Part of the stable interface (docs/shaders.md).
module pragma_material;

__exported import pragma.draw3d;
__exported import pragma.lights;
__exported import pragma.materials;
__exported import pragma.scene3d;
__exported import pragma.shading;
__exported import pragma.view;

#ifndef SHADOWS
#define SHADOWS 0
#endif
#ifndef LAYERS
#define LAYERS 0
#endif

/// A point of an object that is to get a color.
public struct ShadingPoint
{
    /// The built-in values of the material, with its texture.
    public Material material;
    /// Camera-relative.
    public float3 position;
    public float2 uv;
    /// The xy of `SV_Position`.
    public float2 pixel;
    /// For `material_parameters`.
    public ObjectRef object;
    /// How much of the ambient light arrives, by the material's occlusion map: 1 without one. The
    /// ambient functions of `pragma.shading` do not know it: multiply what they give, or pass it to
    /// `far_light`.
    public float occlusion;
    // On the side that is seen: with the normal map, and as it was interpolated.
    internal float3 facing;
    internal float3 mesh_facing;
#if LAYERS
    /// Where highlights are long, if they are: not normalized.
    public float3 along;
#endif

    /// The normal, normalized, with the normal map of a root that defines MATERIAL_MAPS; of a two-sided
    /// type on the side that is seen.
    public float3 normal()
    {
        return normalize(facing);
    }

    /// The normal of the mesh, without a normal map.
    public float3 mesh_normal()
    {
        return normalize(mesh_facing);
    }

    /// The point for the functions of `pragma.lights` and `pragma.shading`.
    public Surface surface()
    {
        Surface s = lit_surface(position, normal(), material);
#if SHADOWS
        s.shadow_normal = mesh_normal();
#endif
#if LAYERS
        s = with_layers(s, layers_of(object, s, along));
#endif
        return s;
    }
};

/// For the entry points: `facing` is the interpolated normal on the side that is seen.
public ShadingPoint shading_point(
    ObjectRef object, float3 position, float3 facing, float2 uv, float2 pixel)
{
    return shading_point_with(
        load_material(object, uv), 1.0, facing, object, position, facing, uv, pixel);
}

/// The same with what maps have changed: the material, the occlusion and the normal `mapped`.
public ShadingPoint shading_point_with(Material material, float occlusion, float3 mapped,
    ObjectRef object, float3 position, float3 facing, float2 uv, float2 pixel)
{
    ShadingPoint p;
    p.material = material;
    p.position = position;
    p.uv = uv;
    p.pixel = pixel;
    p.object = object;
    p.occlusion = occlusion;
    p.facing = mapped;
    p.mesh_facing = facing;
#if LAYERS
    p.along = float3(0.0);
#endif
    return p;
}

#if LAYERS
// The layers of the material of an object, for a surface with the direction `along` in the world.
SurfaceLayers layers_of(ObjectRef object, Surface s, float3 along)
{
    MaterialLayers m = material_layers(object);
    SurfaceLayers layers;
    layers.coat = m.coat;
    layers.coat_roughness = m.coat_roughness;
    layers.sheen = m.sheen;
    layers.sheen_roughness = m.sheen_roughness;
    layers.coat_share = 0.0;
    layers.sheen_share = 0.0;
    layers.below = 1.0;
    float3 t = along - s.normal * dot(along, s.normal);
    float square = dot(t, t);
    // Without coordinates there is no direction.
    layers.anisotropy = square > 1e-12 ? m.anisotropy : 0.0;
    layers.tangent = t * rsqrt(max(square, 1e-12));
    layers.bitangent = cross(s.normal, layers.tangent);
    return layers;
}
#endif

/// A material type's shader.
public interface IMaterialShader
{
    /// The color of the point in nits, in scene units as all light of the modules: multiply a constant
    /// by `view.pre_exposure` (DECISIONS.md #111). The fog comes on top by itself. Of a material that is
    /// `unlit` the color is shown as given, without the tone curve: return `display_referred`.
    ///
    /// `LIGHTS` is false in views that no point or spot light reaches: put the loop over them in
    /// `if (LIGHTS)`, and it is not in the shader of those views.
    static float3 shade<let LIGHTS : bool>(ShadingPoint p);
};
