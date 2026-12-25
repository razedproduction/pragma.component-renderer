//! The output pass alone (DECISIONS.md #113): every fragment entry over texels of scene color, against
//! values from an implementation of the curves outside of this repository.
// Test helpers outside `#[test]` functions may panic on a broken setup.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects
)]

#[path = "support/gpu.rs"]
mod gpu;

use pragma_renderer_core::pragma_rhi::{self as rhi, *};
use pragma_renderer_core::{SHADERS, ShaderLibrary, VIEW_UNIFORM_SIZE};

/// The side of the square of each texel: enough for the pattern of the dithering to even out.
const SIDE: u32 = 64;
/// Where the exposure is in the view uniform: after four matrices, the viewport and two numbers.
const EXPOSURE: usize = 4 * 64 + 16 + 8;

const CURVES: [&str; 4] = ["fs", "fs_reinhard", "fs_aces", "fs_agx"];

/// Light, and what each of the [`CURVES`] shows of it: sRGB-encoded, 255 being white.
type Case = ([f32; 3], [[f32; 3]; 4]);
const CASES: [Case; 9] = [
    ([0.0; 3], [[0.0; 3]; 4]),
    ([0.002; 3], [[6.59; 3], [8.02; 3], [0.0; 3], [0.73; 3]]),
    // A gray card: every curve leaves it.
    ([0.18; 3], [[117.65; 3]; 4]),
    ([1.0; 3], [[255.0; 3], [195.59; 3], [222.05; 3], [194.0; 3]]),
    (
        [16.0; 3],
        [[255.0; 3], [249.46; 3], [254.82; 3], [252.3; 3]],
    ),
    (
        [1.0, 0.2, 0.05],
        [
            [255.0, 123.55, 63.19],
            [195.59, 122.42, 67.8],
            [234.75, 136.36, 67.45],
            [203.27, 127.74, 82.68],
        ],
    ),
    (
        [0.02, 0.05, 0.2],
        [
            [38.68, 63.19, 123.55],
            [42.66, 67.8, 122.42],
            [4.9, 44.44, 118.97],
            [40.9, 65.33, 125.95],
        ],
    ),
    (
        [8.0, 6.0, 1.0],
        [
            [255.0, 255.0, 255.0],
            [244.28, 241.02, 195.59],
            [253.45, 251.43, 237.51],
            [247.79, 243.59, 208.03],
        ],
    ),
    // As much as scene color holds. The polynomial of AgX ends at 0.9987.
    (
        [65504.0 * 2.0; 3],
        [[255.0; 3], [255.0; 3], [255.0; 3], [254.67; 3]],
    ),
];

