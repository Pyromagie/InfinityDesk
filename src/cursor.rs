//! The pointer image, drawn by InfinityDesk itself when it runs standalone (nested, the host
//! draws it). It shows InfinityDesk's own image (resize arrows at window borders) or else what
//! the app under the pointer asks for: a named image from the cursor theme, an image the app
//! draws itself, or none.

use std::{collections::HashMap, process::Command, sync::OnceLock};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::render_elements_from_surface_tree,
            },
            gles::GlesRenderer,
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, Logical, Physical, Point, Rectangle, Size, Transform},
    wayland::compositor::with_states,
};

use crate::render::DeskElement;

/// Cursor size when nothing else says.
const DEFAULT_SIZE: u32 = 24;

/// The pointer theme and size: from the config, else `XCURSOR_THEME` / `XCURSOR_SIZE`, else the
/// desktop settings GTK programs draw their own pointer with. Programs started inside get the
/// same, so the pointer looks alike everywhere.
pub fn theme_and_size(theme: Option<&str>, size: Option<u32>) -> (String, u32) {
    static SYSTEM: OnceLock<(Option<String>, Option<u32>)> = OnceLock::new();
    let (system_theme, system_size) = SYSTEM.get_or_init(|| {
        let gnome = |key| {
            let out = (Command::new("gsettings"))
                .args(["get", "org.gnome.desktop.interface", key])
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            let value = text.trim().trim_matches('\'');
            (out.status.success() && !value.is_empty()).then(|| value.to_string())
        };
        let env = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
        let theme = env("XCURSOR_THEME").or_else(|| gnome("cursor-theme"));
        let size = (env("XCURSOR_SIZE").or_else(|| gnome("cursor-size")))
            .and_then(|s| s.parse().ok())
            .filter(|&s| s > 0);
        (theme, size)
    });
    let theme = theme.map(String::from).or_else(|| system_theme.clone());
    (
        theme.unwrap_or_else(|| "default".into()),
        size.or(*system_size).unwrap_or(DEFAULT_SIZE),
    )
}

/// A picture, its hotspot (the point that clicks) and its size, in the screen's pixels.
type Image = (
    MemoryRenderBuffer,
    Point<i32, Physical>,
    Size<i32, Physical>,
);

/// Images from the cursor theme (config, else `XCURSOR_THEME`, `XCURSOR_SIZE`), loaded when first
/// needed.
pub struct Cursors {
    theme: xcursor::CursorTheme,
    size: u32,
    /// The screen's scale: pictures are loaded that much larger, so they stay sharp.
    scale: f64,
    /// Per image (`None`: the theme does not have it).
    images: HashMap<CursorIcon, Option<Image>>,
}

impl Cursors {
    pub fn load(theme: Option<&str>, size: Option<u32>, scale: f64) -> Self {
        let (name, size) = theme_and_size(theme, size);
        tracing::info!("Cursor theme {name:?}, size {size}");
        Self {
            theme: xcursor::CursorTheme::load(&name),
            size,
            scale,
            images: HashMap::new(),
        }
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// The picture for `icon`, or the default arrow if the theme does not have it.
    fn image(&mut self, icon: CursorIcon) -> Option<Image> {
        if !self.images.contains_key(&icon) {
            let image = self.read(icon);
            if image.is_none() {
                tracing::warn!("The cursor theme has no {:?} image", icon.name());
            }
            self.images.insert(icon, image);
        }
        match self.images[&icon].clone() {
            None if icon != CursorIcon::Default => self.image(CursorIcon::Default),
            image => image,
        }
    }

    fn read(&self, icon: CursorIcon) -> Option<Image> {
        let path = (std::iter::once(icon.name()).chain(icon.alt_names().iter().copied()))
            .find_map(|name| self.theme.load_icon(name))?;
        let images = xcursor::parser::parse_xcursor(&std::fs::read(path).ok()?)?;
        // The size closest to the wanted one; of animated cursors, the first picture.
        let wanted = (self.size as f64 * self.scale).round() as i64;
        let nearest = (images.iter()).min_by_key(|i| (i.size as i64 - wanted).abs())?;
        let image = images.iter().find(|i| i.size == nearest.size)?;
        let buffer = MemoryRenderBuffer::from_slice(
            &image.pixels_rgba,
            Fourcc::Argb8888,
            (image.width as i32, image.height as i32),
            1,
            Transform::Normal,
            None,
        );
        let hotspot = (image.xhot as i32, image.yhot as i32).into();
        Some((
            buffer,
            hotspot,
            (image.width as i32, image.height as i32).into(),
        ))
    }

    /// The pointer at `pos` (screen coordinates): `ours` if InfinityDesk shows something
    /// itself, otherwise what the app asks for in `status`.
    pub fn elements(
        &mut self,
        renderer: &mut GlesRenderer,
        pos: Point<f64, Logical>,
        ours: CursorIcon,
        status: &CursorImageStatus,
    ) -> Vec<DeskElement> {
        let icon = match status {
            _ if ours != CursorIcon::Default => ours,
            CursorImageStatus::Hidden => return Vec::new(),
            CursorImageStatus::Named(icon) => *icon,
            CursorImageStatus::Surface(surface) if surface.alive() => {
                return drawn_pointer(renderer, surface, pos, self.scale);
            }
            CursorImageStatus::Surface(_) => CursorIcon::Default,
        };
        let Some((buffer, hotspot, size)) = self.image(icon) else {
            return Vec::new();
        };
        let loc = pos.to_physical(self.scale) - hotspot.to_f64();
        // The picture is already in screen pixels: all of it (its pixels count as logical ones,
        // else only the top left part is taken when scaled), shown at its own size.
        let src = Rectangle::from_size((size.w as f64, size.h as f64).into());
        let size = size.to_f64().to_logical(self.scale).to_i32_round();
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            loc,
            &buffer,
            None,
            Some(src),
            Some(size),
            Kind::Cursor,
        )
        .map(|e| vec![DeskElement::Cursor(e)])
        .unwrap_or_default()
    }
}

/// A pointer the program drew itself, at `pos` (screen coordinates).
pub fn drawn_pointer(
    renderer: &mut GlesRenderer,
    surface: &WlSurface,
    pos: Point<f64, Logical>,
    scale: f64,
) -> Vec<DeskElement> {
    let hotspot = with_states(surface, |states| {
        let data = states.data_map.get::<CursorImageSurfaceData>();
        data.map(|d| d.lock().unwrap().hotspot).unwrap_or_default()
    });
    let loc = (pos - hotspot.to_f64()).to_physical(scale).to_i32_round();
    render_elements_from_surface_tree(renderer, surface, loc, scale, 1.0, Kind::Cursor)
}
