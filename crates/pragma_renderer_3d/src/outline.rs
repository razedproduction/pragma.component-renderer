//! Selection outlines over the object-id target (DECISIONS.md #57).

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType, BlendState,
    Buffer, BufferBinding, BufferBindingType, BufferDescriptor, BufferUsages, ColorTargetState,
    ColorWrites, FragmentState, MultisampleState, PipelineLayoutDescriptor, PrimitiveState,
    RenderPipeline, RenderPipelineDescriptor, ShaderStages, TextureSampleType,
    TextureViewDimension, VertexState,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, ExtractContext, GraphBinding, InitContext, LinearRgba,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, SCENE_COLOR_FORMAT, SceneColor,
    SceneCommands, SceneObjectIds, ViewDesc,
};

/// How many outline groups there are: e.g. the selection, the hovered object, and two more.
pub const OUTLINE_GROUPS: usize = 4;
/// The widest outline in pixels.
pub const MAX_OUTLINE_WIDTH: f32 = 8.0;

/// The outline buffer's header, `OutlineHead` in `pragma::outline`: 4 colors, the widths, the
/// table length.
const HEADER: u64 = 16 * 4 + 16 + 16;

/// Where the table starts in the buffer: its own binding, so aligned for any device.
const TABLE_OFFSET: u64 = 256;

/// One outline group: objects (by the stable ids of
/// [`MeshInstance::object`](crate::MeshInstance::object)) drawn with a colored contour around
/// what is visible of them.
///
/// ```
/// use pragma_renderer_3d::Outline;
/// use pragma_renderer_core::LinearRgba;
///
/// let selection = Outline::new(vec![7, 12], LinearRgba::rgb(1.0, 0.5, 0.0)).with_width(3.0);
/// assert_eq!(selection.width, 3.0);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Outline {
    /// The objects; 0 is ignored.
    pub objects: Vec<u64>,
    /// The contour's color, display-referred (shown as given whatever the exposure); alpha is
    /// the opacity.
    pub color: LinearRgba,
    /// The contour's width in pixels, at most [`MAX_OUTLINE_WIDTH`].
    pub width: f32,
}

impl Outline {
    /// A 2-pixel contour of `color` around `objects`.
    #[must_use]
    pub const fn new(objects: Vec<u64>, color: LinearRgba) -> Self {
        Self {
            objects,
            color,
            width: 2.0,
        }
    }

    /// The outline with a contour `width` pixels wide.
    #[must_use]
    pub const fn with_width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
}

/// A command of the outline feature, recorded by [`OutlineCommands`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum OutlineCommand {
    /// Sets a group (`0..OUTLINE_GROUPS`).
    Set(u8, Outline),
    /// Clears a group.
    Clear(u8),
}

/// The outline commands on [`SceneCommands`]. Groups stay until set again or cleared;
/// a lower group draws over a higher one where both would.
///
/// ```
/// use pragma_renderer_3d::{Outline, OutlineCommands};
/// use pragma_renderer_core::{IdSpace, LinearRgba, SceneCommands};
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// commands.set_outline(0, Outline::new(vec![42], LinearRgba::rgb(1.0, 0.6, 0.1)));
/// commands.set_outline(1, Outline::new(vec![7], LinearRgba::WHITE).with_width(1.0));
/// commands.clear_outline(1);
/// assert_eq!(commands.len(), 3);
/// ```
pub trait OutlineCommands {
    /// Sets outline group `group` (`0..OUTLINE_GROUPS`; others are dropped with a warning).
    fn set_outline(&mut self, group: u8, outline: Outline);
    /// Clears outline group `group`.
    fn clear_outline(&mut self, group: u8);
}

impl OutlineCommands for SceneCommands {
    fn set_outline(&mut self, group: u8, outline: Outline) {
        self.push(OutlineCommand::Set(group, outline));
    }

    fn clear_outline(&mut self, group: u8) {
        self.push(OutlineCommand::Clear(group));
    }
}

#[derive(Debug, Clone, Copy)]
struct Pipeline {
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
}

/// The outline buffer of one frame slot.
#[derive(Debug, Clone, Copy)]
struct OutlineSlot {
    buffer: Buffer,
    size: u64,
}

