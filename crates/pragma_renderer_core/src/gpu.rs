//! GPU data: the bind group convention, the per-frame ring, the frame table.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::num::NonZeroU64;

use pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, Device, Limits, ShaderStages,
};

use crate::{RenderError, VIEW_UNIFORM_SIZE};

/// The bind group indices of the convention every built-in and custom shader follows
/// (DECISIONS.md #17): frame and view, pass / feature, material, draw.
pub mod group {
    /// Group 0: the frame and view uniform (`pragma::view`), owned by the renderer.
    pub const VIEW: u32 = 0;
    /// Group 1: the pass's or feature's data (lights, scene parameters).
    pub const PASS: u32 = 1;
    /// Group 2: the material.
    pub const MATERIAL: u32 = 2;
    /// Group 3: the draw's list of objects or its own data, the resident objects and the frame's
    /// tables; owned by the renderer.
    pub const DRAW: u32 = 3;
}

/// The size of the window that group 3 binds at a dynamic offset: the most per-draw data one
/// draw can read (instance transforms of one instanced draw, for example).
pub const DRAW_WINDOW: u64 = 64 * 1024;

/// The size of a resident object's slot ([`PrepareContext::objects`](crate::PrepareContext::objects)).
pub const OBJECT_SIZE: u32 = 128;

/// The layouts of the renderer-owned groups of the convention, for features' pipeline layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BindLayouts {
    /// Group 0: binding 0, the `pragma::view` uniform with a dynamic offset.
    pub view: BindGroupLayout,
    /// Group 3, read-only storage (DECISIONS.md #74): binding 0, the ring with a dynamic offset;
    /// 1, the resident objects; 2, the ring from its start.
    pub draw: BindGroupLayout,
    /// Group 3 without the resident objects, for shaders that have none and need the two storage buffers
    /// that a stage has left then (DECISIONS.md #156): binding 0, the ring with a dynamic offset; 2, the
    /// ring from its start. Its group is
    /// [`PassContext::draw_data_bind_group`](crate::PassContext::draw_data_bind_group).
    pub draw_data: BindGroupLayout,
}

impl BindLayouts {
    pub(crate) fn new(device: &mut Device) -> Result<Self, RenderError> {
        let view = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pragma view (group 0)"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(VIEW_UNIFORM_SIZE),
                },
            }],
        })?;
        let storage = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX | ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: binding == 0,
                min_binding_size: None,
            },
        };
        let draw = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pragma draw (group 3)"),
            entries: &[0, 1, 2].map(storage),
        })?;
        let draw_data = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("pragma draw data (group 3)"),
            entries: &[0, 2].map(storage),
        })?;
        Ok(Self {
            view,
            draw,
            draw_data,
        })
    }
}

/// A range of the per-frame ring: its byte offset, which is also the dynamic offset to bind
/// it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RingAlloc {
    /// The byte offset in the ring's buffer.
    pub offset: u32,
    /// The size in bytes.
    pub size: u32,
}

impl RingAlloc {
    /// The offset as a `u64`, for `set_vertex_buffer`.
    #[must_use]
    pub const fn offset_u64(self) -> u64 {
        self.offset as u64
    }

    /// The size as a `u64`.
    #[must_use]
    pub const fn size_u64(self) -> u64 {
        self.size as u64
    }
}

/// What a ring allocation is for; it decides the alignment and the room kept behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RingUse {
    /// Read through group 3 at a dynamic offset ([`DRAW_WINDOW`] bytes are bound from there).
    Draw,
    /// Read through [`PassContext::instance_bind_group`](crate::PassContext::instance_bind_group),
    /// which binds the ring from its start: shaders index it by the offset, a draw's instances by
    /// its first instance. The device's `max_storage_buffer_binding_size` ends it.
    Table,
    /// A uniform bound by a dynamic offset.
    Uniform,
    /// Vertex data.
    Vertex,
    /// Index data (`u32` or `u16` indices bound with `set_index_buffer`).
    Index,
}

