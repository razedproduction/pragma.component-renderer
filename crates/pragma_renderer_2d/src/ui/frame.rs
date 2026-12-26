//! The UI path's data: vertices, batches, textures and the frame of one layer (DECISIONS.md #35,
//! #55).

use pragma_math::{Rect, Vec2};
use pragma_renderer_core::pragma_rhi::{VertexAttribute, VertexFormat};
use pragma_renderer_core::{LinearRgba, RenderTarget, TextureId, define_id};

define_id!(
    /// A UI texture page — a glyph atlas, an icon sheet, an image — created with
    /// [`UiCommands::create_ui_texture`](crate::UiCommands::create_ui_texture).
    UiTextureId,
    "ui texture"
);

/// Why UI data failed validation. A [`UiFrame`] is validated while it is built, so a command
/// that carries one cannot fail later for its content.
///
/// ```
/// use pragma_renderer_2d::{UiError, UiFrame, UiTexture, UiVertex};
/// use pragma_renderer_core::{IdSpace, RenderTarget};
/// use pragma_math::Vec2;
///
/// let mut frame = UiFrame::new(RenderTarget::Surface(IdSpace::new().reserve()));
/// let vertex = UiVertex::new(Vec2::ZERO, Vec2::ZERO, [255; 4]);
/// let result = frame.push_mesh(UiTexture::White, None, &[vertex; 3], &[0, 1, 3]);
/// assert!(matches!(result, Err(UiError::IndexOutOfRange { index: 3, vertices: 3 })));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UiError {
    /// The index count of a batch is not a multiple of three.
    #[error("{0} indices do not form whole triangles")]
    PartialTriangle(u32),
    /// An index (plus the batch's base vertex) names a vertex that does not exist.
    #[error("index {index} is out of range of {vertices} vertices")]
    IndexOutOfRange {
        /// The index, base vertex added.
        index: u64,
        /// The frame's vertex count.
        vertices: usize,
    },
    /// A batch's index range lies outside the frame's indices.
    #[error("indices {first}..{end} are outside the frame's {len} indices")]
    IndexRange {
        /// The first index of the batch.
        first: u32,
        /// One past its last index.
        end: u64,
        /// The frame's index count.
        len: usize,
    },
    /// A position, texture coordinate, scissor rectangle or the scale is NaN or infinite (or
    /// the scale is not positive).
    #[error("{0} contains a value that is not finite")]
    NotFinite(&'static str),
    /// More vertices or indices than 32 bits can count.
    #[error("the frame has more than u32::MAX {0}")]
    TooLarge(&'static str),
}

/// One vertex of the UI path: 20 bytes.
///
/// - `position` in **physical pixels** of the frame's layout size (see [`UiFrame`]): origin at
///   the top-left corner, x to the right, y down — the coordinates of a window's framebuffer.
/// - `uv` in 0..1 over the batch's texture (0, 0 is its top-left texel's corner).
/// - `color`: RGBA8, **sRGB-encoded, alpha premultiplied** — what immediate-mode UI libraries
///   emit. The shader decodes it to linear premultiplied color (DECISIONS.md #55);
///   [`ui_color`] makes one from a [`LinearRgba`].
///
/// ```
/// use pragma_renderer_2d::{ui_color, UiVertex};
/// use pragma_renderer_core::LinearRgba;
/// use pragma_math::Vec2;
///
/// let v = UiVertex::new(Vec2::new(10.0, 20.0), Vec2::ZERO, ui_color(LinearRgba::WHITE));
/// assert_eq!(v.color, [255, 255, 255, 255]);
/// assert_eq!(UiVertex::SIZE, 20);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct UiVertex {
    /// The position in physical pixels, y down.
    pub position: Vec2,
    /// The texture coordinates.
    pub uv: Vec2,
    /// sRGB-encoded, premultiplied RGBA8.
    pub color: [u8; 4],
}

impl UiVertex {
    /// Bytes per vertex on the GPU.
    pub const SIZE: u64 = 20;