/// **Selection outlines** as a render feature (`"outline"`, optional, DECISIONS.md #57): up to
/// [`OUTLINE_GROUPS`] groups of objects from [`OutlineCommands`] get a colored, anti-aliased
/// contour around what is visible of them, computed from the view's object-id target — so it
/// works for any feature that writes object ids. Views need an object-id target
/// ([`Camera::object_ids`](crate::Camera::object_ids)); views without one get no outline.
/// Register it after [`Scene3d`](crate::Scene3d): it draws into
/// [`SceneColor`] after the scene, before the output pass.
///
/// ```
/// use pragma_renderer_3d::{Scene3d, SelectionOutline};
/// use pragma_renderer_core::{RenderFeature, Renderer, RendererDescriptor};
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let features: Vec<Box<dyn RenderFeature>> = vec![Box::new(Scene3d::new()), Box::new(SelectionOutline::new())];
/// let renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
/// assert_eq!(renderer.features().collect::<Vec<_>>(), [("3d", false), ("outline", false)]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct SelectionOutline {
    groups: [Option<Outline>; OUTLINE_GROUPS],
    pipeline: Option<Pipeline>,
    slots: Vec<Option<OutlineSlot>>,
    /// This frame's buffer and pipeline, when any group has objects.
    current: Option<(OutlineSlot, Pipeline)>,
    bytes: Vec<u8>,
    /// Outgrown buffers, destroyed once nothing uses them.
    retired: Vec<Buffer>,
    /// Object index -> group + 1, reused across frames.
    table: Vec<u32>,
}

impl SelectionOutline {
    /// No outlines.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The objects of group `group`, if it is set.
    #[must_use]
    pub fn group(&self, group: usize) -> Option<&[u64]> {
        self.groups
            .get(group)
            .and_then(Option::as_ref)
            .map(|outline| outline.objects.as_slice())
    }

    /// The slot buffer for `slot`, grown to `size` bytes.
    fn slot(
        &mut self,
        cx: &mut PrepareContext<'_>,
        slot: usize,
        size: u64,
    ) -> Result<OutlineSlot, RenderError> {
        while self.slots.len() <= slot {
            self.slots.push(None);
        }
        let existing = self.slots.get(slot).copied().flatten();
        if let Some(existing) = existing
            && existing.size >= size
        {
            return Ok(existing);
        }
        let size = size
            .max(existing.map_or(0, |e| e.size.saturating_mul(2)))
            .max(512);
        let device = cx.device();
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("outline"),
            size,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })?;
        if let Some(old) = existing {
            // Destroyed once no cached bind group pins it any more.
            self.retired.push(old.buffer);
        }
        let made = OutlineSlot { buffer, size };
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = Some(made);
        }
        Ok(made)
    }
}

