//! Device-independent generational ids, reserved when a command is recorded.

use std::any::TypeId;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

/// The bits of every renderer id: a slot index and the slot's generation.
///
/// Ids are the renderer's own (DECISIONS.md #14): they are not `pragma_rhi` handles, so they stay
/// valid while the GPU objects behind them change (replacement in place, device recovery).
///
/// ```
/// use pragma_renderer_core::RawId;
///
/// let id = RawId::new(7, 2);
/// assert_eq!(RawId::from_bits(id.to_bits()), id);
/// assert_eq!((id.index(), id.generation()), (7, 2));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RawId {
    index: u32,
    generation: u32,
}

impl RawId {
    /// An id that never names a live object: what [`IdSpace`] hands out once an id kind has
    /// used up its `u32` index range. Commands that name it are ignored with a warning.
    pub const INVALID: Self = Self {
        index: u32::MAX,
        generation: u32::MAX,
    };

    /// An id from its parts.
    #[must_use]
    pub const fn new(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// The slot index.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// How many times the slot was reused before this id.
    #[must_use]
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// The id as one `u64` (generation in the high half), e.g. for hashing or storage.
    #[must_use]
    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }

    /// The inverse of [`to_bits`](Self::to_bits).
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            index: (bits & 0xffff_ffff) as u32,
            generation: (bits >> 32) as u32,
        }
    }
}

/// A typed renderer id. Implemented by every id type of the renderer and of its features
/// ([`MeshId`], [`TextureId`], [`MaterialId`], [`SurfaceId`], the 3D scene's ids, …), usually
/// through [`define_id!`](crate::define_id).
pub trait ObjectId: Copy + Eq + std::hash::Hash + fmt::Debug + Send + Sync + 'static {
    /// The kind's name in diagnostics (`"mesh"`, `"camera"`).
    const KIND: &'static str;
    /// The id from its raw bits.
    fn from_raw(raw: RawId) -> Self;
    /// The raw bits.
    fn raw(self) -> RawId;
}

/// Defines a typed id: a `Copy` newtype over [`RawId`] implementing [`ObjectId`].
///
/// ```
/// use pragma_renderer_core::{define_id, IdSpace, ObjectId};
///
/// define_id!(
///     /// A terrain tile of a third-party feature.
///     TileId,
///     "tile"
/// );
///
/// let ids = IdSpace::new();
/// let a: TileId = ids.reserve();
/// let b: TileId = ids.reserve();
/// assert_ne!(a, b);
/// assert_eq!(TileId::KIND, "tile");
/// ```
#[macro_export]
macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name($crate::RawId);

        impl $crate::ObjectId for $name {
            const KIND: &'static str = $kind;
            fn from_raw(raw: $crate::RawId) -> Self {
                Self(raw)
            }
            fn raw(self) -> $crate::RawId {
                self.0
            }
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}({}v{})", stringify!($name), self.0.index(), self.0.generation())
            }
        }
    };
}

define_id!(
    /// A mesh added with [`SceneCommands::add_mesh`](crate::SceneCommands::add_mesh).
    MeshId,
    "mesh"
);
define_id!(
    /// A texture added with [`SceneCommands::add_texture`](crate::SceneCommands::add_texture).
    TextureId,
    "texture"
);
define_id!(
    /// A material added with [`SceneCommands::add_material`](crate::SceneCommands::add_material).
    MaterialId,
    "material"
);
define_id!(
    /// A window surface added with [`Renderer::add_surface`](crate::Renderer::add_surface).
    SurfaceId,
    "surface"
);

/// One kind's allocator: fresh indices and released slots with their next generation.
#[derive(Debug, Default)]
struct Allocator {
    next: u32,
    free: Vec<RawId>,
}

impl Allocator {
    fn reserve(&mut self) -> RawId {
        if let Some(id) = self.free.pop() {
            return id;
        }
        if self.next == u32::MAX {
            return RawId::INVALID;
        }
        let id = RawId::new(self.next, 0);
        self.next = self.next.saturating_add(1);
        id
    }

