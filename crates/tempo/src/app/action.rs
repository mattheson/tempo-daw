use std::path::PathBuf;

use tempo_core::Command;

use crate::ui::Rect;

/// High-level user actions routed through `AppState::perform` so modal session gating
/// (`allowed_during_session`) is enforced exhaustively in one place.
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
    /// Exhaustive mode rule for every user action; adding a new variant requires classifying
    /// whether it may run while an interactive pointer-drag session is active.
    pub fn allowed_during_session(&self) -> bool {
        match self {
            Self::TogglePlayback
            | Self::ContinueFromPause
            | Self::ReturnToZero
            | Self::ClearMasterMeterClip
            | Self::ZoomAt { .. }
            | Self::ResetViewport
            | Self::ClearSelection => true,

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
            | Self::ImportAudio { .. } => false,
        }
    }
}
