//! Pipelines and bind groups of everything in the order of the layers. The pipelines are registered, so a
//! program can have them made ahead of time (DECISIONS.md #161); what nobody asked for is made when
//! something first needs it.

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::*;
use pragma_renderer_core::{
    GpuTexture, InitContext, OBJECT_ID_FORMAT, PipelineKey, PrepareContext, RenderError,
    RenderTarget, SCENE_COLOR_FORMAT, SCENE_DEPTH_FORMAT, ShaderDef, ShaderPackage, TextureId,
};

use super::kinds::Family;
use super::masks::{MASK, ROWS};
use super::oom;
use super::shades::{COVER, STOPS};
use super::store::{Look, Mix, Store};
use super::visible::ENTRY;

/// The formats whose pipelines can be made ahead of time: scene color, and what windows and pictures of
/// their own have for layers over them. Any other is made when it is first drawn to.
const FORMATS: [TextureFormat; 3] = [
    SCENE_COLOR_FORMAT,
    TextureFormat::Bgra8UnormSrgb,
    TextureFormat::Rgba8UnormSrgb,
];

/// What a pipeline is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key {
    family: Family,
    /// The color format; `None` for object ids.
    format: Option<TextureFormat>,
    mix: Mix,
    depth: Depth,
    lit: Lit,
}

/// The light that a shader is compiled for: LIT in `pragma/light2d.slang`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lit {
    No,
    Plane,
    /// As `Plane`, and some lamps have shadows.
    Shadowed,
    Scene,
}

impl Lit {
    const fn defs(self, family: Family) -> &'static [(&'static str, ShaderDef)] {
        const PLANE: [(&str, ShaderDef); 1] = [("LIT", ShaderPackage::int(1))];
        // A few large quads: see `pragma/light2d.slang`.
        const TILES: [(&str, ShaderDef); 2] = [
            ("LIT", ShaderPackage::int(1)),
            ("FLAT", ShaderPackage::int(1)),
        ];
        const SHADOWED: [(&str, ShaderDef); 2] = [
            ("LIT", ShaderPackage::int(1)),
            ("SHADOWS", ShaderPackage::int(1)),
        ];
        const SCENE: [(&str, ShaderDef); 1] = [("LIT", ShaderPackage::int(2))];
        match self {
            Self::No => &[],
            Self::Plane => match family {
                Family::Tiles => &TILES,
                _ => &PLANE,
            },
            Self::Shadowed => &SHADOWED,
            Self::Scene => &SCENE,
        }
    }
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

/// The passes that make the masks of lamps with shadows, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MaskPass {
    Occluders,
    Stops,
    Hits,
    Soft,
    Mask,
}

impl MaskPass {
    const ALL: [Self; 5] = [
        Self::Occluders,
        Self::Stops,
        Self::Hits,
        Self::Soft,
        Self::Mask,
    ];

    const fn root(self) -> &'static str {
        match self {
            Self::Occluders => "pragma::occluder2d",
            _ => "pragma::mask2d",
        }
    }
}

/// Group 1 of all of them but the first: what the one before made.
#[derive(Debug, Clone, Copy)]
pub(super) struct MaskLayout {
    pub(super) layout: BindGroupLayout,
    pub(super) sampler: Sampler,
}

/// What brings a picture to a format, over what is there or in place of it; without one, its ids.
type PixelsKey = (Option<TextureFormat>, bool);

/// `None` when it could not be made.
fn made(
    cx: &mut PrepareContext<'_>,
    key: PipelineKey,
) -> Result<Option<RenderPipeline>, RenderError> {
    cx.compile_now([key])?;
    Ok(cx.pipeline(key, None))
}

/// The shader and the layout of a family.
#[derive(Debug, Clone, Copy)]
struct Shader {
    root: &'static str,
    layout: PipelineLayout,
    /// With the maps for the light, and with the masks for shadows too.
    lit: PipelineLayout,
    shaded: PipelineLayout,
}

