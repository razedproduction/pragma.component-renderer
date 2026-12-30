//! Assets as decoded, validated data: meshes, images, materials; their GPU copies.

use pragma_math::{Vec2, Vec3};

mod lod;
mod mips;
mod morph;
mod packing;
pub use lod::{GpuMeshLod, MeshLod};
pub use morph::{GpuMorphs, MorphTarget};
use pragma_rhi::{
    AddressMode, Buffer, Device, Extent3d, FilterMode, IndexFormat, Sampler, SamplerDescriptor,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureDescriptor, TextureFormat,
    TextureUsages, TextureView, TextureViewDescriptor, VertexAttribute, VertexBufferLayout,
    VertexFormat, VertexStepMode,
};

use crate::uploads::Uploads;
use crate::{IdTable, LinearRgba, MaterialId, MeshId, RenderError, TextureId};

/// How a mesh or image survives device loss.
///
/// ```
/// use pragma_renderer_core::{ImageData, ImageFormat, Retention};
/// let data = ImageData::new(ImageFormat::R8Unorm, 1, 1, vec![7])?.with_retention(Retention::Reload);
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Retention {
    /// Retain the decoded source and restore it automatically.
    #[default]
    KeepCpuCopy,
    /// Discard the source after upload. The engine supplies it again at the same ID.
    Reload,
}

/// An asset awaiting replacement after recovery.
///
/// ```
/// # use pragma_renderer_core::{FrameReport, ReloadAsset};
/// # fn reload(report:&FrameReport) {
/// for asset in &report.reload {
///     if let ReloadAsset::Texture(id) = asset { println!("reload {id:?}"); }
/// }
/// # }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReloadAsset {
    /// Supply data with [`crate::SceneCommands::replace_mesh`].
    Mesh(MeshId),
    /// Supply data with [`crate::SceneCommands::replace_texture`].
    Texture(TextureId),
}

