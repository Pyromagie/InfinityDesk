//! User settings from `~/.config/infinitydesk/init.lua` (Lua 5.4):
//!
//! ```lua
//! local desk = require("infinitydesk")
//! desk.input { keyboard = { xkb = { layout = "de" }, repeat_delay = 200, repeat_rate = 25 },
//!              touchpad = { tap = true, natural_scroll = true, dwt = true,
//!                           accel_speed = 0.0, accel_profile = "adaptive" },
//!              mouse = { natural_scroll = false, left_handed = false,
//!                        accel_speed = 0.0, accel_profile = "adaptive" },
//!              mod_key = "Super", mod_key_nested = "Alt" }
//! desk.canvas { width = 60000, height = 36000, grid = { spacing = 100, over_wallpaper = "moving" },
//!               zoom_speed = 1.0, wheel_pan = 60 }
//! desk.layout { gaps = 16, titlebars = false, border = 3, corner_radius = 0,
//!               ask_placement = true }
//! desk.snapping { threshold = 15, hold_ms = 300, view = true }
//! desk.animation { duration_ms = 250 }
//! desk.colors { background = "#1a1a1f", grid = "#474752", accent = "#59a6ff",
//!               border = "#b8bcc84d" }
//! desk.bind("Mod+B", desk.spawn("firefox"))
//! desk.unbind("Mod+Space")
//! desk.bind("Mod+MouseMiddle", desk.drag_resize)
//! desk.spawn_at_startup("awww-daemon")
//! desk.env { QT_QPA_PLATFORM = "wayland" }
//! desk.cursor { theme = "Adwaita", size = 24 }
//! desk.xwayland { abstract_socket = false }
//! desk.window_rule { match = { app_id = "^firefox$" }, width = "full", height = "full",
//!                    open_fullscreen = false, dock = true }
//! desk.output { name = "DP-2", mode = "3440x1440@175", scale = 1.0, transform = "normal",
//!   position = { x = 0, y = 0 } }
//!
//! -- Scripting: functions on keys and events; desk.run carries out an action from inside them.
//! desk.bind("Mod+G", function() desk.run(desk.spawn("kitty")) end)
//! local id = desk.on("window.open", function(w)
//!   if w.app_id == "mpv" then desk.run(desk.fullscreen) end
//! end)
//! desk.off(id)
//! ```
//!
//! The Lua state stays loaded (until the file is reloaded), so scripts can keep values in
//! variables between calls (up to 256 MiB together). See `script.rs` for the events and the time
//! limits.
//!
//! Everything is optional. Without the file the defaults apply; if the file has an error, it is
//! logged and the defaults apply as well. Changes to the file are picked up while running; a
//! changed file with an error keeps the previous settings. `INFINITYDESK_CONFIG` points to
//! another file.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};

use mlua::{FromLua, Function, Lua, Table, UserData, Value};
use regex::Regex;

use crate::{
    navigate::Dir,
    script::{self, Handlers},
};
use smithay::input::keyboard::{
    Keysym, ModifiersState, XkbConfig,
    xkb::{self, KEYSYM_CASE_INSENSITIVE},
};
use smithay::utils::Transform;

pub struct Config {
    pub keyboard: Keyboard,
    pub touchpad: Touchpad,
    pub mouse: Mouse,
    /// What "Mod" means in shortcuts and mouse bindings: standalone, and while running nested
    /// (where Super usually belongs to the host compositor).
    pub mod_key: Modifier,
    pub mod_key_nested: Modifier,
    /// Keyboard shortcuts: the built-in ones, changed by `desk.bind` and `desk.unbind`.
    pub binds: Vec<Bind>,
    /// Canvas size in logical pixels.
    pub canvas_size: (i32, i32),
    /// Distance between the grid dots on the canvas.
    pub grid_spacing: f64,
    /// When the grid shows over a wallpaper that covers the screen.
    pub grid_over_wallpaper: GridOverWallpaper,
    /// How fast scrolling zooms (1: a mouse wheel notch about 14 %).
    pub zoom_speed: f64,
    /// How far a mouse wheel notch moves the view on empty canvas, in screen pixels.
    pub wheel_pan: f64,
    /// After panning, the view snaps into the grid of the windows if it is almost aligned.
    pub snap_view: bool,
    /// Space between windows, and between windows and the screen edge.
    pub gaps: i32,
    /// Programs draw their own titlebar (false: those that can leave it out).
    pub titlebars: bool,
    /// Width of the frame around the active window, in screen pixels (0: none).
    pub border: i32,
    /// How round the corners of windows are, in canvas pixels (0: square).
    pub corner_radius: i32,
    /// A new window asks on which side of the active window it goes (the placement menu).
    pub ask_placement: bool,
    /// Edges closer than this (in screen pixels) snap together.
    pub snap_threshold: f64,
    /// How long a window is held still before it can be pulled out of its cluster.
    pub hold_time: Duration,
    /// How long the view takes to glide somewhere (zero: it jumps).
    pub animation: Duration,
    /// Colors as premultiplied RGBA.
    pub background: [f32; 4],
    pub grid_color: [f32; 4],
    /// Frames, lit edges, the chosen slot in the template menu.
    pub accent: [f32; 4],
    /// The frame around the active window.
    pub border_color: [f32; 4],
    /// Command lines started once when InfinityDesk starts (not again when the config changes).
    pub startup: Vec<String>,
    /// The error the config had at the start (the defaults are used); shown once started.
    pub error: Option<String>,
    /// Environment variables for every program started from InfinityDesk.
    pub env: Vec<(String, String)>,
    /// Pointer theme and size; `None`: see `cursor::theme_and_size`.
    pub cursor_theme: Option<String>,
    pub cursor_size: Option<u32>,
    /// X11 programs may also connect on the abstract socket (see `xwayland.rs`); read at the start.
    pub xwayland_abstract: bool,
    pub window_rules: Vec<WindowRule>,
    pub outputs: Vec<OutputConfig>,
    /// Settings from monitor settings programs, by monitor name; they win over `outputs`.
    pub tool_outputs: Vec<(String, OutputSettings)>,
    /// The Lua modules from the config's folder it loaded (`require`), to notice changes to them.
    pub modules: Vec<PathBuf>,
    /// The config's Lua state, kept for its functions (`desk.on`, functions on keys).
    pub lua: Option<Lua>,
}

/// Settings for a monitor (`desk.output`); without a name for every monitor.
pub struct OutputConfig {
    name: Option<String>,
    mode: Option<OutputMode>,
    scale: Option<f64>,
    transform: Option<Transform>,
    position: Option<(i32, i32)>,
}

/// A resolution, and a refresh rate in Hz (`None`: the highest there is).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OutputMode {
    pub width: i32,
    pub height: i32,
    pub refresh: Option<f64>,
}

/// What the `desk.output` settings say for one monitor.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OutputSettings {
    /// `None`: the monitor's own resolution at the highest refresh rate.
    pub mode: Option<OutputMode>,
    pub scale: f64,
    pub transform: Transform,
    /// Where it stands beside the others (`None`: to the right of them).
    pub position: Option<(i32, i32)>,
}

/// What happens to the windows of certain programs when they open (`desk.window_rule`).
pub struct WindowRule {
    /// A window matches if both match; a missing one matches every window.
    app_id: Option<Regex>,
    title: Option<Regex>,
    /// `None`: no change by this rule.
    full_width: Option<bool>,
    full_height: Option<bool>,
    open_fullscreen: Option<bool>,
    dock: Option<bool>,
}

/// What the window rules say for one window.
pub struct Rules {
    /// Full (true) or half (false) the screen; `None`: as usual (half wide, full high).
    pub full_width: Option<bool>,
    pub full_height: Option<bool>,
    pub open_fullscreen: bool,
    /// Docks next to the active window (or into a free template slot); otherwise it opens
    /// free in the middle of the screen, like a dialog.
    pub dock: bool,
}

impl Config {
    /// The settings for the monitor `name` (e.g. "DP-2"): every matching `desk.output` counts,
    /// later ones win.
    pub fn output(&self, name: &str) -> OutputSettings {
        if let Some((_, settings)) = self.tool_outputs.iter().find(|(n, _)| n == name) {
            return *settings;
        }
        let mut settings = OutputSettings {
            mode: None,
            scale: 1.0,
            transform: Transform::Normal,
            position: None,
        };
        for o in (self.outputs.iter()).filter(|o| o.name.as_ref().is_none_or(|n| n == name)) {
            settings.mode = o.mode.or(settings.mode);
            settings.scale = o.scale.unwrap_or(settings.scale);
            settings.transform = o.transform.unwrap_or(settings.transform);
            settings.position = o.position.or(settings.position);
        }
        settings
    }

    /// Settings for a monitor from elsewhere (a monitor settings program), until the config is
    /// loaded again. They are complete, so they replace the ones from before.
    pub fn set_output(&mut self, name: &str, settings: OutputSettings) {
        self.tool_outputs.retain(|(n, _)| n != name);
        self.tool_outputs.push((name.to_string(), settings));
    }

