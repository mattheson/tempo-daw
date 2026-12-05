use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tempo_engine::{
    ArrangementSnapshot, BounceReport, bounce_snapshot_to_wav, default_bounce_range, linear_to_db,
};
use tempo_model::Project;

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
    rx: Option<Receiver<Result<BounceReport, String>>>,
    next_seq: u64,
}

impl BounceJob {
    pub fn new() -> Self {
        Self {
            status: BounceStatus::Idle,
            rx: None,
            next_seq: 1,
        }
    }

    /// Launch an offline 24-bit stereo `.wav` bounce on a background thread using `AudioRenderer`.
    pub fn start(&mut self, project: &Project, sample_rate: u32) -> bool {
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
        let snapshot = ArrangementSnapshot::from_project(project, sample_rate);

        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let out_path = PathBuf::from("exports").join(format!("tempo-bounce-{ts_ms}-{seq}.wav"));

        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.status = BounceStatus::Running;

        std::thread::spawn(move || {
            let result = bounce_snapshot_to_wav(&snapshot, start_sample, end_sample, &out_path);
            let _ = tx.send(result);
        });
        true
    }

    /// Drain a finished export and expire the transient SAVED/ERR indicator.
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.rx = None;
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
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    eprintln!("bounce failed: worker thread exited unexpectedly");
                    self.status = BounceStatus::Failed { at: now };
                    changed = true;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        match self.status {
            BounceStatus::Finished { at } | BounceStatus::Failed { at }
                if now.duration_since(at).as_secs_f32() >= BOUNCE_FEEDBACK_SECS =>
            {
                self.status = BounceStatus::Idle;
                changed = true;
            }
            _ => {}
        }
        changed
    }

    pub fn status(&self) -> &BounceStatus {
        &self.status
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.status, BounceStatus::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_worker_recovers_to_failed_instead_of_wedging() {
        let (tx, rx) = mpsc::channel();
        drop(tx);
        let mut job = BounceJob::new();
        job.rx = Some(rx);
        job.status = BounceStatus::Running;

        assert!(job.poll(Instant::now()));
        assert!(matches!(job.status(), BounceStatus::Failed { .. }));
        assert!(job.rx.is_none());
    }
}
