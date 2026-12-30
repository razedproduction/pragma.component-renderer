//! What is drawn at once: objects with one mesh and materials with the same textures, in the order
//! that changes the least state between draws (DECISIONS.md #76, #79).

use std::collections::HashMap;

use pragma_renderer_core::pragma_rhi::{BindGroup, RenderPass};
use pragma_renderer_core::{
    DrawState, GpuMesh, MaterialId, MeshId, PrepareContext, RenderError, VertexRegion,
};

use crate::MeshInstanceId;
use crate::material::{Cut, Materials, TextureSet};

/// The order of the draws: what costs the most to change comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Key {
    /// Opaque ones come first: they hide the most.
    pub cut: Cut,
    /// The number of the material type, 0 for the built-in one.
    pub kind: u32,
    /// Which pipeline of a family: skinned, and not compact.
    pub pipeline: (bool, bool),
    pub textures: TextureSet,
    pub mesh: MeshId,
    /// The instance, if it has a shape of its own: then nothing else is drawn with it.
    pub morph: Option<MeshInstanceId>,
    /// The material, if the mesh is drawn as a picture from far away: that is of one material.
    pub impostor: Option<MaterialId>,
    /// Last: what is the same in all objects of most scenes.
    pub shadows: Casting,
}

/// What an object has to do with shadows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Casting {
    pub casts: bool,
    pub receives: bool,
    pub still: bool,
}

/// What a draw needs besides its instances.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Batch {
    pub key: Key,
    /// With the vertices of the shape, for one that has some.
    pub gpu: GpuMesh,
    /// Those of the frame before, if they are others and the motion is wanted.
    pub before: Option<VertexRegion>,
    pub group: BindGroup,
    /// The bind group with maps, for materials that have some.
    pub maps: Option<BindGroup>,
    /// The bind group of the wireframe, while a view shows it.
    pub wire: Option<BindGroup>,
    /// The bind group of the pictures, once they are there.
    pub impostor: Option<BindGroup>,
}

impl Key {
    /// What [`Key::impostor`] is for `mesh` with `material`, whose type and cut these are.
    pub(crate) fn pictured(
        mesh: &GpuMesh,
        material: MaterialId,
        kind: u32,
        cut: Cut,
    ) -> Option<MaterialId> {
        let shows = kind == 0 && !matches!(cut, Cut::Blend { .. }) && mesh.morphs.is_none();
        (mesh.impostor.is_some() && shows).then_some(material)
    }

    /// As [`Batch::casts`].
    pub(crate) const fn casts(&self) -> Option<bool> {
        match self.cut {
            Cut::Blend { shadow: false, .. } => None,
            _ if self.shadows.casts => Some(self.shadows.still),
            _ => None,
        }
    }
}

impl Batch {
    /// Whether it is in shadow maps, and then whether it stays as it is.
    pub(crate) const fn casts(&self) -> Option<bool> {
        self.key.casts()
    }

    pub(crate) const fn skinned(&self) -> bool {
        self.gpu.required_joints != 0
    }

    /// Whether it has more than one level of detail.
    pub(crate) fn leveled(&self) -> bool {
        self.key.impostor.is_some() || !self.gpu.lods().is_empty()
    }

    /// Whether `level` is the one that is drawn as a picture.
    pub(crate) fn is_impostor(&self, level: u8) -> bool {
        self.key.impostor.is_some() && usize::from(level) > self.gpu.lods().len()
    }

    /// The indices of a level of detail, 0 for the finest; the corners of its quad for a picture.
    pub(crate) fn indices(&self, level: u8) -> std::ops::Range<u32> {
        if self.is_impostor(level) {
            return 0..6;
        }
        let lod = usize::from(level)
            .checked_sub(1)
            .and_then(|at| self.gpu.lods().get(at));
        lod.map_or(self.gpu.index_range(), |lod| lod.index_range())
    }

    /// Draws `instances` with the pipeline and the bind groups of `state`.
    pub(crate) fn draw(
        &self,
        rp: &mut RenderPass<'_>,
        state: &mut DrawState<'_>,
        level: u8,
        instances: std::ops::Range<u32>,
    ) {
        if self.is_impostor(level) {
            rp.draw(self.indices(level), instances);
            return;
        }
        let gpu = &self.gpu;
        // Whole pages, which many meshes share.
        state.vertex_buffer(rp, gpu.vertices, 0, None);
        state.index_buffer(rp, gpu.indices, gpu.index_format, 0, None);
        rp.draw_indexed(self.indices(level), gpu.base_vertex, instances);
    }

