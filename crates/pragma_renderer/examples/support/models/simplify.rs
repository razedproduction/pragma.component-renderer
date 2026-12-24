//! Coarser versions of a mesh for the examples: edges are collapsed in the order of their quadric
//! error (Garland and Heckbert 1997), always onto one of their two ends. So every vertex that is
//! left is one of the model's own, with its own normal and UV; none is invented. It is as simple as
//! that: an asset pipeline does better, and the renderer has no simplifier (DECISIONS.md #31).
// Small meshes, indices that the mesh has checked.
#![allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use pragma_renderer::core::MeshData;
use pragma_renderer::pragma_math::{DVec3, Vec3};

/// The squared distance to planes: `x·A·x + 2 b·x + c`.
#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(n: DVec3, at: DVec3, weight: f64) -> Self {
        let d = -n.dot(at);
        let q = [
            n.x * n.x,
            n.x * n.y,
            n.x * n.z,
            n.y * n.y,
            n.y * n.z,
            n.z * n.z,
            n.x * d,
            n.y * d,
            n.z * d,
            d * d,
        ];
        Self(q.map(|v| v * weight))
    }

    fn add(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a += b;
        }
    }

    fn at(&self, p: DVec3) -> f64 {
        let q = &self.0;
        q[0] * p.x * p.x
            + q[3] * p.y * p.y
            + q[5] * p.z * p.z
            + 2.0 * (q[1] * p.x * p.y + q[2] * p.x * p.z + q[4] * p.y * p.z)
            + 2.0 * (q[6] * p.x + q[7] * p.y + q[8] * p.z)
            + q[9]
    }
}

