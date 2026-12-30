//! Pipelines that are known at the start are registered there, so that
//! [`Renderer::prewarm`](pragma_renderer_core::Renderer::prewarm) can make them (DECISIONS.md #208). What needs
//! them registers them in the first frame if the start could not.

use pragma_renderer_core::pragma_rhi::{Device, PipelineLayout, RenderPipelineDescriptor};
use pragma_renderer_core::{InitContext, PipelineKey, PrepareContext, RenderError, ShaderDef};

/// Where pipelines are registered: at the start or in a frame.
pub(crate) trait Registry {
    fn device(&mut self) -> &mut Device;
    fn register_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<PipelineKey, RenderError>;
    fn register_compute_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        layout: PipelineLayout,
        entry: Option<&str>,
    ) -> Result<PipelineKey, RenderError>;
}

impl Registry for InitContext<'_> {
    fn device(&mut self) -> &mut Device {
        self.device()
    }

    fn register_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<PipelineKey, RenderError> {
        self.pipeline_parts().1.register(root, defs, desc)
    }

    fn register_compute_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        layout: PipelineLayout,
        entry: Option<&str>,
    ) -> Result<PipelineKey, RenderError> {
        let (_, cache) = self.pipeline_parts();
        cache.register_compute(root, defs, layout, entry)
    }
}

impl Registry for PrepareContext<'_> {
    fn device(&mut self) -> &mut Device {
        self.device()
    }

    fn register_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        desc: &RenderPipelineDescriptor<'_>,
    ) -> Result<PipelineKey, RenderError> {
        self.register_pipeline(root, defs, desc)
    }

    fn register_compute_pipeline(
        &mut self,
        root: &str,
        defs: &[(&str, ShaderDef)],
        layout: PipelineLayout,
        entry: Option<&str>,
    ) -> Result<PipelineKey, RenderError> {
        self.register_compute_pipeline(root, defs, layout, entry)
    }
}

/// What was made at the start; `None` if the device refused it, which only counts for who uses it.
pub(crate) fn optional<T>(made: Result<T, RenderError>) -> Result<Option<T>, RenderError> {
    match made {
        Ok(made) => Ok(Some(made)),
        Err(error) if error.is_device_lost() => Err(error),
        Err(_) => Ok(None),
    }
}