    fn release(&mut self, id: RawId) {
        // A slot whose generation is exhausted is retired for good rather than reused.
        if let Some(generation) = id.generation.checked_add(1)
            && generation != u32::MAX
            && id.index < self.next
            && self.free.try_reserve(1).is_ok()
        {
            self.free.push(RawId::new(id.index, generation));
        }
    }
}

/// The id space of one renderer: reserves ids of every kind from any thread.
///
/// Cloning is cheap and shares the space (an `Arc`), so a loader thread or the simulation can
/// hold one and fill [`SceneCommands`](crate::SceneCommands) while the render thread draws:
/// an id is valid the moment it is reserved (DECISIONS.md #11, #30). Slots are released only
/// when the render thread applies a removal, so an id is never reused while commands may still
/// name it.
///
/// ```
/// use pragma_renderer_core::{IdSpace, MeshId, ObjectId};
///
/// let ids = IdSpace::new();
/// let loader = ids.clone();
/// let mesh: MeshId = std::thread::spawn(move || loader.reserve()).join().unwrap();
/// assert_eq!(mesh.raw().index(), 0);
/// let next: MeshId = ids.reserve();
/// assert_eq!(next.raw().index(), 1);
/// assert!(ids.same_space(&ids.clone()));
/// ```
#[derive(Clone, Default)]
pub struct IdSpace {
    inner: Arc<Mutex<HashMap<TypeId, Allocator>>>,
}

impl fmt::Debug for IdSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdSpace").finish_non_exhaustive()
    }
}

impl IdSpace {
    /// A new, empty space.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserves a fresh id of kind `I`. Never fails: once a kind's `u32` range is used up it
    /// returns ids over [`RawId::INVALID`], which the renderer ignores with a warning.
    #[must_use]
    pub fn reserve<I: ObjectId>(&self) -> I {
        let mut map = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let raw = if map.try_reserve(1).is_ok() {
            map.entry(TypeId::of::<I>()).or_default().reserve()
        } else {
            RawId::INVALID
        };
        I::from_raw(raw)
    }

    /// Releases `id` for reuse with the next generation. The renderer calls this when it
    /// applies a removal; features call it for their own object kinds.
    pub fn release<I: ObjectId>(&self, id: I) {
        let raw = id.raw();
        if raw == RawId::INVALID {
            return;
        }
        let mut map = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(allocator) = map.get_mut(&TypeId::of::<I>()) {
            allocator.release(raw);
        }
    }

    /// Whether `other` is a clone of this space.
    #[must_use]
    pub fn same_space(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

/// Objects by id: a slot per index, checked by generation. The renderer's tables of meshes,
/// textures and materials, and features' scene tables, are built on it.
///
/// ```
/// use pragma_renderer_core::{IdSpace, IdTable, MeshId};
///
/// let ids = IdSpace::new();
/// let mut table = IdTable::new();
/// let a: MeshId = ids.reserve();
/// table.insert(a, "cube").unwrap();
/// assert_eq!(table.get(a), Some(&"cube"));
/// assert_eq!(table.remove(a), Some("cube"));
/// ids.release(a);
/// let b: MeshId = ids.reserve(); // the same slot, the next generation
/// assert_eq!(table.get(a), None);
/// assert_eq!(table.get(b), None);
/// // A late change of `a` neither brings it back nor touches `b`.
/// assert!(!table.admits(a) && table.insert(a, "late").is_err());
/// assert!(table.admits(b));
/// ```
#[derive(Debug, Clone)]
pub struct IdTable<I, T> {
    slots: Vec<Slot<T>>,
    len: usize,
    _id: std::marker::PhantomData<fn() -> I>,
}

/// A place of a table.
#[derive(Debug, Clone)]
enum Slot<T> {
    /// The first generation that may come here: later than that of what was removed.
    Free(u32),
    Live(RawId, T),
}

impl<I, T> Default for IdTable<I, T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
            _id: std::marker::PhantomData,
        }
    }
}

