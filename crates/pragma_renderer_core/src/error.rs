//! The error type of the renderer.

use pragma_rhi::RhiError;

/// Every failure of the renderer.
///
/// Nothing in the renderer panics: a failure is a value of this type, returned from the call that
/// observed it (DECISIONS.md #15). The enum is `#[non_exhaustive]`: it gains variants as the
/// render graph, assets and pipelines land (roadmap M1–M2), so match it with a wildcard arm.
///
/// ```
/// use pragma_renderer_core::RenderError;
/// use pragma_renderer_core::pragma_rhi::RhiError;
///
/// // Errors of the hardware interface convert with `?`.
/// fn lost() -> Result<(), RenderError> {
///     Err(RhiError::DeviceLost)?
/// }
/// let error = lost().unwrap_err();
/// assert!(error.is_device_lost());
/// match error {
///     RenderError::Rhi(_) => {}
///     _ => {}
/// }
/// ```
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RenderError {
    /// The hardware interface rejected an operation; device loss and out-of-memory included.
    #[error(transparent)]
    Rhi(#[from] RhiError),
}

impl RenderError {
    /// Whether the GPU device was lost. The renderer is then recovered on a new device
    /// (DECISIONS.md #14); its own handles stay valid.
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        matches!(self, Self::Rhi(RhiError::DeviceLost))
    }
}