    /// The vertex layout: `@location(0)` position (`Float32x2`), `@location(1)` texture
    /// coordinates (`Float32x2`), `@location(2)` color (`Unorm8x4`).
    pub const ATTRIBUTES: [VertexAttribute; 3] = [
        VertexAttribute {
            format: VertexFormat::Float32x2,
            offset: 0,
            shader_location: 0,
        },
        VertexAttribute {
            format: VertexFormat::Float32x2,
            offset: 8,
            shader_location: 1,
        },
        VertexAttribute {
            format: VertexFormat::Unorm8x4,
            offset: 16,
            shader_location: 2,
        },
    ];

    /// A vertex.
    #[must_use]
    pub const fn new(position: Vec2, uv: Vec2, color: [u8; 4]) -> Self {
        Self {
            position,
            uv,
            color,
        }
    }

    /// The vertex's GPU bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 20] {
        let mut out = [0u8; 20];
        let mut w = pragma_renderer_core::ByteWriter::new(&mut out);
        w.f32s(&[self.position.x, self.position.y, self.uv.x, self.uv.y]);
        w.put(&self.color);
        out
    }
}

/// The vertex color of `color` (linear, straight alpha): sRGB-encoded RGB with alpha
/// premultiplied, 8 bits each — the inverse of what the UI shader decodes (DECISIONS.md #55).
///
/// ```
/// use pragma_renderer_2d::ui_color;
/// use pragma_renderer_core::LinearRgba;
///
/// assert_eq!(ui_color(LinearRgba::new(1.0, 0.0, 0.0, 0.5)), [128, 0, 0, 128]);
/// assert_eq!(ui_color(LinearRgba::rgb(0.2159, 0.2159, 0.2159)), [128, 128, 128, 255]);
/// ```
#[must_use]
pub fn ui_color(color: LinearRgba) -> [u8; 4] {
    let alpha = to_u8(clamp01(color.a));
    // Encode to 8 bits first, then premultiply the 8-bit values, as UI libraries do.
    let channel = |linear: f32| {
        let encoded = f32::from(to_u8(linear_to_srgb(clamp01(linear))));
        to_u8(encoded * f32::from(alpha) / (255.0 * 255.0))
    };
    [channel(color.r), channel(color.g), channel(color.b), alpha]
}

fn clamp01(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn to_u8(value: f32) -> u8 {
    // In 0..=255 after the clamp; `as` saturates.
    pragma_math::scalar::round(clamp01(value) * 255.0) as u8
}

fn linear_to_srgb(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * pragma_math::scalar::pow(linear, 1.0 / 2.4) - 0.055
    }
}

/// What a batch samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UiTexture {
    /// No texture: a 1×1 white texel (solid shapes, lines).
    White,
    /// A UI texture page ([`UiCommands`](crate::UiCommands)). A page of
    /// [`UiTextureFormat::Coverage`] multiplies the vertex color by its single channel.
    Page(UiTextureId),
    /// A texture asset ([`SceneCommands::add_texture`](pragma_renderer_core::SceneCommands::add_texture)):
    /// white while pending, magenta when failed or removed.
    Asset(TextureId),
    /// A texture asset whose first channel is coverage, as a page of [`UiTextureFormat::Coverage`]: a
    /// glyph atlas that a [`Text`](crate::Text) in the scene draws from too.
    AssetCoverage(TextureId),
}

/// The texel format of a UI texture page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UiTextureFormat {
    /// RGBA8, sRGB-encoded, alpha premultiplied: images, icons, pre-colored glyphs.
    Rgba8Srgb,
    /// RGBA8, linear values, alpha premultiplied.
    Rgba8Linear,
    /// One 8-bit channel of coverage: a glyph atlas. Sampled as premultiplied white of that
    /// alpha, so the vertex color tints it.
    Coverage,
}

impl UiTextureFormat {
    /// Bytes per texel.
    #[must_use]
    pub const fn texel_size(self) -> u32 {
        match self {
            Self::Rgba8Srgb | Self::Rgba8Linear => 4,
            Self::Coverage => 1,
        }
    }

