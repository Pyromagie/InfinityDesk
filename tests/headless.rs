//! End-to-end tests without a screen: each test starts InfinityDesk headless (`--headless`, a
//! 1920×1080 output) in a folder of its own, opens test windows that behave like real programs,
//! and looks and steers (also with a made-up mouse and keyboard) through `infinitydesk msg`. No
//! GPU, display or input devices needed.

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{FileExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region,
        wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface, wl_touch,
    },
};
use wayland_protocols::wp::commit_timing::v1::client::{
    wp_commit_timer_v1::WpCommitTimerV1, wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
};
use wayland_protocols::wp::fifo::v1::client::{
    wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as ShortcutsManager,
    zwp_keyboard_shortcuts_inhibitor_v1::{
        self, ZwpKeyboardShortcutsInhibitorV1 as ShortcutsInhibitor,
    },
};
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2::ZwpTabletManagerV2,
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
    zwp_tablet_v2::ZwpTabletV2,
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::{
    pointer_constraints::zv1::client::{
        zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
};
use wayland_protocols::{
    ext::{
        data_control::v1::client::{
            ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1,
            ext_data_control_source_v1,
        },
        idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1},
        session_lock::v1::client::{
            ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
        },
    },
    wp::{
        idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1},
        presentation_time::client::{wp_presentation, wp_presentation_feedback},
        primary_selection::zv1::client::{
            zwp_primary_selection_device_manager_v1, zwp_primary_selection_device_v1,
            zwp_primary_selection_offer_v1,
        },
        security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1},
    },
    xdg::{
        activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1},
        decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1},
        foreign::zv2::client::{
            zxdg_exported_v2, zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
        },
        shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base},
    },
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::{
    foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    },
    gamma_control::v1::client::{zwlr_gamma_control_manager_v1, zwlr_gamma_control_v1},
    layer_shell::v1::client::{
        zwlr_layer_shell_v1::{self, Layer},
        zwlr_layer_surface_v1::{self, KeyboardInteractivity},
    },
    output_management::v1::client::{
        zwlr_output_configuration_head_v1, zwlr_output_configuration_v1, zwlr_output_head_v1,
        zwlr_output_manager_v1, zwlr_output_mode_v1,
    },
    output_power_management::v1::client::{zwlr_output_power_manager_v1, zwlr_output_power_v1},
    screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1},
};

const BIN: &str = env!("CARGO_BIN_EXE_infinitydesk");
/// Window sizes InfinityDesk gives on the 1920×1080 output with the default gaps of 16: half
/// the screen wide, as high as the screen.
const HALF: (i64, i64) = ((1920 - 3 * 16) / 2, 1080 - 2 * 16);

/// Lua the tests use in `eval`: `find(app_id)` gives that window.
const HELPERS: &str = r#"
local desk = require("infinitydesk")
-- New windows dock without asking where (the placement menu has tests of its own).
desk.layout { ask_placement = false }
function find(app_id)
  for _, w in ipairs(desk.windows()) do
    if w.app_id == app_id then return w end
  end
end
"#;

/// A running InfinityDesk without a screen; stopped (and its folder removed) when dropped.
struct Desk {
    child: Child,
    dir: PathBuf,
    wayland: PathBuf,
    socket: PathBuf,
}

impl Desk {
    /// Starts it with `config` (Lua, after `local desk = require("infinitydesk")`).
    fn start(config: &str) -> Desk {
        Desk::start_with(1, config)
    }

