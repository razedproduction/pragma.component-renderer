//! The materials in use on the device (group 2, DECISIONS.md #75): their values in one storage
//! buffer, and one bind group for each set of textures, or two if it has maps (DECISIONS.md #117).

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindingResource, Buffer,
    BufferBinding, Device, Sampler, TextureFormat, TextureView,
};
use pragma_renderer_core::pragma_math::scalar::sin_cos;
use pragma_renderer_core::{
    AlphaMode, AssetState, Assets, ByteWriter, GpuTexture, MaterialDesc, MaterialId, MaterialLayers, ObjectId,
    PrepareContext, RenderError, ResidentBuffer, TextureId, TextureSampler,
};

use crate::material_type::MaterialShading;

/// The size of a material's values.
pub(crate) const MATERIAL_SIZE: u64 = 48;
/// The size of a slot among the objects, for parameters.
const PARAMETERS: usize = 128;

/// The textures of a material: the base color, then the maps in the order of their bindings.
const TEXTURES: usize = 7;
/// The bindings of [`TextureSet::textures`] in the layout with maps.
pub(crate) const TEXTURE_BINDINGS: [u32; TEXTURES] = [1, 5, 6, 7, 8, 9, 10];
/// What warnings call them.
const TEXTURE_NAMES: [&str; TEXTURES] = [
    "base color texture",
    "normal map",
    "metallic and roughness map",
    "occlusion map",
    "emission map",
    "first texture of a material type",
    "second texture of a material type",
];

// `material_maps` in `materials.slang` is the shader side of these.
const HAS_NORMAL: u32 = 1 << 24;
const HAS_METALLIC_ROUGHNESS: u32 = 1 << 25;
const HAS_OCCLUSION: u32 = 1 << 26;
const HAS_EMISSIVE: u32 = 1 << 27;
const SHARES_OCCLUSION: u32 = 1 << 28;

/// The textures of a material and how they are sampled: what tells the bind groups of two materials
/// apart. A texture that is not there yet has its own set as well, which shows the fallback, so that
/// its arrival changes a bind group and no object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TextureSet {
    /// Whether it is drawn by a shader with maps. Without, there is only the base color.
    maps: bool,
    /// Whether it has layers, and their slot. Then it has the shader with maps, which knows tangents.
    layers: bool,
    textures: [Option<TextureId>; TEXTURES],
    sampler: TextureSampler,
}

/// Every object that moves looks its batch up, and most have no maps: one word is enough for those.
impl std::hash::Hash for TextureSet {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.bits());
    }
}

impl TextureSet {
    /// `typed` is the shading of a material with a type of its own, and whether that has maps. `parameters`:
    /// it has a slot for them, or for its layers.
    fn of(
        desc: &MaterialDesc,
        typed: Option<(&MaterialShading, bool)>,
        parameters: bool,
    ) -> Self {
        let bits = map_bits(desc);
        let layers = parameters && typed.is_none() && has_layers(desc);
        let maps = match typed {
            Some((_, maps)) => maps,
            // Unlit shows the base color only.
            None => layers || bits >> 24 != 0 && !desc.unlit,
        };
        let has = |bit, texture: Option<TextureId>| texture.filter(|_| maps && bits & bit != 0);
        let [first, second] = typed
            .filter(|_| maps)
            .map_or([None; 2], |(shading, _)| shading.textures);
        Self {
            maps,
            layers,
            textures: [
                desc.base_color_texture,
                has(HAS_NORMAL, desc.normal_texture),
                has(HAS_METALLIC_ROUGHNESS, desc.metallic_roughness_texture),
                has(HAS_OCCLUSION, desc.occlusion_texture),
                has(HAS_EMISSIVE, desc.emissive_texture),
                first,
                second,
            ],
            sampler: desc.sampler.canonical(),
        }
    }

    pub(crate) const fn layers(&self) -> bool {
        self.layers
    }

    const fn base(&self) -> Option<TextureId> {
        let [base, ..] = self.textures;
        base
    }

