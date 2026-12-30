//! Morph targets (DECISIONS.md #41, #204): how the vertices of a mesh move for a weight of 1, and that by vertex
//! for the compute pass that applies them.

use pragma_rhi::Buffer;

use super::packing::storage;
use super::{AssetError, MeshData, RenderError, Vec3, check_attribute};

/// A shape that a mesh can take in part: a smile, a clenched fist, a sail in the wind. It has the vertices that
/// move, and what a weight of 1 adds to them.
///
/// ```
/// use pragma_renderer_core::pragma_math::Vec3;
/// use pragma_renderer_core::{MeshData, MorphTarget};
///
/// let triangle = MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])?;
/// // The third vertex goes up by one.
/// let taller = MorphTarget::new(vec![2], vec![Vec3::Y])?;
/// let mesh = triangle.with_morphs(vec![taller])?;
/// assert_eq!(mesh.morphs().len(), 1);
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct MorphTarget {
    vertices: Vec<u32>,
    positions: Vec<Vec3>,
    /// Empty, or as many.
    normals: Vec<Vec3>,
    tangents: Vec<Vec3>,
}

impl MorphTarget {
    /// The target that adds `positions` to these `vertices`. Normals stay as they are without
    /// [`with_normals`](Self::with_normals).
    ///
    /// # Errors
    ///
    /// Lists that are not equally long, and values that are not finite.
    pub fn new(vertices: Vec<u32>, positions: Vec<Vec3>) -> Result<Self, AssetError> {
        check_attribute("morph target positions", positions.len(), vertices.len())?;
        finite("morph target positions", &positions)?;
        Ok(Self {
            vertices,
            positions,
            normals: Vec::new(),
            tangents: Vec::new(),
        })
    }

    /// Adds what is added to the normals of the same vertices.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_normals(mut self, normals: Vec<Vec3>) -> Result<Self, AssetError> {
        check_attribute("morph target normals", normals.len(), self.vertices.len())?;
        finite("morph target normals", &normals)?;
        self.normals = normals;
        Ok(self)
    }

    /// Adds what is added to the directions of the tangents of the same vertices. A mesh without tangents has no
    /// use for them.
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new).
    pub fn with_tangents(mut self, tangents: Vec<Vec3>) -> Result<Self, AssetError> {
        check_attribute("morph target tangents", tangents.len(), self.vertices.len())?;
        finite("morph target tangents", &tangents)?;
        self.tangents = tangents;
        Ok(self)
    }

    /// The target that makes `shape` of `mesh`, which has the same vertices in other places: those that differ in
    /// place or normal, with the differences.
    ///
    /// # Errors
    ///
    /// Another number of vertices.
    ///
    /// ```
    /// use pragma_renderer_core::{MeshData, MorphTarget};
    ///
    /// let ball = MeshData::sphere(1.0, 16, 8)?;
    /// let grown = MorphTarget::between(&ball, &MeshData::sphere(1.5, 16, 8)?)?;
    /// let ball = ball.with_morphs(vec![grown])?;
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    pub fn between(mesh: &MeshData, shape: &MeshData) -> Result<Self, AssetError> {
        check_attribute("shape", shape.positions.len(), mesh.positions.len())?;
        let mut out = Self {
            vertices: Vec::new(),
            positions: Vec::new(),
            normals: Vec::new(),
            tangents: Vec::new(),
        };
        let places = mesh.positions.iter().zip(&shape.positions);
        let normals = mesh.normals.iter().zip(&shape.normals);
        for (vertex, ((a, b), (n, m))) in (0u32..).zip(places.zip(normals)) {
            if a != b || n != m {
                out.vertices.push(vertex);
                out.positions.push(*b - *a);
                out.normals.push(*m - *n);
            }
        }
        finite("morph target positions", &out.positions)?;
        Ok(out)
    }

    /// The vertices that it moves.
    #[must_use]
    pub fn vertices(&self) -> &[u32] {
        &self.vertices
    }

    /// The least and the most that it adds to a position, zero included.
    fn reach(&self) -> (Vec3, Vec3) {
        let start = (Vec3::ZERO, Vec3::ZERO);
        let all = self.positions.iter();
        all.fold(start, |(lo, hi), by| (lo.min(*by), hi.max(*by)))
    }

    pub(super) fn hash(&self, hash: &mut crate::capture::Fnv) {
        for vertex in &self.vertices {
            hash.u32(*vertex);
        }
        for list in [&self.positions, &self.normals, &self.tangents] {
            hash.u64(list.len() as u64);
            for v in list {
                hash.f32s(&[v.x, v.y, v.z]);
            }
        }
    }
}

fn finite(what: &'static str, values: &[Vec3]) -> Result<(), AssetError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(AssetError::NotFinite(what))
    }
}

