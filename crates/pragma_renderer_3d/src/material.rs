//! The GPU side of the materials in use (group 2).

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, Buffer,
    BufferBinding, BufferDescriptor, BufferUsages,
};
use pragma_renderer_core::{ByteWriter, MaterialDesc, MaterialId, PrepareContext, RenderError};

/// The material uniform's size.
pub(crate) const MATERIAL_SIZE: u64 = 48;

/// A material's uniform and bind group.
#[derive(Debug, Clone, Copy)]
struct Gpu {
    buffer: Buffer,
    group: BindGroup,
    revision: u64,
    texture_revision: u64,
}

#[derive(Debug, Default)]
struct Entry {
    users: u32,
    gpu: Option<Gpu>,
}

/// The materials that objects use.
#[derive(Debug, Default)]
pub(crate) struct Materials {
    entries: HashMap<MaterialId, Entry>,
    seen: (u64, u64),
}

impl Materials {
    /// Forgets the GPU objects of a lost device.
    pub(crate) fn invalidate(&mut self) {
        for entry in self.entries.values_mut() {
            entry.gpu = None;
        }
        self.seen = (u64::MAX, u64::MAX);
    }

    /// Adds a user of `material`.
    pub(crate) fn hold(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
        material: MaterialId,
    ) -> Result<(), RenderError> {
        if let Some(entry) = self.entries.get_mut(&material) {
            entry.users = entry.users.saturating_add(1);
            return Ok(());
        }
        let gpu = make(cx, layout, material, None)?;
        self.entries.insert(material, Entry { users: 1, gpu });
        Ok(())
    }

    /// Ends one [`hold`](Self::hold).
    pub(crate) fn release(&mut self, cx: &mut PrepareContext<'_>, material: MaterialId) {
        let Some(entry) = self.entries.get_mut(&material) else {
            return;
        };
        entry.users = entry.users.saturating_sub(1);
        if entry.users == 0
            && let Some(Entry { gpu: Some(gpu), .. }) = self.entries.remove(&material)
        {
            let _ = cx.device().destroy_bind_group(gpu.group);
            let _ = cx.device().destroy_buffer(gpu.buffer);
        }
    }

    /// Takes over changed materials and textures; whether a bind group is another one now.
    pub(crate) fn refresh(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
    ) -> Result<bool, RenderError> {
        let changes = cx.assets().changes();
        let now = (changes.materials, changes.textures);
        if self.seen == now {
            return Ok(false);
        }
        let mut regrouped = false;
        for (&id, entry) in &mut self.entries {
            let old = entry.gpu.map(|gpu| gpu.group);
            entry.gpu = make(cx, layout, id, entry.gpu)?;
            regrouped |= old != entry.gpu.map(|gpu| gpu.group);
        }
        self.seen = now;
        Ok(regrouped)
    }

    pub(crate) fn group(&self, material: MaterialId) -> Option<BindGroup> {
        self.entries.get(&material)?.gpu.map(|gpu| gpu.group)
    }
}

/// The GPU side of `material`, made or changed from `existing`. A removed material keeps what it
/// has until its last user is gone.
fn make(
    cx: &mut PrepareContext<'_>,
    layout: BindGroupLayout,
    material: MaterialId,
    existing: Option<Gpu>,
) -> Result<Option<Gpu>, RenderError> {
    let Some(&entry) = cx.assets().material(material) else {
        return Ok(existing);
    };
    let texture = *cx
        .assets()
        .texture_or_fallback(entry.desc.base_color_texture);
    let sampler = cx.assets().linear_repeat_sampler();
    let device = cx.device();
    let buffer = match existing {
        Some(gpu) => gpu.buffer,
        None => device.create_buffer(&BufferDescriptor {
            label: Some("3d material"),
            size: MATERIAL_SIZE,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        })?,
    };
    if existing.is_none_or(|gpu| gpu.revision != entry.revision) {
        device.upload_buffer(buffer, 0, &material_bytes(&entry.desc))?;
    }
    let group = match existing {
        Some(gpu) if gpu.texture_revision == texture.revision => gpu.group,
        _ => {
            if let Some(gpu) = existing {
                device.destroy_bind_group(gpu.group)?;
            }
            device.create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label: Some("3d material"),
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::Buffer(BufferBinding {
                                buffer,
                                offset: 0,
                                size: None,
                            }),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::TextureView(texture.view),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::Sampler(sampler),
                        },
                    ],
                },
            )?
        }
    };
    Ok(Some(Gpu {
        buffer,
        group,
        revision: entry.revision,
        texture_revision: texture.revision,
    }))
}

/// The bytes of `MaterialData` in `pragma::draw3d`.
pub(crate) fn material_bytes(desc: &MaterialDesc) -> [u8; MATERIAL_SIZE as usize] {
    let mut bytes = [0u8; MATERIAL_SIZE as usize];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&desc.base_color.to_array());
    w.f32s(&desc.emissive.to_array());
    w.f32s(&[
        desc.metallic,
        desc.roughness,
        if desc.unlit { 1.0 } else { 0.0 },
        0.0,
    ]);
    bytes
}
