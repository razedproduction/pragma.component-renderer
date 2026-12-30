//! The UI path as a render feature: texture pages, retained layers, the overlay pass.

use std::collections::HashMap;

use pragma_math::{Rect, Vec2};
use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlendState,
    ColorTargetState, ColorWrites, Device, Extent3d, FilterMode, FragmentState, IndexFormat,
    MultisampleState, Origin3d, PipelineLayout, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, RhiError, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModule, ShaderStages, TexelCopyBufferLayout, TexelCopyTextureInfo,
    Texture, TextureDescriptor, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension, VertexBufferLayout, VertexState, VertexStepMode,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DrawState, ExtractContext, IdTable, ImageData, InitContext,
    ObjectId, Output, OverlayTarget, PrepareContext, RenderError, RenderFeature,
    RenderGraphBuilder, RenderTarget, RingUse, SurfaceId, TextureId, ViewDesc,
};

use crate::ui::{
    UiCommand, UiFilter, UiFrame, UiTexture, UiTextureDesc, UiTextureFormat, UiTextureId, UiVertex,
};

/// Bytes of a layer's screen transform in the ring (group 3).
const SCREEN_SIZE: u32 = 16;

/// How a texture's texels become linear premultiplied color: one fragment entry each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    /// sRGB-encoded premultiplied (an `Rgba8Srgb` page, stored as unorm and decoded).
    Srgb,
    /// Linear premultiplied (an `Rgba8Linear` page, the white texel).
    Linear,
    /// One channel of coverage.
    Coverage,
    /// Straight alpha, decoded by the hardware (texture assets).
    Straight,
}

impl Kind {
    const fn entry(self, encode: bool) -> &'static str {
        match (self, encode) {
            (Self::Srgb, false) => "fs_srgb",
            (Self::Linear, false) => "fs_linear",
            (Self::Coverage, false) => "fs_coverage",
            (Self::Straight, false) => "fs_straight",
            (Self::Srgb, true) => "fs_srgb_encode",
            (Self::Linear, true) => "fs_linear_encode",
            (Self::Coverage, true) => "fs_coverage_encode",
            (Self::Straight, true) => "fs_straight_encode",
        }
    }

    const fn of(format: UiTextureFormat) -> Self {
        match format {
            UiTextureFormat::Rgba8Srgb => Self::Srgb,
            UiTextureFormat::Coverage => Self::Coverage,
            UiTextureFormat::Rgba8Linear => Self::Linear,
        }
    }

    const fn code(self) -> u32 {
        match self {
            Self::Srgb => 0,
            Self::Linear => 1,
            Self::Coverage => 2,
            Self::Straight => 3,
        }
    }
}

/// GPU objects shared by every page and pipeline.
#[derive(Debug, Clone, Copy)]
struct Shared {
    module: ShaderModule,
    page_layout: BindGroupLayout,
    pipeline_layout: PipelineLayout,
    empty_group: BindGroup,
    linear: Sampler,
    nearest: Sampler,
    white: Page,
    missing: Page,
}

impl Shared {
    const fn sampler(&self, filter: UiFilter) -> Sampler {
        match filter {
            UiFilter::Nearest => self.nearest,
            _ => self.linear,
        }
    }
}

/// A texture page on the GPU.
#[derive(Debug, Clone, Copy)]
struct Page {
    desc: UiTextureDesc,
    texture: Texture,
    view: TextureView,
    group: BindGroup,
}

/// A texture asset's bind group, rebuilt when the asset is replaced.
#[derive(Debug, Clone, Copy)]
struct AssetGroup {
    revision: u64,
    group: BindGroup,
    used: bool,
}

/// One draw of the overlay pass.
#[derive(Debug, Clone, Copy)]
struct Draw {
    pipeline: RenderPipeline,
    group: BindGroup,
    /// `[x, y, width, height]` in surface pixels, non-empty.
    scissor: [u32; 4],
    first_index: u32,
    index_count: u32,
    base_vertex: i32,
    vertices: (u64, u64),
    indices: (u64, u64),
    screen: u32,
}

/// The draws of one surface.
#[derive(Debug, Default)]
struct TargetDraws {
    surface: Option<SurfaceId>,
    size: (u32, u32),
    empty_group: Option<BindGroup>,
    draws: Vec<Draw>,
}

/// This frame's draws of the UI path, read by its overlay passes.
#[derive(Debug, Default)]
struct UiFrameData {
    targets: Vec<TargetDraws>,
    /// How many entries of `targets` are this frame's.
    used: usize,
}

