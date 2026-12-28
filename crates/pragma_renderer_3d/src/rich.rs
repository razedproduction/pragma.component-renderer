//! What reflection probes (DECISIONS.md #199) and patterns of lights (#200) have in common: the steps that make
//! their maps, and what the shaders with both of them read.

use std::num::NonZeroU64;

use pragma_renderer_core::pragma_rhi::{
    AddressMode, BindGroupLayout, BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingType,
    Buffer, BufferBindingType, BufferUsages, ComputePipeline, ComputePipelineDescriptor,
    FilterMode, PipelineLayout, PipelineLayoutDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages, StorageTextureAccess,
    TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDimension,
};
use pragma_renderer_core::{ByteWriter, PrepareContext, RenderError};

use crate::data::SceneLayouts;
use crate::inputs::{PROBE_LIGHT_STRIDE, PROBE_TABLE_STRIDE, RichBindings, SurroundingsBindings};
use crate::surroundings::{ASK_AGAIN, Owned};

const ROOT: &str = "pragma::probe_maps";
pub(crate) const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The bytes of a texel.
pub(crate) const TEXEL: u64 = 8;
pub(crate) const STEP_BYTES: u64 = 48;
/// From the parameters of one step to those of the next.
pub(crate) const STEP_STRIDE: u64 = 256;

/// `Params` of `probe_maps.slang`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Step {
    /// The level that is made, the last one, the texels on an edge of the first one, and the samples.
    pub level: [u32; 4],
    /// The layer or the side that is written, and the first row.
    pub into: [u32; 2],
    /// Texels on an edge of the cube.
    pub cube: u32,
}

impl Step {
    pub(crate) fn bytes(&self) -> [u8; STEP_BYTES as usize] {
        let mut bytes = [0; STEP_BYTES as usize];
        let mut w = ByteWriter::new(&mut bytes);
        for word in self.level.into_iter().chain(self.into).chain([0; 2]) {
            w.u32(word);
        }
        w.f32s(&[self.cube as f32, 0.0, 0.0, 0.0]);
        bytes
    }
}

/// A step's layout and pipeline.
pub(crate) type Made = (BindGroupLayout, ComputePipeline);

/// The steps of `probe_maps.slang`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Kit {
    pub side: Made,
    pub blur: Made,
    pub pattern: Made,
    pub halve: Made,
    pub sampler: Sampler,
    layouts: [PipelineLayout; 4],
    /// Hot reloads that the pipelines have.
    revision: u64,
}

const ENTRIES: [&str; 4] = ["side", "blur", "pattern", "halve"];

