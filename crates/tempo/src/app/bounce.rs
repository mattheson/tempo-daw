use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tempo_engine::{
    ArrangementSnapshot, BounceReport, bounce_snapshot_to_wav_cancellable, default_bounce_range,
    linear_to_db,
};
use tempo_model::{AssetStore, Project};

use crate::jobs::JobRunner;

const BOUNCE_FEEDBACK_SECS: f32 = 3.0;

/// UI status for background offline `.wav` exports.
#[derive(Clone, Debug)]
pub enum BounceStatus {
    Idle,
    Running,
    Finished { at: Instant },
    Failed { at: Instant },
}

pub(super) struct BounceJob {
    status: BounceStatus,
    next_seq: u64,
}

impl BounceJob {
    pub fn new() -> Self {
        Self {
            status: BounceStatus::Idle,
            next_seq: 1,
        }
    }

    /// Submit an offline 24-bit stereo `.wav` bounce onto the shared worker pool.
    pub fn start(
        &mut self,
        project: &Project,
        assets: &AssetStore,
        sample_rate: u32,
        jobs: &mut JobRunner,
    ) -> bool {
        if matches!(self.status, BounceStatus::Running) {
            return false;
        }
        let Some((start, end)) = default_bounce_range(project) else {
            eprintln!("bounce skipped: nothing to export");
            self.status = BounceStatus::Failed { at: Instant::now() };
            return true;
        };

        let start_sample = project.tempo.tick_to_samples(start, sample_rate);
        let end_sample = project.tempo.tick_to_samples(end, sample_rate);
        let snapshot = ArrangementSnapshot::from_project(project, assets, sample_rate);

        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let out_path = PathBuf::from("exports").join(format!("tempo-bounce-{ts_ms}-{seq}.wav"));

        if let Err(err) = jobs.submit_bounce(move |cancel| {
            bounce_snapshot_to_wav_cancellable(&snapshot, start_sample, end_sample, &out_path, cancel)
        }) {
            eprintln!("bounce failed to start: {err}");
            self.status = BounceStatus::Failed { at: Instant::now() };
            return true;
        }
        self.status = BounceStatus::Running;
        true
    }

    /// Apply a bounce completion result delivered from the background worker pool.
    pub fn on_finished(&mut self, result: Result<BounceReport, String>, now: Instant) {
        match result {
            Ok(report) => {
                let peak_db = linear_to_db(report.peak_linear).max(-120.0);
                eprintln!(
                    "exported {} ({:.2}s, {} Hz 24-bit stereo, peak {:.1} dBFS)",
                    report.path.display(),
                    report.duration_seconds(),
                    report.sample_rate,
                    peak_db,
                );
                self.status = BounceStatus::Finished { at: now };
            }
            Err(err) => {
                eprintln!("bounce failed: {err}");
                self.status = BounceStatus::Failed { at: now };
            }
        }
    }

    /// Expire the transient `Saved` / `Failed` indicator after its display window elapses.
    pub fn expire_feedback(&mut self, now: Instant) -> bool {
        match self.status {
            BounceStatus::Finished { at } | BounceStatus::Failed { at }
                if now.duration_since(at).as_secs_f32() >= BOUNCE_FEEDBACK_SECS =>
            {
                self.status = BounceStatus::Idle;
                true
            }
            _ => false,
        }
    }

    pub fn status(&self) -> &BounceStatus {
        &self.status
    }

    /// True only while showing the temporary post-export toast (not while running silently on a worker).
    pub fn has_transient_feedback(&self) -> bool {
        matches!(
            self.status,
            BounceStatus::Finished { .. } | BounceStatus::Failed { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn failed_bounce_result_transitions_to_failed_and_expires() {
        let mut job = BounceJob::new();
        let started = Instant::now();
        job.status = BounceStatus::Running;
        assert!(!job.has_transient_feedback());

        job.on_finished(Err("bounce worker panicked".to_string()), started);
        assert!(matches!(job.status(), BounceStatus::Failed { .. }));
        assert!(job.has_transient_feedback());

        assert!(job.expire_feedback(started + Duration::from_secs(4)));
        assert!(matches!(job.status(), BounceStatus::Idle));
        assert!(!job.has_transient_feedback());
    }
}
