use smithay::{
    backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state},
    reexports::wayland_server::{
        Client, Resource,
        protocol::{wl_buffer, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
            add_blocker, add_pre_commit_hook, get_parent, is_sync_subsurface, with_states,
        },
        drm_syncobj::DrmSyncobjCachedState,
        shm::{ShmHandler, ShmState},
    },
};

use crate::{InfinityDesk, state::ClientState};

impl CompositorHandler for InfinityDesk {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    /// Explicit sync (standalone): a frame is taken only once the program's GPU has finished
    /// drawing it, else it would show half drawn (flicker, mostly with NVIDIA).
    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let acquire = with_states(surface, |states| {
                let mut cached = states.cached_state.get::<DrmSyncobjCachedState>();
                cached.pending().acquire_point.clone()
            });
            let (Some(Ok((blocker, source))), Some(client)) = (
                acquire.map(|point| point.generate_blocker()),
                surface.client(),
            ) else {
                return;
            };
            let waiting = state.loop_handle.insert_source(source, move |_, _, state| {
                let dh = state.display_handle.clone();
                state
                    .client_compositor_state(&client)
                    .blocker_cleared(state, &dh);
                state.wake();
                Ok(())
            });
            if waiting.is_ok() {
                add_blocker(surface, blocker);
            }
        });
    }

    /// A client committed new surface state.
    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);

        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            // A shown window without a picture was hidden by its program (to the tray, say): it
            // goes as if closed and is placed anew when it shows again. Its next commit starts
            // over (smithay forgot its configures), so nothing more is answered now.
            let shown = (self.space.elements())
                .find(|w| w.toplevel().unwrap().wl_surface() == surface)
                .cloned();
            let hidden = with_renderer_surface_state(surface, |s| s.buffer().is_none());
            if let Some(window) = shown
                && hidden.unwrap_or(true)
            {
                self.take_out(&window);
                self.unplaced.push(window);
                return;
            }
            if let Some(window) = self.window_for_surface(&root) {
                window.on_commit();
                self.place_resized(&window, false);
            }
        }

        // The dragged picture moves along with what the program says.
        if let Some((icon, offset)) = &mut self.dnd_icon
            && icon == surface
        {
            *offset += with_states(icon, |states| {
                let mut attributes = states.cached_state.get::<SurfaceAttributes>();
                attributes.current().buffer_delta.take().unwrap_or_default()
            });
        }

        self.handle_xdg_commit(surface);
        self.handle_layer_commit(surface);
        self.place_if_pending(surface);
    }
}

impl BufferHandler for InfinityDesk {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for InfinityDesk {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}
