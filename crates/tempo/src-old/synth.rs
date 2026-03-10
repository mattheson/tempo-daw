use assert_no_alloc::assert_no_alloc;
use cpal::{traits::DeviceTrait, Device, StreamConfig};
use fundsp::prelude::*;

use crate::terminal::{check_kitty, terminal_keyboard_midi};

pub struct Midi {
    pub note: u8,
    pub on: bool,
}

pub fn run(device: Device, config: StreamConfig) {
    check_kitty();

    let (p, mut c) = rtrb::RingBuffer::<Midi>::new(64);

    let mut note: u8 = 0;
    let mut on = false;

    let mut sine = pass() >> sine::<f32>();
    let mut adsr = pass() >> adsr_live(0.1, 0.1, 1., 0.1);

    sine.set_sample_rate(config.sample_rate as f64);
    adsr.set_sample_rate(config.sample_rate as f64);

    const AMP: f32 = 0.15;

    let _stream = device
        .build_output_stream(
            &config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                assert_no_alloc(|| {
                    while let Ok(e) = c.pop() {
                        note = e.note;
                        on = e.on;
                    }

                    let freq = midi_hz(note as f32);

                    for frame in data.chunks_mut(config.channels as usize) {
                        let s = sine.tick(&[freq].into());
                        let e = adsr.tick(&[if on { 1. } else { 0. }].into());

                        let s = s[0] * e[0] * AMP;
                        for sample in frame.iter_mut() {
                            *sample = s;
                        }
                    }
                })
            },
            |_| {},
            None,
        )
        .unwrap();

    terminal_keyboard_midi(p);
}
