//! Pipelines and bind groups of the sprites, made when something first needs them.

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::*;
use pragma_renderer_core::{
    GpuTexture, InitContext, OBJECT_ID_FORMAT, PrepareContext, RenderError, RenderTarget,
    SCENE_DEPTH_FORMAT, TextureId,
};

use super::oom;
use super::store::Mix;
use super::visible::ENTRY;

/// What a pipeline of sprites is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key {
    /// The color format; `None` for object ids.
    format: Option<TextureFormat>,
    mix: Mix,
    depth: Depth,
}

/// The depth attachment of a pass and what a pipeline does with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Depth {
    /// The pass has none.
    None,
    /// Not looked at.
    Always,
    /// What is behind the scene is hidden.
    Test,
}

#[derive(Debug)]
pub(super) struct Pipelines {
    sprites: ShaderModule,
    layout: PipelineLayout,
    made: Vec<(Key, RenderPipeline)>,
    pixels: ShaderModule,
    pixels_layout: PipelineLayout,
    /// Of the picture, and of its ids: group 1.
    pub(super) picture_layouts: [BindGroupLayout; 2],
    pixels_made: Vec<((TextureFormat, bool), RenderPipeline)>,
    pixels_ids: Option<RenderPipeline>,
    ids_layout: PipelineLayout,
    /// For unused groups.
    pub(super) empty: BindGroup,
    records_layout: BindGroupLayout,
    image_layout: BindGroupLayout,
    sampler: Sampler,
    records: Option<(Buffer, BindGroup)>,
    images: HashMap<Image, Group>,
}

/// What group 2 shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Image {
    Asset(Option<TextureId>),
    /// In place of a render texture within its own picture.
    Missing,
}

#[derive(Debug)]
struct Group {
    revision: (u64, TextureView),
    group: BindGroup,
    used: bool,
}

const fn texture_entry(binding: u32, sample_type: TextureSampleType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::VERTEX.union(ShaderStages::FRAGMENT),
        ty: BindingType::Texture {
            sample_type,
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
    }
}

