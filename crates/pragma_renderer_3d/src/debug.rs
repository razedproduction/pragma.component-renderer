//! Debug lines and shapes, and the infinite grid (architecture §6.6).

use pragma_math::{DVec3, Quat, Vec3, scalar};
use pragma_renderer_core::pragma_rhi::{
    BindGroup, BindGroupDescriptor, BindGroupLayoutDescriptor, BlendState, ColorTargetState,
    ColorWrites, CompareFunction, DepthStencilState, FragmentState, MultisampleState,
    PipelineLayoutDescriptor, PrimitiveState, PrimitiveTopology, RenderPipeline,
    RenderPipelineDescriptor, VertexAttribute, VertexBufferLayout, VertexFormat, VertexState,
    VertexStepMode,
};
use pragma_renderer_core::{
    ByteWriter, ColorLoad, Criticality, DepthLoad, ExtractContext, InitContext, LinearRgba,
    PrepareContext, RenderError, RenderFeature, RenderGraphBuilder, RingUse, SCENE_COLOR_FORMAT,
    SCENE_DEPTH_FORMAT, SceneColor, SceneCommands, SceneDepth, ViewDesc, ViewIndex,
};

/// An infinite grid on a horizontal plane, drawn per pixel with distance fade: the editor's
/// and the sandbox's floor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    /// The plane's height (world `y`), in metres.
    pub height: f64,
    /// The size of a cell in metres.
    pub cell: f32,
    /// Every how many cells a major line is drawn.
    pub major_every: u32,
    /// The minor lines' color (display-referred; alpha is the opacity).
    pub color: LinearRgba,
    /// The major lines' color.
    pub major_color: LinearRgba,
    /// The distance from the camera at which the grid has faded out.
    pub fade_distance: f32,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            height: 0.0,
            cell: 1.0,
            major_every: 10,
            color: LinearRgba::new(0.5, 0.5, 0.5, 0.35),
            major_color: LinearRgba::new(0.8, 0.8, 0.8, 0.6),
            fade_distance: 150.0,
        }
    }
}

/// A debug shape: wireframe geometry for one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum DebugShape {
    /// A segment.
    Line {
        /// Start.
        from: DVec3,
        /// End.
        to: DVec3,
    },
    /// A segment with an arrow head at `to`.
    Arrow {
        /// Tail.
        from: DVec3,
        /// Head.
        to: DVec3,
    },
    /// An oriented box.
    Box {
        /// Center.
        center: DVec3,
        /// Half the size along each local axis.
        half_extents: Vec3,
        /// Orientation.
        rotation: Quat,
    },
    /// A sphere, as three great circles.
    Sphere {
        /// Center.
        center: DVec3,
        /// Radius.
        radius: f32,
    },
    /// A circle.
    Circle {
        /// Center.
        center: DVec3,
        /// The circle's plane normal.
        normal: Vec3,
        /// Radius.
        radius: f32,
    },
    /// A capsule along local `y`: two hemispheres joined by a cylinder.
    Capsule {
        /// Center.
        center: DVec3,
        /// Orientation.
        rotation: Quat,
        /// Half the distance between the hemispheres' centers.
        half_height: f32,
        /// Radius.
        radius: f32,
    },
    /// The infinite grid; one per frame (the last one wins).
    Grid(Grid),
}

/// A shape with its color and depth mode, recorded by [`DebugCommands`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DebugDraw {
    /// The shape.
    pub shape: DebugShape,
    /// Its display-referred color: shown as given, whatever the exposure.
    pub color: LinearRgba,
    /// Hidden behind scene geometry (`true`) or drawn over it.
    pub depth_test: bool,
}

/// Immediate debug drawing on [`SceneCommands`]: every shape is drawn by the next rendered
/// frame only, so a system that wants a shape to stay draws it every frame (the engine's
/// `DebugDraw` does). Positions are large-world `f64`.
///
/// ```
/// use pragma_renderer_3d::{DebugCommands, Grid};
/// use pragma_renderer_core::{IdSpace, LinearRgba, SceneCommands};
/// use pragma_math::DVec3;
///
/// let mut commands = SceneCommands::new(&IdSpace::new());
/// commands.debug_grid(Grid::default());
/// commands.debug_line(DVec3::ZERO, DVec3::new(0.0, 1.0, 0.0), LinearRgba::GREEN);
/// commands.debug_sphere(DVec3::new(0.0, 1.0, 0.0), 0.5, LinearRgba::YELLOW);
/// assert_eq!(commands.len(), 3);
/// ```
pub trait DebugCommands {
    /// Draws `draw`.
    fn debug(&mut self, draw: DebugDraw);

