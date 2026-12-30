//! The error type of the renderer.

use pragma_rhi::RhiError;

use crate::assets::AssetError;
use crate::graph::RenderGraphError;
use crate::shader::ShaderError;

/// Every failure of the renderer.
///
/// Nothing in the renderer panics: a failure is a value of this type, returned from the call that
/// observed it (DECISIONS.md #15). Failures the game does not have to handle — a skipped frame,
/// a quarantined optional feature, a missing asset — are not errors but entries of the
/// [`FrameReport`](crate::FrameReport). The enum is `#[non_exhaustive]`: match it with a
/// wildcard arm.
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
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RenderError {
    /// Replay did not reproduce a recorded frame.
    #[error("replay diverged at frame {frame}, stage {stage}")]
    ReplayDivergence {
        /// Original input frame index.
        frame: u64,
        /// Pass or boundary where the divergence was detected.
        stage: String,
    },
    /// The hardware interface rejected an operation; device loss and out-of-memory included.
    #[error(transparent)]
    Rhi(#[from] RhiError),
    /// The device offers less than the renderer's own passes need
    /// ([`DeviceRequirements::minimum`](crate::DeviceRequirements::minimum)).
    #[error("the device is too small: `{limit}` is {available}, the renderer needs {required}")]
    #[non_exhaustive]
    UnsupportedDevice {
        /// The field of [`Limits`](pragma_rhi::Limits).
        limit: &'static str,
        /// What the renderer needs: at least, for an offset alignment at most.
        required: u64,
        /// What there is.
        available: u64,
    },
    /// The render graph of a frame is invalid (a feature declared its passes wrongly).
    #[error(transparent)]
    Graph(#[from] RenderGraphError),
    /// Asset data failed validation.
    #[error(transparent)]
    Asset(#[from] AssetError),
    /// A shader is not available, or its hot reload failed.
    #[error(transparent)]
    Shader(#[from] ShaderError),
    /// An essential feature failed; optional features are quarantined instead
    /// (DECISIONS.md #15).
    #[error("render feature `{feature}` failed{}: {source}", .pass.as_ref().map(|p| format!(" in pass `{p}`")).unwrap_or_default())]
    #[non_exhaustive]
    Feature {
        /// The feature's name.
        feature: &'static str,
        /// The pass, when the failure happened while recording one.
        pass: Option<String>,
        /// What failed.
        source: Box<RenderError>,
    },
    /// A pass closure panicked; the panic was caught and attributed to its feature.
    #[error("a pass panicked: {message}")]
    #[non_exhaustive]
    Panic {
        /// The panic's message, when it was a string.
        message: String,
    },
    /// A surface id that the renderer does not know (removed, or of another renderer).
    #[error("unknown surface {0:?}")]
    UnknownSurface(crate::SurfaceId),
    /// An id over [`RawId::INVALID`](crate::RawId::INVALID), as its kind ran out of ids, or one that was removed and
    /// that an [`IdTable`](crate::IdTable) takes no more.
    #[error("invalid {kind} id")]
    #[non_exhaustive]
    InvalidId {
        /// The id's kind.
        kind: &'static str,
    },
    /// The commands were recorded for another renderer's id space.
    #[error("the commands belong to another renderer's id space")]
    ForeignCommands,
    /// A descriptor or an argument breaks a rule.
    #[error("invalid {what}: {reason}")]
    #[non_exhaustive]
    Invalid {
        /// What was invalid.
        what: &'static str,
        /// The rule that was broken.
        reason: &'static str,
    },
    /// Content needs more than a limit of the device or the renderer allows. It is left out; the
    /// rest of the frame is drawn.
    ///
    /// A limit with the name of a field of [`Limits`](pragma_rhi::Limits) (`max_storage_buffer_binding_size` for a world
    /// of more than a million objects, lights and materials) is that of the device as it was **asked for**: the defaults
    /// are the least that every device has, and most have far more. Ask for it in
    /// [`RendererDescriptor::required_limits`](crate::RendererDescriptor::required_limits), up to `Adapter::limits`.
    #[error("`{limit}` is {available}, {required} needed{}", more(limit))]
    #[non_exhaustive]
    LimitExceeded {
        /// The limit's name.
        limit: &'static str,
        /// What the content needs.
        required: u64,
        /// What there is.
        available: u64,
    },
    /// A data structure of the renderer could not grow.
    #[error("out of memory while allocating {bytes} bytes")]
    #[non_exhaustive]
    OutOfMemory {
        /// The size of the allocation that failed (an estimate for collections).
        bytes: u64,
    },
    /// What waited in the upload belt of the device was lost, in several frames one after another. The next frame
    /// tries again (DECISIONS.md #262).
    #[error("the device lost {bytes} bytes of uploads before their submission")]
    #[non_exhaustive]
    UploadsLost {
        /// How many bytes the last time.
        bytes: u64,
    },
    /// A frame-table entry a pass asked for is missing (a feature's bug).
    #[error("frame data `{type_name}` is missing")]
    #[non_exhaustive]
    MissingFrameData {
        /// The type that was asked for.
        type_name: &'static str,
    },
}

/// Whether the device is gone with `error`: the one place that says so.
pub(crate) const fn is_loss(error: &RhiError) -> bool {
    matches!(
        error,
        RhiError::DeviceLost | RhiError::GpuHung { .. } | RhiError::NativeQueueWait(_)
    )
}

/// What to do about a limit of the device.
fn more(limit: &str) -> &'static str {
    if limit.starts_with("max_") {
        " (`RendererDescriptor::required_limits` asks the device for more)"
    } else {
        ""
    }
}

impl RenderError {
    /// Whether the GPU device was lost: by the driver, or because the GPU hung and a wait came to its limit
    /// ([`Device::set_wait_limit`](pragma_rhi::Device::set_wait_limit)). The renderer is then recovered on a new device
    /// (DECISIONS.md #14); its own ids stay valid. Ask here and match no error of the RHI: there is more than one
    /// (DECISIONS.md #261).
    #[must_use]
    pub fn is_device_lost(&self) -> bool {
        match self {
            Self::Rhi(error) => is_loss(error),
            Self::Feature { source, .. } => source.is_device_lost(),
            _ => false,
        }
    }

    /// Whether the device or the program ran out of memory: a lower [`QualityLevel`](crate::QualityLevel) may
    /// help.
    #[must_use]
    pub fn is_out_of_memory(&self) -> bool {
        match self {
            Self::OutOfMemory { .. } | Self::Rhi(RhiError::OutOfMemory { .. }) => true,
            Self::Rhi(RhiError::UploadsDiscarded { reason, .. }) => {
                matches!(**reason, RhiError::OutOfMemory { .. })
            }
            Self::Feature { source, .. } => source.is_out_of_memory(),
            _ => false,
        }
    }

    /// Whether uploads are lost, and not only those of the call that failed.
    pub(crate) fn loses_uploads(&self) -> bool {
        match self {
            Self::UploadsLost { .. } | Self::Rhi(RhiError::UploadsDiscarded { .. }) => true,
            Self::Feature { source, .. } => source.loses_uploads(),
            _ => false,
        }
    }

    /// An out-of-memory error for a collection of `items` elements.
    #[must_use]
    pub fn out_of_memory(items: usize) -> Self {
        Self::OutOfMemory {
            bytes: u64::try_from(items).unwrap_or(u64::MAX),
        }
    }

    /// An [`Invalid`](Self::Invalid) error.
    #[must_use]
    pub const fn invalid(what: &'static str, reason: &'static str) -> Self {
        Self::Invalid { what, reason }
    }

    /// A [`LimitExceeded`](Self::LimitExceeded) error.
    #[must_use]
    pub const fn limit_exceeded(limit: &'static str, required: u64, available: u64) -> Self {
        Self::LimitExceeded {
            limit,
            required,
            available,
        }
    }

    /// A [`MissingFrameData`](Self::MissingFrameData) error for `T`.
    #[must_use]
    pub fn missing_frame_data<T>() -> Self {
        Self::MissingFrameData {
            type_name: std::any::type_name::<T>(),
        }
    }
}
