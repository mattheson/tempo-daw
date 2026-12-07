use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2_app_kit::{NSCursor, NSEventModifierFlags};
use objc2_foundation::{NSUserDefaults, ns_string};
use objc2_quartz_core::CADisplayLink;

use crate::app::{AppAction, AppState};
use crate::arrangement::{STATUS_BAR_HEIGHT, build_arrangement_ui, timeline_id};
use crate::gpu::{GpuState, RenderOutcome};
use crate::transport::TRANSPORT_BAR_HEIGHT;
use crate::ui::{CursorHint, InteractionState, Modifiers, PinchEvent, Rect, ScrollEvent};

// macOS virtual key codes for non-printable navigation/editing keys.
const KEY_RETURN: u16 = 36;
const KEY_SPACE: u16 = 49;
const KEY_BACKSPACE: u16 = 51;
const KEY_ESCAPE: u16 = 53;
const KEY_KEYPAD_ENTER: u16 = 76;
const KEY_FORWARD_DELETE: u16 = 117;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TitlebarAction {
    None,
    Drag,
    Zoom,
    Minimize,
}

pub(super) struct Controller {
    gpu: GpuState,
    pub(super) interaction: InteractionState<AppState>,
    pub(super) state: AppState,
    last_cursor: CursorHint,
    pub(super) occluded: bool,
    pub(super) needs_redraw: bool,
    display_link: Option<Retained<CADisplayLink>>,
}

impl Controller {
    pub(super) fn new(gpu: GpuState) -> Self {
        let mut state = AppState::demo();
        state.configure_background_jobs(
            Arc::new(schedule_main_thread_wake),
            Some(gpu.waveform_builder()),
        );
        Self {
            gpu,
            interaction: InteractionState::default(),
            state,
            last_cursor: CursorHint::Default,
            occluded: false,
            needs_redraw: true,
            display_link: None,
        }
    }

    pub(super) fn set_display_link(&mut self, link: Retained<CADisplayLink>) {
        self.display_link = Some(link);
    }

    pub(super) fn sync_display_link(&self) {
        if let Some(link) = &self.display_link {
            let active = !self.occluded
                && (self.needs_redraw || self.state.is_playing() || self.state.is_animating());
            link.setPaused(!active);
        }
    }

    pub(super) fn request_redraw(&mut self) {
        self.needs_redraw = true;
        self.sync_display_link();
    }

    pub(super) fn sync_cursor(&mut self, force: bool) {
        let hint = self.interaction.cursor_hint();
        if !force && hint == self.last_cursor {
            return;
        }
        self.last_cursor = hint;
        #[allow(deprecated)]
        let cursor = match hint {
            CursorHint::Default => NSCursor::arrowCursor(),
            CursorHint::Pointer => NSCursor::pointingHandCursor(),
            CursorHint::IBeam => NSCursor::IBeamCursor(),
            CursorHint::EwResize => NSCursor::resizeLeftRightCursor(),
            CursorHint::NsResize => NSCursor::resizeUpDownCursor(),
        };
        cursor.set();
    }

    fn update_timeline_height(&mut self, logical_h: f32, scale: f32) {
        let timeline_h = self
            .interaction
            .bounds_of(timeline_id())
            .map(|r| (logical_h - r.y - STATUS_BAR_HEIGHT - 1.0 / scale).max(0.0))
            .unwrap_or_else(|| {
                (logical_h
                    - TRANSPORT_BAR_HEIGHT
                    - self.state.viewport.ruler_height
                    - STATUS_BAR_HEIGHT
                    - 3.0 / scale)
                    .max(0.0)
            });
        self.state.on_resize(timeline_h);
    }

    pub(super) fn resize_if_needed(&mut self, logical_w: f64, logical_h: f64, scale: f64) -> bool {
        let scale_f32 = (scale as f32).max(1.0);
        let phys_w = (logical_w * scale).round().max(1.0) as u32;
        let phys_h = (logical_h * scale).round().max(1.0) as u32;
        let resized = self.gpu.resize(phys_w, phys_h, scale_f32);
        if resized {
            self.update_timeline_height(phys_h as f32 / scale_f32, scale_f32);
        }
        resized
    }