    /// A depth-tested line.
    fn debug_line(&mut self, from: DVec3, to: DVec3, color: LinearRgba) {
        self.debug(DebugDraw {
            shape: DebugShape::Line { from, to },
            color,
            depth_test: true,
        });
    }

    /// A depth-tested arrow.
    fn debug_arrow(&mut self, from: DVec3, to: DVec3, color: LinearRgba) {
        self.debug(DebugDraw {
            shape: DebugShape::Arrow { from, to },
            color,
            depth_test: true,
        });
    }

    /// A depth-tested oriented box.
    fn debug_box(&mut self, center: DVec3, half_extents: Vec3, rotation: Quat, color: LinearRgba) {
        self.debug(DebugDraw {
            shape: DebugShape::Box {
                center,
                half_extents,
                rotation,
            },
            color,
            depth_test: true,
        });
    }

    /// A depth-tested wire sphere.
    fn debug_sphere(&mut self, center: DVec3, radius: f32, color: LinearRgba) {
        self.debug(DebugDraw {
            shape: DebugShape::Sphere { center, radius },
            color,
            depth_test: true,
        });
    }

    /// The infinite grid.
    fn debug_grid(&mut self, grid: Grid) {
        self.debug(DebugDraw {
            shape: DebugShape::Grid(grid),
            color: grid.color,
            depth_test: true,
        });
    }
}

impl DebugCommands for SceneCommands {
    fn debug(&mut self, draw: DebugDraw) {
        self.push(draw);
    }
}

/// Bytes per line vertex: camera-relative position (3 × `f32`) and color (4 × `f32`).
const LINE_VERTEX: u32 = 28;
/// Segments of a circle.
const CIRCLE_SEGMENTS: u32 = 32;
/// The grid's data in group 3.
const GRID_SIZE: u32 = 64;

const LINES_MODULE: &str = "#import pragma::view

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> LineOut {
    var out: LineOut;
    out.clip = view.view_proj * vec4<f32>(position, 1.0);
    out.color = color;
    return out;
}

@fragment
fn fs(in: LineOut) -> @location(0) vec4<f32> {
    // Display-referred: undo the exposure the output pass applies.
    return vec4<f32>(in.color.rgb / max(view.exposure, 1e-20), in.color.a);
}
";

const GRID_MODULE: &str = "#import pragma::view
#import pragma::fullscreen

struct Grid {
    // The minor and major colors.
    color: vec4<f32>,
    major_color: vec4<f32>,
    // x: plane height relative to the camera; y: cell; z: major cell; w: fade distance.
    params: vec4<f32>,
    // xy: the camera's x and z modulo the major cell, so lines stay exact far from the origin.
    offset: vec4<f32>,
}

@group(3) @binding(0) var<storage, read> grid: Grid;

struct GridOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