    /// The rules for a window: every matching window rule counts, later ones win.
    pub fn rules_for(&self, app_id: &str, title: &str) -> Rules {
        let mut rules = Rules {
            full_width: None,
            full_height: None,
            open_fullscreen: false,
            dock: true,
        };
        let fits = |re: &Option<Regex>, text: &str| re.as_ref().is_none_or(|re| re.is_match(text));
        let matching =
            (self.window_rules.iter()).filter(|r| fits(&r.app_id, app_id) && fits(&r.title, title));
        for r in matching {
            rules.full_width = r.full_width.or(rules.full_width);
            rules.full_height = r.full_height.or(rules.full_height);
            rules.open_fullscreen = r.open_fullscreen.unwrap_or(rules.open_fullscreen);
            rules.dock = r.dock.unwrap_or(rules.dock);
        }
        rules
    }
}

/// Keyboard layout and key repeat.
pub struct Keyboard {
    pub xkb: Xkb,
    /// Milliseconds before a held key repeats.
    pub repeat_delay: i32,
    /// Repeats per second (0: no repeat).
    pub repeat_rate: i32,
}

/// Touchpad settings. Only used standalone; nested, the host compositor sets up the touchpad.
#[derive(Clone, PartialEq)]
pub struct Touchpad {
    /// Tapping clicks.
    pub tap: bool,
    /// Content follows the fingers when scrolling.
    pub natural_scroll: bool,
    /// Disable while typing.
    pub dwt: bool,
    /// Pointer speed, -1 (slow) to 1 (fast).
    pub accel_speed: f64,
    /// Flat: the pointer moves as far as the fingers, however fast they are.
    pub accel_flat: bool,
}

/// Mouse settings (also trackballs and the like). Only used standalone, like the touchpad ones.
#[derive(Clone, PartialEq)]
pub struct Mouse {
    /// Content follows the wheel the other way round (like on a touchpad).
    pub natural_scroll: bool,
    /// Left and right buttons swapped.
    pub left_handed: bool,
    /// Pointer speed, -1 (slow) to 1 (fast).
    pub accel_speed: f64,
    /// Flat: the pointer moves as far as the mouse, however fast it is.
    pub accel_flat: bool,
}

/// Keyboard layout as xkb names; empty means the system default.
#[derive(Clone, Default, PartialEq)]
pub struct Xkb {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
}

/// The most memory the config and its scripts may use together.
const LUA_MEMORY: usize = 256 << 20;

/// Where systemd-localed keeps the system keyboard layout (`localectl set-x11-keymap`).
const SYSTEM_KEYBOARD: &str = "/etc/X11/xorg.conf.d/00-keyboard.conf";

impl Xkb {
    /// The layout to use: what the config sets, the rest from the system layout. Without
    /// `XKB_DEFAULT_LAYOUT` (xkbcommon reads it) and a system layout: US.
    pub fn with_system_default(&self) -> Xkb {
        let env = std::env::var_os("XKB_DEFAULT_LAYOUT").filter(|v| !v.is_empty());
        let system = match env {
            None => std::fs::read_to_string(SYSTEM_KEYBOARD).unwrap_or_default(),
            Some(_) => String::new(),
        };
        let mut xkb = self.or(&Xkb::from_x11_conf(&system));
        // Set but empty, xkbcommon would look for a layout named "" and fail.
        if xkb.layout.is_empty() && env.is_none() {
            xkb.layout = "us".into();
        }
        xkb
    }

    /// Fills what is not set from `other`. Layout and variant belong together.
    fn or(&self, other: &Xkb) -> Xkb {
        let pick = |a: &String, b: &String| if a.is_empty() { b.clone() } else { a.clone() };
        let (layout, variant) = match self.layout.is_empty() {
            true => (other.layout.clone(), other.variant.clone()),
            false => (self.layout.clone(), self.variant.clone()),
        };
        Xkb {
            rules: pick(&self.rules, &other.rules),
            model: pick(&self.model, &other.model),
            layout,
            variant,
            options: self.options.clone().or(other.options.clone()),
        }
    }

    /// Reads lines like `Option "XkbLayout" "at"` from an X11 keyboard config.
    fn from_x11_conf(text: &str) -> Xkb {
        let mut xkb = Xkb::default();
        for line in text.lines() {
            let parts: Vec<&str> = line.split('"').collect();
            if !line.trim_start().starts_with("Option") || parts.len() < 4 || parts[3].is_empty() {
                continue;
            }
            let value = parts[3].to_string();
            match parts[1] {
                "XkbRules" => xkb.rules = value,
                "XkbModel" => xkb.model = value,
                "XkbLayout" => xkb.layout = value,
                "XkbVariant" => xkb.variant = value,
                "XkbOptions" => xkb.options = Some(value),
                _ => {}
            }
        }
        xkb
    }

    pub fn to_smithay(&self) -> XkbConfig<'_> {
        XkbConfig {
            rules: &self.rules,
            model: &self.model,
            layout: &self.layout,
            variant: &self.variant,
            options: self.options.clone(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            keyboard: Keyboard {
                xkb: Xkb::default(),
                repeat_delay: 200,
                repeat_rate: 25,
            },
            touchpad: Touchpad {
                tap: true,
                natural_scroll: true,
                dwt: true,
                accel_speed: 0.0,
                accel_flat: false,
            },
            mouse: Mouse {
                natural_scroll: false,
                left_handed: false,
                accel_speed: 0.0,
                accel_flat: false,
            },
            mod_key: Modifier::Super,
            mod_key_nested: Modifier::Alt,
            canvas_size: (60_000, 36_000),
            grid_spacing: 100.0,
            grid_over_wallpaper: GridOverWallpaper::Moving,
            zoom_speed: 1.0,
            wheel_pan: 60.0,
            snap_view: true,
            gaps: 16,
            titlebars: false,
            border: 3,
            corner_radius: 0,
            ask_placement: true,
            snap_threshold: 15.0,
            hold_time: Duration::from_millis(300),
            animation: Duration::from_millis(250),
            background: [0.1, 0.1, 0.12, 1.0],
            grid_color: [0.28, 0.28, 0.32, 1.0],
            accent: [0.35, 0.65, 1.0, 1.0],
            // Light gray at 30 %, so it does not stand out (premultiplied).
            border_color: [
                0.3 * 184.0 / 255.0,
                0.3 * 188.0 / 255.0,
                0.3 * 200.0 / 255.0,
                0.3,
            ],
            startup: Vec::new(),
            error: None,
            env: Vec::new(),
            cursor_theme: None,
            cursor_size: None,
            xwayland_abstract: false,
            window_rules: Vec::new(),
            outputs: Vec::new(),
            tool_outputs: Vec::new(),
            modules: Vec::new(),
            lua: None,
            binds: [
                ("Mod+T".to_string(), Action::Spawn("kitty".into())),
                ("Mod+Return".to_string(), Action::Spawn("kitty".into())),
                ("Mod+Space".to_string(), Action::Spawn("fuzzel".into())),
                ("Mod+Q".to_string(), Action::CloseWindow),
                ("Mod+F".to_string(), Action::Fullscreen),
                ("Mod+R".to_string(), Action::LayoutMenu),
                ("Mod+C".to_string(), Action::Center),
                ("Mod+A".to_string(), Action::Align),
                // Mod+O too: while nested, Alt+Tab usually belongs to the host compositor.
                ("Mod+Tab".to_string(), Action::Overview),
                ("Mod+O".to_string(), Action::Overview),
                // Alt, not Mod: like everywhere else. (While nested, Mod+Tab is the same keys
                // and comes first; standalone, Mod is Super.)
                ("Alt+Tab".to_string(), Action::RecentWindows),
                ("Mod+Shift+E".to_string(), Action::Quit),
                ("Mod+Escape".to_string(), Action::ToggleShortcutsInhibit),
                ("Mod+Minus".to_string(), Action::ZoomOut),
                // "+" is its own key on some layouts (e.g. German), shares "=" on others.
                ("Mod+Plus".to_string(), Action::ZoomIn),
                ("Mod+Equal".to_string(), Action::ZoomIn),
                // Without a modifier only on empty canvas (over a window, the program gets it).
                ("MouseLeft".to_string(), Action::DragMove),
                ("Mod+MouseLeft".to_string(), Action::DragMove),
                ("Mod+MouseRight".to_string(), Action::DragResize),
                ("Mod+Shift+MouseRight".to_string(), Action::DragResize),
                ("Mod+Shift+MouseLeft".to_string(), Action::DragSelect),
                ("Mod+MouseMiddle".to_string(), Action::DragPan),
                ("Mod+Scroll".to_string(), Action::ScrollZoom),
            ]
            .into_iter()
            .chain(Dir::ALL.into_iter().flat_map(|dir| {
                let key = dir.key();
                [
                    (format!("Mod+{key}"), Action::Focus(dir)),
                    (format!("Mod+Ctrl+{key}"), Action::Swap(dir)),
                    (format!("Mod+Shift+{key}"), Action::Resize(dir)),
                    (format!("Mod+Ctrl+Shift+{key}"), Action::Pan(dir)),
                ]
            }))
            .map(|(key, action)| Bind {
                keys: parse_keys(&key).unwrap(),
                action,
            })
            .collect(),
        }
    }
}

/// A keyboard shortcut, or what a mouse button or scrolling does.
pub struct Bind {
    pub keys: Keys,
    pub action: Action,
}

/// A key, mouse button or scrolling with modifiers, e.g. "Mod+Shift+Return", "Mod+MouseRight".
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Keys {
    pub logo: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// "Mod" was given: the configured mod key, looked up when matching.
    pub mod_key: bool,
    pub key: Key,
}

