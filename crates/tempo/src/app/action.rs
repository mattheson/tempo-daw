use std::path::PathBuf;

use tempo_core::Command;

use crate::ui::Rect;

/// Whether a user action may run while an interactive pointer-drag session is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionAvailability {
    /// Allowed even while an interactive drag session is in progress.
    Always,
    /// Blocked while an interactive drag session is in progress.
    RequiresIdle,
}

/// High-level user actions routed through `AppState::perform` so modal session gating
/// and UI capability checks (`can_perform`) share one exhaustive source of truth.
#[derive(Clone, Debug)]
pub enum AppAction {
    // --- Transport & viewport navigation (allowed even mid-drag) ---
    TogglePlayback,
    ContinueFromPause,
    ReturnToZero,
    ClearMasterMeterClip,
    ZoomAt {
        cursor_x: f32,
        timeline_x: f32,
        factor: f32,
    },
    ResetViewport,
    ClearSelection,

    // --- Document, history, export & import (blocked while an interactive drag is active) ---
    Undo,
    Redo,
    DeleteSelectedClip,
    DuplicateSelectedClip,
    SplitSelectedClipAtMarker,
    ToggleLoop,
    ToggleOrLoopSelection,
    StartBounce,
    ScrollTempo(f64),
    ApplyCommand(Command),
    ImportAudio {
        path: PathBuf,
        cursor: Option<(f32, f32)>,
        timeline_bounds: Option<Rect>,
    },
}

impl AppAction {
    /// Exhaustive mode rule for every user action; adding a new variant requires classifying it.
    pub fn availability(&self) -> ActionAvailability {
        match self {
            Self::TogglePlayback
            | Self::ContinueFromPause
            | Self::ReturnToZero
            | Self::ClearMasterMeterClip
            | Self::ZoomAt { .. }
            | Self::ResetViewport
            | Self::ClearSelection => ActionAvailability::Always,

            Self::Undo
            | Self::Redo
            | Self::DeleteSelectedClip
            | Self::DuplicateSelectedClip
            | Self::SplitSelectedClipAtMarker
            | Self::ToggleLoop
            | Self::ToggleOrLoopSelection
            | Self::StartBounce
            | Self::ScrollTempo(_)
            | Self::ApplyCommand(_)
            | Self::ImportAudio { .. } => ActionAvailability::RequiresIdle,
        }
    }
}
