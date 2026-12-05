mod app;
mod arrangement;
mod gpu;
mod png;
mod quad;
mod text;
mod transport;
mod ui;
mod viewport;
mod waveform;

use std::sync::Arc;

#[cfg(target_os = "macos")]
use winit::platform::macos::WindowAttributesExtMacOS;
use winit::{
    application::ApplicationHandler,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{CursorIcon, WindowAttributes, WindowId},
};

use app::AppState;
use arrangement::{STATUS_BAR_HEIGHT, build_arrangement_ui, timeline_id};
use gpu::GpuState;
use transport::TRANSPORT_BAR_HEIGHT;
use ui::{CursorHint, InteractionState, Modifiers, PinchEvent, Rect, ScrollEvent};

struct App {
    gpu: Option<GpuState>,
    interaction: InteractionState<AppState>,
    state: AppState,
    modifiers: ModifiersState,
    last_cursor: CursorHint,
    occluded: bool,
    pending_resize_sync: bool,
}

impl App {
    fn new() -> Self {
        Self {
            gpu: None,
            interaction: InteractionState::default(),
            state: AppState::demo(),
            modifiers: ModifiersState::empty(),
            last_cursor: CursorHint::Default,
            occluded: false,
            pending_resize_sync: false,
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
                CursorHint::IBeam => CursorIcon::Text,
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
        let sync_present = std::mem::replace(&mut self.pending_resize_sync, false);
        let presented = {
            let Some(gpu) = self.gpu.as_mut() else {
                return;
            };
            let project = self.state.project();
            gpu.retain_waveform_assets(|id| project.asset(id).is_some());
            let scale = gpu.scale_factor();
            let mut root = build_arrangement_ui(&self.state, scale);
            gpu.render(&mut root, &mut self.interaction, sync_present)
        };
        if !presented {
            self.occluded = true;
        }
        self.sync_cursor();
    }
}

impl ApplicationHandler for App {
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        self.state.flush_audio_sync();
        if !self.occluded && (self.state.is_playing() || self.state.is_animating()) {
            self.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_none() {
            let attrs = WindowAttributes::default()
                .with_title("Tempo")
                .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 760.0));
            #[cfg(target_os = "macos")]
            let attrs = attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true);
            let window = Arc::new(event_loop.create_window(attrs).unwrap());
            self.gpu = Some(GpuState::new(window, event_loop));
            self.request_redraw();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        let scale = gpu.scale_factor();
        let (logical_w, logical_h) = gpu.logical_size();

        match event {
            WindowEvent::CloseRequested => {
                gpu.wait_idle();
                self.gpu = None;
                event_loop.exit();
            }

            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                if !occluded {
                    self.request_redraw();
                }
            }

            WindowEvent::Focused(true) => {
                self.occluded = false;
                self.request_redraw();
            }

            WindowEvent::Resized(size) => {
                self.occluded = false;
                gpu.resize(size);
                let new_h = size.height as f32 / scale;
                let timeline_h = self
                    .interaction
                    .bounds_of(timeline_id())
                    .map(|r| (new_h - r.y - STATUS_BAR_HEIGHT - 1.0 / scale).max(0.0))
                    .unwrap_or_else(|| {
                        (new_h
                            - TRANSPORT_BAR_HEIGHT
                            - self.state.viewport.ruler_height
                            - STATUS_BAR_HEIGHT
                            - 3.0 / scale)
                            .max(0.0)
                    });
                self.state.on_resize(timeline_h);
                self.pending_resize_sync = true;
            }

            WindowEvent::ScaleFactorChanged { .. } => {
                self.occluded = false;
                self.request_redraw();
            }

            WindowEvent::ModifiersChanged(new_mods) => {
                self.modifiers = new_mods.state();
            }

            WindowEvent::CursorMoved { position, .. } => {
                let pos = (position.x as f32 / scale, position.y as f32 / scale);
                let mods = self.current_modifiers();
                let dirty = self.interaction.on_cursor_moved(pos, mods, &mut self.state);
                self.sync_cursor();
                if dirty {
                    self.request_redraw();
                }
            }

            WindowEvent::CursorLeft { .. } => {
                self.interaction.on_cursor_left();
                self.sync_cursor();
                self.request_redraw();
            }

            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => {
                    let mods = self.current_modifiers();
                    let hit = self.interaction.on_left_press(mods, &mut self.state);
                    #[cfg(target_os = "macos")]
                    if !hit
                        && self
                            .interaction
                            .cursor
                            .is_some_and(|(_, y)| y < TRANSPORT_BAR_HEIGHT)
                    {
                        if let Some(gpu) = &self.gpu {
                            let _ = gpu.window().drag_window();
                        }
                    }
                    let _ = hit;
                    self.sync_cursor();
                    self.request_redraw();
                }
                (MouseButton::Left, ElementState::Released) => {
                    self.interaction.on_left_release(&mut self.state);
                    // Always clear any clip drag even if the active clip scrolled off-screen.
                    self.state.end_drag();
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
                let timeline_bounds = self.interaction.bounds_of(timeline_id());
                let changed = match &event.logical_key {
                    Key::Named(NamedKey::Space) => {
                        if mods.shift {
                            self.state.continue_from_pause();
                        } else {
                            self.state.toggle_playback();
                        }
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
                        timeline_bounds,
                        logical_w,
                    ),
                    _ => false,
                };
                if changed {
                    self.request_redraw();
                }
            }

            WindowEvent::DroppedFile(path) => {
                let timeline_bounds = self.interaction.bounds_of(timeline_id());
                if self
                    .state
                    .drop_audio_file(&path, self.interaction.cursor, timeline_bounds)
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
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--screenshot") {
        let out_path = args.next().unwrap_or_else(|| "tempo-screenshot.png".to_string());
        let state = AppState::demo();
        let scale = 2.0;
        let mut root = build_arrangement_ui(&state, scale);
        gpu::render_offscreen_png(&mut root, 1280, 760, scale, std::path::Path::new(&out_path))
            .expect("failed to render screenshot");
        println!("saved screenshot to {out_path}");
        return;
    }

    let event_loop = EventLoop::new().unwrap();
    let mut app = App::new();
    event_loop.run_app(&mut app).unwrap();
}
