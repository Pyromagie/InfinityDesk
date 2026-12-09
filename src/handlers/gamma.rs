//! wlr-gamma-control: a night light (wlsunset, the Dux Shell) changes the color curve of a
//! monitor. Only standalone, where the graphics card does it; one program per monitor.

use std::{fs::File, os::unix::fs::FileExt};

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::gamma_control::v1::server::{
            zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1 as Manager},
            zwlr_gamma_control_v1::{self, ZwlrGammaControlV1 as Control},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId},
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{InfinityDesk, state::trusted};

/// User data of the global and its objects.
pub struct GammaData;

/// A program that sets the color curve of a monitor.
pub struct Gamma {
    output: Output,
    control: Control,
    /// What it set last (red, green, blue one after the other), to set it again after another
    /// console was shown.
    pub table: Option<Vec<u16>>,
}

impl GlobalDispatch2<Manager, InfinityDesk> for GammaData {
    fn bind(
        &self,
        _: &mut InfinityDesk,
        _: &DisplayHandle,
        _: &Client,
        manager: New<Manager>,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        data_init.init(manager, GammaData);
    }

    fn can_view(&self, client: &Client) -> bool {
        trusted(client)
    }
}

impl Dispatch2<Manager, InfinityDesk> for GammaData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        _: &Manager,
        request: zwlr_gamma_control_manager_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request else {
            return;
        };
        let control = data_init.init(id, GammaData);
        let output = Output::from_resource(&output);
        let taken = |o: &Output| state.gamma.iter().any(|g| &g.output == o);
        let size = (output.as_ref())
            .filter(|o| !taken(o))
            .and_then(|o| state.gamma_size(o));
        match (output, size) {
            (Some(output), Some(size)) => {
                control.gamma_size(size);
                state.gamma.push(Gamma {
                    output,
                    control,
                    table: None,
                });
            }
            _ => control.failed(),
        }
    }
}

impl Dispatch2<Control, InfinityDesk> for GammaData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        control: &Control,
        request: zwlr_gamma_control_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
        let zwlr_gamma_control_v1::Request::SetGamma { fd } = request else {
            return;
        };
        let Some(i) = state.gamma.iter().position(|g| &g.control == control) else {
            return;
        };
        let output = state.gamma[i].output.clone();
        let size = state.gamma_size(&output).unwrap_or(0) as usize;
        // Only a file of exactly three curves of 16-bit values (a pipe could keep us waiting).
        let file = File::from(fd);
        let len = 3 * 2 * size;
        let fits = file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == len as u64);
        let mut bytes = vec![0; len];
        if !fits || file.read_exact_at(&mut bytes, 0).is_err() {
            let error = zwlr_gamma_control_v1::Error::InvalidGamma;
            return control.post_error(error, "the gamma table has the wrong size");
        }
        let table: Vec<u16> = (bytes.chunks(2))
            .map(|b| u16::from_ne_bytes([b[0], b[1]]))
            .collect();
        if let Err(err) = state.set_gamma(&output, Some(&table)) {
            tracing::warn!("Setting the color curve of {} failed: {err}", output.name());
            state.end_gamma(control);
            return control.failed();
        }
        state.gamma[i].table = Some(table);
    }

    fn destroyed(&self, state: &mut InfinityDesk, _: ClientId, control: &Control) {
        state.end_gamma(control);
    }
}

impl Gamma {
    pub fn output(&self) -> &Output {
        &self.output
    }
}

impl InfinityDesk {
    /// The program is done: the color curve is straight again.
    fn end_gamma(&mut self, control: &Control) {
        if let Some(i) = self.gamma.iter().position(|g| &g.control == control) {
            let gamma = self.gamma.remove(i);
            if gamma.table.is_some() {
                let _ = self.set_gamma(&gamma.output, None);
            }
        }
    }

    /// A monitor is gone: its night light ends.
    pub fn fail_gamma(&mut self, output: &Output) {
        self.gamma.retain(|g| {
            if &g.output == output {
                g.control.failed();
            }
            &g.output != output
        });
    }
}
