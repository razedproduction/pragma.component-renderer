//! Materials with several textures (DECISIONS.md #115 to #121): normals against known values, packed
//! channels against plain numbers, textures that are missing, wrong or replaced, and highlights in the
//! distance. On every GPU adapter there is, and on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

#[path = "../../pragma_renderer_core/tests/support/gpu.rs"]
mod gpu;

use pragma_renderer::core::{
    DeviceRequirements, FrameInput, FrameRecorder, FrameReport, ImageData, ImageFormat,
    LargeTransform, LinearRgba, MaterialDesc, MeshData, MeshId, RenderError, RenderFeature,
    RenderTarget, RenderWarning, Renderer, RendererDescriptor, SceneCommands, SpatialFrame,
    SurfaceDesc, SurfaceId, TextureFilter, TextureId, TextureSampler, TextureWrap, Tonemapping,
    ViewIndex,
};
use pragma_renderer::d3::{
    Background, Camera, DebugView, DirectionalLight, Environment, Exposure, Light, MeshInstance,
    PointLight, Projection, Scene3d, Scene3dCommands, Sky,
};
use pragma_renderer::pragma_math::{Affine3, DQuat, DVec3, Quat, Vec2, Vec3};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::pragma_core::tasks::{AsyncConfig, Executor};
use pragma_renderer::pragma_rhi::{
    self as rhi, Adapter, Backend, Instance, InstanceDescriptor, Limits,
};

fn adapters() -> Vec<Adapter> {
    let mut adapters = gpu::gpu_adapters();
    adapters.extend(Instance::new(&InstanceDescriptor::null()).adapters());
    adapters
}

fn draws(adapter: &Adapter) -> bool {
    adapter.info().backend != Backend::Null
}

struct Stage {
    renderer: Renderer,
    surface: SurfaceId,
    size: usize,
    pool: ThreadPool,
    input: FrameInput,
}

impl Stage {
    fn new(adapter: &Adapter, size: u32) -> Self {
        Self::with(adapter, size, 2, None)
    }

    fn with(adapter: &Adapter, size: u32, workers: usize, limits: Option<Limits>) -> Self {
        let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
        let desc = RendererDescriptor {
            required_limits: limits,
            ..RendererDescriptor::default()
        };
        let mut renderer = Renderer::new(adapter, &desc, features).unwrap();
        let surface = renderer
            .add_offscreen_surface(&SurfaceDesc {
                width: size,
                height: size,
                ..SurfaceDesc::default()
            })
            .unwrap();
        Self {
            renderer,
            surface,
            size: size as usize,
            pool: ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
        }
    }

    fn apply<T>(&mut self, fill: impl FnOnce(&mut SceneCommands) -> T) -> T {
        let mut commands = self.renderer.commands();
        let out = fill(&mut commands);
        self.renderer.apply(commands).unwrap();
        out
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        assert!(report.presented() && report.quarantined.is_empty());
        report
    }

    /// The scene color in display values, as rows of pixels.
    fn shot(&mut self) -> Vec<Vec3> {
        self.renderer.capture(ViewIndex(0)).unwrap();
        for _ in 0..8 {
            self.frame();
            if let Some(image) = self.renderer.poll_capture() {
                let texel = |t: &[u8]| Vec3::from([0, 2, 4].map(|at| half([t[at], t[at + 1]])));
                return image.unwrap().pixels.chunks(8).map(texel).collect();
            }
        }
        panic!("no image");
    }

    /// One pixel of [`shot`](Self::shot), counted from the middle.
    fn pixel(&mut self, x: i32, y: i32) -> Vec3 {
        let at = |v: i32| (self.size as i32 / 2 + v) as usize;
        let index = at(y) * self.size + at(x);
        self.shot()[index]
    }

    /// Looks along -z from 4 above the origin of z, and shows nits as they are.
    fn camera(&self) -> Camera {
        Camera {
            position: DVec3::Z * 4.0,
            projection: Projection::Orthographic {
                height: 2.0,
                near: 0.1,
                far: 100.0,
            },
            exposure: Exposure::Linear(1.0),
            background: Background::Color(LinearRgba::BLACK),
            tonemapping: Tonemapping::None,
            ..Camera::new(RenderTarget::Surface(self.surface))
        }
    }

    fn normals(&self) -> Camera {
        Camera {
            debug_view: DebugView::Normals,
            ..self.camera()
        }
    }
}

fn half(bits: [u8; 2]) -> f32 {
    let bits = u32::from(u16::from_le_bytes(bits));
    let (sign, exponent, mantissa) = (bits >> 15, bits >> 10 & 31, bits & 1023);
    assert!(exponent < 31, "not finite");
    let value = match exponent {
        0 => mantissa as f32 / 1024.0 / 16384.0,
        _ => (1.0 + mantissa as f32 / 1024.0) * 2f32.powi(exponent as i32 - 15),
    };
    if sign == 0 { value } else { -value }
}

fn texel(c: &mut SceneCommands, format: ImageFormat, bytes: &[u8]) -> TextureId {
    c.add_texture(ImageData::new(format, 1, 1, bytes.to_vec()).unwrap())
}

fn gray(value: f32) -> LinearRgba {
    LinearRgba::rgb(value, value, value)
}