/// The per-frame ring (architecture §9): one buffer per frame in flight, bump-allocated by the
/// features in `prepare`, written to the GPU once per frame and bound with dynamic offsets. It
/// grows (with a warning) when a frame needs more, never dropping data; its memory is reused
/// every frame.
#[derive(Debug)]
pub struct Ring {
    bytes: Vec<u8>,
    alignment: u32,
    /// The end of the furthest bound window (draw data needs [`DRAW_WINDOW`] behind it).
    bound_end: u64,
    limit: u64,
    /// The most that one storage binding reaches.
    table_limit: u64,
}

impl Ring {
    pub(crate) fn new(alignment: u32, limits: &Limits) -> Self {
        Self {
            bytes: Vec::new(),
            // At least the largest element of a table, so that every offset is an index.
            alignment: alignment.max(128),
            bound_end: 0,
            limit: limits.max_buffer_size,
            table_limit: limits.max_storage_buffer_binding_size,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.bytes.clear();
        self.bound_end = 0;
    }

    /// The bytes written this frame.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) const fn required(&self) -> u64 {
        self.bound_end
    }

    /// The offset alignment of every allocation (the device's larger
    /// `min_*_buffer_offset_alignment`).
    #[must_use]
    pub const fn alignment(&self) -> u32 {
        self.alignment
    }

    /// Allocates `size` zeroed bytes for `usage` and returns them to fill.
    ///
    /// # Errors
    ///
    /// [`RenderError::OutOfMemory`] when the ring cannot grow (host memory, or beyond the
    /// device's `max_buffer_size`); [`RenderError::Invalid`] for draw data larger than
    /// [`DRAW_WINDOW`]; [`RenderError::LimitExceeded`] for a table beyond the reach of a storage
    /// binding. The ring stays as it was.
    pub fn alloc(
        &mut self,
        size: u32,
        usage: RingUse,
    ) -> Result<(RingAlloc, &mut [u8]), RenderError> {
        if usage == RingUse::Draw && u64::from(size) > DRAW_WINDOW {
            return Err(RenderError::invalid(
                "ring allocation",
                "draw data larger than DRAW_WINDOW",
            ));
        }
        let align = u64::from(self.alignment);
        let start = (self.bytes.len() as u64)
            .checked_next_multiple_of(align)
            .ok_or(RenderError::OutOfMemory { bytes: u64::MAX })?;
        let end = start.saturating_add(u64::from(size));
        let window = match usage {
            RingUse::Draw => start.saturating_add(DRAW_WINDOW),
            RingUse::Table if end > self.table_limit => {
                return Err(RenderError::LimitExceeded {
                    limit: "max_storage_buffer_binding_size",
                    required: end,
                    available: self.table_limit,
                });
            }
            RingUse::Table | RingUse::Uniform | RingUse::Vertex | RingUse::Index => end,
        };
        if window > self.limit || u32::try_from(start).is_err() {
            return Err(RenderError::OutOfMemory { bytes: window });
        }
        let (start_usize, end_usize) = (
            usize::try_from(start).map_err(|_| RenderError::OutOfMemory { bytes: start })?,
            usize::try_from(end).map_err(|_| RenderError::OutOfMemory { bytes: end })?,
        );
        let grow = end_usize.saturating_sub(self.bytes.len());
        self.bytes
            .try_reserve(grow)
            .map_err(|_| RenderError::out_of_memory(grow))?;
        self.bytes.resize(end_usize, 0);
        self.bound_end = self.bound_end.max(window);
        let alloc = RingAlloc {
            offset: u32::try_from(start).unwrap_or(u32::MAX),
            size,
        };
        let slice = self
            .bytes
            .get_mut(start_usize..end_usize)
            .ok_or(RenderError::OutOfMemory { bytes: end })?;
        Ok((alloc, slice))
    }