    /// The same with the vertices of the frame before in slot 1.
    pub(crate) fn draw_moved(
        &self,
        rp: &mut RenderPass<'_>,
        state: &mut DrawState<'_>,
        before: &VertexRegion,
        level: u8,
        instances: std::ops::Range<u32>,
    ) {
        let gpu = &self.gpu;
        // The two are at different places in their pages, so none can be the base vertex.
        state.vertex_buffer(rp, gpu.vertices, gpu.vertex_offset, None);
        state.vertex_buffer_in(rp, 1, before.buffer, before.offset(), None);
        state.index_buffer(rp, gpu.indices, gpu.index_format, 0, None);
        rp.draw_indexed(self.indices(level), 0, instances);
    }
}

/// The batches of all drawn objects. A batch keeps its index while objects hold it.
#[derive(Debug, Default)]
pub(crate) struct BatchTable {
    held: Vec<(Key, u32)>,
    free: Vec<u32>,
    lookup: HashMap<Key, u32>,
    /// The batches in use, by their keys.
    order: Vec<u32>,
}

impl BatchTable {
    /// The batch of `key`, for one object more.
    pub(crate) fn hold(&mut self, key: Key) -> Result<u32, RenderError> {
        let oom = |_| RenderError::out_of_memory(size_of::<Batch>());
        if let Some(&index) = self.lookup.get(&key) {
            if let Some((_, users)) = self.held.get_mut(index as usize) {
                *users = users.saturating_add(1);
            }
            return Ok(index);
        }
        self.lookup.try_reserve(1).map_err(oom)?;
        self.order.try_reserve(1).map_err(oom)?;
        let index = match self.free.pop() {
            Some(index) => {
                if let Some(entry) = self.held.get_mut(index as usize) {
                    *entry = (key, 1);
                }
                index
            }
            None => {
                self.held.try_reserve(1).map_err(oom)?;
                let index = self.held.len();
                self.held.push((key, 1));
                u32::try_from(index).map_err(|_| RenderError::out_of_memory(index))?
            }
        };
        self.lookup.insert(key, index);
        let at = self.position(key).unwrap_or_else(|at| at);
        self.order.insert(at, index);
        Ok(index)
    }

    /// Where `key` is in the order, or where it belongs.
    fn position(&self, key: Key) -> Result<usize, usize> {
        self.order.binary_search_by(|&index| {
            self.held
                .get(index as usize)
                .map_or(std::cmp::Ordering::Less, |(of, _)| of.cmp(&key))
        })
    }

    /// Gives up one [`hold`](Self::hold).
    pub(crate) fn release(&mut self, index: u32) {
        let Some((key, users)) = self.held.get_mut(index as usize) else {
            return;
        };
        *users = users.saturating_sub(1);
        if *users == 0 {
            let key = *key;
            if let Ok(at) = self.position(key) {
                self.order.remove(at);
            }
            self.lookup.remove(&key);
            self.free.push(index);
        }
    }

    /// The batches in use, in the order in which they are drawn.
    pub(crate) fn order(&self) -> &[u32] {
        &self.order
    }

    /// Finds the meshes and the bind groups of all batches again. One whose mesh is gone has none:
    /// its objects leave it in the same frame.
    pub(crate) fn fill(
        &self,
        cx: &PrepareContext<'_>,
        materials: &Materials,
        out: &mut Vec<Option<Batch>>,
    ) {
        out.clear();
        out.resize(self.held.len(), None);
        for &index in &self.order {
            if let (Some(&(key, _)), Some(out)) =
                (self.held.get(index as usize), out.get_mut(index as usize))
                && let Some(&gpu) = cx.assets().mesh(key.mesh)
                && let Some((group, maps)) = materials.groups(&key.textures)
            {
                *out = Some(Batch {
                    key,
                    gpu,
                    before: None,
                    group,
                    maps,
                    wire: None,
                    impostor: None,
                });
            }
        }
    }
}
