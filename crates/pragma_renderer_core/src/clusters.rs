//! Which lights reach which part of a view (DECISIONS.md #87): the view is cut into clusters, tiles
//! on the screen times slices of depth, and each gets the list of the lights that touch it.
//!
//! Everything here is in the view's space: relative to the camera, which looks along -Z. The 3D scene and
//! the 2D scene share it (DECISIONS.md #162), and so may the feature of an extension.
//!
//! ```
//! use pragma_renderer_core::clusters::{Grid, Item, Lists};
//! use pragma_renderer_core::pragma_math::{Mat4, Vec3};
//!
//! // Four tiles by two over a view of 4 by 2 units, in one slice.
//! let mut grid = Grid::default();
//! grid.fit(Mat4::from_scale(Vec3::new(0.5, 1.0, 1.0)), [4, 2, 1], 0.0, 1.0);
//! // A lamp in the upper left corner that reaches a little way.
//! let lamp = Item::new(Vec3::new(-1.5, 0.5, 0.0), 0.25, 1.0, None);
//! let mut lists = Lists::default();
//! lists.assign(&mut grid, &[lamp], 64);
//! assert_eq!(lists.table[0], [0, 1]);
//! assert_eq!(lists.items, [0]);
//! ```

use pragma_math::{Mat4, Vec3, Vec4, scalar};

use crate::ViewIndex;

/// The most clusters of a view.
pub const MAX_CLUSTERS: u32 = 65_536;
/// The most lights in the list of a view: their numbers are 16 bits in the clusters.
pub const MAX_ITEMS: usize = 4_096;
/// The most lights of a cluster: their count is 8 bits.
pub const MAX_PER_CLUSTER: u32 = 255;

/// How much larger a light is for the tests, for what the shader rounds: a part of its radius, a
/// part of its distance. A light fades to nothing at its border, so this is more than enough.
const PAD: (f32, f32) = (1.0e-4, 1.0e-5);
/// With a perspective, the first slice ends at the near plane, or at this part of the last depth.
const NEAREST: f32 = 1.0e-3;

/// A light as a view sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Item {
    /// A sphere around all that it lights.
    pub centre: Vec3,
    /// Its radius.
    pub radius: f32,
    /// Where the light is.
    pub position: Vec3,
    /// Where its light ends.
    pub reach: f32,
    /// In candela, or in any unit that all lights of a list share.
    pub intensity: f32,
    /// What of it a spot light lights.
    pub cone: Option<Cone>,
}

/// What a spot light lights, up to its reach; at most a half space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cone {
    /// Where it shines, normalized.
    pub direction: Vec3,
    /// The sine of the angle from there to its edge.
    pub sin: f32,
    /// The cosine of that.
    pub cos: f32,
}

impl Item {
    /// A light at `position` that ends at `reach`.
    #[must_use]
    pub fn new(position: Vec3, reach: f32, intensity: f32, cone: Option<Cone>) -> Self {
        let (centre, radius) = cone.map_or((position, reach), |cone| cone.sphere(position, reach));
        Self {
            centre,
            radius,
            position,
            reach,
            intensity,
            cone,
        }
    }

    /// Whether the sphere around `centre` is outside of the cone.
    fn misses(&self, centre: Vec3, radius: f32) -> bool {
        let Some(cone) = self.cone else {
            return false;
        };
        let to = centre - self.position;
        let along = to.dot(cone.direction);
        let aside = (to.length_squared() - along * along).max(0.0).sqrt();
        let radius = radius + self.reach * PAD.0 + to.length() * PAD.1;
        cone.cos * aside - cone.sin * along > radius
            || along > self.reach + radius
            || along < -radius
    }

    /// What it may add to a cluster, to say which lights a full one goes without.
    fn weight(&self, centre: Vec3) -> f32 {
        let square = (centre - self.position).length_squared();
        let part = square / (self.reach * self.reach);
        let window = (1.0 - part * part).max(0.0);
        self.intensity * window * window / square.max(1.0e-4)
    }
}

impl Cone {
    /// The sphere around a cone with its tip at `position`: the centre and the radius.
    #[must_use]
    pub fn sphere(&self, position: Vec3, reach: f32) -> (Vec3, f32) {
        if self.cos > std::f32::consts::FRAC_1_SQRT_2 {
            let radius = reach / (2.0 * self.cos);
            (position + self.direction * radius, radius)
        } else {
            (
                position + self.direction * (reach * self.cos),
                reach * self.sin,
            )
        }
    }
}

/// How the shader finds the slice of a depth: `floor(x * scale + bias)`, where `x` is the depth, or
/// its logarithm to the base 2 with a perspective.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Slicing {
    /// Whether the logarithm is taken.
    pub perspective: bool,
    /// The factor.
    pub scale: f32,
    /// What is added.
    pub bias: f32,
}