fn even(nits: f32) -> Environment {
    Environment {
        sky: Sky {
            zenith: gray(nits),
            horizon: gray(nits),
            ground: gray(nits),
        },
        ..Environment::default()
    }
}

/// A normal that points to the right and a little down in the image, z included.
const TILTED: [u8; 4] = [200, 90, 225, 255];

fn decode(texel: [u8; 4]) -> Vec3 {
    let part = |c: usize| f32::from(texel[c]) / 255.0 * 2.0 - 1.0;
    Vec3::new(part(0), part(1), part(2))
}

/// A quad that leans and has coordinates which are not square to each other.
struct Quad {
    mesh: MeshData,
    normal: Vec3,
    tangent: Vec3,
    /// 1, or -1 if the coordinates are mirrored.
    side: f32,
}

fn quad(mirrored: bool) -> Quad {
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let place = |(x, y): (f32, f32)| Vec3::new(x, y, 0.5 * x + 0.2 * y);
    let side = if mirrored { -1.0 } else { 1.0 };
    // v goes down, as in an image.
    let uv = |(x, y): (f32, f32)| Vec2::new(side * (1.3 * x + 0.2 * y), 0.1 * x - y);
    let normal = Vec3::new(-0.5, -0.2, 1.0).normalize_or(Vec3::Z);
    // Where v stays the same, u grows along (1, 0.1).
    let tangent = (place((1.0, 0.1)) * side).normalize_or(Vec3::Z);
    let mesh = MeshData::new(corners.map(place).into(), vec![0, 1, 2, 0, 2, 3])
        .unwrap()
        .with_normals(vec![normal; 4])
        .unwrap()
        .with_uvs(corners.map(uv).into())
        .unwrap();
    Quad {
        mesh,
        normal,
        tangent,
        side,
    }
}

impl Quad {
    /// The normal of `map` in the mesh.
    fn bumped(&self, map: Vec3) -> Vec3 {
        let up = self.normal.cross(self.tangent) * self.side;
        self.tangent * map.x + up * map.y + self.normal * map.z
    }

    fn mesh(&self, tangents: bool, wide: bool) -> MeshData {
        let mut mesh = self.mesh.clone();
        if wide {
            mesh = mesh.with_tolerances(0.0, 0.0);
        }
        if tangents {
            let [x, y, z] = self.tangent.to_array();
            mesh = mesh.with_tangents(vec![[x, y, z, self.side]; 4]).unwrap();
        }
        mesh
    }
}

fn close(what: &str, shown: Vec3, expected: Vec3) {
    let normal = shown * 2.0 - 1.0;
    let off = normal.distance(expected.normalize_or(Vec3::Z));
    assert!(
        off < 0.006,
        "{what}: {normal:?}, not {:?}",
        expected.normalize_or(Vec3::Z)
    );
}

/// The normal of a map on a plane that leans, for coordinates that are oblique or mirrored, tangents of
/// the mesh or none, every vertex layout, and objects that are turned, stretched, mirrored and in a
/// spatial frame.
#[test]
fn normals_of_a_plane_are_the_known_ones() {
    let turn = Quat::from_rotation_z(0.6) * Quat::from_rotation_x(0.4);
    let places = [
        (Quat::IDENTITY, Vec3::ONE, DQuat::IDENTITY),
        (turn, Vec3::new(1.0, 2.0, 0.5), DQuat::IDENTITY),
        (turn, Vec3::new(1.5, 1.0, 1.0), DQuat::from_rotation_y(0.3)),
    ];
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let mut stage = Stage::new(adapter, 32);
        let look = stage.normals();
        let (material, frame) = stage.apply(|c| {
            let map = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
            let _ = c.spawn_camera(look);
            let material = c.add_material(MaterialDesc {
                normal_texture: Some(map),
                ..MaterialDesc::default()
            });
            let still = SpatialFrame::new(DVec3::ZERO, DQuat::IDENTITY);
            (material, c.add_spatial_frame(still))
        });
        for (mirrored, tangents, wide) in [
            (false, false, false),
            (false, true, false),
            (true, false, true),
            (true, true, true),
        ] {
            let quad = quad(mirrored);
            let mesh = stage.apply(|c| c.add_mesh(quad.mesh(tangents, wide)));
            for (n, &(rotation, scale, turned)) in places.iter().enumerate() {
                let place = LargeTransform::new(DVec3::ZERO, rotation, scale);
                let id = stage.apply(|c| {
                    c.update_spatial_frame(frame, SpatialFrame::new(DVec3::ZERO, turned));
                    c.spawn_mesh(MeshInstance::new(mesh, material, place).in_frame(frame))
                });
                // The inverse transpose of the linear map.
                let normal = |m: Vec3| turned.as_quat() * (rotation * (m / scale));
                let what = format!("mirrored {mirrored}, tangents {tangents}, place {n}");
                close(
                    &what,
                    stage.pixel(2, 3),
                    normal(quad.bumped(decode(TILTED))),
                );
                stage.apply(|c| c.despawn_mesh(id));
            }
        }
    }
}

