//! Deterministic cache, cluster and first-use ordering followed by stream packing.

use super::{AssetError, MeshData, RenderError, Vec3, check_attribute};
use half::f16;

pub(super) fn storage<T>(n: usize) -> Result<Vec<T>, RenderError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| RenderError::out_of_memory(n))?;
    Ok(v)
}

fn oct(v: Vec3) -> [i16; 2] {
    let l = v.x.abs() + v.y.abs() + v.z.abs();
    if l == 0.0 {
        return [0, 0];
    }
    let (x, y) = (v.x / l, v.y / l);
    let (x, y) = if v.z < 0.0 {
        ((1.0 - y.abs()).copysign(x), (1.0 - x.abs()).copysign(y))
    } else {
        (x, y)
    };
    [x, y].map(|n| (n * 32767.0).round() as i16)
}

/// In place of a tangent; `oct` never gives it.
const NO_TANGENT: [i16; 2] = [i16::MIN, 0];

fn unorm(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// The bytes of a mesh for its pages.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Packed {
    pub(super) vertices: Vec<u8>,
    pub(super) indices: Vec<u8>,
    /// What [`GpuMorphs`](super::GpuMorphs) says; empty without targets.
    pub(super) morphs: Vec<u8>,
}

impl MeshData {
    /// Supplies a tangent and bitangent sign per vertex. The low bit of
    /// the second octahedral component carries negative handedness.
    ///
    /// # Errors
    /// Rejects inconsistent lengths, non-finite values and invalid signs.
    pub fn with_tangents(mut self, tangents: Vec<[f32; 4]>) -> Result<Self, AssetError> {
        check_attribute("tangents", tangents.len(), self.positions.len())?;
        if tangents.iter().flatten().any(|v| !v.is_finite()) {
            return Err(AssetError::NotFinite("tangents"));
        }
        if tangents
            .iter()
            .any(|[x, y, z, w]| w.abs() != 1.0 || (*x == 0.0 && *y == 0.0 && *z == 0.0))
        {
            return Err(AssetError::InvalidTangent);
        }
        self.tangents = Some(tangents);
        Ok(self)
    }

    /// Maximum position step and absolute UV round-trip error. Use zero
    /// for either limit to force the wide layout. Defaults to 0.5 mm and
    /// half a texel at 4096 pixels per UV unit.
    #[must_use]
    pub fn with_tolerances(mut self, position: f32, uv: f32) -> Self {
        self.position_tolerance = position;
        self.uv_tolerance = uv;
        self
    }

    /// Preserve offline vertex and triangle order (also for order-sensitive draws).
    #[must_use]
    pub fn with_offline_order(mut self) -> Self {
        self.offline = true;
        self
    }

    /// Whether every level can have the compact layout: they share one. What shapes are written in is the wide one,
    /// so that a mesh with some has it from the start.
    pub(super) fn compact(&self) -> bool {
        self.morphs.is_empty() && self.levels().all(Self::fits_compact)
    }

    fn fits_compact(&self) -> bool {
        self.position_tolerance.is_finite()
            && self.position_tolerance > 0.0
            && self.uv_tolerance.is_finite()
            && self.uv_tolerance > 0.0
            && (self.max - self.min)
                .to_array()
                .iter()
                .all(|v| v / 65535.0 <= self.position_tolerance)
            && self.uvs.iter().all(|uv| {
                [uv.x, uv.y]
                    .iter()
                    .all(|&v| (f16::from_f32(v).to_f32() - v).abs() <= self.uv_tolerance)
            })
    }

    // Sort small clusters outside-in, then greedily favor post-transform cache
    // hits within each cluster. Work is bounded by the fixed cluster size.
    fn order(&self) -> Result<(Vec<usize>, Vec<u32>), RenderError> {
        let mut vertices = storage(self.positions.len())?;
        let mut indices = storage(self.indices.len())?;
        if self.offline {
            vertices.extend(0..self.positions.len());
            indices.extend_from_slice(&self.indices);
            return Ok((vertices, indices));
        }
        let center = self.min * 0.5 + self.max * 0.5;
        let mut clusters = storage(self.indices.len().div_ceil(96))?;
        for (i, chunk) in self.indices.chunks(96).enumerate() {
            let mut radius = 0.0_f32;
            for &index in chunk {
                let p = self
                    .positions
                    .get(index as usize)
                    .ok_or(RenderError::invalid("mesh", "invalid index"))?;
                let d = *p - center;
                radius = radius.max(d.dot(d));
            }
            clusters.push((radius, i, chunk));
        }
        clusters.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut remap = storage(self.positions.len())?;
        remap.resize(self.positions.len(), None);
        let mut cache = [u32::MAX; 16];
        for (_, _, chunk) in clusters {
            let mut remaining = smallvec::SmallVec::<[&[u32]; 32]>::new();
            remaining.extend(chunk.as_chunks::<3>().0.iter().map(|t| t.as_slice()));
            while !remaining.is_empty() {
                let mut best = 0;
                let mut best_score = 0;
                for (i, triangle) in remaining.iter().enumerate() {
                    let hits = triangle.iter().filter(|v| cache.contains(v)).count();
                    if hits > best_score {
                        best = i;
                        best_score = hits;
                    }
                }
                for &v in remaining.remove(best) {
                    if !cache.contains(&v) {
                        cache.rotate_right(1);
                        if let Some(first) = cache.first_mut() {
                            *first = v;
                        }
                    }
                    let slot = remap
                        .get_mut(v as usize)
                        .ok_or(RenderError::invalid("mesh", "invalid remap"))?;
                    let next = u32::try_from(vertices.len())
                        .map_err(|_| RenderError::invalid("mesh", "too many vertices"))?;
                    indices.push(*slot.get_or_insert_with(|| {
                        vertices.push(v as usize);
                        next
                    }));
                }
            }
        }
        for (i, v) in remap.iter().enumerate() {
            if v.is_none() {
                vertices.push(i);
            }
        }
        Ok((vertices, indices))
    }

