//! The 3D scene and debug drawing through the whole frame on the null backend.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

use pragma_math::{DVec3, Mat4, Quat, Rect, Vec2, Vec3};
use pragma_renderer_3d::{
    Background, Camera, CullSettings, DebugCommands, DebugDraw, DebugLines, DebugShape,
    DirectionalLight, Exposure, Grid, Light, MeshInstance, Projection, Scene3d, Scene3dCommands,
};
use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
use pragma_renderer_core::{
    FrameInput, FrameReport, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MaterialId, MeshData, MeshId, RenderFeature, RenderSettings, RenderTarget, RenderWarning,
    Renderer, RendererDescriptor, SceneCommands, SurfaceDesc, SurfaceId,
};

struct World {
    renderer: Renderer,
    pool: ThreadPool,
    input: FrameInput,
    window: SurfaceId,
    mesh: MeshId,
    material: MaterialId,
}

impl World {
    fn new() -> Self {
        let instance = Instance::new(&InstanceDescriptor::null());
        let adapter = instance.adapters().remove(0);
        let features: Vec<Box<dyn RenderFeature>> =
            vec![Box::new(Scene3d::new()), Box::new(DebugLines::new())];
        let mut renderer =
            Renderer::new(&adapter, &RendererDescriptor::default(), features).unwrap();
        let window = renderer
            .add_surface(
                instance.create_null_surface(32, 16).unwrap(),
                &SurfaceDesc {
                    width: 32,
                    height: 16,
                    ..SurfaceDesc::default()
                },
            )
            .unwrap();
        let mut commands = renderer.commands();
        let mesh = commands
            .add_mesh(MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap());
        let material = commands.add_material(MaterialDesc::default());
        renderer.apply(commands).unwrap();
        Self {
            renderer,
            pool: ThreadPool::new(PoolConfig::default().with_workers(2)).unwrap(),
            input: FrameInput::fixed(0, 1.0 / 60.0),
            window,
            mesh,
            material,
        }
    }

    fn camera(&self) -> Camera {
        Camera {
            position: DVec3::new(0.0, 0.0, 5.0),
            ..Camera::new(RenderTarget::Surface(self.window))
        }
    }

    fn apply(&mut self, fill: impl FnOnce(&mut SceneCommands, &Self)) {
        let mut commands = self.renderer.commands();
        fill(&mut commands, self);
        self.renderer.apply(commands).unwrap();
    }

    fn frame(&mut self) -> FrameReport {
        let report = self.renderer.render(&self.pool, &self.input).unwrap();
        self.input = self.input.next(1.0 / 60.0);
        report
    }
}

#[test]
fn instances_are_batched_by_mesh_and_textures() {
    let mut world = World::new();
    // Most of them are beside the view.
    let mut settings = RenderSettings::default();
    settings.set(CullSettings {
        enabled: false,
        ..CullSettings::default()
    });
    world.renderer.apply_settings(settings).unwrap();
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        let red = c.add_material(MaterialDesc::lit(LinearRgba::RED));
        let texels = ImageData::new(ImageFormat::Rgba8UnormSrgb, 1, 1, vec![255; 4]).unwrap();
        let textured = c.add_texture(texels);
        let textured = c.add_material(MaterialDesc {
            base_color_texture: Some(textured),
            ..MaterialDesc::default()
        });
        for i in 0..1_100 {
            let material = match i {
                0..500 => w.material,
                500..1_000 => red,
                _ => textured,
            };
            let at = LargeTransform::from_translation(DVec3::new(f64::from(i), 0.0, 0.0));
            let _ = c.spawn_mesh(MeshInstance::new(w.mesh, material, at));
        }
    });
    let report = world.frame();
    assert!(report.presented(), "{report:?}");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.counters.instances, 1_100);
    // One draw for each set of textures, however many materials and instances it has.
    assert_eq!(report.counters.draws, 2);
    assert_eq!(report.counters.triangles, 1_100);
}