/// Why asset data failed validation. Data is validated when it is built ([`MeshData::new`],
/// [`ImageData::new`]), so a command that carries it cannot fail later for its content.
///
/// ```
/// use pragma_renderer_core::{AssetError, MeshData};
/// use pragma_renderer_core::pragma_math::Vec3;
///
/// let result = MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 3]);
/// assert!(matches!(result, Err(AssetError::IndexOutOfRange { index: 3, vertices: 3, .. })));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AssetError {
    /// Tangent directions must be nonzero and handedness must be ±1.
    #[error("invalid tangent")]
    InvalidTangent,
    /// A weight is outside 0..=1 or the sum differs from one by more than 0.0001.
    #[error("invalid skin weights at vertex {0}")]
    InvalidWeights(usize),
    /// The joint count or a vertex index exceeds the draw palette.
    #[error("invalid joint palette or slot {0}")]
    InvalidPalette(usize),
    /// A mesh without vertices or triangles.
    #[error("the mesh has no {0}")]
    Empty(&'static str),
    /// The index count is not a multiple of three.
    #[error("{0} indices do not form whole triangles")]
    PartialTriangle(usize),
    /// An index names a vertex that does not exist.
    #[error("index {index} is out of range of {vertices} vertices")]
    #[non_exhaustive]
    IndexOutOfRange {
        /// The index.
        index: u32,
        /// The vertex count.
        vertices: usize,
    },
    /// More morph targets than [`MeshData::MAX_MORPHS`].
    #[error("{0} morph targets, at most 256 are possible")]
    TooManyMorphs(usize),
    /// A morph target names a vertex twice.
    #[error("morph target {target} has vertex {vertex} twice")]
    #[non_exhaustive]
    MorphVertexTwice {
        /// The target.
        target: usize,
        /// The vertex.
        vertex: u32,
    },
    /// A per-vertex attribute has another length than the positions.
    #[error("{attribute} has {len} values for {vertices} vertices")]
    #[non_exhaustive]
    AttributeLength {
        /// The attribute.
        attribute: &'static str,
        /// Its length.
        len: usize,
        /// The vertex count.
        vertices: usize,
    },
    /// A value is NaN or infinite.
    #[error("{0} contains a value that is not finite")]
    NotFinite(&'static str),
    /// More vertices than 32-bit indices can name.
    #[error("{0} vertices exceed the 32-bit index range")]
    TooManyVertices(usize),
    /// The last instance of a group would have a number beyond 32 bits.
    #[error("{0} instances exceed the 32-bit index range")]
    TooManyInstances(usize),
    /// A level of detail breaks a rule of [`MeshData::with_lods`]. Level 0 is the finest.
    #[error("level of detail {level}: {reason}")]
    #[non_exhaustive]
    Lod {
        /// The level.
        level: usize,
        /// The rule.
        reason: &'static str,
    },
    /// An image with a zero or too large extent or mip count.
    #[error("invalid image extent {width}x{height} with {mip_levels} mip levels")]
    #[non_exhaustive]
    ImageExtent {
        /// The width.
        width: u32,
        /// The height.
        height: u32,
        /// The mip level count.
        mip_levels: u32,
    },
    /// A primitive shape's parameter is not finite or not positive, or a tessellation count is
    /// out of its range ([`MeshData::cube`], [`MeshData::sphere`], [`MeshData::plane`]).
    #[error("invalid primitive shape parameter `{parameter}`")]
    #[non_exhaustive]
    InvalidShape {
        /// The parameter.
        parameter: &'static str,
    },
    /// The image's bytes do not match its format, extent and mip levels.
    #[error("the image has {actual} bytes, {expected} expected")]
    #[non_exhaustive]
    ImageSize {
        /// The bytes needed.
        expected: u64,
        /// The bytes given.
        actual: u64,
    },
}

/// Mesh data: positions, optional normals and texture coordinates, triangle indices —
/// validated when built (DECISIONS.md #14, architecture §11). Decoding files is the engine's.
///
/// Missing normals are computed (area-weighted, smooth); missing texture coordinates are zero.
///
/// ```
/// use pragma_renderer_core::MeshData;
/// use pragma_renderer_core::pragma_math::Vec3;
///
/// let triangle = MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])?;
/// assert_eq!(triangle.triangle_count(), 1);
/// assert_eq!(triangle.normals()[0], Vec3::Z); // counter-clockwise faces +Z
/// assert_eq!(triangle.bounds(), (Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0)));
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct MeshData {
    prepared: Option<packing::Packed>,
    tangents: Option<Vec<[f32; 4]>>,
    position_tolerance: f32,
    uv_tolerance: f32,
    offline: bool,
    retention: Retention,
    skin: Option<Skin>,
    morphs: Vec<MorphTarget>,
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    indices: Vec<u32>,
    min: Vec3,
    max: Vec3,
    /// The levels after this one; all have the same bounds.
    lods: Vec<MeshLod>,
    /// Below which size it is drawn as a picture.
    impostor: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
struct Skin {
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
}

impl MeshData {
    fn stride(&self, compact: bool) -> u64 {
        match (compact, self.skin.is_some()) {
            (true, false) => GpuMesh::VERTEX_STRIDE,
            (true, true) => GpuMesh::SKIN_STRIDE,
            (false, false) => GpuMesh::WIDE_STRIDE,
            (false, true) => GpuMesh::WIDE_SKIN_STRIDE,
        }
    }

    pub(crate) fn prepare_upload(mut self) -> Result<Self, RenderError> {
        let compact = self.compact();
        self.prepared = Some(self.pack(compact, self.stride(compact))?);
        Ok(self)
    }

    /// Selects the device-loss policy. Defaults to [`Retention::KeepCpuCopy`].
    #[must_use]
    pub fn with_retention(mut self, retention: Retention) -> Self {
        self.retention = retention;
        self
    }

    /// Maximum matrices per instance. A draw must fit in one storage window.
    pub const MAX_JOINTS: usize = 256;

    /// Attach four palette slots and weights per vertex in mesh order.
    /// The draw needs a matrix for every referenced slot, including zero-weight lanes.
    ///
    /// # Errors
    ///
    /// Reject mismatched lengths, slots outside 0..256, non-finite or negative
    /// weights and sums outside 1 ± 0.0001. Normalize accepted weights once. A mesh whose
    /// [levels](Self::with_lods) have no skin gets none either.
    pub fn with_skin(
        mut self,
        joints: Vec<[u16; 4]>,
        mut weights: Vec<[f32; 4]>,
    ) -> Result<Self, AssetError> {
        check_attribute("joints", joints.len(), self.positions.len())?;
        check_attribute("weights", weights.len(), self.positions.len())?;
        if let Some(&slot) = joints
            .iter()
            .flatten()
            .find(|&&j| usize::from(j) >= Self::MAX_JOINTS)
        {
            return Err(AssetError::InvalidPalette(usize::from(slot)));
        }
        for (i, lanes) in weights.iter_mut().enumerate() {
            let sum = lanes.iter().sum::<f32>();
            if !lanes.iter().all(|w| (0.0..=1.0).contains(w)) || (sum - 1.0).abs() > 0.0001 {
                return Err(AssetError::InvalidWeights(i));
            }
            for w in lanes {
                *w /= sum;
            }
        }
        if self.skin.is_none() && !self.lods.is_empty() {
            return Err(AssetError::Lod {
                level: 1,
                reason: "some levels have a skin and some have none",
            });
        }
        self.skin = Some(Skin { joints, weights });
        self.check_still()?;
        Ok(self)
    }

    /// A mesh of `positions` and counter-clockwise triangles `indices`; normals are computed.
    ///
    /// # Errors
    ///
    /// [`AssetError`] when there are no vertices or triangles, an index is out of range, the
    /// index count is not a multiple of 3, or a position is not finite.
    pub fn new(positions: Vec<Vec3>, indices: Vec<u32>) -> Result<Self, AssetError> {
        if positions.is_empty() {
            return Err(AssetError::Empty("vertices"));
        }
        if indices.is_empty() {
            return Err(AssetError::Empty("triangles"));
        }
        if u32::try_from(positions.len()).is_err() {
            return Err(AssetError::TooManyVertices(positions.len()));
        }
        if !indices.len().is_multiple_of(3) {
            return Err(AssetError::PartialTriangle(indices.len()));
        }
        if let Some(&index) = indices.iter().find(|&&i| i as usize >= positions.len()) {
            return Err(AssetError::IndexOutOfRange {
                index,
                vertices: positions.len(),
            });
        }
        if !positions.iter().all(|p| p.is_finite()) {
            return Err(AssetError::NotFinite("positions"));
        }
        let (min, max) = bounds_of(&positions);
        let normals = smooth_normals(&positions, &indices);
        let uvs = vec![Vec2::ZERO; positions.len()];
        Ok(Self {
            retention: Retention::default(),
            prepared: None,
            tangents: None,
            position_tolerance: 0.0005,
            uv_tolerance: 1.0 / 8192.0,
            offline: false,
            skin: None,
            morphs: Vec::new(),
            positions,
            normals,
            uvs,
            indices,
            min,
            max,
            lods: Vec::new(),
            impostor: None,
        })
    }

    /// The mesh with the given per-vertex normals (normalized here).
    ///
    /// # Errors
    ///
    /// [`AssetError::AttributeLength`] or [`AssetError::NotFinite`].
    pub fn with_normals(mut self, normals: Vec<Vec3>) -> Result<Self, AssetError> {
        check_attribute("normals", normals.len(), self.positions.len())?;
        if !normals.iter().all(|n| n.is_finite()) {
            return Err(AssetError::NotFinite("normals"));
        }
        self.normals = normals
            .into_iter()
            .map(|n| n.normalize_or(Vec3::Y))
            .collect();
        Ok(self)
    }

    /// The mesh with per-vertex texture coordinates.
    ///
    /// # Errors
    ///
    /// [`AssetError::AttributeLength`] or [`AssetError::NotFinite`].
    pub fn with_uvs(mut self, uvs: Vec<Vec2>) -> Result<Self, AssetError> {
        check_attribute("uvs", uvs.len(), self.positions.len())?;
        if !uvs.iter().all(|uv| uv.is_finite()) {
            return Err(AssetError::NotFinite("uvs"));
        }
        self.uvs = uvs;
        Ok(self)
    }

    /// An axis-aligned cube of edge `size` centred on the origin: 24 vertices with per-face
    /// normals and texture coordinates (each face maps the whole texture), 12 triangles.
    ///
    /// # Errors
    ///
    /// [`AssetError::InvalidShape`] when `size` is not finite and positive.
    ///
    /// ```
    /// use pragma_renderer_core::MeshData;
    /// use pragma_renderer_core::pragma_math::Vec3;
    ///
    /// let cube = MeshData::cube(2.0)?;
    /// assert_eq!((cube.positions().len(), cube.triangle_count()), (24, 12));
    /// assert_eq!(cube.bounds(), (Vec3::splat(-1.0), Vec3::splat(1.0)));
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    pub fn cube(size: f32) -> Result<Self, AssetError> {
        Self::cuboid(Vec3::splat(size))
    }

    /// An axis-aligned box of extent `size` centred on the origin, laid out as [`Self::cube`].
    ///
    /// # Errors
    ///
    /// [`AssetError::InvalidShape`] when a component of `size` is not finite and positive.
    pub fn cuboid(size: Vec3) -> Result<Self, AssetError> {
        if !(size.is_finite() && size.min_element() > 0.0) {
            return Err(AssetError::InvalidShape { parameter: "size" });
        }
        let half = size * 0.5;
        let mut positions = Vec::with_capacity(24);
        let mut normals = Vec::with_capacity(24);
        let mut uvs = Vec::with_capacity(24);
        let mut indices = Vec::with_capacity(36);
        for (normal, up) in [
            (Vec3::X, Vec3::Y),
            (Vec3::NEG_X, Vec3::Y),
            (Vec3::Y, Vec3::NEG_Z),
            (Vec3::NEG_Y, Vec3::Z),
            (Vec3::Z, Vec3::Y),
            (Vec3::NEG_Z, Vec3::Y),
        ] {
            let right = up.cross(normal);
            let base = u32::try_from(positions.len()).unwrap_or(0);
            for (u, v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                positions.push((normal + right * u + up * v) * half);
                normals.push(normal);
                uvs.push(Vec2::new((u + 1.0) * 0.5, (1.0 - v) * 0.5));
            }
            indices.extend([0u32, 1, 2, 0, 2, 3].map(|i| base.saturating_add(i)));
        }
        Self::new(positions, indices)?
            .with_normals(normals)?
            .with_uvs(uvs)
    }

    /// A UV sphere of `radius` centred on the origin, with `sectors` slices around the Y axis
    /// (3 to 1024) and `stacks` from pole to pole (2 to 1024); smooth normals, texture
    /// coordinates wrapping once around (u) and from the north pole down (v).
    ///
    /// # Errors
    ///
    /// [`AssetError::InvalidShape`] when `radius` is not finite and positive or a count is out
    /// of range.
    ///
    /// ```
    /// use pragma_renderer_core::MeshData;
    ///
    /// let sphere = MeshData::sphere(0.5, 16, 8)?;
    /// assert_eq!(sphere.positions().len(), 17 * 9);
    /// assert_eq!(sphere.triangle_count(), 16 * 2 * 7);
    /// assert!(sphere.positions().iter().all(|p| (p.length() - 0.5).abs() < 1e-5));
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    pub fn sphere(radius: f32, sectors: u32, stacks: u32) -> Result<Self, AssetError> {
        if !(radius.is_finite() && radius > 0.0) {
            return Err(AssetError::InvalidShape {
                parameter: "radius",
            });
        }
        if !(3..=1024).contains(&sectors) {
            return Err(AssetError::InvalidShape {
                parameter: "sectors",
            });
        }
        if !(2..=1024).contains(&stacks) {
            return Err(AssetError::InvalidShape {
                parameter: "stacks",
            });
        }
        // Within the ranges above every count fits easily in u32 and usize.
        let columns = sectors.saturating_add(1);
        let vertex_count = (columns as usize).saturating_mul(stacks.saturating_add(1) as usize);
        let mut positions = Vec::with_capacity(vertex_count);
        let mut normals = Vec::with_capacity(vertex_count);
        let mut uvs = Vec::with_capacity(vertex_count);
        for stack in 0..=stacks {
            let v = stack as f32 / stacks as f32;
            let polar = v * std::f32::consts::PI;
            let (ring, y) = (
                pragma_math::scalar::sin(polar),
                pragma_math::scalar::cos(polar),
            );
            for sector in 0..=sectors {
                let u = sector as f32 / sectors as f32;
                let azimuth = u * std::f32::consts::TAU;
                let normal = Vec3::new(
                    ring * pragma_math::scalar::sin(azimuth),
                    y,
                    ring * pragma_math::scalar::cos(azimuth),
                );
                positions.push(normal * radius);
                normals.push(normal);
                uvs.push(Vec2::new(u, v));
            }
        }
        let mut indices = Vec::with_capacity(
            (sectors as usize)
                .saturating_mul(stacks as usize)
                .saturating_mul(6),
        );
        for stack in 0..stacks {
            let top = stack.saturating_mul(columns);
            let bottom = top.saturating_add(columns);
            for sector in 0..sectors {
                let (a, b) = (top.saturating_add(sector), bottom.saturating_add(sector));
                let (c, d) = (a.saturating_add(1), b.saturating_add(1));
                // The pole rows would give zero-area triangles: skip them.
                if stack != 0 {
                    indices.extend([a, b, c]);
                }
                if stack.saturating_add(1) != stacks {
                    indices.extend([c, b, d]);
                }
            }
        }
        Self::new(positions, indices)?
            .with_normals(normals)?
            .with_uvs(uvs)
    }

    /// A rectangle of `size` (along X and Z) in the XZ plane, centred on the origin and facing
    /// +Y: the ground of a scene. Texture coordinates map the whole texture once.
    ///
    /// # Errors
    ///
    /// [`AssetError::InvalidShape`] when a component of `size` is not finite and positive.
    ///
    /// ```
    /// use pragma_renderer_core::MeshData;
    /// use pragma_renderer_core::pragma_math::{Vec2, Vec3};
    ///
    /// let ground = MeshData::plane(Vec2::new(40.0, 20.0))?;
    /// assert_eq!(ground.triangle_count(), 2);
    /// assert!(ground.normals().iter().all(|n| *n == Vec3::Y));
    /// # Ok::<(), pragma_renderer_core::AssetError>(())
    /// ```
    pub fn plane(size: Vec2) -> Result<Self, AssetError> {
        if !(size.is_finite() && size.min_element() > 0.0) {
            return Err(AssetError::InvalidShape { parameter: "size" });
        }
        let (hx, hz) = (size.x * 0.5, size.y * 0.5);
        let positions = vec![
            Vec3::new(-hx, 0.0, hz),
            Vec3::new(hx, 0.0, hz),
            Vec3::new(hx, 0.0, -hz),
            Vec3::new(-hx, 0.0, -hz),
        ];
        let uvs = vec![
            Vec2::new(0.0, 1.0),
            Vec2::new(1.0, 1.0),
            Vec2::new(1.0, 0.0),
            Vec2::new(0.0, 0.0),
        ];
        Self::new(positions, vec![0, 1, 2, 0, 2, 3])?
            .with_normals(vec![Vec3::Y; 4])?
            .with_uvs(uvs)
    }

    /// The positions.
    #[must_use]
    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// The normals, unit length.
    #[must_use]
    pub fn normals(&self) -> &[Vec3] {
        &self.normals
    }

    /// The texture coordinates.
    #[must_use]
    pub fn uvs(&self) -> &[Vec2] {
        &self.uvs
    }

    /// The triangle indices.
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// The number of triangles.
    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// The palette length that every level can use.
    fn required_joints(&self) -> u32 {
        let joints = self.levels().filter_map(|mesh| mesh.skin.as_ref());
        joints
            .flat_map(|skin| skin.joints.iter().flatten())
            .max()
            .map_or(0, |&j| u32::from(j).saturating_add(1))
    }

    /// See [`Assets::joint_bounds`].
    fn joint_bounds(&self) -> Vec<Option<(Vec3, Vec3)>> {
        let mut bounds = self.own_joint_bounds();
        for lod in &self.lods {
            lod::join_bounds(&mut bounds, lod.mesh.own_joint_bounds());
        }
        bounds
    }

    fn own_joint_bounds(&self) -> Vec<Option<(Vec3, Vec3)>> {
        let mut bounds = Vec::new();
        let Some(skin) = &self.skin else {
            return bounds;
        };
        // Positions may be stored as fractions of the bounds, rounded.
        let step = (self.max - self.min) * 1.0e-5;
        for ((position, joints), weights) in
            self.positions.iter().zip(&skin.joints).zip(&skin.weights)
        {
            let (lo, hi) = (*position - step, *position + step);
            for (&joint, &weight) in joints.iter().zip(weights) {
                let joint = usize::from(joint);
                if bounds.len() <= joint {
                    bounds.resize(joint.saturating_add(1), None);
                }
                if weight > 0.0
                    && let Some(bounds) = bounds.get_mut(joint)
                {
                    *bounds = Some(bounds.map_or((lo, hi), |(min, max): (Vec3, Vec3)| {
                        (min.min(lo), max.max(hi))
                    }));
                }
            }
        }
        bounds
    }

    /// The axis-aligned bounds of the positions in every level: `(min, max)`.
    #[must_use]
    pub const fn bounds(&self) -> (Vec3, Vec3) {
        (self.min, self.max)
    }

    /// A content hash, for the frame capture (architecture §15).
    pub(crate) fn content_hash(&self) -> u64 {
        let mut hash = crate::capture::Fnv::new();
        hash.u32(self.retention as u32);
        hash.u64(self.positions.len() as u64);
        hash.u64(self.indices.len() as u64);
        hash.u32(u32::from(self.tangents.is_some()));
        hash.u32(u32::from(self.skin.is_some()));
        hash.f32s(&[self.position_tolerance, self.uv_tolerance]);
        hash.u32(u32::from(self.offline));
        for tangent in self.tangents.iter().flatten() {
            hash.f32s(tangent);
        }
        for p in &self.positions {
            hash.f32s(&[p.x, p.y, p.z]);
        }
        for n in &self.normals {
            hash.f32s(&[n.x, n.y, n.z]);
        }
        for uv in &self.uvs {
            hash.f32s(&[uv.x, uv.y]);
        }
        for index in &self.indices {
            hash.u32(*index);
        }
        if let Some(skin) = &self.skin {
            for (joints, weights) in skin.joints.iter().zip(&skin.weights) {
                for &j in joints {
                    hash.u32(u32::from(j));
                }
                hash.f32s(weights);
            }
        }
        if !self.morphs.is_empty() {
            hash.u64(self.morphs.len() as u64);
            for morph in &self.morphs {
                morph.hash(&mut hash);
            }
        }
        for lod in &self.lods {
            hash.f32s(&[lod.below]);
            hash.u64(lod.mesh.content_hash());
        }
        if let Some(pixels) = self.impostor {
            hash.f32s(&[pixels]);
        }
        hash.finish()
    }
}

fn bounds_of(positions: &[Vec3]) -> (Vec3, Vec3) {
    positions.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(min, max), p| (min.min(*p), max.max(*p)),
    )
}

fn check_attribute(attribute: &'static str, len: usize, vertices: usize) -> Result<(), AssetError> {
    if len == vertices {
        Ok(())
    } else {
        Err(AssetError::AttributeLength {
            attribute,
            len,
            vertices,
        })
    }
}

fn smooth_normals(positions: &[Vec3], indices: &[u32]) -> Vec<Vec3> {
    let mut normals = vec![Vec3::ZERO; positions.len()];
    for &[a, b, c] in indices.as_chunks::<3>().0 {
        let [a, b, c] = [a, b, c].map(|i| i as usize);
        let (Some(&pa), Some(&pb), Some(&pc)) =
            (positions.get(a), positions.get(b), positions.get(c))
        else {
            continue;
        };
        // Not normalized: the cross product's length weights by the triangle's area.
        let face = (pb - pa).cross(pc - pa);
        for i in [a, b, c] {
            if let Some(n) = normals.get_mut(i) {
                *n += face;
            }
        }
    }
    normals
        .into_iter()
        .map(|n| n.normalize_or(Vec3::Y))
        .collect()
}

/// The texel format of an [`ImageData`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ImageFormat {
    /// 8-bit RGBA, sRGB-encoded color (albedo, base color).
    Rgba8UnormSrgb,
    /// 8-bit RGBA, linear data (normal maps, masks).
    Rgba8Unorm,
    /// 8-bit single channel, linear.
    R8Unorm,
    /// 8-bit, two channels, linear (normal maps: x and y).
    Rg8Unorm,
    /// 16-bit float RGBA, linear (HDR images).
    Rgba16Float,
    /// Bc1RgbaUnorm compressed 4×4 blocks.
    Bc1RgbaUnorm,
    /// Bc1RgbaUnormSrgb compressed 4×4 blocks.
    Bc1RgbaUnormSrgb,
    /// Bc2RgbaUnorm compressed 4×4 blocks.
    Bc2RgbaUnorm,
    /// Bc2RgbaUnormSrgb compressed 4×4 blocks.
    Bc2RgbaUnormSrgb,
    /// Bc3RgbaUnorm compressed 4×4 blocks.
    Bc3RgbaUnorm,
    /// Bc3RgbaUnormSrgb compressed 4×4 blocks.
    Bc3RgbaUnormSrgb,
    /// Bc4RUnorm compressed 4×4 blocks.
    Bc4RUnorm,
    /// Bc4RSnorm compressed 4×4 blocks.
    Bc4RSnorm,
    /// Bc5RgUnorm compressed 4×4 blocks.
    Bc5RgUnorm,
    /// Bc5RgSnorm compressed 4×4 blocks.
    Bc5RgSnorm,
    /// Bc6hRgbUfloat compressed 4×4 blocks.
    Bc6hRgbUfloat,
    /// Bc6hRgbFloat compressed 4×4 blocks.
    Bc6hRgbFloat,
    /// Bc7RgbaUnorm compressed 4×4 blocks.
    Bc7RgbaUnorm,
    /// Bc7RgbaUnormSrgb compressed 4×4 blocks.
    Bc7RgbaUnormSrgb,
    /// Astc4x4Unorm compressed 4×4 blocks.
    Astc4x4Unorm,
    /// Astc4x4UnormSrgb compressed 4×4 blocks.
    Astc4x4UnormSrgb,
}

