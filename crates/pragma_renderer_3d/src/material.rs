//! The materials in use on the device (group 2, DECISIONS.md #75): their values in one storage
//! buffer, and one bind group for each set of textures.

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, BufferBinding,
};
use pragma_renderer_core::{
    Assets, ByteWriter, MaterialDesc, MaterialId, ObjectId, PrepareContext, RenderError,
    ResidentBuffer, TextureId,
};

use crate::material_type::MaterialShading;

/// The size of a material's values.
pub(crate) const MATERIAL_SIZE: u64 = 48;

/// The textures of a material: what tells the bind groups of two materials apart. A texture that
/// is not there yet has its own set as well, which shows the fallback, so that its arrival changes
/// a bind group and no object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TextureSet(Option<TextureId>);

impl TextureSet {
    const fn of(desc: &MaterialDesc) -> Self {
        Self(desc.base_color_texture)
    }

    /// For the capture hash.
    pub(crate) fn bits(self) -> u64 {
        self.0.map_or(0, |id| id.raw().to_bits())
    }
}

#[derive(Debug)]
struct Entry {
    users: u32,
    /// Its index in the buffer.
    slot: u32,
    /// The type it is drawn with, 0 for the built-in one, and the slot of its parameters among the
    /// objects.
    kind: u32,
    parameters: Option<u32>,
    revision: u64,
    set: TextureSet,
}

#[derive(Debug, Default)]
struct Set {
    /// The materials with it.
    users: u32,
    /// The bind group, and the revision of the texture in it.
    group: Option<(BindGroup, u64)>,
}

/// The materials that objects use.
#[derive(Debug, Default)]
pub(crate) struct Materials {
    entries: HashMap<MaterialId, Entry>,
    values: Option<ResidentBuffer>,
    sets: HashMap<TextureSet, Set>,
    /// The revisions of materials and textures that were taken over.
    seen: (u64, u64),
    /// A set may need another bind group.
    pending: bool,
    /// The materials with a type of their own, whether an object uses them or not.
    shadings: HashMap<MaterialId, MaterialShading>,
    /// Those whose shading is another one, or none, by the commands of this frame.
    reshaded: Vec<MaterialId>,
    /// Those that found no slot for their parameters, the first reason, and
    /// [`PrepareContext::vacancies`] at that time.
    waiting: Vec<MaterialId>,
    refusal: Option<(RenderError, u64)>,
}

impl Materials {
    /// Forgets the bind groups of a lost device.
    pub(crate) fn invalidate(&mut self) {
        for set in self.sets.values_mut() {
            set.group = None;
        }
        self.pending = true;
        // The next device may have more room.
        self.refusal = None;
    }

    /// Adds a user of `material`, which exists; its index for the shader.
    pub(crate) fn hold(
        &mut self,
        cx: &mut PrepareContext<'_>,
        material: MaterialId,
    ) -> Result<u32, RenderError> {
        if let Some(entry) = self.entries.get_mut(&material) {
            entry.users = entry.users.saturating_add(1);
            return Ok(entry.slot);
        }
        let Some(&asset) = cx.assets().material(material) else {
            return Err(RenderError::invalid("material", "does not exist"));
        };
        let values = match &mut self.values {
            Some(values) => values,
            None => self
                .values
                .insert(ResidentBuffer::new("3d materials", MATERIAL_SIZE as u32)?),
        };
        let limits = *cx.device().limits();
        let (kind, parameters) = match self.shadings.get(&material) {
            Some(shading) => {
                let slot = cx.objects().insert(&shading.bytes(), &limits)?;
                (shading.kind.order(), Some(slot))
            }
            None => (0, None),
        };
        let slot = match values.insert(&material_bytes(&asset.desc, parameters), &limits) {
            Ok(slot) => slot,
            Err(error) => {
                if let Some(slot) = parameters {
                    cx.objects().remove(slot);
                }
                return Err(error);
            }
        };
        let set = TextureSet::of(&asset.desc);
        self.join(set);
        self.entries.insert(
            material,
            Entry {
                users: 1,
                slot,
                kind,
                parameters,
                revision: asset.revision,
                set,
            },
        );
        Ok(slot)
    }

    /// Ends one [`hold`](Self::hold).
    pub(crate) fn release(&mut self, cx: &mut PrepareContext<'_>, material: MaterialId) {
        let Some(entry) = self.entries.get_mut(&material) else {
            return;
        };
        entry.users = entry.users.saturating_sub(1);
        if entry.users == 0
            && let Some(entry) = self.entries.remove(&material)
        {
            if let Some(values) = &mut self.values {
                values.remove(entry.slot);
            }
            if let Some(slot) = entry.parameters {
                cx.objects().remove(slot);
            }
            self.part(cx, entry.set);
        }
    }