/// The morph targets of a [`GpuMesh`](crate::GpuMesh): 32-bit words in a buffer that is there for storage. For each
/// vertex of the mesh, of all its levels, the number of the first of its entries, and once more behind the last
/// one; then the entries. An entry is three `f32` for the position, the number of the target, three `f32` for the
/// normal and, if a target of the mesh has something for tangents, three for the tangent.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GpuMorphs {
    /// The buffer.
    pub buffer: Buffer,
    /// The first word in it.
    pub first_word: u32,
    /// The number of words.
    pub words: u32,
    /// The vertices of the mesh, of all its levels.
    pub vertices: u32,
    /// How many targets there are.
    pub targets: u32,
    /// The words of an entry: 7, or 10 with tangents.
    pub entry_words: u32,
}

impl MeshData {
    /// The most morph targets of a mesh.
    pub const MAX_MORPHS: usize = 256;

    /// The mesh with shapes that its instances can take in part (`Scene3dCommands::set_morph_weights`). Replaces those
    /// it had. All [levels of detail](Self::with_lods) have as many, each its own, so they get them before they are
    /// put together.
    ///
    /// The bounds stay those of the mesh without them. A mesh with targets always has the wide vertex layout, 28
    /// bytes or 40 with a skin.
    ///
    /// # Errors
    ///
    /// More than [`Self::MAX_MORPHS`], a vertex that the mesh does not have or that a target has twice.
    /// [`AssetError::Lod`] if the mesh has levels with another number.
    pub fn with_morphs(mut self, morphs: Vec<MorphTarget>) -> Result<Self, AssetError> {
        if morphs.len() > Self::MAX_MORPHS {
            return Err(AssetError::TooManyMorphs(morphs.len()));
        }
        if self
            .lods
            .iter()
            .any(|lod| lod.mesh.morphs.len() != morphs.len())
        {
            return Err(AssetError::Lod {
                level: 1,
                reason: super::lod::OTHER_MORPHS,
            });
        }
        let vertices = self.positions.len();
        let mut last = vec![usize::MAX; vertices];
        for (at, morph) in morphs.iter().enumerate() {
            for &vertex in &morph.vertices {
                match last.get_mut(vertex as usize) {
                    Some(last) if *last == at => {
                        return Err(AssetError::MorphVertexTwice { target: at, vertex });
                    }
                    Some(last) => *last = at,
                    None => {
                        return Err(AssetError::IndexOutOfRange {
                            index: vertex,
                            vertices,
                        });
                    }
                }
            }
        }
        self.morphs = morphs;
        self.check_still()?;
        Ok(self)
    }

    /// The morph targets.
    #[must_use]
    pub fn morphs(&self) -> &[MorphTarget] {
        &self.morphs
    }

    /// See [`Assets::morph_bounds`](crate::Assets::morph_bounds).
    pub(super) fn morph_bounds(&self) -> Vec<(Vec3, Vec3)> {
        let mut bounds: Vec<_> = self.morphs.iter().map(MorphTarget::reach).collect();
        for lod in &self.lods {
            for (into, morph) in bounds.iter_mut().zip(&lod.mesh.morphs) {
                let (lo, hi) = morph.reach();
                *into = (into.0.min(lo), into.1.max(hi));
            }
        }
        bounds
    }

    /// See [`GpuMorphs::entry_words`].
    pub(super) fn morph_words(&self) -> usize {
        let twist = |mesh: &Self| mesh.morphs.iter().any(|morph| !morph.tangents.is_empty());
        if self.levels().any(twist) { 10 } else { 7 }
    }

