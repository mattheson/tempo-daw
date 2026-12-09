//! Platform-neutral windowing, input event, and frame-pacing boundary.
//!
//! # Responsibilities & Boundaries
//! Defines the cross-platform event types ([`PlatformEvent`], [`Key`], [`Modifiers`],
//! [`CursorHint`]) and launches the native OS windowing shell driving [`App`]. All
//! OS-specific windowing, menu bar, display pacing, and native input translation live beneath
//! this module.
//!
//! # Thread Contract
//! **Main thread only.** [`run`] and all OS shell callbacks execute on the OS main thread.

#[cfg(target_os = "macos")]
mod macos;

use crate::app::App;
use crate::color::Srgb;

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

/// Result returned from [`App::on_event`].
#[derive(Clone, Copy, Debug, Default)]
pub struct EventOutcome {
    /// Whether the event was consumed (unhandled key shortcuts fall through to OS menu bars).
    pub handled: bool,
    /// Whether visual state changed and a new frame should be rendered.
    pub redraw: bool,
    /// Optional native titlebar drag/double-click action for a left mouse press.
    pub titlebar: TitlebarHit,
}

/// Launch the native platform window with initial `window_bg` and run the OS event loop.
pub fn run(app: App, window_bg: Srgb) {
    #[cfg(target_os = "macos")]
    macos::run(app, window_bg);

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, window_bg);
        compile_error!("Tempo currently only implements a macOS platform shell");
    }
}