impl<I: ObjectId, T> IdTable<I, T> {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of live objects.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the table is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether [`insert`](Self::insert) takes `id`: it is no id of an object that was [removed](Self::remove), nor
    /// older than the one that has its place now, and not [`RawId::INVALID`]. What a feature does with a
    /// command that creates or replaces an object: if not, the command is late, and counts as a
    /// [stale id](crate::ExtractContext::stale_ids).
    #[must_use]
    pub fn admits(&self, id: I) -> bool {
        let raw = id.raw();
        raw != RawId::INVALID
            && match self.slots.get(raw.index() as usize) {
                Some(Slot::Free(least)) => raw.generation() >= *least,
                Some(Slot::Live(live, _)) => raw.generation() >= live.generation(),
                None => true,
            }
    }

    /// Inserts or replaces the object of `id`; returns the replaced value of the same id.
    ///
    /// # Errors
    ///
    /// [`RenderError::OutOfMemory`](crate::RenderError::OutOfMemory) when the table cannot
    /// grow, [`RenderError::InvalidId`](crate::RenderError::InvalidId) for an id that the table does not
    /// [admit](Self::admits): it stays as it was.
    pub fn insert(&mut self, id: I, value: T) -> Result<Option<T>, crate::RenderError> {
        let raw = id.raw();
        if !self.admits(id) {
            return Err(crate::RenderError::InvalidId { kind: I::KIND });
        }
        let index = raw.index() as usize;
        if index >= self.slots.len() {
            let grow = index.saturating_add(1).saturating_sub(self.slots.len());
            self.slots
                .try_reserve(grow)
                .map_err(|_| crate::RenderError::out_of_memory(grow))?;
            let slots = index.saturating_add(1);
            self.slots.resize_with(slots, || Slot::Free(0));
        }
        let slot = self
            .slots
            .get_mut(index)
            .ok_or(crate::RenderError::InvalidId { kind: I::KIND })?;
        match std::mem::replace(slot, Slot::Live(raw, value)) {
            Slot::Live(old, value) if old == raw => Ok(Some(value)),
            Slot::Live(..) => Ok(None),
            Slot::Free(_) => {
                self.len = self.len.saturating_add(1);
                Ok(None)
            }
        }
    }

    /// The object of `id`, if it is live with this generation.
    #[must_use]
    pub fn get(&self, id: I) -> Option<&T> {
        let raw = id.raw();
        match self.slots.get(raw.index() as usize) {
            Some(Slot::Live(live, value)) if *live == raw => Some(value),
            _ => None,
        }
    }

    /// The object of `id`, mutably.
    pub fn get_mut(&mut self, id: I) -> Option<&mut T> {
        let raw = id.raw();
        match self.slots.get_mut(raw.index() as usize) {
            Some(Slot::Live(live, value)) if *live == raw => Some(value),
            _ => None,
        }
    }

    /// Whether `id` is live.
    #[must_use]
    pub fn contains(&self, id: I) -> bool {
        self.get(id).is_some()
    }

    /// Removes the object of `id` for good: the table takes this id no more.
    pub fn remove(&mut self, id: I) -> Option<T> {
        self.vacate(id, id.raw().generation().saturating_add(1))
    }

    /// Takes out what the table has for `id`, which may come back: for a table of something that an object has now and
    /// then, and not of the objects themselves.
    pub fn take(&mut self, id: I) -> Option<T> {
        self.vacate(id, id.raw().generation())
    }

    fn vacate(&mut self, id: I, least: u32) -> Option<T> {
        let slot = self.slots.get_mut(id.raw().index() as usize)?;
        if !matches!(slot, Slot::Live(live, _) if *live == id.raw()) {
            return None;
        }
        self.len = self.len.saturating_sub(1);
        match std::mem::replace(slot, Slot::Free(least)) {
            Slot::Live(_, value) => Some(value),
            Slot::Free(_) => None,
        }
    }

    /// The live objects in slot (index) order: deterministic, independent of insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (I, &T)> {
        self.slots.iter().filter_map(|slot| match slot {
            Slot::Live(raw, value) => Some((I::from_raw(*raw), value)),
            Slot::Free(_) => None,
        })
    }

    /// The live objects in slot order, mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (I, &mut T)> {
        self.slots.iter_mut().filter_map(|slot| match slot {
            Slot::Live(raw, value) => Some((I::from_raw(*raw), value)),
            Slot::Free(_) => None,
        })
    }
}
