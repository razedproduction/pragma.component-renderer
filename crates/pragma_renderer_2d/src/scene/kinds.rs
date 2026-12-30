//! What is in the order besides sprites (DECISIONS.md #156): each is a sprite, for its place and bounds,
//! and what its shader needs on top of that.

use std::sync::Arc;

use half::f16;
use pragma_math::{Vec2, scalar};
use pragma_renderer_core::pragma_rhi::{Device, Limits};
use pragma_renderer_core::{LinearRgba, PrepareContext, RenderError, ResidentBuffer};

use super::maps::MapState;
use super::oom;
use crate::{
    Drawable, Glyph, GlyphAtlas, LineCap, NineSlice, ShapeForm, SliceFill, Sprite, SpriteBlend,
    TexelRect, Text, TextureAlpha,
};

/// Bytes of a slot of the details: two `Detail` in `pragma/flat.slang`.
pub(super) const DETAILS: u32 = 64;
const WORDS: usize = DETAILS as usize / 4;

/// The shader of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Family {
    Sprite,
    Slices,
    Glyphs,
    Shapes,
    Tiles,
}

impl Family {
    pub(super) const ALL: [Self; 5] = [
        Self::Sprite,
        Self::Slices,
        Self::Glyphs,
        Self::Shapes,
        Self::Tiles,
    ];
}

/// What a kind has more than its sprite.
#[derive(Debug)]
pub(super) struct Kind {
    pub(super) family: Family,
    style: [u32; WORDS],
    /// What is wrong with it.
    error: Option<&'static str>,
    pub(super) more: More,
}

#[derive(Debug)]
pub(super) enum More {
    Nothing,
    Glyphs(Arc<[Glyph]>),
    Map(Box<MapState>),
}

impl PartialEq for Kind {
    fn eq(&self, other: &Self) -> bool {
        self.family == other.family
            && self.style == other.style
            && self.error == other.error
            && match (&self.more, &other.more) {
                (More::Nothing, More::Nothing) => true,
                (More::Glyphs(a), More::Glyphs(b)) => Arc::ptr_eq(a, b) || a == b,
                (More::Map(a), More::Map(b)) => a.like(b),
                _ => false,
            }
    }
}

/// A kind of the store, and where it is on the device.
#[derive(Debug)]
pub(super) struct Extra {
    pub(super) kind: Kind,
    /// Whether it is not there as it is.
    pub(super) changed: bool,
    /// Whether views have to look at it again.
    pub(super) relist: bool,
    /// Of the details.
    slot: Option<u32>,
    /// Slots of the details with two glyphs each.
    glyphs: Vec<u32>,
    count: usize,
}

fn halves(color: LinearRgba) -> [u32; 2] {
    let [r, g, b, a] = color
        .to_array()
        .map(|v| u32::from(f16::from_f32(v).to_bits()));
    [r | g << 16, b | a << 16]
}

const fn pair(low: u16, high: u16) -> u32 {
    low as u32 | (high as u32) << 16
}

fn bits<const N: usize>(values: [f32; N]) -> [u32; N] {
    values.map(f32::to_bits)
}

/// A sprite whose quad is the box from `low` to `high` around the place of its transform.
fn boxed(sprite: Sprite, (low, high): (Vec2, Vec2)) -> Sprite {
    let size = high - low;
    Sprite {
        size,
        pivot: -low / size,
        flip_x: false,
        flip_y: false,
        blend: soft(sprite.blend),
        ..sprite
    }
}

/// What has holes hides nothing.
fn soft(blend: SpriteBlend) -> SpriteBlend {
    match blend {
        SpriteBlend::Opaque => SpriteBlend::Alpha,
        blend => blend,
    }
}

/// What has no place in a picture has none in maps.
fn plain(sprite: Sprite) -> Sprite {
    Sprite {
        normal_map: None,
        emission_map: None,
        ..sprite
    }
}

/// Out of every view: for what has nothing to show.
fn nothing(sprite: Sprite) -> Sprite {
    Sprite {
        size: Vec2::ZERO,
        pivot: Vec2::ZERO,
        ..sprite
    }
}