    /// Writes a list of objects, each its slot and the row of its cell in the table of the view
    /// that draws it, and returns the range of instances. `first_row` is added to the rows.
    ///
    /// [`PrepareContext::list_objects`](crate::PrepareContext::list_objects) finds the rows; this is
    /// for features that keep their lists and get rows from
    /// [`PrepareContext::add_cells`](crate::PrepareContext::add_cells).
    ///
    /// # Errors
    ///
    /// As [`alloc`](Self::alloc) for a [`Table`](RingUse::Table).
    pub fn write_list(
        &mut self,
        list: &[[u32; 2]],
        first_row: u32,
    ) -> Result<std::ops::Range<u32>, RenderError> {
        let size = u32::try_from(list.len())
            .ok()
            .and_then(|len| len.checked_mul(LISTED_BYTES))
            .ok_or_else(|| RenderError::out_of_memory(list.len()))?;
        let (alloc, bytes) = self.alloc(size, RingUse::Table)?;
        for (out, &[slot, row]) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(list) {
            // The slot in the low half: little endian, as the shader reads it.
            let row = u64::from(row.wrapping_add(first_row));
            *out = (row << 32 | u64::from(slot)).to_le_bytes();
        }
        let first = alloc.offset / LISTED_BYTES;
        Ok(first..first.saturating_add(size / LISTED_BYTES))
    }

    /// Allocates and fills with `data`.
    ///
    /// # Errors
    ///
    /// As [`alloc`](Self::alloc).
    pub fn write(&mut self, data: &[u8], usage: RingUse) -> Result<RingAlloc, RenderError> {
        let size = u32::try_from(data.len()).map_err(|_| RenderError::out_of_memory(data.len()))?;
        let (alloc, bytes) = self.alloc(size, usage)?;
        bytes.copy_from_slice(data);
        Ok(alloc)
    }
}

/// Bytes of an object in a list: its slot and the row of its cell.
const LISTED_BYTES: u32 = 8;

/// The GPU side of one frame slot of the ring.
#[derive(Debug)]
pub(crate) struct RingSlot {
    resident: Vec<u8>,
    pub(crate) buffer: Buffer,
    pub(crate) capacity: u64,
    pub(crate) view_group: BindGroup,
    pub(crate) draw_group: BindGroup,
    pub(crate) instance_group: BindGroup,
    pub(crate) data_group: BindGroup,
    /// The object buffer that the draw groups name.
    objects: Buffer,
    /// The frames in which a fourth of it was enough, and the most that they needed.
    spare: (u32, u64),
}

/// The frames of a slot after which it gives back what it does not need.
const SPARE: u32 = 120;

/// The new size of a ring: twice the old one, if a buffer may be so large, and never less than what is needed.
fn grown(required: u64, capacity: u64, most: u64) -> u64 {
    let least = required
        .checked_next_multiple_of(DRAW_WINDOW)
        .unwrap_or(required);
    let ample = least.max(capacity.saturating_mul(2));
    if ample <= most {
        ample
    } else {
        required.max(most)
    }
}

pub(crate) const RING_USAGE: BufferUsages = BufferUsages::UNIFORM
    .union(BufferUsages::STORAGE)
    .union(BufferUsages::VERTEX)
    .union(BufferUsages::INDEX)
    .union(BufferUsages::COPY_DST);

