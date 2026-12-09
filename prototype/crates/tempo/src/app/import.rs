//! Non-blocking Finder drag-hover preloading, pinned loading beacons, waveform ghost previews,
//! and transient inline error markers ([`ImportManager`]) — kept strictly outside
//! [`tempo_core::Project`] and [`super::UndoHistory`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tempo_core::{AssetStore, AudioAssetId, AudioData, Tick, TrackId};

use crate::jobs::JobRunner;
use crate::waveform::MipPyramid;

/// Duration in seconds that a dropped file's red error marker stays visible on the timeline.
pub const IMPORT_ERROR_SECS: f32 = 2.5;

/// Read-only visual state for an in-flight hover preview, dropped loading beacon, or error marker.
pub enum ImportVisual<'a> {
    Loading {
        started_at: Instant,
    },
    GhostClip {
        asset_id: AudioAssetId,
        audio: &'a Arc<AudioData>,
    },
    Failed {
        reason: &'static str,
        elapsed_secs: f32,
        /// `true` for dropped errors that expire after [`IMPORT_ERROR_SECS`]; `false` for active
        /// hover errors that clear when the drag exits.
        transient: bool,
    },
}

/// Timeline overlay item rendered above clips at `(track_id, start)` for active hover or dropped
/// imports.
pub struct ImportOverlay<'a> {
    pub track_id: TrackId,
    /// Placement start in musical [`Tick`]s.
    pub start: Tick,
    pub name: &'a str,
    pub visual: ImportVisual<'a>,
}

/// Decoded import ready to be inserted into [`AssetStore`] and committed to the project.
pub(super) struct ReadyCommit {
    pub track_id: TrackId,
    pub start: Tick,
    pub name: String,
    pub asset_id: AudioAssetId,
    pub audio: Arc<AudioData>,
}

/// Immediate disposition of a Finder drop onto the timeline.
pub(super) enum DropOutcome {
    CommitNow(ReadyCommit),
    Pending,
    Rejected,
}

enum EntryState {
    Loading {
        started_at: Instant,
        cancel: Arc<AtomicBool>,
    },
    Ready {
        asset_id: AudioAssetId,
        audio: Arc<AudioData>,
    },
    Failed {
        reason: &'static str,
        failed_at: Instant,
    },
}

fn short_error_reason(err: &str) -> &'static str {
    if err.starts_with("failed to open ") || err.starts_with("packet read error") {
        "Unreadable"
    } else {
        "Unsupported"
    }
}

impl EntryState {
    fn cancel_if_loading(&self) {
        if let Self::Loading { cancel, .. } = self {
            cancel.store(true, Ordering::Release);
        }
    }

    fn as_visual(&self, now: Instant, transient_error: bool) -> ImportVisual<'_> {
        match self {
            Self::Loading { started_at, .. } => ImportVisual::Loading {
                started_at: *started_at,
            },
            Self::Ready { asset_id, audio } => ImportVisual::GhostClip {
                asset_id: *asset_id,
                audio,
            },
            Self::Failed { reason, failed_at } => ImportVisual::Failed {
                reason,
                elapsed_secs: now.saturating_duration_since(*failed_at).as_secs_f32(),
                transient: transient_error,
            },
        }
    }
}

struct HoverEntry {
    job_id: u64,
    path: PathBuf,
    name: String,
    target: Option<(TrackId, Tick)>,
    state: EntryState,
}

struct DroppedEntry {
    job_id: u64,
    name: String,
    track_id: TrackId,
    start: Tick,
    state: EntryState,
}

/// Main-thread state machine for speculative Finder drag-hover preloading, pinned loading beacons,
/// live waveform ghost previews, and transient inline error markers.
///
/// Kept completely outside [`tempo_core::Project`] and [`super::UndoHistory`] so in-flight decodes
/// and rejected drops never mutate document state. Heavy file decoding and [`MipPyramid`] builds
/// execute off-thread on [`JobRunner`].
#[derive(Default)]
pub(super) struct ImportManager {
    next_job_id: u64,
    hover: Option<HoverEntry>,
    dropped: Vec<DroppedEntry>,
    /// Worker-built CPU mipmap pyramids waiting to be staged into [`crate::gpu::GpuState`] before
    /// first paint.
    pending_gpu_uploads: Vec<(AudioAssetId, Arc<AudioData>, MipPyramid)>,
}

impl ImportManager {
    fn alloc_job_id(&mut self) -> u64 {
        self.next_job_id += 1;
        self.next_job_id
    }

