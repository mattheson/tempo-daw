//! Platform-neutral windowing, input event, and frame-pacing boundary.
//!
//! # Responsibilities & Boundaries
//! Defines the cross-platform event types ([`PlatformEvent`], [`Key`], [`Modifiers`],
//! [`CursorHint`]) and [`PlatformApp`] trait implemented by the application layer. All
//! OS-specific windowing, menu bar, display pacing, and native input translation live beneath
//! this module.
//!
//! # Thread Contract
//! **Main thread only.** [`run`] and all [`PlatformApp`] callbacks execute on the OS main thread.

#[cfg(target_os = "macos")]
mod macos;

use crate::color::Srgb;
use crate::scene::{GpuInitCx, Scene};

/// Keyboard modifier flags decoupled from OS event types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub super_key: bool,
}

impl Modifiers {
    /// True when the primary platform command modifier (Cmd on macOS, Ctrl elsewhere) is held.
    #[allow(dead_code)]
    pub fn command(self) -> bool {
        self.super_key || self.ctrl
    }
}

/// Mouse button identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Cursor icon hint requested by the application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CursorHint {
    #[default]
    Default,
    Pointer,
    IBeam,
    EwResize,
    NsResize,
}

/// Platform-neutral keyboard key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Key {
    Space,
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    /// Printable character (case-folded to lowercase by the platform shell).
    Char(char),
}

/// Native window-chrome action requested when a left press in the titlebar misses interactive UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TitlebarHit {
    #[default]
    None,
    Drag,
    DoubleClick,
}

/// Input and lifecycle events forwarded from the OS shell in top-left logical points (`f32`).
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub enum PlatformEvent {
    MouseDown {
        pos: (f32, f32),
        button: MouseButton,
        click_count: u32,
        modifiers: Modifiers,
    },
    MouseUp {
        pos: (f32, f32),
        button: MouseButton,
        modifiers: Modifiers,
    },
    MouseMoved {
        pos: (f32, f32),
        modifiers: Modifiers,
    },
    MouseExited,
    Scroll {
        pos: (f32, f32),
        dx: f32,
        dy: f32,
        modifiers: Modifiers,
    },
    Pinch {
        pos: (f32, f32),
        delta: f32,
        modifiers: Modifiers,
    },
    KeyDown {
        key: Key,
        modifiers: Modifiers,
    },
    FocusLost,
}

/// Result returned from [`PlatformApp::on_event`].
#[derive(Clone, Copy, Debug, Default)]
pub struct EventOutcome {
    /// Whether the event was consumed (unhandled key shortcuts fall through to OS menu bars).
    pub handled: bool,
    /// Whether visual state changed and a new frame should be rendered.
    pub redraw: bool,
    /// Optional native titlebar drag/double-click action for a left mouse press.
    pub titlebar: TitlebarHit,
}

/// Platform-agnostic application interface driven by the native OS shell.
pub trait PlatformApp {
    /// Register any [`GpuLayer`](crate::scene::GpuLayer)s needed by this application at startup.
    fn init_gpu(&mut self, gpu: &GpuInitCx<'_>, scene: &mut Scene);

    /// Handle one OS input or focus event.
    fn on_event(&mut self, event: PlatformEvent) -> EventOutcome;

    /// Populate `scene` (pre-cleared by the renderer) for `logical_size` in top-left logical
    /// points at HiDPI `scale_factor`.
    fn draw(&mut self, logical_size: (f32, f32), scale_factor: f32, scene: &mut Scene);

    /// Current cursor icon hint for the pointer location.
    fn cursor_hint(&self) -> CursorHint {
        CursorHint::Default
    }

    /// Return `true` while continuous display-synced frames are needed (e.g. playback or meters).
    fn wants_animation(&self) -> bool {
        false
    }
}

/// Launch the native platform window with initial `window_bg` and run the OS event loop.
pub fn run<A: PlatformApp + 'static>(app: A, window_bg: Srgb) {
    #[cfg(target_os = "macos")]
    macos::run(Box::new(app), window_bg);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, window_bg);
        compile_error!("Tempo currently only implements a macOS platform shell");
    }
}
