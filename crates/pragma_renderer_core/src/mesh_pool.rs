//! First-fit placement of mesh streams. A page never moves live allocations. Each starts at a
//! multiple of its stride, so that draws bind the page and find their mesh by the base vertex and
//! the first index.

use pragma_rhi::{Buffer, BufferDescriptor, BufferUsages, Device};

use crate::RenderError;

#[derive(Debug, Default)]
struct Offsets(Vec<std::ops::Range<u64>>);

impl Offsets {
    fn claim(
        &mut self,
        capacity: u64,
        bytes: u64,
        alignment: u64,
    ) -> Result<Option<u64>, RenderError> {
        if bytes == 0 || alignment == 0 {
            return Err(RenderError::invalid(
                "mesh page",
                "empty or unaligned allocation",
            ));
        }
        let mut start = 0u64;
        let mut at = self.0.len();
        for (i, used) in self.0.iter().enumerate() {
            if used.start.saturating_sub(start) >= bytes {
                at = i;
                break;
            }
            let Some(next) = used.end.checked_next_multiple_of(alignment) else {
                return Ok(None);
            };
            start = next;
        }
        let Some(end) = start.checked_add(bytes).filter(|&end| end <= capacity) else {
            return Ok(None);
        };
        self.0
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.0.insert(at, start..end);
        Ok(Some(start))
    }

    fn release(&mut self, start: u64) {
        if let Ok(index) = self.0.binary_search_by_key(&start, |r| r.start) {
            self.0.remove(index);
        }
    }
}

#[derive(Debug)]
struct Page {
    buffer: Buffer,
    capacity: u64,
    stride: u64,
    offsets: Offsets,
    /// How many [`trim`](MeshPool::trim)s found it empty.
    idle: u32,
}

/// How many trims an empty page outlasts: what is removed often comes back.
const IDLE: u32 = 120;

#[derive(Debug, Default)]
pub(crate) struct MeshPool(Vec<Page>);

impl MeshPool {
    /// Once per frame: destroys a page that was empty for a while. Returns whether it did.
    pub(crate) fn trim(&mut self, device: &mut Device) -> Result<bool, RenderError> {
        let mut found = None;
        for (at, page) in self.0.iter_mut().enumerate() {
            page.idle = if page.offsets.0.is_empty() {
                page.idle.saturating_add(1)
            } else {
                0
            };
            if page.idle > IDLE {
                found = Some(at);
            }
        }
        found.map_or(Ok(false), |at| self.destroy(device, at))
    }

    /// Destroys all empty pages that nothing uses, now.
    pub(crate) fn clear(&mut self, device: &mut Device) -> Result<(), RenderError> {
        for at in (0..self.0.len()).rev() {
            let empty = |page: &Page| page.offsets.0.is_empty();
            if self.0.get(at).is_some_and(empty) {
                self.destroy(device, at)?;
            }
        }
        Ok(())
    }

    fn destroy(&mut self, device: &mut Device, at: usize) -> Result<bool, RenderError> {
        let Some(page) = self.0.get(at) else {
            return Ok(false);
        };
        match device.destroy_buffer(page.buffer) {
            Err(pragma_rhi::RhiError::ResourceInUse { .. }) => {
                // Still in a bind group: the others come first.
                if let Some(page) = self.0.get_mut(at) {
                    page.idle = 0;
                }
                return Ok(false);
            }
            Ok(()) | Err(pragma_rhi::RhiError::StaleHandle { .. }) => {}
            Err(error) => return Err(error.into()),
        }
        self.0.swap_remove(at);
        Ok(true)
    }

    pub(crate) fn claim(
        &mut self,
        device: &mut Device,
        stride: u64,
        bytes: u64,
    ) -> Result<(Buffer, u64), RenderError> {
        let limits = device.limits();
        let max = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        if bytes > max {
            return Err(RenderError::invalid("mesh", "stream exceeds page limit"));
        }
        for page in self.0.iter_mut().filter(|p| p.stride == stride) {
            if let Some(offset) = page.offsets.claim(page.capacity, bytes, stride)? {
                return Ok((page.buffer, offset));
            }
        }
        self.0
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        let capacity = bytes.max((256 * 1024).min(max));
        let mut offsets = Offsets::default();
        offsets
            .claim(capacity, bytes, stride)?
            .ok_or(RenderError::invalid("mesh", "invalid page"))?;
        let binding = if stride == 4 {
            BufferUsages::INDEX
        } else {
            BufferUsages::VERTEX
        };
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("mesh page"),
            size: capacity,
            // The wire view reads indices as a vertex attribute.
            usage: binding | BufferUsages::VERTEX | BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })?;
        self.0.push(Page {
            buffer,
            capacity,
            stride,
            offsets,
            idle: 0,
        });
        Ok((buffer, 0))
    }

    pub(crate) fn release(&mut self, buffer: Buffer, offset: u64) {
        if let Some(page) = self.0.iter_mut().find(|p| p.buffer == buffer) {
            page.offsets.release(offset);
        }
    }
}