/// The UI path as a render feature (`"ui"`, optional; DECISIONS.md #35, #55): indexed textured
/// triangle lists with a scissor rectangle per batch, drawn after post-processing at each
/// surface's native resolution, alpha-blended (premultiplied) over what the views left.
///
/// Fed by [`UiCommands`](crate::UiCommands): texture pages (glyph atlases, icon sheets, images;
/// created, partially updated and freed by commands) and [`UiFrame`]s — the retained content of
/// a layer of a surface, replaced whenever the UI changes. A failure quarantines only the UI;
/// the scene keeps rendering.
///
/// The slice's internals (editor slice R2): every layer's vertices and indices go through the
/// per-frame ring each frame; one draw per batch, the pipeline switched only between page kinds.
///
/// ```
/// use pragma_renderer_2d::{ui_color, UiCommands, UiFrame, UiRenderer, UiTexture, UiVertex};
/// use pragma_renderer_core::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
/// use pragma_renderer_core::{FrameInput, LinearRgba, RenderTarget, Renderer, RendererDescriptor, SurfaceDesc};
/// use pragma_math::{Rect, Vec2};
///
/// let instance = Instance::new(&InstanceDescriptor::null());
/// let adapter = instance.adapters().remove(0);
/// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), vec![Box::new(UiRenderer::new())])?;
/// let window = renderer.add_offscreen_surface(&SurfaceDesc { width: 64, height: 64, ..SurfaceDesc::default() })?;
///
/// let red = ui_color(LinearRgba::new(1.0, 0.0, 0.0, 0.5));
/// let quad = [(0.0, 0.0), (32.0, 0.0), (32.0, 32.0), (0.0, 32.0)]
///     .map(|(x, y)| UiVertex::new(Vec2::new(x, y), Vec2::ZERO, red));
/// let mut frame = UiFrame::new(RenderTarget::Surface(window));
/// frame.push_mesh(UiTexture::White, None, &quad, &[0, 1, 2, 0, 2, 3])?;
/// // Clipped away entirely: not drawn, counted.
/// let outside = Rect::from_min_size(Vec2::new(100.0, 100.0), Vec2::new(8.0, 8.0));
/// frame.push_mesh(UiTexture::White, Some(outside), &quad, &[0, 1, 2])?;
/// let mut commands = renderer.commands();
/// commands.set_ui(frame);
/// renderer.apply(commands)?;
///
/// let pool = ThreadPool::new(PoolConfig::default().with_workers(1))?;
/// let report = renderer.render(&pool, &FrameInput::fixed(0, 1.0 / 60.0))?;
/// assert!(report.presented() && report.warnings.is_empty());
/// assert_eq!((report.counters.ui_batches, report.counters.ui_culled_batches), (1, 1));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct UiRenderer {
    shared: Option<Shared>,
    pipelines: Vec<((TextureFormat, Kind), RenderPipeline)>,
    pages: IdTable<UiTextureId, Page>,
    backups: IdTable<UiTextureId, (UiTextureDesc, Vec<u8>)>,
    /// Page commands drained at extract, applied with the device at prepare.
    pending: Vec<UiCommand>,
    /// The retained layers, sorted by (target, layer).
    layers: Vec<UiFrame>,
    assets: HashMap<TextureId, AssetGroup>,
    /// This frame's targets (memory reused across frames).
    targets: Vec<RenderTarget>,
    /// The longest side of a texture on the device.
    longest: u32,
    /// The mirrors took something that the pages on the device do not have.
    behind: bool,
    /// The pages that the program has, also those that could not be made.
    live: IdTable<UiTextureId, ()>,
}

