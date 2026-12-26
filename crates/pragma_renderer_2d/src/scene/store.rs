//! The sprites, and their order (DECISIONS.md #148, #151).
//!
//! Work is done for what changed: a sprite is worked out when it did, and moves within the order only
//! when its key is no longer between those of its neighbours.

use std::collections::HashMap;

use pragma_math::{DVec3, Vec3};
use pragma_renderer_core::{
    Cell, IdTable, PrepareContext, RenderError, ResidentBuffer, SpatialFrameId, TextureId,
};

use super::oom;
use super::record::{Bounds, RECORD, Shape, TURNS, key};
use crate::{Layer, LayerDesc, Sprite, SpriteBlend, SpriteId, SpriteOrder, SpriteTransform};

/// No place in the order.
const NOWHERE: u32 = u32::MAX;
/// The first turn of the sprites of one frame: after all others.
const FRAME_TURNS: u64 = 1 << 47;

/// What draws a sprite, apart from its data: neighbours that share it go into one draw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Look {
    pub(super) texture: Option<TextureId>,
    pub(super) mix: Mix,
}

/// The blend states there are: alpha and additive share one (DECISIONS.md #147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Mix {
    Over,
    Multiply,
    Opaque,
}

impl Look {
    fn of(sprite: &Sprite) -> Self {
        Self {
            texture: sprite.texture,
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
    cell: Option<Cell>,
    /// The object it holds an index of, and that.
    object: (u64, u32),
    /// Whether it waits in `dirty`.
    dirty: bool,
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
    /// The counters of the spatial frames that were looked at.
    frames: (u64, u64),
    /// Sprites that a limit left out, and the counter of vacancies then.
    waiting: Vec<u32>,
    vacancies: u64,
}

impl Store {
    pub(super) fn new() -> Result<Self, RenderError> {
        Ok(Self {
            entries: Vec::new(),
            free: Vec::new(),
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
            frames: (0, 0),
            waiting: Vec::new(),
            vacancies: 0,
        })
    }

    /// Room for a sprite.
    fn add(&mut self, sprite: Sprite, turn: u64) -> Result<u32, RenderError> {
        let entry = Entry {
            sprite,
            turn,
            cell: None,
            object: (0, 0),
            dirty: false,
        };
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

    fn touch(&mut self, slot: u32) {
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize)
            && !entry.dirty
        {
            entry.dirty = true;
            self.dirty.push(slot);
        }
    }

    pub(super) fn set(&mut self, id: SpriteId, sprite: Sprite) -> Result<(), RenderError> {
        if let Some(&slot) = self.ids.get(id) {
            self.replace(slot, sprite);
            return Ok(());
        }
        let turn = self.turns;
        let slot = self.add(sprite, turn)?;
        self.turns = turn.saturating_add(1);
        self.ids.insert(id, slot)?;
        Ok(())
    }

    fn replace(&mut self, slot: u32, sprite: Sprite) {
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize)
            && entry.sprite != sprite
        {
            entry.sprite = sprite;
            self.touch(slot);
        }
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

    /// Leaves a sprite out until its slot is given back in `update`.
    fn hide(&mut self, slot: u32) {
        if let Some(Some(entry)) = self.entries.get_mut(slot as usize) {
            entry.turn = u64::MAX;
        }
        self.touch(slot);
    }

    /// The sprites of one frame begin.
    pub(super) fn begin_frame(&mut self) {
        self.drawn = 0;
    }

    /// Adds a sprite of this frame. One that is as in the last frame costs a comparison.
    pub(super) fn draw(&mut self, sprite: Sprite) -> Result<(), RenderError> {
        if let Some(&slot) = self.frame.get(self.drawn) {
            self.replace(slot, sprite);
        } else {
            self.frame.try_reserve(1).map_err(oom)?;
            let turn = FRAME_TURNS.saturating_add(self.drawn as u64).min(TURNS);
            let slot = self.add(sprite, turn)?;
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
        if old.order != desc.order {
            self.touch_all(|sprite| sprite.layer == layer);
        }
        Ok(())
    }

    fn touch_all(&mut self, which: impl Fn(&Sprite) -> bool) {
        for (slot, entry) in (0u32..).zip(&mut self.entries) {
            if let Some(entry) = entry
                && !entry.dirty
                && which(&entry.sprite)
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
        self.follow_frames(cx);
        if cx.vacancies() != self.vacancies {
            self.vacancies = cx.vacancies();
            for slot in std::mem::take(&mut self.waiting) {
                self.touch(slot);
            }
        }
        self.moved.clear();
        if self.dirty.is_empty() {
            return Ok(());
        }
        let revision = self.revision;
        let mut failed: Option<(u32, RenderError)> = None;
        let mut dirty = std::mem::take(&mut self.dirty);
        for &slot in &dirty {
            if let Err(error) = self.refresh(cx, slot) {
                if matches!(error, RenderError::OutOfMemory { .. }) {
                    // What is left stays to be done.
                    self.dirty = dirty;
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
            self.touch_all(|sprite| {
                sprite
                    .frame
                    .is_some_and(|frame| changed.as_ref().is_none_or(|all| all.contains(&frame)))
            });
        }
        // The height in the world changes the order.
        let mut by_height = self.layers.iter();
        if by_height.any(|(_, desc)| desc.order == SpriteOrder::Y) {
            let layers = std::mem::take(&mut self.layers);
            self.touch_all(|sprite| {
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
        entry.dirty = false;
        if entry.turn == u64::MAX {
            let gone = place.take();
            self.free.push(slot);
            self.take_out(slot);
            if let Some(entry) = gone {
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
        let Some(shape) = Shape::of(&sprite, centre)? else {
            self.take_out(slot);
            return Ok(());
        };
        if self.records.len() <= slot as usize {
            let limits = *cx.device().limits();
            while self.records.len() <= slot as usize {
                self.records.insert(&[], &limits)?;
            }
        }
        self.records.write(slot, 0, &shape.record(&sprite, object));

        let height = match self.layer(sprite.layer).order {
            SpriteOrder::Z => transform.z,
            SpriteOrder::Y => {
                let point = DVec3::new(
                    at.x + f64::from(sprite.sort_point.x),
                    at.y + f64::from(sprite.sort_point.y),
                    at.z,
                );
                -match sprite.frame {
                    None => point.y,
                    frame => cx
                        .frame_pose(frame)
                        .map_or(point.y, |pose| pose.transform_point3(point).y),
                }
            }
        };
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
            Look::of(&sprite),
            (moved, same_cell),
        )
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
