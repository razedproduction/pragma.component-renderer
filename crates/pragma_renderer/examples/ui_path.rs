//! The UI path of the editor slice R2 (DECISIONS.md #35, #55) over the 3D scene of R1, on a real
//! GPU or the null backend.
//!
//! The R1 scene (a ground plane, cubes and a sphere made with the primitive helpers, a textured
//! material, a sun, the sky, the infinite grid) renders into an **offscreen surface**; the UI
//! path draws over it after post, at native resolution:
//!
//! - semi-transparent **panels with rounded corners** from a 9-slice texture page (sRGB,
//!   premultiplied), one of them moving;
//! - **text** from a stub glyph atlas: a coverage page created empty and filled glyph by glyph
//!   with **partial updates** as text first uses them (a 5×7 bitmap font, nearest filtering);
//! - a **scissor** test: a scrolling list clipped to a panel whose clip height changes, and a
//!   batch whose scissor lies off screen (culled and counted);
//! - an image (a texture asset), a vertex-colored gradient, a second UI layer on top;
//! - a **resize** of the surface from 640×360 to 800×450: on that frame the UI is still laid out
//!   for the old size and is stretched, from the next one it is laid out anew.
//!
//! Every frame is rendered once on 1 worker and once on 4; the capture hashes (and, on a GPU,
//! the read-back pixels) must be identical.
//!
//! ```text
//! cargo run -p pragma_renderer --example ui_path                              # null backend
//! cargo run -p pragma_renderer --example ui_path -- --adapter lavapipe --out target/ui_path
//! cargo run -p pragma_renderer --example ui_path -- --adapter warp --out target/ui_path
//! ```
//!
//! `--out DIR` writes screenshots (`DIR/<adapter>/shots/*.png`) and every frame resampled to
//! 800×450 for a video (`DIR/<adapter>/video/NNNN.png`); CI turns those into an MP4 and a GIF.
// An example: small integer arithmetic, fixed arrays and pixel loops.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::too_many_lines
)]

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use pragma_renderer::core::{
    FrameInput, FrameOutcome, ImageData, ImageFormat, LargeTransform, LinearRgba, MaterialDesc,
    MeshData, RenderFeature, RenderTarget, Renderer, RendererDescriptor, SceneCommands, SkipReason,
    SurfaceDesc, SurfaceId, TextureId,
};
use pragma_renderer::d2::{
    UiBatch, UiCommands, UiFilter, UiFrame, UiRenderer, UiTexture, UiTextureDesc, UiTextureFormat,
    UiTextureId, UiVertex, ui_color,
};
use pragma_renderer::d3::{
    Camera, DebugCommands, DebugLines, DirectionalLight, Grid, Light, MeshInstance, Scene3d,
    Scene3dCommands,
};
use pragma_renderer::pragma_math::{DVec3, Quat, Rect, Vec2, Vec3, scalar};
use pragma_renderer::pragma_rhi::pragma_core::jobs::{PoolConfig, ThreadPool};
use pragma_renderer::pragma_rhi::{
    Adapter, Backend, Backends, DeviceType, Instance, InstanceDescriptor,
};

type Res<T> = Result<T, Box<dyn Error>>;

/// 3 seconds at 30 frames per second.
const FRAMES: u64 = 90;
const DELTA: f32 = 1.0 / 30.0;
const SIZE: (u32, u32) = (640, 360);
const RESIZED: (u32, u32) = (800, 450);
const RESIZE_AT: u64 = 54;
/// The video's frame size: every frame is resampled to it.
const VIDEO: (u32, u32) = RESIZED;
/// Frames saved as screenshots.
const SHOTS: [(u64, &str); 5] = [
    (0, "first"),
    (30, "scissor"),
    (RESIZE_AT, "resize_stretched"),
    (RESIZE_AT + 1, "resized"),
    (FRAMES - 1, "last"),
];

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
    /// The atlas cell of `c`, if the font has it.
    fn cell(c: char) -> Option<(u32, u32)> {
        let index = GLYPHS.iter().position(|(g, _)| *g == c)? as u32;
        Some((
            (index % ATLAS_COLUMNS) * CELL.0,
            (index / ATLAS_COLUMNS) * CELL.1,
        ))
    }

    /// Uploads the glyphs of `text` not uploaded yet: partial updates of the page.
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