impl Kind {
    /// The sprite of a drawable, and the rest.
    pub(super) fn of(drawable: Drawable) -> Result<(Sprite, Option<Self>), RenderError> {
        let (sprite, kind) = match drawable {
            Drawable::Sprite(sprite) => return Ok((sprite, None)),
            Drawable::NineSlice(slice) => slices(&slice),
            Drawable::Text(text) => {
                let (sprite, kind) = glyphs(&text);
                (plain(sprite), kind)
            }
            Drawable::Shape(shape) => {
                let (sprite, kind) = shapes(&shape);
                (plain(sprite), kind)
            }
            Drawable::TileMap(map) => {
                let (sprite, style, map) = MapState::of(map)?;
                let wrong = style[2] == 0;
                let kind = Self {
                    family: Family::Tiles,
                    style,
                    error: wrong.then_some("a tile set has no columns"),
                    more: More::Map(Box::new(map)),
                };
                let blend = soft(sprite.blend);
                (Sprite { blend, ..sprite }, kind)
            }
        };
        Ok((sprite, Some(kind)))
    }

    const fn plain(family: Family, style: [u32; WORDS], error: Option<&'static str>) -> Self {
        Self {
            family,
            style,
            error,
            more: More::Nothing,
        }
    }

    /// What is drawn of each glyph, from the lowest: 2 its shadow, 1 its outline, 0 itself.
    fn parts(&self) -> impl Iterator<Item = u32> {
        let [.., outline, shadow] = self.style;
        let parts = [(2, shadow != 0), (1, outline != 0), (0, true)];
        parts
            .into_iter()
            .filter_map(|(part, is)| is.then_some(part))
    }
}

fn slices(slice: &NineSlice) -> (Sprite, Kind) {
    let sprite = slice.sprite;
    let borders = slice.borders;
    let size = sprite.size.abs();
    let unit = slice.units_per_texel;
    let fits = |room: f32, a: u16, b: u16| {
        let both = f32::from(a) + f32::from(b);
        if both * unit > room {
            room / both
        } else {
            unit
        }
    };
    let across = fits(size.x, borders.left, borders.right);
    let down = fits(size.y, borders.top, borders.bottom);
    let wrong = !(unit > 0.0 && unit < f32::INFINITY);
    let mut repeat = 0;
    for (fill, bit) in [(slice.across, 1), (slice.down, 2)] {
        if fill == SliceFill::Repeat {
            repeat |= bit;
        }
    }
    let [w, h, x, y] = bits([size.x, size.y, across, down]);
    let mut style = [0; WORDS];
    let words = [
        w,
        h,
        x,
        y,
        pair(borders.left, borders.top),
        pair(borders.right, borders.bottom),
        repeat,
    ];
    for (to, word) in style.iter_mut().zip(words) {
        *to = word;
    }
    let error = wrong.then_some("the borders of a 9-slice have no size");
    (sprite, Kind::plain(Family::Slices, style, error))
}

fn glyphs(text: &Text) -> (Sprite, Kind) {
    let (atlas, range) = match text.atlas {
        GlyphAtlas::Coverage => (0, 0.0),
        GlyphAtlas::Distances {
            range,
            alpha: false,
        } => (1, range),
        GlyphAtlas::Distances { range, alpha: true } => (3, range),
        GlyphAtlas::Color => (2, 0.0),
    };
    let distances = matches!(atlas, 1 | 3);
    let outline = text
        .outline
        .filter(|line| distances && line.width != 0.0 && line.color.a > 0.0);
    let shadow = text.shadow.filter(|shadow| shadow.color.a > 0.0);
    let mut low = Vec2::splat(f32::INFINITY);
    let mut high = -low;
    let mut wrong = false;
    for glyph in text.glyphs.iter() {
        // One that is empty, a space, has no box.
        if glyph.size.x > 0.0 && glyph.size.y > 0.0 {
            low = low.min(glyph.position);
            high = high.max(glyph.position + glyph.size);
        }
        wrong |= !(glyph.position.is_finite() && glyph.size.is_finite() && glyph.color.is_finite());
    }
    let empty = !(low.x < high.x && low.y < high.y);
    let offset = shadow.map_or(Vec2::ZERO, |shadow| shadow.offset);
    low = low.min(low + offset);
    high = high.max(high + offset);
    let [mut spread, mut softness, mut width] = [0.0; 3];
    let mut colors = [[0; 2]; 2];
    if let Some(outline) = outline {
        width = outline.width;
        colors[0] = halves(outline.color);
        wrong |= !(outline.color.is_finite() && (0.0..f32::INFINITY).contains(&width));
    }
    if let Some(shadow) = shadow {
        (spread, softness) = (shadow.spread, shadow.softness);
        colors[1] = halves(shadow.color);
        wrong |= !(shadow.color.is_finite()
            && offset.is_finite()
            && spread.is_finite()
            && (0.0..f32::INFINITY).contains(&softness));
    }
    if distances {
        wrong |= !(range > 0.0 && range < f32::INFINITY);
    }
    let [[a, b], [c, d]] = colors;
    let size = high - low;
    let [w, h] = bits([size.x, size.y]);
    let [x, y, s, t, o] = bits([offset.x, offset.y, spread, softness, width]);
    let style = [
        w,
        h,
        atlas,
        range.to_bits(),
        a,
        b,
        c,
        d,
        x,
        y,
        s,
        t,
        o,
        0,
        u32::from(outline.is_some()),
        u32::from(shadow.is_some()),
    ];
    let mut sprite = Sprite {
        // No level of it is aligned: only the padding allows coarser ones.
        rect: Some(TexelRect::new(1, 1, 1, 1)),
        ..text.sprite
    };
    if atlas != 2 {
        sprite.alpha = TextureAlpha::Straight;
    }
    let sprite = if wrong {
        // Any size: what is wrong is said when it is about to be drawn.
        boxed(sprite, (Vec2::ZERO, Vec2::ONE))
    } else if empty {
        nothing(sprite)
    } else {
        boxed(sprite, (low, high))
    };
    let error = wrong.then_some("a value of a text is not finite, or a width is negative");
    let mut kind = Kind::plain(Family::Glyphs, style, error);
    kind.more = More::Glyphs(Arc::clone(&text.glyphs));
    (sprite, kind)
}

