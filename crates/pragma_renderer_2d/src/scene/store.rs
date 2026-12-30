//! The sprites, and their order (DECISIONS.md #148, #151).
//!
//! Work is done for what changed: a sprite is worked out when it did, and moves within the order only
//! when its key is no longer between those of its neighbours.

use std::collections::HashMap;

use pragma_math::{DVec3, Vec3};
use pragma_renderer_core::{
    Cell, IdTable, Places, PrepareContext, RenderError, ResidentBuffer, ResidentPart,
    SpatialFrameId, TextureId,
};

use super::kinds::{DETAILS, Extra, Family, Kind, More};
use super::maps::MapState;
use super::oom;
use super::record::{Bounds, RECORD, Shape, TURNS, is_lit, key};
use crate::{
    Drawable, Layer, LayerDesc, Sprite, SpriteBlend, SpriteId, SpriteOrder, SpriteTransform, Tile,
    TileRegion,
};

/// No place in the order.
const NOWHERE: u32 = u32::MAX;
/// Changed sprites from which on they are worked out in ranges of slots, and on the pool.
const SOME: usize = 64;
const MANY: usize = 2048;
/// The most tasks for that, and the fewest slots of one.
const PARTS: usize = 64;
const PART: usize = 256;
/// More changed ones that stop light than this are not looked at one by one.
const FEW_CASTERS: usize = 256;
/// The first turn of the sprites of one frame: after all others.
const FRAME_TURNS: u64 = 1 << 47;

/// What draws a sprite, apart from its data: neighbours that share it go into one draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Look {
    pub(super) texture: Option<TextureId>,
    pub(super) mix: Mix,
    pub(super) family: Family,
    /// The number of a tile map, whose tiles are bound for its draw; 0 for all else.
    pub(super) map: u32,
    /// For its normals, and for what it shines of itself.
    pub(super) maps: [Option<TextureId>; 2],
}

/// The blend states there are: alpha and additive share one (DECISIONS.md #147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Mix {
    Over,
    Multiply,
    Opaque,
}

impl Look {
    fn of(entry: &Entry) -> Self {
        let sprite = &entry.sprite;
        Self {
            family: entry.family,
            map: match entry.family {
                Family::Tiles => entry.extra,
                _ => 0,
            },
            texture: sprite.texture,
            maps: if is_lit(sprite) {
                [sprite.normal_map, sprite.emission_map]
            } else {
                [None; 2]
            },
            mix: match sprite.blend {
                SpriteBlend::Alpha | SpriteBlend::Additive => Mix::Over,
                SpriteBlend::Multiply => Mix::Multiply,
                SpriteBlend::Opaque => Mix::Opaque,
            },
        }
    }
}

#[derive(Debug)]
struct Entry {
    sprite: Sprite,
    turn: u64,
    /// What else it is than a sprite, and where that is in `extras`.
    family: Family,
    extra: u32,
    cell: Option<Cell>,
    /// The object it holds an index of, and that.
    object: (u64, u32),
    /// Whether it waits in `dirty`.
    dirty: bool,
    /// Set when all of it is worked out but its place in the order: whether its bounds are others.
    risen: Option<bool>,
}

/// A place in the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Item {
    pub(super) key: u128,
    pub(super) slot: u32,
    /// The index of its look.
    pub(super) look: u32,
}

/// The sprites of a layer: `from..to` of the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    pub(super) layer: Layer,
    pub(super) from: usize,
    pub(super) to: usize,
}

#[derive(Debug)]
pub(super) struct Store {
    /// By slot; the slots are those of `records`.
    entries: Vec<Option<Entry>>,
    free: Vec<u32>,
    /// Those that went before `update` ever saw them. Their slots are taken again at once: while the scene is
    /// quarantined there is no `update`.
    unborn: Vec<u32>,
    ids: IdTable<SpriteId, u32>,
    /// The slots for sprites of one frame, in their order, and how many are in use.
    frame: Vec<u32>,
    drawn: usize,
    turns: u64,
    dirty: Vec<u32>,
    layers: Vec<(Layer, LayerDesc)>,
    looks: Vec<(Look, u32)>,
    free_looks: Vec<u32>,
    look_of: HashMap<Look, u32>,
    pub(super) records: ResidentBuffer,
    /// What kinds other than sprites have on top of a record.
    pub(super) details: ResidentBuffer,
    extras: Vec<Option<Extra>>,
    free_extras: Vec<u32>,
    /// Those that nothing has any more, still on the device.
    gone: Vec<Extra>,
    gone_maps: Vec<MapState>,
    /// The tile maps among them.
    maps: Vec<u32>,
    /// By cell index: how many sprites hold it.
    cells: Vec<u32>,
    /// By slot.
    pub(super) bounds: Vec<Bounds>,
    /// By slot: where it is in `order`.
    places: Vec<u32>,
    pub(super) order: Vec<Item>,
    next: Vec<Item>,
    added: Vec<Item>,
    removed: bool,
    pub(super) spans: Vec<Span>,
    /// Counts changes of anything but the bounds of sprites that stay in their cells.
    pub(super) revision: u64,
    /// Counts the frames in which only that changed, and the sprites of the last one.
    pub(super) moves: u64,
    pub(super) moved: Vec<u32>,
    /// Whether there are so many that `moved` has not all.
    pub(super) moved_many: bool,
    /// The counters of the spatial frames that were looked at.
    frames: (u64, u64),
    /// Sprites that a limit left out, and the counter of vacancies then.
    waiting: Vec<u32>,
    vacancies: u64,
    /// Whether a sprite has ever stopped light.
    pub(super) may_cast: bool,
    /// Counts the frames in which something changed about one that does.
    pub(super) casts: u64,
    /// Those of the last one, before and after; all of them unless there are too many.
    pub(super) cast_moves: Vec<(u32, Bounds)>,
    pub(super) cast_many: bool,
    /// Counts changes of which views see a layer.
    pub(super) layers_revision: u64,
}