    /// Update or start a speculative background decode on [`JobRunner`] while a Finder file drags
    /// over the timeline. Performs zero main-thread disk I/O; returns `(accepted, visual_changed)`.
    pub fn on_drag_hover(
        &mut self,
        path: PathBuf,
        target: Option<(TrackId, Tick)>,
        jobs: &mut JobRunner,
        now: Instant,
    ) -> (bool, bool) {
        if let Some(hover) = &mut self.hover {
            if hover.path == path {
                let changed = hover.target != target;
                hover.target = target;
                let accepted = target.is_some() && !matches!(hover.state, EntryState::Failed { .. });
                return (accepted, changed);
            }
        }

        let had_hover = self.cancel_hover();
        // Wait until the cursor actually enters a valid track row before decoding so files
        // merely dragged across the title bar or headers never allocate worker/GPU work.
        if target.is_none() {
            return (false, had_hover);
        }

        let job_id = self.alloc_job_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let name = display_file_name(&path);
        if jobs
            .submit_asset_decode(job_id, path.clone(), Arc::clone(&cancel))
            .is_err()
        {
            return (false, had_hover);
        }
        self.hover = Some(HoverEntry {
            job_id,
            path,
            name,
            target,
            state: EntryState::Loading {
                started_at: now,
                cancel,
            },
        });
        (true, true)
    }

    /// Clear any active Finder drag-hover preview and cooperatively cancel its decode if running.
    pub fn on_drag_exit(&mut self) -> bool {
        self.cancel_hover()
    }

    fn cancel_hover(&mut self) -> bool {
        let Some(hover) = self.hover.take() else {
            return false;
        };
        hover.state.cancel_if_loading();
        if let EntryState::Ready { asset_id, .. } = hover.state {
            self.pending_gpu_uploads
                .retain(|(id, _, _)| *id != asset_id);
        }
        true
    }

    /// Handle a dropped Finder file by promoting an active hover preview or starting a fresh
    /// background decode on [`JobRunner`]. Performs zero main-thread disk I/O.
    pub fn on_drop(
        &mut self,
        path: PathBuf,
        target: Option<(TrackId, Tick)>,
        jobs: &mut JobRunner,
        now: Instant,
    ) -> DropOutcome {
        let Some((track_id, start)) = target else {
            self.cancel_hover();
            return DropOutcome::Rejected;
        };

        if self.hover.as_ref().is_some_and(|h| h.path == path) {
            let hover = self.hover.take().expect("hover checked above");
            return match hover.state {
                EntryState::Ready { asset_id, audio } => DropOutcome::CommitNow(ReadyCommit {
                    track_id,
                    start,
                    name: hover.name,
                    asset_id,
                    audio,
                }),
                EntryState::Loading { started_at, cancel } => {
                    self.dropped.push(DroppedEntry {
                        job_id: hover.job_id,
                        name: hover.name,
                        track_id,
                        start,
                        state: EntryState::Loading { started_at, cancel },
                    });
                    DropOutcome::Pending
                }
                EntryState::Failed { reason, .. } => {
                    self.dropped.push(DroppedEntry {
                        job_id: hover.job_id,
                        name: hover.name,
                        track_id,
                        start,
                        state: EntryState::Failed {
                            reason,
                            failed_at: now,
                        },
                    });
                    DropOutcome::Rejected
                }
            };
        }

        self.cancel_hover();
        let job_id = self.alloc_job_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let name = display_file_name(&path);
        if let Err(err) = jobs.submit_asset_decode(job_id, path, Arc::clone(&cancel)) {
            eprintln!("failed to start audio import worker: {err}");
            return DropOutcome::Rejected;
        }
        self.dropped.push(DroppedEntry {
            job_id,
            name,
            track_id,
            start,
            state: EntryState::Loading {
                started_at: now,
                cancel,
            },
        });
        DropOutcome::Pending
    }

