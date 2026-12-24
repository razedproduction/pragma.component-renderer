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
}

#[derive(Debug, Default)]
pub(crate) struct MeshPool(Vec<Page>);

impl MeshPool {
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
        });
        Ok((buffer, 0))
    }

    pub(crate) fn release(&mut self, buffer: Buffer, offset: u64) {
        if let Some(page) = self.0.iter_mut().find(|p| p.buffer == buffer) {
            page.offsets.release(offset);
        }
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
