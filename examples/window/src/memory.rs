//! A small line in the lower left corner: how much memory this program has, on the GPU and in all, and why the quality is
//! not the one that was asked for. It lies over
//! the finished picture, so exposure, tone curve, bloom and the scale of the scene leave it alone.

use std::error::Error;
use std::fmt::Write;
use std::time::{Duration, Instant};

use pragma_renderer::core::{
    ImageData, ImageFormat, LinearRgba, QualityLevel, RenderLayers, RenderTarget, SceneCommands,
    TextureId,
};
use pragma_renderer::d2::{
    Camera2d, Camera2dId, CameraSize, Glyph, GlyphAtlas, Layer, LayerDesc, LayerSpace,
    Scene2dCommands, Sprite, SpriteFilter, SpriteId, SpriteTransform, TexelRect, Text,
};
use pragma_renderer::pragma_math::Vec2;

/// Over all that the scenes have.
const LAYER: Layer = Layer(2000);
/// What only the camera of the line sees.
const ONLY: RenderLayers = RenderLayers::layer(1);
/// How often it is made anew.
const EACH: Duration = Duration::from_millis(500);

/// Letters of 5 by 7 dots, a row in five bits.
const LETTERS: [(char, [u8; 7]); 37] = [
    ('0', [14, 17, 19, 21, 25, 17, 14]),
    ('1', [4, 12, 4, 4, 4, 4, 14]),
    ('2', [14, 17, 1, 2, 4, 8, 31]),
    ('3', [31, 2, 4, 2, 1, 17, 14]),
    ('4', [2, 6, 10, 18, 31, 2, 2]),
    ('5', [31, 16, 30, 1, 1, 17, 14]),
    ('6', [6, 8, 16, 30, 17, 17, 14]),
    ('7', [31, 1, 2, 4, 8, 8, 8]),
    ('8', [14, 17, 17, 14, 17, 17, 14]),
    ('9', [14, 17, 17, 15, 1, 2, 12]),
    ('a', [0, 0, 14, 1, 15, 17, 15]),
    ('d', [1, 1, 13, 19, 17, 17, 15]),
    ('e', [0, 0, 14, 17, 31, 16, 14]),
    ('f', [6, 9, 8, 28, 8, 8, 8]),
    ('g', [0, 15, 17, 17, 15, 1, 14]),
    ('h', [16, 16, 22, 25, 17, 17, 17]),
    ('i', [4, 0, 12, 4, 4, 4, 14]),
    ('l', [12, 4, 4, 4, 4, 4, 14]),
    ('m', [0, 0, 26, 21, 21, 17, 17]),
    ('n', [0, 0, 22, 25, 17, 17, 17]),
    ('o', [0, 0, 14, 17, 17, 17, 14]),
    ('p', [0, 0, 30, 17, 30, 16, 16]),
    ('r', [0, 0, 22, 25, 16, 16, 16]),
    ('s', [0, 0, 14, 16, 14, 1, 30]),
    ('t', [8, 8, 28, 8, 8, 9, 6]),
    ('u', [0, 0, 17, 17, 17, 19, 13]),
    ('w', [0, 0, 17, 17, 21, 21, 10]),
    ('y', [0, 0, 17, 17, 15, 1, 14]),
    (':', [0, 12, 12, 0, 12, 12, 0]),
    ('A', [14, 17, 17, 17, 31, 17, 17]),
    ('B', [30, 17, 17, 30, 17, 17, 30]),
    ('G', [14, 17, 16, 23, 17, 17, 15]),
    ('M', [17, 27, 21, 21, 17, 17, 17]),
    ('P', [30, 17, 17, 30, 16, 16, 16]),
    ('R', [30, 17, 17, 30, 20, 18, 17]),
    ('U', [17, 17, 17, 17, 17, 17, 14]),
    (',', [0, 0, 0, 0, 12, 4, 8]),
];
/// A letter with a texel of nothing around it.
const CELL: (u32, u32) = (7, 9);

/// The texture of [`LETTERS`], one beside the other.
pub fn letters() -> Result<ImageData, Box<dyn Error>> {
    let mut bytes = Vec::new();
    for y in 0..CELL.1 {
        for (_, rows) in LETTERS {
            for x in 0..CELL.0 {
                let row = y.checked_sub(1).and_then(|y| rows.get(y as usize));
                let bits = u32::from(row.copied().unwrap_or(0)) << 1;
                let dot = bits >> (CELL.0 - 1 - x) & 1 == 1;
                bytes.extend([if dot { 255 } else { 0 }, 0, 0, 255]);
            }
        }
    }
    let width = CELL.0 * LETTERS.len() as u32;
    Ok(ImageData::new(
        ImageFormat::Rgba8Unorm,
        width,
        CELL.1,
        bytes,
    )?)
}

/// The line, once it was shown.
pub struct Memory {
    camera: Camera2dId,
    settings: Camera2d,
    text: SpriteId,
    back: SpriteId,
    letters: TextureId,
    line: String,
    made: Option<Instant>,
    size: (u32, u32),
    shown: bool,
    /// The refused quality, and the one there is.
    refused: Refused,
}