impl ImageFormat {
    /// Bytes per block. Uncompressed formats have one texel per block.
    #[must_use]
    pub const fn texel_size(self) -> u32 {
        self.texture_format().block_size()
    }

    /// The `pragma_rhi` format.
    #[must_use]
    pub const fn texture_format(self) -> TextureFormat {
        match self {
            Self::Rgba8UnormSrgb => TextureFormat::Rgba8UnormSrgb,
            Self::Rgba8Unorm => TextureFormat::Rgba8Unorm,
            Self::R8Unorm => TextureFormat::R8Unorm,
            Self::Rg8Unorm => TextureFormat::Rg8Unorm,
            Self::Rgba16Float => TextureFormat::Rgba16Float,
            Self::Bc1RgbaUnorm => TextureFormat::Bc1RgbaUnorm,
            Self::Bc1RgbaUnormSrgb => TextureFormat::Bc1RgbaUnormSrgb,
            Self::Bc2RgbaUnorm => TextureFormat::Bc2RgbaUnorm,
            Self::Bc2RgbaUnormSrgb => TextureFormat::Bc2RgbaUnormSrgb,
            Self::Bc3RgbaUnorm => TextureFormat::Bc3RgbaUnorm,
            Self::Bc3RgbaUnormSrgb => TextureFormat::Bc3RgbaUnormSrgb,
            Self::Bc4RUnorm => TextureFormat::Bc4RUnorm,
            Self::Bc4RSnorm => TextureFormat::Bc4RSnorm,
            Self::Bc5RgUnorm => TextureFormat::Bc5RgUnorm,
            Self::Bc5RgSnorm => TextureFormat::Bc5RgSnorm,
            Self::Bc6hRgbUfloat => TextureFormat::Bc6hRgbUfloat,
            Self::Bc6hRgbFloat => TextureFormat::Bc6hRgbFloat,
            Self::Bc7RgbaUnorm => TextureFormat::Bc7RgbaUnorm,
            Self::Bc7RgbaUnormSrgb => TextureFormat::Bc7RgbaUnormSrgb,
            Self::Astc4x4Unorm => TextureFormat::Astc4x4Unorm,
            Self::Astc4x4UnormSrgb => TextureFormat::Astc4x4UnormSrgb,
        }
    }
}

/// A decoded 2D image with its mip chain, tightly packed level after level — validated when
/// built.
///
/// ```
/// use pragma_renderer_core::{ImageData, ImageFormat};
///
/// let checker = ImageData::new(ImageFormat::Rgba8UnormSrgb, 2, 2, vec![255; 16])?;
/// assert_eq!(checker.extent(), (2, 2));
/// // A 4x4 image with its 2x2 and 1x1 levels.
/// let mipped = ImageData::with_mips(ImageFormat::R8Unorm, 4, 4, 3, vec![0; 16 + 4 + 1])?;
/// assert_eq!(mipped.mip_levels(), 3);
/// assert!(ImageData::new(ImageFormat::R8Unorm, 4, 4, vec![0; 15]).is_err());
/// # Ok::<(), pragma_renderer_core::AssetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    retention: Retention,
    format: ImageFormat,
    width: u32,
    height: u32,
    mip_levels: u32,
    bytes: Vec<u8>,
}

impl ImageData {
    /// Selects the device-loss policy. Defaults to [`Retention::KeepCpuCopy`].
    #[must_use]
    pub fn with_retention(mut self, retention: Retention) -> Self {
        self.retention = retention;
        self
    }

    /// An image of one level.
    ///
    /// # Errors
    ///
    /// [`AssetError::ImageExtent`] or [`AssetError::ImageSize`].
    pub fn new(
        format: ImageFormat,
        width: u32,
        height: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, AssetError> {
        Self::with_mips(format, width, height, 1, bytes)
    }

    /// An image with `mip_levels` levels, each half the size of the previous (at least 1).
    ///
    /// # Errors
    ///
    /// [`AssetError::ImageExtent`] for a zero extent or more levels than the extent has;
    /// [`AssetError::ImageSize`] when `bytes` is not exactly the chain's size.
    pub fn with_mips(
        format: ImageFormat,
        width: u32,
        height: u32,
        mip_levels: u32,
        bytes: Vec<u8>,
    ) -> Result<Self, AssetError> {
        let max_levels = 32u32.saturating_sub(width.max(height).leading_zeros());
        let side = format.texture_format().block_side();
        if !width.is_multiple_of(side)
            || !height.is_multiple_of(side)
            || width == 0
            || height == 0
            || mip_levels == 0
            || mip_levels > max_levels
        {
            return Err(AssetError::ImageExtent {
                width,
                height,
                mip_levels,
            });
        }
        let expected = (0..mip_levels)
            .map(|level| level_bytes(format, width, height, level))
            .fold(0u64, u64::saturating_add);
        let actual = bytes.len() as u64;
        if expected != actual {
            return Err(AssetError::ImageSize { expected, actual });
        }
        Ok(Self {
            retention: Retention::default(),
            format,
            width,
            height,
            mip_levels,
            bytes,
        })
    }

    /// The texel format.
    #[must_use]
    pub const fn format(&self) -> ImageFormat {
        self.format
    }

    /// Width and height of level 0.
    #[must_use]
    pub const fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The number of mip levels.
    #[must_use]
    pub const fn mip_levels(&self) -> u32 {
        self.mip_levels
    }

    /// The texels, level after level.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn content_hash(&self) -> u64 {
        let mut hash = crate::capture::Fnv::new();
        hash.u32(self.width);
        hash.u32(self.height);
        hash.u32(self.mip_levels);
        hash.u32(self.retention as u32);
        hash.u32(self.format as u32);
        hash.bytes(&self.bytes);
        hash.finish()
    }
}

fn level_extent(width: u32, height: u32, level: u32) -> (u32, u32) {
    (
        width.checked_shr(level).unwrap_or(0).max(1),
        height.checked_shr(level).unwrap_or(0).max(1),
    )
}

fn level_bytes(format: ImageFormat, width: u32, height: u32, level: u32) -> u64 {
    let (w, h) = level_extent(width, height, level);
    let side = format.texture_format().block_side();
    u64::from(w.div_ceil(side))
        .saturating_mul(u64::from(h.div_ceil(side)))
        .saturating_mul(u64::from(format.texel_size()))
}

/// A material: the parameters of the renderer's simple lit material (metallic-roughness;
/// the PBR tiers come later, DECISIONS.md #19). A descriptor: build it with
/// `..MaterialDesc::default()`.
///
/// ```
/// use pragma_renderer_core::{LinearRgba, MaterialDesc};
///
/// let red_plastic = MaterialDesc {
///     base_color: LinearRgba::rgb(0.8, 0.05, 0.05),
///     roughness: 0.4,
///     ..MaterialDesc::default()
/// };
/// assert_eq!(red_plastic.metallic, 0.0);
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialDesc {
    /// The base color (albedo for dielectrics, specular color for metals), a reflectance in
    /// 0..1; multiplied with the texture.
    pub base_color: LinearRgba,
    /// A base color texture (sRGB); white until it is ready, magenta if it failed.
    pub base_color_texture: Option<TextureId>,
    /// 0 for dielectrics, 1 for metals.
    pub metallic: f32,
    /// Perceptual roughness, 0 (mirror) to 1.
    pub roughness: f32,
    /// Emitted light, in nits.
    pub emissive: LinearRgba,
    /// Shade with the base color only, ignoring lights.
    pub unlit: bool,
    /// A normal map in tangent space, as in glTF 2.0: x and y in the red and green channels, 0.5 is
    /// flat, and green points up in the image. z is worked out from them, so two channels are enough
    /// ([`ImageFormat::Rg8Unorm`], [`ImageFormat::Bc5RgUnorm`]). With a third channel, highlights in
    /// the distance keep their size (DECISIONS.md #119). The format must be linear.
    ///
    /// A mesh with [`MeshData::with_tangents`] uses them; for any other, the shader works the
    /// tangents out from the texture coordinates.
    pub normal_texture: Option<TextureId>,
    /// Multiplies x and y of the normal map: 0 is flat, 1 as it is.
    ///
    /// It is stored in 16 bits, in steps of 1/4096. A scale beyond -8 or 7.9998 is drawn as that.
    pub normal_scale: f32,
    /// Roughness in the green channel and metallic in the blue one, as in glTF 2.0; multiplied with
    /// [`roughness`](Self::roughness) and [`metallic`](Self::metallic). The format must be linear.
    pub metallic_roughness_texture: Option<TextureId>,
    /// How much of the ambient light arrives, in the red channel, as in glTF 2.0. It may be the
    /// texture of metallic and roughness, which is then read once. The format must be linear.
    pub occlusion_texture: Option<TextureId>,
    /// How much of the occlusion map counts, 0 to 1.
    pub occlusion_strength: f32,
    /// A color that is multiplied with [`emissive`](Self::emissive), which therefore must not be
    /// black (sRGB, or any other format).
    pub emissive_texture: Option<TextureId>,
    /// How all the textures of the material are sampled.
    pub sampler: TextureSampler,
    /// What the alpha of [`base_color`](Self::base_color) times that of its texture means.
    pub alpha: AlphaMode,
    /// Whether a surface with [`AlphaMode::Blend`] casts a shadow, as a pattern of points that is as dense as
    /// the surface is opaque (DECISIONS.md #188). Off by default: then it casts none. For others it does nothing.
    ///
    /// The filter of the shadows makes an even gray of it, in steps of a quarter exactly and with a weak pattern
    /// of eight texels between those. The lowest tier filters less, so that the points show.
    /// [`AntiAliasing::Temporal`](crate::AntiAliasing::Temporal) takes the pattern away in both. The shadow has
    /// no color, and it falls on the surface itself as on any other.
    pub pattern_shadow: bool,
    /// A coat, sheen or grooves on top of the rest: none by default.
    pub layers: MaterialLayers,
}

/// What some materials have on top of the usual ones (DECISIONS.md #198), as in the extensions of glTF 2.0:
/// `KHR_materials_clearcoat`, `KHR_materials_anisotropy` and `KHR_materials_sheen`.
///
/// Only the highest tier shades them, and only where there are surroundings or reflection probes; elsewhere the material is drawn as
/// without. A material with a type of its own, or an unlit one, has none. Those with one of them pay for all
/// three, the others for none. Numbers outside of their range count as the nearer end, and one that is not a
/// number as 0.
///
/// ```
/// use pragma_renderer_core::{LinearRgba, MaterialDesc, MaterialLayers};
///
/// let car_paint = MaterialDesc {
///     base_color: LinearRgba::rgb(0.5, 0.01, 0.01),
///     metallic: 0.7,
///     layers: MaterialLayers {
///         clearcoat: 1.0,
///         ..MaterialLayers::default()
///     },
///     ..MaterialDesc::default()
/// };
/// assert!(!car_paint.layers.is_empty());
/// assert!(MaterialDesc::default().layers.is_empty());
/// ```
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialLayers {
    /// How much of the surface a clear coat covers, 0 to 1. It reflects as glass does, and follows the shape of
    /// the mesh, not the normal map below it.
    pub clearcoat: f32,
    /// The perceptual roughness of the coat, 0 to 1.
    pub clearcoat_roughness: f32,
    /// How much longer highlights are in one direction than across, 0 to 1: brushed metal, hair, records.
    pub anisotropy: f32,
    /// The angle from the tangent of the mesh to that direction, in radians, counter-clockwise in the image of the
    /// textures. Without tangents it follows the texture coordinates of each triangle, which shows its edges;
    /// without coordinates there is no direction, and highlights are round.
    pub anisotropy_rotation: f32,
    /// The color of the light that the fibres of a cloth send back at grazing angles; black without.
    pub sheen_color: LinearRgba,
    /// Its perceptual roughness, 0 to 1: the smaller, the narrower the rim. Below 0.07 it stays as there.
    pub sheen_roughness: f32,
}

impl Default for MaterialLayers {
    fn default() -> Self {
        Self {
            clearcoat: 0.0,
            clearcoat_roughness: 0.03,
            anisotropy: 0.0,
            anisotropy_rotation: 0.0,
            sheen_color: LinearRgba::BLACK,
            sheen_roughness: 0.5,
        }
    }
}