/// Room for vertices that compute shaders write: [`VertexRegion`]s in pages that vertex and storage bindings can
/// read. No mesh of [`Assets`](crate::Assets) is in the same buffers, so that a dispatch can read one and write here.
///
/// A region can be given back and claimed again while the GPU still draws from it: what is written into it goes
/// through the same queue, behind those draws.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::Device;
/// use pragma_renderer_core::{GpuMesh, RenderError, VertexPool};
///
/// fn copy(pool: &mut VertexPool, device: &mut Device) -> Result<(), RenderError> {
///     let region = pool.claim(device, GpuMesh::WIDE_STRIDE, 1000)?;
///     // Bind `region.buffer` as storage and write from its first vertex on, then draw with that as base vertex.
///     assert_eq!(region.offset(), u64::from(region.first_vertex) * GpuMesh::WIDE_STRIDE);
///     pool.release(region);
///     Ok(())
/// }
/// ```
#[derive(Debug, Default)]
pub struct VertexPool {
    pages: MeshPool,
}

/// Vertices in a [`VertexPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VertexRegion {
    /// The page: bind all of it.
    pub buffer: Buffer,
    /// The bytes of a vertex.
    pub stride: u64,
    /// The first vertex in the page.
    pub first_vertex: u32,
    /// The number of vertices.
    pub vertices: u32,
}

impl VertexRegion {
    /// Where it starts, in bytes.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        (self.first_vertex as u64).saturating_mul(self.stride)
    }
}

impl VertexPool {
    /// Room for `vertices` of `stride` bytes; what is in it is undefined.
    ///
    /// # Errors
    ///
    /// No vertices, more than a storage binding can have, no memory.
    pub fn claim(
        &mut self,
        device: &mut Device,
        stride: u64,
        vertices: u32,
    ) -> Result<VertexRegion, RenderError> {
        let bytes = u64::from(vertices).saturating_mul(stride);
        let (buffer, offset) = self.pages.claim(device, stride, bytes)?;
        let first = offset.checked_div(stride).unwrap_or_default();
        // Base vertices are signed.
        let Some(first_vertex) = i32::try_from(first)
            .ok()
            .and_then(|v| u32::try_from(v).ok())
        else {
            self.pages.release(buffer, offset);
            return Err(RenderError::invalid("vertex region", "page too large"));
        };
        Ok(VertexRegion {
            buffer,
            stride,
            first_vertex,
            vertices,
        })
    }

    /// Gives a region back.
    pub fn release(&mut self, region: VertexRegion) {
        self.pages.release(region.buffer, region.offset());
    }

    /// Once per frame: destroys pages that were empty for a while. Returns whether it did: then destroy bind groups
    /// of buffers that [`contains`](Self::contains) does not know any more.
    ///
    /// # Errors
    ///
    /// Those of the device.
    pub fn trim(&mut self, device: &mut Device) -> Result<bool, RenderError> {
        self.pages.trim(device)
    }

    /// Whether `buffer` is one of its pages.
    #[must_use]
    pub fn contains(&self, buffer: Buffer) -> bool {
        self.pages.0.iter().any(|page| page.buffer == buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::Offsets;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn first_fit_matches_byte_map(ops in prop::collection::vec((any::<bool>(),1usize..18,1usize..11),1..200)) {
            let mut offsets=Offsets::default();
            let mut occupied=[false;64];
            let mut live=Vec::<std::ops::Range<usize>>::new();
            for (allocate,bytes,alignment) in ops {
                if !allocate && !live.is_empty() {
                    let range=live.swap_remove(bytes.checked_rem(live.len()).unwrap_or_default());
                    offsets.release(range.start as u64);
                    occupied[range].fill(false);
                } else {
                    let want=occupied.windows(bytes).enumerate().find(|(i,w)| i.is_multiple_of(alignment) && !w.contains(&true)).map(|(i,_)|i);
                    let got=offsets.claim(64,bytes as u64,alignment as u64)?;
                    prop_assert_eq!(got,want.map(|i|i as u64));
                    if let Some(at)=want {
                        let range=at..at.saturating_add(bytes);
                        occupied[range.clone()].fill(true);
                        live.push(range);
                    }
                }
            }
        }
    }
}