/// A key that "Mod" can stand for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Modifier {
    Super,
    Alt,
    Ctrl,
}

impl Modifier {
    pub fn held(self, mods: &ModifiersState) -> bool {
        match self {
            Modifier::Super => mods.logo,
            Modifier::Alt => mods.alt,
            Modifier::Ctrl => mods.ctrl,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    /// A key as without Shift (lowercase letters).
    Sym(Keysym),
    /// A mouse button (its Linux code, e.g. 0x110 for the left one).
    Button(u32),
    /// Mouse wheel or two-finger scrolling.
    Scroll,
}

/// Mouse buttons by their name in the config.
const BUTTONS: [(&str, u32); 5] = [
    ("MouseLeft", 0x110),
    ("MouseRight", 0x111),
    ("MouseMiddle", 0x112),
    ("MouseBack", 0x113),
    ("MouseForward", 0x114),
];

impl Keys {
    /// As written in the config, with "Mod" resolved to the key it stands for.
    pub fn name(&self, mod_key: Modifier) -> String {
        let is_mod = |m| self.mod_key && mod_key == m;
        let mods = [
            (self.logo || is_mod(Modifier::Super), "Super"),
            (self.ctrl || is_mod(Modifier::Ctrl), "Ctrl"),
            (self.alt || is_mod(Modifier::Alt), "Alt"),
            (self.shift, "Shift"),
        ];
        let mut name: String = (mods.into_iter())
            .filter(|(held, _)| *held)
            .flat_map(|(_, m)| [m, "+"])
            .collect();
        match self.key {
            Key::Sym(sym) => name.push_str(&xkb::keysym_get_name(sym)),
            Key::Button(code) => {
                let button = BUTTONS.iter().find(|(_, c)| *c == code);
                name.push_str(button.map_or("", |(n, _)| n));
            }
            Key::Scroll => name.push_str("Scroll"),
        }
        name
    }

    /// Does a key press, mouse button or scrolling (and the modifiers held) match? `mod_key`:
    /// what "Mod" stands for.
    pub fn matches(&self, key: Key, mods: &ModifiersState, mod_key: Modifier) -> bool {
        self.key == key && self.held(mod_key) == (mods.logo, mods.alt, mods.ctrl, mods.shift)
    }

    /// The modifiers to hold (Super, Alt, Ctrl, Shift), with "Mod" as `mod_key`.
    fn held(&self, mod_key: Modifier) -> (bool, bool, bool, bool) {
        let is_mod = |m| self.mod_key && mod_key == m;
        (
            self.logo || is_mod(Modifier::Super),
            self.alt || is_mod(Modifier::Alt),
            self.ctrl || is_mod(Modifier::Ctrl),
            self.shift,
        )
    }

    /// Would the same press trigger both? ("Alt+Tab" and "Mod+Tab" while Mod is Alt.)
    fn same_press(&self, other: &Keys, mod_key: Modifier) -> bool {
        self.key == other.key && self.held(mod_key) == other.held(mod_key)
    }
}

/// What a shortcut does.
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// Runs a command line (through `sh -c`, so arguments work).
    Spawn(String),
    CloseWindow,
    Fullscreen,
    LayoutMenu,
    /// Focuses the next window in a direction.
    Focus(Dir),
    /// Swaps the active window with its neighbor in the cluster.
    Swap(Dir),
    /// Moves the right (bottom) edge of the active window towards the arrow.
    Resize(Dir),
    /// Moves the view.
    Pan(Dir),
    ZoomIn,
    ZoomOut,
    /// Centers the view on the active cluster.
    Center,
    /// Puts the active cluster a gap away from the screen's top-left corner, as a template does.
    Align,
    /// Zooms out until all windows fit on the screen, or back.
    Overview,
    /// Goes back through the windows in the order they were used, while the modifiers are held.
    RecentWindows,
    /// Switches the screens off until the next input.
    ScreensOff,
    /// Takes the shortcuts back from a program that asked for all keys (a virtual machine), or
    /// gives them to it again. Works even while the program has them.
    ToggleShortcutsInhibit,
    /// Ends InfinityDesk (and with it the session).
    Quit,
    /// Mouse button: drags the cluster under the pointer (held still first: pulls the window out),
    /// or on empty canvas the view.
    DragMove,
    /// Mouse button: resizes the window under the pointer at its nearest corner; with Shift, the
    /// rest of the cluster moves along.
    DragResize,
    /// Mouse button: marks the window under the pointer, or draws a selection box on empty canvas.
    DragSelect,
    /// Mouse button: drags the view, also over windows (when no empty canvas can be seen).
    DragPan,
    /// Scrolling: zooms around the pointer.
    ScrollZoom,
    /// A Lua function from the config (keys only).
    Lua(Function),
}

impl Action {
    /// Mouse buttons take the drag actions, scrolling takes the zoom, keys everything else.
    fn fits(&self, key: Key) -> bool {
        let drag = matches!(
            self,
            Action::DragMove | Action::DragResize | Action::DragSelect | Action::DragPan
        );
        match key {
            Key::Sym(_) => !drag && *self != Action::ScrollZoom,
            Key::Button(_) | Key::Scroll if matches!(self, Action::Lua(_)) => false,
            Key::Button(_) => drag,
            Key::Scroll => *self == Action::ScrollZoom,
        }
    }
}

impl Action {
    /// Its name in the config (without "desk."), and the argument if it takes one.
    pub fn name(&self) -> (&'static str, Option<String>) {
        match self {
            Action::Spawn(command) => ("spawn", Some(command.clone())),
            Action::Lua(_) => ("function", None),
            Action::Focus(d) | Action::Swap(d) | Action::Resize(d) | Action::Pan(d) => {
                let named = DIR_ACTIONS.iter().find(|(_, make)| make(*d) == *self);
                let dir = d.key().to_ascii_lowercase();
                (named.map_or("", |(n, _)| n), Some(dir))
            }
            simple => {
                let named = SIMPLE_ACTIONS.iter().find(|(_, a)| a == simple);
                (named.map_or("", |(n, _)| n), None)
            }
        }
    }
}

impl UserData for Action {}

/// The actions that need no argument, by their Lua name.
const SIMPLE_ACTIONS: [(&str, Action); 17] = [
    ("close_window", Action::CloseWindow),
    ("fullscreen", Action::Fullscreen),
    ("layout_menu", Action::LayoutMenu),
    ("zoom_in", Action::ZoomIn),
    ("zoom_out", Action::ZoomOut),
    ("center", Action::Center),
    ("align", Action::Align),
    ("overview", Action::Overview),
    ("recent_windows", Action::RecentWindows),
    ("screens_off", Action::ScreensOff),
    ("toggle_shortcuts_inhibit", Action::ToggleShortcutsInhibit),
    ("quit", Action::Quit),
    ("drag_move", Action::DragMove),
    ("drag_resize", Action::DragResize),
    ("drag_select", Action::DragSelect),
    ("drag_pan", Action::DragPan),
    ("scroll_zoom", Action::ScrollZoom),
];
/// The actions that take a direction ("left", "right", "up", "down").
type DirAction = fn(Dir) -> Action;
const DIR_ACTIONS: [(&str, DirAction); 4] = [
    ("focus", Action::Focus),
    ("swap", Action::Swap),
    ("resize", Action::Resize),
    ("pan", Action::Pan),
];

/// Running nested (inside another compositor)? Set once at startup.
static NESTED: AtomicBool = AtomicBool::new(false);

pub fn set_nested(on: bool) {
    NESTED.store(on, Ordering::Relaxed);
}

impl Config {
    /// What "Mod" stands for right now (standalone or nested).
    pub fn mod_key(&self) -> Modifier {
        match NESTED.load(Ordering::Relaxed) {
            true => self.mod_key_nested,
            false => self.mod_key,
        }
    }

    /// The action bound to a key press, mouse button or scrolling with these modifiers. Later
    /// bindings win, so the config's own (e.g. "Alt+F") beat built-in ones ("Mod+F", Mod = Alt).
    pub fn bound(&self, key: Key, mods: &ModifiersState) -> Option<&Action> {
        let m = self.mod_key();
        let mut binds = self.binds.iter().rev();
        binds
            .find(|b| b.keys.matches(key, mods, m))
            .map(|b| &b.action)
    }
}

/// "Mod+Shift+Return" -> modifiers and key. Mod stays "Mod" (see `Config::mod_key`); key names
/// are xkb names (any case): "T", "Return", "F11", "space", ..., or mouse buttons and "Scroll".
fn parse_keys(text: &str) -> Result<Keys, String> {
    let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let name = parts.pop().filter(|n| !n.is_empty());
    let name = name.ok_or_else(|| format!("\"{text}\": no key after the modifiers"))?;
    let button = BUTTONS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name));
    let key = match button {
        Some(&(_, code)) => Key::Button(code),
        None if name.eq_ignore_ascii_case("Scroll") => Key::Scroll,
        None => match xkb::keysym_from_name(name, KEYSYM_CASE_INSENSITIVE) {
            Keysym::NoSymbol => return Err(format!("\"{text}\": unknown key \"{name}\"")),
            sym => Key::Sym(sym),
        },
    };
    let mut keys = Keys {
        logo: false,
        alt: false,
        ctrl: false,
        shift: false,
        mod_key: false,
        key,
    };
    for m in parts {
        let flag = match m.to_ascii_lowercase().as_str() {
            "mod" => &mut keys.mod_key,
            "alt" => &mut keys.alt,
            "super" => &mut keys.logo,
            "ctrl" | "control" => &mut keys.ctrl,
            "shift" => &mut keys.shift,
            _ => {
                let known = "Mod, Super, Alt, Ctrl, Shift";
                return Err(format!(
                    "\"{text}\": unknown modifier \"{m}\" (known: {known})"
                ));
            }
        };
        *flag = true;
    }
    Ok(keys)
}