#[test]
fn objects_not_ready_or_hidden_are_not_drawn() {
    let mut world = World::new();
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        let removed = c.add_material(MaterialDesc::default());
        c.remove_material(removed);
        let _ = c.spawn_mesh(MeshInstance::new(w.mesh, removed, LargeTransform::IDENTITY));
        let hidden = MeshInstance {
            visible: false,
            ..MeshInstance::new(w.mesh, w.material, LargeTransform::IDENTITY)
        };
        let _ = c.spawn_mesh(hidden);
        let unknown_mesh = c.reserve();
        let _ = c.spawn_mesh(MeshInstance::new(
            unknown_mesh,
            w.material,
            LargeTransform::IDENTITY,
        ));
    });
    let report = world.frame();
    assert!(report.presented());
    assert_eq!(report.counters.draws, 0);
}

#[test]
fn spawn_update_and_despawn() {
    let mut world = World::new();
    let mut ids = None;
    world.apply(|c, w| {
        let camera = c.spawn_camera(w.camera());
        let mesh = c.spawn_mesh(MeshInstance::new(
            w.mesh,
            w.material,
            LargeTransform::IDENTITY,
        ));
        let light = c.spawn_light(Light::Directional(DirectionalLight::default()));
        ids = Some((camera, mesh, light));
    });
    let (camera, mesh, light) = ids.unwrap();
    assert_eq!(world.frame().counters.draws, 1);

    world.apply(|c, _| {
        c.set_mesh_transform(
            mesh,
            LargeTransform::from_translation(DVec3::new(1.0e9, 0.0, 0.0)),
        );
        c.despawn_light(light);
    });
    // Too far away for a pixel, and out of view.
    let counters = world.frame().counters;
    assert_eq!((counters.draws, counters.culling.small), (0, 1));

    world.apply(|c, w| {
        c.despawn_mesh(mesh);
        c.update_camera(
            camera,
            Camera {
                active: false,
                ..w.camera()
            },
        );
    });
    let report = world.frame();
    assert_eq!((report.counters.views, report.counters.draws), (0, 0));

    // Commands naming despawned objects are reported, not errors.
    world.apply(|c, _| c.despawn_mesh(mesh));
    let report = world.frame();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::StaleId {
            kind: "3d object",
            count: 1
        }]
    ));
}

#[test]
fn several_cameras_share_a_window() {
    let mut world = World::new();
    world.apply(|c, w| {
        let _ = c.spawn_mesh(MeshInstance::new(
            w.mesh,
            w.material,
            LargeTransform::IDENTITY,
        ));
        let _ = c.spawn_camera(w.camera());
        let _ = c.spawn_camera(Camera {
            viewport: Some(Rect::from_min_size(
                Vec2::new(0.5, 0.5),
                Vec2::new(0.5, 0.5),
            )),
            background: Background::Color(LinearRgba::BLUE),
            projection: Projection::Orthographic {
                height: 4.0,
                near: 0.1,
                far: 100.0,
            },
            order: 1,
            ..w.camera()
        });
    });
    let report = world.frame();
    assert!(report.presented());
    assert_eq!((report.counters.views, report.counters.draws), (2, 2));
    // clear + per view (opaque, output).
    assert_eq!(report.counters.passes, 5);
}