pub type Refused = Option<(QualityLevel, QualityLevel)>;

impl Memory {
    pub fn new(c: &mut SceneCommands, target: RenderTarget) -> Result<Self, Box<dyn Error>> {
        c.set_layer(
            LAYER,
            LayerDesc {
                space: LayerSpace::Overlay,
                layers: ONLY,
                ..LayerDesc::default()
            },
        );
        let letters = c.add_texture(letters()?);
        let settings = Camera2d {
            size: CameraSize::PixelsPerUnit(1.0),
            order: 1000,
            layers: ONLY,
            ..Camera2d::over(target)
        };
        let sprite = Sprite {
            layer: LAYER,
            visible: false,
            ..Sprite::new(None, Vec2::ONE)
        };
        Ok(Self {
            camera: c.spawn_camera_2d(settings),
            settings,
            text: c.spawn_sprite(sprite),
            back: c.spawn_sprite(sprite),
            letters,
            line: String::new(),
            made: None,
            size: (0, 0),
            shown: false,
            refused: None,
        })
    }

    /// Twice in a second, and for another size of the window. In between it does nothing.
    pub fn step(
        &mut self,
        c: &mut SceneCommands,
        (counts, refused): (bool, Refused),
        size: (u32, u32),
        gpu: Option<u64>,
    ) {
        // A refusal is shown without the key too.
        let on = counts || refused.is_some();
        if (counts, refused) != (self.shown, self.refused) {
            (self.shown, self.refused) = (counts, refused);
            self.made = None;
            self.settings.active = on;
            c.update_camera_2d(self.camera, self.settings);
        }
        let fresh = self.made.is_some_and(|made| made.elapsed() < EACH);
        if !on || size.0 == 0 || (fresh && size == self.size) {
            return;
        }
        self.made = Some(Instant::now());
        self.size = size;
        self.line.clear();
        // Writing into a string does not fail.
        if let Some((asked, had)) = refused {
            let (asked, had) = (asked.name(), had.name());
            let _ = write!(
                self.line,
                "too little GPU memory for {asked}: this is {had}"
            );
        }
        if counts {
            let after = if refused.is_some() { ", " } else { "" };
            let _ = write!(self.line, "{after}this program");
            if let Some(bytes) = gpu {
                let _ = write!(self.line, ", GPU {} MB", bytes >> 20);
            }
            if let Some(bytes) = resident() {
                let _ = write!(self.line, ", RAM {} MB", bytes >> 20);
            }
        }
        // Whole pixels, larger where the window has many.
        let unit = (size.1 / 700 + 1) as f32;
        let (width, height) = (CELL.0 as f32 * unit, CELL.1 as f32 * unit);
        let mut pen = 0.0;
        let mut glyphs = Vec::with_capacity(self.line.len());
        for letter in self.line.chars() {
            if let Some(at) = LETTERS.iter().position(|(other, _)| *other == letter) {
                let x = at as u32 * CELL.0;
                let rect = TexelRect::new(x as u16, 0, CELL.0 as u16, CELL.1 as u16);
                let place = Vec2::new(pen, 0.0);
                glyphs.push(Glyph::new(place, Vec2::new(width, height), rect));
            }
            pen += 6.0 * unit;
        }
        // From the middle of the view, whose edges lie on pixels, to the corner.
        let corner = |inside: f32| {
            SpriteTransform::at(
                f64::from(8.0 + inside) - f64::from(size.0) * 0.5,
                f64::from(8.0 + inside) - f64::from(size.1) * 0.5,
            )
        };
        let edge = 2.0 * unit;
        let mut text = Text::new(self.letters, GlyphAtlas::Coverage, glyphs);
        text.sprite.layer = LAYER;
        text.sprite.filter = SpriteFilter::Nearest;
        text.sprite.transform = corner(edge).with_z(1.0);
        text.sprite.color = LinearRgba::rgb(0.75, 0.75, 0.75);
        c.update_sprite(self.text, text);
        c.update_sprite(
            self.back,
            Sprite {
                layer: LAYER,
                pivot: Vec2::ZERO,
                color: LinearRgba::new(0.0, 0.0, 0.0, 0.6),
                transform: corner(0.0),
                ..Sprite::new(
                    None,
                    Vec2::new(pen + unit + 2.0 * edge, height + 2.0 * edge),
                )
            },
        );
    }
}

/// The memory of this process, where the system says it in a file. Windows has a function for it, which takes
/// unsafe code or one more crate, so the line leaves it out there.
fn resident() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib << 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_of_a_refusal_is_there() {
        let names = QualityLevel::ALL.map(QualityLevel::name).concat();
        let line = format!(
            "too little GPU memory for : this is , this program, GPU 0123456789 MB, RAM {names}"
        );
        for letter in line.chars().filter(|letter| *letter != ' ') {
            assert!(
                LETTERS.iter().any(|(there, _)| *there == letter),
                "{letter}"
            );
        }
    }
}
