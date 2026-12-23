//! What the renderer asks of a device, and sharing one (DECISIONS.md #69 to #71), on Null.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer_core::pragma_rhi::{
    Adapter, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, Buffer,
    BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoder, Device,
    DeviceFeatures, Instance, InstanceDescriptor, Limits, NullConfig, ResourceKind, RhiError,
    ShaderModule, ShaderStages,
};
use pragma_renderer_core::{
    BindingBudget, Criticality, DeviceRequirements, FrameInput, FrameReport, GraphBinding,
    ImageData, ImageFormat, InitContext, MaterialDesc, MeshData, PrepareContext, RenderError,
    RenderFeature, RenderGraphBuilder, RenderTarget, RenderWarning, Renderer, RendererDescriptor,
    ShaderPackage, SurfaceDesc, SurfaceId, ViewDesc,
};

static SHADERS: ShaderPackage = include!("shaders/package.rs");

fn adapter(limits: Limits) -> Adapter {
    let desc = InstanceDescriptor {
        null: NullConfig {
            limits,
            ..NullConfig::default()
        },
        ..InstanceDescriptor::null()
    };
    Instance::new(&desc).adapters().remove(0)
}

/// What Vulkan 1.2 guarantees where that is below WebGPU's defaults (migration L-31).
fn vulkan_minimum() -> Limits {
    let mut limits = Limits::default();
    limits.max_texture_dimension_1d = 4096;
    limits.max_texture_dimension_2d = 4096;
    limits.max_texture_dimension_3d = 256;
    limits.max_storage_buffers_per_shader_stage = 4;
    limits.max_storage_textures_per_shader_stage = 4;
    limits.max_uniform_buffer_binding_size = 16 << 10;
    limits.max_color_attachments = 4;
    limits.max_compute_invocations_per_workgroup = 128;
    limits.max_compute_workgroup_size_x = 128;
    limits.max_compute_workgroup_size_y = 128;
    limits
}

fn frame(renderer: &mut Renderer, input: &mut FrameInput) -> Result<FrameReport, RenderError> {
    let pool = ThreadPool::new(PoolConfig::default().with_workers(1)).unwrap();
    let report = renderer.render(&pool, input);
    *input = input.next(1.0 / 60.0);
    report
}

fn target(renderer: &mut Renderer) -> SurfaceId {
    let desc = SurfaceDesc {
        width: 16,
        height: 16,
        ..SurfaceDesc::default()
    };
    renderer.add_offscreen_surface(&desc).unwrap()
}

#[test]
fn a_small_device_renders_and_reports_what_it_lacks_once() {
    for (limits, missing) in [
        (Limits::default(), 0),
        (vulkan_minimum(), 9),
        (DeviceRequirements::minimum().limits, 25),
    ] {
        let mut renderer = Renderer::new(
            &adapter(limits),
            &RendererDescriptor::default(),
            vec![Box::new(Reader::default())],
        )
        .unwrap();
        let surface = target(&mut renderer);
        let mut commands = renderer.commands();
        commands.push(surface);
        let mesh = commands.add_mesh(MeshData::cube(1.0).unwrap());
        // The largest texture of the smallest device; its mips are made there too.
        let image = ImageData::new(ImageFormat::R8Unorm, 2048, 2, vec![9; 4096]).unwrap();
        let texture = commands.add_texture(image);
        let material = commands.add_material(MaterialDesc::default());
        renderer.apply(commands).unwrap();
        let mut input = FrameInput::fixed(0, 1.0 / 60.0);
        let report = frame(&mut renderer, &mut input).unwrap();
        assert!(report.presented());
        assert!(renderer.assets().mesh(mesh).is_some());
        assert!(renderer.assets().texture(texture).is_some());
        assert!(renderer.assets().material(material).is_some());
        match &report.warnings[..] {
            [] => assert_eq!(missing, 0),
            [RenderWarning::LimitsReduced { limits }] => assert_eq!(limits.len(), missing),
            other => panic!("{other:?}"),
        }
        let report = frame(&mut renderer, &mut input).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let _ = target(&mut renderer);
    }
}