impl Kit {
    fn new(cx: &mut PrepareContext<'_>) -> Result<Self, RenderError> {
        use TextureViewDimension as D;
        let device = cx.device();
        let uniform = BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(STEP_BYTES),
        };
        let texture = |filterable, view_dimension| BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension,
            multisampled: false,
        };
        let target = BindingType::StorageTexture {
            access: StorageTextureAccess::WriteOnly,
            format: FORMAT,
            view_dimension: D::D2Array,
        };
        let smooth = BindingType::Sampler(SamplerBindingType::Filtering);
        let mut layout = |entries: &[(u32, BindingType)]| -> Result<_, RenderError> {
            let entries: Vec<_> = entries
                .iter()
                .map(|(binding, ty)| BindGroupLayoutEntry {
                    binding: *binding,
                    visibility: ShaderStages::COMPUTE,
                    ty: *ty,
                })
                .collect();
            let group = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("3d probe maps"),
                entries: &entries,
            })?;
            let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("3d probe maps"),
                bind_group_layouts: &[group],
            })?;
            Ok((group, layout))
        };
        let side = layout(&[(0, uniform), (1, texture(false, D::D2)), (5, target)])?;
        let blur = layout(&[
            (0, uniform),
            (2, smooth),
            (4, texture(true, D::Cube)),
            (5, target),
        ])?;
        let pattern = layout(&[
            (0, uniform),
            (1, texture(true, D::D2)),
            (2, smooth),
            (5, target),
        ])?;
        let halve = layout(&[(0, uniform), (3, texture(false, D::D2Array)), (5, target)])?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("3d probe maps"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        let layouts = [side.1, blur.1, pattern.1, halve.1];
        let made = Self::pipelines(cx, layouts)?;
        Ok(Self {
            side: (side.0, made[0]),
            blur: (blur.0, made[1]),
            pattern: (pattern.0, made[2]),
            halve: (halve.0, made[3]),
            sampler,
            layouts,
            revision: cx.shader_revision(),
        })
    }

    fn pipelines(
        cx: &mut PrepareContext<'_>,
        layouts: [PipelineLayout; 4],
    ) -> Result<[ComputePipeline; 4], RenderError> {
        let code = cx.shader_code(ROOT, &[])?;
        let device = cx.device();
        let module = device.create_shader_module(&ShaderModuleDescriptor {
            label: Some(ROOT),
            source: ShaderSource::SpirV(code.words()),
        })?;
        let mut make = |at: usize| {
            let entry = ENTRIES.get(at).copied();
            let layout = layouts.get(at).copied();
            let layout = layout.ok_or(RenderError::invalid("probe maps", "no such step"))?;
            let made = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("3d probe maps"),
                layout,
                module,
                entry_point: entry,
            })?;
            Ok::<_, RenderError>(made)
        };
        let made = (|| Ok([make(0)?, make(1)?, make(2)?, make(3)?]))();
        device.destroy_shader_module(module)?;
        made
    }

    fn refresh(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let revision = cx.shader_revision();
        if self.revision == revision {
            return Ok(());
        }
        let made = Self::pipelines(cx, self.layouts)?;
        let places = [
            &mut self.side,
            &mut self.blur,
            &mut self.pattern,
            &mut self.halve,
        ];
        for (place, made) in places.into_iter().zip(made) {
            let _ = cx
                .device()
                .destroy_compute_pipeline(std::mem::replace(&mut place.1, made));
        }
        self.revision = revision;
        Ok(())
    }
}

/// What the shaders read where there is none of it.
#[derive(Debug, Clone, Copy)]
struct Nothing {
    patterns: TextureView,
    /// Where a device can have probes.
    probes: Option<(TextureView, Buffer)>,
}

/// What the views with probes, patterns or the tier `High` have.
#[derive(Debug, Default)]
pub(crate) struct RichViews {
    kit: Option<Kit>,
    nothing: Option<Nothing>,
    /// The tables of the views for each frame on the way, and how many views have room in them.
    tables: Vec<(Buffer, u64)>,
    old: Owned,
    refused: Option<(RenderError, u32)>,
}

impl RichViews {
    /// Forgets a lost device.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The steps that make maps, while the device has room for all of it.
    pub(crate) fn kit(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
    ) -> Result<Option<Kit>, RenderError> {
        if layouts.scene_with_patterns.is_none() {
            return Ok(None);
        }
        if let Some((error, frames)) = &mut self.refused {
            *frames = frames.saturating_sub(1);
            if *frames > 0 {
                let error = error.clone();
                cx.skipped("probes", 1, error);
                return Ok(None);
            }
            self.refused = None;
        }
        let made = match &mut self.kit {
            Some(kit) => kit.refresh(cx).map(|()| *kit),
            None => Kit::new(cx).map(|kit| *self.kit.insert(kit)),
        };
        self.answer(cx, made)
    }

    /// The steps, if they were made.
    pub(crate) const fn made(&self) -> Option<Kit> {
        self.kit
    }