/// A point or spot light as a view sees it, for shaders that do not read the light's slot.
///
/// At a distance `d` with the direction `l` to it, it gives
/// `color * saturate(dot(axis, l) + fade)² * (1 - (d / reach)⁴)² / d²` lux.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SeenLight {
    /// Where it is, in the space of the view.
    pub position: Vec3,
    /// Where its light ends.
    pub reach: f32,
    /// In candela.
    pub color: Vec3,
    /// Against the direction of a spot light, scaled; 0 for a point light.
    pub axis: Vec3,
    /// 1 for a point light.
    pub fade: f32,
}

/// The light of the 3D scene in one view: [`SceneLights`].
#[derive(Debug, Clone, Default)]
pub struct ViewLights {
    /// Which view.
    pub view: Option<ViewIndex>,
    /// The direction to the sun in the space of the view, and its light in lux; 0 without a sun.
    pub sun: [Vec3; 2],
    /// Which way is up, in the space of the view.
    pub up: Vec3,
    /// The radiance of the sky and of the ground, in nits.
    pub sky: [Vec3; 2],
    /// The point and spot lights that it may see.
    pub lights: Vec<SeenLight>,
    /// Columns, rows and slices of its clusters.
    pub grid: [u32; 3],
    /// How a depth finds its slice.
    pub slicing: Slicing,
    /// Where the lists are in the ring, in entries of 8 bytes: for each cluster the number of its first
    /// light in the second list and how many it has, 32 bits each; then the numbers of the lights, 16 bits
    /// each. `None` when none of the lights reaches what it sees.
    pub lists: Option<[u32; 2]>,
}

/// The light of the 3D scene for other features, in the [`FrameTable`](crate::FrameTable) (DECISIONS.md
/// #166). One that needs it calls [`ask`](Self::ask) in `extract`, in every frame, and reads it in
/// `prepare`, after the feature that has the scene.
///
/// ```
/// use pragma_renderer_core::clusters::SceneLights;
/// use pragma_renderer_core::{ViewIndex, pragma_math};
///
/// let mut lights = SceneLights::default();
/// lights.ask();
/// // The feature of the scene:
/// if lights.asked() {
///     lights.add(ViewIndex(0), |view| view.up = pragma_math::Vec3::Y);
/// }
/// assert!(lights.of(ViewIndex(0)).is_some());
/// assert!(lights.of(ViewIndex(1)).is_none());
/// ```
#[derive(Debug, Default)]
pub struct SceneLights {
    asked: bool,
    views: Vec<ViewLights>,
    used: usize,
}

impl SceneLights {
    /// Asks for the lights of this frame.
    pub const fn ask(&mut self) {
        self.asked = true;
        self.used = 0;
    }

    /// Whether a feature asked for them.
    #[must_use]
    pub const fn asked(&self) -> bool {
        self.asked
    }

    /// They are all there: nobody asks for those of the next frame yet.
    pub const fn finish(&mut self) {
        self.asked = false;
    }

    /// Adds the lights of a view.
    pub fn add(&mut self, view: ViewIndex, fill: impl FnOnce(&mut ViewLights)) {
        if self.used == self.views.len() {
            self.views.push(ViewLights::default());
        }
        let Some(lights) = self.views.get_mut(self.used) else {
            return;
        };
        self.used = self.used.saturating_add(1);
        let mut list = std::mem::take(&mut lights.lights);
        list.clear();
        *lights = ViewLights {
            view: Some(view),
            lights: list,
            ..ViewLights::default()
        };
        fill(lights);
    }

    /// The lights of a view in this frame.
    #[must_use]
    pub fn of(&self, view: ViewIndex) -> Option<&ViewLights> {
        let mut views = self.views.iter().take(self.used);
        views.find(|lights| lights.view == Some(view))
    }
}

/// Two depths.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slice {
    from: f32,
    to: f32,
}

/// The clusters of a projection.
#[derive(Debug, Clone, Default)]
pub struct Grid {
    projection: Mat4,
    dims: [u32; 3],
    far: f32,
    slicing: Slicing,
    /// The planes between the tiles, `n · p + d`: positive on the side of the tiles that follow.
    columns: Vec<Vec4>,
    rows: Vec<Vec4>,
    /// With room for rounding, and without an end where the shader clamps.
    slices: Vec<Slice>,
    /// The same without either.
    exact: Vec<Slice>,
    /// Spheres around the clusters, once they are needed.
    spheres: Vec<Vec4>,
    corners: Vec<[Vec3; 2]>,
    /// How far from its place a point may count as inside. Without a perspective, clip space rounds in
    /// parts of the view's size, however small and near a light is. With one it rounds in parts of the
    /// distance, which [`PAD`] has.
    rounding: f32,
}

