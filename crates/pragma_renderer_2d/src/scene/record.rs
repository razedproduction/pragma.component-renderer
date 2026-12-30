//! What a sprite is on the GPU and for the culling (DECISIONS.md #151).

use half::f16;
use pragma_math::{DVec3, Vec3, scalar};
use pragma_renderer_core::{LocalVolume, RenderError};

use crate::{Sprite, SpriteBlend, SpriteFilter, TextureAlpha};

/// Bytes of a sprite: `Sprite` in `pragma/flat.slang`.
pub(super) const RECORD: u32 = 64;
/// Bytes of a layer's data: `Layer` in the same file.
pub(super) const PARAMS: u32 = 32;
/// The same for layers that are lit.
pub(super) const LIT_PARAMS: u32 = 64;
/// Bytes of `Pixels` in `pragma/pixels.slang`.
pub(super) const PIXELS: u32 = 32;

const PREMULTIPLIED: u32 = 1 << 4;
const NEAREST: u32 = 1 << 5;
const FLIP_X: u32 = 1 << 6;
const FLIP_Y: u32 = 1 << 7;
const ADDITIVE: u32 = 1 << 8;
const MULTIPLY: u32 = 1 << 9;
const OPAQUE: u32 = 1 << 10;
const UNLIT: u32 = 1 << 11;
const NORMAL_MAP: u32 = 1 << 12;
const EMISSION_MAP: u32 = 1 << 13;

/// The bounds of a sprite in its cell.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct Bounds {
    pub(super) centre: Vec3,
    /// The cell's index.
    pub(super) cell: u32,
    /// Padded.
    pub(super) half: Vec3,
    /// Whether nothing below it is seen.
    pub(super) opaque: bool,
    /// Whether it stops the light of lamps with shadows.
    pub(super) casts: bool,
}

/// A sprite worked out: relative to `centre`, that of its cell.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shape {
    pub(super) pivot: Vec3,
    /// From the lower left corner to the right and up.
    pub(super) right: (f32, f32),
    pub(super) up: (f32, f32),
}

impl Shape {
    /// `None` when the sprite cannot be seen anywhere.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] for a value that is not finite.
    pub(super) fn of(sprite: &Sprite, centre: DVec3) -> Result<Option<Self>, RenderError> {
        let transform = &sprite.transform;
        let size = sprite.size * transform.scale;
        let finite = size.is_finite()
            && transform.rotation.is_finite()
            && sprite.pivot.is_finite()
            && sprite.sort_point.is_finite()
            && sprite.color.is_finite()
            && sprite.emission.is_finite();
        if !finite {
            return Err(RenderError::invalid("sprite", "a value is not finite"));
        }
        let empty = |rect: crate::TexelRect| rect.width == 0 || rect.height == 0;
        if !sprite.visible
            || size.x == 0.0
            || size.y == 0.0
            || (sprite.color.a <= 0.0 && sprite.blend != SpriteBlend::Opaque)
            || sprite.rect.is_some_and(empty)
        {
            return Ok(None);
        }
        let (sin, cos) = if transform.rotation == 0.0 {
            (0.0, 1.0)
        } else {
            scalar::sin_cos(transform.rotation)
        };
        let at = DVec3::new(transform.position.x, transform.position.y, transform.z);
        Ok(Some(Self {
            pivot: (at - centre).as_vec3(),
            right: (cos * size.x, sin * size.x),
            up: (-sin * size.y, cos * size.y),
        }))
    }

    pub(super) fn bounds(&self, sprite: &Sprite, cell: u32) -> Bounds {
        let (x, y) = (0.5 - sprite.pivot.x, 0.5 - sprite.pivot.y);
        let centre = self.pivot
            + Vec3::new(
                self.right.0 * x + self.up.0 * y,
                self.right.1 * x + self.up.1 * y,
                0.0,
            );
        let half = Vec3::new(
            (self.right.0.abs() + self.up.0.abs()) * 0.5,
            (self.right.1.abs() + self.up.1.abs()) * 0.5,
            0.0,
        );
        Bounds {
            centre,
            cell,
            half: LocalVolume::pad(centre, half),
            opaque: sprite.blend == SpriteBlend::Opaque,
            casts: sprite.casts_shadow
                && matches!(sprite.blend, SpriteBlend::Alpha | SpriteBlend::Opaque),
        }
    }