// -------------------------------------------------------------------------------------------
// UI building blocks.

/// Accumulates one mesh (one batch) of quads.
#[derive(Default)]
struct Mesh {
    vertices: Vec<UiVertex>,
    indices: Vec<u32>,
}

impl Mesh {
    fn quad(&mut self, rect: Rect, uv: Rect, colors: [[u8; 4]; 4]) {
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
        for ((position, uv), color) in corners.into_iter().zip(colors) {
            self.vertices.push(UiVertex::new(position, uv, color));
        }
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }

    /// A 9-slice panel: corners of `corner` pixels keep their size, edges and centre stretch.
    fn nine_slice(&mut self, rect: Rect, corner: f32, color: [u8; 4]) {
        let xs = [
            rect.min.x,
            rect.min.x + corner,
            rect.max.x - corner,
            rect.max.x,
        ];
        let ys = [
            rect.min.y,
            rect.min.y + corner,
            rect.max.y - corner,
            rect.max.y,
        ];
        let us = [0.0, 0.375, 0.625, 1.0];
        let base = self.vertices.len() as u32;
        for (y, v) in ys.iter().zip(us) {
            for (x, u) in xs.iter().zip(us) {
                self.vertices
                    .push(UiVertex::new(Vec2::new(*x, *y), Vec2::new(u, v), color));
            }
        }
        for row in 0..3 {
            for column in 0..3 {
                let i = base + row * 4 + column;
                self.indices.extend([i, i + 1, i + 5, i, i + 5, i + 4]);
            }
        }
    }

    /// Text at `origin` (top-left), glyphs scaled by `scale`.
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
                self.quad(rect, uv, [color; 4]);
            }
            x += 6.0 * scale;
        }
    }

    fn push(self, frame: &mut UiFrame, texture: UiTexture, scissor: Option<Rect>) -> Res<()> {
        if !self.indices.is_empty() {
            frame.push_mesh(texture, scissor, &self.vertices, &self.indices)?;
        }
        Ok(())
    }
}

/// The 9-slice panel texture: a 32×32 rounded rectangle (radius 12) with a light 2-pixel
/// border, sRGB-encoded and premultiplied.
fn panel_image() -> Res<ImageData> {
    let size = 32;
    let mut texels = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let r = 12.0;
            let qx = (px - 16.0).abs() - (16.0 - r);
            let qy = (py - 16.0).abs() - (16.0 - r);
            let outside = Vec2::new(qx.max(0.0), qy.max(0.0)).length() + qx.max(qy).min(0.0) - r;
            let alpha = (0.5 - outside).clamp(0.0, 1.0);
            let border = (outside + 2.0).clamp(0.0, 1.0);
            // Fill 75 % grey, border white: the vertex color tints both.
            let grey = 0.75 + 0.25 * border;
            let encoded = (grey * 255.0).round();
            let premultiplied = (encoded * alpha).round() as u8;
            texels.extend([
                premultiplied,
                premultiplied,
                premultiplied,
                (alpha * 255.0).round() as u8,
            ]);
        }
    }
    Ok(ImageData::new(ImageFormat::Rgba8UnormSrgb, 32, 32, texels)?)
}

/// An 8×8 checker texture.
fn checker() -> Res<ImageData> {
    let texels = (0..64u32)
        .flat_map(|i| {
            if ((i % 8) + (i / 8)) % 2 == 0 {
                [230, 230, 230, 255]
            } else {
                [60, 60, 70, 255]
            }
        })
        .collect();
    Ok(ImageData::new(ImageFormat::Rgba8UnormSrgb, 8, 8, texels)?)
}

/// What the UI of every frame uses.
struct UiAssets {
    panel: UiTextureId,
    atlas: Atlas,
    checker: TextureId,
}

