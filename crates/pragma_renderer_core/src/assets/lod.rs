//! Levels of detail in mesh data (DECISIONS.md #92).

use super::{AssetError, MeshData, bounds_of};
use pragma_math::Vec3;

/// A coarser version of a mesh for objects that are small in a view: see
/// [`MeshData::with_lods`]. The caller makes it; the renderer does not simplify meshes.
///
/// ```
/// use pragma_renderer_core::{MeshData, MeshLod};
///
/// let coarse = MeshLod::new(MeshData::sphere(1.0, 12, 8)?);
/// // 16 pixels for each triangle: about 52 pixels across.
/// assert!((coarse.pixels() - 51.8).abs() < 0.1);
/// assert_eq!(coarse.below(30.0).pixels(), 30.0);
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct MeshLod {
    pub(super) mesh: MeshData,
    pub(super) below: f32,
}

impl MeshLod {
    /// The square pixels that a triangle gets, by default, where its level starts.
    const TRIANGLE: f32 = 16.0;

    /// A level that is drawn below a size that suits its triangles: where the square of the
    /// object's size in pixels is 16 times their number.
    #[must_use]
    pub fn new(mesh: MeshData) -> Self {
        let below = pragma_math::scalar::sqrt(mesh.triangle_count() as f32 * Self::TRIANGLE);
        Self { mesh, below }
    }

    /// The same, drawn when the object's bounding sphere is less than `pixels` across in the view.
    #[must_use]
    pub const fn below(mut self, pixels: f32) -> Self {
        self.below = pixels;
        self
    }

    /// Below which size it is drawn, in pixels across.
    #[must_use]
    pub const fn pixels(&self) -> f32 {
        self.below
    }

    /// Its mesh.
    #[must_use]
    pub const fn mesh(&self) -> &MeshData {
        &self.mesh
    }
}

pub(super) const OTHER_MORPHS: &str = "another number of morph targets than level 0";
const MOVED: &str = "a mesh with a skin or morph targets has no impostor";

impl MeshData {
    /// The most levels of detail that a mesh has, the finest included.
    pub const MAX_LODS: usize = 8;

    /// The mesh with coarser levels, from fine to coarse, for objects that are small in a view. The
    /// mesh itself is the finest level. Replaces levels it had.
    ///
    /// All levels share the material, the vertex layout (compact only if every level can be) and
    /// the joints of a skin. Tolerances and vertex order are each level's own. The [bounds] then
    /// contain every level.
    ///
    /// [bounds]: Self::bounds
    ///
    /// # Errors
    ///
    /// [`AssetError::Lod`] with the first level that breaks a rule: at most [`Self::MAX_LODS`]
    /// levels, none with levels of its own, fewer triangles and a smaller size from level to level,
    /// sizes finite and positive, all levels with a skin or none, and with as
    /// many [morph targets](Self::with_morphs).
    /// [`AssetError::TooManyVertices`] when all of them together have more vertices than 32-bit
    /// indices can name.
    ///
    /// ```
    /// use pragma_renderer_core::{AssetError, MeshData, MeshLod};
    ///
    /// let ball = |sectors| MeshData::sphere(1.0, sectors, sectors / 2);
    /// let mesh = ball(64)?.with_lods(vec![
    ///     MeshLod::new(ball(32)?).below(200.0),
    ///     MeshLod::new(ball(12)?).below(50.0),
    /// ])?;
    /// assert_eq!(mesh.lods().len(), 2);
    ///
    /// // The coarse level comes last.
    /// let wrong = ball(12)?.with_lods(vec![MeshLod::new(ball(32)?)]);
    /// assert!(matches!(wrong, Err(AssetError::Lod { level: 1, .. })));
    /// # Ok::<(), AssetError>(())
    /// ```
    pub fn with_lods(mut self, mut lods: Vec<MeshLod>) -> Result<Self, AssetError> {
        let error = |level, reason| Err(AssetError::Lod { level, reason });
        if lods.len() >= Self::MAX_LODS {
            return error(Self::MAX_LODS, "more than 8 levels");
        }
        let mut vertices = self.positions.len();
        let mut indices = self.indices.len();
        let (mut triangles, mut size) = (self.triangle_count(), f32::INFINITY);
        let (mut min, mut max) = bounds_of(&self.positions);
        for (i, lod) in lods.iter().enumerate() {
            let level = i.saturating_add(1);
            if !lod.mesh.lods.is_empty() || lod.mesh.impostor.is_some() {
                return error(level, "it has levels of its own");
            }
            if lod.mesh.skin.is_some() != self.skin.is_some() {
                return error(level, "some levels have a skin and some have none");
            }
            if lod.mesh.morphs.len() != self.morphs.len() {
                return error(level, OTHER_MORPHS);
            }
            if lod.mesh.triangle_count() >= triangles {
                return error(level, "not fewer triangles than the level before");
            }
            if !(lod.below.is_finite() && lod.below > 0.0) {
                return error(level, "its size is not finite and positive");
            }
            if lod.below >= size {
                return error(level, "its size is not below that of the level before");
            }
            (triangles, size) = (lod.mesh.triangle_count(), lod.below);
            vertices = vertices.saturating_add(lod.mesh.positions.len());
            indices = indices.saturating_add(lod.mesh.indices.len());
            let (lo, hi) = bounds_of(&lod.mesh.positions);
            (min, max) = (min.min(lo), max.max(hi));
        }
        if u32::try_from(vertices).is_err() {
            return Err(AssetError::TooManyVertices(vertices));
        }
        if u32::try_from(indices).is_err() {
            return error(lods.len(), "more than u32::MAX indices in all levels");
        }
        self.check_impostor(lods.len(), size)?;
        // Compact positions are fractions of the bounds, which the objects have once.
        (self.min, self.max) = (min, max);
        for lod in &mut lods {
            (lod.mesh.min, lod.mesh.max) = (min, max);
        }
        self.lods = lods;
        Ok(self)
    }