struct GridFragment {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@vertex
fn vs(@builtin(vertex_index) vertex: u32) -> GridOut {
    var out: GridOut;
    out.clip = fullscreen_position(vertex);
    out.ndc = out.clip.xy;
    return out;
}

fn lines(coord: vec2<f32>) -> f32 {
    let width = max(fwidth(coord), vec2<f32>(1e-6));
    let distance = abs(fract(coord - 0.5) - 0.5) / width;
    return 1.0 - min(min(distance.x, distance.y), 1.0);
}

@fragment
fn fs(in: GridOut) -> GridFragment {
    let near = view.inverse_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let direction = normalize(near.xyz / near.w);
    let height = grid.params.x;
    let t = height / direction.y;
    var out: GridFragment;
    if (!(t > 0.0) || abs(direction.y) < 1e-6) {
        discard;
    }
    let hit = direction * t;
    let world = hit.xz + grid.offset.xy;
    let minor = lines(world / grid.params.y);
    let major = lines(world / grid.params.z);
    let fade = 1.0 - smoothstep(grid.params.w * 0.5, grid.params.w, length(hit.xz));
    var color = mix(grid.color, grid.major_color, major);
    color.a = color.a * max(minor, major) * fade;
    if (color.a <= 0.001) {
        discard;
    }
    let clip = view.view_proj * vec4<f32>(hit, 1.0);
    out.depth = clip.z / clip.w;
    out.color = vec4<f32>(color.rgb / max(view.exposure, 1e-20), color.a);
    return out;
}
";

#[derive(Debug, Clone, Copy)]
struct DebugPipelines {
    lines_depth: RenderPipeline,
    lines_overlay: RenderPipeline,
    grid: RenderPipeline,
    /// An empty group for the grid's unused groups 1 and 2.
    empty: BindGroup,
}

#[derive(Debug, Clone, Copy, Default)]
struct LineRange {
    offset: u64,
    size: u64,
    vertices: u32,
}

#[derive(Debug, Clone, Copy)]
struct DebugView {
    view: ViewIndex,
    depth: LineRange,
    overlay: LineRange,
    grid: Option<u32>,
}

#[derive(Debug, Default)]
struct DebugFrame {
    pipelines: Option<DebugPipelines>,
    views: Vec<DebugView>,
}

/// Debug lines and shapes and the infinite grid as a render feature (`"debug"`, optional):
/// drawn over every view after the scene, into [`SceneColor`] with [`SceneDepth`].
///
/// Shapes come from [`DebugCommands`] and last one frame; they are expanded to line segments
/// relative to each view's camera in `f64` (DECISIONS.md #29), so they stay exact far from the
/// origin. Colors are display-referred.
#[derive(Debug, Default)]
pub struct DebugLines {
    shapes: Vec<DebugDraw>,
    pipelines: Option<DebugPipelines>,
    views: Vec<ViewIndex>,
    scratch: Vec<(DVec3, DVec3, LinearRgba)>,
}

impl DebugLines {
    /// The feature, empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn blend_target() -> ColorTargetState {
    ColorTargetState {
        format: SCENE_COLOR_FORMAT,
        blend: Some(BlendState::ALPHA_BLENDING),
        write_mask: ColorWrites::ALL,
    }
}

fn depth(write: bool, compare: CompareFunction) -> DepthStencilState {
    DepthStencilState {
        format: SCENE_DEPTH_FORMAT,
        depth_write_enabled: write,
        depth_compare: compare,
        stencil: Default::default(),
        bias: Default::default(),
    }
}

impl RenderFeature for DebugLines {
    fn name(&self) -> &'static str {
        "debug"
    }

    fn criticality(&self) -> Criticality {
        Criticality::Optional
    }

