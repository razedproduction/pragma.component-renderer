//! The editor slice R3 (DECISIONS.md #36, #57): **views on render textures**, the **object-id
//! target**, asynchronous **picking** and **selection outlines**, on a real GPU or the null
//! backend.
//!
//! One scene (a ground plane, cubes, spheres and a spinning cube, each with a stable object id)
//! renders into three render textures each frame, shown by the UI path as three panels of a
//! window (an offscreen surface here):
//!
//! - **PERSPECTIVE**: a perspective camera with an object-id target;
//! - **TOP**: an orthographic camera looking straight down at the same scene;
//! - **OBJECT IDS**: the perspective camera's object-id target in false colors
//!   (`DebugView::ObjectIds`).
//!
//! A scripted **cursor** moves over the panels. Every frame it asks `Renderer::pick` for the
//! object under it, in the panel's render texture; the answer arrives in a later frame's
//! report, without the frame ever waiting for the GPU. The hovered object gets a thin white
//! **outline** (group 1), and a label next to the cursor shows its id and the frames the answer
//! took; at scripted **clicks** the hovered object becomes the selection (an orange outline,
//! group 0). Halfway the window is **resized**: the panels and their render textures follow
//! (the old textures are destroyed once unused, nothing leaks).
//!
//! Every frame is rendered once on 1 worker and once on 4; the capture hashes (and, on a GPU,
//! the read-back pixels and the pick answers) must be identical.
//!
//! ```text
//! cargo run -p pragma_renderer --example views_pick                              # null backend
//! cargo run -p pragma_renderer --example views_pick -- --adapter lavapipe --out target/views_pick
//! cargo run -p pragma_renderer --example views_pick --features wgpu -- --provider wgpu --adapter warp --out target/views_pick
//! ```
//!
//! `--diagnostics` cycles the perspective camera through three debug modes and checks one
//! asynchronous HDR capture per mode. `--quick-diagnostics` runs the same capture checks
//! over 30 frames at half resolution for software adapters. With `--out` it also saves raw RGBA16Float images.
//! The GPU is reached through native Vulkan; `--provider wgpu` takes the wgpu provider instead (cargo
//! feature `wgpu`). `--adapter any` is the first adapter there is.
//!
//! `--lockstep` waits for the GPU after every frame and uses each pick's answer three frames after
//! it was asked, whatever the speed of the provider. The outlines and the label then change in the
//! same frames, so the hashes of two providers can be compared.
//!
//! `--budget` measures the frames instead (CPU and GPU time, `support/budget.rs`), without
//! reading pixels back. `frame_budget` measures another scene in the same way.
//!
//! `--out DIR` writes screenshots (`DIR/<adapter>/shots/*.png`) and every frame resampled to
//! 1120×630 for a video (`DIR/<adapter>/video/NNNN.png`); CI turns those into an MP4 and a GIF.
// An example: small integer arithmetic, fixed arrays and pixel loops.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::too_many_lines
)]

#[path = "support/adapter.rs"]
mod adapter;
#[path = "support/budget.rs"]
mod budget;

use std::collections::VecDeque;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use adapter::Choice;
use budget::Budget;
use pragma_renderer::core::{
    FrameInput, FrameOutcome, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, PickResult, RenderFeature, RenderTarget, RenderTextureDesc, Renderer,
    RendererDescriptor, SceneCommands, SkipReason, SurfaceDesc, SurfaceId, TextureId,
};
use pragma_renderer::d2::{
    UiCommands, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc, UiTextureFormat,
    UiTextureId, UiVertex, ui_color,
};
use pragma_renderer::d3::{
    Background, Camera, DebugCommands, DebugLines, DebugView, DirectionalLight, Grid, Light,
    MeshInstance, Outline, OutlineCommands, Projection, Scene3d, Scene3dCommands, SelectionOutline,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2, Vec3, scalar};
use pragma_renderer::pragma_rhi::Backend;
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};

type Res<T> = Result<T, Box<dyn Error>>;

/// 6 seconds at 30 frames per second.
const FRAMES: u64 = 180;
const DELTA: f32 = 1.0 / 30.0;
const SIZE: (u32, u32) = (960, 540);
const RESIZED: (u32, u32) = (1120, 630);
const RESIZE_AT: u64 = 120;
/// The video's frame size: every frame is resampled to it.
const VIDEO: (u32, u32) = RESIZED;
/// Frames at which the cursor clicks: the hovered object becomes the selection.
const CLICKS: [u64; 3] = [36, 92, 146];
/// Frames saved as screenshots.
const SHOTS: [(u64, &str); 6] = [
    (24, "hover_perspective"),
    (40, "selected"),
    (112, "hover_top"),
    (150, "selected_ids"),
    (RESIZE_AT + 1, "resized"),
    (FRAMES - 1, "last"),
];

