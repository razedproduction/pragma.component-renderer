//! What a render pass has set, so that equal state is not set again.

use pragma_rhi::{BindGroup, Buffer, IndexFormat, RenderPass, RenderPipeline};

use crate::{PassContext, graph::StateCounters};

/// Dynamic offsets that are compared; a group with more is always set.
const OFFSETS: usize = 2;
/// Vertex buffers that are compared; others are always set.
const VERTEX_BUFFERS: usize = 2;

type Group = (BindGroup, [u32; OFFSETS], usize);
type Range = (Buffer, u64, Option<u64>);

/// Sets the pipeline, bind groups and buffers of a render pass, but only what differs from what is
/// set. Sort draws so that neighbours share most.
///
/// It counts what it sets in [`FrameCounters::bind_groups`](crate::FrameCounters::bind_groups) and
/// [`buffers`](crate::FrameCounters::buffers). Use one for the whole pass, from its start: it does
/// not see what is set on the pass directly.
///
/// ```
/// use pragma_renderer_core::pragma_rhi::{BindGroup, RenderPass, RenderPipeline};
/// use pragma_renderer_core::{DrawState, GpuMesh, PassContext};
///
/// fn draw(
///     ctx: &PassContext<'_>,
///     pass: &mut RenderPass<'_>,
///     pipeline: RenderPipeline,
///     draws: &[(BindGroup, GpuMesh)],
/// ) {
///     let mut state = DrawState::new(ctx);
///     let (view, offset) = ctx.view_bind_group();
///     state.bind_group(pass, 0, view, &[offset]);
///     for (material, mesh) in draws {
///         state.pipeline(pass, pipeline);
///         state.bind_group(pass, 2, *material, &[]);
///         state.vertex_buffer(pass, mesh.vertices, 0, None);
///         state.index_buffer(pass, mesh.indices, mesh.index_format, 0, None);
///         pass.draw_indexed(mesh.index_range(), mesh.base_vertex, 0..1);
///     }
/// }
/// ```
#[derive(Debug)]
pub struct DrawState<'a> {
    counters: &'a StateCounters,
    pipeline: Option<RenderPipeline>,
    groups: [Option<Group>; 4],
    vertices: [Option<Range>; VERTEX_BUFFERS],
    indices: Option<(Range, IndexFormat)>,
    set_groups: u32,
    set_buffers: u32,
}

impl<'a> DrawState<'a> {
    /// Nothing is set yet in the pass of `ctx`.
    #[must_use]
    pub fn new(ctx: &PassContext<'a>) -> Self {
        Self {
            counters: ctx.state,
            pipeline: None,
            groups: [None; 4],
            vertices: [None; VERTEX_BUFFERS],
            indices: None,
            set_groups: 0,
            set_buffers: 0,
        }
    }

    /// Sets the pipeline.
    pub fn pipeline(&mut self, pass: &mut RenderPass<'_>, pipeline: RenderPipeline) {
        if self.pipeline.replace(pipeline) != Some(pipeline) {
            pass.set_pipeline(pipeline);
        }
    }

    /// Sets the bind group `index` with its dynamic offsets.
    pub fn bind_group(
        &mut self,
        pass: &mut RenderPass<'_>,
        index: u32,
        group: BindGroup,
        offsets: &[u32],
    ) {
        let mut key = [0; OFFSETS];
        for (to, from) in key.iter_mut().zip(offsets) {
            *to = *from;
        }
        let key = Some((group, key, offsets.len()));
        if let Some(set) = self.groups.get_mut(index as usize) {
            // One that is not compared is still set in place of the last.
            let key = key.filter(|_| offsets.len() <= OFFSETS);
            if std::mem::replace(set, key) == key && key.is_some() {
                return;
            }
        }
        pass.set_bind_group(index, group, offsets);
        self.set_groups = self.set_groups.saturating_add(1);
    }

    /// Sets `size` bytes of `buffer` from `offset` as vertex buffer 0.
    pub fn vertex_buffer(
        &mut self,
        pass: &mut RenderPass<'_>,
        buffer: Buffer,
        offset: u64,
        size: Option<u64>,
    ) {
        self.vertex_buffer_in(pass, 0, buffer, offset, size);
    }

    /// Sets `size` bytes of `buffer` from `offset` as the vertex buffer `index`.
    pub fn vertex_buffer_in(
        &mut self,
        pass: &mut RenderPass<'_>,
        index: u32,
        buffer: Buffer,
        offset: u64,
        size: Option<u64>,
    ) {
        let range = Some((buffer, offset, size));
        if let Some(set) = self.vertices.get_mut(index as usize)
            && std::mem::replace(set, range) == range
        {
            return;
        }
        pass.set_vertex_buffer(index, buffer, offset, size);
        self.set_buffers = self.set_buffers.saturating_add(1);
    }

    /// Sets `size` bytes of `buffer` from `offset` as the index buffer.
    pub fn index_buffer(
        &mut self,
        pass: &mut RenderPass<'_>,
        buffer: Buffer,
        format: IndexFormat,
        offset: u64,
        size: Option<u64>,
    ) {
        let range = Some(((buffer, offset, size), format));
        if std::mem::replace(&mut self.indices, range) != range {
            pass.set_index_buffer(buffer, format, offset, size);
            self.set_buffers = self.set_buffers.saturating_add(1);
        }
    }
}

impl Drop for DrawState<'_> {
    fn drop(&mut self) {
        self.counters.add(self.set_groups, self.set_buffers);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use pragma_rhi::{
        BindGroupDescriptor, BindGroupLayoutDescriptor, CommandEncoder, DeviceDescriptor, Instance,
        InstanceDescriptor, RenderPassDescriptor,
    };

    /// A group with more offsets than are compared takes the place of the one before, which is set again after it.
    #[test]
    fn a_group_with_many_offsets_is_known_to_be_set() {
        let adapter = Instance::new(&InstanceDescriptor::null())
            .adapters()
            .remove(0);
        let mut device = adapter
            .request_device(&DeviceDescriptor::default())
            .unwrap();
        let layout = device
            .create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries: &[],
            })
            .unwrap();
        let group = device
            .create_bind_group(
                layout,
                &BindGroupDescriptor {
                    label: None,
                    entries: &[],
                },
            )
            .unwrap();
        let mut encoder = CommandEncoder::new(None);
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor::default());
        let counters = StateCounters::default();
        let mut state = DrawState {
            counters: &counters,
            pipeline: None,
            groups: [None; 4],
            vertices: [None; VERTEX_BUFFERS],
            indices: None,
            set_groups: 0,
            set_buffers: 0,
        };
        for (offsets, set) in [
            (&[1][..], 1),
            (&[1], 1),
            (&[1, 2, 3], 2),
            (&[1, 2, 3], 3),
            (&[1], 4),
            (&[1], 4),
        ] {
            state.bind_group(&mut pass, 0, group, offsets);
            assert_eq!(state.set_groups, set, "{offsets:?}");
        }
    }
}