impl MaterialLayers {
    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let LinearRgba { r, g, b, .. } = self.sheen_color;
        let any = [self.clearcoat, self.anisotropy, r, g, b];
        !any.iter().any(|some| *some > 0.0)
    }
}

/// What the alpha of a material does (DECISIONS.md #169), as in glTF 2.0. It is that of
/// [`base_color`](MaterialDesc::base_color) times that of its texture, also for material types of one's
/// own.
///
/// ```
/// use pragma_renderer_core::{AlphaMode, LinearRgba, MaterialDesc};
///
/// let glass = MaterialDesc {
///     base_color: LinearRgba::new(0.6, 0.8, 0.9, 0.3),
///     alpha: AlphaMode::Blend,
///     ..MaterialDesc::default()
/// };
/// assert_eq!(MaterialDesc::default().alpha, AlphaMode::Opaque);
/// # let _ = glass;
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub enum AlphaMode {
    /// Nothing: the surface hides what is behind it.
    #[default]
    Opaque,
    /// Where the alpha is less than `cutoff` there is no surface: leaves, fences. It costs little more
    /// than an opaque one and needs no order.
    Mask {
        /// 0 to 1; 0.5 is usual. A value outside of that is taken as the nearer end.
        cutoff: f32,
    },
    /// The share of the light that is the surface's own; the rest comes from behind. Such objects are
    /// drawn after all opaque ones, the farthest first, by the middle of their boxes: two that go
    /// through each other are not in order everywhere. They do not write depth, and they are found
    /// by their object id where the alpha is at least 0.5.
    Blend,
}

/// What a texture shows outside of 0 to 1.
///
/// ```
/// assert_eq!(pragma_renderer_core::TextureWrap::default(), pragma_renderer_core::TextureWrap::Repeat);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum TextureWrap {
    /// The same again.
    #[default]
    Repeat,
    /// The same again, every other time mirrored.
    Mirror,
    /// The texels of the edge.
    Clamp,
}

/// How texels become pixels.
///
/// ```
/// assert_eq!(pragma_renderer_core::TextureFilter::default(), pragma_renderer_core::TextureFilter::Linear);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum TextureFilter {
    /// Between texels and between mips.
    #[default]
    Linear,
    /// The nearest texel, for pixel art; mips still blend in the distance.
    Nearest,
}

/// How the textures of a material are sampled (DECISIONS.md #120).
///
/// ```
/// use pragma_renderer_core::{MaterialDesc, TextureSampler, TextureWrap};
///
/// let floor = MaterialDesc {
///     sampler: TextureSampler { anisotropy: 8, ..TextureSampler::default() },
///     ..MaterialDesc::default()
/// };
/// assert_eq!(floor.sampler.wrap_u, TextureWrap::Repeat);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextureSampler {
    /// Along the first texture coordinate.
    pub wrap_u: TextureWrap,
    /// Along the second one.
    pub wrap_v: TextureWrap,
    /// How texels are filtered.
    pub filter: TextureFilter,
    /// The most samples along the direction in which a surface seen at an angle is squeezed: 1, 2, 4,
    /// 8 or 16, others are rounded down. More is sharper and slower. Only with
    /// [`TextureFilter::Linear`].
    pub anisotropy: u8,
}

impl Default for TextureSampler {
    fn default() -> Self {
        Self {
            wrap_u: TextureWrap::Repeat,
            wrap_v: TextureWrap::Repeat,
            filter: TextureFilter::Linear,
            anisotropy: 1,
        }
    }
}

impl TextureSampler {
    /// The one of those that look the same that stands for all of them.
    #[must_use]
    pub const fn canonical(mut self) -> Self {
        self.anisotropy = match (self.filter, self.anisotropy) {
            (TextureFilter::Nearest, _) | (_, 0 | 1) => 1,
            (_, 2 | 3) => 2,
            (_, 4..=7) => 4,
            (_, 8..=15) => 8,
            _ => 16,
        };
        self
    }

    /// The descriptor of the sampler on the device.
    #[must_use]
    pub const fn descriptor(self) -> SamplerDescriptor<'static> {
        const fn address(wrap: TextureWrap) -> AddressMode {
            match wrap {
                TextureWrap::Repeat => AddressMode::Repeat,
                TextureWrap::Mirror => AddressMode::MirrorRepeat,
                TextureWrap::Clamp => AddressMode::ClampToEdge,
            }
        }
        let canonical = self.canonical();
        let filter = match canonical.filter {
            TextureFilter::Linear => FilterMode::Linear,
            TextureFilter::Nearest => FilterMode::Nearest,
        };
        SamplerDescriptor {
            label: Some("material"),
            address_mode_u: address(canonical.wrap_u),
            address_mode_v: address(canonical.wrap_v),
            address_mode_w: AddressMode::Repeat,
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: FilterMode::Linear,
            anisotropy_clamp: canonical.anisotropy as u16,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
            compare: None,
        }
    }
}

impl Default for MaterialDesc {
    fn default() -> Self {
        Self {
            base_color: LinearRgba::rgb(0.8, 0.8, 0.8),
            base_color_texture: None,
            metallic: 0.0,
            roughness: 0.5,
            emissive: LinearRgba::BLACK,
            unlit: false,
            normal_texture: None,
            normal_scale: 1.0,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            occlusion_strength: 1.0,
            emissive_texture: None,
            sampler: TextureSampler::default(),
            alpha: AlphaMode::Opaque,
            pattern_shadow: false,
            layers: MaterialLayers::default(),
        }
    }
}

impl MaterialDesc {
    /// A lit material of `base_color`.
    #[must_use]
    pub fn lit(base_color: LinearRgba) -> Self {
        Self {
            base_color,
            ..Self::default()
        }
    }

    pub(crate) fn content_hash(&self) -> u64 {
        let mut hash = crate::capture::Fnv::new();
        hash.f32s(&self.base_color.to_array());
        hash.u64(
            self.base_color_texture
                .map_or(u64::MAX, |t| crate::ObjectId::raw(t).to_bits()),
        );
        hash.f32s(&[self.metallic, self.roughness]);
        hash.f32s(&self.emissive.to_array());
        hash.u32(u32::from(self.unlit));
        for texture in [
            self.normal_texture,
            self.metallic_roughness_texture,
            self.occlusion_texture,
            self.emissive_texture,
        ] {
            hash.u64(texture.map_or(u64::MAX, |t| crate::ObjectId::raw(t).to_bits()));
        }
        hash.f32s(&[self.normal_scale, self.occlusion_strength]);
        let sampler = self.sampler.canonical();
        hash.bytes(&[
            sampler.wrap_u as u8,
            sampler.wrap_v as u8,
            sampler.filter as u8,
            sampler.anisotropy,
        ]);
        match self.alpha {
            AlphaMode::Opaque => {}
            AlphaMode::Mask { cutoff } => hash.f32s(&[cutoff]),
            AlphaMode::Blend => hash.u32(if self.pattern_shadow { 2 } else { 1 }),
        }
        if self.layers != MaterialLayers::default() {
            let layers = &self.layers;
            hash.f32s(&[
                layers.clearcoat,
                layers.clearcoat_roughness,
                layers.anisotropy,
                layers.anisotropy_rotation,
                layers.sheen_roughness,
            ]);
            hash.f32s(&layers.sheen_color.to_array());
        }
        hash.finish()
    }
}

/// Where an asset is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AssetState {
    /// Added, not yet on the GPU; fallbacks render meanwhile.
    Pending,
    /// On the GPU.
    Ready,
    /// Its upload failed (a limit, out of memory); fallbacks render, the report has a warning.
    Failed,
}

/// A mesh on the GPU with 32-bit indices.
///
/// Its vertices have one of four layouts: [compact](Self::compact) or wide, with joints or without. The size of the mesh
/// and its texture coordinates decide between the first two, so a pipeline that draws any mesh is made for both:
/// [`vertex_layout`](Self::vertex_layout) says which one this mesh needs.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GpuMesh {
    /// True for bounds-relative UNORM positions and half UVs: a mesh of at most some metres. False for a larger one, or
    /// one whose UVs need more than halves.
    pub compact: bool,
    /// Byte stride of each packed vertex.
    pub stride: u64,
    /// Minimum palette length, zero for a static mesh. Bounds remain in bind space.
    pub required_joints: u32,
    /// The first vertex in the shared vertex page: bind the whole page and draw with this base
    /// vertex, so that meshes of one page need no other binding.
    pub base_vertex: i32,
    /// The first index in the shared index page; [`Self::index_range`] is what to draw.
    pub first_index: u32,
    /// Byte offset in the shared vertex page: `base_vertex` times `stride`. It is no aligned
    /// offset for a storage binding; bind the page and start at the base vertex.
    pub vertex_offset: u64,
    /// Length of the vertex stream, in bytes, with every level.
    pub vertex_bytes: u64,
    /// Byte offset in the shared index page.
    pub index_offset: u64,
    /// Length of the index stream, in bytes, with every level.
    pub index_bytes: u64,
    /// The vertex buffer.
    pub vertices: Buffer,
    /// The index buffer.
    pub indices: Buffer,
    /// The index format.
    pub index_format: IndexFormat,
    /// The number of indices of the finest level.
    pub index_count: u32,
    /// The mesh's bounds, `(min, max)`, in its own space.
    pub bounds: (Vec3, Vec3),
    /// Counts replacements of this mesh: changes when the data behind the id changes.
    pub revision: u64,
    /// Its morph targets, if it has some ([`MeshData::with_morphs`]).
    pub morphs: Option<GpuMorphs>,
    /// Below how many pixels across it is drawn as a picture ([`MeshData::with_impostor`]).
    pub impostor: Option<f32>,
    lods: lod::GpuLods,
}

impl GpuMesh {
    /// The levels of detail after the finest one, from fine to coarse
    /// ([`MeshData::with_lods`]).
    #[must_use]
    pub fn lods(&self) -> &[GpuMeshLod] {
        self.lods.get()
    }

    /// The indices of the finest level in the index page, to draw with [`Self::base_vertex`].
    #[must_use]
    pub const fn index_range(&self) -> std::ops::Range<u32> {
        self.first_index..self.first_index.saturating_add(self.index_count)
    }

    /// The layout of its vertices, for the pipeline that draws it: vertex buffer 0.
    ///
    /// ```
    /// use pragma_renderer_core::GpuMesh;
    ///
    /// // Of the pipelines of a feature, one for each layout, that for `mesh`.
    /// fn pipeline_of<T: Copy>(mesh: &GpuMesh, pipelines: &[(bool, bool, T)]) -> Option<T> {
    ///     let skinned = mesh.required_joints > 0;
    ///     let of = pipelines.iter().find(|(c, s, _)| (*c, *s) == (mesh.compact, skinned))?;
    ///     assert_eq!(GpuMesh::layout_of(mesh.compact, skinned), mesh.vertex_layout());
    ///     Some(of.2)
    /// }
    /// ```
    #[must_use]
    pub const fn vertex_layout(&self) -> VertexBufferLayout<'static> {
        Self::layout_of(self.compact, self.required_joints > 0)
    }

    /// The layout of compact or wide vertices, with joints or without: positions at location 0, normals at 1, UVs at 2,
    /// and with joints their indices at 3 and weights at 4. [`tangent_attribute`](Self::tangent_attribute) has what is
    /// not in it. The functions of `pragma.draw3d` take the positions of both.
    #[must_use]
    pub const fn layout_of(compact: bool, skinned: bool) -> VertexBufferLayout<'static> {
        let (array_stride, attributes): (u64, &'static [VertexAttribute]) = match (compact, skinned)
        {
            (true, false) => (Self::VERTEX_STRIDE, &Self::VERTEX_ATTRIBUTES),
            (false, false) => (Self::WIDE_STRIDE, &Self::WIDE_ATTRIBUTES),
            (true, true) => (Self::SKIN_STRIDE, &Self::SKIN_ATTRIBUTES),
            (false, true) => (Self::WIDE_SKIN_STRIDE, &Self::WIDE_SKIN_ATTRIBUTES),
        };
        VertexBufferLayout {
            array_stride,
            step_mode: VertexStepMode::Vertex,
            attributes,
        }
    }

    /// Position, normal, UV and tangent, in bytes, of a compact vertex.
    pub const VERTEX_STRIDE: u64 = 20;
    /// Compact vertex followed by u8 joints and UNORM16 weights.
    pub const SKIN_STRIDE: u64 = 32;
    /// Wide positions and UVs, retaining packed directions.
    pub const WIDE_STRIDE: u64 = 28;
    /// Wide layout with skin data.
    pub const WIDE_SKIN_STRIDE: u64 = 40;
    /// Compact vertex attributes. Tangent follows UV at byte 16.
    pub const VERTEX_ATTRIBUTES: [VertexAttribute; 3] = [
        VertexAttribute {
            format: VertexFormat::Unorm16x4,
            offset: 0,
            shader_location: 0,
        },
        VertexAttribute {
            format: VertexFormat::Snorm16x2,
            offset: 8,
            shader_location: 1,
        },
        VertexAttribute {
            format: VertexFormat::Float16x2,
            offset: 12,
            shader_location: 2,
        },
    ];
    /// Wide vertex attributes. Tangent follows UV at byte 24.
    pub const WIDE_ATTRIBUTES: [VertexAttribute; 3] = [
        VertexAttribute {
            format: VertexFormat::Float32x3,
            offset: 0,
            shader_location: 0,
        },
        VertexAttribute {
            format: VertexFormat::Snorm16x2,
            offset: 12,
            shader_location: 1,
        },
        VertexAttribute {
            format: VertexFormat::Float32x2,
            offset: 16,
            shader_location: 2,
        },
    ];
    /// Compact skinned layout.
    pub const SKIN_ATTRIBUTES: [VertexAttribute; 5] =
        Self::with_joints(Self::VERTEX_ATTRIBUTES, Self::VERTEX_STRIDE);
    /// Wide skinned layout.
    pub const WIDE_SKIN_ATTRIBUTES: [VertexAttribute; 5] =
        Self::with_joints(Self::WIDE_ATTRIBUTES, Self::WIDE_STRIDE);

    /// The attribute of the tangent, at location 5 behind those of any of the layouts: the two
    /// octahedral components of the direction, the lowest bit of the second one set where the
    /// bitangent is turned around. The first one is -32768 in a mesh without tangents.
    #[must_use]
    pub const fn tangent_attribute(compact: bool) -> VertexAttribute {
        VertexAttribute {
            format: VertexFormat::Sint16x2,
            offset: if compact { 16 } else { 24 },
            shader_location: 5,
        }
    }

    const fn with_joints([p, n, uv]: [VertexAttribute; 3], offset: u64) -> [VertexAttribute; 5] {
        [
            p,
            n,
            uv,
            VertexAttribute {
                format: VertexFormat::Uint8x4,
                offset,
                shader_location: 3,
            },
            VertexAttribute {
                format: VertexFormat::Unorm16x4,
                offset: offset.saturating_add(4),
                shader_location: 4,
            },
        ]
    }
}

