//! (b) An enormous world: a star system in metres with double precision, a planet that turns, a ship in orbit with a
//! cockpit, a second camera, and a belt of asteroids that fills more cells than the renderer has.
use std::time::Instant;

use pragma_renderer::core::{
    LargeTransform, LinearRgba, MaterialDesc, MeshData, RenderFeature, RenderLayers, RenderTarget,
    RenderTextureDesc, Renderer, RendererDescriptor, SpatialFrame, SurfaceDesc,
};
use pragma_renderer::d3::{
    Background, Camera, DirectionalLight, Exposure, Light, MeshInstance, PointLight, Projection,
    Scene3d, Scene3dCommands,
};
use pragma_renderer::pragma_math::{DQuat, DVec3, Vec3};
use review_m5_decisions::{Loop, Res, adapter, pixel, save};

const W: u32 = 480;
const H: u32 = 270;
/// Metres from the star, which is the origin of the world.
const ORBIT: f64 = 1.496e11;
const PLANET: f64 = 6.371e6;
/// Rocks of the belt, each more than a cell of 1024 m from the others.
const ROCKS: u32 = 70_000;

fn main() -> Res<()> {
    let (_instance, adapter) = adapter()?;
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new())];
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: W,
        height: H,
        ..SurfaceDesc::default()
    })?;
    let mut time = Loop::new(4)?;

    let mut c = renderer.commands();
    let ball = c.add_mesh(MeshData::sphere(1.0, 96, 48)?);
    let cube = c.add_mesh(MeshData::cube(1.0)?);
    let blue = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.1, 0.25, 0.7),
        ..MaterialDesc::default()
    });
    let grey = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.5, 0.5, 0.5),
        ..MaterialDesc::default()
    });
    let red = c.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(0.8, 0.1, 0.05),
        ..MaterialDesc::default()
    });

    // The planet's own frame turns with it; the orbit's frame does not.
    let centre = DVec3::new(ORBIT, 0.0, 0.0);
    let planet = c.add_spatial_frame(SpatialFrame::new(centre, DQuat::IDENTITY));
    let ship = c.add_spatial_frame(SpatialFrame::new(
        centre + DVec3::new(0.0, 0.0, PLANET * 1.5),
        DQuat::IDENTITY,
    ));
    let at = |x, y, z| LargeTransform::from_translation(DVec3::new(x, y, z));
    let mut globe = MeshInstance::new(
        ball,
        blue,
        LargeTransform {
            scale: Vec3::splat(PLANET as f32),
            ..at(0.0, 0.0, 0.0)
        },
    );
    globe.frame = Some(planet);
    let _ = c.spawn_mesh(globe);
    // A house of 10 m on the surface, in the frame of the planet.
    let mut house = MeshInstance::new(
        cube,
        red,
        LargeTransform {
            scale: Vec3::splat(10.0),
            ..at(0.0, 0.0, PLANET)
        },
    );
    house.frame = Some(planet);
    let house = c.spawn_mesh(house);
    // The ship: 1 m cubes at the camera, details of a millimetre.
    for (x, material) in [(-1.2, grey), (0.0, red), (1.2, grey)] {
        let mut part = MeshInstance::new(cube, material, at(x, -0.8, -4.0));
        part.frame = Some(ship);
        let _ = c.spawn_mesh(part);
    }
    let _ = c.spawn_light(Light::Directional(DirectionalLight {
        direction: Vec3::new(1.0, -0.2, -0.6),
        ..DirectionalLight::default()
    }));
    let mut view = Camera::new(RenderTarget::Surface(surface));
    view.frame = Some(ship);
    view.background = Background::Color(LinearRgba::BLACK);
    view.projection = Projection::Perspective {
        fov_y: 1.2,
        near: 0.05,
    };
    let main_camera = c.spawn_camera(view);
    renderer.apply(c)?;

    println!("in orbit, {ORBIT:e} m from the origin");
    let report = time.frames(&mut renderer, 4)?;
    let first = save(&mut renderer, surface, W, H, "far_world")?;
    println!(
        "  instances {}, planet {:?}, ship {:?}",
        report.counters.instances,
        pixel(&first, W, 240, 60),
        pixel(&first, W, 240, 175)
    );

    println!(
        "the ship drives 1 km for each frame, the planet turns: is the ship's picture the same?"
    );
    let mut differ = 0usize;
    for step in 1..=30 {
        let mut c = renderer.commands();
        c.update_spatial_frame(
            ship,
            SpatialFrame::new(
                centre + DVec3::new(step as f64 * 1000.0, 0.0, PLANET * 1.5),
                DQuat::IDENTITY,
            ),
        );
        c.update_spatial_frame(
            planet,
            SpatialFrame::new(centre, DQuat::from_rotation_y(step as f64 * 1e-3)),
        );
        renderer.apply(c)?;
        time.frame(&mut renderer)?;
    }
    let moved = renderer.read_surface(surface)?;
    // The red cube of the ship, which nothing moves against the camera.
    for y in 155..205 {
        for x in 215..265 {
            differ += usize::from(pixel(&first, W, x, y) != pixel(&moved, W, x, y));
        }
    }
    println!("  {differ} pixels of the ship differ");

    println!("landed: the house from 60 m, in the frame of the planet");
    let mut c = renderer.commands();
    let mut landed = view;
    landed.frame = Some(planet);
    landed.position = DVec3::new(0.0, 0.0, PLANET + 60.0);
    c.update_camera(main_camera, landed);
    renderer.apply(c)?;
    time.frames(&mut renderer, 2)?;
    let ground = save(&mut renderer, surface, W, H, "far_world_landed")?;
    println!(
        "  house {:?}, ground {:?}",
        pixel(&ground, W, 240, 135),
        pixel(&ground, W, 20, 20)
    );

    println!("the cockpit's screen: another camera, which shall have light of its own");
    let mut c = renderer.commands();
    c.update_camera(main_camera, view);
    let screen = c.add_render_texture(RenderTextureDesc::new(128, 128));
    let mut inside = Camera::new(RenderTarget::Texture(screen));
    inside.position = DVec3::new(5.0e3, 0.0, 0.0);
    inside.layers = RenderLayers::layer(5);
    inside.exposure = Exposure::Ev100(5.0);
    inside.background = Background::Color(LinearRgba::BLACK);
    let _ = c.spawn_camera(inside);
    let mut model = MeshInstance::new(cube, grey, at(5.0e3, 0.0, -3.0));
    model.layers = RenderLayers::layer(5);
    let _ = c.spawn_mesh(model);
    let mut lamp = PointLight {
        position: DVec3::new(5.0e3 + 2.0, 2.0, 0.0),
        ..PointLight::default()
    };
    lamp.layers = RenderLayers::layer(5);
    let _ = c.spawn_light(Light::Point(lamp));
    renderer.apply(c)?;
    time.frames(&mut renderer, 2)?;
    let inside = renderer.read_render_texture(screen)?;
    println!(
        "  model for a lamp at EV 5: {:?} (the sun of the world lights it too: DirectionalLight has no layers)",
        pixel(&inside, 128, 64, 64)
    );

    println!(
        "the belt: {ROCKS} rocks, 2 km apart, far behind the camera, then a station 30 m ahead"
    );
    let mut c = renderer.commands();
    let side = 265;
    for rock in 0..ROCKS {
        let (x, y) = (
            f64::from(rock % side) * 2048.0,
            f64::from(rock / side) * 2048.0,
        );
        let mut rock = MeshInstance::new(
            cube,
            grey,
            LargeTransform {
                scale: Vec3::splat(100.0),
                ..at(x, y, 1.0e6)
            },
        );
        rock.frame = Some(ship);
        let _ = c.spawn_mesh(rock);
    }
    renderer.apply(c)?;
    let begin = Instant::now();
    let report = time.frames(&mut renderer, 2)?;
    println!(
        "  objects {:?}, CPU {:?} for two frames",
        report.counters.culling,
        begin.elapsed()
    );
    // Not in the ship's cells: the player flew to another place.
    let mut c = renderer.commands();
    let place = DVec3::new(-3.0e6, 0.0, 0.0);
    let mut there = view;
    there.position = place;
    c.update_camera(main_camera, there);
    let mut station = MeshInstance::new(
        cube,
        red,
        LargeTransform::from_translation(place + DVec3::new(0.0, 0.0, -30.0)),
    );
    station.frame = Some(ship);
    station.transform.scale = Vec3::splat(10.0);
    let station_id = c.spawn_mesh(station);
    renderer.apply(c)?;
    let report = time.frames(&mut renderer, 3)?;
    let near = save(&mut renderer, surface, W, H, "far_world_belt")?;
    println!(
        "  the station in the middle: {:?}; warnings of a later frame: {}",
        pixel(&near, W, 240, 135),
        report.warnings.len()
    );

    println!("a free cell: does the station come back?");
    let mut c = renderer.commands();
    c.despawn_mesh(house);
    renderer.apply(c)?;
    time.frames(&mut renderer, 3)?;
    let after = renderer.read_surface(surface)?;
    println!(
        "  one other object removed: {:?}",
        pixel(&after, W, 240, 135)
    );
    let mut c = renderer.commands();
    c.update_mesh(station_id, station);
    renderer.apply(c)?;
    time.frames(&mut renderer, 3)?;
    let after = renderer.read_surface(surface)?;
    println!(
        "  and the station written again: {:?}",
        pixel(&after, W, 240, 135)
    );
    Ok(())
}