    /// One word for all of it, for hashes.
    pub(crate) fn bits(&self) -> u64 {
        let raw = |id: Option<TextureId>| id.map_or(0, |id| id.raw().to_bits());
        if !self.maps && self.sampler == TextureSampler::default() {
            return raw(self.base());
        }
        let sampler = [
            self.sampler.wrap_u as u8,
            self.sampler.wrap_v as u8,
            self.sampler.filter as u8,
            self.sampler.anisotropy,
        ];
        self.textures
            .iter()
            .map(|&id| raw(id))
            .chain([u32::from_le_bytes(sampler).into()])
            .chain(self.layers.then_some(1))
            .fold(0xcbf2_9ce4_8422_2325, |hash: u64, word| {
                (hash ^ word)
                    .wrapping_mul(0x0000_0100_0000_01b3)
                    .rotate_left(29)
            })
    }
}

/// Whether a material without a type of its own has layers.
fn has_layers(desc: &MaterialDesc) -> bool {
    !desc.unlit && !desc.layers.is_empty()
}

/// What the slot of a material has: the parameters of its type, or its layers.
fn parameters(desc: &MaterialDesc, shading: Option<&Shaded>) -> Option<[u8; PARAMETERS]> {
    match shading {
        Some(shaded) => Some(shaded.shading.bytes()),
        None => has_layers(desc).then(|| layer_bytes(&desc.layers)),
    }
}

/// `material_layers` in `materials.slang` is the shader side.
fn layer_bytes(layers: &MaterialLayers) -> [u8; PARAMETERS] {
    // The nearer end, and 0 for what is not a number.
    let part = |n: f32| if n > 0.0 { n.min(1.0) } else { 0.0 };
    let color = layers.sheen_color;
    let turn = layers.anisotropy_rotation;
    let (sin, cos) = sin_cos(if turn.is_finite() { turn } else { 0.0 });
    let mut bytes = [0; PARAMETERS];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&[
        part(layers.clearcoat),
        // As the roughness of a material: a smaller one has no numbers left for its highlight.
        part(layers.clearcoat_roughness).max(0.045),
        part(layers.anisotropy),
        0.0,
    ]);
    w.f32s(&[part(color.r), part(color.g), part(color.b)]);
    w.f32s(&[part(layers.sheen_roughness).max(0.07)]);
    w.f32s(&[cos, sin]);
    bytes
}

/// Which maps a material has, how much its occlusion counts and how strong its normals are: the bits of
/// `MaterialMaps` in `materials.slang`.
fn map_bits(desc: &MaterialDesc) -> u32 {
    let packed = desc.metallic_roughness_texture;
    let shared = packed.is_some() && packed == desc.occlusion_texture;
    let mut bits = 0;
    for (has, bit) in [
        (desc.normal_texture.is_some(), HAS_NORMAL),
        (packed.is_some(), HAS_METALLIC_ROUGHNESS),
        (desc.occlusion_texture.is_some() && !shared, HAS_OCCLUSION),
        (shared, SHARES_OCCLUSION),
        (desc.emissive_texture.is_some(), HAS_EMISSIVE),
    ] {
        if has {
            bits |= bit;
        }
    }
    // A cast of a float saturates, and gives 0 for what is not a number.
    let scale = (desc.normal_scale * 4096.0).round() as i16;
    let strength = (desc.occlusion_strength * 255.0).round() as u8;
    bits | u32::from(strength) << 16 | u32::from(scale.cast_unsigned())
}

/// Whether a texture with `format` can be the one at `at` of [`TextureSet::textures`].
fn fits(at: usize, format: TextureFormat) -> bool {
    let signed = matches!(format, TextureFormat::Bc4RSnorm | TextureFormat::Bc5RgSnorm);
    let channels = match format {
        TextureFormat::R8Unorm | TextureFormat::Bc4RUnorm | TextureFormat::Bc4RSnorm => 1,
        TextureFormat::Rg8Unorm | TextureFormat::Bc5RgUnorm | TextureFormat::Bc5RgSnorm => 2,
        _ => 4,
    };
    match at {
        1 => channels >= 2 && !signed && !format.is_srgb(),
        2 => channels >= 3 && !format.is_srgb(),
        3 => !signed && !format.is_srgb(),
        _ => true,
    }
}