/// The UI of frame `frame` at time `t`, laid out for `layout` (physical pixels); returns the
/// layers.
fn build_ui(
    commands: &mut SceneCommands,
    assets: &mut UiAssets,
    target: RenderTarget,
    layout: (u32, u32),
    frame: u64,
    t: f32,
    stats: &str,
) -> Res<Vec<UiFrame>> {
    let (w, h) = (layout.0 as f32, layout.1 as f32);
    let mut base = UiFrame::new(target).with_layout_size(layout.0, layout.1);
    let mut panels = Mesh::default();
    let mut text = Mesh::default();
    let white = ui_color(LinearRgba::WHITE);
    let panel_color = ui_color(LinearRgba::new(0.02, 0.04, 0.12, 0.72));
    let accent = ui_color(LinearRgba::new(1.0, 0.55, 0.1, 1.0));

    // 1. The title panel, moving left and right.
    let x = 16.0 + (scalar::sin(t * 2.0) * 0.5 + 0.5) * (w * 0.25);
    let title = Rect::from_min_size(Vec2::new(x, 14.0), Vec2::new(300.0, 54.0));
    panels.nine_slice(title, 12.0, panel_color);
    let heading = "PRAGMA RENDERER R2";
    text.text(title.min + Vec2::new(14.0, 10.0), 2.0, heading, white);
    text.text(
        title.min + Vec2::new(14.0, 32.0),
        2.0,
        "UI PATH - DECISIONS #35",
        accent,
    );

    // 2. The stats panel at the bottom: the previous frame's counters.
    let stats_rect = Rect::from_min_size(Vec2::new(16.0, h - 62.0), Vec2::new(w * 0.55, 46.0));
    panels.nine_slice(stats_rect, 12.0, panel_color);
    let frame_line = format!("FRAME {frame:03}  {}X{}", layout.0, layout.1);
    text.text(
        stats_rect.min + Vec2::new(14.0, 8.0),
        2.0,
        &frame_line,
        white,
    );
    text.text(stats_rect.min + Vec2::new(14.0, 26.0), 2.0, stats, accent);

    // 3. The list panel on the right: a scrolling list clipped by a scissor that breathes.
    let list = Rect::from_min_size(Vec2::new(w - 196.0, 84.0), Vec2::new(180.0, h - 170.0));
    panels.nine_slice(list, 12.0, panel_color);
    // The image panel: a texture asset in a panel.
    let image_panel = Rect::from_min_size(Vec2::new(16.0, 84.0), Vec2::new(96.0, 96.0));
    panels.nine_slice(image_panel, 12.0, panel_color);

    let mut list_text = Mesh::default();
    let scroll = (t * 40.0) % 160.0;
    let mut lines = String::new();
    for i in 0..24 {
        let line = format!("ITEM {i:02} - {}", if i % 3 == 0 { "OK" } else { "READY" });
        let y = list.min.y + 10.0 + i as f32 * 20.0 - scroll;
        let color = if i % 2 == 0 {
            white
        } else {
            ui_color(LinearRgba::new(0.55, 0.8, 1.0, 1.0))
        };
        list_text.text(Vec2::new(list.min.x + 12.0, y), 2.0, &line, color);
        lines.push_str(&line);
    }
    let clip_height = (list.height() - 20.0) * (0.55 + 0.45 * (scalar::sin(t * 1.7) * 0.5 + 0.5));
    let clip = Rect::from_min_size(
        list.min + Vec2::new(4.0, 8.0),
        Vec2::new(list.width() - 8.0, clip_height),
    );
    // The clip's outline, drawn unclipped so the cut is visible.
    let mut outline = Mesh::default();
    let edge = ui_color(LinearRgba::new(1.0, 0.2, 0.3, 0.9));
    for r in [
        Rect::from_min_size(clip.min, Vec2::new(clip.width(), 2.0)),
        Rect::from_min_size(
            Vec2::new(clip.min.x, clip.max.y - 2.0),
            Vec2::new(clip.width(), 2.0),
        ),
    ] {
        outline.quad(r, Rect::from_min_max(Vec2::ZERO, Vec2::ONE), [edge; 4]);
    }

    // The image and a vertex-colored gradient.
    let mut image = Mesh::default();
    image.quad(
        Rect::from_min_size(image_panel.min + Vec2::new(12.0, 12.0), Vec2::splat(72.0)),
        Rect::from_min_max(Vec2::ZERO, Vec2::ONE),
        [white; 4],
    );
    let mut gradient = Mesh::default();
    let bar = Rect::from_min_size(Vec2::new(16.0, 196.0), Vec2::new(96.0, 14.0));
    let left = ui_color(LinearRgba::new(1.0, 0.1, 0.2, 0.9));
    let right = ui_color(LinearRgba::new(0.1, 0.3, 1.0, 0.4));
    gradient.quad(
        bar,
        Rect::from_min_max(Vec2::ZERO, Vec2::ONE),
        [left, right, right, left],
    );

    assets.atlas.require(commands, heading)?;
    assets.atlas.require(commands, "UI PATH - DECISIONS #35")?;
    assets.atlas.require(commands, &frame_line)?;
    assets.atlas.require(commands, stats)?;
    assets.atlas.require(commands, &lines)?;

    panels.push(&mut base, UiTexture::Page(assets.panel), None)?;
    image.push(&mut base, UiTexture::Asset(assets.checker), None)?;
    gradient.push(&mut base, UiTexture::White, None)?;
    text.push(&mut base, UiTexture::Page(assets.atlas.page), None)?;
    list_text.push(&mut base, UiTexture::Page(assets.atlas.page), Some(clip))?;
    // The outline through the lower level: shared vertices and indices, then a batch over them.
    let (first_index, base_vertex) = (base.indices().len() as u32, base.vertices().len() as u32);
    base.extend(&outline.vertices, &outline.indices)?;
    base.push_batch(UiBatch {
        texture: UiTexture::White,
        scissor: None,
        first_index,
        index_count: outline.indices.len() as u32,
        base_vertex,
    })?;
    // A batch clipped entirely off screen: culled, counted in `ui_culled_batches`.
    let mut hidden = Mesh::default();
    hidden.quad(title, Rect::from_min_max(Vec2::ZERO, Vec2::ONE), [white; 4]);
    hidden.push(
        &mut base,
        UiTexture::White,
        Some(Rect::from_min_size(
            Vec2::new(-50.0, -50.0),
            Vec2::splat(10.0),
        )),
    )?;

    // Layer 1: a badge over the list panel's corner.
    let mut top = UiFrame::new(target)
        .with_layer(1)
        .with_layout_size(layout.0, layout.1);
    let badge = Rect::from_min_size(Vec2::new(w - 120.0, 64.0), Vec2::new(104.0, 34.0));
    let mut badge_panel = Mesh::default();
    badge_panel.nine_slice(badge, 12.0, ui_color(LinearRgba::new(0.6, 0.1, 0.35, 0.85)));
    let mut badge_text = Mesh::default();
    badge_text.text(badge.min + Vec2::new(12.0, 10.0), 2.0, "LAYER 1", white);
    assets.atlas.require(commands, "LAYER 1")?;
    badge_panel.push(&mut top, UiTexture::Page(assets.panel), None)?;
    badge_text.push(&mut top, UiTexture::Page(assets.atlas.page), None)?;
    Ok(vec![base, top])
}