impl RingSlot {
    pub(crate) fn new(
        device: &mut Device,
        layouts: &BindLayouts,
        objects: Buffer,
        capacity: u64,
    ) -> Result<Self, RenderError> {
        let capacity = capacity.max(DRAW_WINDOW);
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("pragma frame ring"),
            size: capacity,
            usage: RING_USAGE,
        })?;
        let groups = Self::groups(device, layouts, buffer, objects, capacity);
        match groups {
            Ok([view_group, draw_group, instance_group, data_group]) => Ok(Self {
                resident: Vec::new(),
                buffer,
                capacity,
                view_group,
                draw_group,
                instance_group,
                data_group,
                objects,
                spare: (0, 0),
            }),
            Err(err) => {
                let _ = device.destroy_buffer(buffer);
                Err(err)
            }
        }
    }

    /// Keep a byte mirror per physical slot. Compare whole records and merge
    /// adjacent changes. Invalidate the mirror if a partial update fails.
    pub(crate) fn sync(&mut self, device: &mut Device, data: &[u8]) -> Result<u64, RenderError> {
        let grow = data.len().saturating_sub(self.resident.len());
        self.resident
            .try_reserve(grow)
            .map_err(|_| RenderError::out_of_memory(grow))?;
        self.resident.truncate(data.len());
        let old = self.resident.len();
        let mut uploaded = 0u64;
        let mut begin = None;
        let mut at = 0usize;
        for chunk in data.chunks(64).chain(std::iter::once(&[][..])) {
            let end = at.saturating_add(chunk.len());
            if !chunk.is_empty() && self.resident.get(at..end) != Some(chunk) {
                begin.get_or_insert(at);
            } else if let Some(start) = begin.take() {
                let bytes = data
                    .get(start..at)
                    .ok_or(RenderError::invalid("ring", "dirty range"))?;
                if let Err(err) = device.write_buffer(self.buffer, start as u64, bytes) {
                    self.resident.clear();
                    return Err(err.into());
                }
                uploaded = uploaded.saturating_add(bytes.len() as u64);
                // Long lists that stay the same are not copied either.
                if let (Some(mirror), Some(bytes)) = (
                    self.resident.get_mut(start..at.min(old)),
                    data.get(start..at.min(old)),
                ) {
                    mirror.copy_from_slice(bytes);
                }
            }
            at = end;
        }
        self.resident
            .extend_from_slice(data.get(old..).unwrap_or_default());
        Ok(uploaded)
    }

    /// The groups of the view, of a draw's window, of the whole ring, and of a window without objects.
    fn groups(
        device: &mut Device,
        layouts: &BindLayouts,
        buffer: Buffer,
        objects: Buffer,
        capacity: u64,
    ) -> Result<[BindGroup; 4], RenderError> {
        let entry = |binding, buffer, size| BindGroupEntry {
            binding,
            resource: BindingResource::Buffer(BufferBinding {
                buffer,
                offset: 0,
                size,
            }),
        };
        let whole = capacity.min(device.limits().max_storage_buffer_binding_size);
        let mut made = smallvec::SmallVec::<[BindGroup; 4]>::new();
        for (label, layout, size) in [
            ("pragma view", layouts.view, VIEW_UNIFORM_SIZE),
            ("pragma draw", layouts.draw, DRAW_WINDOW),
            ("pragma instances", layouts.draw, whole),
            ("pragma draw data", layouts.draw_data, DRAW_WINDOW),
        ] {
            let first = entry(0, buffer, NonZeroU64::new(size));
            let table = entry(2, buffer, NonZeroU64::new(whole));
            let (entries, used) = if layout == layouts.view {
                ([first, table, table], 1)
            } else if layout == layouts.draw {
                ([first, entry(1, objects, None), table], 3)
            } else {
                ([first, table, table], 2)
            };
            let group = device.create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label: Some(label),
                    entries: entries.get(..used).unwrap_or_default(),
                },
            );
            match group {
                Ok(group) => made.push(group),
                Err(err) => {
                    for group in made {
                        let _ = device.destroy_bind_group(group);
                    }
                    return Err(err.into());
                }
            }
        }
        made.into_inner()
            .map_err(|_| RenderError::invalid("ring", "bind groups"))
    }

    /// Names another object buffer in the draw groups; the old one can go when every slot did.
    pub(crate) fn use_objects(
        &mut self,
        device: &mut Device,
        layouts: &BindLayouts,
        objects: Buffer,
    ) -> Result<(), RenderError> {
        if self.objects == objects {
            return Ok(());
        }
        let [view, draw, instances, data] =
            Self::groups(device, layouts, self.buffer, objects, self.capacity)?;
        for (group, new) in [
            (&mut self.view_group, view),
            (&mut self.draw_group, draw),
            (&mut self.instance_group, instances),
            (&mut self.data_group, data),
        ] {
            let _ = device.destroy_bind_group(std::mem::replace(group, new));
        }
        self.objects = objects;
        Ok(())
    }

    /// Destroys the slot's GPU objects, dependents first.
    pub(crate) fn destroy(&self, device: &mut Device) {
        let _ = device.destroy_bind_group(self.view_group);
        let _ = device.destroy_bind_group(self.draw_group);
        let _ = device.destroy_bind_group(self.instance_group);
        let _ = device.destroy_bind_group(self.data_group);
        let _ = device.destroy_buffer(self.buffer);
    }

    /// Makes the slot at least `required` bytes (rounded up to [`DRAW_WINDOW`]); returns the
    /// new capacity when it grew.
    pub(crate) fn ensure(
        &mut self,
        device: &mut Device,
        layouts: &BindLayouts,
        required: u64,
    ) -> Result<Option<u64>, RenderError> {
        if required <= self.capacity {
            return Ok(None);
        }
        let capacity = grown(required, self.capacity, device.limits().max_buffer_size);
        self.resize(device, layouts, capacity)?;
        Ok(Some(capacity))
    }

    fn resize(
        &mut self,
        device: &mut Device,
        layouts: &BindLayouts,
        capacity: u64,
    ) -> Result<(), RenderError> {
        let other = Self::new(device, layouts, self.objects, capacity)?;
        self.destroy(device);
        *self = other;
        Ok(())
    }

    /// Makes the slot smaller, but not below `least`, when its frames needed no more than a fourth of it for a while;
    /// or `now`, for the last of them.
    pub(crate) fn trim(
        &mut self,
        device: &mut Device,
        layouts: &BindLayouts,
        (required, least): (u64, u64),
        now: bool,
    ) -> Result<(), RenderError> {
        let (frames, most) = &mut self.spare;
        if !now && required > self.capacity / 4 {
            self.spare = (0, 0);
            return Ok(());
        }
        *frames = frames.saturating_add(1);
        *most = required.max(*most);
        if *frames < SPARE && !now {
            return Ok(());
        }
        let most = if now {
            required
        } else {
            most.saturating_mul(2)
        };
        self.spare = (0, 0);
        let capacity = grown(most, 0, u64::MAX).max(least).max(DRAW_WINDOW);
        if capacity >= self.capacity {
            return Ok(());
        }
        match self.resize(device, layouts, capacity) {
            // There is no room for both of them: it stays as it is.
            Err(error) if !error.is_device_lost() => Ok(()),
            result => result,
        }
    }
}