impl Config {
    /// Reads the config file at startup (see the module docs).
    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::defaults();
        };
        Self::read(&path).unwrap_or_else(|err| {
            tracing::warn!("Error in the config, using the defaults:\n{err}");
            let error = Some(err);
            Self {
                error,
                ..Self::defaults()
            }
        })
    }

    /// The defaults, with a Lua state of their own: `msg eval` (and with it a shell) works
    /// without a config file too.
    fn defaults() -> Self {
        Self::from_lua("", "defaults", None).unwrap_or_default()
    }

    /// Reads the config file; without the file, the defaults.
    pub fn read(path: &Path) -> Result<Self, String> {
        let source = match std::fs::read_to_string(path) {
            Ok(source) => source,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!("No config at {}, using the defaults", path.display());
                return Ok(Self::defaults());
            }
            Err(err) => return Err(format!("cannot read {}: {err}", path.display())),
        };
        let config = Self::from_lua(&source, &path.display().to_string(), path.parent());
        let config = config.map_err(|err| err.to_string())?;
        tracing::info!("Loaded the config from {}", path.display());
        Ok(config)
    }

    /// `$INFINITYDESK_CONFIG`, else `$XDG_CONFIG_HOME/infinitydesk/init.lua`, else
    /// `~/.config/infinitydesk/init.lua`.
    pub fn path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("INFINITYDESK_CONFIG") {
            return Some(path.into());
        }
        let config_dir = (std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
        Some(config_dir.join("infinitydesk").join("init.lua"))
    }

    /// When the config file or one of its modules was last changed (`None`: there is none), to
    /// notice changes.
    pub fn stamp(&self) -> Option<SystemTime> {
        let files = [Self::path()?]
            .into_iter()
            .chain(self.modules.iter().cloned());
        files
            .filter_map(|f| f.metadata().ok()?.modified().ok())
            .max()
    }

    /// Runs a config script; `name` shows up in error messages. `require` finds modules in `dir`
    /// first (the config's folder).
    fn from_lua(source: &str, name: &str, dir: Option<&Path>) -> mlua::Result<Self> {
        let lua = Lua::new();
        // A script that keeps allocating (a growing table, `string.rep` with a huge count) gets an
        // error instead of taking all the memory of the machine with it.
        lua.set_memory_limit(LUA_MEMORY)?;
        script::safeguard(&lua)?;
        lua.set_app_data(Config::default());
        let desk = lua.create_table()?;
        let sections: [(&str, Section); 11] = [
            ("input", input),
            ("canvas", canvas),
            ("layout", layout),
            ("snapping", snapping),
            ("colors", colors),
            ("env", env),
            ("cursor", cursor),
            ("xwayland", xwayland),
            ("window_rule", window_rule),
            ("output", output),
            ("animation", animation),
        ];
        for (name, section) in sections {
            let f =
                lua.create_function(move |lua, t: Table| section(&mut *reading(lua, name)?, &t))?;
            desk.set(name, f)?;
        }
        // Shortcuts.
        for (name, action) in SIMPLE_ACTIONS {
            desk.set(name, lua.create_userdata(action)?)?;
        }
        for (name, action) in DIR_ACTIONS {
            let f = lua.create_function(move |lua, text: String| {
                let dir = Dir::parse(&text).ok_or_else(|| {
                    let known = "\"left\", \"right\", \"up\" or \"down\"";
                    mlua::Error::runtime(format!("desk.{name}(\"{text}\"): expected {known}"))
                })?;
                lua.create_userdata(action(dir))
            })?;
            desk.set(name, f)?;
        }
        let spawn = lua
            .create_function(|lua, command: String| lua.create_userdata(Action::Spawn(command)))?;
        desk.set("spawn", spawn)?;
        let bind = lua.create_function(|lua, (text, action): (String, Value)| {
            let keys = parse_keys(&text).map_err(|e| mlua::Error::runtime(format!("bind {e}")))?;
            let action = match action {
                Value::Function(f) => Some(Action::Lua(f)),
                action => action_of(&action),
            };
            let action = action.ok_or_else(|| {
                let expected = "an action like desk.spawn(\"...\") or desk.close_window, or a \
                    function";
                mlua::Error::runtime(format!("bind \"{text}\": the action must be {expected}"))
            })?;
            if !action.fits(keys.key) {
                let rule = "mouse buttons take desk.drag_move, desk.drag_resize or \
                    desk.drag_select, Scroll takes desk.scroll_zoom, keys the other actions \
                    and functions";
                return Err(mlua::Error::runtime(format!("bind \"{text}\": {rule}")));
            }
            let mut config = reading(lua, "bind")?;
            config.binds.retain(|b| b.keys != keys);
            config.binds.push(Bind { keys, action });
            Ok(())
        })?;
        desk.set("bind", bind)?;
        let unbind = lua.create_function(|lua, text: String| {
            let keys =
                parse_keys(&text).map_err(|e| mlua::Error::runtime(format!("unbind {e}")))?;
            let mut config = reading(lua, "unbind")?;
            let mod_key = config.mod_key();
            config.binds.retain(|b| !b.keys.same_press(&keys, mod_key));
            Ok(())
        })?;
        desk.set("unbind", unbind)?;
        let spawn_at_startup = lua.create_function(|lua, command: String| {
            reading(lua, "spawn_at_startup")?.startup.push(command);
            Ok(())
        })?;
        desk.set("spawn_at_startup", spawn_at_startup)?;
        // Scripting (see `script.rs`).
        lua.set_app_data(Handlers::default());
        let on = lua.create_function(|lua, (name, f): (String, Function)| {
            let event = script::EVENTS.iter().find(|e| **e == name).ok_or_else(|| {
                let known = script::EVENTS.join(", ");
                mlua::Error::runtime(format!("on \"{name}\": unknown event (known: {known})"))
            })?;
            Ok(lua.app_data_mut::<Handlers>().unwrap().add(event, f))
        })?;
        desk.set("on", on)?;
        let off = lua.create_function(|lua, id: u64| {
            lua.app_data_mut::<Handlers>().unwrap().remove(id);
            Ok(())
        })?;
        desk.set("off", off)?;
        let run = lua.create_function(|lua, action: Value| {
            // Mouse actions need a pressed button.
            let action = action_of(&action).filter(|a| a.fits(Key::Sym(Keysym::a)));
            let action = action.ok_or_else(|| {
                let expected = "an action like desk.spawn(\"...\") or desk.center";
                mlua::Error::runtime(format!("run: expected {expected}"))
            })?;
            script::reach(lua, "run")?.call::<()>(lua.create_userdata(action)?)
        })?;
        desk.set("run", run)?;
        for name in &script::REACHING[1..] {
            let f = lua.create_function(move |lua, args: mlua::MultiValue| {
                script::reach(lua, name)?.call::<mlua::MultiValue>(args)
            })?;
            desk.set(*name, f)?;
        }
        // `print` goes to InfinityDesk's log, where it can be found.
        let print = lua.create_function(|_, args: mlua::MultiValue| {
            let texts: Vec<String> = args
                .iter()
                .map(|v| v.to_string())
                .collect::<Result<_, _>>()?;
            tracing::info!("Lua: {}", texts.join("\t"));
            Ok(())
        })?;
        lua.globals().set("print", print)?;
        let package: Table = lua.globals().get("package")?;
        let modules = dir.map(|d| format!("{0}/?.lua;{0}/?/init.lua", d.display()));
        if let Some(modules) = &modules {
            let path: String = package.get("path")?;
            package.set("path", format!("{modules};{path}"))?;
        }
        let loaded: Table = package.get("loaded")?;
        loaded.set("infinitydesk", desk)?;
        let chunk = lua.load(source).set_name(format!("@{name}"));
        script::guarded(&lua, script::LOAD_LIMIT, || chunk.exec())?;
        let mut config = lua.remove_app_data::<Config>().unwrap();
        // The files of the modules it loaded from the folder.
        if let Some(modules) = &modules {
            let search: mlua::Function = package.get("searchpath")?;
            for name in loaded
                .pairs::<String, Value>()
                .filter_map(|p| Some(p.ok()?.0))
            {
                if let Some(file) = search.call::<Option<String>>((name, modules.as_str()))? {
                    config.modules.push(file.into());
                }
            }
        }
        config.lua = Some(lua);
        Ok(config)
    }
}

/// A monitor scale as InfinityDesk uses it: 0.5 to 4, in 120ths (programs get it in those).
pub fn fit_scale(scale: f64) -> f64 {
    (scale.clamp(0.5, 4.0) * 120.0).round() / 120.0
}