impl RenderFeature for SelectionOutline {
    fn name(&self) -> &'static str {
        "outline"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        let module = cx.shader_module("pragma::outline")?;
        let layouts = *cx.layouts();
        let (device, cache) = cx.pipeline_parts();
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("outline (group 1)"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Uint,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(HEADER),
                    },
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(4),
                    },
                },
            ],
        })?;
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("outline"),
            bind_group_layouts: &[layouts.view, layout],
        })?;
        let pipeline = cache.startup(
            device,
            "pragma::outline",
            &RenderPipelineDescriptor {
                label: Some("outline"),
                layout: pipeline_layout,
                vertex: VertexState {
                    module,
                    entry_point: Some("vs"),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs"),
                    targets: &[Some(ColorTargetState {
                        format: SCENE_COLOR_FORMAT,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
            },
        )?;
        cx.release_shader_module(module)?;
        self.pipeline = Some(Pipeline { pipeline, layout });
        self.slots.clear();
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        let commands: Vec<OutlineCommand> = cx.commands::<OutlineCommand>().collect();
        let mut dropped = 0u32;
        for command in commands {
            let (group, outline) = match command {
                OutlineCommand::Set(group, outline) => (group, Some(outline)),
                OutlineCommand::Clear(group) => (group, None),
            };
            match self.groups.get_mut(usize::from(group)) {
                Some(slot) => *slot = outline,
                None => dropped = dropped.saturating_add(1),
            }
        }
        if dropped > 0 {
            cx.warn(format!(
                "{dropped} outline commands named a group outside 0..{OUTLINE_GROUPS}"
            ));
        }
        for outline in self.groups.iter().flatten() {
            let mut w = [0u8; 20];
            let mut writer = ByteWriter::new(&mut w);
            writer.f32s(&outline.color.to_array());
            writer.f32s(&[outline.width]);
            cx.capture(&w);
            for object in &outline.objects {
                cx.capture(&object.to_le_bytes());
            }
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        self.current = None;
        let device = cx.device();
        self.retired.retain(|&buffer| {
            matches!(
                device.destroy_buffer(buffer),
                Err(pragma_renderer_core::pragma_rhi::RhiError::ResourceInUse { .. })
            )
        });
        if self
            .groups
            .iter()
            .flatten()
            .all(|outline| outline.objects.iter().all(|&o| o == 0))
        {
            return Ok(());
        }
        // Object index -> group + 1; registering the objects gives every outlined object its
        // index whichever feature draws it, and whether it was drawn or not.
        let mut table = std::mem::take(&mut self.table);
        table.clear();
        for (group, outline) in (1u32..).zip(&self.groups) {
            let Some(outline) = outline else { continue };
            for &object in &outline.objects {
                let index = cx.object_index(object);
                if index == 0 {
                    continue;
                }
                let at = index as usize;
                if table.len() <= at {
                    table.resize(at.saturating_add(1), 0);
                }
                if let Some(entry) = table.get_mut(at)
                    && *entry == 0
                {
                    *entry = group;
                }
            }
        }
        if table.is_empty() {
            table.push(0);
        }
        let mut widths = [0.0f32; OUTLINE_GROUPS];
        let mut colors = [LinearRgba::TRANSPARENT; OUTLINE_GROUPS];
        for ((outline, width), color) in self.groups.iter().zip(&mut widths).zip(&mut colors) {
            if let Some(outline) = outline {
                *width = if outline.width.is_finite() {
                    outline.width.clamp(0.0, MAX_OUTLINE_WIDTH)
                } else {
                    0.0
                };
                *color = outline.color;
            }
        }
        let radius = pragma_renderer_core::pragma_math::scalar::ceil(
            widths.iter().copied().fold(0.0, f32::max) + 0.5,
        ) as u32;
        let len = u32::try_from(table.len()).unwrap_or(u32::MAX);
        let table_size = u64::from(len).saturating_mul(4);
        // Header and table without the gap between them in the buffer.
        self.bytes.clear();
        self.bytes.resize(
            usize::try_from(HEADER.saturating_add(table_size)).unwrap_or(0),
            0,
        );
        let mut w = ByteWriter::new(&mut self.bytes);
        for color in colors {
            w.f32s(&color.to_array());
        }
        w.f32s(&widths);
        for value in [len, radius, 0, 0] {
            w.u32(value);
        }
        for value in &table {
            w.u32(*value);
        }
        let frame_slot = cx.frame().slot;
        let slot = self.slot(cx, frame_slot, TABLE_OFFSET.saturating_add(table_size))?;
        if let Some((header, table)) = self.bytes.split_at_checked(HEADER as usize) {
            cx.device().write_buffer(slot.buffer, 0, header)?;
            cx.device().write_buffer(slot.buffer, TABLE_OFFSET, table)?;
            let counters = cx.counters();
            counters.upload_bytes = counters
                .upload_bytes
                .saturating_add(self.bytes.len() as u64);
        }
        cx.capture(&self.bytes);
        self.table = table;
        self.current = self.pipeline.map(|p| {
            let pipeline = cx.current_pipeline(p.pipeline);
            (slot, Pipeline { pipeline, ..p })
        });
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, _view: &ViewDesc) -> Result<(), RenderError> {
        let Some((slot, pipeline)) = self.current else {
            return Ok(());
        };
        let Ok(ids) = graph.slot::<SceneObjectIds>() else {
            return Ok(());
        };
        if ids.version() == 0 {
            return Ok(());
        }
        let color = graph.slot::<SceneColor>()?;
        let mut pass = graph.raster_pass("outline");
        let group = pass.bind_group(
            pipeline.layout,
            &[
                (0, GraphBinding::Texture(ids)),
                (
                    1,
                    GraphBinding::ExternalBuffer(BufferBinding {
                        buffer: slot.buffer,
                        offset: 0,
                        size: NonZeroU64::new(HEADER),
                    }),
                ),
                (
                    2,
                    GraphBinding::ExternalBuffer(BufferBinding {
                        buffer: slot.buffer,
                        offset: TABLE_OFFSET,
                        size: None,
                    }),
                ),
            ],
        );
        let color = pass.write_color(color, ColorLoad::Load);
        pass.record(move |ctx, rp| {
            let (view_group, view_offset) = ctx.view_bind_group();
            rp.set_pipeline(pipeline.pipeline);
            rp.set_bind_group(0, view_group, &[view_offset]);
            rp.set_bind_group(1, ctx.bind_group(group)?, &[]);
            rp.draw(0..3, 0..1);
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        Ok(())
    }
}