/// A texture on the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GpuTexture {
    /// The texture.
    pub texture: Texture,
    /// Its default view (every mip level).
    pub view: TextureView,
    /// Counts replacements of this texture: bind groups built over an older revision must be
    /// rebuilt.
    pub revision: u64,
    /// The width of mip level 0 in pixels.
    pub width: u32,
    /// The height of mip level 0 in pixels.
    pub height: u32,
    /// Its texel format.
    pub format: TextureFormat,
}

/// The format of a render texture ([`SceneCommands::add_render_texture`](crate::SceneCommands::add_render_texture)):
/// 8-bit sRGB RGBA like an offscreen surface, so the UI path and materials sample it decoded to
/// linear.
pub const RENDER_TEXTURE_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// A **render texture**: a texture asset that views render into (the editor's viewport panels,
/// DECISIONS.md #57). It is a [`TextureId`] like any texture, so the UI path draws it as
/// `UiTexture::Asset` and materials sample it; a camera renders into it with
/// [`RenderTarget::Texture`](crate::RenderTarget::Texture). A zero size keeps the id with no GPU
/// texture (views of it are skipped, samplers see the white fallback).
///
/// ```
/// use pragma_renderer_core::RenderTextureDesc;
///
/// let panel = RenderTextureDesc::new(640, 360);
/// assert_eq!((panel.width, panel.height), (640, 360));
/// assert!(RenderTextureDesc::default().is_empty());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RenderTextureDesc {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl RenderTextureDesc {
    /// A `width` × `height` render texture.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Whether it has no pixels.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// A material as the features see it.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct MaterialEntry {
    /// The parameters.
    pub desc: MaterialDesc,
    /// Counts replacements of this material.
    pub revision: u64,
}

#[derive(Debug)]
struct MeshEntry {
    source: Option<std::sync::Arc<MeshData>>,
    state: AssetState,
    gpu: Option<GpuMesh>,
    /// By joint: the bounds of the vertices that it moves. Empty without a skin.
    joints: Vec<Option<(Vec3, Vec3)>>,
    /// By morph target: the least and the most that it adds to a position.
    morphs: Vec<(Vec3, Vec3)>,
}

#[derive(Debug)]
struct TextureEntry {
    source: Option<std::sync::Arc<ImageData>>,
    state: AssetState,
    gpu: Option<GpuTexture>,
    /// Set for a render texture.
    render: Option<RenderTextureDesc>,
}

pub(crate) type Producer =
    pragma_rhi::pragma_core::tasks::AsyncHandle<Result<AssetCommand, RenderError>>;

/// An asset command, recorded by [`SceneCommands`](crate::SceneCommands).
#[derive(Debug)]
pub(crate) enum AssetCommand {
    Produce(ReloadAsset, bool, Box<std::sync::Mutex<Producer>>),
    Mesh(MeshId, Box<MeshData>),
    ReplaceMesh(MeshId, Box<MeshData>),
    RemoveMesh(MeshId),
    Texture(TextureId, Box<ImageData>),
    ReplaceTexture(TextureId, Box<ImageData>),
    RenderTexture(TextureId, RenderTextureDesc),
    ReplaceRenderTexture(TextureId, RenderTextureDesc),
    RemoveTexture(TextureId),
    Material(MaterialId, MaterialDesc),
    ReplaceMaterial(MaterialId, MaterialDesc),
    RemoveMaterial(MaterialId),
}

/// A texture or a buffer whose handle is gone from the tables but which a feature's bind group
/// may still pin; destroyed once nothing uses it.
#[derive(Debug, Clone, Copy)]
enum Retired {
    Texture(Texture, TextureView),
}

/// Counts of changes by kind of asset ([`Assets::changes`]): added, replaced, ready, failed or
/// removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct AssetChanges {
    /// Of meshes.
    pub meshes: u64,
    /// Of textures, render textures included.
    pub textures: u64,
    /// Of materials.
    pub materials: u64,
}

impl AssetChanges {
    fn all(&mut self) {
        for count in [&mut self.meshes, &mut self.textures, &mut self.materials] {
            *count = count.wrapping_add(1);
        }
    }

    fn count(&mut self, command: &AssetCommand) {
        let count = match command {
            AssetCommand::Mesh(..)
            | AssetCommand::ReplaceMesh(..)
            | AssetCommand::RemoveMesh(_) => &mut self.meshes,
            AssetCommand::Material(..)
            | AssetCommand::ReplaceMaterial(..)
            | AssetCommand::RemoveMaterial(_) => &mut self.materials,
            AssetCommand::Texture(..)
            | AssetCommand::ReplaceTexture(..)
            | AssetCommand::RenderTexture(..)
            | AssetCommand::ReplaceRenderTexture(..)
            | AssetCommand::RemoveTexture(_) => &mut self.textures,
            // Counted when it completes.
            _ => return,
        };
        *count = count.wrapping_add(1);
    }
}

/// An upload that is in no submission yet, with what it takes to do it again.
#[derive(Debug)]
enum Unsent {
    /// The small textures that stand for others.
    Standins,
    Mesh(MeshId, u64, std::sync::Arc<MeshData>),
    Texture(TextureId, u64, std::sync::Arc<ImageData>),
}

/// The renderer's assets: GPU copies of meshes and textures, materials, fallbacks and the
/// shared samplers. Features read it through their contexts.
///
/// ```
/// use pragma_renderer_core::{MeshData, Renderer, RendererDescriptor};
/// use pragma_renderer_core::pragma_math::Vec3;
/// use pragma_renderer_core::pragma_rhi::{Instance, InstanceDescriptor};
///
/// let adapter = Instance::new(&InstanceDescriptor::null()).adapters().remove(0);
/// let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), Vec::new())?;
/// let mut commands = renderer.commands();
/// let mesh = commands.add_mesh(MeshData::new(vec![Vec3::ZERO, Vec3::X, Vec3::Y], vec![0, 1, 2])?);
/// renderer.apply(commands)?;
/// // Applied at the next frame's extract stage.
/// assert!(renderer.assets().mesh(mesh).is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Assets {
    generator: mips::Generator,
    jobs: Vec<(ReloadAsset, Producer)>,
    pool: crate::mesh_pool::MeshPool,
    meshes: IdTable<MeshId, MeshEntry>,
    textures: IdTable<TextureId, TextureEntry>,
    materials: IdTable<MaterialId, MaterialEntry>,
    black: GpuTexture,
    flat_normal: GpuTexture,
    white: GpuTexture,
    missing: GpuTexture,
    nothing: GpuTexture,
    one: GpuTexture,
    linear_repeat: Sampler,
    retired: Vec<Retired>,
    revisions: u64,
    changes: AssetChanges,
    /// What failed outside of a frame, for the next report.
    pub(crate) failures: Vec<(&'static str, RenderError)>,
    /// See [`take_undone`](Self::take_undone).
    undone: Option<AssetCommand>,
    pub(crate) uploads: Uploads,
    unsent: Vec<Unsent>,
    /// [`Uploads::sends`] when the first of `unsent` was uploaded.
    unsent_since: u64,
}

/// The width, the height and the texels of [`Assets::black`], [`Assets::flat_normal`], [`Assets::white`], of what
/// stands for a missing texture, of [`Assets::nothing`] and of [`Assets::one`].
const STANDINS: [((u32, u32), &[u8]); 6] = [
    ((1, 1), &[0, 0, 0, 255]),
    ((1, 1), &[128, 128, 255, 255]),
    ((1, 1), &[255, 255, 255, 255]),
    (
        (2, 2),
        &[
            255, 0, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 0, 255, 255,
        ],
    ),
    ((4, 1), &[0; 16]),
    ((1, 1), &[255; 4]),
];