impl Grid {
    /// Makes the clusters of `projection`; `reach` is the depth that lights reach, `most` the
    /// setting for the start of the last slice.
    pub fn fit(&mut self, projection: Mat4, dims: [u32; 3], reach: f32, most: f32) {
        let dims = dims.map(|n| n.max(1));
        let [x, y, z, w] = {
            let t = projection.transpose();
            [t.x_axis, t.y_axis, t.z_axis, t.w_axis]
        };
        let perspective = w.truncate() != Vec3::ZERO;
        // Depth is 1 at the near plane and 0 at the far one.
        let near = (z.w - w.w) / (z.z - w.z);
        let last = z.w / z.z;
        let last = if last > near { last } else { f32::INFINITY };
        let far = reach.min(most).min(last);
        let far = if perspective && far > 0.0 {
            // In steps, so that the slices stay where they are while the camera moves.
            scalar::exp2(scalar::ceil(scalar::log2(far) * 2.0) * 0.5)
        } else {
            far
        };
        if self.projection == projection && self.dims == dims && self.far == far {
            return;
        }
        (self.projection, self.dims, self.far) = (projection, dims, far);
        self.spheres.clear();
        self.rounding = if perspective {
            0.0
        } else {
            let size = [x, y, z]
                .iter()
                .map(|row| (1.0 + row.w.abs()) / row.truncate().length())
                .fold(0.0f32, |most, size| most.max(size));
            // One that is not a projection has clusters that exclude nothing anyway.
            if size.is_finite() {
                size * 4.0 * f32::EPSILON
            } else {
                0.0
            }
        };
        let [across, down, deep] = dims;
        let share = |i: u32, n: u32| 2.0 * i as f32 / n as f32 - 1.0;
        let plane = |row: Vec4| {
            let length = row.truncate().length();
            // One that is not a plane excludes nothing.
            if length > 0.0 && (row / length).is_finite() {
                row / length
            } else {
                Vec4::ZERO
            }
        };
        self.columns.clear();
        self.columns
            .extend((0..=across).map(|i| plane(x - w * share(i, across))));
        self.rows.clear();
        // The first row is the uppermost.
        self.rows
            .extend((0..=down).map(|j| plane(-(y + w * share(j, down)))));

        let count = deep as f32;
        self.exact.clear();
        self.slicing = Slicing {
            perspective,
            ..Slicing::default()
        };
        let usable = near.is_finite() && far.is_finite();
        if usable && perspective && near > 0.0 && deep > 1 {
            let start = near.max(far * NEAREST);
            let far = far.max(start * 2.0);
            let (low, high) = (scalar::log2(start), scalar::log2(far));
            let scale = (count - 1.0) / (high - low);
            self.slicing.scale = scale;
            self.slicing.bias = 1.0 - low * scale;
            let at = |k: u32| match k {
                0 => near,
                _ => scalar::exp2(low + (k as f32 - 1.0) / scale),
            };
            self.exact.extend((0..deep).map(|k| Slice {
                from: at(k),
                to: at(k.saturating_add(1)),
            }));
        } else if usable && !perspective && deep > 1 {
            let far = far.max(near + (near.abs() * 1.0e-3).max(1.0e-3));
            let step = (far - near) / count;
            self.slicing.scale = 1.0 / step;
            self.slicing.bias = -near / step;
            self.exact.extend((0..deep).map(|k| Slice {
                from: near + k as f32 * step,
                to: near + (k as f32 + 1.0) * step,
            }));
        } else {
            // Everything is in the first slice. The others are behind each other at the end.
            self.exact.push(Slice {
                from: near,
                to: f32::INFINITY,
            });
        }
        let end = self.exact.len().saturating_sub(1);
        let pad = |slice: &Slice| {
            let wide = if perspective {
                slice.to
            } else {
                (slice.to - slice.from).max(slice.to.abs())
            };
            wide * PAD.0
        };
        self.slices.clear();
        self.slices
            .extend(self.exact.iter().enumerate().map(|(k, slice)| Slice {
                from: if k == 0 {
                    if near.is_finite() {
                        near - pad(slice).min(near.abs() * PAD.0 + PAD.1)
                    } else {
                        f32::NEG_INFINITY
                    }
                } else {
                    slice.from - pad(slice)
                },
                to: if k == end {
                    f32::INFINITY
                } else {
                    slice.to + pad(slice)
                },
            }));
    }

    /// Columns, rows and slices.
    #[must_use]
    pub const fn dims(&self) -> [u32; 3] {
        self.dims
    }

    /// How a depth finds its slice.
    #[must_use]
    pub const fn slicing(&self) -> Slicing {
        self.slicing
    }

    fn len(&self) -> usize {
        self.dims
            .iter()
            .fold(1usize, |n, &d| n.saturating_mul(d as usize))
    }

