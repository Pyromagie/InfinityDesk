//! wlr-output-power-management: idle programs and shells switch single monitors off and on
//! (swayidle with `wlopm`, the Dux Shell). Off stays off until a program switches it on again;
//! input does not wake it. Not nested: the screen is not ours there.

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::output_power_management::v1::server::{
            zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1 as Manager},
            zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1 as Power},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId,
        },
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{InfinityDesk, state::trusted};

/// User data of the global, the manager and its objects.
pub struct OutputPowerData;

impl GlobalDispatch2<Manager, InfinityDesk> for OutputPowerData {
    fn bind(
        &self,
        _: &mut InfinityDesk,
        _: &DisplayHandle,
        _: &Client,
        manager: New<Manager>,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        data_init.init(manager, OutputPowerData);
    }

    fn can_view(&self, client: &Client) -> bool {
        trusted(client)
    }
}

impl Dispatch2<Manager, InfinityDesk> for OutputPowerData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        _: &Manager,
        request: zwlr_output_power_manager_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request else {
            return;
        };
        let power = data_init.init(id, OutputPowerData);
        let output = Output::from_resource(&output).filter(|o| state.monitor.position(o).is_some());
        match output {
            Some(output) if state.udev.is_some() || state.headless => {
                power.mode(match state.powered_off.contains(&output) {
                    true => Mode::Off,
                    false => Mode::On,
                });
                state.output_powers.push((power, output));
            }
            _ => power.failed(),
        }
    }
}

impl Dispatch2<Power, InfinityDesk> for OutputPowerData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        power: &Power,
        request: zwlr_output_power_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
        let zwlr_output_power_v1::Request::SetMode { mode } = request else {
            return;
        };
        let WEnum::Value(mode) = mode else {
            let error = zwlr_output_power_v1::Error::InvalidMode;
            return power.post_error(error, "unknown mode");
        };
        let Some((_, output)) = state.output_powers.iter().find(|(p, _)| p == power) else {
            return;
        };
        let output = output.clone();
        let off = state.powered_off.contains(&output);
        match mode {
            Mode::Off if !off => state.power_off(&output),
            Mode::On if off => state.power_on(&output),
            _ => return,
        }
        for (power, _) in state.output_powers.iter().filter(|(_, o)| o == &output) {
            power.mode(mode);
        }
    }

    fn destroyed(&self, state: &mut InfinityDesk, _: ClientId, power: &Power) {
        state.output_powers.retain(|(p, _)| p != power);
    }
}

impl InfinityDesk {
    fn power_off(&mut self, output: &Output) {
        self.powered_off.push(output.clone());
        self.darken_screen(output);
        // Nothing to copy from it, and the screen lock does not wait for it.
        self.fail_copies(Some(output));
        self.confirm_lock();
    }

    fn power_on(&mut self, output: &Output) {
        self.powered_off.retain(|o| o != output);
        self.redraw_all = true;
        self.wake_screens();
    }

    /// A monitor is gone: the programs switching it are told.
    pub fn forget_output_power(&mut self, output: &Output) {
        self.powered_off.retain(|o| o != output);
        self.output_powers.retain(|(power, o)| {
            if o == output {
                power.failed();
            }
            o != output
        });
    }
}