    fn init(&mut self, cx: &mut InitContext<'_>) -> Result<(), RenderError> {
        cx.shaders()
            .add_module("pragma::debug_lines", LINES_MODULE)?;
        cx.shaders().add_module("pragma::grid", GRID_MODULE)?;
        let lines = cx.shader_module("pragma::debug_lines")?;
        let grid_module = cx.shader_module("pragma::grid")?;
        let layouts = *cx.layouts();
        let device = cx.device();
        let lines_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("debug lines"),
            bind_group_layouts: &[layouts.view],
        })?;
        let empty_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("debug empty"),
            entries: &[],
        })?;
        let empty = device.create_bind_group(
            empty_layout,
            &BindGroupDescriptor {
                label: Some("debug empty"),
                entries: &[],
            },
        )?;
        let grid_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("debug grid"),
            bind_group_layouts: &[layouts.view, empty_layout, empty_layout, layouts.draw],
        })?;
        let attributes = [
            VertexAttribute {
                format: VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            VertexAttribute {
                format: VertexFormat::Float32x4,
                offset: 12,
                shader_location: 1,
            },
        ];
        let buffers = [VertexBufferLayout {
            array_stride: u64::from(LINE_VERTEX),
            step_mode: VertexStepMode::Vertex,
            attributes: &attributes,
        }];
        let targets = [Some(blend_target())];
        let mut line_pipeline = |label: &'static str, compare: CompareFunction| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: lines_layout,
                vertex: VertexState {
                    module: lines,
                    entry_point: Some("vs"),
                    buffers: &buffers,
                },
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::LineList,
                    ..PrimitiveState::default()
                },
                depth_stencil: Some(depth(false, compare)),
                multisample: MultisampleState::default(),
                fragment: Some(FragmentState {
                    module: lines,
                    entry_point: Some("fs"),
                    targets: &targets,
                }),
            })
        };
        let lines_depth = line_pipeline("debug lines", CompareFunction::GreaterEqual)?;
        let lines_overlay = line_pipeline("debug lines (overlay)", CompareFunction::Always)?;
        let grid = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug grid"),
            layout: grid_layout,
            vertex: VertexState {
                module: grid_module,
                entry_point: Some("vs"),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: Some(depth(false, CompareFunction::GreaterEqual)),
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: grid_module,
                entry_point: Some("fs"),
                targets: &targets,
            }),
        })?;
        self.pipelines = Some(DebugPipelines {
            lines_depth,
            lines_overlay,
            grid,
            empty,
        });
        Ok(())
    }

    fn extract(&mut self, cx: &mut ExtractContext<'_>) -> Result<(), RenderError> {
        self.shapes.clear();
        for draw in cx.commands::<DebugDraw>() {
            if self.shapes.try_reserve(1).is_ok() {
                self.shapes.push(draw);
            }
        }
        Ok(())
    }

    fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(), RenderError> {
        let mut frame = cx.table().remove::<DebugFrame>().unwrap_or_default();
        frame.views.clear();
        frame.pipelines = self.pipelines;
        self.views.clear();
        let grid = self.shapes.iter().rev().find_map(|d| match d.shape {
            DebugShape::Grid(grid) => Some(grid),
            _ => None,
        });
        let views: Vec<(ViewIndex, DVec3)> =
            cx.views().iter().map(|v| (v.index(), v.origin())).collect();
        let mut lines = 0u32;
        for (view, origin) in views {
            let mut ranges = [LineRange::default(); 2];
            for (slot, depth_test) in [(0usize, true), (1, false)] {
                self.scratch.clear();
                for draw in self.shapes.iter().filter(|d| d.depth_test == depth_test) {
                    segments(draw, &mut self.scratch);
                }
                if self.scratch.is_empty() {
                    continue;
                }
                let count = u32::try_from(self.scratch.len()).unwrap_or(0);
                let size = count.saturating_mul(2).saturating_mul(LINE_VERTEX);
                let (alloc, bytes) = cx.ring().alloc(size, RingUse::Vertex)?;
                let mut w = ByteWriter::new(bytes);
                for (a, b, color) in &self.scratch {
                    for p in [*a, *b] {
                        let r = (p - origin).as_vec3();
                        w.f32s(&[r.x, r.y, r.z]);
                        w.f32s(&color.to_array());
                    }
                }
                if let Some(range) = ranges.get_mut(slot) {
                    *range = LineRange {
                        offset: alloc.offset_u64(),
                        size: alloc.size_u64(),
                        vertices: count.saturating_mul(2),
                    };
                }
                lines = lines.saturating_add(count);
            }
            let grid_offset = match grid {
                Some(grid) => {
                    let major = f64::from(grid.cell.max(1e-3)) * f64::from(grid.major_every.max(1));
                    let (alloc, bytes) = cx.ring().alloc(GRID_SIZE, RingUse::Draw)?;
                    let mut w = ByteWriter::new(bytes);
                    w.f32s(&grid.color.to_array());
                    w.f32s(&grid.major_color.to_array());
                    w.f32s(&[
                        (grid.height - origin.y) as f32,
                        grid.cell.max(1e-3),
                        major as f32,
                        grid.fade_distance,
                    ]);
                    w.f32s(&[
                        scalar::rem_euclid(origin.x, major) as f32,
                        scalar::rem_euclid(origin.z, major) as f32,
                        0.0,
                        0.0,
                    ]);
                    Some(alloc.offset)
                }
                None => None,
            };
            let [depth, overlay] = ranges;
            if depth.vertices > 0 || overlay.vertices > 0 || grid_offset.is_some() {
                frame.views.push(DebugView {
                    view,
                    depth,
                    overlay,
                    grid: grid_offset,
                });
                self.views.push(view);
            }
        }
        let counters = cx.counters();
        counters.debug_lines = counters.debug_lines.saturating_add(lines);
        cx.table().insert(frame);
        Ok(())
    }

    fn build(&self, graph: &mut RenderGraphBuilder, view: &ViewDesc) -> Result<(), RenderError> {
        let index = view.index();
        if !self.views.contains(&index) {
            return Ok(());
        }
        let color = graph.slot::<SceneColor>()?;
        let depth = graph.slot::<SceneDepth>()?;
        // Without a scene drawn first there is nothing to draw over.
        if color.version() == 0 || depth.version() == 0 {
            return Ok(());
        }
        let mut pass = graph.raster_pass("debug");
        let color = pass.write_color(color, ColorLoad::Load);
        let depth = pass.write_depth(depth, DepthLoad::Load);
        pass.record(move |ctx, rp| {
            let frame = ctx.data::<DebugFrame>()?;
            let missing = RenderError::missing_frame_data::<DebugFrame>;
            let pipelines = frame.pipelines.ok_or_else(missing)?;
            let data = frame
                .views
                .iter()
                .find(|v| v.view == index)
                .ok_or_else(missing)?;
            let (view_group, offset) = ctx.view_bind_group();
            if let Some(grid) = data.grid {
                rp.set_pipeline(pipelines.grid);
                rp.set_bind_group(0, view_group, &[offset]);
                rp.set_bind_group(1, pipelines.empty, &[]);
                rp.set_bind_group(2, pipelines.empty, &[]);
                rp.set_bind_group(3, ctx.draw_bind_group(), &[grid]);
                rp.draw(0..3, 0..1);
            }
            for (range, pipeline) in [
                (data.depth, pipelines.lines_depth),
                (data.overlay, pipelines.lines_overlay),
            ] {
                if range.vertices == 0 {
                    continue;
                }
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, view_group, &[offset]);
                rp.set_vertex_buffer(0, ctx.ring_buffer(), range.offset, Some(range.size));
                rp.draw(0..range.vertices, 0..1);
            }
            Ok(())
        });
        graph.set_slot::<SceneColor>(color);
        graph.set_slot::<SceneDepth>(depth);
        Ok(())
    }
}