impl UiRenderer {
    /// A UI path without pages or layers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of live texture pages and of retained layers.
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        (self.pages.len(), self.layers.len())
    }

    fn shared(&self) -> Result<Shared, RenderError> {
        self.shared
            .ok_or(RenderError::invalid("ui feature", "not initialized"))
    }

    /// The device submits its uploads first. An error says that those are lost, so it is passed on: what is uploaded
    /// afterwards would hide that (DECISIONS.md #262).
    fn destroy_page(device: &mut Device, page: Page) -> Result<(), RenderError> {
        let _ = device.destroy_bind_group(page.group);
        let _ = device.destroy_texture_view(page.view);
        device.destroy_texture(page.texture).map_err(|error| {
            // Nothing waits any more, so this one gets through.
            let _ = device.destroy_texture(page.texture);
            error.into()
        })
    }

    /// Applies the page commands of this frame, in order. Content errors become warnings.
    ///
    /// The mirrors take every command, also after the device failed: the next frame or
    /// [`RenderFeature::init`] restores the pages from them. The first failure is returned.
    fn apply_pages(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let shared = self.shared()?;
        let mut result = if self.behind {
            self.restore(cx.device(), &shared)
        } else {
            Ok(())
        };
        for command in std::mem::take(&mut self.pending) {
            let applied = match command {
                UiCommand::CreateTexture(id, desc, initial) => {
                    let mut applied = self.create(cx, &shared, id, desc, result.is_ok());
                    if let (Some(image), true) = (initial, self.backups.contains(id)) {
                        let ready = result.is_ok() && applied.is_ok();
                        applied = applied.and(self.write_region(cx, id, (0, 0), &image, ready));
                    }
                    applied
                }
                UiCommand::UpdateTexture {
                    texture,
                    x,
                    y,
                    image,
                } => self.write_region(cx, texture, (x, y), &image, result.is_ok()),
                UiCommand::FreeTexture(texture) => self.remove(cx.device(), texture),
                _ => Ok(()),
            };
            result = result.and(applied);
        }
        self.behind = result.is_err();
        result
    }

    /// Brings the pages on the device to what the mirrors have.
    fn restore(&mut self, device: &mut Device, shared: &Shared) -> Result<(), RenderError> {
        let gone = |(id, page): (UiTextureId, &Page)| {
            let kept = self.backups.get(id);
            kept.is_none_or(|(desc, _)| *desc != page.desc)
                .then_some(id)
        };
        let gone: Vec<_> = self.pages.iter().filter_map(gone).collect();
        for id in gone {
            if let Some(page) = self.pages.take(id) {
                Self::destroy_page(device, page)?;
            }
        }
        for (id, (desc, pixels)) in self.backups.iter() {
            let page = match self.pages.get(id) {
                Some(page) => *page,
                None => {
                    let (layout, sampler) = (shared.page_layout, shared.sampler(desc.filter));
                    let page = create_page(device, layout, sampler, *desc, "restored ui texture")?;
                    self.pages.insert(id, page)?;
                    page
                }
            };
            device.upload_texture(
                TexelCopyTextureInfo::new(page.texture),
                pixels,
                TexelCopyBufferLayout::default(),
                Extent3d {
                    width: desc.width,
                    height: desc.height,
                    depth_or_array_layers: 1,
                },
            )?;
        }
        Ok(())
    }

    /// Applies a page command to the mirrors alone, while the UI is quarantined: the pages follow when it is back.
    fn mirror(
        &mut self,
        command: UiCommand,
        cx: &mut ExtractContext<'_>,
    ) -> Result<(), RenderError> {
        self.behind = true;
        match command {
            UiCommand::CreateTexture(id, desc, initial) => {
                match blank(desc, self.longest) {
                    Ok(pixels) => {
                        self.backups.insert(id, (desc, pixels))?;
                    }
                    Err(error) => {
                        cx.warn(format!("ui texture page {id:?} not created: {error}"));
                        self.backups.take(id);
                        return Ok(());
                    }
                }
                if let Some(image) = initial {
                    write_mirror(&mut self.backups, id, (0, 0), &image, |m| cx.warn(m))?;
                }
            }
            UiCommand::UpdateTexture {
                texture,
                x,
                y,
                image,
            } => {
                write_mirror(&mut self.backups, texture, (x, y), &image, |m| cx.warn(m))?;
            }
            UiCommand::FreeTexture(id) => {
                self.backups.take(id);
            }
            _ => {}
        }
        Ok(())
    }

    /// Takes page `id` away, here and on the device.
    fn remove(&mut self, device: &mut Device, id: UiTextureId) -> Result<(), RenderError> {
        self.backups.take(id);
        match self.pages.take(id) {
            Some(page) => Self::destroy_page(device, page),
            None => Ok(()),
        }
    }

    /// Makes page `id` anew, black and transparent: its mirror, and the page itself if the device
    /// is `ready`. One that cannot be made is a warning, and there is no page then.
    fn create(
        &mut self,
        cx: &mut PrepareContext<'_>,
        shared: &Shared,
        id: UiTextureId,
        desc: UiTextureDesc,
        ready: bool,
    ) -> Result<(), RenderError> {
        let sampler = shared.sampler(desc.filter);
        let page = if ready {
            let layout = shared.page_layout;
            create_page(cx.device(), layout, sampler, desc, "ui texture page").map(Some)
        } else {
            Ok(None)
        };
        let (page, mut result) = match page {
            Err(error) if error.is_device_lost() => (Ok(None), Err(error)),
            page => (page, Ok(())),
        };
        let limit = cx.device().limits().max_texture_dimension_2d;
        let mut gone = Ok(());
        let made = page.and_then(|page| match blank(desc, limit) {
            Ok(pixels) => Ok((page, pixels)),
            Err(error) => {
                if let Some(page) = page {
                    gone = Self::destroy_page(cx.device(), page);
                }
                Err(error)
            }
        });
        result = result.and(gone);
        match made {
            Ok((page, pixels)) => {
                self.backups.insert(id, (desc, pixels))?;
                if let Some(page) = page
                    && let Some(old) = self.pages.insert(id, page)?
                {
                    result = result.and(Self::destroy_page(cx.device(), old));
                }
            }
            Err(error) => {
                cx.warn(format!("ui texture page {id:?} not created: {error}"));
                result = result.and(self.remove(cx.device(), id));
            }
        }
        result
    }

    /// Writes `image` (level 0) into page `id` at `(x, y)`: into its mirror, and into the page itself
    /// if the device is `ready`. A region outside the page or of another format is dropped with a
    /// warning.
    fn write_region(
        &mut self,
        cx: &mut PrepareContext<'_>,
        id: UiTextureId,
        (x, y): (u32, u32),
        image: &ImageData,
        ready: bool,
    ) -> Result<(), RenderError> {
        let Some(bytes) = write_mirror(&mut self.backups, id, (x, y), image, |m| cx.warn(m))?
        else {
            return Ok(());
        };
        let (width, height) = image.extent();
        if !ready {
            return Ok(());
        }
        let page = *(self.pages.get(id)).ok_or(RenderError::invalid("UI", "missing page"))?;
        cx.capture(bytes);
        cx.device().upload_texture(
            TexelCopyTextureInfo {
                origin: Origin3d { x, y, z: 0 },
                ..TexelCopyTextureInfo::new(page.texture)
            },
            bytes,
            TexelCopyBufferLayout::default(),
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        )?;
        let counters = cx.counters();
        counters.upload_bytes = counters.upload_bytes.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn pipeline(
        &mut self,
        device: &mut Device,
        format: TextureFormat,
        kind: Kind,
    ) -> Result<RenderPipeline, RenderError> {
        if let Some((_, pipeline)) = self
            .pipelines
            .iter()
            .find(|(key, _)| *key == (format, kind))
        {
            return Ok(*pipeline);
        }
        let shared = self.shared()?;
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ui"),
            layout: shared.pipeline_layout,
            vertex: VertexState {
                module: shared.module,
                entry_point: Some("vs"),
                buffers: &[VertexBufferLayout {
                    array_stride: UiVertex::SIZE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &UiVertex::ATTRIBUTES,
                }],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: shared.module,
                entry_point: Some(kind.entry(!format.is_srgb())),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })?;
        self.pipelines
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.pipelines.push(((format, kind), pipeline));
        Ok(pipeline)
    }

    /// The bind group and kind a batch's texture draws with.
    fn texture_group(
        &mut self,
        cx: &mut PrepareContext<'_>,
        shared: &Shared,
        texture: UiTexture,
    ) -> Result<(BindGroup, Kind), RenderError> {
        Ok(match texture {
            UiTexture::Page(id) => match self.pages.get(id) {
                Some(page) => (page.group, Kind::of(page.desc.format)),
                None => (shared.missing.group, Kind::Linear),
            },
            UiTexture::Asset(id) | UiTexture::AssetCoverage(id) => {
                let gpu = *cx.assets().texture_or_fallback(Some(id));
                let current = self.assets.get(&id).copied();
                let group = match current {
                    Some(entry) if entry.revision == gpu.revision => entry.group,
                    _ => {
                        if let Some(entry) = current {
                            let _ = cx.device().destroy_bind_group(entry.group);
                        }
                        page_group(cx.device(), shared.page_layout, gpu.view, shared.linear)?
                    }
                };
                self.assets.insert(
                    id,
                    AssetGroup {
                        revision: gpu.revision,
                        group,
                        used: true,
                    },
                );
                match texture {
                    UiTexture::AssetCoverage(_) => (group, Kind::Coverage),
                    _ => (group, Kind::Straight),
                }
            }
            _ => (shared.white.group, Kind::Linear),
        })
    }
}