impl Assets {
    pub(crate) fn new(
        device: &mut Device,
        shaders: &crate::ShaderLibrary,
    ) -> Result<Self, RenderError> {
        let mut uploads = Uploads::new(device);
        let [black, flat_normal, white, missing, nothing, one] = STANDINS;
        let srgb = TextureFormat::Rgba8UnormSrgb;
        let black = fallback_texture(device, "black", srgb, black)?;
        let linear = TextureFormat::Rgba8Unorm;
        let flat_normal = fallback_texture(device, "flat normal", linear, flat_normal)?;
        let white = fallback_texture(device, "white", srgb, white)?;
        let missing = fallback_texture(device, "missing", srgb, missing)?;
        let nothing = fallback_texture(device, "nothing", linear, nothing)?;
        let one = fallback_texture(device, "one", linear, one)?;
        uploads.look(device);
        let linear_repeat = device.create_sampler(&SamplerDescriptor {
            label: Some("linear repeat"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..SamplerDescriptor::default()
        })?;
        Ok(Self {
            generator: mips::Generator::new(device, shaders)?,
            jobs: Vec::new(),
            pool: Default::default(),
            meshes: IdTable::new(),
            textures: IdTable::new(),
            materials: IdTable::new(),
            black,
            flat_normal,
            white,
            missing,
            nothing,
            one,
            linear_repeat,
            retired: Vec::new(),
            revisions: 0,
            changes: AssetChanges::default(),
            failures: Vec::new(),
            undone: None,
            unsent_since: uploads.sends(),
            uploads,
            unsent: vec![Unsent::Standins],
        })
    }

    /// The GPU copy of `mesh`, once it is ready.
    #[must_use]
    pub fn mesh(&self, mesh: MeshId) -> Option<&GpuMesh> {
        self.meshes.get(mesh).and_then(|entry| entry.gpu.as_ref())
    }

    /// For every joint of a skinned `mesh` the bounds, in the mesh's space, of the vertices it
    /// moves; `None` for a joint that moves none. The box around these boxes, each moved by its
    /// joint, contains the mesh in that pose (DECISIONS.md #78). Empty for a static mesh.
    #[must_use]
    pub fn joint_bounds(&self, mesh: MeshId) -> &[Option<(Vec3, Vec3)>] {
        self.meshes
            .get(mesh)
            .map_or(&[], |entry| entry.joints.as_slice())
    }

    /// For every [morph target](MeshData::with_morphs) of `mesh` the least and the most that a weight of 1 adds to
    /// a position, in the mesh's space, zero included.
    #[must_use]
    pub fn morph_bounds(&self, mesh: MeshId) -> &[(Vec3, Vec3)] {
        self.meshes
            .get(mesh)
            .map_or(&[], |entry| entry.morphs.as_slice())
    }

    /// The state of `mesh`; `None` for an id that was never added or was removed.
    #[must_use]
    pub fn mesh_state(&self, mesh: MeshId) -> Option<AssetState> {
        self.meshes.get(mesh).map(|entry| entry.state)
    }

    /// The GPU copy of `texture`, once it is ready.
    #[must_use]
    pub fn texture(&self, texture: TextureId) -> Option<&GpuTexture> {
        self.textures
            .get(texture)
            .and_then(|entry| entry.gpu.as_ref())
    }

    /// The GPU texture of a render texture, once it has a size; `None` for an image texture.
    #[must_use]
    pub fn render_texture(&self, texture: TextureId) -> Option<&GpuTexture> {
        self.textures
            .get(texture)
            .filter(|entry| entry.render.is_some())
            .and_then(|entry| entry.gpu.as_ref())
    }

    /// Every render texture with a GPU texture, in id slot order.
    pub(crate) fn render_textures(&self) -> impl Iterator<Item = (TextureId, &GpuTexture)> {
        self.textures.iter().filter_map(|(id, entry)| {
            entry.render?;
            entry.gpu.as_ref().map(|gpu| (id, gpu))
        })
    }

    /// The state of `texture`.
    #[must_use]
    pub fn texture_state(&self, texture: TextureId) -> Option<AssetState> {
        self.textures.get(texture).map(|entry| entry.state)
    }

    /// The magenta that stands for a texture that cannot be shown.
    #[must_use]
    pub const fn missing_texture(&self) -> &GpuTexture {
        &self.missing
    }

    /// The texture to sample for `texture`: its own when ready, white while it is pending
    /// or when there is none, magenta when it failed or was removed (architecture §11).
    #[must_use]
    pub fn texture_or_fallback(&self, texture: Option<TextureId>) -> &GpuTexture {
        match texture {
            None => &self.white,
            Some(id) => match self.textures.get(id) {
                Some(TextureEntry { gpu: Some(gpu), .. }) => gpu,
                Some(TextureEntry {
                    state: AssetState::Pending,
                    ..
                }) => &self.white,
                _ => &self.missing,
            },
        }
    }

    /// The material `material`.
    #[must_use]
    pub fn material(&self, material: MaterialId) -> Option<&MaterialEntry> {
        self.materials.get(material)
    }

    /// A 1×1 opaque white texture.
    #[must_use]
    pub const fn white(&self) -> &GpuTexture {
        &self.white
    }

    /// A black fallback for emissive inputs.
    #[must_use]
    pub const fn black(&self) -> &GpuTexture {
        &self.black
    }

    /// A tangent-space +Z normal fallback.
    #[must_use]
    pub const fn flat_normal(&self) -> &GpuTexture {
        &self.flat_normal
    }

    /// Zeros in all four channels, four texels wide: for a binding that has nothing to read. It is there again when the
    /// device loses its uploads, which a texture of a feature is only after that [starts
    /// again](crate::RenderWarning::UploadsLost).
    #[must_use]
    pub const fn nothing(&self) -> &GpuTexture {
        &self.nothing
    }

    /// Ones in all four channels, for a factor that changes nothing. As [`nothing`](Self::nothing).
    #[must_use]
    pub const fn one(&self) -> &GpuTexture {
        &self.one
    }

    /// The linear-filtering, repeating sampler.
    #[must_use]
    pub const fn linear_repeat_sampler(&self) -> Sampler {
        self.linear_repeat
    }

    /// The number of live meshes, textures and materials.
    #[must_use]
    pub const fn counts(&self) -> (usize, usize, usize) {
        (self.meshes.len(), self.textures.len(), self.materials.len())
    }

    /// Makes what `old` had on a lost device on this one. What does not fit fails alone: the next frame reports it, and
    /// its source stays for [`retry`](Self::retry) and for another device.
    pub(crate) fn restore(&mut self, device: &mut Device, old: &Self) -> Result<(), RenderError> {
        self.revisions = old.revisions;
        self.changes = old.changes;
        self.changes.all();
        for (id, entry) in old.meshes.iter() {
            let source = entry.source.clone();
            let state = match (&source, entry.state) {
                (None, AssetState::Failed) => AssetState::Failed,
                _ => AssetState::Pending,
            };
            let of = source.as_deref();
            let entry = MeshEntry {
                joints: of.map(MeshData::joint_bounds).unwrap_or_default(),
                morphs: of.map(MeshData::morph_bounds).unwrap_or_default(),
                source,
                state,
                gpu: None,
            };
            self.meshes.insert(id, entry)?;
            self.make_mesh(device, id)?;
        }
        for (id, entry) in old.textures.iter() {
            let made = entry.source.is_some() || entry.render.is_some();
            let entry = TextureEntry {
                source: entry.source.clone(),
                render: entry.render,
                state: match entry.state {
                    AssetState::Failed if !made => AssetState::Failed,
                    _ => AssetState::Pending,
                },
                gpu: None,
            };
            self.textures.insert(id, entry)?;
            self.make_texture(device, id)?;
        }
        for (id, entry) in old.materials.iter() {
            self.materials.insert(id, *entry)?;
        }
        Ok(())
    }

    /// Tries what failed for want of memory once more: there may be room now.
    pub(crate) fn retry(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let failed = |state| state == AssetState::Failed;
        let meshes = self.meshes.iter();
        let meshes: Vec<_> = meshes
            .filter(|(_, e)| failed(e.state) && e.source.is_some())
            .map(|(id, _)| id)
            .collect();
        let textures = self.textures.iter();
        let textures: Vec<_> = textures
            .filter(|(_, e)| failed(e.state) && (e.source.is_some() || e.render.is_some()))
            .map(|(id, _)| id)
            .collect();
        if meshes.is_empty() && textures.is_empty() {
            return Ok(());
        }
        self.changes.all();
        for id in meshes {
            self.make_mesh(device, id)?;
        }
        for id in textures {
            self.make_texture(device, id)?;
        }
        Ok(())
    }

    /// Uploads `data` as a mesh. What was lost with an upload that fails is done again first, and then this one once
    /// more.
    fn upload_mesh(
        &mut self,
        device: &mut Device,
        data: &MeshData,
        revision: u64,
    ) -> Result<(GpuMesh, u64), RenderError> {
        match upload_mesh(&mut self.pool, device, data, revision) {
            Err(error) if error.loses_uploads() => {
                self.mend_after(device, &error)?;
                let made = upload_mesh(&mut self.pool, device, data, revision);
                self.note(device, &made);
                made
            }
            made => made,
        }
    }

    /// As [`upload_mesh`](Self::upload_mesh) for a texture.
    fn upload_texture(
        &mut self,
        device: &mut Device,
        data: &ImageData,
        revision: u64,
    ) -> Result<(GpuTexture, u64), RenderError> {
        match upload_texture(&self.generator, device, data, revision) {
            Err(error) if error.loses_uploads() => {
                self.mend_after(device, &error)?;
                let made = upload_texture(&self.generator, device, data, revision);
                self.note(device, &made);
                made
            }
            made => made,
        }
    }

    fn note<T>(&mut self, device: &Device, made: &Result<T, RenderError>) {
        if let Err(error) = made {
            self.uploads.look_after(device, error);
        }
    }

    /// Remembers an upload until it is with the GPU.
    fn wait_for(&mut self, device: &mut Device, upload: Unsent) -> Result<(), RenderError> {
        self.uploads.look(device);
        self.forget_sent();
        self.unsent
            .try_reserve(1)
            .map_err(|_| RenderError::out_of_memory(1))?;
        self.unsent.push(upload);
        self.mend(device)
    }

    /// What was uploaded before the last submission is in it.
    fn forget_sent(&mut self) {
        if self.unsent_since != self.uploads.sends() {
            self.unsent_since = self.uploads.sends();
            self.unsent.clear();
        }
    }

    pub(crate) fn mend_after(
        &mut self,
        device: &mut Device,
        error: &RenderError,
    ) -> Result<(), RenderError> {
        self.uploads.look_after(device, error);
        self.mend(device)
    }

    /// Uploads again what was lost on its way, to where it was to go. What cannot be uploaded has failed and is
    /// reported; what is lost once more waits for the next call.
    pub(crate) fn mend(&mut self, device: &mut Device) -> Result<(), RenderError> {
        self.uploads.look(device);
        for _ in 0..2 {
            if !self.uploads.take_due() {
                self.forget_sent();
                return Ok(());
            }
            // Not `forget_sent`: some may be gone with what was lost, and to upload twice harms nobody.
            self.unsent_since = self.uploads.sends();
            for upload in std::mem::take(&mut self.unsent) {
                match self.fill(device, &upload) {
                    Err(error) if error.is_device_lost() => return Err(error),
                    Err(error) if error.loses_uploads() => self.uploads.look_after(device, &error),
                    Err(error) => {
                        self.give_up(&upload, error);
                        continue;
                    }
                    Ok(false) => continue,
                    Ok(true) => self.uploads.look(device),
                }
                self.forget_sent();
                // It had room for all of them.
                self.unsent.push(upload);
            }
        }
        Ok(())
    }

    /// Does `upload` again. `false` if nobody needs it any more.
    fn fill(&self, device: &mut Device, upload: &Unsent) -> Result<bool, RenderError> {
        match upload {
            Unsent::Standins => {
                let (black, normal, white) = (&self.black, &self.flat_normal, &self.white);
                let (missing, nothing, one) = (&self.missing, &self.nothing, &self.one);
                let all = [black, normal, white, missing, nothing, one];
                for (gpu, texels) in all.into_iter().zip(STANDINS) {
                    fill_standin(device, gpu.texture, texels)?;
                }
            }
            Unsent::Mesh(id, revision, data) => {
                let gpu = self.mesh(*id).filter(|gpu| gpu.revision == *revision);
                let Some(gpu) = gpu else { return Ok(false) };
                fill_mesh(device, gpu, data)?;
            }
            Unsent::Texture(id, revision, data) => {
                let gpu = self.texture(*id).filter(|gpu| gpu.revision == *revision);
                let Some(gpu) = gpu else { return Ok(false) };
                fill_texture(&self.generator, device, gpu.texture, data)?;
            }
        }
        Ok(true)
    }

    /// What is on the device of `upload` is nothing to draw with.
    fn give_up(&mut self, upload: &Unsent, error: RenderError) {
        self.changes.all();
        let kind = match upload {
            Unsent::Standins => {
                self.uploads.owe();
                self.unsent.push(Unsent::Standins);
                <TextureId as crate::ObjectId>::KIND
            }
            Unsent::Mesh(id, ..) => {
                let entry = self.meshes.get_mut(*id);
                let gpu = entry.and_then(|entry| {
                    entry.state = AssetState::Failed;
                    entry.gpu.take()
                });
                if let Some(gpu) = gpu {
                    self.retire_buffers(gpu);
                }
                <MeshId as crate::ObjectId>::KIND
            }
            Unsent::Texture(id, ..) => {
                let entry = self.textures.get_mut(*id);
                let gpu = entry.and_then(|entry| {
                    entry.state = AssetState::Failed;
                    entry.gpu.take()
                });
                if let Some(gpu) = gpu {
                    self.retire(Retired::Texture(gpu.texture, gpu.view));
                }
                <TextureId as crate::ObjectId>::KIND
            }
        };
        self.failures.push((kind, error));
    }

    /// Makes a mesh from its source, if it has one.
    fn make_mesh(&mut self, device: &mut Device, id: MeshId) -> Result<(), RenderError> {
        let source = self.meshes.get(id).and_then(|entry| entry.source.clone());
        let Some(source) = source else {
            return Ok(());
        };
        let revision = self.next_revision();
        let made = self.upload_mesh(device, &source, revision);
        let made = self.settle(<MeshId as crate::ObjectId>::KIND, made.map(|(gpu, _)| gpu))?;
        if let Some(entry) = self.meshes.get_mut(id) {
            entry.state = made.map_or(AssetState::Failed, |_| AssetState::Ready);
            entry.gpu = made;
        }
        match made {
            Some(_) => self.wait_for(device, Unsent::Mesh(id, revision, source)),
            None => Ok(()),
        }
    }

    /// Makes a texture from its source, or as one to draw to. One whose format the device does not have waits for
    /// another source.
    fn make_texture(&mut self, device: &mut Device, id: TextureId) -> Result<(), RenderError> {
        let Some(entry) = self.textures.get(id) else {
            return Ok(());
        };
        let (source, render) = (entry.source.clone(), entry.render);
        let has = device.features();
        let revision = self.next_revision();
        let made = match (&source, render) {
            (Some(source), _)
                if has.contains(source.format().texture_format().required_features()) =>
            {
                self.upload_texture(device, source, revision)
                    .map(|(gpu, _)| gpu)
            }
            (None, Some(desc)) if !desc.is_empty() => create_render_texture(device, desc, revision),
            _ => return Ok(()),
        };
        let made = self.settle(<TextureId as crate::ObjectId>::KIND, made)?;
        if let Some(entry) = self.textures.get_mut(id) {
            entry.state = made.map_or(AssetState::Failed, |_| AssetState::Ready);
            entry.gpu = made;
        }
        match (made, source) {
            (Some(_), Some(source)) => self.wait_for(device, Unsent::Texture(id, revision, source)),
            _ => Ok(()),
        }
    }

    /// What was made; an error goes into the next report, unless the device is lost.
    fn settle<T>(
        &mut self,
        kind: &'static str,
        made: Result<T, RenderError>,
    ) -> Result<Option<T>, RenderError> {
        match made {
            Ok(made) => Ok(Some(made)),
            Err(error) if error.is_device_lost() => Err(error),
            Err(error) => {
                self.failures
                    .try_reserve(1)
                    .map_err(|_| RenderError::out_of_memory(1))?;
                self.failures.push((kind, error));
                Ok(None)
            }
        }
    }

    /// The command at which the device was lost: it is still to do.
    pub(crate) fn take_undone(&mut self) -> Option<AssetCommand> {
        self.undone.take()
    }

    pub(crate) fn reload_requests(&self) -> impl Iterator<Item = ReloadAsset> + '_ {
        self.meshes
            .iter()
            .filter(|(_, e)| e.state == AssetState::Pending)
            .map(|(id, _)| ReloadAsset::Mesh(id))
            .chain(
                self.textures
                    .iter()
                    .filter(|(_, e)| e.render.is_none() && e.state == AssetState::Pending)
                    .map(|(id, _)| ReloadAsset::Texture(id)),
            )
            .filter(|id| !self.jobs.iter().any(|(target, _)| target == id))
    }