impl Store {
    pub(super) fn new() -> Result<Self, RenderError> {
        Ok(Self {
            entries: Vec::new(),
            free: Vec::new(),
            unborn: Vec::new(),
            ids: IdTable::new(),
            frame: Vec::new(),
            drawn: 0,
            turns: 0,
            dirty: Vec::new(),
            layers: Vec::new(),
            looks: Vec::new(),
            free_looks: Vec::new(),
            look_of: HashMap::new(),
            records: ResidentBuffer::new("sprites", RECORD)?,
            details: ResidentBuffer::new("sprite details", DETAILS)?,
            extras: Vec::new(),
            free_extras: Vec::new(),
            gone: Vec::new(),
            gone_maps: Vec::new(),
            maps: Vec::new(),
            cells: Vec::new(),
            bounds: Vec::new(),
            places: Vec::new(),
            order: Vec::new(),
            next: Vec::new(),
            added: Vec::new(),
            removed: false,
            spans: Vec::new(),
            revision: 0,
            moves: 0,
            moved: Vec::new(),
            moved_many: false,
            frames: (0, 0),
            waiting: Vec::new(),
            vacancies: 0,
            may_cast: false,
            casts: 0,
            cast_moves: Vec::new(),
            cast_many: false,
            layers_revision: 0,
        })
    }