    /// The [`ImageFormat`](pragma_renderer_core::ImageFormat) of data written to such a page.
    #[must_use]
    pub const fn image_format(self) -> pragma_renderer_core::ImageFormat {
        match self {
            Self::Rgba8Srgb => pragma_renderer_core::ImageFormat::Rgba8UnormSrgb,
            Self::Rgba8Linear => pragma_renderer_core::ImageFormat::Rgba8Unorm,
            Self::Coverage => pragma_renderer_core::ImageFormat::R8Unorm,
        }
    }
}

/// How a UI texture page is filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum UiFilter {
    /// Bilinear: images and scaled content.
    #[default]
    Linear,
    /// Nearest texel: pixel-exact glyphs and icons drawn at their size.
    Nearest,
}

/// A UI texture page: its format, size and filtering. Contents arrive with
/// [`UiCommands::create_ui_texture`](crate::UiCommands::create_ui_texture) and
/// [`UiCommands::update_ui_texture`](crate::UiCommands::update_ui_texture); a page starts
/// transparent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UiTextureDesc {
    /// The texel format.
    pub format: UiTextureFormat,
    /// Width in texels, 1 to the device's `max_texture_dimension_2d`.
    pub width: u32,
    /// Height in texels.
    pub height: u32,
    /// The filtering.
    pub filter: UiFilter,
}

impl UiTextureDesc {
    /// A page of `format`, `width` × `height`, linearly filtered.
    #[must_use]
    pub const fn new(format: UiTextureFormat, width: u32, height: u32) -> Self {
        Self {
            format,
            width,
            height,
            filter: UiFilter::Linear,
        }
    }

    /// The page with `filter`.
    #[must_use]
    pub const fn with_filter(mut self, filter: UiFilter) -> Self {
        self.filter = filter;
        self
    }
}

/// One draw of a [`UiFrame`]: a range of its indices drawn with one texture inside one scissor
/// rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiBatch {
    /// What the triangles sample.
    pub texture: UiTexture,
    /// The clip rectangle in the frame's coordinates (physical pixels of the layout size,
    /// before [`UiFrame::scale`]); `None` draws unclipped. Rounded outwards to whole pixels and
    /// clipped to the surface; a batch whose rectangle is empty there is not drawn.
    pub scissor: Option<Rect>,
    /// The first index in the frame's indices.
    pub first_index: u32,
    /// The number of indices: a multiple of 3.
    pub index_count: u32,
    /// Added to every index of the batch (meshes appended to one vertex list keep their own
    /// indices).
    pub base_vertex: u32,
}

/// The UI of one **layer** of one surface for a frame: indexed, textured triangle lists with a
/// scissor rectangle per batch — the format immediate-mode UI libraries emit (DECISIONS.md #35,
/// #55). Validated while it is built.
///
/// Drawn by [`UiRenderer`](crate::UiRenderer) after post-processing, at the surface's native
/// resolution, in display space, alpha-blended (premultiplied) over what the views left, layers
/// in ascending [`layer`](Self::with_layer) order, batches in order. A layer stays as it was
/// set until it is set again or cleared ([`UiCommands`](crate::UiCommands)), so a UI that did
/// not change need not be sent again.
///
/// **Coordinates.** Positions and scissors are in pixels of the **layout size** — the
/// surface's physical size when the UI was laid out ([`with_layout_size`](Self::with_layout_size);
/// by default the surface's size at draw time). When the surface was resized since, the frame is
/// stretched to the new size until the next layout, rather than drawn misplaced or cut off.
/// [`with_scale`](Self::with_scale) multiplies every position and scissor first: an adapter may
/// emit logical points and pass the window's scale factor.
///
/// ```
/// use pragma_renderer_2d::{ui_color, UiFrame, UiTexture, UiVertex};
/// use pragma_renderer_core::{IdSpace, LinearRgba, RenderTarget};
/// use pragma_math::{Rect, Vec2};
///
/// let window = RenderTarget::Surface(IdSpace::new().reserve());
/// let white = ui_color(LinearRgba::WHITE);
/// let quad = |x: f32, y: f32| {
///     [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
///         .map(|(u, v)| UiVertex::new(Vec2::new(x + u * 100.0, y + v * 50.0), Vec2::new(u, v), white))
/// };
/// let mut frame = UiFrame::new(window).with_layer(10).with_scale(2.0);
/// frame.push_mesh(UiTexture::White, None, &quad(0.0, 0.0), &[0, 1, 2, 0, 2, 3])?;
/// let clip = Rect::from_min_size(Vec2::new(0.0, 0.0), Vec2::new(40.0, 40.0));
/// frame.push_mesh(UiTexture::White, Some(clip), &quad(20.0, 20.0), &[0, 1, 2, 0, 2, 3])?;
/// assert_eq!((frame.vertices().len(), frame.indices().len(), frame.batches().len()), (8, 12, 2));
/// assert_eq!(frame.batches()[1].base_vertex, 4);
/// # Ok::<(), pragma_renderer_2d::UiError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct UiFrame {
    target: RenderTarget,
    layer: i32,
    layout_size: Option<(u32, u32)>,
    scale: f32,
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
    batches: Vec<UiBatch>,
}