    pub(crate) fn transfer_jobs(&mut self, old: &mut Self) {
        self.jobs = std::mem::take(&mut old.jobs);
        // They are older than those of the new device.
        old.failures.append(&mut self.failures);
        self.failures = std::mem::take(&mut old.failures);
    }

    pub(crate) fn ready_mask(&self) -> u64 {
        self.jobs.iter().enumerate().fold(0, |mask, (i, (_, job))| {
            if job.is_finished() {
                mask | 1u64.checked_shl(i as u32).unwrap_or_default()
            } else {
                mask
            }
        })
    }

    fn fail(&mut self, id: ReloadAsset, error: RenderError, stats: &mut ApplyStats) {
        self.changes.all();
        let kind = match id {
            ReloadAsset::Mesh(id) => {
                if let Some(e) = self.meshes.get_mut(id)
                    && e.gpu.is_none()
                {
                    e.state = AssetState::Failed;
                }
                "mesh"
            }
            ReloadAsset::Texture(id) => {
                if let Some(e) = self.textures.get_mut(id)
                    && e.gpu.is_none()
                {
                    e.state = AssetState::Failed;
                }
                "texture"
            }
        };
        stats.failures.push((kind, error));
    }

    pub(crate) fn complete(
        &mut self,
        mask: u64,
        replay: bool,
        device: &mut Device,
        ids: &crate::IdSpace,
        stats: &mut ApplyStats,
    ) -> Result<(), RenderError> {
        if mask == 0 {
            return Ok(());
        }
        if (self.jobs.len() < 64
            && mask.checked_shr(self.jobs.len() as u32).unwrap_or_default() != 0)
            || (!replay && mask & !self.ready_mask() != 0)
        {
            return Err(RenderError::invalid("asset completion", "job is not ready"));
        }
        let mut ready = mask;
        let mut at = 0usize;
        while ready != 0 {
            if ready & 1 == 0 {
                at = at.saturating_add(1);
            } else {
                let (id, mut task) = self.jobs.remove(at);
                match if replay {
                    Some(task.wait())
                } else {
                    task.poll_ready()
                } {
                    Some(Ok(Ok(command))) => self.apply(device, command, ids, stats)?,
                    Some(Ok(Err(err))) => self.fail(id, err, stats),
                    _ => self.fail(
                        id,
                        RenderError::invalid("asset producer", "task failed"),
                        stats,
                    ),
                }
            }
            ready >>= 1;
        }
        Ok(())
    }

    /// How often each kind of asset changed: what a feature keeps for its objects is up to date
    /// as long as the numbers stay.
    #[must_use]
    pub const fn changes(&self) -> AssetChanges {
        self.changes
    }

    fn next_revision(&mut self) -> u64 {
        self.revisions = self.revisions.wrapping_add(1);
        self.revisions
    }

    /// Applies one asset command at the extract stage. Content failures are not possible
    /// (the data was validated); recoverable GPU errors produce a warning. A failed
    /// replacement keeps the last ready revision. A first failure marks the asset `Failed`.
    pub(crate) fn apply(
        &mut self,
        device: &mut Device,
        command: AssetCommand,
        ids: &crate::IdSpace,
        stats: &mut ApplyStats,
    ) -> Result<(), RenderError> {
        self.changes.count(&command);
        use crate::ObjectId as _;
        let (tag, id) = match &command {
            AssetCommand::Mesh(id, ..) => (0, id.raw()),
            AssetCommand::ReplaceMesh(id, ..) => (1, id.raw()),
            AssetCommand::RemoveMesh(id, ..) => (2, id.raw()),
            AssetCommand::Texture(id, ..) => (3, id.raw()),
            AssetCommand::ReplaceTexture(id, ..) => (4, id.raw()),
            AssetCommand::RenderTexture(id, ..) => (5, id.raw()),
            AssetCommand::ReplaceRenderTexture(id, ..) => (6, id.raw()),
            AssetCommand::RemoveTexture(id, ..) => (7, id.raw()),
            AssetCommand::Material(id, ..) => (8, id.raw()),
            AssetCommand::ReplaceMaterial(id, ..) => (9, id.raw()),
            AssetCommand::RemoveMaterial(id, ..) => (10, id.raw()),
            AssetCommand::Produce(ReloadAsset::Mesh(id), replace, _) => {
                (if *replace { 12 } else { 11 }, id.raw())
            }
            AssetCommand::Produce(ReloadAsset::Texture(id), replace, _) => {
                (if *replace { 14 } else { 13 }, id.raw())
            }
        };
        stats.capture.u32(tag);
        stats.capture.u64(id.to_bits());
        let target = match &command {
            AssetCommand::Produce(id, ..) => Some(*id),
            AssetCommand::ReplaceMesh(id, _) | AssetCommand::RemoveMesh(id) => {
                Some(ReloadAsset::Mesh(*id))
            }
            AssetCommand::ReplaceTexture(id, _)
            | AssetCommand::ReplaceRenderTexture(id, _)
            | AssetCommand::RemoveTexture(id) => Some(ReloadAsset::Texture(*id)),
            _ => None,
        };
        if let Some(target) = target {
            self.jobs.retain(|(id, _)| *id != target);
        }
        match command {
            AssetCommand::Produce(target, replace, task) => {
                let exists = match target {
                    ReloadAsset::Mesh(id) => self.meshes.contains(id),
                    ReloadAsset::Texture(id) => self.textures.contains(id),
                };
                if replace && !exists {
                    stats.stale = stats.stale.saturating_add(1);
                    return Ok(());
                }
                if !exists {
                    match target {
                        ReloadAsset::Mesh(id) => {
                            self.meshes.insert(
                                id,
                                MeshEntry {
                                    state: AssetState::Pending,
                                    gpu: None,
                                    joints: Vec::new(),
                                    morphs: Vec::new(),
                                    source: None,
                                },
                            )?;
                        }
                        ReloadAsset::Texture(id) => {
                            self.textures.insert(
                                id,
                                TextureEntry {
                                    state: AssetState::Pending,
                                    gpu: None,
                                    source: None,
                                    render: None,
                                },
                            )?;
                        }
                    }
                }
                if self.jobs.len() >= 64 {
                    self.fail(
                        target,
                        RenderError::invalid("asset producer", "64 pending jobs"),
                        stats,
                    );
                } else {
                    self.jobs
                        .try_reserve(1)
                        .map_err(|_| RenderError::out_of_memory(1))?;
                    self.jobs.push((
                        target,
                        task.into_inner()
                            .map_err(|_| RenderError::invalid("asset producer", "poisoned task"))?,
                    ));
                }
            }
            AssetCommand::ReplaceMesh(id, _) if self.meshes.get(id).is_none() => {
                stats.stale = stats.stale.saturating_add(1);
            }
            AssetCommand::ReplaceMesh(id, mut data) | AssetCommand::Mesh(id, mut data) => {
                stats.capture.u64(data.content_hash());
                let revision = self.next_revision();
                let (state, gpu, failure) = match self.upload_mesh(device, &data, revision) {
                    Ok((gpu, bytes)) => {
                        stats.upload_bytes = stats.upload_bytes.saturating_add(bytes);
                        (AssetState::Ready, Some(gpu), None)
                    }
                    Err(err) if err.is_device_lost() => {
                        self.undone = Some(AssetCommand::Mesh(id, data));
                        return Err(err);
                    }
                    Err(err) if self.mesh(id).is_some() => {
                        stats
                            .failures
                            .push((<MeshId as crate::ObjectId>::KIND, err));
                        return Ok(());
                    }
                    Err(err) => (AssetState::Failed, None, Some(err)),
                };
                data.prepared = None;
                let (joints, morphs) = (data.joint_bounds(), data.morph_bounds());
                let keeps =
                    data.retention == Retention::KeepCpuCopy && (gpu.is_some() || short(&failure));
                let data = std::sync::Arc::<MeshData>::from(data);
                if let Some(old) = self.meshes.insert(
                    id,
                    MeshEntry {
                        state,
                        gpu,
                        joints,
                        morphs,
                        source: keeps.then(|| data.clone()),
                    },
                )? && let Some(old) = old.gpu
                {
                    self.retire_buffers(old);
                }
                if let Some(err) = failure {
                    stats
                        .failures
                        .push((<MeshId as crate::ObjectId>::KIND, err));
                } else {
                    self.wait_for(device, Unsent::Mesh(id, revision, data))?;
                }
            }
            AssetCommand::RemoveMesh(id) => {
                if let Some(entry) = self.meshes.remove(id) {
                    if let Some(old) = entry.gpu {
                        self.retire_buffers(old);
                    }
                    ids.release(id);
                } else {
                    stats.stale = stats.stale.saturating_add(1);
                }
            }
            AssetCommand::ReplaceTexture(id, _) if self.textures.get(id).is_none() => {
                stats.stale = stats.stale.saturating_add(1);
            }
            AssetCommand::ReplaceTexture(id, data) | AssetCommand::Texture(id, data) => {
                stats.capture.u64(data.content_hash());
                let revision = self.next_revision();
                let (state, gpu, failure) = match self.upload_texture(device, &data, revision) {
                    Ok((gpu, bytes)) => {
                        stats.upload_bytes = stats.upload_bytes.saturating_add(bytes);
                        (AssetState::Ready, Some(gpu), None)
                    }
                    Err(err) if err.is_device_lost() => {
                        self.undone = Some(AssetCommand::Texture(id, data));
                        return Err(err);
                    }
                    Err(err) if self.texture(id).is_some() => {
                        stats
                            .failures
                            .push((<TextureId as crate::ObjectId>::KIND, err));
                        return Ok(());
                    }
                    Err(err) => (AssetState::Failed, None, Some(err)),
                };
                let keeps =
                    data.retention == Retention::KeepCpuCopy && (gpu.is_some() || short(&failure));
                let data = std::sync::Arc::<ImageData>::from(data);
                if let Some(old) = self.textures.insert(
                    id,
                    TextureEntry {
                        state,
                        gpu,
                        source: keeps.then(|| data.clone()),
                        render: None,
                    },
                )? && let Some(old) = old.gpu
                {
                    self.retire(Retired::Texture(old.texture, old.view));
                }
                if let Some(err) = failure {
                    stats
                        .failures
                        .push((<TextureId as crate::ObjectId>::KIND, err));
                } else {
                    self.wait_for(device, Unsent::Texture(id, revision, data))?;
                }
            }
            AssetCommand::ReplaceRenderTexture(id, _) if self.textures.get(id).is_none() => {
                stats.stale = stats.stale.saturating_add(1);
            }
            AssetCommand::ReplaceRenderTexture(id, desc)
            | AssetCommand::RenderTexture(id, desc) => {
                stats.capture.u32(desc.width);
                stats.capture.u32(desc.height);
                if self
                    .textures
                    .get(id)
                    .is_some_and(|e| e.render == Some(desc) && e.state != AssetState::Failed)
                {
                    // The same size: nothing to re-create, unless it failed.
                    return Ok(());
                }
                let revision = self.next_revision();
                let (state, gpu, failure) = if desc.is_empty() {
                    (AssetState::Pending, None, None)
                } else {
                    match create_render_texture(device, desc, revision) {
                        Ok(gpu) => (AssetState::Ready, Some(gpu), None),
                        Err(err) if err.is_device_lost() => {
                            self.undone = Some(AssetCommand::RenderTexture(id, desc));
                            return Err(err);
                        }
                        Err(err) if self.texture(id).is_some() => {
                            stats
                                .failures
                                .push((<TextureId as crate::ObjectId>::KIND, err));
                            return Ok(());
                        }
                        Err(err) => (AssetState::Failed, None, Some(err)),
                    }
                };
                if let Some(old) = self.textures.insert(
                    id,
                    TextureEntry {
                        state,
                        gpu,
                        source: None,
                        render: Some(desc),
                    },
                )? && let Some(old) = old.gpu
                {
                    self.retire(Retired::Texture(old.texture, old.view));
                }
                if let Some(err) = failure {
                    stats
                        .failures
                        .push((<TextureId as crate::ObjectId>::KIND, err));
                }
            }
            AssetCommand::RemoveTexture(id) => {
                if let Some(entry) = self.textures.remove(id) {
                    if let Some(old) = entry.gpu {
                        self.retire(Retired::Texture(old.texture, old.view));
                    }
                    ids.release(id);
                } else {
                    stats.stale = stats.stale.saturating_add(1);
                }
            }
            AssetCommand::ReplaceMaterial(id, _) if self.materials.get(id).is_none() => {
                stats.stale = stats.stale.saturating_add(1);
            }
            AssetCommand::ReplaceMaterial(id, desc) | AssetCommand::Material(id, desc) => {
                stats.capture.u64(desc.content_hash());
                let revision = self.next_revision();
                self.materials
                    .insert(id, MaterialEntry { desc, revision })?;
            }
            AssetCommand::RemoveMaterial(id) => {
                if self.materials.remove(id).is_some() {
                    ids.release(id);
                } else {
                    stats.stale = stats.stale.saturating_add(1);
                }
            }
        }
        Ok(())
    }