#[test]
fn content_over_a_reduced_limit_fails_alone() {
    let desc = RendererDescriptor::default();
    let mut renderer = Renderer::new(&adapter(vulkan_minimum()), &desc, Vec::new()).unwrap();
    let mut commands = renderer.commands();
    let image = ImageData::new(ImageFormat::R8Unorm, 8192, 1, vec![0; 8192]).unwrap();
    let texture = commands.add_texture(image);
    renderer.apply(commands).unwrap();
    let report = frame(&mut renderer, &mut FrameInput::fixed(0, 0.1)).unwrap();
    assert!(renderer.assets().texture(texture).is_none());
    let failed = |w: &RenderWarning| matches!(w, RenderWarning::AssetFailed { .. });
    assert!(report.warnings.iter().any(failed), "{:?}", report.warnings);
}

#[test]
fn a_device_below_the_minimum_is_refused_by_name() {
    type Lower = fn(&mut Limits);
    let cases: [(&str, u64, u64, Lower); 3] = [
        ("max_storage_buffers_per_shader_stage", 3, 2, |l| {
            l.max_storage_buffers_per_shader_stage = 2;
        }),
        ("max_storage_buffer_binding_size", 65536, 65535, |l| {
            l.max_storage_buffer_binding_size = 65535;
        }),
        ("min_uniform_buffer_offset_alignment", 256, 512, |l| {
            l.min_uniform_buffer_offset_alignment = 512;
        }),
    ];
    for (limit, required, available, lower) in cases {
        let mut limits = Limits::default();
        lower(&mut limits);
        let adapter = adapter(limits);
        let named = |error: RenderError| match error {
            RenderError::UnsupportedDevice {
                limit,
                required,
                available,
                ..
            } => (limit, required, available),
            other => panic!("{other}"),
        };
        let expected = (limit, required, available);
        let refused = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new());
        assert_eq!(named(refused.unwrap_err()), expected);
        // The same for a device somebody else made, and for limits asked for by hand.
        let device = DeviceRequirements::new(limits, DeviceFeatures::empty())
            .request(&adapter, &RendererDescriptor::default())
            .unwrap();
        let refused = Renderer::from_device(
            device,
            &RendererDescriptor::default(),
            Vec::new(),
            BindingBudget::default(),
        );
        assert_eq!(named(refused.unwrap_err()), expected);
    }
    // Limits asked for by hand stay mandatory.
    let desc = RendererDescriptor {
        required_limits: Some(Limits::default()),
        ..RendererDescriptor::default()
    };
    let refused = Renderer::new(&adapter(vulkan_minimum()), &desc, Vec::new());
    assert!(matches!(
        refused,
        Err(RenderError::Rhi(RhiError::LimitExceeded { .. }))
    ));
}

#[test]
fn an_adapter_with_more_is_asked_for_the_defaults() {
    let mut more = Limits::default();
    more.max_texture_dimension_2d = 16384;
    more.min_uniform_buffer_offset_alignment = 64;
    more.max_storage_buffers_per_shader_stage = 16;
    let adapter = adapter(more);
    let desc = RendererDescriptor::default();
    let renderer = Renderer::new(&adapter, &desc, Vec::new()).unwrap();
    assert_eq!(*renderer.device().limits(), Limits::default());
    // Another user's needs come on top, whichever side is first.
    let mut wants = DeviceRequirements::minimum().limits;
    wants.max_storage_buffers_per_shader_stage = 12;
    wants.min_uniform_buffer_offset_alignment = 128;
    let solver = DeviceRequirements::new(wants, DeviceFeatures::empty());
    let own = DeviceRequirements::renderer(&adapter, &desc, BindingBudget::default()).unwrap();
    let joined = own.and(&solver);
    assert_eq!(joined, solver.and(&own));
    assert_eq!(joined.limits.max_storage_buffers_per_shader_stage, 12);
    assert_eq!(joined.limits.min_uniform_buffer_offset_alignment, 128);
    assert_eq!(joined.limits.max_texture_dimension_2d, 8192);
    assert!(joined.request(&adapter, &desc).is_ok());
}