    pub(super) fn record(
        &self,
        sprite: &Sprite,
        object: u32,
        detail: u32,
    ) -> [u8; RECORD as usize] {
        let rect = sprite.rect.unwrap_or(crate::TexelRect::new(0, 0, 0, 0));
        let pair = |low: u16, high: u16| u32::from(low) | (u32::from(high) << 16);
        let [r, g, b, a] = sprite
            .color
            .to_array()
            .map(|v| f16::from_f32_const(v).to_bits());
        // Whole words: field by field into bytes takes longer than all the rest of a moving sprite.
        let words: [u32; RECORD as usize / 4] = [
            self.pivot.x.to_bits(),
            self.pivot.y.to_bits(),
            self.pivot.z.to_bits(),
            object,
            self.right.0.to_bits(),
            self.right.1.to_bits(),
            self.up.0.to_bits(),
            self.up.1.to_bits(),
            pair(rect.x, rect.y),
            pair(rect.width, rect.height),
            pair(r, g),
            pair(b, a),
            sprite.pivot.x.to_bits(),
            sprite.pivot.y.to_bits(),
            flags(sprite),
            detail,
        ];
        let mut bytes = [0u8; RECORD as usize];
        for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = word.to_le_bytes();
        }
        bytes
    }
}

fn flags(sprite: &Sprite) -> u32 {
    let mut flags = sprite
        .rect
        .map_or(0, |rect| coarsest_level(rect, sprite.padding));
    for (is, flag) in [
        (sprite.alpha == TextureAlpha::Premultiplied, PREMULTIPLIED),
        (sprite.filter == SpriteFilter::Nearest, NEAREST),
        (sprite.flip_x, FLIP_X),
        (sprite.flip_y, FLIP_Y),
        (sprite.blend == SpriteBlend::Additive, ADDITIVE),
        (sprite.blend == SpriteBlend::Multiply, MULTIPLY),
        (sprite.blend == SpriteBlend::Opaque, OPAQUE),
        (!is_lit(sprite), UNLIT),
        (sprite.normal_map.is_some(), NORMAL_MAP),
        (sprite.emission_map.is_some(), EMISSION_MAP),
    ] {
        if is {
            flags |= flag;
        }
    }
    if sprite.emission > 0.0 {
        // As much as a half float has.
        let emission = f16::from_f32_const(sprite.emission.min(65504.0));
        flags |= u32::from(emission.to_bits()) << 16;
    }
    flags
}

/// Whether light matters to it, where its layer has some.
pub(super) fn is_lit(sprite: &Sprite) -> bool {
    !sprite.unlit && matches!(sprite.blend, SpriteBlend::Alpha | SpriteBlend::Opaque)
}

/// The coarsest mip level of which no texel within `rect` has a part of what is around it: as often as
/// all of its sides can be halved, or as the padding allows (DECISIONS.md #146).
fn coarsest_level(rect: crate::TexelRect, padding: u16) -> u32 {
    let sides = rect.x | rect.y | rect.width | rect.height;
    // A level with texels of 2^n: they reach at most 2^n - 1 over the edge.
    let padded = padding.checked_ilog2().unwrap_or(0);
    sides.trailing_zeros().max(padded).min(15)
}

/// The order of a sprite: layer, height, then the number of its turn (DECISIONS.md #148).
pub(super) fn key(layer: crate::Layer, height: f64, turn: u64) -> u128 {
    // No -0, which would be below 0.
    let bits = (height + 0.0).to_bits();
    let sign = 1u64 << 63;
    let height = if bits & sign == 0 { bits | sign } else { !bits };
    let layer = u16::from_ne_bytes(layer.0.to_ne_bytes()) ^ 0x8000;
    (u128::from(layer) << 112) | (u128::from(height) << 48) | u128::from(turn & TURNS)
}

