//! A short message in the middle of the screen (e.g. "Press again to quit"): one line of text
//! on a panel in the desk's colors, drawn once into a picture and kept while it is shown.

use std::{cell::OnceCell, process::Command};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{Kind, memory::MemoryRenderBuffer, memory::MemoryRenderBufferRenderElement},
            gles::GlesRenderer,
        },
    },
    utils::{Logical, Rectangle, Size, Transform},
};

use crate::render::DeskElement;

/// Text height, and the space around it on the panel (logical pixels).
const TEXT_SIZE: f32 = 18.0;
const PADDING: (f32, f32) = (24.0, 14.0);
/// Panel border width (logical pixels).
const BORDER: f32 = 2.0;
const TEXT_COLOR: [f32; 3] = [0.92, 0.92, 0.94];

/// What a notice looks like: text, scale, panel color, border color and corner radius.
pub type Look = (&'static str, f64, [f32; 4], [f32; 4], i32);

#[derive(Default)]
pub struct Notice {
    /// The system's bold sans-serif font, looked up the first time a notice is shown.
    font: OnceCell<Option<FontVec>>,
    /// The picture last drawn, what it shows and its size in pixels.
    drawn: Option<(Look, MemoryRenderBuffer, Size<f64, Logical>)>,
}

impl Notice {
    /// The notice (see `Look`) in the middle of a screen of `screen` size.
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        look: Look,
        screen: Size<i32, Logical>,
    ) -> Vec<DeskElement> {
        if self.drawn.as_ref().is_none_or(|(drawn, ..)| *drawn != look) {
            let Some(font) = self.font.get_or_init(system_font) else {
                return Vec::new();
            };
            let (buffer, pixels) = draw(font, look);
            self.drawn = Some((look, buffer, pixels));
        }
        let Some((_, buffer, pixels)) = &self.drawn else {
            return Vec::new();
        };
        let scale = look.1;
        let size = pixels.downscale(scale);
        let loc = (screen.to_f64().to_point() - size.to_point()).downscale(2.0);
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            loc.to_physical(scale).to_i32_round::<i32>().to_f64(),
            buffer,
            None,
            // All of the picture (its pixels count as logical ones), shown at `size`.
            Some(Rectangle::from_size(*pixels)),
            Some(size.to_i32_round()),
            Kind::Unspecified,
        )
        .map(|e| vec![DeskElement::Cursor(e)])
        .unwrap_or_default()
    }
}

/// The file fontconfig names for bold sans-serif text; none: no notices, just the frame.
fn system_font() -> Option<FontVec> {
    let out = (Command::new("fc-match"))
        .args(["-f", "%{file}\n%{index}", "sans-serif:bold"])
        .output()
        .inspect_err(|err| tracing::warn!("No font for messages: fc-match: {err}"))
        .ok()?;
    let out = String::from_utf8_lossy(&out.stdout);
    let (file, index) = out.split_once('\n')?;
    let data = std::fs::read(file)
        .inspect_err(|err| tracing::warn!("No font for messages: {file}: {err}"))
        .ok()?;
    FontVec::try_from_vec_and_index(data, index.parse().unwrap_or(0))
        .inspect_err(|err| tracing::warn!("No font for messages: {file}: {err}"))
        .ok()
}

/// The panel with the text, in screen pixels (premultiplied ARGB), and its size in pixels.
fn draw(
    font: &FontVec,
    (text, scale, background, border, radius): Look,
) -> (MemoryRenderBuffer, Size<f64, Logical>) {
    let s = scale as f32;
    let font = font.as_scaled(PxScale::from(TEXT_SIZE * s));
    // The text's glyphs side by side, from the left edge of the panel.
    let (pad_x, pad_y) = (PADDING.0 * s, PADDING.1 * s);
    let mut x = pad_x;
    let mut glyphs = Vec::new();
    let mut last = None;
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(last) = last {
            x += font.kern(last, id);
        }
        glyphs.push(id.with_scale_and_position(font.scale(), point(x, pad_y + font.ascent())));
        x += font.h_advance(id);
        last = Some(id);
    }
    let width = (x + pad_x).ceil() as usize;
    let height = (font.height() + 2.0 * pad_y).ceil() as usize;

    // Text coverage per pixel.
    let mut ink = vec![0.0f32; width * height];
    for glyph in glyphs {
        let Some(outline) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outline.px_bounds();
        outline.draw(|gx, gy, c| {
            let (px, py) = (
                bounds.min.x as i64 + gx as i64,
                bounds.min.y as i64 + gy as i64,
            );
            if (0..width as i64).contains(&px) && (0..height as i64).contains(&py) {
                let i = py as usize * width + px as usize;
                ink[i] = (ink[i] + c).min(1.0);
            }
        });
    }

    // Panel with rounded corners and a border, then the text on it; edges smoothed by how much
    // of each pixel is inside.
    let radius = (radius as f32 * s).min(height as f32 / 2.0);
    let half = (width as f32 / 2.0, height as f32 / 2.0);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let (px, py) = (x as f32 + 0.5 - half.0, y as f32 + 0.5 - half.1);
            let (qx, qy) = (px.abs() - half.0 + radius, py.abs() - half.1 + radius);
            let outside = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
            let panel = (0.5 - outside).clamp(0.0, 1.0);
            let inner = (0.5 - outside - BORDER * s).clamp(0.0, 1.0);
            let c = ink[y * width + x] * inner;
            let channel = |i: usize| {
                let under = border[i] * (panel - inner) + background[i] * inner;
                let text = if i < 3 { TEXT_COLOR[i] } else { 1.0 };
                under * (1.0 - c) + text * c
            };
            let [r, g, b, a] = [0, 1, 2, 3].map(|i| (channel(i) * 255.0).round() as u8);
            pixels.extend_from_slice(&[b, g, r, a]);
        }
    }
    let buffer = MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Argb8888,
        (width as i32, height as i32),
        1,
        Transform::Normal,
        None,
    );
    (buffer, (width as f64, height as f64).into())
}