#[derive(Debug)]
pub(super) struct Pipelines {
    /// By [`Family`].
    shaders: [Shader; 5],
    made: Vec<(Key, PipelineKey)>,
    /// Also for descriptors of the others: their shaders are made when a pipeline needs them, so what a
    /// program does not draw costs it nothing at the start.
    pixels: ShaderModule,
    pixels_layout: PipelineLayout,
    /// Of the picture, and of its ids: group 1.
    pub(super) picture_layouts: [BindGroupLayout; 2],
    pixels_made: Vec<(PixelsKey, PipelineKey)>,
    ids_layout: PipelineLayout,
    /// Of the first [`MaskPass`], and of the others.
    mask_layouts: [PipelineLayout; 2],
    masks_made: Vec<(MaskPass, PipelineKey)>,
    pub(super) masks: MaskLayout,
    /// For unused groups.
    pub(super) empty: BindGroup,
    records_layout: BindGroupLayout,
    details_layout: BindGroupLayout,
    /// As both, with the masks.
    shaded_layouts: [BindGroupLayout; 2],
    /// Without and with the maps for the light.
    image_layouts: [BindGroupLayout; 2],
    tiles_layouts: [BindGroupLayout; 2],
    sampler: Sampler,
    records: Option<(Buffer, BindGroup)>,
    details: Option<([Buffer; 2], BindGroup)>,
    images: HashMap<(Image, Option<Maps>), Group>,
}

/// The textures for the light, in the order of [`Look::maps`]; `None` where there is none to show.
type Maps = [Option<TextureId>; 2];

/// What group 2 shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Image {
    Asset(Option<TextureId>),
    /// In place of a render texture within its own picture.
    Missing,
    /// The tile map with this number, and the picture for its tiles.
    Map(u32, Option<TextureId>, bool),
}