/// Joints turn the map with the surface, whichever way the tangents come from.
#[test]
fn normals_of_a_skinned_mesh_follow_its_joints() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let mut stage = Stage::new(adapter, 32);
        let look = stage.normals();
        let quad = quad(true);
        let bend = Quat::from_rotation_z(1.1) * Quat::from_rotation_y(-0.3);
        for (tangents, wide, stretch) in [
            (false, false, Vec3::ONE),
            (false, true, Vec3::splat(1.5)),
            (true, false, Vec3::ONE),
            (true, true, Vec3::new(1.0, 1.7, 0.6)),
        ] {
            let ids = stage.apply(|c| {
                let map = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
                let camera = c.spawn_camera(look);
                let material = c.add_material(MaterialDesc {
                    normal_texture: Some(map),
                    ..MaterialDesc::default()
                });
                let mesh = quad.mesh(tangents, wide);
                let joints = vec![[0, 1, 0, 0]; 4];
                let mesh = mesh
                    .with_skin(joints, vec![[0.5, 0.5, 0.0, 0.0]; 4])
                    .unwrap();
                let mesh = c.add_mesh(mesh);
                let id = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
                let joint = Affine3::from_scale_rotation_translation(stretch, bend, Vec3::ZERO);
                c.set_joint_palette(id, &[joint, joint]).unwrap();
                (camera, id)
            });
            let expected = bend * (quad.bumped(decode(TILTED)) / stretch);
            let what = format!("tangents {tangents}, wide {wide}");
            close(&what, stage.pixel(1, 2), expected);
            stage.apply(|c| {
                c.despawn_camera(ids.0);
                c.despawn_mesh(ids.1);
            });
        }
    }
}

/// At a seam where the coordinates turn back, the bump goes on to the same side of the image, so its
/// normals are mirrored. Without coordinates the normal is that of the mesh.
#[test]
fn a_mirrored_seam_mirrors_the_normals() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        for tangents in [false, true] {
            let mut stage = Stage::new(adapter, 32);
            let look = stage.normals();
            // Two squares with two vertices each at the seam.
            let mut mesh = MeshData::new(
                [-1.0f32, 0.0, 0.0, 1.0]
                    .iter()
                    .flat_map(|&x| [Vec3::new(x, -1.0, 0.0), Vec3::new(x, 1.0, 0.0)])
                    .collect(),
                vec![0, 2, 3, 0, 3, 1, 4, 6, 7, 4, 7, 5],
            )
            .unwrap()
            .with_normals(vec![Vec3::Z; 8])
            .unwrap()
            .with_uvs(
                [1.0f32, 0.0, 0.0, 1.0]
                    .iter()
                    .flat_map(|&u| [Vec2::new(u, 1.0), Vec2::new(u, 0.0)])
                    .collect(),
            )
            .unwrap();
            if tangents {
                let of = |x: f32| [[x, 0.0, 0.0, x]; 4];
                mesh = mesh.with_tangents([of(-1.0), of(1.0)].concat()).unwrap();
            }
            stage.apply(|c| {
                let map = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
                let _ = c.spawn_camera(look);
                let material = c.add_material(MaterialDesc {
                    normal_texture: Some(map),
                    ..MaterialDesc::default()
                });
                let mesh = c.add_mesh(mesh);
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
            });
            let map = decode(TILTED);
            let shot = stage.shot();
            // Right up to the seam, which is between two pixels.
            for (x, side) in [(4, -1.0), (15, -1.0), (16, 1.0), (28, 1.0)] {
                let what = format!("tangents {tangents}, x {x}");
                close(
                    &what,
                    shot[16 * 32 + x],
                    Vec3::new(map.x * side, map.y, map.z),
                );
            }
        }
        let mut stage = Stage::new(adapter, 32);
        let look = stage.normals();
        stage.apply(|c| {
            let map = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
            let _ = c.spawn_camera(look);
            let material = c.add_material(MaterialDesc {
                normal_texture: Some(map),
                ..MaterialDesc::default()
            });
            let mesh = MeshData::cuboid(Vec3::ONE).unwrap();
            let count = mesh.positions().len();
            let mesh = c.add_mesh(mesh.with_uvs(vec![Vec2::ZERO; count]).unwrap());
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
        });
        close("no coordinates", stage.pixel(0, 0), Vec3::Z);
    }
}

/// A sphere with its exact tangents.
fn sphere(rows: usize, tangents: bool) -> MeshData {
    let columns = rows * 2;
    let (mut positions, mut uvs, mut along, mut indices) = (vec![], vec![], vec![], vec![]);
    for row in 0..=rows {
        for column in 0..=columns {
            let (u, v) = (column as f32 / columns as f32, row as f32 / rows as f32);
            let (around, down) = (u * std::f32::consts::TAU, v * std::f32::consts::PI);
            positions.push(Vec3::new(
                around.sin() * down.sin(),
                down.cos(),
                around.cos() * down.sin(),
            ));
            uvs.push(Vec2::new(u, v));
            along.push([around.cos(), 0.0, -around.sin(), 1.0]);
            if row < rows && column < columns {
                let at = (row * (columns + 1) + column) as u32;
                let below = at + columns as u32 + 1;
                indices.extend([at, below, below + 1, at, below + 1, at + 1]);
            }
        }
    }
    let mesh = MeshData::new(positions.clone(), indices)
        .unwrap()
        .with_normals(positions)
        .unwrap()
        .with_uvs(uvs)
        .unwrap();
    if tangents {
        mesh.with_tangents(along).unwrap()
    } else {
        mesh
    }
}