#[test]
fn debug_shapes_last_one_frame() {
    let mut world = World::new();
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        c.debug_line(DVec3::ZERO, DVec3::X, LinearRgba::RED);
        c.debug_arrow(DVec3::ZERO, DVec3::Y, LinearRgba::GREEN);
        c.debug_box(DVec3::ZERO, Vec3::ONE, Quat::IDENTITY, LinearRgba::BLUE);
        c.debug_sphere(DVec3::ZERO, 1.0, LinearRgba::WHITE);
        c.debug(DebugDraw {
            shape: DebugShape::Capsule {
                center: DVec3::ZERO,
                rotation: Quat::IDENTITY,
                half_height: 1.0,
                radius: 0.5,
            },
            color: LinearRgba::YELLOW,
            depth_test: false,
        });
        c.debug_grid(Grid::default());
    });
    let report = world.frame();
    assert!(report.presented());
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    // line 1, arrow 5, box 12, sphere 3 × 32, capsule 6 × 32 + 4.
    assert_eq!(report.counters.debug_lines, 1 + 5 + 12 + 96 + 196);
    // clear, opaque, debug, output.
    assert_eq!(report.counters.passes, 4);

    let report = world.frame();
    assert_eq!(report.counters.debug_lines, 0);
    assert_eq!(report.counters.passes, 3);
}

#[test]
fn debug_lines_stay_within_the_frame_budget() {
    let mut world = World::new();
    let spheres = DebugLines::MAX_LINES / 96 + 10;
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        for i in 0..spheres {
            c.debug_sphere(DVec3::new(f64::from(i), 0.0, 0.0), 0.5, LinearRgba::WHITE);
        }
        // Overlay lines take what the depth-tested shapes left.
        for _ in 0..100 {
            c.debug(DebugDraw {
                shape: DebugShape::Line {
                    from: DVec3::ZERO,
                    to: DVec3::X,
                },
                color: LinearRgba::RED,
                depth_test: false,
            });
        }
    });
    let report = world.frame();
    assert!(report.presented());
    // Whole spheres up to the budget, then the lines that still fit.
    let drawn = DebugLines::MAX_LINES / 96 * 96;
    let lines = DebugLines::MAX_LINES - drawn;
    assert_eq!(report.counters.debug_lines, drawn + lines);
    assert!(report.counters.debug_lines <= DebugLines::MAX_LINES);
    let skipped = report.warnings.iter().any(|w| {
        matches!(w, RenderWarning::Feature { feature, message }
            if *feature == "debug" && message.starts_with(&format!("{} debug shapes skipped", 10 + 100 - lines)))
    });
    assert!(skipped, "{:?}", report.warnings);
    // The ring holds the budget's vertices at most, plus the frame's other data.
    assert!(report.counters.ring_bytes < u64::from(DebugLines::MAX_LINES) * 56 + 64 * 1024);

    // The next frame draws nothing and warns of nothing.
    let report = world.frame();
    assert_eq!(report.counters.debug_lines, 0);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn a_removed_texture_falls_back_without_failing() {
    let mut world = World::new();
    let mut texture = None;
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        let t =
            c.add_texture(ImageData::new(ImageFormat::Rgba8UnormSrgb, 1, 1, vec![255; 4]).unwrap());
        c.replace_material(
            w.material,
            MaterialDesc {
                base_color_texture: Some(t),
                ..MaterialDesc::default()
            },
        );
        let _ = c.spawn_mesh(MeshInstance::new(
            w.mesh,
            w.material,
            LargeTransform::IDENTITY,
        ));
        texture = Some(t);
    });
    assert_eq!(world.frame().counters.draws, 1);
    world.apply(|c, _| c.remove_texture(texture.unwrap()));
    for _ in 0..3 {
        let report = world.frame();
        assert!(report.presented());
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(report.counters.draws, 1);
    }
}

#[test]
fn more_than_one_light_is_reported() {
    let mut world = World::new();
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
        let _ = c.spawn_light(Light::Directional(DirectionalLight::default()));
    });
    let report = world.frame();
    assert!(matches!(
        report.warnings[..],
        [RenderWarning::Feature { feature: "3d", .. }]
    ));
}