/// The config being read. Settings only change while the file runs: later (in functions on keys
/// or events) the config is in use already, and `desk.<name>` gives an error.
fn reading<'a>(lua: &'a Lua, name: &str) -> mlua::Result<mlua::AppDataRefMut<'a, Config>> {
    lua.app_data_mut::<Config>().ok_or_else(|| {
        let message = format!("desk.{name} only works while the config file is read, not later");
        mlua::Error::runtime(message)
    })
}

/// The action in a Lua value made by `desk.spawn(...)`, `desk.close_window` and the like.
fn action_of(value: &Value) -> Option<Action> {
    let action = value.as_userdata()?.borrow::<Action>().ok()?;
    Some(action.clone())
}

/// Reads one `desk.<section> { ... }` call into the config.
type Section = fn(&mut Config, &Table) -> mlua::Result<()>;

fn input(config: &mut Config, t: &Table) -> mlua::Result<()> {
    let known = ["keyboard", "touchpad", "mouse", "mod_key", "mod_key_nested"];
    check_keys(t, "input", &known)?;
    for (key, field) in [
        ("mod_key", &mut config.mod_key),
        ("mod_key_nested", &mut config.mod_key_nested),
    ] {
        if let Some(name) = get::<String>(t, "input", key)? {
            *field = match name.to_ascii_lowercase().as_str() {
                "super" => Modifier::Super,
                "alt" => Modifier::Alt,
                "ctrl" => Modifier::Ctrl,
                _ => {
                    let message = r#"expected "Super", "Alt" or "Ctrl""#;
                    return Err(setting_error("input", key, message));
                }
            };
        }
    }
    if let Some(tp) = get::<Table>(t, "input", "touchpad")? {
        touchpad(&mut config.touchpad, &tp)?;
    }
    if let Some(m) = get::<Table>(t, "input", "mouse")? {
        mouse(&mut config.mouse, &m)?;
    }
    let Some(kb) = get::<Table>(t, "input", "keyboard")? else {
        return Ok(());
    };
    check_keys(
        &kb,
        "input.keyboard",
        &["xkb", "repeat_delay", "repeat_rate"],
    )?;
    let k = &mut config.keyboard;
    if let Some(xkb) = get::<Table>(&kb, "input.keyboard", "xkb")? {
        let x = &mut k.xkb;
        let section = "input.keyboard.xkb";
        check_keys(
            &xkb,
            section,
            &["rules", "model", "layout", "variant", "options"],
        )?;
        for (key, field) in [
            ("rules", &mut x.rules),
            ("model", &mut x.model),
            ("layout", &mut x.layout),
            ("variant", &mut x.variant),
        ] {
            if let Some(v) = get(&xkb, section, key)? {
                *field = v;
            }
        }
        x.options = get(&xkb, section, "options")?.or(x.options.take());
    }
    if let Some(v) = get_in(&kb, "input.keyboard", "repeat_delay", 1..=5000)? {
        k.repeat_delay = v;
    }
    if let Some(v) = get_in(&kb, "input.keyboard", "repeat_rate", 0..=1000)? {
        k.repeat_rate = v;
    }
    Ok(())
}

fn touchpad(tp: &mut Touchpad, t: &Table) -> mlua::Result<()> {
    let section = "input.touchpad";
    let known = [
        "tap",
        "natural_scroll",
        "dwt",
        "accel_speed",
        "accel_profile",
    ];
    check_keys(t, section, &known)?;
    for (key, field) in [
        ("tap", &mut tp.tap),
        ("natural_scroll", &mut tp.natural_scroll),
        ("dwt", &mut tp.dwt),
    ] {
        *field = get(t, section, key)?.unwrap_or(*field);
    }
    accel(t, section, &mut tp.accel_speed, &mut tp.accel_flat)
}

fn mouse(m: &mut Mouse, t: &Table) -> mlua::Result<()> {
    let section = "input.mouse";
    let known = [
        "natural_scroll",
        "left_handed",
        "accel_speed",
        "accel_profile",
    ];
    check_keys(t, section, &known)?;
    for (key, field) in [
        ("natural_scroll", &mut m.natural_scroll),
        ("left_handed", &mut m.left_handed),
    ] {
        *field = get(t, section, key)?.unwrap_or(*field);
    }
    accel(t, section, &mut m.accel_speed, &mut m.accel_flat)
}

/// `accel_speed` and `accel_profile` of the touchpad or the mouse.
fn accel(t: &Table, section: &str, speed: &mut f64, flat: &mut bool) -> mlua::Result<()> {
    if let Some(v) = get::<f64>(t, section, "accel_speed")? {
        if !(-1.0..=1.0).contains(&v) {
            return Err(setting_error(
                section,
                "accel_speed",
                "must be between -1 and 1",
            ));
        }
        *speed = v;
    }
    match get::<String>(t, section, "accel_profile")?.as_deref() {
        None => {}
        Some("adaptive") => *flat = false,
        Some("flat") => *flat = true,
        Some(_) => {
            let message = r#"expected "adaptive" or "flat""#;
            return Err(setting_error(section, "accel_profile", message));
        }
    }
    Ok(())
}

fn canvas(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(
        t,
        "canvas",
        &["width", "height", "grid", "zoom_speed", "wheel_pan"],
    )?;
    let (w, h) = &mut config.canvas_size;
    *w = get_in(t, "canvas", "width", 1_000..=100_000)?.unwrap_or(*w);
    *h = get_in(t, "canvas", "height", 1_000..=100_000)?.unwrap_or(*h);
    if let Some(grid) = get::<Table>(t, "canvas", "grid")? {
        check_keys(&grid, "canvas.grid", &["spacing", "over_wallpaper"])?;
        if let Some(v) = get_in(&grid, "canvas.grid", "spacing", 10..=10_000)? {
            config.grid_spacing = v as f64;
        }
        config.grid_over_wallpaper =
            match get::<String>(&grid, "canvas.grid", "over_wallpaper")?.as_deref() {
                None => config.grid_over_wallpaper,
                Some("moving") => GridOverWallpaper::Moving,
                Some("always") => GridOverWallpaper::Always,
                Some("never") => GridOverWallpaper::Never,
                Some(_) => {
                    let message = r#"expected "moving", "always" or "never""#;
                    return Err(setting_error("canvas.grid", "over_wallpaper", message));
                }
            };
    }
    if let Some(v) = get::<f64>(t, "canvas", "zoom_speed")? {
        if !(0.1..=10.0).contains(&v) {
            return Err(setting_error(
                "canvas",
                "zoom_speed",
                "must be between 0.1 and 10",
            ));
        }
        config.zoom_speed = v;
    }
    if let Some(v) = get_in(t, "canvas", "wheel_pan", 1..=1000)? {
        config.wheel_pan = v as f64;
    }
    Ok(())
}

fn layout(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(
        t,
        "layout",
        &[
            "gaps",
            "titlebars",
            "border",
            "corner_radius",
            "ask_placement",
        ],
    )?;
    config.gaps = get_in(t, "layout", "gaps", 0..=200)?.unwrap_or(config.gaps);
    config.border = get_in(t, "layout", "border", 0..=50)?.unwrap_or(config.border);
    let radius = get_in(t, "layout", "corner_radius", 0..=500)?;
    config.corner_radius = radius.unwrap_or(config.corner_radius);
    config.titlebars = get::<bool>(t, "layout", "titlebars")?.unwrap_or(config.titlebars);
    let ask = get::<bool>(t, "layout", "ask_placement")?;
    config.ask_placement = ask.unwrap_or(config.ask_placement);
    Ok(())
}

fn snapping(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(t, "snapping", &["threshold", "hold_ms", "view"])?;
    if let Some(v) = get_in(t, "snapping", "threshold", 0..=100)? {
        config.snap_threshold = v as f64;
    }
    if let Some(v) = get_in(t, "snapping", "hold_ms", 0..=5000)? {
        config.hold_time = Duration::from_millis(v as u64);
    }
    config.snap_view = get::<bool>(t, "snapping", "view")?.unwrap_or(config.snap_view);
    Ok(())
}

fn animation(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(t, "animation", &["duration_ms"])?;
    if let Some(v) = get_in(t, "animation", "duration_ms", 0..=5000)? {
        config.animation = Duration::from_millis(v as u64);
    }
    Ok(())
}

fn colors(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(t, "colors", &["background", "grid", "accent", "border"])?;
    for (key, field) in [
        ("background", &mut config.background),
        ("grid", &mut config.grid_color),
        ("accent", &mut config.accent),
        ("border", &mut config.border_color),
    ] {
        if let Some(text) = get::<String>(t, "colors", key)? {
            *field = parse_color(&text).ok_or_else(|| {
                setting_error("colors", key, "expected \"#rrggbb\" or \"#rrggbbaa\"")
            })?;
        }
    }
    Ok(())
}

/// "#rrggbb" or "#rrggbbaa" as premultiplied RGBA.
fn parse_color(text: &str) -> Option<[f32; 4]> {
    let hex = (text.strip_prefix('#'))
        .filter(|h| matches!(h.len(), 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit()))?;
    let channel = |i: usize| Some(u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()? as f32 / 255.0);
    let a = if hex.len() == 8 { channel(6)? } else { 1.0 };
    Some([channel(0)? * a, channel(2)? * a, channel(4)? * a, a])
}

