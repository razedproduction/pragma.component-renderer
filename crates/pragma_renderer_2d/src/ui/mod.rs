//! The UI path (DECISIONS.md #35, #55): indexed, textured triangle lists with a scissor
//! rectangle per batch, drawn after post-processing at each surface's native resolution.

mod commands;
mod frame;
mod renderer;

pub use commands::{UiCommand, UiCommands};
pub use frame::{
    UiBatch, UiError, UiFilter, UiFrame, UiTexture, UiTextureDesc, UiTextureFormat, UiTextureId,
    UiVertex, ui_color,
};
pub use renderer::UiRenderer;
