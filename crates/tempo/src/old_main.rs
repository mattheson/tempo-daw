// use std::{
//     any::Any,
//     f32::consts::{PI, TAU},
//     path::{Path, PathBuf},
// };

// use clap::Parser;
// use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
// use rand::RngExt;
// use symphonia::{
//     core::{
//         audio::{AudioBufferRef, SampleBuffer},
//         codecs::{CodecParameters, Decoder, DecoderOptions},
//         conv::IntoSample,
//         formats::{FormatOptions, FormatReader},
//         io::{MediaSourceStream, MediaSourceStreamOptions},
//         meta::MetadataOptions,
//         probe::Hint,
//         units::Duration,
//     },
//     default::{codecs::PcmDecoder, formats::WavReader},
// };

// #[derive(clap::Parser, Debug)]
// #[command(version, about, long_about = None)]
// struct Args {
//     /// wav filename to play
//     wav: Option<String>,
// }

// fn main() {
//     let args = Args::parse();

//     let host = cpal::default_host();

//     let device = host.default_output_device().expect("an audio device");

//     println!("device: {:#?}", device.description().unwrap());

//     let config = device.default_output_config().expect("a config").config();

//     if let Some(wav) = args.wav {
//         let filename: PathBuf = wav.try_into().unwrap();
//         let _stream = wav_playback(filename, &device, &config);
//         std::thread::park()
//     }

//     // let _stream = naive_square(&device, &config);
//     // let _stream = polyblep_square(&device, &config);
//     // let _stream = naive_saw(&device, &config);
//     // let _stream = polyblep_saw(&device, &config);
//     // let _stream = naive_triangle(&device, &config);
//     // let _stream = polyblamp_triangle(&device, &config);
//     // let _stream = adsr_test(&device, &config);
//     // let _stream = wavetable_sine(&device, &config);
//     // let _stream = square_with_delay(&device, &config);
//     // let _stream = karplus(&device, &config);
//     // let _stream = basic_lowpass(&device, &config);

//     std::thread::park()
// }

// pub fn basic_sine(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let value = f32::sin(phase) * AMP;
//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }
//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn naive_square(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let value = if phase < PI { AMP } else { -AMP };
//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }
//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// /// t: 0-1
// /// dt: step between each sample
// pub fn polyblep(mut t: f32, dt: f32) -> f32 {
//     if t < dt {
//         t /= dt;
//         t + t - t * t - 1.
//     } else if t > 1. - dt {
//         t = (t - 1.) / dt;
//         t * t + t + t + 1.
//     } else {
//         0.
//     }
// }

// /// t: 0-1
// /// dt: step between each sample
// pub fn polyblamp(mut t: f32, dt: f32) -> f32 {
//     if t < dt {
//         t = t / dt - 1.;
//         -1. / 3. * t * t * t
//     } else if t > 1. - dt {
//         t = (t - 1.) / dt + 1.;
//         1. / 3. * t * t * t
//     } else {
//         0.
//     }
// }

// pub fn polyblep_square(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = if phase < PI { 1. } else { -1. };

//                     let t = phase / TAU;

//                     // handle rising edge @ phase = 0/2pi
//                     value += polyblep(t, dt);