/// What the two ways to a tangent give on a curved surface, against the exact normal of each pixel.
#[test]
fn both_ways_to_a_tangent_agree_on_a_sphere() {
    let map = decode(TILTED);
    for adapter in adapters().iter().filter(|a| draws(a)) {
        for (rows, limits) in [(48, [0.01, 0.03]), (8, [0.05, 0.17])] {
            for (tangents, limit) in [true, false].into_iter().zip(limits) {
                let mut stage = Stage::new(adapter, 128);
                let look = stage.normals();
                stage.apply(|c| {
                    let texture = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
                    let _ = c.spawn_camera(look);
                    let material = c.add_material(MaterialDesc {
                        normal_texture: Some(texture),
                        ..MaterialDesc::default()
                    });
                    let mesh = c.add_mesh(sphere(rows, tangents));
                    let place = LargeTransform::from_translation(DVec3::ZERO);
                    let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
                });
                let shot = stage.shot();
                let (mut sum, mut worst, mut count) = (0.0f32, 0.0f32, 0.0f32);
                for y in 0..128 {
                    for x in 0..128 {
                        let (px, py) = ((x as f32 - 63.5) / 64.0, (63.5 - y as f32) / 64.0);
                        let square = px * px + py * py;
                        // Not at the edge, where the triangles leave the sphere, nor at the poles.
                        if square > 0.7 {
                            continue;
                        }
                        let n = Vec3::new(px, py, (1.0 - square).sqrt());
                        let t = Vec3::Y.cross(n).normalize_or(Vec3::Z);
                        let exact = t * map.x + n.cross(t) * map.y + n * map.z;
                        let normal = shot[y * 128 + x] * 2.0 - 1.0;
                        let off = normal
                            .normalize_or(Vec3::Z)
                            .distance(exact.normalize_or(Vec3::Z));
                        sum += off;
                        worst = worst.max(off);
                        count += 1.0;
                    }
                }
                let mean = sum / count;
                println!(
                    "{rows} rows, tangents {tangents}: {:.2} degrees in the mean, {:.2} at most",
                    mean.to_degrees(),
                    worst.to_degrees()
                );
                assert!(mean < limit, "{rows} rows, tangents {tangents}: {mean}");
            }
        }
    }
}

/// A square that faces the camera.
fn face(c: &mut SceneCommands) -> MeshId {
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    let mesh = MeshData::new(
        corners.map(|(x, y)| Vec3::new(x, y, 0.0)).into(),
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
    .with_normals(vec![Vec3::Z; 4])
    .unwrap()
    .with_uvs(
        corners
            .map(|(x, y)| Vec2::new(x * 0.5 + 0.5, 0.5 - y * 0.5))
            .into(),
    )
    .unwrap();
    c.add_mesh(mesh)
}

/// The Sun or the sky on the [`face`] with a material: the light in the middle.
fn lit(
    adapter: &Adapter,
    sun: bool,
    sky: f32,
    desc: impl Fn(&mut SceneCommands) -> MaterialDesc,
) -> Vec3 {
    let mut stage = Stage::new(adapter, 32);
    let look = stage.camera();
    stage.apply(|c| {
        let desc = desc(c);
        let material = c.add_material(desc);
        let mesh = face(c);
        let _ = c.spawn_camera(look);
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
        c.set_environment(even(sky));
        if sun {
            let _ = c.spawn_light(Light::Directional(DirectionalLight {
                direction: Vec3::new(-0.3, -0.2, -1.0),
                illuminance: 10.0,
                ..DirectionalLight::default()
            }));
        }
    });
    let report = stage.frame();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    stage.pixel(0, 0)
}

fn same(what: &str, a: Vec3, b: Vec3) {
    assert!(a.max_element() > 0.0, "{what}: black");
    let off = (a - b).abs().max_element() / b.max_element();
    assert!(off < 0.004, "{what}: {a:?}, not {b:?}");
}

/// Each channel does what the number does that it multiplies, and nothing else.
#[test]
fn packed_channels_are_those_of_gltf() {
    let part = |byte: u8| f32::from(byte) / 255.0;
    let base = MaterialDesc {
        base_color: LinearRgba::rgb(0.8, 0.5, 0.3),
        metallic: 0.9,
        roughness: 0.8,
        ..MaterialDesc::default()
    };
    // Occlusion, roughness, metallic.
    let packed = [100, 128, 64, 255];
    let plain = MaterialDesc {
        roughness: 0.8 * part(128),
        metallic: 0.9 * part(64),
        ..base
    };
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let with = |slots: fn(&mut MaterialDesc, TextureId)| {
            move |c: &mut SceneCommands| {
                let texture = texel(c, ImageFormat::Rgba8Unorm, &[100, 128, 64, 255]);
                let mut desc = base;
                slots(&mut desc, texture);
                desc
            }
        };
        let rough = with(|d, t| d.metallic_roughness_texture = Some(t));
        for (sun, sky) in [(true, 0.0), (false, 2.0)] {
            let numbers = lit(adapter, sun, sky, |_| plain);
            same("roughness", lit(adapter, sun, sky, rough), numbers);
        }
        // Occlusion is for the sky only, alone or together with the others.
        let half = 1.0 + 0.5 * (part(packed[0]) - 1.0);
        let shared = with(|d, t| {
            d.metallic_roughness_texture = Some(t);
            d.occlusion_texture = Some(t);
            d.occlusion_strength = 0.5;
        });
        let alone = with(|d, t| {
            d.occlusion_texture = Some(t);
            d.occlusion_strength = 0.5;
        });
        for (what, of, numbers) in [
            ("shared", &shared as &dyn Fn(&mut SceneCommands) -> _, plain),
            ("alone", &alone, base),
        ] {
            let sky = lit(adapter, false, 2.0, |_| numbers);
            same(what, lit(adapter, false, 2.0, of), sky * half);
            let sun = lit(adapter, true, 0.0, |_| numbers);
            same(what, lit(adapter, true, 0.0, of), sun);
        }
        // Emission: a color in sRGB times nits, and none without nits.
        let glow = |texture: bool, nits: f32| {
            lit(adapter, false, 0.001, move |c| MaterialDesc {
                emissive: if texture {
                    gray(nits)
                } else {
                    LinearRgba::rgb(nits * 0.502_886, 0.0, nits)
                },
                emissive_texture: texture
                    .then(|| texel(c, ImageFormat::Rgba8UnormSrgb, &[188, 0, 255, 255])),
                ..base
            })
        };
        same("emission", glow(true, 50.0), glow(false, 50.0));
        same("no emission", glow(true, 0.0), glow(false, 0.0));
        // Unlit shows the base color, whatever the maps.
        let unlit = |maps: bool| {
            lit(adapter, true, 1.0, move |c| MaterialDesc {
                unlit: true,
                normal_texture: maps.then(|| texel(c, ImageFormat::Rgba8Unorm, &TILTED)),
                ..base
            })
        };
        assert_eq!(unlit(true), unlit(false));
    }
}

