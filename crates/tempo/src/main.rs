mod arrangement;
mod gpu;
mod quad;
mod text;
mod ui;
mod viewport;

use std::sync::Arc;

use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState},
    window::{WindowAttributes, WindowId},
};

use arrangement::{AppState, build_arrangement_ui};
use gpu::GpuState;
use ui::{InteractionState, PinchEvent, Rect, ScrollEvent};

struct App {
    gpu: Option<GpuState>,
    interaction: InteractionState<AppState>,
    state: AppState,
    modifiers: ModifiersState,
}

impl App {
    fn new() -> Self {
        Self {
            gpu: None,
            interaction: InteractionState::default(),
            state: AppState::demo(),
            modifiers: ModifiersState::empty(),
        }
    }

    fn request_redraw(&self) {
        if let Some(gpu) = &self.gpu {
            gpu.window().request_redraw();
        }
    }

    fn render_frame(&mut self) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        let scale = gpu.scale_factor();
        let mut root = build_arrangement_ui(&self.state, scale);
        gpu.render(&mut root, &mut self.interaction);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            let attrs = WindowAttributes::default()
                .with_title("Tempo — Arrangement")
                .with_inner_size(winit::dpi::LogicalSize::new(1200.0, 720.0))
                .with_visible(false);
            let window = Arc::new(event_loop.create_window(attrs).unwrap());
            let mut gpu = GpuState::new(window, event_loop);
            let scale = gpu.scale_factor();
            let mut root = build_arrangement_ui(&self.state, scale);
            gpu.render(&mut root, &mut self.interaction);
            gpu.wait_idle();
            gpu.window().set_visible(true);
            self.gpu = Some(gpu);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some((scale, (logical_w, logical_h))) = self
            .gpu
            .as_ref()
            .map(|gpu| (gpu.scale_factor(), gpu.logical_size()))
        else {
            return;
        };

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(new_size) => {
                if let Some(gpu) = self.gpu.as_mut() {
                    gpu.resize(new_size);
                    let (_, new_logical_h) = gpu.logical_size();
                    self.state.on_resize(new_logical_h, scale);
                }
            }

            WindowEvent::ScaleFactorChanged { .. } => {
                self.request_redraw();
            }

            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }

            WindowEvent::CursorMoved { position, .. } => {
                let pos = (position.x as f32 / scale, position.y as f32 / scale);
                self.interaction.on_cursor_moved(pos, &mut self.state);
                self.request_redraw();
            }

            WindowEvent::CursorLeft { .. } => {
                self.interaction.on_cursor_left();
                self.request_redraw();
            }

            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    self.interaction.on_left_press(&mut self.state);
                    self.request_redraw();
                }
                (MouseButton::Left, ElementState::Released) => {
                    self.interaction.on_left_release(&mut self.state);
                    self.request_redraw();
                }
                (MouseButton::Middle, ElementState::Pressed) => {
                    self.interaction.on_middle_press();
                }
                (MouseButton::Middle, ElementState::Released) => {
                    self.interaction.on_middle_release();
                }
                _ => {}
            },

            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match delta {
                    MouseScrollDelta::PixelDelta(pos) => {
                        (pos.x as f32 / scale, pos.y as f32 / scale)
                    }
                    MouseScrollDelta::LineDelta(x, y) => (x * 40.0, y * 40.0),
                };
                let (x, y) = self
                    .interaction
                    .cursor
                    .unwrap_or((logical_w * 0.5, logical_h * 0.5));
                let zoom_mod = self.modifiers.super_key()
                    || self.modifiers.control_key()
                    || self.modifiers.alt_key();

                self.interaction.on_scroll(
                    ScrollEvent {
                        x,
                        y,
                        dx,
                        dy,
                        zoom_mod,
                        shift: self.modifiers.shift_key(),
                        bounds: Rect::default(),
                    },
                    &mut self.state,
                );
                self.request_redraw();
            }

            WindowEvent::PinchGesture { delta, .. } => {
                let (x, y) = self
                    .interaction
                    .cursor
                    .unwrap_or((logical_w * 0.5, logical_h * 0.5));
                self.interaction.on_pinch(
                    PinchEvent {
                        x,
                        y,
                        delta: delta as f32,
                        bounds: Rect::default(),
                    },
                    &mut self.state,
                );
                self.request_redraw();
            }

            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if let Key::Character(ref ch) = event.logical_key {
                    if self
                        .state
                        .handle_key(ch.as_str(), self.interaction.cursor, logical_w, scale)
                    {
                        self.request_redraw();
                    }
                }
            }

            WindowEvent::RedrawRequested => {
                self.render_frame();
            }

            _ => {}
        }
    }
}

fn main() {
    let event_loop = EventLoop::new().unwrap();
    let mut app = App::new();
    event_loop.run_app(&mut app).unwrap();
}
