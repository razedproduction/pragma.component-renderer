//! The UI path's commands on [`SceneCommands`].

use pragma_renderer_core::{ImageData, RenderTarget, SceneCommands};

use crate::ui::{UiFrame, UiTextureDesc, UiTextureId};

/// A command of the UI path, recorded by [`UiCommands`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum UiCommand {
    /// Creates (or re-creates, with a new size or format) a texture page, optionally with its
    /// first contents at the top-left corner.
    CreateTexture(UiTextureId, UiTextureDesc, Option<Box<ImageData>>),
    /// Writes `image` into a page at texel `(x, y)` — a partial update of an atlas region.
    UpdateTexture {
        /// The page.
        texture: UiTextureId,
        /// The left texel column of the region.
        x: u32,
        /// The top texel row of the region.
        y: u32,
        /// The texels: the page's format, one mip level.
        image: Box<ImageData>,
    },
    /// Frees a page.
    FreeTexture(UiTextureId),
    /// Sets a layer of a surface.
    SetFrame(Box<UiFrame>),
    /// Clears a layer of a surface.
    ClearLayer(RenderTarget, i32),
    /// Clears every layer of a surface.
    ClearTarget(RenderTarget),
}

/// The UI path's commands on [`SceneCommands`]: texture pages and the frames of UI layers
/// (DECISIONS.md #35, #55). They apply at the next frame, in recording order.
///
/// ```
/// use pragma_renderer_2d::{UiCommands, UiFilter, UiFrame, UiTextureDesc, UiTextureFormat};
/// use pragma_renderer_core::{IdSpace, ImageData, ImageFormat, RenderTarget, SceneCommands};
///
/// let ids = IdSpace::new();
/// let window = RenderTarget::Surface(ids.reserve());
/// let mut commands = SceneCommands::new(&ids);
/// // A glyph atlas that starts empty and receives glyphs as they are rasterized.
/// let atlas = commands.create_ui_texture(
///     UiTextureDesc::new(UiTextureFormat::Coverage, 256, 256).with_filter(UiFilter::Nearest),
///     None,
/// );
/// let glyph = ImageData::new(ImageFormat::R8Unorm, 5, 7, vec![255; 35])?;
/// commands.update_ui_texture(atlas, 16, 0, glyph);
/// commands.set_ui(UiFrame::new(window));
/// commands.clear_ui_layer(window, 0);
/// commands.free_ui_texture(atlas);
/// assert_eq!(commands.len(), 5);
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
pub trait UiCommands {
    /// Creates a texture page, transparent or with `initial` contents written at its top-left
    /// corner (in the page's format; it may be smaller than the page).
    #[must_use = "the id is the only way to draw with, update or free the page"]
    fn create_ui_texture(&mut self, desc: UiTextureDesc, initial: Option<ImageData>)
    -> UiTextureId;
    /// Re-creates a page with a new description (an atlas that grew); its contents are lost
    /// except `initial`.
    fn recreate_ui_texture(
        &mut self,
        texture: UiTextureId,
        desc: UiTextureDesc,
        initial: Option<ImageData>,
    );
    /// Writes `image` at texel `(x, y)` of a page: a partial update of an atlas region. A region
    /// outside the page or of another format is dropped with a warning.
    fn update_ui_texture(&mut self, texture: UiTextureId, x: u32, y: u32, image: ImageData);
    /// Frees a page; batches still naming it draw with the missing-texture fallback.
    fn free_ui_texture(&mut self, texture: UiTextureId);
    /// Sets the frame of a layer of a surface (its target and layer are in `frame`).
    fn set_ui(&mut self, frame: UiFrame);
    /// Clears a layer of a surface.
    fn clear_ui_layer(&mut self, target: RenderTarget, layer: i32);
    /// Clears every layer of a surface.
    fn clear_ui(&mut self, target: RenderTarget);
}

impl UiCommands for SceneCommands {
    fn create_ui_texture(
        &mut self,
        desc: UiTextureDesc,
        initial: Option<ImageData>,
    ) -> UiTextureId {
        let id = self.reserve();
        self.push(UiCommand::CreateTexture(id, desc, initial.map(Box::new)));
        id
    }

    fn recreate_ui_texture(
        &mut self,
        texture: UiTextureId,
        desc: UiTextureDesc,
        initial: Option<ImageData>,
    ) {
        self.push(UiCommand::CreateTexture(
            texture,
            desc,
            initial.map(Box::new),
        ));
    }

    fn update_ui_texture(&mut self, texture: UiTextureId, x: u32, y: u32, image: ImageData) {
        self.push(UiCommand::UpdateTexture {
            texture,
            x,
            y,
            image: Box::new(image),
        });
    }

    fn free_ui_texture(&mut self, texture: UiTextureId) {
        self.push(UiCommand::FreeTexture(texture));
    }

    fn set_ui(&mut self, frame: UiFrame) {
        self.push(UiCommand::SetFrame(Box::new(frame)));
    }

    fn clear_ui_layer(&mut self, target: RenderTarget, layer: i32) {
        self.push(UiCommand::ClearLayer(target, layer));
    }

    fn clear_ui(&mut self, target: RenderTarget) {
        self.push(UiCommand::ClearTarget(target));
    }
}