/// Writes little-endian values into a byte slice in order, the way std140 and std430 lay out uniform and
/// storage structs of `f32`, `u32`, vectors and matrices; stops silently at the slice's end (sizes
/// come from the callers' constants).
///
/// ```
/// use pragma_renderer_core::ByteWriter;
/// use pragma_renderer_core::pragma_math::Mat4;
///
/// let mut bytes = [0u8; 72];
/// let mut w = ByteWriter::new(&mut bytes);
/// w.mat4(Mat4::IDENTITY);
/// w.f32s(&[1.0, 2.0]);
/// assert_eq!(w.written(), 72);
/// assert_eq!(&bytes[64..68], &1.0f32.to_le_bytes());
/// ```
#[derive(Debug)]
pub struct ByteWriter<'a> {
    bytes: &'a mut [u8],
    at: usize,
}

impl<'a> ByteWriter<'a> {
    /// A writer at the start of `bytes`.
    #[inline]
    pub fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    /// Bytes written (or skipped) so far.
    #[inline]
    #[must_use]
    pub const fn written(&self) -> usize {
        self.at
    }

    /// Raw bytes.
    #[inline]
    pub fn put(&mut self, value: &[u8]) {
        let end = self.at.saturating_add(value.len());
        if let Some(dst) = self.bytes.get_mut(self.at..end) {
            dst.copy_from_slice(value);
        }
        self.at = end;
    }

    /// `f32`s.
    #[inline]
    pub fn f32s(&mut self, values: &[f32]) {
        for value in values {
            self.put(&value.to_le_bytes());
        }
    }

    /// A `u32`.
    #[inline]
    pub fn u32(&mut self, value: u32) {
        self.put(&value.to_le_bytes());
    }

    /// A column-major `mat4x4<f32>`.
    #[inline]
    pub fn mat4(&mut self, matrix: pragma_math::Mat4) {
        self.f32s(&matrix.to_cols_array());
    }

