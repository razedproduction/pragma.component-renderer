//! Data that stays on the device: fixed-size slots of one storage buffer (DECISIONS.md #74).

use pragma_rhi::{Buffer, BufferDescriptor, BufferUsages, Device, Limits};

use crate::RenderError;

/// Slots of a new buffer.
const FIRST_SLOTS: u64 = 256;
/// The most writes that one frame's changes are split into; then wider gaps go up with them.
const MAX_WRITES: usize = 512;
/// Slots this close go up together in any case.
const CLOSE: u32 = 4;

/// A storage buffer of equal slots that outlives the frame: objects, materials, whatever changes
/// less often than it is drawn.
///
/// Slots are written on the CPU; [`PrepareContext::sync_resident`](crate::PrepareContext::sync_resident)
/// uploads what changed, close slots together. The queue orders these writes before the frame's
/// passes and after those of earlier frames, so one buffer serves all frames in flight. A copy on
/// the CPU serves growth and a new device.
///
/// ```
/// use pragma_renderer_core::ResidentBuffer;
/// use pragma_renderer_core::pragma_rhi::Limits;
///
/// let mut table = ResidentBuffer::new("weights", 16)?;
/// let limits = Limits::default();
/// let a = table.insert(&[1; 16], &limits)?;
/// let b = table.insert(&[2; 16], &limits)?;
/// table.write(a, 4, &[7; 4]);
/// table.remove(b);
/// assert_eq!((table.len(), table.insert(&[3; 16], &limits)?), (1, b));
/// # Ok::<(), pragma_renderer_core::RenderError>(())
/// ```
#[derive(Debug)]
pub struct ResidentBuffer {
    label: &'static str,
    stride: usize,
    usage: BufferUsages,
    /// Every slot so far, freed ones included.
    bytes: Vec<u8>,
    free: Vec<u32>,
    dirty: Vec<u32>,
    /// Per slot, whether it is in `dirty`.
    marked: Vec<bool>,
    /// Whether [`parts`](Self::parts) may have marked slots that are not in `dirty`.
    scan: bool,
    /// Room to look for the widest gaps.
    gaps: Vec<u32>,
    /// The buffer, its size and the device it is of.
    gpu: Option<(Buffer, u64, u64)>,
    removals: u64,
}

/// Some slots of a [`ResidentBuffer`] for one task: from [`ResidentBuffer::parts`].
#[derive(Debug)]
pub struct ResidentPart<'a> {
    stride: usize,
    bytes: &'a mut [u8],
    marked: &'a mut [bool],
}

impl ResidentPart<'_> {
    /// Writes `data` at the start of the part's slot number `at`, as [`ResidentBuffer::write`] does.
    /// `false` when there is no such slot, or `data` is longer than one.
    pub fn write(&mut self, at: usize, data: &[u8]) -> bool {
        let start = at.saturating_mul(self.stride);
        let to = self.bytes.get_mut(start..start.saturating_add(data.len()));
        let (Some(to), Some(marked), true) =
            (to, self.marked.get_mut(at), data.len() <= self.stride)
        else {
            return false;
        };
        if to != data {
            to.copy_from_slice(data);
            *marked = true;
        }
        true
    }
}

/// What a [`ResidentBuffer`] needs of its owner after a sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a replaced buffer is the caller's to destroy"]
#[non_exhaustive]
pub struct ResidentSync {
    /// The buffer to bind, whole.
    pub buffer: Buffer,
    /// The buffer that `buffer` replaced because more slots were needed. Make the bind groups
    /// again, destroy the old ones, then this.
    pub replaced: Option<Buffer>,
    /// The bytes that went up.
    pub uploaded: u64,
}

impl ResidentBuffer {
    /// An empty table of slots of `stride` bytes.
    ///
    /// # Errors
    ///
    /// [`RenderError::Invalid`] unless `stride` is a multiple of 4 from 4 to 65,536.
    pub fn new(label: &'static str, stride: u32) -> Result<Self, RenderError> {
        if !stride.is_multiple_of(4) || !(4..=65_536).contains(&stride) {
            return Err(RenderError::invalid(
                "resident buffer",
                "the stride is not a multiple of 4 from 4 to 65536",
            ));
        }
        Ok(Self {
            label,
            stride: stride as usize,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            bytes: Vec::new(),
            free: Vec::new(),
            dirty: Vec::new(),
            marked: Vec::new(),
            scan: false,
            gaps: Vec::new(),
            gpu: None,
            removals: 0,
        })
    }