    /// The levels after the finest one, from fine to coarse.
    #[must_use]
    pub fn lods(&self) -> &[MeshLod] {
        &self.lods
    }

    /// The mesh with a last level that is a picture (DECISIONS.md #205): below `pixels` across, the renderer
    /// draws one quad with what it once saw of the coarsest mesh from many sides, lit as the mesh is and with
    /// its shadow. Where `Scene3d` draws the mesh it takes those pictures itself, once for each material.
    ///
    /// It is for things far away that are many, tens of thousands. On a GPU its fragments cost more than those of a
    /// mesh and its triangles nothing, so it pays where the coarsest mesh has some 64 triangles or more and is small:
    /// 24 pixels are a good size to begin at. Below 40 pixels a fragment reads one picture, above three. It does not pay
    /// for a few hundred things, for a coarsest mesh of a dozen triangles, and for what is full of holes, as leaves
    /// are. A picture has at most 128 texels across, so choose at most 100 pixels in any case. Until the pictures are there the coarsest mesh is drawn. That also stays for what a
    /// picture cannot show: transparent materials and material types of a program.
    ///
    /// # Errors
    ///
    /// [`AssetError::Lod`] if `pixels` is not finite and positive or not below the size of the last
    /// [level](Self::with_lods), if there are [`Self::MAX_LODS`] levels already, and for a mesh that joints or
    /// morph targets move.
    ///
    /// ```
    /// use pragma_renderer_core::{MeshData, MeshLod};
    ///
    /// let ball = MeshData::sphere(1.0, 64, 32)?
    ///     .with_lods(vec![MeshLod::new(MeshData::sphere(1.0, 16, 8)?).below(200.0)])?
    ///     .with_impostor(24.0)?;
    /// assert_eq!(ball.impostor(), Some(24.0));
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    pub fn with_impostor(mut self, pixels: f32) -> Result<Self, AssetError> {
        self.impostor = Some(pixels);
        let size = self.lods.last().map_or(f32::INFINITY, |lod| lod.below);
        self.check_impostor(self.lods.len(), size)?;
        Ok(self)
    }

    /// Below how many pixels across it is drawn as a picture, if it ever is.
    #[must_use]
    pub const fn impostor(&self) -> Option<f32> {
        self.impostor
    }

    /// Whether the impostor fits behind `lods` levels, of which the last is drawn below `size`.
    fn check_impostor(&self, lods: usize, size: f32) -> Result<(), AssetError> {
        let Some(pixels) = self.impostor else {
            return Ok(());
        };
        let level = lods.saturating_add(1);
        let error = |reason| Err(AssetError::Lod { level, reason });
        if level >= Self::MAX_LODS {
            return error("more than 8 levels");
        }
        if !(pixels.is_finite() && pixels > 0.0) {
            return error("its size is not finite and positive");
        }
        if pixels >= size {
            return error("its size is not below that of the level before");
        }
        self.check_still()
    }

    /// That nothing moves the vertices of a mesh with an impostor.
    pub(super) fn check_still(&self) -> Result<(), AssetError> {
        if self.impostor.is_some() && (self.skin.is_some() || !self.morphs.is_empty()) {
            let level = self.lods.len().saturating_add(1);
            let reason = MOVED;
            return Err(AssetError::Lod { level, reason });
        }
        Ok(())
    }

    /// Every level, the finest first.
    pub(super) fn levels(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self).chain(self.lods.iter().map(|lod| &lod.mesh))
    }

    /// The vertices and indices of all levels.
    pub(super) fn totals(&self) -> (usize, usize) {
        self.levels().fold((0, 0), |(vertices, indices), mesh| {
            (
                vertices.saturating_add(mesh.positions.len()),
                indices.saturating_add(mesh.indices.len()),
            )
        })
    }
}