/// Why a texture is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Missing,
    Format,
}

/// What stands at `at` of a set: the texture, or what changes nothing.
fn texture(assets: &Assets, at: usize, id: Option<TextureId>) -> (&GpuTexture, Option<Fault>) {
    if at == 0 {
        return (assets.texture_or_fallback(id), None);
    }
    let neutral = match at {
        1 => assets.flat_normal(),
        // Black only while its texture is not there: without one the shader does not look.
        4 => assets.black(),
        _ => assets.white(),
    };
    let Some(id) = id else {
        return (neutral, None);
    };
    match assets.texture(id) {
        Some(texture) if fits(at, texture.format) => (texture, None),
        Some(_) => (neutral, Some(Fault::Format)),
        // A render texture without a size is ready and has none.
        None => match assets.texture_state(id) {
            Some(AssetState::Pending | AssetState::Ready) => (neutral, None),
            _ => (neutral, Some(Fault::Missing)),
        },
    }
}

/// What the alpha of a material does to the way it is drawn. The order is that of the draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) enum Cut {
    #[default]
    None,
    Mask,
    Blend {
        unlit: bool,
        /// With a shadow of points.
        shadow: bool,
    },
}

impl Cut {
    pub(crate) const fn of(desc: &MaterialDesc) -> Self {
        match desc.alpha {
            AlphaMode::Mask { .. } => Self::Mask,
            AlphaMode::Blend => Self::Blend {
                unlit: desc.unlit,
                shadow: desc.pattern_shadow,
            },
            _ => Self::None,
        }
    }

    /// Whether its shadow has holes where its alpha says so.
    pub(crate) const fn holed(self) -> bool {
        matches!(self, Self::Mask | Self::Blend { shadow: true, .. })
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
    cut: Cut,
}

#[derive(Debug, Default)]
struct Set {
    /// The materials with it.
    users: u32,
    /// The bind group without maps, and the revision of the texture in it.
    plain: Option<(BindGroup, u64)>,
    /// The one with maps.
    maps: Option<(BindGroup, [u64; TEXTURES])>,
}

impl Set {
    fn drop_groups(&mut self, device: &mut Device) {
        let plain = self.plain.take().map(|(group, _)| group);
        let maps = self.maps.take().map(|(group, _)| group);
        for group in plain.into_iter().chain(maps) {
            let _ = device.destroy_bind_group(group);
        }
    }
}

/// The layouts of group 2.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaterialLayouts {
    pub plain: BindGroupLayout,
    pub maps: BindGroupLayout,
}

/// A shading with the number of its type.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shaded {
    pub order: u32,
    pub shading: MaterialShading,
}