    /// The same with several monitors.
    fn start_with(monitors: u32, config: &str) -> Desk {
        static RUNS: AtomicU32 = AtomicU32::new(0);
        // Short: socket paths have a length limit.
        let n = RUNS.fetch_add(1, Ordering::Relaxed);
        let dir =
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Like a real XDG_RUNTIME_DIR: only for the user.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config_path = dir.join("init.lua");
        std::fs::write(&config_path, format!("{HELPERS}\n{config}")).unwrap();
        let child = Command::new(BIN)
            .args(["--headless", &monitors.to_string()])
            .env("XDG_RUNTIME_DIR", &dir)
            .env("INFINITYDESK_CONFIG", &config_path)
            .env("RUST_LOG", "warn,infinitydesk=debug")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env_remove("INFINITYDESK_SOCKET")
            .env_remove("XCURSOR_SIZE")
            .env_remove("XCURSOR_THEME")
            // Not the user's own desktop settings (see `cursor::theme_and_size`).
            .env("GSETTINGS_BACKEND", "memory")
            // Nor the keyboard layout of the machine: keys mean the same everywhere.
            .env("XKB_DEFAULT_LAYOUT", "us")
            .env_remove("XKB_DEFAULT_VARIANT")
            .env_remove("XKB_DEFAULT_OPTIONS")
            .stdout(Stdio::null())
            .stderr(File::create(dir.join("log")).unwrap())
            .spawn()
            .unwrap();
        let mut desk = Desk {
            child,
            wayland: PathBuf::new(),
            socket: PathBuf::new(),
            dir,
        };
        // Ready once the command socket is there: infinitydesk.<wayland socket>.sock.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let names = std::fs::read_dir(&desk.dir).unwrap().flatten();
            let wayland = names
                .filter_map(|e| e.file_name().into_string().ok())
                .find_map(|n| {
                    Some(
                        n.strip_prefix("infinitydesk.")?
                            .strip_suffix(".sock")?
                            .to_string(),
                    )
                });
            if let Some(wayland) = wayland {
                desk.socket = desk.dir.join(format!("infinitydesk.{wayland}.sock"));
                desk.wayland = desk.dir.join(wayland);
                return desk;
            }
            assert!(
                Instant::now() < deadline && desk.child.try_wait().unwrap().is_none(),
                "InfinityDesk did not start:\n{}",
                desk.log()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }

    /// `infinitydesk msg <args>`, with its exit status, output and errors.
    fn msg(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(BIN)
            .arg("msg")
            .args(args)
            .env("INFINITYDESK_SOCKET", &self.socket)
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (out.status.success(), text(out.stdout), text(out.stderr))
    }

    /// Runs Lua inside (`infinitydesk msg eval`); what it returns, one value per line (JSON).
    fn eval(&self, code: &str) -> Vec<String> {
        let (ok, out, err) = self.msg(&["eval", code]);
        assert!(ok, "eval {code}: {err}\n{}", self.log());
        out.lines().map(String::from).collect()
    }

    /// Acts like a mouse and a keyboard (see `src/test_input.rs`).
    fn input(&self, events: &str) {
        let (ok, _, err) = self.msg(&["input", events]);
        assert!(ok, "input {events}: {err}\n{}", self.log());
    }

    /// `eval` for code that returns numbers.
    fn numbers(&self, code: &str) -> Vec<i64> {
        let values = self.eval(code);
        values.iter().map(|v| v.parse().unwrap()).collect()
    }

    /// Where the window of `app_id` is: x, y, width, height.
    fn rect(&self, app_id: &str) -> Vec<i64> {
        self.numbers(&format!(
            "local w = find('{app_id}') return w.x, w.y, w.width, w.height"
        ))
    }

    /// Replaces the config file (InfinityDesk looks for changes once a second) and waits until
    /// the new one is read: it must set the global `version` to `version`.
    fn rewrite_config(&self, config: &str, version: i64) {
        let path = self.dir.join("init.lua");
        std::fs::write(&path, format!("{HELPERS}\n{config}\nversion = {version}")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.numbers("return version or 0") != [version] {
            assert!(
                Instant::now() < deadline,
                "the new config was not read:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// `infinitydesk msg events`, read line by line.
    fn watch(&self) -> Events {
        let mut child = Command::new(BIN)
            .args(["msg", "events"])
            .env("INFINITYDESK_SOCKET", &self.socket)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout: ChildStdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Events { child, lines }
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("InfinityDesk's log:\n{}", self.log());
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A running `infinitydesk msg events`.
struct Events {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Events {
    /// The next line, waiting a while for it.
    fn next(&self) -> String {
        (self.lines.recv_timeout(Duration::from_secs(5))).expect("no event came")
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A program with windows: like kitty, it draws each window in the size InfinityDesk asks for,
/// and closes a window when asked to.
struct Client {
    queue: EventQueue<Windows>,
    windows: Windows,
}

#[derive(Default)]
struct Windows {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    decorations: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    lock_manager: Option<ext_session_lock_manager_v1::ExtSessionLockManagerV1>,
    idle_notifier: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
    inhibit_manager: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    security: Option<wp_security_context_manager_v1::WpSecurityContextManagerV1>,
    data_control: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
    primary: Option<zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1>,
    /// What a middle click would paste.
    offer: Option<zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1>,
    seat: Option<wl_seat::WlSeat>,
    /// Where the window list is (bound only by `watch_windows`).
    window_list: Option<(wl_registry::WlRegistry, u32)>,
    outputs: Vec<wl_output::WlOutput>,
    /// Where the window contents (shared memory) are created.
    dir: PathBuf,
    list: Vec<TestWindow>,
    /// The surface with the keyboard, if it is one of this program.
    focus: Option<wl_surface::WlSurface>,
    /// The surface under the pointer, if it is one of this program, and when it came.
    pointer: Option<wl_surface::WlSurface>,
    pointer_serial: u32,
    /// When it got the keyboard.
    enter: u32,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    /// What it was handed to give the focus on.
    token: Option<String>,
    shortcuts: Option<ShortcutsManager>,
    /// Whether it has all keys now.
    all_keys: bool,
    /// The keyboard layouts it was told, the last one in use.
    keymaps: Vec<(OwnedFd, u32)>,
    typing: Option<ZwpVirtualKeyboardManagerV1>,
    /// Like wlr-randr: the monitors as told, the serial of the last `done`, and how the last
    /// configuration ended.
    monitor_settings: Option<zwlr_output_manager_v1::ZwlrOutputManagerV1>,
    heads: Vec<HeadInfo>,
    wl_pointer: Option<wl_pointer::WlPointer>,
    /// The mouse buttons it got (code, pressed).
    buttons: Vec<(u32, bool)>,
    /// Like a drawing program: what it heard from the pen (see `use_pen`).
    tablets: Option<ZwpTabletManagerV2>,
    pen: Vec<String>,
    /// What it heard from fingers on the touchscreen.
    touch: Vec<String>,
    /// Like a game: where the pointer is on its surface, the plain movements it got, and whether
    /// it holds the pointer.
    pointer_at: (f64, f64),
    relative: Vec<(f64, f64)>,
    holding: bool,
    constraints: Option<ZwpPointerConstraintsV1>,
    relative_manager: Option<ZwpRelativePointerManagerV1>,
    /// Like a game with vsync, or a video player: pictures that wait.
    fifo: Option<WpFifoManagerV1>,
    timing: Option<WpCommitTimingManagerV1>,
    power: Option<zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1>,
    /// Like wlopm: whether the monitor asked about is on (`None`: failed).
    powered: Option<Option<bool>>,
    heads_done: Option<u32>,
    configured: Option<&'static str>,
    /// The keys pressed and let go here.
    keys: Vec<u32>,
    /// Like swaylock: what it heard about the lock it asked for last.
    locked: bool,
    /// Like a dock: the windows it was told about.
    listed: Vec<Listed>,
    screencopy: Option<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1>,
    /// Like grim: the buffer size asked for (width, height, stride), and whether it failed.
    shot: Option<(u32, u32, u32)>,
    shot_failed: bool,
    gamma: Option<zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1>,
    /// Like a night light: the size of the color curve, or 0 when it failed.
    gamma_size: Option<u32>,
    /// Like swayidle: nobody is there.
    idle: bool,
    /// Frames shown since `watch_frames`.
    frames: u32,
    lock_refused: bool,
    text_inputs: Option<ZwpTextInputManagerV3>,
    exporter: Option<zxdg_exporter_v2::ZxdgExporterV2>,
    presentation: Option<wp_presentation::WpPresentation>,
    /// How the last frames asked about went: true shown, false discarded.
    presented: Vec<bool>,
    importer: Option<zxdg_importer_v2::ZxdgImporterV2>,
    /// The handle of the window exported last (for windows of other programs).
    exported: Option<String>,
    /// A handle from another program: the next window opened names that window its parent.
    foreign_parent: Option<String>,
    /// The next window opened asks for fullscreen before its first commit.
    fullscreen_first: bool,
    /// The next window opened is never drawn.
    unshown_next: bool,
    /// The next window opened has a fixed size (min = max), like a splash screen.
    fixed_next: bool,
    /// Like an editor: the text that came from the input method.
    typed: Vec<String>,
    input_methods: Option<ZwpInputMethodManagerV2>,
    /// Like fcitx5: whether a text field is active, how many `done` it got, the keys it got
    /// through its grab and the layout it got with them.
    ime_active: bool,
    ime_done: u32,
    ime_keys: Vec<u32>,
    ime_keymap: Option<(OwnedFd, u32)>,
    /// Where the last menu was put, relative to its parent.
    menu_at: Option<(i32, i32)>,
    /// InfinityDesk closed the menu.
    menu_done: bool,
    /// The surfaces on a monitor (once per monitor).
    shown: Vec<wl_surface::WlSurface>,
}

/// A window in the list of a dock.
struct Listed {
    handle: ZwlrForeignToplevelHandleV1,
    app_id: String,
    title: String,
    /// 2: active, 3: fullscreen.
    states: Vec<u8>,
    outputs: Vec<wl_output::WlOutput>,
    parent: Option<ZwlrForeignToplevelHandleV1>,
    done: bool,
}

type Lock = ext_session_lock_v1::ExtSessionLockV1;
type Bar = (
    wl_surface::WlSurface,
    zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
);

struct TestWindow {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    /// What InfinityDesk asked for last (0: up to the program).
    size: (i32, i32),
    /// Whether the program should draw its own titlebar, as InfinityDesk said last.
    titlebar: Option<bool>,
    /// InfinityDesk counts the window as tiled on all sides.
    tiled: bool,
    decoration: zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
    open: bool,
}

impl Client {
    fn connect(desk: &Desk) -> Client {
        Client::connect_to(desk, &desk.wayland)
    }

    /// The same, through the socket of a sandbox.
    fn connect_to(desk: &Desk, socket: &Path) -> Client {
        let connection = Connection::from_socket(UnixStream::connect(socket).unwrap());
        let connection = connection.unwrap();
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut windows = Windows {
            dir: desk.dir.clone(),
            ..Default::default()
        };
        queue.roundtrip(&mut windows).unwrap();
        assert!(windows.compositor.is_some() && windows.shm.is_some());
        assert!(windows.wm_base.is_some() && windows.decorations.is_some());
        Client { queue, windows }
    }

    /// Opens a window and waits until it is drawn and placed.
    fn open(&mut self, app_id: &str, title: &str) {
        self.open_with(app_id, title, None);
    }

    /// The same, as a dialog of window `parent`.
    fn open_with(&mut self, app_id: &str, title: &str, parent: Option<usize>) {
        let qh = self.queue.handle();
        let w = &mut self.windows;
        let index = w.list.len();
        let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
        let xdg = (w.wm_base.as_ref().unwrap()).get_xdg_surface(&surface, &qh, index);
        let toplevel = xdg.get_toplevel(&qh, index);
        toplevel.set_app_id(app_id.into());
        toplevel.set_title(title.into());
        toplevel.set_parent(parent.map(|p| &w.list[p].toplevel));
        if let Some(handle) = w.foreign_parent.take() {
            let imported = w
                .importer
                .as_ref()
                .unwrap()
                .import_toplevel(handle, &qh, ());
            imported.set_parent_of(&surface);
        }
        if std::mem::take(&mut w.fullscreen_first) {
            toplevel.set_fullscreen(None);
        }
        if std::mem::take(&mut w.fixed_next) {
            toplevel.set_min_size(400, 300);
            toplevel.set_max_size(400, 300);
        }
        // Like kitty: it can do without a titlebar of its own.
        let decorations = w.decorations.as_ref().unwrap();
        let decoration = decorations.get_toplevel_decoration(&toplevel, &qh, index);
        surface.commit();
        w.list.push(TestWindow {
            surface,
            xdg,
            toplevel,
            size: (0, 0),
            titlebar: None,
            tiled: false,
            decoration,
            open: !std::mem::take(&mut w.unshown_next),
        });
        self.sync();
    }

    /// Closes a window from the program's side, like quitting it.
    fn close(&mut self, index: usize) {
        self.windows.list[index].close();
        self.sync();
    }

    /// The program asks for fullscreen or to leave it (like F11 in a browser).
    fn fullscreen(&mut self, index: usize, on: bool) {
        let toplevel = &self.windows.list[index].toplevel;
        match on {
            true => toplevel.set_fullscreen(None),
            false => toplevel.unset_fullscreen(),
        }
        self.sync();
    }

    /// The program says whether it would rather draw its own titlebar.
    fn prefer_titlebar(&mut self, index: usize, own: bool) {
        let decoration = &self.windows.list[index].decoration;
        decoration.set_mode(match own {
            true => zxdg_toplevel_decoration_v1::Mode::ClientSide,
            false => zxdg_toplevel_decoration_v1::Mode::ServerSide,
        });
        self.sync();
    }

    /// Asks to lock the screen, with a surface on each monitor (in the order of `outputs`).
    fn lock(&mut self) -> (Lock, Vec<wl_surface::WlSurface>) {
        let qh = self.queue.handle();
        let w = &mut self.windows;
        (w.locked, w.lock_refused) = (false, false);
        let lock = w.lock_manager.as_ref().unwrap().lock(&qh, ());
        let mut surfaces = Vec::new();
        for output in &w.outputs {
            let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
            lock.get_lock_surface(&surface, output, &qh, surface.clone());
            surfaces.push(surface);
        }
        // The answer comes after a few frames.
        let start = Instant::now();
        while !self.windows.locked && !self.windows.lock_refused {
            assert!(start.elapsed() < Duration::from_secs(5), "no answer");
            self.sync();
        }
        (lock, surfaces)
    }

    /// Opens a bar along the top edge, 40 high.
    fn open_bar(&mut self, keyboard: KeyboardInteractivity) -> Bar {
        let qh = self.queue.handle();
        let w = &mut self.windows;
        let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
        let bar = w.layer_shell.as_ref().unwrap().get_layer_surface(
            &surface,
            None,
            Layer::Top,
            "bar".into(),
            &qh,
            surface.clone(),
        );
        use zwlr_layer_surface_v1::Anchor;
        bar.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
        bar.set_size(0, 40);
        bar.set_keyboard_interactivity(keyboard);
        surface.commit();
        self.sync();
        (surface, bar)
    }

    /// How many frames window `index` gets in 200 ms.
    fn frames(&mut self, index: usize) -> u32 {
        let surface = self.windows.list[index].surface.clone();
        surface.frame(&self.queue.handle(), surface.clone());
        surface.commit();
        self.sync();
        self.windows.frames = 0;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(200) {
            self.sync();
            std::thread::sleep(Duration::from_millis(5));
        }
        self.windows.frames
    }

    /// Whether the program hears within half a second that nobody is there.
    fn gets_idle(&mut self) -> bool {
        let start = Instant::now();
        while !self.windows.idle && start.elapsed() < Duration::from_millis(500) {
            self.sync();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.windows.idle
    }

    /// Understands pens from now on, like a drawing program.
    fn use_pen(&mut self) {
        let w = &self.windows;
        let seat = w.seat.as_ref().unwrap();
        (w.tablets.as_ref().unwrap()).get_tablet_seat(seat, &self.queue.handle(), ());
        self.sync();
    }

    /// Watches the windows of all programs, like a dock.
    fn watch_windows(&mut self) -> ZwlrForeignToplevelManagerV1 {
        let (registry, name) = self.windows.window_list.as_ref().unwrap();
        let manager = registry.bind(*name, 3, &self.queue.handle(), ());
        self.sync();
        manager
    }

    /// What the dock knows about `app_id`.
    fn listed(&mut self, app_id: &str) -> &Listed {
        self.sync();
        let listed = self.windows.listed.iter().find(|l| l.app_id == app_id);
        let listed = listed.unwrap();
        assert!(listed.done);
        listed
    }

    /// Whether window `index` has the keyboard.
    fn has_keyboard(&mut self, index: usize) -> bool {
        self.sync();
        self.windows.focus.as_ref() == Some(&self.windows.list[index].surface)
    }

    /// The keys that came here since the last call.
    fn keys(&mut self) -> Vec<u32> {
        self.sync();
        std::mem::take(&mut self.windows.keys)
    }

    fn is_open(&self, index: usize) -> bool {
        self.windows.list[index].open
    }

    /// Lets InfinityDesk and the program catch up with each other: what InfinityDesk asked
    /// for (sizes, closing) is done and InfinityDesk has seen it.
    fn sync(&mut self) {
        for _ in 0..3 {
            self.queue.roundtrip(&mut self.windows).unwrap();
        }
    }
}

impl TestWindow {
    fn close(&mut self) {
        if self.open {
            self.decoration.destroy();
            self.toplevel.destroy();
            self.xdg.destroy();
            self.surface.destroy();
            self.open = false;
        }
    }
}

impl Windows {
    /// Draws window `index` (plain black) in the size asked for.
    fn draw(&mut self, index: usize, qh: &QueueHandle<Self>) {
        let (w, h) = match self.list[index].size {
            (w, h) if w > 0 && h > 0 => (w, h),
            _ => (640, 480),
        };
        self.fill(&self.list[index].surface, w, h, qh);
    }

    /// Draws a surface plain black.
    fn fill(&self, surface: &wl_surface::WlSurface, w: i32, h: i32, qh: &QueueHandle<Self>) {
        let path = self.dir.join(format!("shm-{}-{w}x{h}", std::process::id()));
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len((w * h * 4) as u64).unwrap();
        let _ = std::fs::remove_file(&path);
        let pool = (self.shm.as_ref().unwrap()).create_pool(file.as_fd(), w * h * 4, qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, w, h);
        surface.commit();
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Windows {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, 1, qh, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
                // Version 2 knows the tiled states.
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 2, qh, ())),
                "zxdg_decoration_manager_v1" => {
                    state.decorations = Some(registry.bind(name, 1, qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.layer_shell = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_session_lock_manager_v1" => {
                    state.lock_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_keyboard_shortcuts_inhibit_manager_v1" => {
                    state.shortcuts = Some(registry.bind(name, 1, qh, ()));
                }
                "zxdg_exporter_v2" => state.exporter = Some(registry.bind(name, 1, qh, ())),
                "wp_presentation" => state.presentation = Some(registry.bind(name, 1, qh, ())),
                "zxdg_importer_v2" => state.importer = Some(registry.bind(name, 1, qh, ())),
                "zwp_text_input_manager_v3" => {
                    state.text_inputs = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_input_method_manager_v2" => {
                    state.input_methods = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_virtual_keyboard_manager_v1" => {
                    state.typing = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_pointer_constraints_v1" => {
                    state.constraints = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_relative_pointer_manager_v1" => {
                    state.relative_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zwlr_output_power_manager_v1" => {
                    state.power = Some(registry.bind(name, 1, qh, ()));
                }
                "zwlr_output_manager_v1" => {
                    state.monitor_settings = Some(registry.bind(name, 3, qh, ()));
                }
                "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
                "zwlr_gamma_control_manager_v1" => {
                    state.gamma = Some(registry.bind(name, 1, qh, ()));
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy = Some(registry.bind(name, 3, qh, ()));
                }
                "zwlr_foreign_toplevel_manager_v1" => {
                    state.window_list = Some((registry.clone(), name));
                }
                "wp_fifo_manager_v1" => state.fifo = Some(registry.bind(name, 1, qh, ())),
                "wp_commit_timing_manager_v1" => {
                    state.timing = Some(registry.bind(name, 1, qh, ()));
                }
                "wp_security_context_manager_v1" => {
                    state.security = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_data_control_manager_v1" => {
                    state.data_control = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_primary_selection_device_manager_v1" => {
                    state.primary = Some(registry.bind(name, 1, qh, ()));
                }
                "ext_idle_notifier_v1" => {
                    state.idle_notifier = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_idle_inhibit_manager_v1" => {
                    state.inhibit_manager = Some(registry.bind(name, 1, qh, ()));
                }
                "zwp_tablet_manager_v2" => state.tablets = Some(registry.bind(name, 1, qh, ())),
                "wl_output" => state.outputs.push(registry.bind(name, 1, qh, ())),
                "wl_seat" => {
                    let seat: wl_seat::WlSeat = registry.bind(name, 1, qh, ());
                    seat.get_keyboard(qh, ());
                    state.wl_pointer = Some(seat.get_pointer(qh, ()));
                    seat.get_touch(qh, ());
                    state.seat = Some(seat);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter {
                surface, serial, ..
            } => {
                state.focus = Some(surface);
                state.enter = serial;
            }
            wl_keyboard::Event::Leave { .. } => state.focus = None,
            wl_keyboard::Event::Key { key, .. } => state.keys.push(key),
            wl_keyboard::Event::Keymap { fd, size, .. } => state.keymaps.push((fd, size)),
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                state.pointer = Some(surface);
                state.pointer_serial = serial;
                state.pointer_at = (surface_x, surface_y);
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_at = (surface_x, surface_y),
            wl_pointer::Event::Leave { .. } => state.pointer = None,
            wl_pointer::Event::Button {
                button,
                state: pressed,
                ..
            } => (state.buttons).push((
                button,
                pressed == WEnum::Value(wl_pointer::ButtonState::Pressed),
            )),
            _ => {}
        }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer {
                width,
                height,
                stride,
                ..
            } => state.shot = Some((width, height, stride)),
            Event::Failed => state.shot_failed = true,
            _ => {}
        }
    }
}

impl Dispatch<zwlr_gamma_control_v1::ZwlrGammaControlV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwlr_gamma_control_v1::ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.gamma_size = Some(match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => size,
            _ => 0,
        });
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.token = Some(token);
        }
    }
}

impl Dispatch<ShortcutsInhibitor, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ShortcutsInhibitor,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.all_keys = matches!(event, zwp_keyboard_shortcuts_inhibitor_v1::Event::Active);
    }
}

/// A monitor as a monitor settings program sees it.
struct HeadInfo {
    head: zwlr_output_head_v1::ZwlrOutputHeadV1,
    name: String,
    /// Each with width, height and refresh rate.
    modes: Vec<(zwlr_output_mode_v1::ZwlrOutputModeV1, i32, i32, i32)>,
    position: (i32, i32),
    scale: f64,
}

impl Dispatch<zwlr_output_manager_v1::ZwlrOutputManagerV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwlr_output_manager_v1::ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => state.heads.push(HeadInfo {
                head,
                name: String::new(),
                modes: Vec::new(),
                position: (0, 0),
                scale: 0.0,
            }),
            zwlr_output_manager_v1::Event::Done { serial } => state.heads_done = Some(serial),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Windows, zwlr_output_manager_v1::ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (zwlr_output_head_v1::ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<wl_touch::WlTouch, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_touch::Event;
        state.touch.push(match event {
            Event::Down { id, x, y, .. } => format!("down {id} {x} {y}"),
            Event::Motion { id, x, y, .. } => format!("motion {id} {x} {y}"),
            Event::Up { id, .. } => format!("up {id}"),
            Event::Cancel => "cancel".into(),
            _ => return,
        });
    }
}

delegate_noop!(Windows: ignore ZwpTabletManagerV2);
delegate_noop!(Windows: WpFifoManagerV1);
delegate_noop!(Windows: WpFifoV1);
delegate_noop!(Windows: WpCommitTimingManagerV1);
delegate_noop!(Windows: WpCommitTimerV1);
delegate_noop!(Windows: ignore ZwpTabletV2);

impl Dispatch<ZwpTabletSeatV2, ()> for Windows {
    fn event(
        _: &mut Self,
        _: &ZwpTabletSeatV2,
        _: zwp_tablet_seat_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Windows, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
    ]);
}

impl Dispatch<ZwpTabletToolV2, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_tablet_tool_v2::Event;
        state.pen.push(match event {
            Event::ProximityIn { .. } => "in".into(),
            Event::ProximityOut => "out".into(),
            Event::Down { .. } => "down".into(),
            Event::Up => "up".into(),
            Event::Motion { x, y } => format!("motion {x} {y}"),
            Event::Pressure { pressure } => format!("pressure {pressure}"),
            Event::Button { button, .. } => format!("button {button:#x}"),
            _ => return,
        });
    }
}

impl Dispatch<zwlr_output_head_v1::ZwlrOutputHeadV1, ()> for Windows {
    fn event(
        state: &mut Self,
        head: &zwlr_output_head_v1::ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        let Some(info) = state.heads.iter_mut().find(|h| &h.head == head) else {
            return;
        };
        match event {
            Event::Name { name } => info.name = name,
            Event::Mode { mode } => info.modes.push((mode, 0, 0, 0)),
            Event::Position { x, y } => info.position = (x, y),
            Event::Scale { scale } => info.scale = scale,
            Event::Finished => state.heads.retain(|h| &h.head != head),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Windows, zwlr_output_head_v1::ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (zwlr_output_mode_v1::ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<zwlr_output_mode_v1::ZwlrOutputModeV1, ()> for Windows {
    fn event(
        state: &mut Self,
        mode: &zwlr_output_mode_v1::ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let modes = state.heads.iter_mut().flat_map(|h| h.modes.iter_mut());
        let Some(m) = modes.into_iter().find(|m| &m.0 == mode) else {
            return;
        };
        match event {
            zwlr_output_mode_v1::Event::Size { width, height } => (m.1, m.2) = (width, height),
            zwlr_output_mode_v1::Event::Refresh { refresh } => m.3 = refresh,
            _ => {}
        }
    }
}

impl Dispatch<zwlr_output_configuration_v1::ZwlrOutputConfigurationV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwlr_output_configuration_v1::ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_configuration_v1::Event;
        state.configured = match event {
            Event::Succeeded => Some("succeeded"),
            Event::Failed => Some("failed"),
            Event::Cancelled => Some("cancelled"),
            _ => None,
        };
    }
}

impl Dispatch<zwlr_output_power_v1::ZwlrOutputPowerV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwlr_output_power_v1::ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_power_v1::{Event, Mode};
        state.powered = Some(match event {
            Event::Mode { mode } => Some(mode == wayland_client::WEnum::Value(Mode::On)),
            _ => None,
        });
    }
}

impl Dispatch<ZwpLockedPointerV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.holding = matches!(event, zwp_locked_pointer_v1::Event::Locked);
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            state.relative.push((dx, dy));
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.listed.push(Listed {
                handle: toplevel,
                app_id: String::new(),
                title: String::new(),
                states: Vec::new(),
                outputs: Vec::new(),
                parent: None,
                done: false,
            });
        }
    }

    wayland_client::event_created_child!(Windows, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Windows {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let i = state.listed.iter().position(|l| &l.handle == handle);
        let i = i.unwrap();
        let listed = &mut state.listed[i];
        match event {
            Event::AppId { app_id } => listed.app_id = app_id,
            Event::Title { title } => listed.title = title,
            Event::State { state } => {
                listed.states = state.chunks(4).map(|c| c[0]).collect();
            }
            Event::OutputEnter { output } => listed.outputs.push(output),
            Event::OutputLeave { output } => listed.outputs.retain(|o| o != &output),
            Event::Parent { parent } => listed.parent = parent,
            Event::Done => listed.done = true,
            Event::Closed => {
                state.listed.remove(i);
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
        event: zwp_primary_selection_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
            state.offer = id;
        }
    }

    wayland_client::event_created_child!(Windows, zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE =>
            (zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<ext_data_control_device_v1::ExtDataControlDeviceV1, ()> for Windows {
    fn event(
        _: &mut Self,
        _: &ext_data_control_device_v1::ExtDataControlDeviceV1,
        _: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Windows, ext_data_control_device_v1::ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE =>
            (ext_data_control_offer_v1::ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ext_data_control_source_v1::ExtDataControlSourceV1, ()> for Windows {
    fn event(
        _: &mut Self,
        _: &ext_data_control_source_v1::ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_source_v1::Event::Send { fd, .. } = event {
            File::from(fd).write_all(b"pasted").unwrap();
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.idle = matches!(event, ext_idle_notification_v1::Event::Idled);
    }
}

impl Dispatch<wl_callback::WlCallback, wl_surface::WlSurface> for Windows {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        state.frames += 1;
        surface.frame(qh, surface.clone());
        surface.commit();
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => state.locked = true,
            _ => state.lock_refused = true,
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, wl_surface::WlSurface>
    for Windows
{
    fn event(
        state: &mut Self,
        lock: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock.ack_configure(serial);
            state.fill(surface, width as i32, height as i32, qh);
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, wl_surface::WlSurface> for Windows {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            layer.ack_configure(serial);
            state.fill(surface, width as i32, height as i32, qh);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Windows {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, usize> for Windows {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        index: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event
            && state.list[*index].open
        {
            xdg.ack_configure(serial);
            state.draw(*index, qh);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, usize> for Windows {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                state.list[*index].size = (width, height);
                let tiled = xdg_toplevel::State::TiledLeft as u32;
                let mut states = states
                    .chunks(4)
                    .map(|c| u32::from_ne_bytes(c.try_into().unwrap()));
                state.list[*index].tiled = states.any(|s| s == tiled);
            }
            xdg_toplevel::Event::Close => state.list[*index].close(),
            _ => {}
        }
    }
}

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, usize> for Windows {
    fn event(
        state: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            let own =
                mode == wayland_client::WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ClientSide);
            state.list[*index].titlebar = Some(own);
        }
    }
}

delegate_noop!(Windows: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(Windows: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(Windows: ignore wl_region::WlRegion);
delegate_noop!(Windows: ignore xdg_activation_v1::XdgActivationV1);
delegate_noop!(Windows: ignore ShortcutsManager);
delegate_noop!(Windows: ignore ZwpPointerConstraintsV1);
delegate_noop!(Windows: ignore ZwpConfinedPointerV1);
delegate_noop!(Windows: ignore ZwpRelativePointerManagerV1);
delegate_noop!(Windows: ignore zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1);
delegate_noop!(Windows: ignore zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1);
delegate_noop!(Windows: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(Windows: ignore ZwpTextInputManagerV3);
delegate_noop!(Windows: ignore xdg_positioner::XdgPositioner);
delegate_noop!(Windows: ignore zxdg_exporter_v2::ZxdgExporterV2);
delegate_noop!(Windows: ignore wp_presentation::WpPresentation);

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented { .. } => state.presented.push(true),
            wp_presentation_feedback::Event::Discarded => state.presented.push(false),
            _ => {}
        }
    }
}
delegate_noop!(Windows: ignore zxdg_importer_v2::ZxdgImporterV2);
delegate_noop!(Windows: ignore zxdg_imported_v2::ZxdgImportedV2);

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &zxdg_exported_v2::ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            state.exported = Some(handle);
        }
    }
}
// A window that never draws (see `windows_never_shown_do_not_close`).
delegate_noop!(Windows: ignore xdg_toplevel::XdgToplevel);

/// A menu.
impl Dispatch<xdg_popup::XdgPopup, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_popup::Event::Configure { x, y, .. } => state.menu_at = Some((x, y)),
            xdg_popup::Event::PopupDone => state.menu_done = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Windows {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
        }
    }
}
delegate_noop!(Windows: ignore ZwpInputMethodManagerV2);

/// Like an editor with a text field: it wants text when it gets the keyboard.
impl Dispatch<ZwpTextInputV3, ()> for Windows {
    fn event(
        state: &mut Self,
        text: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                text.enable();
                text.set_cursor_rectangle(10, 10, 2, 20);
                text.commit();
            }
            zwp_text_input_v3::Event::CommitString { text: Some(t) } => state.typed.push(t),
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => state.ime_active = true,
            zwp_input_method_v2::Event::Deactivate => state.ime_active = false,
            zwp_input_method_v2::Event::Done => state.ime_done += 1,
            _ => {}
        }
    }
}

impl Dispatch<ZwpInputMethodKeyboardGrabV2, ()> for Windows {
    fn event(
        state: &mut Self,
        _: &ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Key { key, .. } => state.ime_keys.push(key),
            zwp_input_method_keyboard_grab_v2::Event::Keymap { fd, size, .. } => {
                state.ime_keymap = Some((fd, size));
            }
            _ => {}
        }
    }
}
delegate_noop!(Windows: ignore ZwpVirtualKeyboardV1);
delegate_noop!(Windows: ignore zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1);
delegate_noop!(Windows: ignore zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);
delegate_noop!(Windows: ignore wp_security_context_manager_v1::WpSecurityContextManagerV1);
delegate_noop!(Windows: ignore wp_security_context_v1::WpSecurityContextV1);
delegate_noop!(Windows: ignore ext_data_control_manager_v1::ExtDataControlManagerV1);
delegate_noop!(Windows: ignore ext_data_control_offer_v1::ExtDataControlOfferV1);
delegate_noop!(Windows: ignore zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(Windows: ignore zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1);
delegate_noop!(Windows: ignore ext_idle_notifier_v1::ExtIdleNotifierV1);
delegate_noop!(Windows: ignore zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(Windows: ignore zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
delegate_noop!(Windows: ignore ext_session_lock_manager_v1::ExtSessionLockManagerV1);
delegate_noop!(Windows: ignore wl_output::WlOutput);
delegate_noop!(Windows: ignore wl_seat::WlSeat);
delegate_noop!(Windows: ignore wl_compositor::WlCompositor);
/// Which surfaces are on a monitor, as told.
impl Dispatch<wl_surface::WlSurface, ()> for Windows {
    fn event(
        state: &mut Self,
        surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { .. } => state.shown.push(surface.clone()),
            wl_surface::Event::Leave { .. } => state.shown.retain(|s| s != surface),
            _ => {}
        }
    }
}
delegate_noop!(Windows: ignore wl_shm::WlShm);
delegate_noop!(Windows: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Windows: ignore wl_buffer::WlBuffer);

#[test]
fn two_new_windows_fill_the_screen_side_by_side() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    assert_eq!((one[2], one[3]), HALF, "{one:?}");
    assert_eq!((two[2], two[3]), HALF, "{two:?}");
    // Docked to the right of the first one, a gap apart.
    assert_eq!((two[0], two[1]), (one[0] + HALF.0 + 16, one[1]));
    // The program drew them in the sizes it was asked for.
    assert_eq!(client.windows.list[1].size, (HALF.0 as i32, HALF.1 as i32));
    let focused = desk.eval("return desk.focused().app_id");
    assert_eq!(focused, [r#""two""#]);
}

#[test]
fn scripts_get_the_events_in_order() {
    let desk = Desk::start(
        r#"
        seen = {}
        for _, name in ipairs({ "window.open", "window.close", "window.focus", "window.title",
                                "cluster.dock" }) do
          desk.on(name, function(w) table.insert(seen, name .. ":" .. (w and w.app_id or "-")) end)
        end
        "#,
    );
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    client.close(1);
    let seen = desk.eval("return table.concat(seen, ' ')");
    let expected = "window.open:one window.focus:one window.open:two cluster.dock:two \
        window.focus:two window.close:two window.focus:one";
    assert_eq!(seen, [format!("\"{expected}\"")]);
}

#[test]
fn shells_learn_clusters_monitors_and_shortcuts() {
    let desk = Desk::start_with(
        2,
        r#"desk.bind("Mod+G", desk.spawn("foot"))
           focused = {}
           desk.on("output.focus", function()
             for _, o in ipairs(desk.outputs()) do
               if o.focused then table.insert(focused, o.name) end
             end
           end)
           function shortcut(keys)
             for _, b in ipairs(desk.binds()) do
               if b.keys == keys then return b.action, b.arg end
             end
           end"#,
    );
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    // Docked windows share their cluster, pulled apart they do not.
    let clusters = "return find('one').cluster, find('two').cluster";
    let together = desk.numbers(clusters);
    assert_eq!(together[0], together[1]);
    assert_eq!(desk.eval("return find('one').output"), [r#""headless""#]);
    desk.input("move 1000 0");
    desk.input("move -100 0");
    let seen = desk.eval("return table.concat(focused, ' ')");
    assert_eq!(seen, [r#""headless-2 headless""#]);
    desk.eval("desk.focus_output('headless-2')");
    client.open("three", "Three");
    assert_eq!(
        desk.eval("return find('three').output"),
        [r#""headless-2""#]
    );
    assert_ne!(desk.numbers("return find('three').cluster"), [together[0]]);
    // The shortcuts in effect, with Mod as the key it stands for.
    let resize = desk.eval("return shortcut('Super+Shift+Left')");
    assert_eq!(resize, [r#""resize""#, r#""left""#]);
    let spawn = desk.eval("return shortcut('Super+g')");
    assert_eq!(spawn, [r#""spawn""#, r#""foot""#]);
}

#[test]
fn scripts_setting_off_more_and_more_events_do_not_freeze_the_desk() {
    // Each layout change switches the layout twice more: twice as many events in each round.
    let desk = Desk::start(
        r#"
        desk.input { keyboard = { xkb = { layout = "us,de" } } }
        calls = 0
        desk.on("keyboard.layout", function()
          calls = calls + 1
          desk.set_keyboard_layout(2)
          desk.set_keyboard_layout(1)
        end)
        "#,
    );
    desk.eval("desk.set_keyboard_layout(2)");
    let calls: u32 = desk.eval("return calls")[0].parse().unwrap();
    assert!((100..3000).contains(&calls), "{calls}");
}

#[test]
fn windows_never_shown_do_not_close() {
    let desk = Desk::start(
        r#"
        seen = {}
        for _, name in ipairs({ "window.open", "window.close" }) do
          desk.on(name, function(w) table.insert(seen, name .. ":" .. w.app_id) end)
        end
        "#,
    );
    let mut client = Client::connect(&desk);
    let qh = client.queue.handle();
    let w = &client.windows;
    let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = (w.wm_base.as_ref().unwrap()).get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id("ghost".into());
    surface.commit();
    client.sync();
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    client.open("one", "One");
    let seen = desk.eval("return table.concat(seen, ' ')");
    assert_eq!(seen, [r#""window.open:one""#]);
}

#[test]
fn fullscreen_covers_the_screen_and_gives_the_place_back() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let before = desk.rect("one");
    desk.eval("desk.run(desk.fullscreen)");
    client.sync();
    assert_eq!(desk.rect("one")[2..], [1920, 1080]);
    assert_eq!(client.windows.list[0].size, (1920, 1080));
    let flag = desk.eval("return find('one').fullscreen");
    assert_eq!(flag, ["true"]);
    desk.eval("desk.run(desk.fullscreen)");
    client.sync();
    assert_eq!(desk.rect("one"), before);
    assert_eq!(client.windows.list[0].size, (HALF.0 as i32, HALF.1 as i32));
}

#[test]
fn windows_are_laid_out_beside_a_bar() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    let (bar, layer) = client.open_bar(KeyboardInteractivity::None);
    layer.set_exclusive_zone(40);
    bar.commit();
    client.sync();
    client.open("one", "One");
    // Where the window is on the screen.
    let on_screen = || {
        let view = desk.numbers("local v = desk.outputs()[1].view return v.x, v.y");
        let rect = desk.rect("one");
        [rect[0] - view[0], rect[1] - view[1]]
    };
    let height: i64 = 1080 - 40 - 32;
    assert_eq!(desk.rect("one")[2..], [HALF.0, height]);
    assert_eq!(on_screen(), [16, 56]);
    // Fullscreen covers the bar, and comes back to the free part.
    desk.eval("desk.run(desk.fullscreen)");
    client.sync();
    assert_eq!(desk.rect("one")[2..], [1920, 1080]);
    assert_eq!(on_screen(), [0, 0]);
    desk.eval("desk.run(desk.fullscreen)");
    client.sync();
    assert_eq!(on_screen(), [16, 56]);
    // The bar goes and comes back: what was in the corner stays in the corner.
    layer.destroy();
    client.sync();
    assert_eq!(on_screen(), [16, 16]);
    let (bar, layer) = client.open_bar(KeyboardInteractivity::None);
    layer.set_exclusive_zone(40);
    bar.commit();
    client.sync();
    assert_eq!(on_screen(), [16, 56]);
    desk.eval("desk.run(desk.align)");
    assert_eq!(on_screen(), [16, 56]);
}

/// Keys W, A, S, D and Escape (linux/input-event-codes.h).
const KEY_W: u32 = 17;
const KEY_A: u32 = 30;
const KEY_S: u32 = 31;
const KEY_D: u32 = 32;
const KEY_ESC: u32 = 1;

const ASKING: &str = "desk.animation { duration_ms = 0 } desk.layout { ask_placement = true }";

#[test]
fn a_new_window_asks_on_which_side_it_goes() {
    let desk = Desk::start(ASKING);
    let mut client = Client::connect(&desk);
    // The first one has nothing to go next to.
    client.open("one", "One");
    let one = desk.rect("one");
    // The second waits unseen until a side is chosen: A puts it left of one, as high as it.
    client.open("two", "Two");
    assert_eq!(desk.eval("return find('two') == nil"), ["true"]);
    press(&desk, KEY_A);
    client.sync();
    let two = desk.rect("two");
    assert_eq!(two, [one[0] - 16 - two[2], one[1], two[2], one[3]]);
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""two""#]);
    // Escape: where it would go without asking (right of the active window, two, but one is
    // there: below two).
    client.open("three", "Three");
    press(&desk, KEY_ESC);
    client.sync();
    let three = desk.rect("three");
    assert_eq!([three[0], three[1]], [two[0], two[1] + two[3] + 16]);
    // W above three, where two is: two (the column of three) moves up, one beside it stays.
    client.open("four", "Four");
    press(&desk, KEY_W);
    client.sync();
    let four = desk.rect("four");
    assert_eq!([four[0], four[1] + four[3] + 16], [three[0], three[1]]);
    assert_eq!(desk.rect("two")[1], four[1] - 16 - two[3]);
    assert_eq!(desk.rect("one"), one);
    // All docked together.
    let cluster = "return find('one').cluster == find('four').cluster";
    assert_eq!(desk.eval(cluster), ["true"]);
}

#[test]
fn a_chosen_side_pushes_the_windows_beyond_it_on() {
    let desk = Desk::start(ASKING);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    press(&desk, KEY_D);
    client.sync();
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    assert_eq!(two[0], one[0] + one[2] + 16);
    // Right of one again: two moves on by the new window and a gap.
    desk.eval("desk.window_focus(find('one').id)");
    client.open("three", "Three");
    press(&desk, KEY_D);
    client.sync();
    let three = desk.rect("three");
    assert_eq!(three[0], one[0] + one[2] + 16);
    assert_eq!(desk.rect("two")[0], two[0] + three[2] + 16);
    // S below one: free, nothing moves.
    client.open("four", "Four");
    press(&desk, KEY_S);
    client.sync();
    assert_eq!(desk.rect("four")[1], one[1] + one[3] + 16);
    assert_eq!(desk.rect("three")[0], one[0] + one[2] + 16);
}

#[test]
fn windows_with_a_fixed_size_and_dialogs_do_not_ask() {
    let desk = Desk::start(ASKING);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // Like Steam's splash screen while it loads.
    client.windows.fixed_next = true;
    client.open("splash", "Splash");
    assert_eq!(desk.eval("return find('splash') ~= nil"), ["true"]);
    client.open_with("dialog", "Dialog", Some(0));
    assert_eq!(desk.eval("return find('dialog') ~= nil"), ["true"]);
    // Keys go on as usual: nothing waits.
    desk.eval("desk.window_focus(find('one').id)");
    press(&desk, KEY_A);
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
}

#[test]
fn a_click_on_an_arrow_chooses_that_side() {
    let desk = Desk::start(ASKING);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let one = desk.rect("one");
    client.open("two", "Two");
    // To the screen's top left corner, then onto the arrow at the middle of one's left side (kept
    // 12 px plus half its size from the screen's edge): left of one, not right as without asking.
    let view =
        desk.numbers("local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y)");
    let (x, y) = ((one[0] - view[0]).max(44), one[1] + one[3] / 2 - view[1]);
    desk.input(&format!(
        "move -10000 -10000; move {x} {y}; button left down; button left up"
    ));
    client.sync();
    let two = desk.rect("two");
    assert_eq!(two[0] + two[2] + 16, one[0]);
    // A click away from the arrows: where it would go without asking (right of two is one, so
    // below two).
    client.open("three", "Three");
    desk.input("move -10000 -10000; move 300 200; button left down; button left up");
    client.sync();
    assert_eq!(desk.rect("three")[..2], [two[0], two[1] + two[3] + 16]);
}

#[test]
fn a_window_that_asks_goes_on_if_the_one_beside_it_closes() {
    let desk = Desk::start(&format!(
        "{ASKING} desk.bind('A', function() pressed = true end)"
    ));
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    client.open("three", "Three");
    // Both wait; one closes: nothing left to go next to, two takes its usual place and three asks
    // beside it.
    client.close(0);
    assert_eq!(
        desk.eval("return find('two') ~= nil, find('three') == nil"),
        ["true", "true"]
    );
    press(&desk, KEY_A);
    client.sync();
    let (two, three) = (desk.rect("two"), desk.rect("three"));
    assert_eq!(three[0] + three[2] + 16, two[0]);
    // A window that asks and closes takes the menu along: the keys work as before.
    client.open("four", "Four");
    client.close(3);
    press(&desk, KEY_A);
    assert_eq!(desk.eval("return pressed == true"), ["true"]);
}

#[test]
fn new_windows_open_behind_a_fullscreen_window() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut game = Client::connect(&desk);
    game.open("game", "Game");
    let before = desk.rect("game");
    desk.eval("desk.run(desk.fullscreen)");
    game.sync();
    // Another program opens a window: the game stays fullscreen with the keyboard, the new one
    // waits behind it and wants attention.
    let mut chat = Client::connect(&desk);
    chat.open("chat", "Chat");
    game.sync();
    assert_eq!(desk.eval("return find('game').fullscreen"), ["true"]);
    assert!(game.has_keyboard(0));
    assert_eq!(desk.eval("return find('chat').urgent"), ["true"]);
    // A dialog of the game itself comes in front, fullscreen stays.
    game.open_with("save", "Save?", Some(0));
    assert!(game.has_keyboard(1));
    assert_eq!(desk.eval("return find('game').fullscreen"), ["true"]);
    // Fullscreen ends: the new window is docked next to the game's place.
    game.close(1);
    desk.eval("desk.window_focus(find('game').id) desk.run(desk.fullscreen)");
    game.sync();
    chat.sync();
    assert_eq!(desk.rect("game"), before);
    let chat = desk.rect("chat");
    assert_eq!(chat[0], before[0] + before[2] + 16);
}

#[test]
fn a_program_going_fullscreen_closes_the_template_menu() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let before = desk.rect("one");
    desk.input(&format!(
        "key {MOD} down; key 19 down; key 19 up; key {MOD} up"
    ));
    client.fullscreen(0, true);
    client.sync();
    // A digit now goes to the program, not to a menu left open behind the fullscreen window.
    desk.input("key 3 down; key 3 up");
    client.fullscreen(0, false);
    client.sync();
    assert_eq!(desk.rect("one"), before);
    assert_eq!(client.windows.keys.last(), Some(&3));
}

#[test]
fn a_template_slot_comes_back_when_its_window_closes_before_showing() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // Mod+R, 5: four quarters, three of them free.
    desk.input(&format!(
        "key {MOD} down; key 19 down; key 19 up; key {MOD} up; key 6 down; key 6 up"
    ));
    client.sync();
    // A program closes its window before it showed it.
    client.windows.unshown_next = true;
    client.open("gone", "Gone");
    let gone = &client.windows.list[1];
    gone.decoration.destroy();
    gone.toplevel.destroy();
    gone.xdg.destroy();
    gone.surface.destroy();
    client.sync();
    for app_id in ["two", "three", "four"] {
        client.open(app_id, app_id);
        client.sync();
    }
    let quarter = desk.rect("one")[2..].to_vec();
    for app_id in ["two", "three", "four"] {
        assert_eq!(desk.rect(app_id)[2..], quarter, "{app_id}");
    }
}

#[test]
fn moving_a_window_takes_its_cluster_along_and_stays_in_the_canvas() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    let moved =
        desk.eval("local w = find('one') return desk.window_move(w.id, w.x + 300, w.y + 200)");
    assert_eq!(moved, ["true"]);
    assert_eq!(desk.rect("one")[..2], [one[0] + 300, one[1] + 200]);
    assert_eq!(desk.rect("two")[..2], [two[0] + 300, two[1] + 200]);
    // Far away: the cluster stops at the canvas' corner (60000 × 36000).
    desk.eval("desk.window_move(find('one').id, 200000, 200000)");
    let two = desk.rect("two");
    assert_eq!((two[0] + two[2], two[1] + two[3]), (60000, 36000));
    // A window that is not there.
    assert_eq!(desk.eval("return desk.window_move(999, 0, 0)"), ["false"]);
}

#[test]
fn closing_by_number_asks_the_program() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let closed = desk.eval("return desk.window_close(find('one').id)");
    assert_eq!(closed, ["true"]);
    client.sync();
    assert!(!client.is_open(0));
    assert_eq!(desk.numbers("return #desk.windows()"), [0]);
}

#[test]
fn shortcuts_work_with_a_non_latin_layout() {
    let desk = Desk::start("desk.input { keyboard = { xkb = { layout = 'us,ru' } } }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // Russian: the Q key gives "й", Mod+Q closes all the same.
    assert_eq!(desk.eval("return desk.set_keyboard_layout(2)"), ["true"]);
    desk.input(&format!(
        "key {MOD} down; key 16 down; key 16 up; key {MOD} up"
    ));
    client.sync();
    assert!(!client.is_open(0));
}

#[test]
fn a_shortcut_key_does_not_reach_the_program_at_all() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    desk.input(&format!(
        "key {MOD} down; key 105 down; key 105 up; key {MOD} up; key 30 down; key 30 up"
    ));
    client.sync();
    // Mod itself and the next key, but neither press nor release of Left.
    assert_eq!(client.windows.keys, [MOD, MOD, 30, 30]);
}

#[test]
fn a_window_hidden_by_its_program_is_gone_until_it_shows_again() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let listed =
        "local s = '' for _, w in ipairs(desk.windows()) do s = s .. w.app_id .. ' ' end return s";
    // Two hides (to the tray, say): gone, the keyboard goes to its neighbor.
    let two = client.windows.list[1].surface.clone();
    two.attach(None, 0, 0);
    two.commit();
    client.sync();
    assert_eq!(desk.eval(listed), [r#""one ""#]);
    assert!(client.has_keyboard(0));
    // Shown again (it starts over, so it says its name again): placed like a new window and
    // active.
    client.windows.list[1].toplevel.set_app_id("two".into());
    two.commit();
    client.sync();
    client.sync();
    assert_eq!(desk.eval(listed), [r#""one two ""#]);
    assert!(client.has_keyboard(1));
    // Both hide: the keyboard is with none of them.
    for i in [1, 0] {
        client.windows.list[i].surface.attach(None, 0, 0);
        client.windows.list[i].surface.commit();
        client.sync();
    }
    assert_eq!(desk.eval(listed), [r#""""#]);
    assert!(!client.has_keyboard(0) && !client.has_keyboard(1));
}

#[test]
fn a_window_hidden_while_dragged_stays_gone() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let listed =
        "local s = '' for _, w in ipairs(desk.windows()) do s = s .. w.app_id .. ' ' end return s";
    let hide = |client: &mut Client, i: usize| {
        // Done with what came before (a program does not draw on old sizes once hidden).
        client.sync();
        client.windows.list[i].surface.attach(None, 0, 0);
        client.windows.list[i].surface.commit();
        client.sync();
    };
    // The cluster is dragged (Mod + left button on one), two hides on the way.
    desk.input(&format!(
        "move -300 0; key {MOD} down; button left down; move 50 0"
    ));
    hide(&mut client, 1);
    desk.input(&format!("move 50 0; button left up; key {MOD} up"));
    client.sync();
    assert_eq!(desk.eval(listed), [r#""one ""#]);
}

#[test]
fn nonsense_test_input_is_refused() {
    let desk = Desk::start("");
    for input in [
        "move NaN 0",
        "move inf 0",
        "key 4294967295 down",
        "plug headless",
    ] {
        let (ok, _, err) = desk.msg(&["input", input]);
        assert!(!ok, "{input}: {err}");
    }
    assert_eq!(desk.numbers("return #desk.outputs()"), [1]);
    desk.input("move 10 0");
}

#[test]
fn quitting_by_key_asks_for_enter() {
    let mut desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let quit =
        format!("key {MOD} down; key 42 down; key 18 down; key 18 up; key 42 up; key {MOD} up");
    // Another key stays (and does not reach the program), so does Mod+Shift+E again.
    desk.input(&format!("{quit}; key 30 down; key 30 up; {quit}; {quit}"));
    client.sync();
    assert_eq!(client.windows.keys, [MOD, 42, 42, MOD].repeat(3));
    assert_eq!(desk.numbers("return 1"), [1]);
    // Asked again, Enter quits.
    desk.input(&format!("{quit}; key 28 down; key 28 up"));
    let ended = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        desk.child.try_wait().unwrap().is_some()
    });
    assert!(ended);
}

#[test]
fn a_script_stuck_in_a_loop_is_stopped() {
    let desk = Desk::start("");
    let (ok, _, err) = desk.msg(&["eval", "while true do end"]);
    assert!(!ok);
    assert!(err.contains("took longer than 100 ms"), "{err}");
    // And everything goes on.
    assert_eq!(desk.numbers("return 1 + 1"), [2]);
}

#[test]
fn settings_cannot_change_after_the_config_was_read() {
    let desk = Desk::start("");
    for code in [
        "desk.bind('Mod+X', desk.center)",
        "desk.unbind('Mod+Q')",
        "desk.spawn_at_startup('kitty')",
        "desk.layout { gaps = 0 }",
    ] {
        let (ok, _, err) = desk.msg(&["eval", code]);
        assert!(!ok, "{code}");
        assert!(
            err.contains("only works while the config file is read"),
            "{err}"
        );
    }
    // And everything goes on.
    assert_eq!(desk.numbers("return 1 + 1"), [2]);
}

#[test]
fn a_script_using_too_much_memory_is_stopped() {
    let desk = Desk::start("");
    let (ok, _, err) = desk.msg(&["eval", "return #string.rep('x', 1 << 30)"]);
    assert!(!ok);
    assert!(err.contains("memory"), "{err}");
    // The memory is free again.
    assert_eq!(desk.numbers("return #string.rep('x', 1 << 20)"), [1 << 20]);
}

#[test]
fn the_event_stream_starts_with_the_state() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let events = desk.watch();
    let state = events.next();
    assert!(
        state.starts_with(r#"{"event":"state","windows":[{"id":"#),
        "{state}"
    );
    assert!(state.contains(r#""app_id":"one","title":"One""#), "{state}");
    let overview = events.next();
    assert_eq!(
        overview,
        r#"{"event":"view.overview","windows":[],"on":false}"#
    );
    client.open("two", "Two");
    let open = events.next();
    assert!(
        open.starts_with(r#"{"event":"window.open","windows":[{"id":"#),
        "{open}"
    );
    assert!(open.contains(r#""app_id":"two""#), "{open}");
}

#[test]
fn window_rules_set_the_size_fullscreen_or_a_free_place() {
    let desk = Desk::start(
        r#"
        desk.window_rule { match = { app_id = "^wide$" }, width = "full" }
        desk.window_rule { match = { app_id = "^tool$" }, dock = false }
        desk.window_rule { match = { app_id = "^video$" }, open_fullscreen = true }
        "#,
    );
    let mut client = Client::connect(&desk);
    client.open("wide", "Wide");
    let wide = desk.rect("wide");
    assert_eq!((wide[2], wide[3]), (1920 - 2 * 16, HALF.1));
    // The screen's corner, a gap away from the first window.
    let (left, top) = (wide[0] - 16, wide[1] - 16);
    // Free in the middle of the screen, in its own size (the test program's 640 × 480).
    client.open("tool", "Tool");
    assert_eq!(desk.rect("tool"), [left + 640, top + 300, 640, 480]);
    // It docks next to the active window first (the view follows), then covers the screen.
    client.open("video", "Video");
    assert_eq!(desk.rect("video")[2..], [1920, 1080]);
    assert_eq!(desk.eval("return find('video').fullscreen"), ["true"]);
}

#[test]
fn a_program_can_ask_for_fullscreen_and_leave_it() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let before = desk.rect("one");
    client.fullscreen(0, true);
    assert_eq!(desk.rect("one")[2..], [1920, 1080]);
    assert_eq!(client.windows.list[0].size, (1920, 1080));
    client.fullscreen(0, false);
    assert_eq!(desk.rect("one"), before);
    // Asked before its first frame (some video players): it opens fullscreen.
    client.windows.fullscreen_first = true;
    client.open("two", "Two");
    assert_eq!(desk.rect("two")[2..], [1920, 1080]);
    assert_eq!(desk.eval("return find('two').fullscreen"), ["true"]);
    client.fullscreen(1, false);
    assert_eq!(desk.rect("two")[2..], [HALF.0, HALF.1]);
}

#[test]
fn dialogs_open_in_the_middle_and_do_not_dock() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("main", "Main");
    client.open_with("dialog", "Save as", Some(0));
    let (main, dialog) = (desk.rect("main"), desk.rect("dialog"));
    assert_eq!(dialog, [main[0] - 16 + 640, main[1] - 16 + 300, 640, 480]);
    // Not part of the main window's cluster: it stays when that moves.
    desk.eval("local w = find('main') desk.window_move(w.id, w.x + 500, w.y)");
    assert_eq!(desk.rect("dialog"), dialog);
}

#[test]
fn dialogs_of_other_programs_open_as_dialogs() {
    let desk = Desk::start("");
    let mut app = Client::connect(&desk);
    app.open("main", "Main");
    let qh = app.queue.handle();
    let exporter = app.windows.exporter.as_ref().unwrap();
    let _exported = exporter.export_toplevel(&app.windows.list[0].surface, &qh, ());
    app.sync();
    // A file dialog of a portal, a program of its own.
    let mut portal = Client::connect(&desk);
    portal.windows.foreign_parent = app.windows.exported.clone();
    portal.open("dialog", "Open file");
    let (main, dialog) = (desk.rect("main"), desk.rect("dialog"));
    assert_eq!(dialog, [main[0] - 16 + 640, main[1] - 16 + 300, 640, 480]);
}

#[test]
fn shells_can_ask_and_act_when_the_config_is_broken_at_startup() {
    let desk = Desk::start("error('broken')");
    // The default shortcuts, and acting works too.
    let binds = desk.numbers("return #desk.binds()");
    assert!(binds[0] > 10, "{binds:?}");
    desk.eval("desk.run(desk.overview)");
    assert!(desk.log().contains("Error in the config"));
}

#[test]
fn a_changed_config_is_read_while_running_and_a_broken_one_keeps_the_old() {
    let desk = Desk::start("version = 1");
    let config = "desk.layout { gaps = 40 } desk.on('config.error', function(m) error = m end)";
    desk.rewrite_config(config, 2);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    assert_eq!(desk.rect("one")[2..], [(1920 - 3 * 40) / 2, 1080 - 2 * 40]);
    // A mistake: the old settings (and Lua state) stay, and bars hear about it.
    let events = desk.watch();
    events.next();
    events.next();
    std::fs::write(desk.dir.join("init.lua"), "desk.layout { gaps = ").unwrap();
    let error = events.next();
    assert!(
        error.starts_with(r#"{"event":"config.error","windows":[],"message":""#),
        "{error}"
    );
    assert!(error.contains("unexpected symbol"), "{error}");
    let script = desk.eval("return error:match('unexpected symbol') ~= nil");
    assert_eq!(script, ["true"]);
    assert_eq!(desk.numbers("return version"), [2]);
    client.open("two", "Two");
    assert_eq!(desk.rect("two")[2..], [(1920 - 3 * 40) / 2, 1080 - 2 * 40]);
}

#[test]
fn with_a_scale_of_two_windows_get_half_the_size() {
    let desk = Desk::start(r#"desk.output { name = "headless", scale = 2 }"#);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // The screen counts as 960 × 540 then.
    let half = ((960 - 3 * 16) / 2, 540 - 2 * 16);
    assert_eq!(desk.rect("one")[2..], [half.0, half.1]);
    assert_eq!(client.windows.list[0].size, (half.0 as i32, half.1 as i32));
}

#[test]
fn windows_stay_below_others_when_their_size_or_place_changes() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.window_focus(find('one').id)");
    let order = || {
        desk.eval(
            "local o = {} for _, w in ipairs(desk.windows()) do o[#o + 1] = w.app_id end \
             return table.concat(o, ' ')",
        )
    };
    let before = order();
    // "two" moves aside, then both swap (new places and sizes).
    for action in [
        "desk.resize('right')",
        "desk.resize('left')",
        "desk.swap('right')",
    ] {
        desk.eval(&format!("desk.run({action})"));
        client.sync();
        assert_eq!(order(), before, "{action}");
    }
    // Both get smaller with the screen.
    desk.rewrite_config(
        r#"desk.animation { duration_ms = 0 } desk.output { name = "headless", scale = 2 }"#,
        1,
    );
    client.sync();
    assert_eq!(order(), before);
}

#[test]
fn windows_take_the_sizes_of_a_screen_that_changes() {
    let config = |scale: f64| {
        format!(
            "desk.animation {{ duration_ms = 0 }}\n\
             desk.output {{ name = \"headless\", scale = {scale} }}"
        )
    };
    let desk = Desk::start(&config(1.0));
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    // Where a window is on the screen, and its size.
    let on_screen = |app_id: &str| {
        let view = desk.numbers("local v = desk.outputs()[1].view return v.x, v.y");
        let r = desk.rect(app_id);
        [r[0] - view[0], r[1] - view[1], r[2], r[3]]
    };
    // The screen counts as 1536 × 864, then 960 × 540, then 1920 × 1080 again.
    for (version, scale, w, h) in [
        (1, 1.25, 1536, 864),
        (2, 2.0, 960, 540),
        (3, 1.0, 1920, 1080),
    ] {
        desk.rewrite_config(&config(scale), version);
        client.sync();
        let (half, full) = ((w - 3 * 16) / 2, h - 2 * 16);
        assert_eq!(on_screen("one"), [16, 16, half, full], "scale {scale}");
        assert_eq!(
            on_screen("two"),
            [32 + half, 16, half, full],
            "scale {scale}"
        );
    }
    // A bar takes its part.
    let (bar, layer) = client.open_bar(KeyboardInteractivity::None);
    layer.set_exclusive_zone(40);
    bar.commit();
    client.sync();
    client.sync();
    assert_eq!(on_screen("one"), [16, 56, HALF.0, 1080 - 40 - 32]);
    // Made full, a window covers all of the screen.
    desk.eval("desk.window_focus(find('one').id) desk.run(desk.resize('right'))");
    client.sync();
    assert_eq!(on_screen("one"), [16, 56, 1920 - 32, 1080 - 40 - 32]);
}

#[test]
fn a_fullscreen_window_goes_back_to_the_sizes_of_a_changed_screen() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.window_focus(find('one').id) desk.run(desk.fullscreen)");
    client.sync();
    let (bar, layer) = client.open_bar(KeyboardInteractivity::None);
    layer.set_exclusive_zone(40);
    bar.commit();
    client.sync();
    client.sync();
    assert_eq!(desk.rect("one")[2..], [1920, 1080]);
    desk.eval("desk.run(desk.fullscreen)");
    client.sync();
    let view = desk.numbers("local v = desk.outputs()[1].view return v.x, v.y");
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    let height = 1080 - 40 - 32;
    assert_eq!(one, [view[0] + 16, view[1] + 56, HALF.0, height]);
    assert_eq!(two, [view[0] + 32 + HALF.0, view[1] + 56, HALF.0, height]);
}

#[test]
fn a_dialog_keeps_its_size_and_stays_in_the_middle_of_a_changed_screen() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open_with("dialog", "Dialog", Some(0));
    let before = desk.rect("dialog");
    desk.rewrite_config(
        r#"desk.animation { duration_ms = 0 } desk.output { name = "headless", scale = 2 }"#,
        1,
    );
    client.sync();
    let dialog = desk.rect("dialog");
    assert_eq!(dialog[2..], before[2..]);
    let view = desk.numbers("local v = desk.outputs()[1].view return v.x, v.y");
    let middle = [
        dialog[0] + dialog[2] / 2 - view[0],
        dialog[1] + dialog[3] / 2 - view[1],
    ];
    // Distances count from the windows' corner, a gap from the screen's.
    let off = (middle[0] - 480).abs().max((middle[1] - 270).abs());
    assert!(off <= 16, "{middle:?}");
}

#[test]
fn a_window_that_cannot_get_smaller_does_not_grow_with_every_change() {
    let config = |scale: f64| {
        format!(
            "desk.animation {{ duration_ms = 0 }}\n\
             desk.output {{ name = \"headless\", scale = {scale} }}"
        )
    };
    let desk = Desk::start(&config(1.0));
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    for window in &client.windows.list {
        window.toplevel.set_min_size(800, 300);
        window.surface.commit();
    }
    client.sync();
    let sizes = || {
        [
            desk.rect("one")[2..].to_vec(),
            desk.rect("two")[2..].to_vec(),
        ]
    };
    let before = sizes();
    // Half of the smaller screens (1536 and 768 wide) is less than the 800 the windows need.
    for (version, scale) in [(1, 1.25), (2, 1.0), (3, 2.5), (4, 1.0)] {
        desk.rewrite_config(&config(scale), version);
        client.sync();
        assert_eq!(sizes(), before, "scale {scale}");
    }
}

#[test]
fn a_window_waiting_to_be_placed_takes_the_sizes_of_a_changed_screen() {
    let desk = Desk::start(ASKING);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // Asks where it goes while the scale changes.
    client.open("two", "Two");
    let scale = r#"desk.output { name = "headless", scale = 2 }"#;
    desk.rewrite_config(&format!("{ASKING} {scale}"), 1);
    client.sync();
    press(&desk, KEY_D);
    client.sync();
    let one = desk.rect("one");
    let (half, full) = ((960 - 3 * 16) / 2, 540 - 2 * 16);
    assert_eq!(one[2..], [half, full]);
    assert_eq!(desk.rect("two"), [one[0] + half + 16, one[1], half, full]);
}

#[test]
fn programs_leave_out_their_titlebar_unless_the_config_lets_them_draw_it() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let one = &client.windows.list[0];
    assert_eq!((one.titlebar, one.tiled), (Some(false), true));
    // Asking for its own titlebar does not change it.
    client.prefer_titlebar(0, true);
    assert_eq!(client.windows.list[0].titlebar, Some(false));

    let desk = Desk::start("desk.layout { titlebars = true }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let one = &client.windows.list[0];
    assert_eq!((one.titlebar, one.tiled), (Some(true), false));
    client.prefer_titlebar(0, false);
    assert_eq!(client.windows.list[0].titlebar, Some(false));
    client.prefer_titlebar(0, true);
    assert_eq!(client.windows.list[0].titlebar, Some(true));
}

#[test]
fn a_size_change_glides_instead_of_jumping() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // Mod+Shift+Up: the bottom edge moves up, the window gets half as high.
    desk.eval("desk.run(desk.resize('up'))");
    let mut heights = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(600);
    while Instant::now() < deadline {
        client.sync();
        heights.push(desk.rect("one")[3]);
        std::thread::sleep(Duration::from_millis(15));
    }
    let half = (1080 - 3 * 16) / 2;
    assert_eq!(heights.last(), Some(&half), "{heights:?}");
    // On the way: sizes in between, always getting smaller.
    let between = heights.iter().filter(|&&h| half < h && h < HALF.1).count();
    assert!(between >= 3, "{heights:?}");
    assert!(heights.windows(2).all(|w| w[0] >= w[1]), "{heights:?}");
    // The program drew the end size.
    assert_eq!(client.windows.list[0].size, (HALF.0 as i32, half as i32));
    // Moving it while it glides back: the glide ends at once, the move stays.
    let x = desk.rect("one")[0];
    desk.eval(
        "desk.run(desk.resize('down')) local w = find('one') desk.window_move(w.id, w.x + 300, w.y)",
    );
    std::thread::sleep(Duration::from_millis(600));
    client.sync();
    assert_eq!(desk.rect("one")[0], x + 300);
    assert_eq!(desk.rect("one")[3], HALF.1);
}

#[test]
fn a_window_shrinks_at_its_other_edge_to_keep_the_cluster_together() {
    let desk = Desk::start(r#"desk.window_rule { match = { app_id = "^low$" }, height = "half" }"#);
    let mut client = Client::connect(&desk);
    let settle = |client: &mut Client| {
        std::thread::sleep(Duration::from_millis(400));
        client.sync();
    };
    // one | two, then two half as high and "low" below it; two goes.
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.run(desk.resize('up'))");
    settle(&mut client);
    client.open("low", "Low");
    client.close(1);
    settle(&mut client);
    let (one, low) = (desk.rect("one"), desk.rect("low"));
    let half = (1080 - 3 * 16) / 2;
    assert_eq!((low[1], low[3]), (one[1] + half + 16, half));
    // Mod+Shift+Up on one: its bottom edge going up would leave low at a corner, so its top
    // edge comes down, and one ends up next to low.
    desk.eval("desk.window_focus(find('one').id) desk.run(desk.resize('up'))");
    settle(&mut client);
    assert_eq!(desk.rect("one"), [one[0], low[1], one[2], half]);
    assert_eq!(desk.rect("low"), low);
}

/// Two monitors: 1920×1080 (`headless`) and 1280×720 (`headless-2`), without animations.
const TWO: &str = r#"
desk.output { name = "headless-2", mode = "1280x720" }
desk.animation { duration_ms = 0 }
function view(i)
  local o = desk.outputs()[i]
  return math.floor(o.view.x), math.floor(o.view.y), o.view.zoom, o.focused
end
"#;

#[test]
fn aligning_shows_only_the_active_window_where_the_cluster_does_not_fit() {
    // Two windows as large as the screen side by side: too wide for it.
    let desk = Desk::start(
        r#"
        desk.animation { duration_ms = 0 }
        desk.window_rule { match = { app_id = "^big$" }, width = "full", height = "full" }
        "#,
    );
    let mut client = Client::connect(&desk);
    client.open("big", "One");
    client.open("big", "Two");
    let two = desk.numbers("local w = desk.focused() return w.x, w.y");
    desk.eval("desk.run(desk.pan('left'))");
    desk.eval("desk.run(desk.align)");
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y), v.zoom";
    // Not zoomed out to show both: the active window fills the screen, a gap from its edge.
    assert_eq!(desk.numbers(view), [two[0] - 16, two[1] - 16, 1]);
}

#[test]
fn holding_a_window_the_wheel_zooms_and_pressed_moves_the_view() {
    let desk = Desk::start("desk.animation { duration_ms = 0 } desk.snapping { view = false }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let one = desk.rect("one");
    let zoom = || {
        desk.eval("return desk.outputs()[1].view.zoom")[0]
            .parse::<f64>()
            .unwrap()
    };
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y)";
    // Grabbed (from the middle of the screen onto its left half), then scrolled: zoomed out
    // around the pointer, so the window stays under it and in its place on the canvas.
    desk.input(&format!(
        "move -400 0; key {MOD} down; button left down; scroll 0 2"
    ));
    let z = zoom();
    assert!(z < 0.9, "{z}");
    assert_eq!(desk.rect("one"), one);
    // The wheel pressed: the view moves, the window stays on the canvas.
    let before = desk.numbers(view);
    desk.input("button middle down; move 100 0; button middle up");
    assert_eq!(desk.rect("one"), one);
    let after = desk.numbers(view);
    assert!(
        (after[0] - (before[0] - (100.0 / z) as i64)).abs() <= 1,
        "{after:?}"
    );
    assert_eq!(after[1], before[1]);
    // The wheel let go: the window follows the pointer again.
    desk.input(&format!("move 100 0; button left up; key {MOD} up"));
    let moved = desk.rect("one")[0] - one[0];
    assert!((moved - (100.0 / z) as i64).abs() <= 1, "{moved}");
}

#[test]
fn programs_get_the_pointer_theme_and_size() {
    // Nothing set: a theme all the same (the desktop's or "default").
    let desk = Desk::start("");
    let file = desk.dir.join("cursor");
    let echo = format!("echo $XCURSOR_THEME $XCURSOR_SIZE > {}", file.display());
    desk.eval(&format!("desk.run(desk.spawn('{echo}'))"));
    let cursor = (0..100).find_map(|_| {
        std::thread::sleep(Duration::from_millis(20));
        std::fs::read_to_string(&file)
            .ok()
            .filter(|s| s.ends_with('\n'))
    });
    let cursor = cursor.unwrap();
    let (theme, size) = cursor.trim().split_once(' ').unwrap();
    assert!(!theme.is_empty() && size == "24", "{cursor:?}");
}

#[test]
fn a_window_opening_under_the_still_pointer_gets_it() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    // Where the first window opens (the left half), on empty canvas so far.
    desk.input("move -400 0");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let pointer = (0..50).find_map(|_| {
        std::thread::sleep(Duration::from_millis(20));
        client.sync();
        client.windows.pointer.clone()
    });
    assert!(pointer.is_some());
}

#[test]
fn mod_middle_drag_pans_also_over_a_window() {
    // Without snapping the view in after the drag, to see the exact way.
    let desk = Desk::start("desk.animation { duration_ms = 0 } desk.snapping { view = false }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let one = desk.rect("one");
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y)";
    let before = desk.numbers(view);
    // From the middle of the screen onto the window (its left half), then drag.
    desk.input(&format!(
        "move -400 0; key {MOD} down; button middle down; move 100 50; move 100 50; \
         button middle up; key {MOD} up"
    ));
    assert_eq!(desk.rect("one"), one, "the window stays on the canvas");
    assert_eq!(desk.numbers(view), [before[0] - 200, before[1] - 100]);
}

#[test]
fn mod_a_puts_the_cluster_a_gap_from_the_top_left_corner() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.run(desk.pan('right')) desk.run(desk.pan('down'))");
    desk.input(&format!(
        "key {MOD} down; key 30 down; key 30 up; key {MOD} up"
    ));
    let one = desk.rect("one");
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y), v.zoom";
    assert_eq!(
        desk.eval(view),
        [
            format!("{}", one[0] - 16),
            format!("{}", one[1] - 16),
            "1".into()
        ]
    );
}

#[test]
fn each_monitor_has_its_own_view_of_the_canvas() {
    let desk = Desk::start_with(2, TWO);
    let outputs = "local r = {} for _, o in ipairs(desk.outputs()) do
        table.insert(r, { o.name, o.x, o.y, o.width, o.height }) end return r";
    assert_eq!(
        desk.eval(outputs),
        [r#"[["headless",0,0,1920,1080],["headless-2",1920,0,1280,720]]"#]
    );
    // The views start side by side, the first one's in the middle of the canvas.
    let (x, y) = (30000 - 960, 18000 - 540);
    let first = [x.to_string(), y.to_string(), "1".into(), "true".into()];
    let second = [
        (x + 1920).to_string(),
        y.to_string(),
        "1".into(),
        "false".into(),
    ];
    assert_eq!(desk.eval("return view(1)"), first);
    assert_eq!(desk.eval("return view(2)"), second);
    // Keys act on the current monitor, the other view stays.
    desk.eval("desk.focus_output('headless-2') desk.run(desk.pan('right'))");
    let moved = (x + 1920 + 1280 / 4).to_string();
    assert_eq!(desk.eval("return view(1)")[..3], first[..3]);
    assert_eq!(desk.eval("return view(2)")[0], moved);
    desk.eval("desk.run(desk.zoom_out)");
    assert_eq!(desk.eval("return view(1)")[..3], first[..3]);
    assert_ne!(desk.eval("return view(2)")[2], "1");
    assert_eq!(desk.eval("return desk.focus_output('none')"), ["false"]);
}

#[test]
fn new_windows_open_on_the_current_monitor_in_its_sizes() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    let x = 30000 - 960;
    let y = 18000 - 540;
    client.open("one", "One");
    assert_eq!(desk.rect("one"), [x + 16, y + 16, HALF.0, HALF.1]);
    desk.eval("desk.focus_output('headless-2')");
    // Not docked to the active window, which is on the other monitor.
    client.open("two", "Two");
    let half = ((1280 - 3 * 16) / 2, 720 - 2 * 16);
    let left = x + 1920 + 16;
    assert_eq!(desk.rect("two"), [left, y + 16, half.0, half.1]);
    client.open("three", "Three");
    let right = left + half.0 + 16;
    assert_eq!(desk.rect("three"), [right, y + 16, half.0, half.1]);
    // Focusing a window on the other monitor goes there instead of moving the view.
    desk.eval("desk.window_focus(find('one').id)");
    assert_eq!(desk.eval("return view(1)")[3], "true");
    assert_eq!(desk.numbers("return (view(1))"), [x]);
    assert_eq!(desk.numbers("return (view(2))"), [x + 1920]);
    // Sizes change in steps of the window's monitor, wherever the pointer is.
    desk.eval("desk.focus_output('headless-2') desk.run(desk.resize('right'))");
    client.sync();
    assert_eq!(desk.rect("one"), [x + 16, y + 16, 1920 - 32, HALF.1]);
}

#[test]
fn fullscreen_covers_only_its_monitor() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    let (x, y) = (30000 - 960, 18000 - 540);
    client.open("one", "One");
    desk.eval("desk.focus_output('headless-2')");
    client.open("two", "Two");
    let before = desk.rect("two");
    // Also asked for while the pointer is on the other monitor.
    desk.eval("desk.focus_output('headless')");
    client.fullscreen(1, true);
    assert_eq!(desk.rect("two")[2..], [1280, 720]);
    // The other monitor goes on as before; moving around there does not end it.
    desk.eval("desk.run(desk.pan('down'))");
    assert_eq!(desk.numbers("local _, y = view(1) return y"), [y + 270]);
    assert_eq!(desk.eval("return find('two').fullscreen"), ["true"]);
    client.fullscreen(1, false);
    assert_eq!(desk.rect("two"), before);
    assert_eq!(desk.numbers("return (view(2))"), [x + 1920]);
}

/// Mod (Super) as the tests press it.
const MOD: u32 = 125;

#[test]
fn windows_are_dragged_dock_and_come_out_by_holding() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    // The pointer is in the middle of the screen, in the gap between the two. Dragging two
    // without holding still, both move: 300 up, 200 left.
    desk.input(&format!(
        "key {MOD} down; move 100 0; button left down; move -100 -150; move -100 -150; button left up"
    ));
    assert_eq!(
        desk.rect("one")[..2],
        [one[0] - 200, one[1] - 300],
        "the cluster moves"
    );
    // Held still first, only two comes out: far away, it docks nowhere.
    desk.input("button left down");
    std::thread::sleep(Duration::from_millis(400));
    desk.input("move 300 200; move 200 100; button left up");
    assert_eq!(desk.rect("one")[..2], [one[0] - 200, one[1] - 300]);
    assert_eq!(desk.rect("two")[..2], [two[0] + 300, two[1]]);
    // Slowly back to 10 px beside the old place: it snaps with the gap and docks.
    let events = desk.watch();
    events.next();
    events.next();
    desk.input("button left down; move -200 -100");
    for _ in 0..28 {
        desk.input("move -10 -7");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    desk.input("move -10 -1; button left up");
    desk.input(&format!("key {MOD} up"));
    assert_eq!(desk.rect("two")[..2], [two[0] - 200, two[1] - 300]);
    assert!(events.next().contains("cluster.dock"));
}

#[test]
fn the_border_between_two_windows_is_dragged_with_the_mouse() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    // Grabbed at the right edge of one (4 px left of the middle of the 16 px gap): pulled left,
    // two gets full width. Less than half the way goes back.
    let full = 2 * HALF.0 + 16;
    desk.input("move -6 0; button left down; move -100 0; move -100 0; button left up");
    client.sync();
    assert_eq!((desk.rect("one"), desk.rect("two")), (one.clone(), two));
    desk.input("move 200 0; button left down; move 100 0; move 600 0; button left up");
    client.sync();
    assert_eq!(desk.rect("one"), [one[0], one[1], full, one[3]]);
}

#[test]
fn keys_focus_the_next_window_and_alt_tab_goes_back() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let focused = || desk.eval("return desk.focused().app_id");
    // Mod+Left (105).
    desk.input(&format!(
        "key {MOD} down; key 105 down; key 105 up; key {MOD} up"
    ));
    assert_eq!(focused(), [r#""one""#]);
    // Alt (56) + Tab (15).
    desk.input("key 56 down; key 15 down; key 15 up; key 56 up");
    assert_eq!(focused(), [r#""two""#]);
    // Alt+Tab goes to one, but a click chooses two (on the right): Alt+Tab then goes to one.
    desk.input("key 56 down; key 15 down; key 15 up; move 300 0; button left down; button left up; key 56 up");
    assert_eq!(focused(), [r#""two""#]);
    desk.input("key 56 down; key 15 down; key 15 up; key 56 up");
    assert_eq!(focused(), [r#""one""#]);
}

#[test]
fn a_click_in_the_overview_chooses_the_window() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.run(desk.overview)");
    desk.input("move -200 0; button left down; button left up");
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
    assert_eq!(desk.numbers("return desk.outputs()[1].view.zoom"), [1]);
}

#[test]
fn a_click_with_mod_held_in_the_overview_chooses_the_window() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let one = desk.rect("one");
    // Mod stays held from Mod+Tab on; a little shake does not move the window.
    desk.input(&format!(
        "key {MOD} down; key 15 down; key 15 up; move -200 0; button left down; move 2 1; \
         button left up"
    ));
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
    assert_eq!(desk.numbers("return desk.outputs()[1].view.zoom"), [1]);
    assert_eq!(desk.rect("one"), one);
    // The overview is closed: Tab opens it again.
    desk.input("key 15 down; key 15 up");
    assert_eq!(
        desk.eval("return desk.outputs()[1].view.zoom < 1"),
        ["true"]
    );
    // Dragged, the window moves and the overview stays.
    desk.input(&format!(
        "button left down; move 40 0; button left up; key {MOD} up"
    ));
    assert_ne!(desk.rect("one"), one);
    assert_eq!(
        desk.eval("return desk.outputs()[1].view.zoom < 1"),
        ["true"]
    );
}

#[test]
fn leaving_the_overview_aligns_like_mod_a() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    // Two windows side by side, a third below: the cluster is higher than the screen.
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.window_focus(find('one').id)");
    client.open("three", "Three");
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y), v.zoom";
    // In the overview, Mod+Up chooses one; Mod+Tab leaves it.
    desk.input(&format!(
        "key {MOD} down; key 15 down; key 15 up; key 103 down; key 103 up; key 15 down; key 15 up; key {MOD} up"
    ));
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
    // As desk.align: 1:1, the row of one a gap below the screen's top edge.
    let one = desk.rect("one");
    assert_eq!(desk.numbers(view), [one[0] - 16, one[1] - 16, 1]);
}

#[test]
fn a_key_that_sets_the_view_ends_the_overview() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let view = "local v = desk.outputs()[1].view \
                return math.floor(v.x), math.floor(v.y), math.floor(v.zoom * 1000)";
    // Centered from the overview, a click on the window is just a click: the view stays.
    desk.eval("desk.run(desk.overview) desk.run(desk.center)");
    let centered = desk.numbers(view);
    desk.input("button left down; button left up");
    assert_eq!(desk.numbers(view), centered);
    // After Mod+A from the overview, Mod+Tab opens it again instead of leaving it.
    desk.eval("desk.run(desk.overview) desk.run(desk.align) desk.run(desk.overview)");
    assert_eq!(
        desk.eval("return desk.outputs()[1].view.zoom < 1"),
        ["true"]
    );
}

#[test]
fn leaving_the_overview_goes_to_the_active_window_even_if_none_was_chosen() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let view = "local v = desk.outputs()[1].view return math.floor(v.x), math.floor(v.y), v.zoom";
    let one = desk.rect("one");
    // Zoomed out and away from the windows, nothing chosen in the overview: to their cluster
    // at 1:1, as desk.align shows it.
    desk.eval("desk.run(desk.zoom_out) desk.run(desk.zoom_out) desk.run(desk.pan('down'))");
    desk.eval("desk.run(desk.overview) desk.run(desk.overview)");
    assert_eq!(desk.numbers(view), [one[0] - 16, one[1] - 16, 1]);
    // No active window: back to the view before.
    desk.eval("desk.run(desk.pan('down'))");
    desk.input("move 0 500; button left down; button left up");
    let before = desk.numbers(view);
    desk.eval("desk.run(desk.overview) desk.run(desk.overview)");
    assert_eq!(desk.numbers(view), before);
}

/// The name of the monitor the pointer is on.
fn current(desk: &Desk) -> String {
    let code = "for _, o in ipairs(desk.outputs()) do if o.focused then return o.name end end";
    desk.eval(code).concat().replace('"', "")
}

#[test]
fn the_pointer_goes_over_to_the_monitor_beside() {
    let desk = Desk::start_with(2, TWO);
    // From the middle of the first monitor over its right edge and back.
    desk.input("move 1000 0");
    assert_eq!(current(&desk), "headless-2");
    desk.input("move -100 0");
    assert_eq!(current(&desk), "headless");
    // Beside the lower part there is no monitor: the pointer stays at the edge.
    desk.input("move -900 400; move 1000 0");
    assert_eq!(current(&desk), "headless");
    // Dragging the canvas stays on its monitor, also beyond its edge.
    desk.input("move 0 -400; move -100 0; button left down; move 500 0");
    assert_eq!(current(&desk), "headless");
    desk.input("button left up; move 10 0");
    assert_eq!(current(&desk), "headless-2");
    // Placed to the left in the config, at once; the views stay.
    let view = desk.eval("return view(2)");
    desk.rewrite_config(
        &format!(
            "{TWO} desk.output {{ name = 'headless-2', position = {{ x = -1280, y = 100 }} }}"
        ),
        1,
    );
    assert_eq!(
        desk.numbers("local o = desk.outputs()[2] return o.x, o.y"),
        [-1280, 100]
    );
    assert_eq!(desk.eval("return view(2)"), view);
    desk.input("move 2000 0");
    assert_eq!(current(&desk), "headless");
}

#[test]
fn a_button_held_on_a_program_keeps_the_pointer_on_its_monitor() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    desk.input("move -300 0; button left down; move 1500 0");
    assert_eq!(current(&desk), "headless");
    desk.input("button left up; move 10 0");
    assert_eq!(current(&desk), "headless-2");
}

#[test]
fn windows_dragged_to_another_monitor_take_its_sizes() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let (x, y) = (30000 - 960, 18000 - 540);
    let before = (desk.rect("one"), desk.rect("two"));
    // Grabbed in one, 400 px left of the middle; over to 140 px from the second's left edge.
    desk.input(&format!(
        "move -400 0; key {MOD} down; button left down; move 1480 0; move 20 0"
    ));
    assert_eq!(current(&desk), "headless-2");
    client.sync();
    let (one, two) = (desk.rect("one"), desk.rect("two"));
    let half = ((1280 - 3 * 16) / 2, 720 - 2 * 16);
    assert_eq!((one[2], one[3]), half);
    assert_eq!((two[2], two[3]), half);
    // Still side by side, and held at the same spot of the window (the 544 px from its left
    // edge became 361).
    assert_eq!(two[..2], [one[0] + half.0 + 16, one[1]]);
    assert_eq!(one[..2], [x + 1920 + 140 - 361, y + 193]);
    // Back: as before.
    desk.input("move -1500 0; button left up");
    client.sync();
    assert_eq!((desk.rect("one"), desk.rect("two")), before);
    // A window with a size of its own (in the middle of the first monitor) keeps it.
    client.open_with("dialog", "Dialog", Some(0));
    let dialog = desk.rect("dialog");
    desk.input("move 400 0; button left down; move 1000 0; button left up");
    desk.input(&format!("key {MOD} up"));
    client.sync();
    let moved = [dialog[0] + 1000, dialog[1], dialog[2], dialog[3]];
    assert_eq!(desk.rect("dialog"), moved);
}

#[test]
fn monitors_come_and_go_while_running() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    let (x, y) = (30000 - 960, 18000 - 540);
    client.open("one", "One");
    desk.eval("desk.focus_output('headless-2') desk.run(desk.pan('right'))");
    client.open("two", "Two");
    client.fullscreen(1, true);
    let view = desk.eval("return view(1)");
    let events = desk.watch();
    events.next();
    events.next();
    // Its fullscreen window goes back to its place, the pointer to the other monitor, whose
    // view stays.
    desk.input("unplug headless-2");
    client.sync();
    assert_eq!(current(&desk), "headless");
    assert_eq!(desk.numbers("return #desk.outputs()"), [1]);
    assert_eq!(desk.eval("return find('two').fullscreen"), ["false"]);
    assert_eq!(desk.rect("two")[2..], [(1280 - 48) / 2, 720 - 32]);
    assert_eq!(desk.eval("return view(1)")[..3], view[..3]);
    assert!(events.next().contains("window.fullscreen"));
    assert!(events.next().contains("output.changed"));
    // Back: with the view it had.
    desk.input("plug headless-2");
    let second = "local x, y = view(2) return x, y";
    assert_eq!(desk.numbers(second), [x + 1920 + 320, y]);
    // The first one goes: the second one moves to its place, its view stays.
    desk.input("unplug headless");
    assert_eq!(current(&desk), "headless-2");
    let place = "local o = desk.outputs()[1] return o.x, o.width";
    assert_eq!(desk.numbers(place), [0, 1280]);
    assert_eq!(desk.eval("return view(1)")[0], (x + 1920 + 320).to_string());
    // The last one, too: everything goes on without a screen, also the pointer.
    desk.input("unplug headless-2; move 10 10; button left down; button left up");
    client.open("three", "Three");
    assert_eq!(
        desk.numbers("return #desk.outputs(), #desk.windows()"),
        [0, 3]
    );
    desk.eval("desk.run(desk.zoom_out) desk.run(desk.overview) desk.run(desk.overview)");
    desk.input("plug headless-2");
    assert_eq!(current(&desk), "headless-2");
    desk.eval("desk.window_focus(find('one').id)");
}

/// Presses and lets go a key (its code as in linux/input-event-codes.h).
fn press(desk: &Desk, key: u32) {
    desk.input(&format!("key {key} down; key {key} up"));
}

#[test]
fn a_locked_screen_gives_input_only_to_the_lock() {
    let desk = Desk::start_with(2, TWO);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    desk.input("move -300 0");
    assert!(client.has_keyboard(0) && client.windows.pointer.is_some());
    press(&desk, 30);
    assert_eq!(client.keys(), [30, 30]);

    let mut locker = Client::connect(&desk);
    // Held since before: the move ends.
    desk.input(&format!("key {MOD} down; button left down; move 10 0"));
    let (lock, surfaces) = locker.lock();
    assert!(locker.windows.locked);
    let rect = desk.rect("one");
    desk.input(&format!(
        "move 500 0; button left up; key {MOD} up; move -500 0"
    ));
    assert_eq!(desk.rect("one"), rect);
    assert_eq!(locker.windows.focus.as_ref(), Some(&surfaces[0]));
    client.keys();
    locker.keys();

    // Keys and clicks go to the lock, no shortcut works: Mod+O would open the overview, Mod+drag
    // move the window.
    press(&desk, 30);
    assert_eq!(locker.keys(), [30, 30]);
    desk.input(&format!(
        "key {MOD} down; key 24 down; key 24 up; button left down; move 50 0; \
         button left up; key {MOD} up; move -50 0; button left down; button left up"
    ));
    assert!(!client.has_keyboard(0) && client.windows.pointer.is_none());
    locker.sync();
    assert_eq!(locker.windows.pointer.as_ref(), Some(&surfaces[0]));
    assert_eq!(desk.numbers("return desk.outputs()[1].view.zoom"), [1]);
    assert_eq!(client.keys(), [0; 0]);
    assert_eq!(desk.rect("one"), rect);
    // Neither new windows nor scripts nor launchers get the keyboard.
    client.open("two", "Two");
    desk.eval("desk.window_focus(find('one').id)");
    client.open_bar(KeyboardInteractivity::Exclusive);
    assert!(client.windows.focus.is_none());
    // The lock on the other monitor.
    desk.input("move 1500 0");
    locker.sync();
    assert_eq!(locker.windows.focus.as_ref(), Some(&surfaces[1]));
    desk.input("move -1500 0");

    // Only one can lock.
    let mut second = Client::connect(&desk);
    second.lock();
    assert!(second.windows.lock_refused);
    // It crashes: the screen stays locked until another one takes over and unlocks.
    drop(lock);
    drop(locker);
    press(&desk, 30);
    assert_eq!(client.keys(), [0; 0]);
    assert!(client.windows.focus.is_none());
    let (lock, surfaces) = second.lock();
    assert!(second.windows.locked);
    second.sync();
    assert_eq!(second.windows.focus.as_ref(), Some(&surfaces[0]));
    lock.unlock_and_destroy();
    second.sync();
    assert!(second.windows.focus.is_none());
    press(&desk, 30);
    assert_eq!(client.keys(), [30, 30]);
}

#[test]
fn the_screen_can_be_locked_while_monitors_come_and_go() {
    let desk = Desk::start_with(1, TWO);
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let mut locker = Client::connect(&desk);
    desk.input("unplug headless");
    locker.windows.outputs.clear();
    let (lock, _) = locker.lock();
    assert!(locker.windows.locked);
    desk.input("plug headless-2");
    press(&desk, 30);
    assert_eq!(client.keys(), [0; 0]);
    // The lock gets a surface on the new monitor.
    locker.sync();
    let surface =
        (locker.windows.compositor.as_ref().unwrap()).create_surface(&locker.queue.handle(), ());
    let output = locker.windows.outputs.last().unwrap();
    lock.get_lock_surface(&surface, output, &locker.queue.handle(), surface.clone());
    locker.sync();
    assert_eq!(locker.windows.focus.as_ref(), Some(&surface));
    lock.unlock_and_destroy();
    locker.sync();
    assert!(client.has_keyboard(0));
}

#[test]
fn clicks_pass_through_a_menu_cover_to_the_bar_below() {
    // DMS opens a menu as a screen-sized layer surface above its bar that takes clicks only on
    // the menu; a click anywhere else must reach what is below, the bar included.
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let (bar, _) = client.open_bar(KeyboardInteractivity::OnDemand);
    let qh = client.queue.handle();
    let w = &mut client.windows;
    let cover = w.compositor.as_ref().unwrap().create_surface(&qh, ());
    let shell = w.layer_shell.as_ref().unwrap();
    let layer =
        shell.get_layer_surface(&cover, None, Layer::Top, "menu".into(), &qh, cover.clone());
    use zwlr_layer_surface_v1::Anchor;
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    let nothing = w.compositor.as_ref().unwrap().create_region(&qh, ());
    cover.set_input_region(Some(&nothing));
    cover.commit();
    client.sync();
    desk.input("move -300 0; button left down; button left up");
    assert!(client.has_keyboard(0));
    desk.input("move 300 -530; button left down; button left up");
    client.sync();
    assert_eq!(client.windows.pointer.as_ref(), Some(&bar));
    assert_eq!(client.windows.focus.as_ref(), Some(&bar));
}

#[test]
fn bars_and_launchers_get_the_keyboard_as_they_ask() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // A menu that takes it on a click gets it when it appears, until another click.
    let (bar, layer) = client.open_bar(KeyboardInteractivity::OnDemand);
    assert_eq!(client.windows.focus.as_ref(), Some(&bar));
    desk.input("move -300 0; button left down; button left up");
    assert!(client.has_keyboard(0));
    desk.input("move 300 -530; button left down; button left up");
    client.sync();
    assert_eq!(client.windows.focus.as_ref(), Some(&bar));
    desk.input("move -300 530; button left down; button left up");
    assert!(client.has_keyboard(0));
    // Hidden and shown again (which starts it over), it gets it again.
    bar.attach(None, 0, 0);
    bar.commit();
    client.sync();
    use zwlr_layer_surface_v1::Anchor;
    layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer.set_size(0, 40);
    layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
    bar.commit();
    client.sync();
    assert_eq!(client.windows.focus.as_ref(), Some(&bar));
    desk.input("button left down; button left up");
    assert!(client.has_keyboard(0));
    // A bar that does not want it stays out of the way.
    let (_, _) = client.open_bar(KeyboardInteractivity::None);
    assert!(client.has_keyboard(0));
    // A launcher keeps it, whatever is clicked, until it closes.
    let mut other = Client::connect(&desk);
    let (launcher, layer) = other.open_bar(KeyboardInteractivity::Exclusive);
    desk.input("button left down; button left up");
    other.sync();
    assert_eq!(other.windows.focus.as_ref(), Some(&launcher));
    layer.destroy();
    launcher.destroy();
    other.sync();
    assert!(client.has_keyboard(0));
}

#[test]
fn zoomed_out_windows_know_they_are_seen() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let surface = client.windows.list[0].surface.clone();
    let shown = |client: &mut Client| {
        client.sync();
        std::thread::sleep(Duration::from_millis(50));
        client.sync();
        client.windows.shown.contains(&surface)
    };
    assert!(shown(&mut client));
    // Zoomed out to 0.64 the view is 3000 wide: a window 2100 right of its left edge is seen,
    // one 3200 right of it is not.
    desk.eval("desk.run(desk.zoom_out); desk.run(desk.zoom_out)");
    let to = |x| {
        format!(
            "local v = desk.outputs()[1].view; desk.window_move(find('one').id, v.x + {x}, v.y + 100)"
        )
    };
    desk.eval(&to(2100));
    assert!(shown(&mut client));
    desk.eval(&to(3200));
    assert!(!shown(&mut client));
}

#[test]
fn dragging_out_of_a_bar_keeps_screen_pixels() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    let (bar, _) = client.open_bar(KeyboardInteractivity::None);
    desk.eval("desk.run(desk.zoom_out)");
    // Like a slider: pressed in the bar, pulled down and to the right, out of it.
    desk.input("move -9999 -9999; move 100 20; button left down; move 100 100");
    client.sync();
    assert_eq!(client.windows.pointer, Some(bar));
    assert_eq!(client.windows.pointer_at, (200.0, 120.0));
    desk.input("move 50 0; button left up");
    client.sync();
    assert_eq!(client.windows.pointer, None);
}

#[test]
fn menus_wanting_input_while_locked_close() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let mut locker = Client::connect(&desk);
    let (lock, _) = locker.lock();
    let qh = client.queue.handle();
    let w = &client.windows;
    let wm_base = w.wm_base.as_ref().unwrap();
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(100, 100);
    positioner.set_anchor_rect(0, 0, 10, 10);
    let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let menu = xdg.get_popup(Some(&w.list[0].xdg), &positioner, &qh, ());
    menu.grab(w.seat.as_ref().unwrap(), 1);
    surface.commit();
    client.sync();
    assert!(client.windows.menu_done);
    lock.unlock_and_destroy();
    locker.sync();
}

#[test]
fn a_bar_held_when_the_lock_comes_loses_the_pointer() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open_bar(KeyboardInteractivity::None);
    desk.input("move -9999 -9999; move 100 20; button left down");
    let mut locker = Client::connect(&desk);
    locker.lock();
    desk.input("move 300 300");
    client.sync();
    assert_eq!(client.windows.pointer, None);
}

#[test]
fn a_pen_held_when_the_lock_comes_leaves_the_program() {
    let desk = Desk::start("");
    let mut paint = Client::connect(&desk);
    paint.use_pen();
    paint.open("paint", "Paint");
    paint.sync();
    let (x, y) = on_screen(&desk, "paint", 100, 50);
    desk.input(&format!("pen in {x} {y}; pen down {x} {y}"));
    let mut locker = Client::connect(&desk);
    locker.lock();
    paint.sync();
    paint.windows.pen.clear();
    desk.input(&format!("pen move {} {y}", x + 10));
    paint.sync();
    assert!(
        paint.windows.pen.ends_with(&["up".into(), "out".into()]),
        "{:?}",
        paint.windows.pen
    );
}

#[test]
fn pen_buttons_behind_the_lock_go_to_the_lock() {
    let desk = Desk::start("");
    let mut paint = Client::connect(&desk);
    paint.use_pen();
    paint.open("paint", "Paint");
    paint.sync();
    let (x, y) = on_screen(&desk, "paint", 100, 50);
    desk.input(&format!("pen in {x} {y}"));
    let mut locker = Client::connect(&desk);
    locker.use_pen();
    locker.lock();
    desk.input(&format!("pen button-down {x} {y}; pen button-up {x} {y}"));
    paint.sync();
    let pen = &paint.windows.pen;
    assert!(!pen.iter().any(|e| e.starts_with("button")), "{pen:?}");
    locker.sync();
    assert!(
        locker.windows.pen.contains(&"button 0x14b".into()),
        "{:?}",
        locker.windows.pen
    );
}

#[test]
fn started_programs_leave_no_waiting_threads() {
    let desk = Desk::start("");
    let threads = || {
        std::fs::read_dir(format!("/proc/{}/task", desk.child.id()))
            .unwrap()
            .count()
    };
    let before = threads();
    let ran = desk.dir.join("ran");
    desk.eval("for i = 1, 5 do desk.run(desk.spawn('sleep 3')) end");
    // It may be stopped with Ctrl+C: it does not ignore SIGINT and SIGQUIT (bits 2 and 3).
    let command = format!("grep SigIgn /proc/self/status > {}", ran.display());
    desk.eval(&format!("desk.run(desk.spawn('{command}'))"));
    std::thread::sleep(Duration::from_millis(300));
    let ignored = std::fs::read_to_string(&ran).unwrap();
    let ignored = u64::from_str_radix(ignored.split_whitespace().nth(1).unwrap(), 16).unwrap();
    assert_eq!(ignored & 0b110, 0, "{ignored:x}");
    assert_eq!(threads(), before);
}

#[test]
fn config_modules_are_found_and_watched() {
    let desk = Desk::start("");
    let module = desk.dir.join("extra.lua");
    std::fs::write(&module, "return { answer = 1 }").unwrap();
    desk.rewrite_config(r#"answer = require("extra").answer"#, 1);
    assert_eq!(desk.numbers("return answer"), [1]);
    // A change to the module alone is noticed (the time stamp moves on by at least a second).
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&module, "return { answer = 2 }").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while desk.numbers("return answer") != [2] {
        assert!(Instant::now() < deadline, "the module change was not read");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn unfinished_requests_are_dropped() {
    let desk = Desk::start("");
    let files = || {
        std::fs::read_dir(format!("/proc/{}/fd", desk.child.id()))
            .unwrap()
            .count()
    };
    // Events keep coming for as long as one listens.
    let events = desk.watch();
    events.next();
    let before = files();
    // Connected, but the request never ends.
    let silent: Vec<_> = (0..5)
        .map(|_| std::os::unix::net::UnixStream::connect(&desk.socket).unwrap())
        .collect();
    desk.eval("return 1");
    assert_eq!(files(), before + 5);
    std::thread::sleep(Duration::from_millis(3500));
    assert_eq!(files(), before);
    drop(silent);
    Client::connect(&desk).open("one", "One");
    while !events.next().contains("window.open") {}
}

#[test]
fn programs_hear_when_their_frame_was_shown() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // A new frame that asks when it is on the screen; within 200 ms the answer is there.
    let frame = |client: &mut Client| {
        let qh = client.queue.handle();
        let w = &mut client.windows;
        let surface = w.list[0].surface.clone();
        w.presentation.as_ref().unwrap().feedback(&surface, &qh, ());
        w.draw(0, &qh);
        let start = Instant::now();
        while client.windows.presented.is_empty() && start.elapsed() < Duration::from_millis(200) {
            client.sync();
            std::thread::sleep(Duration::from_millis(5));
        }
        std::mem::take(&mut client.windows.presented)
    };
    assert_eq!(frame(&mut client), [true]);
    // Out of sight it is not shown; the next frame replaces it.
    desk.eval(
        "local v = desk.outputs()[1].view; desk.window_move(find('one').id, v.x + 5000, v.y)",
    );
    assert_eq!(frame(&mut client), []);
    assert_eq!(frame(&mut client), [false]);
}

#[test]
fn menus_of_bars_stay_on_the_screen() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    let (_, bar) = client.open_bar(KeyboardInteractivity::None);
    let qh = client.queue.handle();
    let w = &client.windows;
    let wm_base = w.wm_base.as_ref().unwrap();
    // 300 wide, at the right end of the bar, opening to the right: past the screen edge (1920).
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(300, 200);
    positioner.set_anchor_rect(1900, 0, 20, 40);
    positioner.set_anchor(xdg_positioner::Anchor::BottomLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    positioner.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::SlideX);
    let surface = w.compositor.as_ref().unwrap().create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let menu = xdg.get_popup(None, &positioner, &qh, ());
    bar.get_popup(&menu);
    surface.commit();
    client.sync();
    assert_eq!(client.windows.menu_at, Some((1620, 40)));
}

#[test]
fn programs_learn_when_nobody_is_there() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let qh = client.queue.handle();
    let w = &client.windows;
    let (notifier, seat) = (w.idle_notifier.clone().unwrap(), w.seat.clone().unwrap());
    let manager = w.inhibit_manager.clone().unwrap();
    notifier.get_idle_notification(100, &seat, &qh, ());
    assert!(client.gets_idle());
    desk.input("move 1 0");
    client.sync();
    assert!(!client.windows.idle);
    // A video keeps it awake, as long as it can be seen.
    let surface = client.windows.list[0].surface.clone();
    let inhibitor = manager.create_inhibitor(&surface, &qh, ());
    client.sync();
    assert!(!client.gets_idle());
    for _ in 0..4 {
        desk.eval("desk.run(desk.pan('right'))");
    }
    assert!(client.gets_idle());
    for _ in 0..4 {
        desk.eval("desk.run(desk.pan('left'))");
    }
    client.sync();
    assert!(!client.gets_idle());
    inhibitor.destroy();
    assert!(client.gets_idle());
}

#[test]
fn screens_are_off_until_the_next_input() {
    let desk = Desk::start("desk.bind('Mod+X', desk.screens_off)");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    assert!(client.frames(0) > 5);
    // Letting go the keys (Mod+X) does not switch them on again.
    desk.input(&format!(
        "key {MOD} down; key 45 down; key 45 up; key {MOD} up"
    ));
    assert!(client.frames(0) < 2);
    // The screen can be locked meanwhile.
    let mut locker = Client::connect(&desk);
    let (lock, _) = locker.lock();
    assert!(locker.windows.locked);
    lock.unlock_and_destroy();
    locker.sync();
    desk.input("move 1 0");
    assert!(client.frames(0) > 5);
}

#[test]
fn docks_get_the_windows_and_can_steer_them() {
    let desk = Desk::start_with(2, &format!("{TWO} desk.animation {{ duration_ms = 0 }}"));
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    let mut dock = Client::connect(&desk);
    let manager = dock.watch_windows();
    let first = dock.windows.outputs[0].clone();
    let one = dock.listed("one");
    assert_eq!((one.title.as_str(), &one.states[..]), ("One", &[2][..]));
    assert!(one.outputs.contains(&first));
    // Opened later, changed, as a dialog of the first one.
    client.open_with("two", "Two", Some(0));
    assert_eq!(dock.listed("one").states, [0; 0]);
    let one = dock.listed("one").handle.clone();
    let two = dock.listed("two");
    assert_eq!(
        (&two.states[..], &two.parent),
        (&[2][..], &Some(one.clone()))
    );
    let two = two.handle.clone();
    client.windows.list[1].toplevel.set_title("New".into());
    client.sync();
    assert_eq!(dock.listed("two").title, "New");
    // The dock activates, also far away: the view goes there.
    let view = desk.eval("return view(1)");
    for _ in 0..5 {
        desk.eval("desk.run(desk.pan('right'))");
    }
    assert!(dock.listed("one").outputs.is_empty());
    one.activate(dock.windows.seat.as_ref().unwrap());
    assert!(dock.listed("one").outputs.contains(&first));
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
    assert_eq!(desk.eval("return view(1)")[1..], view[1..]);
    // Fullscreen and back.
    one.set_fullscreen(None);
    assert_eq!(dock.listed("one").states, [2, 3]);
    assert_eq!(desk.eval("return find('one').fullscreen"), ["true"]);
    one.unset_fullscreen();
    assert_eq!(dock.listed("one").states, [2]);
    // A monitor that comes later: the windows seen there are told when the dock knows it.
    desk.eval("desk.focus_output('headless-2')");
    for _ in 0..4 {
        desk.eval("desk.run(desk.pan('left'))");
    }
    assert_eq!(dock.listed("one").outputs.len(), 2);
    desk.input("unplug headless-2");
    assert_eq!(dock.listed("one").outputs, [first]);
    desk.input("plug headless-2");
    dock.sync();
    let second = dock.windows.outputs.last().unwrap().clone();
    assert!(dock.listed("one").outputs.contains(&second));
    // A title as long as a message can be.
    let long = "x".repeat(4000);
    client.windows.list[1].toplevel.set_title(long.clone());
    client.sync();
    assert_eq!(dock.listed("two").title, long);
    // Behind the screen lock, nothing happens.
    let (lock, _) = Client::connect(&desk).lock();
    let mut locker = Client::connect(&desk);
    drop(lock);
    two.close();
    two.set_fullscreen(None);
    dock.sync();
    client.sync();
    assert!(client.is_open(1));
    assert_eq!(desk.eval("return find('two').fullscreen"), ["false"]);
    let (lock, _) = locker.lock();
    lock.unlock_and_destroy();
    locker.sync();
    // Closed, by the dock and by the program.
    two.close();
    dock.sync();
    client.sync();
    assert!(!client.is_open(1));
    dock.sync();
    assert_eq!(dock.windows.listed.len(), 1);
    // Told to stop, it hears about no new windows, but still about the ones it knows.
    manager.stop();
    dock.sync();
    client.open("three", "Three");
    assert_eq!(dock.listed("one").states, [0; 0]);
    assert_eq!(dock.windows.listed.len(), 1);
}

#[test]
fn a_clipboard_tool_gives_a_window_what_it_pastes() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    let qh = client.queue.handle();
    let w = &client.windows;
    let seat = w.seat.clone().unwrap();
    w.primary.as_ref().unwrap().get_device(&seat, &qh, ());
    client.open("one", "One");
    assert!(client.windows.offer.is_none());

    let mut tool = Client::connect(&desk);
    let qh = tool.queue.handle();
    let w = &tool.windows;
    let manager = w.data_control.clone().unwrap();
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".into());
    let device = manager.get_data_device(w.seat.as_ref().unwrap(), &qh, ());
    device.set_primary_selection(Some(&source));
    tool.sync();

    client.sync();
    let offer = client.windows.offer.clone().unwrap();
    let (mut read, write) = std::io::pipe().unwrap();
    offer.receive("text/plain".into(), write.as_fd());
    client.sync();
    drop(write);
    tool.sync();
    let mut text = String::new();
    read.read_to_string(&mut text).unwrap();
    assert_eq!(text, "pasted");
}