impl Pipelines {
    pub(super) fn new(cx: &mut InitContext<'_>) -> Result<Self, RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        // Kept: a target of another format needs more pipelines.
        let sprites = cx.shader_module("pragma::sprite")?;
        let pixels = cx.shader_module("pragma::pixels")?;
        let layouts = *cx.layouts();
        let device = cx.device();
        let mut group_layout = |label, entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let empty_layout = group_layout("sprite empty", &[])?;
        let records_layout = group_layout(
            "sprite records (group 1)",
            &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        )?;
        let float = TextureSampleType::Float { filterable: true };
        let image_layout = group_layout(
            "sprite image (group 2)",
            &[
                texture_entry(0, float),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                },
            ],
        )?;
        let picture_layouts = [
            group_layout("sprite picture (group 1)", &[texture_entry(0, float)])?,
            group_layout(
                "sprite picture ids (group 1)",
                &[texture_entry(1, TextureSampleType::Uint)],
            )?,
        ];
        let empty = device.create_bind_group(
            empty_layout,
            &BindGroupDescriptor {
                label: Some("sprite empty"),
                entries: &[],
            },
        )?;
        let mut pipeline_layout = |label, groups: &[BindGroupLayout]| {
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
            })
        };
        let layout = pipeline_layout(
            "sprites",
            &[layouts.view, records_layout, image_layout, layouts.draw],
        )?;
        let [colors, ids] = picture_layouts;
        let pixels_layout = pipeline_layout(
            "sprite pixels",
            &[layouts.view, colors, empty_layout, layouts.draw],
        )?;
        let ids_layout = pipeline_layout(
            "sprite pixels ids",
            &[layouts.view, ids, empty_layout, layouts.draw],
        )?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("sprites"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        Ok(Self {
            sprites,
            layout,
            made: Vec::new(),
            pixels,
            pixels_layout,
            picture_layouts,
            pixels_made: Vec::new(),
            pixels_ids: None,
            ids_layout,
            empty,
            records_layout,
            image_layout,
            sampler,
            records: None,
            images: HashMap::new(),
        })
    }

    /// The pipeline for sprites of `mix` on `format`, or for their object ids.
    pub(super) fn sprites(
        &mut self,
        device: &mut Device,
        format: Option<TextureFormat>,
        mix: Mix,
        depth: Depth,
    ) -> Result<RenderPipeline, RenderError> {
        // Ids are not blended.
        let mix = if format.is_none() { Mix::Opaque } else { mix };
        let key = Key { format, mix, depth };
        if let Some((_, pipeline)) = self.made.iter().find(|(other, _)| *other == key) {
            return Ok(*pipeline);
        }
        self.made.try_reserve(1).map_err(oom)?;
        let keep = BlendComponent {
            src_factor: BlendFactor::Zero,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let blend = match mix {
            Mix::Over => Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            Mix::Multiply => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::Zero,
                    operation: BlendOperation::Add,
                },
                alpha: keep,
            }),
            Mix::Opaque => None,
        };
        let entry = match format {
            None => "fs_id",
            Some(format) if encodes(format) => "fs",
            Some(_) => "fs_encode",
        };
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sprites"),
            layout: self.layout,
            vertex: VertexState {
                module: self.sprites,
                entry_point: Some("vs"),
                buffers: &[VertexBufferLayout {
                    array_stride: u64::from(ENTRY),
                    step_mode: VertexStepMode::Instance,
                    attributes: &[VertexAttribute {
                        format: VertexFormat::Uint32x2,
                        offset: 0,
                        shader_location: 0,
                    }],
                }],
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleStrip,
                ..PrimitiveState::default()
            },
            depth_stencil: (depth != Depth::None).then(|| DepthStencilState {
                format: SCENE_DEPTH_FORMAT,
                depth_write_enabled: false,
                depth_compare: if depth == Depth::Test {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::Always
                },
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: self.sprites,
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState {
                    format: format.unwrap_or(OBJECT_ID_FORMAT),
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })?;
        self.made.push((key, pipeline));
        Ok(pipeline)
    }

    /// The pipeline that brings a picture to `format`: over what is there, or in place of it.
    pub(super) fn pixels(
        &mut self,
        device: &mut Device,
        format: TextureFormat,
        over: bool,
    ) -> Result<RenderPipeline, RenderError> {
        let key = (format, over);
        if let Some((_, pipeline)) = self.pixels_made.iter().find(|(other, _)| *other == key) {
            return Ok(*pipeline);
        }
        self.pixels_made.try_reserve(1).map_err(oom)?;
        let blend = over.then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let pipeline = self.pixels_pipeline(device, self.pixels_layout, "fs", (format, blend))?;
        self.pixels_made.push((key, pipeline));
        Ok(pipeline)
    }

    /// The same for its object ids.
    pub(super) fn pixels_ids(
        &mut self,
        device: &mut Device,
    ) -> Result<RenderPipeline, RenderError> {
        if let Some(pipeline) = self.pixels_ids {
            return Ok(pipeline);
        }
        let target = (OBJECT_ID_FORMAT, None);
        let pipeline = self.pixels_pipeline(device, self.ids_layout, "fs_id", target)?;
        self.pixels_ids = Some(pipeline);
        Ok(pipeline)
    }

    fn pixels_pipeline(
        &self,
        device: &mut Device,
        layout: PipelineLayout,
        entry: &'static str,
        (format, blend): (TextureFormat, Option<BlendState>),
    ) -> Result<RenderPipeline, RenderError> {
        Ok(device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sprite pixels"),
            layout,
            vertex: VertexState {
                module: self.pixels,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: self.pixels,
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState {
                    format,
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })?)
    }

    /// Group 1 over the records in `buffer`.
    pub(super) fn records(
        &mut self,
        device: &mut Device,
        buffer: Buffer,
    ) -> Result<BindGroup, RenderError> {
        if let Some((of, group)) = self.records {
            if of == buffer {
                return Ok(group);
            }
            let _ = device.destroy_bind_group(group);
            self.records = None;
        }
        let group = device.create_bind_group(
            self.records_layout,
            &BindGroupDescriptor {
                label: Some("sprite records"),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer,
                        offset: 0,
                        size: None,
                    }),
                }],
            },
        )?;
        self.records = Some((buffer, group));
        Ok(group)
    }

    /// Group 2 with `texture`, in a view of `target`.
    pub(super) fn image(
        &mut self,
        cx: &mut PrepareContext<'_>,
        texture: Option<TextureId>,
        target: RenderTarget,
    ) -> Result<BindGroup, RenderError> {
        let own = texture.is_some_and(|id| target == RenderTarget::Texture(id));
        let (key, gpu): (_, GpuTexture) = if own {
            (Image::Missing, *cx.assets().missing_texture())
        } else {
            (
                Image::Asset(texture),
                *cx.assets().texture_or_fallback(texture),
            )
        };
        let revision = (gpu.revision, gpu.view);
        if let Some(entry) = self.images.get_mut(&key) {
            entry.used = true;
            if entry.revision == revision {
                return Ok(entry.group);
            }
        }
        self.images.try_reserve(1).map_err(oom)?;
        let group = cx.device().create_bind_group(
            self.image_layout,
            &BindGroupDescriptor {
                label: Some("sprite image"),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(gpu.view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(self.sampler),
                    },
                ],
            },
        )?;
        let entry = Group {
            revision,
            group,
            used: true,
        };
        if let Some(old) = self.images.insert(key, entry) {
            let _ = cx.device().destroy_bind_group(old.group);
        }
        Ok(group)
    }

    /// Gives back the groups of textures that no view draws any more.
    pub(super) fn end_frame(&mut self, device: &mut Device) {
        self.images.retain(|_, entry| {
            let used = std::mem::replace(&mut entry.used, false);
            if !used {
                let _ = device.destroy_bind_group(entry.group);
            }
            used
        });
    }
}

/// Whether a target takes linear values: scene color, or one that encodes sRGB itself.
fn encodes(format: TextureFormat) -> bool {
    format.is_srgb() || format == pragma_renderer_core::SCENE_COLOR_FORMAT
}
