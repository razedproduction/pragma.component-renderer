//! An image of what is around, made up: a sky with clouds, hills, a bright window of light behind the camera
//! and a warm glow at the horizon. For the scenes with [`Surroundings`](pragma_renderer::d3::Surroundings).

use std::f32::consts::PI;

use pragma_renderer::core::{AssetError, ImageData, ImageFormat};
use pragma_renderer::pragma_math::{Vec3, scalar};

const SIZE: (u32, u32) = (512, 256);

/// The bits of a number of half precision, for those from 0 to 65504.
fn half(value: f32) -> u16 {
    if value < 6.104e-5 {
        return (value * 16_777_216.0) as u16;
    }
    let bits = value.min(65_504.0).to_bits();
    // The exponent has another start, and the mantissa ends 13 bits earlier.
    ((bits - (112 << 23)) >> 13) as u16
}

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// What there is in a direction, in kilonits.
fn radiance(d: Vec3, around: f32) -> Vec3 {
    let waves = |x: f32, y: f32| scalar::sin(x) * scalar::cos(y);
    let hills = 0.09 + 0.05 * scalar::sin(3.0 * around + 1.0) + 0.02 * scalar::sin(11.0 * around);
    if d.y < 0.0 {
        return Vec3::new(1.6, 1.5, 1.1) * (1.0 - 0.4 * -d.y);
    }
    let mut light = Vec3::new(11.0, 12.0, 13.5).lerp(Vec3::new(2.2, 4.6, 10.5), scalar::sqrt(d.y));
    // Clouds on a plane high above.
    let (x, z) = (d.x / (d.y + 0.15), d.z / (d.y + 0.15));
    let cloud = waves(1.7 * x, 1.3 * z)
        + 0.6 * waves(3.9 * x + z, 3.1 * z)
        + 0.3 * waves(8.3 * z, 7.1 * x + z);
    light = light.lerp(
        Vec3::splat(16.0),
        smooth(0.1, 0.9, cloud) * smooth(0.0, 0.2, d.y),
    );
    // Behind the camera, to the right and up: the sun behind thin clouds.
    let sun = d.dot(Vec3::new(0.55, 0.5, 0.67).normalize_or_zero());
    light += Vec3::new(260.0, 230.0, 180.0) * smooth(0.975, 0.995, sun);
    light += Vec3::new(20.0, 15.0, 9.0) * smooth(0.6, 1.0, sun);
    let ground = Vec3::new(0.9, 1.3, 0.6) * (0.6 + 4.0 * d.y);
    // Over a few texels: versions of a driver differ in how exactly they filter a hard edge.
    ground.lerp(light, smooth(hills - 0.03, hills + 0.03, d.y))
}

/// The image: 1 is a thousand nits.
pub fn image() -> Result<ImageData, AssetError> {
    let (width, height) = SIZE;
    let mut bytes = Vec::with_capacity((width * height * 8) as usize);
    for y in 0..height {
        let (sine, cosine) = scalar::sin_cos((y as f32 + 0.5) / height as f32 * PI);
        for x in 0..width {
            // The middle of the image is at -z.
            let around = ((x as f32 + 0.5) / width as f32 - 0.5) * 2.0 * PI;
            let (east, south) = scalar::sin_cos(around);
            let light = radiance(Vec3::new(sine * east, cosine, -sine * south), around);
            for value in [light.x, light.y, light.z, 1.0] {
                bytes.extend(half(value).to_le_bytes());
            }
        }
    }
    ImageData::new(ImageFormat::Rgba16Float, width, height, bytes)
}