/// Two channels give the normal of four, a scale of 0 a flat one, and a flat map the light of none.
#[test]
fn normal_maps_of_two_channels_are_enough() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let shown = |format, bytes: &'static [u8], normal_scale| {
            lit(adapter, true, 1.0, move |c| MaterialDesc {
                normal_texture: Some(texel(c, format, bytes)),
                normal_scale,
                roughness: 0.4,
                ..MaterialDesc::default()
            })
        };
        let flat = |_: &mut SceneCommands| MaterialDesc {
            roughness: 0.4,
            ..MaterialDesc::default()
        };
        let whole = shown(ImageFormat::Rgba8Unorm, &TILTED, 1.0);
        same("two", shown(ImageFormat::Rg8Unorm, &[200, 90], 1.0), whole);
        let none = lit(adapter, true, 1.0, flat);
        assert!((whole - none).abs().max_element() > 0.1 * none.max_element());
        same("scale", shown(ImageFormat::Rg8Unorm, &[200, 90], 0.0), none);
        // 128 is 0.004 off: the light may be as well.
        let level = shown(ImageFormat::Rgba8Unorm, &[128, 128, 255, 255], 1.0);
        assert!((level - none).abs().max_element() < 0.02 * none.max_element());
    }
}

/// What a sampler says is what the texture shows outside of its middle.
#[test]
fn a_material_has_its_own_sampler() {
    let red_green = || {
        ImageData::new(
            ImageFormat::Rgba8Unorm,
            2,
            1,
            vec![255, 0, 0, 255, 0, 255, 0, 255],
        )
        .unwrap()
    };
    for adapter in adapters().iter().filter(|a| draws(a)) {
        for (wrap_u, right) in [
            (TextureWrap::Repeat, [true, false]),
            (TextureWrap::Mirror, [false, true]),
            (TextureWrap::Clamp, [false, false]),
        ] {
            for maps in [false, true] {
                let mut stage = Stage::new(adapter, 32);
                let look = stage.camera();
                stage.apply(|c| {
                    let texture = c.add_texture(red_green());
                    let desc = MaterialDesc {
                        base_color: LinearRgba::WHITE,
                        base_color_texture: Some(texture),
                        occlusion_texture: maps.then_some(texture),
                        occlusion_strength: 0.0,
                        sampler: TextureSampler {
                            wrap_u,
                            filter: TextureFilter::Nearest,
                            ..TextureSampler::default()
                        },
                        ..MaterialDesc::default()
                    };
                    let material = c.add_material(desc);
                    // Twice the texture: u from 0 to 2.
                    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
                    let mesh = MeshData::new(
                        corners.map(|(x, y)| Vec3::new(x, y, 0.0)).into(),
                        vec![0, 1, 2, 0, 2, 3],
                    )
                    .unwrap()
                    .with_uvs(corners.map(|(x, _)| Vec2::new(x + 1.0, 0.5)).into())
                    .unwrap();
                    let mesh = c.add_mesh(mesh);
                    let _ = c.spawn_camera(look);
                    let _ =
                        c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
                    c.set_environment(even(1.0));
                });
                let shot = stage.shot();
                let red = |x: usize| {
                    let p = shot[16 * 32 + x];
                    assert!((p.x > 0.1) != (p.y > 0.1), "{p:?}");
                    p.x > 0.1
                };
                let shown = [4, 12, 20, 28].map(red);
                assert_eq!(shown, [true, false, right[0], right[1]], "{wrap_u:?}");
            }
        }
    }
}