    fn answer<T>(
        &mut self,
        cx: &mut PrepareContext<'_>,
        made: Result<T, RenderError>,
    ) -> Result<Option<T>, RenderError> {
        match made {
            Ok(made) => Ok(Some(made)),
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                cx.skipped("probes", 1, error.clone());
                self.refused = Some((error, ASK_AGAIN));
                Ok(None)
            }
        }
    }

    /// What the views bind, with `tables` for `views` of them. Without probes or patterns those are empty.
    pub(crate) fn bindings(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: &SceneLayouts,
        surroundings: SurroundingsBindings,
        (probes, patterns): (Option<(TextureView, Buffer)>, Option<TextureView>),
        tables: &[u8],
    ) -> Result<Option<RichBindings>, RenderError> {
        let Some(layout) = layouts.scene_with_patterns else {
            return Ok(None);
        };
        let _ = self.old.destroy(cx.device());
        let made = self.make(cx, layouts.scene_with_probes.is_some(), tables);
        let Some((nothing, tables)) = self.answer(cx, made)? else {
            return Ok(None);
        };
        let probes = layouts.scene_with_probes.zip(probes.or(nothing.probes));
        Ok(Some(RichBindings {
            surroundings,
            layout,
            patterns: patterns.unwrap_or(nothing.patterns),
            tables,
            probes: probes.map(|(layout, (maps, light))| (layout, maps, light)),
        }))
    }

    fn make(
        &mut self,
        cx: &mut PrepareContext<'_>,
        with_probes: bool,
        tables: &[u8],
    ) -> Result<(Nothing, Buffer), RenderError> {
        let nothing = match self.nothing {
            Some(nothing) => nothing,
            None => {
                let mut owned = Owned::default();
                match Self::nothing(cx, with_probes, &mut owned) {
                    // It stays as long as the device.
                    Ok(made) => *self.nothing.insert(made),
                    Err(error) => {
                        let _ = owned.destroy(cx.device());
                        return Err(error);
                    }
                }
            }
        };
        let slot = cx.frame().slot;
        let views = (tables.len() as u64).div_ceil(PROBE_TABLE_STRIDE).max(1);
        let usage = BufferUsages::UNIFORM | BufferUsages::COPY_DST;
        let label = "3d probe tables";
        let mut owned = Owned::default();
        while self.tables.len() <= slot {
            let room = views.max(4);
            let size = room.saturating_mul(PROBE_TABLE_STRIDE);
            let buffer = owned.buffer(cx.device(), label, size, usage)?;
            self.tables.push((buffer, room));
        }
        let place = self.tables.get_mut(slot);
        let place = place.ok_or(RenderError::out_of_memory(slot))?;
        if place.1 < views {
            let room = views.max(place.1.saturating_mul(2));
            let size = room.saturating_mul(PROBE_TABLE_STRIDE);
            let buffer = owned.buffer(cx.device(), label, size, usage)?;
            self.old
                .keep_buffer(std::mem::replace(place, (buffer, room)).0);
        }
        cx.device().write_buffer(place.0, 0, tables)?;
        let counters = cx.counters();
        counters.upload_bytes = counters.upload_bytes.saturating_add(tables.len() as u64);
        cx.capture(tables);
        Ok((nothing, place.0))
    }

    fn nothing(
        cx: &mut PrepareContext<'_>,
        with_probes: bool,
        owned: &mut Owned,
    ) -> Result<Nothing, RenderError> {
        use TextureViewDimension as D;
        let device = cx.device();
        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
        let patterns = owned.texture(device, "3d no patterns", ((1, 1), 1, 1), FORMAT, usage)?;
        let probes = if with_probes {
            let maps = owned.texture(device, "3d no probes", ((1, 1), 6, 1), FORMAT, usage)?;
            let light = owned.buffer(
                device,
                "3d no light of probes",
                PROBE_LIGHT_STRIDE,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            )?;
            Some((owned.view(device, maps, D::CubeArray, None)?, light))
        } else {
            None
        };
        Ok(Nothing {
            patterns: owned.view(device, patterns, D::D2Array, None)?,
            probes,
        })
    }
}