const CIRCLE: u32 = 0;
const RING: u32 = 1;
const RECTANGLE: u32 = 2;
const LINE: u32 = 3;
const LINE_ROUND: u32 = 4;
const ARC: u32 = 5;
const ARC_ROUND: u32 = 6;
const TRIANGLE: u32 = 7;

/// A form as the shader has it.
struct Form {
    kind: u32,
    /// `p` and `q` in the shader.
    p: [f32; 4],
    q: [f32; 2],
    /// Half of how thin it is.
    thin: f32,
    bounds: (Vec2, Vec2),
}

impl Form {
    fn around(kind: u32, p: [f32; 4], thin: f32, reach: Vec2) -> Self {
        Self {
            kind,
            p,
            q: [0.0; 2],
            thin,
            bounds: (-reach, reach),
        }
    }

    /// A part of a ring: `radius` in the middle, half of the width.
    fn arc(radius: f32, half: f32, start: f32, sweep: f32, round: bool) -> Self {
        use std::f32::consts::{FRAC_PI_2, PI, TAU};
        let (start, sweep) = if sweep < 0.0 {
            (start + sweep, -sweep)
        } else {
            (start, sweep)
        };
        if sweep >= TAU {
            return Self::ring(radius, half);
        }
        let (sin, cos) = scalar::sin_cos((sweep * 0.5).min(PI));
        let (y, x) = scalar::sin_cos(start + sweep * 0.5);
        // The ends, and what it passes of the axes.
        let mut low = Vec2::splat(f32::INFINITY);
        let mut high = -low;
        let mut reach = |angle: f32, inner: bool| {
            let (sin, cos) = scalar::sin_cos(angle);
            let way = Vec2::new(cos, sin);
            let ends = if inner && !round {
                [radius - half, radius + half]
            } else {
                [radius; 2]
            };
            for at in ends {
                low = low.min(way * at);
                high = high.max(way * at);
            }
        };
        reach(start, true);
        reach(start + sweep, true);
        let first = scalar::ceil(start / FRAC_PI_2);
        for quarter in 0..4u8 {
            let angle = (first + f32::from(quarter)) * FRAC_PI_2;
            if angle < start + sweep {
                reach(angle, false);
            }
        }
        // An outer edge is half of the width beyond the middle.
        let more = Vec2::splat(half);
        Self {
            kind: if round { ARC_ROUND } else { ARC },
            p: [radius, half, sin, cos],
            q: [x, y],
            thin: half,
            bounds: (low - more, high + more),
        }
    }

    fn ring(radius: f32, half: f32) -> Self {
        let p = [radius, half, 0.0, 0.0];
        Self::around(RING, p, half, Vec2::splat(radius + half))
    }