/// Unknown keys (typos) are errors, so a setting is never silently ignored.
fn check_keys(t: &Table, section: &str, known: &[&str]) -> mlua::Result<()> {
    for pair in t.pairs::<Value, Value>() {
        let (key, _) = pair?;
        let name = key.to_string()?;
        if !matches!(key, Value::String(_)) || !known.contains(&name.as_str()) {
            let message = format!("unknown setting (known: {})", known.join(", "));
            return Err(setting_error(section, &name, &message));
        }
    }
    Ok(())
}

/// A setting of the given type, or `None` if it is not set.
fn get<T: FromLua>(t: &Table, section: &str, key: &str) -> mlua::Result<Option<T>> {
    t.get::<Option<T>>(key)
        .map_err(|err| setting_error(section, key, &err.to_string()))
}

/// A whole number setting within `range`.
fn get_in(
    t: &Table,
    section: &str,
    key: &str,
    range: std::ops::RangeInclusive<i32>,
) -> mlua::Result<Option<i32>> {
    let value = get::<i32>(t, section, key)?;
    match value {
        Some(v) if !range.contains(&v) => {
            let message = format!("must be between {} and {}", range.start(), range.end());
            Err(setting_error(section, key, &message))
        }
        _ => Ok(value),
    }
}

fn env(config: &mut Config, t: &Table) -> mlua::Result<()> {
    for pair in t.pairs::<String, String>() {
        let (name, value) = pair.map_err(|_| {
            mlua::Error::runtime("env: names and values must be text, e.g. NAME = \"value\"")
        })?;
        set_env(config, name, value);
    }
    Ok(())
}

/// The programs get the same pointer as InfinityDesk (if they use these variables).
fn cursor(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(t, "cursor", &["theme", "size"])?;
    if let Some(theme) = get::<String>(t, "cursor", "theme")? {
        set_env(config, "XCURSOR_THEME".into(), theme.clone());
        config.cursor_theme = Some(theme);
    }
    if let Some(size) = get_in(t, "cursor", "size", 8..=256)? {
        set_env(config, "XCURSOR_SIZE".into(), size.to_string());
        config.cursor_size = Some(size as u32);
    }
    Ok(())
}

fn xwayland(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(t, "xwayland", &["abstract_socket"])?;
    let abstract_socket = get::<bool>(t, "xwayland", "abstract_socket")?;
    config.xwayland_abstract = abstract_socket.unwrap_or(config.xwayland_abstract);
    Ok(())
}

fn window_rule(config: &mut Config, t: &Table) -> mlua::Result<()> {
    let known = ["match", "width", "height", "open_fullscreen", "dock"];
    check_keys(t, "window_rule", &known)?;
    let mut rule = WindowRule {
        app_id: None,
        title: None,
        full_width: None,
        full_height: None,
        open_fullscreen: get(t, "window_rule", "open_fullscreen")?,
        dock: get(t, "window_rule", "dock")?,
    };
    if let Some(m) = get::<Table>(t, "window_rule", "match")? {
        check_keys(&m, "window_rule.match", &["app_id", "title"])?;
        let regex = |key| -> mlua::Result<Option<Regex>> {
            let text = get::<String>(&m, "window_rule.match", key)?;
            let error = |e: regex::Error| setting_error("window_rule.match", key, &e.to_string());
            text.map(|text| Regex::new(&text).map_err(error))
                .transpose()
        };
        (rule.app_id, rule.title) = (regex("app_id")?, regex("title")?);
    }
    for (key, full) in [
        ("width", &mut rule.full_width),
        ("height", &mut rule.full_height),
    ] {
        *full = match get::<String>(t, "window_rule", key)?.as_deref() {
            None => None,
            Some("half") => Some(false),
            Some("full") => Some(true),
            Some(_) => {
                let message = r#"expected "half" or "full""#;
                return Err(setting_error("window_rule", key, message));
            }
        };
    }
    config.window_rules.push(rule);
    Ok(())
}