    /// Finds the spheres around the clusters.
    fn surround(&mut self) {
        if !self.spheres.is_empty() {
            return;
        }
        let t = self.projection.transpose();
        let [across, down, _] = self.dims;
        // Where the corner of a tile is at a depth: a point and a step.
        self.corners.clear();
        for j in 0..=down {
            for i in 0..=across {
                let tx = 2.0 * i as f32 / across as f32 - 1.0;
                let ty = 1.0 - 2.0 * j as f32 / down as f32;
                let (a, b) = (t.x_axis - t.w_axis * tx, t.y_axis - t.w_axis * ty);
                let det = a.x * b.y - a.y * b.x;
                let solve = |p: f32, q: f32| {
                    Vec3::new((a.y * q - b.y * p) / det, (b.x * p - a.x * q) / det, 0.0)
                };
                self.corners.push([solve(a.w, b.w), solve(-a.z, -b.z)]);
            }
        }
        let row = across.saturating_add(1) as usize;
        let last = self.exact.len().saturating_sub(1);
        for (k, slice) in self.exact.iter().enumerate() {
            for j in 0..down as usize {
                let at = j.saturating_mul(row);
                let upper = self.corners.get(at..).unwrap_or_default();
                let lower = upper.get(row..).unwrap_or_default();
                for (up, low) in upper.windows(2).zip(lower.windows(2)).take(across as usize) {
                    let mut sphere = around(up.iter().chain(low), *slice);
                    if k == last {
                        // The last slice does not end there: this is its middle, for weights.
                        sphere.w = f32::INFINITY;
                    }
                    self.spheres.push(sphere);
                }
            }
        }
    }

    /// The cluster of a point, as the shader finds it.
    #[cfg(test)]
    fn cluster_of(&self, p: Vec3) -> Option<usize> {
        let clip = self.projection * p.extend(1.0);
        let ndc = clip.truncate() / clip.w;
        let inside = clip.w > 0.0 && ndc.abs().max_element() <= 1.0 && ndc.z >= 0.0;
        if !inside {
            return None;
        }
        let [across, down, deep] = self.dims.map(|n| n as f32);
        let x = ((ndc.x * 0.5 + 0.5) * across).min(across - 1.0).floor();
        let y = ((0.5 - ndc.y * 0.5) * down).min(down - 1.0).floor();
        let d = if self.slicing.perspective {
            (-p.z).log2()
        } else {
            -p.z
        };
        let z = (d * self.slicing.scale + self.slicing.bias)
            .floor()
            .clamp(0.0, deep - 1.0);
        Some((x + across * (y + down * z)) as usize)
    }
}

/// A sphere around the four corners of a tile in a slice: the centre and the radius.
fn around<'a>(corners: impl Iterator<Item = &'a [Vec3; 2]> + Clone, slice: Slice) -> Vec4 {
    let slice = Slice {
        // Without an end only the place of its start counts.
        to: if slice.to.is_finite() {
            slice.to
        } else {
            slice.from
        },
        ..slice
    };
    let points = || {
        corners.clone().flat_map(|[at, step]| {
            [slice.from, slice.to].map(|depth| *at + *step * depth - Vec3::Z * depth)
        })
    };
    let (lo, hi) = points().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(lo, hi), p| (lo.min(p), hi.max(p)),
    );
    let centre = (lo + hi) * 0.5;
    let radius = points().fold(0.0f32, |r, p| r.max((p - centre).length()));
    if centre.is_finite() && radius.is_finite() {
        centre.extend(radius)
    } else {
        Vec4::new(0.0, 0.0, 0.0, f32::INFINITY)
    }
}

/// Clusters side by side that a light touches.
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    first: u32,
    len: u32,
    item: u16,
}

/// The lights of a cluster that more of them touch than it takes. It gathers up to twice its room,
/// then only the strongest stay: a light costs the same however many there are.
#[derive(Debug, Clone, Default)]
struct Crowd {
    /// Numbers and weights.
    lights: Vec<(u16, f32)>,
    /// What a light must have over. Later ones that are the same go: they have higher numbers.
    least: f32,
}

impl Crowd {
    fn add(&mut self, number: u16, weight: f32, room: usize) {
        if weight > self.least {
            self.lights.push((number, weight));
            if self.lights.len() >= room.saturating_mul(2) {
                self.shrink(room);
            }
        }
    }