    /// Room for a sprite.
    fn add(&mut self, drawable: Drawable, turn: u64) -> Result<u32, RenderError> {
        let (sprite, kind) = Kind::of(drawable)?;
        self.may_cast |= sprite.casts_shadow;
        let (family, extra) = match kind {
            None => (Family::Sprite, 0),
            Some(kind) => (kind.family, self.add_extra(kind)?),
        };
        let entry = Entry {
            sprite,
            turn,
            family,
            extra,
            cell: None,
            object: (0, 0),
            dirty: false,
            risen: None,
        };
        // It still waits in `dirty`.
        if let Some(slot) = self.unborn.pop() {
            let place = self.entries.get_mut(slot as usize);
            let entry = Entry {
                dirty: true,
                ..entry
            };
            if let Some(old) = place.and_then(|place| place.replace(entry)) {
                self.drop_extra(old.family, old.extra);
            }
            return Ok(slot);
        }
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                let slot = u32::try_from(self.entries.len())
                    .map_err(|_| RenderError::out_of_memory(64))?;
                let slots = self.entries.len().saturating_add(1);
                self.entries.try_reserve(1).map_err(oom)?;
                self.bounds.try_reserve(1).map_err(oom)?;
                self.places.try_reserve(1).map_err(oom)?;
                // Neither ever has more than there are slots.
                self.free
                    .try_reserve(slots.saturating_sub(self.free.len()))
                    .map_err(oom)?;
                self.unborn
                    .try_reserve(slots.saturating_sub(self.unborn.len()))
                    .map_err(oom)?;
                self.dirty
                    .try_reserve(slots.saturating_sub(self.dirty.len()))
                    .map_err(oom)?;
                self.entries.push(None);
                self.bounds.push(Bounds::default());
                self.places.push(NOWHERE);
                slot
            }
        };
        if let Some(place) = self.entries.get_mut(slot as usize) {
            *place = Some(entry);
        }
        self.touch(slot);
        Ok(slot)
    }

    fn add_extra(&mut self, kind: Kind) -> Result<u32, RenderError> {
        let index = match self.free_extras.pop() {
            Some(index) => index,
            None => {
                let index = u32::try_from(self.extras.len())
                    .map_err(|_| RenderError::out_of_memory(DETAILS as usize))?;
                self.extras.try_reserve(1).map_err(oom)?;
                let all = self.extras.len().saturating_add(1);
                self.free_extras
                    .try_reserve(all.saturating_sub(self.free_extras.len()))
                    .map_err(oom)?;
                self.extras.push(None);
                index
            }
        };
        if matches!(kind.more, More::Map(_)) {
            self.maps.try_reserve(1).map_err(oom)?;
            self.maps.push(index);
        }
        if let Some(place) = self.extras.get_mut(index as usize) {
            *place = Some(Extra::new(kind));
        }
        Ok(index)
    }

    /// Takes an extra out; the device has it until `update`.
    fn drop_extra(&mut self, family: Family, index: u32) {
        if family == Family::Sprite {
            return;
        }
        if family == Family::Tiles {
            self.maps.retain(|map| *map != index);
        }
        let place = self.extras.get_mut(index as usize);
        if let Some(extra) = place.and_then(Option::take) {
            if extra.on_device() {
                self.gone.push(extra);
            }
            self.free_extras.push(index);
        }
    }

    /// What is drawn for a sprite that is another kind.
    pub(super) fn extra(&self, slot: u32) -> Option<&Extra> {
        let entry = self.entries.get(slot as usize)?.as_ref()?;
        if entry.family == Family::Sprite {
            return None;
        }
        self.extras.get(entry.extra as usize)?.as_ref()
    }

    /// The tile map with this number: [`Look::map`].
    pub(super) fn map(&self, index: u32) -> Option<&MapState> {
        match &self.extras.get(index as usize)?.as_ref()?.kind.more {
            More::Map(map) => Some(map),
            _ => None,
        }
    }

    /// Changes tiles: `None` when there is no such map, `Some(false)` when they do not fit.
    pub(super) fn set_tiles(
        &mut self,
        id: SpriteId,
        region: TileRegion,
        tiles: &[Tile],
    ) -> Option<bool> {
        let slot = *self.ids.get(id)?;
        let entry = self.entries.get(slot as usize)?.as_ref()?;
        let index = entry.extra as usize;
        if entry.family != Family::Tiles {
            return None;
        }
        let extra = self.extras.get_mut(index)?.as_mut()?;
        let More::Map(map) = &mut extra.kind.more else {
            return None;
        };
        let Some(parts) = map.set(region, tiles) else {
            return Some(false);
        };
        extra.changed = true;
        extra.relist |= parts;
        self.touch(slot);
        Some(true)
    }

    fn touch(&mut self, slot: u32) {
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize)
            && !entry.dirty
        {
            entry.dirty = true;
            self.dirty.push(slot);
        }
    }

    /// Adds or replaces a sprite: `false` when it is one that was removed.
    pub(super) fn set(&mut self, id: SpriteId, drawable: Drawable) -> Result<bool, RenderError> {
        if let Some(&slot) = self.ids.get(id) {
            return self.replace(slot, drawable).map(|()| true);
        }
        if !self.ids.admits(id) {
            return Ok(false);
        }
        let turn = self.turns;
        let slot = self.add(drawable, turn)?;
        self.turns = turn.saturating_add(1);
        if let Err(error) = self.ids.insert(id, slot) {
            self.hide(slot);
            return Err(error);
        }
        Ok(true)
    }

    fn replace(&mut self, slot: u32, drawable: Drawable) -> Result<(), RenderError> {
        let (sprite, kind) = Kind::of(drawable)?;
        let Some(Some(entry)) = self.entries.get_mut(slot as usize) else {
            return Ok(());
        };
        let mut changed = entry.sprite != sprite;
        self.may_cast |= sprite.casts_shadow;
        entry.sprite = sprite;
        let family = kind.as_ref().map_or(Family::Sprite, |kind| kind.family);
        let (before, index) = (entry.family, entry.extra);
        if family != before {
            let extra = match kind {
                None => 0,
                Some(kind) => self.add_extra(kind)?,
            };
            if let Some(Some(entry)) = self.entries.get_mut(slot as usize) {
                (entry.family, entry.extra) = (family, extra);
            }
            self.gone.try_reserve(1).map_err(oom)?;
            self.drop_extra(before, index);
            changed = true;
        } else if let Some(kind) = kind
            && let Some(Some(extra)) = self.extras.get_mut(index as usize)
            && extra.kind != kind
        {
            self.gone_maps.try_reserve(1).map_err(oom)?;
            extra.replace(&mut self.gone_maps, kind);
            changed = true;
        }
        if changed {
            self.touch(slot);
        }
        Ok(())
    }

    /// `false` when there is no such sprite.
    pub(super) fn set_transform(&mut self, id: SpriteId, transform: SpriteTransform) -> bool {
        let Some(&slot) = self.ids.get(id) else {
            return false;
        };
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize)
            && entry.sprite.transform != transform
        {
            entry.sprite.transform = transform;
            self.touch(slot);
        }
        true
    }

    /// `false` when there is no such sprite.
    pub(super) fn remove(&mut self, id: SpriteId) -> bool {
        let Some(slot) = self.ids.remove(id) else {
            return false;
        };
        self.hide(slot);
        true
    }

    /// How many slots there are, how many wait to be looked at, and what waits to be given back.
    #[cfg(test)]
    pub(super) fn waiting(&self) -> (usize, usize, usize) {
        (self.entries.len(), self.dirty.len(), self.gone.len())
    }

    /// Leaves a sprite out until its slot is given back in `update`.
    fn hide(&mut self, slot: u32) {
        let placed = self
            .places
            .get(slot as usize)
            .is_some_and(|at| *at != NOWHERE);
        let mut unborn = false;
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize) {
            entry.turn = u64::MAX;
            unborn = entry.dirty && !placed && entry.cell.is_none() && entry.object.1 == 0;
        }
        if unborn {
            self.unborn.push(slot);
        }
        self.touch(slot);
    }

    /// The sprites of one frame begin.
    pub(super) fn begin_frame(&mut self) {
        self.drawn = 0;
    }

    /// Adds a sprite of this frame. One that is as in the last frame costs a comparison.
    pub(super) fn draw(&mut self, drawable: Drawable) -> Result<(), RenderError> {
        if let Some(&slot) = self.frame.get(self.drawn) {
            self.replace(slot, drawable)?;
        } else {
            self.frame.try_reserve(1).map_err(oom)?;
            let turn = FRAME_TURNS.saturating_add(self.drawn as u64).min(TURNS);
            let slot = self.add(drawable, turn)?;
            self.frame.push(slot);
        }
        self.drawn = self.drawn.saturating_add(1);
        Ok(())
    }

    /// They end: what the last frame had more is gone.
    pub(super) fn end_frame(&mut self) {
        while self.frame.len() > self.drawn {
            if let Some(slot) = self.frame.pop() {
                self.hide(slot);
            }
        }
    }

    pub(super) fn layer(&self, layer: Layer) -> LayerDesc {
        self.layers
            .binary_search_by_key(&layer, |&(layer, _)| layer)
            .ok()
            .and_then(|at| self.layers.get(at))
            .map_or_else(LayerDesc::default, |&(_, desc)| desc)
    }

    /// Whether a layer wants the light of the 3D scene.
    pub(super) fn wants_scene_lights(&self) -> bool {
        self.layers.iter().any(|(_, desc)| desc.scene_lights)
    }

    pub(super) fn set_layer(&mut self, layer: Layer, desc: LayerDesc) -> Result<(), RenderError> {
        let old = self.layer(layer);
        if old == desc {
            return Ok(());
        }
        match self
            .layers
            .binary_search_by_key(&layer, |&(layer, _)| layer)
        {
            Ok(at) => {
                if let Some(entry) = self.layers.get_mut(at) {
                    entry.1 = desc;
                }
            }
            Err(at) => {
                self.layers.try_reserve(1).map_err(oom)?;
                self.layers.insert(at, (layer, desc));
            }
        }
        self.revision = self.revision.wrapping_add(1);
        if old.layers != desc.layers
            || old.space != desc.space
            || old.has_light() != desc.has_light()
        {
            self.layers_revision = self.layers_revision.wrapping_add(1);
        }
        if old.order != desc.order {
            self.touch_all(|entry| entry.sprite.layer == layer);
        }
        Ok(())
    }

    fn touch_all(&mut self, which: impl Fn(&Entry) -> bool) {
        for (slot, entry) in (0u32..).zip(&mut self.entries) {
            if let Some(entry) = entry
                && !entry.dirty
                && which(entry)
            {
                entry.dirty = true;
                self.dirty.push(slot);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn sprite(&self, slot: u32) -> Option<&Sprite> {
        Some(&self.entries.get(slot as usize)?.as_ref()?.sprite)
    }

    pub(super) fn family(&self, slot: u32) -> Family {
        let entry = self.entries.get(slot as usize).and_then(Option::as_ref);
        entry.map_or(Family::Sprite, |entry| entry.family)
    }

    pub(super) fn layer_of(&self, slot: u32) -> Option<Layer> {
        let entry = self.entries.get(slot as usize)?.as_ref()?;
        Some(entry.sprite.layer)
    }

    /// How many sprites are in each cell, by its index.
    pub(super) fn cells(&self) -> &[u32] {
        &self.cells
    }

    /// A sprite's lower left corner, relative to its cell, and its sides: as the shader has them.
    pub(super) fn corner(&self, slot: u32) -> Option<[Vec3; 3]> {
        let (words, _) = self.records.get(slot)?.as_chunks::<4>();
        let read = |at: usize| words.get(at).map(|word| f32::from_le_bytes(*word));
        let right = Vec3::new(read(4)?, read(5)?, 0.0);
        let up = Vec3::new(read(6)?, read(7)?, 0.0);
        let pivot = Vec3::new(read(0)?, read(1)?, read(2)?);
        Some([pivot - right * read(12)? - up * read(13)?, right, up])
    }

    pub(super) fn look(&self, index: u32) -> Option<Look> {
        self.looks.get(index as usize).map(|&(look, _)| look)
    }

    /// What there are now.
    pub(super) fn looks(&self) -> impl Iterator<Item = Look> + '_ {
        let looks = self.looks.iter().filter(|(_, users)| *users > 0);
        looks.map(|&(look, _)| look)
    }

    /// The index of a look, with one user more.
    fn hold_look(&mut self, look: Look) -> Result<u32, RenderError> {
        if let Some(&index) = self.look_of.get(&look) {
            if let Some((_, users)) = self.looks.get_mut(index as usize) {
                *users = users.saturating_add(1);
            }
            return Ok(index);
        }
        self.look_of.try_reserve(1).map_err(oom)?;
        let index = match self.free_looks.pop() {
            Some(index) => index,
            None => {
                let index =
                    u32::try_from(self.looks.len()).map_err(|_| RenderError::out_of_memory(64))?;
                self.looks.try_reserve(1).map_err(oom)?;
                let looks = self.looks.len().saturating_add(1);
                self.free_looks
                    .try_reserve(looks.saturating_sub(self.free_looks.len()))
                    .map_err(oom)?;
                self.looks.push((look, 0));
                index
            }
        };
        if let Some(entry) = self.looks.get_mut(index as usize) {
            *entry = (look, 1);
        }
        self.look_of.insert(look, index);
        Ok(index)
    }

    fn release_look(&mut self, index: u32) {
        if let Some((look, users)) = self.looks.get_mut(index as usize) {
            *users = users.saturating_sub(1);
            if *users == 0 {
                self.look_of.remove(look);
                self.free_looks.push(index);
            }
        }
    }

    /// Works out what changed.
    pub(super) fn update(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        for extra in self.gone.drain(..) {
            extra.release(&mut self.details, cx.device());
        }
        for map in self.gone_maps.drain(..) {
            map.release(cx.device());
        }
        self.follow_frames(cx);
        if cx.vacancies() != self.vacancies {
            self.vacancies = cx.vacancies();
            for slot in std::mem::take(&mut self.waiting) {
                self.touch(slot);
            }
        }
        self.moved.clear();
        self.moved_many = false;
        self.unborn.clear();
        if self.dirty.is_empty() {
            return Ok(());
        }
        self.note_casters();
        let revision = self.revision;
        // Slots of a part, and a bit for each part that has something left to do.
        let (mut size, mut left) = (usize::MAX, u64::MAX);
        // What is far apart is found faster one by one.
        if self.dirty.len() >= SOME && self.dirty.len().saturating_mul(4) >= self.entries.len() {
            (size, left) = self.refresh_many(cx)?;
        }
        let mut failed: Option<(u32, RenderError)> = None;
        let mut dirty = std::mem::take(&mut self.dirty);
        for &slot in &dirty {
            let part = (slot as usize).checked_div(size).unwrap_or(0);
            if left & 1u64.wrapping_shl(part as u32) == 0 {
                continue;
            }
            if let Err(error) = self.refresh(cx, slot) {
                if error.is_out_of_memory() || error.is_device_lost() {
                    // What is left stays to be done, and this one.
                    if let Some(Some(entry)) = self.entries.get_mut(slot as usize) {
                        entry.dirty = true;
                    }
                    self.dirty = dirty;
                    for entry in self.entries.iter_mut().flatten() {
                        // They may change before that.
                        entry.risen = None;
                    }
                    return Err(error);
                }
                if matches!(error, RenderError::LimitExceeded { .. })
                    && self.waiting.try_reserve(1).is_ok()
                {
                    self.waiting.push(slot);
                }
                let count = failed.as_ref().map_or(0, |(count, _)| *count);
                failed = Some((count.saturating_add(1), error));
                self.take_out(slot);
            }
        }
        dirty.clear();
        self.dirty = dirty;
        if let Some((count, error)) = failed {
            cx.skipped("sprites", count, error);
        }
        self.merge(cx)?;
        if self.revision == revision {
            self.moves = self.moves.wrapping_add(1);
        }
        Ok(())
    }

    /// Finds out whether what is about to be worked out stops light, or did.
    fn note_casters(&mut self) {
        if !self.may_cast {
            return;
        }
        let mut any = false;
        for &slot in &self.dirty {
            let entry = self.entries.get(slot as usize).and_then(Option::as_ref);
            let now = entry.is_some_and(|entry| entry.sprite.casts_shadow);
            let before = self.bounds.get(slot as usize).copied().unwrap_or_default();
            if !now && !before.casts {
                continue;
            }
            if !any {
                // What is there belongs to the last count of `casts`, also when nothing of it changes now.
                any = true;
                self.cast_moves.clear();
                self.cast_many = false;
            }
            // Without memory for it, all of it is looked at again.
            if self.cast_moves.len() >= FEW_CASTERS || self.cast_moves.try_reserve(1).is_err() {
                self.cast_many = true;
                break;
            }
            self.cast_moves.push((slot, before));
        }
        self.casts = self.casts.wrapping_add(u64::from(any));
    }

    /// Shows the tiles of this time and brings those that changed to the device.
    pub(super) fn sync_maps(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        for map in &self.maps {
            if let Some(Some(extra)) = self.extras.get_mut(*map as usize)
                && let More::Map(map) = &mut extra.kind.more
            {
                map.sync(cx)?;
            }
        }
        Ok(())
    }

    /// Looks at the sprites whose frames came, went or moved.
    fn follow_frames(&mut self, cx: &PrepareContext<'_>) {
        let now = (cx.frames_revision(), cx.poses_revision());
        if now == self.frames {
            return;
        }
        if now.0 != self.frames.0 {
            let changed: Option<std::collections::HashSet<SpatialFrameId>> = cx
                .frames_changed(self.frames.0)
                .map(|frames| frames.iter().copied().collect());
            self.touch_all(|entry| {
                entry
                    .sprite
                    .frame
                    .is_some_and(|frame| changed.as_ref().is_none_or(|all| all.contains(&frame)))
            });
        }
        // The height in the world changes the order.
        let mut by_height = self.layers.iter();
        if by_height.any(|(_, desc)| desc.order == SpriteOrder::Y) {
            let layers = std::mem::take(&mut self.layers);
            self.touch_all(|entry| {
                let sprite = &entry.sprite;
                sprite.frame.is_some()
                    && layers
                        .binary_search_by_key(&sprite.layer, |&(layer, _)| layer)
                        .ok()
                        .and_then(|at| layers.get(at))
                        .is_some_and(|(_, desc)| desc.order == SpriteOrder::Y)
            });
            self.layers = layers;
        }
        self.frames = now;
    }

    fn refresh(&mut self, cx: &mut PrepareContext<'_>, slot: u32) -> Result<(), RenderError> {
        let Some(place) = self.entries.get_mut(slot as usize) else {
            return Ok(());
        };
        let Some(entry) = place else {
            return Ok(());
        };
        if !entry.dirty {
            // Done on the pool.
            return Ok(());
        }
        entry.dirty = false;
        if let Some(moved) = entry.risen.take() {
            let (sprite, turn, look) = (entry.sprite, entry.turn, Look::of(entry));
            let height = height(&sprite, self.layer(sprite.layer).order, cx.places());
            let key = key(sprite.layer, height, turn);
            return self.put(slot, key, look, (moved, true));
        }
        if entry.turn == u64::MAX {
            let gone = place.take();
            self.free.push(slot);
            self.take_out(slot);
            if let Some(entry) = gone {
                self.gone.try_reserve(1).map_err(oom)?;
                self.drop_extra(entry.family, entry.extra);
                if let Some(cell) = entry.cell {
                    count_cell(&mut self.cells, Some(cell.index()), None)?;
                    cx.leave_cell(cell);
                }
                if entry.object.1 != 0 {
                    cx.release_object_index(entry.object.1);
                }
            }
            return Ok(());
        }
        let sprite = entry.sprite;
        let turn = entry.turn;
        let transform = &sprite.transform;
        let at = DVec3::new(transform.position.x, transform.position.y, transform.z);
        if !sprite.visible {
            self.take_out(slot);
            return Ok(());
        }
        let before = entry.cell.as_ref().map(Cell::index);
        let centre = cx.enter_cell(&mut entry.cell, sprite.frame, at)?;
        let cell = entry.cell.as_ref().map_or(0, Cell::index);
        count_cell(&mut self.cells, before, Some(cell))?;
        if entry.object.0 != sprite.object {
            if entry.object.1 != 0 {
                cx.release_object_index(entry.object.1);
            }
            let index = match sprite.object {
                0 => 0,
                object => cx.hold_object_index(object),
            };
            entry.object = (sprite.object, index);
        }
        let object = entry.object.1;
        let look = Look::of(entry);
        let Some(shape) = Shape::of(&sprite, centre)? else {
            self.take_out(slot);
            return Ok(());
        };
        let mut detail = 0;
        if look.family != Family::Sprite
            && let Some(Some(extra)) = self.extras.get_mut(entry.extra as usize)
        {
            if extra.changed {
                extra.sync(cx, &mut self.details, slot)?;
            }
            if std::mem::take(&mut extra.relist) {
                self.revision = self.revision.wrapping_add(1);
            }
            detail = extra.detail();
        }
        if self.records.len() <= slot as usize {
            let limits = *cx.device().limits();
            while self.records.len() <= slot as usize {
                self.records.insert(&[], &limits)?;
            }
        }
        let record = shape.record(&sprite, object, detail);
        self.records.write(slot, 0, &record);

        let height = height(&sprite, self.layer(sprite.layer).order, cx.places());
        let bounds = shape.bounds(&sprite, cell);
        let moved = self.bounds.get_mut(slot as usize).is_some_and(|old| {
            let moved = *old != bounds;
            *old = bounds;
            moved
        });
        let same_cell = before == Some(cell);
        self.put(
            slot,
            key(sprite.layer, height, turn),
            look,
            (moved, same_cell),
        )
    }

    /// Works out, on the pool if there are many, the sprites that are where and what they were but for their transform,
    /// size and color. The others stay to be done, one after the other: whatever gives an order to what
    /// happens is left to that.
    fn refresh_many(&mut self, cx: &PrepareContext<'_>) -> Result<(usize, u64), RenderError> {
        let size = self.entries.len().div_ceil(PARTS).max(PART);
        let (layers, order) = (&self.layers, &self.order);
        let shared = Shared {
            spatial: cx.places(),
            layers,
            order,
            looks: &self.looks,
            extras: &self.extras,
        };
        // On the stack: no memory is taken in a frame.
        let mut parts: [Option<Part<'_>>; PARTS] = [const { None }; PARTS];
        let entries = self.entries.chunks_mut(size);
        let bounds = self.bounds.chunks_mut(size);
        let of_part = entries.zip(bounds).zip(self.places.chunks(size));
        for (part, ((entries, bounds), places)) in parts.iter_mut().zip(of_part) {
            *part = Some(Part {
                entries,
                bounds,
                places,
                records: None,
                moved: false,
                left: true,
            });
        }
        // Fewer when sprites are new.
        for (part, records) in parts.iter_mut().zip(self.records.parts(size)) {
            if let Some(part) = part {
                part.records = Some(records);
            }
        }
        let grain = if self.dirty.len() < MANY { PARTS } else { 1 };
        super::in_chunks(cx.pool(), &mut parts, grain, |_, parts| {
            for part in parts.iter_mut().flatten() {
                part.refresh(&shared);
            }
        })?;
        self.moved_many = parts.iter().flatten().any(|part| part.moved);
        let left = parts.iter().rev().fold(0u64, |bits, part| {
            bits << 1 | u64::from(part.as_ref().is_some_and(|part| part.left))
        });
        Ok((size, left))
    }

    /// Puts a sprite where it belongs in the order.
    fn put(
        &mut self,
        slot: u32,
        key: u128,
        look: Look,
        (moved, same_cell): (bool, bool),
    ) -> Result<(), RenderError> {
        let at = self.places.get(slot as usize).copied().unwrap_or(NOWHERE) as usize;
        let current = self.order.get(at).copied();
        let same_look = current.is_some_and(|item| {
            self.looks
                .get(item.look as usize)
                .is_some_and(|&(now, _)| now == look)
        });
        if let Some(item) = current
            && same_look
        {
            let above = at.checked_sub(1).and_then(|at| self.order.get(at));
            let below = self.order.get(at.saturating_add(1));
            let stays = item.key == key
                || (above.is_none_or(|other| other.key < key)
                    && below.is_none_or(|other| key < other.key)
                    // A span is a layer.
                    && super::record::layer_of(item.key) == super::record::layer_of(key));
            if stays {
                if let Some(item) = self.order.get_mut(at) {
                    item.key = key;
                }
                if !same_cell {
                    self.revision = self.revision.wrapping_add(1);
                } else if moved {
                    self.moved.try_reserve(1).map_err(oom)?;
                    self.moved.push(slot);
                }
                return Ok(());
            }
        }
        self.added.try_reserve(1).map_err(oom)?;
        // Held first, so that a look that stays keeps its index.
        let look = self.hold_look(look)?;
        self.take_out(slot);
        self.added.push(Item { key, slot, look });
        Ok(())
    }

    fn take_out(&mut self, slot: u32) {
        let Some(place) = self.places.get_mut(slot as usize) else {
            return;
        };
        let at = std::mem::replace(place, NOWHERE);
        let look = self.order.get_mut(at as usize).map(|item| {
            // Its key stays: the others are still in order.
            item.slot = NOWHERE;
            item.look
        });
        if let Some(look) = look {
            self.removed = true;
            self.release_look(look);
        }
    }

    /// Makes one order of what stayed and what came.
    fn merge(&mut self, cx: &PrepareContext<'_>) -> Result<(), RenderError> {
        if !self.removed && self.added.is_empty() {
            return Ok(());
        }
        sort(cx, &mut self.added, &mut self.next)?;
        self.next.clear();
        let most = self.order.len().saturating_add(self.added.len());
        self.next.try_reserve(most).map_err(oom)?;
        let mut new = self.added.iter().copied().peekable();
        for item in self.order.iter().filter(|item| item.slot != NOWHERE) {
            while let Some(first) = new.next_if(|new| new.key < item.key) {
                self.next.push(first);
            }
            self.next.push(*item);
        }
        self.next.extend(new);
        std::mem::swap(&mut self.order, &mut self.next);
        self.added.clear();
        self.removed = false;
        for (at, item) in (0u32..).zip(&self.order) {
            if let Some(place) = self.places.get_mut(item.slot as usize) {
                *place = at;
            }
        }
        self.spans.clear();
        let mut from = 0;
        while let Some(first) = self.order.get(from) {
            let layer = super::record::layer_of(first.key);
            let rest = self.order.get(from..).unwrap_or_default();
            let to = from.saturating_add(
                rest.partition_point(|item| super::record::layer_of(item.key) == layer),
            );
            self.spans.try_reserve(1).map_err(oom)?;
            self.spans.push(Span { layer, from, to });
            from = to;
        }
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }
}

/// What the tasks of [`Store::refresh_many`] read.
struct Shared<'a> {
    spatial: Places<'a>,
    layers: &'a [(Layer, LayerDesc)],
    order: &'a [Item],
    looks: &'a [(Look, u32)],
    extras: &'a [Option<Extra>],
}

/// The slots of one of them.
struct Part<'a> {
    entries: &'a mut [Option<Entry>],
    bounds: &'a mut [Bounds],
    places: &'a [u32],
    records: Option<ResidentPart<'a>>,
    moved: bool,
    /// Whether something is still to be done.
    left: bool,
}