    /// `None` for one without an area.
    fn of(form: ShapeForm) -> Option<Self> {
        let form = match form {
            ShapeForm::Circle { radius } => {
                let p = [radius, 0.0, 0.0, 0.0];
                Self::around(CIRCLE, p, radius, Vec2::splat(radius))
            }
            ShapeForm::Ring { radius, width } => Self::ring(radius, width * 0.5),
            ShapeForm::Rectangle { size, radii } => {
                let half = size * 0.5;
                let least = half.x.min(half.y);
                let [a, b, c, d] = radii.map(|r| r.max(0.0).min(least));
                Self {
                    q: [c, d],
                    ..Self::around(RECTANGLE, [half.x, half.y, a, b], least, half)
                }
            }
            ShapeForm::Line {
                from,
                to,
                width,
                cap,
            } => {
                let (middle, way) = ((from + to) * 0.5, (to - from) * 0.5);
                let half = width * 0.5;
                let more = Vec2::splat(half);
                Self {
                    kind: if cap == LineCap::Round {
                        LINE_ROUND
                    } else {
                        LINE
                    },
                    p: [middle.x, middle.y, way.x, way.y],
                    q: [0.0; 2],
                    thin: half,
                    bounds: (from.min(to) - more, from.max(to) + more),
                }
            }
            ShapeForm::Arc {
                radius,
                width,
                start,
                sweep,
                cap,
            } => Self::arc(radius, width * 0.5, start, sweep, cap == LineCap::Round),
            ShapeForm::Pie {
                radius,
                start,
                sweep,
            } if sweep.abs() < std::f32::consts::TAU => {
                Self::arc(radius * 0.5, radius * 0.5, start, sweep, false)
            }
            ShapeForm::Pie { radius, .. } => return Self::of(ShapeForm::Circle { radius }),
            ShapeForm::Triangle { corners: [a, b, c] } => {
                let (u, v) = (b - a, c - a);
                let area = u.x * v.y - u.y * v.x;
                let (b, c) = if area < 0.0 { (c, b) } else { (b, c) };
                let around = a.distance(b) + b.distance(c) + c.distance(a);
                Self {
                    kind: TRIANGLE,
                    p: [a.x, a.y, b.x, b.y],
                    q: [c.x, c.y],
                    // The radius of the circle within; not 0 / 0 for three corners in one place.
                    thin: if around == 0.0 {
                        0.0
                    } else {
                        area.abs() / around
                    },
                    bounds: (a.min(b).min(c), a.max(b).max(c)),
                }
            }
        };
        // Not for a NaN, which is an error and not nothing.
        (form.thin > 0.0 || form.thin.is_nan()).then_some(form)
    }
}

fn shapes(shape: &crate::Shape) -> (Sprite, Kind) {
    let sprite = Sprite {
        texture: None,
        rect: None,
        ..shape.sprite
    };
    let border = shape.border.filter(|border| border.width != 0.0);
    let (width, edge) = border.map_or((0.0, LinearRgba::TRANSPARENT), |b| (b.width, b.color));
    let seen = shape.fill.a > 0.0 || edge.a > 0.0;
    let wrong = !(shape.fill.is_finite()
        && edge.is_finite()
        && (0.0..f32::INFINITY).contains(&width)
        && shape.softness >= 0.0
        && shape.softness < f32::INFINITY);
    let error = wrong.then_some("a value of a shape is not finite, or a width is negative");
    let Some(form) = Form::of(shape.form).filter(|_| seen || wrong) else {
        return (
            nothing(sprite),
            Kind::plain(Family::Shapes, [0; WORDS], error),
        );
    };
    let (low, high) = form.bounds;
    let more = Vec2::splat(shape.softness);
    let sprite = boxed(sprite, (low - more, high + more));
    let [a, b, c, d] = bits(form.p);
    let [e, f] = bits(form.q);
    let [soft, border, thin] = bits([shape.softness, width, form.thin]);
    let [g, h] = halves(shape.fill);
    let [i, j] = halves(edge);
    let [w, x] = bits([sprite.size.x, sprite.size.y]);
    let style = [
        form.kind, soft, border, thin, a, b, c, d, e, f, g, h, i, j, w, x,
    ];
    (sprite, Kind::plain(Family::Shapes, style, error))
}

fn bytes<const W: usize, const B: usize>(words: &[u32; W]) -> [u8; B] {
    let mut bytes = [0u8; B];
    for (to, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *to = word.to_le_bytes();
    }
    bytes
}

impl Extra {
    pub(super) const fn new(kind: Kind) -> Self {
        Self {
            kind,
            changed: true,
            relist: true,
            slot: None,
            glyphs: Vec::new(),
            count: 0,
        }
    }

    /// Where its shader finds it: `Sprite.detail`.
    pub(super) fn detail(&self) -> u32 {
        self.slot.unwrap_or(0)
    }