    fn retire_buffers(&mut self, mesh: GpuMesh) {
        self.pool.release(mesh.vertices, mesh.vertex_offset);
        self.pool.release(mesh.indices, mesh.index_offset);
        if let Some(morphs) = mesh.morphs {
            let offset = u64::from(morphs.first_word).saturating_mul(4);
            self.pool.release(morphs.buffer, offset);
        }
    }

    fn retire(&mut self, retired: Retired) {
        // If the list cannot grow the object leaks until the device goes; never a panic.
        if self.retired.try_reserve(1).is_ok() {
            self.retired.push(retired);
        }
    }

    /// Destroys retired GPU objects that nothing pins any more (features rebuild their bind
    /// groups over replaced textures in `prepare`).
    /// Gives back the mesh pages that are empty: all of them `now`, or one that was so for a while.
    pub(crate) fn trim(&mut self, device: &mut Device, now: bool) -> Result<(), RenderError> {
        if now {
            self.pool.clear(device)
        } else {
            self.pool.trim(device).map(|_| ())
        }
    }

    pub(crate) fn collect_retired(&mut self, device: &mut Device) -> Result<(), RenderError> {
        let mut index = 0;
        while let Some(&retired) = self.retired.get(index) {
            let result = match retired {
                Retired::Texture(texture, view) => device
                    .destroy_texture_view(view)
                    .or_else(|err| match err {
                        pragma_rhi::RhiError::StaleHandle { .. } => Ok(()),
                        other => Err(other),
                    })
                    .and_then(|()| device.destroy_texture(texture)),
            };
            match result {
                Ok(()) | Err(pragma_rhi::RhiError::StaleHandle { .. }) => {
                    self.retired.swap_remove(index);
                }
                Err(pragma_rhi::RhiError::ResourceInUse { .. }) => {
                    index = index.saturating_add(1);
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(())
    }
}

/// What applying asset commands produced, for the frame report.
#[derive(Debug, Default)]
pub(crate) struct ApplyStats {
    pub(crate) upload_bytes: u64,
    pub(crate) stale: u32,
    pub(crate) failures: Vec<(&'static str, RenderError)>,
    pub(crate) capture: crate::capture::Fnv,
}

/// Whether it may work when there is more memory.
fn short(failure: &Option<RenderError>) -> bool {
    failure.as_ref().is_some_and(RenderError::is_out_of_memory)
}

fn upload_mesh(
    pool: &mut crate::mesh_pool::MeshPool,
    device: &mut Device,
    data: &MeshData,
    revision: u64,
) -> Result<(GpuMesh, u64), RenderError> {
    let index_count = u32::try_from(data.indices().len())
        .map_err(|_| RenderError::invalid("mesh", "more than u32::MAX indices"))?;
    let (all_vertices, all_indices) = data.totals();
    let compact = data.compact();
    let stride = data.stride(compact);
    let vertex_len = (all_vertices as u64).saturating_mul(stride);
    let index_len = (all_indices as u64).saturating_mul(4);
    let max = device
        .limits()
        .max_buffer_size
        .min(device.limits().max_storage_buffer_binding_size);
    if vertex_len.max(index_len) > max {
        return Err(RenderError::invalid("mesh", "stream exceeds page limit"));
    }
    let built;
    let packed = if let Some(streams) = &data.prepared {
        streams
    } else {
        built = data.pack(compact, stride)?;
        &built
    };
    let (vertex_bytes, index_bytes) = (&packed.vertices, &packed.indices);
    if packed.morphs.len() as u64 > max {
        return Err(RenderError::invalid(
            "mesh",
            "morph targets exceed page limit",
        ));
    }
    let (vertices, vertex_offset) = pool.claim(device, stride, vertex_len)?;
    let (indices, index_offset) = match pool.claim(device, 4, index_len) {
        Ok(pair) => pair,
        Err(err) => {
            pool.release(vertices, vertex_offset);
            return Err(err);
        }
    };
    // Allocations are at multiples of the stride.
    let first = |offset: u64, stride| offset.checked_div(stride).unwrap_or_default();
    let (Ok(base_vertex), Ok(first_index)) = (
        i32::try_from(first(vertex_offset, stride)),
        u32::try_from(first(index_offset, 4)),
    ) else {
        pool.release(vertices, vertex_offset);
        pool.release(indices, index_offset);
        return Err(RenderError::invalid("mesh", "page too large"));
    };
    if let Err(err) = device
        .upload_buffer(vertices, vertex_offset, vertex_bytes)
        .and_then(|()| device.upload_buffer(indices, index_offset, index_bytes))
    {
        pool.release(vertices, vertex_offset);
        pool.release(indices, index_offset);
        return Err(err.into());
    }
    let morphs = match upload_morphs(pool, device, data, &packed.morphs) {
        Ok(morphs) => morphs,
        Err(err) => {
            pool.release(vertices, vertex_offset);
            pool.release(indices, index_offset);
            return Err(err);
        }
    };
    let bytes = (vertex_bytes.len() as u64)
        .saturating_add(index_bytes.len() as u64)
        .saturating_add(packed.morphs.len() as u64);
    Ok((
        GpuMesh {
            compact,
            stride,
            required_joints: data.required_joints(),
            base_vertex,
            first_index,
            vertices,
            vertex_offset,
            vertex_bytes: vertex_len,
            indices,
            index_offset,
            index_bytes: index_len,
            index_format: IndexFormat::Uint32,
            index_count,
            bounds: data.bounds(),
            revision,
            morphs,
            impostor: data.impostor(),
            lods: lod::GpuLods::new(data, first_index),
        },
        bytes,
    ))
}

/// Uploads the streams of `data` to where `mesh` has them.
fn fill_mesh(device: &mut Device, mesh: &GpuMesh, data: &MeshData) -> Result<(), RenderError> {
    let packed = data.pack(mesh.compact, mesh.stride)?;
    device.upload_buffer(mesh.vertices, mesh.vertex_offset, &packed.vertices)?;
    device.upload_buffer(mesh.indices, mesh.index_offset, &packed.indices)?;
    if let Some(morphs) = &mesh.morphs {
        let offset = u64::from(morphs.first_word).saturating_mul(4);
        device.upload_buffer(morphs.buffer, offset, &packed.morphs)?;
    }
    Ok(())
}

fn upload_morphs(
    pool: &mut crate::mesh_pool::MeshPool,
    device: &mut Device,
    data: &MeshData,
    bytes: &[u8],
) -> Result<Option<GpuMorphs>, RenderError> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let len = bytes.len() as u64;
    let words = |bytes: u64| u32::try_from(bytes / 4).unwrap_or(u32::MAX);
    let (buffer, offset) = pool.claim(device, 4, len)?;
    if let Err(err) = device.upload_buffer(buffer, offset, bytes) {
        pool.release(buffer, offset);
        return Err(err.into());
    }
    Ok(Some(GpuMorphs {
        buffer,
        first_word: words(offset),
        words: words(len),
        vertices: u32::try_from(data.totals().0).unwrap_or(u32::MAX),
        targets: u32::try_from(data.morphs.len()).unwrap_or(u32::MAX),
        entry_words: u32::try_from(data.morph_words()).unwrap_or(u32::MAX),
    }))
}

/// The levels of a texture made from `data`.
fn levels(data: &ImageData) -> u32 {
    let (width, height) = data.extent();
    if data.mip_levels() == 1 && data.format().texture_format().block_side() == 1 {
        32u32.saturating_sub(width.max(height).leading_zeros())
    } else {
        data.mip_levels()
    }
}

/// Uploads `data` into `texture`, and has the levels made that it does not have.
fn fill_texture(
    generator: &mips::Generator,
    device: &mut Device,
    texture: pragma_rhi::Texture,
    data: &ImageData,
) -> Result<(), RenderError> {
    let (width, height) = data.extent();
    let side = data.format().texture_format().block_side();
    let mut offset = 0usize;
    for level in 0..data.mip_levels() {
        let (w, h) = level_extent(width, height, level);
        let len = usize::try_from(level_bytes(data.format(), width, height, level))
            .map_err(|_| RenderError::invalid("image", "level too large"))?;
        let end = offset.saturating_add(len);
        let bytes = data
            .bytes()
            .get(offset..end)
            .ok_or(RenderError::invalid("image", "level outside its bytes"))?;
        device.upload_texture(
            TexelCopyTextureInfo {
                mip_level: level,
                ..TexelCopyTextureInfo::new(texture)
            },
            bytes,
            TexelCopyBufferLayout::default(),
            Extent3d {
                width: w.div_ceil(side).saturating_mul(side),
                height: h.div_ceil(side).saturating_mul(side),
                depth_or_array_layers: 1,
            },
        )?;
        offset = end;
    }
    if levels(data) > data.mip_levels() {
        generator.generate(device, texture, data, levels(data))?;
    }
    Ok(())
}

fn upload_texture(
    generator: &mips::Generator,
    device: &mut Device,
    data: &ImageData,
    revision: u64,
) -> Result<(GpuTexture, u64), RenderError> {
    let (width, height) = data.extent();
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("texture"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels(data),
        format: data.format().texture_format(),
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ..TextureDescriptor::default()
    })?;
    if let Err(error) = fill_texture(generator, device, texture, data) {
        let _ = device.destroy_texture(texture);
        return Err(error);
    }
    let view = match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
        Ok(view) => view,
        Err(err) => {
            let _ = device.destroy_texture(texture);
            return Err(err.into());
        }
    };
    Ok((
        GpuTexture {
            texture,
            view,
            revision,
            width,
            height,
            format: data.format().texture_format(),
        },
        data.bytes().len() as u64,
    ))
}

fn fallback_texture(
    device: &mut Device,
    label: &'static str,
    format: TextureFormat,
    (size, texels): ((u32, u32), &[u8]),
) -> Result<GpuTexture, RenderError> {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        ..TextureDescriptor::default()
    })?;
    fill_standin(device, texture, (size, texels))?;
    let view = device.create_texture_view(texture, &TextureViewDescriptor::default())?;
    Ok(GpuTexture {
        texture,
        view,
        revision: 0,
        width: size.0,
        height: size.1,
        format,
    })
}

fn fill_standin(
    device: &mut Device,
    texture: pragma_rhi::Texture,
    (size, texels): ((u32, u32), &[u8]),
) -> Result<(), RenderError> {
    let size = Extent3d {
        width: size.0,
        height: size.1,
        depth_or_array_layers: 1,
    };
    let (to, layout) = (TexelCopyTextureInfo::new(texture), Default::default());
    Ok(device.upload_texture(to, texels, layout, size)?)
}

/// A render texture's GPU texture: a color attachment that is also sampled and copied.
fn create_render_texture(
    device: &mut Device,
    desc: RenderTextureDesc,
    revision: u64,
) -> Result<GpuTexture, RenderError> {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("render texture"),
        size: Extent3d {
            width: desc.width,
            height: desc.height,
            depth_or_array_layers: 1,
        },
        format: RENDER_TEXTURE_FORMAT,
        usage: RENDER_TEXTURE_USAGE,
        ..TextureDescriptor::default()
    })?;
    match device.create_texture_view(texture, &TextureViewDescriptor::default()) {
        Ok(view) => Ok(GpuTexture {
            texture,
            view,
            revision,
            width: desc.width,
            height: desc.height,
            format: RENDER_TEXTURE_FORMAT,
        }),
        Err(err) => {
            let _ = device.destroy_texture(texture);
            Err(err.into())
        }
    }
}

/// The usages of a render texture.
pub(crate) const RENDER_TEXTURE_USAGE: TextureUsages = TextureUsages::RENDER_ATTACHMENT
    .union(TextureUsages::TEXTURE_BINDING)
    .union(TextureUsages::COPY_SRC);