impl Part<'_> {
    fn refresh(&mut self, shared: &Shared<'_>) {
        let Some(records) = &mut self.records else {
            return;
        };
        let mut left = 0usize;
        let slots = self.entries.iter_mut().zip(self.bounds.iter_mut());
        for (at, ((entry, bounds), place)) in slots.zip(self.places).enumerate() {
            let Some(entry) = entry.as_mut().filter(|entry| entry.dirty) else {
                continue;
            };
            // Until it is done.
            left = left.saturating_add(1);
            let sprite = &entry.sprite;
            let Some(cell) = &entry.cell else {
                continue;
            };
            let Some(item) = shared.order.get(*place as usize) else {
                continue;
            };
            let look = shared.looks.get(item.look as usize);
            if entry.turn == u64::MAX
                || entry.object.0 != sprite.object
                || look.is_none_or(|&(look, _)| look != Look::of(entry))
            {
                continue;
            }
            let mut detail = 0;
            if entry.family != Family::Sprite {
                match shared.extras.get(entry.extra as usize) {
                    Some(Some(extra)) if !extra.changed => detail = extra.detail(),
                    _ => continue,
                }
            }
            let transform = &sprite.transform;
            let position = DVec3::new(transform.position.x, transform.position.y, transform.z);
            let Some(centre) = shared.spatial.stays(cell, sprite.frame, position) else {
                continue;
            };
            // What is wrong, empty or hidden goes the long way.
            let Ok(Some(shape)) = Shape::of(sprite, centre) else {
                continue;
            };
            if !records.write(at, &shape.record(sprite, entry.object.1, detail)) {
                continue;
            }
            let now = shape.bounds(sprite, cell.index());
            let moved = *bounds != now;
            *bounds = now;
            let order = shared
                .layers
                .binary_search_by_key(&sprite.layer, |&(layer, _)| layer)
                .ok()
                .and_then(|at| shared.layers.get(at))
                .map_or_else(SpriteOrder::default, |(_, desc)| desc.order);
            let height = height(sprite, order, shared.spatial);
            if item.key == key(sprite.layer, height, entry.turn) {
                entry.dirty = false;
                self.moved |= moved;
                left = left.saturating_sub(1);
            } else {
                entry.risen = Some(moved);
            }
        }
        self.left = left > 0;
    }
}