#[test]
fn projections_are_reversed_z() {
    let perspective = Projection::Perspective {
        fov_y: 1.0,
        near: 0.5,
    }
    .matrix(1.0);
    assert_eq!(perspective.project_point3(Vec3::new(0.0, 0.0, -0.5)).z, 1.0);
    assert!(perspective.project_point3(Vec3::new(0.0, 0.0, -1.0e6)).z < 1e-6);
    let ortho = Projection::Orthographic {
        height: 2.0,
        near: 1.0,
        far: 11.0,
    }
    .matrix(2.0);
    assert!((ortho.transform_point3(Vec3::new(0.0, 0.0, -1.0)).z - 1.0).abs() < 1e-6);
    assert!(ortho.transform_point3(Vec3::new(0.0, 0.0, -11.0)).z.abs() < 1e-6);
    assert!((ortho.transform_point3(Vec3::new(2.0, 1.0, -5.0)).x - 1.0).abs() < 1e-6);
    let _ = Mat4::IDENTITY;
    assert!((Exposure::Ev100(15.0).factor() - 1.0 / (1.2 * 32_768.0)).abs() < 1e-12);
    assert_eq!(Exposure::Linear(0.5).factor(), 0.5);
}

#[test]
fn skin_validation_and_one_draw_for_all_palettes() {
    use pragma_math::Affine3;
    let tri = || MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2]).unwrap();
    let weights = vec![[0.25; 4]; 3];
    for invalid in [[0.; 4], [-0.5, 0.5, 0.5, 0.5], [f32::NAN; 4], [1.; 4]] {
        assert!(tri().with_skin(vec![[0; 4]; 3], vec![invalid; 3]).is_err());
    }
    assert!(tri().with_skin(vec![[0; 4]; 2], weights.clone()).is_err());
    assert!(tri().with_skin(vec![[0; 4]; 3], vec![]).is_err());
    assert!(
        tri()
            .with_skin(vec![[0, 1, 2, 256]; 3], weights.clone())
            .is_err()
    );
    let mut world = World::new();
    let mut c = world.renderer.commands();
    let _ = c.spawn_camera(world.camera());
    let mesh = c.add_mesh(tri().with_skin(vec![[0, 1, 2, 255]; 3], weights).unwrap());
    let ids = [(); 4].map(|_| {
        c.spawn_mesh(MeshInstance::new(
            mesh,
            world.material,
            LargeTransform::IDENTITY,
        ))
    });
    c.set_joint_palette(ids[1], &[Affine3::IDENTITY; 255])
        .unwrap();
    world.renderer.apply(c).unwrap();
    let report = world.frame();
    assert_eq!(report.counters.instances, 0);
    assert!(!report.warnings.is_empty());
    world.apply(|c, _| {
        for id in ids {
            c.set_joint_palette(id, &[Affine3::IDENTITY; 256]).unwrap();
            assert!(c.set_joint_palette(id, &[]).is_err());
            assert!(c.set_joint_palette(id, &[Affine3::IDENTITY; 257]).is_err());
            assert!(
                c.set_joint_palette(id, &[Affine3::from_scale(Vec3::splat(f32::NAN))])
                    .is_err()
            );
        }
    });
    let report = world.frame();
    assert_eq!(report.counters.instances, 4);
    // More than a window of 64 KiB holds.
    assert_eq!(report.counters.draws, 1);
    assert!(report.warnings.is_empty());
    world.apply(|c, _| c.despawn_mesh(ids[0]));
    assert_eq!(world.frame().counters.instances, 3);
    world.apply(|c, _| {
        c.set_joint_palette(ids[0], &[Affine3::IDENTITY]).unwrap();
        c.replace_mesh(mesh, tri());
    });
    let report = world.frame();
    assert_eq!(report.counters.instances, 3);
    assert_eq!(report.counters.draws, 1);
    assert!(!report.warnings.is_empty());
}