    /// Leaves the strongest `room` lights.
    fn shrink(&mut self, room: usize) {
        let Some(last) = room.checked_sub(1) else {
            self.lights.clear();
            return;
        };
        if self.lights.len() > room {
            let (_, last, _) = self
                .lights
                .select_nth_unstable_by(last, |a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            self.least = last.1;
            self.lights.truncate(room);
        }
    }
}

/// The lists of all clusters of a view.
#[derive(Debug, Clone, Default)]
pub struct Lists {
    /// For each cluster where its list starts in `items` and how long it is.
    pub table: Vec<[u32; 2]>,
    /// Numbers of lights, ascending in each cluster.
    pub items: Vec<u16>,
    /// Lights that found their cluster full, summed over the clusters.
    pub overflow: u32,
    /// The most lights that touch one cluster.
    pub most: u32,
    spans: Vec<Span>,
    /// How many spans there are before each row of clusters, and the spans row by row.
    rows: Vec<u32>,
    sorted: Vec<Span>,
    /// The clusters of one row.
    crowds: Vec<Crowd>,
}

impl Lists {
    /// Finds the clusters of `items`, at most [`MAX_ITEMS`]. A cluster takes `cap` lights: of more,
    /// those that light its middle the most.
    pub fn assign(&mut self, grid: &mut Grid, items: &[Item], cap: u32) {
        if items.iter().any(|item| item.cone.is_some()) {
            grid.surround();
        }
        self.spans.clear();
        for (number, item) in (0..=u16::MAX).zip(items) {
            touched(grid, item, |first, len| {
                self.spans.push(Span {
                    first,
                    len,
                    item: number,
                });
            });
        }
        // How many lights start in a cluster less those that ended before it: then the sums.
        self.table.clear();
        self.table.resize(grid.len().saturating_add(1), [0, 0]);
        for span in &self.spans {
            if let Some(entry) = self.table.get_mut(span.first as usize) {
                entry[1] = entry[1].wrapping_add(1);
            }
            let end = span.first.saturating_add(span.len);
            if let Some(entry) = self.table.get_mut(end as usize) {
                entry[1] = entry[1].wrapping_sub(1);
            }
        }
        self.table.pop();
        (self.overflow, self.most) = (0, 0);
        let (mut count, mut first) = (0u32, 0u32);
        for entry in &mut self.table {
            count = count.wrapping_add(entry[1]);
            self.most = self.most.max(count);
            self.overflow = self.overflow.saturating_add(count.saturating_sub(cap));
            // The fill counts again, from nothing.
            *entry = [first, 0];
            first = first.saturating_add(count.min(cap));
        }
        self.items.clear();
        self.items.resize(first as usize, 0);
        if self.overflow == 0 {
            for span in &self.spans {
                for entry in part(&mut self.table, span) {
                    if let Some(place) =
                        self.items.get_mut(entry[0].wrapping_add(entry[1]) as usize)
                    {
                        *place = span.item;
                    }
                    entry[1] = entry[1].wrapping_add(1);
                }
            }
        } else {
            self.fill_full(grid, items, cap);
        }
    }

    /// Fills the lists when some clusters are full, one row of clusters after the other.
    fn fill_full(&mut self, grid: &mut Grid, items: &[Item], cap: u32) {
        grid.surround();
        let across = grid.dims[0].max(1);
        let room = cap as usize;
        // A counting sort: the lights of a row stay in their order.
        let row = |span: &Span| span.first.checked_div(across).unwrap_or(0) as usize;
        self.rows.clear();
        self.rows
            .resize(grid.len().div_ceil(across as usize).saturating_add(1), 0);
        for span in &self.spans {
            if let Some(count) = self.rows.get_mut(row(span).saturating_add(1)) {
                *count = count.saturating_add(1);
            }
        }
        let mut sum = 0u32;
        for count in &mut self.rows {
            sum = sum.saturating_add(*count);
            *count = sum;
        }
        self.sorted.clear();
        self.sorted.resize(self.spans.len(), Span::default());
        for span in &self.spans {
            if let Some(next) = self.rows.get_mut(row(span)) {
                if let Some(place) = self.sorted.get_mut(*next as usize) {
                    *place = *span;
                }
                *next = next.saturating_add(1);
            }
        }
        if self.crowds.len() < across as usize {
            self.crowds.resize_with(across as usize, Crowd::default);
        }
        let mut spans = self.sorted.iter().peekable();
        let tables = self.table.chunks_mut(across as usize);
        let spheres = grid.spheres.chunks(across as usize);
        for ((begin, table), spheres) in (0u32..).step_by(across as usize).zip(tables).zip(spheres)
        {
            for crowd in &mut self.crowds {
                crowd.lights.clear();
                // Every weight is over this.
                crowd.least = f32::NEG_INFINITY;
            }
            let end = begin.saturating_add(across);
            while let Some(span) = spans.next_if(|span| span.first < end) {
                let Some(item) = items.get(usize::from(span.item)) else {
                    continue;
                };
                let from = span.first.saturating_sub(begin) as usize;
                let crowds = self.crowds.iter_mut().zip(spheres).skip(from);
                for (crowd, sphere) in crowds.take(span.len as usize) {
                    crowd.add(span.item, item.weight(sphere.truncate()), room);
                }
            }
            for (entry, crowd) in table.iter_mut().zip(&mut self.crowds) {
                crowd.shrink(room);
                crowd.lights.sort_unstable_by_key(|light| light.0);
                let list = self.items.get_mut(entry[0] as usize..).unwrap_or_default();
                for (place, light) in list.iter_mut().zip(&crowd.lights) {
                    *place = light.0;
                }
                entry[1] = u32::try_from(crowd.lights.len()).unwrap_or(cap);
            }
        }
    }

    /// The lights of a cluster.
    #[cfg(test)]
    #[allow(clippy::arithmetic_side_effects, clippy::indexing_slicing)]
    fn of(&self, cluster: usize) -> &[u16] {
        let [first, count] = self.table[cluster];
        &self.items[first as usize..(first + count) as usize]
    }
}

fn part<'a>(table: &'a mut [[u32; 2]], span: &Span) -> impl Iterator<Item = &'a mut [u32; 2]> {
    let end = span.first.saturating_add(span.len);
    table
        .get_mut(span.first as usize..end as usize)
        .unwrap_or_default()
        .iter_mut()
}