/// What the order within a layer goes by.
fn height(sprite: &Sprite, order: SpriteOrder, spatial: Places<'_>) -> f64 {
    let at = &sprite.transform;
    match order {
        SpriteOrder::Z => at.z,
        SpriteOrder::Y => {
            let point = DVec3::new(
                at.position.x + f64::from(sprite.sort_point.x),
                at.position.y + f64::from(sprite.sort_point.y),
                at.z,
            );
            -match sprite.frame {
                None => point.y,
                frame => spatial
                    .frame_pose(frame)
                    .map_or(point.y, |pose| pose.transform_point3(point).y),
            }
        }
    }
}

/// Moves one sprite from a cell to another.
fn count_cell(cells: &mut Vec<u32>, from: Option<u32>, to: Option<u32>) -> Result<(), RenderError> {
    if from == to {
        return Ok(());
    }
    if let Some(to) = to {
        let at = to as usize;
        if cells.len() <= at {
            let more = at.saturating_add(1).saturating_sub(cells.len());
            cells.try_reserve(more).map_err(oom)?;
            cells.resize(at.saturating_add(1), 0);
        }
        if let Some(users) = cells.get_mut(at) {
            *users = users.saturating_add(1);
        }
    }
    if let Some(users) = from.and_then(|from| cells.get_mut(from as usize)) {
        *users = users.saturating_sub(1);
    }
    Ok(())
}