    /// The buffer for other uses too: lists that are a vertex buffer, for example. Call it before the
    /// first upload.
    ///
    /// ```
    /// use pragma_renderer_core::{ResidentBuffer, pragma_rhi::BufferUsages};
    ///
    /// let list = ResidentBuffer::new("list", 512)?.with_usage(BufferUsages::VERTEX);
    /// # assert!(list.is_empty());
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    #[must_use]
    pub fn with_usage(mut self, usage: BufferUsages) -> Self {
        self.usage |= usage;
        self
    }

    /// The slots in use.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.marked.len().saturating_sub(self.free.len())
    }

    /// Whether no slot is in use.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The buffer of the last sync.
    #[must_use]
    pub fn buffer(&self) -> Option<Buffer> {
        self.gpu.map(|(buffer, _, _)| buffer)
    }

    /// How many more slots [`insert`](Self::insert) can take on a device with `limits`.
    ///
    /// ```
    /// use pragma_renderer_core::{ResidentBuffer, pragma_rhi::Limits};
    ///
    /// let mut limits = Limits::default();
    /// limits.max_storage_buffer_binding_size = 40;
    /// let mut table = ResidentBuffer::new("weights", 16)?;
    /// table.insert(&[], &limits)?;
    /// assert_eq!(table.room(&limits), 1);
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    #[must_use]
    pub fn room(&self, limits: &Limits) -> u64 {
        let (_, available) = reach(limits);
        let slots = available.checked_div(self.stride as u64).unwrap_or(0);
        let slots = slots.min(u64::from(u32::MAX));
        slots.saturating_sub(self.len() as u64)
    }

    /// How many slots were ever removed: when it grew, an insert that failed may work.
    #[must_use]
    pub const fn removals(&self) -> u64 {
        self.removals
    }

    fn range(&self, slot: u32) -> Option<std::ops::Range<usize>> {
        let start = (slot as usize).checked_mul(self.stride)?;
        Some(start..start.checked_add(self.stride)?)
    }

    fn mark(&mut self, slot: u32) {
        if let Some(marked) = self.marked.get_mut(slot as usize)
            && !*marked
        {
            *marked = true;
            // Reserved by `insert`: there are never more dirty slots than slots.
            self.dirty.push(slot);
        }
    }

    /// Takes a slot for `data`, which is cut or filled with zeros to the stride. The slot is the
    /// index in the shader's `StructuredBuffer`.
    ///
    /// # Errors
    ///
    /// [`RenderError::LimitExceeded`] when one binding or buffer of a device with `limits` does
    /// not reach another slot, [`RenderError::OutOfMemory`]. The table stays as it was.
    pub fn insert(&mut self, data: &[u8], limits: &Limits) -> Result<u32, RenderError> {
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                let slot = u32::try_from(self.marked.len())
                    .map_err(|_| RenderError::out_of_memory(self.bytes.len()))?;
                let needed = (self.bytes.len() as u64).saturating_add(self.stride as u64);
                let (limit, available) = reach(limits);
                if needed > available {
                    return Err(RenderError::LimitExceeded {
                        limit,
                        required: needed,
                        available,
                    });
                }
                let oom = |_| RenderError::out_of_memory(self.stride);
                self.bytes.try_reserve(self.stride).map_err(oom)?;
                self.marked.try_reserve(1).map_err(oom)?;
                let slots = self.marked.len().saturating_add(1);
                self.dirty
                    .try_reserve(slots.saturating_sub(self.dirty.len()))
                    .map_err(oom)?;
                self.free
                    .try_reserve(slots.saturating_sub(self.free.len()))
                    .map_err(oom)?;
                self.bytes
                    .resize(self.bytes.len().saturating_add(self.stride), 0);
                self.marked.push(false);
                slot
            }
        };
        if let Some(range) = self.range(slot)
            && let Some(bytes) = self.bytes.get_mut(range)
        {
            bytes.fill(0);
            for (to, from) in bytes.iter_mut().zip(data) {
                *to = *from;
            }
        }
        self.mark(slot);
        Ok(slot)
    }

    /// Writes `data` at `offset` in `slot`. Data that is there already costs no upload; what
    /// reaches beyond the slot is ignored.
    pub fn write(&mut self, slot: u32, offset: usize, data: &[u8]) {
        let changed = self
            .range(slot)
            .and_then(|range| self.bytes.get_mut(range))
            .and_then(|bytes| bytes.get_mut(offset..offset.saturating_add(data.len())))
            .is_some_and(|bytes| {
                let changed = bytes != data;
                if changed {
                    bytes.copy_from_slice(data);
                }
                changed
            });
        if changed {
            self.mark(slot);
        }
    }

    /// The table in parts of `slots` slots each, the last one with what is left: tasks may write to
    /// different parts at the same time. What goes up afterwards does not depend on who wrote first.
    ///
    /// ```
    /// use pragma_renderer_core::ResidentBuffer;
    /// use pragma_renderer_core::pragma_rhi::Limits;
    ///
    /// let mut table = ResidentBuffer::new("weights", 4)?;
    /// for _ in 0..5 {
    ///     table.insert(&[0; 4], &Limits::default())?;
    /// }
    /// // Slots 0 to 3, and slot 4.
    /// for mut part in table.parts(4) {
    ///     part.write(0, &[1; 4]);
    /// }
    /// assert_eq!(table.get(4), Some(&[1; 4][..]));
    /// # Ok::<(), pragma_renderer_core::RenderError>(())
    /// ```
    pub fn parts(&mut self, slots: usize) -> impl Iterator<Item = ResidentPart<'_>> {
        self.scan = true;
        let (slots, stride) = (slots.max(1), self.stride);
        self.bytes
            .chunks_mut(slots.saturating_mul(stride))
            .zip(self.marked.chunks_mut(slots))
            .map(move |(bytes, marked)| ResidentPart {
                stride,
                bytes,
                marked,
            })
    }

    /// The bytes of `slot`.
    #[must_use]
    pub fn get(&self, slot: u32) -> Option<&[u8]> {
        self.bytes.get(self.range(slot)?)
    }

    /// Frees `slot`, which is in use: the next insert takes it.
    pub fn remove(&mut self, slot: u32) {
        if (slot as usize) < self.marked.len() {
            self.free.push(slot);
            self.removals = self.removals.saturating_add(1);
        }
    }

    /// Brings the buffer up to date on the device of `epoch`; `written` sees each range.
    pub(crate) fn sync(
        &mut self,
        device: &mut Device,
        epoch: u64,
        mut written: impl FnMut(u64, &[u8]),
    ) -> Result<ResidentSync, RenderError> {
        if std::mem::take(&mut self.scan) {
            // There is room for all of them.
            self.dirty.clear();
            let marked = (0u32..).zip(&self.marked);
            self.dirty
                .extend(marked.filter_map(|(slot, marked)| marked.then_some(slot)));
        }
        let current = self.gpu.filter(|&(_, _, of)| of == epoch);
        let needed = (self.bytes.len() as u64).max(self.stride as u64);
        let (buffer, replaced) = match current {
            Some((buffer, size, _)) if needed <= size => (buffer, None),
            _ => {
                let double = current.map_or(0, |(_, size, _)| size.saturating_mul(2));
                let (_, limit) = reach(device.limits());
                let size = needed
                    .max(double)
                    .max(FIRST_SLOTS.saturating_mul(self.stride as u64))
                    .min(limit.max(needed));
                let size = size.checked_next_multiple_of(4).unwrap_or(size);
                let buffer = device.create_buffer(&BufferDescriptor {
                    label: Some(self.label),
                    size,
                    usage: self.usage,
                })?;
                self.gpu = Some((buffer, size, epoch));
                if !self.bytes.is_empty()
                    && let Err(err) = device.write_buffer(buffer, 0, &self.bytes)
                {
                    let _ = device.destroy_buffer(buffer);
                    self.gpu = current;
                    return Err(err.into());
                }
                written(0, &self.bytes);
                self.clean();
                return Ok(ResidentSync {
                    buffer,
                    replaced: current.map(|(old, _, _)| old),
                    uploaded: self.bytes.len() as u64,
                });
            }
        };
        self.dirty.sort_unstable();
        let gap = self.gap()?;
        let mut uploaded = 0u64;
        for (first, last) in ranges(&self.dirty, gap) {
            let (Some(first), Some(last)) = (self.range(first), self.range(last)) else {
                continue;
            };
            let bytes = self
                .bytes
                .get(first.start..last.end)
                .ok_or(RenderError::invalid("resident buffer", "dirty range"))?;
            // After an error the slots stay dirty.
            device.write_buffer(buffer, first.start as u64, bytes)?;
            written(first.start as u64, bytes);
            uploaded = uploaded.saturating_add(bytes.len() as u64);
        }
        self.clean();
        Ok(ResidentSync {
            buffer,
            replaced,
            uploaded,
        })
    }

    /// The gap between sorted dirty slots up to which they go up together: the narrowest that
    /// leaves at most `MAX_WRITES` ranges.
    fn gap(&mut self) -> Result<u32, RenderError> {
        self.gaps.clear();
        self.gaps
            .try_reserve(self.dirty.len())
            .map_err(|_| RenderError::out_of_memory(self.dirty.len()))?;
        self.gaps.extend(
            self.dirty
                .iter()
                .zip(self.dirty.iter().skip(1))
                .map(|(a, b)| b.saturating_sub(*a))
                .filter(|&gap| gap > CLOSE),
        );
        // Each gap that is left open is one more range.
        let open = MAX_WRITES.saturating_sub(1);
        if self.gaps.len() <= open {
            return Ok(CLOSE);
        }
        let (_, gap, _) = self.gaps.select_nth_unstable_by(open, |a, b| b.cmp(a));
        Ok(*gap)
    }

    /// Takes over the slots of a table on a lost device; the next sync uploads them all.
    pub(crate) fn adopt(&mut self, lost: &mut Self, epoch: u64) {
        let gpu = self.gpu.map(|(buffer, size, _)| (buffer, size, epoch));
        let removals = lost.removals;
        *self = std::mem::replace(
            lost,
            Self {
                label: self.label,
                stride: self.stride,
                usage: self.usage,
                bytes: Vec::new(),
                free: Vec::new(),
                dirty: Vec::new(),
                marked: Vec::new(),
                scan: false,
                gaps: Vec::new(),
                gpu: None,
                removals,
            },
        );
        self.gpu = gpu;
        for slot in 0..u32::try_from(self.marked.len()).unwrap_or(u32::MAX) {
            self.mark(slot);
        }
    }

    fn clean(&mut self) {
        for slot in self.dirty.drain(..) {
            if let Some(marked) = self.marked.get_mut(slot as usize) {
                *marked = false;
            }
        }
    }
}