#[test]
fn programs_in_a_sandbox_have_no_access_to_others() {
    let desk = Desk::start("");
    let flatpak = Client::connect(&desk);
    let socket = desk.dir.join("sandbox");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let (_open, close) = std::io::pipe().unwrap();
    let qh = flatpak.queue.handle();
    let manager = flatpak.windows.security.as_ref().unwrap();
    let context = manager.create_listener(listener.as_fd(), close.as_fd(), &qh, ());
    context.commit();
    let mut flatpak = flatpak;
    flatpak.sync();

    let mut inside = Client::connect_to(&desk, &socket);
    let w = &inside.windows;
    assert!(w.lock_manager.is_none() && w.window_list.is_none() && w.screencopy.is_none());
    assert!(w.gamma.is_none() && w.typing.is_none() && w.monitor_settings.is_none());
    assert!(w.power.is_none() && w.input_methods.is_none());
    assert!(w.data_control.is_none() && w.layer_shell.is_none() && w.security.is_none());
    // Everything else is there.
    assert!(w.primary.is_some() && w.idle_notifier.is_some());
    inside.open("one", "One");
    assert_eq!(desk.rect("one")[2..], [HALF.0, HALF.1]);
    // All keys only when the user gives them (Mod+Escape).
    let w = &inside.windows;
    let (surface, seat) = (&w.list[0].surface, w.seat.as_ref().unwrap());
    let shortcuts = w.shortcuts.as_ref().unwrap();
    shortcuts.inhibit_shortcuts(surface, seat, &inside.queue.handle(), ());
    inside.sync();
    assert!(!inside.windows.all_keys);
    desk.input("key 125 down; key 1 down; key 1 up; key 125 up");
    inside.sync();
    assert!(inside.windows.all_keys);
}

