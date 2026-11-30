mod app;
mod arrangement;
mod gpu;
mod quad;
mod text;
mod transport;
mod ui;
mod viewport;
mod waveform;

use std::sync::Arc;

use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, WindowAttributes, WindowId},
};

use app::AppState;
use arrangement::build_arrangement_ui;
use gpu::GpuState;
use ui::{CursorHint, InteractionState, Modifiers, PinchEvent, Rect, ScrollEvent};

struct App {
    gpu: Option<GpuState>,
    interaction: InteractionState<AppState>,
    state: AppState,
    modifiers: ModifiersState,
    last_cursor: CursorHint,
}

impl App {
    fn new() -> Self {
        Self {
            gpu: None,
            interaction: InteractionState::default(),
            state: AppState::demo(),
            modifiers: ModifiersState::empty(),
            last_cursor: CursorHint::Default,
        }
    }

    fn current_modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            super_key: self.modifiers.super_key(),
            ctrl: self.modifiers.control_key(),
        }
    }

    fn sync_cursor(&mut self) {
        let hint = self.interaction.cursor_hint();
        if hint == self.last_cursor {
            return;
        }
        self.last_cursor = hint;
        if let Some(gpu) = &self.gpu {
            let icon = match hint {
                CursorHint::Default => CursorIcon::Default,
                CursorHint::Pointer => CursorIcon::Pointer,
                CursorHint::EwResize => CursorIcon::EwResize,
                CursorHint::NsResize => CursorIcon::NsResize,
            };
            gpu.window().set_cursor(icon);
        }
    }

    fn request_redraw(&self) {
        if let Some(gpu) = &self.gpu {
            gpu.window().request_redraw();
        }
    }

    fn render_frame(&mut self) {
        self.state.flush_audio_sync();
        self.state.sync_from_audio();
        {
            let Some(gpu) = self.gpu.as_mut() else {
                return;
            };
            let scale = gpu.scale_factor();
            let mut root = build_arrangement_ui(&self.state, scale);
            gpu.render(&mut root, &mut self.interaction);
        }
        self.sync_cursor();
    }
}

impl ApplicationHandler for App {
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        self.state.flush_audio_sync();
        if self.state.is_playing() || self.state.meters_active() {
            self.request_redraw();
        }
    }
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
                let mods = self.current_modifiers();
                self.interaction.on_cursor_moved(pos, mods, &mut self.state);
                self.sync_cursor();
                self.request_redraw();
            }

            WindowEvent::CursorLeft { .. } => {
                self.interaction.on_cursor_left();
                self.sync_cursor();
                self.request_redraw();
            }

            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    let mods = self.current_modifiers();
                    self.interaction.on_left_press(mods, &mut self.state);
                    self.sync_cursor();
                    self.request_redraw();
                }
                (MouseButton::Left, ElementState::Released) => {
                    self.interaction.on_left_release(&mut self.state);
                    self.sync_cursor();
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

            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                let mods = self.current_modifiers();
                let changed = match &event.logical_key {
                    Key::Named(NamedKey::Space) => {
                        self.state.toggle_playback();
                        true
                    }
                    Key::Named(NamedKey::Enter) => {
                        self.state.return_to_zero();
                        true
                    }
                    Key::Named(NamedKey::Backspace | NamedKey::Delete) => {
                        self.state.delete_selected_clip()
                    }
                    Key::Named(NamedKey::Escape) => self.state.clear_selection(),
                    Key::Character(ch) => self.state.handle_char_key(
                        ch.as_str(),
                        mods,
                        self.interaction.cursor,
                        logical_w,
                        scale,
                    ),
                    _ => false,
                };
                if changed {
                    self.request_redraw();
                }
            }

            WindowEvent::DroppedFile(path) => {
                if self
                    .state
                    .drop_audio_file(&path, self.interaction.cursor, scale)
                {
                    self.request_redraw();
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