    fn drain_background_jobs(&mut self) -> bool {
        let gpu = &mut self.gpu;
        self.state
            .poll_jobs(|asset_id, gpu_asset| gpu.insert_waveform_asset(asset_id, gpu_asset))
    }

    pub(super) fn on_background_events(&mut self) {
        if self.drain_background_jobs() {
            self.state.flush_audio_sync();
            self.request_redraw();
        }
    }

    pub(super) fn render_frame(&mut self, sync_with_transaction: bool) {
        self.needs_redraw = false;
        let _ = self.drain_background_jobs();
        self.state.flush_audio_sync();
        self.state.sync_from_audio();
        let outcome = {
            let assets = self.state.assets();
            // Align GPU waveform cache lifetime 1:1 with `AssetStore` so Undo/Redo of deleted
            // stems stays instant instead of rebuilding mipmaps synchronously on the UI thread.
            self.gpu
                .retain_waveform_assets(|id| assets.get(id).is_some());
            let scale = self.gpu.scale_factor();
            let mut root = build_arrangement_ui(&self.state, scale);
            self.gpu
                .render(&mut root, &mut self.interaction, sync_with_transaction)
        };
        match outcome {
            RenderOutcome::Presented => self.occluded = false,
            RenderOutcome::Occluded => self.occluded = true,
            RenderOutcome::Retry => self.needs_redraw = true,
        }
        self.sync_cursor(false);
        self.sync_display_link();
    }

    pub(super) fn on_left_press(
        &mut self,
        pos: (f32, f32),
        mods: Modifiers,
        click_count: isize,
    ) -> TitlebarAction {
        self.interaction.on_cursor_moved(pos, mods, &mut self.state);
        let hit = self.interaction.on_left_press(mods, &mut self.state);
        self.sync_cursor(false);

        let action = if !hit && pos.1 < TRANSPORT_BAR_HEIGHT {
            if click_count == 2 && modifiers_empty(mods) {
                titlebar_double_click_action()
            } else {
                TitlebarAction::Drag
            }
        } else {
            TitlebarAction::None
        };

        if action == TitlebarAction::None {
            self.request_redraw();
        }
        action
    }

    pub(super) fn on_left_release(&mut self) {
        self.interaction.on_left_release(&mut self.state);
        self.state.commit_session();
        self.sync_cursor(false);
        self.request_redraw();
    }

    pub(super) fn on_resign_key(&mut self) {
        // Release pointer capture without firing `on_click` on a held button when focus is lost.
        self.interaction.cancel_active();
        self.interaction.on_middle_release();
        self.state.commit_session();
        self.request_redraw();
    }

    pub(super) fn on_cursor_moved(&mut self, pos: (f32, f32), mods: Modifiers) {
        let dirty = self.interaction.on_cursor_moved(pos, mods, &mut self.state);
        self.sync_cursor(false);
        if dirty {
            self.request_redraw();
        }
    }

    pub(super) fn on_cursor_left(&mut self) {
        self.interaction.on_cursor_left();
        // Reset cached cursor hint without overwriting AppKit's window-edge resize cursors.
        self.last_cursor = CursorHint::Default;
        self.request_redraw();
    }

    pub(super) fn on_scroll(&mut self, pos: (f32, f32), dx: f32, dy: f32, mods: Modifiers) {
        let zoom_mod = mods.command() || mods.alt;
        self.interaction.on_scroll(
            ScrollEvent {
                x: pos.0,
                y: pos.1,
                dx,
                dy,
                zoom_mod,
                shift: mods.shift,
                bounds: Rect::default(),
            },
            &mut self.state,
        );
        self.request_redraw();
    }

    pub(super) fn on_pinch(&mut self, pos: (f32, f32), delta: f32) {
        self.interaction.on_pinch(
            PinchEvent {
                x: pos.0,
                y: pos.1,
                delta,
                bounds: Rect::default(),
            },
            &mut self.state,
        );
        self.request_redraw();
    }