/// The texels of the picture that `entry` makes of the lights in [`CASES`], at a residual exposure of 2:
/// one square for each, the upper row with the alpha of lit surfaces and the lower with that of colors for
/// the display.
fn draw(device: &mut Device, entry: &str, format: TextureFormat) -> Vec<u8> {
    let mut library = ShaderLibrary::new();
    library.add_package(&SHADERS).unwrap();
    let module = library.create_module(device, "pragma::output").unwrap();
    let uniform = device
        .create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            }],
        })
        .unwrap();
    let texture = device
        .create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            }],
        })
        .unwrap();
    let layout = device
        .create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[uniform, texture],
        })
        .unwrap();
    let pipeline = device
        .create_render_pipeline(&RenderPipelineDescriptor {
            label: None,
            layout,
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
                entry_point: Some(entry),
                targets: &[Some(ColorTargetState::from(format))],
            }),
        })
        .unwrap();

    let size = Extent3d {
        width: SIDE * CASES.len() as u32,
        height: SIDE * 2,
        depth_or_array_layers: 1,
    };
    let scene = device
        .create_texture(&TextureDescriptor {
            size,
            format: TextureFormat::Rgba32Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            ..Default::default()
        })
        .unwrap();
    let mut texels = Vec::new();
    for y in 0..size.height {
        for x in 0..size.width {
            let [r, g, b] = CASES[(x / SIDE) as usize].0.map(|c| c / 2.0);
            let lit = if y < SIDE { 1.0 } else { 0.0 };
            texels.extend([r, g, b, lit].iter().flat_map(|v: &f32| v.to_le_bytes()));
        }
    }
    let rows = TexelCopyBufferLayout {
        bytes_per_row: Some(size.width * 16),
        ..Default::default()
    };
    device
        .upload_texture(TexelCopyTextureInfo::new(scene), &texels, rows, size)
        .unwrap();
    let mut view = vec![0u8; VIEW_UNIFORM_SIZE as usize];
    view[EXPOSURE..EXPOSURE + 4].copy_from_slice(&2.0f32.to_le_bytes());
    let buffer = device
        .create_buffer(&BufferDescriptor {
            label: None,
            size: VIEW_UNIFORM_SIZE,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })
        .unwrap();
    device.write_buffer(buffer, 0, &view).unwrap();
    let scene = device
        .create_texture_view(scene, &TextureViewDescriptor::default())
        .unwrap();
    let mut group = |layout, resource| {
        let entries = &[BindGroupEntry {
            binding: 0,
            resource,
        }];
        let desc = BindGroupDescriptor {
            label: None,
            entries,
        };
        device.create_bind_group(layout, &desc).unwrap()
    };
    let view = group(
        uniform,
        BindingResource::Buffer(BufferBinding {
            buffer,
            offset: 0,
            size: None,
        }),
    );
    let scene = group(texture, BindingResource::TextureView(scene));

    let target = device
        .create_texture(&TextureDescriptor {
            size,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            ..Default::default()
        })
        .unwrap();
    let attachment = device
        .create_texture_view(target, &TextureViewDescriptor::default())
        .unwrap();
    let mut encoder = CommandEncoder::new(None);
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(RenderPassColorAttachment::clear(
            attachment,
            Color::TRANSPARENT,
        ))],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, view, &[]);
    pass.set_bind_group(1, scene, &[]);
    pass.draw(0..3, 0..1);
    pass.end();
    device.submit([encoder.finish()]).unwrap();
    device
        .read_texture(TexelCopyTextureInfo::new(target), size)
        .unwrap()
}

/// The mean of a square of the picture, and the lowest and the highest value of each channel.
fn square(picture: &[u8], column: usize, row: usize) -> [(f32, u8, u8); 3] {
    let (side, width) = (SIDE as usize, SIDE as usize * CASES.len());
    [0, 1, 2].map(|channel| {
        let mut sum = 0u32;
        let (mut low, mut high) = (u8::MAX, 0);
        for y in 0..side {
            for x in 0..side {
                let at = ((row * side + y) * width + column * side + x) * 4;
                assert_eq!(picture[at + 3], 255);
                let value = picture[at + channel];
                sum += u32::from(value);
                (low, high) = (low.min(value), high.max(value));
            }
        }
        (sum as f32 / (side * side) as f32, low, high)
    })
}

/// With a curve the mean of a square is right to a small part of a step, which only the dithering can do,
/// and every pixel is one of the values next to it. Without one every pixel is the nearest value.
#[test]
fn every_curve_gives_the_values_of_its_reference() {
    for adapter in gpu::gpu_adapters() {
        let mut device = adapter
            .request_device(&DeviceDescriptor::default())
            .unwrap();
        for (curve, entry) in CURVES.into_iter().enumerate() {
            for (format, suffix) in [
                (TextureFormat::Rgba8UnormSrgb, ""),
                (TextureFormat::Rgba8Unorm, "_encode"),
            ] {
                let entry = format!("{entry}{suffix}");
                let picture = draw(&mut device, &entry, format);
                for (column, (light, shown)) in CASES.iter().enumerate() {
                    for (channel, right) in shown[curve].into_iter().enumerate() {
                        let (mean, low, high) = square(&picture, column, 0)[channel];
                        let what = format!(
                            "{entry} of {light:?}, channel {channel}: {mean} from {low} to {high} \
                             instead of {right}"
                        );
                        if curve == 0 {
                            assert!((mean - right).abs() < 0.55 && low == high, "{what}");
                        } else {
                            assert!((mean - right).abs() < 0.2, "{what}");
                            let near =
                                f32::from(low) > right - 1.2 && f32::from(high) < right + 1.2;
                            assert!(near, "{what}");
                        }
                        // For the display: shown as given, with every curve.
                        let (plain, low, high) = square(&picture, column, 1)[channel];
                        assert!((plain - shown[0][channel]).abs() < 0.55, "{what}: {plain}");
                        assert_eq!(low, high, "{what}");
                    }
                }
            }
        }
    }
}
