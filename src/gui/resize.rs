//! Coalesce Linux resize bursts before eframe reconfigures the wgpu surface.
use eframe::UserEvent;
use std::time::{Duration, Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{DeviceEvent, DeviceId, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::WindowId,
};

const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);

pub(super) fn run_native(
    name: &str,
    options: eframe::NativeOptions,
    creator: eframe::AppCreator<'_>,
) -> eframe::Result {
    let events = EventLoop::<UserEvent>::with_user_event().build()?;
    let mut app = App {
        inner: eframe::create_native(name, options, creator, &events),
        resize: Resize::default(),
    };
    events.run_app(&mut app)?;
    Ok(())
}

struct App<'a> {
    inner: eframe::EframeWinitApplication<'a>,
    resize: Resize,
}

// Studio has one native window. A newer size replaces the pending size
// without moving the deadline, even if the pointer never stops moving.
#[derive(Default)]
struct Resize {
    redraw: Option<WindowId>,
    size: Option<PhysicalSize<u32>>,
    next: Option<Instant>,
}

impl Resize {
    fn queue(&mut self, id: WindowId, event: &WindowEvent, now: Instant) -> bool {
        match event {
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                self.size = Some(*size);
            }
            WindowEvent::RedrawRequested
                if self.redraw.is_some() || self.next.is_some_and(|t| now < t) => {}
            WindowEvent::Resized(_) | WindowEvent::Destroyed | WindowEvent::CloseRequested => {
                *self = Self::default();
                return false;
            }
            _ => return false,
        }
        self.redraw = Some(id);
        true
    }

    fn deadline(&self, now: Instant) -> Option<Instant> {
        self.redraw?;
        self.next.filter(|&t| t > now)
    }

    fn take_due(&mut self, now: Instant) -> Option<(WindowId, Option<PhysicalSize<u32>>)> {
        if self.deadline(now).is_some() {
            return None;
        }
        let id = self.redraw.take()?;
        let size = self.size.take();
        self.next = size.map(|_| now + FRAME);
        Some((id, size))
    }
}

impl ApplicationHandler<UserEvent> for App<'_> {
    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !self.resize.queue(id, &event, Instant::now()) {
            self.inner.window_event(events, id, event);
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        // Apply and paint together. Waiting for the next RedrawRequested
        // can starve painting if another resize beats it on every frame.
        let now = Instant::now();
        if let Some((id, size)) = self.resize.take_due(now) {
            if let Some(size) = size {
                self.inner
                    .window_event(events, id, WindowEvent::Resized(size));
            }
            self.inner
                .window_event(events, id, WindowEvent::RedrawRequested);
        }
        self.inner.about_to_wait(events);
        if let Some(deadline) = self.resize.deadline(now) {
            // eframe may have requested polling for the redraw we just queued.
            // Sleep until this frame or an earlier application timer.
            match events.control_flow() {
                ControlFlow::WaitUntil(earlier) if now < earlier && earlier <= deadline => {}
                _ => events.set_control_flow(ControlFlow::WaitUntil(deadline)),
            }
        }
    }

    fn resumed(&mut self, events: &ActiveEventLoop) {
        self.inner.resumed(events);
    }

    fn suspended(&mut self, events: &ActiveEventLoop) {
        self.resize = Resize::default();
        self.inner.suspended(events);
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        self.inner.new_events(events, cause);
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: UserEvent) {
        self.inner.user_event(events, event);
    }

    fn device_event(&mut self, events: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.inner.device_event(events, id, event);
    }

    fn exiting(&mut self, events: &ActiveEventLoop) {
        self.inner.exiting(events);
    }

    fn memory_warning(&mut self, events: &ActiveEventLoop) {
        self.inner.memory_warning(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_resize_paints_latest_size_and_flushes_last_frame() {
        let mut resize = Resize::default();
        let id = WindowId::dummy();
        let start = Instant::now();
        let size = |width| PhysicalSize::new(width, 745);
        let mut painted = Vec::new();
        for i in 0..200 {
            let now = start + Duration::from_millis(i * 2);
            assert!(resize.queue(id, &WindowEvent::Resized(size(1101 + i as u32)), now));
            assert!(resize.queue(id, &WindowEvent::RedrawRequested, now));
            if let Some((_, Some(latest))) = resize.take_due(now) {
                painted.push(latest.width);
            }
        }
        assert_eq!(painted, (1101..=1300).step_by(9).collect::<Vec<_>>());
        let deadline = resize.deadline(start + Duration::from_millis(398)).unwrap();
        assert_eq!(resize.take_due(deadline), Some((id, Some(size(1300)))));
        assert_eq!(resize.take_due(deadline + FRAME), None);
    }

    #[test]
    fn ordinary_redraws_pass_through_and_minimizing_cancels_pending_resize() {
        let mut resize = Resize::default();
        let id = WindowId::dummy();
        let now = Instant::now();
        let redraw = WindowEvent::RedrawRequested;
        assert!(!resize.queue(id, &redraw, now));
        let size = WindowEvent::Resized(PhysicalSize::new(1200, 700));
        assert!(resize.queue(id, &size, now));
        assert!(resize.take_due(now).is_some());
        assert!(resize.queue(id, &redraw, now));
        assert_eq!(resize.take_due(now + FRAME), Some((id, None)));
        assert!(!resize.queue(id, &redraw, now + FRAME));
        assert!(resize.queue(id, &size, now + FRAME));
        assert!(!resize.queue(
            id,
            &WindowEvent::Resized(PhysicalSize::new(0, 0)),
            now + FRAME
        ));
        assert_eq!(resize.take_due(now + FRAME * 2), None);
    }
}
