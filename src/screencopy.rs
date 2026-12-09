//! wlr-screencopy: screenshot and recording programs (grim, hyprshot, wf-recorder) copy what a
//! monitor shows, or a part of it. The copy is made the next time the monitor is drawn.

use std::{
    error::Error,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, ExportMem, Offscreen,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
        },
    },
    output::Output,
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1 as Frame},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1 as Manager},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_shm},
        },
    },
    utils::{Clock, Logical, Monotonic, Physical, Rectangle, Size},
    wayland::{
        Dispatch2, GlobalDispatch2,
        shm::{with_buffer_contents, with_buffer_contents_mut},
    },
};

use crate::{InfinityDesk, monitor::screen_size, render::DeskElement, state::trusted};

/// Version 3 announces when all buffer kinds are listed.
pub const VERSION: u32 = 3;

/// User data of the global and the manager.
pub struct ScreencopyData;

/// What a frame copies.
pub struct FrameData {
    output: Output,
    /// In the monitor's own pixels, as it is wired (before turning it).
    region: Rectangle<i32, Physical>,
    cursor: bool,
    used: AtomicBool,
}

/// A copy waiting for the next time its monitor is drawn.
pub struct Copy {
    frame: Frame,
    buffer: WlBuffer,
    /// Only once something changed (recording).
    with_damage: bool,
}

impl GlobalDispatch2<Manager, InfinityDesk> for ScreencopyData {
    fn bind(
        &self,
        _: &mut InfinityDesk,
        _: &DisplayHandle,
        _: &Client,
        manager: New<Manager>,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        data_init.init(manager, ScreencopyData);
    }

    fn can_view(&self, client: &Client) -> bool {
        trusted(client)
    }
}

impl Dispatch2<Manager, InfinityDesk> for ScreencopyData {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        _: &Manager,
        request: zwlr_screencopy_manager_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, InfinityDesk>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, logical) = match request {
            Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => (frame, overlay_cursor, output, None),
            Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } if width > 0 && height > 0 => (
                frame,
                overlay_cursor,
                output,
                Some(Rectangle::new((x, y).into(), (width, height).into())),
            ),
            // An empty or negative area (smithay's Size does not allow negative ones).
            Request::CaptureOutputRegion { frame, .. } => {
                data_init.init(frame, None).failed();
                return;
            }
            _ => return,
        };
        let output = Output::from_resource(&output).filter(|o| state.monitor.position(o).is_some());
        let region = output.as_ref().and_then(|output| {
            let whole = Rectangle::from_size(screen_size(output));
            let logical = logical.map_or(Some(whole), |r| r.intersection(whole))?;
            Some(raw_region(output, logical)).filter(|r| !r.is_empty())
        });
        let (Some(output), Some(region)) = (output, region) else {
            let frame = data_init.init(frame, None);
            frame.failed();
            return;
        };
        let frame = data_init.init(
            frame,
            Some(FrameData {
                output,
                region,
                cursor: cursor != 0,
                used: AtomicBool::new(false),
            }),
        );
        let (w, h) = (region.size.w as u32, region.size.h as u32);
        frame.buffer(wl_shm::Format::Xrgb8888, w, h, w * 4);
        if frame.version() >= 3 {
            frame.buffer_done();
        }
    }
}