/// The scene's objects: (stable object id, position, cube or sphere, material index).
const OBJECTS: [(u64, [f64; 3], bool, usize); 7] = [
    (1001, [-4.0, 0.6, 0.0], true, 0),
    (1002, [-2.0, 0.6, -2.0], false, 1),
    (1003, [0.0, 0.6, 0.5], true, 2),
    (1004, [2.0, 0.6, -2.0], false, 0),
    (1005, [4.0, 0.6, 0.0], true, 1),
    (1006, [-1.0, 0.6, 3.0], false, 2),
    (1007, [2.5, 0.6, 3.0], true, 2),
];
/// The spinning cube's object id.
const SPINNER: u64 = 1100;
const SPINNER_AT: [f64; 3] = [0.0, 2.6, -1.0];

// -------------------------------------------------------------------------------------------
// A 5×7 bitmap font: the stub of an engine-rasterized glyph atlas.

const GLYPHS: &[(char, [u8; 7])] = &[
    ('A', [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
    ('B', [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E]),
    ('C', [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E]),
    ('D', [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E]),
    ('E', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F]),
    ('F', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10]),
    ('G', [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F]),
    ('H', [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
    ('I', [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('J', [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C]),
    ('K', [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11]),
    ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F]),
    ('M', [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11]),
    ('N', [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11]),
    ('O', [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
    ('P', [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10]),
    ('Q', [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D]),
    ('R', [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11]),
    ('S', [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E]),
    ('T', [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
    ('U', [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
    ('V', [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04]),
    ('W', [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A]),
    ('X', [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11]),
    ('Y', [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04]),
    ('Z', [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F]),
    ('0', [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E]),
    ('1', [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
    ('2', [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
    ('3', [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E]),
    ('4', [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02]),
    ('5', [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E]),
    ('6', [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E]),
    ('7', [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08]),
    ('8', [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E]),
    ('9', [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C]),
    (':', [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00]),
    ('.', [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C]),
    ('-', [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00]),
    ('+', [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00]),
    ('/', [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x00]),
    ('#', [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A]),
    ('%', [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03]),
    ('(', [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02]),
    (')', [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08]),
    ('=', [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00]),
    ('>', [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08]),
    ('X', [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11]),
];
const ATLAS: (u32, u32) = (128, 32);
const CELL: (u32, u32) = (6, 8);
const ATLAS_COLUMNS: u32 = ATLAS.0 / CELL.0;

/// The glyph atlas: a coverage page filled glyph by glyph as text uses them.
struct Atlas {
    page: UiTextureId,
    uploaded: Vec<char>,
}

impl Atlas {
    fn cell(c: char) -> Option<(u32, u32)> {
        let index = GLYPHS.iter().position(|(g, _)| *g == c)? as u32;
        Some((
            (index % ATLAS_COLUMNS) * CELL.0,
            (index / ATLAS_COLUMNS) * CELL.1,
        ))
    }

    fn require(&mut self, commands: &mut SceneCommands, text: &str) -> Res<()> {
        for c in text.chars() {
            if c == ' ' || self.uploaded.contains(&c) {
                continue;
            }
            let (Some((x, y)), Some((_, rows))) =
                (Self::cell(c), GLYPHS.iter().find(|(g, _)| *g == c))
            else {
                continue;
            };
            let texels = rows
                .iter()
                .flat_map(|row| {
                    (0..5).map(move |bit| if row & (0x10 >> bit) != 0 { 255 } else { 0 })
                })
                .collect();
            commands.update_ui_texture(
                self.page,
                x,
                y,
                ImageData::new(ImageFormat::R8Unorm, 5, 7, texels)?,
            );
            self.uploaded.push(c);
        }
        Ok(())
    }
}

/// Accumulates one mesh (one batch).
#[derive(Default)]
struct Mesh {
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
}

impl Mesh {
    fn quad(&mut self, rect: Rect, uv: Rect, color: [u8; 4]) {
        let base = self.vertices.len() as u32;
        let corners = [
            (rect.min, uv.min),
            (
                Vec2::new(rect.max.x, rect.min.y),
                Vec2::new(uv.max.x, uv.min.y),
            ),
            (rect.max, uv.max),
            (
                Vec2::new(rect.min.x, rect.max.y),
                Vec2::new(uv.min.x, uv.max.y),
            ),
        ];
        for (position, uv) in corners {
            self.vertices.push(UiVertex::new(position, uv, color));
        }
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }

    fn rect(&mut self, rect: Rect, color: [u8; 4]) {
        self.quad(rect, Rect::from_min_max(Vec2::ZERO, Vec2::ONE), color);
    }

    /// A frame `width` pixels wide inside `rect`.
    fn frame(&mut self, rect: Rect, width: f32, color: [u8; 4]) {
        let (min, max) = (rect.min, rect.max);
        self.rect(
            Rect::from_min_max(min, Vec2::new(max.x, min.y + width)),
            color,
        );
        self.rect(
            Rect::from_min_max(Vec2::new(min.x, max.y - width), max),
            color,
        );
        self.rect(
            Rect::from_min_max(min, Vec2::new(min.x + width, max.y)),
            color,
        );
        self.rect(
            Rect::from_min_max(Vec2::new(max.x - width, min.y), max),
            color,
        );
    }

    fn triangle(&mut self, points: [Vec2; 3], color: [u8; 4]) {
        let base = self.vertices.len() as u32;
        for p in points {
            self.vertices.push(UiVertex::new(p, Vec2::ZERO, color));
        }
        self.indices.extend([base, base + 1, base + 2]);
    }

    fn text(&mut self, origin: Vec2, scale: f32, text: &str, color: [u8; 4]) {
        let mut x = origin.x;
        for c in text.chars() {
            if let Some((cx, cy)) = Atlas::cell(c) {
                let rect = Rect::from_min_size(Vec2::new(x, origin.y), Vec2::new(5.0, 7.0) * scale);
                let (w, h) = (ATLAS.0 as f32, ATLAS.1 as f32);
                let uv = Rect::from_min_max(
                    Vec2::new(cx as f32 / w, cy as f32 / h),
                    Vec2::new((cx + 5) as f32 / w, (cy + 7) as f32 / h),
                );
                self.quad(rect, uv, color);
            }
            x += 6.0 * scale;
        }
    }

    fn push(self, frame: &mut UiFrame, texture: UiTexture) -> Res<()> {
        if !self.indices.is_empty() {
            frame.push_mesh(texture, None, &self.vertices, &self.indices)?;
        }
        Ok(())
    }
}

// -------------------------------------------------------------------------------------------
// The panels and the cursor's script.

/// The panels' titles.
const TITLES: [&str; 3] = ["PERSPECTIVE", "TOP", "OBJECT IDS - FALSE COLORS"];
const HEADER: f32 = 40.0;
const TITLE: f32 = 22.0;
const MARGIN: f32 = 12.0;

/// The image rectangles of the three panels for a window of `size`, in whole pixels: the
/// perspective panel on the left, the top and object-id panels on the right.
fn layout(size: (u32, u32)) -> [Rect; 3] {
    let (w, h) = (size.0 as f32, size.1 as f32);
    let left_w = ((w - 3.0 * MARGIN) * 0.58).round();
    let right_x = 2.0 * MARGIN + left_w;
    let right_w = w - MARGIN - right_x;
    let top = HEADER + TITLE;
    let column_h = h - top - MARGIN;
    let half = ((column_h - TITLE - MARGIN) * 0.5).round();
    [
        Rect::from_min_size(Vec2::new(MARGIN, top), Vec2::new(left_w, column_h)),
        Rect::from_min_size(Vec2::new(right_x, top), Vec2::new(right_w, half)),
        Rect::from_min_size(
            Vec2::new(right_x, top + half + MARGIN + TITLE),
            Vec2::new(right_w, column_h - half - MARGIN - TITLE),
        ),
    ]
}

fn texture_size(rect: Rect) -> (u32, u32) {
    (rect.width() as u32, rect.height() as u32)
}

/// The cursor's waypoints: (frame, panel, position as fractions of the panel's image).
const PATH: [(u64, usize, f32, f32); 22] = [
    (0, 0, 0.05, 0.85),
    (10, 0, 0.20, 0.50),
    (20, 0, 0.20, 0.50),
    (28, 0, 0.37, 0.61),
    (42, 0, 0.37, 0.61),
    (50, 0, 0.57, 0.44),
    (58, 0, 0.57, 0.44),
    (66, 0, 0.71, 0.50),
    (72, 0, 0.71, 0.50),
    (84, 1, 0.30, 0.45),
    (96, 1, 0.30, 0.45),
    (104, 1, 0.50, 0.36),
    (116, 1, 0.50, 0.36),
    (124, 1, 0.70, 0.45),
    (130, 1, 0.70, 0.45),
    (138, 2, 0.37, 0.61),
    (150, 2, 0.37, 0.61),
    (156, 2, 0.56, 0.62),
    (166, 2, 0.56, 0.62),
    (172, 2, 0.435, 0.33),
    (178, 2, 0.435, 0.33),
    (180, 2, 0.435, 0.33),
];

/// The cursor in window pixels at `frame` for `panels`.
fn cursor(frame: u64, panels: &[Rect; 3]) -> Vec2 {
    let at = |(_, panel, u, v): (u64, usize, f32, f32)| {
        let r = panels[panel];
        Vec2::new(r.min.x + u * r.width(), r.min.y + v * r.height()).round()
    };
    for pair in PATH.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if frame >= a.0 && frame < b.0 {
            let t = (frame - a.0) as f32 / (b.0 - a.0) as f32;
            let s = t * t * (3.0 - 2.0 * t);
            return (at(a) + (at(b) - at(a)) * s).round();
        }
    }
    at(PATH[PATH.len() - 1])
}

/// The panel under `point` and the pixel of its render texture.
fn hit(point: Vec2, panels: &[Rect; 3]) -> Option<(usize, u32, u32)> {
    panels.iter().enumerate().find_map(|(i, r)| {
        (point.x >= r.min.x && point.y >= r.min.y && point.x < r.max.x && point.y < r.max.y)
            .then_some((i, (point.x - r.min.x) as u32, (point.y - r.min.y) as u32))
    })
}

/// What the UI shows besides the panels.
struct Hud<'a> {
    frame: u64,
    size: (u32, u32),
    cursor: Vec2,
    hovered: Option<u64>,
    latency: Option<u64>,
    selected: Option<u64>,
    clicked: bool,
    panels: &'a [Rect; 3],
    textures: &'a [TextureId; 3],
}

/// The window's UI for this frame.
fn build_ui(
    commands: &mut SceneCommands,
    atlas: &mut Atlas,
    target: RenderTarget,
    hud: &Hud<'_>,
) -> Res<UiFrame> {
    let (w, h) = (hud.size.0 as f32, hud.size.1 as f32);
    let mut ui = UiFrame::new(target).with_layout_size(hud.size.0, hud.size.1);
    let white = ui_color(LinearRgba::WHITE);
    let accent = ui_color(LinearRgba::new(1.0, 0.55, 0.1, 1.0));
    let dim = ui_color(LinearRgba::new(0.55, 0.62, 0.75, 1.0));
    let mut back = Mesh::default();
    back.rect(
        Rect::from_min_size(Vec2::ZERO, Vec2::new(w, h)),
        ui_color(LinearRgba::new(0.015, 0.018, 0.03, 1.0)),
    );
    let mut text = Mesh::default();
    let heading = "PRAGMA RENDERER R3";
    text.text(Vec2::new(MARGIN, 12.0), 2.0, heading, white);
    let status = format!(
        "FRAME {:03}  WINDOW {}X{}  SELECTED {}",
        hud.frame,
        hud.size.0,
        hud.size.1,
        hud.selected
            .map_or_else(|| "NONE".to_owned(), |id| id.to_string())
    );
    let status_x = w - MARGIN - status.len() as f32 * 6.0 * 1.5;
    text.text(Vec2::new(status_x, 15.0), 1.5, &status, dim);
    for (i, panel) in hud.panels.iter().enumerate() {
        let title = format!(
            "{}  {}X{}",
            TITLES[i],
            panel.width() as u32,
            panel.height() as u32
        );
        text.text(
            Vec2::new(panel.min.x + 2.0, panel.min.y - TITLE + 6.0),
            1.5,
            &title,
            if i == 2 { dim } else { white },
        );
        back.frame(
            Rect::from_min_max(panel.min - Vec2::splat(2.0), panel.max + Vec2::splat(2.0)),
            2.0,
            ui_color(LinearRgba::new(0.2, 0.26, 0.4, 1.0)),
        );
    }
    let mut images = Vec::new();
    for (panel, texture) in hud.panels.iter().zip(hud.textures) {
        let mut image = Mesh::default();
        image.rect(*panel, white);
        images.push((image, *texture));
    }

    // The cursor: an arrow with a dark rim, and the label of the picked object.
    let mut cursor = Mesh::default();
    let c = hud.cursor;
    let arrow = |scale: f32| {
        [
            c + Vec2::new(-1.0, -2.0) * (scale - 1.0),
            c + Vec2::new(0.0, 18.0) * scale,
            c + Vec2::new(13.0, 13.0) * scale,
        ]
    };
    cursor.triangle(arrow(1.25), ui_color(LinearRgba::new(0.0, 0.0, 0.0, 0.9)));
    cursor.triangle(arrow(1.0), if hud.clicked { accent } else { white });
    let label = match (hud.hovered, hud.latency) {
        (Some(id), Some(latency)) => format!("ID {id} +{latency}F"),
        (None, Some(latency)) => format!("NONE +{latency}F"),
        _ => "...".to_owned(),
    };
    let label_rect = Rect::from_min_size(
        c + Vec2::new(18.0, 18.0),
        Vec2::new(label.len() as f32 * 12.0 + 12.0, 26.0),
    );
    cursor.rect(
        label_rect,
        ui_color(LinearRgba::new(0.02, 0.03, 0.08, 0.85)),
    );
    cursor.frame(
        label_rect,
        1.0,
        if hud.hovered.is_some() { accent } else { dim },
    );
    let mut label_text = Mesh::default();
    label_text.text(label_rect.min + Vec2::new(6.0, 6.0), 2.0, &label, white);

    atlas.require(commands, heading)?;
    atlas.require(commands, &status)?;
    atlas.require(commands, &TITLES.concat())?;
    atlas.require(commands, "0123456789X+FNONE.")?;
    atlas.require(commands, &label)?;

    back.push(&mut ui, UiTexture::White)?;
    for (image, texture) in images {
        image.push(&mut ui, UiTexture::Asset(texture))?;
    }
    text.push(&mut ui, UiTexture::Page(atlas.page))?;
    cursor.push(&mut ui, UiTexture::White)?;
    label_text.push(&mut ui, UiTexture::Page(atlas.page))?;
    Ok(ui)
}

// -------------------------------------------------------------------------------------------
// The run.

/// A checker texture for the ground.
fn checker() -> Res<ImageData> {
    let texels = (0..64u32)
        .flat_map(|i| {
            if ((i % 8) + (i / 8)) % 2 == 0 {
                [200, 200, 205, 255]
            } else {
                [90, 92, 100, 255]
            }
        })
        .collect();
    Ok(ImageData::new(ImageFormat::Rgba8UnormSrgb, 8, 8, texels)?)
}

/// One run's per-frame capture hashes, pixel hashes and pick answers.
struct Run {
    captures: Vec<u64>,
    pixels: Vec<u64>,
    picks: Vec<(u64, Option<u64>)>,
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn run(options: &Options, workers: usize, out: Option<&Path>) -> Res<Run> {
    let diagnostics = options.diagnostics || options.quick;
    let (_instance, adapter) = options.gpu.open()?;
    let (initial, resized, frames) = if options.quick {
        ((480, 270), (560, 315), 30)
    } else if options.budget {
        (SIZE, SIZE, Budget::total(&adapter))
    } else {
        (SIZE, RESIZED, FRAMES)
    };
    let period = frames / 3;
    let gpu = adapter.info().backend != Backend::Null;
    let features: Vec<Box<dyn RenderFeature>> = vec![
        Box::new(Scene3d::new()),
        Box::new(SelectionOutline::new()),
        Box::new(DebugLines::new()),
        Box::new(UiRenderer::new()),
    ];
    let (mut budget, mut renderer) = if options.budget {
        let (budget, renderer) =
            Budget::start("views_pick", &adapter, options.gpu.settings(), features)?;
        (Some(budget), renderer)
    } else {
        let desc = RendererDescriptor::default();
        let mut renderer = Renderer::new(&adapter, &desc, features)?;
        renderer.apply_settings(options.gpu.settings())?;
        (None, renderer)
    };
    let window: SurfaceId = renderer.add_offscreen_surface(&SurfaceDesc {
        width: initial.0,
        height: initial.1,
        ..SurfaceDesc::default()
    })?;
    let target = RenderTarget::Surface(window);
    let mut size = initial;
    let mut panels = layout(size);

    let mut commands = renderer.commands();
    // The panels' render textures, sized like their images.
    let textures: [TextureId; 3] = [0, 1, 2].map(|i| {
        let (w, h) = texture_size(panels[i]);
        commands.add_render_texture(RenderTextureDesc::new(w, h))
    });
    let cube = commands.add_mesh(MeshData::cube(1.2)?);
    let sphere = commands.add_mesh(MeshData::sphere(0.7, 32, 16)?);
    let ground = commands.add_mesh(MeshData::plane(Vec2::splat(40.0))?);
    let checker = commands.add_texture(checker()?);
    let ground_material = commands.add_material(MaterialDesc {
        base_color_texture: Some(checker),
        roughness: 0.9,
        ..MaterialDesc::default()
    });
    let materials = [
        commands.add_material(MaterialDesc::lit(LinearRgba::rgb(0.8, 0.12, 0.1))),
        commands.add_material(MaterialDesc {
            base_color: LinearRgba::rgb(0.95, 0.7, 0.2),
            roughness: 0.45,
            ..MaterialDesc::default()
        }),
        commands.add_material(MaterialDesc::lit(LinearRgba::rgb(0.1, 0.35, 0.8))),
    ];
    // The ground draws object id 0: not pickable.
    let _ = commands.spawn_mesh(MeshInstance::new(
        ground,
        ground_material,
        LargeTransform::IDENTITY,
    ));
    for (object, [x, y, z], is_cube, material) in OBJECTS {
        let _ = commands.spawn_mesh(
            MeshInstance::new(
                if is_cube { cube } else { sphere },
                materials[material],
                LargeTransform::from_translation(DVec3::new(x, y, z)),
            )
            .with_object(object),
        );
    }
    let spinner = commands.spawn_mesh(
        MeshInstance::new(
            cube,
            materials[1],
            LargeTransform::from_translation(DVec3::from_array(SPINNER_AT)),
        )
        .with_object(SPINNER),
    );
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    let perspective_at = |t: f32| Camera {
        position: DVec3::new(f64::from(scalar::sin(t * 0.35)) * 1.5, 6.0, 11.5),
        rotation: Quat::from_rotation_x(-0.45),
        object_ids: true,
        ..Camera::new(RenderTarget::Texture(textures[0]))
    };
    let perspective = commands.spawn_camera(perspective_at(0.0));
    let _top = commands.spawn_camera(Camera {
        position: DVec3::new(0.0, 30.0, 0.5),
        rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
        projection: Projection::Orthographic {
            height: 11.0,
            near: 0.1,
            far: 100.0,
        },
        background: Background::Color(LinearRgba::rgb(0.05, 0.06, 0.09)),
        object_ids: true,
        ..Camera::new(RenderTarget::Texture(textures[1]))
    });
    let ids_at = |t: f32| Camera {
        debug_view: DebugView::ObjectIds,
        ..perspective_at(t).clone_to(RenderTarget::Texture(textures[2]))
    };
    let ids_camera = commands.spawn_camera(ids_at(0.0));
    let atlas_page = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Coverage, ATLAS.0, ATLAS.1)
            .with_filter(UiFilter::Nearest),
        None,
    );
    renderer.apply(commands)?;
    let mut atlas = Atlas {
        page: atlas_page,
        uploaded: Vec::new(),
    };

    let pool = ThreadPool::new(PoolConfig::default().with_workers(workers))?;
    let mut result = Run {
        captures: Vec::new(),
        pixels: Vec::new(),
        picks: Vec::new(),
    };
    let mut input = FrameInput::fixed(0, DELTA);
    // Pick bookkeeping: (request, frame asked); the newest answer wins.
    let mut asked: Vec<(u64, u64)> = Vec::new();
    let mut newest: Option<PickResult> = None;
    let mut hovered: Option<u64> = None;
    let mut latency: Option<u64> = None;
    let mut waiting = VecDeque::new();
    let mut selected: Option<u64> = None;
    let modes = [
        DebugView::Normals,
        DebugView::Overdraw,
        DebugView::Wireframe,
    ];
    let mut received = 0;
    let mut timings = Vec::new();
    for frame in 0..frames {
        let t = input.time() as f32;
        let mut commands = renderer.commands();
        if frame == 2 * period {
            // The window grows: the panels and their render textures follow.
            size = resized;
            renderer.resize_surface(window, size.0, size.1)?;
            panels = layout(size);
            for (texture, panel) in textures.iter().zip(&panels) {
                let (w, h) = texture_size(*panel);
                commands.resize_render_texture(*texture, w, h);
            }
        }
        commands.set_mesh_transform(
            spinner,
            LargeTransform::new(
                DVec3::from_array(SPINNER_AT),
                Quat::from_rotation_y(t * 1.5),
                Vec3::ONE,
            ),
        );
        let mut camera = perspective_at(t);
        if diagnostics {
            camera.debug_view = modes[(frame / period) as usize];
            if frame % period == 5 {
                renderer.capture(pragma_renderer::core::ViewIndex(0))?;
                if renderer
                    .capture(pragma_renderer::core::ViewIndex(0))
                    .is_ok()
                {
                    return Err("accepted duplicate capture".into());
                }
            }
        }
        commands.update_camera(perspective, camera);
        commands.update_camera(ids_camera, ids_at(t));
        // Slightly above the ground: coplanar with it, the grid would z-fight.
        commands.debug_grid(Grid {
            height: 0.005,
            ..Grid::default()
        });
        let clicked = CLICKS.contains(&frame);
        if clicked {
            selected = hovered;
        }
        match selected {
            Some(id) => commands.set_outline(
                0,
                Outline::new(vec![id], LinearRgba::new(1.0, 0.5, 0.05, 1.0)).with_width(3.0),
            ),
            None => commands.clear_outline(0),
        }
        match hovered.filter(|id| Some(*id) != selected) {
            Some(id) => commands.set_outline(
                1,
                Outline::new(vec![id], LinearRgba::new(1.0, 1.0, 1.0, 0.9)).with_width(1.5),
            ),
            None => commands.clear_outline(1),
        }
        // Ask for the object under the cursor; the answer comes in a later frame.
        let position = cursor(frame % FRAMES, &panels);
        if let Some((panel, x, y)) = hit(position, &panels) {
            let request = renderer.pick(RenderTarget::Texture(textures[panel]), x, y);
            asked.push((request.0, frame));
        }
        let ui = build_ui(
            &mut commands,
            &mut atlas,
            target,
            &Hud {
                frame,
                size,
                cursor: position,
                hovered,
                latency,
                selected,
                clicked,
                panels: &panels,
                textures: &textures,
            },
        )?;
        commands.set_ui(ui);
        renderer.apply(commands)?;
        let start = std::time::Instant::now();
        let report = match &mut budget {
            Some(budget) => budget.render(&mut renderer, &pool, &input)?,
            None => renderer.render(&pool, &input)?,
        };
        if frame >= 20 {
            timings.push(start.elapsed().as_micros());
        }
        if options.lockstep {
            renderer.wait_idle()?;
        }
        if diagnostics && let Some(image) = renderer.poll_capture() {
            let image = image?;
            if image.frame != received * period + 5
                || image.pixels.len() != image.width as usize * image.height as usize * 8
            {
                return Err("wrong capture frame or extent".into());
            }
            if gpu
                && !image
                    .pixels
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .any(|p| p[..6].iter().any(|b| *b != 0))
            {
                return Err("empty capture".into());
            }
            if let Some(dir) = out {
                std::fs::create_dir_all(dir)?;
                std::fs::write(
                    dir.join(format!(
                        "{:?}-{}x{}.rgba16f",
                        modes[received as usize], image.width, image.height
                    )),
                    image.pixels,
                )?;
            }
            received += 1;
        }
        if report.outcome != FrameOutcome::Presented
            && report.outcome != FrameOutcome::Skipped(SkipReason::Resized)
        {
            return Err(format!("frame {frame}: {:?}", report.outcome).into());
        }
        if !report.warnings.is_empty() || !report.quarantined.is_empty() {
            return Err(format!(
                "frame {frame}: {:?} {:?}",
                report.warnings, report.quarantined
            )
            .into());
        }
        waiting.extend(report.picks.iter().copied());
        let mut answers = Vec::new();
        while let Some(pick) = waiting.front().copied() {
            let age = asked
                .iter()
                .find(|(r, _)| *r == pick.request.0)
                .map_or(0, |(_, f)| frame - f);
            if options.lockstep && age < LOCKSTEP_LATENCY {
                break;
            }
            answers.push(pick);
            waiting.pop_front();
        }
        for pick in &answers {
            result
                .picks
                .push((pick.request.0, pick.object.map(|o| o.get())));
            if newest.is_none_or(|n| n.request < pick.request) {
                newest = Some(*pick);
            }
        }
        if let Some(pick) = newest {
            hovered = pick.object.map(|o| o.get());
            latency = asked
                .iter()
                .find(|(r, _)| *r == pick.request.0)
                .map(|(_, f)| frame - f);
        }
        if budget.is_some() {
            input = input.next(DELTA);
            continue;
        }
        let texels = renderer.read_surface(window)?;
        let c = report.counters;
        if workers == 1 {
            println!(
                "frame {frame:3}: {}x{}, {} views, {} passes, {} draws, picks {:?}, hovered {:?}, selected {:?}, capture {:016x}, pixels {:016x}",
                size.0,
                size.1,
                c.views,
                c.passes,
                c.draws,
                answers
                    .iter()
                    .map(|p| (p.request.0, p.object.map(|o| o.get())))
                    .collect::<Vec<_>>(),
                hovered,
                selected,
                report.capture_hash,
                fnv(&texels)
            );
            if let Some(dir) = out {
                if let Some((_, shot)) = SHOTS.iter().find(|(f, _)| *f == frame) {
                    write_png(
                        &dir.join("shots").join(format!("{frame:03}_{shot}.png")),
                        size.0,
                        size.1,
                        &texels,
                    )?;
                    if *shot == "selected" {
                        // The panels' render textures on their own.
                        for ((texture, panel), name) in
                            textures
                                .iter()
                                .zip(&panels)
                                .zip(["perspective", "top", "ids"])
                        {
                            let bytes = renderer.read_render_texture(*texture)?;
                            let (w, h) = texture_size(*panel);
                            write_png(
                                &dir.join("shots")
                                    .join(format!("{frame:03}_texture_{name}.png")),
                                w,
                                h,
                                &bytes,
                            )?;
                        }
                    }
                }
                let video = resample(&texels, size, VIDEO);
                write_png(
                    &dir.join("video").join(format!("{frame:04}.png")),
                    VIDEO.0,
                    VIDEO.1,
                    &video,
                )?;
            }
        }
        result.captures.push(report.capture_hash);
        result.pixels.push(fnv(&texels));
        input = input.next(DELTA);
    }
    renderer.wait_idle()?;
    if let Some(budget) = budget {
        budget.print();
        return Ok(result);
    }
    if gpu {
        // On a GPU the cursor must have found objects.
        let found = result.picks.iter().filter(|(_, o)| o.is_some()).count();
        if found == 0 {
            return Err("no pick found an object".into());
        }
    }
    if diagnostics && received != 3 {
        return Err("missing capture".into());
    }
    timings.sort_unstable();
    println!(
        "render CPU median after warmup: {} us",
        timings[timings.len() / 2]
    );
    Ok(result)
}

/// A camera's settings on another target.
trait CloneTo {
    fn clone_to(self, target: RenderTarget) -> Self;
}

impl CloneTo for Camera {
    fn clone_to(self, target: RenderTarget) -> Self {
        Self { target, ..self }
    }
}

// -------------------------------------------------------------------------------------------
// Images: a bilinear resample and a minimal PNG writer (stored deflate blocks, no compression
// library).

fn resample(texels: &[u8], (w, h): (u32, u32), (tw, th): (u32, u32)) -> Vec<u8> {
    let mut out = vec![0u8; (tw * th * 4) as usize];
    let at = |x: u32, y: u32, c: usize| f32::from(texels[((y * w + x) * 4) as usize + c]);
    for y in 0..th {
        for x in 0..tw {
            let sx = ((x as f32 + 0.5) * w as f32 / tw as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let sy = ((y as f32 + 0.5) * h as f32 / th as f32 - 0.5).clamp(0.0, (h - 1) as f32);
            let (x0, y0) = (sx.floor() as u32, sy.floor() as u32);
            let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            for c in 0..4 {
                let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
                let bottom = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
                out[((y * tw + x) * 4) as usize + c] =
                    (top * (1.0 - fy) + bottom * fy).round() as u8;
            }
        }
    }
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Res<()> {
    // Scanlines of RGB (the surface is opaque), filter type 0.
    let mut raw = Vec::with_capacity((height * (width * 3 + 1)) as usize);
    for row in rgba.chunks_exact((width * 4) as usize) {
        raw.push(0);
        for texel in row.as_chunks::<4>().0 {
            raw.extend_from_slice(&texel[..3]);
        }
    }
    // zlib: stored blocks of at most 65535 bytes, then Adler-32.
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &zlib);
    chunk(b"IEND", &[]);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, png)?;
    Ok(())
}

// -------------------------------------------------------------------------------------------

/// With `--lockstep` an answer is used this many frames after its question: later than any
/// provider needs once the frame before is finished.
const LOCKSTEP_LATENCY: u64 = 3;

struct Options {
    budget: bool,
    diagnostics: bool,
    quick: bool,
    lockstep: bool,
    gpu: Choice,
    out: Option<PathBuf>,
}

fn options() -> Res<Options> {
    let mut options = Options {
        budget: false,
        diagnostics: false,
        quick: false,
        lockstep: false,
        gpu: Choice::new("null"),
        out: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if options.gpu.accept(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--quick-diagnostics" => options.quick = true,
            "--lockstep" => options.lockstep = true,
            "--budget" => options.budget = true,
            "--diagnostics" => options.diagnostics = true,
            "--out" => options.out = Some(args.next().ok_or("--out needs a directory")?.into()),
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    let result = options().and_then(|options| {
        let (_, adapter) = options.gpu.open()?;
        println!("{}", options.gpu.describe(&adapter));
        drop(adapter);
        if options.budget {
            run(&options, 4, None)?;
            return Ok(None);
        }
        let out = options
            .out
            .as_ref()
            .map(|dir| dir.join(&options.gpu.adapter));
        let one = run(&options, 1, out.as_deref())?;
        let many = run(&options, 4, None)?;
        Ok(Some((one, many)))
    });
    match result {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some((one, many)))
            if one.captures == many.captures
                && one.pixels == many.pixels
                && one.picks == many.picks =>
        {
            let found = one.picks.iter().filter(|(_, o)| o.is_some()).count();
            println!(
                "{} picks answered, {found} found an object; capture and pixel hashes and pick answers of {} frames: identical on 1 and 4 workers",
                one.picks.len(),
                one.captures.len()
            );
            ExitCode::SUCCESS
        }
        Ok(Some((one, many))) => {
            eprintln!(
                "views_pick: runs DIFFER between 1 and 4 workers (captures equal: {}, pixels equal: {}, picks equal: {})",
                one.captures == many.captures,
                one.pixels == many.pixels,
                one.picks == many.picks
            );
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("views_pick: {err}");
            ExitCode::FAILURE
        }
    }
}