fn skipped(report: &FrameReport) -> Vec<(&'static str, u32)> {
    let of = |w: &RenderWarning| match w {
        RenderWarning::ContentSkipped { kind, count, .. } => Some((*kind, *count)),
        _ => None,
    };
    report.warnings.iter().filter_map(of).collect()
}

/// Maps that are wrong or gone are neutral and named in every frame, and one that comes back or is
/// replaced shows at once, without a change of any object.
#[test]
fn bad_maps_are_neutral_and_new_ones_show_at_once() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 32);
        let look = stage.camera();
        let base = MaterialDesc {
            roughness: 0.4,
            emissive: gray(5.0),
            ..MaterialDesc::default()
        };
        let (material, srgb, single, signed) = stage.apply(|c| {
            let _ = c.spawn_camera(look);
            c.set_environment(even(2.0));
            let mesh = face(c);
            let material = c.add_material(base);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
            let block = ImageData::new(ImageFormat::Bc5RgSnorm, 4, 4, vec![9; 16]).unwrap();
            (
                material,
                texel(c, ImageFormat::Rgba8UnormSrgb, &[9; 4]),
                texel(c, ImageFormat::R8Unorm, &[9]),
                c.add_texture(block),
            )
        });
        let plain = stage.shot();
        for (desc, name) in [
            (
                MaterialDesc {
                    normal_texture: Some(srgb),
                    ..base
                },
                "normal map",
            ),
            (
                MaterialDesc {
                    normal_texture: Some(single),
                    ..base
                },
                "normal map",
            ),
            (
                MaterialDesc {
                    normal_texture: Some(signed),
                    ..base
                },
                "normal map",
            ),
            (
                MaterialDesc {
                    metallic_roughness_texture: Some(single),
                    ..base
                },
                "metallic and roughness map",
            ),
            (
                MaterialDesc {
                    occlusion_texture: Some(srgb),
                    ..base
                },
                "occlusion map",
            ),
        ] {
            stage.apply(|c| c.replace_material(material, desc));
            for _ in 0..2 {
                assert_eq!(skipped(&stage.frame()), [(name, 1)]);
            }
            let shown = stage.shot();
            if draws(&adapter) {
                // The neutral normal of 8 bits is off by 0.004.
                same(name, shown[16 * 32 + 16], plain[16 * 32 + 16]);
            }
        }
        // One that works, is replaced, removed, and takes its last user along.
        let map = stage.apply(|c| {
            let map = texel(c, ImageFormat::Rgba8Unorm, &[255, 255, 0, 255]);
            c.replace_material(
                material,
                MaterialDesc {
                    metallic_roughness_texture: Some(map),
                    emissive_texture: Some(map),
                    ..base
                },
            );
            map
        });
        assert!(stage.frame().warnings.is_empty());
        let first = stage.shot();
        let still = stage.frame().counters;
        stage.apply(|c| {
            let other = ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![0, 9, 255, 255]);
            c.replace_texture(map, other.unwrap());
        });
        let report = stage.frame();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.counters.pipeline_compiles, 0);
        let second = stage.shot();
        // Four bytes of a texture and what every frame uploads: no object and no material.
        let more = report.counters.upload_bytes - still.upload_bytes;
        assert!(more <= 4, "{more} bytes");
        if draws(&adapter) {
            let (a, b) = (first[16 * 32 + 16], second[16 * 32 + 16]);
            assert!(a.x > 4.9 && b.x < 4.9, "{a:?} {b:?}");
        }
        stage.apply(|c| c.remove_texture(map));
        let mut names = skipped(&stage.frame());
        names.sort_unstable();
        assert_eq!(
            names,
            [("emission map", 1), ("metallic and roughness map", 1)]
        );
        stage.apply(|c| c.replace_material(material, base));
        assert!(stage.frame().warnings.is_empty());
        assert_eq!(stage.shot(), plain);
    }
}

/// Maps that a worker still makes change nothing and are no fault, and show when they come. One that
/// fails is named.
#[test]
fn maps_that_load_are_neutral() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 32);
        let look = stage.camera();
        let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
        let (send, wait) = std::sync::mpsc::channel::<bool>();
        let base = MaterialDesc {
            roughness: 0.4,
            ..MaterialDesc::default()
        };
        let material = stage.apply(|c| {
            let _ = c.spawn_camera(look);
            c.set_environment(even(2.0));
            let mesh = face(c);
            let material = c.add_material(base);
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
            material
        });
        let plain = stage.pixel(0, 0);
        let mut commands = stage.renderer.commands();
        let map = commands.add_texture_async(&executor, move || {
            if wait.recv() == Ok(true) {
                ImageData::new(ImageFormat::Rgba8Unorm, 1, 1, vec![0, 255, 255, 255])
                    .map_err(RenderError::from)
            } else {
                Err(RenderError::invalid("test", "no image"))
            }
        });
        commands.replace_material(
            material,
            MaterialDesc {
                occlusion_texture: Some(map),
                ..base
            },
        );
        stage.renderer.apply(commands).unwrap();
        assert!(stage.frame().warnings.is_empty());
        assert_eq!(stage.pixel(0, 0), plain);
        send.send(draws(&adapter)).unwrap();
        let start = std::time::Instant::now();
        loop {
            assert!(start.elapsed().as_secs() < 60);
            let ready = stage.renderer.ready_assets();
            stage.input = stage.input.with_ready_assets(ready);
            let names = skipped(&stage.frame());
            if draws(&adapter) {
                assert!(names.is_empty(), "{names:?}");
                if stage.pixel(0, 0) == Vec3::ZERO {
                    break;
                }
            } else if names == [("occlusion map", 1)] {
                break;
            }
        }
    }
}