#[test]
fn palette_capture_is_independent_of_workers() {
    use pragma_math::Affine3;
    let capture = |workers, angle| {
        let mut world = World::new();
        world.pool = ThreadPool::new(PoolConfig::default().with_workers(workers)).unwrap();
        world.apply(|c, w| {
            let _ = c.spawn_camera(w.camera());
            let data = MeshData::cube(1.0)
                .unwrap()
                .with_skin(vec![[0; 4]; 24], vec![[1., 0., 0., 0.]; 24])
                .unwrap();
            c.replace_mesh(w.mesh, data);
            for rotation in [0., angle] {
                let id = c.spawn_mesh(MeshInstance::new(
                    w.mesh,
                    w.material,
                    LargeTransform::IDENTITY,
                ));
                c.set_joint_palette(id, &[Affine3::from_rotation_z(rotation)])
                    .unwrap();
            }
        });
        let report = world.frame();
        assert_eq!(report.counters.draws, 1);
        assert_eq!(report.counters.instances, 2);
        report.capture_hash
    };
    assert_eq!(capture(1, 1.), capture(4, 1.));
    assert_ne!(capture(1, 0.), capture(1, 1.));
}

/// Local cost of recording, extracting and drawing the same 128 instances.
/// The null device excludes shader time. The release median includes capture.
#[test]
#[ignore = "local timing run"]
fn measure_palette_updates() {
    use pragma_math::Affine3;
    use std::time::Instant;
    for joints in [0u16, 64, 256] {
        let mut world = World::new();
        let mut c = world.renderer.commands();
        let _ = c.spawn_camera(world.camera());
        let data = MeshData::cube(1.0).unwrap();
        let data = if joints == 0 {
            data
        } else {
            data.with_skin(vec![[joints - 1, 0, 1, 2]; 24], vec![[0.25; 4]; 24])
                .unwrap()
        };
        c.replace_mesh(world.mesh, data);
        let ids = [(); 128].map(|_| {
            c.spawn_mesh(MeshInstance::new(
                world.mesh,
                world.material,
                LargeTransform::IDENTITY,
            ))
        });
        world.renderer.apply(c).unwrap();
        let mut samples = Vec::new();
        let mut matrices = vec![Affine3::IDENTITY; usize::from(joints)];
        for tick in 0..110 {
            matrices.fill(Affine3::from_rotation_x(tick as f32 * 0.01));
            let start = Instant::now();
            world.apply(|c, _| {
                for &id in &ids {
                    c.set_mesh_transform(id, LargeTransform::IDENTITY);
                    if !matrices.is_empty() {
                        c.set_joint_palette(id, &matrices).unwrap();
                    }
                }
            });
            let report = world.frame();
            assert_eq!(report.counters.instances, 128);
            if tick >= 10 {
                samples.push(start.elapsed());
            }
        }
        samples.sort_unstable();
        println!("{joints} joints: {:?} median", samples[50]);
    }
}

#[test]
fn material_pipeline_count_and_recovery() {
    let mut world = World::new();
    world.apply(|c, w| {
        let _ = c.spawn_camera(w.camera());
        let _ = c.spawn_mesh(MeshInstance::new(
            w.mesh,
            w.material,
            LargeTransform::IDENTITY,
        ));
    });
    assert_eq!(world.frame().counters.instances, 1);
    // Four layouts times two target sets, with and without lights, whole and between two levels of
    // detail, and four diagnostic fragment entries. Then for each layout what waits at the start for things with holes or
    // that one sees through, for shadows and for surroundings: 19. Nothing is compiled that is not drawn.
    assert_eq!(world.renderer.pipeline_variants("pragma::lit"), 124);
    // Four layouts times whole and fading, the same for shadow maps, and the one with holes.
    assert_eq!(world.renderer.pipeline_variants("pragma::depth"), 20);
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    world.renderer.simulate_device_loss();
    world.renderer.recover(&adapter).unwrap();
    let report = world.frame();
    assert!(report.warnings.is_empty());
    assert_eq!(report.counters.instances, 1);
    assert_eq!(world.renderer.pipeline_variants("pragma::lit"), 124);
}
