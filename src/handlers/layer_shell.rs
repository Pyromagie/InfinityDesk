//! wlr-layer-shell: launchers (fuzzel), bars, wallpapers. They live on the screen, not on the canvas.

use std::cell::Cell;

use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    desktop::{LayerSurface, WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    wayland::{
        compositor::with_states,
        shell::wlr_layer::{
            KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
            WlrLayerShellHandler, WlrLayerShellState,
        },
        shell::xdg::PopupSurface,
    },
};

use crate::InfinityDesk;

/// Whether a layer surface was on the screen at its last commit.
struct Shown(Cell<bool>);

impl WlrLayerShellHandler for InfinityDesk {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        // On the monitor it asks for (if still connected), else on the current one.
        let wanted = (output.as_ref().and_then(Output::from_resource))
            .filter(|wanted| self.monitor.outputs().any(|o| o == wanted));
        match wanted.as_ref().or(self.monitor.output.as_ref()) {
            Some(output) => layer_map_for_output(output)
                .map_layer(&LayerSurface::new(surface, namespace))
                .unwrap(),
            None => surface.send_close(),
        }
    }

    /// A menu of a bar: it is attached to the bar only now.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let outputs: Vec<Output> = self.monitor.outputs().cloned().collect();
        for output in &outputs {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
                drop(map);
                self.update_area(output);
            }
        }

        if self.layer_focus.as_ref() == Some(surface.wl_surface()) {
            self.layer_focus = None;
        }
        // The keyboard goes back to the active window (e.g. after the launcher closed).
        self.refocus();
    }
}

impl InfinityDesk {
    /// Bars reserve a part of the screen: windows are laid out beside it.
    fn update_area(&mut self, output: &Output) {
        let area = layer_map_for_output(output).non_exclusive_zone();
        let Some(i) = self.monitor.position(output) else {
            return;
        };
        self.on_monitor(i, |state| {
            if state.monitor.canvas.area() != area {
                state.monitor.canvas.set_area(area);
                state.fit_fullscreen();
            }
        });
    }

    /// Must be called on every commit: arranges layer surfaces and sends their initial configure.
    pub fn handle_layer_commit(&mut self, surface: &WlSurface) {
        let Some(output) = self.layer_output(surface) else {
            return;
        };
        let mut map = layer_map_for_output(&output);
        let Some(layer) = map
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .cloned()
        else {
            return;
        };
        map.arrange();
        drop(map);
        self.update_area(&output);

        let shown = with_renderer_surface_state(surface, |s| s.buffer().is_some()) == Some(true);
        let was = with_states(surface, |states| {
            states
                .data_map
                .insert_if_missing(|| Shown(Cell::new(false)));
            states.data_map.get::<Shown>().unwrap().0.replace(shown)
        });
        let initial_configure_sent = with_states(surface, |states| {
            let data = states.data_map.get::<LayerSurfaceData>().unwrap();
            data.lock().unwrap().initial_configure_sent
        });
        // Just hidden (no buffer), it starts over: the first configure answers its next commit.
        if !initial_configure_sent && !(was && !shown) {
            layer.layer_surface().send_configure();
        }
        // One that takes the keyboard on a click also gets it when it appears (like niri and
        // Hyprland; launchers such as lxqt-runner rely on it).
        let appeared = shown && !was;
        let on_demand =
            layer.cached_state().keyboard_interactivity == KeyboardInteractivity::OnDemand;
        if appeared && on_demand {
            self.layer_focus = Some(surface.clone());
        }
        // It may want the keyboard now, or no longer.
        if self.layer_focus.as_ref() == Some(surface) && !layer.can_receive_keyboard_focus() {
            self.layer_focus = None;
        }
        self.refocus();
    }
}