/// The materials that objects use.
#[derive(Debug, Default)]
pub(crate) struct Materials {
    entries: HashMap<MaterialId, Entry>,
    values: Option<ResidentBuffer>,
    sets: HashMap<TextureSet, Set>,
    samplers: HashMap<TextureSampler, Sampler>,
    /// How many sets have a texture that cannot be used: missing, or with a wrong format.
    faults: [[u32; 2]; TEXTURES],
    /// By the number of the material type less one: whether it has maps.
    kinds: Vec<bool>,
    /// The revisions of materials and textures that were taken over.
    seen: (u64, u64),
    /// How often the holes of any material may have become others, and that count for each when its own did,
    /// by its slot.
    holes: u64,
    holes_of: Vec<u64>,
    /// A set may need another bind group.
    pending: bool,
    /// The materials with a type of their own, whether an object uses them or not.
    shadings: HashMap<MaterialId, Shaded>,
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
            (set.plain, set.maps) = (None, None);
        }
        self.samplers.clear();
        self.pending = true;
        // The next device may have more room.
        self.refusal = None;
    }

    /// Says whether the material type with the number `order` has maps, from this frame on.
    pub(crate) fn set_kind(&mut self, order: u32, maps: bool) -> Result<(), RenderError> {
        let oom = |_| RenderError::out_of_memory(1);
        let Some(at) = (order as usize).checked_sub(1) else {
            return Ok(());
        };
        if at >= self.kinds.len() {
            let more = at.saturating_add(1).saturating_sub(self.kinds.len());
            self.kinds.try_reserve(more).map_err(oom)?;
            self.kinds.resize(at.saturating_add(1), maps);
        }
        let Some(kind) = self.kinds.get_mut(at) else {
            return Ok(());
        };
        if std::mem::replace(kind, maps) != maps {
            // Their sets of textures are other ones now.
            self.reshaded
                .try_reserve(self.shadings.len())
                .map_err(oom)?;
            let of = self.shadings.iter().filter(|(_, s)| s.order == order);
            self.reshaded.extend(of.map(|(&id, _)| id));
        }
        Ok(())
    }

    /// Takes the type with the number `order` away from its materials; how many those were.
    pub(crate) fn unshade(&mut self, order: u32) -> Result<u32, RenderError> {
        self.reshaded
            .try_reserve(self.shadings.len())
            .map_err(|_| RenderError::out_of_memory(self.shadings.len()))?;
        let mut count = 0u32;
        let reshaded = &mut self.reshaded;
        self.shadings.retain(|&id, shaded| {
            let gone = shaded.order == order;
            if gone {
                reshaded.push(id);
                count = count.saturating_add(1);
            }
            !gone
        });
        Ok(count)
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
        let shading = self.shadings.get(&material);
        let kind = shading.map_or(0, |shaded| shaded.order);
        let parameters = match parameters(&asset.desc, shading) {
            Some(bytes) => Some(cx.objects().insert(&bytes, &limits)?),
            None => None,
        };
        let typed = typed(&self.kinds, shading);
        let set = TextureSet::of(&asset.desc, typed, parameters.is_some());
        let slot = match values.insert(&material_bytes(&asset.desc, parameters, set.maps), &limits)
        {
            Ok(slot) => slot,
            Err(error) => {
                if let Some(slot) = parameters {
                    cx.objects().remove(slot);
                }
                return Err(error);
            }
        };
        self.join(set);
        self.renew_holes(slot)?;
        self.entries.insert(
            material,
            Entry {
                users: 1,
                slot,
                kind,
                parameters,
                revision: asset.revision,
                set,
                cut: Cut::of(&asset.desc),
            },
        );
        Ok(slot)
    }

    fn renew_holes(&mut self, slot: u32) -> Result<(), RenderError> {
        renew(&mut self.holes, &mut self.holes_of, slot)
    }

    /// The index of a held material for the shader.
    pub(crate) fn slot(&self, material: MaterialId) -> Option<u32> {
        self.entries.get(&material).map(|entry| entry.slot)
    }

    /// Changes when the holes of any material may be others.
    pub(crate) const fn holes(&self) -> u64 {
        self.holes
    }

    /// Changes when the holes of the material with this index may be others.
    pub(crate) fn holes_of(&self, slot: u32) -> u64 {
        self.holes_of.get(slot as usize).copied().unwrap_or(0)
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
        shading: Option<Shaded>,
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
        let mut sets = Vec::new();
        // First those that need no slot: they may give one back.
        for insert in [false, true] {
            let Self {
                entries,
                values,
                shadings,
                waiting,
                kinds,
                ..
            } = self;
            waiting.retain(|material| {
                // Without an object it gets its slot from `hold`.
                let Some(entry) = entries.get_mut(material) else {
                    return false;
                };
                let shading = shadings.get(material);
                let had = entry.parameters;
                let desc = cx.assets().material(*material).map(|asset| asset.desc);
                let wanted = match (&desc, shading) {
                    (Some(desc), shading) => parameters(desc, shading),
                    // It is about to go.
                    (None, Some(shaded)) => Some(shaded.shading.bytes()),
                    (None, None) => None,
                };
                match (wanted, had) {
                    (Some(bytes), Some(slot)) => cx.objects().write(slot, 0, &bytes),
                    (Some(_), None) if !insert => return true,
                    (Some(bytes), None) => {
                        let limits = *cx.device().limits();
                        match cx.objects().insert(&bytes, &limits) {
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
                let mut set = entry.set;
                if let Some(desc) = &desc {
                    let typed = typed(kinds, shading);
                    set = TextureSet::of(desc, typed, entry.parameters.is_some());
                    if (entry.parameters, entry.set.maps) != (had, set.maps)
                        && let Some(values) = values
                    {
                        let bytes = material_bytes(desc, entry.parameters, set.maps);
                        values.write(entry.slot, 0, &bytes);
                    }
                }
                let kind = shading.map_or(0, |shaded| shaded.order);
                let old = std::mem::replace(&mut entry.set, set);
                if old != set {
                    sets.push((old, set));
                }
                if std::mem::replace(&mut entry.kind, kind) != kind || old != set {
                    moved.push(*material);
                }
                false
            });
        }
        self.exchange(cx, sets);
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
        self.pending |= set.plain.is_none();
    }

    /// Materials went from the first of each two sets to the second one.
    fn exchange(&mut self, cx: &mut PrepareContext<'_>, sets: Vec<(TextureSet, TextureSet)>) {
        for (old, new) in sets {
            self.join(new);
            self.part(cx, old);
        }
    }

    fn part(&mut self, cx: &mut PrepareContext<'_>, key: TextureSet) {
        let Some(set) = self.sets.get_mut(&key) else {
            return;
        };
        set.users = set.users.saturating_sub(1);
        if set.users == 0
            && let Some(mut set) = self.sets.remove(&key)
        {
            set.drop_groups(cx.device());
            // Its faults go with it.
            self.pending |= key.maps;
        }
    }

    /// Finds the changed materials whose layers may be others now: they go the way of those with another type.
    fn find_layers(&mut self, assets: &Assets) -> Result<(), RenderError> {
        for (&id, entry) in &self.entries {
            let changed = assets
                .material(id)
                .filter(|asset| asset.revision != entry.revision);
            if changed.is_some_and(|asset| has_layers(&asset.desc) || entry.set.layers) {
                self.reshaded
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(size_of::<MaterialId>()))?;
                self.reshaded.push(id);
            }
        }
        Ok(())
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
        let changes = cx.assets().changes();
        if self.seen.0 != changes.materials {
            self.find_layers(cx.assets())?;
        }
        self.reshade(cx, moved)?;
        let (materials, textures) =
            std::mem::replace(&mut self.seen, (changes.materials, changes.textures));
        self.pending |= textures != changes.textures;
        if materials == changes.materials {
            return Ok(());
        }
        self.shadings
            .retain(|&id, _| cx.assets().material(id).is_some());
        let mut sets = Vec::new();
        let (holes, holes_of) = (&mut self.holes, &mut self.holes_of);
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
            let typed = typed(&self.kinds, self.shadings.get(&id));
            let set = TextureSet::of(&asset.desc, typed, entry.parameters.is_some());
            if let Some(values) = &mut self.values {
                let bytes = material_bytes(&asset.desc, entry.parameters, set.maps);
                values.write(entry.slot, 0, &bytes);
            }
            let cut = Cut::of(&asset.desc);
            let other = std::mem::replace(&mut entry.cut, cut) != cut;
            if cut.holed() {
                renew(holes, holes_of, entry.slot)?;
            }
            if set != entry.set {
                sets.push((std::mem::replace(&mut entry.set, set), set));
                moved.push(id);
            } else if other {
                moved.push(id);
            }
        }
        self.exchange(cx, sets);
        Ok(())
    }

    /// Uploads what changed and makes the bind groups that are missing. Whether one is another one
    /// now.
    pub(crate) fn sync(
        &mut self,
        cx: &mut PrepareContext<'_>,
        layouts: MaterialLayouts,
    ) -> Result<bool, RenderError> {
        let Some(values) = &mut self.values else {
            return Ok(false);
        };
        let synced = cx.sync_resident(values)?;
        if let Some(old) = synced.replaced {
            for set in self.sets.values_mut() {
                set.drop_groups(cx.device());
            }
            let _ = cx.device().destroy_buffer(old);
            self.pending = true;
        }
        if !self.pending {
            return Ok(false);
        }
        let mut regrouped = false;
        self.faults = Default::default();
        for (key, set) in &mut self.sets {
            let sampler = sampler(cx, &mut self.samplers, key.sampler)?;
            let base = *cx.assets().texture_or_fallback(key.base());
            if set.plain.is_none_or(|(_, of)| of != base.revision) {
                let views = [(1, base.view)];
                let group = group(cx.device(), layouts.plain, synced.buffer, sampler, &views)?;
                if let Some((old, _)) = set.plain.replace((group, base.revision)) {
                    let _ = cx.device().destroy_bind_group(old);
                }
                // The holes are in this texture.
                let holed = self.entries.values();
                for entry in holed.filter(|entry| entry.cut.holed() && entry.set == *key) {
                    renew(&mut self.holes, &mut self.holes_of, entry.slot)?;
                }
                regrouped = true;
            }
            if !key.maps {
                continue;
            }
            let mut revisions = [0; TEXTURES];
            let mut views = [(0, base.view); TEXTURES];
            let slots = revisions.iter_mut().zip(&mut views).zip(&mut self.faults);
            let textures = key.textures.iter().zip(TEXTURE_BINDINGS).enumerate();
            for (((revision, view), faults), (at, (&id, binding))) in slots.zip(textures) {
                let (texture, fault) = texture(cx.assets(), at, id);
                (*revision, *view) = (texture.revision, (binding, texture.view));
                let [missing, format] = faults;
                match fault {
                    Some(Fault::Missing) => *missing = missing.saturating_add(1),
                    Some(Fault::Format) => *format = format.saturating_add(1),
                    None => {}
                }
            }
            if set.maps.is_none_or(|(_, of)| of != revisions) {
                let group = group(cx.device(), layouts.maps, synced.buffer, sampler, &views)?;
                if let Some((old, _)) = set.maps.replace((group, revisions)) {
                    let _ = cx.device().destroy_bind_group(old);
                }
                regrouped = true;
            }
        }
        self.pending = false;
        Ok(regrouped)
    }

    /// Warns of the maps that cannot be used, which are drawn as if they were neutral.
    pub(crate) fn report(&self, cx: &mut PrepareContext<'_>) {
        for (name, &[missing, format]) in TEXTURE_NAMES.into_iter().zip(&self.faults) {
            let error = RenderError::invalid("texture", "it failed or was removed");
            cx.skipped(name, missing, error);
            let error = RenderError::invalid(
                "texture",
                "its format is sRGB, signed or has too few channels for this use",
            );
            cx.skipped(name, format, error);
        }
    }

    /// Grows when an index is free again.
    pub(crate) fn removals(&self) -> u64 {
        self.values.as_ref().map_or(0, ResidentBuffer::removals)
    }

    /// The type, the textures and the alpha of a material that is held.
    pub(crate) fn set(&self, material: MaterialId) -> Option<(u32, TextureSet, Cut)> {
        let entry = self.entries.get(&material)?;
        Some((entry.kind, entry.set, entry.cut))
    }

    /// The bind groups of a set: without maps, and with them if it has any.
    pub(crate) fn groups(&self, set: &TextureSet) -> Option<(BindGroup, Option<BindGroup>)> {
        let set = self.sets.get(set)?;
        let (plain, _) = set.plain?;
        Some((plain, set.maps.map(|(group, _)| group)))
    }
}