/// `mesh` with about `triangles` triangles, or with more where nothing else can go: a collapse must
/// not turn a face over, tear the UVs apart or move an open edge inwards.
pub fn simplify(mesh: &MeshData, triangles: usize) -> Result<MeshData, Box<dyn Error>> {
    let (positions, normals) = (mesh.positions(), mesh.normals());
    // Vertices in one place are one point; they differ in their UVs or normals.
    let mut places = BTreeMap::new();
    let point: Vec<usize> = positions
        .iter()
        .map(|p| {
            let next = places.len();
            *places.entry(p.to_array().map(f32::to_bits)).or_insert(next)
        })
        .collect();
    let mut at = vec![DVec3::ZERO; places.len()];
    for (p, i) in positions.iter().zip(&point) {
        at[*i] = p.as_dvec3();
    }
    let mut faces: Vec<[usize; 3]> = mesh
        .indices()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(|i| i as usize))
        .collect();
    let cross = |[a, b, c]: [DVec3; 3]| (b - a).cross(c - a);
    let mut quadrics = vec![Quadric::default(); at.len()];
    let mut edges = BTreeMap::<(usize, usize), (usize, DVec3)>::new();
    for face in &faces {
        let corners = face.map(|v| point[v]);
        let normal = cross(corners.map(|p| at[p]));
        let plane = Quadric::plane(
            normal.normalize_or_zero(),
            at[corners[0]],
            normal.length() * 0.5,
        );
        for i in 0..3 {
            quadrics[corners[i]].add(&plane);
            let (a, b) = (corners[i], corners[(i + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().0 += 1;
            edges.entry((a.min(b), a.max(b))).or_default().1 = normal.normalize_or_zero();
        }
    }
    // An open edge keeps its place through planes that stand on it.
    let mut open = BTreeSet::new();
    for (&(a, b), _) in edges.iter().filter(|(_, (faces, _))| *faces == 1) {
        let along = at[b] - at[a];
        let normal = along.cross(edges[&(a, b)].1).normalize_or_zero();
        let wall = Quadric::plane(normal, at[a], along.length_squared() * 10.0);
        quadrics[a].add(&wall);
        quadrics[b].add(&wall);
        open.extend([a, b]);
    }
    while faces.len() > triangles {
        let mut around = vec![Vec::new(); at.len()];
        let mut ways = BTreeMap::<(usize, usize), usize>::new();
        for (f, face) in faces.iter().enumerate() {
            for i in 0..3 {
                let (a, b) = (point[face[i]], point[face[(i + 1) % 3]]);
                around[a].push(f);
                *ways.entry((a, b)).or_default() += 1;
                *ways.entry((b, a)).or_default() += 1;
            }
        }
        let mut order: Vec<(f64, usize, usize)> = ways
            .iter()
            .filter(|((a, _), faces)| **faces == 1 || !open.contains(a))
            .map(|(&(a, b), _)| {
                let mut sum = quadrics[a];
                sum.add(&quadrics[b]);
                (sum.at(at[b]), a, b)
            })
            .collect();
        order.sort_by(|x, y| x.0.total_cmp(&y.0).then((x.1, x.2).cmp(&(y.1, y.2))));
        let ring = |p: usize| -> BTreeSet<usize> {
            let corners = around[p].iter().flat_map(|f| faces[*f]);
            corners.map(|v| point[v]).filter(|q| *q != p).collect()
        };
        let mut new = faces.clone();
        let mut touched = vec![false; at.len()];
        let mut left = faces.len();
        for (_, from, to) in order {
            if left <= triangles {
                break;
            }
            let near = ring(from);
            if touched[from] || touched[to] || near.iter().any(|p| touched[*p]) {
                continue;
            }
            let shared: Vec<usize> = around[from]
                .iter()
                .copied()
                .filter(|f| faces[*f].iter().any(|v| point[*v] == to))
                .collect();
            // Otherwise two sheets would be sewn together.
            if near.intersection(&ring(to)).count() != shared.len() {
                continue;
            }
            // Every vertex of the point goes to the vertex on the other end on its side of a seam.
            let mut goes = BTreeMap::new();
            for f in &shared {
                let corner = |p| faces[*f].iter().copied().find(|v| point[*v] == p);
                if let (Some(a), Some(b)) = (corner(from), corner(to)) {
                    goes.insert(a, b);
                }
            }
            let moved = |f: usize| {
                let mut face = faces[f];
                for v in &mut face {
                    if point[*v] == from {
                        *v = *goes.get(v)?;
                    }
                }
                Some(face)
            };
            let fits = around[from].iter().all(|f| {
                shared.contains(f)
                    || moved(*f).is_some_and(|face| {
                        let new = cross(face.map(|v| at[point[v]]));
                        let old = cross(faces[*f].map(|v| at[point[v]]));
                        let shown = face.iter().fold(Vec3::ZERO, |sum, v| sum + normals[*v]);
                        new.dot(old) > 0.3 * new.length() * old.length()
                            && new.dot(shown.as_dvec3()) > 0.0
                    })
            });
            if !fits {
                continue;
            }
            for f in &around[from] {
                new[*f] = match moved(*f) {
                    Some(face) if !shared.contains(f) => face,
                    _ => [usize::MAX; 3],
                };
            }
            let quadric = quadrics[from];
            quadrics[to].add(&quadric);
            touched[from] = true;
            for p in near {
                touched[p] = true;
            }
            left -= shared.len();
        }
        new.retain(|face| face[0] != usize::MAX);
        if new.len() == faces.len() {
            break;
        }
        faces = new;
    }
    let mut kept = BTreeMap::new();
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for v in faces.into_iter().flatten() {
        let next = u32::try_from(vertices.len())?;
        indices.push(*kept.entry(v).or_insert_with(|| {
            vertices.push(v);
            next
        }));
    }
    let coarse = MeshData::new(vertices.iter().map(|v| positions[*v]).collect(), indices)?;
    Ok(coarse
        .with_normals(vertices.iter().map(|v| normals[*v]).collect())?
        .with_uvs(vertices.iter().map(|v| mesh.uvs()[*v]).collect())?)
}