    /// Adds what [`GpuMorphs`] says of this level: `order` has its vertices as they are packed. `starts` and
    /// `entries`, of `words` each, go on from the levels before.
    pub(super) fn pack_morphs(
        &self,
        order: &[usize],
        words: usize,
        starts: &mut Vec<u32>,
        entries: &mut Vec<u32>,
    ) -> Result<(), RenderError> {
        let missing = || RenderError::invalid("morph target", "attribute missing during remap");
        let mut packed = storage(order.len())?;
        packed.resize(order.len(), 0usize);
        for (to, &from) in order.iter().enumerate() {
            *packed.get_mut(from).ok_or_else(missing)? = to;
        }
        // How many entries each vertex has, then where they start.
        let kept = |morph: &MorphTarget, at: usize| {
            let part = |list: &[Vec3]| list.get(at).copied().unwrap_or(Vec3::ZERO);
            let all = [
                part(&morph.positions),
                part(&morph.normals),
                part(&morph.tangents),
            ];
            all.iter().any(|v| *v != Vec3::ZERO).then_some(all)
        };
        let mut places = storage::<u32>(order.len().saturating_add(1))?;
        places.resize(order.len(), 0);
        for morph in &self.morphs {
            for (at, &vertex) in morph.vertices.iter().enumerate() {
                if kept(morph, at).is_some() {
                    let to = *packed.get(vertex as usize).ok_or_else(missing)?;
                    let count = places.get_mut(to).ok_or_else(missing)?;
                    *count = count.saturating_add(1);
                }
            }
        }
        let count = entries.len().checked_div(words).unwrap_or(0);
        let mut next = u32::try_from(count).unwrap_or(u32::MAX);
        for place in &mut places {
            let count = std::mem::replace(place, next);
            starts.push(next);
            next = next.saturating_add(count);
        }
        let len = (next as usize).saturating_mul(words);
        entries
            .try_reserve(len.saturating_sub(entries.len()))
            .map_err(|_| RenderError::out_of_memory(len))?;
        entries.resize(len, 0);
        for (target, morph) in (0u32..).zip(&self.morphs) {
            for (at, &vertex) in morph.vertices.iter().enumerate() {
                let Some([p, n, t]) = kept(morph, at) else {
                    continue;
                };
                let to = *packed.get(vertex as usize).ok_or_else(missing)?;
                let place = places.get_mut(to).ok_or_else(missing)?;
                let first = (*place as usize).saturating_mul(words);
                *place = place.saturating_add(1);
                let out = entries.get_mut(first..first.saturating_add(words));
                let all = [
                    p.x,
                    p.y,
                    p.z,
                    f32::from_bits(target),
                    n.x,
                    n.y,
                    n.z,
                    t.x,
                    t.y,
                    t.z,
                ];
                for (out, value) in out.ok_or_else(missing)?.iter_mut().zip(all) {
                    *out = value.to_bits();
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::MeshLod;

    #[test]
    fn wrong_targets_are_typed_errors() {
        let mesh = || MeshData::cube(1.0).unwrap();
        let up = |vertices: Vec<u32>| {
            let by = vec![Vec3::Y; vertices.len()];
            MorphTarget::new(vertices, by).unwrap()
        };
        assert!(MorphTarget::new(vec![0], vec![]).is_err());
        assert!(MorphTarget::new(vec![0], vec![Vec3::NAN]).is_err());
        assert!(up(vec![0]).with_normals(vec![Vec3::X; 2]).is_err());
        let error = |morphs| mesh().with_morphs(morphs).unwrap_err();
        assert!(matches!(
            error(vec![up(vec![99])]),
            AssetError::IndexOutOfRange { index: 99, .. }
        ));
        assert!(matches!(
            error(vec![up(vec![1]), up(vec![0, 2, 0])]),
            AssetError::MorphVertexTwice {
                target: 1,
                vertex: 0
            }
        ));
        assert!(matches!(
            error(vec![up(vec![0]); 257]),
            AssetError::TooManyMorphs(257)
        ));
        let ball = |n: u32, morphs| {
            let ball = MeshData::sphere(1.0, n, n).unwrap();
            ball.with_morphs(vec![up(vec![0]); morphs]).unwrap()
        };
        let level = MeshLod::new(ball(8, 1)).below(9.0);
        assert!(ball(16, 2).with_lods(vec![level.clone()]).is_err());
        let both = ball(16, 1).with_lods(vec![level]).unwrap();
        assert!(both.with_morphs(vec![]).is_err());
    }

    /// Every vertex finds its own entries, whatever order it was packed in, in every level.
    #[test]
    fn entries_follow_their_vertices() {
        let ball = |n: u32| {
            let ball = MeshData::sphere(1.0, n, n).unwrap();
            let count = ball.positions().len() as u32;
            // A target for all, with nothing in it for every third; one for a few.
            let all = (0..count).map(|i| {
                if i % 3 == 0 {
                    Vec3::ZERO
                } else {
                    Vec3::ONE * i as f32
                }
            });
            let all = MorphTarget::new((0..count).collect(), all.collect()).unwrap();
            let few = MorphTarget::new(vec![5, 2], vec![Vec3::X, Vec3::Z]).unwrap();
            let few = few
                .with_normals(vec![Vec3::new(0.5, -1.0, 2.0); 2])
                .unwrap();
            ball.with_morphs(vec![all, few]).unwrap()
        };
        let mesh = ball(12)
            .with_lods(vec![MeshLod::new(ball(6)).below(9.0)])
            .unwrap();
        let (mut starts, mut entries) = (Vec::new(), Vec::new());
        let mut wanted = Vec::new();
        for level in mesh.levels() {
            let count = level.positions.len();
            let order: Vec<_> = (0..count).rev().collect();
            level
                .pack_morphs(&order, 7, &mut starts, &mut entries)
                .unwrap();
            for &vertex in &order {
                let mut own = Vec::new();
                if vertex % 3 != 0 {
                    own.push((0, (vertex as f32).to_bits(), 0));
                }
                if vertex == 5 || vertex == 2 {
                    let x = if vertex == 5 { 1.0f32 } else { 0.0 };
                    own.push((1, x.to_bits(), 0.5f32.to_bits()));
                }
                wanted.push(own);
            }
        }
        starts.push((entries.len() / 7) as u32);
        assert_eq!(starts.len(), wanted.len() + 1);
        for (range, wanted) in starts.windows(2).zip(&wanted) {
            let range = range[0] as usize * 7..range[1] as usize * 7;
            let found: Vec<_> = entries[range]
                .as_chunks::<7>()
                .0
                .iter()
                .map(|e| (e[3], e[0], e[4]))
                .collect();
            assert_eq!(&found, wanted);
        }
        let bounds = mesh.morph_bounds();
        assert_eq!(bounds[1], (Vec3::ZERO, Vec3::new(1.0, 0.0, 1.0)));
        let most = ball(12).positions.len() as f32 - 1.0;
        assert!(bounds[0].1.x >= most - 1.0);
    }
}