    /// The streams of all levels, one after the other. Indices count from the first vertex of the
    /// finest.
    pub(super) fn pack(&self, compact: bool, stride: u64) -> Result<Packed, RenderError> {
        let (vertices, indices) = self.totals();
        let mut vb = storage(vertices.saturating_mul(stride as usize))?;
        let mut ib = storage(indices.saturating_mul(4))?;
        let mut first = 0u32;
        let morphed = !self.morphs.is_empty();
        let words = self.morph_words();
        let mut starts = storage(if morphed {
            vertices.saturating_add(1)
        } else {
            0
        })?;
        let mut entries = Vec::new();
        for mesh in self.levels() {
            let (order, order_of_indices) = mesh.order()?;
            mesh.pack_level(compact, first, (&order, order_of_indices), &mut vb, &mut ib)?;
            if morphed {
                mesh.pack_morphs(&order, words, &mut starts, &mut entries)?;
            }
            first = first.saturating_add(u32::try_from(mesh.positions.len()).unwrap_or(u32::MAX));
        }
        let mut morphs = Vec::new();
        if morphed {
            let count = entries.len().checked_div(words).unwrap_or(0);
            starts.push(u32::try_from(count).unwrap_or(u32::MAX));
            morphs = storage(starts.len().saturating_add(entries.len()).saturating_mul(4))?;
            for word in starts.iter().chain(&entries) {
                morphs.extend_from_slice(&word.to_le_bytes());
            }
        }
        Ok(Packed {
            vertices: vb,
            indices: ib,
            morphs,
        })
    }

    fn pack_level(
        &self,
        compact: bool,
        first: u32,
        (order, indices): (&[usize], Vec<u32>),
        vb: &mut Vec<u8>,
        ib: &mut Vec<u8>,
    ) -> Result<(), RenderError> {
        for index in indices {
            ib.extend_from_slice(&index.saturating_add(first).to_le_bytes());
        }
        let extent = self.max - self.min;
        let missing = || RenderError::invalid("mesh", "attribute missing during remap");
        for &i in order {
            let p = *self.positions.get(i).ok_or_else(missing)?;
            let n = *self.normals.get(i).ok_or_else(missing)?;
            let uv = *self.uvs.get(i).ok_or_else(missing)?;
            if compact {
                for (d, e) in (p - self.min).to_array().into_iter().zip(extent.to_array()) {
                    vb.extend_from_slice(&unorm(if e > 0.0 { d / e } else { 0.0 }).to_le_bytes());
                }
                vb.extend_from_slice(&0u16.to_le_bytes());
            } else {
                for v in p.to_array() {
                    vb.extend_from_slice(&v.to_le_bytes());
                }
            }
            for v in oct(n) {
                vb.extend_from_slice(&v.to_le_bytes());
            }
            for v in [uv.x, uv.y] {
                if compact {
                    vb.extend_from_slice(&f16::from_f32(v).to_le_bytes());
                } else {
                    vb.extend_from_slice(&v.to_le_bytes());
                }
            }
            let tangent = self.tangents.as_ref().and_then(|t| t.get(i));
            let [u, v] = tangent.map_or(NO_TANGENT, |&[x, y, z, sign]| {
                let [u, v] = oct(Vec3::new(x, y, z));
                [u, (v & !1) | i16::from(sign < 0.)]
            });
            vb.extend_from_slice(&u.to_le_bytes());
            vb.extend_from_slice(&v.to_le_bytes());
            if let Some(skin) = &self.skin {
                for &slot in skin.joints.get(i).ok_or_else(missing)? {
                    vb.push(u8::try_from(slot).map_err(|_| missing())?);
                }
                let mut sum = 0.0;
                let mut last = 0u16;
                for &weight in skin.weights.get(i).ok_or_else(missing)? {
                    sum += weight;
                    let cumulative = unorm(sum);
                    vb.extend_from_slice(&cumulative.saturating_sub(last).to_le_bytes());
                    last = cumulative;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn preserves_wound_triangles(tris in prop::collection::vec([0u32..32,0..32,0..32],1..100)){
            let positions=(0u16..32).map(|i|Vec3::new(f32::from(i),1.,0.)).collect();
            let data=MeshData::new(positions,tris.iter().flatten().copied().collect())?;
            let (order,indices)=data.order()?;
            let mut original=tris;
            let mut decoded=indices.as_chunks::<3>().0.iter().map(|t|t.map(|i|order[i as usize] as u32)).collect::<Vec<_>>();
            original.sort_unstable();
            decoded.sort_unstable();
            prop_assert_eq!(decoded,original);
            prop_assert_eq!(data.order()?,(order,indices));
        }
    }

    #[test]
    fn thresholds_and_skin_streams() -> Result<(), RenderError> {
        let data = MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![2, 1, 0])?
            .with_tangents(vec![[1., 0., 0., -1.]; 3])?
            .with_skin(vec![[0; 4], [1; 4], [2; 4]], vec![[0.25; 4]; 3])?;
        assert!(data.compact());
        let bytes = data.pack(true, 32)?.vertices;
        assert_eq!(bytes.len(), 96);
        assert_eq!(bytes.get(20..24), Some([2u8; 4].as_slice()));
        assert_eq!(bytes.get(18).map(|b| b & 1), Some(1));
        assert!(!data.clone().with_tolerances(0., 1.).compact());
        assert!(
            !data
                .with_uvs(vec![pragma_math::Vec2::new(123.456, 0.); 3])?
                .compact()
        );
        Ok(())
    }
}