impl UiRenderer {
    /// Gives back the pages and what belongs to them: `init` may have failed among them. Those of a lost device are gone.
    fn release(&mut self, device: &mut Device) -> Result<(), RenderError> {
        for asset in std::mem::take(&mut self.assets).into_values() {
            let _ = device.destroy_bind_group(asset.group);
        }
        let shared = self.shared.take();
        let own = shared
            .iter()
            .flat_map(|shared| [shared.white, shared.missing]);
        let mut lost = Ok(());
        for page in own.chain(self.pages.iter().map(|(_, page)| *page)) {
            // Those of another device are stale here.
            match Self::destroy_page(device, page) {
                Err(RenderError::Rhi(
                    RhiError::StaleHandle { .. } | RhiError::ForeignHandle { .. },
                )) => {}
                gone => lost = lost.and(gone),
            }
        }
        self.pages = IdTable::new();
        lost
    }
}

impl RenderFeature for UiRenderer {
    fn name(&self) -> &'static str {
        "ui"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        self.release(cx.device())?;
        self.longest = cx.device().limits().max_texture_dimension_2d;
        cx.shaders().add_package(&crate::SHADERS)?;
        // Kept: a target of another format needs more pipelines.
        let module = cx.shader_module("pragma::ui")?;
        let draw_layout = cx.layouts().draw;
        let device = cx.device();
        let empty_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("ui empty (groups 0, 1)"),
            entries: &[],
        })?;
        let page_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("ui page (group 2)"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
            ],
        })?;
        // Groups 0 and 1 of the convention (view, pass) are empty: overlays have no view.
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("ui"),
            bind_group_layouts: &[empty_layout, empty_layout, page_layout, draw_layout],
        })?;
        let empty_group = device.create_bind_group(
            empty_layout,
            &BindGroupDescriptor {
                label: Some("ui empty"),
                entries: &[],
            },
        )?;
        let sampler = |device: &mut Device, filter: FilterMode, label: &'static str| {
            device.create_sampler(&SamplerDescriptor {
                label: Some(label),
                address_mode_u: AddressMode::ClampToEdge,
                address_mode_v: AddressMode::ClampToEdge,
                address_mode_w: AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: FilterMode::Nearest,
                ..SamplerDescriptor::default()
            })
        };
        let linear = sampler(device, FilterMode::Linear, "ui linear")?;
        let nearest = sampler(device, FilterMode::Nearest, "ui nearest")?;
        let solid = |device: &mut Device, texel: [u8; 4], label| {
            let desc = UiTextureDesc::new(UiTextureFormat::Rgba8Linear, 1, 1)
                .with_filter(UiFilter::Nearest);
            let page = create_page(device, page_layout, nearest, desc, label)?;
            device.upload_texture(
                TexelCopyTextureInfo::new(page.texture),
                &texel,
                TexelCopyBufferLayout::default(),
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            )?;
            Ok::<Page, RenderError>(page)
        };
        let white = solid(device, [255; 4], "ui white")?;
        let missing = solid(device, [255, 0, 255, 255], "ui missing")?;
        // A device recovered: every GPU object is new.
        let shared = Shared {
            module,
            page_layout,
            pipeline_layout,
            empty_group,
            linear,
            nearest,
            white,
            missing,
        };
        self.shared = Some(shared);
        self.pipelines.clear();
        self.behind = true;
        self.restore(device, &shared)?;
        self.behind = false;
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let commands: Vec<UiCommand> = cx.commands::<UiCommand>().collect();
        let (mut result, mut stale) = (Ok(()), 0u32);
        if !cx.is_active() {
            for command in std::mem::take(&mut self.pending) {
                result = result.and(self.mirror(command, cx));
            }
        }
        for command in commands {
            // One that fails is no reason to lose the others.
            result = result.and(self.take(command, cx, &mut stale));
        }
        cx.stale_ids(UiTextureId::KIND, stale);
        result
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let shared = self.shared()?;
        self.apply_pages(cx)?;
        for entry in self.assets.values_mut() {
            entry.used = false;
        }
        let mut data = cx.table().remove::<UiFrameData>().unwrap_or_default();
        data.used = 0;
        let (mut drawn, mut culled, mut triangles) = (0u32, 0u32, 0u64);
        let mut targets = std::mem::take(&mut self.targets);
        targets.clear();
        targets.extend(cx.targets());
        let layers = std::mem::take(&mut self.layers);
        let gone = layers.iter().filter(|layer| !cx.has_target(layer.target()));
        let gone = u32::try_from(gone.count()).unwrap_or(u32::MAX);
        let reason = RenderError::invalid("render target", "removed");
        cx.skipped("UI layers", gone, reason);
        let result = (|| {
            for &target in &targets {
                let RenderTarget::Surface(surface) = target else {
                    continue;
                };
                let (Some(size), Some(format)) = (cx.target_size(target), cx.target_format(target))
                else {
                    continue;
                };
                let mut draws = data
                    .targets
                    .get_mut(data.used)
                    .map(|t| std::mem::take(&mut t.draws))
                    .unwrap_or_default();
                draws.clear();
                for frame in layers.iter().filter(|l| l.target() == target) {
                    let mut capture = [0u8; 8];
                    ByteWriter::new(&mut capture).put(&frame.layer().to_le_bytes());
                    cx.capture(&capture);
                    if frame.batches().is_empty() || frame.indices().is_empty() {
                        culled = culled.saturating_add(
                            u32::try_from(frame.batches().len()).unwrap_or(u32::MAX),
                        );
                        continue;
                    }
                    let layer = self.prepare_layer(cx, &shared, frame, size, format, &mut draws)?;
                    drawn = drawn.saturating_add(layer.0);
                    culled = culled.saturating_add(layer.1);
                    triangles = triangles.saturating_add(layer.2);
                }
                if draws.is_empty() {
                    continue;
                }
                let entry = TargetDraws {
                    surface: Some(surface),
                    size,
                    empty_group: Some(shared.empty_group),
                    draws,
                };
                match data.targets.get_mut(data.used) {
                    Some(slot) => *slot = entry,
                    None => {
                        data.targets
                            .try_reserve(1)
                            .map_err(|_| RenderError::out_of_memory(1))?;
                        data.targets.push(entry);
                    }
                }
                data.used = data.used.saturating_add(1);
            }
            Ok::<(), RenderError>(())
        })();
        self.layers = layers;
        self.targets = targets;
        // Asset bind groups no batch uses any more free their GPU side.
        let device = cx.device();
        self.assets.retain(|_, entry| {
            if entry.used {
                return true;
            }
            let _ = device.destroy_bind_group(entry.group);
            false
        });
        let counters = cx.counters();
        counters.draws = counters.draws.saturating_add(drawn);
        counters.triangles = counters.triangles.saturating_add(triangles);
        counters.ui_batches = counters.ui_batches.saturating_add(drawn);
        counters.ui_culled_batches = counters.ui_culled_batches.saturating_add(culled);
        cx.table().insert(data);
        result
    }

    fn build(&self, _graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        Ok(())
    }

    fn build_overlay(
        &self,
        graph: &mut RenderGraphBuilder,
        target: &OverlayTarget,
    ) -> Result<(), RenderError> {
        let surface = target.surface();
        if !self.layers.iter().any(|l| l.target() == target.target()) {
            return Ok(());
        }
        let output = graph.slot::<Output>()?;
        let mut pass = graph.raster_pass("ui");
        let output = pass.write_color(output, ColorLoad::Load);
        pass.record(move |ctx, rp| {
            let data = ctx.data::<UiFrameData>()?;
            let Some(draws) = data
                .targets
                .iter()
                .take(data.used)
                .find(|t| t.surface == Some(surface))
            else {
                // Every batch of the surface was culled this frame.
                return Ok(());
            };
            let empty = draws
                .empty_group
                .ok_or_else(RenderError::missing_frame_data::<UiFrameData>)?;
            let (width, height) = draws.size;
            rp.set_viewport(0.0, 0.0, width as f32, height as f32, 0.0, 1.0);
            let mut state = DrawState::new(ctx);
            state.bind_group(rp, 0, empty, &[]);
            state.bind_group(rp, 1, empty, &[]);
            for draw in &draws.draws {
                let ring = ctx.ring_buffer();
                state.pipeline(rp, draw.pipeline);
                state.bind_group(rp, 2, draw.group, &[]);
                state.bind_group(rp, 3, ctx.draw_bind_group(), &[draw.screen]);
                state.vertex_buffer(rp, ring, draw.vertices.0, Some(draw.vertices.1));
                state.index_buffer(
                    rp,
                    ring,
                    IndexFormat::Uint32,
                    draw.indices.0,
                    Some(draw.indices.1),
                );
                let [x, y, w, h] = draw.scissor;
                rp.set_scissor_rect(x, y, w, h);
                let end = draw.first_index.saturating_add(draw.index_count);
                rp.draw_indexed(draw.first_index..end, draw.base_vertex, 0..1);
            }
            Ok(())
        });
        graph.set_slot::<Output>(output);
        Ok(())
    }
}