/// A coarser level of a [`GpuMesh`](crate::GpuMesh), in the same buffers.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct GpuMeshLod {
    /// Its first index in the shared index page, to draw with the mesh's base vertex.
    pub first_index: u32,
    /// The number of its indices.
    pub index_count: u32,
    /// Its first vertex after the mesh's base vertex. The vertices of a level are its own, those of the next one follow.
    pub first_vertex: u32,
    /// It is drawn when the object is less than this many pixels across.
    pub below: f32,
}

impl GpuMeshLod {
    /// Its indices in the index page.
    #[must_use]
    pub const fn index_range(&self) -> std::ops::Range<u32> {
        self.first_index..self.first_index.saturating_add(self.index_count)
    }
}

/// The coarser levels of a mesh on the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(super) struct GpuLods {
    lods: [GpuMeshLod; MeshData::MAX_LODS - 1],
    count: u8,
}

impl GpuLods {
    /// The levels of `data`, whose indices start at `first_index`.
    pub(super) fn new(data: &MeshData, first_index: u32) -> Self {
        let mut out = Self::default();
        let len = |mesh: &MeshData| u32::try_from(mesh.indices.len()).unwrap_or(u32::MAX);
        let mut first = first_index.saturating_add(len(data));
        let own = |mesh: &MeshData| u32::try_from(mesh.positions.len()).unwrap_or(u32::MAX);
        let mut first_vertex = own(data);
        for (slot, lod) in out.lods.iter_mut().zip(&data.lods) {
            *slot = GpuMeshLod {
                first_index: first,
                index_count: len(&lod.mesh),
                first_vertex,
                below: lod.below,
            };
            first = first.saturating_add(slot.index_count);
            first_vertex = first_vertex.saturating_add(own(&lod.mesh));
            out.count = out.count.saturating_add(1);
        }
        out
    }

    pub(super) fn get(&self) -> &[GpuMeshLod] {
        self.lods.get(..usize::from(self.count)).unwrap_or_default()
    }
}