/// Scenes without maps compile nothing; with one, the pipelines of its vertex layout come in the frame
/// that shows it, or before it with a prewarm.
#[test]
fn pipelines_are_made_for_what_is_drawn() {
    for adapter in adapters() {
        let mut stage = Stage::new(&adapter, 32);
        let look = stage.camera();
        let spawn = |c: &mut SceneCommands, mapped: bool, wide: bool| {
            let map = texel(c, ImageFormat::Rgba8Unorm, &TILTED);
            let material = c.add_material(MaterialDesc {
                normal_texture: mapped.then_some(map),
                ..MaterialDesc::default()
            });
            let mesh = c.add_mesh(quad(false).mesh(false, wide));
            let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
        };
        stage.apply(|c| {
            let _ = c.spawn_camera(look);
            spawn(c, false, false);
            spawn(c, false, true);
        });
        assert_eq!(stage.frame().counters.pipeline_compiles, 0);
        stage.apply(|c| spawn(c, true, false));
        let first = stage.frame().counters;
        assert_eq!((first.pipeline_compiles, first.pipeline_fallbacks), (8, 0));
        assert_eq!(stage.frame().counters.pipeline_compiles, 0);
        // The rest on a loading screen.
        let keys: Vec<_> = stage.renderer.pipeline_keys().collect();
        let executor = Executor::new(&stage.pool, AsyncConfig::default()).unwrap();
        stage.renderer.prewarm(&keys, &executor).unwrap();
        while stage.renderer.prewarm_progress(&keys).pending > 0 {
            stage.frame();
            std::thread::yield_now();
        }
        stage.apply(|c| spawn(c, true, true));
        let second = stage.frame().counters;
        assert_eq!(
            (second.pipeline_compiles, second.pipeline_fallbacks),
            (0, 0)
        );
    }
}

/// Rough and smooth bumps, one after the other: the normal map of a surface that sparkles.
fn bumps(format: ImageFormat) -> ImageData {
    let mut state = 11u32;
    let mut next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as f32 / 255.0 - 0.5
    };
    // Slopes in the shape of a bell, as those of most surfaces and of the light model.
    let mut slope = || (next() + next() + next() + next()) * 0.5;
    let mut bytes = Vec::new();
    for _ in 0..256 * 256 {
        let n = Vec3::new(slope(), slope(), 1.0).normalize_or(Vec3::Z) * 0.5 + 0.5;
        let n = n.to_array().map(|v| (v * 255.0).round() as u8);
        match format {
            ImageFormat::Rg8Unorm => bytes.extend_from_slice(&n[..2]),
            _ => bytes.extend([n[0], n[1], n[2], 255]),
        }
    }
    ImageData::new(format, 256, 256, bytes).unwrap()
}

/// Far away, a bumpy metal has the light that all its bumps have together: next to a picture with 64
/// samples in each pixel. Without the length of the mean normal it would be a mirror there.
#[test]
fn far_away_bumps_become_roughness() {
    for adapter in adapters().iter().filter(|a| draws(a)) {
        let view = |size: u32, format| {
            let mut stage = Stage::new(adapter, size);
            let look = stage.camera();
            stage.apply(|c| {
                let map = c.add_texture(bumps(format));
                let material = c.add_material(MaterialDesc {
                    base_color: gray(0.9),
                    metallic: 1.0,
                    roughness: 0.25,
                    normal_texture: Some(map),
                    ..MaterialDesc::default()
                });
                let mesh = face(c);
                let _ = c.spawn_camera(look);
                let _ = c.spawn_mesh(MeshInstance::new(mesh, material, LargeTransform::IDENTITY));
                c.set_environment(even(0.0));
                let _ = c.spawn_light(Light::Point(PointLight {
                    position: DVec3::new(0.3, 0.2, 1.5),
                    lumens: 1000.0,
                    ..PointLight::default()
                }));
            });
            stage.shot().iter().map(|p| p.x).collect::<Vec<_>>()
        };
        let fine = view(256, ImageFormat::Rgba8Unorm);
        // Means over eight by eight parts of the picture: sixty-four bumps in a pixel are too few to say
        // what each pixel should be.
        let means = |picture: &[f32]| {
            let side = picture.len().isqrt();
            let mut sums = [0.0f32; 64];
            for (i, light) in picture.iter().enumerate() {
                sums[i / side * 8 / side * 8 + i % side * 8 / side] += light;
            }
            sums.map(|sum| sum * 64.0 / picture.len() as f32)
        };
        let exact = means(&fine);
        let error = |format| {
            let each = means(&view(32, format)).into_iter().zip(exact);
            each.map(|(a, b)| (a - b).abs()).sum::<f32>() / exact.iter().sum::<f32>()
        };
        let (with, without) = (error(ImageFormat::Rgba8Unorm), error(ImageFormat::Rg8Unorm));
        println!("off by {with:.3} of the light with the length, {without:.3} without");
        assert!(with < 0.25 && with < without * 0.5, "{with} {without}");
    }
}