impl UiRenderer {
    /// Takes over a command. Counts in `stale` what is about a page that is gone.
    fn take(
        &mut self,
        command: UiCommand,
        cx: &mut ExtractContext<'_>,
        stale: &mut u32,
    ) -> Result<(), RenderError> {
        match command {
            UiCommand::SetFrame(frame) if !matches!(frame.target(), RenderTarget::Surface(_)) => {
                let reason = "it is a texture: UI is drawn on surfaces";
                cx.skipped("UI layers", 1, RenderError::invalid("UI target", reason));
            }
            UiCommand::SetFrame(frame) => {
                let key = (frame.target(), frame.layer());
                match self
                    .layers
                    .binary_search_by(|l| layer_key(l).cmp(&layer_order(key)))
                {
                    Ok(at) => {
                        if let Some(slot) = self.layers.get_mut(at) {
                            *slot = *frame;
                        }
                    }
                    Err(at) => {
                        self.layers
                            .try_reserve(1)
                            .map_err(|_| RenderError::out_of_memory(1))?;
                        self.layers.insert(at, *frame);
                    }
                }
            }
            UiCommand::ClearLayer(target, layer) => {
                self.layers
                    .retain(|l| (l.target(), l.layer()) != (target, layer));
            }
            UiCommand::ClearTarget(target) => self.layers.retain(|l| l.target() != target),
            page => {
                let known = match &page {
                    UiCommand::CreateTexture(id, ..) => {
                        let known = self.live.admits(*id);
                        if known {
                            self.live.insert(*id, ())?;
                        }
                        known
                    }
                    UiCommand::UpdateTexture { texture, .. } => self.live.contains(*texture),
                    UiCommand::FreeTexture(id) => {
                        let known = self.live.remove(*id).is_some();
                        if known {
                            cx.ids().release(*id);
                        }
                        known
                    }
                    _ => true,
                };
                if !known {
                    *stale = stale.saturating_add(1);
                    return Ok(());
                }
                if !cx.is_active() {
                    return self.mirror(page, cx);
                }
                self.pending
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(1))?;
                self.pending.push(page);
            }
        }
        Ok(())
    }

    /// Uploads one layer to the ring and appends its draws; returns (drawn, culled, triangles).
    fn prepare_layer(
        &mut self,
        cx: &mut PrepareContext<'_>,
        shared: &Shared,
        frame: &UiFrame,
        (width, height): (u32, u32),
        format: TextureFormat,
        draws: &mut Vec<Draw>,
    ) -> Result<(u32, u32, u64), RenderError> {
        let (layout_w, layout_h) = frame.layout_size().unwrap_or((width, height));
        let scale = frame.scale();
        // Layout pixels to surface pixels (stretching a frame laid out before a resize).
        let to_surface = Vec2::new(
            scale * width as f32 / layout_w.max(1) as f32,
            scale * height as f32 / layout_h.max(1) as f32,
        );
        // Layout pixels to clip space: x right, y up.
        let mut screen = [0u8; SCREEN_SIZE as usize];
        ByteWriter::new(&mut screen).f32s(&[
            2.0 * to_surface.x / width as f32,
            -2.0 * to_surface.y / height as f32,
            -1.0,
            1.0,
        ]);
        let screen = cx.ring().write(&screen, RingUse::Draw)?;

        let vertex_bytes =
            u32::try_from((frame.vertices().len() as u64).saturating_mul(UiVertex::SIZE))
                .map_err(|_| RenderError::out_of_memory(frame.vertices().len()))?;
        let (vertices, out) = cx.ring().alloc(vertex_bytes, RingUse::Vertex)?;
        for (chunk, vertex) in out
            .as_chunks_mut::<{ UiVertex::SIZE as usize }>()
            .0
            .iter_mut()
            .zip(frame.vertices())
        {
            *chunk = vertex.to_bytes();
        }
        let index_bytes = u32::try_from(frame.indices().len().saturating_mul(4))
            .map_err(|_| RenderError::out_of_memory(frame.indices().len()))?;
        let (indices, out) = cx.ring().alloc(index_bytes, RingUse::Index)?;
        for (chunk, index) in out.as_chunks_mut::<4>().0.iter_mut().zip(frame.indices()) {
            *chunk = index.to_le_bytes();
        }

        let surface_rect = Rect::from_min_max(Vec2::ZERO, Vec2::new(width as f32, height as f32));
        let (mut drawn, mut culled, mut triangles) = (0u32, 0u32, 0u64);
        for batch in frame.batches() {
            let clip = match batch.scissor {
                None => Some(surface_rect),
                // An empty rectangle stays empty: rounding out would make it a pixel.
                Some(rect) => Some(Rect::from_min_max(
                    rect.min * to_surface,
                    rect.max * to_surface,
                ))
                .filter(|scaled| !scaled.is_empty())
                .and_then(|scaled| scaled.round_out().intersect(surface_rect)),
            };
            let base_vertex = i32::try_from(batch.base_vertex).ok();
            let (Some(clip), Some(base_vertex)) = (clip.filter(|r| !r.is_empty()), base_vertex)
            else {
                culled = culled.saturating_add(1);
                continue;
            };
            if batch.index_count == 0 {
                culled = culled.saturating_add(1);
                continue;
            }
            // Whole pixels within the surface after `round_out` and the intersection.
            let scissor = [
                clip.min.x as u32,
                clip.min.y as u32,
                clip.width() as u32,
                clip.height() as u32,
            ];
            let (group, kind) = self.texture_group(cx, shared, batch.texture)?;
            let pipeline = self.pipeline(cx.device(), format, kind)?;
            draws
                .try_reserve(1)
                .map_err(|_| RenderError::out_of_memory(1))?;
            draws.push(Draw {
                pipeline,
                group,
                scissor,
                first_index: batch.first_index,
                index_count: batch.index_count,
                base_vertex,
                vertices: (vertices.offset_u64(), vertices.size_u64().max(4)),
                indices: (indices.offset_u64(), indices.size_u64()),
                screen: screen.offset,
            });
            drawn = drawn.saturating_add(1);
            triangles = triangles.saturating_add(u64::from(batch.index_count / 3));
            // The draw stream, without GPU handles: texture identity, kind, scissor, range.
            let texture_bits = match batch.texture {
                UiTexture::Page(id) => id.raw().to_bits(),
                UiTexture::Asset(id) | UiTexture::AssetCoverage(id) => id.raw().to_bits(),
                _ => u64::MAX,
            };
            let mut key = [0u8; 40];
            let mut w = ByteWriter::new(&mut key);
            w.put(&texture_bits.to_le_bytes());
            w.u32(kind.code());
            for value in scissor {
                w.u32(value);
            }
            w.u32(batch.first_index);
            w.u32(batch.index_count);
            w.u32(batch.base_vertex);
            cx.capture(&key);
        }
        Ok((drawn, culled, triangles))
    }
}

