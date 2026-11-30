/// Master output fault-hygiene processor: NaN/Inf guard, subnormal flush, DC blocker, and safety ceiling.
#[derive(Clone, Debug)]
pub struct Sanitizer {
    prev_in: Vec<f32>,
    prev_out: Vec<f32>,
    dc_r: f32,
    ceiling: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SanitizerReport {
    pub clipped: bool,
    pub had_non_finite: bool,
}

impl Sanitizer {
    pub fn new(num_channels: usize, sample_rate: f32) -> Self {
        // High-pass corner around ~5 Hz so 40-60 Hz sub-bass passes untouched while DC is stripped.
        let dc_r = 1.0 - (2.0 * std::f32::consts::PI * 5.0 / sample_rate.max(1.0)).min(0.05);
        Self {
            prev_in: vec![0.0; num_channels],
            prev_out: vec![0.0; num_channels],
            dc_r,
            ceiling: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.prev_in.fill(0.0);
        self.prev_out.fill(0.0);
    }

    pub fn process_channel(&mut self, ch: usize, samples: &mut [f32]) -> SanitizerReport {
        let mut report = SanitizerReport::default();
        if ch >= self.prev_in.len() {
            return report;
        }

        let mut x_prev = self.prev_in[ch];
        let mut y_prev = self.prev_out[ch];
        let r = self.dc_r;
        let ceiling = self.ceiling;

        for s in samples.iter_mut() {
            let mut x = *s;
            if !x.is_finite() {
                x = 0.0;
                report.had_non_finite = true;
            }

            // One-pole DC blocker.
            let mut y = x - x_prev + r * y_prev;
            x_prev = x;

            // Flush subnormals to zero to prevent CPU spikes on decaying tails.
            if y.abs() < 1e-24 {
                y = 0.0;
            }
            y_prev = y;

            // Hard safety ceiling at +/- 1.0 to protect output hardware.
            if y.abs() > ceiling {
                report.clipped = true;
                y = y.clamp(-ceiling, ceiling);
            }

            *s = y;
        }

        self.prev_in[ch] = x_prev;
        self.prev_out[ch] = y_prev;
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_nan_inf_and_ceiling() {
        let mut san = Sanitizer::new(2, 48_000.0);
        let mut buf = [f32::NAN, f32::INFINITY, 5.0, -5.0, 0.25];
        let rep = san.process_channel(0, &mut buf);
        assert!(rep.had_non_finite);
        assert!(rep.clipped);
        for s in buf {
            assert!(s.is_finite());
            assert!(s.abs() <= 1.0);
        }
    }
}