#[test]
fn screenshot_programs_learn_the_size_of_a_monitor_or_a_part() {
    let desk = Desk::start("desk.output { name = 'headless', scale = 2 }");
    let mut grim = Client::connect(&desk);
    let qh = grim.queue.handle();
    let w = &grim.windows;
    let (manager, output) = (w.screencopy.clone().unwrap(), w.outputs[0].clone());
    let mut ask = |region: Option<(i32, i32, i32, i32)>| {
        (grim.windows.shot, grim.windows.shot_failed) = (None, false);
        let frame = match region {
            None => manager.capture_output(0, &output, &qh, ()),
            Some((x, y, w, h)) => manager.capture_output_region(0, &output, x, y, w, h, &qh, ()),
        };
        grim.sync();
        (frame, grim.windows.shot, grim.windows.shot_failed)
    };
    // In the monitor's pixels: twice the logical size at a scale of 2.
    assert_eq!(ask(None).1, Some((1920, 1080, 1920 * 4)));
    assert_eq!(ask(Some((10, 20, 100, 50))).1, Some((200, 100, 800)));
    // Cut at the monitor's edge; outside of it, nothing.
    assert_eq!(ask(Some((900, 500, 200, 200))).1, Some((120, 80, 480)));
    assert!(ask(Some((2000, 0, 10, 10))).2);
    // Without a screen nothing is drawn, so the copy fails (and does not hang).
    let (frame, _, _) = ask(Some((0, 0, 10, 10)));
    let size = (20 * 20 * 4) as u64;
    let file = tempfile(&desk.dir, size);
    let pool = (grim.windows.shm.as_ref().unwrap()).create_pool(file.as_fd(), size as i32, &qh, ());
    let buffer = pool.create_buffer(0, 20, 20, 80, wl_shm::Format::Xrgb8888, &qh, ());
    frame.copy(&buffer);
    grim.sync();
    assert!(grim.windows.shot_failed);
}

