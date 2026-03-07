# Audio Engine Learning Projects

Hands-on projects building toward DAW engine fundamentals.

## Sine Wave Synth
- [x] Generate a fixed-frequency sine wave
- [x] Output to audio device via cpal
- [x] Understand the realtime audio callback model

## Waveform Generation
- [x] Square wave (naive + polyBLEP)
- [x] Sawtooth wave (naive + polyBLEP)
- [x] Triangle wave (naive + polyBLAMP)
- [ ] Mix/switch between waveforms

## Wavetable Oscillator
- [x] Precompute a single-cycle waveform into a table
- [x] Read from table using phase accumulator
- [x] Interpolation between table entries (linear, then try cubic)
- [ ] Swap tables to switch waveforms (sine, square, saw, custom)
- [ ] Compare CPU usage vs computing sin() per sample

## ADSR Envelope
- [x] Implement attack/decay/sustain/release state machine
- [x] Apply envelope to oscillator amplitude (exponential curves)
- [ ] Trigger and release via keyboard/stdin
- [ ] explore adsr curve types

## Playable Synth
- [ ] Map keyboard or MIDI input to note frequencies
- [ ] Polyphony (multiple simultaneous notes)
- [ ] Note on / note off handling

## Low-Pass Filter
- [x] Implement a basic one-pole low-pass filter
- [x] Cutoff frequency control
- [ ] Resonance (second-order filter)

## Subtractive Synth
- [ ] Chain: oscillator → filter → envelope → output
- [ ] Filter envelope (cutoff changes over time)
- [ ] Combine previous oscillator, filter, and envelope projects

## WAV File Playback
- [x] Parse/decode WAV files (symphonia)
- [x] Stream audio data to output
- [ ] Sample rate conversion (44100↔48000 etc.)
- [ ] Handle different channel counts (mono↔stereo)
- [ ] Seeking (jump to position)

## Multi-Track Mixer
- [ ] Play multiple WAV files simultaneously
- [ ] Per-track volume and pan
- [ ] Buffer summing
- [ ] Clipping protection

## Sequencer
- [ ] BPM-based timing (beat grid)
- [ ] Musical time ↔ sample time conversion
- [ ] Trigger synth notes on a beat grid
- [ ] Transport: play, stop, loop

## Delay Effect
- [x] Circular buffer implementation
- [x] Read/write heads with offset
- [x] Feedback control
- [x] Wet/dry mix
- [ ] Process audio in-place

## FM Synthesis
- [ ] Modulator → carrier frequency modulation
- [ ] Modulation index and ratio controls
- [ ] Multiple operators

## Chorus / Flanger / Phaser
- [ ] Modulated delay lines
- [ ] LFO applied to effect parameters
- [ ] Allpass filters (phaser)

## Distortion / Waveshaping
- [ ] Transfer functions and nonlinear processing
- [ ] Oversampling to avoid aliasing

## Compressor / Limiter
- [ ] Envelope following
- [ ] Gain reduction with attack/release
- [ ] Sidechain input

## Parametric EQ
- [ ] Biquad filter design
- [ ] Peaking, shelving, bandpass filter types
- [ ] Filter cascading (multi-band)

## Reverb
- [ ] Schroeder reverb (comb + allpass filters)
- [ ] Feedback delay networks
- [ ] Convolution reverb (impulse responses)

## FFT Spectrum Analyzer
- [ ] FFT fundamentals and windowing
- [ ] Frequency domain visualization
- [ ] Directly useful for DAW UI (spectrograms, analyzers)

## Audio Graph / Signal Routing
- [ ] Topological sort for processing order
- [ ] Buffer management between nodes
- [ ] Core abstraction of a DAW mixer and modular system

## Sample Rate Conversion / Resampling
- [ ] Linear and cubic interpolation
- [ ] Sinc interpolation
- [ ] Anti-aliasing filters

## Karplus-Strong String Synthesis
- [x] Physical modeling approach
- [x] Feedback delay with filtering
- [x] Simple but produces realistic plucked string sounds
- [ ] Understand the math/theory behind why it works

## Lock-Free Communication
- [ ] Ring buffer between threads
- [ ] Send parameter changes from main thread to audio thread
- [ ] No mutexes, no allocations on audio thread
- [ ] Foundation for DAW UI ↔ engine communication