    /// Skips `count` bytes (padding).
    #[inline]
    pub fn pad(&mut self, count: usize) {
        self.at = self.at.saturating_add(count);
    }
}

/// Per-frame data by type, written by features in `prepare` and read by pass closures through
/// [`PassContext::data`](crate::PassContext::data). Entries persist across frames, so a
/// feature can take its data out, refill it and put it back without allocating.
///
/// ```
/// use pragma_renderer_core::FrameTable;
///
/// struct DrawList(Vec<u32>);
/// let mut table = FrameTable::new();
/// table.insert(DrawList(vec![1, 2]));
/// table.get_mut::<DrawList>().unwrap().0.push(3);
/// assert_eq!(table.get::<DrawList>().unwrap().0, [1, 2, 3]);
/// ```
#[derive(Default)]
pub struct FrameTable {
    map: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl std::fmt::Debug for FrameTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameTable")
            .field("entries", &self.map.len())
            .finish()
    }
}

impl FrameTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts `value`, returning the previous value of its type.
    pub fn insert<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.map
            .insert(TypeId::of::<T>(), Box::new(value))
            .and_then(|old| old.downcast::<T>().ok())
            .map(|old| *old)
    }

    /// The value of type `T`.
    #[must_use]
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.map.get(&TypeId::of::<T>())?.downcast_ref::<T>()
    }

    /// The value of type `T`, mutably.
    pub fn get_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.map.get_mut(&TypeId::of::<T>())?.downcast_mut::<T>()
    }

    /// Takes the value of type `T` out with its allocation, to fill it again and
    /// [`put`](Self::put) it back; the default when there is none.
    #[must_use]
    pub fn take<T: Send + Sync + Default + 'static>(&mut self) -> Box<T> {
        self.map
            .remove(&TypeId::of::<T>())
            .and_then(|old| old.downcast::<T>().ok())
            .unwrap_or_default()
    }

    /// Puts back what [`take`](Self::take) gave out.
    pub fn put<T: Send + Sync + 'static>(&mut self, value: Box<T>) {
        self.map.insert(TypeId::of::<T>(), value);
    }

    /// Removes the value of type `T`.
    pub fn remove<T: Send + Sync + 'static>(&mut self) -> Option<T> {
        self.map
            .remove(&TypeId::of::<T>())
            .and_then(|old| old.downcast::<T>().ok())
            .map(|old| *old)
    }
}

#[test]
fn a_ring_grows_to_what_a_buffer_may_have() {
    const MIB: u64 = 1 << 20;
    // Twice as much, or what is needed.
    assert_eq!(grown(3 * MIB, 2 * MIB, 256 * MIB), 4 * MIB);
    assert_eq!(grown(9 * MIB, 2 * MIB, 256 * MIB), 9 * MIB);
    // Twice as much is more than there may be, but what is needed is not.
    assert_eq!(grown(201 * MIB, 200 * MIB, 256 * MIB), 256 * MIB);
    assert_eq!(grown(256 * MIB - 3, 200 * MIB, 256 * MIB), 256 * MIB);
}

#[test]
fn resident_slot_merges_changed_records() -> Result<(), RenderError> {
    use pragma_rhi::{DeviceDescriptor, Instance, InstanceDescriptor};
    let adapter = Instance::new(&InstanceDescriptor::null())
        .adapters()
        .remove(0);
    let mut device = adapter.request_device(&DeviceDescriptor::default())?;
    let layouts = BindLayouts::new(&mut device)?;
    let objects = device.create_buffer(&BufferDescriptor {
        label: None,
        size: 256,
        usage: BufferUsages::STORAGE,
    })?;
    let mut slot = RingSlot::new(&mut device, &layouts, objects, DRAW_WINDOW)?;
    let mut bytes = [0; 256];
    assert_eq!(slot.sync(&mut device, &bytes)?, 256);
    assert_eq!(slot.sync(&mut device, &bytes)?, 0);
    bytes[70] = 1;
    bytes[150] = 2;
    assert_eq!(slot.sync(&mut device, &bytes)?, 128);
    assert_eq!(slot.sync(&mut device, &bytes)?, 0);
    Ok(())
}