    pub(super) fn handle_key(&mut self, key_code: u16, chars: Option<&str>, mods: Modifiers) -> bool {
        let (logical_w, _) = self.gpu.logical_size();
        let timeline_bounds = self.interaction.bounds_of(timeline_id());

        let changed = match key_code {
            KEY_SPACE if !mods.command() && !mods.alt => {
                self.state.perform(if mods.shift {
                    AppAction::ContinueFromPause
                } else {
                    AppAction::TogglePlayback
                })
            }
            KEY_RETURN | KEY_KEYPAD_ENTER if !mods.command() && !mods.alt => {
                self.state.perform(AppAction::ReturnToZero)
            }
            KEY_BACKSPACE | KEY_FORWARD_DELETE if !mods.command() && !mods.alt => {
                self.state.perform(AppAction::DeleteSelectedClip)
            }
            KEY_ESCAPE => {
                if self.state.is_in_session() || self.interaction.has_active_capture() {
                    let cancelled_ptr = self.interaction.cancel_active();
                    let cancelled_session = self.state.cancel_session();
                    self.sync_cursor(false);
                    cancelled_ptr || cancelled_session
                } else {
                    self.state.perform(AppAction::ClearSelection)
                }
            }
            _ => chars.is_some_and(|ch| {
                self.state.handle_char_key(
                    ch,
                    mods,
                    self.interaction.cursor,
                    timeline_bounds,
                    logical_w,
                )
            }),
        };

        if changed {
            self.request_redraw();
        }
        changed
    }

    pub(super) fn can_accept_drop_at(&self, pos: (f32, f32)) -> bool {
        let timeline_bounds = self.interaction.bounds_of(timeline_id());
        self.state.can_accept_audio_drop(pos, timeline_bounds)
    }

    pub(super) fn on_drop_file(&mut self, path: PathBuf, pos: (f32, f32)) -> bool {
        let timeline_bounds = self.interaction.bounds_of(timeline_id());
        let queued = self.state.perform(AppAction::ImportAudio {
            path,
            cursor: Some(pos),
            timeline_bounds,
        });
        if queued {
            self.request_redraw();
        }
        queued
    }

    pub(super) fn shutdown(&mut self) {
        clear_main_controller();
        if let Some(link) = self.display_link.take() {
            link.invalidate();
        }
        // Cancel and join background workers (including GPU waveform builds and WAV bounces)
        // and stop CoreAudio before waiting for GPU idle and letting AppKit call `exit(0)`.
        self.state.shutdown();
        self.gpu.wait_idle();
    }
}

pub(super) type SharedController = Rc<RefCell<Controller>>;

static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static MAIN_CONTROLLER: RefCell<Option<Weak<RefCell<Controller>>>> = const { RefCell::new(None) };
}

pub(super) fn register_main_controller(controller: &SharedController) {
    MAIN_CONTROLLER.with(|slot| {
        *slot.borrow_mut() = Some(Rc::downgrade(controller));
    });
}

fn clear_main_controller() {
    MAIN_CONTROLLER.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn schedule_main_thread_wake() {
    if !WAKE_PENDING.swap(true, Ordering::AcqRel) {
        DispatchQueue::main().exec_async(|| {
            // Clear before draining so any concurrent worker event enqueues a fresh wake.
            WAKE_PENDING.swap(false, Ordering::AcqRel);
            let ctrl = MAIN_CONTROLLER.with(|slot| slot.borrow().as_ref().and_then(Weak::upgrade));
            if let Some(ctrl) = ctrl {
                if let Ok(mut ctrl) = ctrl.try_borrow_mut() {
                    ctrl.on_background_events();
                } else {
                    schedule_main_thread_wake();
                }
            }
        });
    }
}

fn modifiers_empty(m: Modifiers) -> bool {
    !m.shift && !m.alt && !m.command()
}

pub(super) fn modifiers_from_flags(flags: NSEventModifierFlags) -> Modifiers {
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        alt: flags.contains(NSEventModifierFlags::Option),
        super_key: flags.contains(NSEventModifierFlags::Command),
        ctrl: flags.contains(NSEventModifierFlags::Control),
    }
}

fn titlebar_double_click_action() -> TitlebarAction {
    let defaults = NSUserDefaults::standardUserDefaults();
    let pref = defaults
        .stringForKey(ns_string!("AppleActionOnDoubleClick"))
        .map(|s| s.to_string());
    match pref.as_deref() {
        Some("Minimize") => TitlebarAction::Minimize,
        Some("None") => TitlebarAction::None,
        _ => TitlebarAction::Zoom,
    }
}