fn output(config: &mut Config, t: &Table) -> mlua::Result<()> {
    check_keys(
        t,
        "output",
        &["name", "mode", "scale", "transform", "position"],
    )?;
    let mode = match get::<String>(t, "output", "mode")? {
        None => None,
        Some(text) => Some(parse_mode(&text).ok_or_else(|| {
            let message = format!(r#"expected e.g. "1920x1080" or "1920x1080@60", not "{text}""#);
            setting_error("output", "mode", &message)
        })?),
    };
    let scale = get::<f64>(t, "output", "scale")?;
    if scale.is_some_and(|s| !(0.5..=4.0).contains(&s)) {
        return Err(setting_error(
            "output",
            "scale",
            "must be between 0.5 and 4",
        ));
    }
    let transform = match get::<String>(t, "output", "transform")?.as_deref() {
        None => None,
        Some("normal") => Some(Transform::Normal),
        Some("90") => Some(Transform::_90),
        Some("180") => Some(Transform::_180),
        Some("270") => Some(Transform::_270),
        Some("flipped") => Some(Transform::Flipped),
        Some("flipped-90") => Some(Transform::Flipped90),
        Some("flipped-180") => Some(Transform::Flipped180),
        Some("flipped-270") => Some(Transform::Flipped270),
        Some(_) => {
            let message =
                r#"expected "normal", "90", "180", "270", "flipped" or "flipped-90" .. "-270""#;
            return Err(setting_error("output", "transform", message));
        }
    };
    let position = match get::<Table>(t, "output", "position")? {
        None => None,
        Some(p) => {
            check_keys(&p, "output.position", &["x", "y"])?;
            let coordinate = |key| {
                let value = get_in(&p, "output.position", key, -100_000..=100_000)?;
                value.ok_or_else(|| setting_error("output.position", key, "is missing"))
            };
            Some((coordinate("x")?, coordinate("y")?))
        }
    };
    config.outputs.push(OutputConfig {
        name: get(t, "output", "name")?,
        mode,
        scale: scale.map(fit_scale),
        transform,
        position,
    });
    Ok(())
}

/// "1920x1080" or "1920x1080@60" (refresh rate in Hz).
fn parse_mode(text: &str) -> Option<OutputMode> {
    let (size, refresh) = match text.split_once('@') {
        Some((size, refresh)) => (size, Some(refresh.trim().parse().ok()?)),
        None => (text, None),
    };
    let (w, h) = size.split_once('x')?;
    let (width, height): (i32, i32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    // Monitors count pixels in 16 bits.
    let fits = |n: i32| (1..=u16::MAX as i32).contains(&n);
    let refresh_ok = refresh.is_none_or(|hz: f64| hz.is_finite() && hz > 0.0);
    (fits(width) && fits(height) && refresh_ok).then_some(OutputMode {
        width,
        height,
        refresh,
    })
}

fn set_env(config: &mut Config, name: String, value: String) {
    config.env.retain(|(n, _)| n != &name);
    config.env.push((name, value));
}

/// When the grid shows over a wallpaper (a background surface covering the screen); without
/// one it always shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridOverWallpaper {
    /// Only while the view moves, so the wallpaper stays clean but panning is still visible.
    Moving,
    Always,
    Never,
}

fn setting_error(section: &str, key: &str, message: &str) -> mlua::Error {
    mlua::Error::runtime(format!("{section}.{key}: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(source: &str) -> mlua::Result<Config> {
        Config::from_lua(source, "init.lua", None)
    }

    fn error(source: &str) -> String {
        load(source).err().expect("expected an error").to_string()
    }

    #[test]
    fn monitor_tools_replace_their_own_settings() {
        let mut config = load(r#"require("infinitydesk").output { scale = 2 }"#).unwrap();
        let scaled = |scale| OutputSettings {
            mode: None,
            scale,
            transform: Transform::Normal,
            position: None,
        };
        for scale in [1.0, 1.5, 3.0] {
            config.set_output("DP-2", scaled(scale));
        }
        assert_eq!(config.output("DP-2").scale, 3.0);
        assert_eq!(config.output("HDMI-A-1").scale, 2.0);
        assert_eq!(config.tool_outputs.len(), 1);
    }

    #[test]
    fn all_settings_are_read() {
        let config = load(
            r##"
            local desk = require("infinitydesk")
            desk.input { keyboard = { xkb = { layout = "de", options = "caps:escape" },
                                      repeat_delay = 300, repeat_rate = 40 } }
            desk.input { touchpad = { tap = false, accel_speed = -0.5, accel_profile = "flat" },
                         mouse = { left_handed = true, accel_speed = 0.45, accel_profile = "flat" },
                         mod_key = "ctrl", mod_key_nested = "Super" }
            desk.canvas { width = 30000, height = 15000, grid = { spacing = 200, over_wallpaper = "never" },
                          zoom_speed = 2.5, wheel_pan = 120 }
            desk.layout { gaps = 8, titlebars = true, border = 0, corner_radius = 12,
                          ask_placement = false }
            desk.snapping { threshold = 20, hold_ms = 500, view = false }
            desk.animation { duration_ms = 0 }
            desk.colors { background = "#000000", accent = "#ff8000", border = "#ffffff" }
            desk.spawn_at_startup("awww-daemon")
            desk.spawn_at_startup("waybar -c ~/bar.json")
            desk.env { QT_QPA_PLATFORM = "wayland", XCURSOR_SIZE = "32" }
            desk.env { XCURSOR_SIZE = "24" }
            desk.cursor { theme = "Adwaita" }
            desk.xwayland { abstract_socket = true }
            "##,
        )
        .unwrap();
        assert_eq!(config.keyboard.xkb.layout, "de");
        assert_eq!(config.keyboard.xkb.options.as_deref(), Some("caps:escape"));
        assert_eq!(config.keyboard.xkb.variant, "");
        assert_eq!(
            (config.keyboard.repeat_delay, config.keyboard.repeat_rate),
            (300, 40)
        );
        let tp = &config.touchpad;
        assert_eq!((tp.tap, tp.accel_speed, tp.accel_flat), (false, -0.5, true));
        let m = &config.mouse;
        assert_eq!(
            (m.left_handed, m.accel_speed, m.accel_flat),
            (true, 0.45, true)
        );
        assert!(!m.natural_scroll);
        // Not set in the table: default.
        assert!(tp.natural_scroll && tp.dwt);
        assert_eq!(config.canvas_size, (30_000, 15_000));
        assert_eq!(config.grid_spacing, 200.0);
        assert_eq!(config.grid_over_wallpaper, GridOverWallpaper::Never);
        assert_eq!(
            (config.mod_key, config.mod_key_nested),
            (Modifier::Ctrl, Modifier::Super)
        );
        assert_eq!((config.zoom_speed, config.wheel_pan), (2.5, 120.0));
        assert!(!config.snap_view);
        assert_eq!(config.gaps, 8);
        assert!(config.titlebars);
        assert_eq!((config.border, config.corner_radius), (0, 12));
        assert!(!config.ask_placement);
        assert_eq!(config.border_color, [1.0; 4]);
        assert_eq!(config.snap_threshold, 20.0);
        assert_eq!(config.hold_time, Duration::from_millis(500));
        assert_eq!(config.animation, Duration::ZERO);
        assert_eq!(config.background, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(config.accent, [1.0, 128.0 / 255.0, 0.0, 1.0]);
        // Not set: default.
        assert_eq!(config.grid_color, Config::default().grid_color);
        assert_eq!(config.startup, ["awww-daemon", "waybar -c ~/bar.json"]);
        // A variable set twice: the last value.
        let mut env = config.env.clone();
        env.sort();
        let pair = |n: &str, v: &str| (n.to_string(), v.to_string());
        assert_eq!(
            env,
            [
                pair("QT_QPA_PLATFORM", "wayland"),
                pair("XCURSOR_SIZE", "24"),
                pair("XCURSOR_THEME", "Adwaita")
            ]
        );
        assert_eq!(config.cursor_theme.as_deref(), Some("Adwaita"));
        assert_eq!(config.cursor_size, None);
        assert!(config.xwayland_abstract);
    }

    #[test]
    fn system_keyboard_layout_fills_what_the_config_leaves_open() {
        let system = Xkb::from_x11_conf(
            r#"Section "InputClass"
                    Identifier "system-keyboard"
                    Option "XkbLayout" "at"
                    Option "XkbModel" "pc105"
                    Option "XkbVariant" "nodeadkeys"
                    Option "XkbOptions" "caps:escape"
                EndSection"#,
        );
        // Nothing set: all from the system.
        let xkb = Xkb::default().or(&system);
        assert_eq!(
            (xkb.layout.as_str(), xkb.variant.as_str()),
            ("at", "nodeadkeys")
        );
        assert_eq!(xkb.model, "pc105");
        assert_eq!(xkb.options.as_deref(), Some("caps:escape"));
        // An own layout does not get the system's variant.
        let own = Xkb {
            layout: "us".into(),
            ..Default::default()
        };
        let xkb = own.or(&system);
        assert_eq!((xkb.layout.as_str(), xkb.variant.as_str()), ("us", ""));
        assert_eq!(xkb.model, "pc105");
    }

    #[test]
    fn empty_config_gives_the_defaults() {
        let config = load("").unwrap();
        assert_eq!(config.canvas_size, Config::default().canvas_size);
        assert_eq!(config.keyboard.repeat_rate, 25);
    }

    #[test]
    fn mistakes_name_the_setting() {
        let err = error(r#"require("infinitydesk").canvas { widht = 30000 }"#);
        assert!(
            err.contains(
                "canvas.widht: unknown setting (known: width, height, grid, zoom_speed, wheel_pan)"
            ),
            "{err}"
        );
        let err = error(r#"require("infinitydesk").snapping { threshold = "big" }"#);
        assert!(err.contains("snapping.threshold:"), "{err}");
        let err = error(r#"require("infinitydesk").canvas { grid = { spacing = 0 } }"#);
        assert!(
            err.contains("canvas.grid.spacing: must be between 10 and 10000"),
            "{err}"
        );
        let err = error(r#"require("infinitydesk").colors { accent = "blue" }"#);
        assert!(err.contains("colors.accent: expected"), "{err}");
        let err =
            error(r#"require("infinitydesk").input { touchpad = { accel_profile = "fast" } }"#);
        assert!(
            err.contains(r#"input.touchpad.accel_profile: expected "adaptive""#),
            "{err}"
        );
        let err = error(r#"require("infinitydesk").input { mod_key = "Hyper" }"#);
        assert!(
            err.contains(r#"input.mod_key: expected "Super", "Alt" or "Ctrl""#),
            "{err}"
        );
        let err = error(r#"require("infinitydesk").canvas { zoom_speed = 0 }"#);
        assert!(
            err.contains("canvas.zoom_speed: must be between 0.1 and 10"),
            "{err}"
        );
        let err = error(r#"require("infinitydesk").input { touchpad = { accel_speed = 2 } }"#);
        assert!(
            err.contains("input.touchpad.accel_speed: must be between -1 and 1"),
            "{err}"
        );
        // Lua errors carry the file name and line.
        let err = error("local x = \n nil + 1");
        assert!(err.contains("init.lua:2"), "{err}");
    }

    fn action(config: &Config, text: &str) -> Option<Action> {
        let keys = parse_keys(text).unwrap();
        let bind = config.binds.iter().find(|b| b.keys == keys)?;
        Some(bind.action.clone())
    }

    #[test]
    fn binds_add_replace_and_remove() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.bind("Mod+Return", desk.spawn("alacritty -e btop"))
            desk.bind("mod+t", desk.spawn("kitty"))
            desk.bind("Ctrl+Alt+Shift+F11", desk.fullscreen)
            desk.unbind("Mod+Space")
            desk.unbind("Super+Tab")
            "#,
        )
        .unwrap();
        let spawn = |c: &str| Some(Action::Spawn(c.into()));
        assert_eq!(action(&config, "Mod+Return"), spawn("alacritty -e btop"));
        // Replaced, not added twice.
        assert_eq!(action(&config, "Mod+T"), spawn("kitty"));
        assert_eq!(
            config
                .binds
                .iter()
                .filter(|b| b.keys.key == Key::Sym(Keysym::t))
                .count(),
            1
        );
        assert_eq!(
            action(&config, "Shift+Ctrl+Alt+f11"),
            Some(Action::Fullscreen)
        );
        assert_eq!(action(&config, "Mod+Space"), None);
        // Built-in ones stay.
        assert_eq!(action(&config, "Mod+Q"), Some(Action::CloseWindow));
        // Unbinding goes by the press: Super+Tab is Mod+Tab (Mod is Super), Alt+Tab stays.
        assert_eq!(action(&config, "Mod+Tab"), None);
        assert_eq!(action(&config, "Alt+Tab"), Some(Action::RecentWindows));
    }

    #[test]
    fn window_rules_match_and_add_up() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.window_rule { match = { app_id = "firefox" }, width = "full" }
            desk.window_rule { match = { app_id = "^firefox$", title = "Private" },
                               open_fullscreen = true, width = "half" }
            desk.window_rule { match = { app_id = "pavucontrol" }, dock = false }
            "#,
        )
        .unwrap();
        let firefox = config.rules_for("firefox", "Mozilla Firefox");
        assert_eq!(firefox.full_width, Some(true));
        assert_eq!(firefox.full_height, None);
        assert!(!firefox.open_fullscreen && firefox.dock);
        // Both rules match: the later one wins where it says something.
        let private = config.rules_for("firefox", "Private Browsing");
        assert_eq!(private.full_width, Some(false));
        assert!(private.open_fullscreen);
        // A search, like in niri: "firefox" is in "org.mozilla.firefox", "^firefox$" is not.
        let flatpak = config.rules_for("org.mozilla.firefox", "Private Browsing");
        assert_eq!(flatpak.full_width, Some(true));
        assert!(!flatpak.open_fullscreen);
        assert!(!config.rules_for("pavucontrol", "Volume Control").dock);
        let other = config.rules_for("kitty", "fish");
        assert!(other.dock && other.full_width.is_none());

        let err = error(r#"require("infinitydesk").window_rule { width = "wide" }"#);
        assert!(
            err.contains(r#"window_rule.width: expected "half" or "full""#),
            "{err}"
        );
        let err = error(
            r#"require("infinitydesk").window_rule { match = { app_id = "(" }, dock = false }"#,
        );
        assert!(
            err.contains("window_rule.match.app_id: regex parse error"),
            "{err}"
        );
    }

    #[test]
    fn output_settings() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.output { scale = 1.25 }
            desk.output { name = "DP-2", mode = "2560x1440@143.9", transform = "90" }
            desk.output { name = "HDMI-A-1", mode = "1920x1080", scale = 2 }
            desk.output { name = "DP-2", position = { x = -1280, y = 0 } }
            "#,
        )
        .unwrap();
        let dp = config.output("DP-2");
        assert_eq!(dp.scale, 1.25);
        assert_eq!(dp.transform, Transform::_90);
        let mode = |width, height, refresh| {
            Some(OutputMode {
                width,
                height,
                refresh,
            })
        };
        assert_eq!(dp.mode, mode(2560, 1440, Some(143.9)));
        let hdmi = config.output("HDMI-A-1");
        assert_eq!((hdmi.scale, hdmi.mode), (2.0, mode(1920, 1080, None)));
        assert_eq!((dp.position, hdmi.position), (Some((-1280, 0)), None));
        let other = config.output("eDP-1");
        assert_eq!(
            (other.scale, other.mode, other.transform),
            (1.25, None, Transform::Normal)
        );

        for (setting, message) in [
            (
                r#"mode = "1920""#,
                r#"output.mode: expected e.g. "1920x1080""#,
            ),
            (
                r#"mode = "1920x1080@fast""#,
                r#"output.mode: expected e.g."#,
            ),
            (r#"mode = "66560x1080""#, r#"output.mode: expected e.g."#),
            (r#"mode = "1920x1080@NaN""#, r#"output.mode: expected e.g."#),
            (r#"mode = "1920x1080@-60""#, r#"output.mode: expected e.g."#),
            ("scale = 5", "output.scale: must be between 0.5 and 4"),
            ("position = { x = 5 }", "output.position.y: is missing"),
            (
                r#"transform = "45""#,
                r#"output.transform: expected "normal""#,
            ),
        ] {
            let err = error(&format!(
                r#"require("infinitydesk").output {{ {setting} }}"#
            ));
            assert!(err.contains(message), "{err}");
        }
    }

    #[test]
    fn scripting() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.bind("Mod+G", function() desk.run(desk.center) end)
            local id = desk.on("window.open", function(w) end)
            desk.on("window.focus", function(w) end)
            desk.off(id)
            "#,
        )
        .unwrap();
        let handlers = config
            .lua
            .as_ref()
            .unwrap()
            .app_data_ref::<Handlers>()
            .unwrap();
        assert_eq!(handlers.listening("window.open").count(), 0);
        assert_eq!(handlers.listening("window.focus").count(), 1);
        assert!(matches!(
            config.binds.last().unwrap().action,
            Action::Lua(_)
        ));

        for (code, message) in [
            (
                r#"desk.on("window.opened", print)"#,
                r#"on "window.opened": unknown event"#,
            ),
            (
                "desk.run(desk.center)",
                "run works inside functions given to desk.on",
            ),
            ("desk.run(desk.drag_move)", "run: expected an action"),
            (
                "desk.window_move(1, 0, 0)",
                "window_move works inside functions given to desk.on",
            ),
            (
                r#"desk.bind("MouseLeft", print)"#,
                "keys the other actions and functions",
            ),
        ] {
            let err = error(&format!("local desk = require(\"infinitydesk\")\n{code}"));
            assert!(err.contains(message), "{err}");
        }
    }

    #[test]
    fn mouse_bindings() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.bind("Mod+MouseMiddle", desk.drag_resize)
            desk.bind("ctrl+scroll", desk.scroll_zoom)
            desk.unbind("Mod+MouseRight")
            "#,
        )
        .unwrap();
        assert_eq!(
            parse_keys("Mod+mouseright").unwrap().key,
            Key::Button(0x111)
        );
        assert_eq!(action(&config, "Mod+MouseMiddle"), Some(Action::DragResize));
        assert_eq!(action(&config, "Ctrl+Scroll"), Some(Action::ScrollZoom));
        assert_eq!(action(&config, "Mod+MouseRight"), None);
        // Built-in ones stay.
        assert_eq!(action(&config, "MouseLeft"), Some(Action::DragMove));
        assert_eq!(action(&config, "Mod+Scroll"), Some(Action::ScrollZoom));
        // Mouse actions only on mouse buttons, the zoom only on scrolling, and the other way round.
        for bind in [
            r#"d.bind("Mod+M", d.drag_move)"#,
            r#"d.bind("Mod+MouseLeft", d.close_window)"#,
            r#"d.bind("Mod+Scroll", d.drag_move)"#,
            r#"d.bind("Mod+MouseLeft", d.scroll_zoom)"#,
        ] {
            let err = error(&format!(r#"local d = require("infinitydesk") {bind}"#));
            assert!(err.contains("mouse buttons take desk.drag_move"), "{err}");
        }
    }

    #[test]
    fn own_bindings_beat_built_in_ones() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.input { mod_key = "Alt" }
            desk.bind("Alt+F", desk.center)
            "#,
        )
        .unwrap();
        let alt = ModifiersState {
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            config.bound(Key::Sym(Keysym::f), &alt),
            Some(&Action::Center)
        );
        // Mod is Alt now, also for the built-in ones.
        assert_eq!(
            config.bound(Key::Sym(Keysym::q), &alt),
            Some(&Action::CloseWindow)
        );
    }

    #[test]
    fn keys_match_presses() {
        let keys = parse_keys("Mod+Shift+Q").unwrap();
        let q = Key::Sym(Keysym::q);
        let mut mods = ModifiersState::default();
        (mods.alt, mods.shift) = (true, true);
        assert!(keys.matches(q, &mods, Modifier::Alt));
        assert!(!keys.matches(q, &mods, Modifier::Super));
        mods.ctrl = true;
        assert!(!keys.matches(q, &mods, Modifier::Alt));
        // Mod as Ctrl: Ctrl+Shift+Q.
        mods.alt = false;
        assert!(keys.matches(q, &mods, Modifier::Ctrl));
        // A modifier given twice (Mod is Alt) still matches.
        let twice = parse_keys("Mod+Alt+Q").unwrap();
        (mods.alt, mods.ctrl, mods.shift) = (true, false, false);
        assert!(twice.matches(q, &mods, Modifier::Alt));
        assert_eq!(parse_keys("Super+1").unwrap().key, Key::Sym(Keysym::_1));
    }

    #[test]
    fn bind_mistakes_are_explained() {
        let err =
            error(r#"local d = require("infinitydesk") d.bind("Mod+Retrun", d.close_window)"#);
        assert!(
            err.contains(r#"bind "Mod+Retrun": unknown key "Retrun""#),
            "{err}"
        );
        let err = error(r#"local d = require("infinitydesk") d.bind("Hyper+T", d.close_window)"#);
        assert!(err.contains(r#"unknown modifier "Hyper""#), "{err}");
        let err = error(r#"local d = require("infinitydesk") d.bind("Mod+T", "alacritty")"#);
        assert!(err.contains("the action must be an action like"), "{err}");
        let err = error(r#"local d = require("infinitydesk") d.bind("Mod+", d.fullscreen)"#);
        assert!(err.contains("no key after the modifiers"), "{err}");
        let err = error(r#"local d = require("infinitydesk") d.bind("Mod+H", d.focus("west"))"#);
        assert!(
            err.contains(r#"desk.focus("west"): expected "left""#),
            "{err}"
        );
    }

    #[test]
    fn shortcut_names_read_back() {
        for bind in Config::default().binds {
            let name = bind.keys.name(Modifier::Super);
            let read = parse_keys(&name).unwrap();
            assert_eq!(read.key, bind.keys.key, "{name}");
            assert_eq!(read.name(Modifier::Super), name);
            assert!(!bind.action.name().0.is_empty(), "{name}");
        }
    }

    #[test]
    fn navigation_binds() {
        let config = load(
            r#"
            local desk = require("infinitydesk")
            desk.bind("Mod+H", desk.focus("left"))
            desk.bind("Mod+Shift+L", desk.resize("Right"))
            desk.bind("Mod+Shift+O", desk.overview)
        "#,
        )
        .unwrap();
        assert_eq!(action(&config, "Mod+H"), Some(Action::Focus(Dir::Left)));
        assert_eq!(
            action(&config, "Mod+Shift+L"),
            Some(Action::Resize(Dir::Right))
        );
        assert_eq!(action(&config, "Mod+Shift+O"), Some(Action::Overview));
        // The built-in ones.
        assert_eq!(action(&config, "Mod+Left"), Some(Action::Focus(Dir::Left)));
        assert_eq!(
            action(&config, "Mod+Ctrl+Down"),
            Some(Action::Swap(Dir::Down))
        );
        assert_eq!(
            action(&config, "Mod+Ctrl+Shift+Up"),
            Some(Action::Pan(Dir::Up))
        );
        assert_eq!(action(&config, "Mod+Tab"), Some(Action::Overview));
        assert_eq!(action(&config, "Mod+O"), Some(Action::Overview));
        assert_eq!(action(&config, "Mod+R"), Some(Action::LayoutMenu));
        assert_eq!(
            action(&config, "Mod+Return"),
            Some(Action::Spawn("kitty".into()))
        );
        assert_eq!(action(&config, "Mod+W"), None);
    }

    #[test]
    fn colors_with_alpha_are_premultiplied() {
        let a = 128.0 / 255.0;
        assert_eq!(parse_color("#ffffff80"), Some([a, a, a, a]));
        assert_eq!(parse_color("#ff0000"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(parse_color("ff0000"), None);
        assert_eq!(parse_color("#ff00"), None);
        assert_eq!(parse_color("#gg0000"), None);
        assert_eq!(parse_color("#+f0000"), None);
    }
}