/// Adds a view of a surface and reads a buffer it does not own in a compute pass there.
#[derive(Default)]
struct Reader {
    surface: Option<SurfaceId>,
    foreign: Option<Buffer>,
    layout: Option<BindGroupLayout>,
    epochs: Vec<u64>,
}

impl RenderFeature for Reader {
    fn name(&self) -> &'static str {
        "reader"
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.foreign = None;
        let (device, _) = cx.pipeline_parts();
        self.layout = Some(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        })?);
        Ok(())
    }
    fn extract(
        &mut self,
        cx: &mut pragma_renderer_core::ExtractContext<'_>,
    ) -> Result<(), RenderError> {
        if let Some(surface) = cx.commands::<SurfaceId>().last() {
            self.surface = Some(surface);
        }
        if let Some(buffer) = cx.commands::<Option<Buffer>>().last() {
            self.foreign = buffer;
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.epochs.push(cx.device_epoch());
        if let Some(surface) = self.surface {
            cx.add_view(ViewDesc::new(
                RenderTarget::Surface(surface),
                Default::default(),
                Default::default(),
                pragma_renderer_core::pragma_math::Mat4::perspective_infinite_reverse_rh(
                    1.0, 1.0, 0.1,
                ),
            ));
        }
        Ok(())
    }
    fn build(&self, graph: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        let (Some(buffer), Some(layout)) = (self.foreign, self.layout) else {
            return Ok(());
        };
        let mut pass = graph.compute_pass("read");
        pass.side_effects();
        let binding = GraphBinding::ExternalBuffer(BufferBinding {
            buffer,
            offset: 0,
            size: None,
        });
        let group = pass.bind_group(layout, &[(0, binding)]);
        pass.record(move |ctx, _| ctx.bind_group(group).map(drop));
        Ok(())
    }
}

fn foreign(device: &mut Device) -> Buffer {
    let desc = BufferDescriptor {
        label: Some("foreign"),
        size: 256,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    };
    device.create_buffer(&desc).unwrap()
}

fn show(renderer: &mut Renderer, buffer: Option<Buffer>) {
    let mut commands = renderer.commands();
    commands.push(buffer);
    renderer.apply(commands).unwrap();
}

