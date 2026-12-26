//! Object ids and asynchronous picking (DECISIONS.md #36, #57).

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU64;

use pragma_rhi::{PendingReadback, TextureFormat};
use smallvec::SmallVec;

use crate::RenderTarget;

/// The format of the object-id target ([`SceneObjectIds`](crate::SceneObjectIds)): one `u32`
/// object index per pixel, 0 where nothing was drawn.
pub const OBJECT_ID_FORMAT: TextureFormat = TextureFormat::R32Uint;

/// Frames an object index is kept for picks still in flight; a pick older than this resolves
/// to no object.
const TABLE_HISTORY: u64 = 16;

/// A pick asked with [`Renderer::pick`](crate::Renderer::pick); its [`PickResult`] carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PickRequest(pub u64);

/// The answer to a [`PickRequest`], delivered in a later frame's
/// [`FrameReport::picks`](crate::FrameReport::picks) without stalling the pipeline.
///
/// `object` is the stable `u64` the scene gave the object under the pixel (for the 3D scene,
/// `MeshInstance::object` of `pragma_renderer_3d`), `None` where nothing pickable was drawn,
/// outside every view, or when the target did not render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct PickResult {
    /// The request.
    pub request: PickRequest,
    /// The target picked in.
    pub target: RenderTarget,
    /// The pixel picked, in target pixels (origin top-left).
    pub position: (u32, u32),
    /// The object under the pixel.
    pub object: Option<NonZeroU64>,
    /// The frame (its [`FrameInput::frame`](crate::FrameInput::frame)) whose image was read.
    pub frame: u64,
}

#[derive(Debug, Clone, Copy)]
struct ObjectEntry {
    object: u64,
    /// Resident objects that hold the index.
    users: u32,
    /// The last renderer frame that may have drawn it.
    seen: u64,
    /// Whether it waits in `leaving`.
    leaving: bool,
}

/// The object table: indices (from 1) for the stable `u64` object ids that features draw into the
/// object-id target. An object keeps its index as long as something resident holds it; without
/// a holder the index is free again when no pick can still ask for it.
#[derive(Debug, Default)]
pub(crate) struct ObjectTable {
    /// By index − 1.
    entries: Vec<ObjectEntry>,
    lookup: HashMap<u64, u32>,
    free: Vec<u32>,
    /// Indices without a holder and the frame since when, oldest first.
    leaving: VecDeque<(u64, u32)>,
    /// The renderer frame counter.
    frame: u64,
}

impl ObjectTable {
    /// Starts frame `frame` and frees the indices that no pick in flight can name.
    pub(crate) fn begin_frame(&mut self, frame: u64) {
        self.frame = frame;
        while let Some(&(since, index)) = self.leaving.front() {
            if since.saturating_add(TABLE_HISTORY) >= frame {
                break;
            }
            self.leaving.pop_front();
            let Some(entry) = self.entry(index) else {
                continue;
            };
            entry.leaving = false;
            if entry.users > 0 {
                continue;
            }
            let (object, seen) = (entry.object, entry.seen);
            if seen.saturating_add(TABLE_HISTORY) >= frame {
                self.leave(index);
            } else {
                entry.object = 0;
                self.lookup.remove(&object);
                self.free.push(index);
            }
        }
    }

    fn entry(&mut self, index: u32) -> Option<&mut ObjectEntry> {
        self.entries
            .get_mut(usize::try_from(index.checked_sub(1)?).ok()?)
    }

    fn leave(&mut self, index: u32) {
        let Some(entry) = self.entry(index) else {
            return;
        };
        if !std::mem::replace(&mut entry.leaving, true) {
            let seen = entry.seen;
            // Reserved when the entry was made: each is in the queue at most once.
            self.leaving.push_back((seen, index));
        }
    }

    /// The index of `object` for this frame; 0 for object 0 (nothing) or when the table cannot
    /// grow.
    pub(crate) fn index(&mut self, object: u64) -> u32 {
        let index = self.find(object);
        let frame = self.frame;
        if let Some(entry) = self.entry(index) {
            entry.seen = frame;
            if entry.users == 0 {
                self.leave(index);
            }
        }
        index
    }

    /// The index of `object` until [`release`](Self::release); 0 as in [`index`](Self::index).
    pub(crate) fn hold(&mut self, object: u64) -> u32 {
        let index = self.find(object);
        if let Some(entry) = self.entry(index) {
            entry.users = entry.users.saturating_add(1);
        }
        index
    }

    /// Ends one [`hold`](Self::hold).
    pub(crate) fn release(&mut self, index: u32) {
        let frame = self.frame;
        if let Some(entry) = self.entry(index)
            && entry.users > 0
        {
            entry.users = entry.users.saturating_sub(1);
            entry.seen = frame;
            if entry.users == 0 {
                self.leave(index);
            }
        }
    }

