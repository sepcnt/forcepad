//! An articulated hand follows live winit gestures. A porcelain plate follows the filtered pose.

mod scene;

use std::{
    error::Error,
    sync::Arc,
    time::{Duration, Instant},
};

use forcepad::{Delta, Gesture, Kind, Phase, Smoother, Unit, Vector, winit::Gestures};
use scene::Canvas;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

struct App {
    input: Gestures,
    proxy: EventLoopProxy<Gesture>,
    canvas: Option<Canvas>,
    view: View,
}

struct View {
    pressed: bool,
    raw: Delta,
    displayed: Delta,
    filter: Smoother,
    last_frame: Instant,
    bypass: bool,
}

impl Default for View {
    fn default() -> Self {
        Self {
            pressed: false,
            raw: Delta::IDENTITY,
            displayed: Delta::IDENTITY,
            filter: Smoother::new(Duration::from_millis(32)),
            last_frame: Instant::now(),
            bypass: false,
        }
    }
}

fn apply(view: &mut Delta, step: Delta) {
    view.translation = view.translation + step.translation;
    view.scale *= step.scale;
    view.rotation += step.rotation;
}

impl View {
    fn gesture(&mut self, event: Gesture, window: &Window) {
        self.pressed = matches!(event.phase, Phase::Began | Phase::Changed);
        let size = window.inner_size();
        let pixels = (f64::from(size.width) / 960.0).min(f64::from(size.height) / 640.0);
        if pixels == 0.0 {
            return;
        }
        // The dial scales about its current center. Remove the viewport affine
        // offset already caused by scaling there, then apply the remaining pan.
        let center = Vector::new(
            f64::from(size.width) * 0.5 + (self.raw.translation.x - 57.0) * pixels,
            f64::from(size.height) * 0.5 + (self.raw.translation.y - 8.0) * pixels,
        );
        let mut step = event.delta_at(center);
        if event.kind == Kind::SmartZoom {
            step.scale = if self.raw.scale > 1.0 {
                1.0 / self.raw.scale
            } else {
                2.0
            };
        }
        let mut gain = match event.unit {
            Unit::Pixels => pixels.recip(),
            Unit::Logical => window.scale_factor() / pixels,
            Unit::Millimetres => 8.0,
            Unit::Lines => 36.0,
            Unit::Direction => 80.0,
        };
        if matches!(event.kind, Kind::Scroll | Kind::Momentum) {
            gain = -gain;
        }
        let t = step.translation;
        let origin = self.raw.translation;
        step.translation = Vector::new(
            (origin.x + t.x * gain).clamp(-360.0, 390.0),
            (origin.y + t.y * gain).clamp(-230.0, 230.0),
        ) - origin;
        step.scale = (self.raw.scale * step.scale).clamp(0.3, 2.5) / self.raw.scale;
        if !self.filter.is_active() {
            self.last_frame = Instant::now();
        }
        apply(&mut self.raw, step);
        self.filter.push(step);
        window.request_redraw();
    }

    fn draw(&mut self, canvas: &mut Canvas) -> Result<(), Box<dyn Error>> {
        let now = Instant::now();
        let step = if self.bypass {
            self.filter.finish()
        } else {
            self.filter.advance(now - self.last_frame)
        };
        self.last_frame = now;
        apply(&mut self.displayed, step);
        canvas.paint(self.displayed, self.raw, self.pressed)?;
        if self.filter.is_active() {
            canvas.window.request_redraw();
        }
        Ok(())
    }
}

impl App {
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), Box<dyn Error>> {
        let attributes = Window::default_attributes()
            .with_inner_size(LogicalSize::new(960, 640))
            .with_title(scene::title(self.view.bypass));
        let window = Arc::new(event_loop.create_window(attributes)?);
        let canvas = pollster::block_on(Canvas::new(window.clone()))?;
        if let Err(error) = self
            .input
            .attach(event_loop, window.clone(), self.proxy.clone())
        {
            eprintln!("Using winit events only: {error}");
        }
        self.canvas = Some(canvas);
        window.request_redraw();
        Ok(())
    }
}

impl ApplicationHandler<Gesture> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.canvas.is_none()
            && let Err(error) = self.open(event_loop)
        {
            eprintln!("{error}");
            event_loop.exit();
        }
    }

    fn suspended(&mut self, _: &ActiveEventLoop) {
        self.input.detach();
        self.canvas = None;
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Gesture) {
        if let Some(canvas) = &self.canvas {
            self.view.gesture(event, &canvas.window);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(canvas) = &mut self.canvas else {
            return;
        };
        if let Err(error) = self
            .input
            .window_event(&event, |gesture| self.view.gesture(gesture, &canvas.window))
        {
            eprintln!("Touchpad viewport: {error}");
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(_) => canvas.window.request_redraw(),
            WindowEvent::Focused(false) => {
                self.view.pressed = false;
                canvas.window.request_redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if !event.repeat && event.state == ElementState::Pressed =>
            {
                match event.logical_key {
                    Key::Named(NamedKey::Space) => self.view.bypass = !self.view.bypass,
                    Key::Named(NamedKey::Home) => self.view = View::default(),
                    _ => return,
                }
                canvas.window.set_title(scene::title(self.view.bypass));
                canvas.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                if let Some(gesture) = self.input.flush() {
                    self.view.gesture(gesture, &canvas.window);
                }
                if let Err(error) = self.view.draw(canvas) {
                    eprintln!("{error}");
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match self.input.update(Instant::now()) {
            Ok(next) => {
                event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil))
            }
            Err(error) => {
                eprintln!("Touchpad update: {error}");
                self.input.detach();
                event_loop.set_control_flow(ControlFlow::Wait);
            }
        }
        if let Some(gesture) = self.input.flush() {
            self.user_event(event_loop, gesture);
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut builder = EventLoop::<Gesture>::with_user_event();
    let input = Gestures::install(&mut builder);
    let event_loop = builder.build()?;
    let proxy = event_loop.create_proxy();
    event_loop.run_app(&mut App {
        input,
        proxy,
        canvas: None,
        view: View::default(),
    })?;
    Ok(())
}
