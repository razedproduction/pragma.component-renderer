//! Post-processing for the pragma renderer: features that change the scene's color before the output pass.
//!
//! [`Upscale`] brings a scene that was drawn at a smaller resolution to the size of its view. [`Develop`] finds
//! the exposure from the light of the picture, brings bright and dark places nearer to each other, and adds
//! bloom. [`Smooth`] smooths edges, over time or in one picture. Every part is a render feature of
//! `pragma_renderer_core` (`docs/architecture.md` §8).
#![forbid(unsafe_code)]

/// The renderer core this crate is built on.
pub use pragma_renderer_core;

use pragma_renderer_core::pragma_rhi::{
    Device, Extent3d, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureDescriptor,
    TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
};
use pragma_renderer_core::{RenderError, ShaderPackage};

mod develop;
mod smooth;
mod upscale;

pub use develop::{BloomSettings, Develop, LocalExposureSettings};
pub use smooth::{Smooth, TemporalSettings};
pub use upscale::{Upscale, UpscaleSettings};

/// The compiled shaders of this crate.
///
/// ```
/// let modules = pragma_renderer_post::SHADERS.modules().collect::<Vec<_>>();
/// assert_eq!(modules, ["pragma::develop", "pragma::fxaa", "pragma::temporal", "pragma::upscale"]);
/// ```
pub static SHADERS: ShaderPackage = include!("../shaders/package.rs");

/// Four texels of nothing, for a binding that has nothing to read.
fn nothing(device: &mut Device) -> Result<TextureView, RenderError> {
    let size = Extent3d {
        width: 4,
        height: 1,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("nothing"),
        size,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ..TextureDescriptor::default()
    })?;
    device.upload_texture(
        TexelCopyTextureInfo::new(texture),
        &[0; 16],
        TexelCopyBufferLayout {
            bytes_per_row: Some(16),
            ..TexelCopyBufferLayout::default()
        },
        size,
    )?;
    Ok(device.create_texture_view(texture, &TextureViewDescriptor::default())?)
}