// -------------------------------------------------------------------------------------------
// The run.

/// The golden-style name of a software adapter.
fn software_name(adapter: &Adapter) -> Option<&'static str> {
    let info = adapter.info();
    match (info.backend, info.device_type) {
        (Backend::Dx12, DeviceType::Cpu) => Some("warp"),
        (Backend::Vulkan, DeviceType::Cpu) if info.name.contains("llvmpipe") => Some("lavapipe"),
        (Backend::Null, _) => Some("null"),
        _ => None,
    }
}

fn adapter(name: &str) -> Res<(Instance, Adapter)> {
    let instance = if name == "null" {
        Instance::new(&InstanceDescriptor::null())
    } else {
        Instance::new(&InstanceDescriptor {
            backends: Backends::VULKAN | Backends::DX12,
            ..InstanceDescriptor::default()
        })
    };
    let adapter = instance
        .adapters()
        .into_iter()
        .find(|a| name == "any" || software_name(a) == Some(name))
        .ok_or_else(|| format!("the `{name}` adapter is not present"))?;
    Ok((instance, adapter))
}

/// One run's per-frame capture hashes and pixel hashes; frames go to `sink`.
struct Run {
    captures: Vec<u64>,
    pixels: Vec<u64>,
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn run(name: &str, workers: usize, out: Option<&Path>) -> Res<Run> {
    let (_instance, adapter) = adapter(name)?;
    let features: Vec<Box<dyn RenderFeature>> = vec![
        Box::new(Scene3d::new()),
        Box::new(DebugLines::new()),
        Box::new(UiRenderer::new()),
    ];
    let mut renderer = Renderer::new(&adapter, &RendererDescriptor::default(), features)?;
    let surface: SurfaceId = renderer.add_offscreen_surface(&SurfaceDesc {
        width: SIZE.0,
        height: SIZE.1,
        ..SurfaceDesc::default()
    })?;
    let target = RenderTarget::Surface(surface);

    // The R1 scene, from the primitive helpers.
    let mut commands = renderer.commands();
    let cube = commands.add_mesh(MeshData::cube(1.0)?);
    let sphere = commands.add_mesh(MeshData::sphere(0.6, 32, 16)?);
    let ground = commands.add_mesh(MeshData::plane(Vec2::splat(40.0))?);
    let checker_texture = commands.add_texture(checker()?);
    let checkered = commands.add_material(MaterialDesc {
        base_color_texture: Some(checker_texture),
        roughness: 0.8,
        ..MaterialDesc::default()
    });
    let red = commands.add_material(MaterialDesc::lit(LinearRgba::rgb(0.8, 0.1, 0.1)));
    let gold = commands.add_material(MaterialDesc {
        base_color: LinearRgba::rgb(1.0, 0.78, 0.34),
        metallic: 1.0,
        roughness: 0.3,
        ..MaterialDesc::default()
    });
    let _ = commands.spawn_mesh(MeshInstance::new(
        ground,
        checkered,
        LargeTransform::IDENTITY,
    ));
    for i in 0..5 {
        let x = f64::from(i) * 2.0 - 4.0;
        let (mesh, material) = if i % 2 == 0 {
            (cube, red)
        } else {
            (sphere, gold)
        };
        let _ = commands.spawn_mesh(MeshInstance::new(
            mesh,
            material,
            LargeTransform::from_translation(DVec3::new(x, 0.6, 0.0)),
        ));
    }
    let spinner = commands.spawn_mesh(MeshInstance::new(
        cube,
        gold,
        LargeTransform::from_translation(DVec3::new(0.0, 2.2, 0.0)),
    ));
    let _ = commands.spawn_light(Light::Directional(DirectionalLight::default()));
    let camera_at = |t: f32| Camera {
        position: DVec3::new(f64::from(scalar::sin(t * 0.5)) * 2.0, 4.0, 10.0),
        rotation: Quat::from_rotation_x(-0.35),
        ..Camera::new(target)
    };
    let camera = commands.spawn_camera(camera_at(0.0));

    // The UI's texture pages: the 9-slice panel and an empty glyph atlas.
    let panel = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Rgba8Srgb, 32, 32),
        Some(panel_image()?),
    );
    let atlas = commands.create_ui_texture(
        UiTextureDesc::new(UiTextureFormat::Coverage, ATLAS.0, ATLAS.1)
            .with_filter(UiFilter::Nearest),
        None,
    );
    renderer.apply(commands)?;
    let mut assets = UiAssets {
        panel,
        atlas: Atlas {
            page: atlas,
            uploaded: Vec::new(),
        },
        checker: checker_texture,
    };

    let pool = ThreadPool::new(PoolConfig::default().with_workers(workers))?;
    let mut result = Run {
        captures: Vec::new(),
        pixels: Vec::new(),
    };
    let mut input = FrameInput::fixed(0, DELTA);
    let mut layout = SIZE;
    let mut stats = String::from("BATCHES 0/0  TRIS 0");
    for frame in 0..FRAMES {
        let t = input.time() as f32;
        let mut commands = renderer.commands();
        commands.set_mesh_transform(
            spinner,
            LargeTransform::new(
                DVec3::new(0.0, 2.2, 0.0),
                Quat::from_rotation_y(t * 2.0),
                Vec3::ONE,
            ),
        );
        commands.update_camera(camera, camera_at(t));
        commands.debug_grid(Grid::default());
        // The UI is laid out for the size the application last saw: on the resize frame that
        // is still the old one, and the renderer stretches it.
        for layer in build_ui(&mut commands, &mut assets, target, layout, frame, t, &stats)? {
            commands.set_ui(layer);
        }
        renderer.apply(commands)?;
        if frame == RESIZE_AT {
            renderer.resize_surface(surface, RESIZED.0, RESIZED.1)?;
        }
        let report = renderer.render(&pool, &input)?;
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
        let c = report.counters;
        stats = format!(
            "BATCHES {}/{}  TRIS {}",
            c.ui_batches, c.ui_culled_batches, c.triangles
        );
        if frame == RESIZE_AT {
            layout = RESIZED;
        }
        let texels = renderer.read_surface(surface)?;
        let (width, height) = renderer
            .surface_configuration(surface)
            .map(|config| (config.width, config.height))
            .ok_or("no surface")?;
        if workers == 1 {
            println!(
                "frame {frame:2}: {width}x{height}, {} passes, {} draws, ui {} drawn / {} culled, {} triangles, capture {:016x}, pixels {:016x}",
                c.passes,
                c.draws,
                c.ui_batches,
                c.ui_culled_batches,
                c.triangles,
                report.capture_hash,
                fnv(&texels)
            );
            if let Some(dir) = out {
                if let Some((_, shot)) = SHOTS.iter().find(|(f, _)| *f == frame) {
                    write_png(
                        &dir.join("shots").join(format!("{frame:03}_{shot}.png")),
                        width,
                        height,
                        &texels,
                    )?;
                }
                let video = resample(&texels, (width, height), VIDEO);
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
    Ok(result)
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

struct Options {
    adapter: String,
    out: Option<PathBuf>,
}

fn options() -> Res<Options> {
    let mut options = Options {
        adapter: "null".to_owned(),
        out: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--adapter" => options.adapter = args.next().ok_or("--adapter needs a name")?,
            "--out" => options.out = Some(args.next().ok_or("--out needs a directory")?.into()),
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok(options)
}

fn main() -> ExitCode {
    let result = options().and_then(|options| {
        let (_, adapter) = adapter(&options.adapter)?;
        println!(
            "adapter: {:?} {}",
            adapter.info().backend,
            adapter.info().name
        );
        drop(adapter);
        let out = options.out.as_ref().map(|dir| dir.join(&options.adapter));
        let one = run(&options.adapter, 1, out.as_deref())?;
        let many = run(&options.adapter, 4, None)?;
        Ok((one, many))
    });
    match result {
        Ok((one, many)) if one.captures == many.captures && one.pixels == many.pixels => {
            println!("capture and pixel hashes of {FRAMES} frames: identical on 1 and 4 workers");
            ExitCode::SUCCESS
        }
        Ok((one, many)) => {
            eprintln!(
                "ui_path: hashes DIFFER between 1 and 4 workers (captures equal: {}, pixels equal: {})",
                one.captures == many.captures,
                one.pixels == many.pixels
            );
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("ui_path: {err}");
            ExitCode::FAILURE
        }
    }
}