impl UiFrame {
    /// An empty frame of layer 0 for `target`, laid out at its current size, scale 1.
    #[must_use]
    pub const fn new(target: RenderTarget) -> Self {
        Self {
            target,
            layer: 0,
            layout_size: None,
            scale: 1.0,
            vertices: Vec::new(),
            indices: Vec::new(),
            batches: Vec::new(),
        }
    }

    /// A frame from whole vertex, index and batch lists, validated.
    ///
    /// # Errors
    ///
    /// [`UiError`] for a batch whose index range, indices or counts are invalid, or a value
    /// that is not finite.
    pub fn from_parts(
        target: RenderTarget,
        vertices: Vec<UiVertex>,
        indices: Vec<u32>,
        batches: Vec<UiBatch>,
    ) -> Result<Self, UiError> {
        check_vertices(&vertices)?;
        if u32::try_from(indices.len()).is_err() {
            return Err(UiError::TooLarge("indices"));
        }
        for batch in &batches {
            check_batch(batch, &vertices, &indices)?;
        }
        Ok(Self {
            vertices,
            indices,
            batches,
            ..Self::new(target)
        })
    }

    /// The frame on `layer`: layers of one surface draw in ascending order (an engine's debug
    /// panels over the game's HUD, say).
    #[must_use]
    pub const fn with_layer(mut self, layer: i32) -> Self {
        self.layer = layer;
        self
    }

    /// The physical size of the surface the frame was laid out for. When the surface has
    /// another size at draw time, the frame is stretched to it. Zero components mean the
    /// surface's size.
    #[must_use]
    pub const fn with_layout_size(mut self, width: u32, height: u32) -> Self {
        self.layout_size = if width == 0 || height == 0 {
            None
        } else {
            Some((width, height))
        };
        self
    }