/// The shading of a material with whether its type has maps.
fn typed<'a>(kinds: &[bool], shaded: Option<&'a Shaded>) -> Option<(&'a MaterialShading, bool)> {
    let Shaded { order, shading } = shaded?;
    let at = (*order as usize).checked_sub(1)?;
    Some((shading, kinds.get(at).copied().unwrap_or(false)))
}

/// The sampler for `of`; the usual one is that of the assets.
fn sampler(
    cx: &mut PrepareContext<'_>,
    samplers: &mut HashMap<TextureSampler, Sampler>,
    of: TextureSampler,
) -> Result<Sampler, RenderError> {
    if of == TextureSampler::default() {
        return Ok(cx.assets().linear_repeat_sampler());
    }
    if let Some(&sampler) = samplers.get(&of) {
        return Ok(sampler);
    }
    samplers
        .try_reserve(1)
        .map_err(|_| RenderError::out_of_memory(1))?;
    let sampler = cx.device().create_sampler(&of.descriptor())?;
    samplers.insert(of, sampler);
    Ok(sampler)
}

fn group(
    device: &mut Device,
    layout: BindGroupLayout,
    materials: Buffer,
    sampler: Sampler,
    textures: &[(u32, TextureView)],
) -> Result<BindGroup, RenderError> {
    let first = BindGroupEntry {
        binding: 0,
        resource: BindingResource::Buffer(BufferBinding {
            buffer: materials,
            offset: 0,
            size: None,
        }),
    };
    let mut entries = [first; TEXTURES + 2];
    let rest = textures
        .iter()
        .map(|&(binding, view)| BindGroupEntry {
            binding,
            resource: BindingResource::TextureView(view),
        })
        .chain([BindGroupEntry {
            binding: 2,
            resource: BindingResource::Sampler(sampler),
        }]);
    for (entry, of) in entries.iter_mut().skip(1).zip(rest) {
        *entry = of;
    }
    let entries = entries
        .get(..textures.len().saturating_add(2))
        .unwrap_or_default();
    let desc = BindGroupDescriptor {
        label: Some("3d materials"),
        entries,
    };
    Ok(device.create_bind_group(layout, &desc)?)
}

