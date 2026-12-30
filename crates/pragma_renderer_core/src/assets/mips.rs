//! Compute mip generation (`pragma::mips`). A packed buffer also supports sRGB and R8 targets
//! that cannot be bound as writable storage textures.

use super::{ImageData, ImageFormat, RenderError, level_extent};
use pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, CommandEncoder, ComputePassDescriptor, ComputePipeline,
    ComputePipelineDescriptor, Device, Extent3d, PipelineLayoutDescriptor, ShaderStages,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureSampleType,
    TextureViewDescriptor, TextureViewDimension,
};

#[derive(Debug)]
pub(super) struct Generator {
    empty: BindGroup,
    layout: BindGroupLayout,
    rgba: ComputePipeline,
    gamma: ComputePipeline,
    hdr: ComputePipeline,
    mask: ComputePipeline,
    pair: ComputePipeline,
}

impl Generator {
    pub(super) fn new(
        device: &mut Device,
        shaders: &crate::ShaderLibrary,
    ) -> Result<Self, RenderError> {
        let label = Some("generate mips");
        let blank = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &[],
        })?;
        let empty = device.create_bind_group(
            blank,
            &BindGroupDescriptor {
                label,
                entries: &[],
            },
        )?;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(4),
                    },
                },
            ],
        })?;
        let pipeline = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[blank, layout],
        })?;
        let module = shaders.create_module(device, "pragma::mips")?;
        let mut make = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label,
                layout: pipeline,
                module,
                entry_point: Some(entry),
            })
        };
        let generator = Self {
            empty,
            layout,
            rgba: make("rgba")?,
            gamma: make("gamma")?,
            hdr: make("hdr")?,
            mask: make("mask")?,
            pair: make("pair")?,
        };
        device.destroy_shader_module(module)?;
        Ok(generator)
    }

    pub(super) fn generate(
        &self,
        device: &mut Device,
        texture: Texture,
        data: &ImageData,
        levels: u32,
    ) -> Result<(), RenderError> {
        let pipeline = match data.format() {
            ImageFormat::R8Unorm => self.mask,
            ImageFormat::Rg8Unorm => self.pair,
            ImageFormat::Rgba8Unorm => self.rgba,
            ImageFormat::Rgba8UnormSrgb => self.gamma,
            ImageFormat::Rgba16Float => self.hdr,
            _ => {
                return Err(RenderError::invalid(
                    "mips",
                    "compressed image needs offline mips",
                ));
            }
        };
        let (w, h) = data.extent();
        let pitch = |width: u32| {
            width
                .checked_mul(data.format().texel_size())
                .and_then(|n| n.checked_next_multiple_of(256))
                .ok_or(RenderError::invalid("mips", "pitch overflow"))
        };
        let size = u64::from(pitch((w / 2).max(1))?).saturating_mul(u64::from((h / 2).max(1)));
        // The second level of 16,384 x 16,384 texels in RGBA8 is twice what the default limits allow.
        let most = device.limits().max_storage_buffer_binding_size;
        if size > most {
            return Err(RenderError::limit_exceeded(
                "max_storage_buffer_binding_size",
                size,
                most,
            ));
        }
        let label = Some("generate mips");
        let buffer = device.create_buffer(&BufferDescriptor {
            label,
            size,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        })?;
        let mut resources = smallvec::SmallVec::<[(_, _); 32]>::new();
        let result = (|| -> Result<(), RenderError> {
            let mut encoder = CommandEncoder::new(label);
            for level in 1..levels {
                let (width, height) = level_extent(w, h, level);
                let view = device.create_texture_view(
                    texture,
                    &TextureViewDescriptor {
                        base_mip_level: level.saturating_sub(1),
                        mip_level_count: Some(1),
                        ..Default::default()
                    },
                )?;
                let group = match device.create_bind_group(
                    self.layout,
                    &BindGroupDescriptor {
                        label,
                        entries: &[
                            BindGroupEntry {
                                binding: 0,
                                resource: BindingResource::TextureView(view),
                            },
                            BindGroupEntry {
                                binding: 1,
                                resource: BindingResource::Buffer(BufferBinding {
                                    buffer,
                                    offset: 0,
                                    size: None,
                                }),
                            },
                        ],
                    },
                ) {
                    Ok(g) => g,
                    Err(e) => {
                        let _ = device.destroy_texture_view(view);
                        return Err(e.into());
                    }
                };
                resources.push((group, view));
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor { label });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, self.empty, &[]);
                pass.set_bind_group(1, group, &[]);
                pass.dispatch_workgroups(
                    // Texels in a word times the size of a group.
                    width.div_ceil(match data.format() {
                        ImageFormat::R8Unorm => 32,
                        ImageFormat::Rg8Unorm => 16,
                        _ => 8,
                    }),
                    height.div_ceil(8),
                    1,
                );
                pass.end();
                encoder.copy_buffer_to_texture(
                    TexelCopyBufferInfo {
                        buffer,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(pitch(width)?),
                            rows_per_image: None,
                        },
                    },
                    TexelCopyTextureInfo {
                        mip_level: level,
                        ..TexelCopyTextureInfo::new(texture)
                    },
                    Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            device.submit([encoder.finish()])?;
            Ok(())
        })();
        for (group, view) in resources {
            let _ = device.destroy_bind_group(group);
            let _ = device.destroy_texture_view(view);
        }
        let _ = device.destroy_buffer(buffer);
        result
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
#[path = "../../tests/support/gpu.rs"]
mod gpu;
#[cfg(test)]
use pragma_rhi as rhi;

