//! (c) The main part replaced: no `Scene3d`. A feature of this program has its own objects, camera, light, sky and tone
//! curve; the renderer's 2D scene draws sprites into the same picture. What it takes from the renderer: the frame loop,
//! assets, resident objects with their precision and culling (`d3::DrawObject`), and the 2D scene.
use std::ops::Range;

use pragma_renderer::core::{
    ColorLoad, Criticality, DepthLoad, DrawState, ExtractContext, GpuMesh, GraphBinding,
    InitContext, LargeTransform, LinearRgba, MeshData, Output, PrepareContext, RenderError,
    RenderFeature, RenderGraphBuilder, RenderTarget, Renderer, RendererDescriptor,
    SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, SceneColor, SceneDepth, ShaderPackage, SurfaceDesc,
    ViewDesc, ViewIndex,
};
use pragma_renderer::d2::{Layer, LayerDesc, Scene2d, Scene2dCommands, Sprite, SpriteTransform};
use pragma_renderer::d3::{DrawObject, MeshInstance};
use pragma_renderer::pragma_math::{DVec3, Mat4, Quat, Vec2};
use pragma_renderer::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingType, ColorTargetState, CompareFunction, DepthStencilState,
    FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState, RenderPipeline,
    RenderPipelineDescriptor, ShaderStages, TextureFormat, TextureSampleType, TextureViewDimension,
    VertexBufferLayout, VertexState, VertexStepMode,
};
use review_m5_decisions::{Loop, Res, adapter, pixel, save};

static SHADERS: ShaderPackage = include!("../../shaders/package.rs");

const W: u32 = 480;
const H: u32 = 270;

/// The commands of the feature.
struct Show(MeshInstance);
#[derive(Clone, Copy)]
struct Look {
    target: RenderTarget,
    position: DVec3,
    rotation: Quat,
}

struct Shown {
    instance: MeshInstance,
    object: DrawObject,
    revision: Option<u64>,
}

#[derive(Clone)]
struct Draw {
    view: ViewIndex,
    mesh: GpuMesh,
    instances: Range<u32>,
}

#[derive(Clone, Copy)]
struct Kit {
    /// For meshes with wide vertices, and with compact ones.
    solid: [RenderPipeline; 2],
    sky: RenderPipeline,
    unused: BindGroup,
}

#[derive(Default)]
struct OwnScene {
    shown: Vec<Shown>,
    camera: Option<Look>,
    kit: Option<Kit>,
    mine: Vec<ViewIndex>,
    draws: Vec<Draw>,
}