    /// The frame with every position and scissor multiplied by `scale` (the window's scale
    /// factor, for an adapter that emits logical points). Values that are not finite and
    /// positive keep 1.
    #[must_use]
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        self
    }

    /// Appends a mesh — `vertices` and `indices` relative to them — as one batch drawn with
    /// `texture` inside `scissor`.
    ///
    /// # Errors
    ///
    /// [`UiError`] when an index is out of range of `vertices`, the index count is not a
    /// multiple of 3, a value is not finite or the frame would exceed 32-bit counts. The frame
    /// is unchanged then.
    pub fn push_mesh(
        &mut self,
        texture: UiTexture,
        scissor: Option<Rect>,
        vertices: &[UiVertex],
        indices: &[u32],
    ) -> Result<(), UiError> {
        check_vertices(vertices)?;
        let base_vertex =
            u32::try_from(self.vertices.len()).map_err(|_| UiError::TooLarge("vertices"))?;
        let first_index =
            u32::try_from(self.indices.len()).map_err(|_| UiError::TooLarge("indices"))?;
        let index_count = u32::try_from(indices.len()).map_err(|_| UiError::TooLarge("indices"))?;
        if base_vertex
            .checked_add(u32::try_from(vertices.len()).unwrap_or(u32::MAX))
            .is_none()
            || first_index.checked_add(index_count).is_none()
        {
            return Err(UiError::TooLarge("vertices"));
        }
        let batch = UiBatch {
            texture,
            scissor,
            first_index: 0,
            index_count,
            base_vertex: 0,
        };
        check_batch(&batch, vertices, indices)?;
        self.vertices.extend_from_slice(vertices);
        self.indices.extend_from_slice(indices);
        self.batches.push(UiBatch {
            first_index,
            base_vertex,
            ..batch
        });
        Ok(())
    }

    /// Appends vertices and indices without a batch: for [`push_batch`](Self::push_batch)es that
    /// share them.
    ///
    /// # Errors
    ///
    /// [`UiError::NotFinite`] or [`UiError::TooLarge`]; the frame is unchanged then.
    pub fn extend(&mut self, vertices: &[UiVertex], indices: &[u32]) -> Result<(), UiError> {
        check_vertices(vertices)?;
        let total = |a: usize, b: usize| a.checked_add(b).filter(|n| u32::try_from(*n).is_ok());
        if total(self.vertices.len(), vertices.len()).is_none() {
            return Err(UiError::TooLarge("vertices"));
        }
        if total(self.indices.len(), indices.len()).is_none() {
            return Err(UiError::TooLarge("indices"));
        }
        self.vertices.extend_from_slice(vertices);
        self.indices.extend_from_slice(indices);
        Ok(())
    }

    /// Appends a batch over the frame's vertices and indices so far.
    ///
    /// # Errors
    ///
    /// [`UiError`] for an invalid range, index or scissor; the frame is unchanged then.
    pub fn push_batch(&mut self, batch: UiBatch) -> Result<(), UiError> {
        check_batch(&batch, &self.vertices, &self.indices)?;
        self.batches.push(batch);
        Ok(())
    }

    /// Removes every vertex, index and batch, keeping the memory and the settings.
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.batches.clear();
    }

    /// The target.
    #[must_use]
    pub const fn target(&self) -> RenderTarget {
        self.target
    }

    /// The layer.
    #[must_use]
    pub const fn layer(&self) -> i32 {
        self.layer
    }

    /// The layout size, if set.
    #[must_use]
    pub const fn layout_size(&self) -> Option<(u32, u32)> {
        self.layout_size
    }

    /// The scale of positions and scissors.
    #[must_use]
    pub const fn scale(&self) -> f32 {
        self.scale
    }

    /// The vertices.
    #[must_use]
    pub fn vertices(&self) -> &[UiVertex] {
        &self.vertices
    }

    /// The indices.
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// The batches, in draw order.
    #[must_use]
    pub fn batches(&self) -> &[UiBatch] {
        &self.batches
    }
}

fn check_vertices(vertices: &[UiVertex]) -> Result<(), UiError> {
    if u32::try_from(vertices.len()).is_err() {
        return Err(UiError::TooLarge("vertices"));
    }
    if !vertices.iter().all(|v| v.position.is_finite()) {
        return Err(UiError::NotFinite("positions"));
    }
    if !vertices.iter().all(|v| v.uv.is_finite()) {
        return Err(UiError::NotFinite("texture coordinates"));
    }
    Ok(())
}

fn check_batch(batch: &UiBatch, vertices: &[UiVertex], indices: &[u32]) -> Result<(), UiError> {
    if !batch.index_count.is_multiple_of(3) {
        return Err(UiError::PartialTriangle(batch.index_count));
    }
    if let Some(scissor) = batch.scissor
        && !(scissor.min.is_finite() && scissor.max.is_finite())
    {
        return Err(UiError::NotFinite("scissor"));
    }
    let end = u64::from(batch.first_index).saturating_add(u64::from(batch.index_count));
    let range = usize::try_from(batch.first_index)
        .ok()
        .zip(usize::try_from(end).ok())
        .and_then(|(first, end)| indices.get(first..end))
        .ok_or(UiError::IndexRange {
            first: batch.first_index,
            end,
            len: indices.len(),
        })?;
    let base = u64::from(batch.base_vertex);
    if let Some(&bad) = range
        .iter()
        .find(|&&i| u64::from(i).saturating_add(base) >= vertices.len() as u64)
    {
        return Err(UiError::IndexOutOfRange {
            index: u64::from(bad).saturating_add(base),
            vertices: vertices.len(),
        });
    }
    Ok(())
}
