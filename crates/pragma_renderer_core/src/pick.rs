//! Object ids and asynchronous picking (DECISIONS.md #36, #57).

use std::collections::HashMap;
use std::num::NonZeroU64;

use pragma_rhi::{PendingReadback, TextureFormat};

use crate::RenderTarget;

/// The format of the object-id target ([`SceneObjectIds`](crate::SceneObjectIds)): one `u32`
/// object index per pixel, 0 where nothing was drawn.
pub const OBJECT_ID_FORMAT: TextureFormat = TextureFormat::R32Uint;

/// Frames an object table is kept for picks still in flight; a pick older than this resolves
/// to no object.
const TABLE_HISTORY: usize = 16;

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

/// The frame's object table: dense indices (from 1) for the stable `u64` object ids features
/// draw into the object-id target, and the tables of recent frames for picks in flight.
#[derive(Debug, Default)]
pub(crate) struct ObjectTable {
    /// Index − 1 → object id, this frame.
    objects: Vec<u64>,
    lookup: HashMap<u64, u32>,
    /// The renderer frame counter of `objects`.
    frame: u64,
    /// Recent frames' tables (renderer frame counter, objects), newest last; their vectors are
    /// reused.
    history: Vec<(u64, Vec<u64>)>,
}

impl ObjectTable {
    /// Starts frame `frame`: the previous table goes to the history.
    pub(crate) fn begin_frame(&mut self, frame: u64) {
        let mut recycled = if self.history.len() >= TABLE_HISTORY && !self.history.is_empty() {
            self.history.remove(0).1
        } else {
            Vec::new()
        };
        recycled.clear();
        let previous = std::mem::replace(&mut self.objects, recycled);
        if !previous.is_empty() && self.history.try_reserve(1).is_ok() {
            self.history.push((self.frame, previous));
        }
        self.lookup.clear();
        self.frame = frame;
    }

    /// The index of `object` this frame, registering it; 0 for object 0 (nothing) or when
    /// the table cannot grow.
    pub(crate) fn index(&mut self, object: u64) -> u32 {
        if object == 0 {
            return 0;
        }
        if let Some(&index) = self.lookup.get(&object) {
            return index;
        }
        let Some(index) = u32::try_from(self.objects.len())
            .ok()
            .and_then(|len| len.checked_add(1))
        else {
            return 0;
        };
        if self.objects.try_reserve(1).is_err() || self.lookup.try_reserve(1).is_err() {
            return 0;
        }
        self.objects.push(object);
        self.lookup.insert(object, index);
        index
    }

    /// The objects registered this frame.
    pub(crate) fn len(&self) -> usize {
        self.objects.len()
    }

    /// The object of `index` in renderer frame `frame`.
    pub(crate) fn resolve(&self, frame: u64, index: u32) -> Option<NonZeroU64> {
        let slot = usize::try_from(index.checked_sub(1)?).ok()?;
        let objects = if frame == self.frame {
            &self.objects
        } else {
            &self.history.iter().find(|(f, _)| *f == frame)?.1
        };
        objects.get(slot).copied().and_then(NonZeroU64::new)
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

/// A pick whose texel is being read back.
#[derive(Debug)]
pub(crate) struct InFlightPick {
    pub(crate) pick: QueuedPick,
    /// The input frame and the renderer frame counter it was read in.
    pub(crate) frame: u64,
    pub(crate) counter: u64,
    pub(crate) readback: PendingReadback,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_are_dense_and_resolve_across_frames() {
        let mut table = ObjectTable::default();
        table.begin_frame(1);
        assert_eq!(table.index(0), 0);
        assert_eq!(table.index(42), 1);
        assert_eq!(table.index(7), 2);
        assert_eq!(table.index(42), 1);
        assert_eq!(table.len(), 2);
        table.begin_frame(2);
        assert_eq!(table.index(7), 1);
        assert_eq!(table.resolve(1, 1).map(NonZeroU64::get), Some(42));
        assert_eq!(table.resolve(2, 1).map(NonZeroU64::get), Some(7));
        assert_eq!(table.resolve(1, 0), None);
        assert_eq!(table.resolve(1, 3), None);
        for frame in 3..40 {
            table.begin_frame(frame);
            let _ = table.index(frame);
        }
        assert_eq!(table.resolve(1, 1), None, "expired");
        assert!(table.history.len() <= TABLE_HISTORY);
    }
}