/// Expands a shape into line segments (empty for the grid).
fn segments(draw: &DebugDraw, out: &mut Vec<(DVec3, DVec3, LinearRgba)>) {
    let color = draw.color;
    let mut push = |a: DVec3, b: DVec3| {
        if out.try_reserve(1).is_ok() {
            out.push((a, b, color));
        }
    };
    match draw.shape {
        DebugShape::Line { from, to } => push(from, to),
        DebugShape::Arrow { from, to } => {
            push(from, to);
            let dir = (to - from).as_vec3();
            let len = dir.length();
            if len > 0.0 {
                let d = dir / len;
                let side = if d.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
                let u = d.cross(side).normalize_or(Vec3::X);
                let v = d.cross(u);
                let head = len * 0.2;
                for w in [u, -u, v, -v] {
                    push(to, to + ((w * 0.5 - d) * head).as_dvec3());
                }
            }
        }
        DebugShape::Box {
            center,
            half_extents,
            rotation,
        } => {
            let corner = |i: u32| {
                let s = |bit: u32| if i & bit == 0 { -1.0 } else { 1.0 };
                let local = Vec3::new(
                    s(1) * half_extents.x,
                    s(2) * half_extents.y,
                    s(4) * half_extents.z,
                );
                center + (rotation * local).as_dvec3()
            };
            for (a, b) in [
                (0, 1),
                (2, 3),
                (4, 5),
                (6, 7),
                (0, 2),
                (1, 3),
                (4, 6),
                (5, 7),
                (0, 4),
                (1, 5),
                (2, 6),
                (3, 7),
            ] {
                push(corner(a), corner(b));
            }
        }
        DebugShape::Sphere { center, radius } => {
            for normal in [Vec3::X, Vec3::Y, Vec3::Z] {
                circle(
                    center,
                    normal,
                    radius,
                    Quat::IDENTITY,
                    Vec3::ZERO,
                    &mut push,
                );
            }
        }
        DebugShape::Circle {
            center,
            normal,
            radius,
        } => {
            circle(
                center,
                normal,
                radius,
                Quat::IDENTITY,
                Vec3::ZERO,
                &mut push,
            );
        }
        DebugShape::Capsule {
            center,
            rotation,
            half_height,
            radius,
        } => {
            let up = rotation * Vec3::Y;
            let top = up * half_height;
            for offset in [top, -top] {
                circle(center, up, radius, Quat::IDENTITY, offset, &mut push);
                for normal in [rotation * Vec3::X, rotation * Vec3::Z] {
                    circle(center, normal, radius, Quat::IDENTITY, offset, &mut push);
                }
            }
            for side in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
                let s = rotation * side * radius;
                push(center + (s + top).as_dvec3(), center + (s - top).as_dvec3());
            }
        }
        DebugShape::Grid(_) => {}
    }
}

fn circle(
    center: DVec3,
    normal: Vec3,
    radius: f32,
    rotation: Quat,
    offset: Vec3,
    push: &mut impl FnMut(DVec3, DVec3),
) {
    let n = (rotation * normal).normalize_or(Vec3::Y);
    let side = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let u = n.cross(side).normalize_or(Vec3::X) * radius;
    let v = n.cross(u);
    let point = |k: u32| {
        let angle = core::f32::consts::TAU * k as f32 / CIRCLE_SEGMENTS as f32;
        let (s, c) = scalar::sin_cos(angle);
        center + (offset + u * c + v * s).as_dvec3()
    };
    for k in 0..CIRCLE_SEGMENTS {
        push(point(k), point(k.saturating_add(1)));
    }
}