#[test]
fn a_foreign_buffer_is_bound_released_and_survives_a_loss_by_its_owner() {
    let adapter = adapter(Limits::default());
    let (desc, budget) = (RendererDescriptor::default(), BindingBudget::default());
    let needs = DeviceRequirements::renderer(&adapter, &desc, budget).unwrap();
    let device = needs.request(&adapter, &desc).unwrap();
    let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Reader::default())];
    let mut renderer = Renderer::from_device(device, &desc, features, budget).unwrap();
    let mut input = FrameInput::fixed(0, 1.0 / 60.0);
    let surface = target(&mut renderer);
    let mut commands = renderer.commands();
    commands.push(surface);
    renderer.apply(commands).unwrap();

    let buffer = foreign(renderer.device_mut());
    show(&mut renderer, Some(buffer));
    assert!(
        frame(&mut renderer, &mut input)
            .unwrap()
            .quarantined
            .is_empty()
    );
    // Bound: the owner cannot destroy it before the renderer lets go.
    assert!(matches!(
        renderer.device_mut().destroy_buffer(buffer),
        Err(RhiError::ResourceInUse { .. })
    ));
    renderer.release_external_buffer(buffer);
    renderer.device_mut().destroy_buffer(buffer).unwrap();

    // The feature was not told: its failure, not the frame's.
    let report = frame(&mut renderer, &mut input).unwrap();
    assert_eq!(report.quarantined, ["reader"]);
    let buffer = foreign(renderer.device_mut());
    show(&mut renderer, Some(buffer));
    assert!(renderer.retry_feature("reader").unwrap());
    assert!(frame(&mut renderer, &mut input).unwrap().presented());

    // A loss that the other user meets first.
    assert_eq!(renderer.device_epoch(), 0);
    assert!(
        renderer
            .recover_with_device(needs.request(&adapter, &desc).unwrap())
            .is_err()
    );
    renderer.simulate_device_loss();
    let submitted = renderer
        .device_mut()
        .submit([CommandEncoder::new(None).finish()]);
    assert_eq!(submitted.unwrap_err(), RhiError::DeviceLost);
    // A lost or too small replacement changes nothing; the next try works.
    let mut lost = needs.request(&adapter, &desc).unwrap();
    lost.simulate_device_loss();
    assert!(
        renderer
            .recover_with_device(lost)
            .unwrap_err()
            .is_device_lost()
    );
    renderer
        .recover_with_device(needs.request(&adapter, &desc).unwrap())
        .unwrap();
    assert_eq!(renderer.device_epoch(), 1);
    let report = frame(&mut renderer, &mut input).unwrap();
    assert!(report.presented() && report.quarantined.is_empty());
    // The handle of the lost device is no handle of the new one.
    assert!(renderer.device_mut().destroy_buffer(buffer).is_err());
    let buffer = foreign(renderer.device_mut());
    show(&mut renderer, Some(buffer));
    assert!(frame(&mut renderer, &mut input).unwrap().presented());
}

/// Takes modules in `init`; keeps, releases or fails.
struct Modules {
    name: &'static str,
    fail: bool,
    release: bool,
    seen: std::sync::Arc<std::sync::Mutex<Vec<ShaderModule>>>,
}

impl RenderFeature for Modules {
    fn name(&self) -> &'static str {
        self.name
    }
    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }
    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&SHADERS)?;
        let module = cx.shader_module("test::surface")?;
        self.seen.lock().unwrap().push(module);
        if std::mem::take(&mut self.fail) {
            return Err(RenderError::invalid("test", "fails once"));
        }
        if self.release {
            cx.release_shader_module(module)?;
        }
        Ok(())
    }
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        Ok(())
    }
    fn build(&self, _: &mut RenderGraphBuilder, _: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }
}

#[test]
fn features_share_a_module_and_a_failed_one_gives_it_back() {
    let adapter = adapter(Limits::default());
    let seen = std::sync::Arc::default();
    let feature = |name, fail, release| -> Box<dyn RenderFeature> {
        Box::new(Modules {
            name,
            fail,
            release,
            seen: std::sync::Arc::clone(&seen),
        })
    };
    let live = |r: &Renderer| r.device().live(ResourceKind::ShaderModule);
    let desc = RendererDescriptor::default();
    let base = live(&Renderer::new(&adapter, &desc, Vec::new()).unwrap());

    let features = vec![feature("a", false, true)];
    assert_eq!(
        live(&Renderer::new(&adapter, &desc, features).unwrap()),
        base
    );

    seen.lock().unwrap().clear();
    let features = vec![
        feature("keeps", false, false),
        feature("fails", true, false),
    ];
    let mut renderer = Renderer::new(&adapter, &desc, features).unwrap();
    assert_eq!(live(&renderer), base + 1);
    assert!(renderer.retry_feature("fails").unwrap());
    assert_eq!(live(&renderer), base + 1);
    let modules = seen.lock().unwrap().clone();
    assert_eq!(modules.len(), 3);
    assert!(modules.iter().all(|m| Some(m) == modules.first()));

    renderer.simulate_device_loss();
    renderer.recover(&adapter).unwrap();
    assert_eq!(live(&renderer), base + 1);
}