/// Models with every map, by the Sun and lamps, and one that is replaced as they turn.
fn scenery(c: &mut SceneCommands) -> TextureId {
    let map = c.add_texture(bumps(ImageFormat::Rgba8Unorm));
    let packed = texel(c, ImageFormat::Rgba8Unorm, &[90, 160, 200, 255]);
    for i in 0..9u8 {
        let has = |n: u8, texture| (i / n).is_multiple_of(2).then_some(texture);
        let mesh = c.add_mesh(sphere(12, i.is_multiple_of(3)));
        let material = c.add_material(MaterialDesc {
            normal_texture: has(1, map),
            metallic_roughness_texture: has(2, packed),
            occlusion_texture: has(4, packed),
            emissive_texture: has(3, packed),
            emissive: gray(f32::from(i) * 0.1),
            sampler: TextureSampler {
                anisotropy: i,
                ..TextureSampler::default()
            },
            ..MaterialDesc::default()
        });
        let at = DVec3::new(f64::from(i % 3) - 1.0, f64::from(i / 3) - 1.0, 0.0) * 0.6;
        let place = LargeTransform::new(at, Quat::IDENTITY, Vec3::splat(0.3));
        let _ = c.spawn_mesh(MeshInstance::new(mesh, material, place));
    }
    c.set_environment(even(0.5));
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        illuminance: 3.0,
        ..DirectionalLight::default()
    }));
    let _ = c.spawn_light(Light::Point(PointLight {
        position: DVec3::new(0.2, 0.3, 1.5),
        lumens: 60.0,
        ..PointLight::default()
    }));
    map
}

/// The same pictures on any number of workers, after a lost device, with the least limits and in a
/// replay.
#[test]
fn runs_are_the_same() {
    for adapter in adapters() {
        let step = |c: &mut SceneCommands, map: TextureId, step: u8| {
            if step == 3 {
                let other = ImageData::new(ImageFormat::Rg8Unorm, 1, 1, vec![200, 90]);
                c.replace_texture(map, other.unwrap());
            }
        };
        let start = |workers, limits| {
            let mut stage = Stage::with(&adapter, 64, workers, limits);
            let look = stage.camera();
            let map = stage.apply(|c| {
                let _ = c.spawn_camera(look);
                scenery(c)
            });
            (stage, map)
        };
        let play = |workers, loses: bool, limits: Option<Limits>| -> Vec<Vec<u8>> {
            let (mut stage, map) = start(workers, limits);
            let frame = |at: u8| {
                stage.apply(|c| step(c, map, at));
                if loses && at == 4 {
                    stage.renderer.simulate_device_loss();
                    let lost = stage.renderer.render(&stage.pool, &stage.input);
                    assert!(lost.unwrap_err().is_device_lost());
                    stage.renderer.recover(&adapter).unwrap();
                }
                let report = stage.frame();
                let known = |w: &RenderWarning| matches!(w, RenderWarning::LimitsReduced { .. });
                assert!(report.warnings.iter().all(known), "{:?}", report.warnings);
                stage.renderer.read_surface(stage.surface).unwrap()
            };
            (0..6).map(frame).collect()
        };
        let first = play(1, false, None);
        if draws(&adapter) {
            assert_ne!(first[2], first[3]);
        }
        let least = DeviceRequirements::minimum().limits;
        for (workers, loses, limits) in [(4, false, None), (2, true, None), (1, false, Some(least))]
        {
            assert!(
                play(workers, loses, limits) == first,
                "{workers} workers, {loses}"
            );
        }

        let (mut live, map) = start(1, None);
        live.renderer.start_recording();
        for at in 0..6 {
            live.renderer.record_input(&[at]).unwrap();
            live.apply(|c| step(c, map, at));
            live.frame();
        }
        let bytes = live.renderer.finish_recording().unwrap().write().unwrap();
        let recording = FrameRecorder::read(&bytes).unwrap();
        // The texture in another frame is another run.
        for (later, same) in [(0, true), (1, false)] {
            let (mut other, map) = start(4, None);
            let result = recording.replay(&mut other.renderer, &other.pool, |renderer, frame| {
                for event in &frame.events {
                    if let pragma_renderer::core::ReplayEvent::Payload(at) = event {
                        let mut commands = renderer.commands();
                        step(&mut commands, map, at[0].wrapping_sub(later));
                        renderer.apply(commands)?;
                    }
                }
                Ok(())
            });
            assert_eq!(result.is_ok(), same, "{:?}", result.err());
        }
    }
}