/// The sort key of a layer: its target's id bits, then its layer.
fn layer_key(frame: &UiFrame) -> (u64, i32) {
    layer_order((frame.target(), frame.layer()))
}

fn layer_order((target, layer): (RenderTarget, i32)) -> (u64, i32) {
    match target {
        RenderTarget::Surface(surface) => (surface.raw().to_bits(), layer),
        // There are none: `take` refuses them.
        _ => (u64::MAX, layer),
    }
}

fn page_group(
    device: &mut Device,
    layout: BindGroupLayout,
    view: TextureView,
    sampler: Sampler,
) -> Result<BindGroup, RenderError> {
    Ok(device.create_bind_group(
        layout,
        &BindGroupDescriptor {
            label: Some("ui page"),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(sampler),
                },
            ],
        },
    )?)
}

/// Creates a page's texture, view and bind group. `Rgba8Srgb` pages are stored as unorm and
/// decoded in the shader, like vertex colors (premultiplied in sRGB, DECISIONS.md #55).
fn create_page(
    device: &mut Device,
    layout: BindGroupLayout,
    sampler: Sampler,
    desc: UiTextureDesc,
    label: &'static str,
) -> Result<Page, RenderError> {
    let format = match desc.format {
        UiTextureFormat::Rgba8Srgb | UiTextureFormat::Rgba8Linear => TextureFormat::Rgba8Unorm,
        UiTextureFormat::Coverage => TextureFormat::R8Unorm,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: desc.width,
            height: desc.height,
            depth_or_array_layers: 1,
        },
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ..TextureDescriptor::default()
    })?;
    let view = match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
        Ok(view) => view,
        Err(error) => {
            let _ = device.destroy_texture(texture);
            return Err(error.into());
        }
    };
    match page_group(device, layout, view, sampler) {
        Ok(group) => Ok(Page {
            desc,
            texture,
            view,
            group,
        }),
        Err(error) => {
            let _ = device.destroy_texture_view(view);
            let _ = device.destroy_texture(texture);
            Err(error)
        }
    }
}

