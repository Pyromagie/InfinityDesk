# InfinityDesk

A Wayland compositor (window manager) built around a **huge, bounded canvas**. Instead of
workspaces or a fixed screen, your windows live on one large 2D surface. You place them
anywhere, dock them to each other to form **clusters**, and pan and zoom across the canvas to
get around. Think of a desk you can spread your work out on, with the screen as a camera above it.

Inspired by [niri](https://github.com/niri-wm/niri) (freedom to scroll horizontally), taken one
step further into two dimensions. Built in Rust on [Smithay](https://github.com/Smithay/smithay).

![Three clusters of windows on the canvas, zoomed out in the overview](docs/canvas.png)
*The overview: three clusters spread out on the canvas.*

![A cluster of three windows docked edge to edge, the active one framed](docs/cluster.png)
*A cluster up close: windows docked edge to edge, the active one framed.*

> **Status: 0.1.1.** InfinityDesk can be chosen as a session in your login
> screen or tried as a window inside your current session. It is in daily use on one monitor;
> several monitors, monitors on more than one graphics card, graphics tablets and touchscreens
> are not tested on real hardware yet.

## The idea

- **Canvas:** a very large but finite surface (60000 × 36000 logical pixels by default).
  Your screen is a viewport onto it.
- **Pan and zoom:** move the viewport freely. Zooming in stops at 1:1 (windows at their real
  size), zooming out stops when the whole canvas fits on the screen.
- **Clusters:** drag a window next to another one and it docks edge to edge, like Windows Snap.
  Docked windows form a cluster that moves as one. Clusters can be any shape: rows, columns,
  grids, L-shapes, even a hollow box.
- **Windows stay where you put them.** Nothing is tiled automatically; you build the
  arrangement you want and it stays.

## Installation

### What you need

- A Linux system with a graphics card that supports OpenGL ES (tested so far on NVIDIA)
- A login manager that lists Wayland sessions (greetd greeters, SDDM, GDM, ...)
- On Arch-based systems (Arch, CachyOS, EndeavourOS, Manjaro, ...) the install script sets up
  everything else. Elsewhere you need Rust (https://rustup.rs), a C compiler, `pkg-config`, the
  development files of `wayland`, `libxkbcommon`, `libinput`, `libdrm`, `mesa` (gbm, EGL),
  `libudev` and `libseat`, `kitty` and `fuzzel` for the default shortcuts, and
  `xwayland-satellite` for X11 programs (optional).

### Install

```sh
git clone https://github.com/Pyromagie/InfinityDesk.git
cd InfinityDesk
./install.sh
```

The script:

1. checks the required software and installs what is missing (Arch-based systems, with
   `pacman`; elsewhere it lists what is needed),
2. builds InfinityDesk,
3. installs it to `/usr/local/bin` and adds the session entry
   `/usr/share/wayland-sessions/infinitydesk.desktop` and the portal choice for screen sharing
   (`/usr/share/xdg-desktop-portal/infinitydesk-portals.conf`), and
   `/usr/lib/systemd/user/infinitydesk-session.target`: user services meant for a graphical
   session (`WantedBy=graphical-session.target`: bars, notification daemons, wallpapers)
   start with InfinityDesk and stop when it ends.

It asks for your password (sudo) when it installs something. If everything is already
installed and up to date, it says so and does nothing.

### First start

1. Log out.
2. In the login screen, choose **InfinityDesk** as the session (where you would pick niri or
   Plasma) and log in.
3. The canvas starts empty. **Super** is the modifier (Mod):
   Super + Enter opens a terminal, Super + Space the app launcher, Super + Shift + E logs
   out again. All controls are listed under [Controls](#controls-provisional).

### Update

```sh
cd InfinityDesk
git pull
./install.sh
```

Then log out and in again.

### Going back to an earlier version

Every release has a tag (`v0.1.0`, `v0.1.1`, ...; the list: `git tag`). To install one:

```sh
cd InfinityDesk
git checkout v0.1.0
./install.sh
```

Then log out and in again. To return to the newest version: `git checkout main`, then
[Update](#update). Settings that only a newer version knows are config errors in an older one:
it says so and uses the defaults until you remove them from `init.lua`.

### Uninstall

```sh
sudo rm /usr/local/bin/infinitydesk /usr/local/bin/infinitydesk-session \
        /usr/share/wayland-sessions/infinitydesk.desktop \
        /usr/share/xdg-desktop-portal/infinitydesk-portals.conf \
        /usr/lib/systemd/user/infinitydesk-session.target
```

Your settings (`~/.config/infinitydesk/`) and the log (`~/.local/state/infinitydesk.log`) stay;
delete them too if you like.

### If something goes wrong

- **Super + Shift + E**, then **Enter** quits InfinityDesk and brings you back to the login screen
  (Super + Shift + E puts a red frame around the screen and asks in the middle; any other key
  stays).
- **Ctrl + Alt + F2** (or F3 ... F6) switches to a text console. Log in there and run
  `pkill infinitydesk` to end it.
- The log of the session is in `~/.local/state/infinitydesk.log`, the one of the session before
  (after a crash, say) in `infinitydesk.log.old`. Please attach it when you report a problem.

### Trying it without installing

Inside your current Wayland session, InfinityDesk opens as a window, and Mod is **Alt**
(the host compositor keeps Super). This is the safest way to look around:

```sh
cargo run --release                  # empty (Mod + Enter opens a terminal)
cargo run --release -- -c firefox    # with a program inside
```

## What works today

- Standalone session on the screen (login manager entry, monitors at their own resolution and
  highest refresh rate, GPU buffers from apps, console switching) or nested as a window
- Several monitors: all show the same canvas, each its own part of it. Keys act on the one with
  the pointer; new windows open there in its sizes. The pointer crosses where monitors touch and
  takes dragged windows along (half stays half, full stays full). Monitors can come and go
  while running; their windows stay on the canvas.
- xdg-shell windows, popups and menus, keyboard, mouse and touchpad, clipboard and drag and drop
  between apps
- Canvas with a dot grid, panning and zooming around the pointer (drawn on the GPU, only
  visible windows are rendered). When a pan ends almost aligned (at 1:1, within a tenth of the
  screen), the view snaps so the windows sit exactly in the screen.
- **Docking:** edges snap together within 15 screen pixels at any zoom level, with a gap
  between the windows, and line up flush (tops or bottoms side by side, left or right edges
  stacked, whichever is closer), so windows of different sizes dock too and there are no offset
  connections. Pushing a window a bit too
  far, onto its neighbor, still docks it at the edge. Spots that are already taken are skipped,
  and windows passing by quickly do not snap.
- **Clusters** move as a whole, split automatically when a window leaves, and merge when they
  touch another window
- **Detaching:** hold a window still for 0.3 s (a blue pulse shows it is unlocked), then drag
  it out of its cluster
- **Marking:** mark several windows (single clicks or a selection box) and pull them out of
  their cluster together; they stay connected among themselves
- **Cluster resize:** a window is half or full the screen's width and height. While dragging,
  the edge follows the pointer between the two; let go, it glides to the closer one (the other
  size once dragged past halfway). Neighbors give or take the space, so
  the cluster stays closed; if they cannot (they would get smaller than half or larger than
  full), or with Shift, the rest of the cluster moves instead. A cluster never comes apart: if
  a neighbor would only touch at a corner afterwards, the window changes size at its other edge;
  if that does not help either, the neighbor moves along with the edge (or nothing changes, if
  there is no room). Grab any window border (a generous
  zone around it shows resize arrows and lights up the edges of the window that will change), or use Mod +
  right-drag (anywhere in the window: pull up and it grows at the top, or shrinks at the bottom
  if it is already full). The direction you pull decides: between two windows, the one
  that can change its size that way does; at a corner, width and height together, or else just
  the one that can. If nothing can change, the window bumps and the pointer shows "not allowed".
- **Screen lock** with swaylock, hyprlock and the like (ext-session-lock): until it unlocks, only
  the lock is shown and gets input. If it crashes, the screen stays locked (black); start
  another one from a text console (`WAYLAND_DISPLAY=wayland-1 swaylock`).
- **Window lists** in bars and docks (wlr-foreign-toplevel-management): they show the windows, go
  to them, close them and make them fullscreen
- **Clipboard:** copy and paste, pasting with the middle mouse button (primary-selection), and
  clipboard history tools like cliphist (data-control)
- **Sandboxes:** programs in Flatpak (security-context) cannot see or steer others: no window list,
  clipboard history, screen lock or bars
- **Screenshots and recordings** with grim, hyprshot, wf-recorder and the like (wlr-screencopy):
  a monitor or a part of it; while the screen is locked, only the lock is seen. **Screen sharing**
  (browsers, OBS) through xdg-desktop-portal-wlr: `install.sh` installs it and
  `infinitydesk-portals.conf`, and the standalone session tells D-Bus and systemd its
  `WAYLAND_DISPLAY`, so portals find it
- **Night light** with wlsunset, the Dux Shell and the like (wlr-gamma-control; standalone only)
- **Focus requests** (xdg-activation): a program with the keyboard can hand it on, e.g. a terminal
  to the browser that opens a link; programs cannot steal the focus on their own. Others only
  mark their window as wanting attention (`urgent`, event `window.urgent`, for bars)
- **Explicit sync** (linux-drm-syncobj; standalone, if the graphics card can): a frame is shown
  only once the program's GPU has finished it. NVIDIA needs this, or games, Chrome/Electron and
  X11 programs flicker; the log says `Explicit sync: on`
- **Frame timing** (presentation-time): programs hear when their frame was on the screen
  (standalone: the moment the graphics card reports), so videos and games run more evenly.
  Pictures can wait until the one before was shown (fifo: games with vsync) or for a time
  (commit-timing: video players); out of sight they go through about once a second
- **VR headsets** (drm-lease; standalone): a headset is no screen of the canvas; a VR runtime
  (Monado, SteamVR) borrows it and draws on it itself
- **Smaller protocols** programs use when they are there: single-pixel-buffer (one-color areas
  without memory, GTK 4), alpha-modifier (see-through pictures), content-type (a program says
  it shows a game or a video; not used yet)
- **Dialogs of other programs** (xdg-foreign): a portal's file dialog (Firefox, Flatpak programs)
  opens as the dialog of the window it is for, in its middle
- **All keys for one program** (keyboard-shortcuts-inhibit): a virtual machine or remote desktop
  gets the shortcuts too while it has the keyboard; Mod + Escape takes them back, or gives them again
  (programs in a sandbox only get them this way)
- **Typing programs** (virtual-keyboard): on-screen keyboards, wtype, a clipboard history that
  pastes with Ctrl+V; their keys count like real ones (shortcuts too) and use their own layout
- **Input methods** (text-input, input-method) like fcitx5 and ibus, e.g. for Japanese or Chinese:
  they get the keys while a text field is active and show their choices under the text cursor
  (above it if there is no room below); shortcuts still work. Not for programs in a sandbox
- **Monitor settings programs** (wlr-output-management): wlr-randr, wdisplays, kanshi and shells see
  the monitors and change resolution, scale, orientation and place, like one more `desk.output`
  until the config is loaded again (nested, only scale and place). Switching a monitor off this
  way is not supported yet
- **Single monitors off and on** (wlr-output-power-management; standalone): wlopm, swayidle and
  shells; off stays off until a program switches it on again, input does not wake it
- **Games and 3D programs** (pointer-constraints, relative-pointer; standalone): they get the plain
  mouse movement and may hold the pointer in place or on their window, only while they have the
  keyboard too (Alt+Tab always gets out) and not while windows are dragged
- **Idle:** hypridle, swayidle and the like learn when nobody is there (ext-idle-notify), unless a
  video player in sight keeps the screen on (idle-inhibit). `desk.screens_off` switches the
  screens off until the next input:
  `swayidle timeout 300 "infinitydesk msg eval 'desk.run(desk.screens_off)'"`
- **Layout templates:** Mod + R opens a menu of templates (whole screen, half | half, a half
  and two quarters, four quarters). Picking one arranges the active window's
  cluster so it fills exactly one screen, shown at 1:1. Click the slot the active window should
  go to (the other windows take the slots closest to where they are), or press the template's
  number. Slots left over are filled by the next windows you open. Other clusters in the way
  move aside (right or down, whichever is shorter), together with what they push along.
- **Another screen size:** when the scale or resolution changes, or a bar comes or goes, open
  windows follow: half stays half, full stays full.
- **New windows** open half the screen wide and as high as the screen, and dock to the active
  window (right of it, else below, left, above; the view follows if there is no room on the
  screen). Click empty space first for a free window: it goes into the left half of the screen.
  So two new windows fill the screen exactly.
- **Fullscreen:** Mod + F (or the app itself, e.g. F11 in a browser) lets a window cover the
  screen; its place in the cluster and the view are restored afterwards. Windows of other
  programs opened meanwhile wait behind it and want attention; its own dialogs come in front
- **Keyboard navigation:** move the focus to the next window in a direction (also into the
  next cluster, the view follows), swap a window with its neighbor, toggle its size between
  half and full (the cluster stays closed), pan and zoom the view, center the active cluster,
  an overview that zooms out until all windows fit, and Alt + Tab through the recently used
  windows
- **Touchpad gestures:** pinch to zoom, three fingers to pan, four fingers for the overview
- **Graphics tablets** (standalone): drawing programs (Krita, GIMP, most GTK and Qt programs)
  get the pen with pressure and tilt and keep it until the tip lifts; for other programs the
  pen is the mouse (tip: left, pen buttons: right and middle). The pointer follows the pen on
  its monitor, and Mod + pen drags windows like the mouse
- **Touchscreens** (standalone): a finger stays with what it touched first; programs get all
  fingers for their own gestures, touching a window or bar focuses it, one finger on the empty
  canvas pans, and a tap in the overview or the template menu chooses
- **Animations:** when a command moves the view or windows (keyboard, templates, fullscreen,
  resize), they glide there instead of jumping
- **Lua configuration** with live reload: keyboard, touchpad, mouse, canvas, gaps, snapping,
  colors, shortcuts, mouse bindings, programs to start and their environment variables, pointer
  theme, window rules, monitors (resolution, refresh rate, scale, orientation), animations
- **Lua scripting:** functions on keys and on events (windows opening, closing, focus, title,
  docking, fullscreen, overview), carrying out any action, looking at and steering windows;
  each call has a time limit, all of Lua a memory limit. Commands from outside (`infinitydesk msg eval '<lua>'`) and an
  event stream for bars (`infinitydesk msg events`)
- wlr-layer-shell, so launchers like fuzzel, bars and wallpaper tools (e.g. awww, swaybg) work;
  the wallpaper stays fixed behind the moving canvas. Windows are laid out beside the space a bar
  reserves and are not drawn in it, also while panning (fullscreen covers it; their menus show)
- **X11 programs** (Steam, older games and tools) through `xwayland-satellite`, if it is
  installed. InfinityDesk claims a free X display for the programs it starts (`DISPLAY`). Only
  programs of your own user get in, and sandboxed apps only with X11 access (see
  `desk.xwayland`).

## Controls (provisional)

Mod is **Super** in the standalone session and **Alt** while running nested (like niri does);
both can be changed in the config (`mod_key`, `mod_key_nested`).
Keyboard shortcuts and the mouse controls marked with * can be changed in the config (see
[Settings](#settings)).

| Action                          | Input                                              |
|---------------------------------|----------------------------------------------------|
| Pan the canvas                  | Left-drag* or scroll on empty space                |
| Pan the canvas over windows     | Mod + middle-drag* (press the wheel)               |
| Zoom around the pointer         | Mod + scroll*                                      |
| Touchpad: zoom                  | Pinch (anywhere)                                   |
| Touchpad: pan the canvas        | Three-finger swipe (anywhere)                      |
| Touchpad: overview              | Four-finger swipe up (open) / down (close)         |
| Move a window and its cluster   | Mod + left-drag* on a window                       |
| Zoom / pan while holding them   | Scroll / press the wheel and move                  |
| Dock windows                    | Drag a window close to another one                 |
| Detach a window from a cluster  | Mod + left-click, hold still briefly, then drag    |
| Mark / unmark a window          | Mod + Shift + click*                               |
| Mark windows with a box         | Mod + Shift + drag* on empty space                 |
| Detach marked windows together  | Hold and drag one of them (as above)               |
| Clear marks                     | Click on empty space                               |
| Resize (neighbors follow)       | Left-drag on a window border (the edges light up)  |
|                                 | or Mod + right-drag* on a window (nearest edges)   |
| Resize, rest of cluster moves   | The same with Shift                                |
| Focus the next window           | Mod + arrow keys                                   |
| Swap with the neighbor          | Mod + Ctrl + arrow keys                            |
| Half / full width or height     | Mod + Shift + arrow keys (moves the right or       |
|                                 | bottom edge: right and down grow, left and up      |
|                                 | shrink)                                            |
| Pan the view                    | Mod + Ctrl + Shift + arrow keys                    |
| Zoom in / out (screen middle)   | Mod + Plus / Mod + Minus                           |
| Center the active cluster       | Mod + C                                            |
| Active cluster to the top left  | Mod + A                                            |
| Overview (all windows)          | Mod + Tab or Mod + O; again to the active window   |
|                                 | (chosen meanwhile by Mod + arrow, or the one       |
|                                 | before) at 1:1, its cluster a gap from the top     |
|                                 | left corner (no active window: back).              |
|                                 | A click on a window (Mod may stay held) goes there |
|                                 | at once; Mod + drag still moves windows            |
| Recently used windows           | Alt + Tab (hold Alt; each Tab goes one further     |
|                                 | back, the view follows; release to choose)         |
| Where a new window goes         | W A S D or the arrow keys (or click an arrow):     |
|                                 | that side of the active window; windows of its     |
|                                 | row (column) there move on. Esc: as without asking |
| Open a terminal (kitty)         | Mod + Enter or Mod + T                             |
| App launcher (fuzzel)           | Mod + Space                                        |
| Close the focused window        | Mod + Q                                            |
|                                 | (then the nearest window docked to it has the      |
|                                 | keyboard, else the one used before)                |
| Arrange the cluster (templates) | Mod + R, then click a slot or press 1–5 (Esc)      |
| Fullscreen on / off             | Mod + F                                            |
| Switch to a text console        | Ctrl + Alt + F1 … F12 (standalone)                 |
| Quit InfinityDesk               | Mod + Shift + E, then Enter (other keys: stay)     |
| Shortcuts back from a program   | Mod + Escape (it asked for all keys, e.g. a        |
|                                 | virtual machine; again: it gets them back)         |

While nested, Mod + Tab and Alt + Tab are the same keys, and the host compositor may keep some
shortcuts for itself (niri keeps Alt + Tab and the three- and four-finger gestures). That is
why the overview is on Mod + O too. To try the recently used windows nested:
`desk.bind("Ctrl+Tab", desk.recent_windows)`.

## Settings

Settings are read from `~/.config/infinitydesk/init.lua` (Lua 5.4; respects
`$XDG_CONFIG_HOME`, and `INFINITYDESK_CONFIG` points to another file). Saving the file applies
it right away, no restart needed. It can be split into modules in the same folder:
`require("keys")` reads `keys.lua` (or `keys/init.lua`) there, and saving a module applies it too.
A mistake in it shows up as a desktop notification (any notification service, as with
`notify-send`) and in the log; the settings before stay (at the start: the defaults).
Everything is optional; these are the defaults:

> **Stable from version 0.1:** settings, actions, functions and events only get added. If one
> is ever renamed or removed, the release before says so, and the old name keeps working
> until then.

```lua
local desk = require("infinitydesk")

desk.input {
  keyboard = {
    -- xkb names; empty means the system layout (`localectl set-x11-keymap`, else US),
    -- e.g. layout = "de", options = "caps:escape"
    xkb = { layout = "", variant = "", model = "", rules = "", options = nil },
    repeat_delay = 200, -- milliseconds before a held key repeats
    repeat_rate = 25,   -- repeats per second
  },
  -- Standalone only (nested, the host compositor sets up touchpad and mouse)
  touchpad = {
    tap = true,              -- tapping clicks
    natural_scroll = true,   -- content follows the fingers
    dwt = true,              -- off while typing
    accel_speed = 0.0,       -- -1 (slow) to 1 (fast)
    accel_profile = "adaptive", -- or "flat"
  },
  mouse = {
    natural_scroll = false,  -- the wheel scrolls the other way round
    left_handed = false,     -- left and right buttons swapped
    accel_speed = 0.0,       -- -1 (slow) to 1 (fast)
    accel_profile = "adaptive", -- or "flat" (the pointer moves as far as the mouse)
  },
  -- What Mod means in shortcuts and mouse bindings: "Super", "Alt" or "Ctrl"
  mod_key = "Super",
  mod_key_nested = "Alt", -- inside another session, where Super belongs to it
}

desk.canvas {
  width = 60000, height = 36000,
  -- over_wallpaper: when the dots show over a wallpaper that covers the screen: "moving" (only
  -- while the view moves, fading in and out), "always" or "never". Without one they always show.
  grid = { spacing = 100, over_wallpaper = "moving" },
  zoom_speed = 1.0, -- scrolling to zoom: 1 is about 14 % per mouse wheel notch
  wheel_pan = 60,   -- screen pixels a mouse wheel notch moves the view on empty space
}

desk.layout {
  gaps = 16,          -- space between windows and around the screen
  titlebars = false,  -- true: programs draw their own titlebar; else those that can leave it out
  border = 3,         -- frame around the active window in screen pixels (0: none)
  corner_radius = 0,  -- how round window corners are, in canvas pixels (0: square)
  -- A new window waits and asks on which side of the active window it goes (see Controls).
  -- Not dialogs, windows with a fixed size (splash screens), window rules below that open them
  -- free or fullscreen, nor while no window is active.
  ask_placement = true,
}

desk.snapping {
  threshold = 15, -- screen pixels within which edges snap together
  hold_ms = 300,  -- hold a window still this long to pull it out of its cluster
  view = true,    -- after panning, the view snaps into the windows' grid if almost aligned
}

-- How long the view and windows glide when a command moves them (focus, centering, overview,
-- templates, fullscreen, snapping, swapping, neighbors making room, docking); 0 = they jump.
-- Panning, zooming and dragging by hand always follow at once.
desk.animation { duration_ms = 250 }

-- "#rrggbb" or "#rrggbbaa"; accent is used for selected windows, lit edges and the template
-- menu, border for the frame around the active window
desk.colors { background = "#1a1a1f", grid = "#474752", accent = "#59a6ff", border = "#b8bcc84d" }

-- Shortcuts: the built-in ones (see Controls) stay unless you change or remove them. If two
-- bindings fit a key press (e.g. "Alt+F" and "Mod+F" with Mod = Alt), the later one wins.
-- Modifiers: Mod (Super, or Alt while nested), Super, Alt, Ctrl, Shift. Keys are xkb names
-- in any case ("T", "Return", "F11", "space", "Print", ...). Shift+Q means the Q key.
-- Actions: desk.spawn("command line"), desk.close_window, desk.fullscreen, desk.layout_menu,
-- desk.focus(dir), desk.swap(dir), desk.resize(dir), desk.pan(dir) with dir "left", "right",
-- "up" or "down", desk.zoom_in, desk.zoom_out, desk.center, desk.align, desk.overview,
-- desk.recent_windows, desk.screens_off, desk.toggle_shortcuts_inhibit, desk.quit
desk.bind("Mod+B", desk.spawn("firefox"))
desk.bind("Mod+L", desk.focus("right"))
-- desk.unbind removes every binding of that key press ("Super+Tab" also removes "Mod+Tab").
desk.unbind("Mod+Tab")

-- Mouse buttons (MouseLeft, MouseRight, MouseMiddle, MouseBack, MouseForward) take
-- desk.drag_move (a cluster; on empty space the view), desk.drag_resize (Shift held: the rest
-- of the cluster moves along), desk.drag_select (mark a window; on empty space a box) or
-- desk.drag_pan (the view, also over windows).
-- Scroll (wheel or two fingers) takes desk.scroll_zoom. Without a modifier, they only act on
-- empty space. Built in: MouseLeft and Mod+MouseLeft drag_move, Mod+MouseRight and
-- Mod+Shift+MouseRight drag_resize, Mod+Shift+MouseLeft drag_select, Mod+MouseMiddle drag_pan,
-- Mod+Scroll scroll_zoom.
desk.bind("Mod+MouseBack", desk.drag_resize)
desk.unbind("Mod+MouseRight")

-- Programs started once with InfinityDesk (after the one given with -c)
desk.spawn_at_startup("awww-daemon")
desk.spawn_at_startup("waybar")

-- Environment variables for every program started from InfinityDesk
desk.env { QT_QPA_PLATFORM = "wayland", MOZ_ENABLE_WAYLAND = "1" }

-- Pointer theme and size (also passed to programs as XCURSOR_THEME / XCURSOR_SIZE).
-- Unset: XCURSOR_THEME / XCURSOR_SIZE, else the GNOME/GTK desktop settings.
desk.cursor { theme = "Adwaita", size = 24 }

-- X11 programs connect through the socket file in /tmp/.X11-unix. abstract_socket = true lets them
-- also use the abstract socket (some containers that share the network but not /tmp/.X11-unix
-- need it), but then sandboxed apps with network access (Flatpak) reach X11 programs too, even
-- without X11 access. Read at the start.
desk.xwayland { abstract_socket = false }

-- Window rules: for windows whose app id and/or title match (regular expressions, searched like
-- in niri), when they open. Every matching rule counts, later ones win.
-- width / height: "half" or "full" the screen (usual: half wide, full high)
-- open_fullscreen: open in fullscreen (Mod+F leaves it, back to its place)
-- dock = false: open free in the middle of the screen (its own size) instead of docking
desk.window_rule { match = { app_id = "^firefox$" }, width = "full" }
desk.window_rule { match = { app_id = "^mpv$" }, open_fullscreen = true }
desk.window_rule { match = { app_id = "pavucontrol" }, dock = false }

-- Monitors; without a name for every monitor (names like "DP-2" are in the log). Changes apply
-- right away. Nested, only the scale counts.
desk.output {
  name = "DP-2",
  mode = "2560x1440@144", -- resolution and refresh rate (Hz); usual: its own resolution at the
                          -- highest refresh rate. Without "@...": the highest at that resolution
  scale = 1.5,            -- 0.5 to 4, e.g. for high resolution screens
  transform = "normal",   -- turned: "90", "180", "270", mirrored: "flipped", "flipped-90", ...
  position = { x = 0, y = 0 }, -- where it stands beside the others, in logical pixels; without
                          -- it: to the right of them. The pointer crosses where they touch
}

-- Scripting: functions on keys and on events; desk.run carries out any key action right away.
-- The Lua state stays loaded until the file changes, so variables keep their values between
-- calls. print() writes to InfinityDesk's log. A function running longer than 100 ms is
-- stopped (loading the file: 1.5 s), also inside pcall, and Lua gets at most 256 MiB of
-- memory. os.execute and io.popen are refused (they would stop the desktop until the program
-- ends; start programs with desk.spawn), and so is os.exit. That guards against mistakes, not
-- against everything: the time is checked between Lua steps, so one long call into Lua's own
-- library is not stopped halfway (string.find with a pattern like ("a*"):rep(20) on a long
-- text can take minutes), and reading from a pipe or a slow file with io waits too.
desk.bind("Mod+G", function()
  desk.run(desk.spawn("kitty"))
  desk.run(desk.center)
end)
-- A window is a table { id, app_id, title, x, y, width, height, focused, fullscreen, urgent,
-- cluster, output } (x, y: its top-left corner on the canvas; cluster: a number windows docked
-- together share; output: the name of its monitor).
local id = desk.on("window.open", function(w)
  if w.app_id == "mpv" then desk.run(desk.fullscreen) end
end)
desk.off(id) -- stops listening again
-- Looking at and steering windows (the functions return false if the window is gone):
desk.bind("Mod+B", function()
  for _, w in ipairs(desk.windows()) do print(w.id, w.app_id, w.x, w.y) end
  local f = desk.focused() -- nothing when no window is active
  if f then desk.window_move(f.id, f.x + 500, f.y) end -- moves its whole cluster, gliding
end)
-- desk.window_focus(id) focuses a window and brings it into view, desk.window_close(id) closes it.
-- Monitors are tables { name, x, y, width, height, scale, focused, view = { x, y, zoom } }
-- (x, y: where they stand; focused: the one the pointer is on; view: what it shows of the
-- canvas). Keys act on that one; desk.focus_output makes another one the current one.
desk.bind("Mod+Period", function()
  for _, o in ipairs(desk.outputs()) do
    if not o.focused then return desk.focus_output(o.name) end
  end
end)
-- desk.binds() lists the shortcuts in effect, e.g. { keys = "Super+Shift+Left",
-- action = "resize", arg = "left" } ("function" for Lua functions).
-- Keyboard layouts (from desk.input's xkb layout, e.g. "us,de"): desk.keyboard_layouts() is
-- { names = { "English (US)", "German" }, current = 1 }; desk.set_keyboard_layout(2) switches.
-- These and desk.run work only inside functions given to desk.on and desk.bind.
-- The other way round, settings, desk.bind, desk.unbind and desk.spawn_at_startup work only
-- while the file is read (later they give an error; change the file instead).
-- Events and what the function gets: window.open (w), window.close (w), window.focus (w, or
-- nothing when no window is active), window.title (w; title or app_id changed),
-- window.fullscreen (w, on), window.urgent (w, on; it wants attention), cluster.dock (w, w),
-- cluster.undock (w), view.overview (on),
-- output.changed (; monitors connected, disconnected or with other settings),
-- output.focus (; another monitor is the current one),
-- config.reloaded (), config.error (message; the changed config has an error, its settings
-- stay), keyboard.layout (; another layout is active), desk.start ()
```

From outside, e.g. from a terminal or a bar inside InfinityDesk, `infinitydesk msg eval` runs Lua
code in the running config (with `desk` at hand, same time limit) and prints what it returns as
JSON, one line per value. Errors go to stderr with exit code 1.

```sh
infinitydesk msg eval 'return desk.windows()'   # [{"id":1,"app_id":"kitty",...}]
infinitydesk msg eval 'desk.run(desk.overview)'
infinitydesk msg events                         # for bars, see below
```

`infinitydesk msg events` keeps running and prints one line of JSON per event, the same events
as `desk.on`: `{"event":"window.focus","windows":[{"id":1,"app_id":"kitty",...}]}` (with
`"on":true/false` where the event has it). It starts with the current state: a `state` line
with all windows, then `view.overview` saying whether the overview is open. A program that stops
reading is dropped.

Programs started inside InfinityDesk find it through `$INFINITYDESK_SOCKET`.

### Shells

Desktop shells (bar, launcher, notifications, lock screen) use the standard Wayland protocols,
so many run without changes. What is particular to InfinityDesk:

- There are no workspaces. Windows docked together form a cluster (`cluster` in the window
  tables); `desk.window_focus(id)` goes to one, `desk.run(desk.overview)` shows them all.
- A shell recognizes InfinityDesk by `$INFINITYDESK_SOCKET`, follows `msg events` and asks or
  acts through `msg eval` (`desk.windows()`, `desk.outputs()`, `desk.binds()`,
  `desk.keyboard_layouts()`, `desk.run(desk.quit)`, `desk.run(desk.screens_off)`).
- Start it with `desk.spawn_at_startup`, or as a systemd service with
  `systemctl --user add-wants infinitydesk-session.target <name>.service` (standalone only).

A mistake (a typo in a setting name, a wrong type, a value out of range) is logged with the
setting, file and line. At startup the defaults are used instead; while running, the previous
settings stay. If the canvas gets smaller, clusters outside it move back in as a whole.

## Roadmap

- **More Lua:** maybe a converter for niri configs later
- **Final default controls**, configurable gestures
- Visual polish: cluster outlines, decorations

## Development

```sh
cargo run                            # nested, empty
cargo test                           # the pure logic (canvas, clusters, resize, layouts, config,
                                     # scripting) and the end-to-end tests without a screen
```

`infinitydesk --headless` runs without a screen: one made-up 1920×1080 output (`--headless 2`: two,
with the size from `desk.output`), nothing is drawn.
The end-to-end tests in `tests/headless.rs` start it like that, each in a folder of its own,
open test windows that behave like real programs (drawn in the size they are asked for) and
check the results through `infinitydesk msg`. They need no GPU, display or input devices, so
they run anywhere, also on GitHub.

Every push is checked on GitHub the same way as before a commit: `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings` and `cargo test`.

Started inside a session (`WAYLAND_DISPLAY` or `DISPLAY` set), InfinityDesk opens as a window
there. Started from a text console, it takes over the screen and the input devices:
`exec target/release/infinitydesk 2> ~/infinitydesk.log`. With `exec`, the console's shell
becomes InfinityDesk: should it crash, the console logs out instead of showing a shell that is
logged in, which would get past the screen lock (the login screen and the session script do
this already). It uses the first graphics card with a monitor connected
(`INFINITYDESK_DRM_DEVICE=/dev/dri/cardN` picks one) and all monitors on it. The pointer image comes
from `desk.cursor` in the config, else from `XCURSOR_THEME` and `XCURSOR_SIZE`, else from the
desktop settings GTK programs use (`gsettings get org.gnome.desktop.interface cursor-theme`).

## Code overview

| File              | Purpose                                                       |
|-------------------|---------------------------------------------------------------|
| `src/canvas.rs`   | Canvas, viewport and zoom (pure logic, tested)                |
| `src/cluster.rs`  | Cluster membership, docking and snapping (pure logic, tested) |
| `src/resize.rs`   | Resizing inside a cluster (pure logic, tested)                |
| `src/screencopy.rs` | Screenshots and recordings                                  |
| `src/idle.rs`     | Idle programs, switching screens off                          |
| `src/layout.rs`   | Layout templates and their menu (pure logic, tested)          |
| `src/arrange.rs`  | Applying templates and fullscreen to windows                  |
| `src/navigate.rs` | Keyboard navigation and the overview (direction search tested)|
| `src/grabs.rs`    | Pointer drags: move, detach, resize, select, pan              |
| `src/input.rs`    | Keyboard shortcuts and mouse handling                         |
| `src/tablet.rs`   | Graphics tablets: the pen for drawing programs or as the mouse|
| `src/touch.rs`    | Touchscreens                                                  |
| `src/render.rs`   | What gets drawn: windows, layers, dot grid, outlines          |
| `src/state.rs`    | Compositor state                                              |
| `src/focus.rs`    | Who gets the keyboard                                         |
| `src/monitor.rs`  | The monitors, each with its own view of the canvas            |
| `src/config.rs`   | Settings from the Lua config (tested)                         |
| `src/script.rs`   | Lua scripting: events, actions, windows, time limits, JSON    |
| `src/ipc.rs`      | `infinitydesk msg`: commands from outside over a socket       |
| `src/winit.rs`    | Nested backend                                                |
| `src/udev.rs`     | Standalone backend: screen, GPU, input devices, consoles      |
| `src/headless.rs` | Without a screen, for the end-to-end tests                    |
| `src/test_input.rs` | Made-up mouse, keyboard, pen and touchscreen for the tests  |
| `src/cursor.rs`   | The pointer image (standalone)                                |
| `src/xwayland.rs` | X11 programs through xwayland-satellite                       |
| `src/handlers/`   | Wayland protocol handlers                                     |
| `tests/headless.rs` | End-to-end tests: windows, events, scripts, `msg`           |

## License

GPL-3.0, see [LICENSE](LICENSE).
