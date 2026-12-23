//! Compute mip generation. A packed buffer also supports sRGB and R8 targets
//! that cannot be bound as writable storage textures.

use super::{ImageData, ImageFormat, RenderError, level_extent};
use pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, CommandEncoder, ComputePassDescriptor, ComputePipeline,
    ComputePipelineDescriptor, Device, Extent3d, PipelineLayoutDescriptor, ShaderModuleDescriptor,
    ShaderSource, ShaderStages, TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo,
    Texture, TextureSampleType, TextureViewDescriptor, TextureViewDimension,
};

const SOURCE: &str = r"
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var<storage, read_write> dst: array<u32>;

fn size() -> vec2<u32> {return max(textureDimensions(src)/2u,vec2<u32>(1u));}
fn average(p:vec2<u32>)->vec4<f32>{
    let s=textureDimensions(src);
    let d=size();
    let a=p*s/d;
    let b=(p+vec2<u32>(1u))*s/d;
    var sum=vec4<f32>(0.0);
    for(var y=a.y;y<b.y;y++){
        for(var x=a.x;x<b.x;x++){
            sum+=textureLoad(src,vec2<i32>(i32(x),i32(y)),0);
        }
    }
    return sum/f32((b.x-a.x)*(b.y-a.y));
}
fn pitch(words:u32)->u32{return ((words+63u)/64u)*64u;}
fn store_rgba(p:vec2<u32>,srgb:bool){
    if any(p>=size()){return;}
    var v=average(p);
    if srgb {
        let c=v.rgb;
        v=vec4<f32>(select(1.055*pow(c,vec3<f32>(1.0/2.4))-0.055,12.92*c,c<=vec3<f32>(0.0031308)),v.a);
    }
    dst[p.y*pitch(size().x)+p.x]=pack4x8unorm(v);
}
@compute @workgroup_size(8,8) fn rgba(@builtin(global_invocation_id) p:vec3<u32>){store_rgba(p.xy,false);}
@compute @workgroup_size(8,8) fn gamma(@builtin(global_invocation_id) p:vec3<u32>){store_rgba(p.xy,true);}
// Baseline RHI validation does not enable SHADER_FLOAT16_IN_FLOAT32.
// Convert the averaged components with ties to even, including subnormals.
fn binary16(value:f32)->u32{
    let bits=bitcast<u32>(value);
    let s=(bits>>16u)&32768u;
    let a=bits&2147483647u;
    if a>2139095040u {return s|32256u;}
    if a>=1199566848u {return s|31744u;}
    if a<855638016u {return s;}
    if a<947912704u {
        let shift=126u-(a>>23u);
        let m=(a&8388607u)|8388608u;
        let bias=(1u<<(shift-1u))-1u+((m>>shift)&1u);
        return s|((m+bias)>>shift);
    }
    return s|((a-939524096u+4095u+((a>>13u)&1u))>>13u);
}
@compute @workgroup_size(8,8) fn hdr(@builtin(global_invocation_id) p:vec3<u32>){
    if any(p.xy>=size()){return;}
    let v=average(p.xy);
    let i=p.y*pitch(size().x*2u)+p.x*2u;
    dst[i]=binary16(v.x)|(binary16(v.y)<<16u);
    dst[i+1u]=binary16(v.z)|(binary16(v.w)<<16u);
}
@compute @workgroup_size(8,8) fn mask(@builtin(global_invocation_id) p:vec3<u32>){
    if p.x*4u>=size().x || p.y>=size().y{return;}
    var v=vec4<f32>(0.0);
    for(var i=0u;i<4u;i++){
        v[i]=average(vec2<u32>(min(p.x*4u+i,size().x-1u),p.y)).x;
    }
    dst[p.y*pitch((size().x+3u)/4u)+p.x]=pack4x8unorm(v);
}
";

#[derive(Debug)]
pub(super) struct Generator {
    empty: BindGroup,
    layout: BindGroupLayout,
    rgba: ComputePipeline,
    gamma: ComputePipeline,
    hdr: ComputePipeline,
    mask: ComputePipeline,
}

impl Generator {
    pub(super) fn new(device: &mut Device) -> Result<Self, RenderError> {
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
        let module = device.create_shader_module(&ShaderModuleDescriptor {
            label,
            source: ShaderSource::Wgsl(SOURCE),
        })?;
        let mut make = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label,
                layout: pipeline,
                module,
                entry_point: Some(entry),
            })
        };
        Ok(Self {
            empty,
            layout,
            rgba: make("rgba")?,
            gamma: make("gamma")?,
            hdr: make("hdr")?,
            mask: make("mask")?,
        })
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
        if size > device.limits().max_storage_buffer_binding_size {
            return Err(RenderError::invalid(
                "mips",
                "scratch exceeds storage binding limit",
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
                    width.div_ceil(if data.format() == ImageFormat::R8Unorm {
                        32
                    } else {
                        8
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

#[test]
fn gpu_mips_preserve_uniform_texels_on_odd_extents() -> Result<(), RenderError> {
    use pragma_rhi::{
        Backend, DeviceDescriptor, Instance, InstanceDescriptor, TextureDescriptor, TextureUsages,
    };
    for adapter in Instance::new(&InstanceDescriptor::default()).adapters() {
        if adapter.info().backend == Backend::Null {
            continue;
        }
        let mut device = adapter.request_device(&DeviceDescriptor::default())?;
        let generator = Generator::new(&mut device)?;
        for (format, pixel) in [
            (ImageFormat::R8Unorm, &[123u8][..]),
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