/// Writes `image` (level 0) into the mirror of page `id` at `(x, y)`, and returns its texels. A region outside the page
/// or of another format is told to `warn`: then nothing is written.
fn write_mirror<'a>(
    backups: &mut IdTable<UiTextureId, (UiTextureDesc, Vec<u8>)>,
    id: UiTextureId,
    (x, y): (u32, u32),
    image: &'a ImageData,
    warn: impl FnOnce(String),
) -> Result<Option<&'a [u8]>, RenderError> {
    let Some((desc, pixels)) = backups.get_mut(id) else {
        warn(format!("update of unknown ui texture page {id:?}"));
        return Ok(None);
    };
    let (width, height) = image.extent();
    let fits = x
        .checked_add(width)
        .is_some_and(|right| right <= desc.width)
        && y.checked_add(height)
            .is_some_and(|bottom| bottom <= desc.height);
    if image.format() != desc.format.image_format() || !fits {
        warn(format!(
            "ui texture update of {width}x{height} {:?} at ({x}, {y}) does not fit a {}x{} {:?} page",
            image.format(),
            desc.width,
            desc.height,
            desc.format
        ));
        return Ok(None);
    }
    let level0 = usize::try_from(
        u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(u64::from(desc.format.texel_size())),
    )
    .map_err(|_| RenderError::invalid("ui texture update", "region too large"))?;
    let bytes = image.bytes().get(..level0).ok_or(RenderError::invalid(
        "ui texture update",
        "region outside its bytes",
    ))?;
    let bpp = desc.format.texel_size() as usize;
    let pitch = (width as usize).saturating_mul(bpp);
    for (row, data) in bytes.chunks(pitch).enumerate() {
        let start = (y as usize)
            .saturating_add(row)
            .saturating_mul(desc.width as usize)
            .saturating_add(x as usize)
            .saturating_mul(bpp);
        pixels
            .get_mut(start..start.saturating_add(pitch))
            .ok_or(RenderError::invalid("UI", "invalid page mirror"))?
            .copy_from_slice(data);
    }
    Ok(Some(bytes))
}