#[test]
fn gpu_mips_preserve_uniform_texels_on_odd_extents() -> Result<(), RenderError> {
    use pragma_rhi::{DeviceDescriptor, TextureDescriptor, TextureUsages};
    for adapter in gpu::gpu_adapters() {
        let mut device = adapter.request_device(&DeviceDescriptor::default())?;
        let generator = Generator::new(&mut device, &crate::ShaderLibrary::new())?;
        for (format, pixel) in [
            (ImageFormat::R8Unorm, &[123u8][..]),
            (ImageFormat::Rg8Unorm, &[12, 201][..]),
            (ImageFormat::Rgba8Unorm, &[1, 2, 3, 255][..]),
            (ImageFormat::Rgba8UnormSrgb, &[34, 111, 203, 255][..]),
            (
                ImageFormat::Rgba16Float,
                &[0, 60, 0, 188, 1, 0, 255, 123][..],
            ),
        ] {
            let data = ImageData::new(format, 5, 3, pixel.repeat(15))?;
            let size = Extent3d {
                width: 5,
                height: 3,
                depth_or_array_layers: 1,
            };
            let texture = device.create_texture(&TextureDescriptor {
                size,
                format: format.texture_format(),
                mip_level_count: 3,
                usage: TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST
                    | TextureUsages::TEXTURE_BINDING,
                ..Default::default()
            })?;
            device.upload_texture(
                TexelCopyTextureInfo::new(texture),
                data.bytes(),
                TexelCopyBufferLayout::default(),
                size,
            )?;
            generator.generate(&mut device, texture, &data, 3)?;
            let last = device.read_texture(
                TexelCopyTextureInfo {
                    mip_level: 2,
                    ..TexelCopyTextureInfo::new(texture)
                },
                Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            )?;
            assert_eq!(last, pixel, "{:?} {format:?}", adapter.info());
            device.destroy_texture(texture)?;
        }
    }
    Ok(())
}

/// The first level against the same box filter computed here: noise, odd and even extents, every
/// format. 8-bit values may differ by the one step that rounding a half allows; `f16` by one ulp.
#[test]
fn gpu_mips_match_a_box_filter() -> Result<(), RenderError> {
    use pragma_rhi::{DeviceDescriptor, TextureDescriptor, TextureUsages};
    let encode = |v: f64| {
        if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    let decode = |v: f64| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    for adapter in gpu::gpu_adapters() {
        let mut device = adapter.request_device(&DeviceDescriptor::default())?;
        let generator = Generator::new(&mut device, &crate::ShaderLibrary::new())?;
        for (format, channels) in [
            (ImageFormat::R8Unorm, 1usize),
            (ImageFormat::Rg8Unorm, 2),
            (ImageFormat::Rgba8Unorm, 4),
            (ImageFormat::Rgba8UnormSrgb, 4),
            (ImageFormat::Rgba16Float, 4),
        ] {
            for (width, height) in [(5u32, 3u32), (16, 8), (37, 11), (1, 9)] {
                let (w, h) = (width as usize, height as usize);
                let mut seed = 1u32;
                let texels: Vec<u8> = (0..w * h * channels)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 24) as u8
                    })
                    .collect();
                let hdr = format == ImageFormat::Rgba16Float;
                let bytes = if hdr {
                    let halves = texels
                        .iter()
                        .map(|&t| half::f16::from_f32(f32::from(t) / 8.0));
                    halves.flat_map(half::f16::to_le_bytes).collect()
                } else {
                    texels.clone()
                };
                let data = ImageData::new(format, width, height, bytes)?;
                let texture = device.create_texture(&TextureDescriptor {
                    size: Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    format: format.texture_format(),
                    mip_level_count: 2,
                    usage: TextureUsages::COPY_SRC
                        | TextureUsages::COPY_DST
                        | TextureUsages::TEXTURE_BINDING,
                    ..Default::default()
                })?;
                device.upload_texture(
                    TexelCopyTextureInfo::new(texture),
                    data.bytes(),
                    TexelCopyBufferLayout::default(),
                    Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                )?;
                generator.generate(&mut device, texture, &data, 2)?;
                let (mw, mh) = ((w / 2).max(1), (h / 2).max(1));
                let level = device.read_texture(
                    TexelCopyTextureInfo {
                        mip_level: 1,
                        ..TexelCopyTextureInfo::new(texture)
                    },
                    Extent3d {
                        width: mw as u32,
                        height: mh as u32,
                        depth_or_array_layers: 1,
                    },
                )?;
                device.destroy_texture(texture)?;
                for (i, c) in (0..mw * mh).flat_map(|i| (0..channels).map(move |c| (i, c))) {
                    let (x, y) = (i % mw, i / mw);
                    let srgb = format == ImageFormat::Rgba8UnormSrgb && c < 3;
                    let mut sum = 0.0;
                    let mut count = 0.0;
                    for sy in y * h / mh..(y + 1) * h / mh {
                        for sx in x * w / mw..(x + 1) * w / mw {
                            let texel = f64::from(texels[(sy * w + sx) * channels + c]);
                            sum += match (hdr, srgb) {
                                (true, _) => texel / 8.0,
                                (_, true) => decode(texel / 255.0),
                                _ => texel / 255.0,
                            };
                            count += 1.0;
                        }
                    }
                    let mean = sum / count;
                    let at = i * channels + c;
                    let (got, want) = if hdr {
                        let bits = [level[at * 2], level[at * 2 + 1]];
                        let want = half::f16::from_f64(mean).to_bits();
                        (i64::from(u16::from_le_bytes(bits)), i64::from(want))
                    } else {
                        let value = if srgb { encode(mean) } else { mean };
                        (i64::from(level[at]), (value * 255.0).round() as i64)
                    };
                    assert!(
                        (got - want).abs() <= 1,
                        "{:?} {format:?} {w}x{h} texel {x},{y} channel {c}: {got}, not {want}",
                        adapter.info()
                    );
                }
            }
        }
    }
    Ok(())
}