/// Numbers the files of `tempfile`.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// An empty file of `size` bytes for shared memory.
fn tempfile(dir: &Path, size: u64) -> File {
    let path = dir.join(format!("tmp-{}", COUNTER.fetch_add(1, Ordering::Relaxed)));
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path);
    let file = file.unwrap();
    file.set_len(size).unwrap();
    let _ = std::fs::remove_file(&path);
    file
}

#[test]
fn without_a_graphics_card_a_night_light_is_told_it_cannot() {
    let desk = Desk::start("");
    let mut light = Client::connect(&desk);
    let w = &light.windows;
    let control = w.gamma.as_ref().unwrap();
    control.get_gamma_control(&w.outputs[0], &light.queue.handle(), ());
    light.sync();
    assert_eq!(light.windows.gamma_size, Some(0));
}

impl Client {
    /// Asks for something to hand on the focus with; with the input it came from, if `input`.
    fn token(&mut self, input: bool) -> String {
        let w = &self.windows;
        let token = w
            .activation
            .as_ref()
            .unwrap()
            .get_activation_token(&self.queue.handle(), ());
        if input {
            token.set_serial(w.enter, w.seat.as_ref().unwrap());
        }
        token.commit();
        self.windows.token = None;
        self.sync();
        self.windows.token.take().unwrap()
    }