    /// Gives `material` a type of its own, or takes it away. [`settle`](Self::settle) and
    /// [`refresh`](Self::refresh) do the rest.
    pub(crate) fn shade(
        &mut self,
        material: MaterialId,
        shading: Option<MaterialShading>,
    ) -> Result<(), RenderError> {
        let oom = |_| RenderError::out_of_memory(size_of::<MaterialShading>());
        self.reshaded.try_reserve(1).map_err(oom)?;
        match shading {
            Some(shading) => {
                self.shadings.try_reserve(1).map_err(oom)?;
                self.shadings.insert(material, shading);
            }
            None => {
                self.shadings.remove(&material);
            }
        }
        self.reshaded.push(material);
        Ok(())
    }

    /// Forgets the shadings of this frame's commands whose material is not there, after all commands:
    /// a material may come after its shading in the same frame. How many commands that were.
    pub(crate) fn settle(&mut self, assets: &Assets) -> u32 {
        let mut stale = 0u32;
        let shadings = &mut self.shadings;
        self.reshaded.retain(|&material| {
            let there = assets.material(material).is_some();
            if !there {
                shadings.remove(&material);
                stale = stale.saturating_add(1);
            }
            there
        });
        stale
    }

    /// Takes over changed shadings; `moved` gets the materials that have another type now. One that
    /// finds no slot for its parameters stays as it was and waits until a slot is free.
    fn reshade(
        &mut self,
        cx: &mut PrepareContext<'_>,
        moved: &mut Vec<MaterialId>,
    ) -> Result<(), RenderError> {
        let full = self.refusal.as_ref().is_some_and(|(error, vacancies)| {
            matches!(error, RenderError::LimitExceeded { .. }) && *vacancies == cx.vacancies()
        });
        if self.reshaded.is_empty() && (full || self.waiting.is_empty()) {
            return Ok(());
        }
        self.waiting
            .try_reserve(self.reshaded.len())
            .map_err(|_| RenderError::out_of_memory(self.reshaded.len()))?;
        self.waiting.append(&mut self.reshaded);
        // Slots do not depend on the order of the commands, and nothing is in here twice.
        self.waiting.sort_unstable();
        self.waiting.dedup();
        let mut refusal = None;
        // First those that need no slot: they may give one back.
        for insert in [false, true] {
            let Self {
                entries,
                values,
                shadings,
                waiting,
                ..
            } = self;
            waiting.retain(|material| {
                // Without an object it gets its slot from `hold`.
                let Some(entry) = entries.get_mut(material) else {
                    return false;
                };
                let shading = shadings.get(material);
                let had = entry.parameters;
                match (shading, had) {
                    (Some(shading), Some(slot)) => cx.objects().write(slot, 0, &shading.bytes()),
                    (Some(_), None) if !insert => return true,
                    (Some(shading), None) => {
                        let limits = *cx.device().limits();
                        match cx.objects().insert(&shading.bytes(), &limits) {
                            Ok(slot) => entry.parameters = Some(slot),
                            Err(error) => {
                                refusal.get_or_insert(error);
                                return true;
                            }
                        }
                    }
                    (None, Some(slot)) => {
                        cx.objects().remove(slot);
                        entry.parameters = None;
                    }
                    (None, None) => {}
                }
                if entry.parameters != had
                    && let Some(values) = values
                    && let Some(asset) = cx.assets().material(*material)
                {
                    let bytes = material_bytes(&asset.desc, entry.parameters);
                    values.write(entry.slot, 0, &bytes);
                }
                let kind = shading.map_or(0, |shading| shading.kind.order());
                if std::mem::replace(&mut entry.kind, kind) != kind {
                    moved.push(*material);
                }
                false
            });
        }
        self.refusal = refusal.map(|error| (error, cx.vacancies()));
        Ok(())
    }

    /// How many materials wait for a slot, and why.
    pub(crate) fn refusal(&self) -> Option<(u32, &RenderError)> {
        let (error, _) = self.refusal.as_ref()?;
        Some((u32::try_from(self.waiting.len()).unwrap_or(u32::MAX), error))
    }

    fn join(&mut self, set: TextureSet) {
        let set = self.sets.entry(set).or_default();
        set.users = set.users.saturating_add(1);
        self.pending |= set.group.is_none();
    }