/// The signed distance of `p` from a plane.
fn distance(plane: Vec4, p: Vec3) -> f32 {
    plane.x * p.x + plane.y * p.y + plane.z * p.z + plane.w
}

/// The part of a sphere on the positive side of `plane`, if its centre is on the other: it is in the
/// smaller sphere around the circle where they cut. The centre and the square of the radius.
fn cut(plane: Vec4, (centre, square): (Vec3, f32)) -> (Vec3, f32) {
    let s = distance(plane, centre);
    if s < 0.0 {
        (centre - plane.truncate() * s, square - s * s)
    } else {
        (centre, square)
    }
}

/// Calls `out` with the first cluster and the number of clusters for each row of a slice that `item`
/// touches (after Persson). A test that fails for a NaN excludes nothing.
fn touched(grid: &Grid, item: &Item, mut out: impl FnMut(u32, u32)) {
    let [across, down, _] = grid.dims;
    let radius = item.radius * (1.0 + PAD.0) + item.centre.length() * PAD.1 + grid.rounding;
    let whole = (item.centre, radius * radius);
    let area = across.saturating_mul(down);
    for (k, slice) in (0u32..).zip(&grid.slices) {
        let ball = cut(Vec4::new(0.0, 0.0, -1.0, -slice.from), whole);
        let ball = cut(Vec4::new(0.0, 0.0, 1.0, slice.to), ball);
        if ball.1 < 0.0 {
            continue;
        }
        let radius = ball.1.sqrt();
        let below = grid.rows.iter().skip(1);
        for (j, (&upper, &lower)) in (0u32..).zip(grid.rows.iter().zip(below)) {
            if distance(upper, ball.0) < -radius || distance(lower, ball.0) > radius {
                continue;
            }
            let ball = cut(-lower, cut(upper, ball));
            if ball.1 < 0.0 {
                continue;
            }
            let radius = ball.1.sqrt();
            let left = |i: u32| {
                let plane = grid.columns.get(i as usize).copied().unwrap_or_default();
                distance(plane, ball.0)
            };
            let row = k
                .saturating_mul(area)
                .saturating_add(j.saturating_mul(across));
            let sphere = |i: u32| {
                let sphere = grid.spheres.get(row.saturating_add(i) as usize);
                sphere.is_some_and(|s| item.misses(s.truncate(), s.w + grid.rounding))
            };
            let (mut from, mut to) = (0, across);
            while from < to && left(from.saturating_add(1)) > radius {
                from = from.saturating_add(1);
            }
            while to > from && left(to.saturating_sub(1)) < -radius {
                to = to.saturating_sub(1);
            }
            if item.cone.is_some() {
                while from < to && sphere(from) {
                    from = from.saturating_add(1);
                }
                while to > from && sphere(to.saturating_sub(1)) {
                    to = to.saturating_sub(1);
                }
            }
            if from < to {
                out(row.saturating_add(from), to.saturating_sub(from));
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const DIMS: [u32; 3] = [16, 9, 24];

    /// Numbers that look random and are the same in every run.
    struct Dice(u64);

    impl Dice {
        fn unit(&mut self) -> f32 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 40) as f32 / (1u32 << 24) as f32
        }

        fn within(&mut self, reach: f32) -> f32 {
            (self.unit() * 2.0 - 1.0) * reach
        }

        fn direction(&mut self) -> Vec3 {
            loop {
                let v = Vec3::new(self.within(1.0), self.within(1.0), self.within(1.0));
                if (0.01..1.0).contains(&v.length()) {
                    return v.normalize_or(Vec3::X);
                }
            }
        }

        fn item(&mut self, size: f32) -> Item {
            let spread = size * 4.0;
            let position = Vec3::new(
                self.within(spread),
                self.within(spread),
                self.within(spread) - spread * 0.5,
            );
            let reach = size * (0.02 + self.unit() * self.unit());
            let cone = (self.unit() < 0.5).then(|| {
                let angle = 0.05 + self.unit() * 1.52;
                Cone {
                    direction: self.direction(),
                    sin: angle.sin(),
                    cos: angle.cos(),
                }
            });
            Item::new(position, reach, 1.0 + self.unit(), cone)
        }

        /// A point that `item` lights.
        fn lit(&mut self, item: &Item) -> Vec3 {
            loop {
                let v = self.direction();
                if item
                    .cone
                    .is_none_or(|c| v.dot(c.direction) > c.cos + 1.0e-4)
                {
                    // Often close to the border.
                    let part = 1.0 - self.unit().powi(3);
                    return item.position + v * (item.reach * part);
                }
            }
        }
    }

    /// The farthest depth of the lights.
    fn reach(items: &[Item]) -> f32 {
        items
            .iter()
            .fold(0.0f32, |d, item| d.max(item.radius - item.centre.z))
    }

    /// Whether every point that a light reaches is in a cluster that has it. Returns the points
    /// that were in view.
    fn covers(grid: &Grid, lists: &Lists, items: &[Item], dice: &mut Dice) -> u32 {
        let mut seen = 0;
        for (i, item) in items.iter().enumerate() {
            for _ in 0..60 {
                let p = dice.lit(item);
                if let Some(cluster) = grid.cluster_of(p) {
                    seen += 1;
                    let list = lists.of(cluster);
                    assert!(
                        list.contains(&(i as u16)),
                        "{item:?} at {p:?} is not in cluster {cluster} of {:?}",
                        grid.dims
                    );
                }
            }
        }
        seen
    }

    fn projections() -> [Mat4; 7] {
        let shift = Mat4::from_translation(Vec3::new(0.4, -0.3, 0.0));
        [
            Mat4::perspective_infinite_reverse_rh(1.0, 1.8, 0.1),
            Mat4::perspective_infinite_reverse_rh(2.6, 0.4, 0.001),
            Mat4::perspective_infinite_reverse_rh(0.02, 1.0, 5.0),
            // A far plane, and a view off its axis.
            Mat4::perspective_rh(1.2, 1.3, 300.0, 0.5),
            shift * Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1),
            Mat4::orthographic_rh(-40.0, 40.0, -20.0, 20.0, 200.0, 0.0),
            Mat4::orthographic_rh(-8.0, 3.0, -2.0, 9.0, 50.0, -50.0),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(12))]

        #[test]
        fn no_light_is_missing_where_it_shines(seed: u64, size in -3.0f32..4.0) {
            let mut dice = Dice(seed);
            let size = 10f32.powf(size);
            let items: Vec<_> = (0..40).map(|_| dice.item(size)).collect();
            for projection in projections() {
                for dims in [DIMS, [1, 1, 1], [3, 1, 2], [7, 31, 64]] {
                    let most = if dice.unit() < 0.3 { size } else { 1.0e5 };
                    let (mut grid, mut lists) = (Grid::default(), Lists::default());
                    grid.fit(projection, dims, reach(&items), most);
                    lists.assign(&mut grid, &items, MAX_PER_CLUSTER);
                    prop_assert_eq!(lists.overflow, 0);
                    covers(&grid, &lists, &items, &mut dice);
                }
            }
        }
    }

    /// Behind the near plane by less than what its depth rounds away: 1 + z / 200 is 1 there.
    #[test]
    fn a_tiny_light_at_the_near_plane_of_a_large_view_is_not_missing() {
        let position = Vec3::new(0.003_807_270_7, 0.000_992_986_8, 0.000_210_694_27);
        let item = Item::new(position, 0.000_203_088_25, 1.0, None);
        let point = Vec3::new(0.003_830_204, 0.001_013_261_5, 9.926_734_5e-6);
        let projection = Mat4::orthographic_rh(-40.0, 40.0, -20.0, 20.0, 200.0, 0.0);
        let (mut grid, mut lists) = (Grid::default(), Lists::default());
        for most in [0.001, 1.0e5] {
            grid.fit(projection, [3, 1, 2], reach(&[item]), most);
            lists.assign(&mut grid, &[item], MAX_PER_CLUSTER);
            assert_eq!(grid.cluster_of(point), Some(1));
            assert_eq!(lists.of(1), [0]);
        }
    }

    #[test]
    fn lights_around_the_camera_huge_and_far_away() {
        let mut dice = Dice(3);
        let point = |at: Vec3, reach| Item::new(at, reach, 1.0, None);
        let items = [
            point(Vec3::ZERO, 5.0),
            point(Vec3::new(0.0, 0.0, 2.0), 3.0),
            point(Vec3::new(1.0, -2.0, 0.0), 1.0e9),
            point(Vec3::new(0.0, 0.0, -1.0e7), 100.0),
            point(Vec3::new(3.0e6, 1.0e6, -1.0e7), 1.0e7),
            point(Vec3::new(0.0, 0.0, -0.1), 0.01),
        ];
        let mut seen = 0;
        for projection in projections() {
            let (mut grid, mut lists) = (Grid::default(), Lists::default());
            grid.fit(projection, DIMS, reach(&items), 1.0e4);
            lists.assign(&mut grid, &items, MAX_PER_CLUSTER);
            seen += covers(&grid, &lists, &items, &mut dice);
            // One is behind the camera and does not reach its near plane.
            let behind = [point(Vec3::new(0.0, 0.0, 60.0), 9.0)];
            lists.assign(&mut grid, &behind, MAX_PER_CLUSTER);
            assert!(lists.items.is_empty());
        }
        assert!(seen > 300, "{seen}");
    }

    #[test]
    fn small_lights_are_in_few_clusters() {
        let projection = Mat4::perspective_infinite_reverse_rh(1.0, 16.0 / 9.0, 0.1);
        let (mut grid, mut lists) = (Grid::default(), Lists::default());
        grid.fit(projection, DIMS, 100.0, 1.0e4);
        let at = Vec3::new(0.5, 0.4, -20.0);
        let lamp = Item::new(at, 0.5, 1.0, None);
        lists.assign(&mut grid, &[lamp], 64);
        assert!(
            (1..=4).contains(&lists.items.len()),
            "{}",
            lists.items.len()
        );
        // A narrow cone is in far fewer than the sphere around it.
        let cone = Cone {
            direction: Vec3::X,
            sin: 0.2f32.sin(),
            cos: 0.2f32.cos(),
        };
        let spot = Item::new(at - Vec3::X * 10.0, 15.0, 1.0, Some(cone));
        lists.assign(&mut grid, &[spot], 64);
        let narrow = lists.items.len();
        let around = Item::new(spot.centre, spot.radius, 1.0, None);
        lists.assign(&mut grid, &[around], 64);
        assert!(narrow * 2 < lists.items.len(), "{narrow}");
    }

    /// A cap of none is one that is reached at once.
    #[test]
    fn a_cluster_that_takes_none_has_none() {
        let projection = Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, 20.0, 0.0);
        let items = [Item::new(Vec3::new(0.0, 0.0, -10.0), 30.0, 1.0, None); 3];
        let (mut grid, mut lists) = (Grid::default(), Lists::default());
        grid.fit(projection, [2, 2, 2], 40.0, 1.0e4);
        lists.assign(&mut grid, &items, 0);
        assert!(lists.items.is_empty());
        assert_eq!((lists.overflow, lists.most), (3 * 8, 3));
        assert!(
            lists.table.iter().all(|entry| entry[1] == 0),
            "{:?}",
            lists.table
        );
    }

    #[test]
    fn a_full_cluster_keeps_the_strongest_and_counts_the_others() {
        let projection = Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, 20.0, 0.0);
        let mut dice = Dice(5);
        let items: Vec<_> = (0..300)
            .map(|_| {
                let at = Vec3::new(dice.within(9.0), dice.within(9.0), dice.within(9.0) - 10.0);
                Item::new(at, 30.0, 1.0 + dice.unit() * 100.0, None)
            })
            .collect();
        let (mut grid, mut all, mut some) = (Grid::default(), Lists::default(), Lists::default());
        for (dims, cap) in [([1, 1, 1], 7), ([4, 3, 2], 1), ([2, 2, 2], 255)] {
            grid.fit(projection, dims, 20.0, 1.0e4);
            some.assign(&mut grid, &items, cap);
            let clusters = dims.iter().product::<u32>();
            assert_eq!(some.most, 300);
            assert_eq!(some.overflow, (300 - cap) * clusters);
            for cluster in 0..clusters as usize {
                let centre = grid.spheres[cluster].truncate();
                let mut best: Vec<u16> = (0..300).collect();
                best.sort_by(|a, b| {
                    let weight = |i: &u16| items[usize::from(*i)].weight(centre);
                    weight(b).total_cmp(&weight(a)).then(a.cmp(b))
                });
                best.truncate(cap as usize);
                best.sort_unstable();
                assert_eq!(some.of(cluster), best);
            }
        }
        // Clusters with room are as without the full ones.
        let near: Vec<_> = (0..20)
            .map(|i| {
                let at = Vec3::new(-5.0 + i as f32 * 0.5, 0.0, -10.0);
                Item::new(at, 3.0, 1.0, None)
            })
            .collect();
        grid.fit(projection, DIMS, 20.0, 1.0e4);
        all.assign(&mut grid, &near, 255);
        some.assign(&mut grid, &near, 5);
        assert!(some.overflow > 0);
        for cluster in 0..grid.len() {
            let (all, some) = (all.of(cluster), some.of(cluster));
            assert_eq!(some.len(), all.len().min(5));
            assert!(all.len() > 5 || some == all);
            assert!(some.is_sorted());
        }
    }

    #[test]
    fn a_broken_projection_leaves_nothing_out() {
        let items = [Item::new(Vec3::new(0.0, 0.0, -5.0), 1.0, 1.0, None)];
        for bad in [Mat4::ZERO, Mat4::from_cols_array([f32::NAN; 16])] {
            let (mut grid, mut lists) = (Grid::default(), Lists::default());
            grid.fit(bad, DIMS, 6.0, 1.0e4);
            lists.assign(&mut grid, &items, 64);
            assert_eq!(grid.slicing().scale, 0.0);
            assert_eq!(lists.table.len(), grid.len());
            assert_eq!(lists.of(0), [0]);
        }
    }

    #[test]
    fn slices_stay_while_the_reach_changes_a_little() {
        let projection = Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1);
        let mut grid = Grid::default();
        grid.fit(projection, DIMS, 80.0, 1.0e4);
        let first = grid.slicing();
        grid.fit(projection, DIMS, 85.0, 1.0e4);
        assert_eq!(grid.slicing(), first);
        grid.fit(projection, DIMS, 95.0, 1.0e4);
        assert_ne!(grid.slicing(), first);
    }
}