    /// Asks for the focus of window `index`.
    fn activate(&mut self, index: usize, token: String) {
        let w = &self.windows;
        w.activation
            .as_ref()
            .unwrap()
            .activate(token, &w.list[index].surface);
        self.sync();
    }
}

#[test]
fn the_program_with_the_keyboard_can_hand_on_the_focus() {
    let desk = Desk::start("");
    let mut browser = Client::connect(&desk);
    browser.open("browser", "Browser");
    let mut terminal = Client::connect(&desk);
    terminal.open("terminal", "Terminal");
    let focused = || desk.eval("return desk.focused().app_id");
    // Not without an input of the terminal: else any program could steal the focus.
    let token = terminal.token(false);
    browser.activate(0, token);
    assert_eq!(focused(), [r#""terminal""#]);
    // Nor with an input of a program that no longer has the keyboard.
    let old = browser.token(true);
    browser.activate(0, old);
    assert_eq!(focused(), [r#""terminal""#]);
    // Nor with a made-up serial.
    browser.windows.enter = u32::MAX / 2;
    let made_up = browser.token(true);
    browser.activate(0, made_up);
    assert_eq!(focused(), [r#""terminal""#]);
    // It wants attention instead (bars can show it), until it has the focus.
    let urgent = || desk.eval("return find('browser').urgent");
    assert_eq!(urgent(), ["true"]);
    let token = terminal.token(true);
    browser.activate(0, token);
    assert_eq!(focused(), [r#""browser""#]);
    assert_eq!(urgent(), ["false"]);
}

#[test]
fn a_window_that_asks_where_it_goes_cannot_be_brought_forward_meanwhile() {
    let desk = Desk::start(ASKING);
    let mut browser = Client::connect(&desk);
    browser.open("browser", "Browser");
    let first = desk.rect("browser");
    // Like Firefox after Mod+W: a new window, which it asks to focus at once (it has the keyboard).
    browser.open("browser-2", "Browser 2");
    let token = browser.token(true);
    browser.activate(1, token);
    // It still waits for the choice, next to the same window: A puts it left of the first.
    assert_eq!(desk.eval("return find('browser-2') == nil"), ["true"]);
    press(&desk, KEY_A);
    browser.sync();
    let second = desk.rect("browser-2");
    assert_eq!(second[0] + second[2] + 16, first[0]);
    assert_eq!(
        desk.eval("return desk.focused().app_id"),
        [r#""browser-2""#]
    );
}

#[test]
fn a_program_can_have_all_keys_until_mod_escape() {
    let desk = Desk::start("");
    let mut vm = Client::connect(&desk);
    vm.open("other", "Other");
    vm.open("vm", "VM");
    let w = &vm.windows;
    let (surface, seat) = (&w.list[1].surface, w.seat.as_ref().unwrap());
    let shortcuts = w.shortcuts.as_ref().unwrap();
    shortcuts.inhibit_shortcuts(surface, seat, &vm.queue.handle(), ());
    vm.sync();
    assert!(vm.windows.all_keys);
    let mod_q = |vm: &mut Client| {
        desk.input("key 125 down; key 16 down; key 16 up; key 125 up");
        vm.sync();
    };
    let windows = || desk.eval("return #desk.windows()");
    vm.keys();
    // It gets Mod+Q instead of being closed.
    mod_q(&mut vm);
    assert_eq!(vm.keys(), [125, 16, 16, 125]);
    assert_eq!(windows(), ["2"]);
    // Only while it has the keyboard.
    desk.eval("desk.window_focus(find('other').id)");
    mod_q(&mut vm);
    assert_eq!(windows(), ["1"]);
    // Mod+Escape takes the shortcuts back.
    desk.eval("desk.window_focus(find('vm').id)");
    desk.input("key 125 down; key 1 down; key 1 up; key 125 up");
    vm.sync();
    assert!(!vm.windows.all_keys);
    mod_q(&mut vm);
    assert_eq!(windows(), ["0"]);
}

#[test]
fn input_methods_type_into_text_fields() {
    let desk = Desk::start("");
    let mut ime = Client::connect(&desk);
    let qh = ime.queue.handle();
    let w = &ime.windows;
    let method =
        (w.input_methods.as_ref().unwrap()).get_input_method(w.seat.as_ref().unwrap(), &qh, ());
    ime.sync();
    let mut app = Client::connect(&desk);
    let w = &app.windows;
    (w.text_inputs.as_ref().unwrap()).get_text_input(
        w.seat.as_ref().unwrap(),
        &app.queue.handle(),
        (),
    );
    app.open("editor", "Editor");
    app.sync();
    ime.sync();
    assert!(ime.windows.ime_active);
    // Text from the input method lands in the text field.
    method.commit_string("日本".into());
    method.commit(ime.windows.ime_done);
    ime.sync();
    app.sync();
    assert_eq!(app.windows.typed, ["日本"]);

    // With the keys grabbed, the input method gets them instead of the editor...
    let grab = method.grab_keyboard(&qh, ());
    ime.sync();
    app.keys();
    press(&desk, 30);
    ime.sync();
    assert_eq!(ime.windows.ime_keys, [30, 30]);
    assert_eq!(app.keys(), []);
    // ...and hands back what it does not use, through its own virtual keyboard with the layout
    // it got. That goes to the editor once, not back to the input method, and the editor is not
    // told a new layout.
    let w = &ime.windows;
    let keyboard =
        (w.typing.as_ref().unwrap()).create_virtual_keyboard(w.seat.as_ref().unwrap(), &qh, ());
    let (fd, size) = w.ime_keymap.as_ref().unwrap();
    keyboard.keymap(wl_keyboard::KeymapFormat::XkbV1 as u32, fd.as_fd(), *size);
    let told = app.windows.keymaps.len();
    keyboard.key(0, 30, 1);
    keyboard.key(0, 30, 0);
    ime.sync();
    app.sync();
    assert_eq!(app.keys(), [30, 30]);
    assert_eq!(ime.windows.ime_keys, [30, 30]);
    assert_eq!(app.windows.keymaps.len(), told);
    // Shortcuts still work.
    desk.input("key 125 down; key 16 down; key 16 up; key 125 up");
    app.sync();
    assert_eq!(desk.numbers("return #desk.windows()"), [0]);
    grab.release();
}

#[test]
fn an_input_method_cannot_read_the_password_of_the_lock() {
    let desk = Desk::start("");
    let mut ime = Client::connect(&desk);
    let qh = ime.queue.handle();
    let w = &ime.windows;
    let method =
        (w.input_methods.as_ref().unwrap()).get_input_method(w.seat.as_ref().unwrap(), &qh, ());
    ime.sync();
    let mut locker = Client::connect(&desk);
    let (_lock, surfaces) = locker.lock();
    // It grabs the keys only now, while the screen is locked.
    let _grab = method.grab_keyboard(&qh, ());
    ime.sync();
    locker.keys();
    press(&desk, 30);
    ime.sync();
    assert_eq!(locker.windows.focus.as_ref(), Some(&surfaces[0]));
    assert_eq!(locker.keys(), [30, 30]);
    assert_eq!(ime.windows.ime_keys, [0; 0]);
}

#[test]
fn programs_can_type_with_their_own_layout() {
    let desk = Desk::start("");
    let mut app = Client::connect(&desk);
    app.open("app", "App");
    let mut wtype = Client::connect(&desk);
    let w = &wtype.windows;
    let keyboard = (w.typing.as_ref().unwrap()).create_virtual_keyboard(
        w.seat.as_ref().unwrap(),
        &wtype.queue.handle(),
        (),
    );
    // A layout of its own: the app's with B on the A key.
    let (fd, size) = app.windows.keymaps.last().unwrap();
    let mut text = vec![0; *size as usize];
    File::from(fd.try_clone().unwrap())
        .read_exact_at(&mut text, 0)
        .unwrap();
    let text = String::from_utf8(text).unwrap();
    let b_on_a = |line| match str::trim_start(line).starts_with("key <AC01>") {
        true => "key <AC01> { [ b, B ] };",
        false => line,
    };
    let text = text
        .lines()
        .map(b_on_a)
        .collect::<Vec<_>>()
        .join("\n")
        .into_bytes();
    let mut file = tempfile(&desk.dir, 0);
    file.write_all(&text).unwrap();
    let format = wl_keyboard::KeymapFormat::XkbV1 as u32;
    keyboard.keymap(format, file.as_fd(), text.len() as u32);
    let type_a = |wtype: &mut Client, app: &mut Client| {
        keyboard.key(0, 30, 1);
        keyboard.key(0, 30, 0);
        wtype.sync();
        app.sync();
    };
    app.keys();
    let told = app.windows.keymaps.len();
    type_a(&mut wtype, &mut app);
    assert_eq!(app.keys(), [30, 30]);
    // The app was told the layout once, not again for the next key.
    assert_eq!(app.windows.keymaps.len(), told + 1);
    type_a(&mut wtype, &mut app);
    assert_eq!(app.windows.keymaps.len(), told + 1);
    // The real keyboard has its own layout again.
    press(&desk, 30);
    app.sync();
    assert_eq!(app.keys(), [30, 30, 30, 30]);
    assert_eq!(app.windows.keymaps.len(), told + 2);
}

impl Client {
    /// Like wlr-randr: sets every monitor (`change` may change the settings of each), and says
    /// how it ended. `serial`: made for that state instead of the last one told.
    fn configure(
        &mut self,
        serial: Option<u32>,
        change: impl Fn(&HeadInfo, &zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1),
    ) -> &'static str {
        let w = &self.windows;
        let qh = self.queue.handle();
        let serial = serial.unwrap_or(w.heads_done.unwrap());
        let config = w
            .monitor_settings
            .as_ref()
            .unwrap()
            .create_configuration(serial, &qh, ());
        for head in &w.heads {
            change(head, &config.enable_head(&head.head, &qh, ()));
        }
        config.apply();
        self.windows.configured = None;
        self.sync();
        self.windows.configured.unwrap()
    }
}

#[test]
fn monitor_settings_programs_see_and_change_the_monitors() {
    let desk = Desk::start_with(2, TWO);
    let mut randr = Client::connect(&desk);
    // The monitors are told after the first round.
    randr.sync();
    let w = &randr.windows;
    let names: Vec<&str> = w.heads.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["headless", "headless-2"]);
    assert_eq!(
        w.heads[1]
            .modes
            .iter()
            .map(|m| (m.1, m.2, m.3))
            .collect::<Vec<_>>(),
        [(1280, 720, 60_000)]
    );
    assert_eq!((w.heads[1].position, w.heads[1].scale), ((1920, 0), 1.0));
    let first_serial = w.heads_done.unwrap();
    // The second one below the first, at a scale of 2.
    let below =
        |head: &HeadInfo,
         settings: &zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1| {
            if head.name == "headless-2" {
                settings.set_position(0, 1080);
                settings.set_scale(2.0);
            }
        };
    assert_eq!(randr.configure(None, below), "succeeded");
    let place = "local o = desk.outputs()[2]; return o.x, o.y, o.scale";
    assert_eq!(desk.eval(place), ["0", "1080", "2"]);
    // The programs are told.
    assert_eq!(
        (
            randr.windows.heads[1].position,
            randr.windows.heads[1].scale
        ),
        ((0, 1080), 2.0)
    );
    // Made for an old state: cancelled.
    assert_eq!(randr.configure(Some(first_serial), |_, _| {}), "cancelled");
    // Without own screens, the resolution stays.
    let bigger =
        |_: &HeadInfo,
         settings: &zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1| {
            settings.set_custom_mode(800, 600, 0);
        };
    assert_eq!(randr.configure(None, bigger), "failed");
    // Nor the orientation.
    let turned =
        |_: &HeadInfo,
         settings: &zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1| {
            settings.set_transform(wayland_client::protocol::wl_output::Transform::_90);
        };
    assert_eq!(randr.configure(None, turned), "failed");
    assert_eq!(desk.eval(place), ["0", "1080", "2"]);
    // Scales as in the config: 0.5 to 4, in 120ths (1.3 arrives as 1.297, in 256ths).
    for (asked, scale) in [(9.0, "480"), (0.1, "60"), (1.3, "156")] {
        let scaled =
            |head: &HeadInfo,
             settings: &zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1| {
                if head.name == "headless-2" {
                    settings.set_scale(asked);
                }
            };
        assert_eq!(randr.configure(None, scaled), "succeeded");
        let in_120ths = "return desk.outputs()[2].scale * 120";
        assert_eq!(desk.eval(in_120ths), [scale], "{asked}");
    }
}

#[test]
fn a_program_can_switch_one_monitor_off_and_on() {
    let desk = Desk::start_with(2, TWO);
    let mut wlopm = Client::connect(&desk);
    let w = &wlopm.windows;
    let qh = wlopm.queue.handle();
    let power = w
        .power
        .as_ref()
        .unwrap()
        .get_output_power(&w.outputs[1], &qh, ());
    wlopm.sync();
    assert_eq!(wlopm.windows.powered, Some(Some(true)));
    power.set_mode(zwlr_output_power_v1::Mode::Off);
    wlopm.sync();
    assert_eq!(wlopm.windows.powered, Some(Some(false)));
    // The screen lock does not wait for a monitor that is off.
    let mut locker = Client::connect(&desk);
    locker.lock();
    assert!(locker.windows.locked);
    power.set_mode(zwlr_output_power_v1::Mode::On);
    wlopm.sync();
    assert_eq!(wlopm.windows.powered, Some(Some(true)));
}

#[test]
fn scripts_see_and_switch_the_keyboard_layout() {
    let config = "desk.input { keyboard = { xkb = { layout = 'us,de', options = 'grp:alt_shift_toggle' } } }";
    let desk = Desk::start(config);
    let layouts = "local k = desk.keyboard_layouts(); return k.current, #k.names";
    assert_eq!(desk.eval(layouts), ["1", "2"]);
    let events = desk.watch();
    // Connected once the state at the start comes.
    events.next();
    assert_eq!(desk.eval("return desk.set_keyboard_layout(2)"), ["true"]);
    assert_eq!(desk.eval(layouts), ["2", "2"]);
    // After the rest of the state, the event comes.
    while events.next() != r#"{"event":"keyboard.layout","windows":[]}"# {}
    assert_eq!(desk.eval("return desk.set_keyboard_layout(3)"), ["false"]);
    // Alt+Shift switches back, and scripts hear it.
    desk.input("key 56 down; key 42 down; key 42 up; key 56 up");
    assert_eq!(desk.eval(layouts), ["1", "2"]);
    while events.next() != r#"{"event":"keyboard.layout","windows":[]}"# {}
}

#[test]
fn a_game_can_hold_the_pointer_while_it_has_the_keyboard() {
    let desk = Desk::start("");
    let mut game = Client::connect(&desk);
    game.open("other", "Other");
    game.open("game", "Game");
    let w = &game.windows;
    let qh = game.queue.handle();
    let pointer = w.wl_pointer.as_ref().unwrap();
    (w.relative_manager.as_ref().unwrap()).get_relative_pointer(pointer, &qh, ());
    let surface = &w.list[1].surface;
    let constraints = w.constraints.as_ref().unwrap();
    constraints.lock_pointer(surface, pointer, None, Lifetime::Persistent, &qh, ());
    game.sync();
    // The game is on the right half; the pointer starts in the middle of the screen.
    desk.input("move 300 0");
    game.sync();
    assert!(game.windows.holding);
    let at = game.windows.pointer_at;
    desk.input("move 50 -20");
    game.sync();
    // The pointer stays, the game gets the movement.
    assert_eq!(game.windows.pointer_at, at);
    assert_eq!(game.windows.relative.last(), Some(&(50.0, -20.0)));
    // Without the keyboard, it lets go.
    desk.eval("desk.window_focus(find('other').id)");
    desk.input("move 50 0");
    game.sync();
    assert!(!game.windows.holding);
    assert_eq!(game.windows.pointer_at.0, at.0 + 50.0);
}

#[test]
fn a_game_can_keep_the_pointer_on_its_window() {
    let desk = Desk::start("");
    let mut game = Client::connect(&desk);
    game.open("game", "Game");
    let w = &game.windows;
    let qh = game.queue.handle();
    let (pointer, surface) = (w.wl_pointer.as_ref().unwrap(), w.list[0].surface.clone());
    let constraints = w.constraints.as_ref().unwrap();
    constraints.confine_pointer(&surface, pointer, None, Lifetime::Persistent, &qh, ());
    // The game is on the left half; the pointer starts in the middle of the screen.
    desk.input("move -300 0");
    game.sync();
    let at = game.windows.pointer_at;
    // It cannot leave to the left, but still moves down.
    desk.input("move -5000 30");
    game.sync();
    assert_eq!(game.windows.pointer, Some(surface.clone()));
    assert_eq!(game.windows.pointer_at, (at.0, at.1 + 30.0));
    // Straight to the left, it stays.
    desk.input("move -5000 0");
    game.sync();
    assert_eq!(game.windows.pointer, Some(surface));
    assert_eq!(game.windows.pointer_at, (at.0, at.1 + 30.0));
}

#[test]
fn closing_the_active_window_gives_the_keyboard_to_a_neighbor() {
    let desk = Desk::start("desk.window_rule { match = { app_id = '^free$' }, dock = false }");
    let mut app = Client::connect(&desk);
    let focused = || desk.eval("local f = desk.focused(); return f and f.app_id");
    let focus = |name: &str| desk.eval(&format!("desk.window_focus(find('{name}').id)"));
    app.open("left", "Left");
    app.open("right", "Right");
    app.open("free", "Free");
    // Used last: left, free, right. Closing left, its neighbor gets the keyboard.
    for name in ["right", "free", "left"] {
        focus(name);
    }
    app.close(0);
    assert_eq!(focused(), [r#""right""#]);
    assert!(app.has_keyboard(1));
    // Without a neighbor: the window used before.
    focus("free");
    app.close(2);
    assert_eq!(focused(), [r#""right""#]);
    app.close(1);
    assert_eq!(focused(), ["null"]);
}

#[test]
fn of_two_neighbors_the_nearer_one_gets_the_keyboard() {
    let desk = Desk::start("");
    let mut app = Client::connect(&desk);
    app.open("a", "A");
    app.open("right", "Right");
    desk.eval("desk.window_focus(find('a').id)");
    // Right of "a" is taken: below it.
    app.open("below", "Below");
    desk.eval("desk.window_focus(find('a').id)");
    // Half as wide as the screen and as high: the middle of the one to the right is nearer.
    app.close(0);
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""right""#]);
}

#[test]
fn windows_out_of_sight_draw_rarely() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("video", "Video");
    // A second window keeps the screen drawing.
    client.open("seen", "Seen");
    let away = "local w = find('video') return desk.window_move(w.id, w.x + 5000, w.y)";
    assert_eq!(desk.eval(away), ["true"]);
    client.frames(1);
    assert!(client.frames(0) < 2);
    desk.eval("local w = find('video') desk.window_move(w.id, w.x - 5000, w.y)");
    assert!(client.frames(0) > 5);
    // Behind the screen lock too.
    let mut locker = Client::connect(&desk);
    let (lock, _) = locker.lock();
    assert!(client.frames(0) < 2);
    lock.unlock_and_destroy();
    locker.sync();
    assert!(client.frames(0) > 5);
}

#[test]
fn the_rest_of_a_dragged_cluster_stays_when_the_grabbed_window_closes() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    let start = desk.rect("one");
    // Grabbed at two, which closes on the way.
    desk.input(&format!(
        "key {MOD} down; move 100 0; button left down; move -100 -150"
    ));
    client.close(1);
    desk.input("move 100 -150");
    client.sync();
    let moved = desk.rect("one");
    assert_ne!(moved, start);
    desk.input(&format!("button left up; key {MOD} up"));
    assert_eq!(desk.rect("one"), moved);
}

#[test]
fn a_window_closed_while_its_cluster_is_dragged_does_not_hold_it_back() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    // At the left edge of the canvas, one left of two.
    desk.eval("local o = find('one'); desk.window_move(o.id, 0, 600); desk.window_focus(o.id)");
    let view = desk.numbers("local v = desk.outputs()[1].view; return v.x, v.y");
    let two = desk.rect("two");
    let (x, y) = (two[0] - view[0] + 50, two[1] - view[1] + 50);
    desk.input(&format!(
        "move -9999 -9999; move {x} {y}; key {MOD} down; button left down; move 0 10"
    ));
    // One closes; two alone may go to the left now.
    client.close(0);
    desk.input(&format!("move -300 0; button left up; key {MOD} up"));
    client.sync();
    assert_eq!(desk.rect("two")[0], two[0] - 300);
}

#[test]
fn a_window_closing_while_dragged_is_gone() {
    // Moving the cluster (grabbed at two), or resizing at the seam of one and two.
    let drags = [
        format!("key {MOD} down; move 100 0; button left down; move -100 -150"),
        "move -6 0; button left down; move 100 0; move 600 0".to_string(),
    ];
    for drag in drags {
        let desk = Desk::start("desk.animation { duration_ms = 0 }");
        let mut client = Client::connect(&desk);
        client.open("one", "One");
        client.open("two", "Two");
        desk.input(&drag);
        // Two closes meanwhile.
        client.close(1);
        desk.input(&format!("move 100 -150; button left up; key {MOD} up"));
        client.sync();
        assert_eq!(desk.eval("return #desk.windows()"), ["1"], "{drag}");
    }
}

/// Where `(dx, dy)` inside the window of `app_id` is on the screen.
fn on_screen(desk: &Desk, app_id: &str, dx: i64, dy: i64) -> (i64, i64) {
    let p = desk.numbers(&format!(
        "local w, v = find('{app_id}'), desk.outputs()[1].view \
         return math.floor((w.x + {dx} - v.x) * v.zoom), math.floor((w.y + {dy} - v.y) * v.zoom)"
    ));
    (p[0], p[1])
}

#[test]
fn programs_that_know_pens_get_the_pen() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut paint = Client::connect(&desk);
    paint.use_pen();
    paint.open("paint", "Paint");
    let mut other = Client::connect(&desk);
    other.open("other", "Other");
    other.sync();
    let (x, y) = on_screen(&desk, "paint", 100, 50);
    let (ox, oy) = on_screen(&desk, "other", 100, 50);
    // Drawn over into the other window: paint keeps the pen until the tip lifts.
    desk.input(&format!(
        "pen in {x} {y}; pen down {x} {y}; pen move {ox} {oy}; pen up {ox} {oy}; pen move {ox} {oy}"
    ));
    paint.sync();
    let pen = &paint.windows.pen;
    let at = |e: &str| {
        pen.iter()
            .position(|p| p == e)
            .unwrap_or_else(|| panic!("{e}: {pen:?}"))
    };
    let far = format!("motion {} {}", 100 + ox - x, 50 + oy - y);
    assert!(at("in") < at("pressure 32767") && at("pressure 32767") < at("down"));
    assert!(at("motion 100 50") < at("down") && at("down") < at(&far) && at(&far) < at("up"));
    assert!(
        at("up") < at("out"),
        "the pen leaves paint once the tip lifts: {pen:?}"
    );
    assert!(paint.windows.buttons.is_empty(), "no mouse click as well");
    assert!(paint.has_keyboard(0));
    other.sync();
    assert!(other.windows.buttons.is_empty() && other.windows.pointer.is_some());
}

#[test]
fn the_pen_is_the_mouse_for_other_programs() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.sync();
    let (x, y) = on_screen(&desk, "one", 100, 50);
    desk.input(&format!(
        "pen in {x} {y}; pen down {x} {y}; pen up {x} {y}; \
         pen button-down {x} {y}; pen button-up {x} {y}; pen out {x} {y}"
    ));
    client.sync();
    let w = &client.windows;
    assert_eq!(w.pointer_at, (100.0, 50.0));
    let clicks = [(0x110, true), (0x110, false), (0x111, true), (0x111, false)];
    assert_eq!(w.buttons, clicks, "tip left, lower button right");
    assert!(w.pen.is_empty());
}

#[test]
fn the_pen_drags_windows_with_mod() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut paint = Client::connect(&desk);
    paint.use_pen();
    paint.open("paint", "Paint");
    paint.sync();
    let before = desk.rect("paint");
    let (x, y) = on_screen(&desk, "paint", 100, 50);
    desk.input(&format!(
        "key {MOD} down; pen in {x} {y}; pen down {x} {y}; pen move {} {}; pen move {} {}; \
         pen up {} {}; key {MOD} up",
        x + 50,
        y + 20,
        x + 100,
        y + 40,
        x + 100,
        y + 40
    ));
    assert_eq!(desk.rect("paint")[..2], [before[0] + 100, before[1] + 40]);
    // Lifted, the window stays.
    desk.input(&format!("pen move {} {}", x + 300, y + 40));
    assert_eq!(desk.rect("paint")[..2], [before[0] + 100, before[1] + 40]);
    paint.sync();
    // While InfinityDesk drags, paint has no pen at all.
    let pen = &paint.windows.pen;
    assert!(
        pen.contains(&"out".into()) && !pen.contains(&"down".into()),
        "{pen:?}"
    );
}

#[test]
fn fingers_stay_with_the_program_they_touched() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    client.sync();
    let (x, y) = on_screen(&desk, "one", 100, 50);
    let (ox, oy) = on_screen(&desk, "two", 100, 50);
    // Two fingers on one: the first one goes over into two, still one gets it.
    desk.input(&format!(
        "touch down 0 {x} {y}; touch down 1 {} {y}; touch frame 0 0 0; \
         touch move 0 {ox} {oy}; touch frame 0 0 0; touch up 0 0 0; touch up 1 0 0; touch frame 0 0 0",
        x + 20
    ));
    client.sync();
    let far = format!("motion 0 {} {}", 100 + ox - x, 50 + oy - y);
    let expected = ["down 0 100 50", "down 1 120 50", &far, "up 0", "up 1"];
    assert_eq!(client.windows.touch, expected);
    assert!(client.has_keyboard(0), "touching focuses");
}

#[test]
fn a_finger_on_the_empty_canvas_pans() {
    let desk = Desk::start("");
    let view = || desk.numbers("local v = desk.outputs()[1].view return v.x, v.y");
    let before = view();
    desk.input("touch down 0 500 500; touch move 0 450 400; touch move 0 400 450; touch up 0 0 0");
    assert_eq!(view(), [before[0] + 100, before[1] + 50]);
}

#[test]
fn the_lock_takes_the_fingers_away() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.sync();
    let (x, y) = on_screen(&desk, "one", 100, 50);
    desk.input(&format!("touch down 0 {x} {y}; touch frame 0 0 0"));
    let mut locker = Client::connect(&desk);
    locker.lock();
    desk.input(&format!("touch move 0 {} {y}; touch up 0 0 0", x + 10));
    client.sync();
    // Cancelled with one last motion in place (see `touch_cancel`), then nothing.
    let expected = ["down 0 100 50", "motion 0 100 50", "cancel"];
    assert_eq!(client.windows.touch, expected);
}

#[test]
fn a_finger_in_the_overview_chooses_the_window() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    client.open("two", "Two");
    desk.eval("desk.run(desk.overview)");
    let (x, y) = on_screen(&desk, "one", 100, 50);
    desk.input(&format!(
        "touch down 0 {x} {y}; touch up 0 0 0; touch frame 0 0 0"
    ));
    assert_eq!(desk.eval("return desk.focused().app_id"), [r#""one""#]);
    assert_eq!(desk.numbers("return desk.outputs()[1].view.zoom"), [1]);
    client.sync();
    assert!(
        client.windows.touch.is_empty(),
        "the finger is not passed on"
    );
}

/// Waits up to 3 s until `app_id`'s window is `w` wide.
fn wait_for_width(desk: &Desk, app_id: &str, w: i64) -> Duration {
    let start = Instant::now();
    while desk.rect(app_id)[2] != w {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{app_id} stays {:?}",
            desk.rect(app_id)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    start.elapsed()
}

#[test]
fn pictures_waiting_for_the_one_before_are_shown() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("game", "Game");
    client.open("hidden", "Hidden");
    let qh = client.queue.handle();
    let fifo = client.windows.fifo.clone().unwrap();
    // Like Vulkan with vsync: each picture waits until the one before was shown.
    for (i, app_id) in [(0, "game"), (1, "hidden")] {
        let surface = client.windows.list[i].surface.clone();
        let picture = fifo.get_fifo(&surface, &qh, ());
        for w in [300, 310, 320] {
            picture.set_barrier();
            picture.wait_barrier();
            client.windows.fill(&surface, w, 200, &qh);
            client.sync();
        }
        wait_for_width(&desk, app_id, 320);
        // Hidden by its program after a picture that is waited for: shown again all the same.
        if i == 1 {
            picture.set_barrier();
            client.windows.fill(&surface, 330, 200, &qh);
            surface.attach(None, 0, 0);
            surface.commit();
            client.sync();
            // It starts over (see the test on hidden windows), waiting for the picture before.
            picture.wait_barrier();
            client.windows.list[1].toplevel.set_app_id("hidden".into());
            surface.commit();
            let start = Instant::now();
            while desk.eval("return find('hidden') ~= nil") != ["true"] {
                assert!(start.elapsed() < Duration::from_secs(3), "stays hidden");
                client.sync();
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[test]
fn pictures_for_a_time_wait_for_it() {
    let desk = Desk::start("desk.animation { duration_ms = 0 }");
    let mut client = Client::connect(&desk);
    client.open("video", "Video");
    let qh = client.queue.handle();
    let surface = client.windows.list[0].surface.clone();
    let timer = (client.windows.timing.as_ref().unwrap()).get_timer(&surface, &qh, ());
    // A video player: the next picture belongs on screen in 300 ms.
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    let at = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + Duration::from_millis(300);
    let secs = at.as_secs();
    timer.set_timestamp((secs >> 32) as u32, secs as u32, at.subsec_nanos());
    client.windows.fill(&surface, 300, 200, &qh);
    client.sync();
    let waited = wait_for_width(&desk, "video", 300);
    assert!(
        waited > Duration::from_millis(200),
        "shown after {waited:?}"
    );
}

#[test]
fn a_pointer_drawn_by_the_program_gets_frames() {
    let desk = Desk::start("");
    let mut client = Client::connect(&desk);
    client.open("one", "One");
    // The window is on the left half; the pointer starts in the middle of the screen.
    desk.input("move -300 0");
    client.sync();
    assert_eq!(
        client.windows.pointer.as_ref(),
        Some(&client.windows.list[0].surface)
    );
    // An animated pointer: it draws the next picture when told (a frame callback).
    let qh = client.queue.handle();
    let w = &client.windows;
    let cursor = w.compositor.as_ref().unwrap().create_surface(&qh, ());
    let serial = w.pointer_serial;
    (w.wl_pointer.as_ref().unwrap()).set_cursor(serial, Some(&cursor), 0, 0);
    client.windows.fill(&cursor, 16, 16, &qh);
    cursor.frame(&qh, cursor.clone());
    cursor.commit();
    client.sync();
    client.windows.frames = 0;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(200) {
        client.sync();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        client.windows.frames > 5,
        "{} frames",
        client.windows.frames
    );
}