/// The mirror of a new page of zeros. Its size is checked here as well: a page that no device takes
/// must not wait for the next one.
fn blank(desc: UiTextureDesc, limit: u32) -> Result<Vec<u8>, RenderError> {
    let sides = 1..=limit;
    if !sides.contains(&desc.width) || !sides.contains(&desc.height) {
        return Err(RenderError::invalid("ui texture page", "size out of range"));
    }
    let len = (desc.width as usize)
        .checked_mul(desc.height as usize)
        .and_then(|n| n.checked_mul(desc.format.texel_size() as usize))
        .ok_or(RenderError::out_of_memory(usize::MAX))?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len)
        .map_err(|_| RenderError::out_of_memory(len))?;
    pixels.resize(len, 0);
    Ok(pixels)
}

#[test]
fn the_screen_struct_matches_the_upload() {
    use crate::spirv;
    let mut all = crate::SHADERS.variants();
    let (_, _, ui) = all.find(|(name, ..)| *name == "pragma::ui").unwrap();
    let screen = spirv::members(ui, "Screen");
    // As written in `prepare`: scale, then offset.
    let bytes: Vec<u8> = [1.0f32, 2.0, 3.0, 4.0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    assert_eq!(bytes.len(), SCREEN_SIZE as usize);
    let read = |name, lane| spirv::read(&bytes, &screen, name, lane);
    assert_eq!([read("scale", 0), read("scale", 1)], [1.0, 2.0]);
    assert_eq!([read("offset", 0), read("offset", 1)], [3.0, 4.0]);
}