/// How far a storage buffer reaches, and the limit that says so.
fn reach(limits: &Limits) -> (&'static str, u64) {
    if limits.max_buffer_size < limits.max_storage_buffer_binding_size {
        ("max_buffer_size", limits.max_buffer_size)
    } else {
        (
            "max_storage_buffer_binding_size",
            limits.max_storage_buffer_binding_size,
        )
    }
}

/// Runs of sorted slots, from the first to the last, with fewer than `gap` others in between.
fn ranges(slots: &[u32], gap: u32) -> impl Iterator<Item = (u32, u32)> + '_ {
    let mut rest = slots.iter().copied().peekable();
    std::iter::from_fn(move || {
        let first = rest.next()?;
        let mut last = first;
        while let Some(next) = rest.next_if(|&slot| slot.saturating_sub(last) <= gap) {
            last = next;
        }
        Some((first, last))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pragma_rhi::{DeviceDescriptor, Instance, InstanceDescriptor};

    fn device() -> Device {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        adapter
            .request_device(&DeviceDescriptor::default())
            .unwrap()
    }

    /// Parts and single slots changed in one frame go up once each, also on a new device or in a larger
    /// buffer, and nothing is left for the next frame.
    #[test]
    fn what_parts_write_goes_up_like_all_else() {
        let mut device = device();
        let limits = *device.limits();
        let mut table = ResidentBuffer::new("test", 8).unwrap();
        for i in 0..100u8 {
            table.insert(&[i; 8], &limits).unwrap();
        }
        let mut sync = |table: &mut ResidentBuffer, epoch| {
            let mut writes = Vec::new();
            let _ = table
                .sync(&mut device, epoch, |at, bytes| {
                    writes.push((at, bytes.len()))
                })
                .unwrap();
            writes
        };
        assert_eq!(sync(&mut table, 0), [(0, 800)]);
        let stir = |table: &mut ResidentBuffer, with: u8| {
            table.write(90, 0, &[with; 8]);
            table.write(35, 0, &[with; 8]);
            for (at, mut part) in table.parts(30).enumerate() {
                assert!(part.write(5, &[with; 8]));
                assert!(part.write(0, &[(at * 30) as u8; 4]), "as it was");
                assert!(!part.write(30, &[0; 8]) && !part.write(6, &[0; 12]));
            }
            assert_eq!(table.parts(30).count(), 4);
        };
        stir(&mut table, 200);
        // Slot 90 was marked by hand and had the first bytes put back.
        let right = [(40, 8), (280, 8), (520, 8), (720, 8), (760, 8)];
        assert_eq!(sync(&mut table, 0), right);
        assert_eq!(sync(&mut table, 0), []);
        table.write(5, 0, &[1; 8]);
        assert_eq!(sync(&mut table, 0), [(40, 8)]);
        stir(&mut table, 201);
        assert_eq!(sync(&mut table, 1), [(0, 800)]);
        assert_eq!(sync(&mut table, 1), []);
        table.write(5, 0, &[1; 8]);
        assert_eq!(sync(&mut table, 1), [(40, 8)]);
    }

    #[test]
    fn only_changes_go_up_and_close_ones_together() {
        let mut device = device();
        let limits = *device.limits();
        let mut table = ResidentBuffer::new("test", 8).unwrap();
        for i in 0..100u8 {
            assert_eq!(table.insert(&[i; 8], &limits).unwrap(), u32::from(i));
        }
        let mut writes = Vec::new();
        let mut sync = |table: &mut ResidentBuffer| {
            writes.clear();
            let done = table
                .sync(&mut device, 0, |at, bytes| writes.push((at, bytes.len())))
                .unwrap();
            assert_eq!(
                done.uploaded,
                writes.iter().map(|w| w.1 as u64).sum::<u64>()
            );
            (done, writes.clone())
        };
        let (first, writes) = sync(&mut table);
        assert_eq!((first.replaced, writes), (None, vec![(0, 800)]));
        assert_eq!(sync(&mut table).1, []);
        table.write(3, 0, &[3; 8]); // As it was.
        assert_eq!(sync(&mut table).1, []);
        table.write(50, 0, &[1; 4]);
        table.write(3, 4, &[1; 4]);
        table.write(5, 4, &[1; 4]);
        table.write(5, 6, &[1; 4]); // Beyond the slot.
        assert_eq!(sync(&mut table).1, [(24, 24), (400, 8)]);
        assert_eq!(table.get(3), Some(&[3, 3, 3, 3, 1, 1, 1, 1][..]));
        // Growth and a new device upload everything.
        for _ in 100..300 {
            table.insert(&[], &limits).unwrap();
        }
        let (grown, writes) = sync(&mut table);
        assert_eq!(
            (grown.replaced, writes),
            (Some(first.buffer), vec![(0, 2_400)])
        );
        let done = table.sync(&mut device, 1, |_, _| {}).unwrap();
        assert_eq!((done.replaced, done.uploaded), (None, 2_400));
    }

    #[test]
    fn many_scattered_changes_stay_few_writes() {
        let mut device = device();
        let limits = *device.limits();
        let mut table = ResidentBuffer::new("test", 4).unwrap();
        for _ in 0..10_000 {
            table.insert(&[], &limits).unwrap();
        }
        let _ = table.sync(&mut device, 0, |_, _| {}).unwrap();
        for slot in (0..10_000).step_by(10) {
            table.write(slot, 0, &[1; 4]);
        }
        let mut writes = 0;
        let done = table.sync(&mut device, 0, |_, _| writes += 1).unwrap();
        assert!(writes <= MAX_WRITES, "{writes}");
        // Some close together, most far apart: the wide gaps stay out.
        for slot in (0..1_000).step_by(6).chain((1_000..10_000).step_by(25)) {
            table.write(slot, 0, &[2; 4]);
        }
        let mut writes = 0;
        let sparse = table.sync(&mut device, 0, |_, _| writes += 1).unwrap();
        assert!(writes <= MAX_WRITES, "{writes}");
        assert!(sparse.uploaded * 5 < done.uploaded, "{sparse:?}");
        assert!(done.uploaded <= 40_000);
    }

    #[test]
    fn the_binding_limit_is_a_typed_error_and_leaves_the_table() {
        let mut limits = Limits::default();
        limits.max_storage_buffer_binding_size = 64;
        let mut table = ResidentBuffer::new("test", 16).unwrap();
        for _ in 0..4 {
            table.insert(&[], &limits).unwrap();
        }
        assert_eq!(
            table.insert(&[], &limits),
            Err(RenderError::LimitExceeded {
                limit: "max_storage_buffer_binding_size",
                required: 80,
                available: 64
            })
        );
        table.remove(2);
        assert_eq!(table.insert(&[], &limits), Ok(2));
        assert!(ResidentBuffer::new("test", 6).is_err());
    }
}