    /// Another in its place.
    pub(super) fn replace(&mut self, gone: &mut Vec<MapState>, kind: Kind) {
        let old = std::mem::replace(&mut self.kind, kind);
        if let More::Map(mut old) = old.more {
            if let More::Map(new) = &mut self.kind.more {
                new.take_over(&mut old);
            }
            gone.push(*old);
        }
        self.changed = true;
        self.relist = true;
    }

    /// Brings it to the device, for the sprite in slot `sprite`.
    pub(super) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
        details: &mut ResidentBuffer,
        sprite: u32,
    ) -> Result<(), RenderError> {
        if let Some(error) = self.kind.error {
            return Err(RenderError::invalid("sprite", error));
        }
        let limits = *cx.device().limits();
        let style: [u8; DETAILS as usize] = bytes(&self.kind.style);
        match self.slot {
            Some(slot) => details.write(slot, 0, &style),
            None => self.slot = Some(details.insert(&style, &limits)?),
        }
        match &mut self.kind.more {
            More::Nothing | More::Glyphs(_) => self.write_glyphs(details, &limits, sprite)?,
            More::Map(map) => map.fill(cx)?,
        }
        self.changed = false;
        Ok(())
    }

    fn write_glyphs(
        &mut self,
        details: &mut ResidentBuffer,
        limits: &Limits,
        sprite: u32,
    ) -> Result<(), RenderError> {
        let glyphs: &[Glyph] = match &self.kind.more {
            More::Glyphs(glyphs) => glyphs,
            _ => &[],
        };
        // Until all of them are there.
        self.count = 0;
        let pairs = glyphs.chunks(2);
        while self.glyphs.len() > pairs.len() {
            if let Some(slot) = self.glyphs.pop() {
                details.remove(slot);
            }
        }
        let more = pairs.len().saturating_sub(self.glyphs.len());
        self.glyphs.try_reserve(more).map_err(oom)?;
        for (at, pair_of) in pairs.enumerate() {
            let mut words = [0u32; WORDS];
            for (to, glyph) in words.as_chunks_mut::<8>().0.iter_mut().zip(pair_of) {
                let [x, y] = bits([glyph.position.x, glyph.position.y]);
                let [w, h] = [glyph.size.x, glyph.size.y].map(|v| f16::from_f32(v).to_bits());
                let rect = glyph.rect;
                // Without texels it is not drawn; no width would be the whole atlas.
                let empty = rect.width == 0 || rect.height == 0;
                let [r, b] = halves(glyph.color);
                *to = [
                    x,
                    y,
                    if empty { 0 } else { pair(w, h) },
                    sprite,
                    pair(rect.x, rect.y),
                    pair(rect.width, rect.height),
                    r,
                    b,
                ];
            }
            let data: [u8; DETAILS as usize] = bytes(&words);
            match self.glyphs.get(at) {
                Some(slot) => details.write(*slot, 0, &data),
                None => self.glyphs.push(details.insert(&data, limits)?),
            }
        }
        self.count = glyphs.len();
        Ok(())
    }

    /// The glyphs of all that is drawn of them, in their order: number and part.
    pub(super) fn glyphs(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        let of_part = move |part: u32| {
            let both = self
                .glyphs
                .iter()
                .flat_map(|slot| [0, 1].map(|half| slot.saturating_mul(2).saturating_add(half)));
            both.take(self.count).map(move |glyph| (glyph, part))
        };
        self.kind.parts().flat_map(of_part)
    }

    /// Whether something of it may be on the device.
    pub(super) fn on_device(&self) -> bool {
        let map = matches!(&self.kind.more, More::Map(map) if map.on_device());
        map || self.slot.is_some() || !self.glyphs.is_empty()
    }

    /// Gives all of it back.
    pub(super) fn release(self, details: &mut ResidentBuffer, device: &mut Device) {
        for slot in self.glyphs.into_iter().chain(self.slot) {
            details.remove(slot);
        }
        if let More::Map(map) = self.kind.more {
            map.release(device);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Nothing to draw, like a circle without a radius, and no error; a corner that is no number is one.
    #[test]
    fn a_triangle_in_one_point_is_nothing() {
        let triangle = |c| {
            Form::of(ShapeForm::Triangle {
                corners: [Vec2::ONE, Vec2::ONE, c],
            })
        };
        assert!(triangle(Vec2::ONE).is_none());
        assert!(triangle(Vec2::NAN).unwrap().thin.is_nan());
    }
}