    fn part(&mut self, cx: &mut PrepareContext<'_>, key: TextureSet) {
        let Some(set) = self.sets.get_mut(&key) else {
            return;
        };
        set.users = set.users.saturating_sub(1);
        if set.users == 0
            && let Some(Set {
                group: Some((group, _)),
                ..
            }) = self.sets.remove(&key)
        {
            let _ = cx.device().destroy_bind_group(group);
        }
    }

    /// Takes over changed materials. `moved` gets those whose objects must be looked at again: the
    /// material is gone or has other textures.
    ///
    /// # Errors
    ///
    /// Out of memory. What finds no room on the device is in [`refusal`](Self::refusal).
    pub(crate) fn refresh(
        &mut self,
        cx: &mut PrepareContext<'_>,
        moved: &mut Vec<MaterialId>,
    ) -> Result<(), RenderError> {
        self.reshade(cx, moved)?;
        let changes = cx.assets().changes();
        let (materials, textures) =
            std::mem::replace(&mut self.seen, (changes.materials, changes.textures));
        self.pending |= textures != changes.textures;
        if materials == changes.materials {
            return Ok(());
        }
        self.shadings
            .retain(|&id, _| cx.assets().material(id).is_some());
        let mut sets = Vec::new();
        for (&id, entry) in &mut self.entries {
            // The slot of a removed one keeps its values until the last user is gone.
            let Some(asset) = cx.assets().material(id) else {
                moved.push(id);
                continue;
            };
            if asset.revision == entry.revision {
                continue;
            }
            entry.revision = asset.revision;
            if let Some(values) = &mut self.values {
                let bytes = material_bytes(&asset.desc, entry.parameters);
                values.write(entry.slot, 0, &bytes);
            }
            let set = TextureSet::of(&asset.desc);
            if set != entry.set {
                sets.push((std::mem::replace(&mut entry.set, set), set));
                moved.push(id);
            }
        }
        for (old, new) in sets {
            self.join(new);
            self.part(cx, old);
        }
        Ok(())
    }

    /// Uploads what changed and makes the bind groups that are missing. Whether one is another one
    /// now.
    pub(crate) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layout: BindGroupLayout,
    ) -> Result<bool, RenderError> {
        let Some(values) = &mut self.values else {
            return Ok(false);
        };
        let synced = cx.sync_resident(values)?;
        if let Some(old) = synced.replaced {
            for set in self.sets.values_mut() {
                if let Some((group, _)) = set.group.take() {
                    let _ = cx.device().destroy_bind_group(group);
                }
            }
            let _ = cx.device().destroy_buffer(old);
            self.pending = true;
        }
        if !self.pending {
            return Ok(false);
        }
        let mut regrouped = false;
        for (key, set) in &mut self.sets {
            let texture = *cx.assets().texture_or_fallback(key.0);
            if set.group.is_some_and(|(_, of)| of == texture.revision) {
                continue;
            }
            let sampler = cx.assets().linear_repeat_sampler();
            let group = cx.device().create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label: Some("3d materials"),
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::Buffer(BufferBinding {
                                buffer: synced.buffer,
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
            )?;
            if let Some((old, _)) = set.group.replace((group, texture.revision)) {
                let _ = cx.device().destroy_bind_group(old);
            }
            regrouped = true;
        }
        self.pending = false;
        Ok(regrouped)
    }

    /// Grows when an index is free again.
    pub(crate) fn removals(&self) -> u64 {
        self.values.as_ref().map_or(0, ResidentBuffer::removals)
    }

    /// The type and the textures of a material that is held.
    pub(crate) fn set(&self, material: MaterialId) -> Option<(u32, TextureSet)> {
        let entry = self.entries.get(&material)?;
        Some((entry.kind, entry.set))
    }

    pub(crate) fn group(&self, set: TextureSet) -> Option<BindGroup> {
        self.sets.get(&set)?.group.map(|(group, _)| group)
    }
}

/// The bytes of `MaterialData` in `pragma::draw3d`, with the slot of the parameters of a type.
pub(crate) fn material_bytes(
    desc: &MaterialDesc,
    parameters: Option<u32>,
) -> [u8; MATERIAL_SIZE as usize] {
    let mut bytes = [0u8; MATERIAL_SIZE as usize];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&desc.base_color.to_array());
    w.f32s(&desc.emissive.to_array());
    w.f32s(&[
        desc.metallic,
        desc.roughness,
        if desc.unlit { 1.0 } else { 0.0 },
    ]);
    w.u32(parameters.unwrap_or(0));
    bytes
}