//                     // handling falling edge @ phase = pi
//                     value -= polyblep((t + 0.5) % 1., dt);

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn naive_saw(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = (phase / TAU) * 2. - 1.;

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn polyblep_saw(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = (phase / TAU) * 2. - 1.;

//                     let t = phase / TAU;

//                     value -= polyblep(t, dt);

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn naive_triangle(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     // let mut value = if phase < PI {
//                     //     phase / PI * 2. - 1.
//                     // } else {
//                     //     ((TAU - phase) / PI) * 2. - 1.
//                     // };

//                     let mut value = -f32::abs(phase / TAU * 2. - 1.) * 2. + 1.;

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn polyblamp_triangle(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let t = phase / TAU;

//                     let mut value = -f32::abs(phase / TAU * 2. - 1.) * 2. + 1.;

//                     value += 4. * dt * (polyblamp((t + 0.5) % 1., dt) - polyblamp(t, dt));

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// struct ADSR {
//     state: ADSRState,

//     // time up to 1
//     attack_ms: f32,
//     // time down from 1 -> sustain_amp
//     decay_ms: f32,
//     // 0-1
//     sustain_amp: f32,
//     // time from last amp while held -> 0
//     release_ms: f32,
// }

// enum ADSRState {
//     Inactive,
//     Attack { curr_ms: f32 },
//     Decay { curr_ms: f32 },
//     Sustain,
//     Release { final_amp: f32, curr_ms: f32 },
// }

// struct ADSRConfig {
//     attack_ms: f32,
//     decay_ms: f32,
//     sustain_amp: f32,
//     release_ms: f32,
// }

// impl ADSR {
//     fn new(config: ADSRConfig) -> Self {
//         let ADSRConfig {
//             attack_ms,
//             decay_ms,
//             sustain_amp,
//             release_ms,
//         } = config;

//         Self {
//             state: ADSRState::Inactive,
//             attack_ms,
//             decay_ms,
//             sustain_amp,
//             release_ms,
//         }
//     }

//     /// dt: ms since last sample
//     fn tick(&mut self, dt: f32, held: bool) {
//         match &mut self.state {
//             ADSRState::Inactive => {
//                 if held {
//                     self.state = ADSRState::Attack { curr_ms: 0. }
//                 }
//             }
//             ADSRState::Attack { curr_ms } => {
//                 if held {
//                     *curr_ms += dt;
//                     if *curr_ms >= self.attack_ms {
//                         self.state = ADSRState::Decay {
//                             curr_ms: *curr_ms - self.attack_ms,
//                         }
//                     }
//                 } else {
//                     let final_amp = self.read();
//                     self.state = ADSRState::Release {
//                         final_amp,
//                         curr_ms: 0.,
//                     };
//                 }
//             }
//             ADSRState::Decay { curr_ms } => {
//                 if held {
//                     *curr_ms += dt;
//                     if *curr_ms >= self.decay_ms {
//                         self.state = ADSRState::Sustain
//                     }
//                 } else {
//                     let final_amp = self.read();
//                     self.state = ADSRState::Release {
//                         final_amp,
//                         curr_ms: 0.,
//                     };
//                 }
//             }
//             ADSRState::Sustain => {
//                 if !held {
//                     self.state = ADSRState::Release {
//                         final_amp: self.sustain_amp,
//                         curr_ms: 0.,
//                     }
//                 }
//             }
//             ADSRState::Release { curr_ms, .. } => {
//                 *curr_ms += dt;
//                 if *curr_ms >= self.release_ms {
//                     self.state = ADSRState::Inactive
//                 }
//             }
//         }
//     }

//     /// returns amp (0-1)
//     fn read(&self) -> f32 {
//         // let bruh =
//         //     |t: f32, c: f32| -> f32 { f32::exp(-t / c) - ((1. / ::std::f32::consts::E) * (t / c)) };

//         const BBBRUH: f32 = 1. / ::std::f32::consts::E;

//         let bruh = |t: f32, c: f32| -> f32 { (f32::exp(-t / c) - BBBRUH) / (1. - BBBRUH) };

//         match self.state {
//             ADSRState::Inactive => 0.,
//             ADSRState::Attack { curr_ms } => bruh(self.attack_ms - curr_ms, self.attack_ms),
//             ADSRState::Decay { curr_ms } => {
//                 1. - ((1. - self.sustain_amp) * bruh(self.decay_ms - curr_ms, self.decay_ms))
//             }
//             ADSRState::Sustain => self.sustain_amp,
//             ADSRState::Release { final_amp, curr_ms } => final_amp * bruh(curr_ms, self.release_ms),
//         }
//     }
// }

// pub fn adsr_test(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     let mut adsr = ADSR::new(ADSRConfig {
//         attack_ms: 10.,
//         decay_ms: 100.,
//         sustain_amp: 0.2,
//         release_ms: 300.,
//     });

//     let mut ms: f32 = 0.;
//     let d_ms: f32 = 1000. / config.sample_rate as f32;

//     const ADSR_MS: f32 = 1. * 1000.;
//     // const ADSR_MS: f32 = 100.;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = if phase < PI { 1. } else { -1. };

//                     let t = phase / TAU;

//                     // handle rising edge @ phase = 0/2pi
//                     value += polyblep(t, dt);

//                     // handling falling edge @ phase = pi
//                     value -= polyblep((t + 0.5) % 1., dt);

//                     ms += d_ms;

//                     adsr.tick(d_ms, ms < ADSR_MS);
//                     value *= adsr.read();

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// fn build_sine_wavetable(num_samp: usize) -> Vec<f32> {
//     let mut s: Vec<f32> = Vec::with_capacity(num_samp);

//     let phase_inc: f32 = TAU / num_samp as f32;
//     let mut phase: f32 = 0.;

//     for _ in 0..num_samp {
//         if phase > TAU {
//             break;
//         }
//         s.push(f32::sin(phase));
//         phase += phase_inc;
//     }

//     s
// }

// pub fn wavetable_sine(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let wt = build_sine_wavetable(1024);

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let i = (phase / TAU) * (wt.len() - 1) as f32;
//                     let wt_lo = i.trunc() as usize;
//                     let wt_hi = (wt_lo + 1) % wt.len();

//                     // average, not lin interp!!!
//                     // let mut value = (wt[wt_lo] + wt[wt_hi]) / 2.;
//                     let mut value = ((1. - i.fract()) * wt[wt_lo]) + (i.fract() * wt[wt_hi]);

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn square_with_delay(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 110.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     const DELAY_FEEDBACK: f32 = 0.1;
//     const DELAY_MIX: f32 = 0.8;

//     // in s
//     const DELAY_TIME: f32 = 0.013;

//     let delay_read_offset: usize = (config.sample_rate as f32 * DELAY_TIME).round() as usize;

//     let mut delay_buf: Vec<f32> = vec![0.; config.sample_rate as usize];

//     let mut delay_write_idx: usize = 0;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = if phase < PI { 1. } else { -1. };

//                     let t = phase / TAU;

//                     // handle rising edge @ phase = 0/2pi
//                     value += polyblep(t, dt);

//                     // handling falling edge @ phase = pi
//                     value -= polyblep((t + 0.5) % 1., dt);

//                     let delay_read_idx = if delay_write_idx < delay_read_offset {
//                         delay_buf.len() - (delay_read_offset - delay_write_idx)
//                     } else {
//                         delay_write_idx - delay_read_offset
//                     };

//                     let delay_samp = delay_buf[delay_read_idx];
//                     let mut mixed_value = (delay_samp * DELAY_MIX) + (value * (1. - DELAY_MIX));

//                     delay_buf[delay_write_idx] = value + (delay_samp * DELAY_FEEDBACK);

//                     mixed_value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = mixed_value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                     delay_write_idx = (delay_write_idx + 1) % delay_buf.len();
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn karplus(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 110.;
//     const AMP: f32 = 0.2;

//     let channels = config.channels as usize;

//     let mut rng = rand::rng();

//     let mut samples: Vec<f32> = std::iter::repeat_with(|| rng.random_range(-1f32..=1f32))
//         .take((config.sample_rate as f32 / FREQ).round() as usize)
//         .collect();

//     let mut i: usize = 0;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let samp = samples[i];
//                     let prev = samples[if i == 0 { samples.len() - 1 } else { i - 1 }];

//                     let mut samp = (samp + prev) / 2.;
//                     samples[i] = samp;

//                     samp *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = samp;
//                     }

//                     i = (i + 1) % samples.len();
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn basic_lowpass(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     const LP_FREQ: f32 = 10000.;

//     if LP_FREQ > config.sample_rate as f32 {
//         panic!(
//             "lp freq {LP_FREQ} is outside of sample range {}",
//             config.sample_rate
//         );
//     }
//     const E: f32 = ::std::f32::consts::E;

//     let lp_a: f32 = 1. - E.powf(-(TAU * LP_FREQ) / config.sample_rate as f32);

//     let mut sample: f32 = 0.;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = if phase < PI { 1. } else { -1. };

//                     let t = phase / TAU;

//                     // handle rising edge @ phase = 0/2pi
//                     value += polyblep(t, dt);

//                     // handling falling edge @ phase = pi
//                     value -= polyblep((t + 0.5) % 1., dt);

//                     sample = sample + (lp_a * (value - sample));

//                     value = sample;

//                     value *= AMP;

//                     for s in frame.iter_mut() {
//                         *s = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn wav_playback<P>(
//     filename: P,
//     device: &cpal::Device,
//     config: &cpal::StreamConfig,
// ) -> cpal::Stream
// where
//     P: AsRef<Path>,
// {
//     let codecs = symphonia::default::get_codecs();

//     let wav_file = std::fs::File::open(filename).expect("wav");
//     let s = MediaSourceStream::new(Box::new(wav_file), MediaSourceStreamOptions::default());
//     let mut wav = WavReader::try_new(s, &FormatOptions::default()).unwrap();

//     let mut codec = codecs
//         .make(
//             &wav.default_track().unwrap().codec_params,
//             &DecoderOptions::default(),
//         )
//         .unwrap();

//     let track = wav.default_track().expect("default track");

//     if track.codec_params.channels.expect("channel count").count() != 2 {
//         panic!("expected 2 channels on default track for wav")
//     }

//     let wav_sr = track
//         .codec_params
//         .sample_rate
//         .expect("sample rate for default track");

//     println!("sample rate: {wav_sr}");

//     let mut wav_samples: Vec<f32> = Vec::new();
//     // let mut buf: SampleBuffer<f32> = SampleBuffer::new(config.sample_rate as u64, );

//     while let Ok(p) = wav.next_packet() {
//         let p = codec.decode(&p).unwrap();
//         let spec = p.spec().clone();
//         let mut buf = SampleBuffer::<f32>::new(p.capacity() as u64, spec);
//         buf.copy_interleaved_ref(p);

//         wav_samples.extend_from_slice(buf.samples());
//     }

//     println!("loaded samples: {}", wav_samples.len());

//     // big TODO need to handle sr conversion

//     const AMP: f32 = 0.1;

//     let channels = config.channels as usize;

//     let mut samp_idx: usize = 0;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     for (off, s) in frame.iter_mut().enumerate() {
//                         let mut value: f32 = if wav_samples.len() > samp_idx {
//                             wav_samples[samp_idx + off]
//                         } else {
//                             0.
//                         };

//                         value *= AMP;
//                         *s = value;
//                     }

//                     samp_idx += channels;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }

// pub fn keyboard_synth(device: &cpal::Device, config: &cpal::StreamConfig) -> cpal::Stream {
//     const FREQ: f32 = 440.;
//     const AMP: f32 = 0.1;

//     let phase_delta = TAU * FREQ / config.sample_rate as f32;

//     let mut phase = 0f32;
//     let channels = config.channels as usize;

//     let dt = phase_delta / TAU;

//     let mut adsr = ADSR::new(ADSRConfig {
//         attack_ms: 10.,
//         decay_ms: 100.,
//         sustain_amp: 0.2,
//         release_ms: 300.,
//     });

//     let mut ms: f32 = 0.;
//     let d_ms: f32 = 1000. / config.sample_rate as f32;

//     const ADSR_MS: f32 = 1. * 1000.;
//     // const ADSR_MS: f32 = 100.;

//     let stream = device
//         .build_output_stream(
//             &config,
//             move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
//                 for frame in data.chunks_mut(channels) {
//                     let mut value = if phase < PI { 1. } else { -1. };

//                     let t = phase / TAU;

//                     // handle rising edge @ phase = 0/2pi
//                     value += polyblep(t, dt);

//                     // handling falling edge @ phase = pi
//                     value -= polyblep((t + 0.5) % 1., dt);

//                     ms += d_ms;

//                     adsr.tick(d_ms, ms < ADSR_MS);
//                     value *= adsr.read();

//                     value *= AMP;

//                     for sample in frame.iter_mut() {
//                         *sample = value;
//                     }

//                     phase = (phase + phase_delta) % TAU;
//                 }
//             },
//             |_| {},
//             None,
//         )
//         .unwrap();

//     stream.play().unwrap();

//     stream
// }