/// Counts a change of the holes of the material in `slot`.
fn renew(holes: &mut u64, of: &mut Vec<u64>, slot: u32) -> Result<(), RenderError> {
    let at = slot as usize;
    if of.len() <= at {
        let missing = at.saturating_add(1).saturating_sub(of.len());
        of.try_reserve(missing)
            .map_err(|_| RenderError::out_of_memory(missing.saturating_mul(8)))?;
        of.resize(at.saturating_add(1), 0);
    }
    *holes = holes.wrapping_add(1);
    if let Some(of) = of.get_mut(at) {
        *of = *holes;
    }
    Ok(())
}

/// The bytes of `MaterialData` in `pragma::materials`, with the slot of the parameters of a type, and
/// with the bits of the maps where the shader reads them.
pub(crate) fn material_bytes(
    desc: &MaterialDesc,
    parameters: Option<u32>,
    maps: bool,
) -> [u8; MATERIAL_SIZE as usize] {
    let mut bytes = [0u8; MATERIAL_SIZE as usize];
    let mut w = ByteWriter::new(&mut bytes);
    w.f32s(&desc.base_color.to_array());
    let [r, g, b, a] = desc.emissive.to_array();
    w.f32s(&[r, g, b]);
    w.u32(if maps { map_bits(desc) } else { a.to_bits() });
    // A quarter of it, in what is left of the word (`alpha_cutoff` in `materials.slang`).
    let cutoff = match desc.alpha {
        // Nothing for a NaN.
        AlphaMode::Mask { cutoff } if cutoff > 0.0 => cutoff.min(1.0) * 0.25,
        _ => 0.0,
    };
    w.f32s(&[
        desc.metallic,
        desc.roughness,
        match (desc.unlit, Cut::of(desc)) {
            // Who asks for a cutoff finds none, and who asks for unlit ones finds them (`pattern_shadow`).
            (false, Cut::Blend { shadow: true, .. }) => -2.0,
            (true, Cut::Blend { shadow: true, .. }) => 3.0,
            (true, _) => 1.0 + cutoff,
            (false, _) => cutoff,
        },
    ]);
    w.u32(parameters.unwrap_or(0));
    bytes
}