/// The joint bounds of two levels together.
pub(super) fn join_bounds(into: &mut Vec<Option<(Vec3, Vec3)>>, other: Vec<Option<(Vec3, Vec3)>>) {
    if into.len() < other.len() {
        into.resize(other.len(), None);
    }
    for (into, other) in into.iter_mut().zip(other) {
        *into = match (*into, other) {
            (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
            (one, None) | (None, one) => one,
        };
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::super::packing::Packed;
    use super::*;
    use crate::RenderError;

    fn ball(sectors: u32) -> MeshData {
        MeshData::sphere(1.0, sectors, sectors / 2).unwrap()
    }

    fn skinned(mesh: MeshData, joint: u16) -> MeshData {
        let len = mesh.positions.len();
        mesh.with_skin(vec![[joint, 0, 0, 0]; len], vec![[1.0, 0.0, 0.0, 0.0]; len])
            .unwrap()
    }

    #[test]
    fn levels_that_break_a_rule_are_typed_errors() {
        let level = |lods| match ball(32).with_lods(lods) {
            Err(AssetError::Lod { level, reason }) => (level, reason),
            other => panic!("{other:?}"),
        };
        let lod = |sectors| MeshLod::new(ball(sectors));
        assert_eq!(level(vec![lod(32)]).0, 1);
        assert_eq!(level(vec![lod(16), lod(20)]).0, 2);
        assert_eq!(level(vec![lod(16).below(50.0), lod(8).below(50.0)]).0, 2);
        for pixels in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(level(vec![lod(16).below(pixels)]).0, 1);
        }
        let nested = ball(16).with_lods(vec![lod(8)]).unwrap();
        assert!(level(vec![MeshLod::new(nested)]).1.contains("its own"));
        assert!(
            level(vec![MeshLod::new(skinned(ball(8), 0))])
                .1
                .contains("skin")
        );
        let many = (0..8).map(|i| lod(24 - i)).collect();
        assert_eq!(level(many).0, 8);
        let most = (0..7).map(|i| lod(24 - i * 2)).collect();
        assert_eq!(ball(32).with_lods(most).unwrap().lods().len(), 7);
        // A skin that comes after the levels.
        let mesh = ball(16).with_lods(vec![lod(8)]).unwrap();
        let len = mesh.positions.len();
        let late = mesh.with_skin(vec![[0; 4]; len], vec![[0.25; 4]; len]);
        assert!(matches!(late, Err(AssetError::Lod { level: 1, .. })));
    }

    #[test]
    fn an_impostor_is_the_last_level() {
        let reason = |mesh: Result<MeshData, AssetError>| match mesh {
            Err(AssetError::Lod { level, reason }) => (level, reason),
            other => panic!("{other:?}"),
        };
        let with = |lods| ball(32).with_lods(lods).unwrap();
        let lod = |sectors, pixels| MeshLod::new(ball(sectors)).below(pixels);
        for pixels in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(reason(ball(16).with_impostor(pixels)).0, 1);
        }
        let two = with(vec![lod(16, 50.0)]);
        assert_eq!(reason(two.clone().with_impostor(50.0)).0, 2);
        let two = two.with_impostor(40.0).unwrap();
        assert_eq!(two.impostor(), Some(40.0));
        // In the other order as well.
        assert_eq!(reason(two.clone().with_lods(vec![lod(16, 30.0)])).0, 2);
        assert!(reason(with(vec![]).with_lods(vec![MeshLod::new(two.clone())])).0 == 1);
        let most = (0..7).map(|i| lod(24 - i * 2, 99.0 - i as f32)).collect();
        assert_eq!(reason(with(most).with_impostor(1.0)).0, 8);
        assert_eq!(reason(skinned(ball(8), 0).with_impostor(9.0)).1, MOVED);
        let len = two.positions.len();
        let one = ball(16).with_impostor(9.0).unwrap();
        let of_one = one.positions.len();
        let late = one.with_skin(vec![[0; 4]; of_one], vec![[0.25; 4]; of_one]);
        assert_eq!(reason(late).1, MOVED);
        assert_ne!(len, 0);
        assert_ne!(two.content_hash(), with(vec![lod(16, 50.0)]).content_hash());
    }

    #[test]
    fn all_levels_share_layout_bounds_and_buffers() -> Result<(), RenderError> {
        let shift = |mesh: MeshData, by| {
            let positions = mesh.positions.iter().map(|p| *p + by).collect();
            MeshData::new(positions, mesh.indices)
        };
        let fine = ball(16);
        let coarse = shift(ball(8), Vec3::X)?;
        let mesh = fine.clone().with_lods(vec![MeshLod::new(coarse.clone())])?;
        assert_eq!(mesh.bounds(), (Vec3::splat(-1.0), Vec3::new(2.0, 1.0, 1.0)));
        assert!(mesh.compact());
        let Packed {
            vertices, indices, ..
        } = mesh.pack(true, 20)?;
        assert_eq!(vertices.len(), mesh.totals().0 * 20);
        assert_eq!(indices.len(), mesh.totals().1 * 4);
        // Each level's triangles, read back.
        let index = |i: usize| u32::from_le_bytes(indices.as_chunks::<4>().0[i]) as usize;
        let place = |i: usize| {
            let v = &vertices[i * 20..];
            let part = |a: usize| f32::from(u16::from_le_bytes([v[a], v[a + 1]])) / 65535.0;
            let (min, max) = mesh.bounds();
            min + Vec3::new(part(0), part(2), part(4)) * (max - min)
        };
        let mut first = 0;
        for level in [&fine, &coarse] {
            let sorted = |mut all: Vec<[i64; 3]>| {
                all.sort_unstable();
                all
            };
            let round = |p: Vec3| p.to_array().map(|v| (f64::from(v) * 1e3).round() as i64);
            let count = level.indices.len();
            let got = (first..first + count).map(|i| place(index(i)));
            let want = level.indices.iter().map(|i| level.positions[*i as usize]);
            let (got, want): (Vec<_>, Vec<_>) = (got.collect(), want.collect());
            assert!(
                sorted(got.iter().map(|p| round(*p)).collect())
                    .iter()
                    .flatten()
                    .zip(
                        sorted(want.iter().map(|p| round(*p)).collect())
                            .iter()
                            .flatten()
                    )
                    .all(|(a, b)| (a - b).abs() <= 1)
            );
            first += count;
        }
        // One level that needs wide positions makes all wide.
        let exact = MeshLod::new(coarse.with_tolerances(0.0, 1.0));
        assert!(!fine.with_lods(vec![exact])?.compact());
        Ok(())
    }

    #[test]
    fn levels_count_for_joints_and_hash() {
        let mesh = skinned(ball(16), 1);
        let hash = mesh.content_hash();
        let lods = |pixels| vec![MeshLod::new(skinned(ball(8), 3)).below(pixels)];
        let with = mesh.with_lods(lods(50.0)).unwrap();
        assert_eq!(with.required_joints(), 4);
        let bounds = with.joint_bounds();
        assert_eq!(bounds.len(), 4);
        assert!(bounds[1].is_some() && bounds[2].is_none() && bounds[3].is_some());
        let other = with.clone().with_lods(lods(60.0)).unwrap();
        assert_ne!(with.content_hash(), other.content_hash());
        // Without levels again it is what it was.
        assert_eq!(with.with_lods(Vec::new()).unwrap().content_hash(), hash);
    }
}