/// Sorts by key, on the pool when there are many. All keys are different, so there is one result.
fn sort(
    cx: &PrepareContext<'_>,
    items: &mut Vec<Item>,
    other: &mut Vec<Item>,
) -> Result<(), RenderError> {
    const CHUNK: usize = 8192;
    let by_key = |item: &Item| item.key;
    if items.len() <= CHUNK || items.is_sorted_by_key(by_key) {
        items.sort_unstable_by_key(by_key);
        return Ok(());
    }
    super::in_chunks(cx.pool(), items, CHUNK, |_, chunk| {
        chunk.sort_unstable_by_key(by_key);
    })?;
    let mut size = CHUNK;
    while size < items.len() {
        other.clear();
        other.try_reserve(items.len()).map_err(oom)?;
        other.extend_from_slice(items);
        let from: &[Item] = items;
        let pair = size.saturating_mul(2);
        super::in_chunks(cx.pool(), other, pair, |at, out| {
            let end = at.saturating_add(out.len());
            let middle = at.saturating_add(size).min(end);
            let mut left = from.get(at..middle).unwrap_or_default().iter().peekable();
            let mut right = from.get(middle..end).unwrap_or_default().iter().peekable();
            for place in out {
                let next = match (left.peek(), right.peek()) {
                    (Some(a), Some(b)) if a.key < b.key => left.next(),
                    (_, Some(_)) => right.next(),
                    _ => left.next(),
                };
                if let Some(next) = next {
                    *place = *next;
                }
            }
        })?;
        std::mem::swap(items, other);
        size = pair;
    }
    Ok(())
}