    fn find(&mut self, object: u64) -> u32 {
        if object == 0 {
            return 0;
        }
        if let Some(&index) = self.lookup.get(&object) {
            return index;
        }
        if self.lookup.try_reserve(1).is_err() {
            return 0;
        }
        let index = match self.free.pop() {
            Some(index) => index,
            None => {
                let entries = self.entries.len().saturating_add(1);
                let Ok(index) = u32::try_from(entries) else {
                    return 0;
                };
                let free = entries.saturating_sub(self.free.len());
                let leaving = entries.saturating_sub(self.leaving.len());
                if self.entries.try_reserve(1).is_err()
                    || self.free.try_reserve(free).is_err()
                    || self.leaving.try_reserve(leaving).is_err()
                {
                    return 0;
                }
                self.entries.push(ObjectEntry {
                    object: 0,
                    users: 0,
                    seen: 0,
                    leaving: false,
                });
                index
            }
        };
        let frame = self.frame;
        if let Some(entry) = self.entry(index) {
            entry.object = object;
            entry.seen = frame;
        }
        self.lookup.insert(object, index);
        index
    }

    /// The highest index so far.
    pub(crate) const fn len(&self) -> usize {
        self.entries.len()
    }

    /// The object that `index` named in renderer frame `frame`.
    pub(crate) fn resolve(&self, frame: u64, index: u32) -> Option<NonZeroU64> {
        if frame.saturating_add(TABLE_HISTORY) < self.frame {
            return None;
        }
        let slot = usize::try_from(index.checked_sub(1)?).ok()?;
        NonZeroU64::new(self.entries.get(slot)?.object)
    }
}

/// A pick waiting for its frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct QueuedPick {
    pub(crate) request: PickRequest,
    pub(crate) target: RenderTarget,
    pub(crate) x: u32,
    pub(crate) y: u32,
}

/// A pick and its texel in the readback.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InFlightTexel {
    pub(crate) pick: QueuedPick,
    /// Its [`Part`] of a pick that asks several views.
    pub(crate) part: Option<u32>,
    pub(crate) texel: u32,
}

/// A pick that asks several views: those over the scene and the one below them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Joined {
    pub(crate) pick: QueuedPick,
    /// Reads that are not back yet.
    pub(crate) left: u32,
    /// The answer of the uppermost view so far that has one, by its place from the top.
    pub(crate) best: Option<(u32, NonZeroU64)>,
    /// One of them could not start: all are asked again.
    pub(crate) again: bool,
}

/// What became of one read of a pick.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PickRead {
    /// What the view shows there.
    Found(Option<NonZeroU64>),
    /// It has to wait for a later frame.
    Later,
}

/// Picks whose texels are being read back together.
#[derive(Debug)]
pub(crate) struct InFlightPicks {
    pub(crate) picks: SmallVec<[InFlightTexel; 1]>,
    /// The input frame and the renderer frame counter they were read in.
    pub(crate) frame: u64,
    pub(crate) counter: u64,
    pub(crate) readback: PendingReadback,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_stays_while_held_and_while_a_pick_may_ask() {
        let mut table = ObjectTable::default();
        table.begin_frame(1);
        assert_eq!(table.index(0), 0);
        assert_eq!(table.hold(42), 1);
        assert_eq!(table.hold(42), 1);
        assert_eq!((table.index(7), table.index(42), table.index(7)), (2, 1, 2));
        assert_eq!(table.len(), 2);
        table.begin_frame(2);
        // Another object does not take the index of one that was drawn a frame ago.
        assert_eq!(table.index(8), 3);
        assert_eq!(table.resolve(1, 2).map(NonZeroU64::get), Some(7));
        assert_eq!(table.resolve(1, 0), None);
        assert_eq!(table.resolve(1, 9), None);
        table.release(1);
        for frame in 3..40 {
            table.begin_frame(frame);
            let _ = table.index(8);
        }
        assert_eq!(table.resolve(39, 1).map(NonZeroU64::get), Some(42), "held");
        assert_eq!(table.resolve(39, 3).map(NonZeroU64::get), Some(8), "drawn");
        assert_eq!(table.resolve(1, 1), None, "expired");
        assert_eq!(table.index(9), 2, "free again");
        table.release(1);
        table.begin_frame(39 + TABLE_HISTORY);
        assert_eq!(table.resolve(39, 1).map(NonZeroU64::get), Some(42));
        table.begin_frame(40 + TABLE_HISTORY);
        assert_eq!(table.resolve(40, 1), None, "gone");
        assert!((1..=3).contains(&table.index(10)));
        assert_eq!(table.len(), 3);
    }
}
