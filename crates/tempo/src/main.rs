use std::f32::consts::{PI, TAU};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn main() {
    let host = cpal::default_host();

    let device = host.default_output_device().expect("an audio device");

    println!("device: {:#?}", device.description().unwrap());

    let config = device.default_output_config().expect("a config").config();

    // let _stream = naive_square(&device, &config);
    // let _stream = polyblep_square(&device, &config);
    // let _stream = naive_saw(&device, &config);
    // let _stream = polyblep_saw(&device, &config);
    // let _stream = naive_triangle(&device, &config);
    // let _stream = polyblamp_triangle(&device, &config);
    let _stream = adsr_test(&device, &config);

    std::thread::park()
}

pub fn basic_sine(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let value = f32::sin(phase) * AMP;
                    for sample in frame.iter_mut() {
                        *sample = value;
                    }
                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

pub fn naive_square(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let value = if phase < PI { AMP } else { -AMP };
                    for sample in frame.iter_mut() {
                        *sample = value;
                    }
                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

/// t: 0-1
/// dt: step between each sample
pub fn polyblep(mut t: f32, dt: f32) -> f32 {
    if t < dt {
        t /= dt;
        t + t - t * t - 1.
    } else if t > 1. - dt {
        t = (t - 1.) / dt;
        t * t + t + t + 1.
    } else {
        0.
    }
}

/// t: 0-1
/// dt: step between each sample
pub fn polyblamp(mut t: f32, dt: f32) -> f32 {
    if t < dt {
        t = t / dt - 1.;
        -1. / 3. * t * t * t
    } else if t > 1. - dt {
        t = (t - 1.) / dt + 1.;
        1. / 3. * t * t * t
    } else {
        0.
    }
}

pub fn polyblep_square(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let dt = phase_delta / TAU;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let mut value = if phase < PI { 1. } else { -1. };

                    let t = phase / TAU;

                    // handle rising edge @ phase = 0/2pi
                    value += polyblep(t, dt);

                    // handling falling edge @ phase = pi
                    value -= polyblep((t + 0.5) % 1., dt);

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

pub fn naive_saw(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let mut value = (phase / TAU) * 2. - 1.;

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

pub fn polyblep_saw(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let dt = phase_delta / TAU;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let mut value = (phase / TAU) * 2. - 1.;

                    let t = phase / TAU;

                    value -= polyblep(t, dt);

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

pub fn naive_triangle(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    // let mut value = if phase < PI {
                    //     phase / PI * 2. - 1.
                    // } else {
                    //     ((TAU - phase) / PI) * 2. - 1.
                    // };

                    let mut value = -f32::abs(phase / TAU * 2. - 1.) * 2. + 1.;

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

pub fn polyblamp_triangle(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let dt = phase_delta / TAU;

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let t = phase / TAU;

                    let mut value = -f32::abs(phase / TAU * 2. - 1.) * 2. + 1.;

                    value += 4. * dt * (polyblamp((t + 0.5) % 1., dt) - polyblamp(t, dt));

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}

struct ADSR {
    state: ADSRState,

    // time up to 1
    attack_ms: f32,
    // time down from 1 -> sustain_amp
    decay_ms: f32,
    // 0-1
    sustain_amp: f32,
    // time from sustain_amp -> 0
    release_ms: f32,
}

enum ADSRState {
    Inactive,
    Attack { curr_ms: f32 },
    Decay { curr_ms: f32 },
    Sustain,
    Release { curr_ms: f32 },
}

struct ADSRConfig {
    attack_ms: f32,
    decay_ms: f32,
    sustain_amp: f32,
    release_ms: f32,
}

impl ADSR {
    fn new(config: ADSRConfig) -> Self {
        let ADSRConfig {
            attack_ms,
            decay_ms,
            sustain_amp,
            release_ms,
        } = config;

        Self {
            state: ADSRState::Inactive,
            attack_ms,
            decay_ms,
            sustain_amp,
            release_ms,
        }
    }

    /// dt: ms since last sample
    fn tick(&mut self, dt: f32, held: bool) {
        match &mut self.state {
            ADSRState::Inactive => {
                if held {
                    self.state = ADSRState::Attack { curr_ms: 0. }
                }
            }
            ADSRState::Attack { curr_ms } => {
                *curr_ms += dt;
                if *curr_ms >= self.attack_ms {
                    self.state = ADSRState::Decay {
                        curr_ms: *curr_ms - self.attack_ms,
                    }
                }
            }
            ADSRState::Decay { curr_ms } => {
                *curr_ms += dt;
                if *curr_ms >= self.decay_ms {
                    self.state = ADSRState::Sustain
                }
            }
            ADSRState::Sustain => {
                if !held {
                    self.state = ADSRState::Release { curr_ms: 0. }
                }
            }
            ADSRState::Release { curr_ms } => {
                *curr_ms += dt;
                if *curr_ms >= self.release_ms {
                    self.state = ADSRState::Inactive
                }
            }
        }
    }

    /// returns amp (0-1)
    fn read(&self) -> f32 {
        match self.state {
            ADSRState::Inactive => 0.,
            ADSRState::Attack { curr_ms } => curr_ms / self.attack_ms,
            ADSRState::Decay { curr_ms } => {
                1. - ((1. - self.sustain_amp) * (curr_ms / self.decay_ms))
            }
            ADSRState::Sustain => self.sustain_amp,
            ADSRState::Release { curr_ms } => self.sustain_amp * (1. - (curr_ms / self.release_ms)),
        }
    }
}

pub fn adsr_test(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
    const FREQ: f32 = 440.;
    const AMP: f32 = 0.1;

    let phase_delta = TAU * FREQ / config.sample_rate as f32;

    let mut phase = 0f32;
    let channels = config.channels as usize;

    let dt = phase_delta / TAU;

    let mut adsr = ADSR::new(ADSRConfig {
        attack_ms: 200.,
        decay_ms: 100.,
        sustain_amp: 0.5,
        release_ms: 200.,
    });

    let mut ms: f32 = 0.;
    let d_ms: f32 = 1000. / config.sample_rate as f32;

    const ADSR_MS: f32 = 5. * 1000.;

    println!("d_ms: {d_ms}");

    let stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    let mut value = if phase < PI { 1. } else { -1. };

                    let t = phase / TAU;

                    // handle rising edge @ phase = 0/2pi
                    value += polyblep(t, dt);

                    // handling falling edge @ phase = pi
                    value -= polyblep((t + 0.5) % 1., dt);

                    ms += d_ms;

                    adsr.tick(d_ms, ms < ADSR_MS);
                    value *= adsr.read();

                    value *= AMP;

                    for sample in frame.iter_mut() {
                        *sample = value;
                    }

                    phase = (phase + phase_delta) % TAU;
                }
            },
            |_| {},
            None,
        )
        .unwrap();

    stream.play().unwrap();

    stream
}