    /// Process a completed background decode job on the main thread.
    ///
    /// Returns `(matched_active_job, optional_immediate_commit)`. Dropped decodes that complete
    /// while `in_session` is `true` stay staged as `Ready` overlays until
    /// [`Self::drain_ready_commits`] runs at session end so undo entries remain separate.
    pub fn on_job_finished(
        &mut self,
        job_id: u64,
        result: Result<(Arc<AudioData>, MipPyramid), String>,
        assets: &mut AssetStore,
        in_session: bool,
        now: Instant,
    ) -> (bool, Option<ReadyCommit>) {
        if let Some(hover) = &mut self.hover {
            if hover.job_id == job_id {
                match result {
                    Ok((audio, peaks)) => {
                        let asset_id = assets.alloc_id();
                        self.pending_gpu_uploads
                            .push((asset_id, Arc::clone(&audio), peaks));
                        hover.state = EntryState::Ready { asset_id, audio };
                    }
                    Err(err) => {
                        hover.state = EntryState::Failed {
                            reason: short_error_reason(&err),
                            failed_at: now,
                        };
                    }
                }
                return (true, None);
            }
        }

        let Some(idx) = self.dropped.iter().position(|d| d.job_id == job_id) else {
            return (false, None);
        };
        match result {
            Ok((audio, peaks)) => {
                let asset_id = assets.alloc_id();
                self.pending_gpu_uploads
                    .push((asset_id, Arc::clone(&audio), peaks));
                if !in_session {
                    let entry = self.dropped.remove(idx);
                    (
                        true,
                        Some(ReadyCommit {
                            track_id: entry.track_id,
                            start: entry.start,
                            name: entry.name,
                            asset_id,
                            audio,
                        }),
                    )
                } else {
                    self.dropped[idx].state = EntryState::Ready { asset_id, audio };
                    (true, None)
                }
            }
            Err(err) => {
                eprintln!("failed to load audio file {}: {err}", self.dropped[idx].name);
                self.dropped[idx].state = EntryState::Failed {
                    reason: short_error_reason(&err),
                    failed_at: now,
                };
                (true, None)
            }
        }
    }

    /// Drain decoded dropped imports that waited for an active drag session to end.
    pub fn drain_ready_commits(&mut self) -> Vec<ReadyCommit> {
        let mut ready = Vec::new();
        let mut remaining = Vec::with_capacity(self.dropped.len());
        for entry in self.dropped.drain(..) {
            match entry.state {
                EntryState::Ready { asset_id, audio } => ready.push(ReadyCommit {
                    track_id: entry.track_id,
                    start: entry.start,
                    name: entry.name,
                    asset_id,
                    audio,
                }),
                other => remaining.push(DroppedEntry {
                    state: other,
                    ..entry
                }),
            }
        }
        self.dropped = remaining;
        ready
    }

    /// Remove expired red error markers after [`IMPORT_ERROR_SECS`].
    pub fn expire_failed(&mut self, now: Instant) -> bool {
        let before = self.dropped.len();
        self.dropped.retain(|entry| match entry.state {
            EntryState::Failed { failed_at, .. } => {
                now.saturating_duration_since(failed_at).as_secs_f32() < IMPORT_ERROR_SECS
            }
            _ => true,
        });
        self.dropped.len() != before
    }

    /// Drain worker-built CPU [`MipPyramid`]s for GPU upload before first paint.
    pub fn take_pending_gpu_uploads(&mut self) -> Vec<(AudioAssetId, Arc<AudioData>, MipPyramid)> {
        std::mem::take(&mut self.pending_gpu_uploads)
    }

    /// Number of visible in-flight imports currently decoding (shown in the status bar).
    pub fn pending_loading_count(&self) -> usize {
        let hover_loading = self.hover.as_ref().is_some_and(|h| {
            h.target.is_some() && matches!(h.state, EntryState::Loading { .. })
        }) as usize;
        let dropped_loading = self
            .dropped
            .iter()
            .filter(|d| matches!(d.state, EntryState::Loading { .. }))
            .count();
        hover_loading + dropped_loading
    }

    /// Returns `true` while any visible loading beacon or transient error marker needs frame ticks.
    pub fn is_animating(&self) -> bool {
        let hover_loading = self.hover.as_ref().is_some_and(|h| {
            h.target.is_some() && matches!(h.state, EntryState::Loading { .. })
        });
        hover_loading
            || self
                .dropped
                .iter()
                .any(|d| matches!(d.state, EntryState::Loading { .. } | EntryState::Failed { .. }))
    }

    /// Returns `true` if any hover ghost or queued dropped import holds `asset_id`.
    pub fn references_asset(&self, asset_id: AudioAssetId) -> bool {
        let in_hover = self.hover.as_ref().is_some_and(|h| {
            matches!(h.state, EntryState::Ready { asset_id: id, .. } if id == asset_id)
        });
        in_hover
            || self.dropped.iter().any(|d| {
                matches!(d.state, EntryState::Ready { asset_id: id, .. } if id == asset_id)
            })
    }

