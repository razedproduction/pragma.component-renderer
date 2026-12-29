//! What a device must offer the renderer, and what is asked for (DECISIONS.md #69).

use pragma_rhi::{Adapter, Device, DeviceDescriptor, DeviceFeatures, Limits};

use crate::{BindingBudget, DRAW_WINDOW, RenderError, RendererDescriptor};

/// A device limit below WebGPU's default, in [`RenderWarning::LimitsReduced`].
///
/// [`RenderWarning::LimitsReduced`]: crate::RenderWarning::LimitsReduced
///
/// ```
/// # fn log(limits: &[pragma_renderer_core::ReducedLimit]) {
/// for l in limits {
///     println!("{}: {} instead of {}", l.limit, l.available, l.default);
/// }
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReducedLimit {
    /// The field of [`Limits`].
    pub limit: &'static str,
    /// WebGPU's default, which content is usually made for.
    pub default: u64,
    /// What the device has.
    pub available: u64,
}

/// Calls `$m!` with every limit and what the base needs of it: the most that the built-in
/// passes use at once. `max` limits are needed to be at least, `min` ones at most the value.
macro_rules! for_each_limit {
    ($m:ident) => {
        $m! {
            max_texture_dimension_1d: max 0,
            // A render target or texture of 2048 texels: what every Vulkan 1.0 device has twice.
            max_texture_dimension_2d: max 2048,
            max_texture_dimension_3d: max 0,
            max_texture_array_layers: max 1,
            // One frame's ring at its default size.
            max_buffer_size: max 1 << 20,
            // View, pass, material, draw; and one vertex buffer.
            max_bind_groups: max 4,
            max_bind_groups_plus_vertex_buffers: max 5,
            // A material with maps has bindings up to 10.
            max_bindings_per_bind_group: max 11,
            // The view and the scene; the draw window.
            max_dynamic_uniform_buffers_per_pipeline_layout: max 2,
            max_dynamic_storage_buffers_per_pipeline_layout: max 1,
            // Those of a material.
            max_sampled_textures_per_shader_stage: max 7,
            max_samplers_per_shader_stage: max 1,
            // Group 3's list, objects and tables; the materials, or the wire view's vertices.
            max_storage_buffers_per_shader_stage: max 4,
            max_storage_textures_per_shader_stage: max 0,
            // The view and the scene; the wire view's mesh.
            max_uniform_buffers_per_shader_stage: max 3,
            // What Vulkan has at least; the scene uniform of the 3D path needs 12,528 of it.
            max_uniform_buffer_binding_size: max 16_384,
            max_storage_buffer_binding_size: max DRAW_WINDOW,
            // The stride of the scene's uniforms.
            min_uniform_buffer_offset_alignment: min 256,
            min_storage_buffer_offset_alignment: min 256,
            max_vertex_buffers: max 1,
            // The skinned layouts with tangents.
            max_vertex_attributes: max 6,
            max_vertex_buffer_array_stride: max 40,
            // Color and object ids.
            max_color_attachments: max 2,
            // Mip generation: 8 by 8, over half of the largest texture asked for.
            max_compute_invocations_per_workgroup: max 64,
            max_compute_workgroup_size_x: max 8,
            max_compute_workgroup_size_y: max 8,
            max_compute_workgroup_size_z: max 1,
            max_compute_workgroups_per_dimension: max 512,
        }
    };
}

macro_rules! too_low {
    (max $needed:expr, $have:expr) => {
        $have < $needed
    };
    (min $needed:expr, $have:expr) => {
        $have > $needed
    };
}

macro_rules! limit_functions {
    ($($limit:ident: $side:ident $needed:expr,)*) => {
        /// The first limit that is not enough for the base.
        pub(crate) fn check_minimum(have: &Limits) -> Result<(), RenderError> {
            let needed = minimum();
            $(if too_low!($side needed.$limit, have.$limit) {
                return Err(RenderError::UnsupportedDevice {
                    limit: stringify!($limit),
                    required: u64::from(needed.$limit),
                    available: u64::from(have.$limit),
                });
            })*
            Ok(())
        }

        /// The smallest limits the base runs with.
        fn minimum() -> Limits {
            let mut limits = Limits::default();
            $(limits.$limit = $needed;)*
            limits
        }

        /// What both sides need: the larger of what is available, the smaller of the alignments.
        fn both(a: &Limits, b: &Limits) -> Limits {
            let mut limits = *a;
            $(limits.$limit = both!($side, a.$limit, b.$limit);)*
            limits
        }

        /// WebGPU's defaults, or what the adapter has where that is less.
        fn offered(adapter: &Limits) -> Limits {
            let mut limits = Limits::default();
            $(limits.$limit = offered!($side, limits.$limit, adapter.$limit);)*
            limits
        }

        /// The limits below WebGPU's defaults.
        pub(crate) fn reduced(have: &Limits) -> Vec<ReducedLimit> {
            let default = Limits::default();
            let mut list = Vec::new();
            $(if too_low!($side default.$limit, have.$limit) {
                list.push(ReducedLimit {
                    limit: stringify!($limit),
                    default: u64::from(default.$limit),
                    available: u64::from(have.$limit),
                });
            })*
            list
        }
    };
}