/// The turns there are; the upper half is for sprites of one frame.
pub(super) const TURNS: u64 = (1 << 48) - 1;

/// The layer of a key.
pub(super) const fn layer_of(key: u128) -> crate::Layer {
    let bits = (key >> 112) as u16 ^ 0x8000;
    crate::Layer(i16::from_ne_bytes(bits.to_ne_bytes()))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::spirv;
    use crate::{Layer, TexelRect};
    use pragma_math::Vec2;
    use pragma_renderer_core::LinearRgba;

    fn module(name: &str) -> &'static [u8] {
        let mut all = crate::SHADERS.variants();
        all.find(|(module, ..)| *module == name).unwrap().2
    }

    #[test]
    fn keys_order_by_layer_height_and_turn() {
        let heights = [
            f64::NEG_INFINITY,
            -1.0e300,
            -2.0,
            -1.0e-300,
            0.0,
            1.0e-300,
            0.5,
            1.0e9,
            f64::INFINITY,
        ];
        let mut last = None;
        for layer in [i16::MIN, -1, 0, 1, i16::MAX] {
            for height in heights {
                for turn in [0, 1, TURNS] {
                    let key = key(Layer(layer), height, turn);
                    assert!(last < Some(key));
                    assert_eq!(layer_of(key), Layer(layer));
                    last = Some(key);
                }
            }
        }
        assert_eq!(key(Layer(0), -0.0, 3), key(Layer(0), 0.0, 3));
    }

    #[test]
    fn levels_do_not_mix_neighbours() {
        let level = |x, y, w, h, padding| coarsest_level(TexelRect::new(x, y, w, h), padding);
        assert_eq!(level(16, 32, 16, 48, 0), 4);
        assert_eq!(level(16, 33, 16, 48, 0), 0);
        assert_eq!(level(16, 33, 16, 48, 1), 0);
        assert_eq!(level(16, 33, 16, 48, 4), 2);
        assert_eq!(level(16, 33, 16, 48, 7), 2);
        assert_eq!(level(0, 0, 32768, 32768, 0), 15);
    }

    #[test]
    fn records_are_what_the_shader_reads() {
        let sprite = Sprite {
            rect: Some(TexelRect::new(16, 32, 48, 64)),
            pivot: Vec2::new(0.25, 0.75),
            color: LinearRgba::new(0.5, 2.0, 0.25, 1.0),
            flip_y: true,
            blend: SpriteBlend::Multiply,
            emission: 1.5,
            ..Sprite::new(None, Vec2::new(3.0, 5.0))
        };
        let shape = Shape::of(&sprite, DVec3::new(-1.0, -2.0, -3.0))
            .unwrap()
            .unwrap();
        let bytes = shape.record(&sprite, 0, 9);
        let members = spirv::members(module("pragma::sprite"), "Sprite");
        let read = |name, lane| spirv::read(&bytes, &members, name, lane);
        assert_eq!(
            [0, 1, 2].map(|lane| read("position", lane)),
            [1.0, 2.0, 3.0]
        );
        assert_eq!(
            [0, 1, 2, 3].map(|lane| read("sides", lane)),
            [3.0, 0.0, 0.0, 5.0]
        );
        assert_eq!([0, 1].map(|lane| read("pivot", lane)), [0.25, 0.75]);
        let bits = |name, lane| read(name, lane).to_bits();
        let half_of = |v: f32| u32::from(f16::from_f32(v).to_bits());
        assert_eq!(bits("rect", 0), 16 | 32 << 16);
        assert_eq!(bits("rect", 1), 48 | 64 << 16);
        assert_eq!(
            bits("flags", 0),
            4 | FLIP_Y | MULTIPLY | UNLIT | half_of(1.5) << 16
        );
        assert_eq!(bits("detail", 0), 9);
        let half = |bits: u32| f16::from_bits(bits as u16).to_f32();
        assert_eq!(half(bits("color", 0) >> 16), 2.0);
        assert_eq!(half(bits("color", 1)), 0.25);
    }
}