    /// Collect active [`ImportOverlay`]s (dropped beacons/ghosts/errors plus current hover preview).
    pub fn overlays(&self, now: Instant) -> Vec<ImportOverlay<'_>> {
        let mut out = Vec::with_capacity(self.dropped.len() + 1);
        for entry in &self.dropped {
            out.push(ImportOverlay {
                track_id: entry.track_id,
                start: entry.start,
                name: &entry.name,
                visual: entry.state.as_visual(now, true),
            });
        }
        if let Some(hover) = &self.hover {
            if let Some((track_id, start)) = hover.target {
                out.push(ImportOverlay {
                    track_id,
                    start,
                    name: &hover.name,
                    visual: hover.state.as_visual(now, false),
                });
            }
        }
        out
    }

    /// Cooperatively cancel all in-flight hover and dropped imports on shutdown.
    pub fn cancel_all(&mut self) {
        self.cancel_hover();
        for entry in self.dropped.drain(..) {
            entry.state.cancel_if_loading();
        }
        self.pending_gpu_uploads.clear();
    }
}

fn display_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::waveform::build_mip_pyramid;

    fn dummy_decoded() -> (Arc<AudioData>, MipPyramid) {
        let samples = vec![0.25f32; 4800];
        let peaks = build_mip_pyramid(&samples);
        let audio = Arc::new(AudioData {
            sample_rate: 48_000,
            channels: vec![samples.clone(), samples.clone()],
            mono_mix: samples,
        });
        (audio, peaks)
    }

    #[test]
    fn hover_loading_drop_promotes_and_hover_exit_clears_ready_gpu_upload() {
        let mut mgr = ImportManager::default();
        let mut assets = AssetStore::new();
        let mut jobs = JobRunner::new();
        let now = Instant::now();
        let path = PathBuf::from("/nonexistent/loop.wav");
        let target = Some((TrackId(1), Tick::from_beats(4.0)));

        // First hover over a valid track starts decoding; unchanged target avoids redraws.
        assert_eq!(mgr.on_drag_hover(path.clone(), target, &mut jobs, now), (true, true));
        assert_eq!(mgr.on_drag_hover(path.clone(), target, &mut jobs, now), (true, false));

        // Dropping while still Loading promotes the existing hover job into a pinned loading beacon.
        assert!(matches!(
            mgr.on_drop(path.clone(), target, &mut jobs, now),
            DropOutcome::Pending
        ));
        assert_eq!(mgr.pending_loading_count(), 1);

        // Fresh hover -> Ready -> exit clears pending_gpu_uploads and asset retention.
        assert_eq!(mgr.on_drag_hover(path, target, &mut jobs, now), (true, true));
        let hover_job = mgr.next_job_id;
        let (matched, commit) =
            mgr.on_job_finished(hover_job, Ok(dummy_decoded()), &mut assets, false, now);
        assert!(matched);
        assert!(commit.is_none());
        let asset_id = match mgr.overlays(now).last().unwrap().visual {
            ImportVisual::GhostClip { asset_id, .. } => asset_id,
            _ => panic!("expected GhostClip"),
        };
        assert!(mgr.references_asset(asset_id));

        assert!(mgr.on_drag_exit());
        assert!(!mgr.references_asset(asset_id));
        assert!(mgr.take_pending_gpu_uploads().is_empty());
    }

    #[test]
    fn hover_failed_drop_promotes_to_transient_error_and_expires() {
        let mut mgr = ImportManager::default();
        let mut assets = AssetStore::new();
        let mut jobs = JobRunner::new();
        let t0 = Instant::now();
        let path = PathBuf::from("/nonexistent/bad.txt");
        let target = Some((TrackId(1), Tick::ZERO));

        assert_eq!(mgr.on_drag_hover(path.clone(), target, &mut jobs, t0), (true, true));
        let job_id = mgr.next_job_id;
        let (matched, commit) = mgr.on_job_finished(
            job_id,
            Err("failed to probe bad.txt".to_string()),
            &mut assets,
            false,
            t0,
        );
        assert!(matched);
        assert!(commit.is_none());

        // Stationary-cursor drop converts hover failure into a transient error badge.
        assert!(matches!(
            mgr.on_drop(path, target, &mut jobs, t0),
            DropOutcome::Rejected
        ));
        assert!(mgr.is_animating());
        assert!(matches!(
            mgr.overlays(t0).as_slice(),
            [ImportOverlay {
                visual: ImportVisual::Failed {
                    reason: "Unsupported",
                    transient: true,
                    ..
                },
                ..
            }]
        ));

        // After IMPORT_ERROR_SECS, expire_failed removes it and stops animating.
        let later = t0 + Duration::from_secs_f32(IMPORT_ERROR_SECS + 0.1);
        assert!(mgr.expire_failed(later));
        assert!(mgr.overlays(later).is_empty());
        assert!(!mgr.is_animating());
    }
}