#[derive(Debug)]
struct Group {
    revision: (
        u64,
        TextureView,
        Option<[Buffer; 2]>,
        Option<[TextureView; 2]>,
    ),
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
    /// `lit`: whether those for lit layers can be made ahead of time too.
    pub(super) fn new(cx: &mut InitContext<'_>, lit: bool) -> Result<Self, RenderError> {
        cx.shaders().add_package(&crate::SHADERS)?;
        let roots = Family::ALL.map(|family| match family {
            Family::Sprite => "pragma::sprite",
            Family::Slices => "pragma::slices",
            Family::Glyphs => "pragma::glyphs",
            Family::Shapes => "pragma::shapes",
            Family::Tiles => "pragma::tiles",
        });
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
        let buffer = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
        };
        let records_layout = group_layout("sprite records (group 1)", &[buffer(0)])?;
        let details_layout = group_layout("sprite details (group 1)", &[buffer(0), buffer(1)])?;
        let float = TextureSampleType::Float { filterable: true };
        let masks = BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT,
            ..texture_entry(2, float)
        };
        let shaded_layouts = [
            group_layout("shaded sprite records (group 1)", &[buffer(0), masks])?,
            group_layout(
                "shaded sprite details (group 1)",
                &[buffer(0), buffer(1), masks],
            )?,
        ];
        let sampled = BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
        };
        let (picture, normals, emission) = (
            texture_entry(0, float),
            texture_entry(4, float),
            texture_entry(5, float),
        );
        let image_layouts = [
            group_layout("sprite image (group 2)", &[picture, sampled])?,
            group_layout(
                "lit sprite image (group 2)",
                &[picture, sampled, normals, emission],
            )?,
        ];
        let in_pixels = |binding| BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT,
            ..buffer(binding)
        };
        let (map, shown) = (in_pixels(2), in_pixels(3));
        let tiles_layouts = [
            group_layout("tile map (group 2)", &[picture, sampled, map, shown])?,
            group_layout(
                "lit tile map (group 2)",
                &[picture, sampled, map, shown, normals, emission],
            )?,
        ];
        let picture_layouts = [
            group_layout("sprite picture (group 1)", &[texture_entry(0, float)])?,
            group_layout(
                "sprite picture ids (group 1)",
                &[texture_entry(1, TextureSampleType::Uint)],
            )?,
        ];
        let made = BindGroupLayoutEntry {
            visibility: ShaderStages::FRAGMENT,
            ..texture_entry(0, float)
        };
        let mask_layout = group_layout("2d masks (group 1)", &[made, sampled])?;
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
        let mut pair =
            |label, records: [BindGroupLayout; 2], images: [BindGroupLayout; 2], draw| {
                let ([records, shaded], [image, lit]) = (records, images);
                let mut make =
                    |records, image| pipeline_layout(label, &[layouts.view, records, image, draw]);
                Ok::<_, RenderError>([
                    make(records, image)?,
                    make(records, lit)?,
                    make(shaded, lit)?,
                ])
            };
        let [shaded_records, shaded_details] = shaded_layouts;
        let of_sprites = [records_layout, shaded_records];
        let of_kinds = [details_layout, shaded_details];
        let sprites_layout = pair("sprites", of_sprites, image_layouts, layouts.draw)?;
        let kinds_layout = pair("sprite kinds", of_kinds, image_layouts, layouts.draw_data)?;
        let maps_layout = pair("tile maps", of_kinds, tiles_layouts, layouts.draw_data)?;
        let [colors, ids] = picture_layouts;
        let pixels_layout = pipeline_layout(
            "sprite pixels",
            &[layouts.view, colors, empty_layout, layouts.draw],
        )?;
        let ids_layout = pipeline_layout(
            "sprite pixels ids",
            &[layouts.view, ids, empty_layout, layouts.draw],
        )?;
        let mut on_masks =
            |own| pipeline_layout("2d masks", &[layouts.view, own, empty_layout, layouts.draw]);
        let mask_layouts = [on_masks(empty_layout)?, on_masks(mask_layout)?];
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
        let [sprites, slices, glyphs, shapes, tiles] = roots;
        let shaders = [
            (sprites, sprites_layout),
            (slices, kinds_layout),
            (glyphs, kinds_layout),
            (shapes, kinds_layout),
            (tiles, maps_layout),
        ]
        .map(|(root, [layout, lit, shaded])| Shader {
            root,
            layout,
            lit,
            shaded,
        });
        let mut new = Self {
            shaders,
            made: Vec::new(),
            pixels,
            pixels_layout,
            picture_layouts,
            pixels_made: Vec::new(),
            ids_layout,
            mask_layouts,
            masks_made: Vec::new(),
            masks: MaskLayout {
                layout: mask_layout,
                sampler,
            },
            empty,
            records_layout,
            details_layout,
            shaded_layouts,
            image_layouts,
            tiles_layouts,
            sampler,
            records: None,
            details: None,
            images: HashMap::new(),
        };
        new.register(cx, Lit::No)?;
        if lit {
            new.register(cx, Lit::Plane)?;
            new.register(cx, Lit::Shadowed)?;
            new.register(cx, Lit::Scene)?;
            new.register_masks(cx)?;
        }
        new.register_pixels(cx)?;
        Ok(new)
    }

    /// Registers what is known now, for [`Renderer::prewarm`](pragma_renderer_core::Renderer::prewarm).
    fn register(&mut self, cx: &mut InitContext<'_>, lit: Lit) -> Result<(), RenderError> {
        let (_, cache) = cx.pipeline_parts();
        for family in Family::ALL {
            for format in FORMATS.map(Some).into_iter().chain([None]) {
                let scene = format.is_none_or(|format| format == SCENE_COLOR_FORMAT);
                for mix in [Mix::Over, Mix::Multiply, Mix::Opaque] {
                    // Only pictures can be opaque; ids are never mixed.
                    let has = match format {
                        None => mix == Mix::Opaque,
                        Some(_) => {
                            mix != Mix::Opaque || matches!(family, Family::Sprite | Family::Slices)
                        }
                    };
                    for depth in [Depth::None, Depth::Always, Depth::Test] {
                        // Light falls on what is in the scene, and ids do not know of it.
                        let never = lit != Lit::No
                            && (format != Some(SCENE_COLOR_FORMAT)
                                || (lit != Lit::Scene && depth != Depth::None));
                        if !has || never || (!scene && depth != Depth::None) {
                            continue;
                        }
                        let key = Key {
                            family,
                            format,
                            mix,
                            depth,
                            lit,
                        };
                        let root = self.shader(family).root;
                        let made = self
                            .describe(key, |desc| cache.register(root, lit.defs(family), desc))?;
                        self.made.push((key, made));
                    }
                }
            }
        }
        Ok(())
    }

    /// Those that make the masks.
    fn register_masks(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        let (_, cache) = cx.pipeline_parts();
        for pass in MaskPass::ALL {
            let made = self.describe_mask(pass, |desc| cache.register(pass.root(), &[], desc))?;
            self.masks_made.push((pass, made));
        }
        for family in Family::ALL {
            for mix in [Mix::Over, Mix::Opaque] {
                if mix == Mix::Opaque && !matches!(family, Family::Sprite | Family::Slices) {
                    continue;
                }
                let key = Key {
                    family,
                    format: Some(COVER),
                    mix,
                    depth: Depth::None,
                    lit: Lit::No,
                };
                let root = self.shader(family).root;
                let made = self.describe(key, |desc| cache.register(root, &[], desc))?;
                self.made.push((key, made));
            }
        }
        Ok(())
    }

    /// One of the pipelines that make the masks. `None` when it could not be made.
    pub(super) fn mask(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pass: MaskPass,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        let key = self.mask_key(cx, pass)?;
        made(cx, key)
    }

    fn mask_key(
        &mut self,
        cx: &mut PrepareContext<'_>,
        pass: MaskPass,
    ) -> Result<PipelineKey, RenderError> {
        if let Some((_, known)) = self.masks_made.iter().find(|(other, _)| *other == pass) {
            return Ok(*known);
        }
        self.masks_made.try_reserve(1).map_err(oom)?;
        let new = self.describe_mask(pass, |desc| cx.register_pipeline(pass.root(), &[], desc))?;
        self.masks_made.push((pass, new));
        Ok(new)
    }

    fn describe_mask<T>(
        &self,
        pass: MaskPass,
        make: impl FnOnce(&RenderPipelineDescriptor<'_>) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let module = self.pixels;
        let [occluders, masks] = self.mask_layouts;
        let (layout, vertex, entry, format) = match pass {
            MaskPass::Occluders => (occluders, "vs", "fs", COVER),
            MaskPass::Stops => (masks, "vs", "fs_stops", STOPS),
            MaskPass::Hits => (masks, "vs_hits", "fs_hits", ROWS),
            MaskPass::Soft => (masks, "vs_soft", "fs_soft", ROWS),
            MaskPass::Mask => (masks, "vs_mask", "fs_mask", MASK),
        };
        let quads = !matches!(pass, MaskPass::Occluders | MaskPass::Stops);
        make(&RenderPipelineDescriptor {
            label: Some("2d masks"),
            layout,
            vertex: VertexState {
                module,
                entry_point: Some(vertex),
                buffers: &[],
            },
            primitive: PrimitiveState {
                topology: if quads {
                    PrimitiveTopology::TriangleStrip
                } else {
                    PrimitiveTopology::TriangleList
                },
                ..PrimitiveState::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module,
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })
    }

    fn register_pixels(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        let (_, cache) = cx.pipeline_parts();
        let keys = FORMATS.map(|format| (Some(format), format != SCENE_COLOR_FORMAT));
        for key in keys.into_iter().chain([(None, false)]) {
            let made =
                self.describe_pixels(key, |desc| cache.register("pragma::pixels", &[], desc))?;
            self.pixels_made.push((key, made));
        }
        Ok(())
    }

    const fn shader(&self, family: Family) -> &Shader {
        let [sprites, slices, glyphs, shapes, tiles] = &self.shaders;
        match family {
            Family::Sprite => sprites,
            Family::Slices => slices,
            Family::Glyphs => glyphs,
            Family::Shapes => shapes,
            Family::Tiles => tiles,
        }
    }

    /// The pipeline for `look` on `format`, or for its object ids. `None` when it could not be made.
    pub(super) fn draws(
        &mut self,
        cx: &mut PrepareContext<'_>,
        format: Option<TextureFormat>,
        look: Look,
        depth: Depth,
        lit: Lit,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        let key = Key {
            family: look.family,
            format,
            // Ids are not blended.
            mix: if format.is_none() {
                Mix::Opaque
            } else {
                look.mix
            },
            depth,
            lit,
        };
        let key = self.key_of(cx, key)?;
        made(cx, key)
    }

    /// The number of a pipeline, which is registered if it was not.
    fn key_of(
        &mut self,
        cx: &mut PrepareContext<'_>,
        key: Key,
    ) -> Result<PipelineKey, RenderError> {
        if let Some((_, known)) = self.made.iter().find(|(other, _)| *other == key) {
            return Ok(*known);
        }
        self.made.try_reserve(1).map_err(oom)?;
        let root = self.shader(key.family).root;
        let new = self.describe(key, |desc| {
            cx.register_pipeline(root, key.lit.defs(key.family), desc)
        })?;
        self.made.push((key, new));
        Ok(new)
    }

    /// Starts what `look` takes in a view whose lights will have shadows, for settings that wait for it.
    pub(super) fn prepare_shaded(
        &mut self,
        cx: &mut PrepareContext<'_>,
        format: TextureFormat,
        look: Look,
        depth: Depth,
    ) -> Result<(), RenderError> {
        let key = Key {
            family: look.family,
            format: Some(format),
            mix: look.mix,
            depth,
            lit: Lit::Shadowed,
        };
        let key = self.key_of(cx, key)?;
        cx.prepare_settings([key])
    }

    /// The same for the masks, with whatever of `looks` stops light.
    pub(super) fn prepare_masks(
        &mut self,
        cx: &mut PrepareContext<'_>,
        looks: impl Iterator<Item = Look>,
    ) -> Result<(), RenderError> {
        for pass in MaskPass::ALL {
            let key = self.mask_key(cx, pass)?;
            cx.prepare_settings([key])?;
        }
        for look in looks.filter(|look| look.mix != Mix::Multiply) {
            let key = Key {
                family: look.family,
                format: Some(COVER),
                mix: look.mix,
                depth: Depth::None,
                lit: Lit::No,
            };
            let key = self.key_of(cx, key)?;
            cx.prepare_settings([key])?;
        }
        Ok(())
    }

    fn describe<T>(
        &self,
        Key {
            family,
            format,
            mix,
            depth,
            lit,
        }: Key,
        make: impl FnOnce(&RenderPipelineDescriptor<'_>) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let shader = self.shader(family);
        let layout = match lit {
            Lit::No => shader.layout,
            Lit::Shadowed => shader.shaded,
            Lit::Plane | Lit::Scene => shader.lit,
        };
        let module = self.pixels;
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
        make(&RenderPipelineDescriptor {
            label: Some("sprites"),
            layout,
            vertex: VertexState {
                module,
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
                module,
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState {
                    format: format.unwrap_or(OBJECT_ID_FORMAT),
                    blend,
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })
    }

    /// The pipeline that brings a picture to `format`: over what is there, or in place of it. The one for
    /// its object ids without a format.
    pub(super) fn pixels(
        &mut self,
        cx: &mut PrepareContext<'_>,
        key: PixelsKey,
    ) -> Result<Option<RenderPipeline>, RenderError> {
        if let Some((_, known)) = self.pixels_made.iter().find(|(other, _)| *other == key) {
            return made(cx, *known);
        }
        self.pixels_made.try_reserve(1).map_err(oom)?;
        let new = self.describe_pixels(key, |desc| {
            cx.register_pipeline("pragma::pixels", &[], desc)
        })?;
        self.pixels_made.push((key, new));
        made(cx, new)
    }

    fn describe_pixels<T>(
        &self,
        (format, over): PixelsKey,
        make: impl FnOnce(&RenderPipelineDescriptor<'_>) -> Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let (layout, entry) = match format {
            Some(_) => (self.pixels_layout, "fs"),
            None => (self.ids_layout, "fs_id"),
        };
        make(&RenderPipelineDescriptor {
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
                    format: format.unwrap_or(OBJECT_ID_FORMAT),
                    blend: over.then_some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
        })
    }

    /// Group 1 over the records and what kinds other than sprites have besides.
    pub(super) fn details(
        &mut self,
        device: &mut Device,
        buffers: [Buffer; 2],
    ) -> Result<BindGroup, RenderError> {
        if let Some((of, group)) = self.details {
            if of == buffers {
                return Ok(group);
            }
            let _ = device.destroy_bind_group(group);
            self.details = None;
        }
        let [records, details] = buffers.map(|buffer| {
            BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            })
        });
        let group = device.create_bind_group(
            self.details_layout,
            &BindGroupDescriptor {
                label: Some("sprite details"),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: records,
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: details,
                    },
                ],
            },
        )?;
        self.details = Some((buffers, group));
        Ok(group)
    }

    /// Group 1 over the records, the details if there are any, and the masks of a view; the caller's to keep.
    pub(super) fn shaded(
        &self,
        device: &mut Device,
        (records, details, masks): (Buffer, Option<Buffer>, TextureView),
    ) -> Result<BindGroup, RenderError> {
        let buffer = |binding, buffer| BindGroupEntry {
            binding,
            resource: BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            }),
        };
        let records = buffer(0, records);
        let masks = BindGroupEntry {
            binding: 2,
            resource: BindingResource::TextureView(masks),
        };
        let [plain, with_details] = self.shaded_layouts;
        let mut make = |layout, entries: &[BindGroupEntry]| {
            let label = Some("shaded sprites");
            device.create_bind_group(layout, &BindGroupDescriptor { label, entries })
        };
        Ok(match details {
            None => make(plain, &[records, masks])?,
            Some(details) => make(with_details, &[records, buffer(1, details), masks])?,
        })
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

    /// Group 2 with what `look` shows, in a view of `target`, for shaders with or without light. `None` for a
    /// map that is not there.
    pub(super) fn image(
        &mut self,
        cx: &mut PrepareContext<'_>,
        store: &Store,
        look: Look,
        target: RenderTarget,
        lit: bool,
    ) -> Result<Option<BindGroup>, RenderError> {
        let texture = look.texture;
        let own = texture.is_some_and(|id| target == RenderTarget::Texture(id));
        let gpu: GpuTexture = if own {
            *cx.assets().missing_texture()
        } else {
            *cx.assets().texture_or_fallback(texture)
        };
        let (key, map) = if look.family == Family::Tiles {
            let Some(buffers) = store.map(look.map).and_then(|map| map.buffers()) else {
                return Ok(None);
            };
            (Image::Map(look.map, texture, own), Some(buffers))
        } else if own {
            (Image::Missing, None)
        } else {
            (Image::Asset(texture), None)
        };
        // One that is not there yet, or that the view draws to, shows nothing.
        let assets = cx.assets();
        let ready =
            |id: &TextureId| target != RenderTarget::Texture(*id) && assets.texture(*id).is_some();
        let maps: Option<Maps> = lit.then(|| look.maps.map(|id| id.filter(ready)));
        let views = maps.map(|[normals, emission]| {
            let view = |id: Option<TextureId>, other: &GpuTexture| {
                id.and_then(|id| assets.texture(id)).unwrap_or(other).view
            };
            [
                view(normals, assets.flat_normal()),
                view(emission, assets.black()),
            ]
        });
        let key = (key, maps);
        let revision = (gpu.revision, gpu.view, map, views);
        if let Some(entry) = self.images.get_mut(&key) {
            entry.used = true;
            if entry.revision == revision {
                return Ok(Some(entry.group));
            }
        }
        self.images.try_reserve(1).map_err(oom)?;
        let texture = |binding, view| BindGroupEntry {
            binding,
            resource: BindingResource::TextureView(view),
        };
        let buffer = |binding, buffer| BindGroupEntry {
            binding,
            resource: BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size: None,
            }),
        };
        let picture = texture(0, gpu.view);
        let sampler = BindGroupEntry {
            binding: 1,
            resource: BindingResource::Sampler(self.sampler),
        };
        let ([image, lit_image], [tiles, lit_tiles]) = (self.image_layouts, self.tiles_layouts);
        let mut make = |layout, entries: &[BindGroupEntry]| {
            let label = Some(if map.is_some() {
                "tile map"
            } else {
                "sprite image"
            });
            cx.device()
                .create_bind_group(layout, &BindGroupDescriptor { label, entries })
        };
        let group = match (map, views) {
            (None, None) => make(image, &[picture, sampler]),
            (None, Some([normals, emission])) => make(
                lit_image,
                &[picture, sampler, texture(4, normals), texture(5, emission)],
            ),
            (Some([map, shown]), None) => {
                make(tiles, &[picture, sampler, buffer(2, map), buffer(3, shown)])
            }
            (Some([map, shown]), Some([normals, emission])) => make(
                lit_tiles,
                &[
                    picture,
                    sampler,
                    buffer(2, map),
                    buffer(3, shown),
                    texture(4, normals),
                    texture(5, emission),
                ],
            ),
        }?;
        let entry = Group {
            revision,
            group,
            used: true,
        };
        if let Some(old) = self.images.insert(key, entry) {
            let _ = cx.device().destroy_bind_group(old.group);
        }
        Ok(Some(group))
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
    format.is_srgb() || format == SCENE_COLOR_FORMAT
}