impl Dispatch2<Frame, InfinityDesk> for Option<FrameData> {
    fn request(
        &self,
        state: &mut InfinityDesk,
        _: &Client,
        frame: &Frame,
        request: zwlr_screencopy_frame_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, InfinityDesk>,
    ) {
        use zwlr_screencopy_frame_v1::{Error as E, Request};
        let (buffer, with_damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        let Some(data) = self else {
            return;
        };
        if data.used.swap(true, Ordering::Relaxed) {
            return frame.post_error(E::AlreadyUsed, "the frame was copied already");
        }
        let size = data.region.size;
        let fits = with_buffer_contents(&buffer, |_, _, b| {
            let wanted = (wl_shm::Format::Xrgb8888, size.w, size.h, size.w * 4);
            (b.format, b.width, b.height, b.stride) == wanted
        });
        if !fits.unwrap_or(false) {
            return frame.post_error(E::InvalidBuffer, "the buffer does not fit");
        }
        // Nothing is drawn: without a screen, or switched off.
        if state.headless || state.screens_off || state.powered_off.contains(&data.output) {
            return frame.failed();
        }
        state.screencopies.push(Copy {
            frame: frame.clone(),
            buffer,
            with_damage,
        });
    }
}

/// A part of a monitor (logical, as programs see it) in its own pixels as it is wired.
fn raw_region(output: &Output, logical: Rectangle<i32, Logical>) -> Rectangle<i32, Physical> {
    let scale = output.current_scale().fractional_scale();
    let transform = output.current_transform();
    let turned = transform.transform_size(output.current_mode().unwrap().size);
    let physical = logical.to_f64().to_physical_precise_round(scale);
    transform.invert().transform_rect_in(physical, &turned)
}

impl InfinityDesk {
    /// Copies that wait for a monitor that is gone (or for none, all) fail.
    pub fn fail_copies(&mut self, output: Option<&Output>) {
        self.screencopies.retain(|copy| {
            let data = copy
                .frame
                .data::<Option<FrameData>>()
                .and_then(Option::as_ref);
            let stays = output.is_some() && data.is_some_and(|d| Some(&d.output) != output);
            if !stays {
                copy.frame.failed();
            }
            stays
        });
    }
}

/// The monitor `output` was just drawn with `elements` (the first `cursor` of them are the pointer):
/// copies waiting for it are made now; those that wait for a change only if `changed`. Whether
/// one was made (the renderer then drew elsewhere).
pub fn make_copies(
    copies: &mut Vec<Copy>,
    renderer: &mut GlesRenderer,
    output: &Output,
    elements: &[DeskElement],
    cursor: usize,
    background: [f32; 4],
    changed: bool,
) -> bool {
    let mut made = false;
    copies.retain(|copy| {
        let Some(data) = copy
            .frame
            .data::<Option<FrameData>>()
            .and_then(Option::as_ref)
        else {
            return false;
        };
        if !copy.frame.is_alive() {
            return false;
        }
        if &data.output != output || (copy.with_damage && !changed) {
            return true;
        }
        made = true;
        let elements = match data.cursor {
            true => elements,
            false => &elements[cursor..],
        };
        match copy_into(
            renderer,
            output,
            elements,
            background,
            data.region,
            &copy.buffer,
        ) {
            Ok(()) => {
                let (w, h) = (data.region.size.w as u32, data.region.size.h as u32);
                copy.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if copy.with_damage {
                    copy.frame.damage(0, 0, w, h);
                }
                let time: Duration = Clock::<Monotonic>::new().now().into();
                let secs = time.as_secs();
                copy.frame
                    .ready((secs >> 32) as u32, secs as u32, time.subsec_nanos());
            }
            Err(err) => {
                tracing::warn!("A screenshot failed: {err}");
                copy.frame.failed();
            }
        }
        false
    });
    made
}

/// Draws the monitor again into a picture of its own and copies `region` of it into `buffer`.
fn copy_into(
    renderer: &mut GlesRenderer,
    output: &Output,
    elements: &[DeskElement],
    background: [f32; 4],
    region: Rectangle<i32, Physical>,
    buffer: &WlBuffer,
) -> Result<(), Box<dyn Error>> {
    let size = output.current_mode().ok_or("no mode")?.size;
    let scale = output.current_scale().fractional_scale();
    let mut texture: GlesTexture =
        renderer.create_buffer(Fourcc::Xrgb8888, Size::from((size.w, size.h)))?;
    let mut target = renderer.bind(&mut texture)?;
    let mut tracker = OutputDamageTracker::new(size, scale, output.current_transform());
    tracker
        .render_output(renderer, &mut target, 0, elements, background)
        .map_err(|e| format!("{e:?}"))?;
    let area = Rectangle::new(
        (region.loc.x, region.loc.y).into(),
        (region.size.w, region.size.h).into(),
    );
    let mapping = renderer.copy_framebuffer(&target, area, Fourcc::Xrgb8888)?;
    drop(target);
    let pixels = renderer.map_texture(&mapping)?;
    let row = region.size.w as usize * 4;
    with_buffer_contents_mut(buffer, |ptr, len, data| {
        let (offset, stride) = (data.offset as usize, data.stride as usize);
        if offset + stride * (region.size.h as usize - 1) + row > len
            || pixels.len() < row * region.size.h as usize
        {
            return Err("the buffer is too small");
        }
        for y in 0..region.size.h as usize {
            let from = &pixels[y * row..(y + 1) * row];
            // Safety: within the pool, checked above; the program may change it meanwhile, which
            // only spoils its own picture.
            unsafe {
                std::ptr::copy_nonoverlapping(from.as_ptr(), ptr.add(offset + y * stride), row)
            };
        }
        Ok(())
    })??;
    Ok(())
}