macro_rules! both {
    (max, $a:expr, $b:expr) => {
        $a.max($b)
    };
    (min, $a:expr, $b:expr) => {
        $a.min($b)
    };
}

macro_rules! offered {
    (max, $default:expr, $adapter:expr) => {
        $default.min($adapter)
    };
    (min, $default:expr, $adapter:expr) => {
        $default.max($adapter)
    };
}

for_each_limit!(limit_functions);

/// Limits and features that one user of a device needs, to join with those of others before an
/// application makes the device they share (DECISIONS.md #70).
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{DeviceFeatures, Instance, InstanceDescriptor, Limits};
/// use pragma_renderer_core::{BindingBudget, DeviceRequirements, Renderer, RendererDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let desc = RendererDescriptor::default();
/// let budget = BindingBudget::default();
///
/// // What a solver with six storage buffers needs, next to the renderer.
/// let mut limits = DeviceRequirements::minimum().limits;
/// limits.max_storage_buffers_per_shader_stage = 6;
/// let solver = DeviceRequirements::new(limits, DeviceFeatures::empty());
///
/// let device = DeviceRequirements::renderer(&adapter, &desc, budget)?
///     .and(&solver)
///     .request(&adapter, &desc)?;
/// let renderer = Renderer::from_device(device, &desc, Vec::new(), budget)?;
/// assert!(renderer.device().limits().max_storage_buffers_per_shader_stage >= 6);
/// # Ok::<(), pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DeviceRequirements {
    /// The limits to request.
    pub limits: Limits,
    /// The optional features to enable.
    pub features: DeviceFeatures,
}

impl DeviceRequirements {
    /// Requirements of a user of the device other than the renderer.
    #[must_use]
    pub const fn new(limits: Limits, features: DeviceFeatures) -> Self {
        Self { limits, features }
    }

    /// The least the renderer and its built-in features run with. [`Renderer::new`] and
    /// [`Renderer::from_device`] refuse less with [`RenderError::UnsupportedDevice`].
    ///
    /// [`Renderer::new`]: crate::Renderer::new
    /// [`Renderer::from_device`]: crate::Renderer::from_device
    #[must_use]
    pub fn minimum() -> Self {
        Self::new(minimum(), DeviceFeatures::empty())
    }

    /// What [`Renderer::new_with_budget`](crate::Renderer::new_with_budget) asks of `adapter`:
    /// the descriptor's limits, or without them WebGPU's defaults as far as the adapter has
    /// them, what of `budget` the adapter supports, and
    /// [`CUBE_ARRAY_TEXTURES`](DeviceFeatures::CUBE_ARRAY_TEXTURES) if it has them: reflection probes need those.
    ///
    /// # Errors
    ///
    /// [`RenderError::UnsupportedDevice`] when that is less than [`Self::minimum`].
    pub fn renderer(
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
        budget: BindingBudget,
    ) -> Result<Self, RenderError> {
        let mut limits = match desc.required_limits {
            Some(limits) => limits,
            None => offered(adapter.limits()),
        };
        check_minimum(&limits)?;
        let budget = budget.negotiate(adapter.limits(), adapter.features());
        budget.raise(&mut limits);
        // For reflection probes. Costs nothing where there are none.
        let cubes = adapter.features() & DeviceFeatures::CUBE_ARRAY_TEXTURES;
        Ok(Self::new(limits, budget.compression | cubes))
    }

    /// The requirements of both: a device made with them serves either.
    #[must_use]
    pub fn and(&self, other: &Self) -> Self {
        Self::new(
            both(&self.limits, &other.limits),
            self.features | other.features,
        )
    }

    /// Creates the device, with the descriptor's label and frames in flight.
    ///
    /// # Errors
    ///
    /// [`RenderError::Rhi`]: the adapter has less, or no device.
    pub fn request(
        &self,
        adapter: &Adapter,
        desc: &RendererDescriptor<'_>,
    ) -> Result<Device, RenderError> {
        Ok(adapter.request_device_with_features(
            &DeviceDescriptor {
                label: desc.label,
                required_limits: self.limits,
                frames_in_flight: desc.frames_in_flight,
                ..DeviceDescriptor::default()
            },
            self.features,
        )?)
    }
}