impl RenderFeature for OwnScene {
    fn name(&self) -> &'static str {
        "own scene"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Essential
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&pragma_renderer::d3::SHADERS)?;
        cx.shaders().add_package(&SHADERS)?;
        let forward = cx.shader_module_with("own::forward", &[])?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        let empty = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("unused"),
            entries: &[],
        })?;
        let unused = device.create_bind_group(
            empty,
            &BindGroupDescriptor {
                label: Some("unused"),
                entries: &[],
            },
        )?;
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("own scene"),
            bind_group_layouts: &[layouts.view, empty, empty, layouts.draw],
        })?;
        let depth = |write, compare| {
            Some(DepthStencilState {
                format: SCENE_DEPTH_FORMAT,
                depth_write_enabled: write,
                depth_compare: compare,
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let hdr = [Some(ColorTargetState::from(SCENE_COLOR_FORMAT))];
        // A mesh has one of two layouts, by what its numbers need: the first version had the compact one alone, as the
        // steps in docs/shaders.md, and drew the balls as rubbish without a warning.
        let mut solid = |stride, attributes: &[_]| {
            cache.startup_with(
                device,
                "own::forward",
                &[],
                &RenderPipelineDescriptor {
                    label: Some("own solid"),
                    layout,
                    vertex: VertexState {
                        module: forward,
                        entry_point: Some("vs"),
                        buffers: &[VertexBufferLayout {
                            array_stride: stride,
                            step_mode: VertexStepMode::Vertex,
                            attributes,
                        }],
                    },
                    primitive: PrimitiveState::default(),
                    depth_stencil: depth(true, CompareFunction::Greater),
                    multisample: MultisampleState::default(),
                    fragment: Some(FragmentState {
                        module: forward,
                        entry_point: Some("fs"),
                        targets: &hdr,
                    }),
                },
            )
        };
        let solid = [
            solid(GpuMesh::WIDE_STRIDE, &GpuMesh::WIDE_ATTRIBUTES)?,
            solid(GpuMesh::VERTEX_STRIDE, &GpuMesh::VERTEX_ATTRIBUTES)?,
        ];
        let sky = cache.startup_with(
            device,
            "own::forward",
            &[],
            &RenderPipelineDescriptor {
                label: Some("own sky"),
                layout,
                vertex: VertexState {
                    module: forward,
                    entry_point: Some("vs_sky"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: depth(false, CompareFunction::Equal),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: forward,
                    entry_point: Some("fs_sky"),
                    targets: &hdr,
                }),
            },
        )?;
        self.kit = Some(Kit { solid, sky, unused });
        // After a device loss `init` runs again: all that was on the device is gone.
        for shown in &mut self.shown {
            (shown.object, shown.revision) = (DrawObject::new(), None);
        }
        cx.release_shader_module(forward)
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.shown.extend(cx.commands::<Show>().map(|show| Shown {
            instance: show.0,
            object: DrawObject::new(),
            revision: None,
        }));
        if let Some(look) = cx.commands::<Look>().last() {
            self.camera = Some(look);
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.draws.clear();
        self.mine.clear();
        let Some(look) = self.camera else {
            return Ok(());
        };
        let Some((width, height)) = cx.target_size(look.target) else {
            return Ok(());
        };
        let projection =
            Mat4::perspective_infinite_reverse_rh(1.0, width as f32 / height as f32, 0.1);
        let view = ViewDesc::new(look.target, look.position, look.rotation, projection)
            .with_exposure(0.02);
        let Some(view) = cx.add_view(view) else {
            return Ok(());
        };
        self.mine.push(view);
        for shown in &mut self.shown {
            let Some(mesh) = cx.assets().mesh(shown.instance.mesh).copied() else {
                continue;
            };
            if shown.revision != Some(mesh.revision) {
                shown.object.update(cx, &shown.instance, &mesh, 0)?;
                shown.revision = Some(mesh.revision);
            }
            let Some(listed) = shown.object.listed() else {
                continue;
            };
            if cx.sees(view, shown.instance.frame, &shown.instance.bounds(&mesh)) {
                let instances = cx.list_objects(view, &[listed])?;
                self.draws.push(Draw {
                    view,
                    mesh,
                    instances,
                });
            }
        }
        Ok(())
    }

    fn build_stage(
        &self,
        stage: pragma_renderer::core::BuildStage,
        graph: &mut RenderGraphBuilder,
        view: &ViewDesc,
    ) -> Result<(), RenderError> {
        let Some(kit) = self.kit else { return Ok(()) };
        if stage != pragma_renderer::core::BuildStage::Opaque || !self.mine.contains(&view.index())
        {
            return Ok(());
        }
        let draws: Vec<Draw> = self
            .draws
            .iter()
            .filter(|d| d.view == view.index())
            .cloned()
            .collect();
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        let mut pass = graph.raster_pass("own scene");
        let color = pass.write_color(color, ColorLoad::Clear(LinearRgba::BLACK));
        let depth = pass.write_depth(depth, DepthLoad::Clear(0.0));
        pass.record(move |ctx, rp| {
            let (group, offset) = ctx.view_bind_group();
            let mut state = DrawState::new(ctx);
            state.pipeline(rp, kit.solid[0]);
            state.bind_group(rp, 0, group, &[offset]);
            state.bind_group(rp, 1, kit.unused, &[]);
            state.bind_group(rp, 2, kit.unused, &[]);
            state.bind_group(rp, 3, ctx.instance_bind_group(), &[0]);
            for Draw {
                mesh, instances, ..
            } in &draws
            {
                state.pipeline(rp, kit.solid[usize::from(mesh.compact)]);
                state.vertex_buffer(rp, mesh.vertices, 0, None);
                state.index_buffer(rp, mesh.indices, mesh.index_format, 0, None);
                rp.draw_indexed(mesh.index_range(), mesh.base_vertex, instances.clone());
            }
            state.pipeline(rp, kit.sky);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }

    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

/// The tone curve, as a feature after all others: with it the built-in output pass is not there.
#[derive(Default)]
struct OwnTone(Option<(RenderPipeline, BindGroupLayout)>);

impl RenderFeature for OwnTone {
    fn name(&self) -> &'static str {
        "own tone"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&SHADERS)?;
        let tone = cx.shader_module_with("own::tone", &[])?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        let scene = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("own tone"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })?;
        let tone_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("own tone"),
            bind_group_layouts: &[layouts.view, scene],
        })?;
        // The format of a window is known in `prepare` only; an offscreen surface has this one.
        let screen = [Some(ColorTargetState::from(TextureFormat::Rgba8UnormSrgb))];
        let tone_pipeline = cache.startup_with(
            device,
            "own::tone",
            &[],
            &RenderPipelineDescriptor {
                label: Some("own tone"),
                layout: tone_layout,
                vertex: VertexState {
                    module: tone,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: tone,
                    entry_point: Some("fs"),
                    targets: &screen,
                }),
            },
        )?;
        self.0 = Some((tone_pipeline, scene));
        cx.release_shader_module(tone)
    }

    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let (Some((pipeline, layout)), false) = (self.0, view.is_overlay()) else {
            return Ok(());
        };
        let (color, output) = (graph.slot::<SceneColor>()?, graph.slot::<Output>()?);
        let mut pass = graph.raster_pass("own tone");
        let scene = pass.bind_group(layout, &[(0, GraphBinding::Texture(color))]);
        let output = pass.write_color(output, ColorLoad::Load);
        pass.record(move |ctx, rp| {
            let (group, offset) = ctx.view_bind_group();
            let mut state = DrawState::new(ctx);
            state.pipeline(rp, pipeline);
            state.bind_group(rp, 0, group, &[offset]);
            state.bind_group(rp, 1, ctx.bind_group(scene)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<Output>(output);
        Ok(())
    }
}

fn run(workers: usize, own_tone: bool) -> Res<(u64, Vec<u8>)> {
    let (_instance, adapter) = adapter()?;
    let mut features: Vec<Box<dyn RenderFeature>> =
        vec![Box::new(OwnScene::default()), Box::new(Scene2d::new()?)];
    if own_tone {
        features.push(Box::new(OwnTone::default()));
    }
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let surface = renderer.add_offscreen_surface(&SurfaceDesc {
        width: W,
        height: H,
        ..SurfaceDesc::default()
    })?;
    let mut time = Loop::new(workers)?;
    let mut c = renderer.commands();
    let ball = c.add_mesh(MeshData::sphere(1.0, 48, 24)?);
    let cube = c.add_mesh(MeshData::cube(1.5)?);
    // `MeshInstance` wants a material, which this scene has no use for.
    let none = c.reserve();
    for (object, (mesh, x)) in [(ball, -2.5), (cube, 0.0), (ball, 2.5)]
        .into_iter()
        .enumerate()
    {
        let mut instance = MeshInstance::new(
            mesh,
            none,
            LargeTransform::from_translation(DVec3::new(1.0e9 + x, 0.0, 0.0)),
        );
        instance.object = object as u64 + 1;
        c.push(Show(instance));
    }
    c.push(Look {
        target: RenderTarget::Surface(surface),
        position: DVec3::new(1.0e9, 1.0, 7.0),
        rotation: Quat::from_rotation_x(-0.14),
    });
    // A sprite of the 2D scene stands in the world, half behind the cube.
    c.set_layer(
        Layer(0),
        LayerDesc {
            luminance: 100.0,
            ..LayerDesc::default()
        },
    );
    let _ = c.spawn_sprite(
        Sprite {
            color: LinearRgba::rgb(1.0, 0.9, 0.1),
            ..Sprite::new(None, Vec2::new(1.5, 1.5))
        }
        .with_transform(SpriteTransform::at(1.0e9 + 0.9, 0.9)),
    );
    renderer.apply(c)?;
    let report = time.frames(&mut renderer, 3)?;
    println!(
        "  {workers} workers: passes {}, draws {}, hash {:x}",
        report.counters.passes, report.counters.draws, report.capture_hash
    );
    let pixels = save(
        &mut renderer,
        surface,
        W,
        H,
        if own_tone {
            "own_part"
        } else {
            "own_part_builtin_output"
        },
    )?;

    println!("  the device is lost and comes back");
    renderer.simulate_device_loss();
    println!(
        "  while it is lost: {:?}",
        time.frame(&mut renderer).map(|r| r.outcome)
    );
    renderer.recover(&adapter)?;
    time.frames(&mut renderer, 3)?;
    let again = renderer.read_surface(surface)?;
    println!("  picture the same after it: {}", again == pixels);
    Ok((report.capture_hash, pixels))
}

fn main() -> Res<()> {
    let one = run(1, true)?;
    let many = run(4, true)?;
    println!(
        "1 and 4 workers: hash the same {}, picture the same {}",
        one.0 == many.0,
        one.1 == many.1
    );
    let plain = run(4, false)?;
    println!(
        "own tone against the built-in output, middle: {:?} {:?}",
        pixel(&many.1, W, 100, 140),
        pixel(&plain.1, W, 100, 140)
    );
    Ok(())
}
